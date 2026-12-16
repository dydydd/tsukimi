//! The handoff from a library screen to the player.
//!
//! The library knows what to play and how (a negotiated URL plus the session
//! report the server expects), but playback belongs to `ui-media`. Rather than
//! have the library call into a view it does not own, it publishes a
//! [`PlayRequest`] to a process-wide handler that the player installs. When no
//! player is installed the request is dropped with a log line, which is correct
//! for the login screen and for tests.

use std::sync::{
    Mutex,
    OnceLock,
};

use tsukimi_core::{
    client::JellyfinClient,
    models::{
        Back,
        MediaItem,
        MediaSource,
    },
};

/// Everything the player needs to start, negotiated before the handoff so the
/// library can report a failure on the page the user is looking at.
#[derive(Debug, Clone)]
pub struct PlayRequest {
    pub item: MediaItem,
    /// The stream URL, already carrying its credentials.
    pub url: String,
    /// The report method the server was told about; the session reports must
    /// claim the same one.
    pub back: Back,
    /// Where to start, in seconds. Non-zero for play-from-resume.
    pub start_seconds: f64,
}

type Handler = Box<dyn Fn(PlayRequest) + Send + Sync>;

fn handler_slot() -> &'static Mutex<Option<Handler>> {
    static SLOT: OnceLock<Mutex<Option<Handler>>> = OnceLock::new();
    SLOT.get_or_init(|| Mutex::new(None))
}

/// Serialises everything that installs or replaces the process-wide handler.
///
/// The handler is a single global slot, so two tests that each install one will
/// race: whichever runs second wins, and the loser's [`play`] call posts into the
/// other test's channel. That produced a test that failed on correct code and
/// passed when the suite happened to run it first.
///
/// Exposed here rather than redefined in each test module so there is exactly one
/// lock guarding the one global. Any test that calls [`set_handler`] must hold
/// this for its whole body.
#[cfg(test)]
pub(crate) fn install_guard() -> std::sync::MutexGuard<'static, ()> {
    static INSTALL: OnceLock<Mutex<()>> = OnceLock::new();
    INSTALL
        .get_or_init(|| Mutex::new(()))
        // A poisoned lock only means another test panicked while holding it; the
        // token still provides the mutual exclusion this needs.
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Installs `ui-media`'s player if it has registered one.
///
/// The player lives in a sibling module that this crate compiles unconditionally,
/// so the call is a no-op shell here: the media layer installs its own handler at
/// startup. This function exists so the shell has one place that says "the
/// player is the media module's business", instead of the library reaching into
/// `media::` directly.
pub fn install_media_player_if_absent() {
    // Nothing to do: `ui-media` registers its handler when it builds its views.
    // Left as a named seam so the handoff is discoverable from the library side.
}
pub fn set_handler(handler: impl Fn(PlayRequest) + Send + Sync + 'static) {
    if let Ok(mut slot) = handler_slot().lock() {
        *slot = Some(Box::new(handler));
    }
}

/// Whether a player is listening, so a screen can disable its play button instead
/// of silently doing nothing.
pub fn has_handler() -> bool {
    handler_slot()
        .lock()
        .map(|slot| slot.is_some())
        .unwrap_or(false)
}

/// Hands a request to the player. Returns `false` when nothing is listening.
pub fn play(request: PlayRequest) -> bool {
    match handler_slot().lock() {
        Ok(slot) => match slot.as_ref() {
            Some(handler) => {
                handler(request);
                true
            }
            None => {
                tracing::warn!(
                    item = %request.item.id,
                    "no playback handler installed; dropping play request"
                );
                false
            }
        },
        Err(_) => false,
    }
}

/// Negotiates playback for `item` and builds the request.
///
/// Runs the `PlaybackInfo` round trip, so a codec the server refuses is reported
/// as an error before the player is asked to open a URL it cannot decode. Falls
/// back to the client's direct-play URL when the server offers no source, which
/// is what the GTK build did for a single-file library.
pub async fn negotiate(
    client: &JellyfinClient, item: &MediaItem, start_seconds: f64,
) -> Result<PlayRequest, tsukimi_core::error::Error> {
    let request = tsukimi_core::client::PlaybackRequest::playing().start_seconds(start_seconds);
    let info = client.playback_info(&item.id, &request).await?;

    // The negotiated source wins over the one on the item: negotiation adds the
    // transcode URL and the play session id, and the item's own list was fetched
    // for a grid render long before this click.
    let source: MediaSource = info
        .media_sources
        .first()
        .cloned()
        .or_else(|| {
            item.media_sources
                .as_ref()
                .and_then(|sources| sources.first())
                .cloned()
        })
        .ok_or_else(|| {
            tsukimi_core::error::Error::Other("the server offered no playable source".into())
        })?;

    let stream = client.stream_url(&source, info.play_session_id.as_deref())?;
    let back = tsukimi_core::client::playback_state(
        item,
        &source,
        info.play_session_id.as_deref(),
        &stream.method,
    );
    let back = back.at_seconds(start_seconds);

    Ok(PlayRequest {
        item: item.clone(),
        url: stream.url,
        back,
        start_seconds,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{
        AtomicBool,
        Ordering,
    };

    #[test]
    fn installing_a_handler_routes_requests() {
        // The handler slot is process-global; take the shared guard so this test
        // cannot swap the handler out from under a concurrent player test.
        let _guard = install_guard();
        static CALLED: AtomicBool = AtomicBool::new(false);
        set_handler(|_| CALLED.store(true, Ordering::SeqCst));

        let request = PlayRequest {
            item: MediaItem::default(),
            url: "http://example.invalid/stream".into(),
            back: Back::default(),
            start_seconds: 12.0,
        };
        assert!(play(request));
        assert!(CALLED.load(Ordering::SeqCst));
        assert!(has_handler());
    }
}
