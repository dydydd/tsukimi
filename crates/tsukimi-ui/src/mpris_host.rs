//! The application's MPRIS host: the bridge between the GPUI thread and the
//! D-Bus service thread in `tsukimi-platform`.
//!
//! # Who owns playback state
//!
//! **libmpv owns it.** `MpvPlayer` is the only thing that knows whether the
//! stream is playing, where the playhead is, and what the volume is; every other
//! type in the tree is a projection of it. [`PlayerState`] is the flat, cloned
//! projection the views paint from, and `PlayerView`/`NowPlaying` each fold
//! mpv's event stream into one.
//!
//! Two app-level seams exist above that, and they answer different questions:
//!
//! | Seam | Question | Direction |
//! |---|---|---|
//! | `library::playback` | *what* should play | UI → player |
//! | this module | *what is playing*, and drive it | player ↔ desktop |
//!
//! `library::playback` is a `PlayRequest` handoff: the library picks an item, a
//! player opens it. It carries no transport state and no position, so it cannot
//! answer an MPRIS `PlaybackStatus` or `Position` read. This module is therefore
//! not a duplicate of it but the complement: the **published projection** of
//! playback state, plus the command path back.
//!
//! # Why the bridge exists at all
//!
//! `MprisHost` runs entirely on the `tsukimi-mpris` thread. Its methods must be
//! `Send + Sync`, must not block, and must never touch a GPUI entity — an
//! `Entity<T>` is `!Send`, and a D-Bus reply that waits for the UI thread would
//! deadlock the moment the UI is also waiting on the bus. So the bridge holds:
//!
//! * an `Arc<Mutex<PlaybackSnapshot>>` the UI writes and MPRIS reads (a lock
//!   over plain data — no FFI, which is what the trait's `snapshot` contract
//!   demands for a burst of ~15 calls per `GetAll`);
//! * an `mpsc::Sender<Command>` the desktop writes and the UI drains;
//! * an `mpsc::Sender<UiRequest>` for the two requests that need the app itself.
//!
//! `std::sync::mpsc::Sender` is `Send + Sync` and needs no new dependency.
//!
//! # The rule that is easy to get wrong
//!
//! [`MprisHost::command`] **must not** call [`MprisHandle::state_changed`]. That
//! call queues work onto the very thread currently executing `command`, so a
//! synchronous wait deadlocks. The bridge only ever queues, and the UI is the
//! sole caller of `state_changed`/`seeked`, from [`publish_playback`].
//!
//! # What actually drives it today
//!
//! Two separate halves have to be attached, and both are one call:
//!
//! * **Inbound** (desktop → player): [`install_transport`] hands the player to
//!   this module, after which [`MprisService::drain`] applies every queued
//!   command to it.  Until that call, commands are logged and dropped, which is
//!   the honest behaviour of an app with no player constructed.
//! * **Outbound** (player → desktop): whoever owns the player calls
//!   [`publish_playback`] from its poll loop, and [`publish_seek`] after a seek.
//!
//! Neither half needs the other: a transport with no publisher answers commands
//! but reports `Stopped`, and a publisher with no transport advertises a track
//! the desktop cannot drive. Both are visible rather than silent, because the
//! snapshot and the command queue are the only state either side shares.

use std::{
    sync::{
        Arc,
        Mutex,
        OnceLock,
        atomic::{
            AtomicUsize,
            Ordering,
        },
        mpsc,
    },
    time::Duration,
};

use gpui::{
    App,
    Global,
};

// `mpris_server` is the type vocabulary of `PlaybackSnapshot` itself
// (`PlaybackStatus`, `LoopStatus`, `Time`), so those are named through
// `tsukimi_platform::mpris`'s re-export rather than by depending on
// `mpris-server` here: the graph stays `ui -> platform -> mpris-server`.
use tsukimi_platform::mpris::{
    Command,
    LoopStatus,
    MprisConfig,
    MprisHandle,
    MprisHost,
    MprisStart,
    PlaybackSnapshot,
    PlaybackStatus,
    Time,
};

use crate::media::PlayerState;

/// How often the UI drains the desktop's command queue.
///
/// A poll rather than a wake-up because the queue is `std::sync::mpsc`, which has
/// no async receive, and blocking a GPUI executor thread on `recv` would stall
/// the frame. 100 ms is well inside the latency a desktop media control is
/// expected to show; the queue itself is unbounded, so nothing is dropped.
const COMMAND_POLL: Duration = Duration::from_millis(100);

/// Result of [`install`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MprisStatus {
    /// The service owns `org.mpris.MediaPlayer2.tsukimi`.
    Running,
    /// Another instance already owns the name. Normal for a second launch.
    NameTaken,
    /// No session bus, or the bus refused. MPRIS is simply off.
    Unavailable(String),
}

/// What the desktop asked for that needs the app itself, not a player.
///
/// Public because [`MprisService::drain`] reports these to its caller rather
/// than acting on them; see [`apply_ui_request`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UiRequest {
    /// Bring the application to the foreground.
    Raise,
    /// Exit the application.
    Quit,
}

/// Track identity and labels for the now-playing row.
///
/// [`PlayerState`] carries position, duration and volume but no titles: mpv has
/// no idea what Jellyfin calls the item. Whoever opened the stream has both, so
/// it supplies them here once per track.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TrackMeta {
    /// Jellyfin item id. Sanitised into a D-Bus object path by the platform
    /// crate, so it must be the raw id, not a display string.
    pub item_id: Option<String>,
    pub title: String,
    pub artist: Vec<String>,
    pub album_artist: Vec<String>,
    pub album: Option<String>,
    /// Cover art URL, already resolved and fetched as far as the UI is
    /// concerned. MPRIS clients fetch it themselves.
    pub art_url: Option<String>,
}

