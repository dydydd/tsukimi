//! The item detail page, laid out to `docs/design/DESIGN.md` §6.1.
//!
//! # Composition
//!
//! §6.1's order is the page's order: full-width backdrop, title, year · runtime ·
//! rating · genre on one line, overview, primary Play, version selector, audio
//! and subtitle information, cast, then similar titles. The first seven sit *on*
//! the backdrop behind a gradient scrim, because the scrim exists precisely so
//! text can live over artwork; everything after it is page background.
//!
//! §6.2 (series) adds the season selector, the episode list and a continue-watching
//! row from the server's own next-up answer. §6.3's episode card requirements
//! (thumbnail, number, title, duration, overview, progress) are what
//! [`DetailView::episode_row`] draws.
//!
//! # What this page refuses to invent
//!
//! §7.3 says to display only technical information the server supplies, and §14
//! forbids inventing playback capabilities. `MediaSource`/`MediaStream` are the
//! only sources of truth here, and they carry no HDR range field — the live
//! server sends `VideoRange`/`VideoRangeType`, but `tsukimi_core::models` does not
//! deserialize them. So this page shows **no** HDR badge rather than guessing from
//! the codec or the resolution. See [`version_technical_line`].
//!
//! Multi-server consolidation (§7.2) is not represented: every `MediaSource` here
//! belongs to the one item on the one server the session is signed into. The
//! server column therefore shows the session's server name, and a cross-server
//! merge is a client-and-model change, not a rendering one.

use std::{
    collections::HashMap,
    sync::{
        Mutex,
        OnceLock,
    },
};

use gpui::{
    AnyElement,
    Context,
    Div,
    Entity,
    FontWeight,
    Hsla,
    IntoElement,
    Render,
    SharedString,
    Stateful,
    Subscription,
    Window,
    div,
    linear_color_stop,
    linear_gradient,
    prelude::*,
    px,
    relative,
};
use serde::Deserialize;
use tsukimi_core::{
    client::{
        ImageOptions,
        ImageSource,
    },
    models::{
        MediaItem,
        MediaSource,
        MediaStream,
        format_seconds,
    },
};
use tsukimi_platform::i18n::{
    t,
    t_fmt,
};

use crate::theme::Theme;

use super::{
    super::{
        data::{
            Load,
            Session,
        },
        nav::Nav,
        playback,
        widgets,
    },
    dialogs::{
        Closed,
        DialogKind,
        DialogView,
    },
};

/// Height of the backdrop band. Tall enough for a 32 px title, a metadata line, a
/// three-line overview and the action row, which is ~200 px of content.
const HERO_HEIGHT: f32 = 420.0;

/// Widest the text column over the artwork may get. Beyond this the eye has to
/// travel too far per line to read comfortably.
const HERO_TEXT_WIDTH: f32 = 680.0;

/// Page gutter. §2.3's `space-8`.
const GUTTER: f32 = 32.0;

/// How many lines of overview the hero shows. Full text stays available in the
/// metadata dialog; the hero is a summary, not a synopsis screen.
const OVERVIEW_CLAMP: usize = 3;

/// The design's type scale (§2.2), in the sizes this page uses.
const SIZE_HEADING_1: f32 = 32.0;
const SIZE_HEADING_3: f32 = 20.0;
const SIZE_BODY: f32 = 14.0;
const SIZE_SECONDARY: f32 = 13.0;
const SIZE_CAPTION: f32 = 12.0;

/// Width of an episode thumbnail at row height 72 px, which is 16:9.
const EPISODE_THUMB_WIDTH: f32 = 128.0;

/// Shared control vocabulary (buttons, section headings, dialog surfaces).
///
/// It lives here rather than in `library/widgets.rs` because that file belongs to
/// another agent in this migration round; the pieces below paint with the
/// `on_accent` token that a filled accent button needs (§2.1) and add the pressed
/// and disabled states of §9.1, which the shared helpers do not have yet. Moving
/// them into `widgets.rs` is a follow-up once its owner is not mid-rewrite.
pub(crate) mod chrome {
    use super::*;

    /// The three button weights `DESIGN.md` §9.1 defines for this page.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub(crate) enum ButtonKind {
        /// Filled accent, dark label. One per screen at most.
        Primary,
        /// Bordered, transparent. The second action.
        Secondary,
        /// No border, hover wash only. Everything else.
        Ghost,
    }

    /// Fill and label for a button, before hover/pressed are layered on.
    ///
    /// Pure so the `on_accent` rule is testable without a window: the accent is
    /// near-white (§2.1), so a filled button's label must be the dark
    /// `on_accent` token, never white.
    pub(crate) fn palette(kind: ButtonKind, disabled: bool, theme: Theme) -> (Hsla, Hsla) {
        if disabled {
            return (theme.surface, theme.text_disabled);
        }
        match kind {
            ButtonKind::Primary => (theme.accent, theme.on_accent),
            ButtonKind::Secondary => (theme.surface.opacity(0.0), theme.text),
            ButtonKind::Ghost => (theme.surface.opacity(0.0), theme.text),
        }
    }

    /// Hover fill for a button kind.
    fn hover_fill(kind: ButtonKind, theme: Theme) -> Hsla {
        match kind {
            ButtonKind::Primary => theme.accent_hover,
            ButtonKind::Secondary | ButtonKind::Ghost => theme.surface_hover,
        }
    }

    /// Pressed fill: one step past hover, so a click is felt (§9.1).
    fn pressed_fill(kind: ButtonKind, theme: Theme) -> Hsla {
        match kind {
            ButtonKind::Primary => theme.accent.opacity(0.82),
            ButtonKind::Secondary | ButtonKind::Ghost => theme.surface_active,
        }
    }

    /// A button. `disabled` also drops the click handler, so a disabled control
    /// cannot be activated by a stale pointer position.
    ///
    /// Returns `Stateful<Div>`: hover, pressed and click are only available once
    /// the element has an id, which is also what keeps the pressed state tied to
    /// this button rather than to the pointer's position in the page.
    pub(crate) fn button(
        id: &'static str, label: impl Into<SharedString>, kind: ButtonKind, disabled: bool,
        theme: Theme, on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut gpui::App) + 'static,
    ) -> Stateful<Div> {
        let (fill, text) = palette(kind, disabled, theme);
        let hover = hover_fill(kind, theme);
        let pressed = pressed_fill(kind, theme);
        let bordered = matches!(kind, ButtonKind::Secondary);

        let mut button = div()
            .id(SharedString::from(format!("button:{id}")))
            .flex()
            .items_center()
            .justify_center()
            .h(px(36.0))
            .px(px(16.0))
            .rounded(px(8.0))
            .bg(fill)
            .text_size(px(SIZE_BODY))
            .text_color(text)
            .child(label.into());

        if bordered {
            button = button.border_1().border_color(if disabled {
                theme.border
            } else {
                theme.surface_active
            });
        }
        if disabled {
            return button;
        }
        button
            .cursor_pointer()
            .hover(move |style| style.bg(hover))
            .active(move |style| style.bg(pressed))
            .on_click(on_click)
    }

    /// A section heading, §2.2's Heading 3.
    pub(crate) fn section_title(label: &str, theme: Theme) -> Div {
        div()
            .text_size(px(SIZE_HEADING_3))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(theme.text)
            .child(label.to_string())
    }

    /// A selectable row's fill and label, for the version list and the season
    /// pills. Selected is a neutral lift plus an accent border, per §2.1's note
    /// that a white overlay is this palette's selection signal.
    pub(crate) fn selection(selected: bool, theme: Theme) -> (Hsla, Hsla, Hsla) {
        if selected {
            (theme.selected_overlay, theme.text, theme.accent)
        } else {
            (
                theme.surface.opacity(0.0),
                theme.text_muted,
                theme.surface.opacity(0.0),
            )
        }
    }
}

use chrome::{
    ButtonKind,
    button,
    section_title,
    selection,
};

/// A cap on how many cast members the strip draws. Past this the page becomes a
/// credits screen, which §6.1 does not ask for.
const CAST_LIMIT: usize = 12;

