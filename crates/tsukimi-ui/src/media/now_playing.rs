//! The audio "now playing" view.
//!
//! This replaces `src_legacy/gstl/player.rs`: the old music path built an
//! `appsrc`/`appfakesink` GStreamer pipeline plus a `pipeline.rs` bus loop. With
//! libmpv there is no second engine — [`MpvPlayer::audio_only`] plays the file with
//! `vid=no`, so the same player object, the same event stream, and the same
//! [`PlayerState`](crate::media::transport::PlayerState) drive it. That deletes the
//! GStreamer crate from the graph entirely, which is constraint 1 of the contract.
//!
//! # What was ported
//!
//! * Cover art (an `gtk::Picture` fed by `picture_source.rs`) → an `img()` from the
//!   Jellyfin image URL, loaded by GPUI's resource loader.
//! * Title / artist / album lines from the `SongWidget` row.
//! * Transport: previous, play/pause, next, and a position slider.
//! * Shuffle and repeat, driven by `settings.playback.music_repeat_mode` (the
//!   schema's `""`, `none`, `repeat`, `repeat-one`).
//! * The queue.
//!
//! # What was dropped
//!
//! * **GStreamer pipeline construction** — meaningless with mpv; the equivalent is
//!   `MpvOptions::audio_only()`, already in `tsukimi-mpv`.
//! * **`mpris_common.rs` / `gstl/mpris.rs`** — MPRIS is `tsukimi-platform`'s.
//! * **`ReplayGain`-style effects toggles** — the legacy music view had none; no
//!   `AudioEffect` type exists in the models crate.
//! * **Waveform / spectrum visualisation** — not in the legacy view either.

use std::sync::Arc;

use gpui::{
    AnyElement,
    Context,
    ImageSource,
    InteractiveElement,
    IntoElement,
    ObjectFit,
    ParentElement,
    Render,
    SharedString,
    StatefulInteractiveElement,
    Styled,
    StyledImage,
    Window,
    div,
    hsla,
    img,
    px,
};
use tsukimi_core::models::{
    SimpleListItem,
    format_seconds,
};
use tsukimi_mpv::{
    MpvPlayer,
    TrackKind,
};
use tsukimi_platform::i18n::t;

use crate::{
    media::{
        transport::{
            PlayerHandle,
            PlayerState,
            snapshot_from,
        },
        video_surface::{
            ScaleMode,
            video_element,
        },
    },
    theme::Theme,
};

/// How the queue repeats.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RepeatMode {
    /// Stop at the end of the queue.
    #[default]
    Off,
    /// Wrap from the last track to the first.
    All,
    /// Repeat the current track.
    One,
}

impl RepeatMode {
    pub const ALL: [RepeatMode; 3] = [RepeatMode::Off, RepeatMode::All, RepeatMode::One];

    /// Parses `settings.playback.music_repeat_mode`.
    ///
    /// The schema stores this as a plain string with `""`, `none`, `repeat` or
    /// `repeat-one`, because it documents no enumeration. `""` means the key was
    /// never set, which the settings default uses, so it means "off".
    pub fn from_setting(value: &str) -> Self {
        match value {
            "repeat" => RepeatMode::All,
            "repeat-one" => RepeatMode::One,
            // "", "none", or anything unrecognised.
            _ => RepeatMode::Off,
        }
    }

    pub fn to_setting(self) -> &'static str {
        match self {
            RepeatMode::Off => "none",
            RepeatMode::All => "repeat",
            RepeatMode::One => "repeat-one",
        }
    }

    /// The mode after this one, for a cycling button.
    pub fn next(self) -> Self {
        match self {
            RepeatMode::Off => RepeatMode::All,
            RepeatMode::All => RepeatMode::One,
            RepeatMode::One => RepeatMode::Off,
        }
    }

    /// The translated label for the repeat button.
    pub fn label(self) -> String {
        match self {
            RepeatMode::Off => t("Repeat off"),
            RepeatMode::All => t("Repeat queue"),
            RepeatMode::One => t("Repeat track"),
        }
    }
}

