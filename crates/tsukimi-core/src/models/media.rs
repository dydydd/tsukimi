//! Media metadata, playback info, segments and per-user watch state.
//!
//! Field names follow Jellyfin's PascalCase wire format exactly; every rename
//! below is carried over from the legacy implementation so a live server response
//! still deserialises. `#[serde(default)]` is added on top so a sparse response
//! (Jellyfin omits empty fields) cannot fail the whole decode.

use chrono::{
    DateTime,
    Utc,
};
use serde::{
    Deserialize,
    Serialize,
};

use super::ImageTags;

/// One track inside a [`MediaSource`]: video, audio, subtitle or embedded image.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct MediaStream {
    #[serde(rename = "DisplayTitle", default)]
    pub display_title: Option<String>,
    /// `Video`, `Audio`, `Subtitle`, `EmbeddedImage`.
    #[serde(rename = "Type", default)]
    pub stream_type: String,
    /// External subtitle download URL; `None` for embedded tracks.
    #[serde(rename = "DeliveryUrl", default)]
    pub delivery_url: Option<String>,
    #[serde(rename = "Language", default)]
    pub language: Option<String>,
    #[serde(rename = "IsExternal", default)]
    pub is_external: bool,
    #[serde(rename = "Title", default)]
    pub title: Option<String>,
    #[serde(rename = "DisplayLanguage", default)]
    pub display_language: Option<String>,
    #[serde(rename = "Codec", default)]
    pub codec: Option<String>,
    #[serde(rename = "BitRate", default)]
    pub bit_rate: Option<u64>,
    #[serde(rename = "BitDepth", default)]
    pub bit_depth: Option<u64>,
    #[serde(rename = "AverageFrameRate", default)]
    pub average_frame_rate: Option<f64>,
    #[serde(rename = "Height", default)]
    pub height: Option<u64>,
    #[serde(rename = "Width", default)]
    pub width: Option<u64>,
    #[serde(rename = "PixelFormat", default)]
    pub pixel_format: Option<String>,
    #[serde(rename = "ColorSpace", default)]
    pub color_space: Option<String>,
    #[serde(rename = "SampleRate", default)]
    pub sample_rate: Option<u64>,
    #[serde(rename = "Channels", default)]
    pub channels: Option<u64>,
    #[serde(rename = "ChannelLayout", default)]
    pub channel_layout: Option<String>,
    /// Stable track selector for mpv (`aid`/`sid`/`vid`).
    #[serde(rename = "Index", default)]
    pub index: i64,
}

/// A playable rendition of an item. A movie usually has one, a TV episode in a
/// season pack may have several, and both direct-play and transcoded URLs point
/// at the same source.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct MediaSource {
    #[serde(rename = "Id", default)]
    pub id: String,
    #[serde(rename = "Name", default)]
    pub name: String,
    #[serde(rename = "Size", default)]
    pub size: Option<u64>,
    #[serde(rename = "Path", default)]
    pub path: Option<String>,
    #[serde(rename = "RunTimeTicks", default)]
    pub run_time_ticks: Option<u64>,
    #[serde(rename = "Bitrate", default)]
    pub bit_rate: Option<u64>,
    #[serde(rename = "Container", default)]
    pub container: Option<String>,
    #[serde(rename = "DirectStreamUrl", default)]
    pub direct_stream_url: Option<String>,
    /// Present only when the server decided to transcode.
    #[serde(rename = "TranscodingUrl", default)]
    pub transcoding_url: Option<String>,
    #[serde(rename = "LiveStreamId", default)]
    pub live_stream_id: Option<String>,
    #[serde(rename = "MediaStreams", default)]
    pub media_streams: Vec<MediaStream>,
    #[serde(rename = "ItemId", default)]
    pub item_id: Option<String>,
    #[serde(rename = "ETag", default)]
    pub etag: Option<String>,
}

