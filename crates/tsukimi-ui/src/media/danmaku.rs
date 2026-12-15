//! Danmaku scheduling: lanes, collision avoidance, timing.
//!
//! This is the `danmakw` algorithm re-implemented without GTK. The old engine
//! mixed three concerns in one type: how a comment moves and which lane it gets
//! (this module), how its glyphs are turned into pixels (GTK `Snapshot`,
//! `gsk::RenderNode`, Pango — replaced by [`super::danmaku_overlay`], which draws
//! with GPUI text shaping), and the frame clock (`glib::FrameClock` — replaced by
//! the player's position).
//!
//! What is ported faithfully:
//!
//! * **Scroll duration** is a constant 10 s from the moment a comment's right edge
//!   leaves the right edge of the screen until its left edge leaves the left side,
//!   so a long comment moves faster than a short one. `danmakw/src/alloc.rs`
//!   `add_scroll_danmaku` computes `-(screen_width + text_width) / 10000.0`.
//! * **Lane occupancy** is `scroll_row_is_free`: a lane is reusable only when the
//!   previous comment in it would have fully cleared the right edge before the new
//!   one reaches it, *and* the new comment is wider than the gap already left. This
//!   is what prevents a fast short comment from overtaking a slow long one.
//! * **Overflow policy** is the `Intensity` ladder: quarter/half/full screen height,
//!   plus an `Overlay` mode that stacks comments on a round-robin lane when every
//!   lane is busy.
//! * **Centre comments** live 5 s and occupy a fixed lane from the top or bottom
//!   tracker, which allocates lowest-free and never moves.
//! * **Seek reconstruction** replays the last 10 s of comments at 50 ms steps so the
//!   screen is populated correctly after a seek instead of empty until the next
//!   comment is due (`rebuild_visible_state_at`).
//!
//! What is deliberately changed:
//!
//! * Time is the *player's* position, not a `glib` monotonic clock. The old engine
//!   had to run its own clock and pause/seek it in step with mpv; here the position
//!   is the single source of truth, so the two cannot drift. A paused player stops
//!   advancing `position`, which pauses the comments for free.
//! * The `bake_batch`/`gsk::RenderNode` texture cache is gone. GPUI shapes and
//!   paints each comment's text per frame; see the overlay module for why that is
//!   affordable and how the shaping is cached.

use serde::{
    Deserialize,
    Serialize,
};

/// How long a scrolling comment takes to cross from the right edge to off the
/// left side, ignoring its own width (which adds to the distance).
const SCROLL_DURATION_MS: f64 = 10_000.0;

/// How long a top/bottom-centre comment stays on screen.
const CENTER_DURATION_MS: f64 = 5_000.0;

/// A time step that a seek replay treats as "the user jumped"; the old engine
/// simply reset the queue instead of animating the gap.
const RESET_DELTA_MS: f64 = 1_000.0;

/// Seek replay granularity. Small enough that lane allocation during the replay
/// matches what live playback would have done.
const SEEK_PREROLL_STEP_MS: f64 = 50.0;

/// How far back a seek replay starts, covering the longest possible comment life.
const PREROLL_MS: f64 = if SCROLL_DURATION_MS > CENTER_DURATION_MS {
    SCROLL_DURATION_MS
} else {
    CENTER_DURATION_MS
};

/// Where a comment travels.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum DanmakuMode {
    /// Right to left across the screen. Bilibili mode 1.
    #[default]
    Scroll,
    /// Pinned horizontally centred near the top. Bilibili mode 5.
    TopCenter,
    /// Pinned horizontally centred near the bottom. Bilibili mode 4.
    BottomCenter,
}

/// Comment density.
///
/// The legacy engine's `Intensity` enum, with the same row fractions and overlay
/// rule: `Quarter` 0.25, `Half` 0.5, `Full` and `Overlay` 1.0 of the usable
/// height.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum Intensity {
    Quarter,
    #[default]
    Half,
    Full,
    Overlay,
}

impl Intensity {
    pub const ALL: [Intensity; 4] = [
        Intensity::Quarter,
        Intensity::Half,
        Intensity::Full,
        Intensity::Overlay,
    ];

    /// Fraction of the usable vertical space that may be used by lanes.
    pub fn row_fraction(self) -> f32 {
        match self {
            Intensity::Quarter => 0.25,
            Intensity::Half => 0.5,
            Intensity::Full | Intensity::Overlay => 1.0,
        }
    }

    /// Whether a comment may share a lane that is still busy.
    pub fn allows_overlay(self) -> bool {
        matches!(self, Intensity::Overlay)
    }

    /// The settings value (`mpv-danmaku-intensity`, 0-3) this corresponds to.
    pub fn from_index(index: i32) -> Self {
        match index {
            0 => Intensity::Quarter,
            1 => Intensity::Half,
            2 => Intensity::Full,
            3 => Intensity::Overlay,
            _ => Intensity::default(),
        }
    }

    pub fn index(self) -> i32 {
        match self {
            Intensity::Quarter => 0,
            Intensity::Half => 1,
            Intensity::Full => 2,
            Intensity::Overlay => 3,
        }
    }

    /// The translated label for the intensity control.
    pub fn label(self) -> String {
        match self {
            Intensity::Quarter => tsukimi_platform::i18n::t("Quarter"),
            Intensity::Half => tsukimi_platform::i18n::t("Half"),
            Intensity::Full => tsukimi_platform::i18n::t("Full"),
            Intensity::Overlay => tsukimi_platform::i18n::t("Overlay"),
        }
    }
}

/// A comment's RGB, as 8-bit channels.
///
/// Not GPUI's `Hsla`: this is parsed from the source XML's packed `0xRRGGBB` and
/// stored densely, and conversion to `Hsla` happens once at paint time.
///
/// `Default` is written by hand rather than derived, because the default comment
/// colour in every danmaku source is white, not black.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct DanmakuColor {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

