//! GTK-compatible search page: a linked search toolbar, type filters, and
//! compact result/recommendation rows.

use gpui::{
    Context,
    Entity,
    IntoElement,
    Render,
    SharedString,
    Window,
    div,
    prelude::*,
    px,
    relative,
};
use tsukimi_core::{
    client::query::Filters,
    models::MediaItem,
};
use tsukimi_platform::i18n::t;

use super::super::{
    data::{
        Load,
        Session,
    },
    nav::Nav,
    shell::icons::{
        Icon,
        icon,
    },
    text_input::{
        Changed,
        Submitted,
        TextInput,
    },
    views::grid::virtual_rows::virtual_rows,
    widgets,
};
use crate::theme::{
    RADIUS_CARD,
    SPACE_2,
    SPACE_3,
    Theme,
};

const DEBOUNCE: std::time::Duration = std::time::Duration::from_millis(300);
const MIN_QUERY: usize = 2;
const LIST_WIDTH: f32 = 600.0;
const ROW_HEIGHT: f32 = 54.0;

#[derive(Debug, Clone)]
struct FilterGroup {
    key: &'static str,
    label: String,
    kind: tsukimi_core::client::FilterListKind,
    values: Vec<(String, String)>,
}

// Order and initial state match search.ui.
const SEARCHABLE_TYPES: [(&str, &str, bool); 8] = [
    ("Series", "Series", true),
    ("Movie", "Movie", true),
    ("BoxSet", "BoxSet", true),
    ("Person", "Person", true),
    ("Music Album", "MusicAlbum", true),
    ("Audio", "Audio", false),
    ("Video", "Video", false),
    ("Episode", "Episode", false),
];

fn type_label(label: &str) -> String {
    match label {
        "Series" => t("Series"),
        "Movie" => t("Movie"),
        "BoxSet" => t("BoxSet"),
        "Person" => t("Person"),
        "Music Album" => t("Music Album"),
        "Audio" => t("Audio"),
        "Video" => t("Video"),
        "Episode" => t("Episode"),
        other => other.to_owned(),
    }
}

pub struct SearchView {
    nav: Nav,
    session: Session,
    query: Entity<TextInput>,
    focus_query: bool,
    _query_events: Option<gpui::Subscription>,
    _submit_events: Option<gpui::Subscription>,
    enabled: [bool; SEARCHABLE_TYPES.len()],
    filters_open: bool,
    menu_open: bool,
    filters: Filters,
    filter_options: Load<Vec<FilterGroup>>,
    results: Load<Vec<MediaItem>>,
    result_total: usize,
    /// The server-side offset for the next request. This must advance by the
    /// number of records returned, not by the number of unique rows displayed:
    /// servers may return overlapping pages.
    next_offset: usize,
    loading_more: bool,
    exhausted: bool,
    recommendations: Load<Vec<MediaItem>>,
    generation: u64,
    scroll: gpui::UniformListScrollHandle,
    _theme_watch: Option<gpui::Subscription>,
}

impl SearchView {
    pub fn new(nav: Nav, initial: String, cx: &mut Context<Self>) -> Self {
        let session = nav.session().clone();
        let query = cx.new(|cx| TextInput::new(*Theme::current(cx), t("Search"), cx));
        if !initial.is_empty() {
            query.update(cx, |input, cx| input.set_text(initial.clone(), cx));
        }
        let query_events = cx.subscribe(&query, |view, _, event: &Changed, cx| {
            view.query_changed(event.0.clone(), cx);
        });
        let submit_events = cx.subscribe(&query, |view, _, _: &Submitted, cx| view.search(cx));
        let mut view = Self {
            nav,
            session,
            query,
            focus_query: true,
            _query_events: Some(query_events),
            _submit_events: Some(submit_events),
            enabled: SEARCHABLE_TYPES.map(|(_, _, enabled)| enabled),
            filters_open: false,
            menu_open: false,
            filters: Filters::default(),
            filter_options: Load::Idle,
            results: Load::Idle,
            result_total: 0,
            next_offset: 0,
            loading_more: false,
            exhausted: false,
            recommendations: Load::Loading,
            generation: 0,
            scroll: gpui::UniformListScrollHandle::new(),
            _theme_watch: Some(Theme::observe_repaint(cx)),
        };
        view.load_recommendations(cx);
        if !initial.trim().is_empty() {
            view.search(cx);
        }
        view
    }