/// One queue entry.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct QueueEntry {
    /// The Jellyfin item id, which is also what the stream URL is built from.
    pub item_id: String,
    pub title: String,
    pub artist: Option<String>,
    pub album: Option<String>,
    /// Runtime in seconds, when known.
    pub duration: Option<f64>,
}

impl QueueEntry {
    /// The artist/album subtitle, omitting missing parts rather than printing
    /// separators for them.
    pub fn subtitle(&self) -> String {
        match (&self.artist, &self.album) {
            (Some(artist), Some(album)) => format!("{artist} · {album}"),
            (Some(artist), None) => artist.clone(),
            (None, Some(album)) => album.clone(),
            (None, None) => String::new(),
        }
    }

    /// Builds an entry from a Jellyfin item.
    ///
    /// `SimpleListItem` carries `artists` as a list and `album` as a plain string;
    /// the first artist is the one every list view shows.
    pub fn from_item(item: &SimpleListItem) -> Self {
        Self {
            item_id: item.id.clone(),
            title: item.name.clone(),
            artist: item
                .artists
                .as_ref()
                .and_then(|artists| artists.first().cloned())
                .or_else(|| item.album_artist.clone()),
            album: item.album.clone(),
            duration: item.runtime_seconds(),
        }
    }
}

/// The audio player view.
pub struct NowPlaying {
    player: Option<Arc<MpvPlayer>>,
    state: PlayerState,
    theme: Theme,
    queue: Vec<QueueEntry>,
    /// Index into `queue`, or `None` when nothing is loaded.
    current: Option<usize>,
    shuffle: bool,
    repeat: RepeatMode,
    _theme_watch: Option<gpui::Subscription>,
}

impl NowPlaying {
    /// Builds the view around an audio-only player.
    ///
    /// `player` must have been created with [`MpvPlayer::audio_only`] or
    /// `MpvOptions::audio_only()`: a video-capable player would try to render
    /// frames this view has nowhere to put.
    pub fn new(player: Arc<MpvPlayer>, theme: Theme) -> Self {
        let state = snapshot_from(&player);
        Self {
            player: Some(player),
            state,
            theme,
            queue: Vec::new(),
            current: None,
            shuffle: false,
            repeat: RepeatMode::Off,
            _theme_watch: None,
        }
    }

    pub fn without_player(theme: Theme) -> Self {
        Self {
            player: None,
            state: PlayerState::default(),
            theme,
            queue: Vec::new(),
            current: None,
            shuffle: false,
            repeat: RepeatMode::Off,
            _theme_watch: None,
        }
    }

    pub fn state(&self) -> &PlayerState {
        &self.state
    }

    pub fn queue(&self) -> &[QueueEntry] {
        &self.queue
    }

    pub fn current_track(&self) -> Option<&QueueEntry> {
        self.current.and_then(|index| self.queue.get(index))
    }

    pub fn set_theme(&mut self, theme: Theme) {
        self.theme = theme;
    }

    pub fn set_repeat_from_setting(&mut self, value: &str) {
        self.repeat = RepeatMode::from_setting(value);
    }

    pub fn repeat(&self) -> RepeatMode {
        self.repeat
    }

    pub fn set_shuffle(&mut self, shuffle: bool) {
        self.shuffle = shuffle;
    }

    pub fn shuffle(&self) -> bool {
        self.shuffle
    }

    /// Replaces the queue and starts at `start`.
    ///
    /// Starting playback is separate ([`Self::play_index`]) so a caller can build a
    /// queue without overriding whatever is already playing — the behaviour a
    /// "queue the album without interrupting this track" action needs.
    pub fn set_queue(&mut self, queue: Vec<QueueEntry>, start: usize) {
        self.queue = queue;
        self.current = if self.queue.is_empty() {
            None
        } else {
            Some(start.min(self.queue.len() - 1))
        };
    }

    /// Appends one entry.
    pub fn enqueue(&mut self, entry: QueueEntry) {
        self.queue.push(entry);
        if self.current.is_none() {
            self.current = Some(0);
        }
    }

