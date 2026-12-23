//! Player facade, command thread and typed event stream.
//!
//! See the crate-level docs for the three-thread model. In short: the UI holds
//! [`MpvPlayer`], which owns nothing but `flume` channels; one background thread
//! owns the `libmpv2::Mpv` handle used for commands and rendering, and a second
//! background thread owns a child handle and pumps `mpv.wait_event`.

use std::{
    sync::{
        Arc,
        atomic::{
            AtomicU8,
            AtomicU64,
            Ordering,
        },
    },
    time::Duration,
};

use libmpv2::{
    EndFileReason,
    Format,
    LogLevel,
    Mpv,
    MpvInitializer,
    events::{
        self,
        Event,
        PropertyData,
    },
};
use parking_lot::Mutex;

use crate::render::{
    DEFAULT_PIXEL_FORMAT,
    FrameBytes,
    MpvRenderer,
    video_size,
};

/// BGRA frame produced by mpv's software renderer.
#[derive(Clone)]
pub struct VideoFrame {
    pub width: u32,
    pub height: u32,
    /// Tightly packed BGRA, `width * height * 4` bytes, top-down with opaque
    /// alpha. Shared by pointer: the renderer recycles the allocation once the
    /// last reader of a frame is gone.
    pub bgra: Arc<FrameBytes>,
    /// Playback position the frame belongs to, in seconds, when known.
    pub timestamp: Option<f64>,
}

impl VideoFrame {
    /// Wraps the frame bytes in the `image::Frame` that GPUI's
    /// `RenderImage::new` consumes, **without reordering any byte**.
    ///
    /// GPUI's own decoder swaps RGBA to BGRA before constructing the `Frame`
    /// (`gpui/src/platform.rs`, `decode_static_image_from_decoder`), so `Frame`
    /// holds BGRA bytes on every platform. The desktop atlas texture is
    /// `Bgra8Unorm` and the renderer's `swizzle_upload_data` passes that format
    /// through untouched. [`VideoFrame::bgra`] is already BGRA, so the bytes move
    /// across verbatim; swizzling here would invert red and blue on screen.
    ///
    /// `image::RgbaImage` is used only as a four-bytes-per-pixel container; its
    /// channel naming does not apply to the bytes handed to GPUI.
    /// Returns `None` when the byte length does not match the dimensions, so a
    /// malformed frame is dropped instead of being drawn as black. The fields
    /// are public, so this cannot rely on the constructor's invariant alone.
    pub fn to_image_frame(&self) -> Option<image::Frame> {
        // One copy: `image::Frame` owns a `Vec`, while `bgra` is shared with any
        // other reader of this frame.
        let buffer = image::RgbaImage::from_raw(self.width, self.height, self.bgra.to_vec())?;
        Some(image::Frame::new(buffer))
    }
}

impl std::fmt::Debug for VideoFrame {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("VideoFrame")
            .field("width", &self.width)
            .field("height", &self.height)
            .field("bytes", &self.bgra.len())
            .field("timestamp", &self.timestamp)
            .finish()
    }
}

#[derive(Debug, thiserror::Error)]
pub enum PlayerError {
    #[error("mpv initialisation failed: {0}")]
    Init(String),
    #[error("mpv command failed: {0}")]
    Command(String),
    #[error("render failed: {0}")]
    Render(String),
    #[error("mpv property error: {0}")]
    Property(String),
    #[error("the player is no longer running")]
    Closed,
    #[error("operation timed out after {0:?}")]
    Timeout(Duration),
}

impl From<libmpv2::Error> for PlayerError {
    fn from(err: libmpv2::Error) -> Self {
        // `libmpv2::Error` is a flat enum of FFI/UTF-8 failures, none of which
        // distinguish "bad URL" from "command refused", so they collapse into
        // `Command` with the original text preserved.
        Self::Command(err.to_string())
    }
}

pub type Result<T> = std::result::Result<T, PlayerError>;

/// Shared handle to the newest decoded frame.
pub type FrameSink = Arc<Mutex<Option<VideoFrame>>>;

/// Pending work reported by [`MpvPlayer::take_wake`].
///
/// The flags are a coalescing set, not a queue: a reason that arrives while an
/// earlier one is unread cannot be lost, because it is a separate bit. A false
/// bit only costs a cheap check, never a missed frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct WakeReasons {
    /// The event thread forwarded at least one [`PlayerEvent`].
    pub events: bool,
    /// mpv's render update callback fired: a frame may need rendering.
    pub frame: bool,
    /// The renderer was invalidated (resize, repaint, stream reset): render
    /// even without a new mpv frame.
    pub repaint: bool,
}

impl WakeReasons {
    const EVENTS: u8 = 1 << 0;
    const FRAME: u8 = 1 << 1;
    const REPAINT: u8 = 1 << 2;

    fn from_bits(bits: u8) -> Self {
        Self {
            events: bits & Self::EVENTS != 0,
            frame: bits & Self::FRAME != 0,
            repaint: bits & Self::REPAINT != 0,
        }
    }

    /// Whether nothing needs attention besides "ask again".
    pub fn is_empty(self) -> bool {
        self == Self::default()
    }
}

/// Pending-work flags shared by the mpv threads and the UI loop.
///
/// The render update callback runs on an mpv-internal thread and must not call
/// mpv. It also **must not wake the UI task**: gpui's foreground tasks use a
/// thread-local waker (`gpui_scheduler::LocalExecutor`), and waking one from an
/// mpv thread is neither supported by that executor nor deterministic under the
/// test scheduler. So the callback only sets an atomic bit here; the UI's own
/// loop samples it on the main thread.
///
/// The bits are a coalescing set, not a queue: a 120 Hz stream sets one bit and
/// can never build a backlog, and a bit that is set while the UI is busy is
/// still read by the next sample.
pub(crate) struct WakeSignal {
    bits: AtomicU8,
}

impl WakeSignal {
    pub(crate) const EVENTS: u8 = WakeReasons::EVENTS;
    pub(crate) const FRAME: u8 = WakeReasons::FRAME;
    pub(crate) const REPAINT: u8 = WakeReasons::REPAINT;

    pub(crate) fn new() -> Self {
        Self {
            bits: AtomicU8::new(0),
        }
    }

    /// Records `bits`. Safe to call from any thread, including mpv's render
    /// callback; never blocks and never touches another thread's waker.
    pub(crate) fn raise(&self, bits: u8) {
        self.bits.fetch_or(bits, Ordering::AcqRel);
    }

    fn take(&self) -> WakeReasons {
        WakeReasons::from_bits(self.bits.swap(0, Ordering::AcqRel))
    }
}

/// How long a caller waits for the command thread before giving up.
///
/// Generous enough for a seek or a track switch on a network stream, but finite
/// so a wedged mpv cannot hang the UI thread forever.
const REPLY_TIMEOUT: Duration = Duration::from_secs(5);

/// Which track to play, in the form mpv's `aid`/`sid` properties expect.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrackSelection {
    Track(i64),
    /// `aid=no` / `sid=no`: disable this track kind entirely.
    None,
}

