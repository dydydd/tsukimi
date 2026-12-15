//! The item detail page: artwork, metadata, overview and the action set.
//!
//! Ported from `widgets/item.rs` (1425 lines) and the three dialogs it opened —
//! `metadata_dialog.rs`, `identify/`, `missing_episodes_dialog.rs`. The GTK page
//! was one large composite of season dropdown, episode strip, media-info box and
//! cast scroller; the port keeps the metadata and the actions and defers the
//! season/episode strip to the series list below the overview.

use gpui::{
    Context,
    Entity,
    IntoElement,
    Render,
    SharedString,
    Subscription,
    Window,
    div,
    prelude::*,
    px,
};
use tsukimi_core::models::MediaItem;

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
        self,
        Closed,
        DialogKind,
        DialogView,
    },
};
use crate::theme::Theme;
use tsukimi_platform::i18n::{
    t,
    t_fmt,
};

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
                    view.item = Load::Ready(item);
                    view.seasons = seasons;
                    if let Some(season) = view.seasons.first() {
                        view.selected_season = Some(season.id.clone());
                    }
                    cx.notify();
                    view.load_episodes(cx);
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

    /// Negotiates and starts playback.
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

    fn artwork(&self, item: &MediaItem, theme: Theme) -> impl IntoElement {
        // A backdrop is the wide hero image; fall back to the primary poster so a
        // film with only a poster still gets a hero.
        let url = widgets::card_image_url(&self.session, item, "Backdrop", 1280)
            .or_else(|| widgets::card_image_url(&self.session, item, "Primary", 480));

        let mut hero = div()
            .w_full()
            .h(px(240.0))
            .flex_none()
            .rounded_md()
            .overflow_hidden()
            .bg(theme.surface);

        if let Some(url) = url {
            hero = hero.child(
                gpui::img(url)
                    .object_fit(gpui::ObjectFit::Cover)
                    .w_full()
                    .h_full(),
            );
        }
        hero
    }

    fn actions(&self, item: &MediaItem, theme: Theme, cx: &mut Context<Self>) -> impl IntoElement {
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
            .child(widgets::primary_button(
                "detail-play",
                if self.playing {
                    t("Starting…")
                } else {
                    t("Play")
                },
                theme,
                cx.listener(|view, _, _, cx| view.play(false, cx)),
            ))
            .when(resumable && playable, |this| {
                let label = t_fmt(
                    "Resume {time}",
                    &[(
                        "time",
                        &tsukimi_core::models::format_seconds(item.resume_seconds() as i64),
                    )],
                );
                this.child(widgets::ghost_button(
                    "detail-resume",
                    label,
                    theme,
                    cx.listener(|view, _, _, cx| view.play(true, cx)),
                ))
            })
            .child(widgets::ghost_button(
                "detail-played",
                if played {
                    t("Unwatch")
                } else {
                    t("Mark watched")
                },
                theme,
                cx.listener(|view, _, _, cx| view.toggle_played(cx)),
            ))
            .child(widgets::ghost_button(
                "detail-favourite",
                if favourite {
                    t("Unfavourite")
                } else {
                    t("Favourite")
                },
                theme,
                cx.listener(|view, _, _, cx| view.toggle_favourite(cx)),
            ))
            .when(admin_dialog_allowed, |this| {
                this.child(widgets::ghost_button(
                    "detail-identify",
                    t("Identify"),
                    theme,
                    cx.listener(|view, _, _, cx| {
                        view.open_dialog(DialogKind::Identify, cx);
                    }),
                ))
                .child(widgets::ghost_button(
                    "detail-metadata",
                    t("Edit Metadata"),
                    theme,
                    cx.listener(|view, _, _, cx| {
                        view.open_dialog(DialogKind::Metadata, cx);
                    }),
                ))
            })
            .when(item.item_type == "Series", |this| {
                this.child(widgets::ghost_button(
                    "detail-missing",
                    t("Missing Episodes"),
                    theme,
                    cx.listener(|view, _, _, cx| {
                        view.open_dialog(DialogKind::MissingEpisodes, cx);
                    }),
                ))
            })
    }

    fn metadata(&self, item: &MediaItem, theme: Theme) -> impl IntoElement {
        let mut rows = Vec::new();
        if let Some(year) = item.production_year {
            rows.push(widgets::meta_line(&t("Year"), year.to_string(), theme));
        }
        if let Some(rating) = item.official_rating.as_ref().filter(|r| !r.is_empty()) {
            rows.push(widgets::meta_line(&t("Rated"), rating.clone(), theme));
        }
        if let Some(score) = item.community_rating {
            // The score shape is a number and a separator, not prose.
            rows.push(widgets::meta_line(
                &t("Rating"),
                format!("{score:.1} / 10"),
                theme,
            ));
        }
        if let Some(runtime) = item.runtime_label() {
            rows.push(widgets::meta_line(&t("Runtime"), runtime, theme));
        }
        if let Some(series) = &item.series_name {
            rows.push(widgets::meta_line(&t("Series"), series.clone(), theme));
        }
        if let Some(album) = &item.album {
            rows.push(widgets::meta_line(&t("Album"), album.clone(), theme));
        }
        if let Some(artists) = item.artists.as_ref().filter(|a| !a.is_empty()) {
            rows.push(widgets::meta_line(&t("Artists"), artists.join(", "), theme));
        }
        if let Some(path) = item.path.as_ref().filter(|p| !p.is_empty()) {
            rows.push(widgets::meta_line(&t("File"), path.clone(), theme));
        }

        div().flex().flex_col().gap_1().children(rows).when_some(
            item.genres.as_ref().filter(|g| !g.is_empty()),
            |this, genres| {
                this.child(
                    div().flex().flex_row().flex_wrap().gap_1().children(
                        genres
                            .iter()
                            .map(|genre| widgets::chip(genre.name.clone(), theme)),
                    ),
                )
            },
        )
    }

    fn season_picker(&self, theme: Theme, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .flex_row()
            .flex_wrap()
            .gap_1()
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
                div()
                    .id(SharedString::from(format!("season-{}", season.id)))
                    .px_2()
                    .py_1()
                    .rounded_md()
                    .cursor_pointer()
                    .text_xs()
                    .when(selected, |this| this.bg(theme.accent.opacity(0.25)))
                    .when(!selected, |this| this.bg(theme.surface))
                    .text_color(if selected {
                        theme.text
                    } else {
                        theme.text_muted
                    })
                    .on_click(cx.listener(move |view, _, _, cx| {
                        view.selected_season = Some(id.clone());
                        view.load_episodes(cx);
                        cx.notify();
                    }))
                    .child(label)
            }))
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

    fn episode_list(&self, theme: Theme) -> impl IntoElement {
        match &self.episodes {
            Load::Idle | Load::Loading => widgets::spinner(theme),
            Load::Failed(message) => widgets::error_block(message, theme),
            Load::Ready(episodes) if episodes.is_empty() => {
                widgets::empty_block(&t("No episodes in this season."), theme)
            }
            Load::Ready(episodes) => {
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .w_full()
                    .children(episodes.iter().cloned().map(|episode| {
                        widgets::list_row(episode, theme, &self.nav, px(64.0), true)
                    }))
                    .into_any_element()
            }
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
            .gap_4()
            .size_full()
            .p_4()
            .overflow_y_scroll();

        match &self.item {
            Load::Idle | Load::Loading => {
                container = container.child(widgets::spinner(theme));
            }
            Load::Failed(message) => {
                container = container.child(widgets::error_block(message, theme));
            }
            Load::Ready(item) => {
                let item = item.clone();
                let overview = item
                    .overview
                    .clone()
                    .filter(|text| !text.is_empty())
                    .unwrap_or_else(|| t("No description available."));

                container = container
                    .child(self.artwork(&item, theme))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(
                                div()
                                    .text_2xl()
                                    .text_color(theme.text)
                                    .child(widgets::display_title(&item)),
                            )
                            .when(
                                !item.taglines.as_ref().is_none_or(|t| t.is_empty()),
                                |this| {
                                    this.child(div().text_sm().text_color(theme.text_muted).child(
                                        item.taglines.clone().unwrap_or_default().join(" · "),
                                    ))
                                },
                            ),
                    )
                    .child(self.actions(&item, theme, cx))
                    .when_some(self.action_error.clone(), |this, message| {
                        this.child(div().text_xs().text_color(gpui::red()).child(message))
                    })
                    .child(widgets::divider(theme))
                    .child(self.metadata(&item, theme))
                    .child(widgets::divider(theme))
                    .child(div().text_sm().text_color(theme.text).child(overview));

                if !self.seasons.is_empty() {
                    container = container
                        .child(widgets::divider(theme))
                        .child(self.season_picker(theme, cx))
                        .child(self.episode_list(theme));
                }
            }
        }

        container.when_some(self.dialog.clone(), |this, dialog| this.child(dialog))
    }
}
