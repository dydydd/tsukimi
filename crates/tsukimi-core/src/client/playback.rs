//! Playback negotiation, stream URLs and session reporting.
//!
//! Three distinct concerns live here because they share one wire contract:
//!
//! 1. `Items/{id}/PlaybackInfo` — ask the server what it is willing to serve.
//! 2. Stream URL construction — direct play, `TranscodingUrl`, `DirectStreamUrl`.
//! 3. `Sessions/Playing*` — tell the server where we are, so the resume shelf
//!    and the server's own dashboards stay correct.

use crate::{
    error::{
        Error,
        Result,
    },
    models::{
        Back,
        MediaItem,
        MediaSource,
        PLAY_METHOD_DIRECT_PLAY,
        PLAY_METHOD_TRANSCODE,
        PlaybackInfo,
        TICKS_PER_SECOND,
    },
};

use super::jellyfin::{
    JellyfinClient,
    QueryPairs,
};

/// The device profile the server negotiates against.
///
/// Carried over verbatim from `src_legacy/client/stream_profile.json`, which
/// described a "take the stream as-is, transcode only to HLS" client. Changing
/// this silently changes what the server sends.
const DEVICE_PROFILE: &str = include_str!("stream_profile.json");

/// The raw profile, for tests and for callers that want to inspect or extend it
/// before sending.
pub const fn device_profile() -> &'static str {
    DEVICE_PROFILE
}

/// Parameters for `Items/{id}/PlaybackInfo`.
#[derive(Debug, Clone, Default)]
pub struct PlaybackRequest {
    /// Which media source, when the item has several (a season pack, a
    /// multi-version movie).
    pub media_source_id: Option<String>,
    /// Which subtitle the user picked. The server bakes it into the HLS
    /// manifest when it transcodes.
    pub subtitle_stream_index: Option<i64>,
    pub audio_stream_index: Option<i64>,
    /// Needed to resume live TV, where a transcode session is keyed by it.
    pub live_stream_id: Option<String>,
    /// `false` for a capability probe (the skip-intro lookup uses this), which
    /// tells the server not to allocate a transcode session.
    pub is_playback: bool,
    pub start_ticks: u64,
}

impl PlaybackRequest {
    /// A real playback negotiation.
    pub fn playing() -> Self {
        Self {
            is_playback: true,
            ..Self::default()
        }
    }

    /// A probe that must not start a transcode session.
    pub fn probing() -> Self {
        Self {
            is_playback: false,
            ..Self::default()
        }
    }

    pub fn media_source(mut self, id: impl Into<String>) -> Self {
        self.media_source_id = Some(id.into());
        self
    }

    pub fn subtitle(mut self, index: i64) -> Self {
        self.subtitle_stream_index = Some(index);
        self
    }

    pub fn audio(mut self, index: i64) -> Self {
        self.audio_stream_index = Some(index);
        self
    }

    pub fn live_stream(mut self, id: impl Into<String>) -> Self {
        self.live_stream_id = Some(id.into());
        self
    }

    pub fn start_seconds(mut self, seconds: f64) -> Self {
        self.start_ticks = crate::models::seconds_to_ticks(seconds);
        self
    }
}

/// `POST Items/{id}/PlaybackInfo`.
impl JellyfinClient {
    /// Negotiates playback. `EnableDirectPlay=false` forces the server to
    /// produce a transcode, which is the fallback path after mpv rejects a
    /// direct-play URL.
    pub async fn playback_info(&self, id: &str, request: &PlaybackRequest) -> Result<PlaybackInfo> {
        self.playback_info_inner(id, request, true).await
    }

    /// Negotiation for the retry after a failed direct play.
    ///
    /// Direct play is switched off so the reply carries a `TranscodingUrl` even
    /// for sources the server would otherwise hand over as a plain file.
    pub async fn fallback_playback_info(
        &self, id: &str, media_source_id: &str, live_stream_id: Option<&str>,
    ) -> Result<PlaybackInfo> {
        let request = PlaybackRequest {
            media_source_id: Some(media_source_id.to_string()),
            live_stream_id: live_stream_id.map(str::to_owned),
            is_playback: true,
            ..PlaybackRequest::default()
        };
        self.playback_info_inner(id, &request, false).await
    }

