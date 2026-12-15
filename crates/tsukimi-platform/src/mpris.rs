//! MPRIS desktop integration.
//!
//! `mpris-server` speaks zbus and pulls in no desktop toolkit, so it survives
//! the migration unchanged (contract constraint 5). This module is the *only*
//! place that knows about D-Bus; the UI implements [`MprisHost`] and gets
//! everything else for free.
//!
//! # Architecture
//!
//! ```text
//!   UI thread                     MPRIS thread ("tsukimi-mpris")
//!   ─────────                     ─────────────────────────
//!   MprisHandle ──Request──────▶  mailbox.recv().await
//!       │                              │
//!       │                              ├─▶ server.properties_changed(..)
//!       └── host.snapshot() ◀── D-Bus ▶─┴─▶ server.emit(Signal::Seeked)
//!           host.command(..)   method calls       │
//!                                       host.raise()/quit()
//! ```
//!
//! One dedicated thread owns the zbus connection for the lifetime of the
//! process. The connection is built inside `zbus::block_on`, which also drives
//! it; nothing else may poll that connection, because a zbus connection is tied
//! to the runtime that built it.
//!
//! # Coverage
//!
//! | Interface | Members |
//! |---|---|
//! | `org.mpris.MediaPlayer2` | `PlaybackStatus` etc. live on the Player interface; here: `CanQuit`, `CanRaise`, `CanSetFullscreen`, `Fullscreen`, `HasTrackList`, `Identity`, `DesktopEntry`, `SupportedUriSchemes`, `SupportedMimeTypes`; methods `Raise`, `Quit`, `SetFullscreen`; |
//! | `org.mpris.MediaPlayer2.Player` | properties `PlaybackStatus`, `LoopStatus`, `Rate`, `Shuffle`, `Metadata`, `Volume`, `Position`, `MinimumRate`, `MaximumRate`, `CanGoNext`, `CanGoPrevious`, `CanPlay`, `CanPause`, `CanSeek`, `CanControl`; methods `Next`, `Previous`, `Pause`, `PlayPause`, `Stop`, `Play`, `Seek`, `SetPosition`, `OpenUri`; signals `Seeked` |
//! | DBus standard | `PropertiesChanged` (via `properties_changed`), `Properties.Get/GetAll/Set` |
//!
//! `Position` is deliberately **not** emitted in `PropertiesChanged`: the MPRIS
//! spec forbids it (`Property` has no `Position` variant either). Positional
//! changes must be announced with the `Seeked` signal, which
//! [`MprisHandle::seeked`] does.

use std::{
    collections::VecDeque,
    sync::{
        Arc,
        Mutex,
        OnceLock,
        atomic::{
            AtomicBool,
            Ordering,
        },
        mpsc,
    },
    task::{
        Poll,
        Waker,
    },
    thread,
    time::Duration,
};

use mpris_server::{
    Metadata,
    PlayerInterface,
    Property,
    RootInterface,
    Server,
    Signal,
    TrackId,
    zbus::{
        self,
        fdo,
    },
};
use tracing::{
    debug,
    info,
    warn,
};

use crate::desktop::{
    CLIENT_ID,
    DESKTOP_ENTRY,
    MPRIS_BUS_NAME,
    MPRIS_BUS_SUFFIX,
    SUPPORTED_MIME_TYPES,
    SUPPORTED_URI_SCHEMES,
};

// `PlaybackSnapshot`, `Command` and `MprisHost` are this module's public API, so
// an implementor in another crate has to be able to name the value types those
// types carry. Re-exporting them keeps the dependency graph
// `ui -> platform -> mpris-server` instead of forcing every implementor to
// depend on `mpris-server` directly.
pub use mpris_server::{
    LoopStatus,
    PlaybackStatus,
    Time,
    Volume,
};

/// Object-path prefix for `mpris:trackid`.
///
/// The spec allows any valid object path not starting with `/org/mpris`, and
/// requires that the value be stable for a given track.
const TRACK_PATH_PREFIX: &str = "/moe/tsuna/tsukimi/track/";

/// How long [`start`] waits for the service thread to report registration.
const START_TIMEOUT: Duration = Duration::from_secs(5);

/// A snapshot of playback state, read by the MPRIS thread.
///
/// The MPRIS thread calls [`MprisHost::snapshot`] on *every* property read,
/// including each member of a `Properties.GetAll` — expect a burst, and keep the
/// read cheap (a `RwLock` over plain data, or atomics; never a network call).
///
/// All times are microseconds, matching `mpris-server`'s `Time`.
#[derive(Debug, Clone, PartialEq)]
pub struct PlaybackSnapshot {
    pub playback_status: PlaybackStatus,
    pub loop_status: LoopStatus,
    pub shuffle: bool,
    /// Playback multiplier: 1.0 is normal speed.
    pub rate: PlaybackRate,
    pub minimum_rate: PlaybackRate,
    pub maximum_rate: PlaybackRate,
    pub volume: Volume,

