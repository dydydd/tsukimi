//! The item dialogs: identify, edit metadata, and missing episodes.
//!
//! Ported from `metadata_dialog.rs`, `identify/` and `missing_episodes_dialog.rs`.
//! The GTK versions were full `AdwPreferencesDialog` trees with a navigation
//! stack inside them; here each is one floating layer over the detail page with
//! only the fields that do something, but every action calls the real client.

use gpui::{
    Context,
    Entity,
    IntoElement,
    Render,
    SharedString,
    Window,
    deferred,
    div,
    prelude::*,
    px,
};
use tsukimi_core::models::{
    MediaItem,
    MissingEpisodesItem,
    RemoteSearchInfo,
    RemoteSearchResult,
    SearchInfo,
};

use super::super::{
    data::{
        Load,
        Session,
    },
    nav::Nav,
    text_input::{
        self,
        TextInput,
    },
    widgets,
};
use crate::theme::Theme;
use tsukimi_platform::i18n::{
    t,
    t_fmt,
};

/// Which dialog is open.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DialogKind {
    Identify,
    Metadata,
    MissingEpisodes,
}

impl DialogKind {
    fn title(self) -> String {
        match self {
            DialogKind::Identify => t("Identify"),
            DialogKind::Metadata => t("Edit Metadata"),
            DialogKind::MissingEpisodes => t("Missing Episodes"),
        }
    }
}

/// One identify hit, with the provider's own payload kept for the apply call.
///
/// `apply_remote_search` posts the provider's shape back unchanged, so the typed
/// [`RemoteSearchResult`] is only for display and the raw value is what must be
/// sent.
#[derive(Debug, Clone)]
struct Hit {
    display: RemoteSearchResult,
    raw: serde_json::Value,
}

/// A dialog over the detail page.
pub struct DialogView {
    session: Session,
    kind: DialogKind,
    /// The item the dialog acts on, including its type and current metadata.
    item: MediaItem,
    name_input: Entity<TextInput>,
    year_input: Entity<TextInput>,
    title_input: Entity<TextInput>,
    overview_input: Entity<TextInput>,
    hits: Load<Vec<Hit>>,
    missing: Load<Vec<MissingEpisodesItem>>,
    save_state: Load<()>,
    /// A one-line note under the buttons: what was applied, or why it failed.
    status: Option<String>,
    _theme_watch: Option<gpui::Subscription>,
}

impl DialogView {
    pub fn new(nav: Nav, item: MediaItem, kind: DialogKind, cx: &mut Context<Self>) -> Self {
        let session = nav.session().clone();
        let theme = *Theme::current(cx);
        let name_input = cx.new(|cx| TextInput::new(theme, t("Name"), cx));
        name_input.update(cx, |input, cx| input.set_text(item.name.clone(), cx));
        let year_input = cx.new(|cx| TextInput::new(theme, t("Year"), cx));
        if let Some(year) = item.production_year {
            year_input.update(cx, |input, cx| input.set_text(year.to_string(), cx));
        }
        let title_input = cx.new(|cx| TextInput::new(theme, t("Title"), cx));
        title_input.update(cx, |input, cx| input.set_text(item.name.clone(), cx));
        let overview_input = cx.new(|cx| TextInput::new(theme, t("Overview"), cx));
        if let Some(overview) = item.overview.clone() {
            overview_input.update(cx, |input, cx| input.set_text(overview, cx));
        }
        let theme_watch = Theme::observe_repaint(cx);

        Self {
            session,
            kind,
            item,
            name_input,
            year_input,
            title_input,
            overview_input,
            hits: Load::Idle,
            missing: Load::Idle,
            save_state: Load::Idle,
            status: None,
            _theme_watch: Some(theme_watch),
        }
    }

    /// Kicks off whatever this dialog needs on open.
    pub fn start(&mut self, cx: &mut Context<Self>) {
        match self.kind {
            DialogKind::Identify => self.search(cx),
            DialogKind::Metadata => {
                // No preload: the two editable fields are already seeded from the
                // item, and the full edit payload is only needed for fields this
                // dialog does not show.
                self.save_state = Load::Idle;
            }
            DialogKind::MissingEpisodes => self.load_missing(cx),
        }
    }

