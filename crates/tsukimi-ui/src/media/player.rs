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
//! | `volume_bar`/`update_volume_button`, mute toggle | [`volume_overlay`] and [`volume_menu`], with the last non-zero volume remembered |
//! | `set_fullscreened` | [`PlayerView::toggle_fullscreen`] |
//! | `playback_speed_button`, speed indicator | [`speed_menu`] |
//! | `set_audio_and_video_tracks_dropdown`, `bind_tracks` | [`track_menu`] |
//! | `on_motion`/`on_leave`/`on_enter` + 3 s `reset_fade_timeout` | [`IdleState`] with the same timings |
//! | `title_label1`/`title_label2`, `_back_button` | [`top_bar`], two lines and a stop-and-quit arrow |
//! | `_previous_button`/`_next_button` (`mpv.previous/next-video`) | [`transport_row`], over the playlist |
//! | `_playlist_button` + `AdwOverlaySplitView`/`mpv_playlist` | [`playlist_sidebar`] |
//! | `playback_speed_indicator`, audio/subtitle/volume/danmaku/settings/fullscreen buttons | [`transport_row`] |
//! | `volume_bar` (a `VolumeBar` overlay that shows while the level changes) | [`volume_overlay`] |
//! | `danmaku_popover` | [`danmaku_menu`] |
//! | `win.show-help-overlay` (`AdwShortcutsDialog`) | [`shortcuts_panel`] |
//! | `loading_box`+`spinner` on `PausedForCache`/`Seek` | [`loading_overlay`] |
//! | `on_error`, `fail_playback`, `retry_fallback` | `PlayerState::error` and the error pane |
//! | `letterbox` handling, `video_scale` fit modes | [`ScaleMode`] |
//!
//! # The Advanced Settings page
//!
//! GTK's `control_sidebar.rs` page is implemented in [`advanced`] over its
//! `mpv_control_sidebar.ui`: the same grouped cards, spin rows with units,
//! switches, expanders with brush resets, inline choice lists and radio groups,
//! and the same split between settings-backed rows and per-playback ones. It
//! reads its mpv properties on demand in the background when the page opens
//! (never from `render`), and writes each edit straight to mpv and, for the rows
//! GTK bound, to the settings document.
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
//! **Buffered (§8.3) comes from mpv's `demuxer-cache-time`.** It is one of the
//! observed properties, folded into `PlayerState::buffered`, which the seek bar
//! draws as the light fill behind the played part. mpv reports it as unavailable
//! for a stream with no active cache, and the bar then draws no fill at all
//! rather than keeping a stale extent from the previous file.
//!
//! **End of file is an event, not a poll.** With `keep-open=yes` mpv pauses at the
//! end of a file and never emits `EndFile`; `eof-reached` is therefore observed in
//! `tsukimi-mpv` and forwarded as `PropertyChange::EofReached` on every change.
//! [`PlayerView`] acts on the rising edge only (`PlayerView::apply_eof`), and
//! that happens on every intake pass — including while paused or minimised in the
//! mini player — so the playback end action (`PlayNext`, `Loop`, `Pause`) runs
//! exactly once regardless of whether the expanded picture is mounted. A seek or a
//! new file clears the edge, and an unavailable flag (a manual stop, an unloaded
//! file) means "not at the end", so neither is mistaken for an end of stream.
//!
//! **Playback method (§8.4) is the method the client *reported*, never a guess.**
//! [`PlaybackReport::method`] carries `Back::playmethod` verbatim. The panel does
//! not infer "Transcoding" from a `TranscodingUrl` being present: a source can
//! carry both a transcode URL and a direct-play path, and `PlaybackInfo` reports
//! which one the server actually intends.
//!
//! # Keyboard scope
//!
//! §8.6's keys are bound in the `Player` key context. The window registers them
//! process-wide ([`register_bindings`]), and the context is what keeps them live
//! only while the player is mounted and focused: the view claims focus when it is
//! first shown, and a click on the picture is the explicit refocus. A focused
//! child is never displaced. The shell's global `space` is excluded from the
//! `Player` context, so nothing here shadows `Library` or `TextInput`: pressing
//! Space in the search box still types a space.
//!
//! # Which keys, and why they moved
//!
//! The set is GTK's, not §8.6's first draft: `mpv_shortcuts_window.ui` lists the
//! accelerators the desktop build answered to, and this port answers to the same
//! ones — Up/Down seek ±60 s rather than nudging the volume (that is `0`/`9`),
//! `<Shift>Left`/`<Shift>Right` seek exactly one second, `,`/`.` step a frame,
//! `[`/`]`/`{`/`}`/BackSpace scale and reset the speed, `j` cycles subtitle
//! tracks, `l` sets the A-B loop, `v` hides subtitles, `n`/`p` move through the
//! playlist, Page_Up/Page_Down change chapter, `q` stops, F1 shows the shortcuts
//! panel. Space, the plain arrows, `f`, `m`, `i` and Esc are where §8.6 and GTK
//! already agreed. Every one of them routes through [`PlayerView::command`], so
//! the panel [`shortcuts_panel`] draws and the keys that fire cannot drift.

use std::{
    collections::HashMap,
    sync::{
        Arc,
        Mutex,
        OnceLock,
        atomic::{
            AtomicBool,
            AtomicU64,
            Ordering,
        },
    },
    time::Duration,
};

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
    prelude::FluentBuilder as _,
    px,
    rgb,
};
use tsukimi_core::{
    models::format_seconds,
    settings::SettingsHandle,
};
use tsukimi_mpv::{
    MpvPlayer,
    PlayerEvent,
    PropertyChange,
    PropertyValueOut,
    PropertyValueType,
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
        service::PlayerChrome,
        transport::{
            PlayerHandle,
            PlayerState,
            snapshot_from,
        },
        video_surface::{
            ScaleMode,
            frame_to_render_image,
            render_target,
            video_element,
        },
    },
    theme::Theme,
};

/// How long the controls stay up after the last pointer movement.
const IDLE_HIDE_MS: f64 = 3_000.0;

/// Tick while the player is minimised. The picture is not mounted, so only the
/// event intake runs, and it does not need a frame cadence.
const MINIMISED_TICK: Duration = Duration::from_millis(250);

/// How often the loop samples the pending-work flags while a picture is moving.
///
/// The render callback runs on an mpv thread and may not wake a gpui foreground
/// task (its waker is thread-local, and the test scheduler treats a cross-thread
/// wake as non-determinism), so the callback sets an atomic flag and the loop
/// samples it. 4 ms is fast enough for a 240 Hz source, and a sample only starts
/// a pump when mpv actually raised a frame or repaint flag, so it costs a
/// handful of atomic loads and one `try_recv` when nothing happened.
const PLAYING_POLL: Duration = Duration::from_millis(4);

/// Pending-flag sample cadence while no frames are expected.
///
/// A paused or ended player produces no video of its own, but a seek or a resize
/// still publishes one; 50 ms keeps that responsive without the old 16 ms tick's
/// constant work. Local overlays (volume, controls countdown, diagnostics) still
/// get exact deadlines from [`PlayerView::next_timer_deadline_ms`], which this
/// only caps.
const PAUSED_POLL: Duration = Duration::from_millis(50);

/// Sample cadence while the demuxer is paused for cache.
///
/// No frame is due, but the resume notification must be picked up quickly or the
/// picture would hitch after every stall. This is a temporary state, not the
/// player's baseline.
const BUFFERING_POLL: Duration = Duration::from_millis(16);

/// How often `TSUKIMI_FRAME_STATS=1` reports pipeline counts.
const FRAME_STATS_INTERVAL_MS: f64 = 5_000.0;

/// First and longest delay between retries while the first frame is missing.
const FRAME_RETRY_MIN_MS: f64 = 8.0;
const FRAME_RETRY_MAX_MS: f64 = 250.0;

/// Shortest wait between two polling iterations.
///
/// A deadline that has already passed (a wanted pump, a one-shot diagnostics read)
/// computes as 0 ms, and a zero-length wait would sample again without ever giving
/// the executor's timer a chance — a spin in production and a stalled virtual clock
/// in tests. One millisecond is imperceptible and keeps every iteration awaiting.
const MIN_POLL_WAIT: Duration = Duration::from_millis(1);

/// How often the diagnostics (`cache-speed`, the info panel) are read.
const PROBE_INTERVAL_MS: f64 = 500.0;

/// Minimum pointer travel that counts as "the user moved", as the legacy 3 px test.
const MOTION_THRESHOLD: f32 = 3.0;

/// Rate limit on reveal handling, from the legacy `MIN_MOTION_TIME`.
const MOTION_COALESCE_MS: f64 = 100.0;

/// Speeds offered by the speed menu.
const SPEEDS: [f64; 9] = [0.25, 0.5, 0.75, 1.0, 1.25, 1.5, 1.75, 2.0, 3.0];

/// One numeric control on the advanced-settings page.
///
/// `step`, `min` and `max` are in the units the row displays, and `scale`
/// converts those to what mpv stores: subtitle and audio delays are edited in
/// whole milliseconds while mpv keeps seconds. Keeping both in one row is what
/// lets `+`/`-` land exactly on the values GTK's `AdwSpinRow`s produced.
#[derive(Clone, Copy)]
pub(super) struct AdvancedProperty {
    pub(super) name: &'static str,
    /// The row title, an original GTK msgid.
    pub(super) label: &'static str,
    /// The dimmed second line, when the legacy row had one.
    pub(super) subtitle: Option<&'static str>,
    pub(super) kind: PropertyValueType,
    /// mpv value × `scale` = displayed value.
    pub(super) scale: f64,
    pub(super) step: f64,
    pub(super) min: f64,
    pub(super) max: f64,
    pub(super) decimals: usize,
    /// Where an edit is written in the settings document, if GTK bound the row.
    pub(super) persisted: Option<PersistedNumber>,
}

/// The numeric settings fields the legacy sidebar bound.
///
/// The GTK build's `SETTINGS.bind` calls made these survive a restart; the
/// per-playback rows (offsets, colour grading, deband tuning) had no binding and
/// deliberately stay that way.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PersistedNumber {
    SubtitlePosition,
    SubtitleSize,
    SubtitleScale,
    SubtitleBorderSize,
    SubtitleShadowOffset,
}

pub(super) const ADVANCED_PROPERTIES: &[AdvancedProperty] = &[
    AdvancedProperty {
        name: "brightness",
        label: "Brightness",
        subtitle: None,
        kind: PropertyValueType::Int,
        scale: 1.0,
        step: 1.0,
        min: -100.0,
        max: 100.0,
        decimals: 0,
        persisted: None,
    },
    AdvancedProperty {
        name: "contrast",
        label: "Contrast",
        subtitle: None,
        kind: PropertyValueType::Int,
        scale: 1.0,
        step: 1.0,
        min: -100.0,
        max: 100.0,
        decimals: 0,
        persisted: None,
    },
    AdvancedProperty {
        name: "saturation",
        label: "Saturation",
        subtitle: None,
        kind: PropertyValueType::Int,
        scale: 1.0,
        step: 1.0,
        min: -100.0,
        max: 100.0,
        decimals: 0,
        persisted: None,
    },
    AdvancedProperty {
        name: "hue",
        label: "Hue",
        subtitle: None,
        kind: PropertyValueType::Int,
        scale: 1.0,
        step: 1.0,
        min: -100.0,
        max: 100.0,
        decimals: 0,
        persisted: None,
    },
    AdvancedProperty {
        name: "gamma",
        label: "Gamma",
        subtitle: None,
        kind: PropertyValueType::Int,
        scale: 1.0,
        step: 1.0,
        min: -100.0,
        max: 100.0,
        decimals: 0,
        persisted: None,
    },
    AdvancedProperty {
        name: "sub-pos",
        label: "Position",
        subtitle: None,
        kind: PropertyValueType::Int,
        scale: 1.0,
        step: 1.0,
        min: 1.0,
        max: 150.0,
        decimals: 0,
        persisted: Some(PersistedNumber::SubtitlePosition),
    },
    AdvancedProperty {
        name: "sub-font-size",
        label: "Subtitle Text Size",
        subtitle: Some("This option only takes effect for srt subtitles"),
        kind: PropertyValueType::Double,
        scale: 1.0,
        step: 1.0,
        min: 1.0,
        max: 500.0,
        decimals: 0,
        persisted: Some(PersistedNumber::SubtitleSize),
    },
    AdvancedProperty {
        name: "sub-scale",
        label: "Subtitle Text Scale",
        subtitle: Some("This affects ASS subtitles as well"),
        kind: PropertyValueType::Double,
        scale: 1.0,
        step: 0.01,
        min: 0.0,
        max: 5.0,
        decimals: 2,
        persisted: Some(PersistedNumber::SubtitleScale),
    },
    AdvancedProperty {
        name: "sub-border-size",
        label: "Border Size",
        subtitle: None,
        kind: PropertyValueType::Int,
        scale: 1.0,
        step: 1.0,
        min: 0.0,
        max: 100.0,
        decimals: 0,
        persisted: Some(PersistedNumber::SubtitleBorderSize),
    },
    AdvancedProperty {
        name: "sub-shadow-offset",
        label: "Shadow Offset",
        subtitle: None,
        kind: PropertyValueType::Int,
        scale: 1.0,
        step: 1.0,
        min: 0.0,
        max: 100.0,
        decimals: 0,
        persisted: Some(PersistedNumber::SubtitleShadowOffset),
    },
    AdvancedProperty {
        name: "sub-delay",
        label: "Offset",
        subtitle: Some("Unit: ms"),
        kind: PropertyValueType::Double,
        scale: 1000.0,
        step: 50.0,
        min: -10_000.0,
        max: 10_000.0,
        decimals: 0,
        persisted: None,
    },
    AdvancedProperty {
        name: "sub-speed",
        label: "Speed",
        subtitle: None,
        kind: PropertyValueType::Double,
        scale: 1.0,
        step: 0.01,
        min: 0.1,
        max: 10.0,
        decimals: 2,
        persisted: None,
    },
    AdvancedProperty {
        name: "audio-delay",
        label: "Audio Offset",
        subtitle: Some("Unit: ms"),
        kind: PropertyValueType::Double,
        scale: 1000.0,
        step: 50.0,
        min: -10_000.0,
        max: 10_000.0,
        decimals: 0,
        persisted: None,
    },
    AdvancedProperty {
        name: "deband",
        label: "Video Deband",
        subtitle: None,
        kind: PropertyValueType::Flag,
        scale: 1.0,
        step: 1.0,
        min: 0.0,
        max: 1.0,
        decimals: 0,
        persisted: None,
    },
    AdvancedProperty {
        name: "deband-iterations",
        label: "Deband Iterations",
        subtitle: None,
        kind: PropertyValueType::Int,
        scale: 1.0,
        step: 1.0,
        min: 1.0,
        max: 16.0,
        decimals: 0,
        persisted: None,
    },
    AdvancedProperty {
        name: "deband-threshold",
        label: "Deband Threshold",
        subtitle: None,
        kind: PropertyValueType::Double,
        scale: 1.0,
        step: 1.0,
        min: 0.0,
        max: 4096.0,
        decimals: 0,
        persisted: None,
    },
    AdvancedProperty {
        name: "deband-range",
        label: "Deband Range",
        subtitle: None,
        kind: PropertyValueType::Double,
        scale: 1.0,
        step: 1.0,
        min: 1.0,
        max: 64.0,
        decimals: 0,
        persisted: None,
    },
    AdvancedProperty {
        name: "deband-grain",
        label: "Deband Grain",
        subtitle: None,
        kind: PropertyValueType::Double,
        scale: 1.0,
        step: 1.0,
        min: 0.0,
        max: 4096.0,
        decimals: 0,
        persisted: None,
    },
];

/// Rounds a read-back property to the precision its control displays.
///
/// mpv returns binary floats (`0.1` can read back as `0.10000000000000001`), and
/// the sidebar formats every value to two decimals. Quantising the stored value
/// first keeps repeated `+`/`-` steps from drifting and makes the `decimals`
/// column of [`ADVANCED_PROPERTIES`] the one place the precision is defined.
#[cfg(test)]
fn quantize_property(value: PropertyValueOut, decimals: usize) -> PropertyValueOut {
    let PropertyValueOut::Double(value) = value else {
        return value;
    };
    if !value.is_finite() {
        return PropertyValueOut::Double(value);
    }
    let factor = 10f64.powi(i32::try_from(decimals.min(6)).unwrap_or(6));
    PropertyValueOut::Double((value * factor).round() / factor)
}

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
        /// GTK's `<Shift>Left`: seek backward exactly one second.
        SeekBackSecond,
        /// GTK's `<Shift>Right`: seek forward exactly one second.
        SeekForwardSecond,
        /// GTK's Up Arrow: the long seek interval, forward.
        SeekIntervalForward,
        /// GTK's Down Arrow: the long seek interval, backward.
        SeekIntervalBackward,
        /// GTK's `,`: step one frame backward.
        StepFrameBackward,
        /// GTK's `.`: step one frame forward.
        StepFrameForward,
        /// §8.6 Up Arrow: raise the volume.
        VolumeUp,
        /// §8.6 Down Arrow: lower the volume.
        VolumeDown,
        /// GTK's `[`: playback speed down by 10%.
        SpeedDown,
        /// GTK's `]`: playback speed up by 10%.
        SpeedUp,
        /// GTK's `{`: halve the playback speed.
        SpeedHalve,
        /// GTK's `}`: double the playback speed.
        SpeedDouble,
        /// GTK's BackSpace: back to 1.00x.
        SpeedReset,
        /// GTK's `j`: cycle subtitle tracks forward.
        CycleSubtitleForward,
        /// GTK's `<Shift>j`: cycle subtitle tracks backward.
        CycleSubtitleBackward,
        /// GTK's `v`: show or hide the selected subtitle track.
        ToggleSubtitles,
        /// GTK's `l`: set or clear the A-B loop points.
        ToggleAbLoop,
        /// GTK's `n`: the next playlist entry.
        NextPlaylist,
        /// GTK's `p`: the previous playlist entry.
        PrevPlaylist,
        /// GTK's Page_Down: the next chapter.
        ChapterNext,
        /// GTK's Page_Up: the previous chapter.
        ChapterPrevious,
        /// F: toggle full screen.
        ToggleFullscreen,
        /// §8.6 M: mute or unmute.
        ToggleMute,
        /// §8.6 Esc: leave full screen, else close the open menu.
        Escape,
        /// §8.4: show or hide the playback information panel.
        ToggleInfo,
        /// GTK's right-click "Playlist": show or hide the playlist sidebar.
        TogglePlaylist,
        /// GTK's `q`: stop and quit the player.
        Quit,
        /// F1: the keyboard shortcuts panel.
        ShowShortcuts,
    ]
);

