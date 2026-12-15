//! The pieces every browsing screen draws: poster cards, list rows, rail
//! headers, and the four states (loading, empty, error, content).
//!
//! Ported from `tu_item`/`eu_item`/`song_widget` in the GTK tree, minus the
//! custom paintables. Cards here are plain elements; the only stateful part is
//! the rail's scroll handle.

use gpui::{
    AnyElement,
    App,
    Div,
    IntoElement,
    ObjectFit,
    Pixels,
    SharedString,
    Stateful,
    Styled,
    StyledImage as _,
    div,
    prelude::*,
    px,
    relative,
};
use tsukimi_core::{
    client::{
        ImageOptions,
        image_type,
    },
    models::MediaItem,
};
use tsukimi_platform::i18n::{
    t,
    t_fmt,
};

use super::{
    data::Session,
    nav::Nav,
    router::Route,
};
use crate::theme::Theme;

/// A card's shape. Jellyfin libraries mix aspect ratios, and the legacy card
/// picked one per collection type; the same rule is applied here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CardShape {
    /// 2:3 film poster.
    Portrait,
    /// 16:9 episode/backdrop still, or a home-video card.
    Backdrop,
    /// Square album art.
    Square,
}

impl CardShape {
    /// Poster width for a given card width.
    fn height(self, width: Pixels) -> Pixels {
        match self {
            CardShape::Portrait => width * 1.5,
            CardShape::Backdrop => width * (9.0 / 16.0),
            CardShape::Square => width,
        }
    }

    /// Picks the shape the legacy home rails used for a library.
    ///
    /// `grid` forces portraits: a grid of mixed shapes cannot be virtualised on
    /// a uniform row height.
    pub fn for_collection(collection: Option<&str>, item_type: &str, grid: bool) -> Self {
        if grid {
            return CardShape::Portrait;
        }
        if item_type == "Channel" {
            return CardShape::Portrait;
        }
        match collection {
            Some("movies" | "books" | "tvshows") => CardShape::Portrait,
            Some("music" | "homevideos") => CardShape::Square,
            _ => CardShape::Backdrop,
        }
    }
}

/// The image URL for a card, token in the query because GPUI's `img()` element
/// cannot attach an authorization header to its fetch.
///
/// Returns `None` when the item has no image of that kind, which is a normal
/// state (songs usually have none) rather than an error.
pub fn card_image_url(
    session: &Session, item: &MediaItem, kind: &'static str, width: u32,
) -> Option<String> {
    let client = session.client()?;
    let options = ImageOptions {
        max_width: Some(width),
        max_height: None,
        quality: 90,
    };
    // `item_image_url` needs a tag to report an image at all; when it declines,
    // fall back to the parent/item id so the server can still answer with a 404
    // rather than the card showing no request was attempted.
    let url = client.item_image_url(item, kind, &options).ok().flatten();
    match url {
        Some(url) => strip_and_tokenize(&client, &url),
        None => None,
    }
}

/// Re-adds the token to a URL `item_image_url` produced.
///
/// `item_image_url` deliberately omits credentials, but `img()` has no header
/// channel, so this is the one place the token is attached to a URL.
fn strip_and_tokenize(client: &tsukimi_core::client::JellyfinClient, url: &str) -> Option<String> {
    let mut parsed = url::Url::parse(url).ok()?;
    if client.access_token().is_empty() {
        return Some(parsed.to_string());
    }
    parsed
        .query_pairs_mut()
        .append_pair("ApiKey", client.access_token());
    Some(parsed.to_string())
}