    pub title: String,
    pub artist: Vec<String>,
    pub album_artist: Vec<String>,
    pub album: Option<String>,
    /// `file://` or `http(s)://` URL of cover art, if the UI already resolved one.
    pub art_url: Option<String>,
    /// Track length; `None` while nothing is loaded or the length is unknown.
    pub length: Option<Time>,
    /// Stable identity of the current track, e.g. a Jellyfin item id.
    ///
    /// Sanitised into a D-Bus object path by [`track_id`]. `None` publishes
    /// [`TrackId::NO_TRACK`].
    pub track_id: Option<String>,

    pub position: Time,
    pub can_go_next: bool,
    pub can_go_previous: bool,
    pub can_play: bool,
    pub can_pause: bool,
    pub can_seek: bool,
}

/// Alias kept for symmetry with `mpris_server::PlaybackRate`.
pub type PlaybackRate = f64;

impl Default for PlaybackSnapshot {
    /// A stopped player with nothing loaded.
    ///
    /// Hand-written because `#[derive(Default)]` would give `rate: 0.0` and a
    /// zero playback rate makes MPRIS clients freeze their position estimates.
    fn default() -> Self {
        Self {
            playback_status: PlaybackStatus::Stopped,
            loop_status: LoopStatus::None,
            shuffle: false,
            rate: 1.0,
            minimum_rate: 1.0,
            maximum_rate: 1.0,
            volume: 1.0,
            title: String::new(),
            artist: Vec::new(),
            album_artist: Vec::new(),
            album: None,
            art_url: None,
            length: None,
            track_id: None,
            position: Time::ZERO,
            can_go_next: false,
            can_go_previous: false,
            can_play: false,
            can_pause: false,
            can_seek: false,
        }
    }
}

impl PlaybackSnapshot {
    /// True when nothing is loaded, so `Metadata` should be empty.
    pub fn is_empty(&self) -> bool {
        self.track_id.is_none() && self.title.is_empty()
    }

    /// The `Metadata` this snapshot publishes.
    pub fn metadata(&self) -> Metadata {
        let mut builder = Metadata::builder().trackid(track_id(self.track_id.as_deref()));

        if self.is_empty() {
            return builder.build();
        }

        builder = builder.title(self.title.clone());

        if !self.artist.is_empty() {
            builder = builder.artist(self.artist.clone());
        }
        if !self.album_artist.is_empty() {
            builder = builder.album_artist(self.album_artist.clone());
        }
        if let Some(album) = self.album.as_deref().filter(|a| !a.is_empty()) {
            builder = builder.album(album.to_owned());
        }
        if let Some(url) = self.art_url.as_deref().filter(|u| !u.is_empty()) {
            builder = builder.art_url(url.to_owned());
        }
        if let Some(length) = self.length {
            builder = builder.length(length);
        }

        builder.build()
    }
}

/// Maps a track identity onto a stable, spec-valid object path.
///
/// D-Bus object-path elements may only contain `[A-Za-z0-9_]`; Jellyfin ids are
/// hex GUIDs with dashes, so invalid bytes become `_`. The mapping is
/// deterministic, which is what clients need in order to correlate a
/// `SetPosition` back to the track they think is playing.
pub fn track_id(raw: Option<&str>) -> TrackId {
    let Some(raw) = raw.map(str::trim).filter(|raw| !raw.is_empty()) else {
        return TrackId::NO_TRACK;
    };

    let mut path = String::with_capacity(TRACK_PATH_PREFIX.len() + raw.len());
    path.push_str(TRACK_PATH_PREFIX);
    for byte in raw.bytes() {
        if byte.is_ascii_alphanumeric() || byte == b'_' {
            path.push(char::from(byte));
        } else {
            path.push('_');
        }
    }

    // `path` is now ASCII with a leading `/`, so it is a valid object path; the
    // fallback keeps this total if that ever stops being true.
    TrackId::try_from(path.as_str()).unwrap_or(TrackId::NO_TRACK)
}

/// A command the desktop asked for.
///
/// Delivered through [`MprisHost::command`]. Time-valued variants carry
/// microseconds, matching MPRIS; convert to your player's unit at the edge.
#[derive(Debug, Clone, PartialEq)]
pub enum Command {
    Play,
    Pause,
    PlayPause,
    Stop,
    Next,
    Previous,
    /// Relative seek; negative values seek backwards. May overshoot.
    SeekBy(Time),
    /// Absolute position within the current track.
    SetPosition(Time),
    SetLoopStatus(LoopStatus),
    SetRate(PlaybackRate),
    SetShuffle(bool),
    /// Volume in `0.0..=1.0` (MPRIS may legitimately send above 1.0).
    SetVolume(Volume),
    /// A URI from the desktop, already filtered against
    /// [`MprisConfig::supported_uri_schemes`].
    OpenUri(String),
}

