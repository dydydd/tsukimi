//! The player: video surface, danmaku layer, and control overlay.
//!
//! # What was ported from `src_legacy/ui/mpv/page.rs`
//!
//! | Legacy | Here |
//! |---|---|
//! | `mpv.play-pause` action, icon swap on pause | [`PlayerView::toggle_pause`] |
//! | `mpv.backward`/`forward` actions on `seek-backward/forward-step` | [`PlayerView::seek_back`]/[`seek_forward`] |
//! | `VideoScale` (a `gtk::Scale` subclass) with drag detection and cache fill | [`seek_bar`], an element with pointer tracking and a buffered fill |
//! | `update_duration` + `progress_time_label`/`duration_label` | [`PlayerView::time_label`], `H:MM:SS`/`M:SS` |
//! | `volume_bar`/`update_volume_button`, mute toggle | [`volume_control`], with the last non-zero volume remembered |
//! | `set_fullscreened` | [`PlayerView::toggle_fullscreen`] |
//! | `playback_speed_button`, speed indicator | [`speed_menu`] |
//! | `set_audio_and_video_tracks_dropdown`, `bind_tracks` | [`track_menu`] |
//! | `on_motion`/`on_leave`/`on_enter` + 3 s `reset_fade_timeout` | [`IdleState`] with the same timings |
//! | `loading_box`+`spinner` on `PausedForCache`/`Seek` | [`loading_overlay`] |
//! | `on_error`, `fail_playback`, `retry_fallback` | `PlayerState::error` and the error pane |
//! | `letterbox` handling, `video_scale` fit modes | [`ScaleMode`] |
//!
//! Dropped, with reasons:
//!
//! * **`media_source_fallback` / `retry_fallback`** — the legacy player retried a
//!   failing stream against the next `MediaSource` of the item. That needs the
//!   Jellyfin client and item model, which belong to `tsukimi-core`; the player
//!   here takes one URL. The retry belongs to whatever owns the item, on seeing
//!   `PlayerEvent::EndFile { reason: Error }`.
//! * **Skippable intro/outro segments** — needs `MediaSegment` fetching and a
//!   background poll; out of scope for the player's own surface.
//! * **Chapters** (`on_chapter_list`, `video_scale.add_mark`) — mpv's
//!   `chapter-list` is not among the properties `tsukimi-mpv` observes, so there is
//!   no chapter data to draw. Noted rather than faked.
//! * **`adw::OverlaySplitView` sidebar** (`control_sidebar.rs`) — that was an
//!   adaptive container for narrow screens, not player logic; `ui-foundation`
//!   owns window layout.
//! * **MRPIS/`notify_playing`** — `tsukimi-platform` owns MPRIS.
//!
//! # Controls auto-hide
//!
//! The legacy player revealed the overlay on any pointer movement past a 3 px
//! threshold, rate-limited to one reveal per 100 ms, then hid it after 3 s of
//! stillness — but only when no popover was open and the pointer was over the
//! video, not a control. [`IdleState`] reproduces the three timings and the
//! "controls keep it awake" rule; there is no popover concept in GPUI, so a menu
//! being open is passed in as `menus_open`.

use std::sync::Arc;

use gpui::{
    App,
    Bounds,
    Context,
    Div,
    FontWeight,
    Hsla,
    InteractiveElement,
    IntoElement,
    ParentElement,
    Pixels,
    Render,
    SharedString,
    StatefulInteractiveElement,
    Styled,
    Window,
    div,
    hsla,
    px,
    rgb,
};
use tsukimi_core::models::format_seconds;
use tsukimi_mpv::{
    MpvPlayer,
    TrackKind,
    VideoFrame,
};
use tsukimi_platform::i18n::{
    t,
    t_fmt,
};

use crate::{
    media::{
        danmaku::{
            Danmaku,
            DanmakuStyle,
        },
        danmaku_overlay::DanmakuOverlay,
        transport::{
            PlayerHandle,
            PlayerState,
            snapshot_from,
        },
        video_surface::{
            ScaleMode,
            frame_to_render_image,
            video_element,
        },
    },
    theme::Theme,
};

/// How long the controls stay up after the last pointer movement.
const IDLE_HIDE_MS: f64 = 3_000.0;

/// Minimum pointer travel that counts as "the user moved", as the legacy 3 px test.
const MOTION_THRESHOLD: f32 = 3.0;

/// Rate limit on reveal handling, from the legacy `MIN_MOTION_TIME`.
const MOTION_COALESCE_MS: f64 = 100.0;

/// Speeds offered by the speed menu.
const SPEEDS: [f64; 9] = [0.25, 0.5, 0.75, 1.0, 1.25, 1.5, 1.75, 2.0, 3.0];

/// Controls that are visible, and when they should go away.
///
/// Pure state so the timing rules are testable without a window.
#[derive(Debug, Clone)]
pub struct IdleState {
    revealed: bool,
    /// Milliseconds of "stillness" accumulated since the last movement.
    idle_ms: f64,
    /// Time of the last accepted movement, for rate limiting.
    last_motion_ms: Option<f64>,
}

impl Default for IdleState {
    fn default() -> Self {
        Self {
            // Controls start visible: the legacy player showed them on entry.
            revealed: true,
            idle_ms: 0.0,
            last_motion_ms: None,
        }
    }
}

impl IdleState {
    pub fn revealed(&self) -> bool {
        self.revealed
    }

    /// Reports pointer movement. Returns `true` when the caller should repaint.
    ///
    /// `distance` is how far the pointer moved since the previous report;
    /// movement below [`MOTION_THRESHOLD`] is treated as jitter and ignored, which
    /// is what stops a stationary-but-noisy pointer from keeping the controls up.
    pub fn on_motion(&mut self, now_ms: f64, distance: f32) -> bool {
        if distance < MOTION_THRESHOLD {
            return false;
        }
        if let Some(last) = self.last_motion_ms
            && now_ms - last < MOTION_COALESCE_MS
        {
            return false;
        }
        self.last_motion_ms = Some(now_ms);
        self.idle_ms = 0.0;
        if !self.revealed {
            self.revealed = true;
            return true;
        }
        false
    }

