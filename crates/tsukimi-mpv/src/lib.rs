//! libmpv integration for the GPUI frontend.
//!
//! GPUI on Linux exposes no GPU texture import (`NativeView` and `Surface` are
//! macOS-only) and `ImageSource::Render` accepts only CPU BGRA bytes. So video
//! is rendered through `MPV_RENDER_API_TYPE_SW` into an owned image for GPUI
//! or a shared [`VideoFrame`] for synchronous readers.
//!
//! # Why the raw FFI is used for rendering
//!
//! `libmpv2` 7.0.1's safe render layer is OpenGL-only: `RenderParamApiType` has
//! a single `OpenGl` variant, and `RenderContext::render` hardcodes
//! `MPV_RENDER_PARAM_FBO`/`FLIP_Y`. There is no way to reach
//! `MPV_RENDER_API_TYPE_SW` or the `MPV_RENDER_PARAM_SW_*` fields through it, so
//! [`render::MpvRenderer`] talks to `libmpv2-sys` directly. The safe API also has
//! no binding for `mpv_request_log_messages`, which is how the event thread sets
//! the forwarded log level, so that one call is raw as well. Everything else
//! (properties, commands, events) goes through the safe `libmpv2` API.
//!
//! # Threading model
//!
//! `libmpv2::Mpv` is `Send + Sync`, but libmpv's client API requires that a
//! single `mpv_handle` is only used by one thread at a time, and the render API
//! requires that all `mpv_render_*` calls for one context come from one thread.
//! We therefore split the player across exactly two threads, each owning its own
//! `mpv_handle`, and [`player::MpvPlayer`] on the outside holds only channels:
//!
//! ```text
//!   UI thread                     command thread              event thread
//!   ─────────                     ──────────────              ────────────
//!   MpvPlayer ──flume request──▶  Mpv  (handle A)             Mpv (handle B)
//!      ▲                          SwRenderer  (*)             mpv.wait_event()
//!      │                              │                          │
//!      │                          FrameSink                  flume event ch
//!      │                              │                          │
//!      └────────── flume PlayerEvent ◀┼──────────────────────────┘
//!                                     ▼
//!                              image::Frame or shared VideoFrame ──▶ UI
//! ```
//!
//! * The **command thread** owns handle A and the `SwRenderer`. Every property
//!   read/write, every command, and every `mpv_render_context_render` call
//!   happens here, so the render context is never touched concurrently.
//! * The **event thread** owns handle B (a `mpv_create_client` child handle) and
//!   only blocks in `mpv.wait_event`. Because it is a distinct handle it has its
//!   own event queue and never races with handle A.
//! * `MpvPlayer` never touches an `mpv_handle`; it is `Send + Sync` by
//!   construction. There is deliberately **no** `unsafe impl Send` anywhere in
//!   this crate.
//!
//! The command thread is also the render thread. Transport is `flume` in both
//! directions, and replies use `flume::bounded(1)` so a caller that gives up
//! (timeout, dropped receiver) can never block the command thread.
//!
//! # Video frames
//!
//! The background pump calls [`MpvPlayer::pump_image`] to move a tightly packed
//! BGRA image directly to GPUI. [`MpvPlayer::pump_video_frame`] and
//! [`MpvPlayer::pump_frame`] instead publish a shared frame, rotating between
//! two aligned buffers. All paths consume the same update notification and
//! avoid allocations and property reads when no frame is due.
//!
//! # End of file and properties
//!
//! The player is configured with `keep-open=yes`, so a file does not end: the core
//! pauses on the last frame and stays there until told what to do next. The end is
//! therefore reported by the observed `eof-reached` property, forwarded as
//! [`player::PropertyChange::EofReached`] on every change, rather than by
//! `EndFile` or by a periodic probe. That is what lets the UI apply the end action
//! once even when the player has already auto-paused or the mini player is what is
//! mounted. `demuxer-cache-time` is observed the same way for the buffered bar, and
//! `None` (an unavailable property) means "cache unknown", not "stale".
//!
//! Note that `MPV_RENDER_PARAM_ADVANCE_FRAMES` does **not** exist in this
//! rendering API (checked against `libmpv2-sys` 4.0.1, which binds libmpv client
//! API 2.2); the renderer is tick-driven only.

pub mod player;
pub mod render;

pub use player::*;
pub use render::{
    DEFAULT_PIXEL_FORMAT,
    FrameBytes,
    MpvRenderer,
    supports_pixel_format,
};
