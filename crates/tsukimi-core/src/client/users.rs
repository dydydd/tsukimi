//! The signed-in user: profile, avatar, password, and the remote-metadata flow
//! that only an admin can drive.

use crate::{
    error::Result,
    models::{
        Account,
        ExternalIdInfo,
        ImageSearchResult,
        RemoteSearchInfo,
        RemoteSearchResult,
    },
};

use super::jellyfin::{
    JellyfinClient,
    QueryPairs,
};

/// Current user.
impl JellyfinClient {
    /// `GET Users/{user_id}`.
    pub async fn current_user(&self) -> Result<crate::models::User> {
        let path = format!("Users/{}", self.user_id());
        self.get(&path, &[]).await
    }

    /// `GET Users/{user_id}` for someone else, or for an id before the client has
    /// a session.
    pub async fn user(&self, user_id: &str) -> Result<crate::models::User> {
        let path = format!("Users/{user_id}");
        self.get(&path, &[]).await
    }

    /// Whether the signed-in user is an administrator.
    ///
    /// Failures are reported as `false` because every caller is deciding whether
    /// to show a control, and hiding a control is the safe failure.
    pub async fn is_administrator(&self) -> bool {
        self.current_user()
            .await
            .map(|user| user.policy.is_administrator)
            .unwrap_or(false)
    }

    /// The user's avatar, when they have one.
    pub fn avatar_source(&self, user: &crate::models::User) -> Option<super::image::ImageSource> {
        user.primary_image_tag
            .as_ref()
            .map(|_| super::image::ImageSource::user(&user.id))
    }

    /// `POST Users/{user_id}/Password`.
    ///
    /// The server re-verifies the current password even though the request is
    /// authenticated, so the caller must still hold it.
    pub async fn change_password(&self, current: &str, new: &str) -> Result<()> {
        let path = format!("Users/{}/Password", self.user_id());
        let body = serde_json::json!({ "CurrentPw": current, "NewPw": new });
        self.post_empty(&path, &QueryPairs::new(), &body).await
    }
}

/// Resolving a session into a persistable [`Account`].
impl JellyfinClient {
    /// Snapshot of the session, including the username.
    ///
    /// [`Self::session`] cannot know the username because the login response is
    /// the only place the server sends it; this fills it in for persistence.
    pub fn account(&self, username: &str, server_name: &str) -> Account {
        Account {
            server_url: self.server().to_string(),
            server_name: if server_name.is_empty() {
                self.device_name().to_string()
            } else {
                server_name.to_string()
            },
            user_id: self.user_id().to_string(),
            username: username.to_string(),
            access_token: self.access_token().to_string(),
            // Persisted sessions carry the concrete protocol so a reconnect
            // lands on the same one; see `Account::server_type`.
            server_type: Some(self.server_type()),
        }
    }
}

/// Remote metadata search, the "Identify" dialog.
impl JellyfinClient {
    /// `POST Items/RemoteSearch/{type}`.
    ///
    /// `kind` is the server's search category — `Movie`, `Series`, `Episode`,
    /// `MusicAlbum`, `Person`, … — not an item type filter.
    pub async fn remote_search(
        &self, kind: &str, info: &RemoteSearchInfo,
    ) -> Result<serde_json::Value> {
        let path = format!("Items/RemoteSearch/{kind}");
        self.post(&path, &QueryPairs::new(), info).await
    }

    /// The same call, decoded into the hits the identify dialog lists.
    ///
    /// The server wraps the results in an array per provider rather than a named
    /// envelope, so the reply is decoded as a bare list.
    pub async fn remote_search_results(
        &self, kind: &str, info: &RemoteSearchInfo,
    ) -> Result<Vec<RemoteSearchResult>> {
        let path = format!("Items/RemoteSearch/{kind}");
        self.post(&path, &QueryPairs::new(), info).await
    }

    /// `POST Items/RemoteSearch/Apply/{id}`.
    ///
    /// `body` is the chosen hit, passed through unchanged: the server expects the
    /// provider's own shape back, which is why it is not modelled here.
    pub async fn apply_remote_search(
        &self, item_id: &str, body: serde_json::Value, replace_all_images: bool,
    ) -> Result<()> {
        let path = format!("Items/RemoteSearch/Apply/{item_id}");
        let query = QueryPairs::new().push("ReplaceAllImages", replace_all_images.to_string());
        self.post_empty(&path, &query, &body).await
    }