/// The UI side of MPRIS.
///
/// # Threading contract — read this before implementing
///
/// Every method is called on the **MPRIS service thread**, not the UI thread:
/// zbus dispatches method calls inside the single-threaded runtime that owns the
/// connection. Nothing here may touch UI state directly.
///
/// - `Send + Sync + 'static`, because the service thread holds it behind an
///   `Arc`. Interior mutability must therefore be thread-safe (`Mutex`,
///   `RwLock`, atomics, channels).
/// - **Do not block.** A slow method delays every other D-Bus reply, including
///   `Properties.Get`, and MPRIS clients time out. Hand the work off (channel,
///   `async` task, wake the GPUI loop) and return immediately.
/// - **Do not call back into this module.** `command` must not invoke
///   [`MprisHandle::state_changed`] synchronously: the emission is queued to the
///   same thread that is currently running `command`, and a synchronous wait for
///   it would deadlock. Queue the state update instead.
/// - **`snapshot` runs often.** Once per property getter, so a `GetAll` is ~15
///   calls. Keep it to a lock over plain data; never do I/O.
/// - **`raise`/`quit` return acceptance, not completion.** The UI decides
///   asynchronously whether the window actually came forward; report `true` once
///   the request was queued so the D-Bus call returns promptly.
///
/// The trait is object-safe on purpose, so the service thread can hold
/// `Arc<dyn MprisHost>` and this crate needs no generic parameter from the UI.
pub trait MprisHost: Send + Sync + 'static {
    /// Current playback state. Must be cheap and side-effect free.
    fn snapshot(&self) -> PlaybackSnapshot;

    /// Act on a desktop request. Must return promptly; see the threading contract.
    fn command(&self, command: Command);

    /// Ask the UI to bring its window to the front.
    ///
    /// Returns whether the request was accepted. `false` makes the D-Bus call
    /// fail, which is what a headless or shutting-down client should report.
    fn raise(&self) -> bool;

    /// Ask the UI to exit.
    fn quit(&self) -> bool;

    /// Open a URI the desktop handed us. Returns whether it was accepted.
    ///
    /// Only called for schemes listed in the active [`MprisConfig`].
    fn open_uri(&self, uri: &str) -> bool;
}

/// Static identification published on `org.mpris.MediaPlayer2`.
#[derive(Debug, Clone, PartialEq)]
pub struct MprisConfig {
    pub identity: String,
    pub desktop_entry: String,
    pub supported_uri_schemes: Vec<String>,
    pub supported_mime_types: Vec<String>,
}

impl Default for MprisConfig {
    /// The values the packaging actually installs; see [`crate::desktop`].
    fn default() -> Self {
        Self {
            identity: CLIENT_ID.to_owned(),
            desktop_entry: DESKTOP_ENTRY.to_owned(),
            supported_uri_schemes: SUPPORTED_URI_SCHEMES
                .iter()
                .map(|s| (*s).to_owned())
                .collect(),
            supported_mime_types: SUPPORTED_MIME_TYPES
                .iter()
                .map(|s| (*s).to_owned())
                .collect(),
        }
    }
}

/// The `mpris-server` implementation handed to zbus.
///
/// Non-generic so the service thread, the handle and the exported object all
/// share one concrete type.
struct MprisPlayer {
    host: Arc<dyn MprisHost>,
    config: Arc<MprisConfig>,
}

impl MprisPlayer {
    fn snapshot(&self) -> PlaybackSnapshot {
        self.host.snapshot()
    }
}

impl RootInterface for MprisPlayer {
    async fn raise(&self) -> fdo::Result<()> {
        if self.host.raise() {
            Ok(())
        } else {
            Err(fdo::Error::Failed(
                "the window could not be raised".to_owned(),
            ))
        }
    }

    async fn quit(&self) -> fdo::Result<()> {
        if self.host.quit() {
            Ok(())
        } else {
            Err(fdo::Error::Failed(
                "the application refused to quit".to_owned(),
            ))
        }
    }

    async fn can_quit(&self) -> fdo::Result<bool> {
        Ok(true)
    }

    async fn can_raise(&self) -> fdo::Result<bool> {
        Ok(true)
    }

    /// We serve `org.mpris.MediaPlayer2.Player` only, not `.TrackList`.
    async fn has_track_list(&self) -> fdo::Result<bool> {
        Ok(false)
    }

    async fn identity(&self) -> fdo::Result<String> {
        Ok(self.config.identity.clone())
    }

    async fn desktop_entry(&self) -> fdo::Result<String> {
        Ok(self.config.desktop_entry.clone())
    }

    async fn supported_uri_schemes(&self) -> fdo::Result<Vec<String>> {
        Ok(self.config.supported_uri_schemes.clone())
    }

    async fn supported_mime_types(&self) -> fdo::Result<Vec<String>> {
        Ok(self.config.supported_mime_types.clone())
    }