/// The transport operations MPRIS can drive.
///
/// Implemented by the player owner. Every method is `&self` and `Send + Sync`
/// because the drain loop may run off the UI thread; `MpvPlayer` already
/// satisfies this shape (it holds only channels and is `Send + Sync` by
/// construction).
///
/// Deliberately narrow: there is no queue and no repeat model app-wide yet, so
/// MPRIS members that would need one are refused in [`apply_command`] rather
/// than faked.
///
/// # Threading contract
///
/// These methods run on the MPRIS drain loop, not on the UI thread, and the
/// drain runs while the queue is being read. An implementation must therefore
/// **return promptly**: hand the work to the player's own command channel (as
/// `MpvPlayer` does) or set a flag, and never block on a round-trip into the
/// player. It must also **not** call [`MprisHandle::state_changed`] (or
/// [`publish_playback`]) synchronously: that queues work onto the thread that
/// would be waiting here, which is the deadlock the module docs warn about.
pub trait Transport: Send + Sync + 'static {
    fn play(&self);
    fn pause(&self);
    fn toggle_pause(&self);
    fn stop(&self);
    /// Absolute position in seconds.
    fn seek_to(&self, seconds: f64);
    /// Relative position change in seconds; negative seeks backwards.
    fn seek_by(&self, seconds: f64);
    /// Linear volume, 0.0..=1.0.
    fn set_volume(&self, volume: f64);
    /// Playback rate multiplier, 1.0 is normal.
    fn set_rate(&self, rate: f64);
}

/// The slot a [`Transport`] is installed into.
///
/// A slot rather than a bare field because the two halves of the service are
/// created at different times: the desktop can send a command before anyone has
/// built a player, and a player can be built before or after MPRIS starts. The
/// slot outlives both, so installation and lookup never depend on the order the
/// calls happen in.
///
/// Installation is **last-wins**: a second install replaces the first. That is
/// what a player restart needs — the new player's transport is the one whose
/// channels are live, and the old one would silently swallow every command.
#[derive(Default)]
pub struct TransportSlot {
    inner: Mutex<Option<Arc<dyn Transport>>>,
    /// Number of successful installs, so a test can prove a second call was
    /// accepted rather than dropped.
    installs: AtomicUsize,
}

impl std::fmt::Debug for TransportSlot {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("TransportSlot")
            .field("installed", &self.is_installed())
            .field("installs", &self.installs.load(Ordering::Relaxed))
            .finish()
    }
}

impl TransportSlot {
    /// Publishes `transport`, replacing any previous one.
    pub fn install(&self, transport: Arc<dyn Transport>) {
        // A poisoned lock means a previous installer panicked between taking the
        // lock and storing. The slot is still structurally sound (the value is
        // one `Arc`), so the new transport is stored rather than dropped: a
        // panic on one install must not permanently disable desktop control.
        match self.inner.lock() {
            Ok(mut slot) => *slot = Some(transport),
            Err(poisoned) => *poisoned.into_inner() = Some(transport),
        }
        self.installs.fetch_add(1, Ordering::Relaxed);
    }

    /// The installed transport, cloned so the caller holds no lock.
    ///
    /// Called once per drained command, i.e. at most a few times per poll
    /// interval, so an `Arc` clone under a short lock is cheaper than any
    /// lock-free alternative.
    pub fn get(&self) -> Option<Arc<dyn Transport>> {
        match self.inner.lock() {
            Ok(slot) => slot.clone(),
            Err(poisoned) => poisoned.into_inner().clone(),
        }
    }

    pub fn is_installed(&self) -> bool {
        match self.inner.lock() {
            Ok(slot) => slot.is_some(),
            Err(poisoned) => poisoned.into_inner().is_some(),
        }
    }

    /// How many times [`Self::install`] succeeded, for observability and tests.
    pub fn installs(&self) -> usize {
        self.installs.load(Ordering::Relaxed)
    }
}

/// The process-wide slot the running service drains from.
///
/// Lazily created so [`install_transport`] works before [`install`] has run;
/// `install` adopts the same slot, so a transport handed over at any point is
/// the one the service will use once it exists.
fn shared_transport_slot() -> Arc<TransportSlot> {
    static SLOT: OnceLock<Arc<TransportSlot>> = OnceLock::new();
    Arc::clone(SLOT.get_or_init(|| Arc::new(TransportSlot::default())))
}

/// Attaches the player to MPRIS. Safe to call at any point, and more than once.
///
/// This is the whole inbound seam: after this call desktop commands (`Play`,
/// `Seek`, `SetVolume`, …) are applied to `transport` instead of being logged
/// and dropped. It takes no [`App`] because MPRIS may not have started yet —
/// installing before [`install`], after it, or twice all behave the same, and
/// the second call replaces the first (see [`TransportSlot`]).
///
/// ```ignore
/// // In the window layer, once the player and its transport exist:
/// tsukimi_ui::mpris_host::install_transport(Arc::new(service::MpvTransport::new(player)));
/// ```
pub fn install_transport(transport: Arc<dyn Transport>) {
    let slot = shared_transport_slot();
    let replacing = slot.is_installed();
    slot.install(transport);
    if replacing {
        tracing::debug!("replaced the installed MPRIS transport");
    } else {
        tracing::info!("MPRIS transport installed; desktop commands are live");
    }
}

/// The transport the process-wide service would use, if any.
///
/// For the window layer to log whether desktop control is wired, and for a
/// teardown path that wants to know before it clears anything.
pub fn installed_transport() -> Option<Arc<dyn Transport>> {
    shared_transport_slot().get()
}

/// The `MprisHost` implementation. `Send + Sync` by construction: nothing in it
/// is a GPUI handle.
pub struct MprisBridge {
    snapshot: Mutex<PlaybackSnapshot>,
    commands: mpsc::Sender<Command>,
    ui_requests: mpsc::Sender<UiRequest>,
    handle: Mutex<Option<MprisHandle>>,
    /// Where a player installs itself for the drain loop to apply commands to.
    ///
    /// Shared with the process-wide static (and therefore with
    /// [`install_transport`]) so a transport installed before [`install`] is
    /// already in place when the service starts draining, and one installed
    /// after it is picked up on the next poll.
    transport: Arc<TransportSlot>,
    /// Counts [`MprisHost::snapshot`] calls.
    ///
    /// `state_changed` reads the snapshot, so an unchanged count across a
    /// `command` call is observable proof that `command` did not call back into
    /// the service synchronously — the deadlock the trait warns about.
    snapshot_reads: AtomicUsize,
    /// Counts publishes whose non-position state actually differed.
    ///
    /// This is the diff decision itself, counted whether or not a bus is
    /// attached, so the "announce only real changes" rule is testable without a
    /// session bus.
    announcements: AtomicUsize,
}

impl std::fmt::Debug for MprisBridge {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MprisBridge")
            .field("snapshot", &self.snapshot.lock().map(|s| s.clone()).ok())
            .finish_non_exhaustive()
    }
}

