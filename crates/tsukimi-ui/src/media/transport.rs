//! Playback state the views render from, and a small adapter over `MpvPlayer`.
//!
//! # Relationship to `tsukimi-mpv`
//!
//! `tsukimi-mpv` owns the player: [`MpvPlayer`] plus its `Track`, `TrackKind`,
//! `TrackSelection`, `PlayerEvent` and `PropertyChange` types. This module does
//! **not** re-declare any of them — an earlier draft defined a parallel
//! `Transport::Track`, which would have left two incompatible track types in the
//! tree. Everything here either re-exports mpv's types or builds on them.
//!
//! What is added is a single flat [`PlayerState`] snapshot, because the views
//! render from one clone per frame and should not be stitching together seven
//! `mpv.property()` round-trips in the paint path. [`PlayerState`] is folded from
//! `PlayerEvent`s by [`PlayerState::apply`], which is the whole event handling
//! contract in one place and is unit-testable without mpv.

use tsukimi_mpv::{
    EndReason,
    MpvPlayer,
    PlayerEvent,
    PropertyChange,
    PropertyValueType,
};
use tsukimi_platform::i18n::t;

// Re-exported so the views import tracks from one place without depending on the
// mpv crate's module layout.
pub use tsukimi_mpv::{
    Track,
    TrackKind,
    TrackSelection,
};

/// Playback state the views render.
///
/// A snapshot rather than live properties: cloned once per repaint, so the render
/// path takes no locks and issues no FFI.
#[derive(Debug, Clone, PartialEq)]
pub struct PlayerState {
    pub paused: bool,
    /// Position in seconds.
    pub position: f64,
    /// Duration in seconds; `None` until the container is parsed.
    pub duration: Option<f64>,
    /// End of the demuxer cache, as a playback position in seconds.
    ///
    /// Folded from mpv's `demuxer-cache-time`, which is the cache end in the file's
    /// own timeline (`time-pos` plus the cached duration). `None` while the cache
    /// is inactive or has no extent (a plain local file), which the seek bar draws
    /// as "no fill" instead of keeping the previous file's extent. mpv can briefly
    /// report a value behind the playhead for an empty cache; [`Self::buffered_progress`]
    /// clamps that to the played fraction, so the bar never shrinks below it.
    pub buffered: Option<f64>,
    /// Volume 0-100.
    pub volume: f64,
    pub muted: bool,
    /// Playback speed multiplier.
    pub speed: f64,
    pub tracks: Vec<Track>,
    /// True while the demuxer is paused for cache: the spinner, not the picture.
    pub buffering: bool,
    /// True between opening a file and the first decoded frame.
    pub loading: bool,
    /// Set when playback failed; the view shows this instead of the video.
    pub error: Option<String>,
    /// `true` once a file has been loaded and can be seeked.
    pub seekable: bool,
}

impl Default for PlayerState {
    fn default() -> Self {
        Self {
            paused: false,
            position: 0.0,
            duration: None,
            buffered: None,
            volume: 100.0,
            muted: false,
            speed: 1.0,
            tracks: Vec::new(),
            buffering: false,
            loading: true,
            error: None,
            seekable: false,
        }
    }
}

