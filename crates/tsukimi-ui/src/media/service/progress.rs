//! Session reports follow the lifetime of a negotiated stream, including when
//! the player is minimised. A slow server gets the latest position only.

use std::{
    sync::Arc,
    time::{
        Duration,
        Instant,
    },
};

use tokio::sync::watch;
use tsukimi_core::{
    client::{
        JellyfinClient,
        PlaybackReport,
        runtime,
    },
    models::Back,
    settings::{
        Settings,
        SettingsHandle,
    },
};

use super::{
    PlayRequest,
    PlayerState,
};

const INTERVAL: Duration = Duration::from_secs(10);

pub(super) struct Progress {
    client: Arc<JellyfinClient>,
    back: Back,
    settings: watch::Receiver<Settings>,
    stream: Option<watch::Sender<(PlaybackReport, f64)>>,
    last_report: Instant,
}

impl Progress {
    pub(super) fn new(request: &PlayRequest, settings: &SettingsHandle) -> Option<Self> {
        Some(Self {
            client: request.client.clone()?,
            back: request.back.clone(),
            settings: settings.changes(),
            stream: None,
            last_report: Instant::now(),
        })
    }

    pub(super) fn sample(&mut self, state: &PlayerState) {
        if !self.settings.borrow().playback.progress_enabled {
            self.stream = None;
            return;
        }
        if !state.seekable || state.loading || state.error.is_some() {
            return;
        }
        // FileLoaded resets the clock before mpv publishes the resume position.
        if !state.position.is_finite() || state.position <= 0.0 {
            return;
        }
        if let Some(stream) = &self.stream {
            if self.last_report.elapsed() < INTERVAL || stream.borrow().1 == state.position {
                return;
            }
            stream.send_replace((PlaybackReport::Progress, state.position));
        } else {
            let first = (PlaybackReport::Start, state.position);
            let (tx, mut rx) = watch::channel(first);
            let client = Arc::clone(&self.client);
            let settings = self.settings.clone();
            let back = self.back.clone();
            // One worker per playing item serialises Start, Progress and Stop.
            // Closing the channel delivers the final position even on replacement.
            runtime().spawn(async move {
                let (mut kind, mut position) = first;
                while settings.borrow().playback.progress_enabled {
                    if client
                        .report(&back.at_seconds(position), kind)
                        .await
                        .is_err()
                    {
                        tracing::warn!(?kind, "playback report failed");
                    }
                    if kind == PlaybackReport::Stop {
                        break;
                    }
                    if rx.changed().await.is_err() {
                        kind = PlaybackReport::Stop;
                    } else {
                        (kind, position) = *rx.borrow_and_update();
                    }
                }
            });
            self.stream = Some(tx);
        }
        self.last_report = Instant::now();
    }

    pub(super) fn finish(mut self, state: &PlayerState) {
        if self.stream.is_none() {
            self.sample(state);
        }
        if let Some(stream) = self.stream {
            let position = if !state.loading && state.position.is_finite() && state.position > 0.0 {
                state.position
            } else {
                stream.borrow().1
            };
            stream.send_replace((PlaybackReport::Stop, position));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library::data::test_support::FakeServer;

    #[test]
    fn only_confirmed_playback_reports_and_stop_follows_progress() {
        let server = FakeServer::start(vec![("Sessions/Playing", 200, "{}")]);
        let mut request = super::super::tests::request("local-test");
        request.client = server.session().client();
        let settings = super::super::tests::settings();
        let mut progress = Progress::new(&request, &settings).expect("client available");
        let mut state = PlayerState::default();
        progress.sample(&state);
        assert!(progress.stream.is_none());
        state.loading = false;
        state.seekable = true;
        state.position = 12.0;
        settings.update(|s| s.playback.progress_enabled = false);
        progress.sample(&state);
        assert!(progress.stream.is_none());
        settings.update(|s| s.playback.progress_enabled = true);
        progress.sample(&state);
        let wait = |count| {
            let deadline = Instant::now() + Duration::from_secs(5);
            while server.count("Sessions/Playing") < count {
                assert!(Instant::now() < deadline, "missing report {count}");
                std::thread::sleep(Duration::from_millis(10));
            }
        };
        wait(1);
        state.position = 23.0;
        progress.last_report -= INTERVAL;
        progress.sample(&state);
        wait(2);
        progress.finish(&state);
        wait(3);
        let paths = server.hits();
        assert!(paths[0].contains("Sessions/Playing?"));
        assert!(paths[1].contains("Sessions/Playing/Progress?"));
        assert!(paths[2].contains("Sessions/Playing/Stopped?"));
    }
}