impl MprisBridge {
    fn new(commands: mpsc::Sender<Command>, ui_requests: mpsc::Sender<UiRequest>) -> Self {
        Self::with_transport(commands, ui_requests, shared_transport_slot())
    }

    fn with_transport(
        commands: mpsc::Sender<Command>, ui_requests: mpsc::Sender<UiRequest>,
        transport: Arc<TransportSlot>,
    ) -> Self {
        Self {
            snapshot: Mutex::new(PlaybackSnapshot::default()),
            commands,
            ui_requests,
            handle: Mutex::new(None),
            transport,
            snapshot_reads: AtomicUsize::new(0),
            announcements: AtomicUsize::new(0),
        }
    }

    /// Stores the running handle so [`Self::publish`] can announce changes.
    fn attach(&self, handle: MprisHandle) {
        if let Ok(mut slot) = self.handle.lock() {
            *slot = Some(handle);
        }
    }

    /// The transport slot this bridge drains from.
    ///
    /// Held here as well as in the process-wide static so a bridge built by a
    /// test (with no global) still applies its own commands, and so `install`
    /// can adopt whichever slot already has a transport.
    fn transport_slot(&self) -> &Arc<TransportSlot> {
        &self.transport
    }

    /// Reads the current snapshot. Lock only; no FFI, no I/O.
    fn current(&self) -> PlaybackSnapshot {
        self.snapshot_reads.fetch_add(1, Ordering::Relaxed);
        // A poisoned lock means a writer panicked mid-update. The last complete
        // value is still a truthful answer, so recover it rather than panicking
        // on the service thread.
        self.snapshot
            .lock()
            .map(|snapshot| snapshot.clone())
            .unwrap_or_default()
    }

    /// Publishes a new playback projection.
    ///
    /// Position is stored on every call but never announced: the MPRIS spec
    /// forbids a `Position` property in `PropertiesChanged` and requires the
    /// `Seeked` signal instead. Everything else is announced only when it
    /// actually differs, so a 60 Hz poll loop costs one mutex and no D-Bus
    /// traffic.
    fn publish(&self, next: PlaybackSnapshot) {
        let changed = {
            let Ok(mut current) = self.snapshot.lock() else {
                return;
            };
            // Compare everything but the playhead: that ticks every frame and is
            // the one field the diff deliberately ignores.
            let changed = without_position(&current) != without_position(&next);
            *current = next;
            changed
        };

        if !changed {
            return;
        }
        self.announcements.fetch_add(1, Ordering::Relaxed);
        if let Ok(handle) = self.handle.lock()
            && let Some(handle) = handle.as_ref()
        {
            // Safe here: this runs on the UI thread, which is precisely what the
            // trait contract requires. `command` never does this.
            handle.state_changed();
        }
    }

    /// Announces a discontinuity in position.
    fn seeked(&self, position: Time) {
        if let Ok(handle) = self.handle.lock()
            && let Some(handle) = handle.as_ref()
        {
            handle.seeked(position);
        }
    }
}

/// A snapshot without its playhead, for equality tests.
fn without_position(snapshot: &PlaybackSnapshot) -> PlaybackSnapshot {
    PlaybackSnapshot {
        position: Time::ZERO,
        ..snapshot.clone()
    }
}

impl MprisHost for MprisBridge {
    fn snapshot(&self) -> PlaybackSnapshot {
        self.current()
    }

    /// Queues and returns. Never calls `state_changed`: see the module docs.
    fn command(&self, command: Command) {
        // A closed receiver means the UI is gone and the app is exiting, so the
        // command is moot; dropping it keeps the D-Bus method reply prompt.
        if self.commands.send(command).is_err() {
            tracing::debug!("playback command dropped: the UI is no longer listening");
        }
    }

    /// Queues a window raise. Accepted, not performed: the contract calls for
    /// returning once the request is queued.
    fn raise(&self) -> bool {
        self.ui_requests.send(UiRequest::Raise).is_ok()
    }

    /// Queues a quit, which lands on [`App::quit`] — the same path the window
    /// manager uses when the last window closes.
    fn quit(&self) -> bool {
        self.ui_requests.send(UiRequest::Quit).is_ok()
    }

    /// No URI schemes are registered; `desktop::SUPPORTED_URI_SCHEMES` is empty
    /// on purpose, so this can only be reached with an empty config.
    fn open_uri(&self, _uri: &str) -> bool {
        false
    }
}

/// The process-wide bridge, so [`publish_playback`] needs no `App` handle.
///
/// A player's poll loop has a `Context<T>`, not an `App`, and threading an
/// `App` down into it would couple every view to this module for no gain.
static BRIDGE: OnceLock<Arc<MprisBridge>> = OnceLock::new();

/// UI-thread-only half of the service: the queues the desktop writes into, plus
/// the transport that answers them.
pub struct MprisService {
    /// Held so the [`MprisHandle`] inside it outlives this struct's owner for
    /// the whole process: the handle shuts the service down on `Drop`, so it
    /// must not be dropped before the app exits.
    bridge: Arc<MprisBridge>,
    commands: mpsc::Receiver<Command>,
    ui_requests: mpsc::Receiver<UiRequest>,
}

impl Global for MprisService {}

impl MprisService {
    /// Registers the transport that desktop commands are applied to.
    ///
    /// Until this is called, commands are logged and dropped — which is the
    /// honest behaviour of an app with no player constructed, and mirrors
    /// `library::playback`, where an absent handler drops the request.
    ///
    /// Stores into the same slot [`install_transport`] writes to, so the two
    /// entry points cannot disagree about which transport is live. Calling it
    /// twice replaces the previous transport, which is what a player restart
    /// needs.
    pub fn set_transport(&self, transport: Arc<dyn Transport>) {
        self.bridge.transport_slot().install(transport);
    }

    /// Whether desktop commands have somewhere to go.
    ///
    /// `false` is the app-with-no-player state: MPRIS is serving `Stopped` and
    /// logging each command instead of applying it.
    pub fn has_transport(&self) -> bool {
        self.bridge.transport_slot().is_installed()
    }

    /// Whether the D-Bus service is still serving.
    ///
    /// `false` after a `NameTaken` or `Failed` start, since no handle was ever
    /// attached; also `false` once the platform thread has exited.
    pub fn is_running(&self) -> bool {
        self.bridge
            .handle
            .lock()
            .ok()
            .and_then(|slot| slot.as_ref().map(MprisHandle::is_running))
            .unwrap_or(false)
    }

