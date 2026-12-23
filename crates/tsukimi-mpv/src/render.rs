//! Software (`MPV_RENDER_API_TYPE_SW`) video rendering.
//!
//! `libmpv2`'s safe render layer only exposes the OpenGL backend, so this module
//! drives `mpv_render_context_*` through `libmpv2-sys` directly. Every call into
//! the render context happens on the command thread that created it (see the
//! crate-level threading notes).
//!
//! # Frame storage
//!
//! The GPUI pump takes ownership of a tightly packed image. For shared reads,
//! frames are rendered into 64-byte-aligned memory and published as
//! `Arc<FrameBytes>`. Two buffers rotate: the frame the UI is looking at stays in
//! the [`FrameSink`] for the whole duration of the next render, and the renderer
//! draws into a spare. When the UI drops its `Arc` the previous allocation comes
//! back through the pool, so a steady stream allocates once, not per frame.
//!
//! The storage is a `Vec` of aligned byte blocks, so it is `Send + Sync` for
//! free: this module needs no `unsafe impl` at all, only the two documented
//! slice conversions that turn the blocks into `[u8]`.

use std::{
    ffi::CString,
    os::raw::{
        c_char,
        c_int,
        c_void,
    },
    ptr::null_mut,
    slice,
    sync::{
        Arc,
        atomic::{
            AtomicBool,
            AtomicU64,
            Ordering,
        },
    },
};

use libmpv2::Mpv;
use libmpv2_sys::{
    MPV_RENDER_API_TYPE_SW,
    mpv_render_context,
    mpv_render_context_create,
    mpv_render_context_free,
    mpv_render_context_render,
    mpv_render_context_set_update_callback,
    mpv_render_context_update,
    mpv_render_param,
    mpv_render_param_type_MPV_RENDER_PARAM_API_TYPE,
    mpv_render_param_type_MPV_RENDER_PARAM_SW_FORMAT,
    mpv_render_param_type_MPV_RENDER_PARAM_SW_POINTER,
    mpv_render_param_type_MPV_RENDER_PARAM_SW_SIZE,
    mpv_render_param_type_MPV_RENDER_PARAM_SW_STRIDE,
    mpv_render_update_flag_MPV_RENDER_UPDATE_FRAME,
};

use crate::{
    FrameSink,
    PlayerError,
    Result,
    VideoFrame,
    player::WakeSignal,
};

/// Pixel format requested from the software renderer.
///
/// `bgr0` stores B, G, R at increasing addresses, which is byte-for-byte the
/// BGRA layout GPUI wants once the unused fourth byte is overwritten with an
/// opaque alpha, so no per-pixel channel swizzle is needed.
pub const DEFAULT_PIXEL_FORMAT: &str = "bgr0";

/// The pixel formats this pipeline can hand to the UI unchanged.
///
/// Two properties are required: four bytes per pixel, so a surface of
/// `width * height * 4` bytes is exactly what mpv writes, and `B`, `G`, `R` at
/// increasing addresses, so the bytes become BGRA once the fourth byte is made
/// opaque. `rgb0`/`0bgr` would show swapped colours, and `rgb24` has three bytes
/// per pixel, which would make mpv write a quarter of a frame past the end of
/// the surface. Anything outside this list is refused instead of rendered.
const SUPPORTED_PIXEL_FORMATS: [&str; 2] = ["bgr0", "bgra"];

/// Bytes in one pixel, in every supported format.
const BYTES_PER_PIXEL: usize = 4;

/// libmpv wants both the surface pointer and the stride aligned to 64 bytes so
/// the scaler takes its SIMD path instead of copying the whole frame.
const BUFFER_ALIGN: usize = 64;

/// Upper bound on a rendered dimension, so a bogus `dwidth`/`dheight` cannot
/// turn into a huge allocation.
const MAX_DIMENSION: u32 = 16384;

fn clamp_dimension(value: u32) -> u32 {
    value.clamp(1, MAX_DIMENSION)
}

/// Whether [`MpvRenderer`] can render into `format`.
///
/// Public so settings can refuse an unsupported format before playback starts;
/// [`MpvRenderer::new`] enforces the same list.
pub fn supports_pixel_format(format: &str) -> bool {
    SUPPORTED_PIXEL_FORMATS.contains(&format)
}

fn validate_pixel_format(format: &str) -> Result<()> {
    if supports_pixel_format(format) {
        return Ok(());
    }
    Err(PlayerError::Render(format!(
        "unsupported software render pixel format `{format}`; the frame path supports {}",
        SUPPORTED_PIXEL_FORMATS.join(", ")
    )))
}

/// Bytes per row of the surface handed to mpv as `MPV_RENDER_PARAM_SW_STRIDE`.
///
/// libmpv takes the stride in bytes, but it must be a whole number of pixels (a
/// multiple of 4) and must leave room for `width * 4` bytes. Rounding it up to
/// [`BUFFER_ALIGN`] keeps pointer and stride aligned to what libmpv asks for to
/// stay on its SIMD scaler path; an unaligned stride can make it copy the entire
/// frame. A width that is not a multiple of 16 therefore gets padded rows, which
/// [`FrameBytes::compact_rows`] packs back down before the frame is published.
fn render_stride(width: u32) -> usize {
    (width as usize * BYTES_PER_PIXEL).next_multiple_of(BUFFER_ALIGN)
}