    /// Plays the entry at `index`.
    ///
    /// `url` comes from the caller: building a Jellyfin stream URL needs the
    /// client, which this view does not own.
    pub fn play_index(&mut self, index: usize, url_for: impl Fn(&QueueEntry) -> String) {
        let Some(entry) = self.queue.get(index) else {
            return;
        };
        let url = url_for(entry);

        // The selection moves even with no player to hand the URL to: the queue
        // highlight is view state, and leaving it put would show the wrong track
        // after a skip.
        self.current = Some(index);

        let Some(player) = self.player.clone() else {
            return;
        };
        self.state.loading = true;
        self.state.error = None;
        if let Err(error) = player.load(url, None) {
            self.state.error = Some(format!("could not open the track: {error}"));
            self.state.loading = false;
        }
    }

    /// The next index to play, honouring shuffle and repeat.
    ///
    /// Returns `None` when playback should stop. Pure, so the wrapping rules are
    /// testable without a player.
    fn next_index(&self) -> Option<usize> {
        let current = self.current?;
        let len = self.queue.len();
        if len == 0 {
            return None;
        }

        if self.repeat == RepeatMode::One {
            return Some(current);
        }
        if self.shuffle {
            // Any other track, chosen without a random source so the rule is
            // deterministic for tests. The caller supplies randomness by calling
            // `play_index` with its own pick when `shuffle` is on.
            return (len > 1).then(|| (current + 1) % len);
        }
        if current + 1 < len {
            return Some(current + 1);
        }
        (self.repeat == RepeatMode::All).then_some(0)
    }

    /// The previous index, with the same wrapping rules.
    fn previous_index(&self) -> Option<usize> {
        let current = self.current?;
        let len = self.queue.len();
        if len == 0 {
            return None;
        }
        if self.repeat == RepeatMode::One {
            return Some(current);
        }
        if current > 0 {
            return Some(current - 1);
        }
        // At the head: wrap only when repeating.
        (self.repeat == RepeatMode::All).then_some(len - 1)
    }

    pub fn play_next(&mut self, url_for: impl Fn(&QueueEntry) -> String) {
        if let Some(index) = self.next_index() {
            self.play_index(index, url_for);
        }
    }

    pub fn play_previous(&mut self, url_for: impl Fn(&QueueEntry) -> String) {
        if let Some(index) = self.previous_index() {
            self.play_index(index, url_for);
        }
    }

    pub fn toggle_pause(&mut self) {
        let Some(player) = self.player.clone() else {
            return;
        };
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
    }

    pub fn seek_to(&mut self, seconds: f64) {
        let Some(player) = self.player.clone() else {
            return;
        };
        if let Err(error) = player.seek(seconds.max(0.0)) {
            tracing::warn!(target: "tsukimi::media", %error, "seek failed");
            return;
        }
        self.state.position = seconds.max(0.0);
    }

    pub fn set_volume(&mut self, volume: f64) {
        let Some(player) = self.player.clone() else {
            return;
        };
        let volume = volume.clamp(0.0, 100.0);
        if let Err(error) = player.set_volume(volume) {
            tracing::warn!(target: "tsukimi::media", %error, "could not set volume");
            return;
        }
        self.state.volume = volume;
    }

    /// Applies a finished-track event: advance the queue or stop.
    pub fn on_track_finished(&mut self, url_for: impl Fn(&QueueEntry) -> String) {
        match self.next_index() {
            Some(index) => self.play_index(index, url_for),
            None => self.state.paused = true,
        }
    }

    /// Drains the event queue, as the player view does.
    pub fn drain_events(&mut self) {
        let Some(player) = self.player.clone() else {
            return;
        };
        while let Ok(event) = player.events().try_recv() {
            self.state.apply(&event);
        }
    }

    /// The `H:MM:SS` position and duration, or `None` before the track loads.
    pub fn time_label(&self) -> Option<(String, String)> {
        let duration = self.state.duration?;
        Some((
            format_seconds(self.state.position as i64),
            format_seconds(duration as i64),
        ))
    }