impl std::fmt::Display for TrackSelection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Track(id) => write!(f, "{id}"),
            Self::None => f.write_str("no"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrackKind {
    Video,
    Audio,
    Subtitle,
}

impl TrackKind {
    /// The mpv property that holds the selected track for this kind.
    fn property(self) -> &'static str {
        match self {
            Self::Video => "vid",
            Self::Audio => "aid",
            Self::Subtitle => "sid",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Track {
    pub id: i64,
    pub kind: TrackKind,
    pub title: Option<String>,
    pub lang: Option<String>,
    pub codec: Option<String>,
    pub selected: bool,
    pub external: bool,
}

/// Why a file stopped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EndReason {
    Eof,
    /// Playback was stopped by a command.
    Stop,
    /// The player is shutting down.
    Quit,
    Error,
    Redirect,
}

impl EndReason {
    fn from_raw(reason: EndFileReason) -> Self {
        use libmpv2::mpv_end_file_reason as raw;
        if reason == raw::Eof {
            Self::Eof
        } else if reason == raw::Stop {
            Self::Stop
        } else if reason == raw::Quit {
            Self::Quit
        } else if reason == raw::Error {
            Self::Error
        } else {
            // Anything else, including `Redirect`, ends the current file.
            Self::Redirect
        }
    }
}

/// Typed playback event stream, produced by the event thread.
#[derive(Debug, Clone, PartialEq)]
pub enum PlayerEvent {
    /// A file has been loaded and its first frame is ready.
    FileLoaded { duration: Option<f64> },
    /// The current file stopped. `error` carries mpv's message on failure.
    EndFile {
        reason: EndReason,
        error: Option<String>,
    },
    /// Playback (re)started, e.g. after a seek or a buffer stall.
    PlaybackRestart,
    /// The seek pipeline started.
    Seeking(bool),
    /// The track list changed: tracks were added, removed, or re-selected.
    TracksChanged(Vec<Track>),
    /// A property changed. Only the properties listed in [`MpvOptions`] are
    /// observed.
    Property(PropertyChange),
    /// The video output size changed.
    VideoSizeChanged { width: u32, height: u32 },
    /// An mpv log message, already filtered to the requested verbosity.
    Log {
        prefix: String,
        level: LogLevel,
        text: String,
    },
    /// The event queue overflowed; some events were lost.
    QueueOverflow,
    /// mpv shut down. No further events will follow.
    Shutdown,
}

/// The observed property values that the UI binds to.
#[derive(Debug, Clone, PartialEq)]
pub enum PropertyChange {
    Position(Option<f64>),
    Duration(Option<f64>),
    Paused(bool),
    Volume(f64),
    Muted(bool),
    Speed(f64),
    /// True while buffering.
    PausedForCache(bool),
    /// The end of the current file has been reached.
    ///
    /// With `keep-open=yes` mpv pauses at the end and the flag stays set until a
    /// seek, a new file, or a stop makes it unavailable; so the UI must act on the
    /// rising edge only, and treat `None` as "not at the end" so a manual stop or
    /// a replaced file can never be mistaken for an end of stream.
    EofReached(bool),
    /// End of the demuxer cache as a position in the file, or `None` when mpv
    /// reports the cache as unavailable (a local file with caching off). The
    /// buffered bar draws no fill in that case rather than keeping a stale extent;
    /// a value behind the playhead (an empty cache) simply draws no fill either.
    CacheTime(Option<f64>),
}

/// Options that must be applied before `mpv_initialize`.
#[derive(Debug, Clone)]
pub struct MpvOptions {
    /// libmpv `hwdec` value, e.g. `auto-safe` or `no`.
    pub hwdec: String,
    /// libmpv `audio-channels` value; `auto-safe` lets mpv decide.
    pub audio_channels: String,
    /// Render subtitles through libass into the frame (needed for the software
    /// renderer, which composites them on the CPU).
    pub subtitle_font_size: f64,
    /// Initial volume in mpv units (`0..=100` and beyond).
    pub volume: f64,
    /// Start paused after loading; the player is driven by the UI.
    pub pause_on_open: bool,
    /// Minimum log level forwarded as [`PlayerEvent::Log`].
    pub log_level: LogLevel,
    /// Request software rendering. Audio-only players leave this off and never
    /// touch the render context.
    pub video: bool,
    /// Pixel format for the software renderer; see [`DEFAULT_PIXEL_FORMAT`].
    pub pixel_format: String,
}

impl Default for MpvOptions {
    fn default() -> Self {
        Self {
            // Hardware decoding offloads the codec to the GPU's decode engine.
            // The software render context still needs the *frames* in system
            // memory, so mpv downloads them after decoding; that copy is far
            // cheaper than decoding a 4K stream on the CPU. `auto-safe` lets mpv
            // fall back to software when no decoder initialises, and
            // `report_decode_path` logs which path was taken.
            hwdec: "auto-safe".to_string(),
            audio_channels: "auto-safe".to_string(),
            subtitle_font_size: 55.0,
            volume: 100.0,
            pause_on_open: false,
            log_level: libmpv2::mpv_log_level::Warn,
            video: true,
            pixel_format: DEFAULT_PIXEL_FORMAT.to_string(),
        }
    }
}

impl MpvOptions {
    /// Options for music playback: no video output, no renderer.
    pub fn audio_only() -> Self {
        Self {
            video: false,
            ..Self::default()
        }
    }
}

/// Reply channel for requests the caller waits on.
type Reply<T> = flume::Sender<Result<T>>;

/// Requests accepted by the command thread.
enum Request {
    Command {
        name: String,
        args: Vec<String>,
        reply: Option<Reply<()>>,
    },
    SetProperty {
        name: String,
        value: PropertyValue,
        reply: Option<Reply<()>>,
    },
    GetProperty {
        name: String,
        kind: PropertyValueType,
        reply: Option<Reply<PropertyValueOut>>,
    },
    Tracks {
        reply: Option<Reply<Vec<Track>>>,
    },
    Load {
        url: String,
        position: Option<f64>,
        reply: Option<Reply<()>>,
    },
    PumpFrame {
        reply: Option<Reply<Option<(u32, u32)>>>,
    },
    /// Invalidates the renderer and asks the UI to pump a repaint.
    Repaint,
    /// Forgets the previous stream's render state and sink frame.
    ResetStream,
    /// Pumps the renderer and hands back the frame it just published.
    ///
    /// A caller that converts the frame off this thread must know *which* frame
    /// it got: reading the shared sink afterwards would race a `loadfile` that
    /// replaced the stream in between.
    PumpVideoFrame {
        reply: Option<Reply<Option<VideoFrame>>>,
    },
    PumpImage {
        reply: Reply<Option<image::Frame>>,
    },
    /// Pins the render surface size; `None` returns to the video's own size.
    SetRenderSize {
        size: Option<(u32, u32)>,
    },
    Shutdown,
}

/// A value to write to an mpv property.
///
/// The variant must match the property's native type; mpv converts where it
/// can and returns `PROPERTY_FORMAT` otherwise.
#[derive(Debug, Clone)]
pub enum PropertyValue {
    Flag(bool),
    Int(i64),
    Double(f64),
    Str(String),
}

/// The type to read an mpv property as.
#[derive(Debug, Clone, Copy)]
pub enum PropertyValueType {
    Flag,
    Int,
    Double,
    Str,
}

/// A property value read back from mpv.
#[derive(Debug, Clone, PartialEq)]
pub enum PropertyValueOut {
    Flag(bool),
    Int(i64),
    Double(f64),
    Str(String),
}

impl PropertyValueOut {
    pub fn as_f64(&self) -> Option<f64> {
        match self {
            Self::Double(value) => Some(*value),
            Self::Int(value) => Some(*value as f64),
            Self::Flag(value) => Some(if *value { 1.0 } else { 0.0 }),
            Self::Str(_) => None,
        }
    }

    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Self::Flag(value) => Some(*value),
            Self::Int(value) => Some(*value != 0),
            Self::Double(value) => Some(*value != 0.0),
            Self::Str(_) => None,
        }
    }

    pub fn as_i64(&self) -> Option<i64> {
        match self {
            Self::Int(value) => Some(*value),
            Self::Flag(value) => Some(i64::from(*value)),
            Self::Double(value) => Some(*value as i64),
            Self::Str(_) => None,
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            Self::Str(value) => Some(value),
            _ => None,
        }
    }
}