/// Response of `Items/{id}/PlaybackInfo`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct Media {
    #[serde(rename = "MediaSources", default)]
    pub media_sources: Vec<MediaSource>,
    #[serde(rename = "PlaySessionId", default)]
    pub play_session_id: Option<String>,
}

/// The same body as [`Media`], named for the endpoint that returns it.
pub type PlaybackInfo = Media;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Hash, Default)]
pub struct MediaSegmentList {
    #[serde(rename = "Items", default)]
    pub items: Vec<MediaSegment>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Hash, Default)]
pub struct MediaSegment {
    #[serde(rename = "Type", default)]
    pub segment_type: MediaSegmentType,
    #[serde(rename = "StartTicks", default)]
    pub start_ticks: i64,
    #[serde(rename = "EndTicks", default)]
    pub end_ticks: i64,
}

impl MediaSegment {
    pub fn start_seconds(&self) -> f64 {
        super::time::ticks_to_seconds(self.start_ticks.max(0) as u64)
    }

    pub fn end_seconds(&self) -> f64 {
        super::time::ticks_to_seconds(self.end_ticks.max(0) as u64)
    }
}

/// Intro/outro markers. Anything newer than this list lands in `Other` rather
/// than failing the decode.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash, Default)]
pub enum MediaSegmentType {
    #[default]
    Unknown,
    Commercial,
    Preview,
    Recap,
    Outro,
    Intro,
    #[serde(other)]
    Other,
}

/// Response of `LiveTv/.../stream` style live playback endpoints.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Hash, Default)]
pub struct LiveMedia {
    #[serde(rename = "MediaSources", default)]
    pub media_sources: Vec<LiveMediaSource>,
    #[serde(rename = "PlaySessionId", default)]
    pub play_session_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Hash, Default)]
pub struct LiveMediaSource {
    #[serde(rename = "TranscodingUrl", default)]
    pub transcoding_url: Option<String>,
    #[serde(rename = "Id", default)]
    pub id: String,
}

/// Where to resume a partially watched item. Kept separate from
/// [`SimpleListItem`] because the resume endpoint returns a much thinner body.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct Resume {
    #[serde(rename = "Name", default)]
    pub name: String,
    #[serde(rename = "Type", default)]
    pub resume_type: String,
    #[serde(rename = "Id", default)]
    pub id: String,
    #[serde(rename = "SeriesId", default)]
    pub series_id: Option<String>,
    #[serde(rename = "IndexNumber", default)]
    pub index_number: Option<u32>,
    #[serde(rename = "ParentIndexNumber", default)]
    pub parent_index_number: Option<u32>,
    #[serde(rename = "ParentThumbItemId", default)]
    pub parent_thumb_item_id: Option<String>,
    #[serde(rename = "SeriesName", default)]
    pub series_name: Option<String>,
    #[serde(rename = "UserData", default)]
    pub user_data: Option<UserData>,
}

/// Per-user watch state. `played_percentage` is a float, so this type is only
/// `PartialEq`: it cannot be `Eq`/`Hash`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct UserData {
    #[serde(rename = "PlayedPercentage", default)]
    pub played_percentage: Option<f64>,
    #[serde(rename = "PlaybackPositionTicks", default)]
    pub playback_position_ticks: Option<u64>,
    #[serde(rename = "LastPlayedDate", default)]
    pub last_played_date: Option<DateTime<Utc>>,
    #[serde(rename = "Played", default)]
    pub played: bool,
    /// Only populated on series/season/folder aggregates.
    #[serde(rename = "UnplayedItemCount", default)]
    pub unplayed_item_count: Option<u32>,
    #[serde(rename = "IsFavorite", default)]
    pub is_favorite: Option<bool>,
}

