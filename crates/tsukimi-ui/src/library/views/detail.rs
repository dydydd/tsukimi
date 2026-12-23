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
//! # Hierarchy
//!
//! The hero is a cinematic band: artwork, a scrim strong enough to read over
//! it, the poster, the title, one information line, the genres, the technical
//! badges the server actually reported, the synopsis, then one compact action
//! row — a single filled Play/Continue, "Play from start" when there is
//! progress, and icon actions for favourite, watched and the overflow menu.
//! Icons come from [`crate::library::shell_icons`]; no action is a character.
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
        Arc,
        Mutex,
        OnceLock,
    },
};

use gpui::{
    AnyElement,
    BoxShadow,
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
    UniformListScrollHandle,
    Window,
    div,
    linear_color_stop,
    linear_gradient,
    prelude::*,
    px,
    relative,
    uniform_list,
};
use serde::Deserialize;
use tsukimi_core::{
    client::{
        ImageOptions,
        ImageSource,
        image_type,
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

use crate::theme::{
    BREAKPOINT_NARROW,
    DETAIL_HERO_HEIGHT,
    DETAIL_HERO_HEIGHT_COMPACT,
    PAGE_GUTTER,
    RADIUS_CARD,
    RADIUS_DIALOG,
    RADIUS_SMALL_BUTTON,
    SPACE_1,
    SPACE_2,
    SPACE_3,
    SPACE_4,
    SPACE_6,
    SPACE_8,
    SPACE_12,
    Theme,
};

use crate::library::shell_icons::{
    Icon,
    icon,
};

use super::{
    super::{
        cache::ShelfKey,
        data::{
            Load,
            RetryGate,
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

/// Widest the text column over the artwork may get. Beyond this the eye has to
/// travel too far per line to read comfortably.
const HERO_TEXT_WIDTH: f32 = 720.0;

/// The poster beside the hero text. Two thirds of the band's height, so the
/// title block and the artwork end on the same line.
const HERO_POSTER_WIDTH: f32 = 200.0;

/// Page gutter, from the theme so every screen lines up.
const GUTTER: f32 = PAGE_GUTTER;

/// A short band for a narrow window, where a 460 px hero would leave no room for
/// the episode list below it.
const DETAIL_HERO_HEIGHT_NARROW: f32 = 340.0;

/// How many lines of overview the hero shows. Full text stays available in the
/// metadata dialog; the hero is a summary, not a synopsis screen.
const OVERVIEW_CLAMP: usize = 3;
/// A narrow window trades one synopsis line for the action row.
const OVERVIEW_CLAMP_NARROW: usize = 2;

/// A resume position under this is noise, not progress.
const MIN_RESUME_SECONDS: f64 = 2.0;
/// A position this close to the end is how a title finishes, not how it pauses.
const RESUME_TAIL_SECONDS: f64 = 5.0;

/// The one button height on this page (DESIGN.md §9.1) and the icon size inside
/// a 24-unit icon box, drawn as a line so it reads as an icon and not a glyph.
const BUTTON_HEIGHT: f32 = 36.0;
const ACTION_ICON_SIZE: f32 = 18.0;
const INLINE_ICON_SIZE: f32 = 16.0;

/// The design's type scale (§2.2), in the sizes this page uses.
const SIZE_HEADING_1: f32 = 44.0;
const SIZE_HEADING_1_NARROW: f32 = 28.0;
const SIZE_HEADING_3: f32 = 20.0;
const SIZE_BODY: f32 = 14.0;
const SIZE_SECONDARY: f32 = 13.0;
const SIZE_CAPTION: f32 = 12.0;

/// Width of an episode thumbnail at row height 72 px, which is 16:9.
const EPISODE_THUMB_WIDTH: f32 = 128.0;
/// Fixed row height for the virtualised episode list.
const EPISODE_ROW_HEIGHT: f32 = 104.0;

/// How long a cached detail page stays fresh before a background refresh.
const REFRESH_AFTER: std::time::Duration = std::time::Duration::from_secs(45);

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
        id: impl Into<SharedString>, label: impl Into<SharedString>, kind: ButtonKind,
        disabled: bool, theme: Theme,
        on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut gpui::App) + 'static,
    ) -> Stateful<Div> {
        action_button(id, None, label, kind, disabled, theme, on_click)
    }

    /// A button with a leading line icon: what Play and Play-from-start use, so
    /// the primary action is recognisable before its label is read.
    pub(crate) fn action_button(
        id: impl Into<SharedString>, leading: Option<Icon>, label: impl Into<SharedString>,
        kind: ButtonKind, disabled: bool, theme: Theme,
        on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut gpui::App) + 'static,
    ) -> Stateful<Div> {
        let (fill, text) = palette(kind, disabled, theme);
        let hover = hover_fill(kind, theme);
        let pressed = pressed_fill(kind, theme);
        let bordered = matches!(kind, ButtonKind::Secondary);
        let icon_tint = if disabled {
            theme.text_disabled
        } else if matches!(kind, ButtonKind::Primary) {
            text
        } else {
            theme.text_muted
        };
        let id: SharedString = id.into();

        let mut button = div()
            .id(SharedString::from(format!("button:{}", id.as_ref())))
            .flex()
            .flex_row()
            .items_center()
            .justify_center()
            .gap(px(SPACE_2))
            .h(px(BUTTON_HEIGHT))
            .px(px(SPACE_4))
            .rounded(px(RADIUS_SMALL_BUTTON))
            .bg(fill)
            .text_size(px(SIZE_BODY))
            .text_color(text);

        if let Some(kind) = leading {
            button = button.child(icon(kind, ACTION_ICON_SIZE, icon_tint));
        }
        button = button.child(label.into());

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

    /// A compact icon action: an icon, optionally with its caption, in the same
    /// 36 px row as the buttons.
    ///
    /// `active` paints the icon with the accent and is how Favourite and Watched
    /// state are shown. The caption is kept because a bare monochrome icon is not
    /// self-explanatory, and the icon is drawn rather than typed: no character
    /// stands in for a control anywhere on this page.
    pub(crate) fn icon_button(
        id: impl Into<SharedString>, kind: Icon, label: Option<SharedString>, active: bool,
        disabled: bool, theme: Theme,
        on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut gpui::App) + 'static,
    ) -> Stateful<Div> {
        let id: SharedString = id.into();
        let tint = if disabled {
            theme.text_disabled
        } else if active {
            theme.accent
        } else {
            theme.text_muted
        };
        let label_color = if disabled {
            theme.text_disabled
        } else {
            theme.text_muted
        };

        let mut button = div()
            .id(SharedString::from(format!("icon-button:{}", id.as_ref())))
            .flex()
            .flex_row()
            .items_center()
            .justify_center()
            .gap(px(SPACE_2))
            .h(px(BUTTON_HEIGHT))
            .when(label.is_none(), |this| {
                this.w(px(BUTTON_HEIGHT)).px(px(0.0))
            })
            .when(label.is_some(), |this| this.px(px(SPACE_3)))
            .rounded(px(RADIUS_SMALL_BUTTON))
            .text_size(px(SIZE_SECONDARY))
            .text_color(label_color)
            .child(icon(kind, INLINE_ICON_SIZE, tint));

        if let Some(label) = label {
            button = button.child(label);
        }
        if disabled {
            return button;
        }
        button
            .cursor_pointer()
            .hover(move |style| style.bg(theme.surface_hover))
            .active(move |style| style.bg(theme.surface_active))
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
    action_button,
    button,
    icon_button,
    section_title,
    selection,
};

/// A cap on how many cast members the strip draws. Past this the page becomes a
/// credits screen, which §6.1 does not ask for.
const CAST_LIMIT: usize = 12;

/// What a request that finished after its screen moved on may do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LateResponse {
    Apply,
    /// A newer request for the same page is in flight.
    Superseded,
    /// The cache epoch changed: the answer belongs to another account.
    SessionChanged,
}

/// The detail view.
pub struct DetailView {
    nav: Nav,
    session: Session,
    item_id: String,
    item: Load<MediaItem>,
    /// Guards the page-level request when Retry or a fast route change races
    /// an older response.
    item_generation: u64,
    /// When the visible page came from the network; `None` for cache-only.
    loaded_at: Option<std::time::Instant>,
    refreshing_item: bool,
    /// Render calls `load` every frame; this keeps one failure from turning
    /// into one request per frame.
    retry: RetryGate,
    /// Episodes of the current season, for a series.
    episodes: Load<Vec<MediaItem>>,
    /// Seasons, when the item is a series.
    seasons: Vec<MediaItem>,
    /// Why the seasons request failed, shown in the episodes area instead of
    /// silently pretending the series has no seasons.
    seasons_error: Option<String>,
    selected_season: Option<String>,
    /// Guards against a slow earlier season response overwriting a newer one.
    episodes_generation: u64,
    episode_scroll: UniformListScrollHandle,
    /// `MediaSource.id` of the version the Play button will use.
    selected_source: Option<String>,
    /// Subtitle stream selected for the active version. `None` lets mpv/server
    /// use its default, matching the GTK dropdown before an explicit choice.
    selected_subtitle: Option<i64>,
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
    /// A series Play press that arrived before its next-up episode did. The
    /// value is the resume flag; the request starts as soon as the episode
    /// answer is in.
    pending_play: Option<bool>,
    /// True while a watched/favourite toggle is in flight.
    toggling: bool,
    /// Whether the overflow menu of server-side actions is open.
    menu_open: bool,
    _theme_watch: Option<Subscription>,
}

impl DetailView {
    pub fn new(nav: Nav, item_id: String) -> Self {
        let session = nav.session().clone();
        let mut view = Self {
            nav,
            session,
            item_id: item_id.clone(),
            item: Load::Idle,
            item_generation: 0,
            loaded_at: None,
            refreshing_item: false,
            retry: RetryGate::default(),
            episodes: Load::Idle,
            seasons: Vec::new(),
            seasons_error: None,
            selected_season: None,
            episodes_generation: 0,
            episode_scroll: UniformListScrollHandle::new(),
            selected_source: None,
            selected_subtitle: None,
            next_up: Load::Idle,
            similar: Load::Idle,
            dialog: None,
            _dialog_closed: None,
            action_error: None,
            playing: false,
            pending_play: None,
            toggling: false,
            menu_open: false,
            _theme_watch: None,
        };
        view.seed_from_cache();
        view
    }

    /// Restores the last visit's item, seasons and episodes.
    ///
    /// The page opens on real content immediately; [`DetailView::load`] still
    /// revalidates it in the background — unless the cached item is younger than
    /// [`REFRESH_AFTER`], in which case even that is skipped. The age comes from
    /// the cache because this view is rebuilt on every navigation, so a
    /// view-local timestamp would always read "never" here and turn reopening a
    /// page into a full refetch.
    fn seed_from_cache(&mut self) {
        let cache = self.session.cache();
        let age = cache.item_age(&self.item_id);
        let Some(item) = cache.item(&self.item_id) else {
            return;
        };
        self.loaded_at = age
            .filter(|age| *age < REFRESH_AFTER)
            .map(|age| std::time::Instant::now() - age);
        let item = (*item).clone();
        self.selected_source = self
            .session
            .settings()
            .map(|handle| seed_source(&item, &handle.settings().library.version_descriptors))
            .unwrap_or_else(|| seed_source(&item, "[]"));
        let series_id = match item.item_type.as_str() {
            "Series" => Some(item.id.clone()),
            "Season" | "Episode" => item.series_id.clone(),
            _ => None,
        };
        if let Some(series_id) = series_id {
            if let Some(seasons) = cache.items(&ShelfKey::Seasons(series_id.clone())) {
                self.seasons = seasons.to_vec();
                self.selected_season = match item.item_type.as_str() {
                    "Season" => Some(item.id.clone()),
                    "Episode" => item
                        .season_id
                        .clone()
                        .filter(|id| self.seasons.iter().any(|season| &season.id == id))
                        .or_else(|| self.seasons.first().map(|season| season.id.clone()))
                        .or_else(|| item.season_id.clone()),
                    _ => self.seasons.first().map(|season| season.id.clone()),
                };
            }
            if let (Some(season_id), true) =
                (self.selected_season.clone(), !self.seasons.is_empty())
                && let Some(episodes) = cache.items(&ShelfKey::Episodes {
                    series_id: series_id.clone(),
                    season_id,
                })
            {
                self.episodes = Load::Ready(episodes.to_vec());
            }
            // The continue-watching episode is its own request. Without this a
            // fresh cached series shows no Continue row (and its Play button has
            // no target) until something forces a full revalidation.
            if item.item_type == "Series"
                && let Some(items) = cache.items(&ShelfKey::SeriesNextUp(series_id))
            {
                self.next_up = Load::Ready(items.first().cloned());
            }
            // Nothing cached to draw the season/episode area from: let `load`
            // revalidate even though the item itself is still fresh.
            if self.seasons.is_empty() {
                self.loaded_at = None;
            }
        }
        if matches!(item.item_type.as_str(), "Movie" | "Series" | "MusicAlbum")
            && let Some(items) = cache.items(&ShelfKey::Similar(item.id.clone()))
        {
            self.similar = Load::Ready(items.to_vec());
        }
        self.item = Load::Ready(item);
    }

    fn load(&mut self, cx: &mut Context<Self>) {
        if self.refreshing_item || self.retry.blocked() {
            return;
        }
        // A cache-only page may still be missing one of the independent pieces
        // (episodes, next-up, similar). Fill those in even when the item itself
        // is fresh, or reopening a page would leave those sections empty.
        if matches!(self.item, Load::Ready(_)) {
            self.ensure_details(cx);
        }
        let first_paint = !matches!(self.item, Load::Ready(_));
        if !first_paint
            && self
                .loaded_at
                .is_some_and(|at| at.elapsed() < REFRESH_AFTER)
        {
            return;
        }
        let Some(client) = self.session.client() else {
            if first_paint {
                self.item = Load::Failed(t("Sign in to see this item."));
            }
            return;
        };
        if first_paint {
            self.item = Load::Loading;
        }
        self.refreshing_item = true;
        self.item_generation = self.item_generation.wrapping_add(1);
        let generation = self.item_generation;
        let epoch = self.session.cache().epoch();
        let item_id = self.item_id.clone();
        let session = self.session.clone();

        cx.spawn(async move |this, cx| {
            let result = super::super::data::request(async move {
                let item = client.item(&item_id).await?;
                // A Series needs its seasons. A Season/Episode opened directly
                // still needs the series' season list and episodes so the page
                // can offer the same navigation as the series page.
                let series_id = match item.item_type.as_str() {
                    "Series" => Some(item.id.clone()),
                    "Season" | "Episode" => item.series_id.clone(),
                    _ => None,
                };
                let (seasons, seasons_error) = match series_id {
                    Some(series_id) => match client.seasons(&series_id).await {
                        Ok(list) => (list.items, None),
                        Err(error) => {
                            tracing::warn!(%series_id, "seasons request failed: {error}");
                            (Vec::new(), Some(super::super::data::describe(&error)))
                        }
                    },
                    None => (Vec::new(), None),
                };
                Ok((item, seasons, seasons_error))
            })
            .await;

            this.update(cx, |view, cx| {
                match view.late_response(generation, epoch) {
                    // A Retry (or another route) bumped the generation while
                    // this request was in flight; its answer must not win.
                    LateResponse::Superseded => return,
                    // The cache was cleared (account switch, sign-out, a
                    // watched toggle, or Reload) while the request was in
                    // flight. Its answer belongs to the previous state and must
                    // not be shown or stored.
                    LateResponse::SessionChanged => {
                        view.refreshing_item = false;
                        view.loaded_at = None;
                        return;
                    }
                    LateResponse::Apply => {}
                }
                view.refreshing_item = false;
                view.retry.clear();
                match result {
                    Ok((item, seasons, seasons_error)) => {
                        view.loaded_at = Some(std::time::Instant::now());
                        session.cache().put_item(Arc::new(item.clone()));
                        if !seasons.is_empty() {
                            let series_id = match item.item_type.as_str() {
                                "Series" => Some(item.id.clone()),
                                "Season" | "Episode" => item.series_id.clone(),
                                _ => None,
                            };
                            if let Some(series_id) = series_id {
                                session.cache().put_items(
                                    ShelfKey::Seasons(series_id),
                                    Arc::from(seasons.clone()),
                                );
                            }
                        }
                        // The settings handle is `None` when the app runs without a
                        // settings file (`--no-settings`, the headless tests). Seeding
                        // then falls back to the server's first source, which is what
                        // an empty descriptor list means anyway.
                        if view.selected_source.is_none() {
                            view.selected_source = view
                                .session
                                .settings()
                                .map(|handle| {
                                    seed_source(
                                        &item,
                                        &handle.settings().library.version_descriptors,
                                    )
                                })
                                .unwrap_or_else(|| seed_source(&item, "[]"));
                        }
                        if view.selected_season.is_none() {
                            view.selected_season = match item.item_type.as_str() {
                                "Season" => Some(item.id.clone()),
                                "Episode" => item
                                    .season_id
                                    .clone()
                                    .filter(|id| seasons.iter().any(|season| &season.id == id))
                                    .or_else(|| seasons.first().map(|season| season.id.clone()))
                                    .or_else(|| item.season_id.clone()),
                                _ => seasons.first().map(|season| season.id.clone()),
                            };
                        }
                        view.item = Load::Ready(item);
                        view.seasons = seasons;
                        view.seasons_error = seasons_error;
                        view.action_error = None;
                        if matches!(view.episodes, Load::Idle) {
                            view.load_episodes(cx);
                        }
                        if matches!(view.next_up, Load::Idle) {
                            view.load_next_up(cx);
                        }
                        if matches!(view.similar, Load::Idle) {
                            view.load_similar(cx);
                        }
                        cx.notify();
                    }
                    Err(message) => {
                        // Render calls `load` every frame. Without this delay a
                        // failed revalidation would re-issue its request on the
                        // next frame, forever.
                        view.retry.arm();
                        // A failed revalidation keeps the cached page visible;
                        // only a first load has nothing else to show.
                        if first_paint {
                            view.item = Load::Failed(message);
                        } else {
                            view.action_error = Some(message);
                        }
                        cx.notify();
                    }
                }
            })
            .ok();
        })
        .detach();
    }

    /// Retries a failed revalidation without throwing away the cached page.
    fn retry_revalidate(&mut self, cx: &mut Context<Self>) {
        self.retry.clear();
        self.refreshing_item = false;
        self.loaded_at = None;
        self.action_error = None;
        self.load(cx);
        cx.notify();
    }

    /// What a request that has just finished may still do.
    fn late_response(&self, generation: u64, epoch: u64) -> LateResponse {
        if self.item_generation != generation {
            return LateResponse::Superseded;
        }
        if self.session.cache().epoch() != epoch {
            return LateResponse::SessionChanged;
        }
        LateResponse::Apply
    }

    /// Starts whatever the cached page did not carry.
    fn ensure_details(&mut self, cx: &mut Context<Self>) {
        let (episodic, series, similar) = match &self.item {
            Load::Ready(item) => (
                matches!(item.item_type.as_str(), "Series" | "Season" | "Episode"),
                item.item_type == "Series",
                matches!(item.item_type.as_str(), "Movie" | "Series" | "MusicAlbum"),
            ),
            _ => return,
        };
        if episodic && matches!(self.episodes, Load::Idle) {
            self.load_episodes(cx);
        }
        if series && matches!(self.next_up, Load::Idle) {
            self.load_next_up(cx);
        }
        if similar && matches!(self.similar, Load::Idle) {
            self.load_similar(cx);
        }
    }

    fn retry(&mut self, cx: &mut Context<Self>) {
        self.item = Load::Idle;
        self.episodes = Load::Idle;
        self.seasons.clear();
        self.seasons_error = None;
        self.selected_season = None;
        self.next_up = Load::Idle;
        self.similar = Load::Idle;
        self.action_error = None;
        self.toggling = false;
        self.playing = false;
        self.pending_play = None;
        self.episodes_generation = self.episodes_generation.wrapping_add(1);
        self.item_generation = self.item_generation.wrapping_add(1);
        self.loaded_at = None;
        self.refreshing_item = false;
        self.retry.clear();
        self.episode_scroll = UniformListScrollHandle::new();
        self.session.cache().clear();
        self.load(cx);
        cx.notify();
    }

    /// Loads the selected season's episodes.
    fn load_episodes(&mut self, cx: &mut Context<Self>) {
        let (Some(client), Load::Ready(item)) = (self.session.client(), &self.item) else {
            return;
        };
        let series_id = match item.item_type.as_str() {
            "Series" => item.id.clone(),
            "Season" | "Episode" => item.series_id.clone().unwrap_or_else(|| item.id.clone()),
            _ => return,
        };
        let Some(season_id) = self.selected_season.clone() else {
            return;
        };
        self.episodes_generation = self.episodes_generation.wrapping_add(1);
        let generation = self.episodes_generation;
        let epoch = self.session.cache().epoch();
        self.episodes = Load::Loading;
        let cache = self.session.cache_handle();
        let cache_series = series_id.clone();
        let cache_season = season_id.clone();

        cx.spawn(async move |this, cx| {
            let result = super::super::data::request(async move {
                client.episodes_all(&series_id, &season_id).await
            })
            .await;
            this.update(cx, |view, cx| {
                if view.episodes_generation != generation {
                    return;
                }
                if view.session.cache().epoch() != epoch {
                    // The cache was cleared while this request was in flight.
                    // Do not store its answer; let the next render ask again.
                    view.episodes = Load::Idle;
                    return;
                }
                view.episodes = match result {
                    Ok(list) => {
                        if let Load::Ready(item) = &view.item
                            && item.id != view.item_id
                            && let Some(index) = list.items.iter().position(|ep| ep.id == item.id)
                            && view.selected_season == item.season_id
                        {
                            view.episode_scroll
                                .scroll_to_item(index, gpui::ScrollStrategy::Center);
                        }
                        cache.put_items(
                            ShelfKey::Episodes {
                                series_id: cache_series,
                                season_id: cache_season,
                            },
                            Arc::from(list.items.clone()),
                        );
                        Load::Ready(list.items)
                    }
                    Err(message) => Load::Failed(message),
                };
                // A season page's Play press waits for this answer. Only a season
                // drains it here: a series' press belongs to its next-up request.
                let season_page =
                    matches!(&view.item, Load::Ready(item) if item.item_type == "Season");
                if season_page && let Some(resume) = view.pending_play.take() {
                    match view.play_target().cloned() {
                        Some(episode) => {
                            let start = if resume {
                                resume_point(&episode).unwrap_or(0.0)
                            } else {
                                0.0
                            };
                            view.start(episode, start, cx);
                        }
                        None => {
                            view.action_error = Some(t("There are no episodes to play."));
                        }
                    }
                }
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
        let epoch = self.session.cache().epoch();
        self.next_up = Load::Loading;
        let cache = self.session.cache_handle();
        let cache_series = series_id.clone();

        cx.spawn(async move |this, cx| {
            let result =
                super::super::data::request(async move { client.series_next_up(&series_id).await })
                    .await;
            this.update(cx, |view, cx| {
                if view.session.cache().epoch() != epoch {
                    view.next_up = Load::Idle;
                    view.pending_play = None;
                    return;
                }
                view.next_up = match result {
                    Ok(list) => {
                        cache.put_items(
                            ShelfKey::SeriesNextUp(cache_series),
                            Arc::from(list.items.clone()),
                        );
                        Load::Ready(list.items.into_iter().next())
                    }
                    Err(message) => {
                        tracing::warn!("series next-up failed: {message}");
                        Load::Failed(message)
                    }
                };
                if let Some(resume) = view.pending_play.take() {
                    if let Load::Ready(Some(episode)) = &view.next_up {
                        let episode = episode.clone();
                        let start = if resume {
                            resume_point(&episode).unwrap_or(0.0)
                        } else {
                            0.0
                        };
                        view.start(episode, start, cx);
                    } else {
                        view.action_error = Some(t("There is no next episode to play."));
                    }
                }
                // The version choice is made on the episode the page plays; seed
                // it here when the page itself is a folder with no sources.
                if view.selected_source.is_none()
                    && let Load::Ready(Some(episode)) = &view.next_up
                {
                    view.selected_source = view
                        .session
                        .settings()
                        .map(|handle| {
                            seed_source(episode, &handle.settings().library.version_descriptors)
                        })
                        .unwrap_or_else(|| seed_source(episode, "[]"));
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// §6.1 item 12: the server's own "similar" answer.
    fn load_similar(&mut self, cx: &mut Context<Self>) {
        let (Some(client), Load::Ready(item)) = (self.session.client(), &self.item) else {
            return;
        };
        if !matches!(item.item_type.as_str(), "Movie" | "Series" | "MusicAlbum") {
            return;
        }
        let item_id = item.id.clone();
        let epoch = self.session.cache().epoch();
        self.similar = Load::Loading;
        let cache = self.session.cache_handle();
        let cache_item = item_id.clone();

        cx.spawn(async move |this, cx| {
            let result =
                super::super::data::request(async move { client.similar(&item_id).await }).await;
            this.update(cx, |view, cx| {
                if view.session.cache().epoch() != epoch {
                    view.similar = Load::Idle;
                    return;
                }
                view.similar = match result {
                    Ok(list) => {
                        cache.put_items(
                            ShelfKey::Similar(cache_item),
                            Arc::from(list.items.clone()),
                        );
                        Load::Ready(list.items)
                    }
                    Err(message) => {
                        tracing::warn!("similar request failed: {message}");
                        Load::Failed(message)
                    }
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
        if let Some(item) = self.play_target().cloned() {
            let start = if resume {
                resume_point(&item).unwrap_or(0.0)
            } else {
                0.0
            };
            self.start(item, start, cx);
            return;
        }

        // A series or a season has no file of its own: it plays an episode. When
        // that episode is still being fetched, the press is remembered and the
        // request is made, rather than the button looking dead. When the answer
        // is in and there is nothing to play, the reason is stated on the page.
        let item_type = match &self.item {
            Load::Ready(item) => item.item_type.clone(),
            _ => return,
        };
        let failure = match item_type.as_str() {
            "Series" => self.next_up.error().map(str::to_string),
            "Season" => self.episodes.error().map(str::to_string),
            _ => None,
        };
        match failure {
            Some(message) => {
                self.pending_play = None;
                self.action_error = Some(message);
            }
            None => {
                self.pending_play = Some(resume);
                self.action_error = None;
                if item_type == "Series" && matches!(self.next_up, Load::Idle) {
                    self.load_next_up(cx);
                }
                if item_type == "Season" && matches!(self.episodes, Load::Idle) {
                    self.load_episodes(cx);
                }
            }
        }
        cx.notify();
    }

    /// Plays an arbitrary item — an episode row or the continue-watching card.
    fn play_item(&mut self, item: MediaItem, resume: bool, cx: &mut Context<Self>) {
        let start = if resume {
            resume_point(&item).unwrap_or(0.0)
        } else {
            0.0
        };
        self.start(item, start, cx);
    }

    /// The item the Play/Continue button acts on.
    ///
    /// A series is a folder, not a file: the legacy page played its next-up
    /// episode, and a season plays its first unfinished episode. Everything else
    /// — a movie, an episode, a song — plays itself.
    fn play_target(&self) -> Option<&MediaItem> {
        let Load::Ready(item) = &self.item else {
            return None;
        };
        match item.item_type.as_str() {
            "Series" => self.next_up.ready().and_then(|option| option.as_ref()),
            "Season" => self
                .episodes
                .ready()
                .and_then(|episodes| season_target(episodes)),
            _ => Some(item),
        }
    }

    /// Whether `item` is the one the version and subtitle choices describe.
    fn is_play_target(&self, item: &MediaItem) -> bool {
        self.play_target()
            .is_some_and(|target| target.id == item.id)
    }

    /// Whether the page's play target is still on its way.
    fn awaiting_target(&self, item: &MediaItem) -> bool {
        match item.item_type.as_str() {
            "Series" => matches!(self.next_up, Load::Idle | Load::Loading),
            "Season" => {
                self.selected_season.is_some()
                    && matches!(self.episodes, Load::Idle | Load::Loading)
            }
            _ => false,
        }
    }

    fn start(&mut self, item: MediaItem, start: f64, cx: &mut Context<Self>) {
        match play_blocker(
            self.playing,
            playback::has_handler(),
            self.session.client().is_some(),
        ) {
            Some(PlayBlocker::NoPlayer) => {
                self.action_error = Some(t("The player is not available in this build."));
                cx.notify();
                return;
            }
            // A second click while the first negotiation is in flight must not
            // open a second player: the double click the primary button invites
            // is exactly the case this guards.
            Some(PlayBlocker::AlreadyStarting) => return,
            Some(PlayBlocker::SignedOut) => {
                self.action_error = Some(t("Sign in to play."));
                cx.notify();
                return;
            }
            None => {}
        }

        let Some(client) = self.session.client() else {
            return;
        };
        self.playing = true;
        self.action_error = None;
        let epoch = self.session.cache().epoch();
        let is_target = self.is_play_target(&item);
        let source_id = is_target.then(|| self.selected_source.clone()).flatten();
        let subtitle = is_target.then_some(self.selected_subtitle).flatten();
        let playlist = queue_for(&item, &self.episodes);

        cx.spawn(async move |this, cx| {
            let result = super::super::data::request(async move {
                playback::negotiate_with(
                    client,
                    &item,
                    start,
                    source_id.as_deref(),
                    subtitle,
                    playlist,
                )
                .await
            })
            .await;

            this.update(cx, |view, cx| {
                view.playing = false;
                // The account changed while the negotiation was in flight; a
                // request started for the previous session must not play.
                if view.session.cache().epoch() != epoch {
                    return;
                }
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

    /// Applies a watch-state change locally after the server accepted it, so
    /// the button updates without a redundant second fetch.
    fn apply_played(&mut self, item_id: &str, played: bool) {
        // Resume/next-up/latest shelves and every cached detail carry watch
        // state, so a successful toggle invalidates the browsing cache.
        self.session.cache().clear();
        let update = |item: &mut MediaItem| {
            if item.id == item_id {
                let data = item.user_data.get_or_insert_with(Default::default);
                data.played = played;
                if played {
                    data.playback_position_ticks = None;
                }
            }
        };
        if let Load::Ready(item) = &mut self.item {
            update(item);
        }
        if let Load::Ready(Some(episode)) = &mut self.next_up {
            update(episode);
        }
        if let Load::Ready(episodes) = &mut self.episodes {
            for episode in episodes {
                update(episode);
            }
        }
    }

    fn apply_favourite(&mut self, item_id: &str, favourite: bool) {
        // The Liked screens are fetched live, but cached detail/shelves still
        // contain the old `IsFavorite` bit.
        self.session.cache().clear();
        let update = |item: &mut MediaItem| {
            if item.id == item_id {
                item.user_data
                    .get_or_insert_with(Default::default)
                    .is_favorite = Some(favourite);
            }
        };
        if let Load::Ready(item) = &mut self.item {
            update(item);
        }
        if let Load::Ready(Some(episode)) = &mut self.next_up {
            update(episode);
        }
        if let Load::Ready(episodes) = &mut self.episodes {
            for episode in episodes {
                update(episode);
            }
        }
    }

    /// Toggles the watched bit and updates the page from the server's answer.
    fn toggle_played(&mut self, cx: &mut Context<Self>) {
        if self.toggling {
            return;
        }
        let Load::Ready(item) = &self.item else {
            return;
        };
        let item = item.clone();
        let Some(client) = self.session.client() else {
            return;
        };
        self.toggling = true;
        self.action_error = None;
        let epoch = self.session.cache().epoch();
        cx.notify();

        cx.spawn(async move |this, cx| {
            let item_id = item.id.clone();
            let result =
                super::super::data::request(async move { client.toggle_played(&item).await }).await;

            this.update(cx, |view, cx| {
                view.toggling = false;
                if view.session.cache().epoch() != epoch {
                    return;
                }
                match result {
                    Ok(played) => {
                        view.apply_played(&item_id, played);
                        view.action_error = None;
                    }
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
        if self.toggling {
            return;
        }
        let Load::Ready(item) = &self.item else {
            return;
        };
        let item = item.clone();
        let Some(client) = self.session.client() else {
            return;
        };
        self.toggling = true;
        self.action_error = None;
        let epoch = self.session.cache().epoch();
        cx.notify();

        cx.spawn(async move |this, cx| {
            let item_id = item.id.clone();
            let result =
                super::super::data::request(async move { client.toggle_favourite(&item).await })
                    .await;

            this.update(cx, |view, cx| {
                view.toggling = false;
                if view.session.cache().epoch() != epoch {
                    return;
                }
                match result {
                    Ok(favourite) => {
                        view.apply_favourite(&item_id, favourite);
                        view.action_error = None;
                    }
                    Err(message) => view.action_error = Some(message),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// The versions of this item, in the order the server reported them.
    ///
    /// A series page plays its next-up episode and a season page its first
    /// unfinished one, so their version/track controls describe that episode
    /// rather than the folder item, which has no file to describe.
    fn sources(&self) -> &[MediaSource] {
        self.play_target()
            .and_then(|item| item.media_sources.as_deref())
            .unwrap_or(&[])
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
        // A series or season page plays an episode, so the choice is remembered
        // for the episode whose stream it describes; remembering it under the
        // folder id would never be read back.
        let owner = self
            .play_target()
            .map(|target| target.id.clone())
            .unwrap_or_else(|| self.item_id.clone());
        remember_version(&owner, &source_id);
        self.selected_source = Some(source_id);
        // Stream indexes belong to a media source; retaining one across versions
        // can ask Jellyfin for an unrelated track.
        self.selected_subtitle = None;
        cx.notify();
    }

    /// §6.1 item 1: the backdrop, with the scrim that makes the text over it
    /// readable.
    fn hero(&self, item: &MediaItem, theme: Theme, narrow: bool, cx: &mut Context<Self>) -> Div {
        let backdrop_width = if narrow { 1280 } else { 1920 };
        let backdrop = widgets::backdrop_image_url(&self.session, item, backdrop_width);
        let poster = widgets::card_image_url(&self.session, item, image_type::PRIMARY, 480)
            .or_else(|| widgets::card_image_url(&self.session, item, image_type::THUMB, 480));
        let has_backdrop = backdrop.is_some();
        let height = if narrow {
            DETAIL_HERO_HEIGHT_NARROW
        } else if has_backdrop {
            DETAIL_HERO_HEIGHT
        } else {
            DETAIL_HERO_HEIGHT_COMPACT
        };

        let mut hero = div()
            .relative()
            .w_full()
            .min_h(px(height))
            .flex()
            .flex_col()
            .justify_end()
            .when(!has_backdrop, |hero| hero.justify_center())
            .flex_none()
            .overflow_hidden();

        if let Some(url) = backdrop {
            // Copied out of `theme` so the fallback closure owns it: the closure is
            // stored, so it cannot borrow the function's `theme`.
            let placeholder = theme.image_placeholder;
            hero = hero
                .child(
                    div()
                        .absolute()
                        .inset_0()
                        .rounded(px(RADIUS_CARD))
                        .bg(placeholder),
                )
                .child(
                    gpui::img(url)
                        .object_fit(gpui::ObjectFit::Cover)
                        .absolute()
                        .inset_0()
                        .size_full()
                        .rounded(px(RADIUS_CARD))
                        // A backdrop that fails to decode leaves the placeholder
                        // fill rather than a broken-image glyph.
                        .with_fallback(move || {
                            div()
                                .size_full()
                                .rounded(px(RADIUS_CARD))
                                .bg(placeholder)
                                .into_any_element()
                        }),
                );
        } else {
            // No backdrop: a quiet wash, so the band still reads as a band
            // rather than as a hole above the title.
            hero = hero.rounded(px(RADIUS_CARD)).bg(linear_gradient(
                180.0,
                linear_color_stop(theme.surface, 0.0),
                linear_color_stop(theme.background, 1.0),
            ));
        }

        // Two scrims: the bottom one melts the artwork into the page and carries
        // the title block, the left one clears the column the poster and the text
        // sit in. §4.1 asks for both, and a single bottom gradient leaves text
        // over a bright backdrop unreadable. The band is darker than the artwork
        // so the title keeps its contrast whatever was uploaded.
        hero = hero
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .rounded(px(RADIUS_CARD))
                    .bg(widgets::bottom_scrim(theme, 0.14, 1.0)),
            )
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .rounded(px(RADIUS_CARD))
                    .bg(if narrow {
                        widgets::left_scrim(theme, 0.45, 1.0)
                    } else {
                        widgets::left_scrim(theme, 0.82, 0.68)
                    }),
            )
            .when(has_backdrop, |this| this.child(widgets::artwork_hairline()));

        // Keep the foreground in normal flow. Long titles and wrapped action
        // rows can grow the hero beyond its minimum without clipping the title.
        let gutter = if narrow { SPACE_4 } else { GUTTER };

        // Paint order is child order: the image, then the scrims over it, then
        // the content over the scrims.
        let mut content = div()
            .w_full()
            .flex_none()
            .flex()
            .flex_row()
            .items_end()
            .gap(px(SPACE_6))
            .px(px(gutter))
            .py(px(if narrow { SPACE_4 } else { SPACE_6 }));

        if !narrow && poster.is_some() {
            content = content.child(widgets::poster(
                theme,
                &widgets::display_title(item),
                poster,
                px(HERO_POSTER_WIDTH),
            ));
        }

        content = content.child(
            div()
                .flex_1()
                .flex()
                .flex_col()
                .gap(px(SPACE_3))
                .min_w(px(0.0))
                .when(!narrow, |this| this.max_w(px(HERO_TEXT_WIDTH)))
                .child(self.title_block(item, theme, narrow))
                .child(self.overview_block(item, theme, narrow))
                .child(self.actions(item, theme, cx))
                .when_some(self.feedback(theme, cx), |this, banner| this.child(banner)),
        );

        hero.child(content)
    }

    /// The last action's failure, as a banner rather than a floating line: the
    /// reason a play press did nothing has to be readable over artwork and
    /// impossible to mistake for part of the synopsis.
    fn feedback(&self, theme: Theme, cx: &mut Context<Self>) -> Option<Div> {
        let message = self.action_error.clone()?;
        Some(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(SPACE_2))
                .max_w(px(HERO_TEXT_WIDTH))
                .px(px(SPACE_3))
                .py(px(SPACE_2))
                .rounded(px(RADIUS_SMALL_BUTTON))
                .bg(theme.surface_elevated.opacity(0.94))
                .border_1()
                .border_color(theme.danger.opacity(0.55))
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .text_size(px(SIZE_SECONDARY))
                        .text_color(theme.danger)
                        .child(message),
                )
                .child(button(
                    "detail-refresh-retry",
                    t("Retry"),
                    ButtonKind::Ghost,
                    false,
                    theme,
                    cx.listener(|view, _, _, cx| view.retry_revalidate(cx)),
                )),
        )
    }

    /// Title, tagline, the information line and the genres (§6.1 items 2–6).
    ///
    /// Genres get their own line below the numbers: the numbers answer "what is
    /// this and how long is it", the genres answer "what kind of thing is it",
    /// and mixing them made one unreadable run of text.
    fn title_block(&self, item: &MediaItem, theme: Theme, narrow: bool) -> Div {
        let size = if narrow {
            SIZE_HEADING_1_NARROW
        } else {
            SIZE_HEADING_1
        };
        let mut block = div()
            .flex()
            .flex_col()
            .gap(px(SPACE_1))
            .child(
                div()
                    .text_size(px(size))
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
        if let Some(genres) = genre_line(item) {
            block = block.child(
                div()
                    .text_size(px(SIZE_CAPTION))
                    .text_color(theme.text_tertiary)
                    .child(genres),
            );
        }
        let badges = self.source_badges();
        if !badges.is_empty() {
            block = block.child(
                div()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .items_center()
                    .gap(px(SPACE_1))
                    .children(badges.into_iter().map(|label| badge(label, theme))),
            );
        }
        block
    }

    /// The technical pills for the version the Play button will use.
    ///
    /// Only fields the server sent (§7.3): a missing stream yields no pill
    /// rather than a guess.
    fn source_badges(&self) -> Vec<String> {
        self.active_source().map(source_badges).unwrap_or_default()
    }

    /// Year · runtime · rating · score, as one line.
    ///
    /// A `Vec` rather than a formatted string so the empty case can be detected
    /// and omitted, and so the separator is never the only thing rendered.
    /// Genres are not in here: they are a second line of their own.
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
        if let Some(count) = item.child_count.filter(|count| *count > 0)
            && !self.seasons.is_empty()
        {
            let total = if self.seasons.len() as u32 == count {
                count
            } else {
                self.seasons.len() as u32
            };
            parts.push(t_fmt("{count} seasons", &[("count", &total.to_string())]));
        }
        if let Some(series) = item.series_name.as_ref().filter(|s| !s.is_empty()) {
            parts.push(series.clone());
        }
        parts
    }

    /// §6.1 item 7: the overview, clamped so it cannot push the buttons off the
    /// artwork. A narrow window trades one line of synopsis for the actions.
    fn overview_block(&self, item: &MediaItem, theme: Theme, narrow: bool) -> Div {
        let text = item
            .overview
            .clone()
            .filter(|text| !text.is_empty())
            .unwrap_or_else(|| t("No description available."));
        div()
            .w_full()
            .text_size(px(SIZE_SECONDARY))
            .text_color(theme.text_muted)
            .line_clamp(if narrow {
                OVERVIEW_CLAMP_NARROW
            } else {
                OVERVIEW_CLAMP
            })
            .child(text)
    }

    /// §6.1 item 8 and §9.1: one filled primary, the restart, then icon actions.
    ///
    /// The primary action is the one the user most likely wants: Continue with
    /// its timestamp when there is progress, Play when there is none. "Play from
    /// start" only exists in the resumed case, so the two choices are never
    /// ambiguous and a half-watched film still starts over in one click.
    fn actions(&self, item: &MediaItem, theme: Theme, cx: &mut Context<Self>) -> Div {
        let resume = self.play_target().and_then(resume_point);
        let resume_now = resume.is_some();
        let playing = self.playing;
        let played = item.is_played();
        let favourite = item.is_favorite();
        let target = self.play_target().is_some();
        let waiting = self.awaiting_target(item);

        let mut row = div()
            .flex()
            .flex_row()
            .flex_wrap()
            .items_center()
            .gap(px(SPACE_2));

        // A Play button that is present while the episode list is still loading
        // is not a dead button: the press is remembered and starts the episode.
        if target || waiting {
            row = row.child(action_button(
                "detail-play",
                Some(Icon::Play),
                primary_label(resume, playing),
                ButtonKind::Primary,
                playing,
                theme,
                cx.listener(move |view, _, _, cx| view.play(resume_now, cx)),
            ));
        }
        if resume.is_some() {
            row = row.child(action_button(
                "detail-restart",
                Some(Icon::Restart),
                t("Play from start"),
                ButtonKind::Secondary,
                playing,
                theme,
                cx.listener(|view, _, _, cx| view.play(false, cx)),
            ));
        }

        row = row
            .child(icon_button(
                "detail-favourite",
                Icon::Heart,
                Some(
                    if favourite {
                        t("Unfavourite")
                    } else {
                        t("Favourite")
                    }
                    .into(),
                ),
                favourite,
                self.toggling,
                theme,
                cx.listener(|view, _, _, cx| view.toggle_favourite(cx)),
            ))
            .child(icon_button(
                "detail-played",
                Icon::Check,
                Some(
                    if played {
                        t("Unwatch")
                    } else {
                        t("Mark watched")
                    }
                    .into(),
                ),
                played,
                self.toggling,
                theme,
                cx.listener(|view, _, _, cx| view.toggle_played(cx)),
            ));

        if !target && !waiting {
            row = row.child(
                div()
                    .text_size(px(SIZE_SECONDARY))
                    .text_color(theme.text_muted)
                    .child(self.no_target_reason(item)),
            );
        }

        // The administrative actions stay behind one overflow icon so they can
        // never compete with Play (§6.1).
        if matches!(
            item.item_type.as_str(),
            "Movie" | "Series" | "Episode" | "MusicAlbum" | "Season"
        ) {
            row = row.child(self.overflow_menu(item, theme, cx));
        }
        row
    }

    /// Why there is no Play button, in the user's terms.
    fn no_target_reason(&self, item: &MediaItem) -> String {
        match item.item_type.as_str() {
            "Series" => match &self.next_up {
                Load::Failed(message) => message.clone(),
                _ => t("There is no next episode to play."),
            },
            "Season" => t("There are no episodes to play."),
            _ => t("Pick an episode below to play this."),
        }
    }

    /// The server-side actions, behind one button.
    ///
    /// Identify, Edit Metadata and Missing Episodes change the library rather
    /// than play it, and most people never use them. Lined up beside Play they
    /// gave every visitor five equal-weight buttons and buried the one that
    /// matters; one overflow keeps them reachable without competing with it.
    fn overflow_menu(&self, item: &MediaItem, theme: Theme, cx: &mut Context<Self>) -> AnyElement {
        let open = self.menu_open;
        let admin = matches!(
            item.item_type.as_str(),
            "Movie" | "Series" | "Episode" | "MusicAlbum" | "Season"
        );
        let series = item.item_type == "Series";

        let mut panel = div()
            .flex()
            .flex_col()
            .gap_0p5()
            .p(px(SPACE_1))
            .w(px(220.0))
            .rounded(px(RADIUS_DIALOG))
            .bg(theme.surface_elevated)
            .border_1()
            .border_color(theme.border)
            .shadow(vec![
                BoxShadow::new(px(0.0), px(8.0), theme.shadow)
                    .blur_radius(px(20.0))
                    .spread_radius(px(-4.0)),
            ]);

        if admin {
            panel = panel
                .child(menu_row(
                    "detail-identify",
                    t("Identify"),
                    theme,
                    cx.listener(|view, _, _, cx| {
                        view.menu_open = false;
                        view.open_dialog(DialogKind::Identify, cx);
                    }),
                ))
                .child(menu_row(
                    "detail-metadata",
                    t("Edit Metadata"),
                    theme,
                    cx.listener(|view, _, _, cx| {
                        view.menu_open = false;
                        view.open_dialog(DialogKind::Metadata, cx);
                    }),
                ));
        }
        if series {
            panel = panel.child(menu_row(
                "detail-missing",
                t("Missing Episodes"),
                theme,
                cx.listener(|view, _, _, cx| {
                    view.menu_open = false;
                    view.open_dialog(DialogKind::MissingEpisodes, cx);
                }),
            ));
        }

        div()
            .relative()
            .when(open, |wrapper| {
                wrapper.on_mouse_down_out(cx.listener(|view, _, _, cx| {
                    view.menu_open = false;
                    cx.notify();
                }))
            })
            .child(icon_button(
                "detail-more",
                Icon::More,
                None,
                false,
                false,
                theme,
                cx.listener(|view, _, _, cx| {
                    view.menu_open = !view.menu_open;
                    cx.notify();
                }),
            ))
            .when(open, |wrapper| {
                wrapper.child(
                    gpui::deferred(
                        gpui::anchored()
                            .anchor(gpui::Anchor::TopLeft)
                            .offset(gpui::point(px(0.0), px(44.0)))
                            .snap_to_window_with_margin(px(SPACE_2))
                            .child(panel),
                    )
                    .priority(2),
                )
            })
            .into_any_element()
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
            let (_, text, border) = selection(selected, theme);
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
                .rounded(px(RADIUS_CARD))
                // Versions use the same raised card language as Settings. The
                // selected row is one step lighter and keeps the accent edge.
                .bg(if selected {
                    theme.surface_raised
                } else {
                    theme.surface
                })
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
                        // Selected is marked by an icon as well as the border, so it
                        // survives a monochrome display or a colour-blind palette.
                        .when(selected, |this| {
                            this.child(icon(Icon::Check, INLINE_ICON_SIZE, theme.accent))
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
    fn track_section(&self, theme: Theme, cx: &mut Context<Self>) -> Option<Div> {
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

        let mut rows = div().flex().flex_col().gap_3().w_full();

        if !audio.is_empty() {
            rows = rows.child(track_rows(&t("Audio"), audio, theme));
        }
        if !subtitles.is_empty() {
            let selected = self.selected_subtitle;
            let mut subtitle_rows = div().flex().flex_col().gap_1().child(
                div()
                    .text_size(px(SIZE_CAPTION))
                    .text_color(theme.text_tertiary)
                    .child(t("Subtitles")),
            );
            subtitle_rows = subtitle_rows.child(selectable_subtitle_row(
                "subtitle-default".into(),
                t("Default"),
                selected.is_none(),
                theme,
                cx.listener(|view, _, _, cx| {
                    view.selected_subtitle = None;
                    cx.notify();
                }),
            ));
            for stream in source
                .media_streams
                .iter()
                .filter(|stream| stream.stream_type == "Subtitle")
            {
                let index = stream.index;
                subtitle_rows = subtitle_rows.child(selectable_subtitle_row(
                    SharedString::from(format!("subtitle-{index}")),
                    track_label(stream),
                    selected == Some(index),
                    theme,
                    cx.listener(move |view, _, _, cx| {
                        view.selected_subtitle = Some(index);
                        cx.notify();
                    }),
                ));
            }
            rows = rows.child(subtitle_rows);
        }
        Some(
            div()
                .flex()
                .flex_col()
                .gap_2()
                .w_full()
                .child(section_title(&t("Audio and Subtitles"), theme))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .w_full()
                        .max_w(px(HERO_TEXT_WIDTH))
                        .p(px(SPACE_4))
                        .rounded(px(RADIUS_CARD))
                        .bg(theme.surface)
                        .child(rows),
                ),
        )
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
                    .and_then(|_client| person_avatar(&self.session, person));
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
                                let initials = initials(&name);
                                this.child(
                                    gpui::img(url)
                                        .object_fit(gpui::ObjectFit::Cover)
                                        .size_full()
                                        .with_fallback(move || {
                                            div()
                                                .size_full()
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .bg(theme.image_placeholder)
                                                .text_size(px(SIZE_BODY))
                                                .text_color(theme.text_muted)
                                                .child(initials.clone())
                                                .into_any_element()
                                        }),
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

    /// Studios and tags the server supplied, shown as compact chip rows.
    fn tags_section(&self, item: &MediaItem, theme: Theme) -> Option<Div> {
        let names = |items: Option<&Vec<tsukimi_core::models::SGTitem>>| -> Vec<String> {
            items
                .into_iter()
                .flatten()
                .filter_map(|item| {
                    let name = item.name.trim();
                    (!name.is_empty()).then(|| name.to_string())
                })
                .collect()
        };
        let studios = names(item.studios.as_ref());
        let tags = names(item.tags.as_ref());
        if studios.is_empty() && tags.is_empty() {
            return None;
        }
        let mut section = div().flex().flex_col().gap_2().w_full();
        for (label, values) in [(t("Studios"), studios), (t("Tags"), tags)] {
            if values.is_empty() {
                continue;
            }
            section = section.child(
                div()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .items_center()
                    .gap_1()
                    .child(
                        div()
                            .text_size(px(SIZE_CAPTION))
                            .text_color(theme.text_tertiary)
                            .child(label),
                    )
                    .children(values.into_iter().map(|value| widgets::chip(value, theme))),
            );
        }
        Some(section)
    }

    /// §6.1 item 12: similar titles, as a scrolling row of poster cards.
    fn similar_section(&self, theme: Theme, cx: &mut Context<Self>) -> Option<Div> {
        if let Load::Failed(message) = &self.similar {
            return Some(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .w_full()
                    .child(section_title(&t("More Like This"), theme))
                    .child(widgets::error_block_inline(message, theme))
                    .child(widgets::ghost_button(
                        "similar-retry",
                        t("Retry"),
                        theme,
                        cx.listener(|view, _, _, cx| {
                            if matches!(view.similar, Load::Failed(_)) {
                                view.similar = Load::Idle;
                                view.load_similar(cx);
                                cx.notify();
                            }
                        }),
                    )),
            );
        }
        let items = self.similar.ready()?;
        if items.is_empty() {
            return None;
        }
        let cards = items.iter().map(|item| {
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
            .children(self.seasons.iter().map(|season| {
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
                    .rounded(px(RADIUS_SMALL_BUTTON))
                    .cursor_pointer()
                    .bg(fill)
                    .border_1()
                    .border_color(if selected { border } else { theme.border })
                    .text_size(px(SIZE_SECONDARY))
                    .text_color(text)
                    .hover(move |style| style.bg(theme.surface_hover))
                    .on_click(cx.listener(move |view, _, _, cx| {
                        if view.selected_season.as_deref() == Some(id.as_str()) {
                            return;
                        }
                        view.selected_season = Some(id.clone());
                        view.episodes = Load::Loading;
                        view.episode_scroll = UniformListScrollHandle::new();
                        view.load_episodes(cx);
                        cx.notify();
                    }))
                    .child(label)
            }))
    }

    /// §6.2: the continue-watching row, straight from the server's next-up call.
    fn continue_block(&self, theme: Theme, narrow: bool, cx: &mut Context<Self>) -> Option<Div> {
        let episode = self.next_up.ready()?.as_ref()?;
        let label = t("Continue Watching");
        Some(
            div()
                .flex()
                .flex_col()
                .gap_2()
                .w_full()
                .child(section_title(&label, theme))
                .child(self.episode_row(episode, theme, narrow, cx, Some(label))),
        )
    }

    /// §6.3's episode card: thumbnail, number, title, duration, overview,
    /// progress.
    ///
    /// Returns `Stateful<Div>` because the row is clickable and so carries an id.
    /// Clicking the row opens the episode's own detail page — where a long
    /// overview, versions and subtitle choices live — and the button plays it
    /// directly, so neither a browse nor a play needs two clicks.
    fn episode_row(
        &self, episode: &MediaItem, theme: Theme, narrow: bool, cx: &mut Context<Self>,
        prefix: Option<String>,
    ) -> Stateful<Div> {
        let nav = self.nav.clone();
        let id = episode.id.clone();
        let thumb = widgets::card_image_url(&self.session, episode, image_type::THUMB, 320)
            .or_else(|| widgets::card_image_url(&self.session, episode, image_type::PRIMARY, 320))
            .or_else(|| widgets::card_image_url(&self.session, episode, image_type::BACKDROP, 320));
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
        let resume = resume_point(episode);
        let progress = episode
            .user_data
            .as_ref()
            .and_then(|data| data.played_percentage)
            .filter(|percent| *percent > 0.0 && *percent < 100.0)
            .map(|percent| (percent / 100.0) as f32)
            .or_else(|| {
                let (position, runtime) = (resume?, episode.runtime_seconds()?);
                (runtime > 0.0).then(|| (position / runtime) as f32)
            });
        let episode_for_play = episode.clone();
        let resumes = resume.is_some();

        div()
            // An id is required before any interaction builder: `on_click` lives on
            // `StatefulInteractiveElement`, which only `Stateful<Div>` implements.
            // The id is the item id, never its translated title.
            .id(SharedString::from(format!("episode-row-{id}")))
            .flex()
            .flex_row()
            .items_center()
            .gap_3()
            .w_full()
            .h(px(EPISODE_ROW_HEIGHT))
            .p(px(8.0))
            .overflow_hidden()
            .rounded(px(RADIUS_CARD))
            .hover(move |style| style.bg(theme.surface_hover))
            .child(
                div()
                    .relative()
                    .flex_none()
                    .w(px(EPISODE_THUMB_WIDTH))
                    .h(px(EPISODE_THUMB_WIDTH * 9.0 / 16.0))
                    .child(widgets::artwork(
                        thumb,
                        theme,
                        px(EPISODE_THUMB_WIDTH),
                        px(EPISODE_THUMB_WIDTH * 9.0 / 16.0),
                        &episode.name,
                        SharedString::from(format!("episode-art-{id}")),
                    ))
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
                    .when(!overview.is_empty() && !narrow, |this| {
                        this.child(
                            div()
                                .w_full()
                                .text_size(px(SIZE_CAPTION))
                                .text_color(theme.text_muted)
                                .line_clamp(2)
                                .child(overview),
                        )
                    })
                    .when_some(resume, |this, resume| {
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
            .child(action_button(
                SharedString::from(format!(
                    "{}-{id}",
                    match prefix {
                        Some(_) => "episode-continue",
                        None => "episode-play",
                    }
                )),
                Some(Icon::Play),
                if resumes { t("Continue") } else { t("Play") },
                ButtonKind::Secondary,
                self.playing,
                theme,
                cx.listener(move |view, _, _, cx| {
                    cx.stop_propagation();
                    view.play_item(episode_for_play.clone(), resumes, cx);
                }),
            ))
            .cursor_pointer()
            .on_click(move |_, _, cx| nav.detail(id.clone(), cx))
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

    fn episode_list(&self, theme: Theme, narrow: bool, cx: &mut Context<Self>) -> AnyElement {
        match &self.episodes {
            Load::Idle | Load::Loading => widgets::spinner(theme),
            Load::Failed(message) => div()
                .flex()
                .flex_col()
                .gap_2()
                .child(widgets::error_block(message, theme))
                .child(widgets::ghost_button(
                    "episodes-retry",
                    t("Retry"),
                    theme,
                    cx.listener(|view, _, _, cx| {
                        if matches!(view.episodes, Load::Failed(_)) {
                            view.episodes = Load::Idle;
                            view.load_episodes(cx);
                            cx.notify();
                        }
                    }),
                ))
                .into_any_element(),
            Load::Ready(episodes) if episodes.is_empty() => {
                widgets::empty_block(&t("No episodes in this season."), theme)
            }
            Load::Ready(episodes) => {
                let count = episodes.len();
                // Keep the list independently virtualised: a 100-episode season
                // must not build every row element on each detail repaint.
                let height = (count as f32 * EPISODE_ROW_HEIGHT).clamp(EPISODE_ROW_HEIGHT, 560.0);
                uniform_list(
                    "detail-episodes",
                    count,
                    cx.processor(move |view, range: std::ops::Range<usize>, _window, cx| {
                        let Load::Ready(episodes) = &view.episodes else {
                            return Vec::new();
                        };
                        range
                            .filter_map(|index| {
                                episodes.get(index).map(|episode| {
                                    view.episode_row(episode, theme, narrow, cx, None)
                                        .into_any_element()
                                })
                            })
                            .collect()
                    }),
                )
                .track_scroll(&self.episode_scroll)
                .w_full()
                .h(px(height))
                .into_any_element()
            }
        }
    }
}

impl Render for DetailView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let _timer = crate::perf::time("detail.render");
        self.load(cx);
        if self._theme_watch.is_none() {
            self._theme_watch = Some(Theme::observe_repaint(cx));
        }

        let theme = *Theme::current(cx);
        let viewport = f32::from(window.viewport_size().width);
        let narrow = crate::library::shell::content_width(viewport, false) < BREAKPOINT_NARROW;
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
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap_3()
                        .child(widgets::error_block(message, theme))
                        .child(widgets::ghost_button(
                            "detail-retry",
                            t("Retry"),
                            theme,
                            cx.listener(|view, _, _, cx| view.retry(cx)),
                        )),
                );
            }
            Load::Ready(item) => {
                container = container.child(self.hero(item, theme, narrow, cx));

                let mut body = div()
                    .flex()
                    .flex_col()
                    // One rhythm for every section after the hero. The version
                    // and track cards are the two the page normally ends on, so
                    // the extra bottom inset gives them a deliberate finish.
                    .gap(px(if narrow { SPACE_6 } else { SPACE_8 }))
                    .w_full()
                    .px(px(if narrow { SPACE_4 } else { GUTTER }))
                    .pt(px(if narrow { SPACE_4 } else { SPACE_6 }))
                    .pb(px(SPACE_12));

                if let Some(tags) = self.tags_section(item, theme) {
                    body = body.child(tags);
                }
                if let Some(versions) = self.version_selector(theme, cx) {
                    body = body.child(versions);
                }
                if let Some(tracks) = self.track_section(theme, cx) {
                    body = body.child(tracks);
                }
                if let Some(continue_row) = self.continue_block(theme, narrow, cx) {
                    body = body.child(continue_row);
                }
                if item.item_type == "Series"
                    && let Load::Failed(message) = &self.next_up
                {
                    body = body
                        .child(widgets::error_block_inline(message, theme))
                        .child(widgets::ghost_button(
                            "next-up-retry",
                            t("Retry"),
                            theme,
                            cx.listener(|view, _, _, cx| {
                                if matches!(view.next_up, Load::Failed(_)) {
                                    view.next_up = Load::Idle;
                                    view.load_next_up(cx);
                                    cx.notify();
                                }
                            }),
                        ));
                }

                let episodic = matches!(item.item_type.as_str(), "Series" | "Season" | "Episode");
                if episodic {
                    body = body.child(section_title(&t("Episodes"), theme));
                    if let Some(message) = &self.seasons_error {
                        body = body.child(widgets::error_block_inline(message, theme));
                    }
                    if !self.seasons.is_empty() {
                        body = body.child(self.season_picker(theme, cx));
                    }
                    if !self.seasons.is_empty() || self.selected_season.is_some() {
                        body = body.child(self.episode_list(theme, narrow, cx));
                    }
                }

                if let Some(cast) = self.cast_section(item, theme) {
                    body = body.child(cast);
                }
                if let Some(similar) = self.similar_section(theme, cx) {
                    body = body.child(similar);
                }

                container = container.child(body);
            }
        }

        container.when_some(self.dialog.clone(), |this, dialog| this.child(dialog))
    }
}

// ---------------------------------------------------------------------------
// Play decisions
// ---------------------------------------------------------------------------

/// Where a Continue action should start, or `None` when the title has no progress
/// worth continuing.
///
/// Three cases are not progress: a server that reports no position, an item the
/// server already marked played, and a position inside the last few seconds of
/// the runtime — stopping there is how a title ends, not how it is paused.
fn resume_point(item: &MediaItem) -> Option<f64> {
    if item.is_played() {
        return None;
    }
    let seconds = item.resume_seconds();
    if seconds < MIN_RESUME_SECONDS {
        return None;
    }
    match item.runtime_seconds() {
        Some(runtime) if runtime > 0.0 && seconds >= runtime - RESUME_TAIL_SECONDS => None,
        _ => Some(seconds),
    }
}

/// The episode a Season page's Play button acts on.
///
/// The season's first unfinished episode: a half-watched one is what "Continue"
/// means, otherwise the first unplayed, otherwise the first episode of the season
/// (a fully watched season replays from its start).
fn season_target(episodes: &[MediaItem]) -> Option<&MediaItem> {
    episodes
        .iter()
        .find(|episode| resume_point(episode).is_some())
        .or_else(|| episodes.iter().find(|episode| !episode.is_played()))
        .or_else(|| episodes.first())
}

/// The player's queue for `item`: the loaded season's episodes, but only when
/// `item` is one of them.
///
/// A next-up episode can belong to another season than the one the page shows.
/// Pairing it with this season's list would make the player's next episode jump
/// backwards a year; an empty queue is the honest answer.
fn queue_for(item: &MediaItem, episodes: &Load<Vec<MediaItem>>) -> Vec<MediaItem> {
    match episodes {
        Load::Ready(list)
            if item.item_type == "Episode" && list.iter().any(|episode| episode.id == item.id) =>
        {
            list.clone()
        }
        _ => Vec::new(),
    }
}

/// The first reason not to act on a play press, in the order the user meets them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PlayBlocker {
    /// `ui-media` never installed a player handler: nothing could open the URL.
    NoPlayer,
    /// The previous press is still negotiating; a double click is one play.
    AlreadyStarting,
    /// No signed-in client to negotiate with.
    SignedOut,
}

/// Whether a play press may start a negotiation, and if not, why.
///
/// Pure so the ordering is testable without a window: a double click must be
/// swallowed *after* the two conditions that deserve an error message, or the
/// second click would replace "the player is missing" with silence.
fn play_blocker(playing: bool, player_available: bool, signed_in: bool) -> Option<PlayBlocker> {
    if !player_available {
        return Some(PlayBlocker::NoPlayer);
    }
    if playing {
        return Some(PlayBlocker::AlreadyStarting);
    }
    if !signed_in {
        return Some(PlayBlocker::SignedOut);
    }
    None
}

/// The label of the primary Play/Continue button.
fn primary_label(resume: Option<f64>, playing: bool) -> String {
    if playing {
        return t("Starting…");
    }
    match resume {
        Some(seconds) => t_fmt(
            "Continue {time}",
            &[("time", &format_seconds(seconds as i64))],
        ),
        None => t("Play"),
    }
}

/// Up to three genre names, for the line below the numbers.
fn genre_line(item: &MediaItem) -> Option<String> {
    let genres = item.genres.as_ref().filter(|genres| !genres.is_empty())?;
    let names: Vec<&str> = genres
        .iter()
        .map(|genre| genre.name.trim())
        .filter(|name| !name.is_empty())
        .take(3)
        .collect();
    (!names.is_empty()).then(|| names.join(", "))
}

/// A technical pill over the artwork.
fn badge(label: String, theme: Theme) -> Div {
    div()
        .px(px(SPACE_2))
        .py(px(2.0))
        .rounded(px(RADIUS_SMALL_BUTTON))
        .bg(theme.surface.opacity(0.55))
        .border_1()
        .border_color(theme.border.opacity(0.8))
        .text_size(px(SIZE_CAPTION))
        .text_color(theme.text_muted)
        .child(label)
}

// ---------------------------------------------------------------------------
// Data mapping
// ---------------------------------------------------------------------------

/// One row of the detail page's overflow menu.
fn menu_row(
    id: &'static str, label: String, theme: Theme,
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut gpui::App) + 'static,
) -> Stateful<Div> {
    div()
        .id(SharedString::from(format!("menu:{id}")))
        .px(px(SPACE_3))
        .py(px(SPACE_2))
        .rounded(px(RADIUS_SMALL_BUTTON))
        .text_size(px(SIZE_BODY))
        .text_color(theme.text)
        .cursor_pointer()
        .hover(move |style| style.bg(theme.surface_hover))
        .on_click(on_click)
        .child(label)
}

/// A person's headshot, when the server reported one for them.
fn person_avatar(session: &Session, person: &MediaItem) -> Option<String> {
    let tag = person
        .image_tags
        .as_ref()
        .and_then(|tags| tags.primary.clone())
        .or_else(|| person.primary_image_tag.clone())
        .filter(|tag| !tag.is_empty())?;
    let source = ImageSource::primary(person.id.clone());
    widgets::cached_token_image_url(session, &person.id, "person-avatar", 144, |client| {
        client
            .image_url(
                &source,
                &ImageOptions::avatar().width(144).height(144),
                Some(&tag),
            )
            .ok()
    })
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

fn selectable_subtitle_row(
    id: SharedString, label: String, selected: bool, theme: Theme,
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut gpui::App) + 'static,
) -> Stateful<Div> {
    let mut row = div()
        .id(id)
        .flex()
        .items_center()
        .gap_2()
        .px_2()
        .py_1()
        .rounded(px(RADIUS_SMALL_BUTTON))
        .cursor_pointer()
        .bg(if selected {
            theme.selected_overlay
        } else {
            theme.surface
        })
        .text_size(px(SIZE_SECONDARY))
        .text_color(if selected {
            theme.text
        } else {
            theme.text_muted
        })
        .hover(move |style| style.bg(theme.surface_hover))
        .on_click(on_click);
    if selected {
        row = row.child(icon(Icon::Check, INLINE_ICON_SIZE, theme.accent));
    }
    row.child(label)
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
    let mut parts = source_badges(source);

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

/// The resolution, video codec and audio summary of a source, as pills.
///
/// Same fields, same order as the version row's technical line, so the badge row
/// over the artwork and the version list below cannot disagree.
fn source_badges(source: &MediaSource) -> Vec<String> {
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
        && let Some(summary) = audio_summary(audio)
    {
        parts.push(summary);
    }
    parts
}

/// Codec and channel layout/channel count of an audio stream, when the server
/// sent either.
fn audio_summary(stream: &MediaStream) -> Option<String> {
    let mut parts: Vec<String> = Vec::new();
    if let Some(codec) = stream.codec.as_ref().filter(|codec| !codec.is_empty()) {
        parts.push(codec.to_uppercase());
    }
    if let Some(layout) = stream
        .channel_layout
        .as_ref()
        .filter(|layout| !layout.is_empty())
    {
        parts.push(layout.clone());
    } else if let Some(channels) = stream.channels {
        parts.push(format!("{channels} ch"));
    }
    (!parts.is_empty()).then(|| parts.join(" "))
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
    fn the_metadata_line_carries_the_numbers_and_genres_have_their_own_line() {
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
        assert_eq!(view.meta_parts(&item), vec!["2019", "2:15:00", "PG-13"]);
        assert_eq!(genre_line(&item).as_deref(), Some("Drama, Thriller"));
    }

    #[test]
    fn a_bare_item_has_neither_metadata_nor_genres() {
        assert_eq!(genre_line(&MediaItem::default()), None);
        let nameless_genres = MediaItem {
            genres: Some(vec![tsukimi_core::models::SGTitem {
                name: "  ".into(),
                id: Default::default(),
            }]),
            ..MediaItem::default()
        };
        assert_eq!(
            genre_line(&nameless_genres),
            None,
            "a genre with no name must not produce a blank line"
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
    fn missing_metadata_fields_do_not_leave_empty_segments() {
        let nav = Nav::new(
            crate::library::nav::SharedRouter::new(crate::library::router::Route::Home),
            Session::detached(),
        );
        let view = DetailView::new(nav, "x".into());
        let item = MediaItem {
            // The test movie has a duration but no year, rating, score or genres.
            run_time_ticks: Some(100_000_000),
            official_rating: Some(String::new()),
            genres: Some(Vec::new()),
            ..MediaItem::default()
        };

        assert_eq!(view.meta_parts(&item), vec!["0:10"]);
        assert!(
            !view.meta_parts(&item).join(" · ").contains("··"),
            "separators are built between values, never around absent ones"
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

    #[test]
    fn a_cached_detail_seeds_the_page_before_any_request() {
        let session = Session::detached();
        let item = MediaItem {
            id: "movie-1".into(),
            name: "Cached Movie".into(),
            item_type: "Movie".into(),
            ..MediaItem::default()
        };
        session.cache().put_item(Arc::new(item.clone()));
        let nav = Nav::new(
            crate::library::nav::SharedRouter::new(crate::library::router::Route::Home),
            session,
        );

        let view = DetailView::new(nav, "movie-1".into());
        assert_eq!(
            view.item.ready().map(|item| item.name.as_str()),
            Some("Cached Movie"),
            "returning to a detail page must not show a spinner"
        );
    }

    #[test]
    fn a_cached_series_restores_its_season_and_episodes() {
        let session = Session::detached();
        let series = MediaItem {
            id: "series-1".into(),
            name: "Cached Series".into(),
            item_type: "Series".into(),
            ..MediaItem::default()
        };
        let season = MediaItem {
            id: "season-1".into(),
            name: "Season 1".into(),
            item_type: "Season".into(),
            series_id: Some("series-1".into()),
            ..MediaItem::default()
        };
        let episode = MediaItem {
            id: "episode-1".into(),
            name: "Pilot".into(),
            item_type: "Episode".into(),
            series_id: Some("series-1".into()),
            season_id: Some("season-1".into()),
            ..MediaItem::default()
        };
        let cache = session.cache();
        cache.put_item(Arc::new(series));
        cache.put_items(
            ShelfKey::Seasons("series-1".into()),
            Arc::from(vec![season]),
        );
        cache.put_items(
            ShelfKey::Episodes {
                series_id: "series-1".into(),
                season_id: "season-1".into(),
            },
            Arc::from(vec![episode]),
        );
        let nav = Nav::new(
            crate::library::nav::SharedRouter::new(crate::library::router::Route::Home),
            session,
        );

        let view = DetailView::new(nav, "series-1".into());
        assert_eq!(view.selected_season.as_deref(), Some("season-1"));
        assert_eq!(view.episodes.ready().map(Vec::len), Some(1));
    }

    /// A fresh cache hit skips revalidation, so the continue-watching episode
    /// and the similar row would otherwise stay empty forever. Both are cached
    /// independently and must be restored with the item.
    #[test]
    fn a_cached_series_restores_next_up_and_similar() {
        let session = Session::detached();
        let series = MediaItem {
            id: "series-1".into(),
            name: "Cached Series".into(),
            item_type: "Series".into(),
            ..MediaItem::default()
        };
        let season = MediaItem {
            id: "season-1".into(),
            item_type: "Season".into(),
            series_id: Some("series-1".into()),
            ..MediaItem::default()
        };
        let cache = session.cache();
        cache.put_item(Arc::new(series));
        cache.put_items(
            ShelfKey::Seasons("series-1".into()),
            Arc::from(vec![season]),
        );
        cache.put_items(
            ShelfKey::SeriesNextUp("series-1".into()),
            Arc::from(vec![MediaItem {
                id: "next-episode".into(),
                item_type: "Episode".into(),
                series_id: Some("series-1".into()),
                ..MediaItem::default()
            }]),
        );
        cache.put_items(
            ShelfKey::Similar("series-1".into()),
            Arc::from(vec![MediaItem {
                id: "similar-1".into(),
                item_type: "Series".into(),
                ..MediaItem::default()
            }]),
        );
        let nav = Nav::new(
            crate::library::nav::SharedRouter::new(crate::library::router::Route::Home),
            session,
        );

        let view = DetailView::new(nav, "series-1".into());
        assert_eq!(
            view.next_up
                .ready()
                .and_then(|episode| episode.as_ref())
                .map(|episode| episode.id.as_str()),
            Some("next-episode"),
            "a cached series must restore its Continue Watching episode"
        );
        assert_eq!(
            view.similar.ready().map(Vec::len),
            Some(1),
            "a cached series must restore its More Like This row"
        );
        assert!(
            view.loaded_at.is_some(),
            "a complete cached page still counts as fresh"
        );
    }

    /// The item can be cached while the seasons are not (the seasons request
    /// failed last time, or the library changed). Skipping revalidation on the
    /// fresh item alone would then hide the whole episode area.
    #[test]
    fn a_cached_series_without_seasons_is_revalidated() {
        let session = Session::detached();
        session.cache().put_item(Arc::new(MediaItem {
            id: "series-1".into(),
            item_type: "Series".into(),
            ..MediaItem::default()
        }));
        let nav = Nav::new(
            crate::library::nav::SharedRouter::new(crate::library::router::Route::Home),
            session,
        );
        let view = DetailView::new(nav, "series-1".into());
        assert!(
            view.loaded_at.is_none(),
            "an incomplete cached page must be revalidated"
        );
    }

    /// The guard the page-level request uses: a response from before an account
    /// switch is not applied, even though its own generation still matches.
    #[test]
    fn a_response_from_before_an_account_switch_is_not_applied() {
        let server = crate::library::data::test_support::FakeServer::home();
        let session = server.session();
        let nav = Nav::new(
            crate::library::nav::SharedRouter::new(crate::library::router::Route::Home),
            session.clone(),
        );
        let view = DetailView::new(nav, "movie-1".into());
        let generation = view.item_generation;
        let epoch = session.cache().epoch();

        session.use_account(&server.account("u2"));
        assert_eq!(
            view.late_response(generation, epoch),
            LateResponse::SessionChanged
        );
        assert_eq!(
            view.late_response(generation.wrapping_add(1), session.cache().epoch()),
            LateResponse::Superseded
        );
        assert_eq!(
            view.late_response(generation, session.cache().epoch()),
            LateResponse::Apply,
            "the current account's answer still applies"
        );
    }

    // -----------------------------------------------------------------------
    // Play/Continue decisions
    // -----------------------------------------------------------------------

    fn watched_item(type_: &str, position_seconds: Option<f64>, runtime: Option<u64>) -> MediaItem {
        MediaItem {
            id: format!("item-{type_}"),
            item_type: type_.into(),
            run_time_ticks: runtime,
            user_data: Some(tsukimi_core::models::UserData {
                playback_position_ticks: position_seconds
                    .map(tsukimi_core::models::seconds_to_ticks),
                ..Default::default()
            }),
            ..MediaItem::default()
        }
    }

    /// The exact case the page has to get right: a half-watched film offers
    /// Continue with its timestamp and Play from start, not a bare Play.
    #[test]
    fn progress_becomes_a_timestamped_continue_and_a_restart() {
        let movie = watched_item("Movie", Some(2534.0), Some(42_000_000_000));
        assert_eq!(resume_point(&movie), Some(2534.0));
        assert_eq!(
            primary_label(resume_point(&movie), false),
            t_fmt("Continue {time}", &[("time", &format_seconds(2534))])
        );
        assert!(primary_label(resume_point(&movie), false).contains("42:14"));

        let fresh = watched_item("Movie", Some(0.0), Some(42_000_000_000));
        assert_eq!(resume_point(&fresh), None);
        assert_eq!(primary_label(None, false), t("Play"));
        assert_eq!(primary_label(None, true), t("Starting…"));
    }

    #[test]
    fn a_finished_or_unusable_position_is_not_progress() {
        let played = MediaItem {
            user_data: Some(tsukimi_core::models::UserData {
                playback_position_ticks: Some(tsukimi_core::models::seconds_to_ticks(600.0)),
                played: true,
                ..Default::default()
            }),
            ..MediaItem::default()
        };
        assert_eq!(resume_point(&played), None, "a played item starts over");

        // Stopped two seconds before the end: that is the credits, not a pause.
        let nearly_done = watched_item("Episode", Some(1498.0), Some(15_000_000_000));
        assert_eq!(resume_point(&nearly_done), None);

        let sub_second = watched_item("Episode", Some(1.5), Some(1_500_000_000));
        assert_eq!(resume_point(&sub_second), None, "noise is not progress");

        // No runtime reported: the position is still progress, since no other
        // field contradicts it.
        let unknown_runtime = watched_item("Episode", Some(240.0), None);
        assert_eq!(resume_point(&unknown_runtime), Some(240.0));
    }

    #[test]
    fn a_season_plays_its_first_unfinished_episode() {
        let first = watched_item("Episode", None, None);
        let second = watched_item("Episode", Some(300.0), Some(15_000_000_000));
        let third = watched_item("Episode", None, None);
        let episodes = vec![first.clone(), second.clone(), third.clone()];
        assert_eq!(
            season_target(&episodes).map(|episode| episode.id.clone()),
            Some(second.id.clone()),
            "a half-watched episode is the one Continue means"
        );

        let fresh = vec![first.clone(), third.clone()];
        assert_eq!(
            season_target(&fresh).map(|episode| episode.id.clone()),
            Some(first.id.clone()),
            "with nothing in progress, the season starts at its first episode"
        );

        assert!(season_target(&[]).is_none());
    }

    /// The queue handed to the player must never point at another season's
    /// first episode: the multi-season regression this guards.
    #[test]
    fn the_player_queue_only_contains_the_season_the_episode_belongs_to() {
        let in_season = watched_item("Episode", None, None);
        let other = MediaItem {
            id: "episode-other".into(),
            item_type: "Episode".into(),
            ..MediaItem::default()
        };
        let episodes = Load::Ready(vec![in_season.clone(), other.clone()]);
        assert_eq!(queue_for(&in_season, &episodes).len(), 2);
        assert!(
            queue_for(&other, &Load::Idle).is_empty(),
            "nothing loaded means no queue"
        );
        assert!(
            queue_for(&in_season, &Load::Loading).is_empty(),
            "a loading list is not a queue yet"
        );
        assert!(
            queue_for(&in_season, &Load::Failed("x".into())).is_empty(),
            "a failed list must not be handed over as a queue"
        );

        let absent = MediaItem {
            id: "episode-from-another-season".into(),
            item_type: "Episode".into(),
            ..MediaItem::default()
        };
        assert!(
            queue_for(&absent, &episodes).is_empty(),
            "an episode outside the loaded season gets no queue"
        );
        let series = MediaItem {
            id: "series".into(),
            item_type: "Series".into(),
            ..MediaItem::default()
        };
        assert!(queue_for(&series, &episodes).is_empty());
    }

    /// The badges over the artwork are the same server fields as the version
    /// line, and still never claim HDR.
    #[test]
    fn technical_badges_come_from_the_streams_the_server_sent() {
        let source = MediaSource {
            container: Some("mkv".into()),
            media_streams: vec![
                video("hevc", 3840, 2160),
                audio("truehd", Some(8), Some("7.1")),
            ],
            ..MediaSource::default()
        };
        assert_eq!(source_badges(&source), vec!["4K", "HEVC", "TRUEHD 7.1"]);
        assert!(
            !source_badges(&source)
                .iter()
                .any(|badge| badge.to_uppercase().contains("HDR")),
            "no HDR badge without a video-range field (§7.3)"
        );
        assert!(
            source_badges(&MediaSource::default()).is_empty(),
            "a source with no streams produces no pills, not empty ones"
        );
    }

    /// A movie page plays itself; an episode page plays the episode it shows;
    /// a series page plays its next-up episode; a season page its first
    /// unfinished one.
    #[test]
    fn each_page_type_points_play_at_something_playable() {
        let nav = Nav::new(
            crate::library::nav::SharedRouter::new(crate::library::router::Route::Home),
            Session::detached(),
        );
        let mut view = DetailView::new(nav, "movie".into());
        let movie = MediaItem {
            id: "movie".into(),
            item_type: "Movie".into(),
            ..MediaItem::default()
        };
        view.item = Load::Ready(movie.clone());
        assert_eq!(
            view.play_target().map(|item| item.id.clone()),
            Some(movie.id.clone())
        );
        assert!(view.is_play_target(&movie), "the chosen version applies");

        let episode = MediaItem {
            id: "episode".into(),
            item_type: "Episode".into(),
            series_id: Some("series".into()),
            ..MediaItem::default()
        };
        view.item = Load::Ready(episode.clone());
        assert_eq!(
            view.play_target().map(|item| item.id.clone()),
            Some(episode.id.clone()),
            "an episode page plays its own episode, not its series"
        );
        assert!(view.is_play_target(&episode));

        let series = MediaItem {
            id: "series".into(),
            item_type: "Series".into(),
            ..MediaItem::default()
        };
        view.item = Load::Ready(series);
        view.next_up = Load::Ready(Some(episode.clone()));
        assert_eq!(
            view.play_target().map(|item| item.id.clone()),
            Some(episode.id.clone())
        );
        assert!(view.is_play_target(&episode));

        let season_page = MediaItem {
            id: "season".into(),
            item_type: "Season".into(),
            ..MediaItem::default()
        };
        view.item = Load::Ready(season_page);
        let second = MediaItem {
            id: "episode-2".into(),
            item_type: "Episode".into(),
            user_data: Some(tsukimi_core::models::UserData {
                playback_position_ticks: Some(tsukimi_core::models::seconds_to_ticks(60.0)),
                ..Default::default()
            }),
            ..MediaItem::default()
        };
        view.episodes = Load::Ready(vec![episode, second.clone()]);
        assert_eq!(
            view.play_target().map(|item| item.id.clone()),
            Some(second.id.clone()),
            "a season page continues its unfinished episode"
        );
    }

    /// The double-click guard: while a negotiation is in flight, a second press
    /// must not open a second player, and it must not mask a real error either.
    #[test]
    fn a_second_press_while_negotiating_is_swallowed() {
        assert_eq!(
            play_blocker(true, true, true),
            Some(PlayBlocker::AlreadyStarting)
        );
        assert_eq!(play_blocker(false, true, true), None);
        assert_eq!(
            play_blocker(true, false, true),
            Some(PlayBlocker::NoPlayer),
            "a missing player is reported even during a double click"
        );
        assert_eq!(
            play_blocker(false, true, false),
            Some(PlayBlocker::SignedOut)
        );
    }
}