fn apply_property(mpv: &Mpv, name: &str, value: &PropertyValue) -> Result<()> {
    match value {
        PropertyValue::Flag(flag) => mpv.set_property(name, *flag),
        PropertyValue::Int(int) => mpv.set_property(name, *int),
        PropertyValue::Double(float) => mpv.set_property(name, *float),
        PropertyValue::Str(string) => mpv.set_property(name, string.as_str()),
    }
    .map_err(|err| PlayerError::Property(format!("setting `{name}`: {err}")))
}

fn read_property(mpv: &Mpv, name: &str, kind: PropertyValueType) -> Result<PropertyValueOut> {
    let read = |result: std::result::Result<PropertyValueOut, libmpv2::Error>| {
        result.map_err(|err| PlayerError::Property(format!("reading `{name}`: {err}")))
    };
    match kind {
        PropertyValueType::Flag => read(mpv.get_property::<bool>(name).map(PropertyValueOut::Flag)),
        PropertyValueType::Int => read(mpv.get_property::<i64>(name).map(PropertyValueOut::Int)),
        PropertyValueType::Double => {
            read(mpv.get_property::<f64>(name).map(PropertyValueOut::Double))
        }
        PropertyValueType::Str => read(mpv.get_property::<String>(name).map(PropertyValueOut::Str)),
    }
}

/// A single `track-list/N/<field>` read, tolerating absent fields.
fn read_track_field(mpv: &Mpv, index: i64, field: &str) -> Option<String> {
    mpv.get_property::<String>(&format!("track-list/{index}/{field}"))
        .ok()
}

/// Reads the whole track list.
///
/// The `Node` format would be the natural choice, but `libmpv2`'s
/// `PropertyData::from_raw` panics on any format it does not handle, so the
/// indexed `track-list/N/*` properties are used instead; they are documented
/// and return `PROPERTY_UNAVAILABLE` for absent fields rather than aborting.
pub fn read_tracks(mpv: &Mpv) -> Vec<Track> {
    let count = mpv
        .get_property::<i64>("track-list/count")
        .unwrap_or_default();
    let mut tracks = Vec::with_capacity(count.max(0) as usize);

    for index in 0..count {
        let Some(type_name) = read_track_field(mpv, index, "type") else {
            continue;
        };
        let kind = match type_name.as_str() {
            "video" => TrackKind::Video,
            "audio" => TrackKind::Audio,
            "sub" => TrackKind::Subtitle,
            // Album art and unknown kinds are not user-selectable tracks.
            _ => continue,
        };
        let Some(id) = read_track_field(mpv, index, "id").and_then(|id| id.parse().ok()) else {
            continue;
        };

        // A missing `selected` field means "false" for mpv, but the field is
        // present on modern mpv, so treat only an explicit "yes" as selected.
        let selected = read_track_field(mpv, index, "selected").as_deref() == Some("yes");
        let external = read_track_field(mpv, index, "external").as_deref() == Some("yes");

        tracks.push(Track {
            id,
            kind,
            title: read_track_field(mpv, index, "title").filter(|value| !value.is_empty()),
            lang: read_track_field(mpv, index, "lang").filter(|value| !value.is_empty()),
            codec: read_track_field(mpv, index, "codec").filter(|value| !value.is_empty()),
            selected,
            external,
        });
    }

    tracks
}

/// Which observed properties the event thread forwards.
///
/// `eof-reached` is observed rather than polled: with `keep-open=yes` the core
/// stays paused at the end of the file, so the rising edge of this flag is the
/// only point at which an auto-advance or a loop may fire, and it must arrive
/// even if the UI never asks again. `demuxer-cache-time` is the buffered bar's
/// only input and is absent (`None`) when the cache is inactive.
const OBSERVED: [(u64, &str, Format); 9] = [
    (1, "time-pos", Format::Double),
    (2, "duration", Format::Double),
    (3, "pause", Format::Flag),
    (4, "volume", Format::Double),
    (5, "mute", Format::Flag),
    (6, "speed", Format::Double),
    (7, "paused-for-cache", Format::Flag),
    (8, "eof-reached", Format::Flag),
    (9, "demuxer-cache-time", Format::Double),
];

/// Applies the options that must be set before `mpv_initialize`.
fn configure(initializer: MpvInitializer, options: &MpvOptions) -> libmpv2::Result<()> {
    // Independent of the command-line player's config: the UI owns all state.
    initializer.set_option("config", false)?;
    initializer.set_option("terminal", false)?;
    initializer.set_option("input-default-bindings", false)?;
    initializer.set_option("input-vo-keyboard", false)?;
    // Keep the core alive when the playlist empties; the UI decides what next.
    initializer.set_option("keep-open", "yes")?;
    // The GPUI view drives its own layout; mpv must not resize anything.
    initializer.set_option("auto-window-resize", false)?;
    initializer.set_option("keepaspect-window", false)?;

    initializer.set_option("hwdec", options.hwdec.as_str())?;
    initializer.set_option("audio-channels", options.audio_channels.as_str())?;
    initializer.set_option("volume", options.volume)?;
    initializer.set_option("sub-font-size", options.subtitle_font_size)?;
    // Without `sub-ass-override` libass keeps the script's own styling.
    initializer.set_option("sub-ass-override", "scale")?;

    if options.video {
        // The software render context is created after initialisation, so mpv
        // must not pick a windowed VO of its own in the meantime.
        initializer.set_option("vo", "libmpv")?;
        initializer.set_option("vid", "auto")?;
    } else {
        initializer.set_option("vid", "no")?;
    }

    Ok(())
}

