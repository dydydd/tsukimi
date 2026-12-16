//! Route → view mapping: the one place a screen entity is created.
//!
//! The content region asks for "the view for this route" and gets an element. Each
//! branch constructs its own entity, so a route owns its request state.
//!
//! # Why the screen lives in a host entity
//!
//! [`route_view`] builds a screen by calling `cx.new`. That is a *construction*,
//! not a render step, and the difference matters: a screen holds its request
//! state (`Load`, filters, the search generation, text fields), and it starts
//! loading from `Idle` on first render. Calling `route_view` directly from a
//! `Render` implementation therefore throws the whole screen away once per
//! frame — the entity is recreated, its state resets to `Idle`, and every frame
//! issues the requests again. The visible symptom is an application that
//! re-fetches the library continuously, drops every keystroke in the search box
//! and never leaves a loading spinner.
//!
//! [`ScreenHost`] is the fix: one long-lived entity that owns the current screen
//! and replaces it only when the route (or a reload request) actually changed.
//!
//! Screens read the palette with `Theme::current(cx)`, which is the global
//! `ui-foundation` installs; none of them takes a theme parameter.

use gpui::{
    AnyView,
    Context,
    IntoElement,
    Render,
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
///
/// This constructs an entity, so it must **not** be called from a `Render`
/// implementation; use [`ScreenHost`] for that.
pub fn route_view<T: 'static>(route: Route, nav: &Nav, cx: &mut Context<T>) -> AnyView {
    match route {
        Route::Home => {
            let merge_resume = nav
                .session()
                .settings()
                .map(|settings| settings.settings().library.merge_resume_and_next_up)
                .unwrap_or(false);
            cx.new(|_| home::HomeView::new(nav.clone(), merge_resume))
                .into()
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
            .into(),
        Route::Search { query } => cx
            .new(|cx| search::SearchView::new(nav.clone(), query, cx))
            .into(),
        Route::Library {
            id,
            name,
            collection,
        } => cx
            .new(|_| grid::LibraryView::all(nav.clone(), id, name, collection))
            .into(),
        Route::Detail { id } => cx.new(|_| detail::DetailView::new(nav.clone(), id)).into(),
        Route::Servers => cx.new(|_| accounts::ServersView::new(nav.clone())).into(),
        Route::AddServer => cx
            .new(|cx| accounts::AddServerView::new(nav.clone(), cx))
            .into(),
        Route::AccountSettings => cx
            .new(|cx| accounts::AccountSettingsView::new(nav.clone(), cx))
            .into(),
        Route::AppSettings => {
            let settings = nav.session().settings();
            // `with_nav` is what lets Settings reach the server and account
            // screens; without it that route was the only way to them, and this
            // screen had no path back.
            cx.new(|_| settings::AppSettingsView::new(settings).with_nav(nav.clone()))
                .into()
        }
    }
}

/// The mounted screen for the content region, persisted across frames.
///
/// Owns the screen entity for the current route and *rebuilds it only when the
/// route changes*. A plain `route_view(..)` call inside `render` recreates the
/// screen every frame, which resets its request state and re-issues every
/// request; see the module docs.
pub struct ScreenHost {
    nav: Nav,
    route: Option<Route>,
    screen: Option<AnyView>,
    /// Bumped by [`ScreenHost::reload`] so `Reload` can force a fresh screen
    /// even though the route is unchanged.
    generation: u64,
    built_generation: u64,
}

impl ScreenHost {
    pub fn new(nav: Nav) -> Self {
        Self {
            nav,
            route: None,
            screen: None,
            generation: 0,
            built_generation: 0,
        }
    }

    /// Discards the mounted screen so the next render rebuilds and refetches it.
    ///
    /// This is what the `Reload` action means: the port has no widget tree to
    /// refresh in place, so a screen reload is a remount.
    pub fn reload(&mut self) {
        self.generation = self.generation.wrapping_add(1);
    }

    /// The mounted screen, building it if the route or generation changed.
    fn screen(&mut self, cx: &mut Context<Self>) -> Option<AnyView> {
        let route = self.nav.current()?;
        let stale = self.route.as_ref() != Some(&route)
            || self.built_generation != self.generation
            || self.screen.is_none();
        if stale {
            self.screen = Some(route_view(route.clone(), &self.nav, cx).into());
            self.route = Some(route);
            self.built_generation = self.generation;
        }
        self.screen.clone()
    }
}

impl Render for ScreenHost {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let screen = self.screen(cx);
        div()
            .size_full()
            .children(screen.map(IntoElement::into_any_element))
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

#[cfg(test)]
mod tests {
    use gpui::TestAppContext;

    use super::*;
    use crate::library::{
        data::Session,
        nav::SharedRouter,
    };

    fn detached_nav() -> Nav {
        Nav::new(SharedRouter::new(Route::Servers), Session::detached())
    }

    /// The screen must be the *same entity* on a second render.
    ///
    /// This is the regression test for the migration-era bug where
    /// `ContentView::render` called `route_view`, which constructs an entity.
    /// Reconstructing it every frame resets the screen's request state to `Idle`, so
    /// every frame re-issues its requests; against a real server that was a
    /// continuous fetch loop (~600 requests and ~600 warnings in eight seconds
    /// with the server down), and it discarded every keystroke in the search box.
    ///
    /// Asserting on entity identity is what makes the failure unambiguous: a
    /// rebuild produces a different `EntityId`, no matter what the screen's
    /// internals happen to be.
    #[gpui::test]
    fn the_screen_survives_a_second_render(cx: &mut TestAppContext) {
        cx.update(crate::library::install);
        cx.update(|cx| {
            crate::theme::Theme::set(cx, crate::theme::Theme::for_mode(crate::theme::Mode::Dark))
        });

        let nav = detached_nav();
        let (first, second) = cx.update(|cx| {
            let host = cx.new(|_| ScreenHost::new(nav.clone()));
            let first = cx.update_entity(&host, |host, cx| host.screen(cx));
            let second = cx.update_entity(&host, |host, cx| host.screen(cx));
            (
                first.map(|view| view.entity_id()),
                second.map(|view| view.entity_id()),
            )
        });

        assert!(first.is_some(), "the host must mount a screen");
        assert_eq!(
            first, second,
            "a re-render must reuse the mounted screen, not rebuild it"
        );
    }

    /// Navigating replaces the screen; that is the whole point of the host.
    #[gpui::test]
    fn a_route_change_rebuilds_the_screen(cx: &mut TestAppContext) {
        cx.update(crate::library::install);
        cx.update(|cx| {
            crate::theme::Theme::set(cx, crate::theme::Theme::for_mode(crate::theme::Mode::Dark))
        });

        let router = SharedRouter::new(Route::Servers);
        let nav = Nav::new(router.clone(), Session::detached());

        let (before, after) = cx.update(|cx| {
            let host = cx.new(|_| ScreenHost::new(nav.clone()));
            let before = cx
                .update_entity(&host, |host, cx| host.screen(cx))
                .map(|view| view.entity_id());
            router.push(Route::Favorites, cx);
            let after = cx
                .update_entity(&host, |host, cx| host.screen(cx))
                .map(|view| view.entity_id());
            (before, after)
        });

        assert!(before.is_some() && after.is_some());
        assert_ne!(before, after, "a new route needs a new screen");
    }

    /// `Reload` remounts the current screen even though the route is unchanged.
    #[gpui::test]
    fn reload_remounts_the_same_route(cx: &mut TestAppContext) {
        cx.update(crate::library::install);
        cx.update(|cx| {
            crate::theme::Theme::set(cx, crate::theme::Theme::for_mode(crate::theme::Mode::Dark))
        });

        let nav = detached_nav();
        let (before, after) = cx.update(|cx| {
            let host = cx.new(|_| ScreenHost::new(nav.clone()));
            let before = cx
                .update_entity(&host, |host, cx| host.screen(cx))
                .map(|view| view.entity_id());
            cx.update_entity(&host, |host, cx| {
                host.reload();
                host.screen(cx)
            });
            let after = cx
                .update_entity(&host, |host, cx| host.screen(cx))
                .map(|view| view.entity_id());
            (before, after)
        });

        assert!(before.is_some());
        assert_ne!(before, after, "reload must force a fresh screen");
    }
}