impl PlayerState {
    /// Applies one event, reporting whether anything drawn may have changed.
    ///
    /// The report is computed field by field rather than by comparing against a
    /// clone of the previous state: `time-pos` arrives several times a second and
    /// cloning `tracks` for every position tick was pure overhead. Every field an
    /// event can write is covered, so a change to the position, the subtitles, the
    /// cache extent or an error is never missed.
    ///
    /// Taking the whole [`PlayerEvent`] means the UI's event loop is one match and
    /// the state transitions are testable without an mpv instance.
    pub fn apply(&mut self, event: &PlayerEvent) -> bool {
        match event {
            PlayerEvent::FileLoaded { duration } => {
                // A new file has no known cache extent; the previous file's fill
                // must not survive into it.
                let changed = self.loading
                    || self.buffering
                    || !self.seekable
                    || self.error.is_some()
                    || self.position != 0.0
                    || self.buffered.is_some()
                    || self.duration != *duration;
                self.loading = false;
                self.buffering = false;
                self.seekable = true;
                self.error = None;
                self.position = 0.0;
                self.buffered = None;
                self.duration = *duration;
                changed
            }
            PlayerEvent::EndFile { reason, error } => {
                // The cache is gone with the file, so its fill is cleared here and
                // not kept until the property reports unavailable.
                let mut changed =
                    self.seekable || self.loading || self.buffering || self.buffered.is_some();
                self.seekable = false;
                self.loading = false;
                self.buffering = false;
                self.buffered = None;
                if *reason == EndReason::Error {
                    // The one placeholder the player overlay shows, so it is
                    // translated; mpv's own message is passed through as-is.
                    let message = error.clone().unwrap_or_else(|| t("playback failed"));
                    if self.error.as_deref() != Some(message.as_str()) {
                        self.error = Some(message);
                        changed = true;
                    }
                }
                // A normal end, a user stop, or shutdown keeps the last frame
                // rather than showing an error.
                changed
            }
            PlayerEvent::Seeking(seeking) => {
                // A seek is a load, not a stall: show the spinner the same way.
                let changed = self.loading != *seeking;
                self.loading = *seeking;
                changed
            }
            PlayerEvent::PlaybackRestart => {
                let changed = self.loading || self.buffering;
                self.loading = false;
                self.buffering = false;
                changed
            }
            PlayerEvent::TracksChanged(tracks) => {
                if self.tracks.as_slice() == tracks.as_slice() {
                    false
                } else {
                    self.tracks = tracks.clone();
                    true
                }
            }
            PlayerEvent::VideoSizeChanged { .. } => {
                // The surface reads the size from the frame itself; the event is
                // only a repaint trigger.
                let changed = self.loading;
                self.loading = false;
                changed
            }
            PlayerEvent::Property(change) => self.apply_property(change),
            // `Log`, `QueueOverflow` and `Shutdown` do not change renderable
            // state; `Shutdown` is handled by the owning view.
            PlayerEvent::Log { .. } | PlayerEvent::QueueOverflow | PlayerEvent::Shutdown => false,
        }
    }

    fn apply_property(&mut self, change: &PropertyChange) -> bool {
        match change {
            PropertyChange::Position(position) => {
                // An unavailable read is not a rewind; only a real value moves
                // the playhead, and an identical repeat is not a repaint.
                match position {
                    Some(position) if *position != self.position => {
                        self.position = *position;
                        true
                    }
                    _ => false,
                }
            }
            PropertyChange::Duration(duration) => {
                let changed = self.duration != *duration;
                self.duration = *duration;
                changed
            }
            PropertyChange::Paused(paused) => {
                std::mem::replace(&mut self.paused, *paused) != *paused
            }
            PropertyChange::Volume(volume) => {
                let changed = self.volume != *volume;
                self.volume = *volume;
                changed
            }
            PropertyChange::Muted(muted) => std::mem::replace(&mut self.muted, *muted) != *muted,
            PropertyChange::Speed(speed) => {
                let changed = self.speed != *speed;
                self.speed = *speed;
                changed
            }
            PropertyChange::PausedForCache(buffering) => {
                std::mem::replace(&mut self.buffering, *buffering) != *buffering
            }
            PropertyChange::CacheTime(buffered) => {
                let changed = self.buffered != *buffered;
                self.buffered = *buffered;
                changed
            }
            // The end-of-file flag is an action trigger for the view, which owns
            // the end action; it is not something the snapshot draws.
            PropertyChange::EofReached(_) => false,
        }
    }

    /// Fraction played, clamped, for the seek bar.
    pub fn progress(&self) -> f64 {
        match self.duration {
            Some(duration) if duration > 0.0 => (self.position / duration).clamp(0.0, 1.0),
            _ => 0.0,
        }
    }

    /// Fraction buffered, clamped, and never behind the playhead.
    pub fn buffered_progress(&self) -> f64 {
        match (self.duration, self.buffered) {
            (Some(duration), Some(buffered)) if duration > 0.0 => {
                (buffered / duration).clamp(self.progress(), 1.0)
            }
            _ => 0.0,
        }
    }

    /// Tracks of one kind, in mpv's order.
    pub fn tracks_of(&self, kind: TrackKind) -> impl Iterator<Item = &Track> {
        self.tracks.iter().filter(move |track| track.kind == kind)
    }

    /// The selected track of one kind.
    pub fn selected_track(&self, kind: TrackKind) -> Option<&Track> {
        self.tracks_of(kind).find(|track| track.selected)
    }

    pub fn has_video(&self) -> bool {
        self.tracks_of(TrackKind::Video).next().is_some()
    }

    /// Whether there is more than one audio track to choose between.
    pub fn has_audio_choice(&self) -> bool {
        self.tracks_of(TrackKind::Audio).count() > 1
    }