    async fn playback_info_inner(
        &self, id: &str, request: &PlaybackRequest, allow_direct_play: bool,
    ) -> Result<PlaybackInfo> {
        let path = format!("Items/{id}/PlaybackInfo");
        // Empty strings, not omitted keys: the server distinguishes "no
        // subtitle selected" from a missing parameter on some versions, and the
        // GTK client always sent them.
        let query = QueryPairs::new()
            .push("StartTimeTicks", request.start_ticks.to_string())
            .push("UserId", self.user_id())
            .push("AutoOpenLiveStream", "true")
            .push("IsPlayback", request.is_playback.to_string())
            .push(
                "MediaSourceId",
                request.media_source_id.clone().unwrap_or_default(),
            )
            .push(
                "SubtitleStreamIndex",
                request
                    .subtitle_stream_index
                    .map(|index| index.to_string())
                    .unwrap_or_default(),
            )
            .push_opt(
                "AudioStreamIndex",
                request.audio_stream_index.map(|index| index.to_string()),
            )
            .push_opt("LiveStreamId", request.live_stream_id.clone())
            .push_opt("EnableDirectPlay", (!allow_direct_play).then_some("false"));

        let profile: serde_json::Value = serde_json::from_str(DEVICE_PROFILE)
            .map_err(|error| Error::Other(format!("device profile is not valid JSON: {error}")))?;
        let mut info: PlaybackInfo = self.post(&path, &query, &profile).await?;
        // A version's MediaSourceId can differ from the library item. Jellyfin
        // expects the latter in the stream path even when ItemId was omitted.
        for source in &mut info.media_sources {
            if source.item_id.as_deref().is_none_or(str::is_empty) {
                source.item_id = Some(id.to_owned());
            }
        }
        Ok(info)
    }

    /// `GET MediaSegments/{id}` — intro/outro markers for the skip button.
    ///
    /// Emby does not serve this endpoint and the legacy client reported it as an
    /// error rather than drawing a skip button that never works.
    pub async fn skippable_segments(&self, id: &str) -> Result<crate::models::MediaSegmentList> {
        if !self.is_jellyfin() {
            return self.unsupported("skippable media segments");
        }
        let path = format!("MediaSegments/{id}");
        // `includeSegmentTypes` is repeated, which is why QueryPairs preserves
        // duplicates instead of using a map.
        let query = QueryPairs::new()
            .push("includeSegmentTypes", "Intro")
            .push("includeSegmentTypes", "Outro");
        self.get_params(&path, &query).await
    }
}

/// Stream URL construction.
///
/// These are synchronous: they only build a URL from a already-fetched
/// [`MediaSource`], so the player can start immediately after negotiation.
impl JellyfinClient {
    /// The `Videos/{id}/stream.{container}` direct-play URL.
    ///
    /// `Static=true` asks for the untouched file. The API key rides in the query
    /// because mpv has no way to set a header, which is also why this URL must
    /// never be logged or put in a cache key.
    pub fn direct_play_url(
        &self, source: &MediaSource, play_session_id: Option<&str>,
    ) -> Result<String> {
        let container = source
            .container
            .as_deref()
            .ok_or_else(|| Error::Other(format!("media source {} has no container", source.id)))?;
        let item_id = source.item_id.as_deref().unwrap_or(&source.id);
        let path = format!("Videos/{item_id}/stream.{container}");
        let mut url = self.resolve_url(&path)?;
        {
            let mut pairs = url.query_pairs_mut();
            pairs
                .append_pair("Static", "true")
                .append_pair("deviceId", self.device_id())
                .append_pair("MediaSourceId", &source.id);
            if let Some(play_session_id) = play_session_id {
                pairs.append_pair("PlaySessionId", play_session_id);
            }
            pairs.append_pair(self.api_key_param(), self.access_token());
        }
        Ok(url.to_string())
    }

