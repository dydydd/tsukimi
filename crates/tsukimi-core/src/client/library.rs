//! Items, views, search and the TV/music hierarchy.
//!
//! One `impl JellyfinClient` block per former method, minus the main-loop
//! plumbing: every one of these returns a value the view can render directly.

use crate::{
    error::Result,
    models::*,
};

use super::{
    jellyfin::{
        JellyfinClient,
        QueryPairs,
    },
    query::{
        DETAIL_FIELDS,
        Filters,
        IMAGE_TYPES,
        ItemQuery,
        LIST_FIELDS,
        RESUME_FIELDS,
        SortOrder,
    },
};

/// `GET Users/{user_id}/Views`.
impl JellyfinClient {
    /// The top-level libraries the user can see.
    pub async fn views(&self) -> Result<Vec<View>> {
        let list: List<View> = self.get(&user_path(self, "Views"), &[]).await?;
        Ok(list.items)
    }

    /// The same call, but keeping the envelope so a caller that pages can read
    /// `TotalRecordCount`.
    pub async fn views_page(&self) -> Result<List<View>> {
        self.get(&user_path(self, "Views"), &[]).await
    }
}

/// `GET Users/{user_id}/Items`, the workhorse list endpoint.
impl JellyfinClient {
    /// Lists items with the default [`ItemQuery`].
    pub async fn items(&self, query: &ItemQuery) -> Result<List<MediaItem>> {
        self.get_params(&user_path(self, "Items"), &query.to_query())
            .await
    }

    /// A single row by id, with the detail field expansion.
    pub async fn item(&self, id: &str) -> Result<MediaItem> {
        let path = format!("{}/{}", user_path(self, "Items"), id);
        self.get(&path, &[("Fields", DETAIL_FIELDS.to_string())])
            .await
    }

    /// `Fields=ShareLevel`, the subset the info dialog reads.
    pub async fn item_info(&self, id: &str) -> Result<MediaItem> {
        let path = format!("{}/{}", user_path(self, "Items"), id);
        self.get(&path, &[("Fields", "ShareLevel".to_string())])
            .await
    }

    /// The channel-mapping payload the edit dialog needs. Untyped because the
    /// server's shape is version-dependent and only fed back into a POST here.
    pub async fn item_edit_info(&self, id: &str) -> Result<serde_json::Value> {
        let path = format!("{}/{}", user_path(self, "Items"), id);
        self.get(&path, &[("Fields", "ChannelMappingInfo".to_string())])
            .await
    }

    /// Replaces the editable metadata of an item.
    pub async fn update_item(&self, id: &str, body: serde_json::Value) -> Result<()> {
        let path = format!("Items/{id}");
        self.post_empty(&path, &QueryPairs::new(), &body).await
    }

    /// The `Resume` shelf: part-watched items, newest first per the server.
    pub async fn resume(&self, limit: u32) -> Result<List<MediaItem>> {
        let query = QueryPairs::new()
            .push("Recursive", "true")
            .push("Fields", RESUME_FIELDS)
            .push("EnableImageTypes", IMAGE_TYPES)
            .push("ImageTypeLimit", "1")
            .push("MediaTypes", "Video")
            .push("Limit", limit.to_string());
        self.get_params(&user_path(self, "Items/Resume"), &query)
            .await
    }

    /// `GET Users/{user_id}/Items/Latest` for one library.
    pub async fn latest(&self, parent_id: &str) -> Result<Vec<MediaItem>> {
        let query = QueryPairs::new()
            .push("Limit", "16")
            .push("Fields", LIST_FIELDS)
            .push("ParentId", parent_id)
            .push("ImageTypeLimit", "1")
            .push("EnableImageTypes", IMAGE_TYPES);
        self.get_params(&user_path(self, "Items/Latest"), &query)
            .await
    }

    /// Items similar to `id`. The server decides what "similar" means.
    pub async fn similar(&self, id: &str) -> Result<List<MediaItem>> {
        let path = format!("Items/{id}/Similar");
        let query = QueryPairs::new()
            .push("Fields", DETAIL_FIELDS)
            .push("UserId", self.user_id())
            .push("ImageTypeLimit", "1")
            .push("Limit", "12");
        self.get_params(&path, &query).await
    }