    pub fn has_subtitles(&self) -> bool {
        self.tracks_of(TrackKind::Subtitle).next().is_some()
    }
}

/// Convenience wrapper over [`PlayerState::apply`] for a whole batch.
pub fn fold_events(state: &mut PlayerState, events: &[PlayerEvent]) {
    for event in events {
        state.apply(event);
    }
}

/// What a view that owns a player exposes to its host.
///
/// Implemented by both the video player and the audio now-playing view, so a host
/// can show a position, report progress, or drive a global transport shortcut
/// without knowing which kind of view it holds.
pub trait PlayerHandle {
    fn state(&self) -> PlayerState;
}

/// Reloads the flat snapshot from the player.
///
/// Used on first render and after any command the UI issued itself, where waiting
/// for the event round-trip to arrive would leave the controls one frame behind.
/// Every call is a handful of command-thread round-trips, so this belongs in a
/// command handler, never in `render`.
pub fn snapshot_from(player: &MpvPlayer) -> PlayerState {
    let mut state = PlayerState {
        // A live `MpvPlayer` always has a sink; an absent frame means the first
        // one has not been rendered yet.
        paused: player.paused().unwrap_or(false),
        volume: player.volume().unwrap_or(100.0),
        muted: player.muted().unwrap_or(false),
        speed: player.speed().unwrap_or(1.0),
        tracks: player.tracks().unwrap_or_default(),
        ..PlayerState::default()
    };

    // `position`/`duration` report `PROPERTY_UNAVAILABLE` before a file is loaded;
    // `MpvPlayer` already maps that to `Ok(None)` rather than an error.
    state.position = player.position().unwrap_or(None).unwrap_or(0.0);
    state.duration = player.duration().unwrap_or(None);
    // The buffered bar's extent, read once for the snapshot; later changes arrive
    // as `PropertyChange::CacheTime`.
    state.buffered = player
        .property("demuxer-cache-time", PropertyValueType::Double)
        .ok()
        .and_then(|value| value.as_f64());
    state.seekable = state.duration.is_some();
    state.loading = !state.seekable;
    state
}

#[cfg(test)]
mod tests {
    use super::*;
    use tsukimi_mpv::EndReason;

    fn track(id: i64, kind: TrackKind, selected: bool) -> Track {
        Track {
            id,
            kind,
            title: Some(format!("track {id}")),
            lang: None,
            codec: None,
            selected,
            external: false,
        }
    }

    #[test]
    fn progress_is_a_clamped_fraction() {
        let state = PlayerState {
            position: 30.0,
            duration: Some(120.0),
            ..Default::default()
        };
        assert!((state.progress() - 0.25).abs() < f64::EPSILON);

        let past_end = PlayerState {
            position: 500.0,
            duration: Some(120.0),
            ..Default::default()
        };
        assert_eq!(past_end.progress(), 1.0);
    }

    #[test]
    fn progress_is_zero_without_a_duration() {
        let state = PlayerState {
            position: 30.0,
            duration: None,
            ..Default::default()
        };
        assert_eq!(state.progress(), 0.0);
        assert_eq!(state.buffered_progress(), 0.0);
    }

    #[test]
    fn buffered_never_reports_less_than_played() {
        let stale = PlayerState {
            position: 60.0,
            duration: Some(120.0),
            buffered: Some(10.0),
            ..Default::default()
        };
        assert_eq!(
            stale.buffered_progress(),
            0.5,
            "a cache report behind the playhead must not shrink the bar"
        );
    }

    #[test]
    fn buffered_is_clamped_to_one() {
        let state = PlayerState {
            position: 0.0,
            duration: Some(100.0),
            buffered: Some(500.0),
            ..Default::default()
        };
        assert_eq!(state.buffered_progress(), 1.0);
    }

    #[test]
    fn tracks_are_filtered_by_kind() {
        let state = PlayerState {
            tracks: vec![
                track(1, TrackKind::Video, true),
                track(2, TrackKind::Audio, false),
                track(3, TrackKind::Audio, true),
                track(4, TrackKind::Subtitle, true),
            ],
            ..Default::default()
        };

        assert_eq!(state.tracks_of(TrackKind::Audio).count(), 2);
        assert_eq!(
            state.selected_track(TrackKind::Audio).map(|t| t.id),
            Some(3)
        );
        assert_eq!(
            state.selected_track(TrackKind::Video).map(|t| t.id),
            Some(1)
        );
        assert!(state.has_audio_choice());
        assert!(state.has_subtitles());
        assert!(state.has_video());
    }