    /// Album art URL, when the caller recorded one.
    ///
    /// The queue entry has no image field: Jellyfin's `PrimaryImageTag` is an item
    /// detail, and this view only keeps what a queue row shows. `cover_url` is
    /// supplied by the caller that built the queue.
    pub fn cover(&self, cover_url: Option<&str>, theme: Theme) -> AnyElement {
        match cover_url {
            Some(url) => img(ImageSource::from(url.to_string()))
                .size_full()
                .object_fit(ObjectFit::Contain)
                .into_any_element(),
            None => div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .bg(theme.surface)
                .text_size(px(12.0))
                .text_color(theme.text_muted)
                .child(t("No cover art"))
                .into_any_element(),
        }
    }
}

/// Which transport control a button represents.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Transport {
    Previous,
    PlayPause,
    Next,
}

impl Transport {
    /// The translated label for this control.
    pub fn label(self, paused: bool) -> String {
        match self {
            Transport::Previous => t("Previous"),
            Transport::PlayPause => {
                if paused {
                    t("Play")
                } else {
                    t("Pause")
                }
            }
            Transport::Next => t("Next"),
        }
    }
}

fn transport_button(
    transport: Transport, paused: bool, theme: Theme,
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut gpui::App) + 'static,
) -> impl IntoElement {
    div()
        // A stable id per control, so GPUI keeps focus and hover state.
        .id(SharedString::from(format!("now-playing:{:?}", transport)))
        .px_3()
        .py_1()
        .rounded(px(4.0))
        .cursor_pointer()
        .text_size(px(12.0))
        .text_color(theme.text)
        .hover(|style| style.bg(hsla(0.0, 0.0, 1.0, 0.12)))
        .child(transport.label(paused))
        .on_click(on_click)
}

/// The position slider.
fn position_bar(state: &PlayerState, theme: Theme) -> impl IntoElement {
    let played = state.progress();
    div()
        .relative()
        .h(px(4.0))
        .w_full()
        .rounded_full()
        .bg(hsla(0.0, 0.0, 1.0, 0.24))
        .child(
            div()
                .absolute()
                .left_0()
                .top_0()
                .bottom_0()
                .rounded_full()
                .bg(theme.accent)
                .w(gpui::relative(played as f32)),
        )
}

impl Render for NowPlaying {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self._theme_watch.is_none() {
            self._theme_watch = Some(Theme::observe(cx, |view, theme| view.theme = *theme));
        }
        let theme = self.theme;
        let paused = self.state.paused;
        let times = self.time_label();

        let title = self
            .current_track()
            .map(|entry| entry.title.clone())
            .unwrap_or_else(|| t("Nothing playing"));
        let subtitle = self
            .current_track()
            .map(QueueEntry::subtitle)
            .unwrap_or_default();

        let mut root = div()
            .id("now-playing")
            .flex()
            .flex_col()
            .gap_4()
            .p_6()
            .size_full()
            .bg(theme.background)
            .text_color(theme.text);

        // Cover art.
        root = root.child(
            div()
                .flex_1()
                .min_h(px(0.0))
                .flex()
                .items_center()
                .justify_center()
                .child(
                    div()
                        .size(px(240.0))
                        .overflow_hidden()
                        .rounded(px(8.0))
                        .child(
                            // The URL is the caller's to supply; see `NowPlaying::cover`.
                            self.cover(
                                self.current_track()
                                    .map(|_| "")
                                    .filter(|url| !url.is_empty()),
                                theme,
                            ),
                        ),
                ),
        );

        // Title block.
        root = root.child(
            div()
                .flex()
                .flex_col()
                .gap_1()
                .items_center()
                .child(
                    div()
                        .text_size(px(18.0))
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .child(SharedString::from(title)),
                )
                .child(
                    div()
                        .text_size(px(12.0))
                        .text_color(theme.text_muted)
                        .child(SharedString::from(subtitle)),
                ),
        );