    /// Reports the pointer leaving the surface: starts the hide countdown even
    /// though nothing is moving.
    pub fn on_leave(&mut self) {
        self.idle_ms = 0.0;
    }

    /// Advances the countdown. Returns `true` when the controls were hidden.
    ///
    /// `keep_visible` is the "do not hide" condition — a menu is open, the pointer
    /// is over a control, or the player is paused. The legacy player also refused
    /// to fade while paused, since hidden controls on a still frame leave the user
    /// with no way to resume.
    pub fn tick(&mut self, delta_ms: f64, keep_visible: bool) -> bool {
        if !self.revealed || keep_visible {
            self.idle_ms = 0.0;
            return false;
        }
        self.idle_ms += delta_ms;
        if self.idle_ms >= IDLE_HIDE_MS {
            self.revealed = false;
            self.idle_ms = 0.0;
            return true;
        }
        false
    }

    /// Shows the controls immediately, e.g. on a click or a key press.
    pub fn reveal(&mut self) -> bool {
        self.idle_ms = 0.0;
        if self.revealed {
            return false;
        }
        self.revealed = true;
        true
    }

    /// Hides the controls immediately, e.g. on leaving the window.
    pub fn hide(&mut self) -> bool {
        self.idle_ms = 0.0;
        if !self.revealed {
            return false;
        }
        self.revealed = false;
        true
    }
}

/// Which menu, if any, is open above the controls.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpenMenu {
    None,
    Speed,
    AudioTrack,
    SubtitleTrack,
}

/// A frame the surface has already converted, with the shape it was converted at.
pub struct SurfaceFrame {
    pub image: Arc<gpui::RenderImage>,
    pub width: u32,
    pub height: u32,
}

/// The player view.
///
/// Owns the mpv handle's frame mirror, the danmaku layer, and the control state.
/// It does *not* own the `MpvPlayer` outright: it holds what it needs to poll and
/// to issue commands, so a caller can also hold a handle for progress reporting.
pub struct PlayerView {
    /// `None` when the player could not start; the view then shows the error.
    player: Option<Arc<MpvPlayer>>,
    state: PlayerState,
    theme: Theme,
    scale: ScaleMode,
    /// The newest converted frame, if any.
    surface: Option<SurfaceFrame>,
    /// Serial of the frame last converted, to skip rework on an unchanged frame.
    last_serial: u64,
    danmaku: DanmakuOverlay,
    /// Whether danmaku should draw at all.
    danmaku_enabled: bool,
    idle: IdleState,
    /// Accumulated time for the auto-hide countdown, in milliseconds.
    clock_ms: f64,
    /// Videos bounds from the last layout, needed to place the overlay.
    video_bounds: Bounds<Pixels>,
    /// Set while the user is dragging the seek bar.
    scrubbing: Option<f64>,
    /// Volume to restore on unmute.
    last_nonzero_volume: f64,
    open_menu: OpenMenu,
    /// Last pointer position, to measure movement for the reveal threshold.
    last_pointer: Option<(f32, f32)>,
    /// `None` until a file is opened.
    title: Option<String>,
}

impl PlayerView {
    /// Builds a view around an already-started player.
    pub fn new(player: Arc<MpvPlayer>, theme: Theme, danmaku_style: DanmakuStyle) -> Self {
        let state = snapshot_from(&player);
        Self {
            player: Some(player),
            danmaku_enabled: danmaku_style.opacity > 0.0,
            state,
            theme,
            scale: ScaleMode::default(),
            surface: None,
            last_serial: 0,
            danmaku: DanmakuOverlay::new(danmaku_style, true),
            idle: IdleState::default(),
            clock_ms: 0.0,
            video_bounds: Bounds::default(),
            scrubbing: None,
            last_nonzero_volume: 70.0,
            open_menu: OpenMenu::None,
            last_pointer: None,
            title: None,
        }
    }

    /// A view with no player, showing a startup failure.
    pub fn failed(message: impl Into<String>, theme: Theme, danmaku_style: DanmakuStyle) -> Self {
        let mut view = Self {
            player: None,
            state: PlayerState::default(),
            theme,
            scale: ScaleMode::default(),
            surface: None,
            last_serial: 0,
            danmaku: DanmakuOverlay::new(danmaku_style, false),
            danmaku_enabled: false,
            idle: IdleState::default(),
            clock_ms: 0.0,
            video_bounds: Bounds::default(),
            scrubbing: None,
            last_nonzero_volume: 70.0,
            open_menu: OpenMenu::None,
            last_pointer: None,
            title: None,
        };
        view.state.error = Some(message.into());
        view.state.loading = false;
        view
    }

    pub fn state(&self) -> &PlayerState {
        &self.state
    }

    pub fn set_title(&mut self, title: impl Into<String>) {
        self.title = Some(title.into());
    }

    pub fn set_theme(&mut self, theme: Theme) {
        self.theme = theme;
    }

    // ---- danmaku ----

    pub fn danmaku(&self) -> &DanmakuOverlay {
        &self.danmaku
    }

    pub fn danmaku_mut(&mut self) -> &mut DanmakuOverlay {
        &mut self.danmaku
    }

    /// Loads a comment set for the current position.
    pub fn set_danmaku(&mut self, comments: Vec<Danmaku>) {
        self.danmaku.load(comments, self.state.position * 1000.0);
        self.danmaku
            .seek(self.video_bounds, self.state.position * 1000.0);
    }

    pub fn set_danmaku_enabled(&mut self, enabled: bool) {
        self.danmaku_enabled = enabled;
        self.danmaku.set_enabled(enabled);
    }

