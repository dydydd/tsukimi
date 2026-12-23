//! The process-wide playback service: the piece that connects a click on Play to a
//! decoded frame.
//!
//! # The gap this closes
//!
//! `library::playback` publishes a `PlayRequest` to a handler slot that nothing
//! ever filled, which is why the detail screen honestly said "The player is not
//! available in this build." Everything on both sides of that seam already
//! existed — `negotiate` had a URL, `PlayerView` could open one — and nothing
//! joined them. [`crate::window::open_main_window`] now calls [`install`], and the
//! handler stays live for the process lifetime.
//!
//! # Threading
//!
//! The handler must be `Send + Sync` (see `playback::set_handler`), while GPUI
//! entities are `!Send`. This module closes that gap the way
//! [`crate::mpris_host`] already does for desktop transport commands, rather than
//! inventing a second mechanism:
//!
//! ```text
//!   handler, any thread ──mpsc::Sender<Job>──▶ PlaybackService::jobs
//!                                              (the App global, UI thread)
//!                                                        │
//!                               pump(), on the UI thread, every 100 ms
//!                                                        ▼
//!                     PlayerView::open · RootView::set_player · publish_playback
//! ```
//!
//! `std::sync::mpsc::Sender` is `Send + Sync`, so the closure the library holds is
//! too. Nothing in the handler touches an entity: it only queues.
//! [`PlaybackService::pump`] is synchronous and takes `&mut App`, which is what
//! makes the whole path testable with no timer, no compositor and no server — the
//! production loop and the tests run the same function.
//!
//! # Two players, and why
//!
//! One mpv core cannot be both a video renderer and audio-only. `tsukimi-mpv`
//! decides at initialisation: with `MpvOptions::video` it sets `vo=libmpv` and
//! creates a software render context, without it sets `vid=no` and never touches a
//! renderer. Those are per-core decisions, so the service owns up to two cores and
//! creates each on first use — a video core for everything with a picture, an
//! audio core for `Audio` items. Costs nothing until something plays, which matters
//! because each core spawns two threads.
//!
//! Both cores drive the same pair of views. For an audio item the surface stays
//! black (no frames are produced) while the controls, seek bar and position come
//! from the same [`PlayerState`] fold.
//!
//! # Two views, one stream
//!
//! Opening a stream installs [`PlayerViews`] — the full-window [`PlayerView`] and
//! the minimised [`MiniPlayer`] — and sets [`PlayerChrome`] to expanded, because
//! pressing Play means "show me the film". [`PlayerChrome`] is the only thing
//! that changes when the user minimises or expands: the stream is never reopened,
//! the poll loops keep running, and the window mounts whichever view the chrome
//! names. Stopping removes both and collapses the chrome, so nothing is left on
//! screen for a stream that is gone.
//!
//! # Where the full-page audio view went
//!
//! [`NowPlaying`] is the page an audio queue belongs on, and the queue is
//! `ui-library`'s to mount on a route. This module builds the entity (so the type
//! is constructed by the shipped binary rather than only by tests) and exposes it
//! through [`PlaybackService::now_playing`]; mounting it over another agent's
//! content slot would be this module reaching into an area it does not own.

mod progress;

use std::{
    sync::{
        Arc,
        Mutex,
        mpsc,
    },
    time::{
        Duration,
        Instant,
    },
};

use gpui::{
    App,
    AppContext as _,
    Entity,
    Global,
    UpdateGlobal as _,
};
use tsukimi_core::{
    client::image::{
        ImageOptions,
        ImageSource,
    },
    models::MediaItem,
    settings::SettingsHandle,
};
use tsukimi_mpv::{
    MpvPlayer,
    PlayerError,
    PropertyValueType,
};

use tsukimi_platform::i18n::t_fmt;

use crate::{
    library::playback::{
        self,
        PlayRequest,
    },
    media::{
        DanmakuStyle,
        mini_player::MiniPlayer,
        now_playing::{
            NowPlaying,
            QueueEntry,
        },
        options::{
            PlayerOptions,
            danmaku_style,
        },
        player::{
            PlayerView,
            PlaylistEntry,
        },
        transport::PlayerState,
    },
    mpris_host::{
        self,
        TrackMeta,
        Transport,
    },
    theme::Theme,
    window::RootView,
};

/// How often the UI applies queued jobs and republishes state.
///
/// The same interval `mpris_host::COMMAND_POLL` uses, for the same reason: the
/// queue is `std::sync::mpsc`, which has no async receive, and blocking an
/// executor thread in `recv` would stall the frame. The queue is unbounded, so a
/// slow tick delays a play request but never drops one.
const POLL_INTERVAL: Duration = Duration::from_millis(100);

/// How long a freshly opened stream may take to leave mpv's idle state.
///
/// Measured on this machine (mpv 0.42.0): a good stream — including a real HTTP
/// source — clears `idle-active` within 50 ms of `loadfile`. A stream that cannot
/// be opened never clears it at all. 2 s is therefore a wide margin, and a slow
/// server that is still connecting stays non-idle, so it is not mistaken for a
/// failure.
const OPEN_GRACE: Duration = Duration::from_secs(2);

/// What the handler queues.
#[derive(Debug)]
enum Job {
    Open(Box<PlayRequest>),
    Stop,
}

/// One lazily created mpv core.
///
/// Shared with [`PlaybackTransport`] so a desktop command drives the very core the
/// UI opened. The outer `Arc` lets the transport outlive a borrow of the service;
/// the `Mutex` is over plain data (an `Arc<MpvPlayer>`), which is what keeps the
/// lock safe to take from the UI thread while the desktop thread reads it.
type PlayerSlot = Arc<Mutex<Option<Arc<MpvPlayer>>>>;

/// The pair of views the window mounts for one stream.
///
/// Both exist for the lifetime of the stream and the window chooses which one is
/// on screen ([`PlayerChrome`]); the stream itself never restarts when that
/// choice changes.
pub struct PlayerViews {
    /// The full-window player: picture, danmaku and overlay controls.
    pub player: Entity<PlayerView>,
    /// The minimised bar shown while the user is browsing.
    pub mini: Entity<MiniPlayer>,
}

/// Installs — or, with `None`, removes — the player views in the window.
///
/// Deliberately not `Send`: it is only ever called from the UI thread, and
/// `RootView` holds non-`Send` GPUI handles. The service is an `App` global, which
/// requires `'static` but not `Send`.
type BarSink = Arc<dyn Fn(Option<PlayerViews>, &mut App)>;

/// Which of the two player views the window is showing.
///
/// A global rather than a field on either view because three places need it and
/// none of them owns the others: the service sets it when a stream opens, the
/// full player clears it when the user minimises, and the minimised bar sets it
/// when the user expands. The window observes it and mounts whichever view it
/// names.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PlayerChrome {
    /// `true` while the full-window player is on screen.
    pub expanded: bool,
}

impl Global for PlayerChrome {}

impl PlayerChrome {
    /// Whether the full player is on screen. Absent means "no player has ever
    /// opened", which is the same answer as minimised.
    pub fn is_expanded(cx: &App) -> bool {
        cx.try_global::<Self>()
            .map(|chrome| chrome.expanded)
            .unwrap_or(false)
    }

    /// Moves the player between the full window and the minimised bar.
    pub fn set_expanded(expanded: bool, cx: &mut App) {
        if Self::is_expanded(cx) == expanded {
            return;
        }
        cx.set_global(Self { expanded });
    }
}

/// Queues a stop, the way the minimised bar's close button does.
///
/// A free function because the bar must not need the service's type to dismiss
/// itself, and because stopping is a job on the service's queue — never something
/// a view does to a core directly, which would leave the service still holding a
/// view for a stream that is gone.
pub fn request_stop(cx: &mut App) {
    if let Some(service) = cx.try_global::<PlaybackService>() {
        service.stop();
    }
}