/// Bytes per row of a published frame: tightly packed, `width * 4`.
fn frame_stride(width: u32) -> usize {
    width as usize * BYTES_PER_PIXEL
}

/// The fourth byte of bgr0 is unused. GPUI expects opaque BGRA pixels.
fn make_opaque(buffer: &mut [u8]) {
    for pixel in buffer.as_chunks_mut::<BYTES_PER_PIXEL>().0 {
        pixel[3] = u8::MAX;
    }
}

/// One [`BUFFER_ALIGN`]-byte block of a [`FrameBytes`].
///
/// `Block` has size 64 and alignment 64, so a `Vec<Block>` is a 64-byte-aligned,
/// contiguous run of bytes with no padding between elements.
#[repr(align(64))]
#[derive(Clone, Copy)]
struct Block(
    #[allow(
        dead_code,
        reason = "the bytes are read through the pointer casts in `FrameBytes`"
    )]
    [u8; BUFFER_ALIGN],
);

/// A zeroed block, used when the storage grows.
const ZERO_BLOCK: Block = Block([0; BUFFER_ALIGN]);

/// The rendered frame's storage: a 64-byte-aligned byte buffer that the renderer
/// hands to GPUI without repacking.
///
/// `Arc<FrameBytes>` rather than `Arc<[u8]>` so the allocation can be taken back
/// with `Arc::try_unwrap` once the UI has copied the pixels into its atlas. That
/// is what keeps a steady 60 Hz stream free of an 8 MiB allocation per frame.
pub struct FrameBytes {
    blocks: Vec<Block>,
    len: usize,
}

impl FrameBytes {
    /// No storage and no visible bytes; `reserve` grows it.
    fn empty() -> Self {
        Self {
            blocks: Vec::new(),
            len: 0,
        }
    }

    /// A zero-filled buffer of exactly `len` bytes, starting 64-byte aligned.
    fn with_len(len: usize) -> Self {
        let mut bytes = Self::empty();
        bytes.reserve(len);
        bytes
    }

    /// Storage size in bytes, always a multiple of [`BUFFER_ALIGN`].
    fn capacity(&self) -> usize {
        self.blocks.len() * BUFFER_ALIGN
    }

    /// Makes room for `len` bytes and makes exactly `len` bytes visible.
    ///
    /// Growing replaces the storage instead of copying the previous frame into
    /// it: `mpv_render_context_render` overwrites the whole surface before
    /// anything reads it. One zeroed allocation happens per new maximum size,
    /// never per frame, and it needs no error path either because a failed `Vec`
    /// allocation aborts instead of returning `Err`.
    fn reserve(&mut self, len: usize) {
        if len > self.capacity() {
            self.blocks = vec![ZERO_BLOCK; len.div_ceil(BUFFER_ALIGN)];
        }
        self.len = len;
    }

    /// Changes the visible length without touching the storage.
    fn set_len(&mut self, len: usize) {
        debug_assert!(
            len <= self.capacity(),
            "visible frame bytes must fit in the storage"
        );
        self.len = len;
    }

    fn as_mut_slice(&mut self) -> &mut [u8] {
        // SAFETY: `Block` is `#[repr(align(64))]` around `[u8; 64]`, so each
        // element is exactly 64 bytes with no trailing padding and the `Vec` is
        // one contiguous run of `capacity()` bytes. `len <= capacity()` is
        // maintained by `reserve`/`set_len`. Every bit pattern is a valid `u8`,
        // and the returned slice borrows `self` mutably, so nothing else can
        // observe those bytes while it lives.
        unsafe { slice::from_raw_parts_mut(self.blocks.as_mut_ptr().cast::<u8>(), self.len) }
    }

    /// Packs `height` rows of `width` pixels from `stride`-byte rows into tight
    /// `width * 4`-byte rows, in place.
    ///
    /// The destination row never starts after its source row, so copying rows in
    /// ascending order with an overlapping move is safe. This is the only
    /// per-frame copy in the render path, and it is skipped entirely when the
    /// width already yields an aligned stride (every multiple of 16).
    fn compact_rows(&mut self, width: u32, height: u32, stride: usize) {
        let row_bytes = frame_stride(width);
        let height = height as usize;
        if row_bytes == stride {
            self.set_len(row_bytes * height);
            return;
        }
        let padded = stride * height;
        if self.capacity() < padded {
            // Nothing was rendered into this surface; touch nothing rather than
            // index outside the storage.
            return;
        }
        // libmpv wrote `padded` bytes, so every source row is in range once the
        // visible length covers the padded surface.
        self.set_len(padded);
        for y in 1..height {
            let from = y * stride;
            self.as_mut_slice()
                .copy_within(from..from + row_bytes, y * row_bytes);
        }
        self.set_len(row_bytes * height);
    }
}

impl std::ops::Deref for FrameBytes {
    type Target = [u8];