    /// A curated query used as the search screen's idle filler.
    pub async fn search_recommendations(&self) -> Result<List<MediaItem>> {
        let query = QueryPairs::new()
            .push("Limit", "20")
            .push("Fields", "Overview")
            .push("EnableTotalRecordCount", "false")
            .push("ImageTypeLimit", "1")
            .push("EnableImageTypes", "Backdrop")
            .push("Recursive", "true")
            .push("IncludeItemTypes", "Movie,Series")
            // `IsFavoriteOrLiked` first so the shelf leads with what the user has
            // engaged with; `Random` breaks ties so it changes on each open.
            .push("SortBy", "IsFavoriteOrLiked,Random");
        self.get_params(&user_path(self, "Items"), &query).await
    }
}

/// Search.
impl JellyfinClient {
    /// `GET Users/{user_id}/Items` with a `SearchTerm`.
    ///
    /// The GTK client sent the same type list as both `IncludeItemTypes` and
    /// `IncludeSearchTypes`; servers use whichever they understand, and dropping
    /// either would narrow results on one version or the other.
    pub async fn search(
        &self, term: &str, item_types: &[&str], start_index: u32, filters: &Filters,
    ) -> Result<List<MediaItem>> {
        let types = item_types.join(",");
        let query = QueryPairs::new()
            .push("Fields", DETAIL_FIELDS)
            .push("IncludeItemTypes", &types)
            .push("IncludeSearchTypes", &types)
            .push("StartIndex", start_index.to_string())
            .push("SortBy", "SortName")
            .push("SortOrder", "Ascending")
            .push("EnableImageTypes", IMAGE_TYPES)
            .push("ImageTypeLimit", "1")
            .push("Recursive", "true")
            .push("SearchTerm", term)
            .push("GroupProgramsBySeries", "true")
            .push("Limit", "50");
        let query = filters.apply(query);
        self.get_params(&user_path(self, "Items"), &query).await
    }

    /// `GET Search/Hints`, the lightweight quick-search endpoint.
    pub async fn search_hints(&self, term: &str, limit: u32) -> Result<Vec<SearchHint>> {
        let query = QueryPairs::new()
            .push("SearchTerm", term)
            .push("Limit", limit.to_string())
            .push(
                "IncludeItemTypes",
                "Movie,Series,Episode,BoxSet,MusicAlbum,Audio,Person",
            );
        let body: SearchHints = self.get_params("Search/Hints", &query).await?;
        Ok(body.search_hints)
    }
}

/// TV hierarchy: seasons and episodes.
impl JellyfinClient {
    /// `GET Shows/{id}/Seasons`.
    pub async fn seasons(&self, series_id: &str) -> Result<List<MediaItem>> {
        let path = format!("Shows/{series_id}/Seasons");
        let query = QueryPairs::new()
            .push(
                "Fields",
                "BasicSyncInfo,CanDelete,PremiereDate,PrimaryImageAspectRatio,Overview",
            )
            .push("UserId", self.user_id())
            .push("ImageTypeLimit", "1");
        self.get_params(&path, &query).await
    }

    /// `GET Shows/{id}/Episodes`, paged.
    pub async fn episodes(
        &self, series_id: &str, season_id: &str, start_index: u32, limit: u32,
    ) -> Result<List<MediaItem>> {
        let path = format!("Shows/{series_id}/Episodes");
        let query = QueryPairs::new()
            .push(
                "Fields",
                "Overview,PrimaryImageAspectRatio,PremiereDate,ProductionYear,SyncStatus",
            )
            .push("Limit", limit.to_string())
            .push("StartIndex", start_index.to_string())
            .push("ImageTypeLimit", "1")
            .push("SeasonId", season_id)
            .push("UserId", self.user_id());
        self.get_params(&path, &query).await
    }

    /// Every episode of a season in one request.
    ///
    /// Deliberately unpaged: the episode strip in the player needs the whole
    /// season to draw its scrubber markers, and a season is small enough.
    pub async fn episodes_all(&self, series_id: &str, season_id: &str) -> Result<List<MediaItem>> {
        let path = format!("Shows/{series_id}/Episodes");
        let query = QueryPairs::new()
            .push(
                "Fields",
                "Overview,PrimaryImageAspectRatio,PremiereDate,ProductionYear,SyncStatus",
            )
            .push("ImageTypeLimit", "1")
            .push("SeasonId", season_id)
            .push("UserId", self.user_id());
        self.get_params(&path, &query).await
    }