/// Handle to a running mpv player.
///
/// Cloning is cheap and safe: all clones address the same command thread. The
/// player stops when the last clone holding the command channel is dropped, or
/// when [`MpvPlayer::shutdown`] is called.
pub struct MpvPlayer {
    requests: flume::Sender<Request>,
    events: flume::Receiver<PlayerEvent>,
    sink: FrameSink,
    options: MpvOptions,
    /// Bumped for every published frame, so the UI can cheaply detect new video.
    serial: Arc<AtomicU64>,
    /// Shared with the command thread (render callback) and the event thread.
    wake: Arc<WakeSignal>,
    command_thread: Mutex<Option<std::thread::JoinHandle<()>>>,
}

impl std::fmt::Debug for MpvPlayer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MpvPlayer")
            .field("video", &self.options.video)
            .field("frame_serial", &self.serial.load(Ordering::Acquire))
            .finish()
    }
}

impl MpvPlayer {
    /// Starts the command and event threads.
    pub fn new(options: MpvOptions) -> Result<Self> {
        let (request_tx, request_rx) = flume::unbounded::<Request>();
        let (event_tx, event_rx) = flume::unbounded::<PlayerEvent>();
        // Signalled once the command thread has an `Mpv` or has failed, so
        // construction reports typed init errors instead of panicking later.
        let (ready_tx, ready_rx) = flume::bounded::<std::result::Result<(), PlayerError>>(1);
        let sink: FrameSink = Arc::new(Mutex::new(None));
        let serial = Arc::new(AtomicU64::new(0));
        let wake = Arc::new(WakeSignal::new());

        let thread_sink = Arc::clone(&sink);
        let thread_serial = Arc::clone(&serial);
        let thread_wake = Arc::clone(&wake);
        let thread_options = options.clone();
        let command_thread = std::thread::Builder::new()
            .name("tsukimi-mpv-command".to_string())
            .spawn(move || {
                command_loop(
                    &thread_options,
                    request_rx,
                    event_tx,
                    ready_tx,
                    thread_sink,
                    thread_serial,
                    thread_wake,
                );
            })
            .map_err(|err| PlayerError::Init(format!("cannot spawn the mpv thread: {err}")))?;

        match ready_rx.recv_timeout(REPLY_TIMEOUT) {
            Ok(Ok(())) => {}
            Ok(Err(err)) => {
                let _ = command_thread.join();
                return Err(err);
            }
            Err(err) => {
                return Err(PlayerError::Init(format!(
                    "the mpv thread did not start: {err}"
                )));
            }
        }

        Ok(Self {
            requests: request_tx,
            events: event_rx,
            sink,
            options,
            serial,
            wake,
            command_thread: Mutex::new(Some(command_thread)),
        })
    }

    pub fn audio_only() -> Result<Self> {
        Self::new(MpvOptions::audio_only())
    }

    pub fn options(&self) -> &MpvOptions {
        &self.options
    }

    /// The shared frame slot; the UI reads it after a pump or from its test seam.
    pub fn frame_sink(&self) -> FrameSink {
        Arc::clone(&self.sink)
    }

    /// Takes the pending reasons recorded since the previous call.
    ///
    /// The UI samples this from its own (main-thread) loop; mpv's callback and
    /// the event thread only set the bits, which is what keeps the notification
    /// out of another thread's waker.
    pub fn take_wake(&self) -> WakeReasons {
        self.wake.take()
    }

    /// Counter incremented once per published frame.
    pub fn frame_serial(&self) -> u64 {
        self.serial.load(Ordering::Acquire)
    }

    /// The newest frame, cloned out of the sink.
    pub fn frame(&self) -> Option<VideoFrame> {
        self.sink.lock().clone()
    }

    /// Receives the typed event stream. Multiple receivers are not supported;
    /// use [`MpvPlayer::events`] from one UI loop.
    pub fn events(&self) -> &flume::Receiver<PlayerEvent> {
        &self.events
    }

    /// Blocking receive, for tests and simple loops.
    pub fn recv_event_timeout(&self, timeout: Duration) -> Option<PlayerEvent> {
        self.events.recv_timeout(timeout).ok()
    }

    fn send(&self, request: Request) -> Result<()> {
        self.requests.send(request).map_err(|_| PlayerError::Closed)
    }

    /// Round-trips one request through the command thread.
    ///
    /// The reply channel is `bounded(1)`, so a caller that has already given up
    /// (timeout, dropped receiver) never blocks the command thread on send.
    fn call<T>(&self, build: impl FnOnce(flume::Sender<Result<T>>) -> Request) -> Result<T> {
        let (reply_tx, reply_rx) = flume::bounded::<Result<T>>(1);
        self.send(build(reply_tx))?;
        match reply_rx.recv_timeout(REPLY_TIMEOUT) {
            Ok(result) => result,
            Err(flume::RecvTimeoutError::Timeout) => Err(PlayerError::Timeout(REPLY_TIMEOUT)),
            Err(flume::RecvTimeoutError::Disconnected) => Err(PlayerError::Closed),
        }
    }

    /// Loads `url` and optionally seeks to `position` seconds once it is ready.
    pub fn load(&self, url: impl Into<String>, position: Option<f64>) -> Result<()> {
        let url = url.into();
        self.call(move |reply| Request::Load {
            url,
            position,
            reply: Some(reply),
        })
    }

    /// Replaces the playlist with `url` and starts playback.
    pub fn play(&self, url: impl Into<String>) -> Result<()> {
        self.load(url, None)
    }

    pub fn pause(&self) -> Result<()> {
        self.set_flag("pause", true)
    }

    pub fn resume(&self) -> Result<()> {
        self.set_flag("pause", false)
    }

    pub fn toggle_pause(&self) -> Result<()> {
        let paused = self.paused()?;
        self.set_flag("pause", !paused)
    }

    pub fn paused(&self) -> Result<bool> {
        self.flag("pause")
    }

    /// Stops playback and clears the playlist.
    pub fn stop(&self) -> Result<()> {
        self.command("stop", &[])
    }

    /// Seeks by absolute position, in seconds.
    pub fn seek(&self, position: f64) -> Result<()> {
        self.command("seek", &[&format!("{position:.6}"), "absolute"])
    }

    /// Seeks relative to the current position, in seconds.
    pub fn seek_relative(&self, delta: f64) -> Result<()> {
        self.command("seek", &[&format!("{delta:.6}"), "relative"])
    }

    pub fn command(&self, name: &str, args: &[&str]) -> Result<()> {
        let name = name.to_string();
        let args = args
            .iter()
            .map(|arg| (*arg).to_string())
            .collect::<Vec<_>>();
        self.call(move |reply| Request::Command {
            name,
            args,
            reply: Some(reply),
        })
    }

    pub fn set_property(&self, name: &str, value: PropertyValue) -> Result<()> {
        let name = name.to_string();
        self.call(move |reply| Request::SetProperty {
            name,
            value,
            reply: Some(reply),
        })
    }