    /// The provider search category, which is the item type for every type the
    /// detail page offers the dialog on.
    fn search_category(&self) -> &'static str {
        match self.item.item_type.as_str() {
            "Series" => "Series",
            "Episode" => "Episode",
            "MusicAlbum" => "MusicAlbum",
            "MusicArtist" => "MusicArtist",
            "BoxSet" => "BoxSet",
            "Person" => "Person",
            _ => "Movie",
        }
    }

    fn search(&mut self, cx: &mut Context<Self>) {
        let Some(client) = self.session.client() else {
            self.hits = Load::Failed(t("Sign in to search for metadata."));
            return;
        };
        let term = self.name_input.read(cx).text();
        if term.trim().is_empty() {
            self.hits = Load::Failed(t("Enter a name to search for."));
            cx.notify();
            return;
        }
        let year = self.year_input.read(cx).text().trim().parse::<u32>().ok();
        let category = self.search_category().to_string();
        let item_id = self.item.id.clone();

        self.hits = Load::Loading;
        cx.notify();

        cx.spawn(async move |this, cx| {
            let result = super::super::data::request(async move {
                let info = RemoteSearchInfo {
                    item_id,
                    search_info: SearchInfo {
                        name: Some(term),
                        year,
                        provider_ids: Default::default(),
                    },
                };
                let raw = client.remote_search(&category, &info).await?;
                // The reply is an array of provider results, which the typed
                // helper could decode, but the raw value is what apply needs.
                let hits = raw
                    .as_array()
                    .map(|entries| {
                        entries
                            .iter()
                            .filter_map(|entry| {
                                let display: RemoteSearchResult =
                                    serde_json::from_value(entry.clone()).ok()?;
                                Some(Hit {
                                    display,
                                    raw: entry.clone(),
                                })
                            })
                            .collect::<Vec<_>>()
                    })
                    .unwrap_or_default();
                Ok(hits)
            })
            .await;

            this.update(cx, |view, cx| {
                view.hits = match result {
                    Ok(hits) if hits.is_empty() => {
                        Load::Failed(t("No provider matched that name."))
                    }
                    Ok(hits) => Load::Ready(hits),
                    Err(message) => Load::Failed(message),
                };
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Applies a chosen hit, replacing the item's metadata.
    fn apply(&mut self, hit: Hit, cx: &mut Context<Self>) {
        let Some(client) = self.session.client() else {
            return;
        };
        let item_id = self.item.id.clone();
        self.save_state = Load::Loading;
        cx.notify();

        cx.spawn(async move |this, cx| {
            let result = super::super::data::request(async move {
                client.apply_remote_search(&item_id, hit.raw, false).await
            })
            .await;
            this.update(cx, |view, cx| {
                match result {
                    Ok(()) => {
                        view.save_state = Load::Ready(());
                        view.status =
                            Some(t_fmt("Applied {name}.", &[("name", &hit.display.name)]));
                    }
                    Err(message) => {
                        view.save_state = Load::Failed(message.clone());
                        view.status = Some(message);
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Saves the two edited fields.
    ///
    /// `update_item` replaces the fields it is given and leaves the rest alone, so
    /// sending only `Name`/`Overview` does not wipe the item's other metadata.
    fn save(&mut self, cx: &mut Context<Self>) {
        let Some(client) = self.session.client() else {
            return;
        };
        let item_id = self.item.id.clone();
        let name = self.title_input.read(cx).text();
        let overview = self.overview_input.read(cx).text();
        self.save_state = Load::Loading;
        cx.notify();

        cx.spawn(async move |this, cx| {
            let result = super::super::data::request(async move {
                let body = serde_json::json!({
                    "Name": name,
                    "Overview": overview,
                });
                client.update_item(&item_id, body).await
            })
            .await;
            this.update(cx, |view, cx| {
                match result {
                    Ok(()) => {
                        view.save_state = Load::Ready(());
                        view.status = Some(t("Saved."));
                    }
                    Err(message) => {
                        view.save_state = Load::Failed(message.clone());
                        view.status = Some(message);
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn load_missing(&mut self, cx: &mut Context<Self>) {
        let Some(client) = self.session.client() else {
            self.missing = Load::Failed(t("Sign in to look up missing episodes."));
            return;
        };
        let series_id = self.item.id.clone();
        self.missing = Load::Loading;
        cx.notify();

        cx.spawn(async move |this, cx| {
            let result = super::super::data::request(async move {
                client.missing_episodes(&series_id, false, false).await
            })
            .await;
            this.update(cx, |view, cx| {
                view.missing = match result {
                    Ok(list) => Load::Ready(list.items),
                    Err(message) => Load::Failed(message),
                };
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn body(&self, theme: Theme, cx: &mut Context<Self>) -> gpui::AnyElement {
        match self.kind {
            DialogKind::Identify => self.identify_body(theme, cx),
            DialogKind::Metadata => self.metadata_body(theme, cx),
            DialogKind::MissingEpisodes => self.missing_body(theme),
        }
    }

    fn identify_body(&self, theme: Theme, cx: &mut Context<Self>) -> gpui::AnyElement {
        let mut body = div()
            .flex()
            .flex_col()
            .gap_2()
            .child(div().text_xs().text_color(theme.text_muted).child(t(
                "Search the metadata providers, then pick a match to apply.",
            )))
            .child(text_input::labelled(
                t("Name"),
                self.name_input.clone(),
                theme,
            ))
            .child(text_input::labelled(
                t("Year"),
                self.year_input.clone(),
                theme,
            ))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .gap_2()
                    .child(widgets::primary_button(
                        "identify-search",
                        t("Search"),
                        theme,
                        cx.listener(|view, _, _, cx| view.search(cx)),
                    )),
            )
            .child(widgets::divider(theme));

        body = body.child(match &self.hits {
            Load::Idle => widgets::empty_block(&t("No search has run yet."), theme),
            Load::Loading => widgets::spinner(theme),
            Load::Failed(message) => widgets::error_block(message, theme),
            Load::Ready(hits) => div()
                .flex()
                .flex_col()
                .gap_1()
                .children(hits.iter().cloned().map(|hit| {
                    let label = match hit.display.production_year {
                        Some(year) => format!("{} ({year})", hit.display.name),
                        None => hit.display.name.clone(),
                    };
                    let provider = hit.display.search_provider_name.clone().unwrap_or_default();
                    div()
                        .id(SharedString::from(format!(
                            "identify-hit-{}-{}",
                            hit.display.name, label
                        )))
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .w_full()
                        .px_2()
                        .py_1()
                        .rounded_md()
                        .bg(theme.background)
                        .cursor_pointer()
                        .child(div().flex_1().text_sm().child(label))
                        .child(div().text_xs().text_color(theme.text_muted).child(provider))
                        .on_click(cx.listener(move |view, _, _, cx| {
                            view.apply(hit.clone(), cx);
                        }))
                }))
                .into_any_element(),
        });

        body.into_any_element()
    }

    fn metadata_body(&self, theme: Theme, cx: &mut Context<Self>) -> gpui::AnyElement {
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(text_input::labelled(
                t("Title"),
                self.title_input.clone(),
                theme,
            ))
            .child(text_input::labelled(
                t("Overview"),
                self.overview_input.clone(),
                theme,
            ))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .gap_2()
                    .child(widgets::primary_button(
                        "metadata-save",
                        t("Save"),
                        theme,
                        cx.listener(|view, _, _, cx| view.save(cx)),
                    )),
            )
            .into_any_element()
    }

    fn missing_body(&self, theme: Theme) -> gpui::AnyElement {
        match &self.missing {
            Load::Idle | Load::Loading => widgets::spinner(theme),
            Load::Failed(message) => widgets::error_block(message, theme),
            Load::Ready(items) if items.is_empty() => {
                widgets::empty_block(&t("Every aired episode has a file."), theme)
            }
            Load::Ready(items) => div()
                .flex()
                .flex_col()
                .gap_1()
                .children(items.iter().map(|item| {
                    let label = match (item.parent_index_number, item.index_number) {
                        (Some(season), Some(episode)) => {
                            format!("S{season} · E{episode} · {}", item.name)
                        }
                        _ => item.name.clone(),
                    };
                    div().text_sm().text_color(theme.text).child(label)
                }))
                .into_any_element(),
        }
    }
}

impl Render for DialogView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self._theme_watch.is_none() {
            self._theme_watch = Some(Theme::observe_repaint(cx));
        }
        let theme = *Theme::current(cx);
        let kind = self.kind;

        deferred(
            gpui::anchored().anchor(gpui::Anchor::TopCenter).child(
                div()
                    .id("item-dialog")
                    .flex()
                    .flex_col()
                    .gap_2()
                    .w(px(520.0))
                    .max_h(px(560.0))
                    .overflow_y_scroll()
                    .p_4()
                    .rounded_lg()
                    .bg(theme.surface)
                    .border_1()
                    .border_color(theme.border)
                    .shadow_xl()
                    .text_color(theme.text)
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .child(div().text_base().child(kind.title()))
                            .child(widgets::ghost_button(
                                "dialog-close",
                                t("Close"),
                                theme,
                                cx.listener(|view, _, _, cx| {
                                    view.close(cx);
                                }),
                            )),
                    )
                    .child(self.body(theme, cx))
                    .when_some(self.status.clone(), |this, status| {
                        this.child(div().text_xs().text_color(theme.text_muted).child(status))
                    }),
            ),
        )
        .priority(3)
    }
}

impl DialogView {
    /// Asks the detail page to drop this dialog.
    fn close(&mut self, cx: &mut Context<Self>) {
        cx.emit(Closed);
    }
}

/// Emitted when the user dismisses a dialog; the detail page removes the entity.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Closed;

impl gpui::EventEmitter<Closed> for DialogView {}