/// The item shape returned by `Users/{id}/Items`. Called `SimpleListItem` in the
/// legacy code; `MediaItem` is the name the rest of the new crates use.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct SimpleListItem {
    #[serde(rename = "Name", default)]
    pub name: String,
    #[serde(rename = "Id", default)]
    pub id: String,
    #[serde(rename = "UserData", default)]
    pub user_data: Option<UserData>,
    #[serde(rename = "ProductionYear", default)]
    pub production_year: Option<u32>,
    #[serde(rename = "IndexNumber", default)]
    pub index_number: Option<u32>,
    #[serde(rename = "ParentIndexNumber", default)]
    pub parent_index_number: Option<u32>,
    #[serde(rename = "SeriesName", default)]
    pub series_name: Option<String>,
    #[serde(rename = "SeasonName", default)]
    pub season_name: Option<String>,
    #[serde(rename = "ParentBackdropItemId", default)]
    pub parent_backdrop_item_id: Option<String>,
    #[serde(rename = "ParentBackdropImageTags", default)]
    pub parent_backdrop_image_tags: Option<Vec<String>>,
    #[serde(rename = "ParentLogoItemId", default)]
    pub parent_logo_item_id: Option<String>,
    #[serde(rename = "ParentLogoImageTag", default)]
    pub parent_logo_image_tag: Option<String>,
    #[serde(rename = "ParentThumbItemId", default)]
    pub parent_thumb_item_id: Option<String>,
    #[serde(rename = "ParentThumbImageTag", default)]
    pub parent_thumb_image_tag: Option<String>,
    #[serde(rename = "PlayedPercentage", default)]
    pub played_percentage: Option<f64>,
    #[serde(rename = "ImageUrl", default)]
    pub image_url: Option<String>,
    #[serde(rename = "ImageTags", default)]
    pub image_tags: Option<ImageTags>,
    #[serde(rename = "SeriesId", default)]
    pub series_id: Option<String>,
    #[serde(rename = "SeasonId", default)]
    pub season_id: Option<String>,
    #[serde(rename = "AlbumArtists", default)]
    pub album_artists: Option<Vec<super::View>>,
    #[serde(rename = "Artists", default)]
    pub artists: Option<Vec<String>>,
    #[serde(rename = "AlbumId", default)]
    pub album_id: Option<String>,
    #[serde(rename = "AlbumPrimaryImageTag", default)]
    pub album_primary_image_tag: Option<String>,
    #[serde(rename = "Role", default)]
    pub role: Option<String>,
    #[serde(rename = "RunTimeTicks", default)]
    pub run_time_ticks: Option<u64>,
    #[serde(rename = "PrimaryImageItemId", default)]
    pub primary_image_item_id: Option<String>,
    #[serde(rename = "PrimaryImageTag", default)]
    pub primary_image_tag: Option<String>,
    #[serde(rename = "ParentPrimaryImageItemId", default)]
    pub parent_primary_image_item_id: Option<String>,
    #[serde(rename = "ParentPrimaryImageTag", default)]
    pub parent_primary_image_tag: Option<String>,
    #[serde(rename = "SeriesPrimaryImageTag", default)]
    pub series_primary_image_tag: Option<String>,
    #[serde(rename = "SeriesThumbImageTag", default)]
    pub series_thumb_image_tag: Option<String>,
    #[serde(rename = "ChildCount", default)]
    pub child_count: Option<u32>,
    #[serde(rename = "BackdropImageTags", default)]
    pub backdrop_image_tags: Option<Vec<String>>,
    #[serde(rename = "PrimaryImageAspectRatio", default)]
    pub primary_image_aspect_ratio: Option<f64>,
    #[serde(rename = "CommunityRating", default)]
    pub community_rating: Option<f32>,
    #[serde(rename = "CollectionType", default)]
    pub collection_type: Option<String>,
    #[serde(rename = "Overview", default)]
    pub overview: Option<String>,
    #[serde(rename = "CurrentProgram", default)]
    pub current_program: Option<CurrentProgram>,
    #[serde(rename = "Status", default)]
    pub status: Option<String>,
    #[serde(rename = "EndDate", default)]
    pub end_date: Option<DateTime<Utc>>,
    #[serde(rename = "PremiereDate", default)]
    pub premiere_date: Option<DateTime<Utc>>,
    #[serde(rename = "Taglines", default)]
    pub taglines: Option<Vec<String>>,
    #[serde(rename = "DateCreated", default)]
    pub date_created: Option<DateTime<Utc>>,
    #[serde(rename = "Type", default)]
    pub item_type: String,
    #[serde(rename = "ExternalUrls", default)]
    pub external_urls: Option<Vec<super::Urls>>,
    /// Cast list. Jellyfin reuses the item shape here with `Type = "Actor"`.
    #[serde(rename = "People", default)]
    pub people: Option<Vec<SimpleListItem>>,
    #[serde(rename = "Studios", default)]
    pub studios: Option<Vec<super::SGTitem>>,
    #[serde(rename = "GenreItems", default)]
    pub genres: Option<Vec<super::SGTitem>>,
    #[serde(rename = "TagItems", default)]
    pub tags: Option<Vec<super::SGTitem>>,
    #[serde(rename = "OfficialRating", default)]
    pub official_rating: Option<String>,
    #[serde(rename = "AlbumArtist", default)]
    pub album_artist: Option<String>,
    #[serde(rename = "MediaSources", default)]
    pub media_sources: Option<Vec<MediaSource>>,
    #[serde(rename = "PlaySessionId", default)]
    pub play_session_id: Option<String>,
    #[serde(rename = "OriginalTitle", default)]
    pub original_title: Option<String>,
    #[serde(rename = "SortName", default)]
    pub sort_name: Option<String>,
    #[serde(rename = "ProviderIds", default)]
    pub provider_ids: Option<super::ProviderIds>,
    #[serde(rename = "Path", default)]
    pub path: Option<String>,
    #[serde(rename = "Album", default)]
    pub album: Option<String>,
    #[serde(rename = "LockData", default)]
    pub lock_data: Option<bool>,
    #[serde(rename = "PartCount", default)]
    pub part_count: Option<u32>,
}

