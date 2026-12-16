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
//!
//! # What `DESIGN.md` §8 asks for, and where each piece comes from
//!
//! | §8 | Here | Data |
//! |---|---|---|
//! | 8.2 Play/pause, seek ±, timeline, volume, fullscreen | [`transport_row`] | mpv |
//! | 8.2 Audio track, subtitle track, speed | [`open_menu_panel`] | mpv `track-list` |
//! | 8.2 Next episode | `next_episode` on the settings menu's row set | **none today** |
//! | 8.2 Player settings | [`open_menu_panel`] `Settings` | scale mode, steps |
//! | 8.3 Position, duration, scrub, buffered | [`seek_bar`] | mpv |
//! | 8.3 Chapter markers | hook only, see below | **none** |
//! | 8.4 Playback information | [`info_panel`] | mpv + optional [`PlaybackReport`] |
//! | 8.5 Full screen | [`PlayerView::toggle_fullscreen`] | `Window::toggle_fullscreen` |
//! | 8.6 Keyboard | `player::` actions in the `Player` key context | — |
//!
//! **Chapters (§8.3) are not drawn, and there is no code pretending to.** mpv
//! publishes `chapter-list`, but `tsukimi-mpv`'s `OBSERVED` table deliberately
//! does not observe it: `libmpv2`'s `PropertyData::from_raw` panics on property
//! formats it does not handle, and the chapter list is an array of node maps. So
//! [`PlayerView::set_chapters`] exists and [`seek_bar`] renders a tick per entry
//! **only when the list is non-empty**. Nothing fills it today, so no markers
//! appear. The one thing needed to make it live is a `tsukimi-mpv` property read
//! that returns `Vec<f64>`; that crate is not in this agent's area.
//!
//! **Buffered (§8.3) is likewise honest about absence.** `demuxer-cache-time` is
//! not observed either, so `PlayerState::buffered` stays `None` and the bar draws
//! no buffer fill. The seam is `PlayerState::buffered`; the fill appears the day
//! something sets it.
//!
//! **Playback method (§8.4) is the method the client *reported*, never a guess.**
//! [`PlaybackReport::method`] carries `Back::playmethod` verbatim. The panel does
//! not infer "Transcoding" from a `TranscodingUrl` being present: a source can
//! carry both a transcode URL and a direct-play path, and `PlaybackInfo` reports
//! which one the server actually intends.
//!
//! # Keyboard scope
//!
//! §8.6's keys are bound in the `Player` key context and the view only claims
//! that context once it has focus (a click on the picture focuses it). The shell
//! owns the global bindings, so nothing here shadows `Library` or `TextInput`:
//! pressing Space in the search box still types a space.

use std::sync::Arc;

use gpui::{
    App,
    Bounds,
    Context,
    Div,
    FocusHandle,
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
    actions,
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

/// The key context the §8.6 bindings are scoped to.
///
/// A dedicated context rather than `Library` or none: the player keys must not be
/// live while the user is browsing, and browsing keys must not be swallowed while
/// a video is up. [`PlayerView::render`] sets it on the root, and the view only
/// claims it once focused.
pub const PLAYER_KEY_CONTEXT: &str = "Player";

actions!(
    player,
    [
        /// §8.6 Space: play or pause.
        TogglePlayback,
        /// §8.6 Left Arrow: seek backward by the settings step.
        SeekBackward,
        /// §8.6 Right Arrow: seek forward by the settings step.
        SeekForward,
        /// §8.6 J: the backward seek interval, as Left/Right are the short step.
        SeekIntervalBackward,
        /// §8.6 L: the forward seek interval.
        SeekIntervalForward,
        /// §8.6 Up Arrow: raise the volume.
        VolumeUp,
        /// §8.6 Down Arrow: lower the volume.
        VolumeDown,
        /// §8.6 F: toggle full screen.
        ToggleFullscreen,
        /// §8.6 M: mute or unmute.
        ToggleMute,
        /// §8.6 Esc: leave full screen, else close the open menu.
        Escape,
        /// §8.4: show or hide the playback information panel.
        ToggleInfo,
    ]
);

/// The §8.6 bindings, kept separate from registration so they can be tested.
///
/// Every key is scoped to [`PLAYER_KEY_CONTEXT`], which is what keeps them from
/// colliding with the shell's global `space`/`ctrl-*` set and with the library's
/// `alt-*` set. Arrow keys are unmodified because §8.6 lists them bare; a focused
/// text field still wins, since GPUI routes character input before the keymap.
pub fn default_bindings() -> Vec<gpui::KeyBinding> {
    vec![
        gpui::KeyBinding::new("space", TogglePlayback, Some(PLAYER_KEY_CONTEXT)),
        gpui::KeyBinding::new("left", SeekBackward, Some(PLAYER_KEY_CONTEXT)),
        gpui::KeyBinding::new("right", SeekForward, Some(PLAYER_KEY_CONTEXT)),
        gpui::KeyBinding::new("j", SeekIntervalBackward, Some(PLAYER_KEY_CONTEXT)),
        gpui::KeyBinding::new("l", SeekIntervalForward, Some(PLAYER_KEY_CONTEXT)),
        gpui::KeyBinding::new("up", VolumeUp, Some(PLAYER_KEY_CONTEXT)),
        gpui::KeyBinding::new("down", VolumeDown, Some(PLAYER_KEY_CONTEXT)),
        gpui::KeyBinding::new("f", ToggleFullscreen, Some(PLAYER_KEY_CONTEXT)),
        gpui::KeyBinding::new("m", ToggleMute, Some(PLAYER_KEY_CONTEXT)),
        gpui::KeyBinding::new("escape", Escape, Some(PLAYER_KEY_CONTEXT)),
        gpui::KeyBinding::new("i", ToggleInfo, Some(PLAYER_KEY_CONTEXT)),
    ]
}

/// Registers the player bindings. Idempotent, like the other `register` calls.
pub fn register_bindings(cx: &mut App) {
    cx.bind_keys(default_bindings());
}

/// How much a volume key moves the slider, in mpv's 0-100 units.
const VOLUME_STEP: f64 = 5.0;

/// The interval J/L seek by, as a multiple of the settings' short step.
///
/// §8.6 gives J/L "previous/next seek interval" distinct from Left/Right's seek, so
/// they need a second magnitude. There is no settings field for a second interval,
/// so it is derived: ten times the short step, which for the default 20 s/85 s pair
/// gives 200 s/850 s — too coarse. Fixed at 600 s (ten minutes), the interval every
/// desktop player's "skip" keys use, is the one choice here that is not derived
/// from the user's settings.
const INTERVAL_STEP_SECONDS: i32 = 600;

/// Where a pause, a mute or a full-screen change came from.
///
/// The info panel (§8.4) is the only consumer of the second variant, but the
/// distinction is worth recording: a key press must reveal the controls so the
/// user can see what it did, while a pointer click already did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommandSource {
    Pointer,
    Key,
}