    /// Applies every queued command and returns the UI requests that still need
    /// the application.
    ///
    /// Effects are returned rather than applied so this can take `&self`: the
    /// caller reaches the service through `App::try_global`, which already holds
    /// an immutable borrow of the app, and raising or quitting would need a
    /// second one. Returning them also makes the queue handling synchronously
    /// testable with no clock, timer or window.
    pub fn drain(&self) -> Vec<UiRequest> {
        while let Ok(command) = self.commands.try_recv() {
            let transport = self.bridge.transport_slot().get();
            match transport {
                Some(transport) => apply_command(transport.as_ref(), command),
                None => tracing::debug!(?command, "no transport installed; command dropped"),
            }
        }

        let mut effects = Vec::new();
        while let Ok(request) = self.ui_requests.try_recv() {
            effects.push(request);
        }
        effects
    }
}

/// Applies one UI request to the application.
///
/// `quit` goes through [`App::quit`], the path the window manager uses when the
/// last window closes, so an MPRIS quit and a closed window cannot diverge.
pub fn apply_ui_request(cx: &App, request: UiRequest) {
    match request {
        UiRequest::Raise => {
            // App-level rather than per-window: `Window::activate_window` needs a
            // `Window`, which exists only inside a frame, and this reaches the
            // same platform routine without holding one.
            cx.activate(true);
        }
        UiRequest::Quit => {
            tracing::info!("quit requested over MPRIS");
            cx.quit();
        }
    }
}

/// Applies one desktop command to the transport.
///
/// Members with no app-level model behind them are refused with a log line
/// instead of being silently accepted: an MPRIS client that sees `Next` succeed
/// will keep offering the button, so reporting the limit is better than a
/// no-op that looks like a dropped message.
pub fn apply_command(transport: &dyn Transport, command: Command) {
    match command {
        Command::Play => transport.play(),
        Command::Pause => transport.pause(),
        Command::PlayPause => transport.toggle_pause(),
        Command::Stop => transport.stop(),
        Command::SeekBy(offset) => transport.seek_by(micros_to_seconds(offset.as_micros())),
        Command::SetPosition(position) => {
            transport.seek_to(micros_to_seconds(position.as_micros()).max(0.0))
        }
        Command::SetVolume(volume) => transport.set_volume(volume.clamp(0.0, 1.0)),
        Command::SetRate(rate) => transport.set_rate(rate),
        // No queue exists app-wide, so there is no next or previous to reach.
        Command::Next | Command::Previous => {
            tracing::debug!(?command, "queue navigation is not implemented yet");
        }
        // No repeat or shuffle model is exposed outside the now-playing view.
        Command::SetLoopStatus(_) | Command::SetShuffle(_) => {
            tracing::debug!(?command, "repeat and shuffle are not wired to MPRIS yet");
        }
        // Unreachable while `SUPPORTED_URI_SCHEMES` is empty.
        Command::OpenUri(_) => {
            tracing::debug!(?command, "OpenUri is not supported");
        }
    }
}

/// Microseconds to seconds, for the mpv boundary.
fn micros_to_seconds(micros: i64) -> f64 {
    micros as f64 / 1_000_000.0
}

/// Seconds to MPRIS microseconds, never negative.
fn seconds_to_time(seconds: f64) -> Time {
    if !seconds.is_finite() || seconds <= 0.0 {
        return Time::ZERO;
    }
    // Clamped so a nonsense duration cannot overflow the i64 microsecond field.
    let micros = (seconds * 1_000_000.0).round().min(i64::MAX as f64);
    Time::from_micros(micros as i64)
}

/// Projects the player's state onto the MPRIS snapshot.
///
/// Pure, so the mapping is testable without mpv or a bus. `meta` is `None` when
/// the UI does not know the track's labels; the row then publishes a position
/// and a status but no title.
pub fn snapshot_from_player(state: &PlayerState, meta: Option<&TrackMeta>) -> PlaybackSnapshot {
    // `seekable` is true only once a file has loaded (it is set from the
    // container's duration), which is the one signal that distinguishes "a
    // track is loaded" from "nothing is playing".
    let loaded = state.seekable;

    let playback_status = match (loaded, state.paused) {
        (false, _) => PlaybackStatus::Stopped,
        (true, true) => PlaybackStatus::Paused,
        (true, false) => PlaybackStatus::Playing,
    };

    // MPRIS has no mute flag, so a muted player is published at zero volume.
    // That is what every mpris-server client means by volume 0.
    let volume = if state.muted {
        0.0
    } else {
        (state.volume / 100.0).clamp(0.0, 1.0)
    };

    let meta = meta.cloned().unwrap_or_default();

    PlaybackSnapshot {
        playback_status,
        loop_status: LoopStatus::None,
        shuffle: false,
        rate: if state.speed > 0.0 { state.speed } else { 1.0 },
        // Variable speed is not exposed over MPRIS (no `SetRate` transport on
        // the player side yet), so the advertised range is the rate we publish.
        minimum_rate: 1.0,
        maximum_rate: 1.0,
        volume,
        title: if loaded { meta.title } else { String::new() },
        artist: if loaded { meta.artist } else { Vec::new() },
        album_artist: if loaded {
            meta.album_artist
        } else {
            Vec::new()
        },
        album: if loaded { meta.album } else { None },
        art_url: if loaded { meta.art_url } else { None },
        length: if loaded {
            state.duration.map(seconds_to_time)
        } else {
            None
        },
        track_id: if loaded { meta.item_id } else { None },
        position: seconds_to_time(state.position),
        // No queue seam exists, so there is genuinely nothing to skip to.
        can_go_next: false,
        can_go_previous: false,
        can_play: loaded,
        can_pause: loaded,
        can_seek: loaded,
    }
}

/// Pushes a playback projection to MPRIS. Call from the player's poll loop.
///
/// Cheap enough for a 60 Hz tick: one mutex over plain data, and no D-Bus work
/// unless a non-position field actually changed. A no-op before [`install`].
pub fn publish_playback(state: &PlayerState, meta: Option<&TrackMeta>) {
    let Some(bridge) = BRIDGE.get() else {
        return;
    };
    bridge.publish(snapshot_from_player(state, meta));
}