    /// Picks the URL to hand the player, preferring a server-provided one.
    ///
    /// Order matters. A `Path` that is already an HTTP URL is a live stream the
    /// server redirected us to and is used as-is. A `TranscodingUrl` from the
    /// negotiation, when present, already encodes the session id, subtitle
    /// choice and segment settings, so rebuilding it would produce a different
    /// stream. Direct play is the last resort.
    ///
    /// Returns the URL plus which method the session report must claim, since
    /// the server validates the two against each other.
    pub fn stream_url(
        &self, source: &MediaSource, play_session_id: Option<&str>,
    ) -> Result<StreamUrl> {
        if let Some(path) = source.path.as_deref()
            && let Ok(url) = url::Url::parse(path)
            && matches!(url.scheme(), "http" | "https")
        {
            return Ok(StreamUrl {
                url: path.to_string(),
                method: PLAY_METHOD_DIRECT_PLAY,
            });
        }
        if let Some(url) = source.transcoding_url.as_deref() {
            return Ok(StreamUrl {
                url: self.resolve_url(url)?.to_string(),
                method: PLAY_METHOD_TRANSCODE,
            });
        }
        if let Some(url) = source.direct_stream_url.as_deref() {
            return Ok(StreamUrl {
                url: self.resolve_url(url)?.to_string(),
                method: crate::models::PLAY_METHOD_DIRECT_STREAM,
            });
        }
        Ok(StreamUrl {
            url: self.direct_play_url(source, play_session_id)?,
            method: PLAY_METHOD_DIRECT_PLAY,
        })
    }

    /// The URL of an external subtitle track, from the `DeliveryUrl` the server
    /// attached to the stream.
    pub fn subtitle_url(&self, source: &MediaSource, stream_index: i64) -> Result<Option<String>> {
        let stream = source
            .media_streams
            .iter()
            .find(|stream| stream.index == stream_index);
        match stream.and_then(|stream| stream.delivery_url.as_deref()) {
            Some(url) => Ok(Some(self.resolve_url(url)?.to_string())),
            None => Ok(None),
        }
    }

    /// `Audio/{id}/universal`, the music equivalent of a video stream URL.
    ///
    /// Pinned to AAC-in-HLS because that is what the GTK client asked for and
    /// what mpv is known to handle here.
    pub fn audio_stream_url(&self, item_id: &str, play_session_id: Option<&str>) -> Result<String> {
        let path = format!("Audio/{item_id}/universal");
        let mut url = self.resolve_url(&path)?;
        {
            let mut pairs = url.query_pairs_mut();
            pairs
                .append_pair("UserId", self.user_id())
                .append_pair("DeviceId", self.device_id())
                .append_pair("MaxStreamingBitrate", "4000000")
                .append_pair(
                    "Container",
                    "opus,mp3|mp3,mp2,mp3|mp2,m4a|aac,mp4|aac,flac,webma,webm,wav|PCM_S16LE,wav|PCM_S24LE,ogg",
                )
                .append_pair("TranscodingContainer", "aac")
                .append_pair("TranscodingProtocol", "hls")
                .append_pair("AudioCodec", "aac")
                .append_pair("PlaySessionId", play_session_id.unwrap_or_default())
                .append_pair("StartTimeTicks", "0")
                .append_pair("EnableRedirection", "true")
                .append_pair("EnableRemoteMedia", "false")
                .append_pair(self.api_key_param(), self.access_token());
        }
        Ok(url.to_string())
    }
}

/// A prepared stream URL and the play method the session report must claim.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StreamUrl {
    pub url: String,
    pub method: &'static str,
}

/// Session reporting: `Sessions/Playing`, `/Progress`, `/Stopped`.
impl JellyfinClient {
    /// `POST Sessions/Playing` — playback started.
    pub async fn report_playback_started(&self, back: &Back) -> Result<()> {
        self.report_session("Sessions/Playing", back).await
    }

    /// `POST Sessions/Playing/Progress` — playback is at `back.tick`.
    pub async fn report_playback_progress(&self, back: &Back) -> Result<()> {
        self.report_session("Sessions/Playing/Progress", back).await
    }