    fn deref(&self) -> &[u8] {
        // SAFETY: same layout argument as `as_mut_slice`: the blocks are one
        // contiguous run of `capacity()` bytes, `len <= capacity()`, and a shared
        // borrow of `self` means no mutation can happen through this slice.
        unsafe { slice::from_raw_parts(self.blocks.as_ptr().cast::<u8>(), self.len) }
    }
}

impl From<Vec<u8>> for FrameBytes {
    fn from(bytes: Vec<u8>) -> Self {
        let mut frame = Self::with_len(bytes.len());
        frame.as_mut_slice().copy_from_slice(&bytes);
        frame
    }
}

impl From<&[u8]> for FrameBytes {
    fn from(bytes: &[u8]) -> Self {
        let mut frame = Self::with_len(bytes.len());
        frame.as_mut_slice().copy_from_slice(bytes);
        frame
    }
}

impl std::fmt::Debug for FrameBytes {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("FrameBytes")
            .field("len", &self.len)
            .finish()
    }
}

/// State the update trampoline may touch.
///
/// Kept behind a single `Arc::into_raw` so libmpv gets one pointer and the
/// trampoline only does two atomic stores: no allocation, no lock, and no wake of
/// another thread's task. The render thread reads the pending flag, and the UI
/// samples the wake flags from its own loop.
struct UpdateState {
    pending: AtomicBool,
    wake: Arc<WakeSignal>,
}

/// Trampoline for `mpv_render_context_set_update_callback`.
///
/// SAFETY: `ctx` is the `Arc<UpdateState>` pointer handed to
/// `_set_update_callback`. libmpv may call this from any thread at any time until
/// the callback is uninstalled, and the owning [`SwRenderContext`] keeps both its
/// own strong reference and the leaked one alive for that whole window, so the
/// pointee is never dropped concurrently.
unsafe extern "C" fn update_trampoline(ctx: *mut c_void) {
    if ctx.is_null() {
        return;
    }
    // SAFETY: see the function-level note. The reference is only used for two
    // atomic stores and never escapes. mpv's rules forbid calling mpv here;
    // neither operation does.
    let state = unsafe { &*ctx.cast::<UpdateState>() };
    state.pending.store(true, Ordering::Release);
    // Only a flag is set. Waking a gpui foreground task from this thread is not
    // supported (its waker is thread-local), so the UI samples the flag instead.
    state.wake.raise(WakeSignal::FRAME);
}

/// Owns one `mpv_render_context` created with `MPV_RENDER_API_TYPE_SW`.
pub struct SwRenderContext {
    ctx: *mut mpv_render_context,
    /// Cleared on render; written from mpv's threads via the trampoline.
    state: Arc<UpdateState>,
    /// The `Arc::into_raw` copy handed to libmpv, reclaimed in `Drop`.
    state_raw: *mut UpdateState,
}

// Deliberately neither `Send` nor `Sync`: libmpv requires every `mpv_render_*`
// call for one context to come from the thread that created it, so the context
// is created inside, and never leaves, the render thread. `MpvRenderer` is
// therefore pinned to that thread by the type system rather than by convention,
// and no `unsafe impl` is needed anywhere in this crate.

impl SwRenderContext {
    /// Creates the software render context for `mpv`.
    ///
    /// The returned context must be dropped **before** the `Mpv` handle it was
    /// created from; freeing the core first is undefined behaviour.
    pub(crate) fn new(mpv: &Mpv, wake: Arc<WakeSignal>) -> Result<Self> {
        let state = Arc::new(UpdateState {
            pending: AtomicBool::new(true),
            wake,
        });

        // Only `API_TYPE` is meaningful at creation; the surface format is
        // supplied per render call.
        //
        // SAFETY: `MPV_RENDER_API_TYPE_SW` is the static NUL-terminated string
        // `b"sw\0"`, which libmpv expects as `char *` here.
        let mut params = [
            mpv_render_param {
                type_: mpv_render_param_type_MPV_RENDER_PARAM_API_TYPE,
                data: MPV_RENDER_API_TYPE_SW.as_ptr() as *mut c_void,
            },
            mpv_render_param {
                type_: 0,
                data: null_mut(),
            },
        ];

        let mut ctx: *mut mpv_render_context = null_mut();
        // SAFETY: `params` is NUL-terminated and outlives the call; `mpv.ctx` is
        // a live handle owned by the caller.
        let code =
            unsafe { mpv_render_context_create(&mut ctx, mpv.ctx.as_ptr(), params.as_mut_ptr()) };
        if code < 0 {
            return Err(PlayerError::Render(format!(
                "mpv_render_context_create failed for API type `sw` (error {code})"
            )));
        }
        if ctx.is_null() {
            return Err(PlayerError::Render(
                "mpv_render_context_create returned a null context".to_string(),
            ));
        }

        let state_raw = Arc::into_raw(Arc::clone(&state)) as *mut UpdateState;
        // SAFETY: `state_raw` is a valid pointer whose strong reference is kept
        // alive until `Drop`, and the trampoline signature matches.
        unsafe {
            mpv_render_context_set_update_callback(ctx, Some(update_trampoline), state_raw.cast());
        }

        tracing::debug!(target: "tsukimi::mpv", "software render context created");
        Ok(Self {
            ctx,
            state,
            state_raw,
        })
    }