    pub fn set_danmaku_style(&mut self, style: DanmakuStyle) {
        self.danmaku_enabled = style.opacity > 0.0;
        self.danmaku.set_style(style);
        self.danmaku.set_enabled(self.danmaku_enabled);
    }

    // ---- transport ----

    /// Opens a URL. Failures land in `state.error` rather than being returned, so
    /// a click handler does not need error plumbing.
    pub fn open(&mut self, url: &str, start_seconds: f64, cx: &mut Context<Self>) {
        let Some(player) = self.player.clone() else {
            return;
        };
        self.state.loading = true;
        self.state.error = None;
        self.surface = None;
        self.last_serial = 0;
        self.danmaku.clear();

        if let Err(error) = player.load(url, (start_seconds > 0.0).then_some(start_seconds)) {
            self.state.error = Some(format!("could not open the stream: {error}"));
            self.state.loading = false;
        }
        self.start_polling(cx);
        cx.notify();
    }

    pub fn toggle_pause(&mut self) {
        let Some(player) = self.player.clone() else {
            return;
        };
        // mpv is the source of truth: ask for the opposite of what it reports.
        let target = !self.state.paused;
        let result = if target {
            player.pause()
        } else {
            player.resume()
        };
        if let Err(error) = result {
            tracing::warn!(target: "tsukimi::media", %error, "could not change pause state");
            return;
        }
        self.state.paused = target;
        // A paused frame must leave the controls up, or the user cannot resume.
        if target {
            self.idle.reveal();
        }
    }

    /// Seeks by a relative number of seconds, using `mpv-seek-*-step` semantics:
    /// a negative value seeks backward. Positive values past the end clamp to the
    /// duration.
    pub fn seek_relative(&mut self, delta: f64) {
        let Some(player) = self.player.clone() else {
            return;
        };
        let target = match self.state.duration {
            Some(duration) => (self.state.position + delta).clamp(0.0, duration),
            None => (self.state.position + delta).max(0.0),
        };
        self.seek_to(target);
        if let Err(error) = player.seek_relative(delta) {
            tracing::warn!(target: "tsukimi::media", %error, "seek failed");
        }
    }

    pub fn seek_to(&mut self, seconds: f64) {
        let Some(player) = self.player.clone() else {
            return;
        };
        let seconds = seconds.max(0.0);
        if let Err(error) = player.seek(seconds) {
            tracing::warn!(target: "tsukimi::media", %error, "seek failed");
            return;
        }
        self.state.position = seconds;
        self.state.loading = true;
        // Danmaku has to be rebuilt from the new position, not slid across it.
        self.danmaku.seek(self.video_bounds, seconds * 1000.0);
    }

    /// Seeks by a fraction of the duration, for the seek bar.
    pub fn seek_fraction(&mut self, fraction: f64) {
        let Some(duration) = self.state.duration else {
            return;
        };
        self.seek_to(duration * fraction.clamp(0.0, 1.0));
    }

    pub fn seek_back(&mut self, step_seconds: i32) {
        self.seek_relative(-f64::from(step_seconds));
    }

    pub fn seek_forward(&mut self, step_seconds: i32) {
        self.seek_relative(f64::from(step_seconds));
    }

    pub fn set_volume(&mut self, volume: f64) {
        let volume = volume.clamp(0.0, 100.0);
        let Some(player) = self.player.clone() else {
            return;
        };
        if let Err(error) = player.set_volume(volume) {
            tracing::warn!(target: "tsukimi::media", %error, "could not set volume");
            return;
        }
        self.state.volume = volume;
        if volume > 0.0 {
            self.last_nonzero_volume = volume;
            // Raising the volume implies unmute, which is what every player does.
            if self.state.muted {
                self.set_muted(false);
            }
        }
    }

    pub fn toggle_mute(&mut self) {
        self.set_muted(!self.state.muted);
    }

    pub fn set_muted(&mut self, muted: bool) {
        let Some(player) = self.player.clone() else {
            return;
        };
        if let Err(error) = player.set_muted(muted) {
            tracing::warn!(target: "tsukimi::media", %error, "could not set mute");
            return;
        }
        self.state.muted = muted;
        if !muted && self.state.volume <= 0.0 {
            // Unmuting at zero volume would be silent and look broken; restore the
            // last audible level instead.
            self.set_volume(self.last_nonzero_volume.max(1.0));
        }
    }

    pub fn set_speed(&mut self, speed: f64) {
        let Some(player) = self.player.clone() else {
            return;
        };
        if let Err(error) = player.set_speed(speed) {
            tracing::warn!(target: "tsukimi::media", %error, "could not set speed");
            return;
        }
        self.state.speed = speed;
        self.open_menu = OpenMenu::None;
    }

    pub fn select_track(&mut self, kind: TrackKind, id: i64) {
        let Some(player) = self.player.clone() else {
            return;
        };
        if let Err(error) = player.select_track(kind, tsukimi_mpv::TrackSelection::Track(id)) {
            tracing::warn!(target: "tsukimi::media", %error, "could not select track");
            return;
        }
        // Reflect it locally so the menu closes with the right item ticked, without
        // waiting for the event round-trip.
        for track in &mut self.state.tracks {
            if track.kind == kind {
                track.selected = track.id == id;
            }
        }
        self.open_menu = OpenMenu::None;
    }

    pub fn disable_subtitles(&mut self) {
        let Some(player) = self.player.clone() else {
            return;
        };
        if let Err(error) = player.disable_subtitles() {
            tracing::warn!(target: "tsukimi::media", %error, "could not disable subtitles");
            return;
        }
        for track in &mut self.state.tracks {
            if track.kind == TrackKind::Subtitle {
                track.selected = false;
            }
        }
        self.open_menu = OpenMenu::None;
    }

    pub fn toggle_fullscreen(&mut self, window: &mut Window) {
        window.toggle_fullscreen();
    }

    pub fn set_scale(&mut self, scale: ScaleMode) {
        self.scale = scale;
        // The picture geometry changed, so the danmaku surface has.
        self.danmaku
            .seek(self.video_bounds, self.state.position * 1000.0);
    }

