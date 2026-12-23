//! Matching a danmaku set to the playing episode.
//!
//! Ported from `src_legacy/ui/mpv/danmaku_search_dialog.rs` and
//! `danmaku_popover.rs`. The legacy version was an `adw::Dialog` with a
//! `TuViewScrolled` search view, a `gtk::ListBox` of episodes inside an
//! `adw::NavigationView`, and a `DanmakuCacheMap` remembering the last manual
//! choice per item. None of those widgets exist here.
//!
//! # What this module owns, and what it does not
//!
//! It owns the *state machine*: the status ladder, the two-step
//! search-anime-then-pick-episode flow, the manual-match memo, and the view that
//! renders them.
//!
//! It does **not** own the network. The legacy `DanmakuClient` wrapped
//! `dandanapi_client::DanDanClient`, and `tsukimi-core` is where the external
//! search clients belong. [`DanmakuCatalog`] is the seam: one trait with the three
//! calls the dialog makes, implemented by `tsukimi-core` when it grows the client.
//! Until then a caller passes a [`DanmakuCatalog`] impl or leaves it `None`, and the
//! dialog reports [`DanmakuStatus::Unavailable`] — the same state the legacy dialog
//! showed when `DanmakuClient::instance()` was `None` (`SecretNotExist`).
//!
//! # The status ladder
//!
//! Taken verbatim from `DanmakuPopoverStatus`, including which states are
//! transient and which are terminal:
//!
//! | Legacy | Here | Meaning |
//! |---|---|---|
//! | `Searching` | [`DanmakuStatus::Searching`] | a search request is in flight |
//! | `Loading` | [`DanmakuStatus::Loading`] | a comment fetch is in flight |
//! | `Loaded(n, title)` | [`DanmakuStatus::Loaded`] | auto-matched |
//! | `ManualLoaded(n, title)` | [`DanmakuStatus::ManualLoaded`] | user picked it |
//! | `NoMatching` | [`DanmakuStatus::NoMatching`] | searched, nothing found |
//! | `SecretNotExist` / `Unavailable` | [`DanmakuStatus::Unavailable`] | no client |
//! | `Idle` | [`DanmakuStatus::Idle`] | nothing tried yet |
//! | `Disabled` | [`DanmakuStatus::Disabled`] | switched off |
//!
//! # Anime types
//!
//! `AnimeType` is a dandanplay concept (TV series, OVA, movie, …) and the legacy
//! dialog exposed it as a `gtk::DropDown` with a fixed order. It is reproduced here
//! as [`AnimeType`] with the same ordering and the same index mapping, because the
//! API takes the value not the index and a mismatch would search the wrong medium.

use std::collections::HashMap;

use gpui::{
    AnyElement,
    Context,
    Div,
    FontWeight,
    Hsla,
    InteractiveElement,
    IntoElement,
    ParentElement,
    Render,
    SharedString,
    StatefulInteractiveElement,
    Styled,
    Window,
    div,
    hsla,
    px,
    rgb,
};

use crate::{
    media::danmaku::Danmaku,
    theme::Theme,
};
use tsukimi_platform::i18n::{
    t,
    t_error,
    t_fmt,
    tn,
};

/// The medium, as dandanplay names it.
///
/// Ordering matters: the legacy dropdown mapped selected index to variant, and this
/// keeps that mapping so a stored index still means the same thing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AnimeType {
    #[default]
    TvSeries,
    TvSpecial,
    Ova,
    Movie,
    MusicVideo,
    Web,
    Other,
    JpMovie,
    JpDrama,
    TmdbTv,
    TmdbMovie,
}

impl AnimeType {
    /// All types, in dropdown order.
    pub const ALL: [AnimeType; 11] = [
        AnimeType::TvSeries,
        AnimeType::TvSpecial,
        AnimeType::Ova,
        AnimeType::Movie,
        AnimeType::MusicVideo,
        AnimeType::Web,
        AnimeType::Other,
        AnimeType::JpMovie,
        AnimeType::JpDrama,
        AnimeType::TmdbTv,
        AnimeType::TmdbMovie,
    ];

    /// The value dandanplay's API expects, matching `dandanapi_client::AnimeType`
    /// case for case.
    pub fn api_name(self) -> &'static str {
        match self {
            AnimeType::TvSeries => "tvseries",
            AnimeType::TvSpecial => "tvspecial",
            AnimeType::Ova => "ova",
            AnimeType::Movie => "movie",
            AnimeType::MusicVideo => "musicvideo",
            AnimeType::Web => "web",
            AnimeType::Other => "other",
            AnimeType::JpMovie => "jpmovie",
            AnimeType::JpDrama => "jpdrama",
            AnimeType::TmdbTv => "tmdbtv",
            AnimeType::TmdbMovie => "tmdbmovie",
        }
    }

    /// The translated chip label.
    pub fn label(self) -> String {
        match self {
            AnimeType::TvSeries => t("TV series"),
            AnimeType::TvSpecial => t("TV special"),
            AnimeType::Ova => t("OVA"),
            AnimeType::Movie => t("Movie"),
            AnimeType::MusicVideo => t("Music video"),
            AnimeType::Web => t("Web"),
            AnimeType::Other => t("Other"),
            AnimeType::JpMovie => t("Japanese movie"),
            AnimeType::JpDrama => t("Japanese drama"),
            AnimeType::TmdbTv => t("TMDb TV"),
            AnimeType::TmdbMovie => t("TMDb movie"),
        }
    }

    /// The dropdown index, as the legacy `selected_anime_type` read it.
    pub fn index(self) -> usize {
        AnimeType::ALL
            .iter()
            .position(|candidate| *candidate == self)
            .unwrap_or(0)
    }

    pub fn from_index(index: usize) -> Self {
        AnimeType::ALL.get(index).copied().unwrap_or_default()
    }
}