    pub fn property(&self, name: &str, kind: PropertyValueType) -> Result<PropertyValueOut> {
        let name = name.to_string();
        self.call(move |reply| Request::GetProperty {
            name,
            kind,
            reply: Some(reply),
        })
    }

    fn flag(&self, name: &str) -> Result<bool> {
        self.property(name, PropertyValueType::Flag)?
            .as_bool()
            .ok_or_else(|| PlayerError::Property(format!("`{name}` is not a flag")))
    }

    fn set_flag(&self, name: &str, value: bool) -> Result<()> {
        self.set_property(name, PropertyValue::Flag(value))
    }

    pub fn volume(&self) -> Result<f64> {
        self.property("volume", PropertyValueType::Double)
            .map(|value| value.as_f64().unwrap_or_default())
    }

    pub fn set_volume(&self, volume: f64) -> Result<()> {
        // mpv clamps to `--volume-max` (130 by default); clamp negative input so
        // the round-trip through the property stays meaningful.
        self.set_property("volume", PropertyValue::Double(volume.max(0.0)))
    }

    pub fn muted(&self) -> Result<bool> {
        self.flag("mute")
    }

    pub fn set_muted(&self, muted: bool) -> Result<()> {
        self.set_flag("mute", muted)
    }

    pub fn toggle_mute(&self) -> Result<()> {
        let muted = self.muted()?;
        self.set_flag("mute", !muted)
    }

    pub fn speed(&self) -> Result<f64> {
        self.property("speed", PropertyValueType::Double)
            .map(|value| value.as_f64().unwrap_or(1.0))
    }

    /// Sets playback speed; mpv rejects zero and negative values.
    pub fn set_speed(&self, speed: f64) -> Result<()> {
        if speed <= 0.0 {
            return Err(PlayerError::Property(format!(
                "speed must be positive, got {speed}"
            )));
        }
        self.set_property("speed", PropertyValue::Double(speed))
    }

    /// Current playback position in seconds, if known.
    pub fn position(&self) -> Result<Option<f64>> {
        self.optional_double("time-pos")
    }

    /// Duration of the current file in seconds, if known.
    pub fn duration(&self) -> Result<Option<f64>> {
        self.optional_double("duration")
    }

    /// Whether the end of the current file has been reached, read on demand.
    ///
    /// The UI does not poll this: the event thread observes `eof-reached` and
    /// forwards [`PropertyChange::EofReached`] on every change, which is what
    /// makes an end noticed while the player is paused or minimised. This read
    /// remains for a caller that wants the state at one specific moment.
    pub fn eof_reached(&self) -> Result<bool> {
        match self.flag("eof-reached") {
            Ok(value) => Ok(value),
            // Before a file is loaded, or after it was unloaded, mpv reports the
            // property as unavailable; that is "not at the end", not an error.
            Err(PlayerError::Property(_)) => Ok(false),
            Err(err) => Err(err),
        }
    }

    fn optional_double(&self, name: &str) -> Result<Option<f64>> {
        match self.property(name, PropertyValueType::Double) {
            Ok(value) => Ok(value.as_f64()),
            // `time-pos`/`duration` report `PROPERTY_UNAVAILABLE` before a file
            // is loaded, which is not an error for the caller.
            Err(PlayerError::Property(_)) => Ok(None),
            Err(err) => Err(err),
        }
    }

    /// The current track list.
    pub fn tracks(&self) -> Result<Vec<Track>> {
        self.call(|reply| Request::Tracks { reply: Some(reply) })
    }

    /// Audio tracks only.
    pub fn audio_tracks(&self) -> Result<Vec<Track>> {
        self.tracks_of(TrackKind::Audio)
    }

    /// Subtitle tracks only.
    pub fn subtitle_tracks(&self) -> Result<Vec<Track>> {
        self.tracks_of(TrackKind::Subtitle)
    }

    fn tracks_of(&self, kind: TrackKind) -> Result<Vec<Track>> {
        Ok(self
            .tracks()?
            .into_iter()
            .filter(|track| track.kind == kind)
            .collect())
    }

    pub fn select_track(&self, kind: TrackKind, selection: TrackSelection) -> Result<()> {
        self.set_property(kind.property(), PropertyValue::Str(selection.to_string()))
    }

    pub fn select_audio(&self, id: i64) -> Result<()> {
        self.select_track(TrackKind::Audio, TrackSelection::Track(id))
    }

    pub fn select_subtitle(&self, id: i64) -> Result<()> {
        self.select_track(TrackKind::Subtitle, TrackSelection::Track(id))
    }

    pub fn disable_subtitles(&self) -> Result<()> {
        self.select_track(TrackKind::Subtitle, TrackSelection::None)
    }

    /// Adds a subtitle file and selects it.
    pub fn load_subtitle_file(&self, path: impl AsRef<std::path::Path>) -> Result<()> {
        let path = path.as_ref();
        // mpv takes a URL, not a bare path, for `sub-add`.
        let path = path
            .to_str()
            .ok_or_else(|| PlayerError::Command("subtitle path is not valid UTF-8".to_string()))?;
        self.command("sub-add", &[path, "select"])
    }

    /// Renders the newest frame into the sink if one is due.
    ///
    /// Safe to call every UI tick. Audio-only players return `Ok(None)` without
    /// touching the renderer.
    pub fn pump_frame(&self) -> Result<Option<(u32, u32)>> {
        if !self.options.video {
            return Ok(None);
        }
        self.call(|reply| Request::PumpFrame { reply: Some(reply) })
    }

    /// Renders the newest frame and returns it, so the caller can convert it on
    /// another thread without reading the sink again.
    pub fn pump_video_frame(&self) -> Result<Option<VideoFrame>> {
        if !self.options.video {
            return Ok(None);
        }
        self.call(|reply| Request::PumpVideoFrame { reply: Some(reply) })
    }

    /// Return an owned BGRA image for a single consumer, bypassing the shared
    /// frame sink. This consumes the same update as `pump_video_frame`.
    pub fn pump_image(&self) -> Result<Option<image::Frame>> {
        if !self.options.video {
            return Ok(None);
        }
        self.call(|reply| Request::PumpImage { reply })
    }

    /// Asks the command thread to re-render the current frame even without a new
    /// mpv frame, and raises the repaint flag the UI's next sample reads.
    ///
    /// Fire-and-forget: the caller is the UI layout or a wake path, and waiting
    /// for a round-trip there would stall the work that needs the repaint.
    pub fn request_repaint(&self) {
        let _ = self.requests.send(Request::Repaint);
    }

    /// Puts the renderer back to its pre-load state for a new stream.
    ///
    /// Clears the published size and the pinned target so the previous file's
    /// picture cannot be redrawn into the new stream's first frames, and drops
    /// the sink's frame. Sent before [`MpvPlayer::load`] so the command thread
    /// applies it first.
    pub fn reset_stream(&self) {
        let _ = self.requests.send(Request::ResetStream);
    }

