//! Turning a `VideoFrame` into something GPUI paints, and drawing it letterboxed.
//!
//! # Why there is no channel swizzle here
//!
//! This looks wrong at first glance and is not. GPUI's `RenderImage` is
//! documented as BGRA (`gpui/src/assets.rs`, "A cached and processed image, in
//! BGRA format") but it is constructed from an `image::Frame`, whose buffer type
//! is the nominally-RGBA `RgbaImage`. The two disagree only in *naming*; the
//! bytes GPUI actually wants in that buffer are BGRA, and GPUI's own decoders
//! put BGRA there:
//!
//! * `gpui/src/platform.rs` `decode_static_image_from_decoder` does
//!   `image.into_rgba8()` and then `for pixel in data.chunks_exact_mut(4) {
//!   pixel.swap(0, 2) }` before `Frame::new(data)`.
//! * `RenderImage::new` stores the frames untouched, and `RenderImage::as_bytes`
//!   hands `frame.buffer().as_raw()` to the renderer verbatim.
//! * `gpui_renderer_wgpu`'s `swizzle_upload_data` returns the bytes unchanged for
//!   `Bgra8Unorm` — the atlas format it picks on desktop — and swaps R/B only
//!   when it had to fall back to `Rgba8Unorm`.
//!
//! So BGRA bytes must arrive as BGRA. mpv is asked for `bgr0`, which already is
//! B, G, R at increasing addresses, so `VideoFrame.bgra` goes in as-is. Adding a
//! swap "to convert RGBA to BGRA" would invert red and blue, and on the
//! `Rgba8Unorm` fallback path it would invert them twice.
//!
//! # One copy per frame, and why it is unavoidable
//!
//! GPUI 0.3 offers no way to hand it an existing pixel buffer:
//! `Frame::new` takes ownership of the `Vec`, `RenderImage` stores it in a private
//! `data` field, and the only accessor afterwards is `as_bytes(&self) -> &[u8]`.
//! There is no `into_buffer`, so bytes handed over cannot be recovered.
//!
//! The other direction is blocked too: the renderer publishes each frame as
//! `Arc<[u8]>`, and `Arc::<[u8]>::try_unwrap` requires `T: Sized`, which a slice is
//! not — so the allocation behind a published frame cannot be taken back either.
//!
//! So this does `frame.bgra.len()` bytes of memcpy per frame and nothing else. At
//! 1080p that is ~8 MiB, once per displayed frame. It is measurable but not the
//! bottleneck: the software renderer has already written the frame to memory, and
//! GPUI will copy into its atlas regardless. Revisit only if a streaming profile
//! shows this copy dominating — the fix would be in `tsukimi-mpv` (publish a
//! reusable `Vec`-backed handle) plus a GPUI that accepts borrowed pixels, not in
//! call sites.

use std::sync::Arc;

use gpui::{
    AnyElement,
    Bounds,
    DevicePixels,
    Hsla,
    ImageSource,
    IntoElement,
    ObjectFit,
    ParentElement,
    Pixels,
    RenderImage,
    Size,
    Styled,
    StyledImage,
    div,
    img,
    point,
    px,
    transparent_black,
    white,
};
use image::{
    Frame,
    ImageBuffer,
    Rgba,
};
use tsukimi_mpv::VideoFrame;

/// How the video is fitted into the surface.
///
/// Mirrors the choices the legacy player offered: fit the window, fill the
/// window, or show the source at its own size. These map onto GPUI's
/// [`ObjectFit`], which already implements the letterbox arithmetic.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ScaleMode {
    /// Whole frame visible, letterbox/pillarbox bars where the aspect ratio does
    /// not match the window. The default, and what the legacy player showed.
    #[default]
    Fit,
    /// Fill the window, cropping the overflow. No bars.
    Fill,
    /// Fit, but never upscale past the source resolution.
    FitSource,
    /// Stretch to the window, ignoring aspect ratio.
    Stretch,
    /// Native pixel size, centred, cropped by the window.
    Native,
}

impl ScaleMode {
    pub const ALL: [ScaleMode; 5] = [
        ScaleMode::Fit,
        ScaleMode::Fill,
        ScaleMode::FitSource,
        ScaleMode::Stretch,
        ScaleMode::Native,
    ];

    /// The GPUI fit this mode corresponds to.
    pub fn object_fit(self) -> ObjectFit {
        match self {
            ScaleMode::Fit => ObjectFit::Contain,
            ScaleMode::Fill => ObjectFit::Cover,
            ScaleMode::FitSource => ObjectFit::ScaleDown,
            ScaleMode::Stretch => ObjectFit::Fill,
            ScaleMode::Native => ObjectFit::None,
        }
    }

