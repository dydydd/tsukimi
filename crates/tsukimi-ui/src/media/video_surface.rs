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
//! # Ownership
//!
//! The background pump moves an owned `image::Frame` from `MpvPlayer::pump_image`
//! directly into GPUI. This removes a full BGRA copy in the application. The
//! software render target is still in host memory and wgpu uploads it to the atlas.
//! Only synchronous callers sharing a [`VideoFrame`] need the copy below.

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

    // The shared sink keeps its own copy for other readers.
    let pixels: Vec<u8> = frame.bgra.to_vec();

    // `from_raw` re-checks `width * height * 4 == pixels.len()`; that invariant
    // was established above, so the `Option` is only being acknowledged.
    let buffer = ImageBuffer::<Rgba<u8>, Vec<u8>>::from_raw(width, height, pixels)?;
    Some(Arc::new(RenderImage::new([Frame::new(buffer)])))
}

/// Smallest edge a downscaled render target may have, so a degenerate window
/// cannot ask the scaler for a useless size.
const MIN_RENDER_EDGE: u32 = 16;

/// The size the software renderer should produce, or `None` for the source's own
/// size.
///
/// A 4K source shown in a 1080p window costs a 33 MiB upload per frame for pixels
/// the display cannot show. When the picture is *fitted*, the renderer can be
/// asked for exactly the physical size the picture occupies, which is a
/// proportional downscale of the source: the aspect ratio, the visible rectangle
/// and the number of screen pixels are all unchanged, and the conversion and
/// upload shrink in proportion.
///
/// Returns `None` — i.e. "render at the source size" — when:
///
/// * the mode crops, stretches or shows the source at its own size
///   ([`ScaleMode::Fill`], [`ScaleMode::Stretch`], [`ScaleMode::Native`]), where
///   the displayed pixels do not correspond to a proportional shrink;
/// * the source already fits the area, so there is nothing to save;
/// * either size is degenerate, or the result would be smaller than
///   [`MIN_RENDER_EDGE`].
///
/// `area` is the picture rectangle in *physical* pixels, which is what makes the
/// downscaled frame land on the screen at a 1:1 pixel ratio.
pub fn render_target(source: (u32, u32), area: (u32, u32), mode: ScaleMode) -> Option<(u32, u32)> {
    let (source_width, source_height) = source;
    let (area_width, area_height) = area;
    if !matches!(mode, ScaleMode::Fit | ScaleMode::FitSource) {
        return None;
    }
    if source_width < MIN_RENDER_EDGE
        || source_height < MIN_RENDER_EDGE
        || area_width == 0
        || area_height == 0
    {
        return None;
    }

    // The factor `Contain` would apply, clamped to 1 so a small source is never
    // upscaled into a larger buffer.
    let factor = (f64::from(area_width) / f64::from(source_width))
        .min(f64::from(area_height) / f64::from(source_height));
    if !factor.is_finite() || factor >= 1.0 {
        return None;
    }

    // One factor for both axes keeps the aspect ratio; rounding each edge
    // independently would shift it by up to half a pixel.
    let width = (f64::from(source_width) * factor).round() as u32;
    let height = (f64::from(source_height) * factor).round() as u32;
    if width < MIN_RENDER_EDGE || height < MIN_RENDER_EDGE {
        return None;
    }
    Some((width.min(source_width), height.min(source_height)))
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
    use tsukimi_mpv::FrameBytes;

    #[test]
    fn encoding_preserves_byte_order() {
        // One pixel with distinguishable channels: B=1, G=2, R=3, A=4.
        let frame = VideoFrame {
            width: 1,
            height: 1,
            bgra: Arc::new(FrameBytes::from(vec![1u8, 2, 3, 4])),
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
            bgra: Arc::new(FrameBytes::from(vec![9u8, 8, 7, 6, 5, 4, 3, 2])),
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
            bgra: Arc::new(FrameBytes::from(vec![0u8; 10])),
            timestamp: None,
        };
        assert!(frame_to_render_image(&frame).is_none());
    }

    #[test]
    fn rejects_a_zero_sized_frame() {
        let frame = VideoFrame {
            width: 0,
            height: 0,
            bgra: Arc::new(FrameBytes::from(Vec::new())),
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
    fn a_4k_source_is_targeted_at_the_physical_picture_size() {
        // 3840x2160 into a 1920x1080 physical rectangle: half size, same aspect.
        assert_eq!(
            render_target((3840, 2160), (1920, 1080), ScaleMode::Fit),
            Some((1920, 1080))
        );
        // Letterboxed: a 21:9 film in a 16:9 window is height-bound.
        assert_eq!(
            render_target((3840, 1600), (1920, 1080), ScaleMode::Fit),
            Some((1920, 800))
        );
    }

    #[test]
    fn the_target_keeps_the_source_aspect_ratio() {
        let (width, height) = render_target((1920, 1080), (1000, 1000), ScaleMode::Fit)
            .expect("a downscale is needed");
        let source = 1920.0 / 1080.0;
        let target = f64::from(width) / f64::from(height);
        assert!(
            (source - target).abs() < 0.01,
            "aspect {source} became {target}"
        );
    }

    #[test]
    fn a_source_that_already_fits_is_not_scaled() {
        assert_eq!(
            render_target((1920, 1080), (1920, 1080), ScaleMode::Fit),
            None
        );
        assert_eq!(
            render_target((1280, 720), (1920, 1080), ScaleMode::Fit),
            None
        );
        assert_eq!(
            render_target((1280, 720), (1920, 1080), ScaleMode::FitSource),
            None,
            "FitSource must never buffer an upscaled copy"
        );
    }

    #[test]
    fn modes_that_crop_or_ignore_the_aspect_are_left_alone() {
        for mode in [ScaleMode::Fill, ScaleMode::Stretch, ScaleMode::Native] {
            assert_eq!(
                render_target((3840, 2160), (1920, 1080), mode),
                None,
                "{mode:?} must render at the source size"
            );
        }
    }

    #[test]
    fn degenerate_sizes_produce_no_target() {
        assert_eq!(render_target((0, 0), (1920, 1080), ScaleMode::Fit), None);
        assert_eq!(render_target((1920, 1080), (0, 0), ScaleMode::Fit), None);
        assert_eq!(render_target((10, 10), (5, 5), ScaleMode::Fit), None);
        // A window so small the scaler would cost more than it saves.
        assert_eq!(render_target((1920, 1080), (8, 8), ScaleMode::Fit), None);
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