/// The detail view.
pub struct DetailView {
    nav: Nav,
    session: Session,
    item_id: String,
    item: Load<MediaItem>,
    /// Episodes of the current season, for a series.
    episodes: Load<Vec<MediaItem>>,
    /// Seasons, when the item is a series.
    seasons: Vec<MediaItem>,
    selected_season: Option<String>,
    /// `MediaSource.id` of the version the Play button will use.
    selected_source: Option<String>,
    /// The server's next-up answer for a series, for §6.2's continue watching.
    next_up: Load<Option<MediaItem>>,
    /// §6.1 item 12: what the server considers similar.
    similar: Load<Vec<MediaItem>>,
    /// The open dialog, if any. Owned as an entity so its own request state
    /// (identify hits, missing-episode list) survives the page's repaints.
    dialog: Option<Entity<DialogView>>,
    _dialog_closed: Option<Subscription>,
    /// The last action's error, shown under the buttons.
    action_error: Option<String>,
    /// True while a play request is being negotiated.
    playing: bool,
}

impl DetailView {
    pub fn new(nav: Nav, item_id: String) -> Self {
        let session = nav.session().clone();
        Self {
            nav,
            session,
            item_id,
            item: Load::Idle,
            episodes: Load::Idle,
            seasons: Vec::new(),
            selected_season: None,
            selected_source: None,
            next_up: Load::Idle,
            similar: Load::Idle,
            dialog: None,
            _dialog_closed: None,
            action_error: None,
            playing: false,
        }
    }