    /// `POST Sessions/Playing/Stopped` — playback ended.
    ///
    /// This is the call that actually advances the resume shelf, so it also drops
    /// the cached next-up dates for the series.
    pub async fn report_playback_stopped(&self, back: &Back) -> Result<()> {
        self.report_session("Sessions/Playing/Stopped", back)
            .await?;
        if let Some(series_id) = back.series_id.as_deref() {
            self.invalidate_series_dates(series_id);
        }
        Ok(())
    }

    /// Which of the three reports a player event maps to.
    pub async fn report(&self, back: &Back, kind: PlaybackReport) -> Result<()> {
        match kind {
            PlaybackReport::Start => self.report_playback_started(back).await,
            PlaybackReport::Progress => self.report_playback_progress(back).await,
            PlaybackReport::Stop => self.report_playback_stopped(back).await,
        }
    }

    async fn report_session(&self, path: &str, back: &Back) -> Result<()> {
        // `reqformat=json` makes the server read the body as JSON rather than a
        // form post, and it is required: without it the body is ignored and
        // progress never advances.
        let query = QueryPairs::new().push("reqformat", "json");
        let body = serde_json::json!({
            "VolumeLevel": 100,
            "NowPlayingQueue": [],
            "IsMuted": false,
            "IsPaused": false,
            "MaxStreamingBitrate": 2147483647_i64,
            "RepeatMode": "RepeatNone",
            "PlaybackStartTimeTicks": back.start_tick,
            "SubtitleOffset": 0,
            "PlaybackRate": 1,
            "PositionTicks": back.tick,
            "PlayMethod": back.playmethod,
            "PlaySessionId": back.playsessionid,
            "LiveStreamId": back.livestreamid,
            "MediaSourceId": back.mediasourceid,
            "PlaylistIndex": 0,
            "PlaylistLength": 1,
            "CanSeek": true,
            "ItemId": back.id,
            "Shuffle": false
        });
        self.post_empty(path, &query, &body).await
    }
}

/// Which session report to send.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlaybackReport {
    Start,
    Progress,
    Stop,
}

/// Marks an item watched.
impl JellyfinClient {
    /// `POST Users/{user_id}/PlayedItems/{id}`.
    ///
    /// Pass `series_id` for an episode: watch state changes the next-up shelf,
    /// whose per-series dates are cached.
    pub async fn mark_played(&self, id: &str, series_id: Option<&str>) -> Result<()> {
        let path = format!("Users/{}/PlayedItems/{id}", self.user_id());
        self.post_empty(&path, &QueryPairs::new(), &serde_json::json!({}))
            .await?;
        self.invalidate_if_series(series_id);
        Ok(())
    }

    /// `DELETE Users/{user_id}/PlayedItems/{id}`.
    ///
    /// Emby refuses the `DELETE` and wants `POST …/PlayedItems/{id}/Delete`;
    /// [`Self::delete_state`] chooses.
    pub async fn mark_unplayed(&self, id: &str, series_id: Option<&str>) -> Result<()> {
        let path = format!("Users/{}/PlayedItems/{id}", self.user_id());
        self.delete_state(&path, &QueryPairs::new()).await?;
        self.invalidate_if_series(series_id);
        Ok(())
    }

    /// `POST Users/{user_id}/Items/{id}/HideFromResume`.
    pub async fn hide_from_resume(
        &self, id: &str, series_id: Option<&str>, hide: bool,
    ) -> Result<()> {
        let path = format!("Users/{}/Items/{id}/HideFromResume", self.user_id());
        let query = QueryPairs::new().push("Hide", hide.to_string());
        self.post_empty(&path, &query, &serde_json::json!({}))
            .await?;
        self.invalidate_if_series(series_id);
        Ok(())
    }

    fn invalidate_if_series(&self, series_id: Option<&str>) {
        if let Some(series_id) = series_id {
            self.invalidate_series_dates(series_id);
        }
    }
}

/// Favourites.
impl JellyfinClient {
    /// `POST Users/{user_id}/FavoriteItems/{id}`.
    pub async fn favourite(&self, id: &str) -> Result<()> {
        let path = format!("Users/{}/FavoriteItems/{id}", self.user_id());
        self.post_empty(&path, &QueryPairs::new(), &serde_json::json!({}))
            .await
    }

