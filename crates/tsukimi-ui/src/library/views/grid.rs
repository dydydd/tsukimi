//! A library's contents: a virtualised poster grid, or a row list for episodes
//! and tracks.
//!
//! Ported from `widgets/single_grid.rs` plus `lazy_diff_view`. That pair existed
//! to keep GTK from laying out thousands of widgets; [`virtual_rows`] builds only
//! the rows it paints, at the height the caller declares, so the whole viewport
//! machinery collapses into "how many columns fit".
//!
//! The grid is strictly one-dimensional, so it is flattened: item `i` lives in
//! row `i / columns`, column `i % columns`. The row height is thus fixed by the
//! card size, which is why every card in a grid is a portrait — a mixed-shape
//! grid cannot have a uniform row height.

pub(super) mod virtual_rows;

use gpui::{
    Context,
    FontWeight,
    IntoElement,
    Render,
    UniformListScrollHandle,
    Window,
    div,
    prelude::*,
    px,
};
use tsukimi_core::{
    client::query::{
        Filters,
        ItemQuery,
        SortOrder,
    },
    models::{
        List,
        MediaItem,
    },
};
use virtual_rows::virtual_rows;

use super::super::{
    data::{
        Load,
        Session,
    },
    nav::Nav,
    widgets::{
        self,
        CardShape,
    },
};
use crate::theme::{
    PAGE_GUTTER,
    RADIUS_DIALOG,
    SPACE_3,
    SPACE_4,
    SPACE_6,
    SPACE_8,
    Theme,
    poster_column_cap,
};
use tsukimi_platform::i18n::{
    t,
    t_fmt,
    tn,
};

/// Minimum card width; more columns are added as the window widens.
///
/// 180 px rather than the legacy 140: at 140 a 1080p window shows nine posters
/// per row, which is a contact sheet rather than a library.
pub(crate) const MIN_CARD_WIDTH: f32 = 180.0;
/// Gap between cards, horizontally and vertically.
pub(crate) const GAP: f32 = 20.0;
/// Height of a row in the list mode.
const ROW_HEIGHT: f32 = 64.0;
/// Page size for the infinite scroll. Larger than the legacy 100 because the
/// request is cheap next to a repaint.
const PAGE_SIZE: u32 = 120;
// GTK opens the entire Next Up list as a single request.
const NEXT_UP_LIMIT: u32 = 100;

/// Number of poster columns that fit `available_width`.
///
/// The minimum width decides how many can fit; the theme's cap stops a wide
/// window from turning into a contact sheet, and a narrow one from scaling
/// posters below their minimum.
pub(crate) fn grid_columns(available_width: f32) -> usize {
    if !available_width.is_finite() || available_width <= 0.0 {
        return 1;
    }
    (((available_width + GAP) / (MIN_CARD_WIDTH + GAP)).floor() as usize)
        .max(1)
        .min(poster_column_cap(available_width))
}

/// Width of each column after the gaps are removed.
pub(crate) fn grid_card_width(available_width: f32, columns: usize) -> f32 {
    if !available_width.is_finite() || available_width <= 0.0 || columns == 0 {
        return MIN_CARD_WIDTH;
    }
    ((available_width - GAP * (columns.saturating_sub(1)) as f32) / columns as f32).max(80.0)
}

/// The cell height the virtualised grid must reserve.
///
/// It is the card's own height plus the row gap; the caption's fixed height is
/// owned by `widgets`, so search and the library cannot drift apart.
pub(crate) fn grid_row_height(card_width: f32) -> f32 {
    if !card_width.is_finite() || card_width <= 0.0 {
        return widgets::portrait_card_height(MIN_CARD_WIDTH) + GAP;
    }
    widgets::portrait_card_height(card_width) + GAP
}

/// How the library is laid out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LayoutMode {
    Grid,
    List,
}

/// Which library list this is, which decides the item types to request and
/// whether the filter panel applies.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ListKind {
    /// Everything in a library, with filters and sorting.
    All,
    /// Resume, which the server orders itself and cannot be filtered.
    Resume,
    /// Next up, likewise server-ordered.
    NextUp { merged: bool },
    /// Favourites.
    Favourites,
}