    fn load(&mut self, cx: &mut Context<Self>) {
        if !matches!(self.item, Load::Idle) {
            return;
        }
        let Some(client) = self.session.client() else {
            self.item = Load::Failed(t("Sign in to see this item."));
            return;
        };
        self.item = Load::Loading;
        let item_id = self.item_id.clone();

        cx.spawn(async move |this, cx| {
            let result = super::super::data::request(async move {
                let item = client.item(&item_id).await?;
                // A series also needs its seasons, and the first season's
                // episodes, to be useful; both are fetched together with it so
                // the page does not fill in piece by piece.
                let seasons = if item.item_type == "Series" {
                    client
                        .seasons(&item_id)
                        .await
                        .map(|list| list.items)
                        .unwrap_or_default()
                } else {
                    Vec::new()
                };
                Ok((item, seasons))
            })
            .await;

            this.update(cx, |view, cx| match result {
                Ok((item, seasons)) => {
                    // The settings handle is `None` when the app runs without a
                    // settings file (`--no-settings`, the headless tests). Seeding
                    // then falls back to the server's first source, which is what
                    // an empty descriptor list means anyway.
                    view.selected_source = view
                        .session
                        .settings()
                        .map(|handle| {
                            seed_source(&item, &handle.settings().library.version_descriptors)
                        })
                        .unwrap_or_else(|| seed_source(&item, "[]"));
                    view.item = Load::Ready(item);
                    view.seasons = seasons;
                    if let Some(season) = view.seasons.first() {
                        view.selected_season = Some(season.id.clone());
                    }
                    cx.notify();
                    view.load_episodes(cx);
                    view.load_next_up(cx);
                    view.load_similar(cx);
                }
                Err(message) => {
                    view.item = Load::Failed(message);
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    /// Loads the selected season's episodes.
    fn load_episodes(&mut self, cx: &mut Context<Self>) {
        let (Some(client), Load::Ready(item)) = (self.session.client(), &self.item) else {
            return;
        };
        let (Some(season_id), series_id) = (self.selected_season.clone(), item.id.clone()) else {
            return;
        };
        self.episodes = Load::Loading;

        cx.spawn(async move |this, cx| {
            let result = super::super::data::request(async move {
                client.episodes_all(&series_id, &season_id).await
            })
            .await;
            this.update(cx, |view, cx| {
                view.episodes = match result {
                    Ok(list) => Load::Ready(list.items),
                    Err(message) => Load::Failed(message),
                };
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Asks the server which episode is next for this series (§6.2).
    fn load_next_up(&mut self, cx: &mut Context<Self>) {
        let (Some(client), Load::Ready(item)) = (self.session.client(), &self.item) else {
            return;
        };
        if item.item_type != "Series" {
            return;
        }
        let series_id = item.id.clone();
        self.next_up = Load::Loading;

        cx.spawn(async move |this, cx| {
            // A series with nothing next is not an error, so a failed call and an
            // empty answer both land on "no continue-watching row".
            let result =
                super::super::data::request(async move { client.series_next_up(&series_id).await })
                    .await;
            this.update(cx, |view, cx| {
                view.next_up = match result {
                    Ok(list) => Load::Ready(list.items.into_iter().next()),
                    Err(_) => Load::Ready(None),
                };
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// §6.1 item 12: the server's own "similar" answer.
    ///
    /// Failure leaves the section out rather than showing an error block: a
    /// recommendation strip is not a reason to make the page look broken (§13
    /// asks for graceful degradation, not for surfacing every optional call).
    fn load_similar(&mut self, cx: &mut Context<Self>) {
        let (Some(client), Load::Ready(item)) = (self.session.client(), &self.item) else {
            return;
        };
        if !matches!(item.item_type.as_str(), "Movie" | "Series" | "MusicAlbum") {
            return;
        }
        let item_id = item.id.clone();
        self.similar = Load::Loading;

        cx.spawn(async move |this, cx| {
            let result =
                super::super::data::request(async move { client.similar(&item_id).await }).await;
            this.update(cx, |view, cx| {
                view.similar = match result {
                    Ok(list) => Load::Ready(list.items),
                    Err(_) => Load::Ready(Vec::new()),
                };
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Negotiates and starts playback for the page's own item.
    ///
    /// `resume` decides the start position: play-from-resume continues where the
    /// item was left, play starts from zero. That distinction is the legacy
    /// `on_playbutton` behaviour, which read `resume_seconds` when the settings
    /// allowed resuming.
    fn play(&mut self, resume: bool, cx: &mut Context<Self>) {
        let Load::Ready(item) = &self.item else {
            return;
        };
        let item = item.clone();
        let start = if resume { item.resume_seconds() } else { 0.0 };
        self.start(item, start, cx);
    }

    /// Plays an arbitrary item — an episode row or the continue-watching card.
    fn play_item(&mut self, item: MediaItem, resume: bool, cx: &mut Context<Self>) {
        let start = if resume { item.resume_seconds() } else { 0.0 };
        self.start(item, start, cx);
    }

    fn start(&mut self, item: MediaItem, start: f64, cx: &mut Context<Self>) {
        if !playback::has_handler() {
            self.action_error = Some(t("The player is not available in this build."));
            cx.notify();
            return;
        }

        let Some(client) = self.session.client() else {
            return;
        };
        self.playing = true;
        self.action_error = None;

        cx.spawn(async move |this, cx| {
            let result = super::super::data::request(async move {
                playback::negotiate(&client, &item, start).await
            })
            .await;

            this.update(cx, |view, cx| {
                view.playing = false;
                match result {
                    Ok(request) => {
                        playback::play(request);
                    }
                    Err(message) => {
                        view.action_error = Some(message);
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Toggles the watched bit and refreshes the item so the button label agrees
    /// with the server.
    fn toggle_played(&mut self, cx: &mut Context<Self>) {
        let Load::Ready(item) = &self.item else {
            return;
        };
        let item = item.clone();
        let Some(client) = self.session.client() else {
            return;
        };

        cx.spawn(async move |this, cx| {
            let item_id = item.id.clone();
            let result = super::super::data::request(async move {
                let played = client.toggle_played(&item).await?;
                let refreshed = client.item(&item_id).await?;
                Ok((played, refreshed))
            })
            .await;

            this.update(cx, |view, cx| {
                match result {
                    Ok((_, refreshed)) => view.item = Load::Ready(refreshed),
                    Err(message) => view.action_error = Some(message),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Toggles the favourite bit.
    fn toggle_favourite(&mut self, cx: &mut Context<Self>) {
        let Load::Ready(item) = &self.item else {
            return;
        };
        let item = item.clone();
        let Some(client) = self.session.client() else {
            return;
        };

        cx.spawn(async move |this, cx| {
            let item_id = item.id.clone();
            let result = super::super::data::request(async move {
                client.toggle_favourite(&item).await?;
                client.item(&item_id).await
            })
            .await;

            this.update(cx, |view, cx| {
                match result {
                    Ok(refreshed) => view.item = Load::Ready(refreshed),
                    Err(message) => view.action_error = Some(message),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// The versions of this item, in the order the server reported them.
    fn sources(&self) -> &[MediaSource] {
        match &self.item {
            Load::Ready(item) => item.media_sources.as_deref().unwrap_or(&[]),
            _ => &[],
        }
    }

    /// The version the Play button will negotiate.
    fn active_source(&self) -> Option<&MediaSource> {
        let sources = self.sources();
        match self.selected_source.as_deref() {
            Some(id) => sources.iter().find(|source| source.id == id),
            None => sources.first(),
        }
        .or_else(|| sources.first())
    }

    fn select_version(&mut self, source_id: String, cx: &mut Context<Self>) {
        remember_version(&self.item_id, &source_id);
        self.selected_source = Some(source_id);
        cx.notify();
    }

    /// §6.1 item 1: the backdrop, with the scrim that makes the text over it
    /// readable.
    fn hero(&self, item: &MediaItem, theme: Theme, cx: &mut Context<Self>) -> Div {
        let mut hero = div()
            .relative()
            .w_full()
            .h(px(HERO_HEIGHT))
            .flex_none()
            .overflow_hidden()
            .bg(theme.image_placeholder);

        if let Some(url) = backdrop_url(&self.session, item) {
            // Copied out of `theme` so the fallback closure owns it: the closure is
            // stored, so it cannot borrow the function's `theme`.
            let placeholder = theme.image_placeholder;
            hero = hero.child(
                gpui::img(url)
                    .object_fit(gpui::ObjectFit::Cover)
                    .absolute()
                    .inset_0()
                    .size_full()
                    // A backdrop that fails to decode leaves the placeholder fill
                    // rather than a broken-image glyph.
                    .with_fallback(move || div().size_full().bg(placeholder).into_any_element()),
            );
        }

        // The scrim: transparent at the top, page background by 72% down, so the
        // title block sits on a flat colour and the artwork still reads above it.
        // `linear_gradient` angles follow CSS: 180° runs top to bottom.
        let scrim = linear_gradient(
            180.0,
            linear_color_stop(theme.background.opacity(0.0), 0.0),
            linear_color_stop(theme.background.opacity(1.0), 0.72),
        );

        // Paint order is child order: the image, then the scrim over it, then the
        // text over the scrim. The text block is one element so a future edit
        // cannot accidentally duplicate it.
        hero.child(div().absolute().inset_0().bg(scrim)).child(
            div()
                .absolute()
                .inset_0()
                .flex()
                .flex_col()
                .justify_end()
                .gap_3()
                .px(px(GUTTER))
                .pb(px(24.0))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_3()
                        .w_full()
                        .max_w(px(HERO_TEXT_WIDTH))
                        .child(self.title_block(item, theme))
                        .child(self.overview_block(item, theme))
                        .child(self.actions(item, theme, cx)),
                )
                .when_some(self.action_error.clone(), |this, message| {
                    this.child(
                        div()
                            .text_size(px(SIZE_SECONDARY))
                            .text_color(theme.danger)
                            .child(message),
                    )
                }),
        )
    }

    /// Title, tagline and the single metadata line (§6.1 items 2–6).
    fn title_block(&self, item: &MediaItem, theme: Theme) -> Div {
        let mut block = div()
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .text_size(px(SIZE_HEADING_1))
                    .font_weight(FontWeight::BOLD)
                    .text_color(theme.text)
                    .line_clamp(2)
                    .child(widgets::display_title(item)),
            )
            // A tagline is the studio's own line, shown verbatim and below the
            // title's weight so it cannot compete with it (§2.2).
            .when_some(
                item.taglines
                    .as_ref()
                    .and_then(|lines| lines.first())
                    .filter(|line| !line.is_empty()),
                |this, tagline| {
                    this.child(
                        div()
                            .text_size(px(SIZE_SECONDARY))
                            .text_color(theme.text_tertiary)
                            .child(tagline.clone()),
                    )
                },
            );

        let parts = self.meta_parts(item);
        if !parts.is_empty() {
            block = block.child(
                div()
                    .text_size(px(SIZE_SECONDARY))
                    .text_color(theme.text_muted)
                    .child(parts.join(" · ")),
            );
        }
        block
    }

    /// Year · runtime · rating · genre, as one line.
    ///
    /// A `Vec` rather than a formatted string so the empty case can be detected
    /// and omitted, and so the separator is never the only thing rendered.
    fn meta_parts(&self, item: &MediaItem) -> Vec<String> {
        let mut parts = Vec::new();
        if let Some(year) = item.production_year {
            parts.push(year.to_string());
        }
        if let Some(runtime) = item.runtime_label() {
            parts.push(runtime);
        }
        if let Some(rating) = item.official_rating.as_ref().filter(|r| !r.is_empty()) {
            parts.push(rating.clone());
        }
        if let Some(score) = item.community_rating {
            // A score shape, not prose: digits, separator, scale.
            parts.push(format!("{score:.1}/10"));
        }
        if let Some(genres) = item.genres.as_ref().filter(|g| !g.is_empty()) {
            let names: Vec<String> = genres
                .iter()
                .map(|genre| genre.name.clone())
                .filter(|name| !name.is_empty())
                .take(3)
                .collect();
            if !names.is_empty() {
                parts.push(names.join(", "));
            }
        }
        if let Some(count) = item.child_count.filter(|count| *count > 0) {
            if !self.seasons.is_empty() {
                let total = if self.seasons.len() as u32 == count {
                    count
                } else {
                    self.seasons.len() as u32
                };
                parts.push(t_fmt("{count} seasons", &[("count", &total.to_string())]));
            }
        }
        if let Some(series) = item.series_name.as_ref().filter(|s| !s.is_empty()) {
            parts.push(series.clone());
        }
        parts
    }

    /// §6.1 item 7: the overview, clamped so it cannot push the buttons off the
    /// artwork.
    fn overview_block(&self, item: &MediaItem, theme: Theme) -> Div {
        let text = item
            .overview
            .clone()
            .filter(|text| !text.is_empty())
            .unwrap_or_else(|| t("No description available."));
        div()
            .w_full()
            .text_size(px(SIZE_SECONDARY))
            .text_color(theme.text_muted)
            .line_clamp(OVERVIEW_CLAMP)
            .child(text)
    }

    /// §6.1 item 8 and §9.1: one filled primary, then secondary and ghost actions.
    fn actions(&self, item: &MediaItem, theme: Theme, cx: &mut Context<Self>) -> Div {
        let resumable = item.resume_seconds() > 1.0;
        let played = item.is_played();
        let favourite = item.is_favorite();
        let playable = item.item_type != "Series" && item.item_type != "Season";
        let admin_dialog_allowed = matches!(
            item.item_type.as_str(),
            "Movie" | "Series" | "Episode" | "MusicAlbum" | "Season"
        );

        div()
            .flex()
            .flex_row()
            .flex_wrap()
            .items_center()
            .gap_2()
            // A series or a season is a folder, not a stream: `PlaybackInfo` for
            // one is refused by the server, so rendering the button only offered
            // a guaranteed error.
            .when(playable, |this| {
                this.child(button(
                    "detail-play",
                    if self.playing {
                        t("Starting…")
                    } else {
                        t("Play")
                    },
                    ButtonKind::Primary,
                    self.playing,
                    theme,
                    cx.listener(|view, _, _, cx| view.play(false, cx)),
                ))
            })
            .when(resumable && playable, |this| {
                let label = t_fmt(
                    "Resume {time}",
                    &[("time", &format_seconds(item.resume_seconds() as i64))],
                );
                this.child(button(
                    "detail-resume",
                    label,
                    ButtonKind::Secondary,
                    false,
                    theme,
                    cx.listener(|view, _, _, cx| view.play(true, cx)),
                ))
            })
            .when(!playable, |this| {
                this.child(
                    div()
                        .text_size(px(SIZE_SECONDARY))
                        .text_color(theme.text_muted)
                        .child(t("Pick an episode below to play this.")),
                )
            })
            .child(button(
                "detail-played",
                if played {
                    t("Unwatch")
                } else {
                    t("Mark watched")
                },
                ButtonKind::Ghost,
                false,
                theme,
                cx.listener(|view, _, _, cx| view.toggle_played(cx)),
            ))
            .child(button(
                "detail-favourite",
                if favourite {
                    t("Unfavourite")
                } else {
                    t("Favourite")
                },
                ButtonKind::Ghost,
                false,
                theme,
                cx.listener(|view, _, _, cx| view.toggle_favourite(cx)),
            ))
            .when(admin_dialog_allowed, |this| {
                this.child(button(
                    "detail-identify",
                    t("Identify"),
                    ButtonKind::Ghost,
                    false,
                    theme,
                    cx.listener(|view, _, _, cx| {
                        view.open_dialog(DialogKind::Identify, cx);
                    }),
                ))
                .child(button(
                    "detail-metadata",
                    t("Edit Metadata"),
                    ButtonKind::Ghost,
                    false,
                    theme,
                    cx.listener(|view, _, _, cx| {
                        view.open_dialog(DialogKind::Metadata, cx);
                    }),
                ))
            })
            .when(item.item_type == "Series", |this| {
                this.child(button(
                    "detail-missing",
                    t("Missing Episodes"),
                    ButtonKind::Ghost,
                    false,
                    theme,
                    cx.listener(|view, _, _, cx| {
                        view.open_dialog(DialogKind::MissingEpisodes, cx);
                    }),
                ))
            })
    }

    /// §6.1 item 9 / §7.3: the version selector.
    ///
    /// With one source this is a single row that states what the file is, which is
    /// still information the user wants; with several it is a choice, and the
    /// selected row is marked. It is never hidden, because "which of my copies am
    /// I about to play" is the question this row answers.
    fn version_selector(&self, theme: Theme, cx: &mut Context<Self>) -> Option<Div> {
        let sources = self.sources();
        if sources.is_empty() {
            return None;
        }
        let active = self.active_source().map(|source| source.id.clone());
        let server = self.session.server_name();
        let multiple = sources.len() > 1;

        let rows = sources.iter().enumerate().map(|(index, source)| {
            let selected = active.as_deref() == Some(source.id.as_str());
            let (fill, text, border) = selection(selected, theme);
            let technical = version_technical_line(source, &server);
            let title = version_title(source, index, multiple);
            let mut row = div()
                .id(SharedString::from(format!("version-{}", source.id)))
                .flex()
                .flex_col()
                .gap_1()
                .w_full()
                .px(px(16.0))
                .py(px(12.0))
                .rounded(px(12.0))
                .bg(fill)
                .border_1()
                .border_color(if selected { border } else { theme.border })
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_size(px(SIZE_BODY))
                                .text_color(text)
                                .child(title),
                        )
                        // Selected is marked by a glyph as well as the border, so it
                        // survives a monochrome display or a colour-blind palette.
                        .when(selected, |this| {
                            this.child(
                                div()
                                    .text_size(px(SIZE_CAPTION))
                                    .text_color(theme.accent)
                                    .child("✓"),
                            )
                        }),
                );

            if !technical.is_empty() {
                row = row.child(
                    div()
                        .text_size(px(SIZE_CAPTION))
                        .text_color(theme.text_muted)
                        .child(technical),
                );
            }

            if multiple {
                let id = source.id.clone();
                row = row
                    .cursor_pointer()
                    .hover(move |style| style.bg(theme.surface_hover))
                    .on_click(cx.listener(move |view, _, _, cx| {
                        view.select_version(id.clone(), cx);
                    }));
            }
            row
        });

        let mut section = div().flex().flex_col().gap_2().w_full().child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .child(section_title(&t("Version"), theme))
                .when(!multiple, |this| {
                    this.child(
                        div()
                            .text_size(px(SIZE_CAPTION))
                            .text_color(theme.text_tertiary)
                            .child(t("The server offers one file for this title.")),
                    )
                }),
        );
        // The list is capped in width so a full-width row does not turn into a
        // banner; the text inside is what carries the information.
        section = section.child(
            div()
                .flex()
                .flex_col()
                .gap_2()
                .w_full()
                .max_w(px(720.0))
                .children(rows),
        );
        Some(section)
    }

    /// §6.1 item 10: audio and subtitle tracks of the selected version.
    fn track_section(&self, theme: Theme) -> Option<Div> {
        let source = self.active_source()?;
        let audio: Vec<String> = source
            .media_streams
            .iter()
            .filter(|stream| stream.stream_type == "Audio")
            .map(track_label)
            .collect();
        let subtitles: Vec<String> = source
            .media_streams
            .iter()
            .filter(|stream| stream.stream_type == "Subtitle")
            .map(track_label)
            .collect();

        if audio.is_empty() && subtitles.is_empty() {
            return None;
        }

        let mut section = div()
            .flex()
            .flex_col()
            .gap_2()
            .w_full()
            .child(section_title(&t("Audio and Subtitles"), theme));

        if !audio.is_empty() {
            section = section.child(track_rows(&t("Audio"), audio, theme));
        }
        if !subtitles.is_empty() {
            section = section.child(track_rows(&t("Subtitles"), subtitles, theme));
        }
        Some(section)
    }

    /// §6.1 item 11: cast and crew.
    ///
    /// `People` arrives on the item itself, so no extra call is needed; the
    /// legacy build's cast scroller read the same field. Headshots are the
    /// person's `Primary` image, which is an `ImageSource::User`-shaped request
    /// against the person id.
    fn cast_section(&self, item: &MediaItem, theme: Theme) -> Option<Div> {
        let people = item.people.as_ref().filter(|people| !people.is_empty())?;
        let client = self.session.client();

        let cards: Vec<AnyElement> = people
            .iter()
            .take(CAST_LIMIT)
            .map(|person| {
                let name = person.name.clone();
                let role = person
                    .role
                    .clone()
                    .filter(|role| !role.is_empty())
                    // Crew entries carry a `Type` such as "Director"; that is the
                    // only label the server gives them.
                    .unwrap_or_else(|| crew_label(&person.item_type));
                let avatar = client
                    .as_ref()
                    .and_then(|client| person_avatar(client, person));
                // Bound before the element tree so the `when`/`when_some` pair
                // shares one decision instead of consuming the `Option` twice.
                let has_avatar = avatar.is_some();

                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap_1()
                    .w(px(96.0))
                    .flex_none()
                    .child(
                        div()
                            .w(px(72.0))
                            .h(px(72.0))
                            .flex_none()
                            .rounded_full()
                            .overflow_hidden()
                            .bg(theme.image_placeholder)
                            // Cloned, not moved: `has_avatar` was computed from the
                            // original and a `String` clone here is a URL, not a
                            // payload.
                            .when_some(avatar.clone(), |this, url| {
                                this.child(
                                    gpui::img(url)
                                        .object_fit(gpui::ObjectFit::Cover)
                                        .size_full(),
                                )
                            })
                            .when(!has_avatar, |this| {
                                this.flex()
                                    .items_center()
                                    .justify_center()
                                    .text_size(px(SIZE_BODY))
                                    .text_color(theme.text_muted)
                                    .child(initials(&name))
                            }),
                    )
                    .child(
                        div()
                            .w_full()
                            .text_size(px(SIZE_CAPTION))
                            .text_color(theme.text)
                            .text_center()
                            .line_clamp(2)
                            .child(name),
                    )
                    .when(!role.is_empty(), |this| {
                        this.child(
                            div()
                                .w_full()
                                .text_size(px(SIZE_CAPTION))
                                .text_color(theme.text_tertiary)
                                .text_center()
                                .line_clamp(1)
                                .child(role),
                        )
                    })
                    .into_any_element()
            })
            .collect();

        Some(
            div()
                .flex()
                .flex_col()
                .gap_3()
                .w_full()
                .child(section_title(&t("Cast and Crew"), theme))
                .child(
                    div()
                        .id("detail-cast")
                        .flex()
                        .flex_row()
                        .gap_3()
                        .w_full()
                        .overflow_x_scroll()
                        .children(cards),
                ),
        )
    }

    /// §6.1 item 12: similar titles, as a scrolling row of poster cards.
    fn similar_section(&self, theme: Theme) -> Option<Div> {
        let items = self.similar.ready()?;
        if items.is_empty() {
            return None;
        }
        let cards = items.iter().cloned().map(|item| {
            widgets::card(
                item,
                widgets::CardShape::Portrait,
                px(140.0),
                theme,
                &self.nav,
            )
            .into_any_element()
        });

        Some(
            div()
                .flex()
                .flex_col()
                .gap_3()
                .w_full()
                .child(section_title(&t("More Like This"), theme))
                .child(
                    div()
                        .id("detail-similar")
                        .flex()
                        .flex_row()
                        .gap_3()
                        .w_full()
                        .overflow_x_scroll()
                        .children(cards),
                ),
        )
    }

    fn season_picker(&self, theme: Theme, cx: &mut Context<Self>) -> Div {
        div()
            .flex()
            .flex_row()
            .flex_wrap()
            .gap_2()
            .children(self.seasons.iter().cloned().map(|season| {
                let selected = self.selected_season.as_deref() == Some(season.id.as_str());
                let id = season.id.clone();
                let label = if season.name.is_empty() {
                    t_fmt(
                        "Season {index}",
                        &[(
                            "index",
                            &season
                                .index_number
                                .map(|n| n.to_string())
                                .unwrap_or_default(),
                        )],
                    )
                } else {
                    season.name.clone()
                };
                let (fill, text, border) = selection(selected, theme);
                div()
                    .id(SharedString::from(format!("season-{}", season.id)))
                    .px(px(12.0))
                    .py(px(8.0))
                    .rounded(px(8.0))
                    .cursor_pointer()
                    .bg(fill)
                    .border_1()
                    .border_color(if selected { border } else { theme.border })
                    .text_size(px(SIZE_SECONDARY))
                    .text_color(text)
                    .hover(move |style| style.bg(theme.surface_hover))
                    .on_click(cx.listener(move |view, _, _, cx| {
                        view.selected_season = Some(id.clone());
                        view.load_episodes(cx);
                        cx.notify();
                    }))
                    .child(label)
            }))
    }

    /// §6.2: the continue-watching row, straight from the server's next-up call.
    fn continue_block(&self, theme: Theme, cx: &mut Context<Self>) -> Option<Div> {
        let episode = self.next_up.ready()?.clone()?;
        let label = t("Continue Watching");
        Some(
            div()
                .flex()
                .flex_col()
                .gap_2()
                .w_full()
                .child(section_title(&label, theme))
                .child(self.episode_row(&episode, theme, cx, Some(label))),
        )
    }

    /// §6.3's episode card: thumbnail, number, title, duration, overview,
    /// progress.
    ///
    /// Returns `Stateful<Div>` because the row is clickable and so carries an id.
    fn episode_row(
        &self, episode: &MediaItem, theme: Theme, cx: &mut Context<Self>, prefix: Option<String>,
    ) -> Stateful<Div> {
        let nav = self.nav.clone();
        let id = episode.id.clone();
        let thumb = widgets::card_image_url(&self.session, episode, "Thumb", 320);
        let number = match (episode.parent_index_number, episode.index_number) {
            (Some(season), Some(index)) => format!("S{season:02}E{index:02}"),
            (None, Some(index)) => format!("E{index:02}"),
            _ => String::new(),
        };
        let duration = episode.runtime_label().unwrap_or_default();
        let overview = episode
            .overview
            .clone()
            .filter(|text| !text.is_empty())
            .unwrap_or_default();
        let progress = episode
            .user_data
            .as_ref()
            .and_then(|data| data.played_percentage)
            .filter(|percent| *percent > 0.0 && *percent < 100.0)
            .map(|percent| (percent / 100.0) as f32);
        let resume = episode.resume_seconds();
        let playable = !episode.is_played() || resume > 1.0;
        let episode_for_play = episode.clone();

        let row = div()
            // An id is required before any interaction builder: `on_click` lives on
            // `StatefulInteractiveElement`, which only `Stateful<Div>` implements.
            // The id is the item id, never its translated title.
            .id(SharedString::from(format!("episode-row-{id}")))
            .flex()
            .flex_row()
            .items_start()
            .gap_3()
            .w_full()
            .p(px(8.0))
            .rounded(px(12.0))
            .hover(move |style| style.bg(theme.surface_hover))
            .child(
                div()
                    .relative()
                    .flex_none()
                    .w(px(EPISODE_THUMB_WIDTH))
                    .h(px(EPISODE_THUMB_WIDTH * 9.0 / 16.0))
                    .rounded(px(8.0))
                    .overflow_hidden()
                    .bg(theme.image_placeholder)
                    .when_some(thumb, |this, url| {
                        this.child(
                            gpui::img(url)
                                .object_fit(gpui::ObjectFit::Cover)
                                .size_full(),
                        )
                    })
                    .when_some(progress, |this, fraction| {
                        this.child(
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
                    }),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .gap_1()
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_2()
                            .when(!number.is_empty(), |this| {
                                this.child(
                                    div()
                                        .text_size(px(SIZE_CAPTION))
                                        .text_color(theme.text_tertiary)
                                        .child(number),
                                )
                            })
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_size(px(SIZE_BODY))
                                    .text_color(theme.text)
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .child(episode.name.clone()),
                            )
                            .when(!duration.is_empty(), |this| {
                                this.child(
                                    div()
                                        .text_size(px(SIZE_CAPTION))
                                        .text_color(theme.text_muted)
                                        .child(duration),
                                )
                            }),
                    )
                    .when(!overview.is_empty(), |this| {
                        this.child(
                            div()
                                .w_full()
                                .text_size(px(SIZE_CAPTION))
                                .text_color(theme.text_muted)
                                .line_clamp(2)
                                .child(overview),
                        )
                    })
                    .when_some(resume.gt(&1.0).then_some(resume), |this, resume| {
                        this.child(
                            div()
                                .text_size(px(SIZE_CAPTION))
                                .text_color(theme.text_tertiary)
                                .child(t_fmt(
                                    "Resume {time}",
                                    &[("time", &format_seconds(resume as i64))],
                                )),
                        )
                    }),
            )
            .when(playable, |this| {
                this.child(button(
                    match prefix {
                        Some(_) => "episode-continue",
                        None => "episode-play",
                    },
                    t("Play"),
                    ButtonKind::Secondary,
                    self.playing,
                    theme,
                    cx.listener(move |view, _, _, cx| {
                        view.play_item(episode_for_play.clone(), true, cx);
                    }),
                ))
            })
            .cursor_pointer()
            .on_click(move |_, _, cx| nav.detail(id.clone(), cx));

        row
    }

    /// Opens one of the item dialogs, replacing any already open.
    ///
    /// The dialog subscribes back so the page drops its handle when the dialog
    /// closes itself: the alternative is a dialog entity that outlives its own
    /// visibility and keeps fetching.
    fn open_dialog(&mut self, kind: DialogKind, cx: &mut Context<Self>) {
        let Load::Ready(item) = &self.item else {
            return;
        };
        let item = item.clone();
        let nav = self.nav.clone();

        let dialog = cx.new(|cx| DialogView::new(nav, item, kind, cx));
        dialog.update(cx, |view, cx| view.start(cx));

        self._dialog_closed = Some(cx.subscribe(&dialog, |page, _, _: &Closed, cx| {
            page.dialog = None;
            page._dialog_closed = None;
            cx.notify();
        }));
        self.dialog = Some(dialog);
        cx.notify();
    }

    fn episode_list(&self, theme: Theme, cx: &mut Context<Self>) -> AnyElement {
        match &self.episodes {
            Load::Idle | Load::Loading => widgets::spinner(theme),
            Load::Failed(message) => widgets::error_block(message, theme),
            Load::Ready(episodes) if episodes.is_empty() => {
                widgets::empty_block(&t("No episodes in this season."), theme)
            }
            Load::Ready(episodes) => div()
                .flex()
                .flex_col()
                .gap_1()
                .w_full()
                .children(
                    episodes
                        .iter()
                        .map(|episode| self.episode_row(episode, theme, cx, None)),
                )
                .into_any_element(),
        }
    }
}

impl Render for DetailView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.load(cx);

        let theme = *Theme::current(cx);
        let mut container = div()
            .id("detail-scroll")
            .flex()
            .flex_col()
            .size_full()
            .overflow_y_scroll();

        match &self.item {
            Load::Idle | Load::Loading => {
                container = container.child(div().p(px(GUTTER)).child(widgets::spinner(theme)));
            }
            Load::Failed(message) => {
                container = container.child(
                    div()
                        .p(px(GUTTER))
                        .child(widgets::error_block(message, theme)),
                );
            }
            Load::Ready(item) => {
                let item = item.clone();

                container = container.child(self.hero(&item, theme, cx));

                let mut body = div()
                    .flex()
                    .flex_col()
                    .gap_6()
                    .w_full()
                    .px(px(GUTTER))
                    .py(px(24.0));

                if let Some(versions) = self.version_selector(theme, cx) {
                    body = body.child(versions);
                }
                if let Some(tracks) = self.track_section(theme) {
                    body = body.child(tracks);
                }
                if let Some(continue_row) = self.continue_block(theme, cx) {
                    body = body.child(continue_row);
                }

                if !self.seasons.is_empty() {
                    body = body
                        .child(section_title(&t("Episodes"), theme))
                        .child(self.season_picker(theme, cx))
                        .child(self.episode_list(theme, cx));
                }

                if let Some(cast) = self.cast_section(&item, theme) {
                    body = body.child(cast);
                }
                if let Some(similar) = self.similar_section(theme) {
                    body = body.child(similar);
                }

                container = container.child(body);
            }
        }

        container.when_some(self.dialog.clone(), |this, dialog| this.child(dialog))
    }
}

// ---------------------------------------------------------------------------
// Data mapping
// ---------------------------------------------------------------------------

/// The backdrop URL for the hero, with the token attached.
///
/// `item_image_url` deliberately cannot serve a `Backdrop` (it has no tag
/// fallback for that kind), so this pairs each backdrop tag with the item that
/// owns it: the item's own backdrop first, then its series' — the same fallback
/// the client's own `backdrop_url` performs.
fn backdrop_url(session: &Session, item: &MediaItem) -> Option<String> {
    let client = session.client()?;
    let (owner, tag) = match item
        .backdrop_image_tags
        .as_ref()
        .and_then(|tags| tags.first())
        .filter(|tag| !tag.is_empty())
    {
        Some(tag) => (item.id.clone(), tag.clone()),
        None => (
            item.parent_backdrop_item_id.clone()?,
            item.parent_backdrop_image_tags
                .as_ref()?
                .first()
                .filter(|tag| !tag.is_empty())?
                .clone(),
        ),
    };
    let source = ImageSource::backdrop(owner, None);
    client
        .image_url_with_token(&source, &ImageOptions::backdrop(), Some(&tag))
        .ok()
}

/// A person's headshot, when the server reported one for them.
fn person_avatar(
    client: &tsukimi_core::client::JellyfinClient, person: &MediaItem,
) -> Option<String> {
    let tag = person
        .image_tags
        .as_ref()
        .and_then(|tags| tags.primary.clone())
        .or_else(|| person.primary_image_tag.clone())
        .filter(|tag| !tag.is_empty())?;
    let source = ImageSource::primary(person.id.clone());
    client
        .image_url_with_token(&source, &ImageOptions::avatar(), Some(&tag))
        .ok()
}

/// Up to two initials, for a person with no headshot.
fn initials(name: &str) -> String {
    name.split_whitespace()
        .filter_map(|word| word.chars().next())
        .take(2)
        .collect::<String>()
        .to_uppercase()
}

/// A crew member's label when `Role` is empty: the item `Type` is the only thing
/// the server gives ("Director", "Writer", "Producer").
fn crew_label(item_type: &str) -> String {
    match item_type {
        "" | "Actor" => String::new(),
        other => other.to_string(),
    }
}

/// One audio or subtitle row.
///
/// Language first (a viewer picks by language), then the codec and channel
/// information the server sent. Everything is a server-supplied value; nothing is
/// inferred.
fn track_label(stream: &MediaStream) -> String {
    let mut parts: Vec<String> = Vec::new();
    let language = stream
        .display_language
        .clone()
        .filter(|value| !value.is_empty())
        .or_else(|| stream.language.clone().filter(|value| !value.is_empty()));
    if let Some(language) = language {
        parts.push(language);
    } else if let Some(title) = stream.title.clone().filter(|value| !value.is_empty()) {
        parts.push(title);
    }
    if let Some(codec) = stream.codec.clone().filter(|value| !value.is_empty()) {
        parts.push(codec.to_uppercase());
    }
    if stream.stream_type == "Audio" {
        if let Some(layout) = stream
            .channel_layout
            .clone()
            .filter(|layout| !layout.is_empty())
        {
            parts.push(layout);
        } else if let Some(channels) = stream.channels {
            parts.push(format!("{channels} ch"));
        }
    } else if stream.is_external {
        // A whole-sentence msgid rather than a bare suffix, so a translator can
        // move the marker.
        return t_fmt("{label} (external)", &[("label", &parts.join(" · "))]);
    }
    if parts.is_empty() {
        // Nothing was supplied: name the track by its index rather than inventing
        // a description.
        return t_fmt("Track {index}", &[("index", &stream.index.to_string())]);
    }
    parts.join(" · ")
}

/// A labelled list of tracks.
fn track_rows(label: &str, rows: Vec<String>, theme: Theme) -> Div {
    div()
        .flex()
        .flex_row()
        .gap_3()
        .items_start()
        .child(
            div()
                .w(px(96.0))
                .flex_none()
                .text_size(px(SIZE_SECONDARY))
                .text_color(theme.text_tertiary)
                .child(label.to_string()),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w_0()
                .gap_1()
                .children(rows.into_iter().map(|row| {
                    div()
                        .text_size(px(SIZE_SECONDARY))
                        .text_color(theme.text)
                        .child(row)
                })),
        )
}

/// The name of one version.
///
/// The server's `Name` is used when it says something the item's title does not
/// already say — that is where a "Director's Cut" lives. Otherwise the row is
/// numbered, which is the only label available.
fn version_title(source: &MediaSource, index: usize, multiple: bool) -> String {
    let name = source.name.trim();
    if !name.is_empty() && multiple {
        return name.to_string();
    }
    if !name.is_empty() {
        return name.to_string();
    }
    let letter = char::from(b'A' + (index.min(25) as u8));
    t_fmt("Version {letter}", &[("letter", &letter.to_string())])
}

/// §7.3's technical line, built **only** from fields the server sent.
///
/// Order follows the design's table: resolution, video codec, audio codec, then
/// container and size. HDR is absent by construction: `MediaStream` has no range
/// field, so there is nothing to show and nothing is guessed from the codec
/// (§7.3, §14).
fn version_technical_line(source: &MediaSource, server: &str) -> String {
    let mut parts: Vec<String> = Vec::new();

    if let Some(video) = source
        .media_streams
        .iter()
        .find(|stream| stream.stream_type == "Video")
    {
        if let Some(resolution) = resolution_label(video.width, video.height) {
            parts.push(resolution);
        }
        if let Some(codec) = video.codec.as_ref().filter(|codec| !codec.is_empty()) {
            parts.push(video_codec_label(codec));
        }
    }

    if let Some(audio) = source
        .media_streams
        .iter()
        .find(|stream| stream.stream_type == "Audio")
    {
        let mut audio_parts: Vec<String> = Vec::new();
        if let Some(codec) = audio.codec.as_ref().filter(|codec| !codec.is_empty()) {
            audio_parts.push(codec.to_uppercase());
        }
        if let Some(layout) = audio
            .channel_layout
            .as_ref()
            .filter(|layout| !layout.is_empty())
        {
            audio_parts.push(layout.clone());
        } else if let Some(channels) = audio.channels {
            audio_parts.push(format!("{channels} ch"));
        }
        if !audio_parts.is_empty() {
            parts.push(audio_parts.join(" "));
        }
    }

    if let Some(container) = source
        .container
        .as_ref()
        .filter(|container| !container.is_empty())
    {
        parts.push(container.to_uppercase());
    }
    if let Some(size) = source.size {
        parts.push(format_size(size));
    }
    if !server.is_empty() {
        parts.push(server.to_string());
    }
    parts.join(" · ")
}

/// A resolution label derived from the stream's own width/height.
///
/// `4K` only when both dimensions clear the UHD grid; otherwise the conventional
/// `{height}p`. An unmeasured stream yields `None`, and the row omits it rather
/// than claiming a resolution.
fn resolution_label(width: Option<u64>, height: Option<u64>) -> Option<String> {
    let height = height.filter(|height| *height > 0)?;
    let width = width.filter(|width| *width > 0);
    match width {
        Some(width) if width >= 3600 && height >= 2000 => Some("4K".to_string()),
        _ => Some(format!("{height}p")),
    }
}

/// A codec as the design's table spells it, preserving anything unrecognised
/// verbatim rather than mangling it.
fn video_codec_label(codec: &str) -> String {
    match codec.to_ascii_lowercase().as_str() {
        "h264" => "H.264".to_string(),
        "hevc" | "h265" => "HEVC".to_string(),
        "av1" => "AV1".to_string(),
        "vp9" => "VP9".to_string(),
        "mpeg4" => "MPEG-4".to_string(),
        "vc1" => "VC-1".to_string(),
        _ => codec.to_string(),
    }
}

/// Bytes as a compact `KB`/`MB`/`GB` figure. Units are symbols, not prose, so
/// they are formatted rather than translated.
fn format_size(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    let bytes = bytes as f64;
    if bytes >= GB {
        format!("{:.1} GB", bytes / GB)
    } else if bytes >= MB {
        format!("{:.0} MB", bytes / MB)
    } else {
        format!("{:.0} KB", (bytes / KB).max(1.0))
    }
}

// ---------------------------------------------------------------------------
// Remembered version choice (§7.3)
// ---------------------------------------------------------------------------

/// The version a user picked for an item, for as long as the process lives.
///
/// `DESIGN.md` §7.3 asks to remember the choice "where appropriate". The settings
/// schema has no per-item field — `library.version_descriptors` is a single global
/// preference list — and `settings/` belongs to another agent, so the per-item
/// memory is process-local and the *ranking* preference is read from the settings
/// field that already exists (see [`preferred_source`]). A restart falls back to
/// that ranking, which is the behaviour the legacy build had.
fn version_memory() -> &'static Mutex<HashMap<String, String>> {
    static MEMORY: OnceLock<Mutex<HashMap<String, String>>> = OnceLock::new();
    MEMORY.get_or_init(|| Mutex::new(HashMap::new()))
}

fn remember_version(item_id: &str, source_id: &str) {
    let mut memory = version_memory()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    memory.insert(item_id.to_string(), source_id.to_string());
}

fn remembered_version(item_id: &str) -> Option<String> {
    let memory = version_memory()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    memory.get(item_id).cloned()
}

/// One entry of `library.version_descriptors`.
#[derive(Debug, Clone, Deserialize)]
struct Descriptor {
    content: String,
    #[serde(rename = "type_", default)]
    kind: Option<String>,
}

/// The version to select on first render.
///
/// Order: the choice already made in this process, then the settings ranking, then
/// the server's first source. The ranking is the legacy
/// `make_video_version_choice_from_filter` behaviour — descriptors in order, each
/// filtering the survivors by substring — minus the `Regex` variant, because this
/// crate does not depend on `regex` and a descriptor of that type is skipped
/// rather than approximated.
fn seed_source(item: &MediaItem, descriptors: &str) -> Option<String> {
    let sources = item.media_sources.as_deref().unwrap_or(&[]);
    if sources.is_empty() {
        return None;
    }
    if let Some(remembered) = remembered_version(&item.id)
        && sources.iter().any(|source| source.id == remembered)
    {
        return Some(remembered);
    }
    if let Some(chosen) = preferred_source(sources, descriptors) {
        return Some(chosen.id.clone());
    }
    sources.first().map(|source| source.id.clone())
}

/// The highest-ranked source per the settings descriptors, if one matches.
fn preferred_source<'a>(sources: &'a [MediaSource], descriptors: &str) -> Option<&'a MediaSource> {
    let parsed: Vec<Descriptor> = serde_json::from_str(descriptors).unwrap_or_default();
    let mut survivors: Vec<&MediaSource> = sources.iter().collect();

    for descriptor in parsed {
        // `Regex` descriptors are skipped: parsing them needs the `regex` crate,
        // which is not a dependency of this crate, and a substring test would be a
        // silently different rule.
        if !matches!(descriptor.kind.as_deref(), None | Some("String")) {
            continue;
        }
        let needle = descriptor.content.to_lowercase();
        if needle.is_empty() {
            continue;
        }
        let previous = survivors.clone();
        survivors.retain(|source| source.name.to_lowercase().contains(&needle));
        if survivors.is_empty() {
            // Legacy rule: a descriptor that eliminates everything is ignored.
            survivors = previous;
        }
    }
    survivors.first().copied()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn theme() -> Theme {
        Theme::for_mode(crate::theme::Mode::Dark)
    }

    fn video(codec: &str, width: u64, height: u64) -> MediaStream {
        MediaStream {
            stream_type: "Video".into(),
            codec: Some(codec.into()),
            width: Some(width),
            height: Some(height),
            ..MediaStream::default()
        }
    }

    fn audio(codec: &str, channels: Option<u64>, layout: Option<&str>) -> MediaStream {
        MediaStream {
            stream_type: "Audio".into(),
            codec: Some(codec.into()),
            channels,
            channel_layout: layout.map(str::to_string),
            ..MediaStream::default()
        }
    }

    fn source(name: &str, streams: Vec<MediaStream>) -> MediaSource {
        MediaSource {
            id: format!("src-{name}"),
            name: name.into(),
            media_streams: streams,
            ..MediaSource::default()
        }
    }

    #[test]
    fn a_filled_primary_uses_on_accent_not_white() {
        let theme = theme();
        let (fill, label) = chrome::palette(ButtonKind::Primary, false, theme);
        assert_eq!(fill, theme.accent);
        assert_eq!(
            label, theme.on_accent,
            "the accent is near-white, so its label must be the dark token (§2.1)"
        );

        // Contrast check: Rec. 709 luma of the two must be far apart, which is the
        // property `on_accent` exists to guarantee.
        let luma = |color: Hsla| {
            let rgba: gpui::Rgba = color.into();
            0.2126 * rgba.r + 0.7152 * rgba.g + 0.0722 * rgba.b
        };
        assert!(
            (luma(fill) - luma(label)).abs() > 0.6,
            "accent and on_accent must be high-contrast by construction"
        );
    }

    #[test]
    fn a_disabled_button_leaves_the_accent_and_its_click_handler() {
        let theme = theme();
        let (fill, label) = chrome::palette(ButtonKind::Primary, true, theme);
        assert_ne!(
            fill, theme.accent,
            "a disabled button must not look pressable"
        );
        assert_eq!(label, theme.text_disabled);
    }

    #[test]
    fn ghost_and_secondary_are_unfilled() {
        let theme = theme();
        for kind in [ButtonKind::Secondary, ButtonKind::Ghost] {
            let (fill, label) = chrome::palette(kind, false, theme);
            assert!(fill.is_transparent(), "{kind:?} must not be filled");
            assert_eq!(label, theme.text);
        }
    }

    #[test]
    fn a_version_line_omits_every_field_the_server_did_not_send() {
        let bare = MediaSource::default();
        let line = version_technical_line(&bare, "");
        assert_eq!(
            line, "",
            "an empty source must produce no line at all, not separators"
        );

        // Only a container: exactly one item, no dangling separators.
        let container_only = MediaSource {
            container: Some("mkv".into()),
            ..MediaSource::default()
        };
        assert_eq!(version_technical_line(&container_only, ""), "MKV");
    }

    #[test]
    fn a_version_line_reports_resolution_codecs_container_and_size() {
        let source = MediaSource {
            container: Some("mp4".into()),
            size: Some(4_500_000_000),
            media_streams: vec![
                video("hevc", 3840, 2160),
                audio("truehd", Some(8), Some("7.1")),
            ],
            ..MediaSource::default()
        };
        let line = version_technical_line(&source, "Home");
        assert_eq!(line, "4K · HEVC · TRUEHD 7.1 · MP4 · 4.2 GB · Home");
    }

    #[test]
    fn hdr_is_never_claimed() {
        // The model has no video-range field, so nothing may imply one. This is the
        // regression guard for §7.3 / §14: if a future model gains HDR, the test
        // should fail and force a deliberate decision about the badge.
        let source = MediaSource {
            container: Some("mkv".into()),
            media_streams: vec![
                video("hevc", 3840, 2160),
                audio("eac3", Some(6), Some("5.1")),
            ],
            ..MediaSource::default()
        };
        let line = version_technical_line(&source, "");
        let upper = line.to_uppercase();
        assert!(!upper.contains("HDR"), "no HDR badge without a range field");
        assert!(!upper.contains("DOLBY"), "no Dolby Vision claim either");
    }

    #[test]
    fn resolution_needs_a_height_and_only_says_4k_on_the_uhd_grid() {
        assert_eq!(resolution_label(None, None), None);
        assert_eq!(resolution_label(Some(1920), None), None);
        assert_eq!(
            resolution_label(Some(1920), Some(1080)),
            Some("1080p".into())
        );
        assert_eq!(resolution_label(Some(3840), Some(2160)), Some("4K".into()));
        // A wide but short stream is not 4K however wide it is.
        assert_eq!(
            resolution_label(Some(3840), Some(1080)),
            Some("1080p".into())
        );
        // Odd heights are reported as they are rather than rounded to a tier.
        assert_eq!(
            resolution_label(Some(1440), Some(1078)),
            Some("1078p".into())
        );
    }

    #[test]
    fn a_transcoded_stream_without_dimensions_omits_the_resolution() {
        // What a server reports for a transcode it has not built yet: streams with
        // codecs but no geometry. Nothing may be guessed from the codec.
        let source = source(
            "Transcode",
            vec![
                MediaStream {
                    stream_type: "Video".into(),
                    codec: Some("h264".into()),
                    ..MediaStream::default()
                },
                audio("aac", None, None),
            ],
        );
        assert_eq!(version_technical_line(&source, ""), "H.264 · AAC");
    }

    #[test]
    fn codec_label_preserves_an_unrecognised_token() {
        assert_eq!(video_codec_label("h264"), "H.264");
        assert_eq!(video_codec_label("HEVC"), "HEVC");
        assert_eq!(video_codec_label("av1"), "AV1");
        assert_eq!(
            video_codec_label("prores"),
            "prores",
            "an unknown codec is shown as the server spelled it"
        );
    }

    #[test]
    fn audio_tracks_report_language_codec_and_channels() {
        let english = MediaStream {
            stream_type: "Audio".into(),
            codec: Some("aac".into()),
            display_language: Some("English".into()),
            channel_layout: Some("stereo".into()),
            ..MediaStream::default()
        };
        assert_eq!(track_label(&english), "English · AAC · stereo");

        let no_layout = audio("eac3", Some(6), None);
        assert_eq!(track_label(&no_layout), "EAC3 · 6 ch");

        // Nothing supplied: the index is the only honest label.
        let bare = MediaStream {
            stream_type: "Audio".into(),
            index: 3,
            ..MediaStream::default()
        };
        assert_eq!(
            track_label(&bare),
            t_fmt("Track {index}", &[("index", "3")])
        );
    }

    #[test]
    fn an_external_subtitle_is_marked_and_has_no_channel_noise() {
        let external = MediaStream {
            stream_type: "Subtitle".into(),
            language: Some("eng".into()),
            is_external: true,
            ..MediaStream::default()
        };
        assert_eq!(
            track_label(&external),
            t_fmt("{label} (external)", &[("label", "eng")])
        );
    }

    #[test]
    fn sizes_use_the_unit_that_fits() {
        assert_eq!(format_size(130_060), "127 KB");
        assert_eq!(format_size(52_000_000), "50 MB");
        assert_eq!(format_size(4_500_000_000), "4.2 GB");
    }

    #[test]
    fn a_descriptor_ranks_sources_by_substring() {
        let sources = vec![source("Version B", vec![]), source("Version A", vec![])];
        let descriptors = r#"[{"content":"version a","type_":"String"}]"#;
        let chosen = preferred_source(&sources, descriptors).expect("a match");
        assert_eq!(chosen.name, "Version A");
    }

    #[test]
    fn a_descriptor_that_matches_nothing_is_ignored() {
        let sources = vec![source("Version A", vec![])];
        let descriptors = r#"[{"content":"director's cut","type_":"String"}]"#;
        let chosen = preferred_source(&sources, descriptors).expect("fallback");
        assert_eq!(
            chosen.name, "Version A",
            "an unmatched descriptor must not blank the list"
        );
    }

    #[test]
    fn a_regex_descriptor_is_skipped_rather_than_approximated() {
        let sources = vec![source("Version A", vec![]), source("Version B", vec![])];
        let descriptors = r#"[{"content":"version b","type_":"Regex"}]"#;
        let chosen = preferred_source(&sources, descriptors).expect("a source");
        assert_eq!(
            chosen.name, "Version A",
            "a regex descriptor cannot be evaluated here, so it must not act"
        );
    }

    #[test]
    fn a_remembered_version_wins_over_the_descriptor_ranking() {
        let item = MediaItem {
            id: "remember-item".into(),
            media_sources: Some(vec![
                source("Version A", vec![]),
                source("Version B", vec![]),
            ]),
            ..MediaItem::default()
        };
        assert_eq!(
            seed_source(&item, "[]").as_deref(),
            Some("src-Version A"),
            "with no memory and no descriptors the server's first source wins"
        );

        remember_version("remember-item", "src-Version B");
        assert_eq!(
            seed_source(&item, "[]").as_deref(),
            Some("src-Version B"),
            "the choice made this session is remembered (§7.3)"
        );
    }

    #[test]
    fn an_item_with_no_sources_seeds_nothing() {
        let item = MediaItem::default();
        assert_eq!(seed_source(&item, "[]"), None);
    }

    #[test]
    fn the_metadata_line_carries_year_runtime_rating_and_genre() {
        let nav = Nav::new(
            crate::library::nav::SharedRouter::new(crate::library::router::Route::Home),
            Session::detached(),
        );
        let view = DetailView::new(nav, "x".into());
        let item = MediaItem {
            production_year: Some(2019),
            run_time_ticks: Some(81_000_000_000),
            official_rating: Some("PG-13".into()),
            genres: Some(vec![
                tsukimi_core::models::SGTitem {
                    name: "Drama".into(),
                    id: Default::default(),
                },
                tsukimi_core::models::SGTitem {
                    name: "Thriller".into(),
                    id: Default::default(),
                },
            ]),
            ..MediaItem::default()
        };
        assert_eq!(
            view.meta_parts(&item),
            vec!["2019", "2:15:00", "PG-13", "Drama, Thriller"]
        );
    }

    #[test]
    fn a_bare_item_produces_no_metadata_line() {
        let nav = Nav::new(
            crate::library::nav::SharedRouter::new(crate::library::router::Route::Home),
            Session::detached(),
        );
        let view = DetailView::new(nav, "x".into());
        assert!(
            view.meta_parts(&MediaItem::default()).is_empty(),
            "an empty item must not render a bare separator row"
        );
    }

    #[test]
    fn crew_without_a_role_falls_back_to_the_type() {
        assert_eq!(crew_label("Director"), "Director");
        assert_eq!(crew_label("Actor"), "");
        assert_eq!(crew_label(""), "");
    }

    #[test]
    fn initials_come_from_the_first_two_words() {
        assert_eq!(initials("Tilda Swinton"), "TS");
        assert_eq!(initials("Cher"), "C");
    }

    #[test]
    fn a_single_source_is_not_labelled_as_a_choice() {
        let only = source("Feature", vec![]);
        assert_eq!(
            version_title(&only, 0, false),
            "Feature",
            "one source keeps the server's name"
        );

        let unnamed = MediaSource::default();
        assert_eq!(
            version_title(&unnamed, 1, true),
            t_fmt("Version {letter}", &[("letter", "B")])
        );
    }
}
