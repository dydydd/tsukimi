//! Typed query parameters for the item-list endpoints.
//!
//! `get_list`/`get_inlist`/`get_folder_include` in the GTK client each took six
//! or seven positional arguments, and the filter panel pushed raw `(String,
//! String)` pairs into them. That made the wire contract unreviewable. Each
//! builder here owns one endpoint's parameter set and serialises to the exact
//! names the server expects; nothing outside this module spells a query key.

use super::jellyfin::QueryPairs;

/// Sort direction as the server spells it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SortOrder {
    Ascending,
    #[default]
    Descending,
}

impl SortOrder {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Ascending => "Ascending",
            Self::Descending => "Descending",
        }
    }
}

/// Which image renditions to ask for, so the grid has a backdrop before the
/// detail page is opened.
pub const IMAGE_TYPES: &str = "Primary,Backdrop,Thumb,Banner";

/// The `Fields` expansion for list rows: enough to render progress bars, year
/// badges and rating chips without a follow-up request per row.
///
/// `MediaSources` is included even though a grid does not render it: the server
/// only returns media sources when they are asked for, and without them the
/// detail screen cannot offer a play button and `playback::negotiate` has
/// nothing to fall back to when `PlaybackInfo` fails. Leaving it out of the list
/// expansion made every item unplayable, which is a silent failure the grid
/// never shows.
pub const LIST_FIELDS: &str = "Overview,BasicSyncInfo,CanDelete,PrimaryImageAspectRatio,ProductionYear,Status,EndDate,CommunityRating,MediaSources";

/// The thinner expansion used by resume/next-up rows.
pub const RESUME_FIELDS: &str =
    "Overview,BasicSyncInfo,CanDelete,PrimaryImageAspectRatio,ProductionYear,CommunityRating";

/// Fields for a detail page: adds sync state and dates.
///
/// `MediaSources` is required here: the detail screen negotiates playback from
/// these, and the server omits them unless requested.
pub const DETAIL_FIELDS: &str = "Overview,Taglines,People,Studios,Genres,Tags,ExternalUrls,PremiereDate,ProviderIds,BasicSyncInfo,CanDelete,PrimaryImageAspectRatio,ProductionYear,Status,EndDate,CommunityRating,MediaSources";

/// One row of the "filters" panel, flattened into query parameters.
///
/// The GTK code called this `FiltersList` and lived in the UI crate; it is a
/// wire concept (every field becomes a query key), so it belongs here.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Filters {
    /// 0 = any, 1 = played, 2 = unplayed, 3 = resumable. Matches the GTK combo.
    pub playback_status: u32,
    pub favourite: bool,
    pub genre_ids: Vec<String>,
    pub tag_ids: Vec<String>,
    pub years: Vec<String>,
    pub official_ratings: Vec<String>,
    pub studio_ids: Vec<String>,
    pub containers: Vec<String>,
    pub video_codecs: Vec<String>,
    pub extended_video_types: Vec<String>,
    /// 0 = any, 1 = 4K, 2 = 1080p, 3 = 720p, 4 = SD. Matches the GTK combo.
    pub resolution: u32,
}

impl Filters {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// Merges the filters into an existing parameter list.
    ///
    /// `filters` (lowercase) is what the server reads for the played/favourite
    /// bits; the rest are top-level id lists. The separator differs per key
    /// because that is what the server parses: ratings use `|` and the id lists
    /// use `,`, exactly as the GTK client sent them.
    pub fn apply(&self, query: QueryPairs) -> QueryPairs {
        let mut statuses = Vec::new();
        match self.playback_status {
            1 => statuses.push("IsPlayed"),
            2 => statuses.push("IsUnplayed"),
            3 => statuses.push("IsResumable"),
            _ => {}
        }
        if self.favourite {
            statuses.push("IsFavorite");
        }
        let mut query = query.push_opt(
            "filters",
            (!statuses.is_empty()).then(|| statuses.join(",")),
        );

        query = query.push_joined("GenreIds", &self.genre_ids, ",");
        query = query.push_joined("TagIds", &self.tag_ids, ",");
        query = query.push_joined("Years", &self.years, ",");
        query = query.push_joined("OfficialRatings", &self.official_ratings, "|");
        query = query.push_joined("StudioIds", &self.studio_ids, ",");
        query = query.push_joined("Containers", &self.containers, ",");
        query = query.push_joined("VideoCodecs", &self.video_codecs, ",");
        query = query.push_joined("ExtendedVideoTypes", &self.extended_video_types, ",");

        match self.resolution {
            1 => query.push("MinWidth", "3800"),
            2 => query.push("MinWidth", "1800").push("MaxWidth", "2200"),
            3 => query.push("MinWidth", "1200").push("MaxWidth", "1799"),
            4 => query.push("MaxWidth", "1199"),
            _ => query,
        }
    }
}