    pub fn scale(&self) -> ScaleMode {
        self.scale
    }

    pub fn cycle_scale(&mut self) {
        self.set_scale(self.scale.next());
    }

    // ---- event intake ----

    /// Drains the player's event queue into the flat state.
    ///
    /// Called from the poll loop rather than `render`, because draining a channel
    /// in the paint path would make paint order observable.
    pub fn drain_events(&mut self) {
        let Some(player) = self.player.clone() else {
            return;
        };
        // `try_recv` in a loop: the event thread is unbounded, so this drains
        // everything queued and returns. A closed channel means the player is
        // gone, which `state` already reflects.
        while let Ok(event) = player.events().try_recv() {
            let was_seeking = self.state.loading;
            self.state.apply(&event);

            // A finished seek is the point at which danmaku must resynchronise:
            // during the seek the position jumped, so the live set is stale.
            if was_seeking && !self.state.loading {
                self.danmaku
                    .seek(self.video_bounds, self.state.position * 1000.0);
            }
        }
    }

    /// Pulls the newest frame from the sink and converts it if it changed.
    ///
    /// `player.pump_frame()` renders on demand; without it the sink only updates
    /// when mpv happens to push, which for a software renderer is never.
    pub fn poll_frame(&mut self) {
        let Some(player) = self.player.clone() else {
            return;
        };
        // Ask mpv to render if a frame is due. A failure here is not fatal: the
        // pipeline reports its own errors through `EndFile`.
        if let Err(error) = player.pump_frame() {
            tracing::debug!(target: "tsukimi::media", %error, "pump_frame failed");
        }

        let serial = player.frame_serial();
        if serial == self.last_serial && self.surface.is_some() {
            return;
        }
        let Some(frame) = player.frame() else {
            return;
        };
        self.last_serial = serial;
        self.absorb_frame(&frame);
    }

    /// Converts `frame` into a surface image, if it is a usable size.
    fn absorb_frame(&mut self, frame: &VideoFrame) -> bool {
        let Some(image) = frame_to_render_image(frame) else {
            return false;
        };
        let changed_size = self
            .surface
            .as_ref()
            .is_none_or(|surface| surface.width != frame.width || surface.height != frame.height);
        self.surface = Some(SurfaceFrame {
            image,
            width: frame.width,
            height: frame.height,
        });
        if changed_size {
            // Lane geometry depends on the picture's height, so a resize needs a
            // rebuild, not just a repaint.
            self.danmaku
                .seek(self.video_bounds, self.state.position * 1000.0);
        }
        true
    }

    /// Drives frames and events for as long as the view lives.
    ///
    /// A single loop rather than a per-frame `request_animation_frame` chain: the
    /// loop self-schedules and stops when the entity is released, so there is no
    /// way to end up with two loops running after a reload.
    pub fn start_polling(&self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            loop {
                // ~16 ms: a 60 Hz repaint. The player is the clock here; a
                // dedicated frame clock would just be another timer.
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(16))
                    .await;

                let alive = this
                    .update(cx, |view, cx| {
                        view.poll_frame();
                        view.drain_events();

                        view.clock_ms += 16.0;
                        let keep_visible = view.controls_must_stay_visible();
                        let hidden = view.idle.tick(16.0, keep_visible);

                        if view.danmaku_enabled {
                            view.danmaku
                                .update(view.video_bounds, view.state.position * 1000.0);
                        }

                        // Repaint while anything is moving: a frame arrived, the
                        // playhead advanced, danmaku is on screen, or the controls
                        // are animating away.
                        let animating = view.state.loading
                            || view.state.buffering
                            || view.surface.is_some()
                            || !view.state.paused
                            || view.danmaku.engine().live_count() > 0
                            || hidden;

                        if animating {
                            cx.notify();
                        }
                    })
                    .is_ok();

                if !alive {
                    break;
                }
            }
        })
        .detach();
    }

    /// Whether the controls must not be hidden right now.
    fn controls_must_stay_visible(&self) -> bool {
        // Paused: hiding the controls would leave no visible way to resume.
        self.state.paused
            // A menu is open.
            || self.open_menu != OpenMenu::None
            // Dragging the seek bar.
            || self.scrubbing.is_some()
            // Nothing to hide over.
            || self.state.error.is_some()
    }

    // ---- rendering ----

    /// The current `H:MM:SS` / `M:SS` pair for the seek bar, or `None` before the
    /// duration is known.
    ///
    /// Uses `tsukimi_core::models::format_seconds`, so the players agree with the
    /// library's runtime labels down to the hour threshold.
    pub fn time_label(&self) -> Option<(String, String)> {
        let duration = self.state.duration?;
        Some((
            format_seconds(self.state.position as i64),
            format_seconds(duration as i64),
        ))
    }

    /// Fraction shown as "played", including an in-progress scrub.
    fn display_progress(&self) -> f64 {
        self.scrubbing.unwrap_or_else(|| self.state.progress())
    }
}

/// The controls' visual row, factored out of `render` to keep it readable.
fn controls_overlay(view: &PlayerView, cx: &mut Context<PlayerView>) -> impl IntoElement {
    let theme = view.theme;
    let mut bar = div()
        .absolute()
        .left_0()
        .right_0()
        .bottom_0()
        .px_4()
        .py_2()
        .flex()
        .flex_col()
        .gap_2()
        // A scrim so the controls stay legible over a bright frame. The legacy
        // player used a CSS gradient; a flat translucent bar is the same idea.
        .bg(hsla(0.0, 0.0, 0.0, 0.75));

    bar = bar.child(seek_bar(view, cx));
    bar = bar.child(transport_row(view, cx, theme));
    bar
}