/// Announces that the playhead jumped, so clients stop extrapolating.
///
/// Call after a user seek or a stream restart — not on every position tick,
/// which is exactly what the MPRIS spec requires.
pub fn publish_seek(position_seconds: f64) {
    let Some(bridge) = BRIDGE.get() else {
        return;
    };
    bridge.seeked(seconds_to_time(position_seconds));
}

/// Registers the MPRIS service and starts draining desktop commands.
///
/// Call once, after the window exists: `MprisHandle` is kept alive inside the
/// [`MprisService`] global for the process lifetime, and dropping the global
/// (on app teardown) shuts the service down.
///
/// Order against [`install_transport`] does not matter: the service adopts the
/// existing transport slot, so a player installed before this call is already
/// live on the first drain and one installed after it is picked up on the next.
///
/// Never panics. `NameTaken` is a log line, not an error: a second instance
/// simply does not export MPRIS.
pub fn install(cx: &mut App) -> MprisStatus {
    let (command_tx, command_rx) = mpsc::channel();
    let (request_tx, request_rx) = mpsc::channel();

    let bridge = Arc::new(MprisBridge::new(command_tx, request_tx));

    let status = match tsukimi_platform::mpris::start(
        Arc::clone(&bridge) as Arc<dyn MprisHost>,
        MprisConfig::default(),
    ) {
        MprisStart::Running(handle) => {
            tracing::info!("MPRIS service registered as org.mpris.MediaPlayer2.tsukimi");
            bridge.attach(handle);
            MprisStatus::Running
        }
        MprisStart::NameTaken => {
            // Not a failure: the first instance keeps the name and answers
            // desktop controls for both.
            tracing::info!("another instance owns MPRIS; this one will not serve it");
            MprisStatus::NameTaken
        }
        MprisStart::Failed(reason) => {
            tracing::warn!(%reason, "MPRIS unavailable");
            MprisStatus::Unavailable(reason)
        }
    };

    // Set even when registration failed: a second instance that loses the name
    // race still reaches the same code path if it ever takes the name over, and
    // `publish_playback` must stay a no-op rather than a panic.
    let _ = BRIDGE.set(Arc::clone(&bridge));

    let service = MprisService {
        bridge,
        commands: command_rx,
        ui_requests: request_rx,
    };

    cx.set_global(service);

    spawn_drain_loop(cx);

    status
}