    #[test]
    fn a_single_audio_track_is_not_a_choice() {
        let state = PlayerState {
            tracks: vec![track(1, TrackKind::Audio, true)],
            ..Default::default()
        };
        assert!(!state.has_audio_choice());
        assert!(!state.has_subtitles());
    }

    #[test]
    fn a_state_without_tracks_reports_no_streams() {
        let state = PlayerState::default();
        assert!(!state.has_video());
        assert!(!state.has_subtitles());
        assert_eq!(state.selected_track(TrackKind::Audio), None);
    }

    #[test]
    fn file_loaded_clears_the_loading_state() {
        let mut state = PlayerState {
            loading: true,
            error: Some("previous failure".into()),
            ..Default::default()
        };
        state.apply(&PlayerEvent::FileLoaded {
            duration: Some(90.0),
        });

        assert!(!state.loading);
        assert!(state.seekable);
        assert_eq!(state.duration, Some(90.0));
        assert_eq!(state.error, None, "a successful load clears a prior error");
        assert_eq!(state.position, 0.0);
    }

    #[test]
    fn an_end_of_file_error_is_surfaced() {
        let mut state = PlayerState::default();
        state.apply(&PlayerEvent::EndFile {
            reason: EndReason::Error,
            error: Some("http 404".into()),
        });
        assert_eq!(state.error.as_deref(), Some("http 404"));
        assert!(!state.seekable);
    }

    #[test]
    fn an_end_of_file_error_without_a_message_still_reports_failure() {
        let mut state = PlayerState::default();
        state.apply(&PlayerEvent::EndFile {
            reason: EndReason::Error,
            error: None,
        });
        assert!(
            state.error.is_some(),
            "an error end must not look like success"
        );
    }

    #[test]
    fn a_normal_end_is_not_an_error() {
        let mut state = PlayerState::default();
        state.apply(&PlayerEvent::EndFile {
            reason: EndReason::Eof,
            error: None,
        });
        assert_eq!(state.error, None);
        assert!(!state.seekable, "a finished file cannot be seeked");
    }

    #[test]
    fn properties_update_the_flat_state() {
        let mut state = PlayerState::default();
        state.apply(&PlayerEvent::Property(PropertyChange::Position(Some(12.5))));
        state.apply(&PlayerEvent::Property(PropertyChange::Volume(60.0)));
        state.apply(&PlayerEvent::Property(PropertyChange::Muted(true)));
        state.apply(&PlayerEvent::Property(PropertyChange::Speed(1.5)));
        state.apply(&PlayerEvent::Property(PropertyChange::Duration(Some(
            100.0,
        ))));

        assert_eq!(state.position, 12.5);
        assert_eq!(state.volume, 60.0);
        assert!(state.muted);
        assert_eq!(state.speed, 1.5);
        assert_eq!(state.duration, Some(100.0));
    }

    #[test]
    fn an_unavailable_position_keeps_the_previous_value() {
        let mut state = PlayerState::default();
        state.apply(&PlayerEvent::Property(PropertyChange::Position(Some(30.0))));
        state.apply(&PlayerEvent::Property(PropertyChange::Position(None)));
        assert_eq!(
            state.position, 30.0,
            "a transient unavailable read must not rewind the playhead"
        );
    }

    #[test]
    fn buffering_tracks_the_cache_stall() {
        let mut state = PlayerState::default();
        state.apply(&PlayerEvent::Property(PropertyChange::PausedForCache(true)));
        assert!(state.buffering);
        state.apply(&PlayerEvent::Property(PropertyChange::PausedForCache(
            false,
        )));
        assert!(!state.buffering);
    }

    #[test]
    fn a_seek_shows_the_spinner_between_start_and_restart() {
        let mut state = PlayerState::default();
        state.apply(&PlayerEvent::FileLoaded {
            duration: Some(60.0),
        });
        assert!(!state.loading);

        state.apply(&PlayerEvent::Seeking(true));
        assert!(state.loading, "a seek must show the spinner");
        state.apply(&PlayerEvent::PlaybackRestart);
        assert!(!state.loading);
    }

    #[test]
    fn track_changes_replace_the_list() {
        let mut state = PlayerState::default();
        state.apply(&PlayerEvent::TracksChanged(vec![
            track(1, TrackKind::Video, true),
            track(2, TrackKind::Audio, true),
        ]));
        assert_eq!(state.tracks.len(), 2);
        assert_eq!(
            state.selected_track(TrackKind::Audio).map(|t| t.id),
            Some(2)
        );
    }