    async fn can_set_fullscreen(&self) -> fdo::Result<bool> {
        Ok(false)
    }

    async fn fullscreen(&self) -> fdo::Result<bool> {
        Ok(false)
    }

    async fn set_fullscreen(&self, _fullscreen: bool) -> zbus::Result<()> {
        Err(zbus::Error::from(fdo::Error::NotSupported(
            "SetFullscreen is not supported".to_owned(),
        )))
    }
}

impl PlayerInterface for MprisPlayer {
    async fn next(&self) -> fdo::Result<()> {
        self.host.command(Command::Next);
        Ok(())
    }

    async fn previous(&self) -> fdo::Result<()> {
        self.host.command(Command::Previous);
        Ok(())
    }

    async fn pause(&self) -> fdo::Result<()> {
        self.host.command(Command::Pause);
        Ok(())
    }

    async fn play_pause(&self) -> fdo::Result<()> {
        self.host.command(Command::PlayPause);
        Ok(())
    }

    async fn stop(&self) -> fdo::Result<()> {
        self.host.command(Command::Stop);
        Ok(())
    }

    async fn play(&self) -> fdo::Result<()> {
        self.host.command(Command::Play);
        Ok(())
    }

    async fn seek(&self, offset: Time) -> fdo::Result<()> {
        if offset.is_zero() {
            return Ok(());
        }
        self.host.command(Command::SeekBy(offset));
        Ok(())
    }

    /// Absolute positioning. The spec requires ignoring a `track_id` that does
    /// not match the current track rather than repositioning the wrong media.
    async fn set_position(&self, requested: TrackId, position: Time) -> fdo::Result<()> {
        let current = track_id(self.snapshot().track_id.as_deref());
        if current != requested {
            debug!(
                requested = %requested,
                current = %current,
                "ignoring SetPosition for a track that is no longer current"
            );
            return Ok(());
        }
        self.host.command(Command::SetPosition(position));
        Ok(())
    }

    async fn open_uri(&self, uri: String) -> fdo::Result<()> {
        let supported = crate::open_uri::has_scheme(&uri)
            && self
                .config
                .supported_uri_schemes
                .iter()
                .any(|scheme| uri.get(..scheme.len() + 1) == Some(&format!("{scheme}:")));

        if !supported {
            return Err(fdo::Error::NotSupported(format!(
                "OpenUri is not supported for `{uri}`"
            )));
        }

        if self.host.open_uri(&uri) {
            Ok(())
        } else {
            Err(fdo::Error::Failed(format!("could not open `{uri}`")))
        }
    }

    async fn playback_status(&self) -> fdo::Result<PlaybackStatus> {
        Ok(self.snapshot().playback_status)
    }

    async fn loop_status(&self) -> fdo::Result<LoopStatus> {
        Ok(self.snapshot().loop_status)
    }

    async fn set_loop_status(&self, status: LoopStatus) -> zbus::Result<()> {
        self.host.command(Command::SetLoopStatus(status));
        Ok(())
    }

    async fn rate(&self) -> fdo::Result<PlaybackRate> {
        Ok(self.snapshot().rate)
    }

    async fn set_rate(&self, rate: PlaybackRate) -> zbus::Result<()> {
        if !rate.is_finite() || rate <= 0.0 {
            return Err(zbus::Error::from(fdo::Error::InvalidArgs(
                "rate must be a positive number".to_owned(),
            )));
        }
        self.host.command(Command::SetRate(rate));
        Ok(())
    }

    async fn minimum_rate(&self) -> fdo::Result<PlaybackRate> {
        Ok(self.snapshot().minimum_rate)
    }

    async fn maximum_rate(&self) -> fdo::Result<PlaybackRate> {
        Ok(self.snapshot().maximum_rate)
    }

    async fn shuffle(&self) -> fdo::Result<bool> {
        Ok(self.snapshot().shuffle)
    }

    async fn set_shuffle(&self, shuffle: bool) -> zbus::Result<()> {
        self.host.command(Command::SetShuffle(shuffle));
        Ok(())
    }

    async fn metadata(&self) -> fdo::Result<Metadata> {
        Ok(self.snapshot().metadata())
    }

    async fn volume(&self) -> fdo::Result<Volume> {
        Ok(self.snapshot().volume.clamp(0.0, 1.0))
    }

    async fn set_volume(&self, volume: Volume) -> zbus::Result<()> {
        if !volume.is_finite() {
            return Err(zbus::Error::from(fdo::Error::InvalidArgs(
                "volume must be a finite number".to_owned(),
            )));
        }
        self.host.command(Command::SetVolume(volume));
        Ok(())
    }

    async fn position(&self) -> fdo::Result<Time> {
        Ok(self.snapshot().position)
    }

    async fn can_go_next(&self) -> fdo::Result<bool> {
        Ok(self.snapshot().can_go_next)
    }

    async fn can_go_previous(&self) -> fdo::Result<bool> {
        Ok(self.snapshot().can_go_previous)
    }