    /// `GET Items/{id}/ExternalIdInfos` — the id namespaces the item supports.
    pub async fn external_id_infos(&self, item_id: &str) -> Result<Vec<ExternalIdInfo>> {
        let path = format!("Items/{item_id}/ExternalIdInfos");
        self.get(&path, &[("IsSupportedAsIdentifier", "true".to_string())])
            .await
    }
}

/// Live TV channel listing.
impl JellyfinClient {
    /// `GET LiveTv/Channels`, the home-screen row.
    pub async fn channels(&self) -> Result<Vec<crate::models::MediaItem>> {
        let query = QueryPairs::new()
            .push("IsAiring", "true")
            // Lower-case here as well: the legacy call used `userId` on this
            // endpoint and `UserId` everywhere else. The server accepts both.
            .push("userId", self.user_id())
            .push("ImageTypeLimit", "1")
            .push("Limit", "12")
            .push("Fields", "ProgramPrimaryImageAspectRatio")
            .push("SortBy", "DefaultChannelOrder")
            .push("SortOrder", "Ascending");
        let list: crate::models::List<crate::models::MediaItem> =
            self.get_params("LiveTv/Channels", &query).await?;
        Ok(list.items)
    }

    /// The paged channel list.
    pub async fn channels_page(
        &self, start_index: u32,
    ) -> Result<crate::models::List<crate::models::MediaItem>> {
        let query = QueryPairs::new()
            .push("IsAiring", "true")
            .push("userId", self.user_id())
            .push("ImageTypeLimit", "1")
            .push("Limit", "50")
            .push("Fields", "ProgramPrimaryImageAspectRatio")
            .push("SortBy", "DefaultChannelOrder")
            .push("SortOrder", "Ascending")
            .push("StartIndex", start_index.to_string());
        self.get_params("LiveTv/Channels", &query).await
    }
}

/// Endpoints the legacy client implemented but that no view reached.
///
/// Kept because they are part of the server API the app models.
impl JellyfinClient {
    /// `GET Videos/{id}/AdditionalParts` — trailers, featurettes.
    pub async fn additional_parts(
        &self, item_id: &str,
    ) -> Result<crate::models::List<crate::models::MediaItem>> {
        let path = format!("Videos/{item_id}/AdditionalParts");
        self.get(&path, &[("UserId", self.user_id().to_string())])
            .await
    }

    /// The playlists and box sets an item belongs to.
    ///
    /// The two servers differ here, in the opposite direction to most of this
    /// migration: **Emby** supports filtering by `ListItemIds` and answers;
    /// Jellyfin has no such filter on `Users/{id}/Items`, so the old client
    /// returned an empty list and left a TODO.
    ///
    /// Jellyfin's empty list is not an error because the UI hides the section when
    /// the list is empty, and a capability the server simply lacks should not
    /// force every caller to special-case it. Emby gets a real answer, because it
    /// can give one.
    pub async fn included_in(&self, item_id: &str) -> Result<Vec<crate::models::MediaItem>> {
        if self.is_jellyfin() {
            return Ok(Vec::new());
        }
        let path = format!("Users/{}/Items", self.user_id());
        let query = QueryPairs::new()
            .push(
                "Fields",
                "BasicSyncInfo,CanDelete,PrimaryImageAspectRatio,CommunityRating",
            )
            .push("Limit", "12")
            .push("ListItemIds", item_id)
            .push("Recursive", "true")
            .push("IncludeItemTypes", "Playlist,BoxSet")
            .push("SortBy", "SortName");
        let list: crate::models::List<crate::models::MediaItem> =
            self.get_params(&path, &query).await?;
        Ok(list.items)
    }
}

/// The first image a remote search would attach, for a preview thumbnail.
pub fn first_remote_image(
    result: &ImageSearchResult,
) -> Option<&crate::models::ImageSearchResultItem> {
    result.images.first()
}
