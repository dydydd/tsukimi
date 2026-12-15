//! Software (`MPV_RENDER_API_TYPE_SW`) video rendering.
//!
//! `libmpv2`'s safe render layer only exposes the OpenGL backend, so this module
//! drives `mpv_render_context_*` through `libmpv2-sys` directly. Every call into
//! the render context happens on the command thread that created it (see the
//! crate-level threading notes).

use std::{
    alloc::{
        Layout,
        alloc,
        dealloc,
    },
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
};

/// Pixel format requested from the software renderer.
///
/// `bgr0` stores B, G, R at increasing addresses, which is byte-for-byte the
/// BGRA layout GPUI wants once the unused fourth byte is overwritten with an
/// opaque alpha, so no per-pixel channel swizzle is needed.
pub const DEFAULT_PIXEL_FORMAT: &str = "bgr0";

/// libmpv wants both the surface pointer and the stride aligned to 64 bytes so
/// the scaler takes its SIMD path instead of copying the whole frame.
const BUFFER_ALIGN: usize = 64;

/// Upper bound on a rendered dimension, so a bogus `dwidth`/`dheight` cannot
/// turn into a huge allocation.
const MAX_DIMENSION: u32 = 16384;

fn clamp_dimension(value: u32) -> u32 {
    value.clamp(1, MAX_DIMENSION)
}

/// Bytes per line, padded to the alignment libmpv prefers.
fn aligned_stride(width: u32) -> usize {
    (width as usize * 4).div_ceil(BUFFER_ALIGN) * BUFFER_ALIGN
}

/// Heap buffer whose start address is [`BUFFER_ALIGN`]-aligned.
struct AlignedBuffer {
    ptr: *mut u8,
    layout: Layout,
}

impl AlignedBuffer {
    fn new(len: usize) -> Result<Self> {
        // `BUFFER_ALIGN` is a power of two, so any length within `isize::MAX`
        // yields a valid layout.
        let layout = Layout::from_size_align(len.max(BUFFER_ALIGN), BUFFER_ALIGN)
            .map_err(|err| PlayerError::Render(format!("invalid video buffer layout: {err}")))?;

        // SAFETY: `layout` has a non-zero size and a valid power-of-two alignment.
        let ptr = unsafe { alloc(layout) };
        if ptr.is_null() {
            return Err(PlayerError::Render(
                "out of memory allocating the video buffer".to_string(),
            ));
        }
        Ok(Self { ptr, layout })
    }

    /// Grows the buffer when `len` exceeds the current allocation.
    fn reserve(&mut self, len: usize) -> Result<()> {
        if len > self.layout.size() {
            *self = Self::new(len)?;
        }
        Ok(())
    }

    /// The whole allocation, which is at least `stride * height` after `reserve`.
    fn as_mut_slice(&mut self) -> &mut [u8] {
        // SAFETY: the allocation is `layout.size()` bytes and uniquely owned.
        unsafe { slice::from_raw_parts_mut(self.ptr, self.layout.size()) }
    }

    fn as_slice(&self) -> &[u8] {
        // SAFETY: the allocation is `layout.size()` bytes and uniquely owned.
        unsafe { slice::from_raw_parts(self.ptr, self.layout.size()) }
    }
}

impl Drop for AlignedBuffer {
    fn drop(&mut self) {
        // SAFETY: `ptr` came from `alloc` with exactly this layout.
        unsafe { dealloc(self.ptr, self.layout) };
    }
}

/// Trampoline for `mpv_render_context_set_update_callback`.
///
/// SAFETY: `ctx` is the `Arc<AtomicBool>` pointer handed to `_set_update_callback`.
/// libmpv may call this from any thread at any time until the callback is
/// uninstalled, and the owning [`SwRenderContext`] keeps both its own strong
/// reference and the leaked one alive for that whole window, so the pointee is
/// never dropped concurrently.
unsafe extern "C" fn update_trampoline(ctx: *mut c_void) {
    if ctx.is_null() {
        return;
    }
    // SAFETY: see the function-level note. The reference is only used for a
    // single atomic store and never escapes.
    let pending = unsafe { &*ctx.cast::<AtomicBool>() };
    pending.store(true, Ordering::Release);
}

/// Owns one `mpv_render_context` created with `MPV_RENDER_API_TYPE_SW`.
pub struct SwRenderContext {
    ctx: *mut mpv_render_context,
    /// Cleared on render; written from mpv's threads via the trampoline.
    pending: Arc<AtomicBool>,
    /// The `Arc::into_raw` copy handed to libmpv, reclaimed in `Drop`.
    pending_raw: *mut AtomicBool,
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
    pub fn new(mpv: &Mpv) -> Result<Self> {
        let pending = Arc::new(AtomicBool::new(true));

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

        let pending_raw = Arc::into_raw(Arc::clone(&pending)) as *mut AtomicBool;
        // SAFETY: `pending_raw` is a valid pointer whose strong reference is kept
        // alive until `Drop`, and the trampoline signature matches.
        unsafe {
            mpv_render_context_set_update_callback(
                ctx,
                Some(update_trampoline),
                pending_raw.cast(),
            );
        }

        tracing::debug!(target: "tsukimi::mpv", "software render context created");
        Ok(Self {
            ctx,
            pending,
            pending_raw,
        })
    }

    /// Takes and clears the "a new frame is available" flag.
    pub fn take_pending(&self) -> bool {
        self.pending.swap(false, Ordering::AcqRel)
    }

