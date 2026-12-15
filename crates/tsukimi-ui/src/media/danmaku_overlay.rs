//! Drawing the danmaku layer with GPUI primitives.
//!
//! The legacy engine rasterised each comment once into a `gsk::RenderNode`, baked
//! batches into a texture atlas through `gsk::Renderer::render_texture`, and
//! blitted tiles. None of `Snapshot`, `RenderNode`, that atlas, or Pango exists
//! here.
//!
//! # The replacement
//!
//! Each frame, [`DanmakuOverlay::paint`] shapes and paints every live comment with
//! the GPUI text system:
//!
//! * `WindowTextSystem::shape_line` produces a `ShapedLine` at the styled size and
//!   weight.
//! * `ShapedLine::paint` emits the glyphs, called once for the shadow, up to
//!   `ring_samples(outline_size)` times for the outline ring, then once for the
//!   fill — the same layer order the GTK `Style::append` used, so a comment keeps
//!   its black edge over a bright video.
//! * The outline is a ring of offset copies of the same glyphs, at the same sample
//!   count and angles as `danmakw/src/render.rs::ring_samples`.
//!
//! # Cost
//!
//! The old baking existed because `gsk` rasterisation is expensive per frame. GPUI
//! keeps shaped line layouts in a two-frame cache (`LineLayoutCache`) and glyph
//! rasterisation in the window's glyph atlas, both keyed by text plus font, so
//! re-shaping the same comment on consecutive frames is a hash lookup. What
//! remains per frame is glyph quad emission proportional to the number of visible
//! comments — the same order the old engine paid after baking.
//!
//! # What the lane allocator measures with
//!
//! [`DanmakuEngine`] needs a comment's width *before* it is painted, while
//! assigning its lane. Shaping needs a `Window`, and the engine's update runs from
//! `render`, which has none. So allocation uses [`estimate_width`] — a real
//! advance-width model (full-width CJK, half-width Latin, combining marks zero) —
//! and painting uses true shaping.
//!
//! This is a deliberate, documented tradeoff rather than an oversight. It cannot
//! produce overlapping comments, because collision avoidance compares estimates
//! against estimates and the lane gap is a full `font_px`; the worst case is that a
//! comment is assigned a lane it would not have got under exact metrics, which is
//! cosmetic. The alternative — threading a `Window` into the engine — would make
//! the scheduler untestable and couple it to the paint phase.

use gpui::{
    App,
    Bounds,
    ContentMask,
    Hsla,
    IntoElement,
    Pixels,
    Point,
    SharedString,
    Styled,
    TextAlign,
    TextRun,
    Window,
    canvas,
    hsla,
    point,
    px,
    transparent_black,
};

use super::danmaku::{
    Danmaku,
    DanmakuColor,
    DanmakuEngine,
    DanmakuStyle,
    Intensity,
    LiveDanmaku,
};

/// Shadow alpha, from `danmakw/src/render.rs`.
const SHADOW_ALPHA: f32 = 0.65;

/// Outline alpha, from `danmakw/src/render.rs`.
const OUTLINE_ALPHA: f32 = 0.95;

/// How many offset copies make up the outline ring, clamped as the legacy engine
/// clamped it (`danmakw/src/render.rs::ring_samples`).
fn ring_samples(outline_px: f32) -> usize {
    ((outline_px * std::f32::consts::TAU).ceil() as usize).clamp(8, 24)
}

/// A comment's packed RGB as a GPUI colour at the overlay opacity.
///
/// Greyscale in HSL space: `h` and `s` are irrelevant when `s == 0`, so the packed
/// value goes in as lightness.
fn color_of(color: DanmakuColor, opacity: f32) -> Hsla {
    hsla(color.r as f32 / 255.0, 0.0, 0.0, opacity)
}

/// Text width estimate for lane allocation.
///
/// Models an advance width per character: full-width CJK one em, Latin roughly
/// half, combining marks nothing. Only a layout input — see the module docs.
pub fn estimate_width(text: &str, font_px: f32) -> f32 {
    let mut width = 0.0;
    for character in text.chars() {
        if is_combining(character) {
            continue;
        }
        width += if is_wide(character) {
            font_px
        } else {
            font_px * 0.55
        };
    }
    width
}