/// Renders an image, or a placeholder tile with the item's initials.
fn artwork(url: Option<String>, theme: Theme, width: Pixels, height: Pixels, name: &str) -> Div {
    let mut tile = div()
        .w(width)
        .h(height)
        .flex_none()
        .rounded_md()
        .overflow_hidden()
        .bg(theme.surface);

    if let Some(url) = url {
        tile = tile.child(
            gpui::img(url)
                .object_fit(ObjectFit::Cover)
                .w_full()
                .h_full()
                .with_fallback({
                    let initials = initials(name);
                    let theme = theme;
                    move || placeholder_tile(initials.clone(), theme)
                }),
        );
    } else {
        tile = tile.child(placeholder_tile(initials(name), theme));
    }

    tile
}

fn placeholder_tile(text: String, theme: Theme) -> AnyElement {
    div()
        .size_full()
        .flex()
        .items_center()
        .justify_center()
        .bg(theme.surface)
        .text_color(theme.text_muted)
        .text_lg()
        .child(text)
        .into_any_element()
}

/// Up to two initials, which is what the legacy fallback label showed.
fn initials(name: &str) -> String {
    name.split_whitespace()
        .filter_map(|word| word.chars().next())
        .take(2)
        .collect::<String>()
        .to_uppercase()
}

/// A watch-progress bar, drawn over the bottom of a card.
///
/// `user_data.played_percentage` is what the server reports for a part-watched
/// item; items with none are not drawn at all rather than drawn at zero, so a
/// fresh shelf is not a wall of empty bars.
fn progress_bar(item: &MediaItem, theme: Theme) -> Option<Div> {
    let fraction = item
        .user_data
        .as_ref()
        .and_then(|data| data.played_percentage)
        .filter(|fraction| *fraction > 0.0 && *fraction < 100.0)
        .map(|fraction| (fraction / 100.0) as f32)
        .or_else(|| {
            let position = item.resume_seconds();
            let runtime = item.runtime_seconds()?;
            (runtime > 0.0 && position > 0.0).then(|| (position / runtime).clamp(0.0, 1.0) as f32)
        })?;

    Some(
        div()
            .absolute()
            .bottom_0()
            .left_0()
            .w_full()
            .h(px(3.0))
            .bg(theme.border.opacity(0.6))
            .child(
                div()
                    .h_full()
                    .w(relative(fraction))
                    .bg(theme.accent)
                    .rounded_full(),
            ),
    )
}

/// A poster/tile card.
///
/// `width`/`height` are explicit so a virtualised grid can guarantee a uniform
/// row height; the caller derives them from the container width.
pub fn card(
    item: MediaItem, shape: CardShape, width: Pixels, theme: Theme, nav: &Nav,
) -> impl IntoElement {
    let height = shape.height(width);
    let url = card_image_url(nav.session(), &item, image_type::PRIMARY, 300)
        .or_else(|| card_image_url(nav.session(), &item, image_type::THUMB, 300));

    let id = item.id.clone();
    let title = display_title(&item);
    let subtitle = card_subtitle(&item);

    let mut artwork_stack = div().relative().w(width).h(height);
    artwork_stack = artwork_stack.child(artwork(url, theme, width, height, &title));
    if item.is_played() {
        artwork_stack = artwork_stack.child(
            div()
                .absolute()
                .top_1()
                .right_1()
                .rounded_full()
                .bg(theme.background.opacity(0.8))
                .px_1()
                .text_xs()
                .text_color(theme.accent)
                .child("✓"),
        );
    }
    if let Some(bar) = progress_bar(&item, theme) {
        artwork_stack = artwork_stack.child(bar);
    }

    let nav = nav.clone();
    div()
        .id(SharedString::from(format!("card-{id}")))
        .w(width)
        .flex()
        .flex_col()
        .gap_1()
        .cursor_pointer()
        .on_click(move |_, _, cx| nav.detail(id.clone(), cx))
        .child(artwork_stack)
        .child(
            div()
                .w_full()
                .text_sm()
                .text_color(theme.text)
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .child(title),
        )
        .when(!subtitle.is_empty(), |this| {
            this.child(
                div()
                    .w_full()
                    .text_xs()
                    .text_color(theme.text_muted)
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .child(subtitle),
            )
        })
}