    #[test]
    fn log_events_do_not_disturb_state() {
        let mut state = PlayerState::default();
        let before = state.clone();
        assert!(!state.apply(&PlayerEvent::QueueOverflow));
        assert_eq!(state, before);
    }

    /// The change report replaces the old `state != before` clone: a repeated
    /// position must be free, and every field an event writes must still raise it.
    #[test]
    fn only_a_real_change_is_reported() {
        let mut state = PlayerState::default();

        assert!(
            state.apply(&PlayerEvent::Property(PropertyChange::Position(Some(5.0)))),
            "a new position is a change"
        );
        assert!(
            !state.apply(&PlayerEvent::Property(PropertyChange::Position(Some(5.0)))),
            "the same position again is not"
        );
        assert!(
            !state.apply(&PlayerEvent::Property(PropertyChange::Position(None))),
            "an unavailable read must not look like a rewind"
        );
        assert!(state.apply(&PlayerEvent::Property(PropertyChange::Paused(true))));
        assert!(!state.apply(&PlayerEvent::Property(PropertyChange::Paused(true))));
        assert!(state.apply(&PlayerEvent::Property(PropertyChange::Duration(Some(90.0)))));
        assert!(
            !state.apply(&PlayerEvent::Property(PropertyChange::Duration(Some(90.0)))),
            "a repeated duration is not a repaint"
        );
        assert!(
            !state.apply(&PlayerEvent::Property(PropertyChange::EofReached(true))),
            "the end flag is an action trigger, not drawable state"
        );
    }

    #[test]
    fn the_cache_extent_drives_the_buffered_bar_and_can_clear() {
        let mut state = PlayerState {
            position: 10.0,
            duration: Some(100.0),
            ..Default::default()
        };
        assert_eq!(state.buffered_progress(), 0.0, "nothing buffered yet");

        assert!(
            state.apply(&PlayerEvent::Property(PropertyChange::CacheTime(Some(
                40.0
            )))),
            "a cache report is a visual change"
        );
        assert!((state.buffered_progress() - 0.4).abs() < f64::EPSILON);
        assert!(
            !state.apply(&PlayerEvent::Property(PropertyChange::CacheTime(Some(
                40.0
            )))),
            "the same extent is not"
        );

        assert!(state.apply(&PlayerEvent::Property(PropertyChange::CacheTime(None))));
        assert_eq!(
            state.buffered_progress(),
            0.0,
            "an unknown cache must clear the fill instead of keeping a stale one"
        );
        assert!(!state.apply(&PlayerEvent::Property(PropertyChange::CacheTime(None))));

        // Unloading the file takes the cache with it, even if no unavailable
        // property change is delivered before the end.
        state.apply(&PlayerEvent::Property(PropertyChange::CacheTime(Some(
            40.0,
        ))));
        assert!(state.apply(&PlayerEvent::EndFile {
            reason: EndReason::Stop,
            error: None,
        }));
        assert_eq!(state.buffered, None, "an ended file has no buffered extent");
    }

    #[test]
    fn an_identical_track_list_is_not_a_repaint() {
        let tracks = vec![
            track(1, TrackKind::Video, true),
            track(2, TrackKind::Audio, true),
        ];
        let mut state = PlayerState::default();
        assert!(
            state.apply(&PlayerEvent::TracksChanged(tracks.clone())),
            "the first list is a change"
        );
        assert!(
            !state.apply(&PlayerEvent::TracksChanged(tracks.clone())),
            "mpv re-sends track-list freely; an identical list is no repaint"
        );

        let mut changed = tracks;
        changed[1].selected = false;
        assert!(
            state.apply(&PlayerEvent::TracksChanged(changed)),
            "a selection change is a visible change"
        );
    }

    #[test]
    fn folding_a_batch_matches_applying_one_at_a_time() {
        let events = [
            PlayerEvent::FileLoaded {
                duration: Some(10.0),
            },
            PlayerEvent::Property(PropertyChange::Position(Some(5.0))),
            PlayerEvent::Property(PropertyChange::Paused(true)),
        ];

        let mut batch = PlayerState::default();
        fold_events(&mut batch, &events);

        let mut single = PlayerState::default();
        for event in &events {
            single.apply(event);
        }

        assert_eq!(batch, single);
        assert!(batch.paused);
        assert_eq!(batch.position, 5.0);
    }
}