    /// `DELETE Users/{user_id}/FavoriteItems/{id}`.
    ///
    /// Emby refuses the `DELETE` and wants `POST …/FavoriteItems/{id}/Delete`;
    /// [`Self::delete_state`] chooses.
    pub async fn unfavourite(&self, id: &str) -> Result<()> {
        let path = format!("Users/{}/FavoriteItems/{id}", self.user_id());
        self.delete_state(&path, &QueryPairs::new()).await
    }

    /// Flips the favourite state of `item` and reports the new value.
    ///
    /// Reads the current bit off the item so the caller does not need a second
    /// request per click.
    pub async fn toggle_favourite(&self, item: &MediaItem) -> Result<bool> {
        if item.is_favorite() {
            self.unfavourite(&item.id).await?;
            Ok(false)
        } else {
            self.favourite(&item.id).await?;
            Ok(true)
        }
    }

    /// Flips the watched state of `item` and reports the new value.
    pub async fn toggle_played(&self, item: &MediaItem) -> Result<bool> {
        let series_id = item.series_id.as_deref();
        if item.is_played() {
            self.mark_unplayed(&item.id, series_id).await?;
            Ok(false)
        } else {
            self.mark_played(&item.id, series_id).await?;
            Ok(true)
        }
    }
}

/// Builds the session report for a freshly negotiated playback.
///
/// Session reports are only valid once every field names a real source, so the
/// caller must have a [`PlaybackInfo`] in hand; this is the one place that
/// assembles the combination.
pub fn playback_state(
    item: &MediaItem, source: &MediaSource, play_session_id: Option<&str>, method: &str,
) -> Back {
    Back {
        id: item.id.clone(),
        series_id: item.series_id.clone(),
        playsessionid: play_session_id.map(str::to_owned),
        mediasourceid: source.id.clone(),
        livestreamid: source.live_stream_id.clone(),
        playmethod: method.to_string(),
        tick: 0,
        // Wall-clock start, in ticks. The server uses it to compute elapsed
        // time, so it must be "now", not the item's runtime.
        start_tick: (chrono::Utc::now().timestamp_millis() as u64) * TICKS_PER_SECOND / 1000,
    }
}

/// All of an item's external subtitle tracks, ready for a menu.
///
/// Filters to `Subtitle` so the caller does not re-derive the track type, and
/// carries the index needed for a follow-up `playback_info` call.
pub fn subtitle_tracks(source: &MediaSource) -> Vec<SubtitleTrack> {
    source
        .media_streams
        .iter()
        .filter(|stream| stream.stream_type == "Subtitle")
        .map(|stream| SubtitleTrack {
            index: stream.index,
            title: stream
                .display_title
                .clone()
                .or_else(|| stream.title.clone())
                .or_else(|| stream.language.clone())
                .unwrap_or_else(|| format!("Track {}", stream.index)),
            language: stream.language.clone(),
            is_external: stream.is_external,
        })
        .collect()
}

/// One selectable subtitle track.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubtitleTrack {
    pub index: i64,
    pub title: String,
    pub language: Option<String>,
    pub is_external: bool,
}

/// All of an item's audio tracks, ready for a menu.
pub fn audio_tracks(source: &MediaSource) -> Vec<AudioTrack> {
    source
        .media_streams
        .iter()
        .filter(|stream| stream.stream_type == "Audio")
        .map(|stream| AudioTrack {
            index: stream.index,
            title: stream
                .display_title
                .clone()
                .or_else(|| stream.title.clone())
                .or_else(|| stream.language.clone())
                .unwrap_or_else(|| format!("Track {}", stream.index)),
            language: stream.language.clone(),
            channels: stream.channels,
            codec: stream.codec.clone(),
        })
        .collect()
}

/// One selectable audio track.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioTrack {
    pub index: i64,
    pub title: String,
    pub language: Option<String>,
    pub channels: Option<u64>,
    pub codec: Option<String>,
}
