//! The search screen: a debounced query field, result filters, and a virtualised
//! result grid.
//!
//! Ported from `widgets/search.rs`. The GTK version had a `SearchEntry`, a set of
//! per-type `SwitchRow`s and a `TuViewScrolled`; the debounce was a
//! `glib::timeout_add_local`. Here the debounce is a generation counter plus a
//! `background_executor().timer()`: a keystroke bumps the generation, and a timer
//! that wakes to find its generation stale does nothing.

use gpui::{
    Context,
    Entity,
    IntoElement,
    Render,
    Window,
    div,
    prelude::*,
    px,
    uniform_list,
};
use tsukimi_core::{
    client::query::{
        DETAIL_FIELDS,
        Filters,
    },
    models::MediaItem,
};

use super::super::{
    data::{
        Load,
        Session,
    },
    nav::Nav,
    text_input::{
        self,
        Changed,
        TextInput,
    },
    widgets,
};
use crate::theme::Theme;
use tsukimi_platform::i18n::t;

/// How long to wait after the last keystroke before querying.
const DEBOUNCE: std::time::Duration = std::time::Duration::from_millis(300);
/// Minimum query length; a single character returns the server's whole library.
const MIN_QUERY: usize = 2;
/// Result page size.
const PAGE_SIZE: u32 = 60;
const MIN_CARD_WIDTH: f32 = 140.0;
const GAP: f32 = 12.0;

/// The item types the search covers, as the legacy switches did.
///
/// Kept as a fixed list with a per-type toggle rather than free text: the server
/// silently ignores a type it does not know, so a typo would look like "no
/// results" instead of a mistake.
const SEARCHABLE_TYPES: [(&str, &str); 6] = [
    ("Movies", "Movie"),
    ("Series", "Series"),
    ("Episodes", "Episode"),
    ("Box sets", "BoxSet"),
    ("Albums", "MusicAlbum"),
    ("Tracks", "Audio"),
];

/// The translated label for a switch.
///
/// The msgid is this function's `match`, so it stays a literal at every arm and
/// `xgettext` can see it; the array above cannot hold it because a `const` is
/// built before gettext is initialised.
fn type_label(english: &str) -> String {
    match english {
        "Movies" => t("Movies"),
        "Series" => t("Series"),
        "Episodes" => t("Episodes"),
        "Box sets" => t("Box sets"),
        "Albums" => t("Albums"),
        "Tracks" => t("Tracks"),
        // Unreachable with the table above; keeping the input untranslated is
        // better than a dynamically built msgid no catalogue can ever match.
        other => other.to_owned(),
    }
}

/// The search view.
pub struct SearchView {
    nav: Nav,
    session: Session,
    query: Entity<TextInput>,
    /// Held so the event subscription stays alive for the view's lifetime.
    _query_events: Option<gpui::Subscription>,
    /// Which types are enabled, in `SEARCHABLE_TYPES` order.
    enabled: [bool; SEARCHABLE_TYPES.len()],
    filters_open: bool,
    results: Load<Vec<MediaItem>>,
    /// Bumped on every keystroke; a landed result from an older generation is
    /// discarded so a fast typist cannot be shown a reply to a stale prefix.
    generation: u64,
    scroll: gpui::UniformListScrollHandle,
}

impl SearchView {
    pub fn new(nav: Nav, initial: String, cx: &mut Context<Self>) -> Self {
        let session = nav.session().clone();
        let theme = *Theme::current(cx);
        let query = cx.new(|cx| TextInput::new(theme, t("Search films, series, music…"), cx));
        if !initial.is_empty() {
            query.update(cx, |input, cx| input.set_text(initial.clone(), cx));
        }

        // Subscribing inside `cx.new` is legal: the context belongs to the entity
        // being created, so the callback can already take `&mut Self`.
        let query_events = cx.subscribe(&query, |view, _, event: &Changed, cx| {
            let text = event.0.clone();
            view.query_changed(text, cx);
        });

        let enabled = [true; SEARCHABLE_TYPES.len()];

        let mut view = Self {
            nav,
            session,
            query,
            _query_events: Some(query_events),
            enabled,
            filters_open: true,
            results: Load::Idle,
            generation: 0,
            scroll: gpui::UniformListScrollHandle::new(),
        };
        if !initial.is_empty() {
            view.search(cx);
        }
        view
    }