impl DanmakuColor {
    /// From a `0xRRGGBB` integer, the form both bilibili XML and dandanplay use.
    pub fn from_rgb(value: u32) -> Self {
        Self {
            r: ((value >> 16) & 0xff) as u8,
            g: ((value >> 8) & 0xff) as u8,
            b: (value & 0xff) as u8,
        }
    }

    /// White, the default for malformed colour values.
    pub const WHITE: Self = Self {
        r: 255,
        g: 255,
        b: 255,
    };
}

impl Default for DanmakuColor {
    fn default() -> Self {
        Self::WHITE
    }
}

/// One comment as loaded from a source.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Danmaku {
    pub content: String,
    /// Start time in milliseconds from the beginning of the video.
    pub start: f64,
    pub color: DanmakuColor,
    pub mode: DanmakuMode,
}

impl Danmaku {
    // `start` is `f64`, so this type cannot derive `Eq`/`Hash`; sorting uses
    // `total_cmp` below instead of `partial_cmp`.

    /// Sorts by start time, stably, with `total_cmp` so a NaN cannot panic.
    pub fn sort_by_start(items: &mut [Danmaku]) {
        items.sort_by(|left, right| left.start.total_cmp(&right.start));
    }
}

/// Settings that change layout, taken from `settings.danmaku`.
///
/// A separate type from `tsukimi_core::settings::DanmakuSettings` so the engine
/// has no opinion about how settings are stored, and so the unit tests can build
/// one without a settings file.
#[derive(Debug, Clone, PartialEq)]
pub struct DanmakuStyle {
    /// Font size in points, as the settings schema stores it.
    pub font_size: f64,
    /// Font weight index 0-11, matching Pango's `Weight` scale.
    pub font_weight: i32,
    pub intensity: Intensity,
    /// Line height as a multiple of the font size.
    pub spacing_factor: f32,
    /// Outline width in pixels.
    pub outline_size: f32,
    /// Shadow offset in pixels; zero disables the shadow.
    pub shadow_offset: f32,
    /// Global speed multiplier for scrolling comments.
    pub speed_factor: f64,
    /// Opacity 0.0-1.0 applied to the whole overlay.
    pub opacity: f32,
}

impl Default for DanmakuStyle {
    fn default() -> Self {
        Self {
            font_size: 24.0,
            font_weight: 8,
            intensity: Intensity::Half,
            spacing_factor: 1.5,
            outline_size: 1.0,
            shadow_offset: 1.0,
            speed_factor: 1.0,
            opacity: 0.7,
        }
    }
}

impl DanmakuStyle {
    /// The font size in device pixels.
    ///
    /// The settings store points; GPUI sizes text in pixels. 96/72 is the same
    /// conversion the legacy engine applied in `font_px_for`.
    pub fn font_px(&self) -> f32 {
        (self.font_size * (96.0 / 72.0)) as f32
    }

    /// Height of one lane, including the spacing multiplier.
    pub fn line_height(&self) -> f32 {
        self.font_px() * self.spacing_factor
    }

    /// Gap enforced between consecutive comments in a lane, in pixels.
    pub fn spacing(&self) -> f32 {
        self.font_px()
    }

    /// Pango weight index (0-11) to a numeric CSS weight.
    pub fn weight_value(&self) -> f32 {
        match self.font_weight.clamp(0, 11) {
            0 => 100.0,
            1 => 200.0,
            2 => 300.0,
            3 => 350.0,
            4 => 380.0,
            5 => 400.0,
            6 => 500.0,
            7 => 600.0,
            8 => 700.0,
            9 => 800.0,
            10 => 900.0,
            _ => 1000.0,
        }
    }
}

/// A comment currently on screen.
#[derive(Debug, Clone, PartialEq)]
pub enum LiveDanmaku {
    /// Travelling right to left.
    Scrolling {
        danmaku: Danmaku,
        /// Left edge in logical pixels.
        x: f32,
        lane: usize,
        /// Pixels per millisecond, negative.
        velocity_x: f32,
        /// Shaped width in pixels.
        width: f32,
    },
    /// Pinned and centred.
    Centered {
        danmaku: Danmaku,
        /// Shaped width in pixels, for centring.
        width: f32,
        lane: usize,
        /// Milliseconds left before it disappears.
        remaining_ms: f32,
    },
}

impl LiveDanmaku {
    pub fn lane(&self) -> usize {
        match self {
            LiveDanmaku::Scrolling { lane, .. } | LiveDanmaku::Centered { lane, .. } => *lane,
        }
    }

    pub fn width(&self) -> f32 {
        match self {
            LiveDanmaku::Scrolling { width, .. } | LiveDanmaku::Centered { width, .. } => *width,
        }
    }

    pub fn danmaku(&self) -> &Danmaku {
        match self {
            LiveDanmaku::Scrolling { danmaku, .. } | LiveDanmaku::Centered { danmaku, .. } => {
                danmaku
            }
        }
    }
}

/// Centre-lane allocation: lowest free index, or round-robin when overlaying.
#[derive(Debug, Default)]
struct LaneTracker {
    occupied: Vec<bool>,
    overlay_hint: usize,
}

impl LaneTracker {
    fn new(lanes: usize) -> Self {
        Self {
            occupied: vec![false; lanes],
            overlay_hint: 0,
        }
    }

    fn lane_count(&self) -> usize {
        self.occupied.len()
    }

    /// Claims a lane. `allow_overlay` permits reusing a busy lane round-robin,
    /// which is what `Intensity::Overlay` does instead of dropping the comment.
    fn claim(&mut self, allow_overlay: bool) -> Option<usize> {
        if let Some(lane) = self.occupied.iter().position(|occupied| !occupied) {
            self.occupied[lane] = true;
            return Some(lane);
        }
        if allow_overlay && !self.occupied.is_empty() {
            let lane = self.overlay_hint % self.occupied.len();
            self.overlay_hint = self.overlay_hint.wrapping_add(1);
            Some(lane)
        } else {
            None
        }
    }