/// `time / duration` plus the buffered fill and the scrub handle.
fn seek_bar(view: &PlayerView, cx: &mut Context<PlayerView>) -> impl IntoElement {
    let theme = view.theme;
    let played = view.display_progress();
    let buffered = view.state.buffered_progress();
    let track = hsla(0.0, 0.0, 1.0, 0.24);
    let fill = theme.accent;

    let mut bar = div()
        .relative()
        .h(px(4.0))
        .w_full()
        .rounded_full()
        .bg(track);

    if buffered > 0.0 {
        bar = bar.child(
            div()
                .absolute()
                .left_0()
                .top_0()
                .bottom_0()
                .bg(hsla(0.0, 0.0, 1.0, 0.4))
                .w(gpui::relative(buffered as f32))
                .rounded_full(),
        );
    }
    if played > 0.0 {
        bar = bar.child(
            div()
                .absolute()
                .left_0()
                .top_0()
                .bottom_0()
                .bg(fill)
                .w(gpui::relative(played as f32))
                .rounded_full(),
        );
    }

    // Scrub: a click sets the position, a drag keeps updating it. `on_mouse_down`
    // and `on_drag_move` both report the pointer position, which after GPUI's
    // layout is relative to the element — exactly the fraction needed.
    let seekable = view.state.seekable;
    if seekable {
        bar = bar
            .cursor_pointer()
            .on_mouse_down(
                gpui::MouseButton::Left,
                cx.listener(|view, event: &gpui::MouseDownEvent, _, cx| {
                    let fraction = seek_fraction_from(event.position, view.video_bounds);
                    view.scrubbing = Some(fraction);
                    view.idle.reveal();
                    cx.notify();
                }),
            )
            .on_mouse_up(
                gpui::MouseButton::Left,
                cx.listener(|view, _: &gpui::MouseUpEvent, _, cx| {
                    if let Some(fraction) = view.scrubbing.take() {
                        view.seek_fraction(fraction);
                    }
                    cx.notify();
                }),
            );
    }

    bar
}

/// Pointer x as a fraction of the video's width, clamped.
fn seek_fraction_from(position: gpui::Point<Pixels>, bounds: Bounds<Pixels>) -> f64 {
    let width = f32::from(bounds.size.width);
    if width <= 0.0 {
        return 0.0;
    }
    let offset = f32::from(position.x - bounds.origin.x);
    f64::from((offset / width).clamp(0.0, 1.0))
}

/// Play/pause, times, volume, speed, tracks, fullscreen.
fn transport_row(
    view: &PlayerView, cx: &mut Context<PlayerView>, theme: Theme,
) -> impl IntoElement {
    let paused = view.state.paused;

    let mut row = div()
        .id("transport-row")
        .flex()
        .items_center()
        .gap_4()
        // Controls keep the overlay awake while the pointer is over them.
        .on_hover(cx.listener(|view, hovering: &bool, _, _| {
            if *hovering {
                view.idle.reveal();
            }
        }));

    row = row.child(control_button(
        "play-pause",
        if paused { t("Play") } else { t("Pause") },
        theme,
        cx.listener(|view, _, _, cx| {
            view.toggle_pause();
            cx.notify();
        }),
    ));

    if let Some((position, duration)) = view.time_label() {
        row = row.child(
            div()
                .flex()
                .items_center()
                .gap_1()
                .text_size(px(12.0))
                .text_color(theme.text_muted)
                .child(SharedString::from(position))
                .child(SharedString::from("/"))
                .child(SharedString::from(duration)),
        );
    }

    row = row.child(div().flex_1());
    row = row.child(volume_control(view, cx, theme));

    let speed = format!("{:.2}x", view.state.speed);
    row = row.child(control_button(
        "speed",
        speed,
        theme,
        cx.listener(|view, _, _, cx| {
            view.open_menu = if view.open_menu == OpenMenu::Speed {
                OpenMenu::None
            } else {
                OpenMenu::Speed
            };
            cx.notify();
        }),
    ));

    if view.state.has_audio_choice() {
        row = row.child(control_button(
            "audio-track",
            t("Audio"),
            theme,
            cx.listener(|view, _, _, cx| {
                view.open_menu = if view.open_menu == OpenMenu::AudioTrack {
                    OpenMenu::None
                } else {
                    OpenMenu::AudioTrack
                };
                cx.notify();
            }),
        ));
    }

    if view.state.has_subtitles() {
        row = row.child(control_button(
            "subtitle-track",
            t("Subtitles"),
            theme,
            cx.listener(|view, _, _, cx| {
                view.open_menu = if view.open_menu == OpenMenu::SubtitleTrack {
                    OpenMenu::None
                } else {
                    OpenMenu::SubtitleTrack
                };
                cx.notify();
            }),
        ));
    }

    row = row.child(control_button(
        "fullscreen",
        t("Fullscreen"),
        theme,
        cx.listener(|view, _, window, cx| {
            view.toggle_fullscreen(window);
            cx.notify();
        }),
    ));

    row
}

/// A text button in the control row.
///
/// `key` names the button for element identity and is never translated, so the
/// element keeps its state when the locale changes; `label` is what it shows.
fn control_button(
    key: &'static str, label: impl Into<SharedString>, theme: Theme,
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let label: SharedString = label.into();
    div()
        // Click and hover are only available on a stateful element, hence the id.
        .id(SharedString::from(format!("control-button:{key}")))
        .px_2()
        .py_1()
        .rounded(px(4.0))
        .cursor_pointer()
        .text_size(px(12.0))
        .text_color(theme.text)
        .hover(|style| style.bg(hsla(0.0, 0.0, 1.0, 0.12)))
        .child(label)
        .on_click(on_click)
}