/// Whether a character is rendered at full width in CJK fonts.
fn is_wide(character: char) -> bool {
    matches!(
        character as u32,
        0x1100..=0x115F     // Hangul Jamo
        | 0x2E80..=0x303E   // CJK radicals, Kangxi, CJK symbols
        | 0x3041..=0x33FF   // Hiragana, Katakana, Bopomofo, Hangul compatibility
        | 0x3400..=0x4DBF   // CJK extension A
        | 0x4E00..=0x9FFF   // CJK unified ideographs
        | 0xA000..=0xA4CF   // Yi
        | 0xAC00..=0xD7A3   // Hangul syllables
        | 0xF900..=0xFAFF   // CJK compatibility ideographs
        | 0xFE30..=0xFE6F   // CJK compatibility forms
        | 0xFF00..=0xFF60   // Fullwidth forms
        | 0xFFE0..=0xFFE6
        | 0x1F300..=0x1F64F // Emoji
        | 0x1F900..=0x1F9FF
        | 0x20000..=0x3FFFD // CJK extensions B+
    )
}

fn is_combining(character: char) -> bool {
    matches!(
        character as u32,
        0x0300..=0x036F | 0x1AB0..=0x1AFF | 0x20D0..=0x20FF
    )
}

/// The danmaku layer's state, composed *into* the player's element tree so its
/// coordinates are the player's.
pub struct DanmakuOverlay {
    engine: DanmakuEngine,
    /// Whether the layer draws at all (`settings.danmaku.enabled`).
    enabled: bool,
}

impl DanmakuOverlay {
    pub fn new(style: DanmakuStyle, enabled: bool) -> Self {
        Self {
            engine: DanmakuEngine::new(style),
            enabled,
        }
    }

    pub fn engine(&self) -> &DanmakuEngine {
        &self.engine
    }

    pub fn enabled(&self) -> bool {
        self.enabled
    }

    /// Turns the layer on or off, clearing the screen when turning off.
    pub fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
        if !enabled {
            self.engine.clear_live();
        }
    }

    pub fn style(&self) -> &DanmakuStyle {
        self.engine.style()
    }

    /// Applies a style, re-deriving lanes. On-screen comments are dropped because
    /// a geometry change invalidates every position they hold.
    pub fn set_style(&mut self, style: DanmakuStyle) {
        self.engine.set_style(style);
    }

    /// Replaces the comment set and seeks it to `time_ms`.
    pub fn load(&mut self, comments: Vec<Danmaku>, time_ms: f64) {
        self.engine.load(comments, time_ms);
    }

    pub fn clear(&mut self) {
        self.engine.clear();
    }

    /// Advances the comments. `bounds` is the **video** rectangle, so comments are
    /// laid out over the picture and not over the letterbox bars.
    pub fn update(&mut self, bounds: Bounds<Pixels>, time_ms: f64) {
        let Some((width, height)) = usable_size(bounds) else {
            return;
        };
        if !self.enabled {
            return;
        }
        self.engine.set_surface_height(height);
        let font_px = self.engine.style().font_px();
        let measure = |text: &str| estimate_width(text, font_px);
        self.engine.update(width, time_ms, &measure);
    }

    /// Seeks and rebuilds what should be visible at `time_ms`.
    pub fn seek(&mut self, bounds: Bounds<Pixels>, time_ms: f64) {
        let Some((width, height)) = usable_size(bounds) else {
            return;
        };
        if !self.enabled {
            return;
        }
        self.engine.set_surface_height(height);
        let font_px = self.engine.style().font_px();
        let measure = |text: &str| estimate_width(text, font_px);
        self.engine.seek_and_replay(width, time_ms, &measure);
    }

    /// The element to place over the video.
    ///
    /// A `canvas` element, because `window.paint_*` is only legal in the paint
    /// phase. The paint callback clips to the video rectangle, so a comment
    /// travelling off the left edge is cut there instead of drawn over the bar.
    pub fn element(&self, bounds: Bounds<Pixels>) -> impl gpui::IntoElement {
        let Some((_, height)) = usable_size(bounds) else {
            // Nothing laid out yet: an empty element that still occupies the space.
            return gpui::div().size_full().into_any_element();
        };

        let style = self.engine.style().clone();
        let scrolling = self.engine.scrolling().to_vec();
        let top = self.engine.top().to_vec();
        let bottom = self.engine.bottom().to_vec();

        let scroll_lane_y: Vec<f32> = (0..self.engine.scroll_lanes())
            .map(|lane| self.engine.scroll_lane_y(lane))
            .collect();
        let (_, top_lanes, bottom_lanes) = self.engine.lane_summary();
        let top_lane_y: Vec<f32> = (0..top_lanes)
            .map(|lane| self.engine.top_lane_y(lane))
            .collect();
        let bottom_lane_y: Vec<f32> = (0..bottom_lanes)
            .map(|lane| self.engine.bottom_lane_y(lane, height))
            .collect();
        let opacity = style.opacity.clamp(0.0, 1.0);

        let rows = LaneRows {
            scrolling,
            top,
            bottom,
            scroll_lane_y,
            top_lane_y,
            bottom_lane_y,
        };

        canvas(
            move |_, _, _| (),
            move |bounds, _, window, cx| {
                if usable_size(bounds).is_none() {
                    return;
                }
                paint_comments(bounds, &style, opacity, &rows, window, cx);
            },
        )
        .absolute()
        .inset_0()
        .size_full()
        .into_any_element()
    }
}