    /// Takes and clears the update callback's "mpv asked for a render" flag.
    ///
    /// This is only the callback's notification, not proof that a frame can be
    /// rendered: mpv can ask before the first frame is decoded.
    /// [`SwRenderContext::has_frame`] is the authoritative check.
    pub fn take_pending(&self) -> bool {
        self.state.pending.swap(false, Ordering::AcqRel)
    }

    /// Re-arms the notification after a pump that had nothing to draw, so the
    /// next pump asks mpv again instead of waiting for a callback that may have
    /// already fired.
    pub fn set_pending(&self) {
        self.state.pending.store(true, Ordering::Release);
    }

    /// Whether mpv actually reports a frame to render (`UPDATE_FRAME`).
    ///
    /// This is `mpv_render_context_update`'s answer to "what should happen
    /// next", which is what distinguishes a real frame from a bare callback:
    /// rendering in that window produces a black image. The flags are level
    /// triggered and only cleared by a render, so asking is cheap and repeatable.
    pub fn has_frame(&self) -> bool {
        // SAFETY: called from the render thread, for the context it owns.
        let flags = unsafe { mpv_render_context_update(self.ctx) };
        // The flag constant is a `c_uint` while `update` returns a 64-bit bitset.
        flags & u64::from(mpv_render_update_flag_MPV_RENDER_UPDATE_FRAME) != 0
    }

    /// Draw into a complete, writable BGRA surface. libmpv recommends 64-byte
    /// alignment for SIMD, but requires at least one pixel for both addresses
    /// and row strides (MPV_RENDER_PARAM_SW_STRIDE).
    fn render_into(
        &mut self, width: u32, height: u32, format: &CString, stride: usize, buffer: &mut [u8],
    ) -> Result<()> {
        let valid_len = stride
            .checked_mul(height as usize)
            .is_some_and(|bytes| bytes <= buffer.len());
        if !valid_len
            || stride < frame_stride(width)
            || !stride.is_multiple_of(BYTES_PER_PIXEL)
            || !(buffer.as_ptr() as usize).is_multiple_of(BYTES_PER_PIXEL)
        {
            return Err(PlayerError::Render("invalid BGRA render target".into()));
        }

        let mut size: [c_int; 2] = [width as c_int, height as c_int];
        let mut stride_value: usize = stride;

        let mut params = [
            mpv_render_param {
                type_: mpv_render_param_type_MPV_RENDER_PARAM_SW_SIZE,
                data: size.as_mut_ptr().cast(),
            },
            mpv_render_param {
                type_: mpv_render_param_type_MPV_RENDER_PARAM_SW_FORMAT,
                data: format.as_ptr() as *mut c_char as *mut c_void,
            },
            mpv_render_param {
                type_: mpv_render_param_type_MPV_RENDER_PARAM_SW_STRIDE,
                data: (&mut stride_value as *mut usize).cast(),
            },
            mpv_render_param {
                type_: mpv_render_param_type_MPV_RENDER_PARAM_SW_POINTER,
                data: buffer.as_mut_ptr().cast(),
            },
            mpv_render_param {
                type_: 0,
                data: null_mut(),
            },
        ];

        // SAFETY: all four mandatory parameters are present and terminate the
        // array, `size`, `stride_value` and `format` outlive the call, and the
        // slice is exclusively borrowed for the call. The alignment, stride
        // and full writable length including the final padding were checked above.
        // libmpv does not retain the software render target after returning.
        let code = unsafe { mpv_render_context_render(self.ctx, params.as_mut_ptr()) };
        if code < 0 {
            return Err(PlayerError::Render(format!(
                "mpv_render_context_render failed (error {code})"
            )));
        }
        Ok(())
    }
}

impl Drop for SwRenderContext {
    fn drop(&mut self) {
        // SAFETY: uninstall the trampoline before the context and its `Arc` are
        // released, so libmpv cannot call it afterwards.
        unsafe {
            mpv_render_context_set_update_callback(self.ctx, None, null_mut());
            mpv_render_context_free(self.ctx);
            // Pairs with the `Arc::into_raw(Arc::clone(..))` in `new`.
            drop(Arc::from_raw(self.state_raw));
        }
    }
}

/// Reads the current video size, preferring the aspect-corrected display size.
pub fn video_size(mpv: &Mpv) -> Option<(u32, u32)> {
    let dimension = |preferred: &str, fallback: &str| {
        mpv.get_property::<i64>(preferred)
            .ok()
            .filter(|value| *value > 0)
            .or_else(|| {
                mpv.get_property::<i64>(fallback)
                    .ok()
                    .filter(|value| *value > 0)
            })
            .map(|value| clamp_dimension(value as u32))
    };

    Some((
        dimension("dwidth", "width")?,
        dimension("dheight", "height")?,
    ))
}

/// Rotating pair of render targets.
///
/// At most two buffers are in play: the one published in the [`FrameSink`] and
/// the spare the renderer draws into. The sink is never emptied while a frame is
/// being rendered, so a reader always sees the previous picture, and a failed
/// render leaves it untouched. Once the UI drops its `Arc`, the previous buffer
/// returns as the spare instead of being freed and reallocated.
struct FramePool {
    spare: Option<FrameBytes>,
}