    /// `GET Shows/NextUp` for one series.
    pub async fn series_next_up(&self, series_id: &str) -> Result<List<MediaItem>> {
        let query = QueryPairs::new()
            .push("Fields", "BasicSyncInfo,CanDelete,PrimaryImageAspectRatio")
            .push("Limit", "1")
            .push("ImageTypeLimit", "1")
            .push("SeriesId", series_id)
            .push("UserId", self.user_id());
        self.get_params("Shows/NextUp", &query).await
    }

    /// `GET Shows/NextUp` across the whole library.
    ///
    /// `next_up_date_cutoff` keeps the shelf from surfacing episodes from years
    /// ago; pass [`Self::next_up_date_cutoff`].
    ///
    /// Emby has no library-wide next-up endpoint and the legacy client refused to
    /// synthesise one, so this reports [`Error::Unsupported`] rather than an empty
    /// shelf. The per-series [`Self::series_next_up`] *is* available on Emby: only
    /// `get_next_up`/`get_next_up_merged` were ever guarded.
    pub async fn next_up(&self, limit: u32, next_up_date_cutoff: &str) -> Result<List<MediaItem>> {
        if !self.is_jellyfin() {
            return self.unsupported("library-wide next up");
        }
        let query = QueryPairs::new()
            .push("Limit", limit.to_string())
            .push(
                "Fields",
                "PrimaryImageAspectRatio,DateCreated,Path,MediaSourceCount",
            )
            .push("UserId", self.user_id())
            .push("ImageTypeLimit", "1")
            .push("EnableImageTypes", "Primary,Backdrop,Banner,Thumb")
            .push("EnableTotalRecordCount", "false")
            // Skip the first episode: the user has presumably seen it.
            .push("DisableFirstEpisode", "true")
            .push("NextUpDateCutoff", next_up_date_cutoff)
            .push("EnableResumable", "false")
            .push("EnableRewatching", "false");
        self.get_params("Shows/NextUp", &query).await
    }

    /// RFC-3339 timestamp one year in the past, the cutoff [`Self::next_up`]
    /// expects.
    pub fn next_up_date_cutoff() -> String {
        (chrono::Utc::now() - chrono::Duration::days(365))
            .to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
    }

    /// `GET Shows/Missing`, the "missing episodes" report.
    pub async fn missing_episodes(
        &self, series_id: &str, include_specials: bool, include_unaired: bool,
    ) -> Result<MissingEpisodesList> {
        let query = QueryPairs::new()
            .push("Fields", "Overview")
            .push("UserId", self.user_id())
            .push("ParentId", series_id)
            .push("IncludeSpecials", include_specials.to_string())
            .push("IncludeUnaired", include_unaired.to_string());
        self.get_params("Shows/Missing", &query).await
    }

    /// Resume plus next-up, merged into one shelf and ordered by last played.
    ///
    /// This is the home screen's top row. The two endpoints disagree about what
    /// "recent" means (resume is per-item, next-up is per-series), so the server
    /// cannot merge them for us: `Shows/NextUp` does not carry a last-played date
    /// at all. The GTK client fetched one extra episode per series to recover it,
    /// and so does this, behind a two-hour cache.
    ///
    /// Emby is rejected for the same reason as [`Self::next_up`], and before any
    /// request is sent.
    pub async fn next_up_merged(
        &self, limit: u32, next_up_date_cutoff: &str,
    ) -> Result<List<MediaItem>> {
        if !self.is_jellyfin() {
            return self.unsupported("merged next up");
        }
        let (resume, next_up) =
            tokio::try_join!(self.resume(limit), self.next_up(limit, next_up_date_cutoff))?;

        // One date lookup per next-up row, concurrently. The cache means a
        // second screenshot of the same shelf costs nothing.
        let dates =
            futures_util::future::join_all(next_up.items.iter().map(|item| async move {
                (item.id.clone(), self.next_up_played_date(item).await)
            }))
            .await
            .into_iter()
            .filter_map(|(id, date)| date.map(|date| (id, date)))
            .collect::<std::collections::HashMap<_, _>>();

        let mut items = resume.items;
        items.extend(next_up.items);
        // Undated rows sort last rather than first, which is what a descending
        // sort on `MIN_UTC` gives.
        items.sort_by_key(|item| {
            std::cmp::Reverse(
                dates
                    .get(&item.id)
                    .copied()
                    .or_else(|| {
                        item.user_data
                            .as_ref()
                            .and_then(|data| data.last_played_date)
                    })
                    .unwrap_or(chrono::DateTime::<chrono::Utc>::MIN_UTC),
            )
        });
        items.truncate(limit as usize);

        Ok(List {
            total_record_count: items.len() as i32,
            items,
        })
    }