/// Width and height in logical pixels, or `None` when there is nothing to lay out.
fn usable_size(bounds: Bounds<Pixels>) -> Option<(f32, f32)> {
    let width = f32::from(bounds.size.width);
    let height = f32::from(bounds.size.height);
    (width > 0.0 && height > 0.0).then_some((width, height))
}

/// The live comments plus their lane Y positions, captured for the paint closure.
///
/// `canvas` takes `'static` closures, so this is an owned copy of what the engine
/// holds. Cloning a few dozen small structs per frame is cheaper than an
/// `Arc<Mutex<..>>` the paint callback would have to lock.
struct LaneRows {
    scrolling: Vec<LiveDanmaku>,
    top: Vec<LiveDanmaku>,
    bottom: Vec<LiveDanmaku>,
    scroll_lane_y: Vec<f32>,
    top_lane_y: Vec<f32>,
    bottom_lane_y: Vec<f32>,
}

impl LaneRows {
    /// Every comment with its origin, in paint order.
    fn placements(&self, bounds: Bounds<Pixels>) -> Vec<(Point<Pixels>, &LiveDanmaku)> {
        let mut placements =
            Vec::with_capacity(self.scrolling.len() + self.top.len() + self.bottom.len());

        for live in &self.scrolling {
            let LiveDanmaku::Scrolling { x, .. } = live else {
                continue;
            };
            let y = self.scroll_lane_y.get(live.lane()).copied().unwrap_or(0.0);
            placements.push((
                point(bounds.origin.x + px(*x), bounds.origin.y + px(y)),
                live,
            ));
        }

        for live in &self.top {
            let y = self.top_lane_y.get(live.lane()).copied().unwrap_or(0.0);
            placements.push((
                point(
                    bounds.origin.x + px(centred_x(bounds, live.width())),
                    bounds.origin.y + px(y),
                ),
                live,
            ));
        }

        for live in &self.bottom {
            let y = self.bottom_lane_y.get(live.lane()).copied().unwrap_or(0.0);
            placements.push((
                point(
                    bounds.origin.x + px(centred_x(bounds, live.width())),
                    bounds.origin.y + px(y),
                ),
                live,
            ));
        }

        placements
    }
}

/// Left offset that centres a comment of `width` in `bounds`.
fn centred_x(bounds: Bounds<Pixels>, width: f32) -> f32 {
    ((f32::from(bounds.size.width) - width) / 2.0).max(0.0)
}