impl FramePool {
    const fn new() -> Self {
        Self { spare: None }
    }

    /// The buffer to draw the next frame into.
    ///
    /// Taking it leaves the pool empty for the duration of the render; a failed
    /// render hands it back with [`FramePool::recycle`].
    fn take_spare(&mut self) -> FrameBytes {
        self.spare.take().unwrap_or_else(FrameBytes::empty)
    }

    /// Hands a buffer back for reuse.
    fn recycle(&mut self, bytes: FrameBytes) {
        self.spare = Some(bytes);
    }

    /// Makes `frame` the sink's current frame and recycles the one it replaces
    /// when nobody else is reading it.
    fn publish(&mut self, sink: &FrameSink, frame: VideoFrame) {
        let previous = {
            // Short lock: only the pointer swap, never the render or the bytes.
            let mut slot = sink.lock();
            slot.replace(frame)
        };
        if let Some(previous) = previous
            && let Ok(bytes) = Arc::try_unwrap(previous.bgra)
        {
            // The UI already copied this frame; readers that still hold a clone
            // keep their own `Arc`, and `try_unwrap` fails for them, so their
            // pixels stay valid and untouched.
            self.recycle(bytes);
        }
    }
}

/// Software renderer that publishes the newest frame into a [`FrameSink`].
pub struct MpvRenderer {
    context: SwRenderContext,
    pool: FramePool,
    /// The pixel format as a NUL-terminated string, built once at construction:
    /// libmpv wants one on every render call and rebuilding it per frame would
    /// allocate in the render path.
    format: CString,
    /// The same name, for [`MpvRenderer::pixel_format`].
    format_name: String,
    /// Optional fixed output size; when unset the video's own size is used.
    target_size: Option<(u32, u32)>,
    /// Size of the last published frame, `None` before the first one.
    published_size: Option<(u32, u32)>,
    /// Set when the next pump must render even without a new mpv frame.
    needs_repaint: bool,
}

impl MpvRenderer {
    /// Creates a renderer for `pixel_format`, refusing formats the frame path
    /// cannot represent (see [`supports_pixel_format`]).
    pub(crate) fn new(
        mpv: &Mpv, pixel_format: impl Into<String>, wake: Arc<WakeSignal>,
    ) -> Result<Self> {
        let format_name = pixel_format.into();
        // Checked before the render context exists: a format with three bytes
        // per pixel would make mpv write past the end of the surface, and a
        // non-BGR channel order would show swapped colours.
        validate_pixel_format(&format_name)?;
        let format = CString::new(format_name.as_str())
            .map_err(|_| PlayerError::Render("pixel format contains a NUL byte".to_string()))?;
        Ok(Self {
            context: SwRenderContext::new(mpv, wake)?,
            pool: FramePool::new(),
            format,
            format_name,
            target_size: None,
            published_size: None,
            needs_repaint: false,
        })
    }

    /// Pins the render size (the frame is letterboxed into it by libmpv).
    /// Passing `None` returns to rendering at the video's native size.
    pub fn set_target_size(&mut self, size: Option<(u32, u32)>) {
        self.target_size = size.map(|(w, h)| (clamp_dimension(w), clamp_dimension(h)));
        // Repaint at the new size even if no new frame arrived.
        self.needs_repaint = true;
    }

    pub fn target_size(&self) -> Option<(u32, u32)> {
        self.target_size
    }

    pub fn pixel_format(&self) -> &str {
        &self.format_name
    }

    /// Forces the next pump to render, even without a new mpv frame.
    pub fn invalidate(&mut self) {
        self.needs_repaint = true;
    }

    /// Forgets the previous stream's render state.
    ///
    /// The pinned target is cleared with the published size: the next file has
    /// its own aspect ratio, and rendering its first frames into the previous
    /// target would letterbox or crop them until the UI sends a new size. With
    /// no published size, a repaint before the new file's first frame renders
    /// nothing instead of redrawing the old picture.
    pub fn reset_stream(&mut self) {
        self.target_size = None;
        self.published_size = None;
        self.needs_repaint = true;
    }

    /// The size to render at, without reading mpv properties when a fixed target
    /// size is set.
    fn output_size(&self, mpv: &Mpv) -> Option<(u32, u32)> {
        let (width, height) = self.target_size.or_else(|| video_size(mpv))?;
        Some((clamp_dimension(width), clamp_dimension(height)))
    }