    /// When the given next-up episode was last played, as the server sees it.
    ///
    /// `AdjacentTo` returns the episode next to `item_id` in airing order, which
    /// is how the previous episode's date becomes reachable: Jellyfin has no
    /// per-series "last played" field.
    async fn next_up_played_date(&self, item: &MediaItem) -> Option<chrono::DateTime<chrono::Utc>> {
        let series_id = item.series_id.as_ref()?;
        let key = (series_id.clone(), item.id.clone());
        self.next_up_cache()
            .get_with(key, async move {
                let path = format!("Shows/{series_id}/Episodes");
                let query = QueryPairs::new()
                    .push("UserId", self.user_id())
                    .push("AdjacentTo", &item.id)
                    .push("Limit", "1");
                let list: Result<List<MediaItem>> = self.get_params(&path, &query).await;
                list.inspect_err(|error| {
                    tracing::warn!(%error, "could not read the next-up play date");
                })
                .ok()
                .and_then(|list| {
                    list.items
                        .first()
                        .and_then(|episode| episode.user_data.as_ref())
                        .and_then(|data| data.last_played_date)
                })
            })
            .await
    }

    /// Drops cached dates for one series after its watch state changed.
    pub(crate) fn invalidate_series_dates(&self, series_id: &str) {
        let series_id = series_id.to_string();
        self.next_up_cache()
            .invalidate_entries_if(move |key, _| {
                // Key is `(series_id, item_id)`; compare only the first component.
                let (cached_series, _) = key;
                *cached_series == series_id
            })
            // A failing predicate only means moka could not run it; the entries then
            // expire on their own TTL, so there is nothing to recover from here.
            .ok();
    }
}

/// Music hierarchy.
impl JellyfinClient {
    /// Other albums by the same artist, excluding the one being viewed.
    pub async fn artist_albums(&self, album_id: &str, artist_id: &str) -> Result<List<MediaItem>> {
        let query = QueryPairs::new()
            .push("IncludeItemTypes", "MusicAlbum")
            .push("Recursive", "true")
            .push("ImageTypeLimit", "1")
            .push("Limit", "12")
            .push("SortBy", "ProductionYear,SortName")
            .push("EnableImageTypes", IMAGE_TYPES)
            .push("SortOrder", "Descending")
            .push(
                "Fields",
                "BasicSyncInfo,CanDelete,PrimaryImageAspectRatio,ProductionYear",
            )
            .push("AlbumArtistIds", artist_id)
            .push("ExcludeItemIds", album_id);
        self.get_params(&user_path(self, "Items"), &query).await
    }

    /// The tracks of an album or playlist, in the server's own order.
    pub async fn songs(&self, parent_id: &str) -> Result<List<MediaItem>> {
        let query = QueryPairs::new()
            .push(
                "Fields",
                "BasicSyncInfo,CanDelete,PrimaryImageAspectRatio,SyncStatus",
            )
            .push("ImageTypeLimit", "1")
            .push("ParentId", parent_id)
            .push("EnableTotalRecordCount", "false");
        self.get_params(&user_path(self, "Items"), &query).await
    }

    /// What a playlist or box set contains, in display order.
    pub async fn included_by(&self, parent_id: &str) -> Result<List<MediaItem>> {
        let query = QueryPairs::new()
            .push(
                "Fields",
                "BasicSyncInfo,CanDelete,PrimaryImageAspectRatio,ProductionYear,Status,EndDate,CommunityRating",
            )
            .push("ImageTypeLimit", "1")
            .push("ParentId", parent_id)
            .push("SortBy", "DisplayOrder")
            .push("SortOrder", "Ascending")
            .push("EnableTotalRecordCount", "false");
        self.get_params(&user_path(self, "Items"), &query).await
    }
}