    async fn can_play(&self) -> fdo::Result<bool> {
        Ok(self.snapshot().can_play)
    }

    async fn can_pause(&self) -> fdo::Result<bool> {
        Ok(self.snapshot().can_pause)
    }

    async fn can_seek(&self) -> fdo::Result<bool> {
        Ok(self.snapshot().can_seek)
    }

    async fn can_control(&self) -> fdo::Result<bool> {
        Ok(true)
    }
}

/// Zero-dependency async queue.
///
/// `tokio`'s channel needs the `sync` feature, which this crate cannot turn on
/// without editing `Cargo.toml`, and `async-channel` is only available
/// transitively. This is what the service thread awaits between property
/// emissions; it needs nothing but `Waker`.
struct Mailbox<T> {
    state: Mutex<MailboxState<T>>,
}

struct MailboxState<T> {
    queue: VecDeque<T>,
    waker: Option<Waker>,
    closed: bool,
}

impl<T> Mailbox<T> {
    fn new() -> Self {
        Self {
            state: Mutex::new(MailboxState {
                queue: VecDeque::new(),
                waker: None,
                closed: false,
            }),
        }
    }

    /// Never blocks and never fails; queueing is best-effort by design.
    fn send(&self, item: T) {
        // A poisoned lock means the service thread panicked while sending, in
        // which case the item is dropped and the caller's next request is also
        // dropped. Recovering the guard keeps the UI from panicking too.
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.closed {
            return;
        }
        state.queue.push_back(item);
        if let Some(waker) = state.waker.take() {
            waker.wake();
        }
    }

    fn close(&self) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.closed = true;
        if let Some(waker) = state.waker.take() {
            waker.wake();
        }
    }

    /// Resolves once an item is queued, or `None` after [`Mailbox::close`].
    async fn recv(&self) -> Option<T> {
        std::future::poll_fn(|cx| {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(item) = state.queue.pop_front() {
                return Poll::Ready(Some(item));
            }
            if state.closed {
                return Poll::Ready(None);
            }
            // Overwrite rather than accumulate: only the most recent waker can
            // be useful, since only one consumer awaits this mailbox.
            match &state.waker {
                Some(existing) if existing.will_wake(cx.waker()) => {}
                _ => state.waker = Some(cx.waker().clone()),
            }
            Poll::Pending
        })
        .await
    }
}

/// Work for the service thread.
enum Request {
    Changed(Vec<Property>),
    Seeked(Time),
    Shutdown,
}

/// Reported by [`start`].
#[derive(Debug)]
pub enum MprisStart {
    /// The service thread owns the bus name and is serving.
    Running(MprisHandle),
    /// Another process already owns `org.mpris.MediaPlayer2.tsukimi`.
    ///
    /// Not an error: a second instance of the app simply does not export MPRIS.
    NameTaken,
    /// Registration failed for another reason (no session bus, sandbox denial).
    Failed(String),
}

impl MprisStart {
    pub fn handle(&self) -> Option<&MprisHandle> {
        match self {
            Self::Running(handle) => Some(handle),
            _ => None,
        }
    }

    pub fn into_handle(self) -> Option<MprisHandle> {
        match self {
            Self::Running(handle) => Some(handle),
            _ => None,
        }
    }

    pub fn is_running(&self) -> bool {
        matches!(self, Self::Running(_))
    }
}

/// UI-thread handle to the running MPRIS service.
///
/// Every method returns immediately; the actual D-Bus work happens on the
/// service thread. The handle is `Send + Sync` and cheap to clone-share behind
/// an `Arc`.
#[derive(Clone)]
pub struct MprisHandle {
    mailbox: Arc<Mailbox<Request>>,
    /// Last state published, for diffing `PropertiesChanged`.
    last: Arc<Mutex<PlaybackSnapshot>>,
    host: Arc<dyn MprisHost>,
    /// Set once the service thread has exited, so callers can skip work.
    stopped: Arc<AtomicBool>,
}

impl std::fmt::Debug for MprisHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MprisHandle")
            .field("running", &self.is_running())
            .finish_non_exhaustive()
    }
}

impl MprisHandle {
    /// Publishes every property that differs from the previously published state.
    ///
    /// Call this whenever playback state may have changed — after a play/pause,
    /// a track change, a volume change, a queue change. It reads
    /// [`MprisHost::snapshot`] and emits a single minimal `PropertiesChanged`,
    /// so it is safe (and cheap) to call more often than strictly necessary.
    ///
    /// `Position` is never included; use [`Self::seeked`] for that.
    pub fn state_changed(&self) {
        if self.stopped.load(Ordering::Relaxed) {
            return;
        }

        let current = self.host.snapshot();
        let properties = {
            let mut last = self.last.lock().unwrap_or_else(|e| e.into_inner());
            let changed = diff(&last, &current);
            if changed.is_empty() {
                return;
            }
            *last = current;
            changed
        };

        self.mailbox.send(Request::Changed(properties));
    }