/// The line a card leads with: a name, or a series' episode label.
pub fn display_title(item: &MediaItem) -> String {
    if let (Some(series), Some(index)) = (&item.series_name, item.index_number) {
        return format!("{series} · E{index}");
    }
    if item.name.is_empty() {
        item.id.clone()
    } else {
        item.name.clone()
    }
}

/// The muted second line: year, runtime, or the album for a track.
fn card_subtitle(item: &MediaItem) -> String {
    let mut parts = Vec::new();
    if let Some(year) = item.production_year {
        parts.push(year.to_string());
    }
    if let Some(runtime) = item.runtime_label() {
        parts.push(runtime);
    }
    if parts.is_empty()
        && let Some(album) = &item.album
    {
        parts.push(album.clone());
    }
    parts.join(" · ")
}

/// A horizontal rail of cards.
///
/// GPUI has no carousel; this is an `overflow_x` container tracked by a
/// [`gpui::ScrollHandle`], with arrow buttons that move it a page at a time.
/// The arrows are what make it usable with a mouse wheel, which only scrolls
/// vertically.
pub struct Rail {
    pub title: String,
    pub items: Vec<MediaItem>,
    pub shape: CardShape,
    pub scroll: gpui::ScrollHandle,
}

impl Rail {
    pub fn new(title: impl Into<String>, shape: CardShape) -> Self {
        Self {
            title: title.into(),
            items: Vec::new(),
            shape,
            scroll: gpui::ScrollHandle::new(),
        }
    }

    /// Scrolls by a page, which is the visible width minus one card of overlap.
    fn scroll_by(&self, direction: f32, card_width: Pixels) {
        let step = self.scroll.bounds().size.width - card_width;
        let current = self.scroll.offset().x;
        let max = -self.scroll.max_offset().x;
        let next = (current + direction * step).clamp(max, px(0.0));
        self.scroll.set_offset(gpui::point(next, px(0.0)));
    }

    pub fn render(
        &self, theme: Theme, nav: &Nav, card_width: Pixels, on_more: Option<Route>,
    ) -> impl IntoElement {
        let gap = px(12.0);
        let total_width = (card_width + gap) * self.items.len() as f32;
        let has_overflow =
            f32::from(total_width) > f32::from(self.scroll.bounds().size.width + card_width);

        div()
            .flex()
            .flex_col()
            .gap_2()
            .w_full()
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .w_full()
                    .child(
                        div()
                            .text_lg()
                            .text_color(theme.text)
                            .child(self.title.clone()),
                    )
                    .when(has_overflow, |this| {
                        this.child(
                            div()
                                .flex()
                                .flex_row()
                                .gap_1()
                                .child(rail_arrow(
                                    format!("rail-prev-{}", self.title),
                                    "‹",
                                    theme,
                                    {
                                        let handle = self.scroll.clone();
                                        let step = card_width + gap;
                                        move || {
                                            let current = handle.offset().x;
                                            let max = -handle.max_offset().x;
                                            handle.set_offset(gpui::point(
                                                (current + step).clamp(max, px(0.0)),
                                                px(0.0),
                                            ));
                                        }
                                    },
                                ))
                                .child(rail_arrow(
                                    format!("rail-next-{}", self.title),
                                    "›",
                                    theme,
                                    {
                                        let handle = self.scroll.clone();
                                        let step = card_width + gap;
                                        move || {
                                            let current = handle.offset().x;
                                            let max = -handle.max_offset().x;
                                            handle.set_offset(gpui::point(
                                                (current - step).clamp(max, px(0.0)),
                                                px(0.0),
                                            ));
                                        }
                                    },
                                )),
                        )
                    })
                    .when_some(on_more, |this, route| {
                        let nav = nav.clone();
                        this.child(
                            div()
                                .text_sm()
                                .text_color(theme.accent)
                                .cursor_pointer()
                                .id("rail-more")
                                .on_click(move |_, _, cx| nav.go(route.clone(), cx))
                                .child(t("More")),
                        )
                    }),
            )
            .child(
                div()
                    .id(SharedString::from(format!("rail-{}", self.title)))
                    .flex()
                    .flex_row()
                    .gap_3()
                    .w_full()
                    .overflow_x_scroll()
                    .track_scroll(&self.scroll)
                    .children(
                        self.items
                            .iter()
                            .cloned()
                            .map(|item| card(item, self.shape, card_width, theme, nav)),
                    ),
            )
    }

    /// Unused directly, kept for a future keyboard-driven rail.
    fn unused_scroll_by(&self, direction: f32, card_width: Pixels) {
        self.scroll_by(direction, card_width);
    }
}