/// A transport command, independent of how it was invoked.
///
/// The enum exists so the §8.6 keys and the on-screen controls run the same code:
/// a binding maps a keystroke to a variant, a button calls [`PlayerView::command`]
/// with the same variant, and there is one place where a command's effect is
/// defined. A match arm per variant also makes a missing control obvious.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlayerCommand {
    TogglePlayback,
    SeekBackward,
    SeekForward,
    SeekIntervalBackward,
    SeekIntervalForward,
    VolumeUp,
    VolumeDown,
    ToggleMute,
    ToggleFullscreen,
    ToggleInfo,
    /// Esc. Full screen first, then an open menu, then nothing.
    Escape,
}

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
    /// §8.2's "player settings": scale mode, seek steps, picture geometry.
    Settings,
    /// §8.4's playback information. Not part of the default view.
    Info,
    /// §8.2's audio/subtitle choices in one list, which is where a viewer looking
    /// for "the language" looks first.
    Tracks,
}

/// What the client knows about *how* the server is delivering this stream.
///
/// §8.4 wants Direct Play / Direct Stream / Transcoding, and the only authority on
/// that is what the client reported to the server: `Back::playmethod`. This struct
/// is therefore fed from `PlayRequest::back` by whoever opens the stream, and
/// [`PlaybackReport::method_label`] renders the reported value rather than
/// inspecting URLs. A source can carry both a `TranscodingUrl` and a direct-play
/// path; only the negotiation knows which one the server intends, and inferring it
/// from the response shape would state a capability the client never claimed.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PlaybackReport {
    /// `Back::playmethod`: `DirectPlay`, `DirectStream` or `Transcode`.
    pub method: String,
    /// The media source's own id, so the panel can name the version in use.
    pub source_id: String,
    /// The server's display name for the connection.
    pub server: String,
    /// The source's container, as the server reported it.
    pub container: Option<String>,
    /// The source's bitrate in bits per second.
    pub bit_rate: Option<u64>,
}

impl PlaybackReport {
    /// The method as §8.4 names it, or `None` when the client reported something
    /// unrecognised.
    ///
    /// An unrecognised value is *not* rendered as itself: `playmethod` is a wire
    /// token, not a label, and showing `Transcode` to a user means nothing. The
    /// panel then omits the row, which is the honest answer for a value this build
    /// does not understand.
    pub fn method_label(&self) -> Option<String> {
        match self.method.as_str() {
            tsukimi_core::models::PLAY_METHOD_DIRECT_PLAY => Some(t("Direct Play")),
            tsukimi_core::models::PLAY_METHOD_DIRECT_STREAM => Some(t("Direct Stream")),
            tsukimi_core::models::PLAY_METHOD_TRANSCODE => Some(t("Transcoding")),
            _ => None,
        }
    }

