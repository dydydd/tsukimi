//! Remote (metadata-provider) search and external id info.

use std::collections::HashMap;

use serde::{
    Deserialize,
    Serialize,
};

/// One external id namespace the server can look items up in (IMDb, TMDb, …).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Hash, Default)]
pub struct ExternalIdInfo {
    #[serde(rename = "Name", default)]
    pub name: String,
    #[serde(rename = "Key", default)]
    pub key: String,
    #[serde(rename = "UrlFormatString", default)]
    pub url_format_string: Option<String>,
    #[serde(rename = "IsSupportedAsIdentifier", default)]
    pub is_supported_as_identifier: Option<bool>,
    #[serde(rename = "Website", default)]
    pub website: Option<String>,
}

/// Request body for `Items/RemoteSearch/{type}`. Built by the client from what
/// the user typed plus the ids already on the item.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
pub struct RemoteSearchInfo {
    #[serde(rename = "ItemId", default)]
    pub item_id: String,
    #[serde(rename = "SearchInfo", default)]
    pub search_info: SearchInfo,
}

/// Free-form lookup hints. `provider_ids` is an open map because the set of
/// provider id names is server-defined.
// `provider_ids` is a map, so this type is `Eq` but not `Hash`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
pub struct SearchInfo {
    #[serde(rename = "Name", default)]
    pub name: Option<String>,
    #[serde(rename = "Year", default)]
    pub year: Option<u32>,
    #[serde(rename = "ProviderIds", default)]
    pub provider_ids: HashMap<String, String>,
}

/// The fixed set of ids the music/video providers accept as input.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Hash, Default)]
pub struct SearchProviderId {
    #[serde(rename = "MusicBrainzAlbum", default)]
    pub music_brainz_album: Option<String>,
    #[serde(rename = "MusicBrainzAlbumArtist", default)]
    pub music_brainz_album_artist: Option<String>,
    #[serde(rename = "MusicBrainzReleaseGroup", default)]
    pub music_brainz_release_group: Option<String>,
    #[serde(rename = "Tmdb", default)]
    pub tmdb: Option<String>,
    #[serde(rename = "Tvdb", default)]
    pub tvdb: Option<String>,
    #[serde(rename = "IMDB", default)]
    pub imdb: Option<String>,
    #[serde(rename = "Zap2It", default)]
    pub zap2it: Option<String>,
}

/// A search hit from a metadata provider, before it is applied to the item.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Hash, Default)]
pub struct RemoteSearchResult {
    #[serde(rename = "Name", default)]
    pub name: String,
    #[serde(rename = "ProductionYear", default)]
    pub production_year: Option<u32>,
    #[serde(rename = "ImageUrl", default)]
    pub image_url: Option<String>,
    #[serde(rename = "SearchProviderName", default)]
    pub search_provider_name: Option<String>,
}