    fn load_recommendations(&mut self, cx: &mut Context<Self>) {
        let Some(client) = self.session.client() else {
            self.recommendations = Load::Failed(t("Sign in to search."));
            return;
        };
        cx.spawn(async move |this, cx| {
            let result =
                super::super::data::request(async move { client.search_recommendations().await })
                    .await;
            this.update(cx, |view, cx| {
                view.recommendations = result
                    .map(|list| Load::Ready(list.items))
                    .unwrap_or_else(Load::Failed);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn query_changed(&mut self, text: String, cx: &mut Context<Self>) {
        self.generation = self.generation.wrapping_add(1);
        let generation = self.generation;
        if text.trim().len() < MIN_QUERY {
            self.results = Load::Idle;
            cx.notify();
            return;
        }
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(DEBOUNCE).await;
            this.update(cx, |view, cx| {
                if view.generation == generation {
                    view.search(cx);
                }
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn selected_types(&self) -> Vec<&'static str> {
        self.enabled
            .iter()
            .zip(SEARCHABLE_TYPES)
            .filter_map(|(enabled, (_, value, _))| enabled.then_some(value))
            .collect()
    }

    fn search(&mut self, cx: &mut Context<Self>) {
        // Invalidate an in-flight request even when this search cannot be
        // issued (for example after all type filters are cleared).
        self.generation = self.generation.wrapping_add(1);
        let generation = self.generation;
        let term = self.query.read(cx).text();
        if term.trim().len() < MIN_QUERY {
            self.results = Load::Idle;
            cx.notify();
            return;
        }
        let Some(client) = self.session.client() else {
            self.results = Load::Failed(t("Sign in to search."));
            cx.notify();
            return;
        };
        let types = self.selected_types();
        if types.is_empty() {
            self.results = Load::Failed(t("Nothing Here or No type selected"));
            cx.notify();
            return;
        }
        let filters = self.filters.clone();
        self.results = Load::Loading;
        self.result_total = 0;
        self.next_offset = 0;
        self.loading_more = false;
        self.exhausted = false;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = super::super::data::request(async move {
                client.search(&term, &types, 0, &filters).await
            })
            .await;
            this.update(cx, |view, cx| {
                if view.generation == generation {
                    view.results = result
                        .map(|list| {
                            let returned = list.items.len();
                            view.result_total = list.total_record_count.max(0) as usize;
                            view.next_offset = returned;
                            view.exhausted = returned == 0 || view.next_offset >= view.result_total;
                            Load::Ready(deduplicate(list.items))
                        })
                        .unwrap_or_else(Load::Failed);
                    view.scroll.scroll_to_item(0, gpui::ScrollStrategy::Top);
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    fn load_more(&mut self, cx: &mut Context<Self>) {
        let Load::Ready(_) = &self.results else {
            return;
        };
        let Some(offset) = next_page_offset(
            self.next_offset,
            self.result_total,
            self.loading_more,
            self.exhausted,
        ) else {
            return;
        };
        let Some(client) = self.session.client() else {
            return;
        };
        let term = self.query.read(cx).text();
        let types = self.selected_types();
        if types.is_empty() {
            return;
        }
        let filters = self.filters.clone();
        let generation = self.generation;
        self.loading_more = true;
        cx.spawn(async move |this, cx| {
            let result = super::super::data::request(async move {
                client.search(&term, &types, offset, &filters).await
            })
            .await;
            this.update(cx, |view, cx| {
                if view.generation != generation {
                    return;
                }
                view.loading_more = false;
                match result {
                    Ok(list) => {
                        let returned = list.items.len();
                        view.result_total = list.total_record_count.max(0) as usize;
                        view.next_offset = advance_page_offset(view.next_offset, returned);
                        let page_empty = returned == 0;
                        if let Load::Ready(items) = &mut view.results {
                            for item in list.items {
                                if !items.iter().any(|old| old.id == item.id) {
                                    items.push(item);
                                }
                            }
                            // A short page is not necessarily the end: the
                            // API can return fewer than its nominal page size
                            // while Total still contains more records. Duplicate rows do
                            // not affect the server offset either.
                            view.exhausted = page_empty || view.next_offset >= view.result_total;
                        }
                    }
                    Err(_) => view.exhausted = true,
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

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
                let mut groups = Vec::new();
                for (key, label, kind) in [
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
                        "genre",
                        t("Genre"),
                        tsukimi_core::client::FilterListKind::Genres,
                    ),
                    (
                        "studio",
                        t("Studio"),
                        tsukimi_core::client::FilterListKind::Studios,
                    ),
                    ("tag", t("Tag"), tsukimi_core::client::FilterListKind::Tags),
                ] {
                    if let Ok(list) = client.filters(kind).await {
                        groups.push(FilterGroup {
                            key,
                            label,
                            kind,
                            values: list
                                .items
                                .into_iter()
                                .map(|item| (item.name, item.id.unwrap_or_default()))
                                .collect(),
                        });
                    }
                }
                Ok(groups)
            })
            .await;
            this.update(cx, |view, cx| {
                view.filter_options = result.map(Load::Ready).unwrap_or_else(Load::Failed);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn apply_filters(&mut self, cx: &mut Context<Self>) {
        if self.query.read(cx).text().trim().len() >= MIN_QUERY {
            self.search(cx);
        } else {
            cx.notify();
        }
    }

    fn toggle_filter(&mut self, kind: tsukimi_core::client::FilterListKind, id: &str, name: &str) {
        fn toggle(values: &mut Vec<String>, value: &str) {
            if let Some(index) = values.iter().position(|old| old == value) {
                values.remove(index);
            } else {
                values.push(value.to_owned());
            }
        }
        match kind {
            tsukimi_core::client::FilterListKind::Years => toggle(&mut self.filters.years, name),
            tsukimi_core::client::FilterListKind::OfficialRatings => {
                toggle(&mut self.filters.official_ratings, name)
            }
            tsukimi_core::client::FilterListKind::Genres => toggle(&mut self.filters.genre_ids, id),
            tsukimi_core::client::FilterListKind::Studios => {
                toggle(&mut self.filters.studio_ids, id)
            }
            tsukimi_core::client::FilterListKind::Tags => toggle(&mut self.filters.tag_ids, id),
            _ => {}
        }
    }

    fn type_panel(&self, theme: Theme, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .w_full()
            .max_w(px(LIST_WIDTH))
            .rounded(px(RADIUS_CARD))
            .border_1()
            .border_color(theme.border)
            .bg(theme.surface)
            .p_2()
            .flex()
            .flex_wrap()
            .children(
                SEARCHABLE_TYPES
                    .iter()
                    .enumerate()
                    .map(|(index, (label, _, _))| {
                        let on = self.enabled[index];
                        div()
                            .id(SharedString::from(format!("search-filter-{index}")))
                            .w(relative(0.5))
                            .h(px(36.0))
                            .px_2()
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .cursor_pointer()
                            .hover(move |style| style.bg(theme.hover_overlay))
                            .on_click(cx.listener(move |view, _, _, cx| {
                                view.enabled[index] = !view.enabled[index];
                                if view.query.read(cx).text().trim().len() >= MIN_QUERY {
                                    view.generation = view.generation.wrapping_add(1);
                                    view.search(cx);
                                }
                                cx.notify();
                            }))
                            .child(type_label(label))
                            .child(
                                div()
                                    .w(px(30.0))
                                    .h(px(16.0))
                                    .rounded_full()
                                    .bg(if on { theme.accent } else { theme.border })
                                    .p(px(2.0))
                                    .flex()
                                    .justify_end()
                                    .when(!on, |this| this.justify_start())
                                    .child(div().size(px(12.0)).rounded_full().bg(theme.text)),
                            )
                    }),
            )
    }

    fn filters_panel(&self, theme: Theme, cx: &mut Context<Self>) -> impl IntoElement {
        let mut panel = div()
            .id("search-filters-panel")
            .w_full()
            .max_w(px(LIST_WIDTH))
            .max_h(px(300.0))
            .overflow_y_scroll()
            .rounded(px(RADIUS_CARD))
            .border_1()
            .border_color(theme.border)
            .bg(theme.surface)
            .p_3()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .flex()
                    .justify_between()
                    .items_center()
                    .child(div().text_sm().child(t("Filters")))
                    .child(
                        div()
                            .id("search-clear-filters")
                            .cursor_pointer()
                            .text_xs()
                            .text_color(theme.accent)
                            .child(t("Clear"))
                            .on_click(cx.listener(|view, _, _, cx| {
                                view.filters = Filters::default();
                                view.apply_filters(cx);
                            })),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_1()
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
                                .id(SharedString::from(format!("search-status-{value}")))
                                .px_2()
                                .py_1()
                                .rounded_full()
                                .cursor_pointer()
                                .bg(if selected {
                                    theme.selected_overlay
                                } else {
                                    theme.background
                                })
                                .text_xs()
                                .child(label)
                                .on_click(cx.listener(move |view, _, _, cx| {
                                    view.filters.playback_status = value;
                                    view.apply_filters(cx);
                                }))
                        }),
                    )
                    .child({
                        let selected = self.filters.favourite;
                        div()
                            .id("search-favourite")
                            .px_2()
                            .py_1()
                            .rounded_full()
                            .cursor_pointer()
                            .bg(if selected {
                                theme.selected_overlay
                            } else {
                                theme.background
                            })
                            .text_xs()
                            .child(t("Favourites"))
                            .on_click(cx.listener(|view, _, _, cx| {
                                view.filters.favourite = !view.filters.favourite;
                                view.apply_filters(cx);
                            }))
                    }),
            );
        match &self.filter_options {
            Load::Idle | Load::Loading => panel = panel.child(widgets::spinner_inline(theme)),
            Load::Failed(message) => {
                panel = panel.child(widgets::error_block_inline(message, theme))
            }
            Load::Ready(groups) => {
                for group in groups {
                    let selected = match group.kind {
                        tsukimi_core::client::FilterListKind::Years => self.filters.years.clone(),
                        tsukimi_core::client::FilterListKind::OfficialRatings => {
                            self.filters.official_ratings.clone()
                        }
                        tsukimi_core::client::FilterListKind::Genres => {
                            self.filters.genre_ids.clone()
                        }
                        tsukimi_core::client::FilterListKind::Studios => {
                            self.filters.studio_ids.clone()
                        }
                        tsukimi_core::client::FilterListKind::Tags => self.filters.tag_ids.clone(),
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
                                    .child(SharedString::from(group.label.clone())),
                            )
                            .child(div().flex().flex_wrap().gap_1().children(
                                group.values.iter().take(24).map(|(name, id)| {
                                    let value = if matches!(
                                        kind,
                                        tsukimi_core::client::FilterListKind::Years
                                            | tsukimi_core::client::FilterListKind::OfficialRatings
                                    ) {
                                        name
                                    } else {
                                        id
                                    };
                                    let on = selected.contains(value);
                                    let id_value = id.clone();
                                    let name_value = name.clone();
                                    div()
                                        .id(SharedString::from(format!(
                                            "search-filter-{}-{id}",
                                            group.key
                                        )))
                                        .px_2()
                                        .py_1()
                                        .rounded_full()
                                        .cursor_pointer()
                                        .text_xs()
                                        .bg(if on {
                                            theme.selected_overlay
                                        } else {
                                            theme.background
                                        })
                                        .child(SharedString::from(name.clone()))
                                        .on_click(cx.listener(move |view, _, _, cx| {
                                            view.toggle_filter(kind, &id_value, &name_value);
                                            view.apply_filters(cx);
                                        }))
                                }),
                            )),
                    );
                }
            }
        }
        panel
    }

    fn rows(
        &self, theme: Theme, recommendations: bool, cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let nav = self.nav.clone();
        let count = if recommendations {
            self.recommendations.ready().map_or(0, |items| items.len())
        } else {
            self.results.ready().map_or(0, |items| items.len())
        };
        virtual_rows(
            if recommendations {
                "search-recommendations"
            } else {
                "search-results"
            },
            count,
            px(ROW_HEIGHT),
            cx.processor(move |view, range: std::ops::Range<usize>, _window, cx| {
                if !recommendations && range.end.saturating_add(8) >= count {
                    view.load_more(cx);
                }
                let items = if recommendations {
                    view.recommendations.ready()
                } else {
                    view.results.ready()
                };
                let Some(items) = items else {
                    return Vec::new();
                };
                range
                    .filter_map(|index| items.get(index))
                    .map(|item| compact_row(item, theme, &nav, recommendations))
                    .collect::<Vec<_>>()
            }),
        )
        .track_scroll(&self.scroll)
        .w_full()
        .h_full()
    }
}

fn next_page_offset(offset: usize, total: usize, loading: bool, exhausted: bool) -> Option<u32> {
    (!loading && !exhausted && offset < total).then_some(offset as u32)
}

fn advance_page_offset(offset: usize, returned: usize) -> usize {
    offset.saturating_add(returned)
}

fn deduplicate(items: Vec<MediaItem>) -> Vec<MediaItem> {
    let mut unique = Vec::with_capacity(items.len());
    for item in items {
        if !unique.iter().any(|old: &MediaItem| old.id == item.id) {
            unique.push(item);
        }
    }
    unique
}

fn compact_row(
    item: &MediaItem, theme: Theme, nav: &Nav, show_overview: bool,
) -> gpui::Stateful<gpui::Div> {
    let id = item.id.clone();
    let title = widgets::display_title(item);
    let subtitle = if show_overview {
        item.overview
            .clone()
            .filter(|value| !value.is_empty())
            .unwrap_or_else(|| t("No overview"))
            .replace('\n', " ")
    } else {
        let kind = type_label(&item.item_type);
        item.production_year
            .map(|year| format!("{kind} · {year}"))
            .unwrap_or(kind)
    };
    let glyph = if item.item_type == "Movie" {
        "▰"
    } else {
        "◎"
    };
    let nav = nav.clone();
    div()
        .id(SharedString::from(format!("search-row-{id}")))
        .h(px(ROW_HEIGHT))
        .px_3()
        .flex()
        .items_center()
        .gap_3()
        .border_b_1()
        .border_color(theme.border.opacity(0.55))
        .cursor_pointer()
        .hover(move |style| style.bg(theme.hover_overlay))
        .on_click(move |_, _, cx| nav.detail(id.clone(), cx))
        .child(div().w(px(18.0)).text_color(theme.text_muted).child(glyph))
        .child(
            div()
                .flex()
                .flex_col()
                .min_w_0()
                .flex_1()
                .gap(px(2.0))
                .child(
                    div()
                        .text_sm()
                        .text_color(theme.text)
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .child(title),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.text_muted)
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .child(subtitle),
                ),
        )
}

impl Render for SearchView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if std::mem::take(&mut self.focus_query) {
            window.focus(&gpui::Focusable::focus_handle(self.query.read(cx), cx), cx);
        }
        let theme = *Theme::current(cx);
        let query_empty = self.query.read(cx).text().trim().len() < MIN_QUERY;
        let state = if query_empty {
            &self.recommendations
        } else {
            &self.results
        };
        let body = match state {
            Load::Idle | Load::Loading => widgets::spinner_inline(theme).into_any_element(),
            Load::Failed(message) => widgets::error_block_inline(message, theme).into_any_element(),
            Load::Ready(items) if items.is_empty() => widgets::empty_block_inline(
                &t("Maybe you should try using different search terms"),
                theme,
            )
            .into_any_element(),
            Load::Ready(_) => self.rows(theme, query_empty, cx).into_any_element(),
        };

        div()
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .px(px(12.0))
            .pb(px(18.0))
            .pt(px(SPACE_2))
            .gap(px(SPACE_3))
            .child(
                div()
                    .w_full()
                    .flex()
                    .flex_row()
                    .items_center()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .pl_2()
                            .h(px(32.0))
                            .bg(theme.surface)
                            .child(icon(Icon::Search, 16.0, theme.text_muted)),
                    )
                    .child(div().flex_1().min_w_0().child(self.query.clone()))
                    .child(
                        div()
                            .id("search-filter-button")
                            .w(px(34.0))
                            .h(px(32.0))
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .border_1()
                            .border_color(theme.border)
                            .bg(if self.filters_open {
                                theme.selected_overlay
                            } else {
                                theme.surface
                            })
                            .on_click(cx.listener(|view, _, _, cx| {
                                view.filters_open = !view.filters_open;
                                view.menu_open = false;
                                if view.filters_open {
                                    view.load_filter_options(cx);
                                }
                                cx.notify();
                            }))
                            .child(
                                div()
                                    .w(px(16.0))
                                    .h(px(14.0))
                                    .flex()
                                    .flex_col()
                                    .items_center()
                                    .gap(px(2.0))
                                    .children([12.0, 8.0, 4.0].map(|width| {
                                        div().w(px(width)).h(px(1.0)).bg(theme.text_muted)
                                    })),
                            ),
                    )
                    .child(
                        div()
                            .id("search-menu-button")
                            .w(px(34.0))
                            .h(px(32.0))
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .text_color(theme.text_muted)
                            .hover(|style| style.bg(theme.hover_overlay))
                            .on_click(cx.listener(|view, _, _, cx| {
                                view.menu_open = !view.menu_open;
                                view.filters_open = false;
                                cx.notify();
                            }))
                            .child(div().flex().flex_col().gap(px(3.0)).children(
                                (0..3).map(|_| {
                                    div().size(px(3.0)).rounded_full().bg(theme.text_muted)
                                }),
                            )),
                    ),
            )
            .when(self.menu_open, |this| {
                this.child(self.type_panel(theme, cx))
            })
            .when(self.filters_open, |this| {
                this.child(self.filters_panel(theme, cx))
            })
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .max_w(px(LIST_WIDTH))
                    .rounded(px(RADIUS_CARD))
                    .overflow_hidden()
                    .bg(theme.surface)
                    .border_1()
                    .border_color(theme.border)
                    .child(body),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_match_gtk_search_ui() {
        let enabled = SEARCHABLE_TYPES.map(|(_, _, enabled)| enabled);
        let selected: Vec<_> = enabled
            .iter()
            .zip(SEARCHABLE_TYPES)
            .filter_map(|(on, (_, value, _))| on.then_some(value))
            .collect();
        assert_eq!(
            selected,
            ["Series", "Movie", "BoxSet", "Person", "MusicAlbum"]
        );
    }

    #[test]
    fn pagination_stops_for_inflight_exhausted_and_complete_lists() {
        assert_eq!(next_page_offset(50, 125, false, false), Some(50));
        assert_eq!(next_page_offset(50, 125, true, false), None);
        assert_eq!(next_page_offset(50, 125, false, true), None);
        assert_eq!(next_page_offset(125, 125, false, false), None);
    }

    #[test]
    fn short_page_with_more_total_records_still_has_a_next_page() {
        // The API may return 7 records for an offset page while reporting a
        // larger total; using `items.len() < PAGE_SIZE` as exhaustion loses
        // the remaining records.
        assert_eq!(next_page_offset(57, 100, false, false), Some(57));
    }

    #[test]
    fn next_offset_advances_by_server_rows_not_unique_rows() {
        // A duplicate in the response is still a consumed server row. The
        // next request must use the server offset, rather than the displayed
        // unique-row count (which would request the same page again).
        assert_eq!(advance_page_offset(50, 3), 53);
    }

    #[test]
    fn filter_state_can_be_cleared_without_leaking_selection() {
        let filters = Filters {
            playback_status: 2,
            favourite: true,
            years: vec!["2024".into()],
            official_ratings: vec!["PG-13".into()],
            ..Filters::default()
        };
        assert!(!filters.is_empty());
        assert!(Filters::default().is_empty());
    }

    #[test]
    fn every_server_type_is_unique() {
        let mut values: Vec<_> = SEARCHABLE_TYPES
            .iter()
            .map(|(_, value, _)| *value)
            .collect();
        values.sort_unstable();
        values.dedup();
        assert_eq!(values.len(), SEARCHABLE_TYPES.len());
    }
}