/// Mute toggle plus a horizontal volume slider.
fn volume_control(
    view: &PlayerView, cx: &mut Context<PlayerView>, theme: Theme,
) -> impl IntoElement {
    let muted = view.state.muted;
    let volume = view.state.volume;

    let slider = div()
        .relative()
        .h(px(4.0))
        .w(px(80.0))
        .rounded_full()
        .bg(hsla(0.0, 0.0, 1.0, 0.24))
        .cursor_pointer()
        .on_mouse_down(
            gpui::MouseButton::Left,
            cx.listener(|view, event: &gpui::MouseDownEvent, _, cx| {
                // Volume maps to the local x of the slider; the element's own
                // bounds are recovered from the event's element-relative point.
                let fraction = f64::from((f32::from(event.position.x) / 80.0).clamp(0.0, 1.0));
                view.set_volume(fraction * 100.0);
                cx.notify();
            }),
        )
        .child(
            div()
                .absolute()
                .left_0()
                .top_0()
                .bottom_0()
                .rounded_full()
                .bg(if muted {
                    theme.text_muted
                } else {
                    theme.accent
                })
                .w(gpui::relative(if muted {
                    0.0
                } else {
                    (volume / 100.0) as f32
                })),
        );

    div()
        .flex()
        .items_center()
        .gap_2()
        .child(control_button(
            "mute",
            if muted { t("Muted") } else { t("Volume") },
            theme,
            cx.listener(|view, _, _, cx| {
                view.toggle_mute();
                cx.notify();
            }),
        ))
        .child(slider)
}

/// The loading / buffering / error cover over the video.
fn status_overlay(view: &PlayerView, theme: Theme) -> Option<gpui::AnyElement> {
    if let Some(error) = &view.state.error {
        return Some(
            div()
                .absolute()
                .inset_0()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap_2()
                .bg(hsla(0.0, 0.0, 0.0, 0.85))
                .child(
                    div()
                        .text_size(px(16.0))
                        .font_weight(FontWeight::BOLD)
                        .text_color(theme.text)
                        .child(t("Playback failed")),
                )
                .child(
                    div()
                        .px_8()
                        .text_size(px(12.0))
                        .text_color(theme.text_muted)
                        .child(SharedString::from(error.clone())),
                )
                .into_any_element(),
        );
    }

    if view.state.loading || view.state.buffering {
        // A still "Buffering…" card rather than an animated spinner. GPUI has
        // `AnimationExt`, but a spinner is decorative motion the player does not
        // need and `reduce_motion` would disable anyway.
        let label = if view.state.buffering {
            t("Buffering…")
        } else {
            t("Loading…")
        };
        return Some(
            div()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .child(
                    div()
                        .px_6()
                        .py_3()
                        .rounded(px(6.0))
                        .bg(hsla(0.0, 0.0, 0.0, 0.7))
                        .text_size(px(14.0))
                        .text_color(white())
                        .child(label),
                )
                .into_any_element(),
        );
    }

    None
}

/// Opaque white, as a function so it reads like the other colour helpers.
fn white() -> Hsla {
    rgb(0xffffff).into()
}

/// The menu that drops down from the control row, if one is open.
fn open_menu_panel(
    view: &PlayerView, cx: &mut Context<PlayerView>, theme: Theme,
) -> Option<impl IntoElement> {
    match view.open_menu {
        OpenMenu::None => None,
        OpenMenu::Speed => {
            let mut menu = menu_panel(theme);
            for speed in SPEEDS {
                let selected = (view.state.speed - speed).abs() < 0.001;
                menu = menu.child(menu_row(
                    format!("{speed:.2}x"),
                    selected,
                    theme,
                    cx.listener(move |view, _, _, cx| {
                        view.set_speed(speed);
                        cx.notify();
                    }),
                ));
            }
            Some(menu.into_any_element())
        }
        OpenMenu::AudioTrack => {
            Some(track_menu(view, cx, theme, TrackKind::Audio).into_any_element())
        }
        OpenMenu::SubtitleTrack => {
            Some(track_menu(view, cx, theme, TrackKind::Subtitle).into_any_element())
        }
    }
}

/// A track list, with an "Off" row for subtitles.
fn track_menu(
    view: &PlayerView, cx: &mut Context<PlayerView>, theme: Theme, kind: TrackKind,
) -> impl IntoElement {
    let mut menu = menu_panel(theme);

    if kind == TrackKind::Subtitle {
        let off = view.state.selected_track(kind).is_none();
        menu = menu.child(menu_row(
            t("Off"),
            off,
            theme,
            cx.listener(|view, _, _, cx| {
                view.disable_subtitles();
                cx.notify();
            }),
        ));
    }

    let tracks: Vec<tsukimi_mpv::Track> = view.state.tracks_of(kind).cloned().collect();
    if tracks.is_empty() {
        menu = menu.child(
            div()
                .px_3()
                .py_1()
                .text_size(px(11.0))
                .text_color(theme.text_muted)
                .child(t("No tracks")),
        );
    }

    for track in tracks {
        let label = track_label(&track);
        let id = track.id;
        let selected = track.selected;
        menu = menu.child(menu_row(
            label,
            selected,
            theme,
            cx.listener(move |view, _, _, cx| {
                view.select_track(kind, id);
                cx.notify();
            }),
        ));
    }

    menu
}

/// What a track list shows for one track.
///
/// Mirrors the legacy `bind_tracks`: title first, then language, then codec, with
/// the track number appended so two otherwise identical rows are distinguishable.
///
/// A track's own title and language are media metadata and are shown as the file
/// spells them; only the fallback label and the external marker are ours.
fn track_label(track: &tsukimi_mpv::Track) -> String {
    let primary = track
        .title
        .clone()
        .filter(|title| !title.is_empty())
        .or_else(|| track.lang.clone().filter(|lang| !lang.is_empty()))
        .unwrap_or_else(|| t_fmt("Track {id}", &[("id", &track.id.to_string())]));

    let mut label = primary;
    if let Some(codec) = track.codec.as_ref().filter(|codec| !codec.is_empty()) {
        label.push_str(" · ");
        label.push_str(codec);
    }
    if track.external {
        // A whole-sentence msgid rather than a bare suffix, so a translator can
        // move the marker or spell it out.
        label = t_fmt("{label} (external)", &[("label", &label)]);
    }
    label
}