    /// Short label for a menu.
    pub fn label(self) -> String {
        match self {
            ScaleMode::Fit => tsukimi_platform::i18n::t("Fit"),
            ScaleMode::Fill => tsukimi_platform::i18n::t("Fill"),
            ScaleMode::FitSource => tsukimi_platform::i18n::t("Fit (no upscale)"),
            ScaleMode::Stretch => tsukimi_platform::i18n::t("Stretch"),
            ScaleMode::Native => tsukimi_platform::i18n::t("Native size"),
        }
    }

    /// Cycles to the next mode, for a keyboard shortcut.
    pub fn next(self) -> Self {
        match self {
            ScaleMode::Fit => ScaleMode::Fill,
            ScaleMode::Fill => ScaleMode::FitSource,
            ScaleMode::FitSource => ScaleMode::Stretch,
            ScaleMode::Stretch => ScaleMode::Native,
            ScaleMode::Native => ScaleMode::Fit,
        }
    }

    /// The rectangle the video actually covers inside `bounds`.
    ///
    /// The overlay (danmaku, controls) needs this rather than the raw element
    /// bounds, so comments sit over the picture instead of over the bars.
    pub fn video_bounds(self, bounds: Bounds<Pixels>, frame: Size<DevicePixels>) -> Bounds<Pixels> {
        if frame.width.0 <= 0 || frame.height.0 <= 0 {
            return bounds;
        }
        self.object_fit().get_bounds(bounds, frame)
    }
}

/// Packs BGRA bytes, from an mpv frame, into a [`RenderImage`].
///
/// Returns `None` for a degenerate frame (zero dimensions, or a byte count that
/// does not match `width * height * 4`): `ImageBuffer::from_raw` refuses both,
/// and a mismatched buffer would otherwise paint garbage.
///
/// The bytes are *not* swizzled — see the module documentation for why that is
/// correct rather than an oversight.
pub fn frame_to_render_image(frame: &VideoFrame) -> Option<Arc<RenderImage>> {
    let (width, height) = (frame.width, frame.height);
    let expected = (width as usize)
        .checked_mul(height as usize)
        .and_then(|pixels| pixels.checked_mul(4))?;

    if expected == 0 || frame.bgra.len() != expected {
        tracing::warn!(
            target: "tsukimi::media",
            expected,
            actual = frame.bgra.len(),
            width,
            height,
            "video frame has an unexpected byte length; dropping it"
        );
        return None;
    }

    // One memcpy. Neither side can donate an allocation: see the module docs.
    let pixels: Vec<u8> = frame.bgra.to_vec();

    // `from_raw` re-checks `width * height * 4 == pixels.len()`; that invariant
    // was established above, so the `Option` is only being acknowledged.
    let buffer = ImageBuffer::<Rgba<u8>, Vec<u8>>::from_raw(width, height, pixels)?;
    Some(Arc::new(RenderImage::new([Frame::new(buffer)])))
}

/// The painted video element for one frame, or a placeholder when there is none.
///
/// A free function rather than a view so the player can keep the picture and the
/// danmaku overlay in one element tree, which is what keeps the overlay's
/// coordinates in the same space as the picture.
pub fn video_element(
    image: Option<Arc<RenderImage>>, scale: ScaleMode, background: Hsla,
) -> AnyElement {
    let mut container = div().size_full().bg(background).flex().overflow_hidden();

    container = match image {
        // `object_fit` gives the letterbox: the element keeps the full bounds and
        // GPUI centres the picture inside them, so a mismatched aspect ratio
        // shows bars rather than a distorted frame.
        Some(image) => container.child(
            img(ImageSource::Render(image))
                .size_full()
                .object_fit(scale.object_fit()),
        ),
        None => container.child(no_video_placeholder()),
    };

    container.into_any_element()
}

/// Shown before the first decoded frame arrives.
fn no_video_placeholder() -> AnyElement {
    div()
        .size_full()
        .flex()
        .items_center()
        .justify_center()
        .child(
            div()
                .text_color(white().opacity(0.35))
                .text_size(px(13.0))
                .child(tsukimi_platform::i18n::t("No video")),
        )
        .into_any_element()
}

/// Bars painted under the video when it is letterboxed.
///
/// GPUI's `img` element does not fill the letterbox area, so the container's own
/// background shows through. This is that background, as a function so callers
/// agree on it.
pub fn letterbox_color() -> Hsla {
    // Deliberately not the theme background: a video letterbox is black in every
    // player, in both themes, so the bars do not compete with the picture.
    transparent_black()
}