    /// Emits the `Seeked` signal after a discontinuity in playback position.
    ///
    /// Send after a user seek, a stream restart, or any jump that is not
    /// explained by `Rate`. Do *not* send it on every position tick: clients
    /// extrapolate between `Seeked` signals using `Rate`.
    pub fn seeked(&self, position: Time) {
        if self.stopped.load(Ordering::Relaxed) {
            return;
        }
        // Keep the cached position in step with what clients now believe, so a
        // later all-fields diff does not report a stale position.
        {
            let mut last = self.last.lock().unwrap_or_else(|e| e.into_inner());
            last.position = position;
        }
        self.mailbox.send(Request::Seeked(position));
    }

    /// True while the service thread is alive.
    pub fn is_running(&self) -> bool {
        !self.stopped.load(Ordering::Relaxed)
    }

    /// Stops serving. Idempotent; the thread drops its connection and exits.
    pub fn shutdown(&self) {
        self.mailbox.send(Request::Shutdown);
        self.mailbox.close();
    }
}

impl Drop for MprisHandle {
    fn drop(&mut self) {
        // Only the last handle shuts the service down.
        if Arc::strong_count(&self.mailbox) == 1 {
            self.mailbox.send(Request::Shutdown);
            self.mailbox.close();
        }
    }
}

/// Differences between two snapshots, as `Property` values to publish.
fn diff(previous: &PlaybackSnapshot, current: &PlaybackSnapshot) -> Vec<Property> {
    let mut changed = Vec::new();

    if previous.playback_status != current.playback_status {
        changed.push(Property::PlaybackStatus(current.playback_status));
    }
    if previous.loop_status != current.loop_status {
        changed.push(Property::LoopStatus(current.loop_status));
    }
    if previous.rate != current.rate {
        changed.push(Property::Rate(current.rate));
    }
    if previous.shuffle != current.shuffle {
        changed.push(Property::Shuffle(current.shuffle));
    }
    if previous.minimum_rate != current.minimum_rate {
        changed.push(Property::MinimumRate(current.minimum_rate));
    }
    if previous.maximum_rate != current.maximum_rate {
        changed.push(Property::MaximumRate(current.maximum_rate));
    }
    if previous.can_go_next != current.can_go_next {
        changed.push(Property::CanGoNext(current.can_go_next));
    }
    if previous.can_go_previous != current.can_go_previous {
        changed.push(Property::CanGoPrevious(current.can_go_previous));
    }
    if previous.can_play != current.can_play {
        changed.push(Property::CanPlay(current.can_play));
    }
    if previous.can_pause != current.can_pause {
        changed.push(Property::CanPause(current.can_pause));
    }
    if previous.can_seek != current.can_seek {
        changed.push(Property::CanSeek(current.can_seek));
    }
    if previous.volume != current.volume {
        changed.push(Property::Volume(current.volume.clamp(0.0, 1.0)));
    }

    // Metadata is one D-Bus property carrying many fields, so any field change
    // means re-publishing the whole struct.
    let metadata_changed = previous.title != current.title
        || previous.artist != current.artist
        || previous.album_artist != current.album_artist
        || previous.album != current.album
        || previous.art_url != current.art_url
        || previous.length != current.length
        || previous.track_id != current.track_id;
    if metadata_changed {
        changed.push(Property::Metadata(current.metadata()));
    }

    changed
}

/// Registers the MPRIS service and starts serving it.
///
/// Blocking for at most [`START_TIMEOUT`] while the session bus acknowledges the
/// name. Call once, after the UI exists; store the [`MprisHandle`].
///
/// Never panics: an absent session bus, a sandbox without D-Bus access, or a
/// second instance all degrade to a log line plus a non-running [`MprisStart`].
pub fn start(host: Arc<dyn MprisHost>, config: MprisConfig) -> MprisStart {
    let config = Arc::new(config);
    let initial = host.snapshot();

    let mailbox = Arc::new(Mailbox::new());
    let last = Arc::new(Mutex::new(initial));
    let stopped = Arc::new(AtomicBool::new(false));

    let (status_tx, status_rx) = mpsc::channel::<Result<(), StartupError>>();

    let thread_mailbox = Arc::clone(&mailbox);
    let thread_stopped = Arc::clone(&stopped);
    let thread_host = Arc::clone(&host);

    let spawned = thread::Builder::new()
        .name("tsukimi-mpris".to_owned())
        .spawn(move || {
            run_service(
                thread_host,
                config,
                thread_mailbox,
                thread_stopped,
                status_tx,
            );
        });

    if let Err(err) = spawned {
        return MprisStart::Failed(format!("could not spawn the MPRIS thread: {err}"));
    }

    // The thread reports exactly once, before it starts serving. A timeout here
    // means a hung bus, not a hung UI thread: the caller carries on without MPRIS.
    match status_rx.recv_timeout(START_TIMEOUT) {
        Ok(Ok(())) => {}
        Ok(Err(StartupError::NameTaken)) => return MprisStart::NameTaken,
        Ok(Err(StartupError::Failed(reason))) => return MprisStart::Failed(reason),
        Err(_) => {
            return MprisStart::Failed(
                "the MPRIS service did not report readiness in time".to_owned(),
            );
        }
    }

    MprisStart::Running(MprisHandle {
        mailbox,
        last,
        host,
        stopped,
    })
}

