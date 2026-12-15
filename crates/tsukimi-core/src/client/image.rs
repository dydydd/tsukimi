//! Image URLs, downloads, uploads and remote-image search.
//!
//! The old build downloaded bytes into a cache file and handed the toolkit a file
//! object, so every thumbnail paid for a temp file. Here the client either returns
//! a URL (which the UI's image loader owns) or raw bytes, and caching is the
//! caller's decision.

use crate::{
    error::{
        Error,
        Result,
    },
    models::{
        DeleteInfo,
        ImageItem,
        ImageSearchResult,
        ImageTags,
        MediaItem,
    },
};

use super::jellyfin::{
    JellyfinClient,
    QueryPairs,
};

/// The rendition kinds Jellyfin serves. The strings are the path segments.
pub mod image_type {
    pub const PRIMARY: &str = "Primary";
    pub const BACKDROP: &str = "Backdrop";
    pub const THUMB: &str = "Thumb";
    pub const BANNER: &str = "Banner";
    pub const LOGO: &str = "Logo";
    pub const DISC: &str = "Disc";
    pub const ART: &str = "Art";
}

/// Which image of which item.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ImageSource {
    /// An image attached to an item. `index` selects among backdrop/art/screenshot
    /// renditions, which are numbered from zero.
    Item {
        item_id: String,
        kind: &'static str,
        index: Option<u32>,
    },
    /// A user's avatar. Always `Primary`.
    User { user_id: String },
    /// An absolute URL from a metadata provider, fetched without auth.
    Remote { url: String },
}

impl ImageSource {
    pub fn primary(item_id: impl Into<String>) -> Self {
        Self::Item {
            item_id: item_id.into(),
            kind: image_type::PRIMARY,
            index: None,
        }
    }

    pub fn backdrop(item_id: impl Into<String>, index: Option<u32>) -> Self {
        Self::Item {
            item_id: item_id.into(),
            kind: image_type::BACKDROP,
            index,
        }
    }

    pub fn thumb(item_id: impl Into<String>) -> Self {
        Self::Item {
            item_id: item_id.into(),
            kind: image_type::THUMB,
            index: None,
        }
    }

    pub fn logo(item_id: impl Into<String>) -> Self {
        Self::Item {
            item_id: item_id.into(),
            kind: image_type::LOGO,
            index: None,
        }
    }

    pub fn user(user_id: impl Into<String>) -> Self {
        Self::User {
            user_id: user_id.into(),
        }
    }

    /// The path-and-query form, relative to the server root.
    pub fn path_and_query(&self) -> String {
        match self {
            Self::Item {
                item_id,
                kind,
                index,
            } => {
                let mut path = format!("Items/{item_id}/Images/{kind}");
                if let Some(index) = index {
                    path.push_str(&format!("/{index}"));
                }
                path
            }
            Self::User { user_id } => format!("Users/{user_id}/Images/Primary"),
            Self::Remote { url } => url.clone(),
        }
    }
}

/// How large an image to request.
///
/// `max_width`/`max_height` are hints the server honours by scaling; `quality`
/// is the JPEG quality it encodes at. Leaving `tag` empty makes the response
/// uncacheable, so the item's tag should be passed whenever it is known.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ImageOptions {
    pub max_width: Option<u32>,
    pub max_height: Option<u32>,
    pub quality: u8,
}

impl Default for ImageOptions {
    fn default() -> Self {
        Self::thumb()
    }
}

impl ImageOptions {
    /// A grid thumbnail: square, small, cheap.
    pub fn thumb() -> Self {
        Self {
            max_width: Some(300),
            max_height: Some(300),
            quality: 90,
        }
    }

    /// The detail-page backdrop.
    pub fn backdrop() -> Self {
        Self {
            max_width: Some(1280),
            max_height: Some(800),
            quality: 90,
        }
    }

    /// A full-size poster, for the image viewer.
    pub fn full() -> Self {
        Self {
            max_width: None,
            max_height: None,
            quality: 96,
        }
    }

    /// A user avatar.
    pub fn avatar() -> Self {
        Self {
            max_width: Some(50),
            max_height: Some(50),
            quality: 90,
        }
    }

    pub fn width(mut self, width: u32) -> Self {
        self.max_width = Some(width);
        self
    }

    pub fn height(mut self, height: u32) -> Self {
        self.max_height = Some(height);
        self
    }

    pub fn quality(mut self, quality: u8) -> Self {
        self.quality = quality;
        self
    }
}