/// Helper the player uses to keep origin maths readable.
pub fn zero_origin() -> Bounds<Pixels> {
    Bounds {
        origin: point(px(0.0), px(0.0)),
        size: Size::default(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::size;

    #[test]
    fn encoding_preserves_byte_order() {
        // One pixel with distinguishable channels: B=1, G=2, R=3, A=4.
        let frame = VideoFrame {
            width: 1,
            height: 1,
            bgra: vec![1u8, 2, 3, 4].into(),
            timestamp: None,
        };

        let image = frame_to_render_image(&frame).expect("frame must encode");

        // The whole point of this module: byte 0 stays blue. If this assertion
        // ever needs changing, someone has added a swizzle that must not be here.
        assert_eq!(
            image.as_bytes(0),
            Some(&[1u8, 2, 3, 4][..]),
            "BGRA must pass through unswizzled"
        );
        assert_eq!(
            image.size(0),
            size(DevicePixels(1), DevicePixels(1)),
            "the shaped image must keep the frame dimensions"
        );
    }

    #[test]
    fn a_shared_buffer_still_encodes_correctly() {
        // Force the copying path: hold a second reference so `try_unwrap` fails.
        let frame = VideoFrame {
            width: 2,
            height: 1,
            bgra: vec![9u8, 8, 7, 6, 5, 4, 3, 2].into(),
            timestamp: None,
        };
        let held = frame.bgra.clone();
        let image = frame_to_render_image(&frame).expect("frame must encode");

        assert_eq!(image.as_bytes(0), Some(&[9u8, 8, 7, 6, 5, 4, 3, 2][..]));
        assert_eq!(held.len(), 8, "the source buffer must be left intact");
    }

    #[test]
    fn rejects_a_short_buffer() {
        let frame = VideoFrame {
            width: 4,
            height: 4,
            bgra: vec![0u8; 10].into(),
            timestamp: None,
        };
        assert!(frame_to_render_image(&frame).is_none());
    }

    #[test]
    fn rejects_a_zero_sized_frame() {
        let frame = VideoFrame {
            width: 0,
            height: 0,
            bgra: Vec::new().into(),
            timestamp: None,
        };
        assert!(frame_to_render_image(&frame).is_none());
    }

    #[test]
    fn scale_modes_map_to_object_fit() {
        // `ObjectFit` derives neither `PartialEq` nor `Debug`, so compare through
        // `matches!` rather than asserting equality on the enum.
        assert!(matches!(ScaleMode::Fit.object_fit(), ObjectFit::Contain));
        assert!(matches!(ScaleMode::Fill.object_fit(), ObjectFit::Cover));
        assert!(matches!(
            ScaleMode::FitSource.object_fit(),
            ObjectFit::ScaleDown
        ));
        assert!(matches!(ScaleMode::Stretch.object_fit(), ObjectFit::Fill));
        assert!(matches!(ScaleMode::Native.object_fit(), ObjectFit::None));
    }

    #[test]
    fn cycling_visits_every_mode_and_returns() {
        let mut mode = ScaleMode::Fit;
        let mut seen = Vec::new();
        for _ in 0..ScaleMode::ALL.len() {
            seen.push(mode);
            mode = mode.next();
        }
        assert_eq!(mode, ScaleMode::Fit, "the cycle must return to the start");
        assert_eq!(seen.len(), ScaleMode::ALL.len());
    }

    #[test]
    fn contain_letterboxes_a_wide_video_in_a_square_window() {
        let bounds = Bounds {
            origin: point(px(0.), px(0.)),
            size: size(px(1000.), px(1000.)),
        };
        let video =
            ScaleMode::Fit.video_bounds(bounds, size(DevicePixels(1920), DevicePixels(800)));
        // 1920x800 into 1000x1000: width-bound, so full width and a shorter box.
        assert!((f32::from(video.size.width) - 1000.0).abs() < 0.01);
        assert!((f32::from(video.size.height) - 416.666).abs() < 1.0);
        assert!(
            (f32::from(video.origin.y) - 291.666).abs() < 1.0,
            "must be vertically centred, got {}",
            f32::from(video.origin.y)
        );
    }

    #[test]
    fn cover_fills_a_square_window_from_a_wide_video() {
        let bounds = Bounds {
            origin: point(px(0.), px(0.)),
            size: size(px(1000.), px(1000.)),
        };
        let video =
            ScaleMode::Fill.video_bounds(bounds, size(DevicePixels(1920), DevicePixels(800)));
        assert!(
            (f32::from(video.size.width) - 2400.0).abs() < 1.0,
            "must overflow sideways"
        );
        assert!((f32::from(video.size.height) - 1000.0).abs() < 0.01);
    }

    #[test]
    fn a_zero_frame_size_falls_back_to_the_whole_surface() {
        let bounds = Bounds {
            origin: point(px(5.), px(7.)),
            size: size(px(100.), px(50.)),
        };
        assert_eq!(ScaleMode::Fit.video_bounds(bounds, Size::default()), bounds);
    }
}
