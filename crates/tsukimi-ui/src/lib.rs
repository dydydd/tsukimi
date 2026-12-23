//! GPUI frontend.
//!
//! # Module map
//!
//! * [`app`] — process entry: CLI, logging, platform init, run loop.
//! * [`window`] — the root view, the three-region shell, window state
//!   persistence, and the shell's `Action` types and key bindings.
//! * [`theme`] — the colour-token set, installed as a GPUI global.
//! * [`http`] — the reqwest-backed `HttpClient` GPUI needs for remote images.
//! * [`library`] — the library shell, sidebar and screens.
//! * [`media`] — the player, its transport state and the danmaku overlay.
//! * [`mpris_host`] — the MPRIS bridge: publishes playback to the desktop and
//!   forwards its controls back to the player.
//! * [`perf`] — frame-rate counters, off unless `TSUKIMI_FRAME_STATS=1`.
//!
//! The feature modules are separate so each can be built and reviewed on its
//! own; the window owns only the slots they render into.

pub mod app;
pub mod http;
pub mod library;
pub mod media;
pub mod mpris_host;
pub mod perf;
pub mod theme;
pub mod window;

pub use app::run;
pub use theme::{
    Mode,
    Theme,
};
pub use window::{
    FocusSearch,
    NavigateBack,
    NextTrack,
    PlayPause,
    PreviousTrack,
    RootView,
    ToggleNav,
    TogglePlayer,
};