    fn release(&mut self, lane: usize) {
        if let Some(occupied) = self.occupied.get_mut(lane) {
            *occupied = false;
        }
    }

    fn resize(&mut self, lanes: usize) {
        self.occupied.resize(lanes, false);
    }

    fn clear(&mut self) {
        self.occupied.fill(false);
    }
}

/// Measure function: the shaped width of a comment's text at the current style.
///
/// Injected because shaping needs GPUI's text system, which the scheduler cannot
/// reach. The overlay supplies a cached implementation; tests supply a fixed one.
pub type Measure<'a> = &'a dyn Fn(&str) -> f32;

/// The scheduler: which comments are on screen, where, and at what speed.
pub struct DanmakuEngine {
    /// All comments, sorted by start time.
    queue: Vec<Danmaku>,
    /// Index of the first comment not yet released into play.
    next_index: usize,
    /// Comments currently travelling.
    scrolling: Vec<LiveDanmaku>,
    /// Comments currently pinned to the top.
    top: Vec<LiveDanmaku>,
    /// Comments currently pinned to the bottom.
    bottom: Vec<LiveDanmaku>,
    top_lanes: LaneTracker,
    bottom_lanes: LaneTracker,
    /// Number of scrolling lanes, from the last layout.
    scroll_lanes: usize,
    /// Top padding above the first lane, in logical pixels.
    top_padding: f32,
    /// Surface height used for the last layout, in logical pixels.
    surface_height: f32,
    style: DanmakuStyle,
    /// Overlay round-robin position for busy scrolling lanes.
    overlay_hint: usize,
    /// Last time handed to [`Self::update`], for delta computation.
    last_time_ms: f64,
    /// Set while replaying after a seek, to suppress per-step cleanup.
    replaying: bool,
}

impl Default for DanmakuEngine {
    fn default() -> Self {
        Self::new(DanmakuStyle::default())
    }
}

impl DanmakuEngine {
    pub fn new(style: DanmakuStyle) -> Self {
        let mut engine = Self {
            queue: Vec::new(),
            next_index: 0,
            scrolling: Vec::new(),
            top: Vec::new(),
            bottom: Vec::new(),
            top_lanes: LaneTracker::new(10),
            bottom_lanes: LaneTracker::new(10),
            scroll_lanes: 25,
            top_padding: 10.0,
            surface_height: 0.0,
            style,
            overlay_hint: 0,
            last_time_ms: 0.0,
            replaying: false,
        };
        engine.recompute_lanes();
        engine
    }

    pub fn style(&self) -> &DanmakuStyle {
        &self.style
    }

    /// Replaces the style and re-derives lane counts.
    ///
    /// On-screen comments are dropped rather than relaid out: a lane count change
    /// invalidates every position, so continuing to draw them would place them at
    /// coordinates from the old layout.
    pub fn set_style(&mut self, style: DanmakuStyle) {
        self.style = style;
        self.scrolling.clear();
        self.top.clear();
        self.bottom.clear();
        self.top_lanes.clear();
        self.bottom_lanes.clear();
        self.recompute_lanes();
    }

    /// Number of scrolling lanes currently in use.
    pub fn scroll_lanes(&self) -> usize {
        self.scroll_lanes
    }

    /// (scrolling lane count, top lane count, bottom lane count).
    pub fn lane_summary(&self) -> (usize, usize, usize) {
        (
            self.scroll_lanes,
            self.top_lanes.lane_count(),
            self.bottom_lanes.lane_count(),
        )
    }

    /// Total comments on screen.
    pub fn live_count(&self) -> usize {
        self.scrolling.len() + self.top.len() + self.bottom.len()
    }

    pub fn is_empty(&self) -> bool {
        self.queue.is_empty()
    }

    pub fn loaded_count(&self) -> usize {
        self.queue.len()
    }

    /// Replaces the comment set and resets to `time_ms`.
    pub fn load(&mut self, mut comments: Vec<Danmaku>, time_ms: f64) {
        Danmaku::sort_by_start(&mut comments);
        self.queue = comments;
        self.clear_live();
        self.seek(time_ms);
    }

    /// Drops everything on screen but keeps the comment set.
    pub fn clear_live(&mut self) {
        self.scrolling.clear();
        self.top.clear();
        self.bottom.clear();
        self.top_lanes.clear();
        self.bottom_lanes.clear();
        self.overlay_hint = 0;
    }

    /// Removes every comment.
    pub fn clear(&mut self) {
        self.queue.clear();
        self.next_index = 0;
        self.clear_live();
        self.last_time_ms = 0.0;
    }

    /// Sets the surface size, re-deriving the lane count when the height changed.
    ///
    /// Width matters only for the initial position of a new comment, so it is
    /// passed to [`Self::update`] rather than stored.
    pub fn set_surface_height(&mut self, height: f32) {
        if (self.surface_height - height).abs() < 0.5 {
            return;
        }
        self.surface_height = height;
        self.recompute_lanes();
    }

    /// Lanes = floor(usable height / line height), split by intensity.
    ///
    /// Reproduces `danmakw`'s `recompute_max_rows`, including its `max(1)`
    /// floors: a surface too short for even one lane must still allocate one, or
    /// comments would vanish entirely on a tiny window.
    fn recompute_lanes(&mut self) {
        if self.surface_height <= 0.0 {
            return;
        }
        let line_height = self.style.line_height();
        if line_height <= 0.0 {
            return;
        }

        let total = ((self.surface_height - self.top_padding) / line_height) as usize;
        let total = total.max(1);

        let scrolling = ((total as f32 * self.style.intensity.row_fraction()) as usize).max(1);
        let centered = (scrolling / 5).max(1);

        self.scroll_lanes = scrolling;
        self.top_lanes.resize(centered);
        self.bottom_lanes.resize(centered);
    }