/// The §8.6 bindings, kept separate from registration so they can be tested.
///
/// Every key is scoped to [`PLAYER_KEY_CONTEXT`], which is what keeps them from
/// colliding with the shell's global `space`/`ctrl-*` set and with the library's
/// `alt-*` set. Arrow keys are unmodified because §8.6 lists them bare; a focused
/// text field still wins, since GPUI routes character input before the keymap.
pub fn default_bindings() -> Vec<gpui::KeyBinding> {
    // The key set is GTK's own: `mpv_shortcuts_window.ui` lists these
    // accelerators, and the keys the player commands answer to are the ones the
    // desktop build answered to. Arrows and the frame-step keys are bare because
    // that is what the shortcuts dialog shows; a focused text field still wins,
    // since GPUI routes character input before the keymap.
    vec![
        gpui::KeyBinding::new("space", TogglePlayback, Some(PLAYER_KEY_CONTEXT)),
        gpui::KeyBinding::new("left", SeekBackward, Some(PLAYER_KEY_CONTEXT)),
        gpui::KeyBinding::new("right", SeekForward, Some(PLAYER_KEY_CONTEXT)),
        gpui::KeyBinding::new("shift-left", SeekBackSecond, Some(PLAYER_KEY_CONTEXT)),
        gpui::KeyBinding::new("shift-right", SeekForwardSecond, Some(PLAYER_KEY_CONTEXT)),
        gpui::KeyBinding::new("up", SeekIntervalForward, Some(PLAYER_KEY_CONTEXT)),
        gpui::KeyBinding::new("down", SeekIntervalBackward, Some(PLAYER_KEY_CONTEXT)),
        gpui::KeyBinding::new("comma", StepFrameBackward, Some(PLAYER_KEY_CONTEXT)),
        gpui::KeyBinding::new("period", StepFrameForward, Some(PLAYER_KEY_CONTEXT)),
        gpui::KeyBinding::new("[", SpeedDown, Some(PLAYER_KEY_CONTEXT)),
        gpui::KeyBinding::new("]", SpeedUp, Some(PLAYER_KEY_CONTEXT)),
        gpui::KeyBinding::new("shift-[", SpeedHalve, Some(PLAYER_KEY_CONTEXT)),
        gpui::KeyBinding::new("shift-]", SpeedDouble, Some(PLAYER_KEY_CONTEXT)),
        gpui::KeyBinding::new("backspace", SpeedReset, Some(PLAYER_KEY_CONTEXT)),
        gpui::KeyBinding::new("j", CycleSubtitleForward, Some(PLAYER_KEY_CONTEXT)),
        gpui::KeyBinding::new("shift-j", CycleSubtitleBackward, Some(PLAYER_KEY_CONTEXT)),
        gpui::KeyBinding::new("v", ToggleSubtitles, Some(PLAYER_KEY_CONTEXT)),
        gpui::KeyBinding::new("l", ToggleAbLoop, Some(PLAYER_KEY_CONTEXT)),
        gpui::KeyBinding::new("n", NextPlaylist, Some(PLAYER_KEY_CONTEXT)),
        gpui::KeyBinding::new("p", PrevPlaylist, Some(PLAYER_KEY_CONTEXT)),
        gpui::KeyBinding::new("pagedown", ChapterNext, Some(PLAYER_KEY_CONTEXT)),
        gpui::KeyBinding::new("pageup", ChapterPrevious, Some(PLAYER_KEY_CONTEXT)),
        gpui::KeyBinding::new("0", VolumeUp, Some(PLAYER_KEY_CONTEXT)),
        gpui::KeyBinding::new("9", VolumeDown, Some(PLAYER_KEY_CONTEXT)),
        gpui::KeyBinding::new("f", ToggleFullscreen, Some(PLAYER_KEY_CONTEXT)),
        gpui::KeyBinding::new("m", ToggleMute, Some(PLAYER_KEY_CONTEXT)),
        gpui::KeyBinding::new("escape", Escape, Some(PLAYER_KEY_CONTEXT)),
        gpui::KeyBinding::new("i", ToggleInfo, Some(PLAYER_KEY_CONTEXT)),
        gpui::KeyBinding::new("q", Quit, Some(PLAYER_KEY_CONTEXT)),
        gpui::KeyBinding::new("f1", ShowShortcuts, Some(PLAYER_KEY_CONTEXT)),
    ]
}

/// Registers the player bindings. Idempotent, like the other `register` calls.
pub fn register_bindings(cx: &mut App) {
    cx.bind_keys(default_bindings());
}

/// How much a volume key moves the slider, in mpv's 0-100 units.
const VOLUME_STEP: f64 = 5.0;

/// The interval the long seek keys use, in seconds.
///
/// GTK's shortcuts dialog gives Up/Down a fixed 60 s, and its `<Shift>` arrows an
/// exact 1 s; both are literals in `mpv_shortcuts_window.ui`, so they are literals
/// here too rather than settings-derived.
const INTERVAL_STEP_SECONDS: i32 = 60;

/// The exact step `<Shift>Left`/`<Shift>Right` take.
const EXACT_STEP_SECONDS: f64 = 1.0;

/// mpv's own speed limits, and the increment `[`/`]` move by (GTK: "by 10%").
const SPEED_MIN: f64 = 0.1;
const SPEED_MAX: f64 = 5.0;
const SPEED_FACTOR: f64 = 1.1;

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
    /// `<Shift>Left`: one second, exactly.
    SeekBackSecond,
    /// `<Shift>Right`: one second, exactly.
    SeekForwardSecond,
    SeekIntervalBackward,
    SeekIntervalForward,
    StepFrameBackward,
    StepFrameForward,
    VolumeUp,
    VolumeDown,
    SpeedUp,
    SpeedDown,
    SpeedHalve,
    SpeedDouble,
    SpeedReset,
    CycleSubtitleForward,
    CycleSubtitleBackward,
    ToggleSubtitles,
    ToggleAbLoop,
    NextPlaylist,
    PrevPlaylist,
    ChapterNext,
    ChapterPrevious,
    ToggleMute,
    ToggleFullscreen,
    ToggleInfo,
    TogglePlaylist,
    ShowShortcuts,
    Quit,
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
    /// Whether the controls are showing.
    pub fn revealed(&self) -> bool {
        self.revealed
    }

    /// How long until [`IdleState::tick`] would hide the controls, when the
    /// countdown is running.
    ///
    /// The event-driven loop uses this as its next deadline instead of waking at
    /// a fixed cadence; `keep_visible` is applied by the caller, which knows the
    /// open menu and paused state.
    pub fn ms_until_hide(&self) -> Option<f64> {
        self.revealed
            .then(|| (IDLE_HIDE_MS - self.idle_ms).max(0.0))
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
    /// GTK's `win.show-help-overlay`: the keyboard shortcuts table.
    Shortcuts,
    /// GTK's `volume_adj_popover`: the vertical volume slider.
    Volume,
    /// GTK's `danmaku_popover`: the danmaku switches and scales.
    Danmaku,
    /// GTK's `mpv_menu.ui`: the right-click menu on the picture.
    Context,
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
    /// The frame counter this image came from, for detecting a stale handoff.
    pub serial: u64,
}

/// A converted frame waiting for the UI thread, tagged with the stream it belongs
/// to so a frame from a file that has already been replaced is dropped.
struct GeneratedFrame {
    generation: u64,
    surface: SurfaceFrame,
}

/// Lets a view start at most one polling loop.
///
/// `open_with_subtitle` runs again whenever a new file is opened on the same
/// view, and a second loop would double every timer, event drain and repaint.
pub(crate) struct PollGate(AtomicBool);

impl Default for PollGate {
    fn default() -> Self {
        Self(AtomicBool::new(false))
    }
}

impl PollGate {
    /// Returns `true` for the first caller only.
    pub(crate) fn try_start(&self) -> bool {
        self.0
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
    }

    #[cfg(test)]
    pub(crate) fn is_started(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }
}

/// Shared state of the single background frame pump.
///
/// The UI requests one pump at a time and the `in_flight` flag is the gate, so
/// there is exactly one producer. The pump writes only the newest frame into
/// `output`: a slow UI cannot build a backlog, and a dropped view drops the slot
/// (and the image it holds) with it.
///
/// The counters are only read by the `TSUKIMI_FRAME_STATS` report, and are
/// deliberately counts per interval rather than a rate: the pump is on demand,
/// so its frequency is not the display refresh rate.
struct FramePump {
    /// Bumped when the stream changes; older frames are ignored on arrival.
    generation: AtomicU64,
    in_flight: AtomicBool,
    output: Mutex<Option<GeneratedFrame>>,
    /// Frames returned by mpv, conversions attempted, and completions.
    produced: AtomicU64,
    converted: AtomicU64,
    finished: AtomicU64,
    /// Packed `width << 32 | height` of the last converted frame, 0 when none.
    last_output: AtomicU64,
}

/// Packs a frame size for the stats atomic.
fn pack_size((width, height): (u32, u32)) -> u64 {
    (u64::from(width) << 32) | u64::from(height)
}

/// Unpacks a size written by [`pack_size`], treating 0 as "no frame".
fn unpack_size(packed: u64) -> Option<(u32, u32)> {
    (packed != 0).then(|| ((packed >> 32) as u32, packed as u32))
}

impl FramePump {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            generation: AtomicU64::new(0),
            in_flight: AtomicBool::new(false),
            output: Mutex::new(None),
            produced: AtomicU64::new(0),
            converted: AtomicU64::new(0),
            finished: AtomicU64::new(0),
            last_output: AtomicU64::new(0),
        })
    }

    /// Starts a new stream: frames produced before this point are not shown.
    ///
    /// The generation is bumped while the output slot is locked, and
    /// [`FramePump::store`] re-checks it under the same lock, so a stale pump
    /// cannot land on top of a frame from the new stream.
    fn reset(&self) {
        if let Ok(mut slot) = self.output.lock() {
            self.generation.fetch_add(1, Ordering::AcqRel);
            *slot = None;
        }
        self.produced.store(0, Ordering::Relaxed);
        self.converted.store(0, Ordering::Relaxed);
        self.last_output.store(0, Ordering::Relaxed);
    }

    fn is_in_flight(&self) -> bool {
        self.in_flight.load(Ordering::Acquire)
    }

    /// Takes the right to run one pump, or reports that one is already running.
    fn try_acquire(self: &Arc<Self>) -> Option<PumpGuard> {
        self.in_flight
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .ok()
            .map(|_| PumpGuard(Arc::clone(self)))
    }

    /// Pumps mpv and converts a changed frame. Runs on a background thread; it
    /// never touches the view.
    ///
    /// The generation is read before the pump and checked when the result is
    /// stored: a `loadfile` that lands while the command thread is rendering
    /// replaces the picture, and the frame that comes back belongs to the stream
    /// that is gone.
    fn pump_once(&self, player: &MpvPlayer) {
        let generation = self.generation.load(Ordering::Acquire);
        let frame = match player.pump_image() {
            Ok(Some(frame)) => frame,
            // Nothing rendered: no new mpv frame, no pending repaint or a
            // degenerate video size. An idle player costs no conversion at all.
            Ok(None) => {
                self.finished.fetch_add(1, Ordering::Relaxed);
                return;
            }
            Err(error) => {
                tracing::debug!(target: "tsukimi::media", %error, "pump_frame failed");
                self.finished.fetch_add(1, Ordering::Relaxed);
                return;
            }
        };
        self.produced.fetch_add(1, Ordering::Relaxed);
        let (width, height) = frame.buffer().dimensions();
        self.last_output
            .store(pack_size((width, height)), Ordering::Relaxed);
        // Move the allocation that mpv rendered into directly to GPUI.
        let image = Arc::new(gpui::RenderImage::new([frame]));
        self.converted.fetch_add(1, Ordering::Relaxed);

        self.store(GeneratedFrame {
            generation,
            surface: SurfaceFrame {
                image,
                width,
                height,
                serial: player.frame_serial(),
            },
        });
        self.finished.fetch_add(1, Ordering::Relaxed);
    }

    /// Publishes `frame` unless its stream has been replaced since it was made.
    ///
    /// Returns whether it was stored, which is also what the tests use to pin
    /// the "an old frame cannot overwrite a newer one" rule.
    fn store(&self, frame: GeneratedFrame) -> bool {
        let Ok(mut slot) = self.output.lock() else {
            return false;
        };
        if frame.generation != self.generation.load(Ordering::Acquire) {
            return false;
        }
        *slot = Some(frame);
        true
    }

    fn take(&self) -> Option<GeneratedFrame> {
        self.output.lock().ok().and_then(|mut slot| slot.take())
    }
}

/// Releases the pump's right to run when the background task ends, including on
/// a panic, so a failed pump cannot wedge the pipeline.
struct PumpGuard(Arc<FramePump>);

impl Drop for PumpGuard {
    fn drop(&mut self) {
        self.0.in_flight.store(false, Ordering::Release);
    }
}

/// Which diagnostics the probe should read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ProbeAsk {
    cache_speed: bool,
    stats: bool,
}

impl ProbeAsk {
    fn any(self) -> bool {
        self.cache_speed || self.stats
    }
}

/// The values a probe read, tagged with the stream generation.
struct ProbeResult {
    generation: u64,
    cache_speed: Option<Option<i64>>,
    stats: Option<Vec<(String, String)>>,
}

/// Shared state of the background diagnostics probe.
///
/// `cache-speed` and the info panel's rows are synchronous command-thread
/// round-trips. Reading them from the UI thread froze the frame while mpv was
/// busy, so they are read here instead and applied on the next tick. Its own
/// generation is bumped on a stream change, and a result is stored only if it
/// still belongs to the current stream — which is what keeps a read that was
/// already running for the previous file from populating the new one's panel.
///
/// The end-of-file flag is deliberately not read here: it is observed by
/// `tsukimi-mpv` and forwarded as an event, so a paused or minimised player still
/// notices the end.
struct Probe {
    generation: AtomicU64,
    in_flight: AtomicBool,
    output: Mutex<Option<ProbeResult>>,
}

impl Probe {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            generation: AtomicU64::new(0),
            in_flight: AtomicBool::new(false),
            output: Mutex::new(None),
        })
    }

    fn try_acquire(self: &Arc<Self>) -> Option<ProbeGuard> {
        self.in_flight
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .ok()
            .map(|_| ProbeGuard(Arc::clone(self)))
    }

    fn is_in_flight(&self) -> bool {
        self.in_flight.load(Ordering::Acquire)
    }

    /// Drops a result made for a stream that is no longer playing.
    fn reset(&self) {
        if let Ok(mut slot) = self.output.lock() {
            self.generation.fetch_add(1, Ordering::AcqRel);
            *slot = None;
        }
    }

    fn run(&self, player: &MpvPlayer, ask: ProbeAsk) {
        let generation = self.generation.load(Ordering::Acquire);
        let result = ProbeResult {
            generation,
            cache_speed: ask.cache_speed.then(|| {
                player
                    .property("cache-speed", PropertyValueType::Int)
                    .ok()
                    .and_then(|value| value.as_i64())
            }),
            stats: ask.stats.then(|| read_stats(player)),
        };
        self.store(result);
    }

    /// Publishes `result` unless a newer stream has started meanwhile.
    fn store(&self, result: ProbeResult) -> bool {
        let Ok(mut slot) = self.output.lock() else {
            return false;
        };
        if result.generation != self.generation.load(Ordering::Acquire) {
            return false;
        }
        *slot = Some(result);
        true
    }

    fn take(&self) -> Option<ProbeResult> {
        let result = self.output.lock().ok().and_then(|mut slot| slot.take())?;
        (result.generation == self.generation.load(Ordering::Acquire)).then_some(result)
    }
}

/// Counterpart of [`PumpGuard`] for the diagnostics probe.
struct ProbeGuard(Arc<Probe>);

impl Drop for ProbeGuard {
    fn drop(&mut self) {
        self.0.in_flight.store(false, Ordering::Release);
    }
}

/// Whether the opt-in frame pipeline report is on.
///
/// Read once: an environment variable is process configuration, not per-frame
/// state, and `var_os` must not run in a hot path.
fn frame_stats_enabled() -> bool {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    *ENABLED
        .get_or_init(|| std::env::var_os("TSUKIMI_FRAME_STATS").is_some_and(|value| value == "1"))
}

/// Opt-in, low-frequency counts for the frame pipeline.
///
/// These are *interval counts*, never a display frame rate: the pump runs on
/// demand and a UI that is not painting can consume fewer frames than mpv
/// produced. `produced`, `converted` and `adopted` are what shows whether the
/// 4K-to-window downscale is actually in effect (through `last_output`), and
/// whether a stream switch is throwing converted frames away.
struct FrameStats {
    enabled: bool,
    /// View time of the last report; the first one is one interval after start.
    last_report_ms: f64,
    adopted: u64,
    superseded: u64,
}

impl FrameStats {
    fn new() -> Self {
        Self {
            enabled: frame_stats_enabled(),
            last_report_ms: 0.0,
            adopted: 0,
            superseded: 0,
        }
    }

    fn due(&self, now_ms: f64) -> bool {
        now_ms - self.last_report_ms >= FRAME_STATS_INTERVAL_MS
    }

    fn reset(&mut self, now_ms: f64) {
        self.last_report_ms = now_ms;
        self.adopted = 0;
        self.superseded = 0;
    }
}