/// Why the service could not come up.
enum StartupError {
    NameTaken,
    Failed(String),
}

/// Body of the service thread. Owns the zbus connection for the process lifetime.
fn run_service(
    host: Arc<dyn MprisHost>, config: Arc<MprisConfig>, mailbox: Arc<Mailbox<Request>>,
    stopped: Arc<AtomicBool>, status: mpsc::Sender<Result<(), StartupError>>,
) {
    // The async block consumes `mailbox`; keep a handle so the queue is closed
    // on every exit path, including registration failure.
    let mailbox_closer = Arc::clone(&mailbox);

    // `zbus::block_on` drives the zruntime scheduler and I/O reactor that every
    // connection built inside it runs on. All D-Bus work for this process
    // happens here; nothing else may poll this connection.
    let service_status = status.clone();

    let outcome = zbus::block_on(async move {
        // Probe for an existing owner *before* connecting with a name request.
        // zbus's default `RequestNameFlags` include `REPLACE_EXISTING`, which
        // would silently steal the name from an earlier instance of Tsukimi.
        // Probing first turns that into a clean "log and carry on".
        match bus_name_owned().await {
            Ok(true) => {
                warn!(
                    bus = MPRIS_BUS_NAME,
                    "another instance already owns the MPRIS name; MPRIS is disabled for this instance"
                );
                return Err(StartupError::NameTaken);
            }
            Ok(false) => {}
            Err(err) => {
                // No session bus at all. Reported as a failure to register,
                // which the caller logs without treating it as fatal.
                return Err(StartupError::Failed(format!(
                    "the session bus is not reachable: {err}"
                )));
            }
        }

        let player = MprisPlayer {
            host: Arc::clone(&host),
            config,
        };

        let server = match Server::new(MPRIS_BUS_SUFFIX, player).await {
            Ok(server) => server,
            // Lost a race with another instance between the probe and here.
            Err(zbus::Error::NameTaken) => {
                warn!(
                    bus = MPRIS_BUS_NAME,
                    "another instance claimed the MPRIS name first; MPRIS is disabled"
                );
                return Err(StartupError::NameTaken);
            }
            Err(err) => {
                return Err(StartupError::Failed(format!(
                    "could not register {MPRIS_BUS_NAME}: {err}"
                )));
            }
        };

        info!(bus = MPRIS_BUS_NAME, "MPRIS service registered");
        // Readiness is reported before serving so the caller can proceed.
        let _ = service_status.send(Ok(()));

        // Serve until asked to stop. Awaiting here yields to the scheduler, which
        // keeps the connection's message loop running between emissions.
        while let Some(request) = mailbox.recv().await {
            match request {
                Request::Changed(properties) => {
                    if let Err(err) = server.properties_changed(properties).await {
                        warn!(%err, "failed to emit MPRIS PropertiesChanged");
                    }
                }
                Request::Seeked(position) => {
                    if let Err(err) = server.emit(Signal::Seeked { position }).await {
                        warn!(%err, "failed to emit the MPRIS Seeked signal");
                    }
                }
                Request::Shutdown => break,
            }
        }

        // Release the name so a subsequent instance can take over immediately
        // instead of waiting for the connection to be torn down.
        if let Err(err) = server.release_bus_name().await {
            debug!(%err, "failed to release the MPRIS bus name");
        }

        Ok(())
    });

    // If registration failed, tell the waiting caller. Sending twice is harmless
    // because the first send is the only one the caller reads.
    if let Err(err) = outcome {
        let _ = status.send(Err(err));
    }

    stopped.store(true, Ordering::Relaxed);
    mailbox_closer.close();
    debug!("MPRIS service thread exited");
}

/// Whether something already owns the MPRIS name.
async fn bus_name_owned() -> Result<bool, zbus::Error> {
    let connection = zbus::Connection::session().await?;
    let proxy = fdo::DBusProxy::new(&connection).await?;
    let name = zbus::names::BusName::try_from(MPRIS_BUS_NAME)?;
    // The probe connection is dropped at the end of this scope; it owns no names
    // and only exists to ask the bus a question.
    proxy.name_has_owner(name).await.map_err(zbus::Error::from)
}