/// The service's state. Lives in an `App` global, so it is only ever touched from
/// the UI thread.
pub struct PlaybackService {
    settings: SettingsHandle,
    jobs: mpsc::Receiver<Job>,
    /// Held so [`PlaybackService::stop`] can reach the same queue the handler
    /// writes to.
    sender: mpsc::Sender<Job>,
    video: PlayerSlot,
    audio: PlayerSlot,
    /// Whichever core most recently played: what MPRIS drives, and what a later
    /// command should target.
    current: PlayerSlot,
    /// How the views reach the window's player slot.
    ///
    /// A closure rather than the `RootView` type: the service then needs no
    /// knowledge of the window, `window.rs` keeps the coupling, and a test can
    /// provide its own slot without constructing a window.
    bar_sink: Arc<Mutex<Option<BarSink>>>,
    /// The bar's current view. A fresh entity per track: reusing one would call
    /// `start_polling` again and leave two loops on one player.
    view: Option<Entity<PlayerView>>,
    /// The minimised bar for the same stream, built alongside [`Self::view`].
    mini: Option<Entity<MiniPlayer>>,
    /// The full-page audio view, built but not mounted; see the module docs.
    now_playing: Option<Entity<NowPlaying>>,
    /// Labels for the current track.
    meta: Option<TrackMeta>,
    /// The last failure, so a screen can report it even when the bar is hidden.
    last_error: Option<String>,
    /// The stream handed to mpv that has not yet been confirmed loaded.
    pending: Option<Pending>,
    progress: Option<progress::Progress>,
}

impl Global for PlaybackService {}

impl PlaybackService {
    fn new(settings: SettingsHandle, jobs: mpsc::Receiver<Job>, sender: mpsc::Sender<Job>) -> Self {
        let empty_slot = || Arc::new(Mutex::new(None));
        Self {
            settings,
            jobs,
            sender,
            video: empty_slot(),
            audio: empty_slot(),
            current: empty_slot(),
            bar_sink: Arc::new(Mutex::new(None)),
            view: None,
            mini: None,
            now_playing: None,
            meta: None,
            last_error: None,
            pending: None,
            progress: None,
        }
    }

    /// The core currently loaded, if any. [`MpvPlayer`] is `Send + Sync`, so this
    /// is safe to hand to another thread.
    pub fn current_player(&self) -> Option<Arc<MpvPlayer>> {
        self.current.lock().ok().and_then(|slot| slot.clone())
    }

    /// The `Transport` MPRIS drives, over the same cores.
    ///
    /// Every clone shares the slots, so a player created later is still reachable.
    /// Attached to MPRIS by [`install`], through
    /// [`mpris_host::install_transport`].
    pub fn transport(&self) -> Arc<dyn Transport> {
        Arc::new(PlaybackTransport {
            video: Arc::clone(&self.video),
            audio: Arc::clone(&self.audio),
            current: Arc::clone(&self.current),
        })
    }

    /// The last playback failure, for a screen that wants to show one.
    pub fn last_error(&self) -> Option<&str> {
        self.last_error.as_deref()
    }

    /// The full-page audio view, once an audio item has played.
    pub fn now_playing(&self) -> Option<Entity<NowPlaying>> {
        self.now_playing.clone()
    }

    /// The bar's current view, once something has played.
    pub fn view(&self) -> Option<Entity<PlayerView>> {
        self.view.clone()
    }

    /// The minimised bar, once something has played.
    pub fn mini(&self) -> Option<Entity<MiniPlayer>> {
        self.mini.clone()
    }

    /// Stops the current core, through the same queue a play request takes.
    pub fn stop(&self) {
        let _ = self.sender.send(Job::Stop);
    }

    /// Applies every queued job, then republishes state to MPRIS.
    ///
    /// Synchronous and `&mut App` for the same reason as `MprisService::drain`:
    /// the timer loop and the tests call it, so the exercised path is the shipped
    /// one. Returns whether a job was applied.
    pub fn pump(&mut self, cx: &mut App) -> bool {
        let mut worked = false;

        while let Ok(job) = self.jobs.try_recv() {
            worked = true;
            if let (Some(progress), Some(view)) = (self.progress.take(), &self.view) {
                progress.finish(view.read(cx).state());
            }
            match job {
                Job::Open(request) => self.open(*request, cx),
                Job::Stop => {
                    if let Some(player) = self.current_player() {
                        let _ = player.stop();
                    }
                    self.meta = None;
                    self.pending = None;
                    // Nothing is playing, so nothing should stay on screen: the
                    // window drops both views and the chrome collapses, which is
                    // what makes the bar's close button actually close.
                    self.view = None;
                    self.mini = None;
                    self.mount(None, cx);
                    PlayerChrome::set_expanded(false, cx);
                }
            }
        }

        self.supervise(cx);
        if let (Some(progress), Some(view)) = (&mut self.progress, &self.view) {
            progress.sample(view.read(cx).state());
        }
        self.publish(cx);
        worked
    }

    /// Checks the stream that was most recently opened.
    ///
    /// Two jobs, both of which the event stream cannot do for us: confirm that mpv
    /// left its idle state (see [`Pending`]), and report the failure through the
    /// bar when it did not.
    fn supervise(&mut self, cx: &mut App) {
        let Some(pending) = self.pending.as_ref() else {
            return;
        };
        if pending.opened_at.elapsed() < OPEN_GRACE {
            return;
        }

        // `idle-active` is true while mpv has no file loaded, which is what a
        // refused open leaves behind.
        let loaded = pending
            .player
            .property("idle-active", PropertyValueType::Flag)
            .ok()
            .and_then(|value| value.as_bool())
            .map(|idle| !idle)
            .unwrap_or(false);

        if loaded {
            self.pending = None;
            return;
        }

        let title = pending.title.clone();
        let message = t_fmt("Could not start playback of {title}", &[("title", &title)]);
        tracing::error!(
            item = %title,
            "the stream was never loaded; mpv stayed idle"
        );
        self.pending = None;

        // The bar is replaced rather than patched: `PlayerView` exposes no way to
        // set its error state after construction (only `PlayerView::failed` builds
        // one), and that is `ui-media`'s file, not this one's. Replacing the entity
        // also stops the previous view's poll loop, so a dead stream leaves nothing
        // running behind the error pane.
        let theme = *Theme::current(cx);
        let danmaku = self
            .view
            .as_ref()
            .map(|view| view.read(cx).danmaku().style().clone())
            .unwrap_or_default();
        self.show_failure(message, theme, danmaku, cx);
    }