impl ListKind {
    /// The item types to ask for, or `None` to let the server decide.
    ///
    /// The legacy `SingleGrid::handle_type` branched exactly this way: resume and
    /// next-up are already narrowed, and an "all" list inside a library must not
    /// include the library view itself.
    fn item_types(self) -> Option<&'static str> {
        match self {
            ListKind::Resume | ListKind::NextUp { .. } => None,
            ListKind::Favourites => Some("Movie,Series,Episode,BoxSet,MusicAlbum,Person,TvChannel"),
            ListKind::All => None,
        }
    }

    fn is_filterable(self) -> bool {
        matches!(self, ListKind::All | ListKind::Favourites)
    }
}

/// The library grid view.
pub struct LibraryView {
    nav: Nav,
    session: Session,
    parent_id: String,
    title: String,
    kind: ListKind,
    layout: LayoutMode,
    /// Sort key as the server spells it. The default matches the legacy
    /// `SortBy::PremiereDate`.
    sort_by: &'static str,
    sort_order: SortOrder,
    filters: Filters,
    /// True while the filter popover is open.
    filters_open: bool,
    /// When set, the favourites page is the paginated grid for one category.
    /// The shelf view deliberately has no synthetic "all favourites" request:
    /// GTK fetched each HortuScrolled independently.
    favourite_type: Option<&'static str>,
    items: Load<Vec<MediaItem>>,
    /// Total the server reported, which drives whether infinite scroll continues.
    total: u32,
    /// Set while another page is in flight, so the scroll handler cannot queue
    /// the same page twice.
    loading_more: bool,
    /// A failed page is not retried from every subsequent render (which would
    /// become an infinite request loop); an explicit reload clears it.
    load_more_failed: bool,
    scroll: UniformListScrollHandle,
    /// Distinct values available for the filter panel, fetched on first open.
    filter_options: Load<Vec<FilterGroup>>,
    _theme_watch: Option<gpui::Subscription>,
}

/// One group of filter values the server offers.
#[derive(Debug, Clone)]
pub struct FilterGroup {
    /// Stable key for element ids; never translated.
    pub key: &'static str,
    pub label: String,
    pub kind: tsukimi_core::client::FilterListKind,
    pub values: Vec<(String, String)>,
}

impl LibraryView {
    pub fn new(
        nav: Nav, parent_id: String, title: String, _collection: Option<String>, kind: ListKind,
    ) -> Self {
        let session = nav.session().clone();
        Self {
            nav,
            session,
            parent_id,
            title,
            kind,
            layout: LayoutMode::Grid,
            sort_by: "ProductionYear,PremiereDate,SortName",
            sort_order: SortOrder::Descending,
            filters: Filters::default(),
            filters_open: false,
            favourite_type: None,
            items: Load::Idle,
            total: 0,
            loading_more: false,
            load_more_failed: false,
            scroll: UniformListScrollHandle::new(),
            filter_options: Load::Idle,
            _theme_watch: None,
        }
    }

    /// Builds the query for a page.
    ///
    /// `Recursive` matters: without it a library returns its folders, and the
    /// grid shows one card for "Movies" instead of the films inside it.
    fn query(&self, start_index: u32) -> ItemQuery {
        let mut query = ItemQuery::default()
            .page(start_index, PAGE_SIZE)
            .sort(self.sort_by, self.sort_order)
            .recursive(true);

        match self.kind {
            ListKind::Resume | ListKind::NextUp { .. } => {}
            _ => {
                query = query.parent(self.parent_id.clone());
            }
        }
        if let Some(types) = self.favourite_type {
            query = query.item_types(types);
        } else if let Some(types) = self.kind.item_types() {
            query = query.item_types(types);
        }
        if self.kind.is_filterable() {
            query = query.filters(self.filters.clone());
        }
        query
    }

