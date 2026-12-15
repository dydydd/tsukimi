//! The home screen: continue watching, next up, then one "latest" rail per
//! library.
//!
//! Ported from `widgets/home.rs`. The GTK version built `HortuScrolled` widgets
//! inside a `libsbox` at runtime and kept them in a `HashMap` keyed by library id
//! so a refresh could update each one in place. Here the shelves are a
//! `Vec<Rail>` held in the view; [`Rail`] owns its scroll handle, so a refresh
//! rebuilds both the data and the rails, which is what a refresh should do.

use gpui::{
    Context,
    IntoElement,
    Render,
    Window,
    div,
    prelude::*,
    px,
};
use tsukimi_core::models::MediaItem;
use tsukimi_platform::i18n::{
    t,
    t_fmt,
};

use super::super::{
    data::{
        Load,
        Session,
    },
    nav::Nav,
    widgets::{
        self,
        CardShape,
        Rail,
    },
};
use crate::theme::Theme;

/// Card width in the home rails: wide enough for a 2:3 poster plus its label,
/// narrow enough that four fit a 1000px content column.
const RAIL_CARD_WIDTH: f32 = 168.0;
/// Shelf size the legacy build requested from `Items/Resume` and `Shows/NextUp`.
const SHELF_LIMIT: u32 = 12;

/// One library, as the home screen needs it: an id to query and a name to label.
struct LibraryRef {
    id: String,
    name: String,
    collection: Option<String>,
}

/// The home screen.
pub struct HomeView {
    nav: Nav,
    session: Session,
    /// True when the user asked next-up to be folded into resume.
    merge_resume: bool,
    shelves: Load<Vec<Rail>>,
}

impl HomeView {
    pub fn new(nav: Nav, merge_resume: bool) -> Self {
        let session = nav.session().clone();
        Self {
            nav,
            session,
            merge_resume,
            shelves: Load::Idle,
        }
    }

    /// Loads every shelf.
    ///
    /// The three request groups run concurrently: they are independent, and the
    /// GTK build serialised the per-library loop, which made opening home cost
    /// the sum of every library's latency rather than its maximum.
    ///
    /// A shelf that fails on its own does not fail the screen — the other shelves
    /// still render and the failure is logged. Only a failure to list the
    /// libraries at all is reported in place of the content, because that means
    /// the session is unusable.
    fn load(&mut self, cx: &mut Context<Self>) {
        if !matches!(self.shelves, Load::Idle) {
            return;
        }
        let Some(client) = self.session.client() else {
            self.shelves = Load::Failed(t("Sign in to see your library."));
            return;
        };
        self.shelves = Load::Loading;
        let merge_resume = self.merge_resume;

        cx.spawn(async move |this, cx| {
            let result = super::super::data::request(async move {
                let libraries: Vec<LibraryRef> = client
                    .views()
                    .await?
                    .into_iter()
                    .map(|view| LibraryRef {
                        id: view.id,
                        name: view.name,
                        collection: view.collection_type,
                    })
                    .collect();

                // Recomputed per request rather than once at startup so a
                // long-running window does not keep querying against a stale
                // cutoff.
                let cutoff = tsukimi_core::client::JellyfinClient::next_up_date_cutoff();

                let resume = async {
                    if merge_resume {
                        return Vec::new();
                    }
                    client
                        .resume(SHELF_LIMIT)
                        .await
                        .map(|list| list.items)
                        .unwrap_or_default()
                };
                let next_up = async {
                    let list = if merge_resume {
                        client.next_up_merged(SHELF_LIMIT, &cutoff).await
                    } else {
                        client.next_up(SHELF_LIMIT, &cutoff).await
                    };
                    list.map(|list| list.items).unwrap_or_default()
                };
                let latest = async {
                    let mut shelves: Vec<(usize, Vec<MediaItem>)> = Vec::new();
                    for (index, library) in libraries.iter().enumerate() {
                        match client.latest(&library.id).await {
                            Ok(items) if !items.is_empty() => shelves.push((index, items)),
                            Ok(_) => {}
                            Err(error) => {
                                tracing::warn!(
                                    library = %library.id,
                                    "latest shelf failed: {error}"
                                );
                            }
                        }
                    }
                    shelves
                };

                let (resume, next_up, latest) =
                    futures_util::future::join3(resume, next_up, latest).await;

                let mut shelves: Vec<(String, Vec<MediaItem>, CardShape)> = Vec::new();
                if !resume.is_empty() {
                    shelves.push((t("Continue Watching"), resume, CardShape::Backdrop));
                }
                if !next_up.is_empty() {
                    shelves.push((
                        if merge_resume {
                            t("Continue Watching")
                        } else {
                            t("Next Up")
                        },
                        next_up,
                        CardShape::Backdrop,
                    ));
                }
                for (index, items) in latest {
                    let library = &libraries[index];
                    shelves.push((
                        t_fmt("Latest {library}", &[("library", &library.name)]),
                        items,
                        CardShape::for_collection(library.collection.as_deref(), "Video", false),
                    ));
                }
                Ok(shelves)
            })
            .await;

            this.update(cx, |view, cx| {
                view.shelves = match result {
                    Ok(shelves) => Load::Ready(
                        shelves
                            .into_iter()
                            .map(|(title, items, shape)| Rail {
                                title,
                                items,
                                shape,
                                scroll: gpui::ScrollHandle::new(),
                            })
                            .collect(),
                    ),
                    Err(message) => Load::Failed(message),
                };
                cx.notify();
            })
            .ok();
        })
        .detach();
    }
}

impl Render for HomeView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.load(cx);

        let theme = *Theme::current(cx);
        let mut container = div()
            .id("home-scroll")
            .flex()
            .flex_col()
            .gap_6()
            .size_full()
            .p_4()
            .overflow_y_scroll();

        match &self.shelves {
            Load::Idle | Load::Loading => {
                container = container.child(widgets::spinner(theme));
            }
            Load::Failed(message) => {
                container = container.child(widgets::error_block(message, theme));
            }
            Load::Ready(shelves) if shelves.is_empty() => {
                container = container.child(widgets::empty_block(
                    &t("This server has nothing to show yet."),
                    theme,
                ));
            }
            Load::Ready(shelves) => {
                for rail in shelves {
                    container =
                        container.child(rail.render(theme, &self.nav, px(RAIL_CARD_WIDTH), None));
                }
            }
        }

        container
    }
}