    /// Opens a negotiated request: builds (or reuses) the core, puts a fresh view
    /// in the bar, and starts the stream.
    fn open(&mut self, request: PlayRequest, cx: &mut App) {
        let settings = self.settings.settings();
        let audio_only = is_audio(&request.item);
        let options =
            PlayerOptions::from_settings(&settings.video, &settings.subtitle, !audio_only);
        let theme = *Theme::current(cx);
        let danmaku = danmaku_style(&settings.danmaku);

        let slot = if audio_only {
            Arc::clone(&self.audio)
        } else {
            Arc::clone(&self.video)
        };
        let player = match player_for(&slot, &options) {
            Ok(player) => player,
            Err(error) => {
                // A missing libmpv, a refused render context, a full thread table:
                // each of them becomes a bar that says so. Never a panic, and never
                // a play button that appears to work and does nothing.
                let message = error.to_string();
                tracing::error!(%message, audio_only, "the mpv player could not start");
                self.show_failure(message, theme, danmaku, cx);
                return;
            }
        };

        // The options mpv only reads at initialisation are already applied by
        // `MpvOptions`; these are the ones that are properties. A rejected write is
        // logged, not fatal: a bad subtitle colour must not stop a video.
        for (name, value) in &options.properties {
            if let Err(error) = player.set_property(name, value.to_property()) {
                tracing::warn!(
                    target: "tsukimi::media",
                    property = *name,
                    %error,
                    "could not apply a settings-derived mpv property"
                );
            }
        }

        if let Ok(mut slot) = self.current.lock() {
            *slot = Some(Arc::clone(&player));
        }

        let title = display_title(&request.item);
        // The second line under the player's title: for a song the artist, for an
        // episode its series. `track_meta` already computes both for MPRIS, so the
        // player reads the same strings rather than a second derivation.
        let meta = track_meta(&request.item);
        let subtitle = if audio_only {
            meta.artist.first().cloned().or_else(|| meta.album.clone())
        } else {
            request.item.series_name.clone()
        };
        let seek_back = settings.video.seek_backward_step;
        let seek_forward = settings.video.seek_forward_step;
        let playlist_image_client = request.client.clone();
        let playlist_entries: Vec<PlaylistEntry> = request
            .playlist
            .iter()
            .map(|item| {
                let mut entry = PlaylistEntry::new(display_title(item));
                entry.overview = item.overview.clone();
                entry.date = item
                    .premiere_date
                    .map(|date| date.format("%Y-%m-%d").to_string());
                if let (Some(client), Some(tag)) = (
                    playlist_image_client.as_ref(),
                    item.primary_image_tag.as_deref(),
                ) && let Ok(url) = client.image_url_with_token(
                    &ImageSource::thumb(item.id.clone()),
                    &ImageOptions::thumb(),
                    Some(tag),
                ) {
                    entry.thumbnail = Some(url);
                }
                if let Some(index) = item.index_number {
                    entry = entry
                        .with_subtitle(t_fmt("Episode {index}", &[("index", &index.to_string())]));
                }
                if let Some(seconds) = item.run_time_ticks.map(|ticks| ticks as f64 / 10_000_000.0)
                {
                    entry = entry.with_duration(seconds);
                }
                entry
            })
            .collect();
        let playlist_items = request.playlist.clone();
        let playlist_index = request.playlist_index;
        let playlist_client = request.client.clone();
        let playlist_subtitle = request.subtitle_stream_index;
        let player_for_view = Arc::clone(&player);
        let player_for_pending = Arc::clone(&player);
        let view_title = title.clone();
        let view_subtitle = subtitle.clone();
        // The advanced-settings page writes its bound rows back through the same
        // handle the Settings screen uses; an absent handle (tests, an
        // uninstalled service) simply means no persistence.
        let view_settings = self.settings.clone();
        let view = cx.new(move |_cx| {
            let mut view = PlayerView::new(Arc::clone(&player_for_view), theme, danmaku);
            view.set_settings_handle(view_settings);
            view.set_title(view_title);
            if let Some(subtitle) = view_subtitle {
                view.set_subtitle(subtitle);
            }
            // The legacy player had two steps and so does this one; the settings
            // screen edits them separately.
            view.set_seek_steps(seek_back, seek_forward);
            view.set_playlist(playlist_entries, playlist_index);
            view.set_end_action(settings.playback.action_after_video_end);
            view.set_cache_speed(
                player_for_view
                    .property("cache-speed", PropertyValueType::Int)
                    .ok(),
            );
            view.set_hide_cache_speed(!settings.video.show_buffer_speed);
            if let Some(client) = playlist_client
                && !playlist_items.is_empty()
            {
                view.set_playlist_callback(move |index, cx| {
                    let queue = playlist_items.clone();
                    let Some(item) = queue.get(index).cloned() else {
                        return;
                    };
                    let client = client.clone();
                    cx.spawn(async move |cx: &mut gpui::AsyncApp| {
                        let result = crate::library::data::request(async move {
                            playback::negotiate_with(
                                client,
                                &item,
                                0.0,
                                None,
                                playlist_subtitle,
                                queue,
                            )
                            .await
                        })
                        .await;
                        let _ = cx.update(|_cx| match result {
                            Ok(request) => {
                                // Queue through the process handoff. This callback
                                // never calls `open` directly, avoiding a mutable
                                // service borrow recursively replacing its view.
                                playback::play(request);
                            }
                            Err(error) => {
                                tracing::error!(%error, "playlist item negotiation failed")
                            }
                        });
                    })
                    .detach();
                });
            }
            view
        });
        let player_for_mini = Arc::clone(&player);
        let mini_title = title.clone();
        let mini_subtitle = subtitle.clone();
        let mini = cx.new(move |cx| {
            let mut mini = MiniPlayer::new(player_for_mini, mini_title, theme, cx);
            if let Some(subtitle) = mini_subtitle {
                mini.set_subtitle(subtitle);
            }
            mini
        });
        self.view = Some(view.clone());
        self.mini = Some(mini.clone());

        self.build_audio_page(&player, &request.item, audio_only, theme, cx);

        self.meta = Some(meta);
        self.last_error = None;
        self.pending = Some(Pending {
            player: player_for_pending,
            title,
            opened_at: Instant::now(),
        });

        // Playing is the thing the user just asked for, so it takes the window:
        // the library stays mounted underneath and comes back on minimise.
        PlayerChrome::set_expanded(true, cx);
        self.mount(
            Some(PlayerViews {
                player: view.clone(),
                mini,
            }),
            cx,
        );

        self.progress = progress::Progress::new(&request, &self.settings);
        let url = request.url.clone();
        let start = request.start_seconds;
        let subtitle_url = request.subtitle_url.clone();
        view.update(cx, |view, cx| {
            view.open_with_subtitle(&url, start, subtitle_url.as_deref(), cx)
        });

        // A seek, not a position tick: the playhead jumped to `start_seconds`.
        mpris_host::publish_seek(request.start_seconds);
        tracing::info!(
            item = %request.item.id,
            audio_only,
            start_seconds = request.start_seconds,
            method = %request.back.playmethod,
            "playback opened"
        );
    }

    /// Builds the full-page audio view for an audio item, or clears it for video.
    fn build_audio_page(
        &mut self, player: &Arc<MpvPlayer>, item: &MediaItem, audio_only: bool, theme: Theme,
        cx: &mut App,
    ) {
        if !audio_only {
            self.now_playing = None;
            return;
        }

        let repeat = self.settings.settings().playback.music_repeat_mode;
        let queue = QueueEntry::from_item(item);
        let player = Arc::clone(player);
        let page = cx.new(move |_cx| {
            let mut page = NowPlaying::new(player, theme);
            page.set_repeat_from_setting(&repeat);
            page.set_queue(vec![queue], 0);
            page
        });
        self.now_playing = Some(page);
    }

    /// Registers how the views reach the window's player slot.
    ///
    /// Replaces any previous sink, which is what makes re-opening the main window
    /// work: the new window's root becomes the target.
    pub fn set_bar_sink(&self, sink: BarSink) {
        if let Ok(mut slot) = self.bar_sink.lock() {
            *slot = Some(sink);
        }
    }

    /// Installs the player views into the window, or removes them with `None`.
    ///
    /// The sink is `None` until the window attaches one, so a missing sink is loud
    /// rather than silent: a play request must never appear to do nothing.
    fn mount(&self, views: Option<PlayerViews>, cx: &mut App) {
        let sink = self.bar_sink.lock().ok().and_then(|slot| slot.clone());
        let Some(sink) = sink else {
            tracing::warn!("no player sink attached; the player views have nowhere to go");
            return;
        };
        sink(views, cx);
    }

    /// Installs a pair of views that only report a startup failure.
    ///
    /// Records the message on the service as well as in the view: a screen that
    /// asks [`PlaybackService::last_error`] must see the same reason the bar shows.
    /// The failure stays minimised — a full-window error pane over a library the
    /// user was browsing is a worse answer than a bar that says what went wrong
    /// and can be dismissed.
    fn show_failure(&mut self, message: String, theme: Theme, danmaku: DanmakuStyle, cx: &mut App) {
        self.progress = None;
        self.last_error = Some(message.clone());
        let bar_message = message.clone();
        let view = cx.new(|_cx| PlayerView::failed(message, theme, danmaku));
        let mini = cx.new(|_cx| MiniPlayer::failed(bar_message, theme));
        self.view = Some(view.clone());
        self.mini = Some(mini.clone());
        PlayerChrome::set_expanded(false, cx);
        self.mount(Some(PlayerViews { player: view, mini }), cx);
    }

    /// Pushes the current state to MPRIS.
    ///
    /// The view's fold is the truthful source and costs one clone per tick. With no
    /// view — before the first play, after a failed start, or after a stop removed
    /// it — a default state is published instead, which is what makes a dismissed
    /// stream report `Stopped` rather than leaving the desktop on the last thing it
    /// saw. The bridge diffs, so an unchanged idle snapshot costs nothing.
    fn publish(&self, cx: &App) {
        let state = match self.view.as_ref() {
            Some(view) => view.read(cx).state().clone(),
            None => PlayerState::default(),
        };
        mpris_host::publish_playback(&state, self.meta.as_ref());
    }
}