    /// Consume one update notification for either output path. No property
    /// reads or allocations are needed when there is nothing to paint.
    fn next_size(&mut self, mpv: &Mpv) -> Option<(u32, u32)> {
        // Two independent signals, neither of which means "a frame is ready":
        // `notified` is the update callback's hint to ask mpv again, `repaint` is
        // our own request (size change, invalidation).
        let notified = self.context.take_pending();
        let repaint = std::mem::take(&mut self.needs_repaint);
        if !notified && !repaint {
            // Idle: no mpv_render_* call and no property read on this tick.
            return None;
        }

        // `has_frame` is the authoritative dirty flag: the callback fires some
        // time before the frame is available, and rendering in that window would
        // publish a black image that the UI keeps until the next update.
        let fresh = self.context.has_frame();
        if !fresh {
            if self.published_size.is_none() {
                // Nothing has ever been published, so retry on the next pump: the
                // callback may have fired before the first frame was decoded and
                // might not fire again. Publishing black here would stick.
                self.context.set_pending();
                return None;
            }
            if !repaint {
                return None;
            }
            // A repaint without a new frame redraws the previous one, which is
            // what a size change needs while playback is paused.
        }

        // A property read is only worth it now: idle pumps have returned above.
        let Some((width, height)) = self.output_size(mpv) else {
            // No video track (an audio-only file in a video player), or nothing
            // loaded yet. If mpv does hold a frame, the size properties can lag
            // a moment behind it, so keep asking instead of leaving the first
            // picture unpublished forever.
            if fresh {
                self.context.set_pending();
            }
            return None;
        };

        Some((width, height))
    }

    /// Render straight into the allocation consumed by GPUI. Unlike the shared
    /// sink, this path has a single owner and needs no application-side copy.
    pub(crate) fn render_image(&mut self, mpv: &Mpv) -> Result<Option<image::Frame>> {
        let Some((width, height)) = self.next_size(mpv) else {
            return Ok(None);
        };
        let mut image = image::RgbaImage::new(width, height);
        self.context.render_into(
            width,
            height,
            &self.format,
            frame_stride(width),
            image.as_mut(),
        )?;
        make_opaque(image.as_mut());
        self.published_size = Some((width, height));
        Ok(Some(image::Frame::new(image)))
    }