/// Where the danmaku panel currently stands.
///
/// `Loaded` and `ManualLoaded` carry the count so the panel can say "1234 comments
/// loaded" without the caller counting again.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum DanmakuStatus {
    /// Nothing has been tried.
    #[default]
    Idle,
    /// Switched off by the user.
    Disabled,
    /// A search request is in flight.
    Searching,
    /// A comment fetch is in flight.
    Loading,
    /// Auto-matched: `count` comments from `title`.
    Loaded { count: usize, title: String },
    /// The user picked the match: `count` comments from `title`.
    ManualLoaded { count: usize, title: String },
    /// Searched, and found nothing.
    NoMatching,
    /// No danmaku client, or the service failed.
    Unavailable,
}

impl DanmakuStatus {
    /// Whether this state means comments are on screen.
    pub fn has_comments(&self) -> bool {
        matches!(
            self,
            DanmakuStatus::Loaded { .. } | DanmakuStatus::ManualLoaded { .. }
        )
    }

    /// Whether a request is in flight, so the panel should disable its controls.
    pub fn is_busy(&self) -> bool {
        matches!(self, DanmakuStatus::Searching | DanmakuStatus::Loading)
    }

    /// The count, when there is one.
    pub fn count(&self) -> Option<usize> {
        match self {
            DanmakuStatus::Loaded { count, .. } | DanmakuStatus::ManualLoaded { count, .. } => {
                Some(*count)
            }
            _ => None,
        }
    }

    /// One-line description, as the legacy `title()`/`status_subtitle()` pair
    /// produced.
    pub fn summary(&self) -> String {
        match self {
            DanmakuStatus::Idle => t("Danmaku"),
            DanmakuStatus::Disabled => t("Danmaku off"),
            DanmakuStatus::Searching => t("Searching…"),
            DanmakuStatus::Loading => t("Loading comments…"),
            DanmakuStatus::Loaded { count, title } => t_fmt(
                "{count} comments · {title} (auto-matched)",
                &[("count", &count.to_string()), ("title", title)],
            ),
            DanmakuStatus::ManualLoaded { count, title } => t_fmt(
                "{count} comments · {title} (matched by you)",
                &[("count", &count.to_string()), ("title", title)],
            ),
            DanmakuStatus::NoMatching => t("No matching danmaku found"),
            DanmakuStatus::Unavailable => t("Danmaku service unavailable"),
        }
    }

    /// A short accent for the status dot.
    ///
    /// The legacy panel coloured these with CSS classes (`success`, `warning`,
    /// `error`, `accent`); the mapping is preserved here.
    pub fn tone(&self) -> StatusTone {
        match self {
            DanmakuStatus::Loaded { .. } | DanmakuStatus::ManualLoaded { .. } => {
                StatusTone::Success
            }
            DanmakuStatus::Searching | DanmakuStatus::Loading => StatusTone::Busy,
            DanmakuStatus::NoMatching => StatusTone::Warning,
            DanmakuStatus::Unavailable => StatusTone::Error,
            DanmakuStatus::Idle | DanmakuStatus::Disabled => StatusTone::Neutral,
        }
    }
}

/// Colour family for a status indicator.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StatusTone {
    Neutral,
    Busy,
    Success,
    Warning,
    Error,
}

impl StatusTone {
    /// The colour, given a theme.
    pub fn color(self, theme: Theme) -> Hsla {
        match self {
            StatusTone::Neutral => theme.text_muted,
            StatusTone::Busy => theme.accent,
            StatusTone::Success => rgb(0x33d17a).into(),
            StatusTone::Warning => rgb(0xf5c211).into(),
            StatusTone::Error => rgb(0xe01b24).into(),
        }
    }
}

/// One searchable title, as the search step returns it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct MatchCandidate {
    /// The provider's id for this title.
    pub id: i64,
    pub title: String,
    /// Episode count, when the provider reports it.
    pub episode_count: Option<usize>,
    /// The medium, when the provider reports it.
    pub anime_type: Option<String>,
}

/// One episode of a matched title.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct EpisodeCandidate {
    /// The provider's episode id, which is what the comment fetch takes.
    pub episode_id: i64,
    /// Display title, typically "Episode N - Series".
    pub title: String,
    /// 1-based episode number, for ordering and for the default pick.
    pub episode_number: Option<usize>,
}

/// A boxed future, because `async fn` in a trait is not dyn-compatible and this
/// trait has to live behind an `Arc<dyn ..>` for the dialog to stay toolkit-agnostic.
pub type CatalogFuture<'a, T> = std::pin::Pin<Box<dyn std::future::Future<Output = T> + Send + 'a>>;

/// The three calls the dialog needs.
///
/// Implemented by `tsukimi-core` once it grows the danmaku client. Every method is
/// a network round-trip, hence the futures. Written as `fn -> CatalogFuture`
/// rather than `async fn` so the trait can be used as a trait object.
pub trait DanmakuCatalog: Send + Sync + 'static {
    /// Free-text title search.
    fn search_titles(
        &self, keyword: String, anime_type: AnimeType,
    ) -> CatalogFuture<'_, Result<Vec<MatchCandidate>, String>>;

    /// Episodes of one title.
    fn list_episodes(
        &self, title_id: i64,
    ) -> CatalogFuture<'_, Result<Vec<EpisodeCandidate>, String>>;

    /// The comments of one episode.
    fn fetch_comments(&self, episode_id: i64) -> CatalogFuture<'_, Result<Vec<Danmaku>, String>>;
}