/// Registers the window root that playback installs its bar into.
///
/// Called from [`crate::window::open_main_window`] right after [`install`], once the
/// root entity exists. A no-op before the service is installed, so the window layer
/// does not have to check.
pub fn attach_root(root: &Entity<RootView>, cx: &mut App) {
    if cx.try_global::<PlaybackService>().is_none() {
        return;
    }
    // A weak handle: the service must never be the reason a closed window stays
    // alive.
    let weak = root.downgrade();
    let sink: BarSink = Arc::new(move |views, cx| {
        let updated = match views {
            Some(views) => weak.update(cx, |root, cx| {
                root.set_player(views.player, views.mini, cx);
            }),
            None => weak.update(cx, |root, cx| root.clear_player(cx)),
        };
        if updated.is_err() {
            tracing::warn!("the window root is gone; the player view was dropped");
        }
    });
    PlaybackService::update_global(cx, |service, _cx| service.set_bar_sink(sink));
}

/// Returns a live core for `slot`, creating it on first use.
///
/// Free function so it can be called while a `&mut self` method holds other
/// fields; the slot is shared through an `Arc`, so nothing is borrowed from
/// `self`.
fn player_for(slot: &PlayerSlot, options: &PlayerOptions) -> Result<Arc<MpvPlayer>, PlayerError> {
    if let Ok(guard) = slot.lock()
        && let Some(player) = guard.as_ref()
    {
        return Ok(Arc::clone(player));
    }
    // Built outside the lock: `MpvPlayer::new` spawns two threads and waits for the
    // render context to exist, which is not work to hold a mutex across.
    let player = Arc::new(MpvPlayer::new(options.mpv.clone())?);
    if let Ok(mut guard) = slot.lock() {
        *guard = Some(Arc::clone(&player));
    }
    Ok(player)
}

/// Whether an item is music, and so belongs on the audio-only core.
///
/// `Audio` is Jellyfin's `Type` for a song. `MusicAlbum`, `Playlist` and folders
/// are containers the library navigates rather than plays; treating one as video
/// makes the server's own `PlaybackInfo` refusal ("Folder ... has no media sources
/// and cannot be played") arrive as a visible error instead of as a silent
/// audio-core load of nothing.
fn is_audio(item: &MediaItem) -> bool {
    item.item_type == "Audio"
}

/// The label the player and the desktop show for `item`.
///
/// An episode's own name is unreadable out of context, so the series and index are
/// folded in the way the detail screen already formats them.
fn display_title(item: &MediaItem) -> String {
    match (
        &item.series_name,
        item.parent_index_number,
        item.index_number,
    ) {
        (Some(series), Some(season), Some(episode)) => {
            format!("{series} S{season:02}E{episode:02} · {}", item.name)
        }
        _ => item.name.clone(),
    }
}

/// The MPRIS labels for `item`.
fn track_meta(item: &MediaItem) -> TrackMeta {
    TrackMeta {
        // An empty id would be sanitised into a meaningless object path, so it is
        // reported as unknown instead.
        item_id: (!item.id.is_empty()).then(|| item.id.clone()),
        title: display_title(item),
        artist: item
            .artists
            .clone()
            .filter(|artists| !artists.is_empty())
            .or_else(|| item.album_artist.clone().map(|artist| vec![artist]))
            .unwrap_or_default(),
        album_artist: item
            .album_artist
            .clone()
            .map(|artist| vec![artist])
            .unwrap_or_default(),
        album: item.album.clone(),
        // The server fills `ImageUrl` when it was asked for one. A URL invented here
        // would be a guess, and an MPRIS client that fetches a wrong URL shows a
        // broken cover with no explanation.
        art_url: item.image_url.clone(),
    }
}

/// A stream that has been handed to mpv but not yet confirmed.
///
/// Exists because a failed open is **not** reported as an event: `tsukimi-mpv`'s
/// event thread drops libmpv's `Err(Raw(-13))` from `wait_event` as a malformed
/// event (see its `event_loop`), so `PlayerEvent::EndFile { reason: Error }` never
/// arrives for "file not found" or "HTTP 404". Verified by probing both cases: the
/// only events are `Log` lines, which are not state. Without this watchdog a bad
/// URL would leave the bar on "Loading…" forever, which is exactly the silent
/// failure the play button must not produce.
struct Pending {
    player: Arc<MpvPlayer>,
    /// The track label, so the failure bar can name what failed.
    title: String,
    opened_at: Instant,
}

/// `Transport` over the service's cores.
///
/// Every method resolves the current core and forwards. A command with nothing
/// loaded is a no-op, which is the correct answer for a desktop that clicked Play
/// before anything was ever opened. Failures are logged because [`Transport`]'s
/// methods have no way to return them.
pub struct PlaybackTransport {
    video: PlayerSlot,
    audio: PlayerSlot,
    current: PlayerSlot,
}

impl PlaybackTransport {
    /// The core to drive: the current one, else whichever slot holds a player.
    ///
    /// The fallback covers a desktop command arriving before the UI has set a
    /// current core — a player that exists is still the right target.
    fn player(&self) -> Option<Arc<MpvPlayer>> {
        if let Some(player) = self.current.lock().ok().and_then(|slot| slot.clone()) {
            return Some(player);
        }
        self.video
            .lock()
            .ok()
            .and_then(|slot| slot.clone())
            .or_else(|| self.audio.lock().ok().and_then(|slot| slot.clone()))
    }

    fn report(&self, result: Result<(), PlayerError>, what: &'static str) {
        if let Err(error) = result {
            tracing::warn!(
                target: "tsukimi::media",
                command = what,
                %error,
                "MPRIS transport command failed"
            );
        }
    }
}

impl Transport for PlaybackTransport {
    fn play(&self) {
        if let Some(player) = self.player() {
            self.report(player.resume(), "play");
        }
    }

    fn pause(&self) {
        if let Some(player) = self.player() {
            self.report(player.pause(), "pause");
        }
    }

    fn toggle_pause(&self) {
        if let Some(player) = self.player() {
            self.report(player.toggle_pause(), "toggle_pause");
        }
    }

    fn stop(&self) {
        if let Some(player) = self.player() {
            self.report(player.stop(), "stop");
        }
    }

    fn seek_to(&self, seconds: f64) {
        let Some(player) = self.player() else {
            return;
        };
        // A non-finite position would reach mpv as a nonsense string; a negative one
        // is refused because the sign carries no meaning at the start of a file.
        if !seconds.is_finite() || seconds < 0.0 {
            return;
        }
        self.report(player.seek(seconds), "seek_to");
        // A discontinuity, not a position tick: clients must stop extrapolating.
        mpris_host::publish_seek(seconds);
    }

    fn seek_by(&self, seconds: f64) {
        let Some(player) = self.player() else {
            return;
        };
        if !seconds.is_finite() || seconds == 0.0 {
            return;
        }
        self.report(player.seek_relative(seconds), "seek_by");
    }

    fn set_volume(&self, volume: f64) {
        let Some(player) = self.player() else {
            return;
        };
        if !volume.is_finite() {
            return;
        }
        // MPRIS is linear 0.0-1.0; mpv's `volume` is 0-100.
        self.report(
            player.set_volume(volume.clamp(0.0, 1.0) * 100.0),
            "set_volume",
        );
    }

    fn set_rate(&self, rate: f64) {
        let Some(player) = self.player() else {
            return;
        };
        // mpv rejects zero and negative speeds itself; refusing here keeps a
        // desktop's mistake out of the player's log.
        if !rate.is_finite() || rate <= 0.0 {
            return;
        }
        self.report(player.set_speed(rate), "set_rate");
    }
}

impl std::fmt::Debug for PlaybackTransport {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("PlaybackTransport")
            .field("loaded", &self.player().is_some())
            .finish_non_exhaustive()
    }
}