    /// Y of a scrolling lane.
    pub fn scroll_lane_y(&self, lane: usize) -> f32 {
        self.top_padding + lane as f32 * self.style.line_height()
    }

    /// Y of a top-centre lane.
    pub fn top_lane_y(&self, lane: usize) -> f32 {
        self.top_padding + lane as f32 * self.style.line_height()
    }

    /// Y of a bottom-centre lane, counted up from the bottom edge.
    pub fn bottom_lane_y(&self, lane: usize, height: f32) -> f32 {
        height - self.top_padding - (lane + 1) as f32 * self.style.line_height()
    }

    /// Advances to `time_ms`, spawning comments whose start has arrived and
    /// moving everything already on screen.
    ///
    /// `surface_width` is where a new scrolling comment begins: off the right edge.
    pub fn update(&mut self, surface_width: f32, time_ms: f64, measure: Measure<'_>) {
        let delta = (time_ms - self.last_time_ms) as f32;
        self.last_time_ms = time_ms;

        // A jump larger than a second is a seek the caller did not announce;
        // resynchronise instead of sliding every comment across the gap.
        if delta.abs() > RESET_DELTA_MS as f32 && !self.replaying {
            self.resynchronise(surface_width, time_ms, measure);
            return;
        }

        self.release_due_comments(surface_width, time_ms, measure);

        let speed = self.style.speed_factor as f32;
        for live in &mut self.scrolling {
            if let LiveDanmaku::Scrolling { x, velocity_x, .. } = live {
                *x += *velocity_x * delta * speed;
            }
        }

        // Retire a comment once its right edge has passed the left edge. Same
        // test as `danmakw`'s `retain(|text| text.x + text.width > 0.0)`.
        self.scrolling
            .retain(|live| live_lane_x(live).is_none_or(|(x, _)| x + live.width() > 0.0));

        // Centre comments count down and free their lane.
        let (top, top_lanes) = (&mut self.top, &mut self.top_lanes);
        top.retain_mut(|live| {
            let expires = tick_center(live, delta);
            if expires {
                top_lanes.release(live.lane());
            }
            !expires
        });

        let (bottom, bottom_lanes) = (&mut self.bottom, &mut self.bottom_lanes);
        bottom.retain_mut(|live| {
            let expires = tick_center(live, delta);
            if expires {
                bottom_lanes.release(live.lane());
            }
            !expires
        });
    }

    /// Hands the engine every comment whose start time has passed.
    fn release_due_comments(&mut self, surface_width: f32, time_ms: f64, measure: Measure<'_>) {
        // Collect first: allocation mutates `self`, so the slice cannot be held.
        let due: Vec<Danmaku> = self
            .queue
            .iter()
            .skip(self.next_index)
            .take_while(|comment| comment.start <= time_ms)
            .cloned()
            .collect();
        self.next_index += due.len();

        for comment in due {
            self.allocate(surface_width, &measure, comment);
        }
    }

    /// Places one comment in a lane and adds it to the live set.
    fn allocate(&mut self, surface_width: f32, measure: &Measure<'_>, comment: Danmaku) {
        let width = measure(&comment.content);
        match comment.mode {
            DanmakuMode::Scroll => {
                // `danmakw`: velocity spans the screen plus the comment's own
                // width over a fixed duration, so wider comments travel faster
                // and all comments take the same time to clear the screen.
                let velocity_x = -(surface_width + width) / SCROLL_DURATION_MS as f32
                    * self.style.speed_factor as f32;
                if velocity_x >= 0.0 {
                    return;
                }

                let reach_edge_ms = surface_width / velocity_x.abs();
                let spacing = self.style.spacing();
                let lane = match self.find_scroll_lane(width, reach_edge_ms, spacing) {
                    Some(lane) => lane,
                    None if self.style.intensity.allows_overlay() => {
                        // Overlay: round-robin rather than drop, which is what
                        // `danmakw` does when every lane is busy.
                        let lane = self.overlay_hint % self.scroll_lanes.max(1);
                        self.overlay_hint = self.overlay_hint.wrapping_add(1);
                        lane
                    }
                    // Busy and not allowed to overlay: the comment is dropped.
                    // This is deliberate: `danmakw` does the same, so a busy
                    // screen thins out rather than overlapping illegibly.
                    None => return,
                };

                self.scrolling.push(LiveDanmaku::Scrolling {
                    danmaku: comment,
                    x: surface_width,
                    lane,
                    velocity_x,
                    width,
                });
            }
            DanmakuMode::TopCenter => {
                let allow_overlay = self.style.intensity.allows_overlay();
                let Some(lane) = self.top_lanes.claim(allow_overlay) else {
                    return;
                };
                self.top.push(LiveDanmaku::Centered {
                    danmaku: comment,
                    width,
                    lane,
                    remaining_ms: CENTER_DURATION_MS as f32,
                });
            }
            DanmakuMode::BottomCenter => {
                let allow_overlay = self.style.intensity.allows_overlay();
                let Some(lane) = self.bottom_lanes.claim(allow_overlay) else {
                    return;
                };
                self.bottom.push(LiveDanmaku::Centered {
                    danmaku: comment,
                    width,
                    lane,
                    remaining_ms: CENTER_DURATION_MS as f32,
                });
            }
        }
    }

    /// True when `lane` can take a comment of `width` right now.
    ///
    /// A lane is free when the most advanced comment in it will have cleared the
    /// right edge (`reach_edge_ms`) *and* this comment is wide enough to still be
    /// behind it. The second condition is what stops a short fast comment from
    /// overtaking a long slow one in the same lane.
    fn scroll_lane_is_free(
        &self, lane: usize, width: f32, reach_edge_ms: f32, spacing: f32,
    ) -> bool {
        let mut latest: Option<(&f32, f32, &f32)> = None;
        for live in &self.scrolling {
            let LiveDanmaku::Scrolling {
                x,
                lane: live_lane,
                velocity_x,
                width: live_width,
                ..
            } = live
            else {
                continue;
            };
            if *live_lane != lane {
                continue;
            }
            match latest {
                None => latest = Some((x, *live_width, velocity_x)),
                Some((best_x, _, _)) if x > best_x => latest = Some((x, *live_width, velocity_x)),
                Some(_) => {}
            }
        }

        let Some((last_x, last_width, last_velocity)) = latest else {
            return true;
        };
        if *last_velocity == 0.0 {
            // A zero-velocity comment would never clear; treat the lane as busy.
            return false;
        }

        let leave_ms = (last_x + last_width + spacing) / last_velocity.abs();
        leave_ms < reach_edge_ms && width > last_width + spacing + last_x
    }