/// Browse-by-attribute screens (genre, studio, tag, person, folder).
impl JellyfinClient {
    /// Items inside a genre/studio/tag, paged.
    ///
    /// `attribute` selects which id list the parent id lands in: the GTK client
    /// used `Genre`/`Genres`/`Studios`/anything-else-means-tags.
    pub async fn in_list(
        &self, list_kind: InListKind, parent_id: &str, query: &ItemQuery,
    ) -> Result<List<MediaItem>> {
        let mut query = query.to_query();
        query = match list_kind {
            InListKind::Genre => query.push("GenreIds", parent_id),
            InListKind::Studio => query.push("StudioIds", parent_id),
            InListKind::Tag => query.push("TagIds", parent_id),
        };
        self.get_params(&user_path(self, "Items"), &query).await
    }

    /// A folder's children, folders first.
    ///
    /// `SortBy=IsFolder,…` is a composite sort the server understands; sorting on
    /// the caller's key alone would interleave subfolders with files.
    pub async fn folder_children(
        &self, parent_id: &str, sort_by: &str, order: SortOrder, start_index: u32,
        filters: &Filters,
    ) -> Result<List<MediaItem>> {
        let sort_by = format!("IsFolder,{sort_by}");
        let query = ItemQuery::new()
            .page(start_index, 50)
            .recursive(false)
            .sort(sort_by, order)
            .fields(DETAIL_FIELDS)
            .filters(filters.clone())
            .parent(parent_id)
            .to_query()
            .push("EnableTotalRecordCount", "true");
        self.get_params(&user_path(self, "Items"), &query).await
    }

    /// Everything one person acted in, capped for the detail page's shelf.
    pub async fn person_items(&self, person_id: &str, item_types: &str) -> Result<List<MediaItem>> {
        let query = QueryPairs::new()
            .push(
                "Fields",
                "PrimaryImageAspectRatio,ProductionYear,CommunityRating",
            )
            .push("PersonIds", person_id)
            .push("Recursive", "true")
            .push("CollapseBoxSetItems", "false")
            .push("SortBy", "SortName")
            .push("SortOrder", "Ascending")
            .push("IncludeItemTypes", item_types)
            .push("ImageTypeLimit", "1")
            .push("Limit", "12");
        self.get_params(&user_path(self, "Items"), &query).await
    }

    /// The same, paged, for the person's own screen.
    pub async fn person_items_page(
        &self, person_id: &str, item_types: &str, sort_by: &str, order: SortOrder,
        start_index: u32, filters: &Filters,
    ) -> Result<List<MediaItem>> {
        let query = QueryPairs::new()
            .push(
                "Fields",
                "Overview,PrimaryImageAspectRatio,ProductionYear,CommunityRating",
            )
            .push("PersonIds", person_id)
            .push("Recursive", "true")
            .push("CollapseBoxSetItems", "false")
            .push("SortBy", sort_by)
            .push("SortOrder", order.as_str())
            .push("IncludeItemTypes", item_types)
            .push("StartIndex", start_index.to_string())
            .push("ImageTypeLimit", "1")
            .push("Limit", "50");
        let query = filters.apply(query);
        self.get_params(&user_path(self, "Items"), &query).await
    }

    /// The "favourites" screen.
    ///
    /// `Persons` is a different endpoint; asking for people from the items
    /// endpoint returns nothing, which is why the GTK client branched here.
    pub async fn favourites(
        &self, item_types: &str, start_index: u32, limit: u32, sort_by: &str, order: SortOrder,
        filters: &Filters,
    ) -> Result<List<MediaItem>> {
        let query = QueryPairs::new()
            .push("Fields", DETAIL_FIELDS)
            .push("Filters", "IsFavorite")
            .push("Recursive", "true")
            .push("CollapseBoxSetItems", "false")
            .push("SortBy", sort_by)
            .push("SortOrder", order.as_str())
            .push("IncludeItemTypes", item_types)
            .push("Limit", limit.to_string())
            .push("StartIndex", start_index.to_string());
        let query = filters.apply(query);
        if item_types == "People" {
            self.get_params("Persons", &query.push("UserId", self.user_id()))
                .await
        } else {
            self.get_params(&user_path(self, "Items"), &query).await
        }
    }