    /// Whether mpv actually has a frame ready to render.
    ///
    /// The update callback only says "something changed", which can fire before
    /// the first frame has been decoded; rendering in that window produces a
    /// black image. `mpv_render_context_update` reports whether a frame is
    /// really available, which is the condition that matters before publishing
    /// the first picture.
    pub fn has_frame(&self) -> bool {
        // SAFETY: called from the render thread, for the context it owns.
        let flags = unsafe { mpv_render_context_update(self.ctx) };
        // The flag constant is a `c_uint` while `update` returns a 64-bit bitset.
        flags & u64::from(mpv_render_update_flag_MPV_RENDER_UPDATE_FRAME) != 0
    }

    /// Renders the current frame into `buffer`, which is grown as needed.
    fn render_into(
        &mut self, width: u32, height: u32, pixel_format: &str, buffer: &mut AlignedBuffer,
    ) -> Result<()> {
        let stride = aligned_stride(width);
        buffer.reserve(stride * height as usize)?;

        let format = CString::new(pixel_format)
            .map_err(|_| PlayerError::Render("pixel format contains a NUL byte".to_string()))?;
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
                data: buffer.as_mut_slice().as_mut_ptr().cast(),
            },
            mpv_render_param {
                type_: 0,
                data: null_mut(),
            },
        ];

        // SAFETY: all four mandatory parameters are present, `size`, `stride` and
        // `format` outlive the call, and the buffer covers `stride * height`
        // bytes because `reserve` was just called with exactly that length.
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
            drop(Arc::from_raw(self.pending_raw));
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

/// Software renderer that publishes the newest frame into a [`FrameSink`].
pub struct MpvRenderer {
    context: SwRenderContext,
    buffer: AlignedBuffer,
    pixel_format: String,
    /// Optional fixed output size; when unset the video's own size is used.
    target_size: Option<(u32, u32)>,
    /// Size of the last published frame, to detect video-size changes.
    rendered_size: Option<(u32, u32)>,
}

impl MpvRenderer {
    pub fn new(mpv: &Mpv, pixel_format: impl Into<String>) -> Result<Self> {
        Ok(Self {
            context: SwRenderContext::new(mpv)?,
            buffer: AlignedBuffer::new(BUFFER_ALIGN)?,
            pixel_format: pixel_format.into(),
            target_size: None,
            rendered_size: None,
        })
    }

    /// Pins the render size (the frame is letterboxed into it by libmpv).
    /// Passing `None` returns to rendering at the video's native size.
    pub fn set_target_size(&mut self, size: Option<(u32, u32)>) {
        self.target_size = size.map(|(w, h)| (clamp_dimension(w), clamp_dimension(h)));
        // Force a repaint at the new size even if no new frame arrived.
        self.rendered_size = None;
    }

    pub fn target_size(&self) -> Option<(u32, u32)> {
        self.target_size
    }

    pub fn pixel_format(&self) -> &str {
        &self.pixel_format
    }

    /// Drops the last rendered size so the next pump repaints.
    pub fn invalidate(&mut self) {
        self.rendered_size = None;
    }

    /// Renders and publishes a frame when one is needed.
    ///
    /// Returns the size of the frame produced, or `None` when there was nothing
    /// new to show. Only the newest frame is kept: the sink is overwritten, never
    /// queued into, so a slow UI cannot build a backlog.
    pub fn render(
        &mut self, mpv: &Mpv, sink: &FrameSink, serial: &AtomicU64,
    ) -> Result<Option<(u32, u32)>> {
        let Some(size) = self.target_size.or_else(|| video_size(mpv)) else {
            // No video track: audio-only playback, or nothing loaded yet.
            return Ok(None);
        };
        let (width, height) = (clamp_dimension(size.0), clamp_dimension(size.1));

        // `take_pending` must run before rendering: mpv may set it again from
        // inside the render call, and that should schedule the *next* frame.
        let dirty = self.context.take_pending();
        let resized = self.rendered_size != Some((width, height));
        let has_frame = self.context.has_frame();

        // Before the first decoded frame there is nothing to show yet. Rendering
        // anyway would publish a black image and the UI would hold it until the
        // next update, so wait for mpv instead.
        if !has_frame && self.rendered_size.is_none() {
            return Ok(None);
        }

        // With no pending frame `render` just redraws the previous one, which is
        // only worth doing when the UI has nothing to show yet.
        let needs_seed = self.rendered_size.is_none();
        if !dirty && !resized && !needs_seed {
            return Ok(None);
        }

        self.context
            .render_into(width, height, &self.pixel_format, &mut self.buffer)?;
        let frame = self.pack_frame(mpv, width, height);
        *sink.lock() = Some(frame);
        serial.fetch_add(1, Ordering::Release);
        self.rendered_size = Some((width, height));
        Ok(Some((width, height)))
    }

    /// Copies the rendered surface into tightly packed BGRA with opaque alpha.
    fn pack_frame(&self, mpv: &Mpv, width: u32, height: u32) -> VideoFrame {
        let stride = aligned_stride(width);
        let row_bytes = width as usize * 4;
        let source = self.buffer.as_slice();
        let mut packed = vec![0u8; row_bytes * height as usize];

        for (y, target) in packed.chunks_exact_mut(row_bytes).enumerate() {
            let start = y * stride;
            target.copy_from_slice(&source[start..start + row_bytes]);
            // The fourth component of `bgr0` is undefined garbage; GPUI needs it
            // to be opaque alpha.
            for alpha in target.iter_mut().skip(3).step_by(4) {
                *alpha = 255;
            }
        }

        VideoFrame {
            width,
            height,
            bgra: Arc::from(packed.into_boxed_slice()),
            // `time-pos` is unavailable before the first frame is decoded.
            timestamp: mpv.get_property::<f64>("time-pos").ok(),
        }
    }
}