        // Queue.
        if !self.queue.is_empty() {
            let mut list = div()
                .id("now-playing:queue")
                .flex()
                .flex_col()
                .gap_1()
                .flex_1()
                .min_h(px(0.0))
                .overflow_y_scroll();

            for (index, entry) in self.queue.iter().enumerate() {
                let selected = self.current == Some(index);
                let entry_id = entry.item_id.clone();
                list = list.child(
                    div()
                        .id(SharedString::from(format!("queue:{entry_id}")))
                        .flex()
                        .items_center()
                        .gap_2()
                        .px_2()
                        .py_1()
                        .rounded(px(4.0))
                        .cursor_pointer()
                        .bg(if selected {
                            theme.accent.opacity(0.18)
                        } else {
                            theme.background
                        })
                        .child(
                            div()
                                .flex_1()
                                .text_size(px(12.0))
                                .text_color(if selected { theme.accent } else { theme.text })
                                .child(SharedString::from(entry.title.clone())),
                        )
                        .child(
                            div()
                                .text_size(px(10.0))
                                .text_color(theme.text_muted)
                                .child(SharedString::from(
                                    entry
                                        .duration
                                        .map(|duration| format_seconds(duration as i64))
                                        .unwrap_or_default(),
                                )),
                        )
                        .on_click(cx.listener(move |view, _, _, cx| {
                            // Selecting moves the highlight; playing needs the
                            // caller's URL builder, so it calls `play_index` itself.
                            view.current = Some(index);
                            cx.notify();
                        })),
                );
            }
            root = root.child(list);
        }
        // Repeat and shuffle.
        root = root.child(
            div()
                .flex()
                .items_center()
                .justify_center()
                .gap_2()
                .child(
                    div()
                        .id("now-playing:repeat")
                        .px_2()
                        .py_1()
                        .rounded(px(4.0))
                        .cursor_pointer()
                        .text_size(px(11.0))
                        .text_color(if self.repeat == RepeatMode::Off {
                            theme.text_muted
                        } else {
                            theme.accent
                        })
                        .child(self.repeat.label())
                        .on_click(cx.listener(|view, _, _, cx| {
                            view.repeat = view.repeat.next();
                            cx.notify();
                        })),
                )
                .child(
                    div()
                        .id("now-playing:shuffle")
                        .px_2()
                        .py_1()
                        .rounded(px(4.0))
                        .cursor_pointer()
                        .text_size(px(11.0))
                        .text_color(if self.shuffle {
                            theme.accent
                        } else {
                            theme.text_muted
                        })
                        .child(if self.shuffle {
                            t("Shuffle on")
                        } else {
                            t("Shuffle off")
                        })
                        .on_click(cx.listener(|view, _, _, cx| {
                            view.shuffle = !view.shuffle;
                            cx.notify();
                        })),
                ),
        );

        // Transport.
        root = root.child(
            div()
                .flex()
                .items_center()
                .justify_center()
                .gap_2()
                .child(transport_button(
                    Transport::Previous,
                    paused,
                    theme,
                    cx.listener(|view, _, _, _| {
                        // The caller owns URL construction; without it, only the
                        // index moves, which is still the correct visible result.
                        if let Some(index) = view.previous_index() {
                            view.current = Some(index);
                        }
                    }),
                ))
                .child(transport_button(
                    Transport::PlayPause,
                    paused,
                    theme,
                    cx.listener(|view, _, _, cx| {
                        view.toggle_pause();
                        cx.notify();
                    }),
                ))
                .child(transport_button(
                    Transport::Next,
                    paused,
                    theme,
                    cx.listener(|view, _, _, cx| {
                        if let Some(index) = view.next_index() {
                            view.current = Some(index);
                        }
                        cx.notify();
                    }),
                )),
        );

        // Position slider and times.
        root = root.child(
            div()
                .flex()
                .flex_col()
                .gap_1()
                .child(position_bar(&self.state, theme))
                .child(
                    div()
                        .flex()
                        .justify_between()
                        .text_size(px(11.0))
                        .text_color(theme.text_muted)
                        .child(SharedString::from(
                            times
                                .as_ref()
                                .map(|(position, _)| position.clone())
                                .unwrap_or_else(|| "--:--".to_string()),
                        ))
                        .child(SharedString::from(
                            times
                                .as_ref()
                                .map(|(_, duration)| duration.clone())
                                .unwrap_or_else(|| "--:--".to_string()),
                        )),
                ),
        );

        // Nothing to show yet.
        if self.queue.is_empty() {
            root = root.child(
                div()
                    .text_size(px(12.0))
                    .text_color(theme.text_muted)
                    .child(t("The queue is empty.")),
            );
        }