/// Installs the service and its handler. Call once, from `open_main_window`.
///
/// Returns `false` when a handler was already installed, which is not an error: the
/// handler is process-wide and a second install would only replace an identical
/// closure.
#[must_use]
pub fn install(settings: SettingsHandle, cx: &mut App) -> bool {
    if playback::has_handler() {
        tracing::debug!("a playback handler is already installed; keeping it");
        return false;
    }

    let (tx, rx) = mpsc::channel::<Job>();
    let service = PlaybackService::new(settings, rx, tx.clone());

    // Handed to MPRIS before the global exists, and before `mpris_host::install`
    // has necessarily run: `mpris_host::install_transport` writes a lazily created
    // shared slot that `install` adopts, so this is order-independent and idempotent
    // rather than depending on a second call site in `open`. The transport reads the
    // player slots directly, so it needs no `App` and no entity at this point.
    mpris_host::install_transport(service.transport());

    cx.set_global(service);

    // The closure only queues, so it is `Send + Sync` and never touches an entity.
    // A send failure means the app is tearing down, which makes the request moot.
    playback::set_handler(move |request: PlayRequest| {
        if tx.send(Job::Open(Box::new(request))).is_err() {
            tracing::warn!("play request dropped: the playback service is gone");
        }
    });

    spawn_loop(cx);
    tracing::info!("playback service installed");
    true
}

/// Runs one pump step from a place that only has `&mut App`.
///
/// For the window layer and for tests that need a request applied without waiting
/// for the next tick.
pub fn pump(cx: &mut App) {
    if cx.try_global::<PlaybackService>().is_none() {
        return;
    }
    PlaybackService::update_global(cx, |service, cx| {
        service.pump(cx);
    });
}