    /// The filter-panel value lists: `Genres`, `Tags`, `Studios`,
    /// `OfficialRatings`, `Containers`, `VideoCodecs`.
    pub async fn filters(&self, filter_list: FilterListKind) -> Result<FilterList> {
        let query = QueryPairs::new()
            .push("SortBy", "SortName")
            .push("SortOrder", "Ascending")
            .push("Recursive", "true")
            .push("EnableImages", "false")
            .push("EnableUserData", "false")
            .push(
                "IncludeItemTypes",
                "Movie,Series,Episode,BoxSet,Person,MusicAlbum,Audio,Video",
            )
            // Lower-case `userId` here, matching the legacy call. The server
            // accepts both spellings and changing it would only risk a version
            // that does not.
            .push("userId", self.user_id());
        self.get_params(filter_list.as_path(), &query).await
    }
}

/// Which id list [`JellyfinClient::in_list`] targets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InListKind {
    Genre,
    Studio,
    Tag,
}

impl InListKind {
    /// Maps the GTK `ListType` strings onto the three list kinds.
    pub fn from_list_type(text: &str) -> Self {
        match text {
            "Genres" | "Genre" => Self::Genre,
            "Studios" | "Studio" => Self::Studio,
            _ => Self::Tag,
        }
    }
}

/// Which value list [`JellyfinClient::filters`] fetches.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FilterListKind {
    Genres,
    Tags,
    Studios,
    OfficialRatings,
    Containers,
    VideoCodecs,
    Years,
}

impl FilterListKind {
    /// The path segment. These are the four the GTK filter panel requested.
    pub const fn as_path(self) -> &'static str {
        match self {
            Self::Genres => "Genres",
            Self::Tags => "Tags",
            Self::Studios => "Studios",
            Self::OfficialRatings => "OfficialRatings",
            Self::Containers => "Containers",
            Self::VideoCodecs => "VideoCodecs",
            Self::Years => "Years",
        }
    }
}

/// `Search/Hints` envelope.
#[derive(Debug, Clone, serde::Deserialize)]
#[serde(rename_all = "PascalCase")]
struct SearchHints {
    #[serde(default)]
    search_hints: Vec<SearchHint>,
}

/// One quick-search hit.
///
/// Kept local: only this endpoint returns it, and the item it describes is
/// fetched properly with [`JellyfinClient::item`] once the user picks it.
#[derive(Debug, Clone, serde::Deserialize, serde::Serialize, Default, PartialEq, Eq)]
#[serde(rename_all = "PascalCase")]
pub struct SearchHint {
    #[serde(default)]
    pub item_id: String,
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default)]
    pub name: String,
    #[serde(default, rename = "Type")]
    pub item_type: Option<String>,
    #[serde(default)]
    pub matched_term: Option<String>,
    #[serde(default)]
    pub primary_image_tag: Option<String>,
    #[serde(default)]
    pub production_year: Option<u32>,
    #[serde(default)]
    pub series_name: Option<String>,
}

impl SearchHint {
    /// The id to fetch the full item with.
    pub fn id(&self) -> &str {
        if !self.item_id.is_empty() {
            &self.item_id
        } else {
            self.id.as_deref().unwrap_or_default()
        }
    }
}

/// `Users/{user_id}/{tail}`.
fn user_path(client: &JellyfinClient, tail: &str) -> String {
    format!("Users/{}/{tail}", client.user_id())
}

/// The default fields a detail request asks for.
pub const ITEM_DETAIL_FIELDS: &str = DETAIL_FIELDS;

/// Sorts the shelves by "when did the user last touch this", newest first.
pub fn sort_by_last_played(items: &mut [MediaItem]) {
    items.sort_by_key(|item| {
        std::cmp::Reverse(
            item.user_data
                .as_ref()
                .and_then(|data| data.last_played_date)
                .unwrap_or(chrono::DateTime::<chrono::Utc>::MIN_UTC),
        )
    });
}