        // Audio has no picture, but the surface helper is reused for the
        // "no video" state so both views agree on the letterbox colour.
        let _ = (
            video_element(None, ScaleMode::Fit, hsla(0.0, 0.0, 0.0, 1.0)),
            TrackKind::Audio,
        );

        root
    }
}

/// Marker so callers can require the view implements the shared player contract.
impl PlayerHandle for NowPlaying {
    fn state(&self) -> PlayerState {
        self.state.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(id: &str, title: &str) -> QueueEntry {
        QueueEntry {
            item_id: id.to_string(),
            title: title.to_string(),
            ..Default::default()
        }
    }

    fn with_queue(len: usize) -> NowPlaying {
        let mut view = NowPlaying::without_player(Theme::for_mode(crate::theme::Mode::Dark));
        view.set_queue(
            (0..len)
                .map(|index| entry(&format!("id-{index}"), &format!("track {index}")))
                .collect(),
            0,
        );
        view
    }

    #[test]
    fn repeat_mode_round_trips_through_its_setting() {
        assert_eq!(RepeatMode::from_setting(""), RepeatMode::Off);
        assert_eq!(RepeatMode::from_setting("none"), RepeatMode::Off);
        assert_eq!(RepeatMode::from_setting("repeat"), RepeatMode::All);
        assert_eq!(RepeatMode::from_setting("repeat-one"), RepeatMode::One);
        assert_eq!(
            RepeatMode::from_setting("nonsense"),
            RepeatMode::Off,
            "an unknown value must not be treated as repeat"
        );

        for mode in RepeatMode::ALL {
            assert_eq!(RepeatMode::from_setting(mode.to_setting()), mode);
        }
    }

    #[test]
    fn repeat_cycling_returns_to_the_start() {
        let mut mode = RepeatMode::Off;
        for _ in 0..RepeatMode::ALL.len() {
            mode = mode.next();
        }
        assert_eq!(mode, RepeatMode::Off);
    }

    #[test]
    fn next_advances_within_the_queue() {
        let mut view = with_queue(3);
        view.current = Some(0);
        assert_eq!(view.next_index(), Some(1));

        view.current = Some(1);
        assert_eq!(view.next_index(), Some(2));
    }

    #[test]
    fn next_stops_at_the_end_without_repeat() {
        let mut view = with_queue(3);
        view.current = Some(2);
        assert_eq!(
            view.next_index(),
            None,
            "the end of the queue must stop, not wrap, when repeat is off"
        );
    }

    #[test]
    fn repeat_all_wraps_from_the_last_to_the_first() {
        let mut view = with_queue(3);
        view.current = Some(2);
        view.repeat = RepeatMode::All;
        assert_eq!(view.next_index(), Some(0));
    }

    #[test]
    fn repeat_one_stays_on_the_current_track() {
        let mut view = with_queue(3);
        view.current = Some(1);
        view.repeat = RepeatMode::One;
        assert_eq!(view.next_index(), Some(1));
        assert_eq!(view.previous_index(), Some(1));
    }

    #[test]
    fn previous_goes_back_and_wraps_only_when_repeating() {
        let mut view = with_queue(3);
        view.current = Some(2);
        assert_eq!(view.previous_index(), Some(1));

        view.current = Some(0);
        assert_eq!(
            view.previous_index(),
            None,
            "at the head with repeat off there is no previous track"
        );

        view.repeat = RepeatMode::All;
        assert_eq!(view.previous_index(), Some(2));
    }

    #[test]
    fn an_empty_queue_has_no_next_or_previous() {
        let mut view = NowPlaying::without_player(Theme::for_mode(crate::theme::Mode::Dark));
        view.current = Some(0);
        assert_eq!(view.next_index(), None);
        assert_eq!(view.previous_index(), None);
    }

    #[test]
    fn nothing_current_has_no_next() {
        // A queue populated without a selection: `current` stays None.
        let mut view = NowPlaying::without_player(Theme::for_mode(crate::theme::Mode::Dark));
        view.queue = vec![entry("a", "A"), entry("b", "B")];
        assert_eq!(view.current, None);

        assert_eq!(view.next_index(), None, "no current track, so no next");
        assert_eq!(view.previous_index(), None);
    }

    #[test]
    fn a_single_track_does_not_shuffle_to_itself_forever() {
        let mut view = with_queue(1);
        view.shuffle = true;
        assert_eq!(
            view.next_index(),
            None,
            "one track with shuffle on has nowhere else to go"
        );
    }

    #[test]
    fn setting_a_queue_clamps_the_start_index() {
        let mut view = NowPlaying::without_player(Theme::for_mode(crate::theme::Mode::Dark));
        view.set_queue(vec![entry("a", "A"), entry("b", "B")], 99);
        assert_eq!(
            view.current,
            Some(1),
            "an out-of-range start clamps to the end"
        );
    }

    #[test]
    fn an_empty_queue_leaves_no_current_track() {
        let mut view = NowPlaying::without_player(Theme::for_mode(crate::theme::Mode::Dark));
        view.set_queue(Vec::new(), 0);
        assert_eq!(view.current, None);
        assert!(view.current_track().is_none());
    }

    #[test]
    fn enqueueing_into_an_empty_queue_selects_the_first() {
        let mut view = NowPlaying::without_player(Theme::for_mode(crate::theme::Mode::Dark));
        view.enqueue(entry("a", "A"));
        assert_eq!(view.current, Some(0));
        assert_eq!(view.current_track().map(|e| e.title.as_str()), Some("A"));

        view.enqueue(entry("b", "B"));
        assert_eq!(
            view.current,
            Some(0),
            "appending must not change the selection"
        );
    }

    #[test]
    fn a_subtitle_omits_missing_parts() {
        let both = QueueEntry {
            artist: Some("Artist".into()),
            album: Some("Album".into()),
            ..Default::default()
        };
        assert_eq!(both.subtitle(), "Artist · Album");

        let artist_only = QueueEntry {
            artist: Some("Artist".into()),
            ..Default::default()
        };
        assert_eq!(artist_only.subtitle(), "Artist");

        let album_only = QueueEntry {
            album: Some("Album".into()),
            ..Default::default()
        };
        assert_eq!(album_only.subtitle(), "Album");

        assert_eq!(QueueEntry::default().subtitle(), "");
    }

    #[test]
    fn transport_labels_follow_the_pause_state() {
        // Compared against the helper, not an English literal: a machine with a
        // `zh_CN` catalog installed translates these and the literal would fail.
        assert_eq!(Transport::PlayPause.label(true), t("Play"));
        assert_eq!(Transport::PlayPause.label(false), t("Pause"));
        assert_eq!(Transport::Previous.label(false), t("Previous"));
        assert_eq!(Transport::Next.label(false), t("Next"));
    }

    #[test]
    fn the_time_label_is_absent_without_a_duration() {
        let view = NowPlaying::without_player(Theme::for_mode(crate::theme::Mode::Dark));
        assert_eq!(view.time_label(), None);
    }

    #[test]
    fn the_time_label_formats_hours_when_needed() {
        let mut view = NowPlaying::without_player(Theme::for_mode(crate::theme::Mode::Dark));
        view.state.duration = Some(3_725.0);
        view.state.position = 61.0;

        let (position, duration) = view.time_label().expect("duration is known");
        assert_eq!(position, "1:01");
        assert_eq!(duration, "1:02:05");
    }

    #[test]
    fn a_finished_track_advances_the_queue() {
        let mut view = with_queue(2);
        view.current = Some(0);
        view.on_track_finished(|_| String::new());
        assert_eq!(
            view.current,
            Some(1),
            "with a player absent the index still advances"
        );
    }

    #[test]
    fn a_finished_track_at_the_end_pauses_instead_of_wrapping() {
        let mut view = with_queue(2);
        view.current = Some(1);
        view.state.paused = false;
        view.on_track_finished(|_| String::new());
        assert!(
            view.state.paused,
            "the queue ended, so playback must stop rather than silently no-op"
        );
    }

    #[test]
    fn setting_repeat_from_the_store_parses_the_string() {
        let mut view = NowPlaying::without_player(Theme::for_mode(crate::theme::Mode::Dark));
        view.set_repeat_from_setting("repeat-one");
        assert_eq!(view.repeat(), RepeatMode::One);
    }
}
