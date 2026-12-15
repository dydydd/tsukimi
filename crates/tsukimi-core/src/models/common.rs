//! Small shared wire types: people, studios, genres, external URLs, filters.

use serde::{
    Deserialize,
    Serialize,
};

/// External database ids the metadata providers fill in.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Hash, Default)]
pub struct ProviderIds {
    #[serde(rename = "Tmdb", default)]
    pub tmdb: Option<String>,
    #[serde(rename = "Imdb", default)]
    pub imdb: Option<String>,
    #[serde(rename = "Tvdb", default)]
    pub tvdb: Option<String>,
}

/// A cast/crew entry, also used for `People` on items.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Hash, Default)]
pub struct People {
    #[serde(rename = "Name", default)]
    pub name: String,
    #[serde(rename = "Id", default)]
    pub id: String,
    #[serde(rename = "Role", default)]
    pub role: Option<String>,
    #[serde(rename = "Type", default)]
    pub people_type: Option<String>,
}

/// A remote image the server knows about for an item.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Hash, Default)]
pub struct ImageItem {
    #[serde(rename = "Filename", default)]
    pub filename: Option<String>,
    #[serde(rename = "Height", default)]
    pub height: Option<u32>,
    #[serde(rename = "Width", default)]
    pub width: Option<u32>,
    #[serde(rename = "ImageType", default)]
    pub image_type: String,
    #[serde(rename = "Size", default)]
    pub size: Option<u64>,
    #[serde(rename = "ImageIndex", default)]
    pub image_index: Option<u32>,
}

/// Studio / genre / tag. Jellyfin sends these with an `Id` that is a string for
/// studios and genres, but integers appear for some Emby-side tags, hence
/// [`IdType`].
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Hash, Default)]
pub struct SGTitem {
    #[serde(rename = "Name", default)]
    pub name: String,
    #[serde(rename = "Id", default)]
    pub id: IdType,
}

/// Jellyfin ids are strings; Emby tags arrive as numbers. Untagged so either
/// shape decodes into the same field.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(untagged)]
pub enum IdType {
    String(String),
    Int(i32),
}

impl Default for IdType {
    fn default() -> Self {
        Self::String(String::new())
    }
}

impl std::fmt::Display for IdType {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::String(value) => write!(f, "{value}"),
            Self::Int(value) => write!(f, "{value}"),
        }
    }
}

/// Which item-list variant a song row is rendered for. Purely presentational;
/// the toolkit enum registration that used to live here is gone.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum SongWidgetView {
    #[default]
    MusicAlbumItem,
    PlaylistItem,
}

/// A named link the server attaches to an item (IMDb, TMDb, official site).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Hash, Default)]
pub struct Urls {
    #[serde(rename = "Name", default)]
    pub name: String,
    #[serde(rename = "Url", default)]
    pub url: String,
}

/// A top-level library view (`Movies`, `Music`, `TV Shows`, …).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Hash, Default)]
pub struct View {
    #[serde(rename = "Name", default)]
    pub name: String,
    #[serde(rename = "Id", default)]
    pub id: String,
    #[serde(rename = "CollectionType", default)]
    pub collection_type: Option<String>,
}

/// Response of `Items/Filters`, used to populate the filter panel.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Hash, Default)]
pub struct FilterList {
    #[serde(rename = "Items", default)]
    pub items: Vec<FilterItem>,
    #[serde(rename = "TotalRecordCount", default)]
    pub total_record_count: Option<u32>,
}

/// One selectable filter value. Jellyfin sends `Id` as a string; the legacy code
/// kept it `Option<String>` and so does this port.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Hash, Default)]
pub struct FilterItem {
    #[serde(rename = "Name", default)]
    pub name: String,
    #[serde(rename = "Id", default)]
    pub id: Option<String>,
}

/// Response of the "missing episodes" report.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Hash, Default)]
pub struct MissingEpisodesList {
    #[serde(rename = "TotalRecordCount", default)]
    pub total_record_count: u32,
    #[serde(rename = "Items", default)]
    pub items: Vec<MissingEpisodesItem>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Hash, Default)]
pub struct MissingEpisodesItem {
    #[serde(rename = "Name", default)]
    pub name: String,
    #[serde(rename = "Overview", default)]
    pub overview: Option<String>,
    #[serde(rename = "IndexNumber", default)]
    pub index_number: Option<u32>,
    #[serde(rename = "ParentIndexNumber", default)]
    pub parent_index_number: Option<u32>,
    #[serde(rename = "PremiereDate", default)]
    pub premiere_date: Option<chrono::DateTime<chrono::Utc>>,
}

/// Body of `DELETE` requests that take a path list.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Hash, Default)]
pub struct DeleteInfo {
    #[serde(rename = "Paths", default)]
    pub paths: Vec<String>,
}