    /// Pins the size the software renderer produces, or returns it to the
    /// video's own size with `None`.
    ///
    /// Fire-and-forget like [`MpvPlayer::request_repaint`]: the caller is the UI
    /// layout, and waiting for a round-trip there would stall the frame it is
    /// laying out. The renderer re-renders the current frame at the new size on
    /// its next pump, which is what makes a window resize take effect while
    /// playback is paused.
    pub fn set_render_size(&self, size: Option<(u32, u32)>) {
        let _ = self.requests.send(Request::SetRenderSize { size });
    }

    /// Stops the player and joins both background threads.
    pub fn shutdown(&self) {
        let _ = self.requests.send(Request::Shutdown);
        if let Some(handle) = self.command_thread.lock().take() {
            let _ = handle.join();
        }
    }
}

impl Drop for MpvPlayer {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// Body of the command thread: owns the `Mpv` handle and, when video is enabled,
/// the software renderer.
fn command_loop(
    options: &MpvOptions, requests: flume::Receiver<Request>, events: flume::Sender<PlayerEvent>,
    ready: flume::Sender<std::result::Result<(), PlayerError>>, sink: FrameSink,
    serial: Arc<AtomicU64>, wake: Arc<WakeSignal>,
) {
    let options = options.clone();
    let mpv = match Mpv::with_initializer(|initializer| configure(initializer, &options)) {
        Ok(mpv) => mpv,
        Err(err) => {
            let _ = ready.send(Err(PlayerError::Init(format!(
                "Mpv::with_initializer failed: {err}"
            ))));
            return;
        }
    };

    // The render context must exist before any file is loaded, otherwise the
    // video output falls back to a VO without a render context. There may be
    // only one render context per mpv core, so it is built exactly once here and
    // kept for the lifetime of the thread.
    let mut renderer = if options.video {
        match MpvRenderer::new(&mpv, options.pixel_format.clone(), Arc::clone(&wake)) {
            Ok(renderer) => Some(renderer),
            Err(err) => {
                let _ = ready.send(Err(err));
                return;
            }
        }
    } else {
        None
    };

    if let Err(err) = spawn_event_thread(&mpv, &options, events.clone(), Arc::clone(&wake)) {
        let _ = ready.send(Err(err));
        return;
    }

    let _ = ready.send(Ok(()));
    tracing::debug!(target: "tsukimi::mpv", "mpv command thread ready");

    loop {
        let request = match requests.recv() {
            Ok(request) => request,
            // Every `MpvPlayer` clone is gone.
            Err(_) => break,
        };

        match request {
            Request::Command { name, args, reply } => {
                let refs = args.iter().map(String::as_str).collect::<Vec<_>>();
                let result = mpv
                    .command(&name, &refs)
                    .map_err(|err| PlayerError::Command(format!("{name}: {err}")));
                if let Some(reply) = reply {
                    let _ = reply.send(result);
                } else if let Err(err) = result {
                    tracing::warn!(target: "tsukimi::mpv", %err, "command failed");
                }
            }
            Request::SetProperty { name, value, reply } => {
                let result = apply_property(&mpv, &name, &value);
                if let Some(reply) = reply {
                    let _ = reply.send(result);
                } else if let Err(err) = result {
                    tracing::warn!(target: "tsukimi::mpv", %err, "property write failed");
                }
            }
            Request::GetProperty { name, kind, reply } => {
                let result = read_property(&mpv, &name, kind);
                if let Some(reply) = reply {
                    let _ = reply.send(result);
                }
            }
            Request::Tracks { reply } => {
                if let Some(reply) = reply {
                    let _ = reply.send(Ok(read_tracks(&mpv)));
                }
            }
            Request::Load {
                url,
                position,
                reply,
            } => {
                // Since mpv 0.38 argument three is a playlist index. Keep the
                // start time local to this file so it applies before the first
                // frame and cannot trigger a delayed seek in another stream.
                let result = match position.filter(|time| time.is_finite() && *time > 0.0) {
                    Some(seconds) => {
                        let start = format!("start={seconds:.6}");
                        match mpv.command("loadfile", &[&url, "replace", "-1", &start]) {
                            // Older mpv takes the options in argument three.
                            Err(libmpv2::Error::Raw(libmpv2::mpv_error::InvalidParameter)) => {
                                mpv.command("loadfile", &[&url, "replace", &start])
                            }
                            result => result,
                        }
                    }
                    None => mpv.command("loadfile", &[&url, "replace"]),
                }
                .map_err(|err| {
                    PlayerError::Command(format!("loadfile `{}`: {err}", redact_url(&url)))
                });

                if let Some(reply) = reply {
                    let _ = reply.send(result);
                }
            }
            Request::SetRenderSize { size } => {
                if let Some(renderer) = renderer.as_mut() {
                    renderer.set_target_size(size);
                    // A resize must be rendered even while the player is paused,
                    // so the UI is told there is a reason to pump.
                    wake.raise(WakeSignal::REPAINT);
                }
            }
            Request::Repaint => {
                if let Some(renderer) = renderer.as_mut() {
                    renderer.invalidate();
                    wake.raise(WakeSignal::REPAINT);
                }
            }
            Request::ResetStream => {
                if let Some(renderer) = renderer.as_mut() {
                    renderer.reset_stream();
                }
                // The sink may still hold the previous file's picture. Clearing
                // it here, in command-thread order, cannot race a later load or
                // be overwritten by an earlier pump's reply.
                sink.lock().take();
            }
            Request::PumpFrame { reply } => {
                let result = match renderer.as_mut() {
                    Some(renderer) => renderer.render(&mpv, &sink, &serial),
                    // Audio-only: report "no frame" without touching a renderer.
                    None => Ok(None),
                };
                if let Err(err) = &result {
                    tracing::warn!(target: "tsukimi::mpv", %err, "frame render failed");
                }
                if let Some(reply) = reply {
                    let _ = reply.send(result);
                }
            }
            Request::PumpVideoFrame { reply } => {
                let result = match renderer.as_mut() {
                    Some(renderer) => renderer.render(&mpv, &sink, &serial).map(|published| {
                        // Only a publish this request made may be handed back; the
                        // previous frame in the sink is not news.
                        published.and_then(|_| sink.lock().clone())
                    }),
                    None => Ok(None),
                };
                if let Err(err) = &result {
                    tracing::warn!(target: "tsukimi::mpv", %err, "frame render failed");
                }
                if let Some(reply) = reply {
                    let _ = reply.send(result);
                }
            }
            Request::PumpImage { reply } => {
                let result = match renderer.as_mut() {
                    Some(renderer) => renderer.render_image(&mpv),
                    None => Ok(None),
                };
                if let Ok(Some(_)) = &result {
                    sink.lock().take();
                    serial.fetch_add(1, Ordering::Release);
                }
                let _ = reply.send(result);
            }
            Request::Shutdown => break,
        }
    }

    // `renderer` (and its render context) drops here, before `mpv`.
    drop(renderer);
    drop(mpv);
    tracing::debug!(target: "tsukimi::mpv", "mpv command thread stopped");
}

/// Spawns the event thread, which owns a child `mpv_handle`.
fn spawn_event_thread(
    mpv: &Mpv, options: &MpvOptions, events: flume::Sender<PlayerEvent>, wake: Arc<WakeSignal>,
) -> Result<()> {
    // A separate client handle gets its own event queue, so the command thread
    // never blocks reading events off the same queue it writes commands to.
    let client = mpv
        .create_client(Some("tsukimi-events"))
        .map_err(|err| PlayerError::Init(format!("mpv_create_client failed: {err}")))?;

    for event in [
        events::mpv_event_id::FileLoaded,
        events::mpv_event_id::EndFile,
        events::mpv_event_id::PlaybackRestart,
        events::mpv_event_id::Seek,
        events::mpv_event_id::PropertyChange,
        events::mpv_event_id::QueueOverflow,
        events::mpv_event_id::LogMessage,
        events::mpv_event_id::Shutdown,
        events::mpv_event_id::VideoReconfig,
    ] {
        client
            .enable_event(event)
            .map_err(|err| PlayerError::Init(format!("mpv_request_event failed: {err}")))?;
    }
    // `track-list` has no `Format` that round-trips safely through libmpv2's
    // property parser, so its changes are polled on `VideoReconfig` and after
    // `FileLoaded` by the UI instead of being observed here.
    for (id, name, format) in OBSERVED {
        client
            .observe_property(name, format, id)
            .map_err(|err| PlayerError::Init(format!("mpv_observe_property `{name}`: {err}")))?;
    }

    let min_level = log_level_name(options.log_level);
    let min_level = CString::new(min_level)
        .map_err(|_| PlayerError::Init("invalid log level name".to_string()))?;
    // SAFETY: `min_level` is a valid NUL-terminated string and `client.ctx` is a
    // live handle owned by this thread.
    let code =
        unsafe { libmpv2_sys::mpv_request_log_messages(client.ctx.as_ptr(), min_level.as_ptr()) };
    if code < 0 {
        return Err(PlayerError::Init(format!(
            "mpv_request_log_messages failed (error {code})"
        )));
    }

    let thread_events = events.clone();
    std::thread::Builder::new()
        .name("tsukimi-mpv-events".to_string())
        .spawn(move || event_loop(client, thread_events, wake))
        .map_err(|err| PlayerError::Init(format!("cannot spawn the mpv event thread: {err}")))?;

    Ok(())
}

fn log_level_name(level: LogLevel) -> &'static str {
    use libmpv2::mpv_log_level as raw;
    if level == raw::Fatal {
        "fatal"
    } else if level == raw::Error {
        "error"
    } else if level == raw::Warn {
        "warn"
    } else if level == raw::Info {
        "info"
    } else if level == raw::V {
        "v"
    } else if level == raw::Debug {
        "debug"
    } else if level == raw::Trace {
        "trace"
    } else {
        "no"
    }
}