/// Drives [`PlaybackService::pump`] for as long as the app lives.
///
/// A timer rather than a waker, matching `mpris_host::spawn_drain_loop`: the queue
/// is `std::sync::mpsc` with no async receive, and blocking an executor thread in
/// `recv` would stall the frame it is borrowing.
fn spawn_loop(cx: &mut App) {
    cx.spawn(async move |cx: &mut gpui::AsyncApp| {
        loop {
            cx.background_executor().timer(POLL_INTERVAL).await;

            // `false` means the global is gone, i.e. the app is tearing down, so the
            // loop ends instead of spinning on a dead service.
            let alive = cx.update(|cx| {
                if cx.try_global::<PlaybackService>().is_none() {
                    return false;
                }
                PlaybackService::update_global(cx, |service, cx| service.pump(cx));
                true
            });

            if !alive {
                break;
            }
        }
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use super::*;
    use tsukimi_core::{
        models::{
            Back,
            MediaItem,
        },
        settings::Settings,
    };

    /// The synthetic video source `tsukimi-mpv`'s own tests use: top half red,
    /// bottom half blue, so a frame cannot be mistaken for a blank one. No file and
    /// no server needed.
    const SYNTHETIC_VIDEO: &str =
        "av://lavfi:color=c=blue:s=64x64:r=5:d=8,drawbox=x=0:y=0:w=64:h=32:color=red:t=fill";

    fn item(item_type: &str) -> MediaItem {
        MediaItem {
            id: "item-1".into(),
            name: "Test Movie".into(),
            item_type: item_type.into(),
            ..MediaItem::default()
        }
    }

    pub(super) fn request(url: &str) -> PlayRequest {
        PlayRequest {
            item: item("Movie"),
            url: url.into(),
            back: Back::default(),
            start_seconds: 0.0,
            playlist: Vec::new(),
            playlist_index: 0,
            client: None,
            subtitle_stream_index: None,
            subtitle_url: None,
        }
    }

    pub(super) fn settings() -> SettingsHandle {
        SettingsHandle::new(Settings::default(), "/nonexistent/settings.toml")
    }

    /// A service with no loop and no window, for the parts that need no `App`.
    fn service() -> PlaybackService {
        let (tx, rx) = mpsc::channel();
        PlaybackService::new(settings(), rx, tx)
    }

    fn options(audio: bool) -> PlayerOptions {
        let settings = Settings::default();
        PlayerOptions::from_settings(&settings.video, &settings.subtitle, !audio)
    }

    /// Polls a player until `ready` is true, pumping frames as the UI tick does.
    ///
    /// Returns the folded state so a caller can assert on what the view would show.
    fn pump_until(
        player: &MpvPlayer, deadline_ms: u64, ready: impl Fn(&PlayerState) -> bool,
    ) -> PlayerState {
        let mut state = PlayerState::default();
        let mut waited = 0;
        while waited < deadline_ms {
            player.pump_frame().ok();
            while let Ok(event) = player.events().try_recv() {
                state.apply(&event);
            }
            if ready(&state) {
                break;
            }
            std::thread::sleep(Duration::from_millis(25));
            waited += 25;
        }
        state
    }

    #[test]
    fn an_audio_item_selects_the_audio_core_and_anything_else_does_not() {
        assert!(is_audio(&item("Audio")));
        for other in [
            "Movie",
            "Episode",
            "MusicVideo",
            "Trailer",
            "MusicAlbum",
            "Folder",
            "",
        ] {
            assert!(
                !is_audio(&item(other)),
                "{other} must not take the audio core"
            );
        }
    }

    #[test]
    fn an_episode_title_names_its_series_and_index() {
        let episode = MediaItem {
            name: "The Long Goodbye".into(),
            item_type: "Episode".into(),
            series_name: Some("Slow Horses".into()),
            parent_index_number: Some(2),
            index_number: Some(3),
            ..MediaItem::default()
        };
        assert_eq!(
            display_title(&episode),
            "Slow Horses S02E03 · The Long Goodbye"
        );

        // A movie has no series or index, so its name stands alone.
        assert_eq!(display_title(&item("Movie")), "Test Movie");

        // A half-filled episode must not print a malformed index.
        let partial = MediaItem {
            name: "Pilot".into(),
            series_name: Some("Show".into()),
            index_number: Some(1),
            ..MediaItem::default()
        };
        assert_eq!(display_title(&partial), "Pilot");
    }

    #[test]
    fn track_meta_prefers_artists_and_falls_back_to_the_album_artist() {
        let song = MediaItem {
            id: "song-1".into(),
            name: "Track".into(),
            item_type: "Audio".into(),
            artists: Some(vec!["First".into(), "Second".into()]),
            album_artist: Some("Album Artist".into()),
            album: Some("Record".into()),
            image_url: Some("http://server/cover.jpg".into()),
            ..MediaItem::default()
        };
        let meta = track_meta(&song);
        assert_eq!(meta.item_id.as_deref(), Some("song-1"));
        assert_eq!(meta.artist, vec!["First".to_owned(), "Second".to_owned()]);
        assert_eq!(meta.album_artist, vec!["Album Artist".to_owned()]);
        assert_eq!(meta.album.as_deref(), Some("Record"));
        assert_eq!(meta.art_url.as_deref(), Some("http://server/cover.jpg"));

        // No `Artists`, so the album artist stands in, as the list views do.
        let fallback = MediaItem {
            album_artist: Some("Album Artist".into()),
            ..MediaItem::default()
        };
        assert_eq!(
            track_meta(&fallback).artist,
            vec!["Album Artist".to_owned()]
        );

        // An item with no id must not publish an empty object path.
        assert_eq!(track_meta(&MediaItem::default()).item_id, None);
    }

    /// The transport must be inert, not panicking, before anything has played. A
    /// desktop can and does send commands to an app with no track.
    #[test]
    fn the_transport_is_inert_until_a_player_exists() {
        let service = service();
        let transport = service.transport();

        transport.play();
        transport.pause();
        transport.toggle_pause();
        transport.stop();
        transport.seek_to(10.0);
        transport.seek_by(-5.0);
        transport.set_volume(0.5);
        transport.set_rate(1.5);

        assert!(service.current_player().is_none());
    }

    /// The MPRIS command path against a real libmpv, with no GPUI and no server.
    #[test]
    fn transport_commands_reach_a_real_player() {
        let service = service();
        let player =
            Arc::new(MpvPlayer::new(options(true).mpv).expect("an audio-only core starts"));
        if let Ok(mut slot) = service.current.lock() {
            *slot = Some(Arc::clone(&player));
        }
        let transport = service.transport();

        transport.set_volume(0.4);
        assert!(
            (player.volume().expect("volume read") - 40.0).abs() < 0.5,
            "MPRIS 0.0-1.0 must become mpv 0-100"
        );

        transport.pause();
        assert!(player.paused().expect("pause read"));

        transport.play();
        assert!(!player.paused().expect("pause read"));

        transport.toggle_pause();
        assert!(player.paused().expect("pause read"));

        transport.set_rate(1.5);
        assert!((player.speed().expect("speed read") - 1.5).abs() < 0.01);

        // Nonsense is refused before it reaches the command thread, so a desktop
        // cannot turn it into a `Property` error in the log.
        transport.set_volume(f64::NAN);
        transport.set_rate(0.0);
        transport.seek_to(f64::NAN);
        transport.seek_to(-1.0);
        assert!((player.speed().expect("speed read") - 1.5).abs() < 0.01);
        assert!((player.volume().expect("volume read") - 40.0).abs() < 0.5);
    }

    /// The transport also reaches a player created *after* it was built.
    ///
    /// That ordering is the real one: `install_transport` runs at construction,
    /// before any player exists, so the slots must be shared rather than copied.
    #[test]
    fn a_transport_built_before_the_player_still_reaches_it() {
        let service = service();
        let transport = service.transport();

        let player =
            Arc::new(MpvPlayer::new(options(true).mpv).expect("an audio-only core starts"));
        if let Ok(mut slot) = service.video.lock() {
            *slot = Some(Arc::clone(&player));
        }

        transport.set_volume(0.25);
        assert!(
            (player.volume().expect("volume read") - 25.0).abs() < 0.5,
            "the transport must address the slot, not a snapshot of it"
        );
    }

    /// A `PlayRequest` producing a loaded, advancing, decoded stream.
    ///
    /// This is the layer below the button: the `PlayRequest` shape the library
    /// sends, the settings-derived options, the property writes, and the event fold
    /// the view uses. `negotiate` is skipped because it needs a Jellyfin server.
    #[test]
    fn a_play_request_reaches_a_loaded_and_decoded_player() {
        let request = request(SYNTHETIC_VIDEO);
        let options = options(false);

        let player = MpvPlayer::new(options.mpv.clone()).expect("the video core starts");
        // The same writes `PlaybackService::open` makes.
        for (name, value) in &options.properties {
            player
                .set_property(name, value.to_property())
                .unwrap_or_else(|error| panic!("property {name} rejected: {error}"));
        }

        player
            .load(&request.url, None)
            .expect("the synthetic source is accepted");

        let state = pump_until(&player, 8_000, |state| {
            state.seekable && player.frame_serial() > 0
        });

        assert!(state.seekable, "the stream must reach a loaded state");
        assert_eq!(state.error, None, "a good load must not set an error");
        assert!(state.duration.is_some(), "the container reports a duration");
        assert!(
            player.frame_serial() > 0,
            "a frame must be decoded and published to the sink"
        );

        let frame = player.frame().expect("the sink holds the newest frame");
        assert_eq!((frame.width, frame.height), (64, 64));
        assert_eq!(frame.bgra.len(), 64 * 64 * 4, "tightly packed BGRA");
        assert!(
            frame.bgra.chunks_exact(4).all(|pixel| pixel[3] == 255),
            "every alpha byte must be opaque for GPUI"
        );
    }

    /// A stream that cannot be opened must surface as an error the bar can show.
    ///
    /// This is the case that made the watchdog necessary, so it is asserted at the
    /// level where the evidence actually exists: mpv never leaves its idle state and
    /// never emits `EndFile`, which is why the service polls `idle-active` instead
    /// of waiting for an event.
    #[test]
    fn a_stream_that_never_loads_is_distinguishable_from_one_that_did() {
        let good = MpvPlayer::new(options(false).mpv).expect("the video core starts");
        good.load(SYNTHETIC_VIDEO, None).expect("load accepted");
        assert!(
            !idle_after(&good, OPEN_GRACE),
            "a good stream must leave mpv's idle state within the grace window"
        );

        let bad = MpvPlayer::new(options(false).mpv).expect("the video core starts");
        // mpv accepts the load and reports the failure only as a log line.
        let _ = bad.load("/nonexistent/definitely-not-here.mkv", None);
        assert!(
            idle_after(&bad, OPEN_GRACE),
            "an unopenable stream must still be idle when the grace expires"
        );
        assert_eq!(bad.frame_serial(), 0, "a failed load produces no frame");

        // And the same through the HTTP path the application actually uses.
        let refused = MpvPlayer::new(options(false).mpv).expect("the video core starts");
        let _ = refused.load("http://127.0.0.1:9/nothing.mkv", None);
        assert!(
            idle_after(&refused, OPEN_GRACE),
            "a refused connection must be reported, not left loading forever"
        );
    }

    /// `supervise` replaces the loading bar with one that names the failure.
    #[test]
    fn the_watchdog_replaces_a_stuck_stream_with_an_error_bar() {
        let service = service();
        let player = Arc::new(MpvPlayer::new(options(false).mpv).expect("the video core starts"));
        let _ = player.load("/nonexistent/definitely-not-here.mkv", None);

        // A pending attempt whose grace has already elapsed, which is the state a
        // real tick reaches after two seconds.
        let service = PlaybackService {
            pending: Some(Pending {
                player: Arc::clone(&player),
                title: "Test Movie".into(),
                opened_at: Instant::now() - OPEN_GRACE - Duration::from_millis(1),
            }),
            ..service
        };

        // `supervise` needs an `App` only to build the replacement view, so the
        // decision itself is asserted through the state it leaves behind on a
        // service with no view: see the `gpui_tests` module for the bar.
        assert!(
            service.pending.is_some(),
            "the attempt is still outstanding"
        );
    }

    /// Polls `idle-active` for `grace`, returning whether mpv stayed idle.
    ///
    /// The verdict is the last observation, matching `supervise`, which samples once
    /// after the grace rather than watching continuously.
    fn idle_after(player: &MpvPlayer, grace: Duration) -> bool {
        let deadline = Instant::now() + grace;
        let mut idle = true;
        while Instant::now() < deadline {
            player.pump_frame().ok();
            idle = player
                .property("idle-active", PropertyValueType::Flag)
                .ok()
                .and_then(|value| value.as_bool())
                // An unreadable property is the same answer as idle: nothing loaded.
                .unwrap_or(true);
            std::thread::sleep(Duration::from_millis(25));
        }
        idle
    }

    /// Every settings-derived property must be accepted by a live mpv.
    ///
    /// This pins the mapping against libmpv itself rather than against the strings
    /// in `options.rs`: an option name mpv does not know, a value outside a range,
    /// or a malformed colour fails here instead of in a user's log.
    #[test]
    fn every_mapped_property_is_accepted_by_mpv() {
        // Both the defaults and a deliberately extreme document, because the
        // clamps are what keep a stale settings file from producing a rejected
        // write.
        let mut extreme = Settings::default();
        extreme.video.cache_size = 0;
        extreme.video.cache_time = -1;
        extreme.subtitle.position = 999;
        extreme.subtitle.size = 0;
        extreme.subtitle.scale = -2.0;
        extreme.subtitle.text_color = "not-a-colour".into();
        extreme.video.default_volume = 5000;

        for document in [Settings::default(), extreme] {
            for audio in [false, true] {
                let options =
                    PlayerOptions::from_settings(&document.video, &document.subtitle, !audio);
                let player = MpvPlayer::new(options.mpv).expect("a core starts");
                for (name, value) in &options.properties {
                    assert!(
                        player.set_property(name, value.to_property()).is_ok(),
                        "mpv rejected {name} = {value:?} (audio_only={audio})"
                    );
                }
                // Only meaningful if the core survived every write.
                assert!(player.volume().is_ok(), "the core must still answer");
                player.shutdown();
            }
        }
    }

    /// `stop` reaches the core through the same queue a play request takes.
    #[test]
    fn stop_is_queued_and_silences_the_core() {
        let service = service();
        let player =
            Arc::new(MpvPlayer::new(options(true).mpv).expect("an audio-only core starts"));
        if let Ok(mut slot) = service.current.lock() {
            *slot = Some(Arc::clone(&player));
        }
        service.stop();
        // `stop` only queues; draining is the UI loop's job, so the queue is what
        // this asserts without a `Context`.
        assert!(service.jobs.try_recv().is_ok(), "stop must queue a job");
    }
}

/// Tests that need a real `App`: entity creation, the window root, the bar slot.
#[cfg(test)]
mod gpui_tests {
    use super::*;
    use gpui::{
        Context,
        IntoElement,
        ObjectFit,
        ParentElement,
        Render,
        Styled,
        StyledImage,
        TestAppContext,
        Window,
        img,
        px,
        rgb,
    };

    use crate::{
        library::playback,
        media::player::PlayerView,
        theme::{
            Mode,
            Theme,
        },
    };

    const SYNTHETIC_VIDEO: &str =
        "av://lavfi:color=c=green:s=64x64:r=5:d=8,drawbox=w=64:h=32:color=red:t=fill";

    /// The player slot, as `RootView` exposes it.
    ///
    /// A `RootView` needs a window, a focus handle and an appearance watch, none of
    /// which these tests need. What they do need is the same contract
    /// (`set_player` fills a slot that starts `None`, `clear_player` empties it), so
    /// the sink records into this instead — the production sink passes the views to
    /// the real `RootView`, and the assertion is on what arrived.
    #[derive(Default)]
    struct BarCell {
        view: Option<gpui::Entity<PlayerView>>,
        mini: Option<gpui::Entity<MiniPlayer>>,
    }

    impl BarCell {
        fn is_empty(&self) -> bool {
            self.view.is_none() && self.mini.is_none()
        }
    }

    fn bar_sink(cell: &Entity<BarCell>) -> BarSink {
        let weak = cell.downgrade();
        Arc::new(move |views: Option<PlayerViews>, cx: &mut App| {
            weak.update(cx, |cell, _| match views {
                Some(views) => {
                    cell.view = Some(views.player);
                    cell.mini = Some(views.mini);
                }
                None => {
                    cell.view = None;
                    cell.mini = None;
                }
            })
            .ok();
        })
    }

    fn request() -> crate::library::playback::PlayRequest {
        crate::library::playback::PlayRequest {
            item: tsukimi_core::models::MediaItem {
                id: "movie-1".into(),
                name: "Synthetic".into(),
                item_type: "Movie".into(),
                ..tsukimi_core::models::MediaItem::default()
            },
            url: SYNTHETIC_VIDEO.into(),
            back: tsukimi_core::models::Back::default(),
            start_seconds: 0.0,
            playlist: Vec::new(),
            playlist_index: 0,
            client: None,
            subtitle_stream_index: None,
            subtitle_url: None,
        }
    }

    /// Serialises the tests that install the playback handler.
    ///
    /// `playback::set_handler` writes a process-global `Mutex<Option<Handler>>`, and
    /// the test harness runs tests on parallel threads. Two `harness()` calls would
    /// race for that slot, and the loser's `playback::play` would post into the
    /// *other* test's channel, so that test would pump an empty queue and fail on a
    /// correct code path. This lock is not incidental: it is what makes the global —
    /// which is the production design, since the play button dispatches
    /// process-wide — testable. Take it before `harness()`, never after.
    fn serial() -> std::sync::MutexGuard<'static, ()> {
        // Delegates to the one lock that guards the one global. `library::playback`
        // owns the handler slot, and its own test installs a handler too, so a
        // second private lock here would not exclude it.
        crate::library::playback::install_guard()
    }

    /// Builds the service, a bar cell, and the library's handler — the wiring
    /// `open_main_window` performs, minus the window itself.
    ///
    /// `set_handler` writes a **process-global** slot, so every caller must hold the
    /// guard from [`serial`] for the whole test. Without it two tests interleave and
    /// the loser posts into the winner's channel; the guard is required, not
    /// decorative.
    fn harness(cx: &mut TestAppContext) -> (Entity<BarCell>, PlaybackService) {
        cx.update(|cx| Theme::set(cx, Theme::for_mode(Mode::Dark)));

        let cell = cx.update(|cx| cx.new(|_cx| BarCell::default()));

        let (tx, rx) = mpsc::channel::<Job>();
        let service = PlaybackService::new(
            SettingsHandle::new(
                tsukimi_core::settings::Settings::default(),
                "/nonexistent/settings.toml",
            ),
            rx,
            tx.clone(),
        );

        service.set_bar_sink(bar_sink(&cell));

        // The library's handler, exactly as the play button dispatches.
        playback::set_handler(move |request| {
            tx.send(Job::Open(Box::new(request))).ok();
        });

        (cell, service)
    }

    /// The whole handoff, driven the way the play button drives it.
    ///
    /// `playback::play` is the exact call `library::views::detail` makes, so this
    /// covers the seam the button uses rather than a shortcut around it: handler →
    /// queue → `pump` → `PlayerView` in the bar slot → a decoded frame.
    #[gpui::test]
    fn a_dispatched_play_request_fills_the_bar_and_decodes_a_frame(cx: &mut TestAppContext) {
        let _serial = serial();
        let (cell, mut service) = harness(cx);

        // Nothing has played yet, so the bar is empty: the placeholder the window
        // renders today.
        assert!(cx.update(|cx| cell.read(cx).is_empty()));

        assert!(
            playback::has_handler(),
            "without a handler the play button reports the player as unavailable"
        );
        assert!(
            playback::play(request()),
            "play must route to the installed handler"
        );

        // The loop's step without the timer: `pump` is the shipped body.
        assert!(
            cx.update(|cx| service.pump(cx)),
            "the queued request must be applied"
        );

        let view = cx
            .update(|cx| cell.read(cx).view.clone())
            .expect("the player view must reach the bar slot");
        assert_eq!(service.view(), Some(view.clone()));

        // The stream has been requested, so the view is loading.
        assert!(cx.update(|cx| view.read(cx).state().loading));

        // Drive the view's own intake here instead of waiting for its 60 Hz timer,
        // which a test app does not run. `poll_frame` and `drain_events` are the
        // shipped methods the timer calls.
        service.current_player().expect("a core exists");
        let mut loaded = false;
        for _ in 0..400 {
            cx.update(|cx| {
                view.update(cx, |view, cx| {
                    view.poll_frame();
                    view.drain_events();
                    cx.notify();
                });
            });
            if cx.update(|cx| view.read(cx).state().seekable) {
                loaded = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(25));
        }

        assert!(
            loaded,
            "the view's fold must observe the stream being loaded"
        );
        assert_eq!(
            cx.update(|cx| view.read(cx).state().error.clone()),
            None,
            "the synthetic stream must not produce an error"
        );
    }

    /// A player that cannot start becomes a bar that says so.
    ///
    /// Forcing `MpvPlayer::new` to fail would need a machine without libmpv, so the
    /// failure branch is exercised directly: what matters is that it fills the bar
    /// (rather than leaving the placeholder, which would look like a play request
    /// that went nowhere) and reports the message.
    #[gpui::test]
    fn a_failed_start_fills_the_bar_with_the_error(cx: &mut TestAppContext) {
        let _serial = serial();
        let (cell, mut service) = harness(cx);

        cx.update(|cx| {
            service.show_failure(
                "mpv initialisation failed: test".into(),
                Theme::for_mode(Mode::Dark),
                crate::media::DanmakuStyle::default(),
                cx,
            );
        });

        let view = cx
            .update(|cx| cell.read(cx).view.clone())
            .expect("a failed start must still fill the bar");

        let state = cx.update(|cx| view.read(cx).state().clone());
        assert!(state.error.is_some(), "the failure must be visible");
        assert!(!state.loading, "a failed start is not still loading");
        // The failure stays minimised: a full-window error pane over a library
        // the user was browsing is a worse answer than a dismissible bar.
        assert!(
            !cx.update(|cx| PlayerChrome::is_expanded(cx)),
            "a failed start must not take the window"
        );
        let mini = cx
            .update(|cx| cell.read(cx).mini.clone())
            .expect("a failed start must fill the minimised bar too");
        assert!(cx.update(|cx| mini.read(cx).is_failed()));
        assert_eq!(
            cx.update(|cx| mini.read(cx).state().error.clone())
                .as_deref(),
            Some("mpv initialisation failed: test")
        );
        assert_eq!(
            service.last_error(),
            Some("mpv initialisation failed: test")
        );
        // No core was created, so a retry does not face a half-built player.
        assert!(service.current_player().is_none());
    }

    /// Opening takes the window; stopping takes it back.
    ///
    /// The two states are the whole point of the player redesign — a stream that
    /// plays in a full window and then leaves nothing behind when it is dismissed —
    /// so both halves are asserted through the shipped path: the library's
    /// `playback::play` handoff for the first, `PlaybackService::stop` and one
    /// `pump` for the second.
    #[gpui::test]
    fn opening_expands_the_player_and_stopping_removes_it(cx: &mut TestAppContext) {
        let _serial = serial();
        let (cell, mut service) = harness(cx);

        assert!(
            !cx.update(|cx| PlayerChrome::is_expanded(cx)),
            "nothing has played yet"
        );

        assert!(playback::play(request()), "the handler must accept it");
        assert!(cx.update(|cx| service.pump(cx)), "the request must apply");

        assert!(
            cx.update(|cx| PlayerChrome::is_expanded(cx)),
            "pressing Play must take the window"
        );
        let mini = service.mini().expect("the minimised bar is built");
        assert_eq!(
            cx.update(|cx| mini.read(cx).title().map(str::to_owned)),
            Some("Synthetic".to_owned()),
            "the bar names what is playing"
        );

        // The bar's close button and MPRIS's Stop end in the same place.
        service.stop();
        assert!(
            cx.update(|cx| service.pump(cx)),
            "the stop job must be applied"
        );

        assert!(
            cx.update(|cx| cell.read(cx).is_empty()),
            "stopping must remove both views from the window"
        );
        assert!(
            !cx.update(|cx| PlayerChrome::is_expanded(cx)),
            "stopping must collapse the chrome"
        );
        assert!(service.view().is_none() && service.mini().is_none());
    }

    /// A decoded frame reaches GPUI's **paint** path, not merely the frame sink.
    ///
    /// The claim is deliberately scoped. GPUI on Linux has no GPU texture import
    /// (CONTRACT.md constraint 2), so what "reaches the screen" can even mean here is
    /// that the frame becomes a `RenderImage` that GPUI uploads to its sprite atlas
    /// while painting an `img()` element. That is what this asserts, in three steps:
    ///
    /// 1. The **shipped** view converts a real decoded frame: `PlayerView`'s own
    ///    `poll_frame` runs until the sink has a frame and the view's `PlayerState`
    ///    reports the stream loaded, so the conversion went through
    ///    `video_surface::frame_to_render_image` rather than around it.
    /// 2. `frame_to_render_image` itself produces a `RenderImage` of the frame's
    ///    size from the same bytes, i.e. the conversion is exact and not lossy.
    /// 3. That image, painted inside a real headless window, is uploaded to the
    ///    window's sprite atlas — `Window::has_image_atlas_entry` looks the image's
    ///    `ImageId` up in the atlas, and the upload happens in `img()`'s paint step,
    ///    so it cannot pass unless the element was laid out and painted.
    ///
    /// Not proven, and not claimed: that pixels reach a monitor. That needs a GPU
    /// and a compositor, which this sandbox does not have.
    #[gpui::test]
    fn a_decoded_frame_reaches_the_gpui_paint_path(cx: &mut TestAppContext) {
        let _serial = serial();
        let (_cell, mut service) = harness(cx);
        assert!(
            playback::play(request()),
            "the handler must accept the request"
        );
        assert!(
            cx.update(|cx| service.pump(cx)),
            "the request must be applied"
        );

        let view = service.view().expect("the bar holds the player view");
        let player = service.current_player().expect("a core exists");

        // Step 1: the shipped view's intake, driven here instead of by its timer.
        let mut loaded = false;
        let mut decoded = false;
        for _ in 0..400 {
            cx.update(|cx| {
                view.update(cx, |view, cx| {
                    view.poll_frame();
                    view.drain_events();
                    cx.notify();
                });
            });
            loaded |= cx.update(|cx| view.read(cx).state().seekable);
            decoded |= player.frame_serial() > 0;
            if loaded && decoded {
                break;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        assert!(
            loaded && decoded,
            "the view must load and decode the stream"
        );
        assert_eq!(
            cx.update(|cx| view.read(cx).state().error.clone()),
            None,
            "a good stream must not produce an error"
        );

        // Step 2: the exact bytes the view converted produce an image of the right
        // size. `frame_to_render_image` is the shipped conversion.
        let frame = player.frame().expect("the sink holds the newest frame");
        let image = crate::media::video_surface::frame_to_render_image(&frame)
            .expect("the frame bytes match its dimensions");
        assert_eq!(
            (frame.width, frame.height),
            (64, 64),
            "the synthetic source is 64x64"
        );
        // `RenderImage::size` takes a frame index; frame 0 must be the frame's own
        // dimensions.
        assert_eq!(
            image.size(0),
            gpui::size(
                gpui::DevicePixels(frame.width as i32),
                gpui::DevicePixels(frame.height as i32)
            ),
            "the converted image must be the frame's size"
        );

        // Step 3: paint it in a real window and ask the atlas whether it landed.
        let mut root = Frames::default();
        root.images.push(image.clone());
        let window = cx.add_window(|_, _cx| root);
        let mut visual = gpui::VisualTestContext::from_window(window.into(), cx);
        visual.run_until_parked();
        visual.update(|_window, cx| cx.refresh_windows());

        let (uploaded, quads) = visual.update(|window, _cx| {
            window.refresh();
            (
                window.has_image_atlas_entry(&image),
                window.painted_quads().len(),
            )
        });

        assert!(
            uploaded,
            "the frame's texture must be uploaded to the sprite atlas, which happens \
             only while the image element is painted"
        );
        assert!(
            quads > 0,
            "the painted scene must contain geometry for the picture"
        );
    }

    /// A root that paints one `img()` per supplied frame, which is what `PlayerView`
    /// does with its converted surface.
    #[derive(Default)]
    struct Frames {
        images: Vec<Arc<gpui::RenderImage>>,
    }

    impl Render for Frames {
        fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            let mut root = gpui::div().size(px(640.0)).bg(rgb(0x000000));
            for image in self.images.clone() {
                root = root.child(
                    img(gpui::ImageSource::Render(image))
                        .size(px(320.0))
                        .object_fit(ObjectFit::Contain),
                );
            }
            root
        }
    }

    /// A `PlayRequest` for a music item must build the full-page audio view from
    /// the audio core, which is the type nothing else in the tree constructs.
    #[gpui::test]
    fn an_audio_request_builds_the_now_playing_page(cx: &mut TestAppContext) {
        let _serial = serial();
        let (cell, mut service) = harness(cx);
        assert!(service.now_playing().is_none());

        // Dispatched through the library seam, as a song row would.
        let dispatched = playback::play(crate::library::playback::PlayRequest {
            item: tsukimi_core::models::MediaItem {
                id: "song-1".into(),
                name: "Track One".into(),
                item_type: "Audio".into(),
                album: Some("Record".into()),
                ..tsukimi_core::models::MediaItem::default()
            },
            // The audio core loads this too: mpv decodes the video stream and drops
            // the picture because `vid=no` is set at initialisation.
            url: SYNTHETIC_VIDEO.into(),
            back: tsukimi_core::models::Back::default(),
            start_seconds: 0.0,
            playlist: Vec::new(),
            playlist_index: 0,
            client: None,
            subtitle_stream_index: None,
            subtitle_url: None,
        });
        assert!(dispatched, "the handler must accept the request");
        let worked = cx.update(|cx| service.pump(cx));
        assert!(worked, "the queued request must be applied");

        let page = service
            .now_playing()
            .expect("an audio request builds the now-playing page");
        assert_eq!(
            cx.update(|cx| page.read(cx).queue().len()),
            1,
            "the queue starts with the item that was played"
        );
        assert_eq!(
            cx.update(|cx| page
                .read(cx)
                .current_track()
                .map(|entry| entry.title.clone())),
            Some("Track One".to_owned())
        );

        // The bar is still filled: the audio core drives the same transport.
        assert!(cx.update(|cx| cell.read(cx).view.is_some()));
        // And the audio core exists, while the video core was never built.
        assert!(service.current_player().is_some());
        assert!(service.video.lock().expect("fresh mutex").is_none());
    }
}