/// Identifies the active package version for diagnostics.
pub fn platform_summary() -> &'static str {
    static SUMMARY: OnceLock<String> = OnceLock::new();
    SUMMARY.get_or_init(|| format!("{CLIENT_ID} ({DESKTOP_ENTRY})"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn playing() -> PlaybackSnapshot {
        PlaybackSnapshot {
            playback_status: PlaybackStatus::Playing,
            title: "Song".to_owned(),
            artist: vec!["Artist".to_owned()],
            album: Some("Album".to_owned()),
            length: Some(Time::from_secs(180)),
            track_id: Some("7d2c1f7a-1234-4abc-9def-000000000001".to_owned()),
            can_play: true,
            can_pause: true,
            can_seek: true,
            can_go_next: true,
            ..PlaybackSnapshot::default()
        }
    }

    #[test]
    fn default_snapshot_is_stopped_and_playable_rate() {
        let snapshot = PlaybackSnapshot::default();
        assert_eq!(snapshot.playback_status, PlaybackStatus::Stopped);
        assert_eq!(snapshot.rate, 1.0, "a zero rate freezes client position");
        assert_eq!(snapshot.volume, 1.0);
        assert!(snapshot.is_empty());
    }

    #[test]
    fn track_id_is_stable_and_path_safe() {
        let a = track_id(Some("7d2c1f7a-1234-4abc"));
        let b = track_id(Some("7d2c1f7a-1234-4abc"));
        assert_eq!(a, b);
        assert_eq!(a.as_str(), "/moe/tsuna/tsukimi/track/7d2c1f7a_1234_4abc");
        // Invalid bytes never leak into the path.
        assert!(!a.as_str().contains('-'));
    }

    #[test]
    fn empty_or_absent_track_id_maps_to_no_track() {
        assert_eq!(track_id(None), TrackId::NO_TRACK);
        assert_eq!(track_id(Some("")), TrackId::NO_TRACK);
        assert_eq!(track_id(Some("   ")), TrackId::NO_TRACK);
    }

    #[test]
    fn metadata_carries_the_documented_fields() {
        let metadata = playing().metadata();
        assert_eq!(metadata.title(), Some("Song"));
        assert_eq!(metadata.artist(), Some(vec!["Artist".to_owned()]));
        assert_eq!(metadata.album(), Some("Album"));
        assert_eq!(metadata.length(), Some(Time::from_secs(180)));
        assert_eq!(
            metadata.trackid(),
            Some(track_id(Some("7d2c1f7a-1234-4abc-9def-000000000001")))
        );
    }

    #[test]
    fn empty_snapshot_publishes_no_track() {
        let metadata = PlaybackSnapshot::default().metadata();
        assert!(metadata.title().is_none());
        assert_eq!(
            metadata.trackid().unwrap_or(TrackId::NO_TRACK),
            TrackId::NO_TRACK
        );
    }

    #[test]
    fn art_url_is_published_when_present() {
        let snapshot = PlaybackSnapshot {
            art_url: Some("file:///tmp/cover.jpg".to_owned()),
            ..playing()
        };
        assert_eq!(
            snapshot.metadata().art_url(),
            Some("file:///tmp/cover.jpg".to_owned())
        );
    }

    #[test]
    fn diff_reports_only_what_changed() {
        let previous = playing();
        let current = PlaybackSnapshot {
            playback_status: PlaybackStatus::Paused,
            ..previous.clone()
        };
        assert_eq!(
            diff(&previous, &current),
            vec![Property::PlaybackStatus(PlaybackStatus::Paused)]
        );
        assert!(diff(&previous, &previous).is_empty());
    }

    #[test]
    fn metadata_change_publishes_the_whole_struct() {
        let previous = playing();
        let current = PlaybackSnapshot {
            title: "Other".to_owned(),
            ..previous.clone()
        };
        let changed = diff(&previous, &current);
        assert_eq!(changed.len(), 1);
        assert!(matches!(changed[0], Property::Metadata(_)));
    }

    #[test]
    fn position_changes_are_never_published_as_a_property() {
        let previous = playing();
        let current = PlaybackSnapshot {
            position: Time::from_secs(42),
            ..previous.clone()
        };
        // The spec forbids it; `Seeked` is the only channel for position.
        assert!(diff(&previous, &current).is_empty());
    }

    #[test]
    fn config_defaults_match_the_desktop_entry() {
        let config = MprisConfig::default();
        assert_eq!(config.desktop_entry, "moe.tsuna.tsukimi");
        assert_eq!(config.identity, "Tsukimi");
        assert_eq!(config.supported_uri_schemes, Vec::<String>::new());
    }

    #[test]
    fn mailbox_delivers_in_order_and_closes() {
        let mailbox: Mailbox<u32> = Mailbox::new();
        mailbox.send(1);
        mailbox.send(2);
        assert!(zbus::block_on(mailbox.recv()) == Some(1));
        assert!(zbus::block_on(mailbox.recv()) == Some(2));
        mailbox.close();
        assert!(zbus::block_on(mailbox.recv()).is_none());
    }
}
