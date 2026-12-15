//! Route → view mapping: the one place a screen entity is created.
//!
//! The content region asks for "the view for this route" and gets an element. Each
//! branch constructs its own entity, so a route owns its request state.
//!
//! Screens read the palette with `Theme::current(cx)`, which is the global
//! `ui-foundation` installs; none of them takes a theme parameter.

use gpui::{
    AnyElement,
    Context,
    IntoElement,
    Window,
    div,
    prelude::*,
    px,
};

use super::{
    nav::Nav,
    router::Route,
};
use tsukimi_platform::i18n::t;

pub mod accounts;
pub mod detail;
pub mod dialogs;
pub mod grid;
pub mod home;
pub mod search;
pub mod settings;

/// Builds the content element for a route.
pub fn route_view<T: 'static>(route: Route, nav: &Nav, cx: &mut Context<T>) -> AnyElement {
    match route {
        Route::Home => {
            let merge_resume = nav
                .session()
                .settings()
                .map(|settings| settings.settings().library.merge_resume_and_next_up)
                .unwrap_or(false);
            cx.new(|_| home::HomeView::new(nav.clone(), merge_resume))
                .into_any_element()
        }
        Route::Favorites => cx
            .new(|_| {
                grid::LibraryView::new(
                    nav.clone(),
                    String::new(),
                    t("Favourites"),
                    None,
                    grid::ListKind::Favourites,
                )
            })
            .into_any_element(),
        Route::Search { query } => cx
            .new(|cx| search::SearchView::new(nav.clone(), query, cx))
            .into_any_element(),
        Route::Library {
            id,
            name,
            collection,
        } => cx
            .new(|_| grid::LibraryView::all(nav.clone(), id, name, collection))
            .into_any_element(),
        Route::Detail { id } => cx
            .new(|_| detail::DetailView::new(nav.clone(), id))
            .into_any_element(),
        Route::Servers => cx
            .new(|_| accounts::ServersView::new(nav.clone()))
            .into_any_element(),
        Route::AddServer => cx
            .new(|cx| accounts::AddServerView::new(nav.clone(), cx))
            .into_any_element(),
        Route::AccountSettings => cx
            .new(|cx| accounts::AccountSettingsView::new(nav.clone(), cx))
            .into_any_element(),
        Route::AppSettings => {
            let settings = nav.session().settings();
            cx.new(|_| settings::AppSettingsView::new(settings))
                .into_any_element()
        }
    }
}

/// A bounded content column, which the settings and account screens want and the
/// grids do not.
pub fn centred(width: f32, content: impl IntoElement) -> impl IntoElement {
    div()
        .flex()
        .justify_center()
        .w_full()
        .child(div().w(px(width)).child(content))
}

/// The content width available to a grid, in logical pixels.
///
/// `Window` is a parameter of the render function the grid's caller owns, so the
/// count of columns is decided there and passed down.
pub fn viewport_width(window: &Window) -> f32 {
    f32::from(window.viewport_size().width)
}