/// Reads the info panel's rows.
///
/// Only numeric diagnostics and known format names: a stream URL or file name can
/// carry the server's authorization query, even for local playback, so nothing
/// that could be a path is read.
fn read_stats(player: &MpvPlayer) -> Vec<(String, String)> {
    let mut rows = Vec::new();
    for (label, key) in [
        ("Size", "file-size"),
        ("Format/Protocol", "file-format"),
        ("Total Cache", "demuxer-cache-duration"),
        ("Display", "current-vo"),
        ("A-V", "avsync"),
        ("Refresh Rate", "display-fps"),
        ("Dropped Frames", "frame-drop-count"),
        ("Frame Rate", "container-fps"),
        ("Format", "video-params/pixelformat"),
        ("Colormatrix", "video-params/colormatrix"),
        ("Primaries", "video-params/primaries"),
        ("Transfer", "video-params/gamma"),
        ("AO", "current-ao"),
        ("Channels", "audio-params/channels"),
        ("Sample Rate", "audio-params/samplerate"),
        ("Audio Bitrate", "audio-bitrate"),
    ] {
        if let Ok(PropertyValueOut::Str(value)) = player.property(key, PropertyValueType::Str)
            && !value.is_empty()
        {
            let text = match (key, value.parse::<f64>()) {
                ("file-size", Ok(bytes)) => format!("{:.3} GiB", bytes / 1073741824.0),
                ("demuxer-cache-duration", Ok(seconds)) => format!("{seconds:.1} s"),
                ("audio-params/samplerate" | "display-fps", _) => format!("{value} Hz"),
                ("audio-bitrate", Ok(rate)) => format!("{:.0} kbps", rate / 1000.0),
                _ => value,
            };
            rows.push((t(label), text));
        }
    }
    rows
}

/// Whether two frame sizes have a different aspect ratio.
///
/// Compared as a cross product so the check needs no floating point: a render
/// target is a proportional downscale, so a resolution change that keeps the
/// aspect ratio must not be mistaken for a different picture.
fn aspect_changed(before: (u32, u32), after: (u32, u32)) -> bool {
    u64::from(before.0) * u64::from(after.1) != u64::from(after.0) * u64::from(before.1)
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
    /// Real milliseconds since the view was built, advanced by the elapsed time
    /// between ticks. Never a tick counter: a delayed or throttled tick must not
    /// make the countdowns drift.
    now_ms: f64,
    /// Videos bounds from the last layout, needed to place the overlay.
    video_bounds: Bounds<Pixels>,
    /// Bounds of the picture element from the last layout, in logical pixels.
    /// The render target is derived from this rather than from `video_bounds`, so
    /// a downscaled frame cannot feed back into its own target.
    picture_bounds: Bounds<Pixels>,
    /// Window scale factor from the last layout: logical pixels to physical.
    scale_factor: f32,
    /// The source size mpv reports (`dwidth`/`dheight`), for the render target.
    source_size: Option<(u32, u32)>,
    /// The size currently requested from the software renderer; `None` = native.
    render_target: Option<(u32, u32)>,
    /// Set when the renderer's own target no longer matches `render_target`, e.g.
    /// after a new file, so even a request for `None` has to be sent.
    render_target_dirty: bool,
    /// The single background frame pump and its newest output.
    frame_pump: Arc<FramePump>,
    /// The background diagnostics probe.
    probe: Arc<Probe>,
    /// Whether a pump is wanted for the newest reason (a frame callback, a
    /// repaint, a fresh layout or the first-frame retry). Kept across ticks when
    /// the pump gate is busy, so a frame seen during a pump is not lost.
    pump_requested: bool,
    /// When the next first-frame retry is due, in view milliseconds.
    pump_retry_at: Option<f64>,
    /// Current first-frame retry delay, doubling to [`FRAME_RETRY_MAX_MS`].
    pump_retry_delay_ms: f64,
    /// The pump completion counter seen on the previous tick, to notice a pump
    /// that ended without producing a frame and schedule a retry.
    pump_finished_seen: u64,
    /// Whether the expanded player was mounted on the previous tick.
    was_expanded: bool,
    /// Opt-in pipeline counters, logged at a low frequency.
    frame_stats: FrameStats,
    /// Real time of the next diagnostics probe, in milliseconds.
    next_probe_ms: f64,
    /// One polling loop per view, however often `start_polling` is called.
    poll_gate: PollGate,
    /// Set while the user is dragging the seek bar.
    scrubbing: Option<f64>,
    /// Volume to restore on unmute.
    last_nonzero_volume: f64,
    open_menu: OpenMenu,
    /// Last pointer position, to measure movement for the reveal threshold.
    last_pointer: Option<(f32, f32)>,
    /// `None` until a file is opened.
    title: Option<String>,
    /// The second, dimmed line under the title: the episode, the artist, whatever
    /// the opener knows that the title does not already say.
    subtitle: Option<String>,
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
    /// The legacy player had a separate backward and forward step; so does this.
    seek_back_step: i32,
    seek_forward_step: i32,
    /// The playlist the sidebar lists, mirroring the legacy `mpv_playlist`.
    playlist: Vec<PlaylistEntry>,
    /// Which playlist row is playing, if the host told us.
    playlist_index: usize,
    /// Whether the playlist sidebar is open.
    playlist_open: bool,
    /// The two pages in the legacy MPV control sidebar.
    sidebar_page: SidebarPage,
    /// What to do when a playlist row is activated. `None` means the player has
    /// a list it can show but no way to open a row, so rows are not clickable.
    playlist_select: Option<PlaylistCallback>,
    /// When the tall volume bar (the legacy `VolumeBar` overlay) stops showing.
    volume_bar_until: f64,
    /// Whether the tall volume bar is currently drawn.
    volume_bar_visible: bool,
    /// The seek bar's laid-out rectangle, needed for drag seeking.
    seek_bar_bounds: Bounds<Pixels>,
    /// The floating volume bar's rectangle, for its own drag.
    volume_bar_bounds: Bounds<Pixels>,
    /// The window's full-screen state as last observed, never as last requested.
    fullscreen: bool,
    /// Explicit mpv read-backs, refreshed on opening this page and on operations.
    advanced_ui: advanced::AdvancedUi,
    /// The settings document the advanced page writes back to.
    ///
    /// `None` in tests that do not need persistence; the page then edits the
    /// running player only, and no file is touched.
    settings: Option<SettingsHandle>,
    pub(super) end_action: tsukimi_core::settings::ActionAfterVideoEnd,
    /// The last `eof-reached` value seen, so only a rising edge acts.
    eof_seen: bool,
    /// A rising edge was seen and still needs its end action this tick.
    ///
    /// Kept as a flag rather than acted on inside the intake match because the
    /// action needs the `App` (a playlist callback), which only the tick carries.
    eof_pending: bool,
    info_visible: bool,
    info_stats: Vec<(String, String)>,
    /// One info-panel read is owed, e.g. the first open while paused.
    stats_due: bool,
    cache_speed: Option<i64>,
    advanced_properties: HashMap<&'static str, Result<PropertyValueOut, String>>,
    _theme_watch: Option<gpui::Subscription>,
}

/// The two pages in the legacy MPV control sidebar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SidebarPage {
    Playlist,
    Advanced,
}

/// One row of the playlist sidebar.
///
/// The legacy sidebar listed episodes (title, a second line, a duration) and
/// activated them with a double click; this is the same shape without borrowing
/// the library's item model, so `ui-media` still depends on no browsing screen.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct PlaylistEntry {
    pub overview: Option<String>,
    pub date: Option<String>,
    pub thumbnail: Option<String>,
    pub title: String,
    /// The dimmed second line: "Episode 4", the artist, a file name.
    pub subtitle: Option<String>,
    /// Runtime in seconds, when it is known.
    pub duration: Option<f64>,
}

impl PlaylistEntry {
    pub fn new(title: impl Into<String>) -> Self {
        Self {
            title: title.into(),
            ..Default::default()
        }
    }

    pub fn with_subtitle(mut self, subtitle: impl Into<String>) -> Self {
        self.subtitle = Some(subtitle.into());
        self
    }

    pub fn with_duration(mut self, seconds: f64) -> Self {
        self.duration = Some(seconds);
        self
    }
}