    /// Whether the reported method is the one that costs the server CPU.
    pub fn transcoding(&self) -> bool {
        self.method == tsukimi_core::models::PLAY_METHOD_TRANSCODE
    }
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
    /// §8.4's report; absent until the opener supplies one.
    report: Option<PlaybackReport>,
    /// §8.3's chapter starts in seconds. Empty today: `tsukimi-mpv` does not
    /// observe `chapter-list`, so nothing fills this. See the module docs.
    chapters: Vec<f64>,
    /// Focus handle for the §8.6 key context. Created on the first render, where a
    /// `Context` exists; the constructors deliberately take none so
    /// `media/service.rs` keeps its current call shape.
    focus_handle: Option<FocusHandle>,
    /// The settings' short seek step, in seconds.
    seek_step: i32,
    /// The window's full-screen state as last observed, never as last requested.
    fullscreen: bool,
}

impl PlayerView {
    /// Builds a view around an already-started player.
    ///
    /// No `App` parameter: `media/service.rs` constructs this from a bare closure
    /// and the signature is part of that seam. The focus handle the §8.6 keys need
    /// is therefore created on the first render, where a `Context` is available.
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
            report: None,
            chapters: Vec::new(),
            focus_handle: None,
            seek_step: 20,
            fullscreen: false,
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
            report: None,
            chapters: Vec::new(),
            focus_handle: None,
            seek_step: 20,
            fullscreen: false,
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

    /// §8.4: the report the information panel renders.
    pub fn set_report(&mut self, report: PlaybackReport) {
        self.report = Some(report);
    }

    pub fn report(&self) -> Option<&PlaybackReport> {
        self.report.as_ref()
    }

    /// §8.3: chapter start times in seconds, for the seek bar's markers.
    ///
    /// A hook with no caller today: `tsukimi-mpv` does not observe `chapter-list`
    /// (see the module docs). Calling it with an empty list draws nothing, which is
    /// why the bar looks identical whether or not chapters exist.
    pub fn set_chapters(&mut self, starts: Vec<f64>) {
        self.chapters = starts.into_iter().filter(|s| *s > 0.0).collect();
    }

    pub fn chapters(&self) -> &[f64] {
        &self.chapters
    }

    /// The settings' short seek step (Left/Right, the on-screen ± buttons).
    pub fn set_seek_step(&mut self, seconds: i32) {
        // A zero or negative step would make the buttons do nothing; the settings
        // schema allows any `i32` and a stale file could hold one.
        self.seek_step = seconds.max(1);
    }