/// Authenticated image URLs and bytes.
impl JellyfinClient {
    /// The absolute URL of an image, with its sizing query.
    ///
    /// The URL carries no credentials. The server also accepts the token as a
    /// query parameter, but a URL is the thing most likely to be logged or
    /// copied, so private images should be fetched through [`Self::image_bytes`]
    /// instead of being handed to a widget that cannot send headers.
    pub fn image_url(
        &self, source: &ImageSource, options: &ImageOptions, tag: Option<&str>,
    ) -> Result<String> {
        if matches!(source, ImageSource::Remote { .. }) {
            return Ok(source.path_and_query());
        }
        let mut url = self.resolve_url(&source.path_and_query())?;
        append_image_query(&mut url, options, tag);
        Ok(url.to_string())
    }

    /// The same URL with the API key appended, for mpv or an image widget that
    /// cannot send headers. Treat the result as a secret.
    pub fn image_url_with_token(
        &self, source: &ImageSource, options: &ImageOptions, tag: Option<&str>,
    ) -> Result<String> {
        let url = self.image_url(source, options, tag)?;
        if matches!(source, ImageSource::Remote { .. }) {
            return Ok(url);
        }
        let mut parsed = url::Url::parse(&url)?;
        parsed
            .query_pairs_mut()
            .append_pair(self.api_key_param(), self.access_token());
        Ok(parsed.to_string())
    }