    /// Renders and publishes a frame when one is needed.
    ///
    /// Returns the size of the frame produced, or `None` when there was nothing
    /// new to show. On an idle player this returns before touching mpv at all;
    /// only the newest frame is kept, since the sink is overwritten rather than
    /// queued into, so a slow UI cannot build a backlog.
    pub fn render(
        &mut self, mpv: &Mpv, sink: &FrameSink, serial: &AtomicU64,
    ) -> Result<Option<(u32, u32)>> {
        let Some((width, height)) = self.next_size(mpv) else {
            return Ok(None);
        };
        let mut buffer = self.pool.take_spare();
        // The published frame is still in the sink, so readers keep seeing it for
        // the whole render, and a failure below leaves it valid.
        let stride = render_stride(width);
        buffer.reserve(stride * height as usize);
        if let Err(err) =
            self.context
                .render_into(width, height, &self.format, stride, buffer.as_mut_slice())
        {
            self.pool.recycle(buffer);
            return Err(err);
        }

        // Rows were rendered with an alignment-padded stride; the UI wants them
        // tight. This is a no-op whenever `width` is a multiple of 16.
        buffer.compact_rows(width, height, stride);
        make_opaque(buffer.as_mut_slice());

        let frame = VideoFrame {
            width,
            height,
            bgra: Arc::new(buffer),
            // `time-pos` is unavailable before the first frame is decoded, and a
            // missing timestamp only costs information, not correctness.
            timestamp: mpv.get_property::<f64>("time-pos").ok(),
        };
        self.pool.publish(sink, frame);
        serial.fetch_add(1, Ordering::Release);
        self.published_size = Some((width, height));
        Ok(Some((width, height)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use parking_lot::Mutex;

    fn sink() -> FrameSink {
        Arc::new(Mutex::new(None))
    }

    fn frame_of(bytes: FrameBytes, width: u32, height: u32) -> VideoFrame {
        VideoFrame {
            width,
            height,
            bgra: Arc::new(bytes),
            timestamp: None,
        }
    }

    fn ptr_of(bytes: &FrameBytes) -> usize {
        bytes.as_ptr() as usize
    }

    #[test]
    fn storage_has_the_requested_length() {
        for len in [
            0usize,
            1,
            3,
            4,
            63,
            64,
            65,
            255,
            4096,
            640 * 480 * 4,
            1920 * 1080 * 4,
        ] {
            let bytes = FrameBytes::with_len(len);
            assert_eq!(bytes.len(), len, "len {len} must be exactly visible");
            assert!(bytes.capacity() >= len);
            assert_eq!(bytes.capacity() % BUFFER_ALIGN, 0);
        }
    }

    #[test]
    fn storage_is_64_byte_aligned() {
        for len in [1usize, 4, 65, 1000, 7 * 1024 * 1024 + 3] {
            let bytes = FrameBytes::with_len(len);
            assert_eq!(
                ptr_of(&bytes) % BUFFER_ALIGN,
                0,
                "len {len} must start on a {BUFFER_ALIGN}-byte boundary"
            );
        }
    }

    #[test]
    fn storage_grows_without_losing_alignment() {
        let mut bytes = FrameBytes::empty();
        for len in [0usize, 10, 10_000, 20_000, 5] {
            bytes.reserve(len);
            assert_eq!(bytes.len(), len);
            assert_eq!(ptr_of(&bytes) % BUFFER_ALIGN, 0);
        }
    }

    #[test]
    fn shrinking_and_regrowing_reuses_the_allocation() {
        let mut bytes = FrameBytes::with_len(8192);
        let first = ptr_of(&bytes);
        bytes.as_mut_slice().fill(7);

        bytes.reserve(1024);
        assert_eq!(bytes.len(), 1024);
        assert_eq!(ptr_of(&bytes), first, "shrinking must not reallocate");

        bytes.reserve(8192);
        assert_eq!(
            ptr_of(&bytes),
            first,
            "regrowing within capacity must reuse"
        );
        assert_eq!(
            bytes[0], 7,
            "reused storage keeps its bytes until rewritten"
        );
    }

    #[test]
    fn from_vec_preserves_the_bytes() {
        for content in [vec![], vec![9u8], vec![1u8, 2, 3, 4, 5, 6, 7]] {
            let bytes = FrameBytes::from(content.clone());
            assert_eq!(bytes.len(), content.len());
            assert_eq!(&bytes[..], &content[..]);
            assert_eq!(ptr_of(&bytes) % BUFFER_ALIGN, 0);
        }
    }

    #[test]
    fn render_stride_is_pixel_aligned_and_padded() {
        for width in [1u32, 2, 15, 16, 17, 100, 101, 1919, 1920, 3840] {
            let stride = render_stride(width);
            let tight = width as usize * BYTES_PER_PIXEL;
            assert_eq!(stride % BUFFER_ALIGN, 0, "stride of {width} px must align");
            assert_eq!(stride % BYTES_PER_PIXEL, 0, "stride must be whole pixels");
            assert!(stride >= tight, "stride must leave room for {width} px");
            assert!(stride - tight < BUFFER_ALIGN, "padding must stay minimal");
            if width % 16 == 0 {
                assert_eq!(stride, tight, "{width} px needs no padding");
            }
        }
    }

    #[test]
    fn compaction_packs_padded_rows() {
        // 100 px per row needs 400 bytes, which is padded to 448.
        let (width, height) = (100u32, 3u32);
        let stride = render_stride(width);
        let row_bytes = frame_stride(width);
        assert!(stride > row_bytes, "the test needs a padded stride");

        let mut bytes = FrameBytes::with_len(stride * height as usize);
        for (index, byte) in bytes.as_mut_slice().iter_mut().enumerate() {
            *byte = index as u8;
        }
        let expected: Vec<u8> = (0..height as usize)
            .flat_map(|y| (0..row_bytes).map(move |x| y * stride + x))
            .map(|index| index as u8)
            .collect();

        bytes.compact_rows(width, height, stride);

        assert_eq!(bytes.len(), row_bytes * height as usize);
        assert_eq!(&bytes[..], &expected[..]);
    }

    #[test]
    fn compaction_is_a_no_op_for_packed_rows() {
        // A multiple of 16 px already yields the aligned, tight stride.
        let (width, height) = (64u32, 4u32);
        let stride = render_stride(width);
        assert_eq!(stride, frame_stride(width));

        let mut bytes = FrameBytes::with_len(stride * height as usize);
        for (index, byte) in bytes.as_mut_slice().iter_mut().enumerate() {
            *byte = (index * 3) as u8;
        }
        let before = bytes[..].to_vec();

        bytes.compact_rows(width, height, stride);

        assert_eq!(bytes.len(), before.len());
        assert_eq!(&bytes[..], &before[..]);
    }

    #[test]
    fn odd_width_frames_are_tightly_packed() {
        // 101 px = 404 bytes, padded to 448 for mpv, so the packed result must
        // shrink back or the UI would see a stride it does not expect.
        let (width, height) = (101u32, 2u32);
        let stride = render_stride(width);
        let mut bytes = FrameBytes::with_len(stride * height as usize);
        bytes.as_mut_slice().fill(1);
        bytes.compact_rows(width, height, stride);
        assert_eq!(
            bytes.len(),
            width as usize * height as usize * BYTES_PER_PIXEL
        );
    }

    #[test]
    fn only_bgr_formats_are_accepted() {
        assert!(supports_pixel_format(DEFAULT_PIXEL_FORMAT));
        assert!(supports_pixel_format("bgra"));
        assert!(validate_pixel_format("bgr0").is_ok());

        for rejected in ["rgb0", "0bgr", "rgb24", "bgr24", "rgba", "nv12", "", "BGR0"] {
            assert!(
                !supports_pixel_format(rejected),
                "{rejected} must not be accepted"
            );
            match validate_pixel_format(rejected) {
                Err(PlayerError::Render(message)) => {
                    assert!(message.contains(rejected), "error must name the format");
                }
                other => panic!("{rejected} must be rejected, got {other:?}"),
            }
        }
    }

    #[test]
    fn the_sink_keeps_its_frame_while_the_next_one_renders() {
        let sink = sink();
        let mut pool = FramePool::new();

        let mut first = pool.take_spare();
        first.reserve(16);
        let published = ptr_of(&first);
        pool.publish(&sink, frame_of(first, 2, 2));

        // This is what `render` does before drawing: take the spare, leaving the
        // published frame untouched in the sink.
        let _rendering_into = pool.take_spare();
        let visible = sink
            .lock()
            .as_ref()
            .map(|frame| frame.bgra.clone())
            .expect("the previous frame must stay visible during a render");
        assert_eq!(ptr_of(&visible), published);
    }

    #[test]
    fn a_failed_render_keeps_the_published_frame_and_the_buffer() {
        let sink = sink();
        let mut pool = FramePool::new();

        let mut first = pool.take_spare();
        first.reserve(16);
        first.as_mut_slice().fill(4);
        pool.publish(&sink, frame_of(first, 2, 2));

        let mut buffer = pool.take_spare();
        buffer.reserve(64);
        buffer.as_mut_slice().fill(9);
        // What `render` does when `mpv_render_context_render` fails.
        pool.recycle(buffer);

        let frame = sink.lock().clone().expect("the old frame must survive");
        assert_eq!(&frame.bgra[..], &[4u8; 16][..], "pixels must be untouched");
        assert!(pool.spare.is_some(), "the spare allocation must be kept");
    }

    #[test]
    fn the_previous_allocation_is_recycled() {
        let sink = sink();
        let mut pool = FramePool::new();

        let mut first = pool.take_spare();
        first.reserve(4096);
        let first_ptr = ptr_of(&first);
        pool.publish(&sink, frame_of(first, 32, 32));
        assert!(
            pool.spare.is_none(),
            "nothing to recycle on the first publish"
        );

        let mut second = pool.take_spare();
        second.reserve(4096);
        assert_ne!(ptr_of(&second), first_ptr, "the spare must be a new buffer");
        pool.publish(&sink, frame_of(second, 32, 32));

        assert_eq!(
            pool.spare.as_ref().map(ptr_of),
            Some(first_ptr),
            "the dropped frame's allocation becomes the spare"
        );
        let third = pool.take_spare();
        assert_eq!(ptr_of(&third), first_ptr, "the allocation must be reused");
        assert_eq!(third.capacity(), 4096, "reuse must keep the capacity");
    }

    #[test]
    fn a_held_frame_is_neither_recycled_nor_modified() {
        let sink = sink();
        let mut pool = FramePool::new();

        let mut first = pool.take_spare();
        first.reserve(4);
        first.as_mut_slice().copy_from_slice(&[1, 2, 3, 4]);
        pool.publish(&sink, frame_of(first, 1, 1));

        let held = sink
            .lock()
            .as_ref()
            .map(|frame| frame.bgra.clone())
            .expect("a frame was published");

        let mut second = pool.take_spare();
        second.reserve(4);
        second.as_mut_slice().copy_from_slice(&[5, 6, 7, 8]);
        pool.publish(&sink, frame_of(second, 1, 1));

        assert!(
            pool.spare.is_none(),
            "a buffer still held by a reader must not be recycled"
        );
        assert_eq!(&held[..], &[1, 2, 3, 4][..], "the held bytes are unchanged");
        assert_eq!(
            sink.lock().as_ref().map(|frame| &frame.bgra[..]),
            Some(&[5u8, 6, 7, 8][..]),
            "the newest frame is published"
        );

        drop(held);
        let mut third = pool.take_spare();
        third.reserve(4);
        pool.publish(&sink, frame_of(third, 1, 1));
        assert!(
            pool.spare.is_some(),
            "once released, a buffer returns to the pool"
        );
    }

    /// A stream switch must leave no published size and no pinned target, or a
    /// repaint before the new file's first frame would redraw the old picture in
    /// the old aspect ratio.
    #[test]
    fn reset_stream_forgets_the_previous_target_and_frame() {
        // Same isolation as the player: never read the user's mpv config.
        let mpv = Mpv::with_initializer(|initializer| {
            initializer.set_option("config", false)?;
            initializer.set_option("terminal", false)?;
            initializer.set_option("vo", "libmpv")?;
            initializer.set_option("vid", "auto")?;
            Ok(())
        })
        .expect("local libmpv starts");
        let wake = Arc::new(WakeSignal::new());
        let mut renderer = MpvRenderer::new(&mpv, DEFAULT_PIXEL_FORMAT, wake)
            .expect("software render context starts");

        renderer.set_target_size(Some((640, 360)));
        renderer.published_size = Some((640, 360));
        renderer.needs_repaint = false;

        renderer.reset_stream();

        assert_eq!(renderer.target_size(), None);
        assert!(renderer.published_size.is_none());
        assert!(
            renderer.needs_repaint,
            "the next pump must ask the renderer for a fresh frame"
        );
    }

    #[test]
    fn a_reader_on_another_thread_keeps_its_frame() {
        let sink = sink();
        let mut pool = FramePool::new();

        let mut first = pool.take_spare();
        first.reserve(8);
        first.as_mut_slice().fill(7);
        pool.publish(&sink, frame_of(first, 2, 1));

        let held = sink
            .lock()
            .as_ref()
            .map(|frame| frame.bgra.clone())
            .expect("a frame was published");
        let reader = std::thread::spawn(move || held.iter().copied().collect::<Vec<u8>>());

        for _ in 0..3 {
            let mut next = pool.take_spare();
            next.reserve(8);
            next.as_mut_slice().fill(9);
            pool.publish(&sink, frame_of(next, 2, 1));
        }

        let read = reader.join().expect("the reader thread cannot panic");
        assert_eq!(read, vec![7u8; 8], "a reader keeps the frame it holds");
    }
}