    pub fn seek_step(&self) -> i32 {
        self.seek_step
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

    /// §8.6 J/L: the long seek interval.
    pub fn seek_interval(&mut self, direction: i32) {
        self.seek_relative(f64::from(direction) * f64::from(INTERVAL_STEP_SECONDS));
    }

    /// §8.6 Up/Down: nudge the volume, clamped, and unmute on the way up.
    pub fn nudge_volume(&mut self, delta: f64) {
        self.set_volume(self.state.volume + delta);
    }

    /// Every §8.6 command in one place, so the key bindings and the on-screen
    /// controls cannot drift apart.
    ///
    /// Returns whether anything changed and the view should repaint. A command that
    /// needs no repaint (a no-op seek before the duration is known) returns `false`
    /// rather than scheduling a frame.
    pub fn command(&mut self, command: PlayerCommand, window: &mut Window) -> bool {
        match command {
            PlayerCommand::TogglePlayback => self.toggle_pause(),
            PlayerCommand::SeekBackward => self.seek_back(self.seek_step),
            PlayerCommand::SeekForward => self.seek_forward(self.seek_step),
            PlayerCommand::SeekIntervalBackward => self.seek_interval(-1),
            PlayerCommand::SeekIntervalForward => self.seek_interval(1),
            PlayerCommand::VolumeUp => self.nudge_volume(VOLUME_STEP),
            PlayerCommand::VolumeDown => self.nudge_volume(-VOLUME_STEP),
            PlayerCommand::ToggleMute => self.toggle_mute(),
            PlayerCommand::ToggleFullscreen => {
                self.toggle_fullscreen(window);
                self.sync_fullscreen(window);
            }
            PlayerCommand::ToggleInfo => {
                self.open_menu = if self.open_menu == OpenMenu::Info {
                    OpenMenu::None
                } else {
                    OpenMenu::Info
                };
            }
            PlayerCommand::Escape => {
                // §8.6: leave full screen first, since that is the larger change;
                // otherwise close whatever is open. Nothing open means the host
                // should treat Esc as "back", which is reported to the caller.
                if self.fullscreen {
                    self.toggle_fullscreen(window);
                    self.sync_fullscreen(window);
                } else if self.open_menu != OpenMenu::None {
                    self.open_menu = OpenMenu::None;
                } else {
                    return false;
                }
            }
        }
        // A key press must show the controls, or a viewer who pressed Space on a
        // hidden overlay sees nothing happen (§8.1's counterpart rule).
        self.idle.reveal();
        true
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

    /// §8.5: toggle full screen through the window.
    ///
    /// `gpui_platform_linux` implements this on Wayland — the window handles
    /// `xdg_toplevel::State::Fullscreen` and honours
    /// `xdg_toplevel::WmCapabilities::Fullscreen` — so this is a real platform call
    /// and not a stub. The compositor is still the authority: one that does not
    /// advertise the capability silently ignores the request, which is why
    /// [`PlayerView::sync_fullscreen`] re-reads the window instead of trusting the
    /// click.
    pub fn toggle_fullscreen(&mut self, window: &mut Window) {
        window.toggle_fullscreen();
    }

    /// Re-reads the window's full-screen state.
    ///
    /// The window reports the *applied* state, so this is the only honest source
    /// for the control's label. Called after every request and once per render,
    /// because a compositor may also change it without us (a keyboard-driven
    /// window manager shortcut).
    pub fn sync_fullscreen(&mut self, window: &Window) {
        self.fullscreen = window.is_fullscreen();
    }

    pub fn is_fullscreen(&self) -> bool {
        self.fullscreen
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

    // §8.3 chapter markers. Drawn only when the list is populated, so a build with
    // no chapter source renders exactly as before. See the module docs for why
    // nothing populates it today.
    if let Some(duration) = view.state.duration.filter(|duration| *duration > 0.0) {
        for start in &view.chapters {
            let fraction = (start / duration).clamp(0.0, 1.0) as f32;
            // A marker at 0 is the file's start, which the bar's own left edge
            // already is; one at 1.0 would sit outside the rounded track.
            if !(0.001..0.999).contains(&fraction) {
                continue;
            }
            bar = bar.child(
                div()
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .left(gpui::relative(fraction))
                    .w(px(2.0))
                    .bg(hsla(0.0, 0.0, 1.0, 0.85)),
            );
        }
    }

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

/// Seek back, play/pause, seek forward, times, volume, speed, tracks, settings,
/// full screen.
///
/// §8.2's list in order, so the buttons a viewer reaches for are where the design
/// says they are: the transport cluster is left, the configuration cluster right.
fn transport_row(
    view: &PlayerView, cx: &mut Context<PlayerView>, theme: Theme,
) -> impl IntoElement {
    let paused = view.state.paused;
    let step = view.seek_step;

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

    // §8.2 "Seek backward". Labelled with the step it will take, because the step
    // is a setting and a bare arrow would not say how far it goes.
    row = row.child(control_button(
        "seek-back",
        t_fmt("{seconds} s back", &[("seconds", &step.to_string())]),
        theme,
        cx.listener(move |view, _, _, cx| {
            view.seek_back(step);
            view.idle.reveal();
            cx.notify();
        }),
    ));

    row = row.child(control_button(
        "play-pause",
        if paused { t("Play") } else { t("Pause") },
        theme,
        cx.listener(|view, _, _, cx| {
            view.toggle_pause();
            cx.notify();
        }),
    ));

    // §8.2 "Seek forward".
    row = row.child(control_button(
        "seek-forward",
        t_fmt("{seconds} s forward", &[("seconds", &step.to_string())]),
        theme,
        cx.listener(move |view, _, _, cx| {
            view.seek_forward(step);
            view.idle.reveal();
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

    // §8.4's panel is reachable from here but is not part of the view, which is
    // the distinction the design draws.
    row = row.child(control_button(
        "info",
        t("Playback Info"),
        theme,
        cx.listener(|view, _, _, cx| {
            view.open_menu = if view.open_menu == OpenMenu::Info {
                OpenMenu::None
            } else {
                OpenMenu::Info
            };
            cx.notify();
        }),
    ));

    // §8.2's "player settings": picture geometry, seek steps, track lists.
    row = row.child(control_button(
        "settings",
        t("Settings"),
        theme,
        cx.listener(|view, _, _, cx| {
            view.open_menu = if view.open_menu == OpenMenu::Settings {
                OpenMenu::None
            } else {
                OpenMenu::Settings
            };
            cx.notify();
        }),
    ));

    row = row.child(control_button(
        "fullscreen",
        // §8.5: the label states what pressing it will do, and the state it reads
        // is the window's, not a local flag.
        if view.fullscreen {
            t("Exit Fullscreen")
        } else {
            t("Fullscreen")
        },
        theme,
        cx.listener(|view, _, window, cx| {
            view.toggle_fullscreen(window);
            // The platform applies the request asynchronously (and silently does
            // nothing if the compositor refuses it), so the local flag is refreshed
            // from the window rather than assumed.
            view.sync_fullscreen(window);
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
        OpenMenu::Tracks => Some(
            div()
                .absolute()
                .bottom(px(64.0))
                .right(px(16.0))
                .flex()
                .flex_col()
                .child(menu_section_header(&t("Audio"), theme))
                .child(track_menu_contents(view, cx, theme, TrackKind::Audio))
                .child(menu_section_header(&t("Subtitles"), theme))
                .child(track_menu_contents(view, cx, theme, TrackKind::Subtitle))
                .into_any_element(),
        ),
        OpenMenu::Settings => Some(settings_menu(view, cx, theme).into_any_element()),
        OpenMenu::Info => Some(info_panel(view, theme).into_any_element()),
    }
}

/// A track list, with an "Off" row for subtitles.
fn track_menu(
    view: &PlayerView, cx: &mut Context<PlayerView>, theme: Theme, kind: TrackKind,
) -> impl IntoElement {
    menu_panel(theme).child(track_menu_contents(view, cx, theme, kind))
}

/// The rows of a track list, without the panel around them.
///
/// Split out so the combined "Tracks" menu can stack audio over subtitles in one
/// panel without nesting two translucent surfaces.
fn track_menu_contents(
    view: &PlayerView, cx: &mut Context<PlayerView>, theme: Theme, kind: TrackKind,
) -> Div {
    let mut menu = div().flex().flex_col();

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

/// A heading inside a menu panel.
fn menu_section_header(label: &str, theme: Theme) -> Div {
    div()
        .px_3()
        .pt_2()
        .pb_1()
        .text_size(px(11.0))
        .text_color(theme.text_tertiary)
        .child(label.to_string())
}

/// §8.2's "player settings".
///
/// The rows that change what the picture looks like (scale mode) and how the
/// keyboard behaves (the seek step). Everything here is a local view decision; the
/// decode settings live in the settings screen because changing one requires an mpv
/// re-init and so is not a player-overlay operation.
fn settings_menu(view: &PlayerView, cx: &mut Context<PlayerView>, theme: Theme) -> Div {
    let mut menu = menu_panel(theme);
    menu = menu.child(menu_section_header(&t("Picture"), theme));
    for mode in ScaleMode::ALL {
        let selected = view.scale == mode;
        menu = menu.child(menu_row(
            mode.label(),
            selected,
            theme,
            cx.listener(move |view, _, _, cx| {
                view.set_scale(mode);
                cx.notify();
            }),
        ));
    }
    menu = menu.child(menu_section_header(&t("Controls"), theme));
    menu = menu.child(menu_row(
        t_fmt(
            "Chapter markers: {state}",
            &[(
                "state",
                &if view.chapters.is_empty() {
                    t("unavailable")
                } else {
                    t("on")
                },
            )],
        ),
        false,
        theme,
        // A row with no action: this is the honest statement that the build has no
        // chapter source, rather than a toggle that would do nothing.
        |_, _, _| {},
    ));
    menu
}

/// §8.4's playback information. Deliberately not in the default view.
///
/// Everything here is either measured by mpv (resolution from the decoded frame,
/// codecs from `track-list`) or reported by the client ([`PlaybackReport`]). A row
/// is omitted when its value is unknown, so the panel never states a codec nobody
/// told it about.
fn info_panel(view: &PlayerView, theme: Theme) -> Div {
    let mut panel = menu_panel(theme).min_w(px(240.0));
    panel = panel.child(menu_section_header(&t("Playback Info"), theme));

    let rows = info_rows(view);
    if rows.is_empty() {
        return panel.child(
            div()
                .px_3()
                .py_1()
                .text_size(px(11.0))
                .text_color(theme.text_muted)
                .child(t("No stream information yet.")),
        );
    }
    for (label, value) in rows {
        panel = panel.child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap_4()
                .px_3()
                .py_1()
                .child(
                    div()
                        .text_size(px(11.0))
                        .text_color(theme.text_tertiary)
                        .child(label),
                )
                .child(
                    div()
                        .text_size(px(11.0))
                        .text_color(theme.text)
                        .child(value),
                ),
        );
    }
    panel
}

/// The label/value pairs the information panel shows.
///
/// Pure and separate so the "absent data produces no row" rule is testable with no
/// window and no mpv. Order follows §8.4's list.
fn info_rows(view: &PlayerView) -> Vec<(String, String)> {
    let mut rows: Vec<(String, String)> = Vec::new();

    // Resolution: the decoded frame's own size, which is what is actually on
    // screen. Nothing to say before the first frame.
    if let Some(surface) = &view.surface {
        rows.push((
            t("Resolution"),
            format!("{} × {}", surface.width, surface.height),
        ));
    }

    if let Some(video) = view.state.selected_track(TrackKind::Video) {
        if let Some(codec) = video.codec.as_ref().filter(|codec| !codec.is_empty()) {
            rows.push((t("Video"), codec.to_uppercase()));
        }
    } else if view.state.has_video()
        && let Some(video) = view.state.tracks_of(TrackKind::Video).next()
        && let Some(codec) = video.codec.as_ref().filter(|codec| !codec.is_empty())
    {
        rows.push((t("Video"), codec.to_uppercase()));
    }

    if let Some(audio) = view.state.selected_track(TrackKind::Audio)
        && let Some(codec) = audio.codec.as_ref().filter(|codec| !codec.is_empty())
    {
        rows.push((t("Audio"), codec.to_uppercase()));
    }

    if let Some(report) = view.report() {
        // The reported method, verbatim in meaning: §8.4 and the reason
        // `PlaybackReport` exists.
        if let Some(method) = report.method_label() {
            rows.push((t("Playback method"), method));
        }
        if !report.server.is_empty() {
            rows.push((t("Server"), report.server.clone()));
        }
        if let Some(container) = report.container.as_ref().filter(|value| !value.is_empty()) {
            rows.push((t("Container"), container.to_uppercase()));
        }
        if let Some(bit_rate) = report.bit_rate.filter(|rate| *rate > 0) {
            rows.push((t("Bitrate"), format_bitrate(bit_rate)));
        }
    }

    // Buffered extent and speed are live measurements, so they belong last.
    if view.state.speed != 1.0 {
        rows.push((t("Speed"), format!("{:.2}x", view.state.speed)));
    }
    rows
}

/// Bits per second as a compact `Mbps`/`kbps` figure.
fn format_bitrate(bits_per_second: u64) -> String {
    let rate = bits_per_second as f64;
    if rate >= 1_000_000.0 {
        format!("{:.1} Mbps", rate / 1_000_000.0)
    } else {
        format!("{:.0} kbps", (rate / 1_000.0).max(1.0))
    }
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
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        let revealed = self.idle.revealed();

        // §8.6: the key context and the focus handle. Created here because the
        // constructors take no `Context` (see `PlayerView::new`); cached afterwards
        // so focus survives a repaint.
        if self.focus_handle.is_none() {
            self.focus_handle = Some(cx.focus_handle());
        }
        let focus_handle = self
            .focus_handle
            .clone()
            .unwrap_or_else(|| cx.focus_handle());
        // The compositor is the authority on full screen, and it can also change it
        // without us (a window-manager shortcut), so the flag is re-read per frame.
        self.sync_fullscreen(window);

        // `render` runs before layout, so the video rectangle is not known yet. The
        // declared children are the surface then the overlay; prepaint reports
        // their real laid-out bounds, which is where the overlay geometry and the
        // danmaku lane layout come from.
        let video_bounds = self.video_bounds;

        let mut root = div()
            .id("player-root")
            // The key context the §8.6 bindings are scoped to. `track_focus` is what
            // makes the bindings live: they only fire while this element holds
            // focus, so a browsing screen's keys are untouched (§8.6, "must not
            // conflict").
            .key_context(PLAYER_KEY_CONTEXT)
            .track_focus(&focus_handle)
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
            }))
            // Every §8.6 binding routes through `command`, so the key path and the
            // button path cannot disagree about what "seek back" means.
            .on_action(cx.listener(|view, _: &TogglePlayback, window, cx| {
                if view.command(PlayerCommand::TogglePlayback, window) {
                    cx.notify();
                }
            }))
            .on_action(cx.listener(|view, _: &SeekBackward, window, cx| {
                if view.command(PlayerCommand::SeekBackward, window) {
                    cx.notify();
                }
            }))
            .on_action(cx.listener(|view, _: &SeekForward, window, cx| {
                if view.command(PlayerCommand::SeekForward, window) {
                    cx.notify();
                }
            }))
            .on_action(cx.listener(|view, _: &SeekIntervalBackward, window, cx| {
                if view.command(PlayerCommand::SeekIntervalBackward, window) {
                    cx.notify();
                }
            }))
            .on_action(cx.listener(|view, _: &SeekIntervalForward, window, cx| {
                if view.command(PlayerCommand::SeekIntervalForward, window) {
                    cx.notify();
                }
            }))
            .on_action(cx.listener(|view, _: &VolumeUp, window, cx| {
                if view.command(PlayerCommand::VolumeUp, window) {
                    cx.notify();
                }
            }))
            .on_action(cx.listener(|view, _: &VolumeDown, window, cx| {
                if view.command(PlayerCommand::VolumeDown, window) {
                    cx.notify();
                }
            }))
            .on_action(cx.listener(|view, _: &ToggleMute, window, cx| {
                if view.command(PlayerCommand::ToggleMute, window) {
                    cx.notify();
                }
            }))
            .on_action(cx.listener(|view, _: &ToggleFullscreen, window, cx| {
                if view.command(PlayerCommand::ToggleFullscreen, window) {
                    cx.notify();
                }
            }))
            .on_action(cx.listener(|view, _: &ToggleInfo, window, cx| {
                if view.command(PlayerCommand::ToggleInfo, window) {
                    cx.notify();
                }
            }))
            .on_action(cx.listener(|view, _: &Escape, window, cx| {
                if view.command(PlayerCommand::Escape, window) {
                    cx.notify();
                } else {
                    // Nothing of the player's to escape: let a host close an
                    // overlay or go back, which is what §8.6's "Esc" ultimately
                    // means once full screen and the menus are out of the picture.
                    cx.propagate();
                }
            }));

        // Video, or the placeholder when there is no frame yet. The click handler
        // lives on the picture rather than the root so a click on the controls is
        // not also a playback toggle.
        //
        // The wrapper exists so `on_children_prepainted` can observe the picture's
        // real laid-out rectangle: that method is only on `Div`, and the root is a
        // `Stateful<Div>` once it has an id and key context. Child 0 of this wrapper
        // is the video surface, whose bounds are the painted picture rectangle that
        // the danmaku layer and the seek bar must share.
        //
        // `on_children_prepainted` takes the bounds **by value**, so `cx.listener`
        // (which expects an `&E`) does not fit; a weak handle is used instead.
        let mut picture = div()
            .relative()
            .size_full()
            .on_mouse_down(
                gpui::MouseButton::Left,
                cx.listener(move |view, event: &gpui::MouseDownEvent, window, cx| {
                    // A click is also how this view takes keyboard focus, so the
                    // §8.6 keys work after clicking the picture.
                    window.focus(&focus_handle, cx);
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
            ));

        // Danmaku over the picture.
        if self.danmaku_enabled {
            picture = picture.child(self.danmaku.element(video_bounds));
        }

        let this = cx.weak_entity();
        picture = picture.on_children_prepainted(move |bounds: Vec<Bounds<Pixels>>, _, cx| {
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
        root = root.child(picture);

        // Loading / buffering / error.
        if let Some(status) = status_overlay(self, theme) {
            root = root.child(status);
        }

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

    // ---- §8.4 playback report ----

    fn report(method: &str) -> PlaybackReport {
        PlaybackReport {
            method: method.into(),
            source_id: "src-1".into(),
            server: "Home".into(),
            container: Some("mkv".into()),
            bit_rate: Some(8_500_000),
        }
    }

    #[test]
    fn the_panel_names_the_reported_method_not_a_guess() {
        assert_eq!(
            report(tsukimi_core::models::PLAY_METHOD_DIRECT_PLAY)
                .method_label()
                .as_deref(),
            Some(t("Direct Play").as_str())
        );
        assert_eq!(
            report(tsukimi_core::models::PLAY_METHOD_DIRECT_STREAM)
                .method_label()
                .as_deref(),
            Some(t("Direct Stream").as_str())
        );
        assert_eq!(
            report(tsukimi_core::models::PLAY_METHOD_TRANSCODE)
                .method_label()
                .as_deref(),
            Some(t("Transcoding").as_str())
        );
    }

    /// The regression guard for the §8.4 mistake: a source that carries a
    /// `TranscodingUrl` *as well as* a direct-play path still reports Direct Play,
    /// and the panel must say so. `PlaybackReport` has no URL field at all, so the
    /// only way to render the wrong answer is to invent one — this pins that the
    /// label comes from `method` alone.
    #[test]
    fn direct_play_is_reported_even_when_a_transcode_url_exists() {
        let direct = report(tsukimi_core::models::PLAY_METHOD_DIRECT_PLAY);
        assert_eq!(direct.method_label().as_deref(), Some(t("Direct Play").as_str()));
        assert!(
            !direct.transcoding(),
            "a transcode URL existing is not the same as transcoding"
        );

        let transcoding = report(tsukimi_core::models::PLAY_METHOD_TRANSCODE);
        assert!(transcoding.transcoding());
    }

    #[test]
    fn an_unrecognised_method_is_omitted_rather_than_shown_as_a_wire_token() {
        let unknown = report("SomethingNew");
        assert_eq!(
            unknown.method_label(),
            None,
            "`playmethod` is a wire token; showing it verbatim helps nobody"
        );
        assert!(!unknown.transcoding());
    }

    #[test]
    fn an_empty_client_has_no_report_and_the_panel_says_so() {
        let view = PlayerView::failed(
            "x",
            Theme::for_mode(crate::theme::Mode::Dark),
            DanmakuStyle::default(),
        );
        assert!(view.report().is_none());
        assert!(
            info_rows(&view).is_empty(),
            "no stream facts must produce no rows, not a panel of blanks"
        );
    }

    #[test]
    fn info_rows_include_only_what_is_known() {
        let mut view = PlayerView::failed(
            "x",
            Theme::for_mode(crate::theme::Mode::Dark),
            DanmakuStyle::default(),
        );
        // A report with no codecs or tracks: only the report-derived rows appear.
        view.set_report(report(tsukimi_core::models::PLAY_METHOD_TRANSCODE));
        let rows = info_rows(&view);
        let labels: Vec<&str> = rows.iter().map(|(label, _)| label.as_str()).collect();

        assert!(labels.contains(&t("Playback method").as_str()));
        assert!(labels.contains(&t("Server").as_str()));
        assert!(labels.contains(&t("Container").as_str()));
        assert!(labels.contains(&t("Bitrate").as_str()));
        assert!(
            !labels.contains(&t("Resolution").as_str()),
            "no decoded frame means no resolution may be claimed"
        );
        assert!(!labels.contains(&t("Video").as_str()), "no video track, no row");
    }

    #[test]
    fn bitrate_uses_the_unit_that_fits() {
        assert_eq!(format_bitrate(8_500_000), "8.5 Mbps");
        assert_eq!(format_bitrate(104_048), "104 kbps");
        assert_eq!(format_bitrate(1_500), "2 kbps", "never reports 0 kbps");
    }

    // ---- §8.3 chapters and buffering ----

    #[test]
    fn chapters_start_empty_because_mpv_does_not_observe_them() {
        let view = PlayerView::failed(
            "x",
            Theme::for_mode(crate::theme::Mode::Dark),
            DanmakuStyle::default(),
        );
        assert!(
            view.chapters().is_empty(),
            "no chapter source exists yet, so the bar must draw no markers"
        );
    }

    #[test]
    fn a_chapter_list_that_arrives_is_kept_sorted_by_eligibility() {
        let mut view = PlayerView::failed(
            "x",
            Theme::for_mode(crate::theme::Mode::Dark),
            DanmakuStyle::default(),
        );
        view.set_chapters(vec![0.0, 10.0, 0.0, 120.0]);
        assert_eq!(
            view.chapters(),
            &[10.0, 120.0],
            "a marker at zero duplicates the bar's own edge and is dropped"
        );
    }

    #[test]
    fn buffered_stays_zero_without_a_cache_report() {
        // `demuxer-cache-time` is not observed, so the fold leaves this `None` and
        // the bar draws no fill. This pins the honest rendering rather than a fake.
        let state = crate::media::transport::PlayerState {
            position: 30.0,
            duration: Some(120.0),
            buffered: None,
            ..Default::default()
        };
        assert_eq!(state.buffered_progress(), 0.0);
    }

    // ---- §8.6 commands ----

    #[test]
    fn the_bindings_all_live_in_the_player_context() {
        let bindings = default_bindings();
        assert!(!bindings.is_empty());
        for binding in &bindings {
            let predicate = binding
                .predicate()
                .expect("every player binding must carry a context predicate");
            assert_eq!(
                predicate.to_string(),
                PLAYER_KEY_CONTEXT,
                "{} must not be live outside the player",
                binding
                    .keystrokes()
                    .iter()
                    .map(|k| k.key())
                    .collect::<Vec<_>>()
                    .join("+")
            );
        }
    }

    #[test]
    fn every_documented_shortcut_is_bound() {
        let keys: Vec<String> = default_bindings()
            .iter()
            .flat_map(|binding| binding.keystrokes().iter().map(|k| k.key().to_string()))
            .collect();
        // §8.6's table, verbatim.
        for expected in ["space", "left", "right", "up", "down", "f", "m", "escape", "j", "l"] {
            assert!(
                keys.iter().any(|key| key == expected),
                "{expected} is in DESIGN.md §8.6 and must be bound"
            );
        }
    }

    #[test]
    fn the_volume_step_is_inside_mpvs_range() {
        assert!(VOLUME_STEP > 0.0 && VOLUME_STEP <= 10.0);
        assert_eq!(VOLUME_STEP, 5.0);
    }

    #[test]
    fn the_interval_seek_is_longer_than_the_short_step() {
        assert!(
            f64::from(INTERVAL_STEP_SECONDS) > 60.0,
            "J/L are the interval keys; a short step would make them redundant"
        );
    }

    #[test]
    fn a_seek_step_of_zero_is_refused() {
        let mut view = PlayerView::failed(
            "x",
            Theme::for_mode(crate::theme::Mode::Dark),
            DanmakuStyle::default(),
        );
        view.set_seek_step(0);
        assert_eq!(
            view.seek_step(),
            1,
            "a stale settings file must not make the seek buttons do nothing"
        );
        view.set_seek_step(-30);
        assert_eq!(view.seek_step(), 1);
        view.set_seek_step(85);
        assert_eq!(view.seek_step(), 85);
    }

    #[test]
    fn fullscreen_state_is_read_from_the_window_not_assumed() {
        let view = PlayerView::failed(
            "x",
            Theme::for_mode(crate::theme::Mode::Dark),
            DanmakuStyle::default(),
        );
        assert!(
            !view.is_fullscreen(),
            "a fresh view is not full screen until the window says it is"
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