    fn load(&mut self, cx: &mut Context<Self>) {
        if !matches!(self.items, Load::Idle) {
            return;
        }
        let Some(client) = self.session.client() else {
            self.items = Load::Failed(t("Sign in to browse this library."));
            return;
        };
        self.items = Load::Loading;
        self.load_more_failed = false;
        let query = self.query(0);
        let kind = self.kind;
        let favourite_type = self.favourite_type;

        cx.spawn(async move |this, cx| {
            let result = super::super::data::request(async move {
                match kind {
                    ListKind::Resume => client.resume(PAGE_SIZE).await,
                    ListKind::NextUp { merged } => {
                        let cutoff = tsukimi_core::client::JellyfinClient::next_up_date_cutoff();
                        if merged {
                            client.next_up_merged(NEXT_UP_LIMIT, &cutoff).await
                        } else {
                            client.next_up(NEXT_UP_LIMIT, &cutoff).await
                        }
                    }
                    ListKind::Favourites => {
                        // Keep the seven shelf requests independent, as in the
                        // GTK page.  Besides avoiding a truncated mixed result,
                        // this means one unsupported type cannot hide the rest.
                        if let Some(item_type) = favourite_type {
                            client
                                .favourites(
                                    item_type,
                                    0,
                                    PAGE_SIZE,
                                    query.sort_by.as_deref().unwrap_or("SortName"),
                                    query.sort_order,
                                    &query.filters,
                                )
                                .await
                        } else {
                            let kinds = [
                                "Movie",
                                "Series",
                                "Episode",
                                "People",
                                "MusicAlbum",
                                "BoxSet",
                                "TvChannel",
                            ];
                            let lists = futures_util::future::join_all(kinds.iter().map(
                                |item_type| async {
                                    (
                                        *item_type,
                                        client
                                            .favourites(
                                                item_type,
                                                0,
                                                12,
                                                "SortName",
                                                SortOrder::Ascending,
                                                &query.filters,
                                            )
                                            .await,
                                    )
                                },
                            ))
                            .await;
                            let mut combined = Vec::new();
                            let mut total = 0;
                            for (item_type, result) in lists {
                                match result {
                                    Ok(list) => {
                                        total += list.total_record_count;
                                        combined.extend(list.items);
                                    }
                                    Err(error) => {
                                        tracing::warn!(%item_type, "favourites shelf failed: {error}");
                                    }
                                }
                            }
                            Ok(List {
                                items: combined,
                                total_record_count: total,
                            })
                        }
                    }
                    ListKind::All => client.items(&query).await,
                }
            })
            .await;

            this.update(cx, |view, cx| {
                view.items = match result {
                    Ok(list) => {
                        view.total = list.total_record_count.max(0) as u32;
                        Load::Ready(list.items)
                    }
                    Err(message) => Load::Failed(message),
                };
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Appends the next page.
    ///
    /// Called from the scroll handler when the list reaches its last page start.
    /// Resume and next-up are not paged: the server returns the whole shelf and
    /// `total_record_count` is not meaningful there, which is why the legacy
    /// build disabled scroll loading for them too.
    fn load_more(&mut self, cx: &mut Context<Self>) {
        if self.loading_more
            || self.load_more_failed
            || matches!(self.kind, ListKind::Resume | ListKind::NextUp { .. })
            || !matches!(self.items, Load::Ready(_))
        {
            return;
        }
        let Some(client) = self.session.client() else {
            return;
        };
        let loaded = self.items.ready().map(|items| items.len()).unwrap_or(0);
        if loaded as u32 >= self.total {
            return;
        }

        self.loading_more = true;
        let query = self.query(loaded as u32);
        let kind = self.kind;

        cx.spawn(async move |this, cx| {
            let result = super::super::data::request(async move {
                match kind {
                    ListKind::Favourites => {
                        client
                            .favourites(
                                query
                                    .include_item_types
                                    .as_deref()
                                    .unwrap_or("Movie,Series"),
                                loaded as u32,
                                PAGE_SIZE,
                                query.sort_by.as_deref().unwrap_or("SortName"),
                                query.sort_order,
                                &query.filters,
                            )
                            .await
                    }
                    _ => client.items(&query).await,
                }
            })
            .await;

            this.update(cx, |view, cx| {
                view.loading_more = false;
                match result {
                    Ok(list) => {
                        view.total = list.total_record_count.max(0) as u32;
                        if let Load::Ready(items) = &mut view.items {
                            items.extend(list.items);
                        }
                    }
                    Err(message) => {
                        tracing::warn!("loading the next page failed: {message}");
                        view.load_more_failed = true;
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Fetches the filter panel's value lists, once.
    fn load_filter_options(&mut self, cx: &mut Context<Self>) {
        if !matches!(self.filter_options, Load::Idle) {
            return;
        }
        let Some(client) = self.session.client() else {
            return;
        };
        self.filter_options = Load::Loading;

        cx.spawn(async move |this, cx| {
            let result = super::super::data::request(async move {
                let requested = [
                    (
                        "genre",
                        t("Genre"),
                        tsukimi_core::client::FilterListKind::Genres,
                    ),
                    (
                        "year",
                        t("Year"),
                        tsukimi_core::client::FilterListKind::Years,
                    ),
                    (
                        "rating",
                        t("Rating"),
                        tsukimi_core::client::FilterListKind::OfficialRatings,
                    ),
                    (
                        "studio",
                        t("Studio"),
                        tsukimi_core::client::FilterListKind::Studios,
                    ),
                    ("tag", t("Tag"), tsukimi_core::client::FilterListKind::Tags),
                ];
                let results = futures_util::future::join_all(requested.into_iter().map(
                    |(key, label, kind)| {
                        let client = client.clone();
                        async move { (key, label, kind, client.filters(kind).await) }
                    },
                ))
                .await;
                let mut groups = Vec::new();
                for (key, label, kind, result) in results {
                    match result {
                        Ok(list) => groups.push(FilterGroup {
                            key,
                            label,
                            kind,
                            values: list
                                .items
                                .into_iter()
                                .map(|item| (item.name, item.id.unwrap_or_default()))
                                .collect(),
                        }),
                        Err(error) => {
                            tracing::warn!(group = key, "filter values failed: {error}");
                        }
                    }
                }
                Ok(groups)
            })
            .await;

            this.update(cx, |view, cx| {
                view.filter_options = match result {
                    Ok(groups) => Load::Ready(groups),
                    Err(message) => Load::Failed(message),
                };
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn render_grid(
        &self, items: &[MediaItem], available_width: f32, theme: Theme, cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let nav = self.nav.clone();
        let columns = grid_columns(available_width);
        let card_width = grid_card_width(available_width, columns);
        // Portrait cards are 3:2 tall plus two text lines; the row height has to
        // include the label or rows would overlap their neighbours.
        let is_next_up = matches!(self.kind, ListKind::NextUp { .. });
        let row_height = if is_next_up {
            widgets::card_height(CardShape::Backdrop, card_width) + GAP
        } else {
            grid_row_height(card_width)
        };
        let row_count = items.len().div_ceil(columns);

        let total = self.total;
        let loaded = items.len();
        let paged = !matches!(self.kind, ListKind::Resume | ListKind::NextUp { .. });

        // The element renders a range of *rows* at the height declared here; the
        // closure reads the items straight from the view instead of cloning the
        // whole list on every frame, and is only called for rows that are about
        // to be painted.
        virtual_rows(
            "library-grid",
            row_count,
            px(row_height),
            cx.processor(move |view, range: std::ops::Range<usize>, _window, _cx| {
                // Fetch the next page once the viewport reaches the final row.
                if paged && range.end >= row_count && (loaded as u32) < total {
                    view.load_more(_cx);
                }
                let items = view.items.ready().map(Vec::as_slice).unwrap_or(&[]);

                let mut rows = Vec::with_capacity(range.len());
                for row in range {
                    let mut cells = Vec::with_capacity(columns);
                    for column in 0..columns {
                        let index = row * columns + column;
                        match items.get(index) {
                            Some(item) => cells.push(
                                widgets::card(
                                    item,
                                    if is_next_up {
                                        CardShape::Backdrop
                                    } else {
                                        CardShape::Portrait
                                    },
                                    px(card_width),
                                    theme,
                                    &nav,
                                )
                                .into_any_element(),
                            ),
                            // An incomplete final row keeps the flex layout from
                            // stretching its last card.
                            None => {
                                cells.push(div().w(px(card_width)).flex_none().into_any_element())
                            }
                        }
                    }
                    rows.push(
                        div()
                            .flex()
                            .flex_row()
                            .gap(px(GAP))
                            .h(px(row_height))
                            .items_start()
                            .children(cells),
                    );
                }
                rows
            }),
        )
        .track_scroll(&self.scroll)
        .w_full()
        .h_full()
        .into_any_element()
    }

    fn render_list(
        &self, items: &[MediaItem], theme: Theme, cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let nav = self.nav.clone();
        let loaded = items.len();
        let rows = items.len();

        virtual_rows(
            "library-list",
            rows,
            px(ROW_HEIGHT),
            cx.processor(move |view, range: std::ops::Range<usize>, _window, _cx| {
                if range.end >= rows && (loaded as u32) < view.total {
                    view.load_more(_cx);
                }
                let items = view.items.ready().map(Vec::as_slice).unwrap_or(&[]);
                range
                    .filter_map(|index| items.get(index))
                    .map(|item| {
                        widgets::list_row(item, theme, &nav, px(ROW_HEIGHT), true)
                            .into_any_element()
                    })
                    .collect::<Vec<_>>()
            }),
        )
        .track_scroll(&self.scroll)
        .w_full()
        .h_full()
        .into_any_element()
    }

    pub fn favourite_category(nav: Nav, kind: &'static str, title: String) -> Self {
        let mut view = Self::new(nav, String::new(), title, None, ListKind::Favourites);
        view.favourite_type = Some(kind);
        view
    }

    fn render_favourites(
        &self, items: &[MediaItem], theme: Theme, cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        // Square covers: album art, a person, a channel. The caption below each
        // one is what makes a row of artwork readable without hovering.
        let card_width = 176.0;
        let groups: [(&str, &str); 7] = [
            ("Movie", "Favourite Movie"),
            ("Series", "Favourite Series"),
            ("Episode", "Favourite Episode"),
            ("People", "Favourite People"),
            ("MusicAlbum", "Favourite Album"),
            ("BoxSet", "Favourite Box Set"),
            ("TvChannel", "Favourite TV"),
        ];
        div()
            .id("liked-rows")
            .size_full()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(SPACE_8))
            .children(groups.into_iter().filter_map(|(kind, label)| {
                let group: Vec<&MediaItem> = items
                    .iter()
                    .filter(|item| {
                        item.item_type == kind || (kind == "People" && item.item_type == "Person")
                    })
                    .collect();
                if group.is_empty() {
                    return None;
                }
                let nav = self.nav.clone();

                Some(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(SPACE_3))
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .justify_between()
                                .items_center()
                                .gap_4()
                                .child(widgets::section_header(t(label), theme))
                                .child(widgets::rail_more_button(
                                    format!("more-{kind}"),
                                    theme,
                                    cx.listener(move |view, _, _, cx| {
                                        view.nav.go(
                                            super::super::router::Route::FavoriteCategory {
                                                kind,
                                                title: t(label),
                                            },
                                            cx,
                                        );
                                    }),
                                )),
                        )
                        .child(
                            div()
                                .id(gpui::SharedString::from(format!("liked-{kind}")))
                                .w_full()
                                .overflow_x_scroll()
                                .flex()
                                .flex_row()
                                .gap(px(GAP))
                                // One card component for every rail in the app:
                                // the same hover, the same progress line and the
                                // same click target as a poster in a grid.
                                .children(group.into_iter().map(|item| {
                                    widgets::card(
                                        item,
                                        CardShape::Square,
                                        px(card_width),
                                        theme,
                                        &nav,
                                    )
                                    .into_any_element()
                                })),
                        ),
                )
            }))
            .into_any_element()
    }

    fn toolbar(&self, theme: Theme, cx: &mut Context<Self>) -> impl IntoElement {
        let count = match &self.items {
            Load::Ready(items) => {
                let total = if self.total > 0 {
                    self.total
                } else {
                    items.len() as u32
                };
                // `tn` picks the plural form; the placeholder is substituted
                // afterwards, so a translator may move it within the sentence.
                t_fmt(
                    tn("{count} item", "{count} items", u64::from(total)),
                    &[("count", &total.to_string())],
                )
            }
            _ => t("Loading…"),
        };

        div()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap_4()
            .flex_wrap()
            .w_full()
            .pb(px(SPACE_4))
            .child(
                // The page's one title, with the count beside it rather than on
                // a row of its own: "Movies · 214" reads as one thing.
                div()
                    .flex()
                    .flex_row()
                    .items_baseline()
                    .gap_3()
                    .flex_1()
                    .min_w(px(0.0))
                    .child(
                        div()
                            .text_size(px(24.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.text)
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .child(self.title.clone()),
                    )
                    .child(div().text_sm().text_color(theme.text_muted).child(count)),
            )
            // Both controls sit in one right-aligned group. As direct children
            // of a `justify_between` row they were spread across the window, one
            // in the middle and one at the edge.
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .flex_shrink_0()
                    .when(self.kind.is_filterable(), |this| {
                        this.child(widgets::ghost_button(
                            "library-filter",
                            if self.filters.is_empty() {
                                t("Filter")
                            } else {
                                t("Filter ·on")
                            },
                            theme,
                            cx.listener(|view, _, _, cx| {
                                view.filters_open = !view.filters_open;
                                if view.filters_open {
                                    view.load_filter_options(cx);
                                }
                                cx.notify();
                            }),
                        ))
                    })
                    .child(widgets::ghost_button(
                        "library-layout",
                        match self.layout {
                            LayoutMode::Grid => t("List"),
                            LayoutMode::List => t("Grid"),
                        },
                        theme,
                        cx.listener(|view, _, _, cx| {
                            view.layout = match view.layout {
                                LayoutMode::Grid => LayoutMode::List,
                                LayoutMode::List => LayoutMode::Grid,
                            };
                            cx.notify();
                        }),
                    )),
            )
    }

    /// The filter popover.
    ///
    /// A `deferred`+`anchored` layer rather than a dialog window, matching GPUI's
    /// own popover example: it draws above the grid without a second window and
    /// dismisses on a click outside, which is what the Adw dialog did with its
    /// sheet.
    fn filter_panel(&self, theme: Theme, cx: &mut Context<Self>) -> impl IntoElement {
        let mut panel = div()
            .id("filter-panel")
            .flex()
            .flex_col()
            .gap_2()
            .w(px(340.0))
            .max_h(px(420.0))
            .overflow_y_scroll()
            .p_3()
            .rounded(px(RADIUS_DIALOG))
            .bg(theme.surface)
            .border_1()
            .border_color(theme.border)
            .shadow_lg()
            .child(
                div()
                    .flex()
                    .flex_row()
                    .justify_between()
                    .items_center()
                    .child(div().text_base().text_color(theme.text).child(t("Filters")))
                    .child(widgets::ghost_button(
                        "filter-close",
                        t("Close"),
                        theme,
                        cx.listener(|view, _, _, cx| {
                            view.filters_open = false;
                            cx.notify();
                        }),
                    )),
            );

        // Played status and favourite are the two the legacy panel always showed;
        // they map onto the `filters` query key rather than an id list.
        panel = panel.child(
            div()
                .flex()
                .flex_row()
                .gap_1()
                .flex_wrap()
                .children(
                    [
                        (t("Any"), 0u32),
                        (t("Played"), 1),
                        (t("Unplayed"), 2),
                        (t("In progress"), 3),
                    ]
                    .into_iter()
                    .map(|(label, value)| {
                        let selected = self.filters.playback_status == value;
                        div()
                            .id(gpui::SharedString::from(format!("filter-status-{value}")))
                            .px_2()
                            .py_1()
                            .rounded_full()
                            .cursor_pointer()
                            .when(selected, |this| this.bg(theme.accent.opacity(0.25)))
                            .when(!selected, |this| this.bg(theme.background))
                            .text_xs()
                            .text_color(if selected {
                                theme.text
                            } else {
                                theme.text_muted
                            })
                            .on_click(cx.listener(move |view, _, _, cx| {
                                view.filters.playback_status = value;
                                view.reload(cx);
                            }))
                            .child(label)
                    }),
                )
                .child({
                    let selected = self.filters.favourite;
                    div()
                        .id("filter-favourite")
                        .px_2()
                        .py_1()
                        .rounded_full()
                        .cursor_pointer()
                        .when(selected, |this| this.bg(theme.accent.opacity(0.25)))
                        .when(!selected, |this| this.bg(theme.background))
                        .text_xs()
                        .text_color(if selected {
                            theme.text
                        } else {
                            theme.text_muted
                        })
                        .on_click(cx.listener(|view, _, _, cx| {
                            view.filters.favourite = !view.filters.favourite;
                            view.reload(cx);
                        }))
                        .child(t("Favourites"))
                }),
        );

        match &self.filter_options {
            Load::Idle | Load::Loading => {
                panel = panel.child(widgets::spinner(theme));
            }
            Load::Failed(message) => {
                panel = panel.child(widgets::error_block(&message, theme));
            }
            Load::Ready(groups) => {
                for group in groups {
                    if group.values.is_empty() {
                        continue;
                    }
                    let selected_ids: Vec<String> = match group.kind {
                        tsukimi_core::client::FilterListKind::Genres => {
                            self.filters.genre_ids.clone()
                        }
                        tsukimi_core::client::FilterListKind::Studios => {
                            self.filters.studio_ids.clone()
                        }
                        tsukimi_core::client::FilterListKind::Tags => self.filters.tag_ids.clone(),
                        tsukimi_core::client::FilterListKind::Years => self.filters.years.clone(),
                        tsukimi_core::client::FilterListKind::OfficialRatings => {
                            self.filters.official_ratings.clone()
                        }
                        _ => Vec::new(),
                    };
                    let kind = group.kind;

                    panel = panel.child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme.text_muted)
                                    .child(gpui::SharedString::from(group.label.clone())),
                            )
                            .child(div().flex().flex_row().flex_wrap().gap_1().children(
                                group.values.iter().take(24).map(|(name, id)| {
                                    let selected = selected_ids.contains(id);
                                    let id_value = id.clone();
                                    let name_value = name.clone();
                                    // The chip's text is a second owner of the
                                    // name: the click closure takes the first.
                                    // `SharedString` is what `.child` accepts
                                    // without a `'static` borrow of a local.
                                    let label = gpui::SharedString::from(name.clone());
                                    div()
                                        .id(gpui::SharedString::from(format!(
                                            "filter-{}-{id}",
                                            group.key
                                        )))
                                        .px_2()
                                        .py_1()
                                        .rounded_full()
                                        .cursor_pointer()
                                        .when(selected, |this| this.bg(theme.accent.opacity(0.25)))
                                        .when(!selected, |this| this.bg(theme.background))
                                        .text_xs()
                                        .text_color(if selected {
                                            theme.text
                                        } else {
                                            theme.text_muted
                                        })
                                        .on_click(cx.listener(move |view, _, _, cx| {
                                            view.toggle_filter(kind, &id_value, &name_value);
                                            view.reload(cx);
                                        }))
                                        .child(label)
                                }),
                            )),
                    );
                }
            }
        }

        panel
    }

    /// Adds or removes one filter value.
    ///
    /// Years and ratings are sent by name because that is what the server parses
    /// for those two keys; genres, studios and tags are sent by id. Getting this
    /// backwards produces a silently empty result, which is why the kind decides.
    fn toggle_filter(&mut self, kind: tsukimi_core::client::FilterListKind, id: &str, name: &str) {
        fn toggle(list: &mut Vec<String>, value: &str) {
            match list.iter().position(|entry| entry == value) {
                Some(index) => {
                    list.remove(index);
                }
                None => list.push(value.to_string()),
            }
        }

        match kind {
            tsukimi_core::client::FilterListKind::Genres => toggle(&mut self.filters.genre_ids, id),
            tsukimi_core::client::FilterListKind::Studios => {
                toggle(&mut self.filters.studio_ids, id)
            }
            tsukimi_core::client::FilterListKind::Tags => toggle(&mut self.filters.tag_ids, id),
            tsukimi_core::client::FilterListKind::Years => toggle(&mut self.filters.years, name),
            tsukimi_core::client::FilterListKind::OfficialRatings => {
                toggle(&mut self.filters.official_ratings, name)
            }
            _ => {}
        }
    }

    /// Drops the loaded pages and refetches from the top.
    fn reload(&mut self, cx: &mut Context<Self>) {
        self.items = Load::Idle;
        self.total = 0;
        self.loading_more = false;
        self.load_more_failed = false;
        self.scroll = UniformListScrollHandle::new();
        self.load(cx);
        cx.notify();
    }
}

impl Render for LibraryView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let _timer = crate::perf::time("grid.render");
        self.load(cx);
        if self._theme_watch.is_none() {
            self._theme_watch = Some(Theme::observe_repaint(cx));
        }

        let theme = *Theme::current(cx);
        let hidden = self
            .session
            .settings()
            .is_some_and(|handle| handle.settings().window.is_overlay);
        let available =
            super::super::shell::content_width(f32::from(window.viewport_size().width), hidden)
                - 2.0 * PAGE_GUTTER;

        // The arms are genuinely different element types (`uniform_list` versus a
        // centred text block), so they are boxed into one `AnyElement`.
        let body: gpui::AnyElement = match &self.items {
            Load::Idle | Load::Loading => widgets::spinner(theme),
            Load::Failed(message) => widgets::error_block(&message, theme),
            Load::Ready(items) if items.is_empty() => {
                widgets::empty_block(&t("Nothing here yet."), theme)
            }
            Load::Ready(items)
                if self.kind == ListKind::Favourites && self.favourite_type.is_none() =>
            {
                self.render_favourites(items, theme, cx)
            }

            Load::Ready(items) => match self.layout {
                LayoutMode::Grid => self.render_grid(items, available, theme, cx),
                LayoutMode::List => self.render_list(items, theme, cx),
            },
        };

        div()
            .flex()
            .flex_col()
            .size_full()
            .px(px(PAGE_GUTTER))
            .pt(px(SPACE_6))
            .when(
                self.kind != ListKind::Favourites || self.favourite_type.is_some(),
                |root| root.child(self.toolbar(theme, cx)),
            )
            .child(div().flex_1().min_h_0().w_full().child(body))
            .when(self.filters_open, |this| {
                this.child(
                    gpui::deferred(
                        gpui::anchored()
                            .anchor(gpui::Anchor::TopRight)
                            .snap_to_window_with_margin(px(8.0))
                            .child(self.filter_panel(theme, cx)),
                    )
                    .priority(2),
                )
            })
    }
}

/// Convenience constructors for the three list kinds the shell routes to.
impl LibraryView {
    pub fn all(nav: Nav, parent_id: String, title: String, collection: Option<String>) -> Self {
        // Read the collection before it moves into the view: a music library
        // opens as rows, because a wall of square covers hides the track
        // listing, which is what a music library is for.
        let rows = collection.as_deref() == Some("music");
        let mut view = Self::new(nav, parent_id, title, collection, ListKind::All);
        if rows {
            view.layout = LayoutMode::List;
        }
        view
    }
}

#[cfg(test)]
mod favourites_tests {
    use super::*;
    use crate::library::{
        nav::SharedRouter,
        router::Route,
    };
    #[test]
    fn category_paging_preserves_type_and_sidebar_selection() {
        let router = SharedRouter::new(Route::Favorites);
        let nav = Nav::new(router, Session::detached());
        let view = LibraryView::favourite_category(nav, "Series", "Favourite Series".into());
        for start in [0, PAGE_SIZE] {
            assert_eq!(
                view.query(start).include_item_types.as_deref(),
                Some("Series")
            );
        }
        let page = Route::FavoriteCategory {
            kind: "Series",
            title: "Favourite Series".into(),
        };
        assert_eq!(page.section(), Route::Favorites.section());
        assert_eq!(page.title(), "Favourite Series");
    }
}