/// What the player does when a playlist row is chosen.
type PlaylistCallback = Arc<dyn Fn(usize, &mut App)>;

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
            render_target_dirty: false,
            idle: IdleState::default(),
            now_ms: 0.0,
            video_bounds: Bounds::default(),
            picture_bounds: Bounds::default(),
            scale_factor: 1.0,
            source_size: None,
            render_target: None,
            frame_pump: FramePump::new(),
            probe: Probe::new(),
            pump_requested: false,
            pump_retry_at: None,
            pump_retry_delay_ms: FRAME_RETRY_MIN_MS,
            pump_finished_seen: 0,
            was_expanded: true,
            frame_stats: FrameStats::new(),
            next_probe_ms: 0.0,
            poll_gate: PollGate::default(),
            scrubbing: None,
            last_nonzero_volume: 70.0,
            open_menu: OpenMenu::None,
            last_pointer: None,
            title: None,
            subtitle: None,
            report: None,
            chapters: Vec::new(),
            focus_handle: None,
            seek_step: 20,
            seek_back_step: 20,
            seek_forward_step: 20,
            playlist: Vec::new(),
            playlist_index: 0,
            playlist_open: false,
            sidebar_page: SidebarPage::Playlist,
            playlist_select: None,
            volume_bar_until: 0.0,
            volume_bar_visible: false,
            seek_bar_bounds: Bounds::default(),
            volume_bar_bounds: Bounds::default(),
            fullscreen: false,
            advanced_ui: Default::default(),
            settings: None,
            end_action: Default::default(),
            eof_seen: false,
            eof_pending: false,
            info_visible: false,
            info_stats: Vec::new(),
            stats_due: false,
            cache_speed: None,
            advanced_properties: HashMap::new(),
            _theme_watch: None,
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
            render_target_dirty: false,
            danmaku_enabled: false,
            idle: IdleState::default(),
            now_ms: 0.0,
            video_bounds: Bounds::default(),
            picture_bounds: Bounds::default(),
            scale_factor: 1.0,
            source_size: None,
            render_target: None,
            frame_pump: FramePump::new(),
            probe: Probe::new(),
            pump_requested: false,
            pump_retry_at: None,
            pump_retry_delay_ms: FRAME_RETRY_MIN_MS,
            pump_finished_seen: 0,
            was_expanded: true,
            frame_stats: FrameStats::new(),
            next_probe_ms: 0.0,
            poll_gate: PollGate::default(),
            scrubbing: None,
            last_nonzero_volume: 70.0,
            open_menu: OpenMenu::None,
            last_pointer: None,
            title: None,
            subtitle: None,
            report: None,
            chapters: Vec::new(),
            focus_handle: None,
            seek_step: 20,
            seek_back_step: 20,
            seek_forward_step: 20,
            playlist: Vec::new(),
            playlist_index: 0,
            playlist_open: false,
            sidebar_page: SidebarPage::Playlist,
            playlist_select: None,
            volume_bar_until: 0.0,
            volume_bar_visible: false,
            seek_bar_bounds: Bounds::default(),
            volume_bar_bounds: Bounds::default(),
            fullscreen: false,
            advanced_ui: Default::default(),
            settings: None,
            end_action: Default::default(),
            eof_seen: false,
            eof_pending: false,
            info_visible: false,
            info_stats: Vec::new(),
            stats_due: false,
            cache_speed: None,
            advanced_properties: HashMap::new(),
            _theme_watch: None,
        };
        view.state.error = Some(message.into());
        view.state.loading = false;
        view
    }

    pub fn state(&self) -> &PlayerState {
        &self.state
    }

    pub(crate) fn set_end_action(&mut self, action: tsukimi_core::settings::ActionAfterVideoEnd) {
        self.end_action = action;
    }

    pub(crate) fn set_hide_cache_speed(&mut self, hide: bool) {
        self.advanced_ui.hide_cache_speed = hide;
        if hide {
            self.cache_speed = None;
        }
    }

    pub(crate) fn set_cache_speed(&mut self, speed: Option<PropertyValueOut>) {
        self.cache_speed = speed.and_then(|value| value.as_i64());
    }

    pub(crate) fn set_info_visible(&mut self, visible: bool) {
        self.info_visible = visible;
        if visible {
            // The first open gets its rows from the background probe, never from a
            // synchronous read here: a paused player is still populated, and a busy
            // mpv cannot freeze the UI thread over a stats read.
            self.stats_due = true;
            // Do not wait out the rest of the playing cadence for that first read.
            self.next_probe_ms = self.next_probe_ms.min(self.now_ms);
        } else {
            self.stats_due = false;
        }
    }

    pub fn set_title(&mut self, title: impl Into<String>) {
        self.title = Some(title.into());
    }

    /// The dimmed second line of the player's title block (GTK's `title_label2`).
    pub fn set_subtitle(&mut self, subtitle: impl Into<String>) {
        self.subtitle = Some(subtitle.into());
    }

    pub fn subtitle(&self) -> Option<&str> {
        self.subtitle.as_deref()
    }

    /// The playlist the sidebar lists.
    pub fn set_playlist(&mut self, entries: Vec<PlaylistEntry>, current: usize) {
        self.playlist = entries;
        self.playlist_index = current.min(self.playlist.len().saturating_sub(1));
    }

    pub fn playlist(&self) -> &[PlaylistEntry] {
        &self.playlist
    }

    pub fn playlist_index(&self) -> usize {
        self.playlist_index
    }

    /// What activating a playlist row does.
    ///
    /// A callback rather than the player opening the row itself: choosing an
    /// episode means negotiating a new stream, which belongs to whoever owns the
    /// item and the server, not to the surface that draws the list.
    pub fn set_playlist_callback(&mut self, callback: impl Fn(usize, &mut App) + 'static) {
        self.playlist_select = Some(Arc::new(callback));
    }

    pub fn set_playlist_open(&mut self, open: bool) {
        self.playlist_open = open;
        if open {
            self.sidebar_page = SidebarPage::Playlist;
            self.open_menu = OpenMenu::None;
        }
    }

    pub fn is_playlist_open(&self) -> bool {
        self.playlist_open
    }

    /// Selects a sidebar page, starting the Advanced page's own background read
    /// when it becomes visible.
    ///
    /// The one funnel every entry point uses — the gear, the sidebar tab and the
    /// right-click menu — so no path can open the page and paint `Pending` rows
    /// forever because it forgot the read.
    fn select_sidebar_page(&mut self, page: SidebarPage, cx: &mut Context<Self>) {
        self.playlist_open = true;
        self.sidebar_page = page;
        self.open_menu = OpenMenu::None;
        if page == SidebarPage::Advanced {
            self.refresh_advanced_properties_background(cx);
        }
    }

    /// Mirrors GTK's playlist action. Clicking the visible page closes the split
    /// view; clicking it from the Advanced page switches without collapsing.
    fn toggle_playlist_sidebar(&mut self) {
        if self.playlist_open && self.sidebar_page == SidebarPage::Playlist {
            self.close_sidebar();
        } else {
            self.playlist_open = true;
            self.sidebar_page = SidebarPage::Playlist;
        }
        self.open_menu = OpenMenu::None;
    }

    /// Opens or closes Advanced settings. Opening starts its background read;
    /// this is the only entry point for that page, so the gear cannot forget it.
    fn toggle_advanced_settings(&mut self, cx: &mut Context<Self>) {
        if self.playlist_open && self.sidebar_page == SidebarPage::Advanced {
            self.close_sidebar();
            self.open_menu = OpenMenu::None;
        } else {
            self.select_sidebar_page(SidebarPage::Advanced, cx);
        }
    }

    fn close_sidebar(&mut self) {
        self.playlist_open = false;
    }

    fn toggle_info(&mut self) {
        self.set_info_visible(!self.info_visible);
    }

    // Query only numeric diagnostics and known format names. A stream URL or
    // filename can carry the server authorization query, even for local playback.
    // Queries run on the background probe; see [`Probe`].

    /// Notes one `eof-reached` value, reporting whether it is a rising edge.
    ///
    /// The flag is level-triggered in mpv and stays set for the whole keep-open
    /// pause, so only the change from "not at the end" to "at the end" may run the
    /// end action. Anything that clears the flag (a seek, a new file, a stop that
    /// makes it unavailable) re-arms the next end.
    fn note_eof(&mut self, eof: bool) -> bool {
        !std::mem::replace(&mut self.eof_seen, eof) && eof
    }

    /// Runs the end action for a rising `eof-reached` edge, reporting a repaint.
    ///
    /// Called from the intake pass before the expanded/minimised branch: a
    /// keep-open end must advance, loop or pause even when the mini player is what
    /// is mounted, or the core would sit paused at the end forever.
    fn apply_eof(&mut self, cx: &mut App) -> bool {
        use tsukimi_core::settings::ActionAfterVideoEnd::*;
        let Some(player) = self.player.clone() else {
            return false;
        };
        match self.end_action {
            PlayNext
                if self.playlist_index + 1 < self.playlist.len()
                    && self.playlist_select.is_some() =>
            {
                self.navigate_playlist(1, cx);
            }
            Loop => {
                // Seek first, then resume: leaving the keep-open end makes mpv emit
                // `eof-reached=false`, which re-arms the next loop iteration. mpv
                // auto-paused on reaching the end, so the resume is required.
                let _ = player.seek(0.0).and_then(|_| player.resume());
            }
            _ => {
                let _ = player.pause();
            }
        }
        true
    }

    /// Moves `delta` rows through the playlist, clamped to its ends.
    pub fn navigate_playlist(&mut self, delta: isize, cx: &mut App) {
        if self.playlist.is_empty() {
            return;
        }
        let last = self.playlist.len() - 1;
        let target = (self.playlist_index as isize + delta).clamp(0, last as isize) as usize;
        self.activate_playlist(target, cx);
    }

    /// Activates one playlist row, marking it current and handing it to the host.
    pub fn activate_playlist(&mut self, index: usize, cx: &mut App) {
        if index >= self.playlist.len() {
            return;
        }
        self.playlist_index = index;
        if let Some(callback) = self.playlist_select.clone() {
            callback(index, cx);
        }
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
        self.seek_back_step = self.seek_step;
        self.seek_forward_step = self.seek_step;
    }

    /// The legacy player kept separate backward and forward steps; so does this.
    pub fn set_seek_steps(&mut self, back: i32, forward: i32) {
        self.seek_back_step = back.max(1);
        self.seek_forward_step = forward.max(1);
        self.seek_step = self.seek_back_step;
    }

    pub fn seek_steps(&self) -> (i32, i32) {
        (self.seek_back_step, self.seek_forward_step)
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
        self.open_with_subtitle(url, start_seconds, None, cx);
    }

    /// Opens a URL and attaches the external subtitle selected on the detail page.
    pub fn open_with_subtitle(
        &mut self, url: &str, start_seconds: f64, subtitle_url: Option<&str>,
        cx: &mut Context<Self>,
    ) {
        let Some(player) = self.player.clone() else {
            return;
        };
        self.eof_seen = false;
        self.eof_pending = false;
        self.state.loading = true;
        self.state.error = None;
        // The previous file's cache extent is not this file's.
        self.state.buffered = None;
        self.surface = None;
        self.last_serial = 0;
        // Frames converted for the previous stream must not be shown over this
        // one: bump the generation and drop whatever is waiting. The probe's
        // generation changes with it so a stale diagnostics read cannot land on
        // the new stream either.
        self.frame_pump.reset();
        self.probe.reset();
        // The previous file's rows must not describe this one. If the panel is
        // open, a fresh, generation-tagged read refills it; `next_probe_ms` is
        // reset below so it starts on the next tick rather than in half a second.
        self.info_stats.clear();
        self.stats_due = self.info_visible;
        // The advanced page's rows are per-file too: drop the previous file's
        // values and invalidate any read already in flight. The fresh read starts
        // after the load below, so it cannot sample the previous stream.
        self.advanced_properties.clear();
        self.advanced_ui.invalidate_read();
        self.frame_stats.reset(self.now_ms);
        self.pump_finished_seen = self.frame_pump.finished.load(Ordering::Acquire);
        self.pump_requested = true;
        self.pump_retry_at = Some(self.now_ms);
        self.pump_retry_delay_ms = FRAME_RETRY_MIN_MS;
        // The sink may still hold the previous stream's picture; clearing it keeps
        // that frame from being shown while the new file loads.
        player.frame_sink().lock().take();
        // Back to the source's own size until the new file reports its own. A
        // target chosen for the previous aspect ratio would letterbox this one.
        self.source_size = None;
        self.render_target = None;
        self.render_target_dirty = true;
        self.next_probe_ms = 0.0;
        self.danmaku.clear();

        // Order matters on the command thread: forget the old render state, then
        // replace the file. A pump already in flight is older than both and is
        // discarded by its generation.
        player.reset_stream();
        if let Err(error) = player.load(url, (start_seconds > 0.0).then_some(start_seconds)) {
            self.state.error = Some(format!("could not open the stream: {error}"));
            self.state.loading = false;
        } else if let Some(subtitle_url) = subtitle_url
            && let Err(error) = player.command("sub-add", &[subtitle_url, "select"])
        {
            // The video remains playable when an optional external subtitle fails.
            tracing::warn!(target: "tsukimi::media", %error, "could not load selected subtitle");
        }
        if self.playlist_open && self.sidebar_page == SidebarPage::Advanced {
            self.refresh_advanced_properties_background(cx);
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
    ///
    /// This resolves the delta against the last known position and issues one
    /// absolute seek through [`Self::seek_to`]. Calling mpv's own relative seek
    /// as well would apply the delta twice, which is what made every arrow-key
    /// press jump two steps.
    pub fn seek_relative(&mut self, delta: f64) {
        if self.player.is_none() {
            return;
        }
        let target = match self.state.duration {
            Some(duration) => (self.state.position + delta).clamp(0.0, duration),
            None => (self.state.position + delta).max(0.0),
        };
        self.seek_to(target);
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
        // A seek can leave the end of the file, so the end-of-file edge is armed
        // again and an end seen just before the seek does not run an action the
        // user has already overridden. The frame itself arrives through mpv's
        // render callback, whose flag the next sample picks up even while paused.
        self.eof_seen = false;
        self.eof_pending = false;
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

    /// `<Shift>Left`/`<Shift>Right`: exactly one second.
    pub fn seek_exact(&mut self, direction: i32) {
        self.seek_relative(f64::from(direction) * EXACT_STEP_SECONDS);
    }

    /// §8.6 Up/Down: nudge the volume, clamped, and unmute on the way up.
    pub fn nudge_volume(&mut self, delta: f64) {
        self.set_volume(self.state.volume + delta);
    }

    /// One frame forward or backward, through mpv's own `frame-step` commands.
    pub fn step_frame(&mut self, direction: i32) {
        let Some(player) = self.player.clone() else {
            return;
        };
        // mpv pauses on a frame step by itself, which is what makes it usable for
        // inspection; the position event then arrives through the normal fold.
        let command = if direction < 0 {
            "frame-back-step"
        } else {
            "frame-step"
        };
        if let Err(error) = player.command(command, &[]) {
            tracing::warn!(target: "tsukimi::media", %error, "could not step a frame");
        }
    }

    /// Moves to the next or previous chapter.
    ///
    /// Sent as mpv's own `add chapter` command, so it does not need the chapter
    /// list that `tsukimi-mpv` does not observe: mpv knows where the chapters are
    /// and the view only needs to ask for the neighbour.
    pub fn cycle_chapter(&mut self, direction: i32) {
        let Some(player) = self.player.clone() else {
            return;
        };
        if let Err(error) = player.command("add", &["chapter", &direction.to_string()]) {
            tracing::warn!(target: "tsukimi::media", %error, "could not change chapter");
        }
    }

    /// `[`/`]`: the speed by a factor, clamped to mpv's own range.
    pub fn scale_speed(&mut self, factor: f64) {
        self.apply_speed(self.state.speed * factor);
    }

    /// `{`/`}`: half or double.
    pub fn scale_speed_hard(&mut self, factor: f64) {
        self.apply_speed(self.state.speed * factor);
    }

    /// BackSpace: back to 1.00x.
    pub fn reset_speed(&mut self) {
        self.apply_speed(1.0);
    }

    fn apply_speed(&mut self, speed: f64) {
        // mpv clamps outside 0.01-100 itself, but a queued `[` held down would keep
        // asking; stopping at the same range the speed menu offers keeps the label
        // readable, and rounding to two decimals keeps `1.1x` from printing
        // `1.1000000000000001x`.
        self.set_speed(((speed.clamp(SPEED_MIN, SPEED_MAX)) * 100.0).round() / 100.0);
    }

    /// `j`/`<Shift>j`: the next or previous subtitle track, wrapping.
    pub fn cycle_subtitle(&mut self, direction: i32) {
        let tracks: Vec<i64> = self
            .state
            .tracks_of(TrackKind::Subtitle)
            .map(|track| track.id)
            .collect();
        if tracks.is_empty() {
            return;
        }
        let current = self
            .state
            .selected_track(TrackKind::Subtitle)
            .and_then(|track| tracks.iter().position(|id| *id == track.id));
        let next = match (current, direction) {
            (None, _) => 0,
            (Some(index), d) if d < 0 => (index + tracks.len() - 1) % tracks.len(),
            (Some(index), _) => (index + 1) % tracks.len(),
        };
        self.select_track(TrackKind::Subtitle, tracks[next]);
    }

    /// `v`: show or hide the selected subtitle track, without forgetting it.
    pub fn toggle_subtitles_visibility(&mut self) {
        let Some(player) = self.player.clone() else {
            return;
        };
        if let Err(error) = player.command("cycle", &["sub-visibility"]) {
            tracing::warn!(target: "tsukimi::media", %error, "could not toggle subtitles");
        }
    }

    /// `l`: set or clear the A-B loop points, as mpv's `ab-loop` does.
    pub fn toggle_ab_loop(&mut self) {
        let Some(player) = self.player.clone() else {
            return;
        };
        if let Err(error) = player.command("ab-loop", &[]) {
            tracing::warn!(target: "tsukimi::media", %error, "could not toggle the A-B loop");
        }
    }

    /// Every command in one place, so the key bindings and the on-screen controls
    /// cannot drift apart.
    ///
    /// Returns whether anything changed and the view should repaint. A command that
    /// needs no repaint (a no-op seek before the duration is known) returns `false`
    /// rather than scheduling a frame.
    pub fn command(&mut self, command: PlayerCommand, window: &mut Window) -> bool {
        match command {
            PlayerCommand::TogglePlayback => self.toggle_pause(),
            PlayerCommand::SeekBackward => self.seek_back(self.seek_back_step),
            PlayerCommand::SeekForward => self.seek_forward(self.seek_forward_step),
            PlayerCommand::SeekBackSecond => self.seek_exact(-1),
            PlayerCommand::SeekForwardSecond => self.seek_exact(1),
            PlayerCommand::SeekIntervalBackward => self.seek_interval(-1),
            PlayerCommand::SeekIntervalForward => self.seek_interval(1),
            PlayerCommand::StepFrameBackward => self.step_frame(-1),
            PlayerCommand::StepFrameForward => self.step_frame(1),
            PlayerCommand::VolumeUp => self.nudge_volume(VOLUME_STEP),
            PlayerCommand::VolumeDown => self.nudge_volume(-VOLUME_STEP),
            PlayerCommand::SpeedUp => self.scale_speed(SPEED_FACTOR),
            PlayerCommand::SpeedDown => self.scale_speed(1.0 / SPEED_FACTOR),
            PlayerCommand::SpeedHalve => self.scale_speed_hard(0.5),
            PlayerCommand::SpeedDouble => self.scale_speed_hard(2.0),
            PlayerCommand::SpeedReset => self.reset_speed(),
            PlayerCommand::CycleSubtitleForward => self.cycle_subtitle(1),
            PlayerCommand::CycleSubtitleBackward => self.cycle_subtitle(-1),
            PlayerCommand::ToggleSubtitles => self.toggle_subtitles_visibility(),
            PlayerCommand::ToggleAbLoop => self.toggle_ab_loop(),
            // Playlist movement needs the `App` the callback takes, which the
            // command signature does not carry; the render side handles these two
            // keys itself (see `on_navigate_playlist`).
            PlayerCommand::NextPlaylist | PlayerCommand::PrevPlaylist => return false,
            PlayerCommand::ChapterNext => self.cycle_chapter(1),
            PlayerCommand::ChapterPrevious => self.cycle_chapter(-1),
            PlayerCommand::ToggleMute => self.toggle_mute(),
            PlayerCommand::ToggleFullscreen => {
                self.toggle_fullscreen(window);
                self.sync_fullscreen(window);
            }
            PlayerCommand::ToggleInfo => self.toggle_info(),
            PlayerCommand::TogglePlaylist => {
                self.toggle_playlist_sidebar();
            }
            PlayerCommand::ShowShortcuts => {
                self.open_menu = if self.open_menu == OpenMenu::Shortcuts {
                    OpenMenu::None
                } else {
                    OpenMenu::Shortcuts
                };
            }
            // Stopping is the service's job and needs the `App`; the render side
            // calls `request_stop` directly (see the `Quit` listener).
            PlayerCommand::Quit => return false,
            PlayerCommand::Escape => {
                // §8.6: leave full screen first, since that is the larger change;
                // then the playlist sidebar, then whatever menu is open. Nothing
                // open means the host should treat Esc as "back", which is
                // reported to the caller.
                if self.fullscreen {
                    self.toggle_fullscreen(window);
                    self.sync_fullscreen(window);
                } else if self.playlist_open {
                    self.playlist_open = false;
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

    /// Collapses the player into the minimised bar.
    ///
    /// Leaves full screen first: a minimised player inside a full-screen window
    /// would put the library back on a display-sized canvas the user did not ask
    /// for. The stream keeps playing; only what is on screen changes.
    pub fn minimize(&mut self, window: &mut Window, cx: &mut App) {
        if self.fullscreen {
            self.toggle_fullscreen(window);
            self.sync_fullscreen(window);
        }
        self.open_menu = OpenMenu::None;
        // Controls come back up, so returning to the player does not land on a
        // bare picture with nothing to control it with.
        self.idle.reveal();
        PlayerChrome::set_expanded(false, cx);
    }

    pub fn set_volume(&mut self, volume: f64) {
        let volume = volume.clamp(0.0, 100.0);
        let Some(player) = self.player.clone() else {
            return;
        };
        // The tall volume bar floats up while the level is being changed, as the
        // legacy `VolumeBar` overlay did, and fades 1.5 s after the last change.
        self.volume_bar_until = self.now_ms + 1_500.0;
        self.volume_bar_visible = true;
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
        let _ = self.drain_events_changed();
    }

    /// [`PlayerView::drain_events`], also reporting whether anything that is
    /// drawn may have changed, so the tick knows whether a repaint is needed.
    fn drain_events_changed(&mut self) -> bool {
        let Some(player) = self.player.clone() else {
            return false;
        };
        let mut changed = false;
        // `try_recv` in a loop: the event thread is unbounded, so this drains
        // everything queued and returns. A closed channel means the player is
        // gone, which `state` already reflects.
        while let Ok(event) = player.events().try_recv() {
            let was_seeking = self.state.loading;
            // The source size is what the render target is derived from; the
            // event is also how a new file's aspect ratio reaches us.
            if let PlayerEvent::VideoSizeChanged { width, height } = &event {
                self.source_size = Some((*width, *height));
            }
            if matches!(
                event,
                PlayerEvent::Seeking(true) | PlayerEvent::FileLoaded { .. }
            ) {
                // A seek or a new file can leave the end of the stream; the
                // end-of-file edge is armed again from here.
                self.eof_seen = false;
            }
            // `keep-open` ends the file by staying paused at the last frame, so the
            // observed flag is the only end signal. The rising edge is recorded
            // here and acted on in the tick, which is where the `App` for a
            // playlist callback lives; it runs whether or not the picture is
            // mounted, so a minimised player still advances or loops.
            if let PlayerEvent::Property(PropertyChange::EofReached(eof)) = &event
                && self.note_eof(*eof)
            {
                self.eof_pending = true;
            }
            // The event reports its own change field by field, so a position tick
            // never clones the track list just to be compared with the old state.
            let state_changed = self.state.apply(&event);
            changed |= self.event_repaints(&event, state_changed);

            // A finished seek is the point at which danmaku must resynchronise:
            // during the seek the position jumped, so the live set is stale.
            if was_seeking && !self.state.loading {
                self.danmaku
                    .seek(self.video_bounds, self.state.position * 1000.0);
            }

            // The first frame can already be waiting when the file becomes
            // ready; ask for it without waiting for another render callback.
            if self.surface.is_none()
                && !self.state.loading
                && matches!(
                    event,
                    PlayerEvent::FileLoaded { .. }
                        | PlayerEvent::PlaybackRestart
                        | PlayerEvent::VideoSizeChanged { .. }
                )
            {
                self.pump_requested = true;
                player.request_repaint();
            }
        }
        changed
    }

    /// Whether one event can change anything on screen.
    ///
    /// `Position` and the cache extent are the exceptions to "an event is a
    /// repaint": with the controls hidden the seek bar (the only place either is
    /// drawn) is not rendered, so those ticks draw nothing. The values are still
    /// folded, so revealing the controls shows the current position and cache
    /// extent without waiting for another event. The danmaku layer's own motion is
    /// handled by the tick, which is what actually decides whether comments are on
    /// screen.
    fn event_repaints(&self, event: &PlayerEvent, state_changed: bool) -> bool {
        match event {
            PlayerEvent::Log { .. } | PlayerEvent::QueueOverflow => false,
            PlayerEvent::Property(PropertyChange::Position(_) | PropertyChange::CacheTime(_)) => {
                state_changed && self.idle.revealed()
            }
            _ => state_changed,
        }
    }

    /// Pulls the newest frame from the sink and converts it **on the calling
    /// thread**.
    ///
    /// The production loop uses [`FramePump`] with owned images. This synchronous
    /// form remains available to callers that need the shared frame sink.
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
        self.adopt_surface(SurfaceFrame {
            image,
            width: frame.width,
            height: frame.height,
            serial: self.last_serial,
        })
    }

    /// Installs a converted frame, resynchronising danmaku only when the picture's
    /// shape changed.
    ///
    /// A size change that keeps the aspect ratio is what a downscaled render
    /// target looks like, so treating every size change as a new picture would
    /// re-seek the danmaku layer on every window resize.
    fn adopt_surface(&mut self, surface: SurfaceFrame) -> bool {
        let new_shape = self.surface.as_ref().is_none_or(|previous| {
            aspect_changed(
                (previous.width, previous.height),
                (surface.width, surface.height),
            )
        });
        self.last_serial = self.last_serial.max(surface.serial);
        self.surface = Some(surface);
        self.frame_stats.adopted += 1;
        // Any picture, including the first one, ends the first-frame retry.
        self.pump_retry_at = None;
        self.pump_retry_delay_ms = FRAME_RETRY_MIN_MS;
        if new_shape {
            // Lane geometry depends on the picture's height, so a new shape needs
            // a rebuild, not just a repaint.
            self.danmaku
                .seek(self.video_bounds, self.state.position * 1000.0);
        }
        true
    }

    /// Takes the frame the background pump produced, if there is one for the
    /// stream that is playing now.
    fn absorb_generated(&mut self) -> bool {
        let Some(produced) = self.frame_pump.take() else {
            return false;
        };
        if produced.generation != self.frame_pump.generation.load(Ordering::Acquire) {
            // Converted for a file that was replaced while the pump was running.
            self.frame_stats.superseded += 1;
            return false;
        }
        self.adopt_surface(produced.surface)
    }

    /// Starts the one background pump when a frame is due.
    ///
    /// `pump_frame` blocks until the command thread has rendered, so it must not
    /// run here. The task is one-shot and the [`FramePump`] gate admits one at a
    /// time, so there is exactly one producer and no backlog. The request is kept
    /// while the gate is busy: a frame callback that lands during a pump must not
    /// be lost. Returns whether a pump was started.
    fn maybe_pump_frame(&mut self, expanded: bool, cx: &mut Context<Self>) -> bool {
        if !expanded || !self.pump_requested {
            return false;
        }
        if self.state.error.is_some() {
            self.pump_requested = false;
            return false;
        }
        let Some(player) = self.player.clone() else {
            self.pump_requested = false;
            return false;
        };
        let Some(guard) = self.frame_pump.try_acquire() else {
            // The previous pump is still running. The request is kept, and the
            // sample that sees its completion starts it.
            return false;
        };
        self.pump_requested = false;
        let pump = Arc::clone(&self.frame_pump);
        cx.background_executor()
            .spawn(async move {
                let guard = guard;
                pump.pump_once(&player);
                drop(guard);
            })
            .detach();
        true
    }

    /// Requests the render size this layout justifies, and nothing more often.
    fn sync_render_target(&mut self) -> bool {
        // The new file's size has not arrived yet; anything chosen now would be a
        // guess, and `render_target_dirty` keeps the request pending until it has.
        if self.source_size.is_none() {
            return false;
        }
        let desired = self.desired_render_target();
        let forced = std::mem::take(&mut self.render_target_dirty);
        if desired == self.render_target && !forced {
            return false;
        }
        self.render_target = desired;
        if let Some(player) = &self.player {
            player.set_render_size(desired);
        }
        // The frame at the new size arrives through the normal pump; the current
        // one stays on screen until then, so this tick needs no repaint. The
        // command thread raises a repaint wake, and this also keeps the pump
        // request explicit for the tick that made the change.
        self.pump_requested = true;
        false
    }

    /// The size the picture should be rendered at, for the current layout.
    fn desired_render_target(&self) -> Option<(u32, u32)> {
        let source = self.source_size?;
        let scale = if self.scale_factor > 0.0 {
            self.scale_factor
        } else {
            1.0
        };
        let physical = |logical: Pixels| (f32::from(logical) * scale).max(0.0) as u32;
        let area = (
            physical(self.picture_bounds.size.width),
            physical(self.picture_bounds.size.height),
        );
        render_target(source, area, self.scale)
    }

    /// When the loop has to wake on its own, in view milliseconds.
    ///
    /// Everything that is not listed here is covered by the polling floor, and a
    /// paused player with the controls hidden has no exact deadline at all.
    fn next_timer_deadline_ms(&self) -> Option<f64> {
        let mut deadline: Option<f64> = None;
        let mut consider = |at: f64| {
            deadline = Some(deadline.map_or(at, |current: f64| current.min(at)));
        };

        if self.volume_bar_visible {
            consider(self.volume_bar_until);
        }
        if !self.controls_must_stay_visible()
            && let Some(ms) = self.idle.ms_until_hide()
        {
            consider(self.now_ms + ms);
        }
        if let Some(at) = self.pump_retry_at {
            consider(at);
        }
        // Only while no probe is already running: a read in flight is picked up by
        // the next sample, so its deadline must not become a zero-length wait.
        if self.probe_ask().any() && !self.probe.is_in_flight() {
            consider(self.next_probe_ms);
        }
        if self.frame_stats.enabled {
            consider(self.frame_stats.last_report_ms + FRAME_STATS_INTERVAL_MS);
        }
        // A wanted pump is only a deadline while no pump is running; a running
        // one is picked up by the next sample, so waiting on it must not spin.
        if self.pump_requested && !self.frame_pump.is_in_flight() {
            consider(self.now_ms);
        }
        deadline
    }

    /// Which diagnostics the current UI actually shows.
    ///
    /// A paused player has no moving diagnostics: the cache level, the cache speed
    /// and the streaming info panel are static while the picture is still, so a
    /// periodic read would be a wakeup that can never change a pixel. They resume
    /// on the first playing sample. The one exception is opening the panel: its
    /// first open, paused or not, owes exactly one read so it is not empty.
    fn probe_ask(&self) -> ProbeAsk {
        let playing = !self.state.paused;
        ProbeAsk {
            cache_speed: playing && !self.advanced_ui.hide_cache_speed && self.idle.revealed(),
            stats: self.info_visible && (playing || self.stats_due),
        }
    }

    /// Logs the opt-in frame pipeline counts for the interval just ended.
    ///
    /// Sizes are what mpv actually produced versus what the layout requested,
    /// which is what shows whether the 4K-downscale path is in effect. They are
    /// counts, not a rate: the pump runs only when the UI asks.
    fn report_frame_stats(&mut self) {
        let interval_s = (self.now_ms - self.frame_stats.last_report_ms) / 1000.0;
        self.frame_stats.last_report_ms = self.now_ms;
        let produced = self.frame_pump.produced.swap(0, Ordering::Relaxed);
        let converted = self.frame_pump.converted.swap(0, Ordering::Relaxed);
        let adopted = std::mem::take(&mut self.frame_stats.adopted);
        let superseded = std::mem::take(&mut self.frame_stats.superseded);
        let output = unpack_size(self.frame_pump.last_output.load(Ordering::Relaxed));
        tracing::info!(
            target: "tsukimi::media",
            interval_s,
            mpv_frames = produced,
            converted,
            adopted,
            superseded,
            mpv_output_w = output.map(|size| size.0),
            mpv_output_h = output.map(|size| size.1),
            source_w = self.source_size.map(|size| size.0),
            source_h = self.source_size.map(|size| size.1),
            requested_w = self.render_target.map(|size| size.0),
            requested_h = self.render_target.map(|size| size.1),
            scale = ?self.scale,
            "frame pipeline counts for this interval (counts, not a display frame rate)"
        );
    }

    /// Applies a finished diagnostics read, reporting whether it drew anything.
    fn apply_probe(&mut self) -> bool {
        let Some(result) = self.probe.take() else {
            return false;
        };
        let mut changed = false;
        if let Some(cache_speed) = result.cache_speed
            && self.cache_speed != cache_speed
        {
            self.cache_speed = cache_speed;
            changed = true;
        }
        if self.info_visible
            && let Some(stats) = result.stats
            && self.info_stats != stats
        {
            self.info_stats = stats;
            changed = true;
        }
        changed
    }

    /// Asks the background probe for the diagnostics the current UI shows,
    /// reporting whether a read was started.
    fn start_probe(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(player) = self.player.clone() else {
            return false;
        };
        let ask = self.probe_ask();
        if !ask.any() {
            return false;
        }
        let Some(guard) = self.probe.try_acquire() else {
            // A read is already running. The deadline stays due, and the next
            // sample asks again once the gate is free.
            return false;
        };
        if ask.stats {
            // A one-shot open request is satisfied by the read that starts here,
            // whether the panel was opened while paused or while playing.
            self.stats_due = false;
        }
        let probe = Arc::clone(&self.probe);
        cx.background_executor()
            .spawn(async move {
                let guard = guard;
                probe.run(&player, ask);
                drop(guard);
            })
            .detach();
        true
    }

    /// One polling tick: absorb what the background jobs produced, advance the
    /// timers from real elapsed time, and report whether a repaint is needed.
    ///
    /// This is called on each sample of the pending flags or on one of the
    /// deadlines in [`PlayerView::next_timer_deadline_ms`]. It performs no
    /// blocking mpv call: the pump it may start runs on the background executor.
    fn poll_tick(&mut self, expanded: bool, delta_ms: f64, cx: &mut Context<Self>) -> bool {
        let delta_ms = delta_ms.max(0.0);
        self.now_ms += delta_ms;

        // Read the coalesced reasons on every tick, not only from the wake that
        // brought us here: while minimised the loop uses its own cadence and must
        // still fold what mpv has already told it.
        if let Some(player) = &self.player {
            let reasons = player.take_wake();
            if reasons.frame || reasons.repaint {
                self.pump_requested = true;
            }
        }

        if expanded != self.was_expanded {
            self.was_expanded = expanded;
            if expanded {
                // The picture was not mounted while minimised: repaint the newest
                // frame at the current layout size before the next one arrives.
                self.pump_requested = true;
                if let Some(player) = &self.player {
                    player.request_repaint();
                }
            }
        }

        let mut dirty = false;
        // Background results first, so this tick can already show them.
        dirty |= self.absorb_generated();
        dirty |= self.drain_events_changed();
        // The end action is not tied to the expanded picture. `keep-open` leaves
        // the core paused at the end, so advancing, looping or re-pausing must run
        // while minimised too; the action is exactly one per rising edge, which is
        // what `eof_pending` carries out of the intake pass.
        if std::mem::take(&mut self.eof_pending) {
            dirty |= self.apply_eof(cx);
        }

        // A pump that ended without a picture is the one case a render callback
        // cannot be relied on for: mpv asked before the first frame was decoded,
        // and the next ask may not come. Retry with backoff only while the file
        // is still loading and nothing is on screen; once playback is running a
        // missing frame is the render callback's job, and retrying would be a
        // request with nothing to ask for.
        let finished = self.frame_pump.finished.load(Ordering::Acquire);
        if finished != self.pump_finished_seen {
            self.pump_finished_seen = finished;
            if expanded
                && self.surface.is_none()
                && self.state.loading
                && self.state.error.is_none()
                && self.pump_retry_at.is_none()
            {
                self.pump_retry_at = Some(self.now_ms + self.pump_retry_delay_ms);
            }
        }
        if self.pump_retry_at.is_some_and(|at| self.now_ms >= at) {
            self.pump_retry_at = None;
            self.pump_retry_delay_ms = (self.pump_retry_delay_ms * 2.0).min(FRAME_RETRY_MAX_MS);
            if self.state.error.is_none() {
                self.pump_requested = true;
            }
        }

        if expanded {
            dirty |= self.apply_probe();

            // Send the size before starting the pump, so the frame comes back at
            // it. The command thread raises the repaint flag the next sample reads.
            self.sync_render_target();
            self.maybe_pump_frame(expanded, cx);

            // Diagnostics are read off the UI thread on a real-time cadence, and
            // only when something on screen uses them. The cadence only advances
            // when a read actually started, so a gate that was busy (or a panel
            // opened while paused) is served on the next sample instead of waiting
            // out another interval.
            if self.now_ms >= self.next_probe_ms && self.start_probe(cx) {
                self.next_probe_ms = self.now_ms + PROBE_INTERVAL_MS;
            }
            if self.frame_stats.enabled && self.frame_stats.due(self.now_ms) {
                self.report_frame_stats();
            }
        }

        // The floating volume bar is removed by a repaint that has to happen even
        // when nothing else is moving.
        if self.volume_bar_visible && self.now_ms >= self.volume_bar_until {
            self.volume_bar_visible = false;
            dirty = true;
        }

        let keep_visible = self.controls_must_stay_visible();
        if self.idle.tick(delta_ms, keep_visible) {
            dirty = true;
        }

        if expanded && self.danmaku_enabled && self.state.error.is_none() {
            self.danmaku
                .update(self.video_bounds, self.state.position * 1000.0);
            // Only a running picture moves comments. A paused, stalled or failed
            // frame is still, and repainting it would be a wakeup with nothing to
            // draw.
            if !self.state.paused && !self.state.buffering && self.danmaku.engine().live_count() > 0
            {
                dirty = true;
            }
        }

        // Nothing is on screen while the player is minimised, so nothing is
        // repainted, however much state changed underneath.
        dirty && expanded
    }

    /// Drives frames, events and the countdowns for as long as the view lives.
    ///
    /// # Why this samples instead of being woken by mpv
    ///
    /// gpui foreground tasks use a thread-local waker (`gpui_scheduler::
    /// LocalExecutor`, and the test scheduler rejects a cross-thread wake as
    /// non-determinism). mpv's render update callback runs on an mpv thread and
    /// must not call mpv, so waking this task from it is exactly the unsafe path
    /// we must not take. The callback therefore only sets an atomic flag;
    /// [`PLAYING_POLL`] samples it while a picture is expected and
    /// [`PAUSED_POLL`] while none is, and a sample only starts a pump when mpv
    /// actually raised a frame or repaint flag. That gives high-refresh sources a
    /// 4 ms ceiling instead of the old 16 ms pump tick while keeping every wake on
    /// the main thread.
    ///
    /// A single loop rather than a per-frame `request_animation_frame` chain: the
    /// loop self-schedules and stops when the entity is released. The gate makes
    /// a second call a no-op, so opening another file on the same view cannot
    /// leave two loops running.
    pub fn start_polling(&self, cx: &mut Context<Self>) {
        if !self.poll_gate.try_start() {
            return;
        }
        if self.player.is_none() {
            return;
        }
        cx.spawn(async move |this, cx| {
            let mut last_tick = cx.background_executor().now();
            loop {
                let wait = match this.update(cx, |view, cx| {
                    let expanded = PlayerChrome::is_expanded(cx);
                    if !expanded {
                        return MINIMISED_TICK;
                    }
                    let poll = view.poll_interval();
                    let deadline = view.next_timer_deadline_ms().map(|at| {
                        Duration::from_millis((at - view.now_ms).max(0.0).round() as u64)
                    });
                    deadline.map_or(poll, |deadline| deadline.min(poll))
                }) {
                    Ok(wait) => wait,
                    // The entity was released; stop the loop rather than sample
                    // flags forever.
                    Err(_) => break,
                };
                // A due deadline computes as 0 ms. Awaiting a zero-length timer
                // would sample again without the executor ever yielding: a spin on
                // the real executor and a stalled clock on the test one. The floor
                // keeps every iteration a real wait; work that is due is done on
                // this iteration anyway, so the millisecond only bounds the next
                // one.
                cx.background_executor()
                    .timer(wait.max(MIN_POLL_WAIT))
                    .await;

                let now = cx.background_executor().now();
                let delta_ms = now.duration_since(last_tick).as_secs_f64() * 1000.0;
                last_tick = now;

                let alive = this
                    .update(cx, |view, cx| {
                        // Read after the wait: minimising or restoring during it
                        // takes effect on this tick, not the next.
                        let expanded = PlayerChrome::is_expanded(cx);
                        let dirty = view.poll_tick(expanded, delta_ms, cx);
                        if dirty {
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

    /// How often the loop samples the pending flags for the current state.
    ///
    /// A video track is known from `source_size`; an audio-only file in the video
    /// player must not sample at the frame cadence forever.
    fn poll_interval(&self) -> Duration {
        if self.player.is_none() || self.state.error.is_some() || self.state.paused {
            return PAUSED_POLL;
        }
        if self.state.buffering {
            return BUFFERING_POLL;
        }
        // `seekable` is set on `FileLoaded` and cleared by `EndFile`, so it
        // distinguishes a playing file from one that ended before mpv's pause
        // event arrives. Loading keeps the fast cadence for the first frame.
        let video_known = self.state.loading
            || (self.state.seekable && (self.surface.is_some() || self.source_size.is_some()));
        if video_known {
            PLAYING_POLL
        } else {
            PAUSED_POLL
        }
    }

    /// Whether the controls must not be hidden right now.
    fn controls_must_stay_visible(&self) -> bool {
        // Paused: hiding the controls would leave no visible way to resume.
        self.state.paused
            // A menu is open, or the playlist sidebar is.
            || self.open_menu != OpenMenu::None
            || self.playlist_open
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

// ---------------------------------------------------------------------------
// Player chrome
// ---------------------------------------------------------------------------

/// Height of the top bar, and how wide its buttons are.
const TOP_BAR_HEIGHT: f32 = 46.0;
/// The legacy play button is 48 px square, wider than the rest of its row.
const PLAY_BUTTON_SIZE: f32 = 44.0;
/// Every other round control.
const ROUND_BUTTON_SIZE: f32 = 32.0;
/// The playlist sidebar's width. The GTK `min-sidebar-width` sat between 200
/// and 400, but the player's episode cards need room for a thumbnail, a title,
/// and the runtime; 460 is the width the real window layout was checked at.
const PLAYLIST_WIDTH: f32 = 460.0;

mod controls;
use controls::*;

/// The tall volume bar GTK floats at the left edge (`VolumeBar`): a vertical
/// slider that appears while the volume is being changed and fades out after.
fn volume_overlay(
    view: &PlayerView, cx: &mut Context<PlayerView>, theme: Theme,
) -> impl IntoElement {
    let volume = if view.state.muted {
        0.0
    } else {
        view.state.volume
    };
    let fraction = (volume / 100.0).clamp(0.0, 1.0) as f32;
    let this = cx.weak_entity();

    div()
        .absolute()
        .left(px(10.0))
        .top(px(0.0))
        .bottom(px(0.0))
        .flex()
        .items_center()
        .occlude()
        .on_children_prepainted(move |bounds: Vec<Bounds<Pixels>>, _, cx| {
            let Some(bounds) = bounds.first().copied() else {
                return;
            };
            this.update(cx, |view, _| view.volume_bar_bounds = bounds)
                .ok();
        })
        .id("player-volume-overlay")
        .child(
            div()
                .relative()
                .w(px(10.0))
                .h(px(140.0))
                .rounded_full()
                .bg(hsla(0.0, 0.0, 0.0, 0.55))
                .cursor_pointer()
                .on_mouse_down(
                    gpui::MouseButton::Left,
                    cx.listener(|view, event: &gpui::MouseDownEvent, _, cx| {
                        view.set_volume(volume_from_pointer(
                            event.position,
                            view.volume_bar_bounds,
                        ));
                        cx.notify();
                    }),
                )
                .on_mouse_move(cx.listener(|view, event: &gpui::MouseMoveEvent, _, cx| {
                    if event.pressed_button != Some(gpui::MouseButton::Left) {
                        return;
                    }
                    view.set_volume(volume_from_pointer(event.position, view.volume_bar_bounds));
                    cx.notify();
                }))
                .child(
                    div()
                        .absolute()
                        .left_0()
                        .right_0()
                        .bottom_0()
                        .h(gpui::relative(fraction))
                        .rounded_full()
                        .bg(theme.accent),
                ),
        )
}

/// Pointer y as a volume, bottom-up, clamped to mpv's 0-100.
fn volume_from_pointer(position: gpui::Point<Pixels>, bounds: Bounds<Pixels>) -> f64 {
    let height = f32::from(bounds.size.height);
    if height <= 0.0 {
        return 0.0;
    }
    let offset = f32::from(bounds.origin.y + bounds.size.height - position.y);
    f64::from((offset / height).clamp(0.0, 1.0)) * 100.0
}

/// GTK's right-click menu (`mpv_menu.ui`) on the picture.
///
/// The rows and their actions are the menu's: next/previous, the playlist, the
/// advanced-settings panel, media info, the shortcuts dialog and quitting. The
/// chapter rows are in the shortcuts dialog instead: the menu's chapter items
/// pointed at mpv commands the keyboard already sends.
fn context_menu(view: &PlayerView, cx: &mut Context<PlayerView>, theme: Theme) -> impl IntoElement {
    let has_playlist = !view.playlist.is_empty();
    let mut menu = menu_panel(theme).min_w(px(220.0));

    if has_playlist {
        menu = menu.child(menu_row(
            t("Next"),
            false,
            theme,
            cx.listener(|view, _, _, cx| {
                view.navigate_playlist(1, cx);
                view.open_menu = OpenMenu::None;
                cx.notify();
            }),
        ));
        menu = menu.child(menu_row(
            t("Previous"),
            false,
            theme,
            cx.listener(|view, _, _, cx| {
                view.navigate_playlist(-1, cx);
                view.open_menu = OpenMenu::None;
                cx.notify();
            }),
        ));
    }

    menu = menu.child(menu_row(
        t("Playlist"),
        view.playlist_open && view.sidebar_page == SidebarPage::Playlist,
        theme,
        cx.listener(|view, _, _, cx| {
            view.toggle_playlist_sidebar();
            cx.notify();
        }),
    ));
    menu = menu.child(menu_row(
        t("Advanced settings"),
        view.playlist_open && view.sidebar_page == SidebarPage::Advanced,
        theme,
        cx.listener(|view, _, _, cx| {
            view.toggle_advanced_settings(cx);
            cx.notify();
        }),
    ));
    menu = menu.child(menu_row(
        t("Media info"),
        false,
        theme,
        cx.listener(|view, _, _, cx| {
            view.open_menu = OpenMenu::None;
            view.toggle_info();
            cx.notify();
        }),
    ));
    menu = menu.child(menu_row(
        t("Keyboard shortcuts"),
        false,
        theme,
        cx.listener(|view, _, _, cx| {
            view.open_menu = OpenMenu::Shortcuts;
            cx.notify();
        }),
    ));

    menu
}

/// GTK's `danmaku_popover`: the on/off switch and the four scales it exposed.
///
/// The values are the player's own [`DanmakuStyle`], not a second copy: changing
/// one here calls [`PlayerView::set_danmaku_style`], which is the same path the
/// settings screen takes.
fn danmaku_menu(view: &PlayerView, cx: &mut Context<PlayerView>, theme: Theme) -> impl IntoElement {
    let style = view.danmaku.style().clone();
    let mut menu = menu_panel(theme).min_w(px(240.0));
    menu = menu.child(menu_section_header(&t("Danmaku"), theme));
    menu = menu.child(menu_row(
        if view.danmaku_enabled {
            t_fmt("{label}: on", &[("label", &t("Show danmaku"))])
        } else {
            t_fmt("{label}: off", &[("label", &t("Show danmaku"))])
        },
        view.danmaku_enabled,
        theme,
        cx.listener(|view, _, _, cx| {
            let enabled = !view.danmaku_enabled;
            view.set_danmaku_enabled(enabled);
            cx.notify();
        }),
    ));

    menu = menu.child(danmaku_scale_row(
        "danmaku-opacity",
        t("Opacity"),
        format!("{:.2}", style.opacity),
        0.05,
        theme,
        cx,
        |style, delta| style.opacity = (style.opacity as f64 + delta).clamp(0.05, 1.0) as f32,
    ));
    menu = menu.child(danmaku_scale_row(
        "danmaku-speed",
        t("Speed"),
        format!("{:.2}", style.speed_factor),
        0.1,
        theme,
        cx,
        |style, delta| style.speed_factor = (style.speed_factor + delta).clamp(0.1, 5.0),
    ));
    menu = menu.child(danmaku_scale_row(
        "danmaku-font-size",
        t("Font size"),
        format!("{:.0}", style.font_size),
        2.0,
        theme,
        cx,
        |style, delta| style.font_size = (style.font_size + delta).clamp(8.0, 96.0),
    ));
    menu = menu.child(danmaku_scale_row(
        "danmaku-stroke",
        t("Stroke"),
        format!("{:.1}", style.outline_size),
        0.5,
        theme,
        cx,
        |style, delta| {
            style.outline_size = (style.outline_size as f64 + delta).clamp(0.0, 6.0) as f32
        },
    ));

    menu
}

/// One `label  –  value  +` row of the danmaku panel.
fn danmaku_scale_row(
    id: &'static str, label: String, value: String, delta: f64, theme: Theme,
    cx: &mut Context<PlayerView>, apply: impl Fn(&mut DanmakuStyle, f64) + 'static,
) -> impl IntoElement {
    let apply = Arc::new(apply);
    let decrease = Arc::clone(&apply);
    let increase = Arc::clone(&apply);

    div()
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap_3()
        .px_3()
        .py_1()
        .child(
            div()
                .text_size(px(12.0))
                .text_color(theme.text)
                .child(SharedString::from(label)),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .child(menu_step_button(
                    format!("{id}-decrease"),
                    "–",
                    theme,
                    cx.listener(move |view, _, _, cx| {
                        let mut style = view.danmaku.style().clone();
                        decrease(&mut style, -delta);
                        view.set_danmaku_style(style);
                        cx.notify();
                    }),
                ))
                .child(
                    div()
                        .w(px(38.0))
                        .text_size(px(12.0))
                        .font_family("monospace")
                        .text_color(theme.text)
                        .child(SharedString::from(value)),
                )
                .child(menu_step_button(
                    format!("{id}-increase"),
                    "+",
                    theme,
                    cx.listener(move |view, _, _, cx| {
                        let mut style = view.danmaku.style().clone();
                        increase(&mut style, delta);
                        view.set_danmaku_style(style);
                        cx.notify();
                    }),
                )),
        )
}

/// A `–`/`+` button inside a menu row.
fn menu_step_button(
    key: impl Into<SharedString>, glyph: &'static str, theme: Theme,
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let key: SharedString = key.into();
    div()
        .id(SharedString::from(format!("menu-step:{key}")))
        .flex()
        .items_center()
        .justify_center()
        .size(px(20.0))
        .rounded(px(4.0))
        .cursor_pointer()
        .text_size(px(12.0))
        .text_color(theme.text)
        .hover(move |style| style.bg(hsla(0.0, 0.0, 1.0, 0.12)))
        .child(glyph)
        .on_click(on_click)
}

mod playlist;
use playlist::*;

mod advanced;
use advanced::*;

fn sidebar(view: &PlayerView, cx: &mut Context<PlayerView>) -> impl IntoElement {
    let tabs = [
        (SidebarPage::Playlist, "Playlist"),
        (SidebarPage::Advanced, "Advanced Settings"),
    ];
    let header = div()
        .h(px(46.))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .gap(px(3.))
        .children(tabs.map(|(page, label)| {
            let active = view.sidebar_page == page;
            div()
                .id(label)
                .w(px(100.))
                .h(px(40.))
                .flex()
                .flex_col()
                .justify_center()
                .items_center()
                .rounded(px(9.))
                .text_size(px(11.))
                .font_weight(FontWeight::BOLD)
                .cursor_pointer()
                .when(active, |d| d.bg(rgb(0x1d1d1d)))
                .hover(|s| s.bg(rgb(0x282828)))
                .child(controls::tab_icon(page))
                .child(t(label))
                .on_click(cx.listener(move |v, _, _, cx| {
                    v.select_sidebar_page(page, cx);
                    cx.notify();
                }))
        }));
    let page = match view.sidebar_page {
        SidebarPage::Playlist => playlist_sidebar(view, cx).into_any_element(),
        SidebarPage::Advanced => advanced_sidebar(view, cx).into_any_element(),
    };
    div()
        .id("player-sidebar")
        .w(px(PLAYLIST_WIDTH))
        // The window is the outer bound, but a narrow window must still leave a
        // stage: cap the sidebar and let the flex row give the rest to the
        // picture instead of painting the sidebar past the right edge.
        .max_w(gpui::relative(0.7))
        .h_full()
        .flex_none()
        .flex()
        .flex_col()
        .overflow_hidden()
        .occlude()
        .bg(rgb(0x060606))
        .text_color(rgb(0xeaeaea))
        .child(header)
        .child(div().flex_1().min_h_0().overflow_hidden().child(page))
}

/// GTK's shortcuts dialog, as a panel over the picture.
///
/// Every row is a binding that exists: the table is written from the shortcuts
/// `mpv_shortcuts_window.ui` documents, and each one is bound in
/// [`default_bindings`], so the panel cannot advertise a key that does nothing.
fn shortcuts_panel(theme: Theme) -> impl IntoElement {
    let sections: [(&str, [(&str, &str); 6]); 4] = [
        (
            "Playback",
            [
                ("space", "Pause / Resume"),
                ("left / right", "Seek 5 seconds"),
                ("up / down", "Seek 60 seconds"),
                ("shift+left / right", "Seek 1 second (exact)"),
                (", / .", "Step one frame"),
                ("pagedown / pageup", "Next / previous chapter"),
            ],
        ),
        (
            "Playback speed",
            [
                ("[ / ]", "Decrease / increase by 10%"),
                ("{ / }", "Halve / double"),
                ("backspace", "Reset to 1.00x"),
                ("", ""),
                ("", ""),
                ("", ""),
            ],
        ),
        (
            "Volume",
            [
                ("0 / 9", "Increase / decrease"),
                ("m", "Mute / unmute"),
                ("", ""),
                ("", ""),
                ("", ""),
                ("", ""),
            ],
        ),
        (
            "Subtitles and tracks",
            [
                ("j / shift+j", "Cycle subtitle tracks"),
                ("v", "Show / hide subtitles"),
                ("l", "Set / clear the A-B loop"),
                ("n / p", "Next / previous playlist entry"),
                ("f", "Toggle fullscreen"),
                ("q", "Stop and quit"),
            ],
        ),
    ];

    let mut panel = div()
        .id("player-shortcuts")
        .absolute()
        .top(px(TOP_BAR_HEIGHT + 12.0))
        .bottom(px(120.0))
        .left_0()
        .right_0()
        .flex()
        .items_center()
        .justify_center()
        .occlude()
        .child(
            div()
                .w(px(560.0))
                .rounded(px(12.0))
                .bg(theme.surface)
                .border_1()
                .border_color(theme.border)
                .p_4()
                .flex()
                .flex_col()
                .gap_3()
                .child(
                    div()
                        .text_size(px(15.0))
                        .font_weight(FontWeight::BOLD)
                        .text_color(theme.text)
                        .child(t("Keyboard shortcuts")),
                ),
        );

    for (section, rows) in sections {
        let mut column = div().flex().flex_col().gap_1().child(
            div()
                .text_size(px(11.0))
                .text_color(theme.text_tertiary)
                .child(t(section).to_string()),
        );
        for (keys, label) in rows {
            if label.is_empty() {
                continue;
            }
            column = column.child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap_4()
                    .child(
                        div()
                            .text_size(px(12.0))
                            .text_color(theme.text)
                            .child(t(label).to_string()),
                    )
                    .child(
                        div()
                            .rounded(px(4.0))
                            .border_1()
                            .border_color(theme.border)
                            .px_2()
                            .text_size(px(11.0))
                            .font_family("monospace")
                            .text_color(theme.text_muted)
                            .child(SharedString::from(keys.to_string())),
                    ),
            );
        }
        panel = panel.child(column);
    }

    panel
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
                .occlude()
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
                .occlude()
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
                .bottom(px(controls::MENU_OFFSET))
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
        OpenMenu::Volume => Some(volume_menu(view, cx, theme).into_any_element()),
        OpenMenu::Danmaku => Some(danmaku_menu(view, cx, theme).into_any_element()),
        OpenMenu::Context => Some(context_menu(view, cx, theme).into_any_element()),
        OpenMenu::Shortcuts => Some(shortcuts_panel(theme).into_any_element()),
    }
}

/// The volume popover: a vertical slider, as GTK's `volume_adj_popover` holds.
fn volume_menu(view: &PlayerView, cx: &mut Context<PlayerView>, theme: Theme) -> impl IntoElement {
    let volume = if view.state.muted {
        0.0
    } else {
        view.state.volume
    };
    let fraction = (volume / 100.0).clamp(0.0, 1.0) as f32;
    let this = cx.weak_entity();

    menu_panel(theme).child(
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap_3()
            .px_3()
            .py_2()
            // The tall bar is edited by dragging it; the widget measures itself so
            // the press maps to a level rather than to a guess about its geometry.
            .on_children_prepainted(move |bounds: Vec<Bounds<Pixels>>, _, cx| {
                let Some(bounds) = bounds.first().copied() else {
                    return;
                };
                this.update(cx, |view, _| view.volume_bar_bounds = bounds)
                    .ok();
            })
            .id("player-volume-panel")
            .child(
                div()
                    .relative()
                    .w(px(10.0))
                    .h(px(140.0))
                    .rounded_full()
                    .bg(hsla(0.0, 0.0, 1.0, 0.18))
                    .cursor_pointer()
                    .on_mouse_down(
                        gpui::MouseButton::Left,
                        cx.listener(|view, event: &gpui::MouseDownEvent, _, cx| {
                            view.set_volume(volume_from_pointer(
                                event.position,
                                view.volume_bar_bounds,
                            ));
                            cx.notify();
                        }),
                    )
                    .on_mouse_move(cx.listener(|view, event: &gpui::MouseMoveEvent, _, cx| {
                        if event.pressed_button != Some(gpui::MouseButton::Left) {
                            return;
                        }
                        view.set_volume(volume_from_pointer(
                            event.position,
                            view.volume_bar_bounds,
                        ));
                        cx.notify();
                    }))
                    .child(
                        div()
                            .absolute()
                            .left_0()
                            .right_0()
                            .bottom_0()
                            .h(gpui::relative(fraction))
                            .rounded_full()
                            .bg(theme.accent),
                    ),
            )
            .child(
                div()
                    .text_size(px(12.0))
                    .font_family("monospace")
                    .text_color(theme.text)
                    .child(SharedString::from(format!("{volume:.0}"))),
            ),
    )
}

/// A track list, with an "Off" row for subtitles.
fn track_menu(
    view: &PlayerView, cx: &mut Context<PlayerView>, theme: Theme, kind: TrackKind,
) -> impl IntoElement {
    menu_panel(theme)
        .w(px(320.0))
        .max_h(px(300.0))
        .child(track_menu_contents(view, cx, theme, kind))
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
        menu = menu.child(track_choice_row(
            "Off".to_string(),
            None,
            off,
            true,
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
                .py_2()
                .text_size(px(12.0))
                .text_color(theme.text_muted)
                .child(t("No tracks")),
        );
    }

    for track in tracks {
        let id = track.id;
        let selected = track.selected;
        let title = track
            .title
            .clone()
            .filter(|value| !value.is_empty())
            .or_else(|| track.codec.clone().filter(|value| !value.is_empty()))
            .unwrap_or_else(|| t_fmt("Track {id}", &[("id", &id.to_string())]));
        let language = track.lang.clone().filter(|value| !value.is_empty());
        menu = menu.child(track_choice_row(
            title,
            language,
            selected,
            true,
            theme,
            cx.listener(move |view, _, _, cx| {
                view.select_track(kind, id);
                cx.notify();
            }),
        ));
    }

    menu
}

/// GTK's track popover uses a radio indicator and a compact two-line metadata row.
fn track_choice_row(
    title: String, language: Option<String>, selected: bool, enabled: bool, theme: Theme,
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let text = if enabled {
        theme.text
    } else {
        theme.text_muted
    };
    let indicator = if selected { "●" } else { "○" };
    let mut row = div()
        .id(SharedString::from(format!("track:{title}")))
        .w_full()
        .min_h(px(48.0))
        .px_3()
        .py_2()
        .flex()
        .flex_row()
        .items_center()
        .gap_3()
        .text_color(text)
        .child(
            div()
                .w(px(18.0))
                .text_size(px(18.0))
                .text_color(if selected {
                    theme.accent
                } else {
                    theme.text_muted
                })
                .child(indicator),
        );
    let mut details = div()
        .flex()
        .flex_col()
        .gap(px(1.0))
        .text_size(px(12.0))
        .child(title);
    if let Some(language) = language {
        details = details.child(
            div()
                .text_size(px(11.0))
                .text_color(theme.text_muted)
                .child(language),
        );
    }
    row = row.child(details);
    if enabled {
        row = row
            .cursor_pointer()
            .hover(|style| style.bg(hsla(0.0, 0.0, 1.0, 0.08)))
            .on_click(on_click);
    }
    row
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
    menu_panel(theme).child(picture_controls(view, cx, theme))
}

fn picture_controls(view: &PlayerView, cx: &Context<PlayerView>, theme: Theme) -> Div {
    let mut menu = div()
        .flex()
        .flex_col()
        .flex_none()
        .child(menu_section_header(&t("Picture"), theme));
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
    menu = menu.child(
        div()
            .px_3()
            .py_1()
            .text_xs()
            .text_color(theme.text_muted)
            .child(t_fmt(
                "Chapter markers: {state}",
                &[(
                    "state",
                    &if view.chapters.is_empty() {
                        t("unavailable")
                    } else {
                        t("on")
                    },
                )],
            )),
    );
    menu
}

/// §8.4's playback information. Deliberately not in the default view.
///
/// Everything here is either measured by mpv (resolution from the decoded frame,
/// codecs from `track-list`) or reported by the client ([`PlaybackReport`]). A row
/// is omitted when its value is unknown, so the panel never states a codec nobody
/// told it about.
fn info_panel(view: &PlayerView, _theme: Theme) -> Div {
    let mut rows = info_rows(view);
    rows.extend(view.info_stats.clone());
    div()
        .absolute()
        .left(px(14.))
        .top(view.video_bounds.origin.y.max(px(66.)) + px(12.))
        .max_w(gpui::relative(0.92))
        .flex()
        .flex_col()
        .occlude()
        .text_size(px(16.))
        .line_height(px(20.))
        .text_color(rgb(0xffffff))
        .children(rows.into_iter().map(|(key, value)| {
            div()
                .flex()
                .gap_2()
                .bg(hsla(0., 0., 0., 0.48))
                .child(div().font_weight(FontWeight::BOLD).child(format!("{key}:")))
                .child(value)
        }))
}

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
#[cfg(test)]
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
        .bottom(px(controls::MENU_OFFSET))
        .right(px(16.0))
        .min_w(px(140.0))
        .py_1()
        .rounded(px(6.0))
        .bg(theme.surface)
        .border_1()
        .border_color(theme.border)
        .flex()
        .flex_col()
        // A popover is a real surface: a click on it belongs to its rows, never
        // to the picture underneath.
        .occlude()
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
        if self._theme_watch.is_none() {
            self._theme_watch = Some(Theme::observe(cx, |view, theme| view.theme = *theme));
        }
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
        // Mounted means the player owns the window, so it owns the keyboard too:
        // someone who pressed Play must not have to click the picture before
        // Space pauses. Only ever claimed while this view is on screen — the
        // window does not render it when minimised. A focused child (a control
        // or a field inside the sidebar) is left alone, so a repaint cannot pull
        // focus back out of it.
        if !focus_handle.contains_focused(window, cx) {
            window.focus(&focus_handle, cx);
        }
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
                if view.idle.on_motion(view.now_ms, distance) {
                    cx.notify();
                }
            }))
            .on_mouse_exit(cx.listener(|view, _, _, cx| {
                view.last_pointer = None;
                view.idle.on_leave();
                cx.notify();
            }))
            // Every key binding routes through `command`, so the key path and the
            // button path cannot disagree about what a command means.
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
            .on_action(cx.listener(|view, _: &SeekBackSecond, window, cx| {
                if view.command(PlayerCommand::SeekBackSecond, window) {
                    cx.notify();
                }
            }))
            .on_action(cx.listener(|view, _: &SeekForwardSecond, window, cx| {
                if view.command(PlayerCommand::SeekForwardSecond, window) {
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
            .on_action(cx.listener(|view, _: &StepFrameBackward, window, cx| {
                if view.command(PlayerCommand::StepFrameBackward, window) {
                    cx.notify();
                }
            }))
            .on_action(cx.listener(|view, _: &StepFrameForward, window, cx| {
                if view.command(PlayerCommand::StepFrameForward, window) {
                    cx.notify();
                }
            }))
            .on_action(cx.listener(|view, _: &SpeedDown, window, cx| {
                if view.command(PlayerCommand::SpeedDown, window) {
                    cx.notify();
                }
            }))
            .on_action(cx.listener(|view, _: &SpeedUp, window, cx| {
                if view.command(PlayerCommand::SpeedUp, window) {
                    cx.notify();
                }
            }))
            .on_action(cx.listener(|view, _: &SpeedHalve, window, cx| {
                if view.command(PlayerCommand::SpeedHalve, window) {
                    cx.notify();
                }
            }))
            .on_action(cx.listener(|view, _: &SpeedDouble, window, cx| {
                if view.command(PlayerCommand::SpeedDouble, window) {
                    cx.notify();
                }
            }))
            .on_action(cx.listener(|view, _: &SpeedReset, window, cx| {
                if view.command(PlayerCommand::SpeedReset, window) {
                    cx.notify();
                }
            }))
            .on_action(cx.listener(|view, _: &CycleSubtitleForward, window, cx| {
                if view.command(PlayerCommand::CycleSubtitleForward, window) {
                    cx.notify();
                }
            }))
            .on_action(cx.listener(|view, _: &CycleSubtitleBackward, window, cx| {
                if view.command(PlayerCommand::CycleSubtitleBackward, window) {
                    cx.notify();
                }
            }))
            .on_action(cx.listener(|view, _: &ToggleSubtitles, window, cx| {
                if view.command(PlayerCommand::ToggleSubtitles, window) {
                    cx.notify();
                }
            }))
            .on_action(cx.listener(|view, _: &ToggleAbLoop, window, cx| {
                if view.command(PlayerCommand::ToggleAbLoop, window) {
                    cx.notify();
                }
            }))
            .on_action(cx.listener(|view, _: &ChapterNext, window, cx| {
                if view.command(PlayerCommand::ChapterNext, window) {
                    cx.notify();
                }
            }))
            .on_action(cx.listener(|view, _: &ChapterPrevious, window, cx| {
                if view.command(PlayerCommand::ChapterPrevious, window) {
                    cx.notify();
                }
            }))
            // Playlist movement needs the `App` the row callback takes, so these
            // two keys do not go through `command`, whose signature has no `cx`.
            .on_action(cx.listener(|view, _: &NextPlaylist, _, cx| {
                view.navigate_playlist(1, cx);
                view.idle.reveal();
                cx.notify();
            }))
            .on_action(cx.listener(|view, _: &PrevPlaylist, _, cx| {
                view.navigate_playlist(-1, cx);
                view.idle.reveal();
                cx.notify();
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
            .on_action(cx.listener(|view, _: &TogglePlaylist, window, cx| {
                if view.command(PlayerCommand::TogglePlaylist, window) {
                    cx.notify();
                }
            }))
            .on_action(cx.listener(|view, _: &ShowShortcuts, window, cx| {
                if view.command(PlayerCommand::ShowShortcuts, window) {
                    cx.notify();
                }
            }))
            .on_action(cx.listener(|view, _: &Quit, window, cx| {
                if view.is_fullscreen() {
                    view.toggle_fullscreen(window);
                    view.sync_fullscreen(window);
                }
                crate::media::service::request_stop(cx);
            }))
            .on_action(cx.listener(|view, _: &Escape, window, cx| {
                if !view.command(PlayerCommand::Escape, window) {
                    // Nothing of the player's left to escape — no full screen, no
                    // open menu, no sidebar — so Esc means "I am done watching":
                    // back to the library with playback minimised into its bar.
                    view.minimize(window, cx);
                }
                cx.notify();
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
        // Overlay chrome above this picture is `occlude()`d, so its hitbox is not
        // considered hovered and this handler does not run underneath a button.
        // The handler therefore only sees clicks on genuinely empty picture.
        let mut picture = div()
            .relative()
            .size_full()
            .on_mouse_down(
                gpui::MouseButton::Left,
                cx.listener(move |view, event: &gpui::MouseDownEvent, window, cx| {
                    // A click is also how this view takes keyboard focus, so the
                    // §8.6 keys work after clicking the picture.
                    window.focus(&focus_handle, cx);
                    // An open popover owns the first click outside it: dismiss it
                    // without also toggling playback underneath. GTK's popovers
                    // behaved the same way.
                    if view.open_menu != OpenMenu::None {
                        view.open_menu = OpenMenu::None;
                        view.idle.reveal();
                        cx.notify();
                        return;
                    }
                    if event.click_count == 1 {
                        view.toggle_pause();
                        view.idle.reveal();
                        cx.notify();
                    }
                }),
            )
            // GTK's `right_click_cb`: the menu is what a press on the picture
            // means with the secondary button.
            .on_mouse_down(
                gpui::MouseButton::Right,
                cx.listener(|view, _: &gpui::MouseDownEvent, _, cx| {
                    view.open_menu = OpenMenu::Context;
                    view.idle.reveal();
                    cx.notify();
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
        picture = picture.on_children_prepainted(move |bounds: Vec<Bounds<Pixels>>, window, cx| {
            let Some(surface) = bounds.first().copied() else {
                return;
            };
            let scale_factor = window.scale_factor();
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
                // The render target is derived from the element's physical size;
                // the loop sends it if it changed, so a resize must wake it rather
                // than wait for a frame that a paused player will not produce.
                view.picture_bounds = surface;
                view.scale_factor = scale_factor;
                if view.video_bounds != video {
                    view.video_bounds = video;
                    cx.notify();
                }
            })
            .ok();
        });
        let mut stage = div()
            .relative()
            .h_full()
            .flex_1()
            .min_w_0()
            .overflow_hidden()
            .child(picture);
        if self.info_visible {
            stage = stage.child(info_panel(self, theme));
        }

        // Loading / buffering / error.
        if let Some(status) = status_overlay(self, theme) {
            stage = stage.child(status);
        }

        // The tall volume bar floats over the picture whenever the level was
        // changed recently, whether or not the rest of the chrome is up: it is
        // the feedback for a volume key press, which must work while hidden.
        if self.volume_bar_visible {
            stage = stage.child(volume_overlay(self, cx, theme));
        }

        // Controls, only when revealed.
        if revealed {
            stage = stage.child(top_bar(self, cx));
            stage = stage.child(controls_overlay(self, cx));
            if let Some(menu) = open_menu_panel(self, cx, theme) {
                stage = stage.child(menu);
            }
        } else {
            // Cursor hides with the controls. GPUI sets a cursor style per element,
            // so an invisible-cursor element covering the surface is the closest
            // equivalent to the legacy `Cursor::from_name("none")`.
            stage = stage.child(div().absolute().inset_0().cursor(gpui::CursorStyle::Arrow));
        }

        root = root.flex().flex_row().overflow_hidden().child(stage);
        if self.playlist_open {
            root = root.child(sidebar(self, cx));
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
    use gpui::AppContext as _;

    use super::*;

    /// A one-pixel image, for the frame-slot tests.
    fn test_image() -> Arc<gpui::RenderImage> {
        let buffer =
            image::ImageBuffer::<image::Rgba<u8>, Vec<u8>>::from_raw(1, 1, vec![0, 0, 0, 255])
                .expect("one pixel");
        Arc::new(gpui::RenderImage::new([image::Frame::new(buffer)]))
    }

    fn failed_view() -> PlayerView {
        PlayerView::failed(
            "test",
            Theme::for_mode(crate::theme::Mode::Dark),
            DanmakuStyle::default(),
        )
    }

    /// A view that records which action a keystroke actually dispatched.
    ///
    /// The real [`PlayerView`] cannot be used for this test: it needs a player,
    /// and reproducing its whole render would test the test. What matters here is
    /// the keymap and the key context, which this probe shares with it.
    struct KeyProbe {
        focus_handle: gpui::FocusHandle,
        context: &'static str,
        seen: std::rc::Rc<std::cell::RefCell<Vec<&'static str>>>,
    }

    impl Render for KeyProbe {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let seen = self.seen.clone();
            div()
                .key_context(self.context)
                .track_focus(&self.focus_handle)
                .size_full()
                .on_action({
                    let seen = seen.clone();
                    move |_: &TogglePlayback, _, _| seen.borrow_mut().push("space")
                })
                .on_action({
                    let seen = seen.clone();
                    move |_: &SeekForward, _, _| seen.borrow_mut().push("right")
                })
                .on_action({
                    let seen = seen.clone();
                    move |_: &Escape, _, _| seen.borrow_mut().push("escape")
                })
                .on_action({
                    let seen = seen.clone();
                    move |_: &ToggleFullscreen, _, _| seen.borrow_mut().push("f")
                })
                .on_action({
                    let seen = seen.clone();
                    move |_: &ToggleInfo, _, _| seen.borrow_mut().push("i")
                })
                .on_action({
                    let seen = seen.clone();
                    move |_: &ToggleMute, _, _| seen.borrow_mut().push("m")
                })
                .on_action({
                    let seen = seen.clone();
                    move |_: &Quit, _, _| seen.borrow_mut().push("q")
                })
                .on_action({
                    let seen = seen.clone();
                    move |_: &crate::window::PlayPause, _, _| seen.borrow_mut().push("shell-space")
                })
        }
    }

    /// `open_with_subtitle` runs for every file opened on the same view; a second
    /// loop would double every timer, event drain and repaint.
    #[test]
    fn a_view_starts_polling_once() {
        let gate = PollGate::default();
        assert!(!gate.is_started());
        assert!(gate.try_start(), "the first call starts the loop");
        assert!(gate.is_started());
        assert!(!gate.try_start(), "a second call must not start another");
    }

    fn generated(generation: u64, serial: u64) -> GeneratedFrame {
        GeneratedFrame {
            generation,
            surface: SurfaceFrame {
                image: test_image(),
                width: 1,
                height: 1,
                serial,
            },
        }
    }

    fn probe_result(generation: u64, stats: &str) -> ProbeResult {
        ProbeResult {
            generation,
            cache_speed: None,
            stats: Some(vec![("Format".to_string(), stats.to_string())]),
        }
    }

    #[test]
    fn the_pump_admits_one_producer_at_a_time() {
        let pump = FramePump::new();
        let guard = pump.try_acquire().expect("the pump is free");
        assert!(pump.try_acquire().is_none(), "a second producer must wait");
        drop(guard);
        assert!(pump.try_acquire().is_some(), "the guard releases the pump");
    }

    /// A frame produced while the UI was busy is replaced, not queued: the UI
    /// must see the newest picture and never build a backlog.
    #[test]
    fn the_pump_keeps_only_the_newest_frame() {
        let pump = FramePump::new();
        let generation = pump.generation.load(Ordering::Acquire);
        for serial in [1u64, 2, 3] {
            assert!(pump.store(generated(generation, serial)));
        }
        let queued = pump.take().expect("a frame is queued");
        assert_eq!(queued.surface.serial, 3, "the newest frame must win");
        assert!(pump.take().is_none(), "taking the frame empties the slot");
    }

    #[test]
    fn a_new_stream_drops_the_queued_frame() {
        let pump = FramePump::new();
        let generation = pump.generation.load(Ordering::Acquire);
        assert!(pump.store(generated(generation, 7)));

        pump.reset();

        assert!(
            pump.take().is_none(),
            "the previous stream's frame must not be shown"
        );
        assert_ne!(pump.generation.load(Ordering::Acquire), generation);
    }

    /// The generation switch rule: a conversion that started before the switch
    /// is dropped, and it cannot overwrite a frame from the stream that replaced
    /// it, whichever order the two finish in.
    #[test]
    fn an_old_stream_frame_cannot_overwrite_a_new_one() {
        let pump = FramePump::new();
        let old = pump.generation.load(Ordering::Acquire);

        pump.reset();
        let new = pump.generation.load(Ordering::Acquire);
        assert_ne!(old, new);

        assert!(pump.store(generated(new, 20)), "the new frame is accepted");
        assert!(
            !pump.store(generated(old, 10)),
            "the older stream's conversion is refused"
        );
        let kept = pump.take().expect("the new frame stays published");
        assert_eq!(kept.surface.serial, 20);
        assert_eq!(kept.generation, new);
    }

    /// The same rule for the diagnostics probe: a read for the previous file must
    /// neither be applied nor replace a result for the current one.
    #[test]
    fn a_stale_probe_result_cannot_overwrite_a_fresh_one() {
        let probe = Probe::new();
        let old = probe.generation.load(Ordering::Acquire);

        assert!(probe.store(probe_result(old, "old")));
        probe.reset();
        let new = probe.generation.load(Ordering::Acquire);
        assert_ne!(old, new);
        assert!(probe.take().is_none(), "reset clears the previous result");

        assert!(probe.store(probe_result(new, "new")));
        assert!(
            !probe.store(probe_result(old, "old")),
            "the stale read must not land on the new stream"
        );
        let kept = probe.take().expect("the fresh result stays");
        assert_eq!(kept.generation, new);
        assert_eq!(
            kept.stats.expect("the panel rows are carried")[0].1,
            "new",
            "the previous file's rows must not be applied"
        );
    }

    /// Position is the one event that can arrive with the controls hidden and
    /// draw nothing; identical repeats must never repaint a paused player.
    #[test]
    fn only_a_visible_state_change_asks_for_a_repaint() {
        let mut view = failed_view();
        let event = PlayerEvent::Property(PropertyChange::Position(Some(12.0)));

        assert!(
            view.event_repaints(&event, true),
            "a shown timeline follows the position"
        );
        view.idle.hide();
        assert!(
            !view.event_repaints(&event, true),
            "hidden controls draw no timeline"
        );
        view.idle.reveal();
        assert!(
            !view.event_repaints(&event, false),
            "an unchanged position is not a repaint"
        );
        assert!(!view.event_repaints(&PlayerEvent::QueueOverflow, true));
        // The buffered extent is drawn on the same hidden seek bar as the position:
        // folding it is free, but a cache tick must not repaint a hidden overlay.
        let cache = PlayerEvent::Property(PropertyChange::CacheTime(Some(20.0)));
        view.idle.reveal();
        assert!(view.event_repaints(&cache, true));
        view.idle.hide();
        assert!(!view.event_repaints(&cache, true));
        assert!(!view.event_repaints(
            &PlayerEvent::Log {
                prefix: String::new(),
                // `LogLevel` is an integer alias; the variant only has to
                // exist for the "a log event never repaints" assertion.
                level: 0,
                text: String::new(),
            },
            true,
        ));
        assert!(view.event_repaints(&PlayerEvent::PlaybackRestart, true));
    }

    /// The fast frame cadence is only for a picture that can move: an audio-only
    /// file, a paused player or a released one uses the slow pending sample.
    #[test]
    fn only_a_moving_video_uses_the_frame_cadence() {
        assert_eq!(failed_view().poll_interval(), PAUSED_POLL, "no player");

        let player = Arc::new(MpvPlayer::audio_only().expect("local libmpv starts"));
        let mut view = PlayerView::new(
            player,
            Theme::for_mode(crate::theme::Mode::Dark),
            DanmakuStyle::default(),
        );
        view.state.loading = false;
        view.state.paused = false;
        view.state.seekable = true;
        view.source_size = None;
        assert_eq!(
            view.poll_interval(),
            PAUSED_POLL,
            "an audio-only stream must not sample at the video cadence"
        );

        view.source_size = Some((3840, 2160));
        assert_eq!(view.poll_interval(), PLAYING_POLL, "a playing video");
        view.state.paused = true;
        assert_eq!(view.poll_interval(), PAUSED_POLL, "a paused video");
        view.state.paused = false;
        view.state.buffering = true;
        assert_eq!(
            view.poll_interval(),
            BUFFERING_POLL,
            "a stalled demuxer needs a prompt resume, not a frame cadence"
        );
        view.state.buffering = false;
        view.state.seekable = false;
        assert_eq!(
            view.poll_interval(),
            PAUSED_POLL,
            "an ended file must not keep the frame cadence"
        );
    }

    /// A paused player with hidden controls and no diagnostics has no reason to
    /// wake: no probe, no frame pump, no countdown.
    #[test]
    fn a_paused_hidden_player_has_no_timer_deadline() {
        let mut view = failed_view();
        if view.frame_stats.enabled {
            // The opt-in report owns a deadline of its own.
            return;
        }
        view.state.loading = false;
        view.state.paused = true;
        view.idle.hide();
        view.info_visible = false;
        view.advanced_ui.hide_cache_speed = true;
        assert!(!view.probe_ask().any());
        assert_eq!(view.next_timer_deadline_ms(), None);

        // The paused panel is populated by the first open, not re-read forever.
        view.set_info_visible(true);
        assert!(
            view.probe_ask().stats,
            "opening the panel while paused owes one read, so it is not empty"
        );
        assert!(
            view.next_timer_deadline_ms().is_some(),
            "that one read is due now, not after the playing cadence"
        );
        // Once that read has started, the paused panel is static again.
        view.stats_due = false;
        assert!(!view.probe_ask().any());
        assert_eq!(view.next_timer_deadline_ms(), None);

        view.state.paused = false;
        view.state.loading = false;
        assert!(view.probe_ask().stats);
        assert!(
            view.next_timer_deadline_ms().is_some(),
            "the playing info panel needs its probe cadence"
        );
    }

    /// `keep-open` keeps `eof-reached` set for the whole pause, so only the rising
    /// edge may run the end action; a seek or a new file clears it and re-arms it.
    #[test]
    fn the_end_of_file_only_acts_on_the_rising_edge() {
        let mut view = failed_view();

        assert!(!view.note_eof(false), "not at the end yet");
        assert!(view.note_eof(true), "reaching the end is the one trigger");
        assert!(
            !view.note_eof(true),
            "the flag staying set must not repeat the action"
        );
        assert!(!view.note_eof(false), "leaving the end is not an action");
        assert!(
            view.note_eof(true),
            "a seek away and a second end is a fresh trigger"
        );
        assert!(!view.note_eof(false));
        assert!(
            view.note_eof(true),
            "an unavailable flag (stop, unload) clears and re-arms"
        );
    }

    /// A requested pump is not a deadline while the pump is already running; the
    /// next sample sees its completion instead.
    #[test]
    fn a_running_pump_does_not_become_a_spinning_deadline() {
        let mut view = failed_view();
        if view.frame_stats.enabled {
            return;
        }
        view.state.loading = false;
        view.state.error = None;
        view.state.paused = true;
        view.idle.hide();
        view.advanced_ui.hide_cache_speed = true;
        view.pump_requested = true;
        assert_eq!(
            view.next_timer_deadline_ms(),
            Some(view.now_ms),
            "without a pump, the request is due now"
        );

        let guard = view.frame_pump.try_acquire().expect("the pump is free");
        assert_eq!(
            view.next_timer_deadline_ms(),
            None,
            "a running pump must not be requested again on a zero timer"
        );
        drop(guard);
    }

    #[test]
    fn frame_sizes_round_trip_through_the_stats_atomic() {
        for size in [(1u32, 1u32), (1280, 720), (3840, 2160), (16384, 16384)] {
            assert_eq!(unpack_size(pack_size(size)), Some(size));
        }
        assert_eq!(pack_size((0, 0)), 0);
        assert_eq!(unpack_size(0), None, "0 means no frame yet");
    }

    #[test]
    fn advanced_values_are_quantised_to_their_display_precision() {
        assert_eq!(
            quantize_property(PropertyValueOut::Double(0.30000000000000004), 2),
            PropertyValueOut::Double(0.3)
        );
        assert_eq!(
            quantize_property(PropertyValueOut::Double(50.6), 0),
            PropertyValueOut::Double(51.0)
        );
        assert_eq!(
            quantize_property(PropertyValueOut::Int(50), 0),
            PropertyValueOut::Int(50)
        );
        assert!(
            quantize_property(PropertyValueOut::Double(f64::NAN), 2)
                .as_f64()
                .is_some_and(f64::is_nan)
        );
    }

    #[test]
    fn a_proportional_downscale_keeps_the_picture_shape() {
        assert!(!aspect_changed((3840, 2160), (1920, 1080)));
        assert!(!aspect_changed((1920, 1080), (1920, 1080)));
        assert!(
            aspect_changed((1920, 1080), (1440, 1080)),
            "4:3 is a different picture"
        );
    }

    /// A 4K stream in a 1920x1080 physical picture area is rendered at 1080p, not
    /// converted and uploaded at 4K; modes that crop are left alone.
    #[test]
    fn the_render_target_follows_the_physical_picture_area() {
        let mut view = failed_view();
        view.picture_bounds = gpui::Bounds {
            origin: gpui::point(px(0.0), px(0.0)),
            size: gpui::size(px(960.0), px(540.0)),
        };
        view.scale_factor = 2.0;
        assert_eq!(view.desired_render_target(), None, "no source size yet");

        view.source_size = Some((3840, 2160));
        assert_eq!(view.desired_render_target(), Some((1920, 1080)));

        view.scale = ScaleMode::Native;
        assert_eq!(
            view.desired_render_target(),
            None,
            "Native shows the source at its own size"
        );
    }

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
        assert_eq!(
            direct.method_label().as_deref(),
            Some(t("Direct Play").as_str())
        );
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
        assert!(
            !labels.contains(&t("Video").as_str()),
            "no video track, no row"
        );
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
    fn the_cache_extent_fills_the_bar_and_clears_when_unknown() {
        use crate::media::transport::PlayerState;

        let mut state = PlayerState {
            position: 30.0,
            duration: Some(120.0),
            buffered: None,
            ..Default::default()
        };
        assert_eq!(state.buffered_progress(), 0.0, "no cache report yet");

        // `demuxer-cache-time` is observed and folded into the snapshot; the bar
        // draws the extent it reports.
        state.apply(&PlayerEvent::Property(PropertyChange::CacheTime(Some(
            60.0,
        ))));
        assert!((state.buffered_progress() - 0.5).abs() < f64::EPSILON);

        // mpv reports the property as unavailable when no cache is active, and
        // that must clear the fill rather than keep the previous file's extent.
        state.apply(&PlayerEvent::Property(PropertyChange::CacheTime(None)));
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
        for expected in [
            "space", "left", "right", "up", "down", "f", "m", "escape", "j", "l",
        ] {
            assert!(
                keys.iter().any(|key| key == expected),
                "{expected} is in DESIGN.md §8.6 and must be bound"
            );
        }
    }

    #[gpui::test]
    fn the_window_registers_player_keys_and_scopes_them_to_the_player(
        cx: &mut gpui::TestAppContext,
    ) {
        // The production path, not a direct `register_bindings` call: this is
        // the call that was missing, which is why Space and Right did nothing.
        cx.update(|cx| crate::window::register_bindings(cx));

        let seen = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let (view, cx) = cx.add_window_view(|_, cx| KeyProbe {
            focus_handle: cx.focus_handle(),
            context: PLAYER_KEY_CONTEXT,
            seen: seen.clone(),
        });
        let focus_handle = view.read_with(cx, |view, _| view.focus_handle.clone());
        cx.update(|window, cx| {
            window.focus(&focus_handle, cx);
            window.activate_window();
        });

        cx.simulate_keystrokes("space right escape f i m q");
        assert_eq!(
            seen.borrow().as_slice(),
            ["space", "right", "escape", "f", "i", "m", "q"],
            "the player context must win over the shell's global space binding"
        );

        // The same keys in a library context must not reach the player handlers.
        // `space` is explicitly excluded from the shell binding there, so the
        // library's own search/typing path is left alone.
        let library_seen = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let (view, cx) = cx.add_window_view(|_, cx| KeyProbe {
            focus_handle: cx.focus_handle(),
            context: "Library",
            seen: library_seen.clone(),
        });
        let focus_handle = view.read_with(cx, |view, _| view.focus_handle.clone());
        cx.update(|window, cx| {
            window.focus(&focus_handle, cx);
            window.activate_window();
        });
        cx.simulate_keystrokes("space right escape f i m q");
        assert!(
            library_seen.borrow().is_empty(),
            "player keys leaked into the library context: {:?}",
            library_seen.borrow()
        );
    }

    #[test]
    fn the_volume_from_pointer_maps_bottom_up() {
        let bounds = Bounds {
            origin: gpui::point(px(0.0), px(100.0)),
            size: gpui::size(px(10.0), px(200.0)),
        };
        // Bottom edge is silence, top edge is full volume.
        assert_eq!(
            volume_from_pointer(gpui::point(px(5.0), px(300.0)), bounds),
            0.0
        );
        assert_eq!(
            volume_from_pointer(gpui::point(px(5.0), px(200.0)), bounds),
            50.0
        );
        assert_eq!(
            volume_from_pointer(gpui::point(px(5.0), px(100.0)), bounds),
            100.0
        );
        // Outside the bar clamps rather than inverting.
        assert_eq!(
            volume_from_pointer(gpui::point(px(5.0), px(0.0)), bounds),
            100.0
        );
        assert_eq!(
            volume_from_pointer(gpui::point(px(5.0), px(900.0)), bounds),
            0.0
        );
    }

    #[test]
    fn separate_seek_steps_are_kept_and_never_zero() {
        let mut view = PlayerView::failed(
            "x",
            Theme::for_mode(crate::theme::Mode::Dark),
            DanmakuStyle::default(),
        );
        view.set_seek_steps(85, 30);
        assert_eq!(view.seek_steps(), (85, 30));
        assert_eq!(view.seek_step(), 85);
        view.set_seek_steps(0, -5);
        assert_eq!(view.seek_steps(), (1, 1));
    }

    #[test]
    fn the_volume_step_is_inside_mpvs_range() {
        assert!(VOLUME_STEP > 0.0 && VOLUME_STEP <= 10.0);
        assert_eq!(VOLUME_STEP, 5.0);
    }

    #[test]
    fn the_interval_seek_is_longer_than_the_short_step() {
        assert!(
            f64::from(INTERVAL_STEP_SECONDS) >= 60.0,
            "the long seek keys must not repeat the short step"
        );
        assert!(EXACT_STEP_SECONDS < f64::from(INTERVAL_STEP_SECONDS));
    }

    #[test]
    fn the_speed_label_does_not_print_a_float_artefact() {
        // `[`/`]` step by 10%; 1.0 * 1.1 must label as "1.10x", not
        // "1.1000000000000001x".
        let state = PlayerState {
            speed: (1.0 * 1.1 * 100.0_f64).round() / 100.0,
            ..Default::default()
        };
        assert_eq!(format!("{:.2}x", state.speed), "1.10x");
    }

    #[test]
    fn a_playlist_keeps_its_current_row_and_its_metadata() {
        let mut view = PlayerView::failed(
            "x",
            Theme::for_mode(crate::theme::Mode::Dark),
            DanmakuStyle::default(),
        );
        view.set_playlist(
            vec![
                PlaylistEntry::new("One")
                    .with_subtitle("Episode 1")
                    .with_duration(1_440.0),
                PlaylistEntry::new("Two"),
            ],
            1,
        );
        assert_eq!(view.playlist().len(), 2);
        assert_eq!(view.playlist_index(), 1);
        assert_eq!(view.playlist()[0].subtitle.as_deref(), Some("Episode 1"));
        assert_eq!(view.playlist()[0].duration, Some(1_440.0));
        assert!(!view.is_playlist_open(), "the sidebar starts closed");
    }

    #[test]
    fn a_playlist_shorter_than_the_current_index_does_not_panic() {
        let mut view = PlayerView::failed(
            "x",
            Theme::for_mode(crate::theme::Mode::Dark),
            DanmakuStyle::default(),
        );
        view.set_playlist(Vec::new(), 7);
        assert_eq!(view.playlist_index(), 0);
    }

    #[gpui::test]
    fn advanced_settings_uses_the_sidebar_and_can_return_to_playlist(
        cx: &mut gpui::TestAppContext,
    ) {
        let view = cx.update(|cx| {
            cx.new(|_cx| {
                let mut view = PlayerView::failed(
                    "x",
                    Theme::for_mode(crate::theme::Mode::Dark),
                    DanmakuStyle::default(),
                );
                view.open_menu = OpenMenu::Context;
                view
            })
        });
        view.update(cx, |view, cx| {
            view.toggle_advanced_settings(cx);
            assert!(view.is_playlist_open());
            assert_eq!(view.sidebar_page, SidebarPage::Advanced);
            assert_eq!(view.open_menu, OpenMenu::None);

            view.toggle_playlist_sidebar();
            assert!(view.is_playlist_open());
            assert_eq!(view.sidebar_page, SidebarPage::Playlist);
        });
    }

    #[gpui::test]
    fn sidebar_switches_pages_and_only_closes_the_current_page(cx: &mut gpui::TestAppContext) {
        let view = cx.update(|cx| {
            cx.new(|_cx| {
                PlayerView::failed(
                    "x",
                    Theme::for_mode(crate::theme::Mode::Dark),
                    DanmakuStyle::default(),
                )
            })
        });
        view.update(cx, |view, cx| {
            view.toggle_playlist_sidebar();
            assert!(view.is_playlist_open());
            assert_eq!(view.sidebar_page, SidebarPage::Playlist);

            view.toggle_advanced_settings(cx);
            assert!(view.is_playlist_open());
            assert_eq!(view.sidebar_page, SidebarPage::Advanced);

            view.toggle_advanced_settings(cx);
            assert!(!view.is_playlist_open());
        });
    }

    #[gpui::test]
    fn closing_the_advanced_sidebar_keeps_the_next_playlist_open_predictable(
        cx: &mut gpui::TestAppContext,
    ) {
        let view = cx.update(|cx| {
            cx.new(|_cx| {
                PlayerView::failed(
                    "x",
                    Theme::for_mode(crate::theme::Mode::Dark),
                    DanmakuStyle::default(),
                )
            })
        });
        view.update(cx, |view, cx| {
            view.toggle_advanced_settings(cx);
            view.close_sidebar();
            assert!(!view.is_playlist_open());

            view.set_playlist_open(true);
            assert!(view.is_playlist_open());
            assert_eq!(view.sidebar_page, SidebarPage::Playlist);
        });
    }

    #[test]
    fn real_mpv_advanced_properties_change_and_read_back() {
        use tsukimi_mpv::MpvOptions;

        let player =
            Arc::new(MpvPlayer::new(MpvOptions::audio_only()).expect("local libmpv starts"));
        let mut view = PlayerView::new(
            Arc::clone(&player),
            Theme::for_mode(crate::theme::Mode::Dark),
            DanmakuStyle::default(),
        );
        view.refresh_advanced_properties();

        for name in ["brightness", "audio-delay", "sub-scale"] {
            let before = player
                .property(
                    name,
                    ADVANCED_PROPERTIES
                        .iter()
                        .find(|spec| spec.name == name)
                        .unwrap()
                        .kind,
                )
                .expect(name)
                .as_f64()
                .expect("numeric property");
            view.adjust_advanced_property(name, 1.0);
            let after = view.advanced_properties[name]
                .as_ref()
                .expect("read-back")
                .as_f64()
                .unwrap();
            assert!(
                after > before,
                "{name} did not increase: {before} -> {after}"
            );
        }

        let deband_before = player
            .property("deband", PropertyValueType::Flag)
            .expect("deband")
            .as_bool()
            .unwrap();
        view.toggle_deband();
        let deband_after = view.advanced_properties["deband"]
            .as_ref()
            .expect("deband read-back")
            .as_bool()
            .unwrap();
        assert_ne!(deband_after, deband_before);
    }

    #[test]
    fn a_relative_seek_moves_the_real_player_exactly_once() {
        use std::time::{
            Duration,
            Instant,
        };
        use tsukimi_mpv::MpvOptions;

        let player = Arc::new(MpvPlayer::new(MpvOptions::default()).expect("local libmpv starts"));
        // Six seconds of a deterministic lavfi source: no user media, and no
        // file on disk. The integration suite uses the same protocol.
        player
            .load("av://lavfi:color=c=blue:s=16x16:r=1:d=6", None)
            .expect("load accepted");

        let deadline = Instant::now() + Duration::from_secs(10);
        while player
            .duration()
            .ok()
            .flatten()
            .is_none_or(|duration| duration < 1.0)
        {
            assert!(
                Instant::now() < deadline,
                "the test source did not report a duration"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
        player.pause().expect("pause before seeking");

        let mut view = PlayerView::new(
            Arc::clone(&player),
            Theme::for_mode(crate::theme::Mode::Dark),
            DanmakuStyle::default(),
        );
        view.state.position = 1.0;
        view.state.duration = Some(6.0);
        view.seek_relative(2.0);
        assert!((view.state.position - 3.0).abs() < f64::EPSILON);

        // `seek` is a synchronous command-thread round trip, so the position
        // right here already includes every seek this call issued. A second
        // relative seek would put it at 5 s, which is the double jump the arrow
        // keys used to make.
        let position = player
            .position()
            .expect("position read")
            .expect("the file is loaded");
        assert!(
            (position - 3.0).abs() < 0.1,
            "one 2 s step from 1 s must land at 3 s, not {position}"
        );
    }

    #[test]
    fn advanced_seek_steps_are_applied_to_both_directions() {
        let mut view = PlayerView::failed(
            "x",
            Theme::for_mode(crate::theme::Mode::Dark),
            DanmakuStyle::default(),
        );
        view.set_seek_steps(7, 13);
        assert_eq!(view.seek_steps(), (7, 13));
        view.set_seek_steps(0, -2);
        assert_eq!(view.seek_steps(), (1, 1));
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