/// Body of the event thread. Owns the child `Mpv` handle for its lifetime.
/// Reports the decoder mpv actually selected for the file that just loaded.
///
/// `hwdec-current` is mpv's answer, not ours: it is `no` when the requested
/// hardware decoder did not initialise and mpv fell back to software. That
/// distinction is invisible from the options alone, so it is logged per file
/// rather than once at startup — a stream can be undecodable in hardware while
/// the next one is not (10-bit HEVC on an older GPU, for instance).
fn report_decode_path(client: &Mpv) {
    let hwdec = client
        .get_property::<String>("hwdec-current")
        .ok()
        .filter(|value| !value.is_empty());
    let decoder = client
        .get_property::<String>("video-decoder")
        .ok()
        .filter(|value| !value.is_empty());

    match hwdec.as_deref() {
        // No video track at all: an audio item, nothing to report.
        None if decoder.is_none() => {}
        Some("no") => tracing::warn!(
            target: "tsukimi::mpv",
            decoder = decoder.as_deref().unwrap_or("unknown"),
            "hardware decoding unavailable for this stream; using software decode"
        ),
        Some(hwdec) => tracing::info!(
            target: "tsukimi::mpv",
            hwdec,
            decoder = decoder.as_deref().unwrap_or("unknown"),
            "hardware decoding active"
        ),
        None => tracing::info!(
            target: "tsukimi::mpv",
            decoder = decoder.as_deref().unwrap_or("unknown"),
            "video decode path selected"
        ),
    }
}

fn event_loop(client: Mpv, events: flume::Sender<PlayerEvent>, wake: Arc<WakeSignal>) {
    let mut video_size = None;
    // Whether `hwdec-current` has been reported for the current file.
    let mut decode_reported = true;

    loop {
        // Block for a while, but not forever, so a parent-side disconnect is
        // noticed even when mpv is idle and quiet.
        let Some(event) = client.wait_event(0.5) else {
            if events.is_disconnected() {
                break;
            }
            continue;
        };

        let event = match event {
            Ok(event) => event,
            Err(err) => {
                // A malformed event payload is not fatal to the session.
                tracing::debug!(target: "tsukimi::mpv", %err, "dropping malformed mpv event");
                continue;
            }
        };

        let mapped = match event {
            Event::FileLoaded => {
                let duration = client.get_property::<f64>("duration").ok();
                // Re-read the size now that the video track exists.
                video_size = video_size_now(&client);
                let tracks = read_tracks(&client);
                let _ = events.send(PlayerEvent::TracksChanged(tracks));
                if let Some((width, height)) = video_size {
                    let _ = events.send(PlayerEvent::VideoSizeChanged { width, height });
                }
                // mpv has not selected a decoder yet at `FileLoaded`; the decode
                // path is reported from `PlaybackRestart` instead, once the first
                // frame is actually being produced.
                decode_reported = false;
                PlayerEvent::FileLoaded { duration }
            }
            Event::EndFile(reason) => {
                video_size = None;
                // `EndFile` itself carries mpv's error text only inside the raw
                // event, which `libmpv2` drops; `wait_event` surfaces it by
                // returning `Err` instead (handled above). So an `EndFile` that
                // arrives here with `Error` has no message to attach.
                PlayerEvent::EndFile {
                    reason: EndReason::from_raw(reason),
                    error: None,
                }
            }
            Event::PlaybackRestart => {
                if !decode_reported && video_size.is_some() {
                    report_decode_path(&client);
                    decode_reported = true;
                }
                PlayerEvent::PlaybackRestart
            }
            Event::Seek => PlayerEvent::Seeking(true),
            Event::VideoReconfig => {
                let current = video_size_now(&client);
                if current != video_size {
                    video_size = current;
                    if let Some((width, height)) = current {
                        let _ = events.send(PlayerEvent::TracksChanged(read_tracks(&client)));
                        PlayerEvent::VideoSizeChanged { width, height }
                    } else {
                        PlayerEvent::TracksChanged(read_tracks(&client))
                    }
                } else {
                    PlayerEvent::TracksChanged(read_tracks(&client))
                }
            }
            Event::AudioReconfig => PlayerEvent::TracksChanged(read_tracks(&client)),
            Event::PropertyChange { name, change, .. } => {
                let change = match (name, change) {
                    ("time-pos", PropertyData::Double(value)) => {
                        PropertyChange::Position(Some(value))
                    }
                    ("time-pos", PropertyData::None) => PropertyChange::Position(None),
                    ("duration", PropertyData::Double(value)) => {
                        PropertyChange::Duration(Some(value))
                    }
                    ("duration", PropertyData::None) => PropertyChange::Duration(None),
                    ("pause", PropertyData::Flag(value)) => PropertyChange::Paused(value),
                    ("volume", PropertyData::Double(value)) => PropertyChange::Volume(value),
                    ("mute", PropertyData::Flag(value)) => PropertyChange::Muted(value),
                    ("speed", PropertyData::Double(value)) => PropertyChange::Speed(value),
                    ("paused-for-cache", PropertyData::Flag(value)) => {
                        PropertyChange::PausedForCache(value)
                    }
                    // Unavailable means "not at the end" and "cache unknown", so
                    // both states clear rather than being dropped as stale.
                    ("eof-reached", PropertyData::Flag(value)) => PropertyChange::EofReached(value),
                    ("eof-reached", PropertyData::None) => PropertyChange::EofReached(false),
                    ("demuxer-cache-time", PropertyData::Double(value)) => {
                        PropertyChange::CacheTime(Some(value))
                    }
                    ("demuxer-cache-time", PropertyData::None) => PropertyChange::CacheTime(None),
                    // Any other name/format pairing is not something we asked for.
                    _ => continue,
                };
                PlayerEvent::Property(change)
            }
            Event::LogMessage {
                prefix,
                text,
                log_level,
                ..
            } => PlayerEvent::Log {
                prefix: prefix.to_string(),
                level: log_level,
                // mpv's own messages can quote the URL it failed to open, token
                // and all, so the text is scrubbed before it leaves the thread.
                text: redact_urls(text),
            },
            Event::QueueOverflow => PlayerEvent::QueueOverflow,
            Event::Shutdown => {
                let _ = events.send(PlayerEvent::Shutdown);
                break;
            }
            // Deprecated and client messages carry nothing the UI acts on.
            Event::ClientMessage(_) | Event::Deprecated(_) => continue,
            Event::StartFile
            | Event::GetPropertyReply { .. }
            | Event::SetPropertyReply(_)
            | Event::CommandReply(_) => continue,
        };

        if events.send(mapped).is_err() {
            // The UI dropped the receiver; stop pumping.
            break;
        }
        // A wake per forwarded event is fine: the channel holds one token and
        // the UI drains the queue, so a burst collapses into one repaint.
        wake.raise(WakeSignal::EVENTS);
    }
}