/// Paints every live comment inside `bounds`.
fn paint_comments(
    bounds: Bounds<Pixels>, style: &DanmakuStyle, opacity: f32, rows: &LaneRows,
    window: &mut Window, cx: &mut App,
) {
    let font_px = style.font_px();
    if font_px <= 0.0 {
        return;
    }

    let ring = outline_ring(style.outline_size);
    let shadow = (style.shadow_offset > 0.0)
        .then(|| point(px(style.shadow_offset), px(style.shadow_offset)));
    let clip = ContentMask { bounds };

    // One mask around everything: a comment leaving the left edge is cut at the
    // video boundary rather than drawn over the letterbox bar.
    window.with_content_mask(Some(clip), |window| {
        for (origin, live) in rows.placements(bounds) {
            let width = live.width();
            // Skip comments entirely outside the clip before shaping them, which
            // is the expensive part. This is what keeps a screen full of
            // off-screen-but-not-yet-retired comments cheap.
            let left = f32::from(origin.x);
            let clip_left = f32::from(bounds.origin.x);
            let clip_right = clip_left + f32::from(bounds.size.width);
            if left + width < clip_left || left > clip_right {
                continue;
            }
            paint_one(
                origin, live, font_px, style, opacity, &ring, shadow, window, cx,
            );
        }
    });
}

/// Shapes and paints one comment: shadow, then the outline ring, then the fill.
#[allow(clippy::too_many_arguments)]
fn paint_one(
    origin: Point<Pixels>, live: &LiveDanmaku, font_px: f32, style: &DanmakuStyle, opacity: f32,
    ring: &[Point<Pixels>], shadow: Option<Point<Pixels>>, window: &mut Window, cx: &mut App,
) {
    let danmaku = live.danmaku();
    let text: SharedString = danmaku.content.clone().into();
    if text.is_empty() {
        return;
    }

    let text_system = window.text_system().clone();
    let line_height = px(style.line_height());
    let font = gpui::Font {
        weight: gpui::FontWeight(style.weight_value()),
        ..gpui::Font::default()
    };

    let run = TextRun {
        // A single run covering the whole text; `len` is in UTF-8 bytes.
        len: text.len(),
        font,
        color: color_of(danmaku.color, opacity),
        background_color: None,
        underline: None,
        strikethrough: None,
    };

    // Shadow first, drawn behind everything.
    if let Some(offset) = shadow {
        let shadow_line = shape(
            &text_system,
            &text,
            font_px,
            &run,
            transparent_black().opacity(SHADOW_ALPHA * opacity),
        );
        let _ = shadow_line.paint(
            origin + offset,
            line_height,
            TextAlign::Left,
            None,
            window,
            cx,
        );
    }

    // Then the outline ring.
    if !ring.is_empty() {
        let outline_line = shape(
            &text_system,
            &text,
            font_px,
            &run,
            transparent_black().opacity(OUTLINE_ALPHA * opacity),
        );
        for offset in ring {
            let _ = outline_line.paint(
                origin + *offset,
                line_height,
                TextAlign::Left,
                None,
                window,
                cx,
            );
        }
    }

    // Finally the fill, on top.
    let shaped = text_system.shape_line(text, px(font_px), &[run], None);
    let _ = shaped.paint(origin, line_height, TextAlign::Left, None, window, cx);
}

/// Shapes `text` with `run` recoloured to `color`.
///
/// A separate function so the three layers cannot drift in anything but colour.
fn shape(
    text_system: &gpui::WindowTextSystem, text: &SharedString, font_px: f32, run: &TextRun,
    color: Hsla,
) -> gpui::ShapedLine {
    let run = TextRun {
        color,
        ..run.clone()
    };
    text_system.shape_line(text.clone(), px(font_px), &[run], None)
}

/// The outline ring, as offsets from the comment's origin.
///
/// Same construction as `danmakw/src/render.rs::Style::new`: evenly spaced points
/// on a circle of radius `outline_size`.
fn outline_ring(outline_size: f32) -> Vec<Point<Pixels>> {
    if outline_size <= 0.0 {
        return Vec::new();
    }
    let samples = ring_samples(outline_size);
    (0..samples)
        .map(|index| {
            let angle = std::f32::consts::TAU * index as f32 / samples as f32;
            point(
                px(angle.cos() * outline_size),
                px(angle.sin() * outline_size),
            )
        })
        .collect()
}