/// The name the new crates use for [`SimpleListItem`].
pub type MediaItem = SimpleListItem;

impl SimpleListItem {
    /// Runtime in seconds, or `None` when the server did not report one.
    pub fn runtime_seconds(&self) -> Option<f64> {
        self.run_time_ticks.map(super::time::ticks_to_seconds)
    }

    /// Runtime as `H:MM:SS`/`M:SS`, or `None` when unknown.
    pub fn runtime_label(&self) -> Option<String> {
        self.run_time_ticks.map(super::time::format_ticks)
    }

    /// Resume position in seconds. Zero when never started.
    pub fn resume_seconds(&self) -> f64 {
        self.user_data
            .as_ref()
            .and_then(|data| data.playback_position_ticks)
            .map(super::time::ticks_to_seconds)
            .unwrap_or(0.0)
    }

    pub fn is_played(&self) -> bool {
        self.user_data.as_ref().is_some_and(|data| data.played)
    }

    pub fn is_favorite(&self) -> bool {
        self.user_data
            .as_ref()
            .and_then(|data| data.is_favorite)
            .unwrap_or(false)
    }
}

/// The program currently airing on a live channel.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Hash, Default)]
pub struct CurrentProgram {
    #[serde(rename = "Name", default)]
    pub name: Option<String>,
    #[serde(rename = "EndDate", default)]
    pub end_date: Option<DateTime<Utc>>,
    #[serde(rename = "StartDate", default)]
    pub start_date: Option<DateTime<Utc>>,
}

/// A paged Jellyfin response envelope.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(bound(deserialize = "T: Deserialize<'de>", serialize = "T: Serialize"))]
pub struct List<T> {
    #[serde(rename = "TotalRecordCount", default)]
    pub total_record_count: i32,
    #[serde(rename = "Items", default)]
    pub items: Vec<T>,
}

// Hand-written so `List<T>` is usable without requiring `T: Default`.
impl<T> Default for List<T> {
    fn default() -> Self {
        Self {
            items: Vec::new(),
            total_record_count: 0,
        }
    }
}

impl<T> List<T> {
    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub fn into_items(self) -> Vec<T> {
        self.items
    }
}