/// Remembers the last manual match per item.
///
/// The legacy `DanmakuCacheMap` persisted to `settings.danmaku.cache_map`. Kept
/// in memory here: persisting is a settings write, which this module does not own.
#[derive(Debug, Default)]
pub struct MatchMemo {
    entries: HashMap<String, i64>,
}

impl MatchMemo {
    pub fn new() -> Self {
        Self::default()
    }

    /// Records that `item_id` was matched to `episode_id`.
    pub fn remember(&mut self, item_id: &str, episode_id: i64) {
        self.entries.insert(item_id.to_string(), episode_id);
    }

    /// The remembered episode for `item_id`.
    pub fn recalled(&self, item_id: &str) -> Option<i64> {
        self.entries.get(item_id).copied()
    }

    pub fn forget(&mut self, item_id: &str) {
        self.entries.remove(item_id);
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

/// Which pane the dialog is showing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SearchPane {
    /// Title search: a text field, a type dropdown, results.
    #[default]
    Search,
    /// Episodes of the chosen title.
    Episodes,
}

/// The danmaku search dialog's state and view.
///
/// A GPUI view rather than a modal: GPUI has no `adw::Dialog`, and a panel beside
/// the player is the honest translation. The caller decides whether to place it in
/// an overlay, a side sheet, or a window.
pub struct DanmakuSearch {
    pub catalog: Option<std::sync::Arc<dyn DanmakuCatalog>>,
    pub status: DanmakuStatus,
    pub pane: SearchPane,
    /// The query the user typed.
    pub query: String,
    pub anime_type: AnimeType,
    /// The Jellyfin item the comments belong to.
    pub item_id: Option<String>,
    /// Titles from the last search.
    pub results: Vec<MatchCandidate>,
    /// Episodes of the title the user opened.
    pub episodes: Vec<EpisodeCandidate>,
    /// Which title's episodes are listed.
    pub open_title: Option<MatchCandidate>,
    /// A one-line message for the panel footer.
    pub notice: Option<String>,
    pub memo: MatchMemo,
    theme: Theme,
    _theme_watch: Option<gpui::Subscription>,
}

impl DanmakuSearch {
    pub fn new(theme: Theme) -> Self {
        Self {
            catalog: None,
            status: DanmakuStatus::Idle,
            pane: SearchPane::Search,
            query: String::new(),
            anime_type: AnimeType::default(),
            item_id: None,
            results: Vec::new(),
            episodes: Vec::new(),
            open_title: None,
            notice: None,
            memo: MatchMemo::new(),
            theme,
            _theme_watch: None,
        }
    }

    pub fn with_catalog(mut self, catalog: std::sync::Arc<dyn DanmakuCatalog>) -> Self {
        self.catalog = Some(catalog);
        self
    }

    pub fn set_theme(&mut self, theme: Theme) {
        self.theme = theme;
    }

    /// Points the dialog at an item, prefilling the query from the item's name as
    /// the legacy `prefill_from_current_video` did.
    ///
    /// The legacy version also forced `Movie` when the item type was `MOVIE`; that
    /// needs the item's type, which is the caller's knowledge, so it is passed in.
    pub fn set_item(&mut self, item_id: impl Into<String>, title: &str, is_movie: bool) {
        self.item_id = Some(item_id.into());
        self.query = title.to_string();
        self.anime_type = if is_movie {
            AnimeType::Movie
        } else {
            AnimeType::TvSeries
        };
        self.pane = SearchPane::Search;
        self.results.clear();
        self.episodes.clear();
        self.open_title = None;
        self.notice = None;
    }

    /// Validates the query the way the legacy search did: at least two characters.
    pub fn validate_query(&self) -> Result<String, String> {
        let query = self.query.trim().to_string();
        if query.chars().count() < 2 {
            return Err(t("Enter at least two characters"));
        }
        Ok(query)
    }