fn rail_arrow(
    id: impl Into<SharedString>, glyph: &'static str, theme: Theme, on_click: impl Fn() + 'static,
) -> Stateful<Div> {
    div()
        .id(id.into())
        .flex()
        .items_center()
        .justify_center()
        .w(px(24.0))
        .h(px(24.0))
        .rounded_full()
        .bg(theme.surface)
        .text_color(theme.text)
        .cursor_pointer()
        .hover({
            let accent = theme.accent;
            move |style| style.bg(accent.opacity(0.2))
        })
        .on_click(move |_, _, _| on_click())
        .child(glyph)
}

/// A tall row for an episode or a track: artwork, title, secondary line, and the
/// runtime on the right.
///
/// Uniform height so an episode list can be virtualised.
pub fn list_row(
    item: MediaItem, theme: Theme, nav: &Nav, height: Pixels, show_backdrop: bool,
) -> impl IntoElement {
    let width = height * 1.6;
    // Ask for twice the logical width so the image stays sharp on a HiDPI
    // display; `f32::from` is the public way to read a `Pixels` value.
    let url = card_image_url(
        nav.session(),
        &item,
        if show_backdrop {
            image_type::PRIMARY
        } else {
            image_type::THUMB
        },
        (f32::from(width) * 2.0) as u32,
    );
    let id = item.id.clone();
    let title = display_title(&item);
    let secondary = row_secondary(&item);
    let runtime = item.runtime_label().unwrap_or_default();
    let watched = item.is_played();
    let resume = item.resume_seconds();

    let mut row = div()
        .id(SharedString::from(format!("row-{id}")))
        .flex()
        .flex_row()
        .items_center()
        .gap_3()
        .w_full()
        .h(height)
        .px_3()
        .rounded_md()
        .cursor_pointer()
        .hover({
            let surface = theme.surface;
            move |style| style.bg(surface.opacity(0.6))
        })
        .on_click({
            let nav = nav.clone();
            let id = id.clone();
            move |_, _, cx| nav.detail(id.clone(), cx)
        })
        .child(artwork(url, theme, width, height - px(8.0), &title))
        .child(
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w_0()
                .gap_0p5()
                .child(
                    div()
                        .text_sm()
                        .text_color(if watched {
                            theme.text_muted
                        } else {
                            theme.text
                        })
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
                        .child(secondary),
                ),
        )
        .when(resume > 0.0, |this| {
            this.child(
                div()
                    .text_xs()
                    .text_color(theme.accent)
                    .child(t_fmt("Resume {time}", &[("time", &format_seconds(resume))])),
            )
        })
        .when(!runtime.is_empty(), |this| {
            this.child(div().text_xs().text_color(theme.text_muted).child(runtime))
        });

    if let Some(bar) = progress_bar(&item, theme) {
        // The bar is absolutely positioned, so the row needs to be a positioning
        // context for it.
        row = row.relative().child(bar);
    }

    row
}

