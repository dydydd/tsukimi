//! Image tags and remote image search.

use serde::{
    Deserialize,
    Serialize,
};

/// Which rendition tags the server has for an item. A tag is opaque; the client
/// only needs it to build `Items/{id}/Images/{kind}?tag=…` URLs.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Hash, Default)]
pub struct ImageTags {
    #[serde(rename = "Primary", default)]
    pub primary: Option<String>,
    #[serde(rename = "Thumb", default)]
    pub thumb: Option<String>,
    #[serde(rename = "Banner", default)]
    pub banner: Option<String>,
    #[serde(rename = "Logo", default)]
    pub logo: Option<String>,
}

/// Response of `Items/{id}/RemoteImages`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct ImageSearchResult {
    #[serde(rename = "Images", default)]
    pub images: Vec<ImageSearchResultItem>,
    #[serde(rename = "TotalRecordCount", default)]
    pub total_record_count: u32,
    #[serde(rename = "Providers", default)]
    pub providers: Vec<String>,
}

/// One candidate image. `community_rating` is an `f32`, so this type stops at
/// `PartialEq`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct ImageSearchResultItem {
    #[serde(rename = "ProviderName", default)]
    pub provider_name: String,
    #[serde(rename = "Url", default)]
    pub url: String,
    #[serde(rename = "ThumbnailUrl", default)]
    pub thumbnail_url: Option<String>,
    #[serde(rename = "Height", default)]
    pub height: Option<u32>,
    #[serde(rename = "Width", default)]
    pub width: Option<u32>,
    #[serde(rename = "CommunityRating", default)]
    pub community_rating: Option<f32>,
    #[serde(rename = "Language", default)]
    pub language: Option<String>,
    #[serde(rename = "VoteCount", default)]
    pub vote_count: Option<u32>,
    #[serde(rename = "Type", default)]
    pub type_: String,
    #[serde(rename = "RatingType", default)]
    pub rating_type: String,
}