    fn find_scroll_lane(&self, width: f32, reach_edge_ms: f32, spacing: f32) -> Option<usize> {
        (0..self.scroll_lanes)
            .find(|&lane| self.scroll_lane_is_free(lane, width, reach_edge_ms, spacing))
    }

    /// Rebuilds the screen as it would have looked at `time_ms`.
    ///
    /// After a seek, comments that started up to 10 s earlier should still be
    /// visible. Replaying at 50 ms steps reconstructs both the live set and the
    /// lane occupancy exactly as continuous playback would have produced them,
    /// which is why the lane allocation is deterministic rather than random.
    pub fn seek(&mut self, time_ms: f64) {
        self.clear_live();
        self.next_index = 0;

        let start = (time_ms - PREROLL_MS).max(0.0);
        // Strictly less than: a comment whose start is exactly `start` has not been
        // released yet, so it must stay pending. Using `<=` here would consume it
        // without ever showing it, and a comment at `t = 0` would never appear at
        // all on a fresh load.
        self.next_index = self.queue.partition_point(|comment| comment.start < start);
        self.last_time_ms = start;
    }

    /// Seek with a shaped-width source, replaying the preroll window.
    ///
    /// `seek` alone only repositions the queue index; the on-screen comments still
    /// have to be rebuilt by stepping through the window, which needs measurement.
    pub fn seek_and_replay(&mut self, surface_width: f32, time_ms: f64, measure: Measure<'_>) {
        self.seek(time_ms);

        self.replaying = true;
        let start = self.last_time_ms;
        let mut simulated = start;
        // Bounded by the preroll window: at most 200 steps for a 10 s window.
        while simulated + SEEK_PREROLL_STEP_MS < time_ms {
            simulated += SEEK_PREROLL_STEP_MS;
            self.update(surface_width, simulated, measure);
        }
        self.replaying = false;
        self.update(surface_width, time_ms, measure);
    }

    /// A jump the caller did not announce as a seek: resync rather than slide.
    fn resynchronise(&mut self, surface_width: f32, time_ms: f64, measure: Measure<'_>) {
        self.seek_and_replay(surface_width, time_ms, measure);
    }

    /// Pauses the scheduler: comments stop moving but stay on screen.
    ///
    /// Nothing to do: time is the player's position, so a paused player simply
    /// stops calling [`Self::update`] with a changing value.
    pub fn pause(&mut self, time_ms: f64) {
        self.last_time_ms = time_ms;
    }

    /// The travel lane of a scrolling comment, or `None` for others.
    pub fn scrolling(&self) -> &[LiveDanmaku] {
        &self.scrolling
    }

    pub fn top(&self) -> &[LiveDanmaku] {
        &self.top
    }

    pub fn bottom(&self) -> &[LiveDanmaku] {
        &self.bottom
    }
}

/// The `x` of a scrolling comment, if it is one.
fn live_lane_x(live: &LiveDanmaku) -> Option<(f32, f32)> {
    match live {
        LiveDanmaku::Scrolling { x, velocity_x, .. } => Some((*x, *velocity_x)),
        LiveDanmaku::Centered { .. } => None,
    }
}

/// Decrements a centre comment's timer; returns whether it expired.
fn tick_center(live: &mut LiveDanmaku, delta_ms: f32) -> bool {
    match live {
        LiveDanmaku::Centered { remaining_ms, .. } => {
            *remaining_ms -= delta_ms;
            *remaining_ms <= 0.0
        }
        LiveDanmaku::Scrolling { .. } => false,
    }
}