    /// Downloads an image.
    ///
    /// An item with no such image answers `404`, which is a normal state (most
    /// songs have no thumb) and maps to `None` rather than an error. An empty
    /// body means the same thing: the server had a tag but no bytes.
    pub async fn image_bytes(
        &self, source: &ImageSource, options: &ImageOptions, tag: Option<&str>,
    ) -> Result<Option<Vec<u8>>> {
        if let ImageSource::Remote { url } = source {
            // Provider CDNs are unauthenticated and reject our token, so they get
            // a bare client. The legacy download path did the same.
            let response = reqwest::Client::new().get(url).send().await?;
            if response.status() == reqwest::StatusCode::NOT_FOUND {
                return Ok(None);
            }
            let response = response.error_for_status()?;
            let bytes = response.bytes().await?;
            return Ok((!bytes.is_empty()).then(|| bytes.to_vec()));
        }

        let mut url = self.resolve_url(&source.path_and_query())?;
        append_image_query(&mut url, options, tag);
        match self.get_bytes(url.as_str(), &QueryPairs::new()).await {
            Ok(bytes) => Ok((!bytes.is_empty()).then_some(bytes)),
            Err(Error::Server { status: 404, .. }) => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// The image URL for an item, using the tag out of its [`ImageTags`] so the
    /// response is cacheable.
    ///
    /// Returns `None` when the item has no image of that kind, including the
    /// fallback cases: an episode with no poster borrows its series', and a
    /// thumb borrows the parent's.
    pub fn item_image_url(
        &self, item: &MediaItem, kind: &'static str, options: &ImageOptions,
    ) -> Result<Option<String>> {
        // A tag only identifies an image on the item it belongs to, so each
        // fallback pairs the owner id with its own tag. Pairing an episode's tag
        // with its series id would serve a different image than the one the tag
        // was issued for.
        let tags = item.image_tags.clone().unwrap_or_default();
        let (item_id, tag) = match kind {
            image_type::PRIMARY => match tags
                .primary
                .clone()
                .or_else(|| item.primary_image_tag.clone())
            {
                Some(tag) => (item.id.clone(), Some(tag)),
                None => (
                    item.series_id.clone().unwrap_or_else(|| item.id.clone()),
                    item.series_primary_image_tag.clone(),
                ),
            },
            image_type::THUMB => match tags.thumb.clone() {
                Some(tag) => (item.id.clone(), Some(tag)),
                None => (
                    item.parent_thumb_item_id
                        .clone()
                        .unwrap_or_else(|| item.id.clone()),
                    item.parent_thumb_image_tag.clone(),
                ),
            },
            image_type::BANNER => (item.id.clone(), tags.banner.clone()),
            image_type::LOGO => (item.id.clone(), tags.logo.clone()),
            _ => (item.id.clone(), None),
        };
        // No tag for the requested kind means the item has no such image, and
        // asking anyway yields a `404` the UI would have to special-case.
        let Some(tag) = tag else {
            return Ok(None);
        };
        let source = ImageSource::Item {
            item_id,
            kind,
            index: None,
        };
        Ok(Some(self.image_url(&source, options, Some(&tag))?))
    }

    /// The backdrop URL for an item, falling back to the parent's backdrop.
    pub fn backdrop_url(&self, item: &MediaItem, options: &ImageOptions) -> Result<Option<String>> {
        if let Some(tag) = item
            .backdrop_image_tags
            .as_ref()
            .and_then(|tags| tags.first())
        {
            let source = ImageSource::backdrop(&item.id, None);
            return Ok(Some(self.image_url(&source, options, Some(tag))?));
        }
        if let Some(tag) = item
            .parent_backdrop_image_tags
            .as_ref()
            .and_then(|tags| tags.first())
        {
            let parent = item.parent_backdrop_item_id.as_deref().unwrap_or(&item.id);
            let source = ImageSource::backdrop(parent, None);
            return Ok(Some(self.image_url(&source, options, Some(tag))?));
        }
        Ok(None)
    }

    /// The image tags the server has for an item, empty when it has none.
    pub fn item_image_tags(item: &MediaItem) -> ImageTags {
        item.image_tags.clone().unwrap_or_default()
    }
}

/// Appends the sizing query the server reads. `maxHeight` and `maxWidth` are
/// scaling hints; `tag` makes the response cacheable, so passing it whenever it
/// is known matters for bandwidth, not correctness.
fn append_image_query(url: &mut url::Url, options: &ImageOptions, tag: Option<&str>) {
    let mut pairs = url.query_pairs_mut();
    if let Some(width) = options.max_width {
        pairs.append_pair("maxWidth", &width.to_string());
    }
    if let Some(height) = options.max_height {
        pairs.append_pair("maxHeight", &height.to_string());
    }
    if let Some(tag) = tag.filter(|tag| !tag.is_empty()) {
        pairs.append_pair("tag", tag);
    }
    pairs.append_pair("quality", &options.quality.to_string());
}

/// Listing, editing and deleting the images attached to an item.
impl JellyfinClient {
    /// `GET Items/{id}/Images` — the local images and their sizes.
    pub async fn local_images(&self, item_id: &str) -> Result<Vec<ImageItem>> {
        let path = format!("Items/{item_id}/Images");
        self.get(&path, &[]).await
    }

    /// `POST Items/{id}/Images/{kind}` with a base64 payload.
    ///
    /// The server's upload endpoint takes base64 in a JSON-encoded string body,
    /// which is why this is not a multipart upload.
    pub async fn upload_image(
        &self, item_id: &str, kind: &str, base64: String, content_type: &str,
    ) -> Result<()> {
        let path = format!("Items/{item_id}/Images/{kind}");
        self.post_bytes(&path, base64.into_bytes(), content_type)
            .await
    }

    /// `POST Items/{id}/Images/{index}/{kind}` with a provider URL, for the
    /// server to download itself.
    ///
    /// Note the path order: the index precedes the kind here, which is the
    /// reverse of the upload path. That asymmetry is the server's, and the GTK
    /// client had to match it.
    pub async fn set_image_from_url(
        &self, item_id: &str, kind: &str, index: u32, url: &str,
    ) -> Result<()> {
        let path = format!("Items/{item_id}/Images/{index}/{kind}");
        let body = serde_json::json!({ "Url": url });
        self.post_empty(&path, &QueryPairs::new(), &body).await
    }

    /// `POST Items/{id}/Images/{kind}/{index}/Delete`.
    ///
    /// A POST rather than a DELETE, because that is what this server version
    /// exposes; the GTK client worked around the same constraint.
    pub async fn delete_image(&self, item_id: &str, kind: &str, index: Option<u32>) -> Result<()> {
        let mut path = format!("Items/{item_id}/Images/{kind}");
        if let Some(index) = index {
            path.push_str(&format!("/{index}"));
        }
        path.push_str("/Delete");
        self.post_empty(&path, &QueryPairs::new(), &serde_json::json!({}))
            .await
    }
}

/// Remote (metadata provider) image search.
impl JellyfinClient {
    /// `GET Items/{id}/RemoteImages`.
    pub async fn remote_images(
        &self, item_id: &str, kind: &str, start_index: u32, include_all_languages: bool,
        provider: &str,
    ) -> Result<ImageSearchResult> {
        let path = format!("Items/{item_id}/RemoteImages");
        let query = QueryPairs::new()
            .push("Limit", "50")
            .push("StartIndex", start_index.to_string())
            .push("Type", kind)
            .push("IncludeAllLanguages", include_all_languages.to_string())
            .push("ProviderName", provider);
        self.get_params(&path, &query).await
    }

    /// `POST Items/{id}/RemoteImages/Download` — have the server fetch a
    /// provider image and attach it.
    pub async fn download_remote_image(
        &self, item_id: &str, kind: &str, provider: &str, image_url: &str,
    ) -> Result<()> {
        let path = format!("Items/{item_id}/RemoteImages/Download");
        let query = QueryPairs::new()
            .push("Type", kind)
            .push("ProviderName", provider)
            .push("ImageUrl", image_url);
        self.post_empty(&path, &query, &serde_json::json!({})).await
    }
}

/// Item management tied to images: what deleting would remove.
impl JellyfinClient {
    /// `GET Items/{id}/DeleteInfo` — the files a delete would unlink.
    pub async fn delete_info(&self, item_id: &str) -> Result<DeleteInfo> {
        let path = format!("Items/{item_id}/DeleteInfo");
        self.get(&path, &[]).await
    }
}