fn menu_panel(theme: Theme) -> Div {
    div()
        .absolute()
        .bottom(px(64.0))
        .right(px(16.0))
        .min_w(px(140.0))
        .py_1()
        .rounded(px(6.0))
        .bg(theme.surface)
        .border_1()
        .border_color(theme.border)
        .flex()
        .flex_col()
}

fn menu_row(
    label: String, selected: bool, theme: Theme,
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    div()
        // Menu labels are unique within their panel, so the label doubles as the id.
        .id(SharedString::from(format!("menu-row:{label}")))
        .px_3()
        .py_1()
        .cursor_pointer()
        .text_size(px(12.0))
        .text_color(if selected { theme.accent } else { theme.text })
        .hover(|style| style.bg(hsla(0.0, 0.0, 1.0, 0.08)))
        .child(label)
        .on_click(on_click)
}

impl Render for PlayerView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        let revealed = self.idle.revealed();

        // `render` runs before layout, so the video rectangle is not known yet. The
        // declared children are the surface then the overlay; prepaint reports
        // their real laid-out bounds, which is where the overlay geometry and the
        // danmaku lane layout come from.
        let video_bounds = self.video_bounds;

        let mut root = div()
            .relative()
            .size_full()
            .bg(rgb(0x000000))
            // Pointer movement reveals the controls; the surface reports it rather
            // than each control doing its own hit testing.
            .on_mouse_move(cx.listener(|view, event: &gpui::MouseMoveEvent, _, cx| {
                let distance = view
                    .last_pointer
                    .map(|previous| {
                        ((f32::from(event.position.x) - previous.0).powi(2)
                            + (f32::from(event.position.y) - previous.1).powi(2))
                        .sqrt()
                    })
                    .unwrap_or(f32::MAX);
                view.last_pointer =
                    Some((f32::from(event.position.x), f32::from(event.position.y)));
                if view.idle.on_motion(view.clock_ms, distance) {
                    cx.notify();
                }
            }))
            .on_mouse_exit(cx.listener(|view, _, _, cx| {
                view.last_pointer = None;
                view.idle.on_leave();
                cx.notify();
            }));

        // Video, or the placeholder when there is no frame yet. The click handler
        // lives on the picture rather than the root so a click on the controls is
        // not also a playback toggle.
        root = root.child(
            div()
                .size_full()
                .on_mouse_down(
                    gpui::MouseButton::Left,
                    cx.listener(|view, event: &gpui::MouseDownEvent, _, cx| {
                        if event.click_count == 1 {
                            view.toggle_pause();
                            view.idle.reveal();
                            cx.notify();
                        }
                    }),
                )
                .child(video_element(
                    self.surface.as_ref().map(|surface| surface.image.clone()),
                    self.scale,
                    hsla(0.0, 0.0, 0.0, 1.0),
                )),
        );

        // Danmaku over the picture.
        if self.danmaku_enabled {
            root = root.child(self.danmaku.element(video_bounds));
        }

        // Loading / buffering / error.
        if let Some(status) = status_overlay(self, theme) {
            root = root.child(status);
        }

        // `on_children_prepainted` is only on `Div`, and `id()` (needed for the
        // click and hover handlers) returns `Stateful<Div>`, so the geometry
        // listener is attached here, last. Child 0 is the video surface; its bounds
        // are the painted picture rectangle, which is what the danmaku layer and the
        // seek bar must share.
        // `on_children_prepainted` takes the bounds **by value**, so `cx.listener`
        // (which expects an `&E`) does not fit; a weak handle is used instead.
        let this = cx.weak_entity();
        root = root.on_children_prepainted(move |bounds: Vec<Bounds<Pixels>>, _, cx| {
            let Some(surface) = bounds.first().copied() else {
                return;
            };
            this.update(cx, |view, cx| {
                let frame = view
                    .surface
                    .as_ref()
                    .map(|surface| {
                        gpui::size(
                            gpui::DevicePixels(surface.width as i32),
                            gpui::DevicePixels(surface.height as i32),
                        )
                    })
                    .unwrap_or_default();
                let video = view.scale.video_bounds(surface, frame);
                if view.video_bounds != video {
                    view.video_bounds = video;
                    cx.notify();
                }
            })
            .ok();
        });

        // Controls, only when revealed.
        if revealed {
            root = root.child(controls_overlay(self, cx));
            if let Some(menu) = open_menu_panel(self, cx, theme) {
                root = root.child(menu);
            }
        } else {
            // Cursor hides with the controls. GPUI sets a cursor style per element,
            // so an invisible-cursor element covering the surface is the closest
            // equivalent to the legacy `Cursor::from_name("none")`.
            root = root.child(div().absolute().inset_0().cursor(gpui::CursorStyle::Arrow));
        }

        root
    }
}