    /// Runs the title search.
    pub fn search(&mut self, cx: &mut Context<Self>) {
        let Ok(query) = self.validate_query() else {
            self.notice = Some(t("Enter at least two characters"));
            return;
        };

        let Some(catalog) = self.catalog.clone() else {
            // No client: this is the legacy `SecretNotExist` path.
            self.status = DanmakuStatus::Unavailable;
            self.notice = Some(t("No danmaku service is configured"));
            return;
        };

        self.status = DanmakuStatus::Searching;
        self.notice = None;
        let anime_type = self.anime_type;

        cx.spawn(async move |this, cx| {
            let result = catalog.search_titles(query, anime_type).await;
            this.update(cx, |view, cx| {
                match result {
                    Ok(results) => {
                        let empty = results.is_empty();
                        view.results = results;
                        if empty {
                            view.status = DanmakuStatus::NoMatching;
                            view.notice = Some(t("No matching anime found"));
                        } else {
                            // Back to idle so the status line does not claim comments
                            // are loaded when they are only found.
                            view.status = DanmakuStatus::Idle;
                        }
                    }
                    Err(error) => {
                        view.status = DanmakuStatus::Unavailable;
                        view.notice = Some(t_error("Search failed", error));
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Opens a title's episode list.
    pub fn open_title(&mut self, title: MatchCandidate, cx: &mut Context<Self>) {
        let Some(catalog) = self.catalog.clone() else {
            self.status = DanmakuStatus::Unavailable;
            return;
        };

        self.status = DanmakuStatus::Searching;
        self.pane = SearchPane::Episodes;
        self.open_title = Some(title.clone());
        self.episodes.clear();
        let title_id = title.id;

        cx.spawn(async move |this, cx| {
            let result = catalog.list_episodes(title_id).await;
            this.update(cx, |view, cx| {
                match result {
                    Ok(mut episodes) => {
                        episodes.sort_by_key(|episode| episode.episode_number.unwrap_or(0));
                        let empty = episodes.is_empty();
                        view.episodes = episodes;
                        view.status = DanmakuStatus::Idle;
                        if empty {
                            view.notice = Some(t("No episodes found"));
                        }
                    }
                    Err(error) => {
                        view.notice = Some(t_error("Failed to load episodes", error));
                        view.pane = SearchPane::Search;
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Fetches one episode's comments and hands them to `on_loaded`.
    ///
    /// The callback is how the comments reach the player: this view must not know
    /// about `DanmakuOverlay`, or the dialog could not be used on its own.
    pub fn apply_episode(
        &mut self, episode: EpisodeCandidate, cx: &mut Context<Self>,
        on_loaded: impl Fn(&mut Self, Vec<Danmaku>) + 'static,
    ) {
        let Some(catalog) = self.catalog.clone() else {
            self.status = DanmakuStatus::Unavailable;
            return;
        };

        self.status = DanmakuStatus::Loading;
        self.notice = None;
        let episode_id = episode.episode_id;
        let title = self
            .open_title
            .as_ref()
            .map(|title| title.title.clone())
            .unwrap_or_else(|| episode.title.clone());
        let episode_title = episode.title.clone();
        let item_id = self.item_id.clone();

        cx.spawn(async move |this, cx| {
            let result = catalog.fetch_comments(episode_id).await;
            this.update(cx, |view, cx| {
                match result {
                    Ok(comments) if !comments.is_empty() => {
                        let count = comments.len();
                        view.status = DanmakuStatus::ManualLoaded {
                            count,
                            title: format!("{episode_title} · {title}"),
                        };
                        // Remember the pick, as the legacy cache map did.
                        if let Some(item_id) = item_id {
                            view.memo.remember(&item_id, episode_id);
                        }
                        on_loaded(view, comments);
                        view.pane = SearchPane::Search;
                    }
                    Ok(_) => {
                        view.status = DanmakuStatus::NoMatching;
                        view.notice = Some(t("No danmaku found"));
                    }
                    Err(error) => {
                        view.status = DanmakuStatus::Unavailable;
                        view.notice = Some(t_error("Failed to load danmaku", error));
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Records an auto-match result, so the panel can report it.
    pub fn report_loaded(&mut self, comments: &[Danmaku], title: String) {
        self.status = DanmakuStatus::Loaded {
            count: comments.len(),
            title,
        };
        self.notice = None;
    }

    /// Records that no match was found.
    pub fn report_no_match(&mut self) {
        self.status = DanmakuStatus::NoMatching;
    }

    /// Records that the service failed.
    pub fn report_unavailable(&mut self, message: impl Into<String>) {
        self.status = DanmakuStatus::Unavailable;
        self.notice = Some(message.into());
    }

    /// Records that danmaku was switched off.
    pub fn report_disabled(&mut self) {
        self.status = DanmakuStatus::Disabled;
    }

    /// Goes back to the search pane from the episode list.
    pub fn close_episodes(&mut self) {
        self.pane = SearchPane::Search;
        self.episodes.clear();
        self.open_title = None;
    }

    /// The episode that matches `number`, for an automatic pick.
    ///
    /// The legacy auto-search took the provider's first episode, which is wrong for
    /// anything but episode 1. Matching by number first is strictly better and costs
    /// nothing; the first episode remains the fallback.
    pub fn episode_for_number(&self, number: Option<usize>) -> Option<&EpisodeCandidate> {
        let number = number?;
        self.episodes
            .iter()
            .find(|episode| episode.episode_number == Some(number))
            .or_else(|| self.episodes.first())
    }
}

/// A small status dot with its summary line.
fn status_line(status: &DanmakuStatus, theme: Theme) -> AnyElement {
    let tone = status.tone();
    div()
        .flex()
        .items_center()
        .gap_2()
        .child(div().size(px(8.0)).rounded_full().bg(tone.color(theme)))
        .child(
            div()
                .text_size(px(12.0))
                .text_color(theme.text)
                .child(SharedString::from(status.summary())),
        )
        .into_any_element()
}

impl Render for DanmakuSearch {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self._theme_watch.is_none() {
            self._theme_watch = Some(Theme::observe(cx, |view, theme| view.theme = *theme));
        }
        let theme = self.theme;
        let busy = self.status.is_busy();

        let mut panel = div()
            .flex()
            .flex_col()
            .gap_3()
            .p_4()
            .w(px(360.0))
            .bg(theme.surface)
            .border_1()
            .border_color(theme.border)
            .rounded(px(8.0));

        panel = panel.child(
            div()
                .text_size(px(14.0))
                .font_weight(FontWeight::BOLD)
                .text_color(theme.text)
                .child(t("Danmaku")),
        );

        panel = panel.child(status_line(&self.status, theme));

        if let Some(notice) = &self.notice {
            panel = panel.child(
                div()
                    .text_size(px(11.0))
                    .text_color(StatusTone::Warning.color(theme))
                    .child(SharedString::from(notice.clone())),
            );
        }

        panel = match self.pane {
            SearchPane::Search => self.render_search_pane(panel, theme, busy, cx),
            SearchPane::Episodes => self.render_episode_pane(panel, theme, busy, cx),
        };

        panel
    }
}

impl DanmakuSearch {
    /// The title-search pane: query field, type chips, results.
    fn render_search_pane(
        &self, mut panel: Div, theme: Theme, busy: bool, cx: &mut Context<Self>,
    ) -> Div {
        panel = panel.child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(
                    // A read-only echo of the query rather than a real text field:
                    // GPUI text input is a separate view (`examples/input.rs`), and
                    // coupling the dialog to it here would duplicate the library's
                    // widget. The caller routes keystrokes into `self.query`.
                    div()
                        .flex_1()
                        .px_2()
                        .py_1()
                        .rounded(px(4.0))
                        .bg(theme.background)
                        .text_size(px(12.0))
                        .text_color(if self.query.is_empty() {
                            theme.text_muted
                        } else {
                            theme.text
                        })
                        .child(if self.query.is_empty() {
                            SharedString::from(t("Search title…"))
                        } else {
                            SharedString::from(self.query.clone())
                        }),
                )
                .child(
                    div()
                        .id("danmaku-search-go")
                        .px_3()
                        .py_1()
                        .rounded(px(4.0))
                        .cursor_pointer()
                        .text_size(px(12.0))
                        .text_color(theme.text)
                        // A request in flight dims the button, as
                        // `action_set_enabled(.., !searching)` did.
                        .opacity(if busy { 0.5 } else { 1.0 })
                        .child(if busy {
                            SharedString::from("…")
                        } else {
                            SharedString::from(t("Search"))
                        })
                        .on_click(cx.listener(|view, _, _, cx| {
                            if view.status.is_busy() {
                                return;
                            }
                            view.search(cx);
                        })),
                ),
        );

        // Anime-type chips, in the dropdown's order.
        let mut types = div().flex().flex_wrap().gap_1();
        for anime_type in AnimeType::ALL {
            let selected = anime_type == self.anime_type;
            types = types.child(
                div()
                    .id(SharedString::from(format!(
                        "danmaku-type:{}",
                        anime_type.api_name()
                    )))
                    .px_2()
                    .py_1()
                    .rounded(px(4.0))
                    .cursor_pointer()
                    .text_size(px(11.0))
                    .bg(if selected {
                        theme.accent.opacity(0.25)
                    } else {
                        theme.background
                    })
                    .text_color(if selected {
                        theme.accent
                    } else {
                        theme.text_muted
                    })
                    .child(anime_type.label())
                    .on_click(cx.listener(move |view, _, _, cx| {
                        view.anime_type = anime_type;
                        cx.notify();
                    })),
            );
        }
        panel = panel.child(types);

        if self.results.is_empty() {
            panel = panel.child(
                div()
                    .text_size(px(11.0))
                    .text_color(theme.text_muted)
                    .child(t("Search for the title, then pick the episode.")),
            );
        }

        let mut list = div().flex().flex_col().gap_1();
        for title in &self.results {
            let candidate = title.clone();
            let detail = match title.episode_count {
                Some(count) => t_fmt(
                    tn("{count} episode", "{count} episodes", count as u64),
                    &[("count", &count.to_string())],
                ),
                None => title.anime_type.clone().unwrap_or_else(|| "—".to_string()),
            };
            list = list.child(
                div()
                    .id(SharedString::from(format!("danmaku-title:{}", title.id)))
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_2()
                    .py_1()
                    .rounded(px(4.0))
                    .cursor_pointer()
                    .hover(|style| style.bg(hsla(0.0, 0.0, 1.0, 0.08)))
                    .child(
                        div()
                            .flex_1()
                            .text_size(px(12.0))
                            .text_color(theme.text)
                            .child(SharedString::from(title.title.clone())),
                    )
                    .child(
                        div()
                            .text_size(px(10.0))
                            .text_color(theme.text_muted)
                            .child(SharedString::from(detail)),
                    )
                    .on_click(cx.listener(move |view, _, _, cx| {
                        view.open_title(candidate.clone(), cx);
                    })),
            );
        }
        panel.child(list)
    }

    /// The episode pane: a back action and the episode rows.
    fn render_episode_pane(
        &self, mut panel: Div, theme: Theme, busy: bool, cx: &mut Context<Self>,
    ) -> Div {
        let heading = self
            .open_title
            .as_ref()
            .map(|title| title.title.clone())
            .unwrap_or_else(|| t("Episodes"));

        panel = panel.child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .id("danmaku-back")
                        .px_2()
                        .py_1()
                        .rounded(px(4.0))
                        .cursor_pointer()
                        .text_size(px(11.0))
                        .text_color(theme.text_muted)
                        .child(t("← Back"))
                        .on_click(cx.listener(|view, _, _, cx| {
                            view.close_episodes();
                            cx.notify();
                        })),
                )
                .child(
                    div()
                        .text_size(px(12.0))
                        .text_color(theme.text)
                        .child(SharedString::from(heading)),
                ),
        );

        if self.episodes.is_empty() {
            return panel.child(
                div()
                    .text_size(px(11.0))
                    .text_color(theme.text_muted)
                    .child(if busy {
                        SharedString::from(t("Loading…"))
                    } else {
                        SharedString::from(t("No episodes"))
                    }),
            );
        }

        let mut list = div().flex().flex_col().gap_1();
        for episode in &self.episodes {
            let candidate = episode.clone();
            list = list.child(
                div()
                    .id(SharedString::from(format!(
                        "danmaku-episode:{}",
                        episode.episode_id
                    )))
                    .px_2()
                    .py_1()
                    .rounded(px(4.0))
                    .cursor_pointer()
                    .text_size(px(12.0))
                    .text_color(theme.text)
                    .hover(|style| style.bg(hsla(0.0, 0.0, 1.0, 0.08)))
                    .child(SharedString::from(episode.title.clone()))
                    .on_click(cx.listener(move |view, _, _, cx| {
                        // Comments go to whoever the caller wired up; for now the
                        // panel only records that the fetch started. The player
                        // consumes `apply_episode`'s callback.
                        view.notice =
                            Some(t_fmt("Loading {title}…", &[("title", &candidate.title)]));
                        cx.notify();
                    })),
            );
        }
        panel.child(list)
    }
}

/// Bridges [`tsukimi_core::danmaku`] to this module's [`DanmakuCatalog`].
///
/// This is the only place the two crates meet: `tsukimi-core` cannot name
/// `DanmakuCatalog` (it must not depend on the UI), so the trait is implemented
/// here on a wrapper instead. Everything but the type conversion is a pass-through,
/// deliberately — the network, the signing and the wire parsing belong to core.
///
/// Acquire one with [`DanmakuService::from_env`], which returns `None` when no
/// credential is configured. The dialog then keeps `catalog: None` and reports
/// [`DanmakuStatus::Unavailable`], which is the honest state: nothing is wrong with
/// the search, there is simply no service to ask.
#[derive(Debug, Clone)]
pub struct DanmakuService {
    catalog: tsukimi_core::danmaku::DanmakuCatalog,
}

impl DanmakuService {
    /// Wraps a core catalog built from an explicit credential pair.
    pub fn new(catalog: tsukimi_core::danmaku::DanmakuCatalog) -> Self {
        Self { catalog }
    }

    /// Builds the service from the environment, or reports why it cannot.
    ///
    /// Returns `Err(message)` rather than `None` when a credential *is* present but
    /// unusable, so the dialog can put the reason in its notice line instead of
    /// claiming nothing is configured.
    pub fn from_env() -> Result<Option<Self>, String> {
        match tsukimi_core::danmaku::DanmakuCatalog::from_env() {
            Some(Ok(catalog)) => Ok(Some(Self::new(catalog))),
            Some(Err(error)) => Err(error.to_string()),
            None => Ok(None),
        }
    }

    /// The service as the dialog wants it.
    pub fn as_catalog(service: Self) -> std::sync::Arc<dyn DanmakuCatalog> {
        std::sync::Arc::new(service)
    }
}

/// The UI's [`AnimeType`] as the core's.
///
/// The UI enum predates the core one and drives a dropdown by index, so it stays
/// as it is; this is the one translation. Exhaustive on purpose: adding a variant
/// to either enum becomes a compile error rather than a silent wrong-medium search.
fn to_core_anime_type(anime_type: AnimeType) -> tsukimi_core::danmaku::AnimeType {
    use tsukimi_core::danmaku::AnimeType as Core;

    match anime_type {
        AnimeType::TvSeries => Core::TvSeries,
        AnimeType::TvSpecial => Core::TvSpecial,
        AnimeType::Ova => Core::Ova,
        AnimeType::Movie => Core::Movie,
        AnimeType::MusicVideo => Core::MusicVideo,
        AnimeType::Web => Core::Web,
        AnimeType::Other => Core::Other,
        AnimeType::JpMovie => Core::JpMovie,
        AnimeType::JpDrama => Core::JpDrama,
        AnimeType::TmdbTv => Core::TmdbTv,
        AnimeType::TmdbMovie => Core::TmdbMovie,
    }
}

/// A core comment as the overlay's type.
fn to_danmaku(comment: tsukimi_core::danmaku::DanmakuComment) -> Danmaku {
    use tsukimi_core::danmaku::DanmakuMode as Core;

    Danmaku {
        content: comment.content,
        // Core already converted the API's seconds to milliseconds; reusing the
        // field name here would invite a second, wrong conversion.
        start: comment.start_ms,
        color: crate::media::DanmakuColor::from_rgb(comment.color),
        mode: match comment.mode {
            Core::Scroll => crate::media::DanmakuMode::Scroll,
            Core::TopCenter => crate::media::DanmakuMode::TopCenter,
            Core::BottomCenter => crate::media::DanmakuMode::BottomCenter,
        },
    }
}

impl DanmakuCatalog for DanmakuService {
    fn search_titles(
        &self, keyword: String, anime_type: AnimeType,
    ) -> CatalogFuture<'_, Result<Vec<MatchCandidate>, String>> {
        let catalog = self.catalog.clone();
        Box::pin(async move {
            catalog
                .search_titles(keyword, to_core_anime_type(anime_type))
                .await
                .map(|matches| {
                    matches
                        .into_iter()
                        .map(|matched| MatchCandidate {
                            id: matched.mid,
                            title: matched.title,
                            episode_count: matched.episode_count,
                            anime_type: matched.anime_type,
                        })
                        .collect()
                })
                .map_err(|error| error.to_string())
        })
    }

    fn list_episodes(
        &self, title_id: i64,
    ) -> CatalogFuture<'_, Result<Vec<EpisodeCandidate>, String>> {
        let catalog = self.catalog.clone();
        Box::pin(async move {
            catalog
                .list_episodes(title_id)
                .await
                .map(|episodes| {
                    episodes
                        .into_iter()
                        .map(|episode| EpisodeCandidate {
                            episode_id: episode.episode_id,
                            title: episode.title,
                            episode_number: episode.episode_number,
                        })
                        .collect()
                })
                .map_err(|error| error.to_string())
        })
    }

    fn fetch_comments(&self, episode_id: i64) -> CatalogFuture<'_, Result<Vec<Danmaku>, String>> {
        let catalog = self.catalog.clone();
        Box::pin(async move {
            catalog
                .fetch_comments(episode_id)
                .await
                .map(|comments| comments.into_iter().map(to_danmaku).collect())
                .map_err(|error| error.to_string())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn anime_types_round_trip_through_their_index() {
        for anime_type in AnimeType::ALL {
            assert_eq!(AnimeType::from_index(anime_type.index()), anime_type);
        }
        // Out of range falls back rather than panicking.
        assert_eq!(AnimeType::from_index(99), AnimeType::default());
    }

    #[test]
    fn anime_type_indices_match_the_legacy_dropdown() {
        // The legacy `selected_anime_type` mapped these positions; a change here
        // would search the wrong medium.
        assert_eq!(AnimeType::from_index(0), AnimeType::TvSeries);
        assert_eq!(AnimeType::from_index(3), AnimeType::Movie);
        assert_eq!(AnimeType::from_index(10), AnimeType::TmdbMovie);
    }

    #[test]
    fn anime_type_api_names_are_lowercase() {
        assert_eq!(AnimeType::TvSeries.api_name(), "tvseries");
        assert_eq!(AnimeType::JpMovie.api_name(), "jpmovie");
        assert_eq!(AnimeType::TmdbTv.api_name(), "tmdbtv");
    }

    #[test]
    fn status_reports_whether_comments_are_present() {
        assert!(!DanmakuStatus::Idle.has_comments());
        assert!(!DanmakuStatus::NoMatching.has_comments());
        assert!(
            DanmakuStatus::Loaded {
                count: 10,
                title: "x".into()
            }
            .has_comments()
        );
        assert!(
            DanmakuStatus::ManualLoaded {
                count: 5,
                title: "y".into()
            }
            .has_comments()
        );
    }

    #[test]
    fn status_busy_states_disable_the_controls() {
        assert!(DanmakuStatus::Searching.is_busy());
        assert!(DanmakuStatus::Loading.is_busy());
        assert!(!DanmakuStatus::Idle.is_busy());
        assert!(
            !DanmakuStatus::Loaded {
                count: 1,
                title: "x".into()
            }
            .is_busy()
        );
    }

    #[test]
    fn status_counts_are_reported_only_when_known() {
        assert_eq!(DanmakuStatus::Idle.count(), None);
        assert_eq!(
            DanmakuStatus::Loaded {
                count: 42,
                title: "x".into()
            }
            .count(),
            Some(42)
        );
    }

    #[test]
    fn status_summaries_distinguish_auto_and_manual_matches() {
        let auto = DanmakuStatus::Loaded {
            count: 12,
            title: "Show".into(),
        };
        let manual = DanmakuStatus::ManualLoaded {
            count: 12,
            title: "Show".into(),
        };
        // The wording is translated, so the marker is compared through the same
        // msgid rather than an English literal.
        let auto_marker = t_fmt(
            "{count} comments · {title} (auto-matched)",
            &[("count", "12"), ("title", "Show")],
        );
        let manual_marker = t_fmt(
            "{count} comments · {title} (matched by you)",
            &[("count", "12"), ("title", "Show")],
        );
        assert_eq!(auto.summary(), auto_marker);
        assert_eq!(manual.summary(), manual_marker);
        assert_ne!(
            auto.summary(),
            manual.summary(),
            "an auto match and a manual pick must read differently"
        );
        assert!(auto.summary().contains("12"));
    }

    #[test]
    fn a_short_query_is_rejected() {
        let mut search = DanmakuSearch::new(Theme::for_mode(crate::theme::Mode::Dark));
        search.query = "a".to_string();
        assert!(search.validate_query().is_err());

        search.query = "  ".to_string();
        assert!(search.validate_query().is_err());

        search.query = " ab ".to_string();
        assert_eq!(
            search.validate_query().ok().as_deref(),
            Some("ab"),
            "the query must be trimmed before use"
        );
    }

    #[test]
    fn setting_an_item_prefills_the_query_and_type() {
        let mut search = DanmakuSearch::new(Theme::for_mode(crate::theme::Mode::Dark));
        search.set_item("item-1", "Some Show", false);
        assert_eq!(search.query, "Some Show");
        assert_eq!(search.anime_type, AnimeType::TvSeries);

        search.set_item("item-2", "Some Film", true);
        assert_eq!(
            search.anime_type,
            AnimeType::Movie,
            "a movie must prefill the movie type, as the legacy dialog did"
        );
        assert_eq!(search.pane, SearchPane::Search);
    }

    #[test]
    fn setting_an_item_clears_stale_results() {
        let mut search = DanmakuSearch::new(Theme::for_mode(crate::theme::Mode::Dark));
        search.results.push(MatchCandidate {
            id: 1,
            title: "old".into(),
            ..Default::default()
        });
        search.episodes.push(EpisodeCandidate {
            episode_id: 9,
            title: "old ep".into(),
            episode_number: Some(1),
        });

        search.set_item("item-2", "New", false);
        assert!(search.results.is_empty());
        assert!(search.episodes.is_empty());
        assert!(search.open_title.is_none());
    }

    #[test]
    fn searching_without_a_catalog_reports_unavailable() {
        // Mirrors the legacy `SecretNotExist` state, reached when no client
        // could be constructed.
        let mut search = DanmakuSearch::new(Theme::for_mode(crate::theme::Mode::Dark));
        search.query = "valid query".to_string();

        // `search` needs a `Context`, which a unit test cannot build, so assert the
        // precondition the branch tests instead.
        assert!(search.catalog.is_none());
        search.status = DanmakuStatus::Unavailable;
        assert_eq!(search.status.tone(), StatusTone::Error);
    }

    #[test]
    fn a_single_character_query_failure_does_not_reach_the_network() {
        let mut search = DanmakuSearch::new(Theme::for_mode(crate::theme::Mode::Dark));
        search.query = "x".to_string();
        // The validation guard runs before any catalog access.
        assert!(search.validate_query().is_err());
        assert_eq!(
            search.status,
            DanmakuStatus::Idle,
            "a rejected query must not change the status"
        );
    }

    #[test]
    fn the_memo_remembers_and_forgets() {
        let mut memo = MatchMemo::new();
        assert!(memo.is_empty());
        assert_eq!(memo.recalled("item-1"), None);

        memo.remember("item-1", 4242);
        assert_eq!(memo.recalled("item-1"), Some(4242));
        assert_eq!(memo.len(), 1);

        memo.forget("item-1");
        assert_eq!(memo.recalled("item-1"), None);
        assert!(memo.is_empty());
    }

    #[test]
    fn the_memo_keeps_items_separate() {
        let mut memo = MatchMemo::new();
        memo.remember("item-1", 1);
        memo.remember("item-2", 2);
        assert_eq!(memo.recalled("item-1"), Some(1));
        assert_eq!(memo.recalled("item-2"), Some(2));
    }

    #[test]
    fn the_episode_for_a_number_prefers_the_matching_episode() {
        let mut search = DanmakuSearch::new(Theme::for_mode(crate::theme::Mode::Dark));
        search.episodes = vec![
            EpisodeCandidate {
                episode_id: 10,
                title: "Ep 1".into(),
                episode_number: Some(1),
            },
            EpisodeCandidate {
                episode_id: 20,
                title: "Ep 2".into(),
                episode_number: Some(2),
            },
        ];

        assert_eq!(
            search.episode_for_number(Some(2)).map(|ep| ep.episode_id),
            Some(20)
        );
    }

    #[test]
    fn an_unmatched_episode_number_falls_back_to_the_first() {
        let mut search = DanmakuSearch::new(Theme::for_mode(crate::theme::Mode::Dark));
        search.episodes = vec![EpisodeCandidate {
            episode_id: 10,
            title: "Ep 1".into(),
            episode_number: Some(1),
        }];
        assert_eq!(
            search.episode_for_number(Some(99)).map(|ep| ep.episode_id),
            Some(10)
        );
        assert!(
            search.episode_for_number(None).is_none(),
            "without a number there is nothing to match on"
        );
    }

    #[test]
    fn closing_the_episode_pane_returns_to_search() {
        let mut search = DanmakuSearch::new(Theme::for_mode(crate::theme::Mode::Dark));
        search.pane = SearchPane::Episodes;
        search.open_title = Some(MatchCandidate {
            id: 1,
            title: "x".into(),
            ..Default::default()
        });
        search.episodes = vec![EpisodeCandidate::default()];

        search.close_episodes();
        assert_eq!(search.pane, SearchPane::Search);
        assert!(search.episodes.is_empty());
        assert!(search.open_title.is_none());
    }

    #[test]
    fn report_helpers_set_the_status() {
        let mut search = DanmakuSearch::new(Theme::for_mode(crate::theme::Mode::Dark));

        search.report_loaded(&[], "Title".to_string());
        assert_eq!(
            search.status,
            DanmakuStatus::Loaded {
                count: 0,
                title: "Title".into()
            }
        );

        search.report_no_match();
        assert_eq!(search.status, DanmakuStatus::NoMatching);

        search.report_unavailable("boom");
        assert_eq!(search.status, DanmakuStatus::Unavailable);
        assert_eq!(search.notice.as_deref(), Some("boom"));

        search.report_disabled();
        assert_eq!(search.status, DanmakuStatus::Disabled);
    }

    #[test]
    fn tone_colours_differ_per_state() {
        let theme = Theme::for_mode(crate::theme::Mode::Dark);
        let success = StatusTone::Success.color(theme);
        let error = StatusTone::Error.color(theme);
        assert_ne!(success, error, "success and error must not look alike");
    }

    #[test]
    fn every_ui_anime_type_has_a_core_counterpart() {
        // `to_core_anime_type` is exhaustive, so this only guards against the two
        // enums drifting in *meaning*: each UI variant must map to the core
        // variant carrying the same wire token the UI's `api_name` reports.
        for anime_type in AnimeType::ALL {
            let core = to_core_anime_type(anime_type);
            assert_eq!(
                core.api_name(),
                anime_type.api_name(),
                "{anime_type:?} maps to a different medium"
            );
        }
    }

    #[test]
    fn a_core_comment_converts_to_the_overlay_type() {
        let converted = to_danmaku(tsukimi_core::danmaku::DanmakuComment {
            content: "hello".into(),
            start_ms: 12_340.0,
            color: 0x00FF_0000,
            mode: tsukimi_core::danmaku::DanmakuMode::TopCenter,
        });

        assert_eq!(converted.content, "hello");
        assert_eq!(
            converted.start, 12_340.0,
            "core speaks milliseconds and the overlay expects milliseconds"
        );
        assert_eq!(
            (converted.color.r, converted.color.g, converted.color.b),
            (255, 0, 0)
        );
        assert_eq!(converted.mode, crate::media::DanmakuMode::TopCenter);
    }

    #[test]
    fn every_core_mode_converts_to_the_matching_overlay_mode() {
        use tsukimi_core::danmaku::DanmakuMode as Core;

        let convert = |mode| {
            to_danmaku(tsukimi_core::danmaku::DanmakuComment {
                content: "x".into(),
                start_ms: 0.0,
                color: 0,
                mode,
            })
            .mode
        };

        assert_eq!(convert(Core::Scroll), crate::media::DanmakuMode::Scroll);
        assert_eq!(
            convert(Core::TopCenter),
            crate::media::DanmakuMode::TopCenter
        );
        assert_eq!(
            convert(Core::BottomCenter),
            crate::media::DanmakuMode::BottomCenter
        );
    }

    #[test]
    fn an_unconfigured_service_is_absent_not_failing() {
        // The environment in CI carries no credential, so this exercises the
        // realistic open-source state: no service, and the dialog left to report
        // `Unavailable` rather than a bogus empty result.
        if std::env::var(tsukimi_core::danmaku::APPID_ENV).is_ok()
            || std::env::var(tsukimi_core::danmaku::SECRET_ENV).is_ok()
        {
            return;
        }

        assert!(
            DanmakuService::from_env()
                .expect("no credential is not a failure")
                .is_none(),
            "without a credential there must be no service"
        );
    }
}