    /// Handles a keystroke: bump the generation, then run a debounced search.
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
                if view.generation != generation {
                    // A newer keystroke has already scheduled its own search.
                    return;
                }
                view.search(cx);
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
            .filter_map(|(on, (_, value))| on.then_some(value))
            .collect()
    }

    fn search(&mut self, cx: &mut Context<Self>) {
        let term = self.query.read(cx).text();
        if term.trim().len() < MIN_QUERY {
            self.results = Load::Idle;
            cx.notify();
            return;
        }
        let Some(client) = self.session.client() else {
            self.results = Load::Failed(t("Sign in to search."));
            return;
        };

        let types = self.selected_types();
        if types.is_empty() {
            self.results = Load::Failed(t("Pick at least one type to search."));
            cx.notify();
            return;
        }
        let generation = self.generation;
        // Keep the previous page visible while the next query runs, so the grid
        // does not flash empty on every keystroke.
        self.results = match &self.results {
            Load::Ready(items) => Load::Ready(items.clone()),
            _ => Load::Loading,
        };
        cx.notify();

        cx.spawn(async move |this, cx| {
            let result = super::super::data::request(async move {
                client.search(&term, &types, 0, &Filters::default()).await
            })
            .await;

            this.update(cx, |view, cx| {
                if view.generation != generation {
                    return;
                }
                view.results = match result {
                    Ok(list) => Load::Ready(list.items),
                    Err(message) => Load::Failed(message),
                };
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn type_switches(&self, theme: Theme, cx: &mut Context<Self>) -> impl IntoElement {
        div().flex().flex_row().flex_wrap().gap_1().children(
            SEARCHABLE_TYPES
                .iter()
                .enumerate()
                .map(|(index, (label, _))| {
                    let on = self.enabled[index];
                    let label = type_label(label);
                    div()
                        .id(gpui::SharedString::from(format!("search-type-{index}")))
                        .px_2()
                        .py_1()
                        .rounded_full()
                        .text_xs()
                        .cursor_pointer()
                        .when(on, |this| this.bg(theme.accent.opacity(0.25)))
                        .when(!on, |this| this.bg(theme.surface))
                        .text_color(if on { theme.text } else { theme.text_muted })
                        .on_click(cx.listener(move |view, _, _, cx| {
                            view.enabled[index] = !view.enabled[index];
                            view.search(cx);
                        }))
                        .child(gpui::SharedString::from(label))
                }),
        )
    }
}

impl Render for SearchView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = *Theme::current(cx);
        let available = f32::from(window.viewport_size().width) - 32.0;

        let body = match &self.results {
            Load::Idle => {
                widgets::empty_block(&t("Type at least two characters to search."), theme)
            }
            Load::Loading => widgets::spinner(theme),
            Load::Failed(message) => widgets::error_block(message, theme),
            Load::Ready(items) if items.is_empty() => {
                widgets::empty_block(&t("Nothing matched."), theme)
            }
            Load::Ready(items) => {
                let columns =
                    (((available + GAP) / (MIN_CARD_WIDTH + GAP)).floor() as usize).max(1);
                let card_width = ((available - GAP * (columns.saturating_sub(1)) as f32)
                    / columns as f32)
                    .max(80.0);
                let row_height = card_width * 1.5 + 44.0 + GAP;
                let row_count = items.len().div_ceil(columns);
                let items = items.clone();
                let nav = self.nav.clone();

                uniform_list(
                    "search-results",
                    row_count,
                    cx.processor(move |_view, range: std::ops::Range<usize>, _window, _cx| {
                        range
                            .map(|row| {
                                let cells = (0..columns).map(|column| {
                                    match items.get(row * columns + column) {
                                        Some(item) => widgets::card(
                                            item.clone(),
                                            widgets::CardShape::Portrait,
                                            px(card_width),
                                            theme,
                                            &nav,
                                        )
                                        .into_any_element(),
                                        None => {
                                            div().w(px(card_width)).flex_none().into_any_element()
                                        }
                                    }
                                });
                                div()
                                    .flex()
                                    .flex_row()
                                    .gap(px(GAP))
                                    .h(px(row_height))
                                    .items_start()
                                    .children(cells)
                            })
                            .collect::<Vec<_>>()
                    }),
                )
                .track_scroll(&self.scroll)
                .w_full()
                .h_full()
                .into_any_element()
            }
        };

        div()
            .flex()
            .flex_col()
            .gap_3()
            .size_full()
            .p_4()
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .w_full()
                    // The field takes the width it needs, not all of it: a search
                    // box as wide as the window reads as a form, not a filter.
                    .child(div().w(px(420.0)).child(self.query.clone()))
                    .child(widgets::ghost_button(
                        "search-reload",
                        t("Search"),
                        theme,
                        cx.listener(|view, _, _, cx| view.search(cx)),
                    )),
            )
            .child(self.type_switches(theme, cx))
            .child(div().flex_1().min_h_0().w_full().child(body))
    }
}