fn video_size_now(client: &Mpv) -> Option<(u32, u32)> {
    video_size(client)
}

/// A URL with everything that can carry a credential removed.
///
/// Stream URLs put the server's authorization token in the query (`?api_key=`,
/// `?token=`) and occasionally in the user-info part (`user:pass@host`). Errors
/// from a failed load are logged and rendered in the player, so neither may ride
/// along: scheme, host and path are kept, because that is what identifies the
/// failure without leaking the credential.
fn redact_url(url: &str) -> String {
    let without_query = url.split(['?', '#']).next().unwrap_or_default();
    match without_query.split_once("://") {
        Some((scheme, rest)) => {
            let host = rest.rsplit_once('@').map_or(rest, |(_, host)| host);
            format!("{scheme}://{host}")
        }
        None => without_query.to_string(),
    }
}

/// Replaces every `http`/`https` URL in a free-form message with its redacted
/// form.
///
/// mpv quotes the URL it failed to open in its own log messages, which are
/// forwarded as [`PlayerEvent::Log`]; scrubbing the whole message catches those
/// as well as the messages this crate builds itself.
fn redact_urls(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    loop {
        let next = ["https://", "http://"]
            .iter()
            .filter_map(|scheme| rest.find(scheme))
            .min();
        let Some(offset) = next else {
            out.push_str(rest);
            return out;
        };
        // `https://` never contains `http://`, so whichever matched is the
        // longer if it starts with `https`.
        let scheme_len = if rest[offset..].starts_with("https://") {
            8
        } else {
            7
        };
        let start = offset + scheme_len;
        // A URL ends at whitespace or at the punctuation that surrounds it in a
        // sentence (`open (https://host/path) failed`).
        let end = rest[start..]
            .find(|c: char| {
                c.is_whitespace() || matches!(c, '"' | '\'' | '<' | '>' | ')' | ']' | '}' | '|')
            })
            .map_or(rest.len(), |index| start + index);
        out.push_str(&rest[..offset]);
        out.push_str(&redact_url(&rest[offset..end]));
        rest = &rest[end..];
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_query_token_is_removed_from_a_url() {
        assert_eq!(
            redact_url("https://jf.example.com/Videos/1/stream?api_key=secret&x=1"),
            "https://jf.example.com/Videos/1/stream"
        );
        assert_eq!(
            redact_url("http://host:8096/a/b.mkv?token=abc#frag"),
            "http://host:8096/a/b.mkv"
        );
    }

    #[test]
    fn user_info_credentials_are_removed() {
        assert_eq!(
            redact_url("https://user:pass@host/path?api_key=secret"),
            "https://host/path"
        );
    }

    #[test]
    fn a_url_free_message_is_unchanged() {
        assert_eq!(
            redact_urls("loading failed: invalid data"),
            "loading failed: invalid data"
        );
        assert_eq!(redact_urls(""), "");
    }

    #[test]
    fn every_url_in_a_message_is_redacted() {
        assert_eq!(
            redact_urls("open https://a/x?api_key=1 failed; tried http://b/y?t=2 too"),
            "open https://a/x failed; tried http://b/y too"
        );
    }

    #[test]
    fn punctuation_around_a_url_is_kept() {
        assert_eq!(
            redact_urls("open (https://host/path?api_key=secret) failed"),
            "open (https://host/path) failed"
        );
    }

    #[test]
    fn repeated_redaction_terminates() {
        let message = "https://a?x=1 https://b?y=2 http://c?z=3";
        assert_eq!(redact_urls(message), "https://a https://b http://c");
    }

    /// The render callback only sets bits, so a burst must collapse into one set
    /// of reasons and a second read must see nothing.
    #[test]
    fn wake_reasons_coalesce_and_clear() {
        let wake = WakeSignal::new();
        wake.raise(WakeSignal::FRAME);
        wake.raise(WakeSignal::FRAME);
        wake.raise(WakeSignal::EVENTS);

        let reasons = wake.take();
        assert!(reasons.frame, "a frame callback is reported once");
        assert!(reasons.events);
        assert!(!reasons.repaint);
        assert!(wake.take().is_empty(), "reading clears the set");

        wake.raise(WakeSignal::REPAINT);
        assert_eq!(
            wake.take(),
            WakeReasons {
                events: false,
                frame: false,
                repaint: true,
            }
        );
    }
}

use std::ffi::CString;