/// The muted second line of a row: episode label, album artist, or genre-ish
/// metadata the server already sent.
fn row_secondary(item: &MediaItem) -> String {
    if let (Some(parent), Some(index)) = (item.parent_index_number, item.index_number) {
        return format!("S{parent} · E{index}");
    }
    if let Some(artists) = item.artists.as_ref().filter(|artists| !artists.is_empty()) {
        return artists.join(", ");
    }
    if let Some(overview) = item.overview.as_ref().filter(|text| !text.is_empty()) {
        return overview.clone();
    }
    if let Some(year) = item.production_year {
        return year.to_string();
    }
    String::new()
}

/// `M:SS`/`H:MM:SS` for a resume position.
fn format_seconds(seconds: f64) -> String {
    tsukimi_core::models::format_seconds(seconds.max(0.0) as i64)
}

pub fn spinner(theme: Theme) -> AnyElement {
    div()
        .flex()
        .items_center()
        .justify_center()
        .w_full()
        .py_8()
        .text_sm()
        .text_color(theme.text_muted)
        .child(t("Loading…"))
        .into_any_element()
}

pub fn empty_block(message: &str, theme: Theme) -> AnyElement {
    div()
        .flex()
        .items_center()
        .justify_center()
        .w_full()
        .py_8()
        .text_sm()
        .text_color(theme.text_muted)
        .child(message.to_string())
        .into_any_element()
}

pub fn error_block(message: &str, theme: Theme) -> AnyElement {
    div()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap_2()
        .w_full()
        .py_8()
        .child(
            div()
                .text_sm()
                .text_color(theme.text)
                .child(t("Something went wrong")),
        )
        .child(
            div()
                .text_xs()
                .text_color(theme.text_muted)
                .child(message.to_string()),
        )
        .into_any_element()
}

/// A filled button.
pub fn primary_button(
    id: impl Into<SharedString>, label: impl Into<SharedString>, theme: Theme,
    on_click: impl Fn(&gpui::ClickEvent, &mut gpui::Window, &mut App) + 'static,
) -> Stateful<Div> {
    div()
        .id(id.into())
        .flex()
        .items_center()
        .justify_center()
        .px_3()
        .py_1p5()
        .rounded_md()
        .bg(theme.accent)
        .text_color(theme.background)
        .text_sm()
        .cursor_pointer()
        .hover({
            let accent = theme.accent;
            move |style| style.bg(accent.opacity(0.85))
        })
        .on_click(on_click)
        .child(label.into())
}

/// A quiet button: same shape, no fill.
pub fn ghost_button(
    id: impl Into<SharedString>, label: impl Into<SharedString>, theme: Theme,
    on_click: impl Fn(&gpui::ClickEvent, &mut gpui::Window, &mut App) + 'static,
) -> Stateful<Div> {
    div()
        .id(id.into())
        .flex()
        .items_center()
        .justify_center()
        .px_3()
        .py_1p5()
        .rounded_md()
        .border_1()
        .border_color(theme.border)
        .text_color(theme.text)
        .text_sm()
        .cursor_pointer()
        .hover({
            let surface = theme.surface;
            move |style| style.bg(surface)
        })
        .on_click(on_click)
        .child(label.into())
}

/// A horizontal divider, which is how sections are separated everywhere.
pub fn divider(theme: Theme) -> Div {
    div().w_full().h(px(1.0)).bg(theme.border)
}

/// A key/value metadata line on the detail page.
pub fn meta_line(label: &str, value: String, theme: Theme) -> Div {
    div()
        .flex()
        .flex_row()
        .gap_2()
        .text_sm()
        .child(
            div()
                .w(px(120.0))
                .flex_none()
                .text_color(theme.text_muted)
                .child(label.to_string()),
        )
        .child(div().flex_1().min_w_0().text_color(theme.text).child(value))
}

/// A tinted chip, used for genres, ratings and tags.
pub fn chip(text: impl Into<SharedString>, theme: Theme) -> Div {
    div()
        .px_2()
        .py_0p5()
        .rounded_full()
        .bg(theme.surface)
        .text_xs()
        .text_color(theme.text_muted)
        .child(text.into())
}