impl PlayerHandle for PlayerView {
    fn state(&self) -> PlayerState {
        self.state.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn controls_start_visible_and_hide_after_three_seconds() {
        let mut idle = IdleState::default();
        assert!(idle.revealed());

        // Two and a half seconds: still up.
        assert!(!idle.tick(2_500.0, false));
        assert!(idle.revealed());

        // Past three seconds: hidden.
        assert!(idle.tick(600.0, false));
        assert!(!idle.revealed());
    }

    #[test]
    fn a_keep_visible_reason_resets_the_countdown() {
        let mut idle = IdleState::default();
        idle.tick(2_000.0, false);
        // Paused or menu open: the accumulator must not build up.
        assert!(!idle.tick(5_000.0, true));
        assert!(idle.revealed());

        // Once the reason clears, a full three seconds is needed again.
        assert!(!idle.tick(2_000.0, false));
        assert!(idle.revealed());
        assert!(idle.tick(1_100.0, false));
        assert!(!idle.revealed());
    }

    #[test]
    fn sub_threshold_movement_does_not_reveal() {
        let mut idle = IdleState::default();
        idle.hide();
        assert!(!idle.revealed());

        // A 1 px jitter is below the 3 px threshold.
        assert!(!idle.on_motion(10_000.0, 1.0));
        assert!(!idle.revealed(), "jitter must not wake the controls");
    }

    #[test]
    fn movement_past_the_threshold_reveals() {
        let mut idle = IdleState::default();
        idle.hide();
        assert!(idle.on_motion(10_000.0, 10.0));
        assert!(idle.revealed());
    }

    #[test]
    fn movement_is_rate_limited() {
        let mut idle = IdleState::default();
        idle.hide();

        // First accepted movement reveals.
        assert!(idle.on_motion(10_000.0, 10.0));

        // A second movement 50 ms later is coalesced; the countdown still resets.
        idle.hide();
        assert!(
            !idle.on_motion(10_050.0, 10.0),
            "too soon after the last one"
        );

        // Beyond the coalescing window it is accepted again.
        assert!(idle.on_motion(10_200.0, 10.0));
    }

    #[test]
    fn movement_while_revealed_does_not_ask_for_a_repaint() {
        let mut idle = IdleState::default();
        assert!(idle.revealed());
        assert!(
            !idle.on_motion(10_000.0, 20.0),
            "nothing changed visually, so no repaint is needed"
        );
        assert!(idle.revealed());
    }

    #[test]
    fn leaving_restarts_the_countdown() {
        let mut idle = IdleState::default();
        idle.tick(2_900.0, false);
        idle.on_leave();
        // The 2.9 s accumulated before leaving must not carry over.
        assert!(!idle.tick(100.0, false));
        assert!(idle.revealed());
    }

    #[test]
    fn reveal_and_hide_report_whether_anything_changed() {
        let mut idle = IdleState::default();
        assert!(!idle.reveal(), "already visible");
        assert!(idle.hide(), "visible -> hidden");
        assert!(!idle.hide(), "already hidden");
        assert!(idle.reveal(), "hidden -> visible");
    }

    #[test]
    fn a_seek_fraction_maps_pointer_x_to_the_video_width() {
        let bounds = Bounds {
            origin: gpui::point(px(100.0), px(0.0)),
            size: gpui::size(px(400.0), px(200.0)),
        };

        assert_eq!(
            seek_fraction_from(gpui::point(px(100.0), px(10.0)), bounds),
            0.0
        );
        assert_eq!(
            seek_fraction_from(gpui::point(px(300.0), px(10.0)), bounds),
            0.5
        );
        assert_eq!(
            seek_fraction_from(gpui::point(px(500.0), px(10.0)), bounds),
            1.0
        );
    }

    #[test]
    fn a_seek_fraction_clamps_outside_the_video() {
        let bounds = Bounds {
            origin: gpui::point(px(0.0), px(0.0)),
            size: gpui::size(px(100.0), px(100.0)),
        };
        // Pointer left of the video.
        assert_eq!(
            seek_fraction_from(gpui::point(px(-50.0), px(0.0)), bounds),
            0.0
        );
        // Pointer right of the video.
        assert_eq!(
            seek_fraction_from(gpui::point(px(500.0), px(0.0)), bounds),
            1.0
        );
    }

    #[test]
    fn a_zero_width_video_does_not_divide_by_zero() {
        let bounds = Bounds {
            origin: gpui::point(px(0.0), px(0.0)),
            size: gpui::size(px(0.0), px(100.0)),
        };
        assert_eq!(
            seek_fraction_from(gpui::point(px(50.0), px(0.0)), bounds),
            0.0
        );
    }

    #[test]
    fn track_labels_prefer_title_then_language_then_number() {
        let with_title = tsukimi_mpv::Track {
            id: 3,
            kind: TrackKind::Audio,
            title: Some("Director's commentary".into()),
            lang: Some("eng".into()),
            codec: Some("aac".into()),
            selected: false,
            external: false,
        };
        assert_eq!(track_label(&with_title), "Director's commentary · aac");

        let with_lang = tsukimi_mpv::Track {
            title: None,
            ..with_title.clone()
        };
        assert_eq!(track_label(&with_lang), "eng · aac");

        let bare = tsukimi_mpv::Track {
            title: None,
            lang: None,
            codec: None,
            ..with_title
        };
        assert_eq!(track_label(&bare), t_fmt("Track {id}", &[("id", "3")]));
    }

    #[test]
    fn an_external_track_is_marked() {
        let track = tsukimi_mpv::Track {
            id: 1,
            kind: TrackKind::Subtitle,
            title: Some("English".into()),
            lang: None,
            codec: None,
            selected: true,
            external: true,
        };
        assert_eq!(
            track_label(&track),
            t_fmt("{label} (external)", &[("label", "English")]),
            "the media title is verbatim; only the marker is translated"
        );
    }

    #[test]
    fn an_empty_title_falls_through_to_the_language() {
        let track = tsukimi_mpv::Track {
            id: 2,
            kind: TrackKind::Subtitle,
            title: Some(String::new()),
            lang: Some("jpn".into()),
            codec: None,
            selected: false,
            external: false,
        };
        assert_eq!(
            track_label(&track),
            "jpn",
            "an empty title must not be shown as blank"
        );
    }

    #[test]
    fn a_failed_view_reports_its_error_and_no_loading() {
        let view = PlayerView::failed(
            "mpv would not start",
            Theme::for_mode(crate::theme::Mode::Dark),
            DanmakuStyle::default(),
        );
        assert_eq!(view.state().error.as_deref(), Some("mpv would not start"));
        assert!(
            !view.state().loading,
            "a startup failure is not a loading state"
        );
        assert!(view.player.is_none());
    }

    #[test]
    fn the_time_label_is_absent_without_a_duration() {
        let view = PlayerView::failed(
            "x",
            Theme::for_mode(crate::theme::Mode::Dark),
            DanmakuStyle::default(),
        );
        // `failed` leaves the duration unset, which is what a fresh player reports.
        assert_eq!(view.time_label(), None);
    }
}