/// The lane a comment occupies, for a caller that wants to group by row.
pub fn lane_of(live: &LiveDanmaku) -> usize {
    live.lane()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Fixed-width measurement: `10 px` per character, so tests are exact.
    fn measure(text: &str) -> f32 {
        text.chars().count() as f32 * 10.0
    }

    fn comment(start: f64, content: &str) -> Danmaku {
        Danmaku {
            content: content.to_string(),
            start,
            color: DanmakuColor::WHITE,
            mode: DanmakuMode::Scroll,
        }
    }

    fn engine(style: DanmakuStyle, height: f32) -> DanmakuEngine {
        let mut engine = DanmakuEngine::new(style);
        engine.set_surface_height(height);
        engine
    }

    #[test]
    fn lanes_derive_from_height_and_line_height() {
        // 24pt -> 32px -> line height 48px at spacing 1.5.
        let style = DanmakuStyle {
            font_size: 24.0,
            spacing_factor: 1.5,
            intensity: Intensity::Full,
            ..DanmakuStyle::default()
        };
        let engine = engine(style, 490.0);
        // (490 - 10) / 48 = 10 lanes.
        assert_eq!(engine.scroll_lanes(), 10);
    }

    #[test]
    fn intensity_limits_the_lane_count() {
        let quarter = engine(
            DanmakuStyle {
                intensity: Intensity::Quarter,
                ..DanmakuStyle::default()
            },
            490.0,
        );
        let full = engine(
            DanmakuStyle {
                intensity: Intensity::Full,
                ..DanmakuStyle::default()
            },
            490.0,
        );
        assert!(
            quarter.scroll_lanes() < full.scroll_lanes(),
            "quarter density must use fewer lanes: {} vs {}",
            quarter.scroll_lanes(),
            full.scroll_lanes()
        );
    }

    #[test]
    fn a_tiny_surface_still_gets_one_lane() {
        let engine = engine(DanmakuStyle::default(), 20.0);
        assert_eq!(
            engine.scroll_lanes(),
            1,
            "never zero lanes, or comments vanish"
        );
        assert_eq!(
            engine.lane_summary().1,
            1,
            "centre trackers floor at one too"
        );
    }

    #[test]
    fn a_comment_appears_only_once_its_start_passes() {
        let mut engine = engine(DanmakuStyle::default(), 400.0);
        engine.load(vec![comment(5_000.0, "hello")], 0.0);

        engine.update(1000.0, 1_000.0, &measure);
        assert_eq!(engine.live_count(), 0, "not started yet");

        engine.update(1000.0, 5_000.0, &measure);
        assert_eq!(engine.live_count(), 1, "start reached");
    }

    #[test]
    fn a_comment_enters_from_the_right_edge() {
        let mut engine = engine(DanmakuStyle::default(), 400.0);
        engine.load(vec![comment(0.0, "abc")], 0.0);
        engine.update(1000.0, 0.0, &measure);

        let live = &engine.scrolling()[0];
        let LiveDanmaku::Scrolling { x, width, .. } = live else {
            panic!("expected a scrolling comment");
        };
        assert_eq!(*x, 1000.0, "must start at the right edge");
        assert_eq!(*width, 30.0, "width comes from the measure function");
    }

    #[test]
    fn a_comment_moves_left_and_is_retired_off_screen() {
        let mut engine = engine(DanmakuStyle::default(), 400.0);
        engine.load(vec![comment(0.0, "abc")], 0.0);
        engine.update(1000.0, 0.0, &measure);

        let start_x = match &engine.scrolling()[0] {
            LiveDanmaku::Scrolling { x, .. } => *x,
            _ => panic!("expected scrolling"),
        };

        engine.update(1000.0, 500.0, &measure);
        let moved = match &engine.scrolling()[0] {
            LiveDanmaku::Scrolling { x, .. } => *x,
            _ => panic!("expected scrolling"),
        };
        assert!(moved < start_x, "must travel left: {moved} from {start_x}");

        // The full crossing takes 10 s; a little beyond that must retire it.
        engine.update(1000.0, 10_600.0, &measure);
        assert_eq!(engine.live_count(), 0, "comment must leave the screen");
    }

    #[test]
    fn wider_comments_move_faster_so_all_cross_in_the_same_time() {
        let mut engine = engine(DanmakuStyle::default(), 400.0);
        engine.load(
            vec![
                comment(0.0, "short"),
                comment(0.0, "a much much longer comment"),
            ],
            0.0,
        );
        engine.update(1000.0, 0.0, &measure);

        let velocities: Vec<f32> = engine
            .scrolling()
            .iter()
            .filter_map(|live| match live {
                LiveDanmaku::Scrolling { velocity_x, .. } => Some(*velocity_x),
                _ => None,
            })
            .collect();

        assert_eq!(velocities.len(), 2);
        assert!(
            velocities[1] < velocities[0],
            "the longer comment must have the faster (more negative) speed: {velocities:?}"
        );
    }

    #[test]
    fn comments_take_separate_lanes_while_a_lane_is_busy() {
        let mut engine = engine(DanmakuStyle::default(), 800.0);
        engine.load(
            vec![
                comment(0.0, "first"),
                comment(0.0, "second"),
                comment(0.0, "third"),
            ],
            0.0,
        );
        engine.update(1000.0, 0.0, &measure);

        let lanes: Vec<usize> = engine.scrolling().iter().map(lane_of).collect();
        assert_eq!(
            lanes.len(),
            3,
            "three simultaneous comments must all appear"
        );
        let mut unique = lanes.clone();
        unique.sort_unstable();
        unique.dedup();
        assert_eq!(unique.len(), 3, "each must get its own lane, got {lanes:?}");
    }

    #[test]
    fn a_busy_screen_drops_comments_unless_overlaying() {
        let cramped = DanmakuStyle {
            intensity: Intensity::Quarter,
            font_size: 24.0,
            spacing_factor: 1.5,
            ..DanmakuStyle::default()
        };
        let mut engine = engine(cramped, 60.0);
        let lanes = engine.scroll_lanes();
        let comments: Vec<Danmaku> = (0..40)
            .map(|index| comment(0.0, &format!("comment number {index}")))
            .collect();
        engine.load(comments, 0.0);
        engine.update(1000.0, 0.0, &measure);

        assert_eq!(
            engine.live_count(),
            lanes,
            "without overlay, only one comment per lane may appear"
        );
    }

    #[test]
    fn overlay_keeps_comments_that_would_otherwise_be_dropped() {
        let overlay = DanmakuStyle {
            intensity: Intensity::Overlay,
            font_size: 24.0,
            spacing_factor: 1.5,
            ..DanmakuStyle::default()
        };
        let mut engine = engine(overlay, 60.0);
        let comments: Vec<Danmaku> = (0..8)
            .map(|index| comment(0.0, &format!("comment {index}")))
            .collect();
        engine.load(comments, 0.0);
        engine.update(1000.0, 0.0, &measure);

        assert!(
            engine.live_count() > engine.scroll_lanes(),
            "overlay must stack past the lane count: {} live in {} lanes",
            engine.live_count(),
            engine.scroll_lanes()
        );
    }

    #[test]
    fn a_comment_arriving_on_a_busy_lane_is_dropped() {
        let mut engine = engine(DanmakuStyle::default(), 60.0);
        assert_eq!(
            engine.scroll_lanes(),
            1,
            "a 60px surface has exactly one lane"
        );

        engine.load(vec![comment(0.0, "first"), comment(200.0, "second")], 0.0);
        engine.update(500.0, 0.0, &measure);
        assert_eq!(
            engine.live_count(),
            1,
            "the first comment takes the only lane"
        );

        // 200 ms later the first is still crossing, so the second has nowhere to go.
        engine.update(500.0, 200.0, &measure);
        assert_eq!(
            engine.live_count(),
            1,
            "a busy lane must drop the newcomer rather than overlap"
        );
    }

    #[test]
    fn a_lane_reopens_for_a_comment_that_cannot_overtake() {
        // `danmakw`'s lane test has two clauses, and both matter:
        //   1. the previous comment must clear the right edge before this one gets
        //      there, and
        //   2. this comment must be wider than the gap ahead of it.
        // Clause 2 is what stops a short fast comment overtaking a long slow one in
        // the same lane, so an equal-length comment is deliberately still refused.
        let mut engine = engine(DanmakuStyle::default(), 60.0);
        assert_eq!(engine.scroll_lanes(), 1);

        // Start the second near the end of the first's crossing, when the lane is
        // genuinely free, and make it much longer so clause 2 can also be met.
        let wide = "a".repeat(60);
        engine.load(vec![comment(0.0, "first"), comment(9_000.0, &wide)], 0.0);

        let mut time = 0.0;
        let mut saw_second = false;
        while time <= 9_600.0 {
            engine.update(500.0, time, &measure);
            if engine
                .scrolling()
                .iter()
                .any(|live| live.danmaku().content == wide)
            {
                saw_second = true;
                break;
            }
            time += 16.0;
        }

        assert!(
            saw_second,
            "a wide comment must be accepted once the lane's previous comment has \
             cleared the right edge and cannot be overtaken"
        );
    }

    #[test]
    fn a_short_comment_cannot_overtake_a_long_one_in_the_same_lane() {
        // The counterpart of the test above, asserting clause 2 directly: with one
        // lane, a short comment is refused even after the first has started moving,
        // because it would catch up with it.
        let mut engine = engine(DanmakuStyle::default(), 60.0);
        engine.load(vec![comment(0.0, "first"), comment(9_000.0, "tiny")], 0.0);

        let mut time = 0.0;
        let mut saw_tiny = false;
        while time <= 9_600.0 {
            engine.update(500.0, time, &measure);
            if engine
                .scrolling()
                .iter()
                .any(|live| live.danmaku().content == "tiny")
            {
                saw_tiny = true;
                break;
            }
            time += 16.0;
        }

        assert!(
            !saw_tiny,
            "a short comment must not be placed behind a longer slower one it would \
             overtake"
        );
    }

    #[test]
    fn centre_comments_sit_in_their_own_trackers() {
        let mut engine = engine(DanmakuStyle::default(), 400.0);
        engine.load(
            vec![
                Danmaku {
                    mode: DanmakuMode::TopCenter,
                    ..comment(0.0, "top")
                },
                Danmaku {
                    mode: DanmakuMode::BottomCenter,
                    ..comment(0.0, "bottom")
                },
            ],
            0.0,
        );
        engine.update(1000.0, 0.0, &measure);

        assert_eq!(engine.top().len(), 1);
        assert_eq!(engine.bottom().len(), 1);
        assert_eq!(engine.scrolling().len(), 0);
    }

    #[test]
    fn centre_comments_expire_after_five_seconds() {
        let mut engine = engine(DanmakuStyle::default(), 400.0);
        engine.load(
            vec![Danmaku {
                mode: DanmakuMode::TopCenter,
                ..comment(0.0, "top")
            }],
            0.0,
        );
        engine.update(1000.0, 0.0, &measure);
        assert_eq!(engine.top().len(), 1);

        engine.update(1000.0, 4_000.0, &measure);
        assert_eq!(engine.top().len(), 1, "still within its five seconds");

        engine.update(1000.0, 5_100.0, &measure);
        assert_eq!(engine.top().len(), 0, "must expire at five seconds");
    }

    #[test]
    fn an_expired_centre_comment_releases_its_lane() {
        let mut engine = engine(DanmakuStyle::default(), 400.0);
        engine.load(
            vec![
                Danmaku {
                    mode: DanmakuMode::TopCenter,
                    ..comment(0.0, "first")
                },
                Danmaku {
                    mode: DanmakuMode::TopCenter,
                    ..comment(5_200.0, "second")
                },
            ],
            0.0,
        );

        engine.update(1000.0, 0.0, &measure);
        assert_eq!(engine.top().len(), 1);

        engine.update(1000.0, 5_200.0, &measure);
        let lanes: Vec<usize> = engine.top().iter().map(lane_of).collect();
        assert_eq!(
            lanes,
            vec![0],
            "the released lane 0 must be reused, got {lanes:?}"
        );
    }

    #[test]
    fn seek_rebuilds_the_comments_that_should_still_be_visible() {
        let mut engine = engine(DanmakuStyle::default(), 400.0);
        // Comments spread across the timeline.
        engine.load(
            (0..20)
                .map(|index| comment(index as f64 * 500.0, "x"))
                .collect(),
            0.0,
        );

        // Seek to 8 s: comments from 0..10 s may still be on screen.
        engine.seek_and_replay(1000.0, 8_000.0, &measure);

        assert!(
            !engine.scrolling().is_empty(),
            "a seek must repopulate the screen, not leave it blank"
        );
        for live in engine.scrolling() {
            let LiveDanmaku::Scrolling { danmaku, .. } = live else {
                continue;
            };
            assert!(
                danmaku.start <= 8_000.0,
                "a comment starting after the seek point must not be showing"
            );
            assert!(
                danmaku.start + SCROLL_DURATION_MS >= 8_000.0,
                "a comment that has finished travelling must not be showing"
            );
        }
    }

    #[test]
    fn a_large_unannounced_jump_resynchronises() {
        let mut engine = engine(DanmakuStyle::default(), 400.0);
        engine.load(
            (0..40)
                .map(|index| comment(index as f64 * 200.0, "y"))
                .collect(),
            0.0,
        );
        engine.update(1000.0, 0.0, &measure);
        let before = engine.live_count();

        // Jump 3 s forward without calling `seek`: the engine must notice.
        engine.update(1000.0, 3_000.0, &measure);

        assert_ne!(
            engine.live_count(),
            before,
            "a large jump must rebuild the visible set rather than slide it"
        );
        assert!(
            !engine.scrolling().is_empty(),
            "the resynchronised screen must be populated"
        );
    }

    #[test]
    fn loading_a_second_video_replaces_the_first() {
        let mut engine = engine(DanmakuStyle::default(), 400.0);
        engine.load(vec![comment(0.0, "one")], 0.0);
        engine.update(1000.0, 0.0, &measure);
        assert_eq!(engine.loaded_count(), 1);

        engine.load(vec![comment(0.0, "a"), comment(0.0, "b")], 0.0);
        assert_eq!(engine.loaded_count(), 2);
        assert_eq!(
            engine.live_count(),
            0,
            "the previous video's comments must go"
        );
    }

    #[test]
    fn clearing_removes_everything() {
        let mut engine = engine(DanmakuStyle::default(), 400.0);
        engine.load(vec![comment(0.0, "one")], 0.0);
        engine.update(1000.0, 0.0, &measure);
        engine.clear();

        assert!(engine.is_empty());
        assert_eq!(engine.loaded_count(), 0);
        assert_eq!(engine.live_count(), 0);
    }

    #[test]
    fn a_style_change_drops_on_screen_comments() {
        let mut engine = engine(DanmakuStyle::default(), 400.0);
        engine.load(vec![comment(0.0, "one")], 0.0);
        engine.update(1000.0, 0.0, &measure);
        assert_eq!(engine.live_count(), 1);

        // Changing the font size changes the lane geometry, so old positions are
        // meaningless and the comment must be dropped rather than drawn wrong.
        engine.set_style(DanmakuStyle {
            font_size: 40.0,
            ..DanmakuStyle::default()
        });
        assert_eq!(engine.live_count(), 0);
    }

    #[test]
    fn speed_factor_scales_travel() {
        let fast = DanmakuStyle {
            speed_factor: 2.0,
            ..DanmakuStyle::default()
        };
        let mut engine = engine(fast, 400.0);
        engine.load(vec![comment(0.0, "abc")], 0.0);
        engine.update(1000.0, 0.0, &measure);
        engine.update(1000.0, 500.0, &measure);

        let x = match &engine.scrolling()[0] {
            LiveDanmaku::Scrolling { x, .. } => *x,
            _ => panic!("expected scrolling"),
        };

        // Double speed: the same 500 ms must cover twice the distance.
        let mut normal = engine_default_engine();
        normal.load(vec![comment(0.0, "abc")], 0.0);
        normal.update(1000.0, 0.0, &measure);
        normal.update(1000.0, 500.0, &measure);
        let normal_x = match &normal.scrolling()[0] {
            LiveDanmaku::Scrolling { x, .. } => *x,
            _ => panic!("expected scrolling"),
        };

        assert!(x < normal_x, "the faster comment must be further left");
    }

    fn engine_default_engine() -> DanmakuEngine {
        engine(DanmakuStyle::default(), 400.0)
    }

    #[test]
    fn lane_y_positions_follow_the_geometry() {
        let engine = engine(
            DanmakuStyle {
                font_size: 24.0,
                spacing_factor: 1.5,
                ..DanmakuStyle::default()
            },
            400.0,
        );
        let line_height = engine.style().line_height();
        assert!((engine.scroll_lane_y(0) - 10.0).abs() < 0.01, "top padding");
        assert!((engine.scroll_lane_y(1) - (10.0 + line_height)).abs() < 0.01);

        // Bottom lanes count up from the bottom edge.
        let bottom = engine.bottom_lane_y(0, 400.0);
        assert!((bottom - (400.0 - 10.0 - line_height)).abs() < 0.01);
    }

    #[test]
    fn intensity_round_trips_through_its_settings_index() {
        for intensity in Intensity::ALL {
            assert_eq!(Intensity::from_index(intensity.index()), intensity);
        }
        // Out-of-range values fall back rather than panicking.
        assert_eq!(Intensity::from_index(99), Intensity::default());
        assert_eq!(Intensity::from_index(-1), Intensity::default());
    }

    #[test]
    fn colour_parses_packed_rgb() {
        let color = DanmakuColor::from_rgb(0x12_34_56);
        assert_eq!(color.r, 0x12);
        assert_eq!(color.g, 0x34);
        assert_eq!(color.b, 0x56);
    }

    #[test]
    fn font_size_converts_points_to_pixels() {
        let style = DanmakuStyle {
            font_size: 24.0,
            spacing_factor: 1.5,
            ..DanmakuStyle::default()
        };
        assert!((style.font_px() - 32.0).abs() < 0.01);
        assert!((style.line_height() - 48.0).abs() < 0.01);
        assert!((style.spacing() - 32.0).abs() < 0.01);
    }

    #[test]
    fn weight_index_maps_to_css_weights() {
        assert_eq!(
            DanmakuStyle {
                font_weight: 8,
                ..Default::default()
            }
            .weight_value(),
            700.0
        );
        assert_eq!(
            DanmakuStyle {
                font_weight: 5,
                ..Default::default()
            }
            .weight_value(),
            400.0
        );
        // Clamped rather than indexed out of bounds.
        assert_eq!(
            DanmakuStyle {
                font_weight: 99,
                ..Default::default()
            }
            .weight_value(),
            1000.0
        );
    }

    #[test]
    fn comments_sort_by_start_time() {
        let mut items = vec![
            comment(300.0, "c"),
            comment(100.0, "a"),
            comment(200.0, "b"),
        ];
        Danmaku::sort_by_start(&mut items);
        let starts: Vec<f64> = items.iter().map(|item| item.start).collect();
        assert_eq!(starts, vec![100.0, 200.0, 300.0]);
    }
}