/// A request for `Users/{id}/Items`.
///
/// Defaults reproduce what the GTK client sent for the "All" list, so building
/// one and calling [`super::library::JellyfinClient::items`] gives the same
/// screen the old build showed.
#[derive(Debug, Clone)]
pub struct ItemQuery {
    pub parent_id: Option<String>,
    pub start_index: u32,
    pub limit: u32,
    pub recursive: bool,
    pub include_item_types: Option<String>,
    pub sort_by: Option<String>,
    pub sort_order: SortOrder,
    pub fields: String,
    pub filters: Filters,
    pub image_type_limit: u32,
    pub enable_image_types: Option<String>,
    pub enable_total_record_count: bool,
    /// `GenreIds`/`StudioIds`/`TagIds` for the "browse inside a genre" screens.
    pub person_ids: Option<String>,
    pub album_artist_ids: Option<String>,
    pub series_id: Option<String>,
    pub exclude_item_ids: Option<String>,
    pub search_term: Option<String>,
    /// Stops the server collapsing a box set into its members.
    pub collapse_box_sets: Option<bool>,
}

impl Default for ItemQuery {
    fn default() -> Self {
        Self {
            parent_id: None,
            start_index: 0,
            limit: 50,
            recursive: true,
            include_item_types: None,
            sort_by: None,
            sort_order: SortOrder::Ascending,
            fields: LIST_FIELDS.to_string(),
            filters: Filters::default(),
            image_type_limit: 1,
            enable_image_types: Some(IMAGE_TYPES.to_string()),
            enable_total_record_count: true,
            person_ids: None,
            album_artist_ids: None,
            series_id: None,
            exclude_item_ids: None,
            search_term: None,
            collapse_box_sets: None,
        }
    }
}

impl ItemQuery {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn parent(mut self, id: impl Into<String>) -> Self {
        self.parent_id = Some(id.into());
        self
    }

    pub fn page(mut self, start_index: u32, limit: u32) -> Self {
        self.start_index = start_index;
        self.limit = limit;
        self
    }

    pub fn start_at(mut self, start_index: u32) -> Self {
        self.start_index = start_index;
        self
    }

    /// Sets only the page size, leaving the offset alone.
    pub fn limit(mut self, limit: u32) -> Self {
        self.limit = limit;
        self
    }

    pub fn item_types(mut self, types: impl Into<String>) -> Self {
        self.include_item_types = Some(types.into());
        self
    }

    pub fn sort(mut self, sort_by: impl Into<String>, order: SortOrder) -> Self {
        self.sort_by = Some(sort_by.into());
        self.sort_order = order;
        self
    }

    pub fn sort_by(mut self, sort_by: impl Into<String>) -> Self {
        self.sort_by = Some(sort_by.into());
        self
    }

    pub fn fields(mut self, fields: impl Into<String>) -> Self {
        self.fields = fields.into();
        self
    }

    pub fn filters(mut self, filters: Filters) -> Self {
        self.filters = filters;
        self
    }

    pub fn recursive(mut self, recursive: bool) -> Self {
        self.recursive = recursive;
        self
    }

    pub fn total_record_count(mut self, enable: bool) -> Self {
        self.enable_total_record_count = enable;
        self
    }

    pub fn person(mut self, id: impl Into<String>) -> Self {
        self.person_ids = Some(id.into());
        self
    }

    pub fn album_artist(mut self, id: impl Into<String>) -> Self {
        self.album_artist_ids = Some(id.into());
        self
    }

    pub fn series(mut self, id: impl Into<String>) -> Self {
        self.series_id = Some(id.into());
        self
    }

    pub fn exclude(mut self, ids: impl Into<String>) -> Self {
        self.exclude_item_ids = Some(ids.into());
        self
    }

    pub fn search(mut self, term: impl Into<String>) -> Self {
        self.search_term = Some(term.into());
        self
    }

    /// Renders the parameter list in the order the GTK client sent it, which
    /// keeps a packet capture from the old build diffable against the new one.
    pub fn to_query(&self) -> QueryPairs {
        let mut query = QueryPairs::new()
            .push("Limit", self.limit.to_string())
            .push("Fields", self.fields.clone())
            .push("ImageTypeLimit", self.image_type_limit.to_string())
            .push("StartIndex", self.start_index.to_string());

        if self.recursive {
            query = query.push("Recursive", "true");
        }
        query = query
            .push_opt("ParentId", self.parent_id.clone())
            .push_opt("IncludeItemTypes", self.include_item_types.clone())
            .push_opt("SortBy", self.sort_by.clone())
            .push_opt("SearchTerm", self.search_term.clone())
            .push_opt("PersonIds", self.person_ids.clone())
            .push_opt("AlbumArtistIds", self.album_artist_ids.clone())
            .push_opt("SeriesId", self.series_id.clone())
            .push_opt("ExcludeItemIds", self.exclude_item_ids.clone())
            .push_opt("EnableImageTypes", self.enable_image_types.clone())
            .push_opt(
                "CollapseBoxSetItems",
                self.collapse_box_sets.map(|v| v.to_string()),
            );

        query = query.push("SortOrder", self.sort_order.as_str());
        query = query.push(
            "EnableTotalRecordCount",
            self.enable_total_record_count.to_string(),
        );
        self.filters.apply(query)
    }
}

impl QueryPairs {
    /// Adds `key=a,b,c`, skipping the key entirely when the list is empty.
    pub(crate) fn push_joined(self, key: &str, values: &[String], separator: &str) -> Self {
        if values.is_empty() {
            self
        } else {
            self.push(key, values.join(separator))
        }
    }
}
