//! libmpv integration for the GPUI frontend.
//!
//! GPUI on Linux exposes no GPU texture import (`NativeView` and `Surface` are
//! macOS-only) and `ImageSource::Render` accepts only CPU BGRA bytes. So video
//! is rendered through `MPV_RENDER_API_TYPE_SW` into a shared buffer, which is
//! then handed to the UI as an [`VideoFrame`].
//!
//! # Why the raw FFI is used for rendering
//!
//! `libmpv2` 7.0.1's safe render layer is OpenGL-only: `RenderParamApiType` has
//! a single `OpenGl` variant, and `RenderContext::render` hardcodes
//! `MPV_RENDER_PARAM_FBO`/`FLIP_Y`. There is no way to reach
//! `MPV_RENDER_API_TYPE_SW` or the `MPV_RENDER_PARAM_SW_*` fields through it, so
//! [`render::MpvRenderer`] talks to `libmpv2-sys` directly. Everything else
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
//!                              VideoFrame (Arc<[u8]>) ──▶ UI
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
//! Frames are pulled on demand by [`player::MpvPlayer::pump_frame`], which the UI
//! calls from its tick. Nothing queues: the newest frame replaces the previous
//! one in the [`player::FrameSink`], and a pump that finds no new frame renders
//! nothing, so a paused or stalled player costs no CPU. A future GPU path can
//! replace `SwRenderer` behind the same `FrameSink` contract without touching
//! call sites.
//!
//! Note that `MPV_RENDER_PARAM_ADVANCE_FRAMES` does **not** exist in this
//! rendering API (checked against `libmpv2-sys` 4.0.1, which binds libmpv client
//! API 2.2); the renderer is tick-driven only.

pub mod player;
pub mod render;

pub use player::*;
pub use render::{
    DEFAULT_PIXEL_FORMAT,
    MpvRenderer,
};