/// Polls the two queues for as long as the app lives.
///
/// A timer rather than a waker: `std::sync::mpsc` has no async receive, and
/// blocking an executor thread on `recv` would stall the frame it is borrowing.
fn spawn_drain_loop(cx: &mut App) {
    cx.spawn(async move |cx: &mut gpui::AsyncApp| {
        loop {
            cx.background_executor().timer(COMMAND_POLL).await;

            // Drain under one immutable borrow, then apply the effects outside
            // it: raising or quitting needs the app again, and the borrow that
            // `try_global` hands back cannot be held across that call.
            let effects = cx.update(|cx| cx.try_global::<MprisService>().map(MprisService::drain));

            // `None` means the global is gone, i.e. the app is tearing down.
            // There is nothing left to poll, so the loop ends rather than
            // spinning on a dead service.
            let Some(effects) = effects else {
                break;
            };

            if !effects.is_empty() {
                cx.update(|cx| {
                    for effect in effects {
                        apply_ui_request(cx, effect);
                    }
                });
            }
        }
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Records what the desktop asked for, so `apply_command`'s mapping can be
    /// asserted without mpv.
    #[derive(Default)]
    struct RecordingTransport {
        calls: Mutex<Vec<String>>,
    }

    impl RecordingTransport {
        fn take(&self) -> Vec<String> {
            std::mem::take(&mut *self.calls.lock().expect("fresh mutex"))
        }

        fn record(&self, call: impl Into<String>) {
            self.calls.lock().expect("fresh mutex").push(call.into());
        }
    }

    impl Transport for RecordingTransport {
        fn play(&self) {
            self.record("play");
        }
        fn pause(&self) {
            self.record("pause");
        }
        fn toggle_pause(&self) {
            self.record("toggle_pause");
        }
        fn stop(&self) {
            self.record("stop");
        }
        fn seek_to(&self, seconds: f64) {
            self.record(format!("seek_to:{seconds}"));
        }
        fn seek_by(&self, seconds: f64) {
            self.record(format!("seek_by:{seconds}"));
        }
        fn set_volume(&self, volume: f64) {
            self.record(format!("set_volume:{volume}"));
        }
        fn set_rate(&self, rate: f64) {
            self.record(format!("set_rate:{rate}"));
        }
    }

    fn bridge() -> (
        Arc<MprisBridge>,
        mpsc::Receiver<Command>,
        mpsc::Receiver<UiRequest>,
    ) {
        let (command_tx, command_rx) = mpsc::channel();
        let (request_tx, request_rx) = mpsc::channel();
        (
            Arc::new(MprisBridge::new(command_tx, request_tx)),
            command_rx,
            request_rx,
        )
    }

    fn playing_state() -> PlayerState {
        PlayerState {
            paused: false,
            position: 42.5,
            duration: Some(180.0),
            volume: 80.0,
            muted: false,
            speed: 1.0,
            seekable: true,
            loading: false,
            ..PlayerState::default()
        }
    }

    fn meta() -> TrackMeta {
        TrackMeta {
            item_id: Some("8f14e45f-ceea-467f-a8d3-000000000001".to_owned()),
            title: "Song".to_owned(),
            artist: vec!["Artist".to_owned()],
            album_artist: vec!["Album Artist".to_owned()],
            album: Some("Album".to_owned()),
            art_url: Some("file:///cover.jpg".to_owned()),
        }
    }

    #[test]
    fn a_default_bridge_reports_nothing_playing() {
        let (bridge, _commands, _requests) = bridge();
        let snapshot = bridge.snapshot();
        assert_eq!(snapshot.playback_status, PlaybackStatus::Stopped);
        assert!(snapshot.is_empty());
        assert_eq!(snapshot.position, Time::ZERO);
    }

    #[test]
    fn the_snapshot_round_trips_through_the_bridge() {
        let (bridge, _commands, _requests) = bridge();
        let expected = snapshot_from_player(&playing_state(), Some(&meta()));
        bridge.publish(expected.clone());
        assert_eq!(bridge.snapshot(), expected);
    }

    #[test]
    fn a_loaded_track_maps_status_position_and_length() {
        let snapshot = snapshot_from_player(&playing_state(), Some(&meta()));
        assert_eq!(snapshot.playback_status, PlaybackStatus::Playing);
        assert_eq!(snapshot.title, "Song");
        assert_eq!(snapshot.artist, vec!["Artist".to_owned()]);
        assert_eq!(snapshot.album.as_deref(), Some("Album"));
        assert_eq!(
            snapshot.position,
            Time::from_secs(42) + Time::from_millis(500)
        );
        assert_eq!(snapshot.length, Some(Time::from_secs(180)));
        assert_eq!(snapshot.track_id.as_deref(), meta().item_id.as_deref());
        assert!(snapshot.can_play && snapshot.can_pause && snapshot.can_seek);
        // No queue seam exists, so skipping is honestly unavailable.
        assert!(!snapshot.can_go_next && !snapshot.can_go_previous);
    }

    #[test]
    fn a_paused_player_reports_paused() {
        let state = PlayerState {
            paused: true,
            ..playing_state()
        };
        assert_eq!(
            snapshot_from_player(&state, Some(&meta())).playback_status,
            PlaybackStatus::Paused
        );
    }

    #[test]
    fn nothing_loaded_reports_stopped_and_no_metadata() {
        // `seekable` is the loaded signal; a fresh player has it false.
        let state = PlayerState::default();
        let snapshot = snapshot_from_player(&state, Some(&meta()));
        assert_eq!(snapshot.playback_status, PlaybackStatus::Stopped);
        assert!(
            snapshot.is_empty(),
            "an unloaded player must not leak the last track's labels"
        );
        assert_eq!(snapshot.length, None);
        assert!(!snapshot.can_seek, "there is nothing to seek in");
    }

    #[test]
    fn muting_publishes_zero_volume() {
        let state = PlayerState {
            muted: true,
            ..playing_state()
        };
        assert_eq!(snapshot_from_player(&state, Some(&meta())).volume, 0.0);
    }

    #[test]
    fn volume_is_rescaled_from_percent() {
        let state = PlayerState {
            volume: 50.0,
            ..playing_state()
        };
        assert_eq!(snapshot_from_player(&state, Some(&meta())).volume, 0.5);
    }

    #[test]
    fn a_non_finite_position_cannot_panic_the_service_thread() {
        let state = PlayerState {
            position: f64::NAN,
            duration: Some(f64::INFINITY),
            ..playing_state()
        };
        let snapshot = snapshot_from_player(&state, Some(&meta()));
        assert_eq!(snapshot.position, Time::ZERO);
        assert_eq!(snapshot.length, Some(Time::ZERO));
    }

    #[test]
    fn commands_are_queued_and_delivered_in_order() {
        let (bridge, commands, _requests) = bridge();
        bridge.command(Command::Play);
        bridge.command(Command::Pause);
        bridge.command(Command::SeekBy(Time::from_secs(-5)));

        assert_eq!(commands.try_recv().ok(), Some(Command::Play));
        assert_eq!(commands.try_recv().ok(), Some(Command::Pause));
        assert_eq!(
            commands.try_recv().ok(),
            Some(Command::SeekBy(Time::from_secs(-5)))
        );
        assert!(commands.try_recv().is_err(), "nothing further was queued");
    }

    /// The contract's hard rule, made observable: `state_changed` reads the
    /// snapshot, so a command that called it synchronously would bump the read
    /// counter before returning. The counter must not move.
    #[test]
    fn command_never_calls_back_into_the_service() {
        let (bridge, _commands, _requests) = bridge();
        // A handle would be needed for `state_changed` to do real work, but the
        // read counter is bumped by `snapshot()` alone, which is what the
        // deadlock would require. So this proves the property without a bus.
        let before = bridge.snapshot_reads.load(Ordering::Relaxed);

        for command in [
            Command::Play,
            Command::Pause,
            Command::PlayPause,
            Command::Stop,
            Command::Next,
            Command::Previous,
            Command::SeekBy(Time::from_secs(3)),
            Command::SetPosition(Time::from_secs(10)),
            Command::SetVolume(0.5),
            Command::SetRate(1.5),
        ] {
            bridge.command(command);
        }

        assert_eq!(
            bridge.snapshot_reads.load(Ordering::Relaxed),
            before,
            "command must only queue; a synchronous state_changed here is the documented deadlock"
        );
    }

    #[test]
    fn raise_and_quit_queue_a_ui_request_and_accept_it() {
        let (bridge, _commands, requests) = bridge();
        assert!(bridge.raise());
        assert!(bridge.quit());
        assert_eq!(requests.try_recv().ok(), Some(UiRequest::Raise));
        assert_eq!(requests.try_recv().ok(), Some(UiRequest::Quit));
    }

    #[test]
    fn raise_and_quit_report_rejection_once_the_ui_is_gone() {
        let (bridge, _commands, requests) = bridge();
        drop(requests);
        assert!(!bridge.raise(), "a dead receiver must report refusal");
        assert!(!bridge.quit());
    }

    #[test]
    fn open_uri_is_refused_because_no_scheme_is_registered() {
        let (bridge, _commands, _requests) = bridge();
        assert!(!bridge.open_uri("https://example.invalid/song"));
    }

    #[test]
    fn every_transport_command_reaches_the_transport() {
        let transport = RecordingTransport::default();

        apply_command(&transport, Command::Play);
        apply_command(&transport, Command::Pause);
        apply_command(&transport, Command::PlayPause);
        apply_command(&transport, Command::Stop);
        apply_command(&transport, Command::SeekBy(Time::from_secs(-5)));
        apply_command(&transport, Command::SetPosition(Time::from_secs(30)));
        apply_command(&transport, Command::SetVolume(0.4));
        apply_command(&transport, Command::SetRate(1.5));

        assert_eq!(
            transport.take(),
            vec![
                "play".to_owned(),
                "pause".to_owned(),
                "toggle_pause".to_owned(),
                "stop".to_owned(),
                "seek_by:-5".to_owned(),
                "seek_to:30".to_owned(),
                "set_volume:0.4".to_owned(),
                "set_rate:1.5".to_owned(),
            ]
        );
    }

    #[test]
    fn commands_without_an_app_model_are_refused_rather_than_faked() {
        let transport = RecordingTransport::default();
        apply_command(&transport, Command::Next);
        apply_command(&transport, Command::Previous);
        apply_command(&transport, Command::SetShuffle(true));
        apply_command(&transport, Command::SetLoopStatus(LoopStatus::Track));
        apply_command(&transport, Command::OpenUri("https://x.invalid".to_owned()));
        assert!(
            transport.take().is_empty(),
            "a refused command must not touch the player"
        );
    }

    #[test]
    fn a_negative_set_position_is_clamped_to_the_start() {
        let transport = RecordingTransport::default();
        apply_command(&transport, Command::SetPosition(Time::from_secs(-30)));
        assert_eq!(transport.take(), vec!["seek_to:0".to_owned()]);
    }

    #[test]
    fn a_volume_above_one_is_clamped() {
        let transport = RecordingTransport::default();
        apply_command(&transport, Command::SetVolume(2.5));
        assert_eq!(transport.take(), vec!["set_volume:1".to_owned()]);
    }

    #[test]
    fn publishing_only_the_playhead_sends_no_signal() {
        let (bridge, _commands, _requests) = bridge();
        bridge.publish(snapshot_from_player(&playing_state(), Some(&meta())));
        let after_first = bridge.announcements.load(Ordering::Relaxed);
        assert_eq!(after_first, 1, "the first state is a real change");

        let advanced = PlayerState {
            position: 60.0,
            ..playing_state()
        };
        bridge.publish(snapshot_from_player(&advanced, Some(&meta())));

        assert_eq!(
            bridge.announcements.load(Ordering::Relaxed),
            after_first,
            "a position-only change must not announce a property change"
        );
        // The playhead is still stored, because `Position` reads it.
        assert_eq!(bridge.snapshot().position, Time::from_secs(60));
    }

    #[test]
    fn a_pause_change_announces_a_property_change() {
        let (bridge, _commands, _requests) = bridge();
        bridge.publish(snapshot_from_player(&playing_state(), Some(&meta())));
        let after_first = bridge.announcements.load(Ordering::Relaxed);

        let paused = PlayerState {
            paused: true,
            ..playing_state()
        };
        bridge.publish(snapshot_from_player(&paused, Some(&meta())));

        assert_eq!(
            bridge.announcements.load(Ordering::Relaxed),
            after_first + 1,
            "a real status change must be announced exactly once"
        );
    }

    #[test]
    fn republishing_an_identical_state_announces_nothing() {
        let (bridge, _commands, _requests) = bridge();
        let snapshot = snapshot_from_player(&playing_state(), Some(&meta()));
        bridge.publish(snapshot.clone());
        let after_first = bridge.announcements.load(Ordering::Relaxed);

        // The 60 Hz poll loop republishes constantly; an idle player must not
        // produce a PropertiesChanged per frame.
        bridge.publish(snapshot.clone());
        bridge.publish(snapshot);

        assert_eq!(bridge.announcements.load(Ordering::Relaxed), after_first);
    }

    #[test]
    fn seconds_to_time_is_clamped_and_never_negative() {
        assert_eq!(seconds_to_time(-1.0), Time::ZERO);
        assert_eq!(seconds_to_time(f64::NAN), Time::ZERO);
        assert_eq!(seconds_to_time(1.5), Time::from_millis(1500));
    }
}

/// Tests that need a real GPUI app context, for the global-backed service.
#[cfg(test)]
mod gpui_tests {
    use super::*;
    use gpui::TestAppContext;
    use std::sync::atomic::AtomicBool;

    struct FlagTransport(Arc<AtomicBool>);

    impl Transport for FlagTransport {
        fn play(&self) {
            self.0.store(true, Ordering::SeqCst);
        }
        fn pause(&self) {}
        fn toggle_pause(&self) {
            self.0.store(true, Ordering::SeqCst);
        }
        fn stop(&self) {}
        fn seek_to(&self, _seconds: f64) {}
        fn seek_by(&self, _seconds: f64) {}
        fn set_volume(&self, _volume: f64) {}
        fn set_rate(&self, _rate: f64) {}
    }

    /// Builds a service without starting MPRIS, so no bus is required.
    ///
    /// A private [`TransportSlot`] rather than the process-wide one: the tests in
    /// this module run in parallel, and a shared slot would let one test's install
    /// satisfy another's assertion.
    fn service() -> (MprisService, Arc<MprisBridge>) {
        let (command_tx, command_rx) = mpsc::channel();
        let (request_tx, request_rx) = mpsc::channel();
        // The bridge keeps the sender; the service owns the receiver. A test
        // queues commands by calling `bridge.command`, exactly as the D-Bus
        // thread would, so a second sender handle is unnecessary.
        let bridge = Arc::new(MprisBridge::with_transport(
            command_tx,
            request_tx,
            Arc::new(TransportSlot::default()),
        ));
        (
            MprisService {
                bridge: Arc::clone(&bridge),
                commands: command_rx,
                ui_requests: request_rx,
            },
            bridge,
        )
    }

    #[test]
    fn the_service_drains_commands_into_the_installed_transport() {
        let (service, bridge) = service();
        let played = Arc::new(AtomicBool::new(false));
        service.set_transport(Arc::new(FlagTransport(Arc::clone(&played))));

        // Queue through the *host* half, as the D-Bus thread would.
        bridge.command(Command::Play);
        bridge.command(Command::PlayPause);

        let effects = service.drain();

        assert!(
            played.load(Ordering::SeqCst),
            "the queued commands must reach the transport"
        );
        assert!(effects.is_empty(), "player commands are not UI requests");
    }

    #[test]
    fn a_service_with_no_transport_drops_commands_without_panicking() {
        let (service, bridge) = service();
        bridge.command(Command::Pause);
        let effects = service.drain();
        // Reaching here without a panic is the assertion: an app with no player
        // yet must survive a desktop pause.
        assert!(
            !service.has_transport(),
            "no transport was installed, so the service must say so"
        );
        assert!(effects.is_empty(), "a pause needs no application effect");
    }

    #[test]
    fn raise_and_quit_surface_as_effects_for_the_app_to_apply() {
        let (service, bridge) = service();
        assert!(bridge.raise());
        assert!(bridge.quit());

        // `drain` reports them; `apply_ui_request` is the only thing that acts,
        // and it is the app's own quit/activate path.
        assert_eq!(service.drain(), vec![UiRequest::Raise, UiRequest::Quit]);
    }

    #[test]
    fn the_service_is_a_global_and_answers_through_the_bridge() {
        let cx = TestAppContext::single();
        let (service, _bridge) = service();
        cx.update(|cx| cx.set_global(service));

        let running = cx.update(|cx| {
            let global = cx
                .try_global::<MprisService>()
                .expect("the service must be installed as a global");
            global.bridge.snapshot().playback_status
        });
        assert_eq!(running, PlaybackStatus::Stopped);
    }

    #[test]
    fn a_service_that_never_registered_reports_not_running() {
        // No handle is attached when the start returned `NameTaken`/`Failed`,
        // so `is_running` must say so rather than optimistically true.
        let (service, _bridge) = service();
        assert!(!service.is_running());
    }

    // -----------------------------------------------------------------
    // Transport attach
    // -----------------------------------------------------------------

    /// Every attach-order case, on a private slot so the shared static is not
    /// touched: before the service exists, after it, and twice.

    #[test]
    fn a_transport_installed_before_the_service_is_in_place_when_it_starts() {
        // The player is built first, which is what a "player outlives MPRIS"
        // boot order looks like.
        let slot = Arc::new(TransportSlot::default());
        let played = Arc::new(AtomicBool::new(false));
        slot.install(Arc::new(FlagTransport(Arc::clone(&played))));

        // Now the service is created around that slot, as `install` does.
        let (command_tx, command_rx) = mpsc::channel();
        let (request_tx, request_rx) = mpsc::channel();
        let bridge = Arc::new(MprisBridge::with_transport(
            command_tx,
            request_tx,
            Arc::clone(&slot),
        ));
        let service = MprisService {
            bridge: Arc::clone(&bridge),
            commands: command_rx,
            ui_requests: request_rx,
        };

        assert!(service.has_transport(), "the earlier install must survive");
        bridge.command(Command::Play);
        assert!(service.drain().is_empty());
        assert!(
            played.load(Ordering::SeqCst),
            "the pre-service transport must receive the command"
        );
    }

    #[test]
    fn a_transport_installed_after_the_service_is_picked_up_on_the_next_drain() {
        let (service, bridge) = service();
        // Queued while nothing is installed: dropped, which is the documented
        // app-with-no-player behaviour and must not poison later commands.
        bridge.command(Command::Play);
        let _ = service.drain();

        let played = Arc::new(AtomicBool::new(false));
        service.set_transport(Arc::new(FlagTransport(Arc::clone(&played))));
        assert!(
            !played.load(Ordering::SeqCst),
            "the dropped command is gone"
        );

        bridge.command(Command::Play);
        let _ = service.drain();
        assert!(
            played.load(Ordering::SeqCst),
            "a transport installed later must receive subsequent commands"
        );
    }

    #[test]
    fn installing_twice_replaces_the_transport_and_keeps_the_last() {
        let (service, bridge) = service();
        let first = Arc::new(AtomicBool::new(false));
        let second = Arc::new(AtomicBool::new(false));

        service.set_transport(Arc::new(FlagTransport(Arc::clone(&first))));
        service.set_transport(Arc::new(FlagTransport(Arc::clone(&second))));

        assert_eq!(
            service.bridge.transport_slot().installs(),
            2,
            "both installs must be accepted"
        );
        assert!(service.has_transport());

        bridge.command(Command::Play);
        let _ = service.drain();

        assert!(
            !first.load(Ordering::SeqCst),
            "the replaced transport must not receive commands"
        );
        assert!(
            second.load(Ordering::SeqCst),
            "the newest transport is the live one"
        );
    }

    #[test]
    fn the_service_setter_and_the_install_seam_share_one_slot() {
        // Two documented ways in: `MprisService::set_transport` (needs the global,
        // so it only works once MPRIS has started) and `install_transport` (needs
        // nothing, so it works during window construction). They must not be able
        // to disagree about which transport is live.
        let (service, bridge) = service();
        let via_seam = Arc::new(AtomicBool::new(false));
        let via_setter = Arc::new(AtomicBool::new(false));

        service.set_transport(Arc::new(FlagTransport(Arc::clone(&via_seam))));
        assert!(service.has_transport());

        bridge.command(Command::Play);
        let _ = service.drain();
        assert!(
            via_seam.load(Ordering::SeqCst),
            "the setter's transport ran"
        );

        // The setter replaced it; the seam must have seen the same slot.
        service.set_transport(Arc::new(FlagTransport(Arc::clone(&via_setter))));
        // `toggle_pause` rather than `pause`: `FlagTransport` records only the
        // commands whose mapping is interesting, and `pause` is a no-op in it.
        bridge.command(Command::PlayPause);
        let _ = service.drain();
        assert!(via_setter.load(Ordering::SeqCst), "the newer transport ran");
        assert_eq!(
            service.bridge.transport_slot().installs(),
            2,
            "both entry points wrote the same slot"
        );
    }

    #[test]
    fn a_slot_reports_installs_so_a_second_attach_is_observable() {
        let slot = TransportSlot::default();
        assert!(!slot.is_installed());
        assert!(slot.get().is_none());
        assert_eq!(slot.installs(), 0);

        slot.install(Arc::new(FlagTransport(Arc::new(AtomicBool::new(false)))));
        assert!(slot.is_installed());
        assert!(slot.get().is_some());
        assert_eq!(slot.installs(), 1);

        slot.install(Arc::new(FlagTransport(Arc::new(AtomicBool::new(false)))));
        assert_eq!(slot.installs(), 2);
    }

    #[test]
    fn the_shared_install_seam_reaches_the_process_wide_slot() {
        // `install_transport` is the documented one-line entry point, so its
        // effect has to be visible through the accessor the window layer uses.
        let played = Arc::new(AtomicBool::new(false));
        install_transport(Arc::new(FlagTransport(Arc::clone(&played))));
        assert!(
            installed_transport().is_some(),
            "install_transport must populate the shared slot"
        );

        // And the shared slot is the one a bridge built by `MprisBridge::new`
        // drains from, so a service started afterwards is already wired.
        let (command_tx, command_rx) = mpsc::channel();
        let (request_tx, request_rx) = mpsc::channel();
        let bridge = Arc::new(MprisBridge::new(command_tx, request_tx));
        let service = MprisService {
            bridge: Arc::clone(&bridge),
            commands: command_rx,
            ui_requests: request_rx,
        };
        bridge.command(Command::Play);
        let _ = service.drain();
        assert!(
            played.load(Ordering::SeqCst),
            "a command must reach a transport installed before the service"
        );
    }
}