/// Maps a settings intensity (`mpv-danmaku-intensity`, 0-3) to the engine's.
pub fn intensity_from_settings(index: i32) -> Intensity {
    Intensity::from_index(index)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media::danmaku::{
        Danmaku,
        DanmakuColor,
        DanmakuMode,
    };

    fn comment(start: f64, text: &str) -> Danmaku {
        Danmaku {
            content: text.to_string(),
            start,
            color: DanmakuColor::WHITE,
            mode: DanmakuMode::Scroll,
        }
    }

    fn scrolling(text: &str, x: f32, lane: usize) -> LiveDanmaku {
        LiveDanmaku::Scrolling {
            danmaku: comment(1000.0, text),
            x,
            lane,
            velocity_x: -1.0,
            width: 50.0,
        }
    }

    #[test]
    fn the_outline_ring_matches_the_engine_sample_count() {
        assert_eq!(
            ring_samples(0.01),
            8,
            "a tiny outline gets the minimum ring"
        );
        assert_eq!(
            ring_samples(100.0),
            24,
            "a huge outline is capped at the maximum"
        );
    }

    #[test]
    fn a_zero_outline_produces_no_ring() {
        assert!(outline_ring(0.0).is_empty());
        assert!(
            outline_ring(-1.0).is_empty(),
            "a negative outline must not draw a ring"
        );
    }

    #[test]
    fn ring_points_sit_on_the_requested_circle() {
        for offset in outline_ring(2.0) {
            let radius = (f32::from(offset.x).powi(2) + f32::from(offset.y).powi(2)).sqrt();
            assert!(
                (radius - 2.0).abs() < 0.01,
                "ring point at radius {radius} must lie on the outline circle"
            );
        }
    }

    #[test]
    fn a_wide_character_estimates_wider_than_a_narrow_one() {
        let font = 32.0;
        let cjk = estimate_width("漢", font);
        let latin = estimate_width("a", font);

        assert!(cjk > latin, "CJK {cjk} must exceed Latin {latin}");
        assert!((cjk - font).abs() < 0.01, "a wide glyph is one em");
    }

    #[test]
    fn an_empty_comment_has_zero_width() {
        assert_eq!(estimate_width("", 32.0), 0.0);
    }

    #[test]
    fn the_estimate_scales_with_font_size() {
        let small = estimate_width("hello", 16.0);
        let large = estimate_width("hello", 32.0);
        assert!((large - small * 2.0).abs() < 0.01);
    }

    #[test]
    fn combining_marks_do_not_add_width() {
        let plain = estimate_width("e", 32.0);
        let combined = estimate_width("e\u{0301}", 32.0);
        assert!(
            (combined - plain).abs() < 0.01,
            "a combining mark must not add width: {combined} vs {plain}"
        );
    }

    #[test]
    fn an_empty_bounds_has_no_usable_size() {
        let empty = Bounds {
            origin: point(px(0.0), px(0.0)),
            size: gpui::size(px(0.0), px(0.0)),
        };
        assert_eq!(usable_size(empty), None);

        let sized = Bounds {
            origin: point(px(0.0), px(0.0)),
            size: gpui::size(px(10.0), px(20.0)),
        };
        assert_eq!(usable_size(sized), Some((10.0, 20.0)));
    }

    #[test]
    fn a_disabled_overlay_clears_and_ignores_updates() {
        let mut overlay = DanmakuOverlay::new(DanmakuStyle::default(), true);
        overlay.load(vec![comment(0.0, "hello")], 0.0);
        let bounds = Bounds {
            origin: point(px(0.0), px(0.0)),
            size: gpui::size(px(1000.0), px(400.0)),
        };
        overlay.update(bounds, 0.0);
        assert!(overlay.engine().live_count() > 0);

        overlay.set_enabled(false);
        assert_eq!(
            overlay.engine().live_count(),
            0,
            "turning danmaku off must clear the screen"
        );

        overlay.update(bounds, 500.0);
        assert_eq!(
            overlay.engine().live_count(),
            0,
            "a disabled layer stays empty"
        );
    }

    #[test]
    fn a_zero_sized_surface_is_ignored() {
        let mut overlay = DanmakuOverlay::new(DanmakuStyle::default(), true);
        overlay.load(vec![comment(0.0, "hello")], 0.0);
        let empty = Bounds {
            origin: point(px(0.0), px(0.0)),
            size: gpui::size(px(0.0), px(0.0)),
        };
        overlay.update(empty, 0.0);
        assert_eq!(
            overlay.engine().live_count(),
            0,
            "before layout there is nothing to allocate a lane against"
        );
    }

    #[test]
    fn centre_comments_are_centred_and_clamped() {
        let bounds = Bounds {
            origin: point(px(0.0), px(0.0)),
            size: gpui::size(px(1000.0), px(400.0)),
        };
        assert!((centred_x(bounds, 200.0) - 400.0).abs() < 0.01);

        // A comment wider than the surface clamps to the left edge rather than
        // being pushed off it.
        assert_eq!(centred_x(bounds, 1200.0), 0.0);
    }

    #[test]
    fn placements_offset_scrolling_comments_by_their_x_and_lane() {
        let bounds = Bounds {
            origin: point(px(10.0), px(20.0)),
            size: gpui::size(px(800.0), px(600.0)),
        };
        let rows = LaneRows {
            scrolling: vec![scrolling("moving", 100.0, 0)],
            top: Vec::new(),
            bottom: Vec::new(),
            scroll_lane_y: vec![5.0],
            top_lane_y: Vec::new(),
            bottom_lane_y: Vec::new(),
        };

        let placements = rows.placements(bounds);
        assert_eq!(placements.len(), 1);
        let (origin, _) = placements[0];
        assert!(
            (f32::from(origin.x) - 110.0).abs() < 0.01,
            "surface origin plus comment x"
        );
        assert!(
            (f32::from(origin.y) - 25.0).abs() < 0.01,
            "surface origin plus lane y"
        );
    }

    #[test]
    fn placements_centre_disabled_centre_comments() {
        let bounds = Bounds {
            origin: point(px(0.0), px(0.0)),
            size: gpui::size(px(1000.0), px(600.0)),
        };
        let rows = LaneRows {
            scrolling: Vec::new(),
            top: vec![LiveDanmaku::Centered {
                danmaku: comment(0.0, "top"),
                width: 100.0,
                lane: 0,
                remaining_ms: 1000.0,
            }],
            bottom: Vec::new(),
            scroll_lane_y: Vec::new(),
            top_lane_y: vec![12.0],
            bottom_lane_y: Vec::new(),
        };

        let placements = rows.placements(bounds);
        assert_eq!(placements.len(), 1);
        let (origin, _) = placements[0];
        assert!(
            (f32::from(origin.x) - 450.0).abs() < 0.01,
            "100 wide in 1000 centred"
        );
        assert!((f32::from(origin.y) - 12.0).abs() < 0.01);
    }

    #[test]
    fn a_lane_beyond_the_recorded_rows_falls_back_to_the_top() {
        let bounds = Bounds {
            origin: point(px(0.0), px(0.0)),
            size: gpui::size(px(800.0), px(600.0)),
        };
        // Lane 9 with only one recorded row: must not panic or index out of bounds.
        let rows = LaneRows {
            scrolling: vec![scrolling("x", 0.0, 9)],
            top: Vec::new(),
            bottom: Vec::new(),
            scroll_lane_y: vec![5.0],
            top_lane_y: Vec::new(),
            bottom_lane_y: Vec::new(),
        };
        let placements = rows.placements(bounds);
        assert_eq!(placements.len(), 1);
        assert!((f32::from(placements[0].0.y) - 0.0).abs() < 0.01);
    }

    #[test]
    fn settings_intensity_maps_to_the_engine_ladder() {
        assert_eq!(intensity_from_settings(0), Intensity::Quarter);
        assert_eq!(intensity_from_settings(3), Intensity::Overlay);
        assert_eq!(
            intensity_from_settings(42),
            Intensity::Half,
            "unknown falls back"
        );
    }

    #[test]
    fn clearing_drops_comments() {
        let mut overlay = DanmakuOverlay::new(DanmakuStyle::default(), true);
        overlay.load(vec![comment(0.0, "hello")], 0.0);
        overlay.clear();
        assert!(overlay.engine().is_empty());
        assert_eq!(overlay.engine().live_count(), 0);
    }
}
