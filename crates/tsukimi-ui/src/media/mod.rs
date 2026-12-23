//! Video and audio playback UI: the player, its overlay, and now-playing.
//!
//! # Composition
//!
//! * [`video_surface`] — BGRA frame to `RenderImage`, letterboxed painting, scale
//!   modes.
//! * [`transport`] — the flat [`PlayerState`] the views render from, folded from
//!   `tsukimi-mpv`'s typed event stream, plus [`snapshot_from`] for a first paint.
//! * [`danmaku`] — the lane/collision/timing algorithm from `danmakw`, without GTK.
//! * [`danmaku_overlay`] — drawing that algorithm with GPUI text shaping.
//! * [`player`] — the control surface over the video.
//! * [`danmaku_search`] — matching a comment set to the current episode.
//! * [`options`] — `VideoSettings`/`SubtitleSettings` to mpv options and properties.
//! * [`service`] — the process-wide playback service that answers the library's
//!   `PlayRequest` handoff and owns the mpv cores.
//! * [`now_playing`] — audio-only playback.
//! * [`danmaku_search`] — matching a comment set to the current episode.
//!
//! # Where the video comes from
//!
//! GPUI on Linux has no GPU texture import, so `tsukimi-mpv` software-renders into
//! CPU BGRA and publishes it through a [`tsukimi_mpv::FrameSink`]. The player polls
//! that sink on its tick rather than being pushed a frame, which is why a paused
//! or stalled player costs no CPU.

pub mod danmaku;
pub mod danmaku_overlay;
pub mod danmaku_search;
pub mod mini_player;
pub mod now_playing;
pub mod options;
pub mod player;
pub mod service;
pub mod transport;
pub mod video_surface;

pub use danmaku::{
    Danmaku,
    DanmakuColor,
    DanmakuEngine,
    DanmakuMode,
    DanmakuStyle,
    Intensity,
};
pub use danmaku_overlay::DanmakuOverlay;
pub use danmaku_search::{
    DanmakuSearch,
    DanmakuStatus,
    MatchCandidate,
};
pub use mini_player::MiniPlayer;
pub use now_playing::NowPlaying;
pub use options::{
    PlayerOptions,
    Setting,
    danmaku_style,
};
pub use player::PlayerView;
pub use service::{
    PlaybackService,
    PlaybackTransport,
    PlayerChrome,
    PlayerViews,
    attach_root,
};
pub use transport::{
    PlayerState,
    Track,
    TrackKind,
    TrackSelection,
    fold_events,
    snapshot_from,
};
pub use video_surface::{
    ScaleMode,
    frame_to_render_image,
    video_element,
};
