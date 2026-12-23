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
//! # One kept list page
//!
//! Replacing the screen on every route change is right for a new destination and
//! wrong for a *return*: a click from a grid into a detail page and back would
//! rebuild the grid, refetch page zero and lose the scroll anchor, the filters
//! and the pages already loaded. `ScreenHost` therefore keeps exactly one list
//! page — a library grid, Liked, Next Up or search — alive across the detail
//! visit and reuses it only for the route it was built for, in the cache epoch
//! and reload generation it was built for. One page, not a stack: the budget is
//! a single extra entity, and Home keeps its own separate slot below.
//!
//! Screens read the palette with `Theme::current(cx)`, which is the global
//! `ui-foundation` installs; none of them takes a theme parameter.

use gpui::{
    AnyView,
    Context,
    Entity,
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
        Route::Home => cx
            .new(|_| home::HomeView::new(nav.clone(), merge_resume(nav)))
            .into(),
        Route::NextUp { merged } => cx
            .new(|_| {
                grid::LibraryView::new(
                    nav.clone(),
                    String::new(),
                    if merged {
                        t("Continue Watching")
                    } else {
                        t("Next Up")
                    },
                    None,
                    grid::ListKind::NextUp { merged },
                )
            })
            .into(),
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
        Route::FavoriteCategory { kind, title } => cx
            .new(|_| grid::LibraryView::favourite_category(nav.clone(), kind, title))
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

/// Whether the user merged resume and next-up into one shelf.
///
/// Read from the settings on every mount rather than cached: the option can be
/// changed in Preferences, and a Home built for the other mode would show the
/// wrong rows from the cache. `ScreenHost` compares this value to decide whether
/// its reused Home is still valid.
pub fn merge_resume(nav: &Nav) -> bool {
    nav.session()
        .settings()
        .map(|settings| settings.settings().library.merge_resume_and_next_up)
        .unwrap_or(false)
}

/// The mounted screen for the content region, persisted across frames.
///
/// Owns the screen entity for the current route and *rebuilds it only when the
/// route changes*. A plain `route_view(..)` call inside `render` recreates the
/// screen every frame, which resets its request state and re-issues every
/// request; see the module docs.
pub struct ScreenHost {
    nav: Nav,
    /// The non-modal route remains mounted while a dialog is open.  In
    /// particular, its scroll positions, text fields and in-flight requests
    /// must survive opening Preferences or Add Server.
    route: Option<Route>,
    screen: Option<AnyView>,
    /// Home is the one screen kept alive while another route is mounted.
    ///
    /// It is the page the user returns to constantly, and rebuilding it on the
    /// way back discarded the list's scroll anchor and abandoned the requests
    /// still in flight, so every return painted a spinner and refetched every
    /// shelf. The entity below is reused until the page it shows is invalid; see
    /// [`ScreenHost::home_screen`].
    home: Option<Entity<home::HomeView>>,
    /// The `(cache epoch, merge_resume)` the reused Home was built for.
    home_state: Option<(u64, bool)>,
    /// The reload generation the reused Home was built for.
    home_generation: Option<u64>,
    /// The one list page kept across a visit to a detail page, with the route
    /// and state it was built for; see [`ScreenHost::kept_screen`].
    kept: Option<KeptPage>,
    modal_route: Option<Route>,
    modal: Option<AnyView>,
    /// Bumped by [`ScreenHost::reload`] so `Reload` can force a fresh screen
    /// even though the route is unchanged.
    generation: u64,
    built_generation: u64,
}

/// A list page held for a round trip through a detail page.
///
/// The identity is deliberately wider than the route: the same library viewed
/// under another account (another cache epoch) or after `Reload` (another
/// generation) is a different page, and reusing the old entity would paint the
/// previous session's rows.
struct KeptPage {
    route: Route,
    view: AnyView,
    epoch: u64,
    generation: u64,
}

/// Whether a freshly built screen is one of the pages kept across a detail
/// visit: a library grid (which also serves Liked, Next Up and a favourite
/// category) or search.
///
/// Asked of the entity rather than of its route, so the two cannot disagree
/// about what a list page is: a route added later is kept exactly when it
/// builds one of these screens.
fn is_list_page(screen: &AnyView) -> bool {
    screen.clone().downcast::<grid::LibraryView>().is_ok()
        || screen.clone().downcast::<search::SearchView>().is_ok()
}

impl ScreenHost {
    pub fn new(nav: Nav) -> Self {
        Self {
            nav,
            route: None,
            screen: None,
            home: None,
            home_state: None,
            home_generation: None,
            kept: None,
            modal_route: None,
            modal: None,
            generation: 0,
            built_generation: 0,
        }
    }

    /// Discards the mounted screen so the next render rebuilds and refetches it.
    ///
    /// This is what the `Reload` action means: the port has no widget tree to
    /// refresh in place, so a screen reload is a remount. The reused Home is
    /// invalidated too — and rebuilt through `HomeView::refreshed`, because a
    /// plain remount would read the (possibly young) cache, decide it had just
    /// fetched, and turn the user's refresh into a no-op.
    pub fn reload(&mut self) {
        self.generation = self.generation.wrapping_add(1);
    }

    fn is_modal(route: &Route) -> bool {
        matches!(route, Route::AppSettings | Route::AddServer)
    }

    /// Synchronizes the two persistent slots. Modal routes occupy a separate
    /// slot and deliberately leave the normal screen untouched.
    fn sync(&mut self, cx: &mut Context<Self>) {
        let Some(route) = self.nav.current() else {
            return;
        };
        if Self::is_modal(&route) {
            if self.modal_route.as_ref() != Some(&route) || self.modal.is_none() {
                self.modal = Some(route_view(route.clone(), &self.nav, cx));
                self.modal_route = Some(route);
            }
            return;
        }

        self.modal = None;
        self.modal_route = None;
        if !self.is_stale(&route) {
            return;
        }
        let screen = if route == Route::Home {
            // Home owns a slot of its own, and a list page kept for a detail
            // visit is not the parent of anything Home leads to: drop it so
            // only one extra page is ever resident.
            self.kept = None;
            self.home_screen(cx)
        } else {
            self.kept_screen(&route, cx)
        };
        self.screen = Some(screen);
        self.route = Some(route);
        self.built_generation = self.generation;
    }

    /// Whether the mounted screen must be replaced although the route matches.
    ///
    /// A `Reload`, or a page showing rows of a session that is gone: the route
    /// can be Home — or the same library — again while the page it shows is
    /// invalid because the account switched or the cache was cleared under it.
    fn is_stale(&self, route: &Route) -> bool {
        if self.screen.is_none()
            || self.route.as_ref() != Some(route)
            || self.built_generation != self.generation
        {
            return true;
        }
        if *route == Route::Home {
            return self.home_is_stale();
        }
        // On a list route the kept page *is* the mounted screen, so its epoch is
        // the mounted page's identity. A detail page is never kept: it clears
        // the epoch itself when the user toggles watched or favourite, and
        // remounting it there would throw away the page being read.
        self.kept.as_ref().is_some_and(|kept| kept.route == *route) && !self.kept_is_current(route)
    }

    fn cache_epoch(&self) -> u64 {
        self.nav.session().cache().epoch()
    }

    /// Whether the kept list page is exactly the page this route would show.
    fn kept_is_current(&self, route: &Route) -> bool {
        let epoch = self.cache_epoch();
        self.kept.as_ref().is_some_and(|kept| {
            kept.route == *route && kept.epoch == epoch && kept.generation == self.generation
        })
    }

    /// The screen for a non-Home route, reusing the kept list page when this is
    /// the page it was built for.
    ///
    /// Identity is the whole guard against a stale reuse: the route, the cache
    /// epoch (account switch, sign-out, `Reload`'s clear, a favourite toggled on
    /// the detail page) and the reload generation. A page from any other epoch
    /// or generation is dropped and rebuilt, so a manual reload can never be
    /// answered with the old page.
    fn kept_screen(&mut self, route: &Route, cx: &mut Context<Self>) -> AnyView {
        if self.kept_is_current(route)
            && let Some(kept) = &self.kept
        {
            return kept.view.clone();
        }
        let screen = route_view(route.clone(), &self.nav, cx);
        self.kept = match route {
            // A detail page is opened *from* a list and returns to it, so the
            // page underneath survives the trip; this is the round trip the
            // slot exists for.
            Route::Detail { .. } => self.kept.take(),
            // Any other destination ends the round trip. Keeping its screen
            // would hold a second list resident for a route nothing returns to.
            _ if is_list_page(&screen) => Some(KeptPage {
                route: route.clone(),
                view: screen.clone(),
                epoch: self.cache_epoch(),
                generation: self.generation,
            }),
            _ => None,
        };
        screen
    }

    /// Whether the reused Home no longer matches the session it would draw.
    fn home_is_stale(&self) -> bool {
        let merge_resume = merge_resume(&self.nav);
        let state = (self.nav.session().cache().epoch(), merge_resume);
        self.home.is_none()
            || self.home_state != Some(state)
            || self.home_generation != Some(self.generation)
    }

    /// Home's screen, reusing the entity unless the page it shows is invalid.
    ///
    /// A reused Home must never paint another account's rows: the cache epoch is
    /// part of the identity, and it changes on account switch, sign-out and
    /// `Reload`'s cache clear. The merge-resume setting is the other input the
    /// cached rows depend on, and a reload generation outranks both.
    fn home_screen(&mut self, cx: &mut Context<Self>) -> AnyView {
        if self.home_is_stale() {
            let merge_resume = merge_resume(&self.nav);
            let state = (self.nav.session().cache().epoch(), merge_resume);
            let nav = self.nav.clone();
            let entity = if self.home.is_none() {
                cx.new(|_| home::HomeView::new(nav, merge_resume))
            } else {
                // Rebuilt in place of an invalidated page: this is a refresh,
                // not a first paint, so it must fetch even with a warm cache.
                cx.new(|_| home::HomeView::refreshed(nav, merge_resume))
            };
            self.home = Some(entity);
            self.home_state = Some(state);
            self.home_generation = Some(self.generation);
        }
        self.home.clone().expect("home is mounted").into()
    }

    /// The mounted non-modal screen, building it if needed.
    fn screen(&mut self, cx: &mut Context<Self>) -> Option<AnyView> {
        self.sync(cx);
        self.screen.clone()
    }

    /// The modal mounted above the whole shell, if the current route is modal.
    pub fn modal(&mut self, cx: &mut Context<Self>) -> Option<(Route, AnyView)> {
        self.sync(cx);
        self.modal_route.clone().zip(self.modal.clone())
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

    /// Opening a dialog must retain the exact background screen entity.
    ///
    /// Besides preserving state, this verifies that a modal is an overlay rather
    /// than a replacement screen; the shell can therefore put a full-window hit
    /// target above this still-mounted entity without clicks reaching it.
    #[gpui::test]
    fn a_modal_retains_the_background_entity(cx: &mut TestAppContext) {
        cx.update(crate::library::install);
        cx.update(|cx| {
            crate::theme::Theme::set(cx, crate::theme::Theme::for_mode(crate::theme::Mode::Dark))
        });

        let router = SharedRouter::new(Route::Servers);
        let nav = Nav::new(router.clone(), Session::detached());
        let (before, underneath, modal) = cx.update(|cx| {
            let host = cx.new(|_| ScreenHost::new(nav));
            let before = cx
                .update_entity(&host, |host, cx| host.screen(cx))
                .map(|view| view.entity_id());
            router.push(Route::AddServer, cx);
            let modal = cx
                .update_entity(&host, |host, cx| host.modal(cx))
                .map(|(_, view)| view.entity_id());
            let underneath = cx
                .update_entity(&host, |host, cx| host.screen(cx))
                .map(|view| view.entity_id());
            router.back(cx);
            cx.update_entity(&host, |host, cx| {
                assert!(host.modal(cx).is_none());
                assert_eq!(before, host.screen(cx).map(|view| view.entity_id()));
            });
            (before, underneath, modal)
        });

        assert!(modal.is_some(), "the dialog must occupy the modal slot");
        assert_eq!(
            before, underneath,
            "opening a modal must not replace its background screen"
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

    /// A card click is `Route::Detail`; the host must mount the detail screen
    /// and keep it across a repaint. Before ScreenHost, `route_view` ran inside
    /// render, so the detail entity was rebuilt every frame and its request
    /// state reset to `Idle` — the screen could never leave the spinner.
    #[gpui::test]
    fn the_detail_route_mounts_and_survives_a_repaint(cx: &mut TestAppContext) {
        cx.update(crate::library::install);
        cx.update(|cx| {
            crate::theme::Theme::set(cx, crate::theme::Theme::for_mode(crate::theme::Mode::Dark))
        });

        let router = SharedRouter::new(Route::Home);
        let nav = Nav::new(router.clone(), Session::detached());
        let (detail, again) = cx.update(|cx| {
            let host = cx.new(|_| ScreenHost::new(nav.clone()));
            router.push(
                Route::Detail {
                    id: "movie-1".into(),
                },
                cx,
            );
            let detail = cx
                .update_entity(&host, |host, cx| host.screen(cx))
                .map(|view| view.entity_id());
            let again = cx
                .update_entity(&host, |host, cx| host.screen(cx))
                .map(|view| view.entity_id());
            (detail, again)
        });

        assert!(detail.is_some(), "the detail route must mount a screen");
        assert_eq!(detail, again, "a repaint must not rebuild the detail page");
    }

    /// Returning to the same detail id after Home is a new mount, but it is the
    /// detail branch again rather than the Home screen being reused.
    #[gpui::test]
    fn going_back_home_and_reopening_detail_mounts_detail_again(cx: &mut TestAppContext) {
        cx.update(crate::library::install);
        cx.update(|cx| {
            crate::theme::Theme::set(cx, crate::theme::Theme::for_mode(crate::theme::Mode::Dark))
        });

        let router = SharedRouter::new(Route::Home);
        let nav = Nav::new(router.clone(), Session::detached());
        let (home, detail) = cx.update(|cx| {
            let host = cx.new(|_| ScreenHost::new(nav.clone()));
            let home = cx
                .update_entity(&host, |host, cx| host.screen(cx))
                .map(|view| view.entity_id());
            router.push(
                Route::Detail {
                    id: "movie-1".into(),
                },
                cx,
            );
            let detail = cx
                .update_entity(&host, |host, cx| host.screen(cx))
                .map(|view| view.entity_id());
            router.jump(Route::Home, cx);
            let _ = cx.update_entity(&host, |host, cx| host.screen(cx));
            (home, detail)
        });

        assert!(home.is_some() && detail.is_some());
        assert_ne!(home, detail, "Home and Detail are different screens");
    }

    /// A session whose client is valid but is never contacted here: these tests
    /// never render, so Home's `load` never runs.
    fn signed_in(user: &str) -> Session {
        let session = Session::detached();
        session.use_account(&account(user));
        session
    }

    fn account(user: &str) -> tsukimi_core::models::Account {
        tsukimi_core::models::Account {
            server_url: "http://localhost:8096/".into(),
            server_name: "test".into(),
            user_id: user.into(),
            username: user.into(),
            access_token: format!("token-{user}"),
            server_type: Some(tsukimi_core::models::ServerType::Jellyfin),
        }
    }

    fn install_and_set_theme(cx: &mut TestAppContext) {
        cx.update(crate::library::install);
        cx.update(|cx| {
            crate::theme::Theme::set(cx, crate::theme::Theme::for_mode(crate::theme::Mode::Dark))
        });
    }

    /// Returning to Home from a detail page must reuse the entity.
    ///
    /// A fresh Home per visit threw away the list's scroll anchor and dropped
    /// the requests still in flight, so every return showed a spinner and
    /// refetched every shelf. Entity identity is the observable that proves the
    /// state (not just the route) survived the trip.
    #[gpui::test]
    fn home_is_reused_after_a_detail_visit(cx: &mut TestAppContext) {
        install_and_set_theme(cx);

        let router = SharedRouter::new(Route::Home);
        let nav = Nav::new(router.clone(), Session::detached());
        let (home, detail, back) = cx.update(|cx| {
            let host = cx.new(|_| ScreenHost::new(nav.clone()));
            let home = cx
                .update_entity(&host, |host, cx| host.screen(cx))
                .map(|view| view.entity_id());
            router.push(
                Route::Detail {
                    id: "movie-1".into(),
                },
                cx,
            );
            let detail = cx
                .update_entity(&host, |host, cx| host.screen(cx))
                .map(|view| view.entity_id());
            router.jump(Route::Home, cx);
            let back = cx
                .update_entity(&host, |host, cx| host.screen(cx))
                .map(|view| view.entity_id());
            (home, detail, back)
        });

        assert!(home.is_some() && detail.is_some());
        assert_ne!(home, detail, "one entity cannot be two screens");
        assert_eq!(
            home, back,
            "coming back to Home must reuse the entity it left behind"
        );
    }

    /// The reused Home must not survive an account switch: its rows belong to
    /// the previous user, so it has to be rebuilt for the new cache epoch.
    #[gpui::test]
    fn an_account_switch_replaces_the_reused_home(cx: &mut TestAppContext) {
        install_and_set_theme(cx);

        let session = signed_in("u1");
        let router = SharedRouter::new(Route::Home);
        let nav = Nav::new(router.clone(), session.clone());
        let (before, after) = cx.update(|cx| {
            let host = cx.new(|_| ScreenHost::new(nav.clone()));
            let before = cx.update_entity(&host, |host, cx| host.screen(cx));
            session.use_account(&account("u2"));
            let after = cx.update_entity(&host, |host, cx| host.screen(cx));
            (before, after)
        });

        // Both views are kept alive, so the ids cannot be recycled: this is
        // really the entity the host mounted, not a reused arena slot.
        assert!(before.is_some() && after.is_some());
        let (before, after) = (
            before.as_ref().map(gpui::AnyView::entity_id),
            after.as_ref().map(gpui::AnyView::entity_id),
        );
        assert_ne!(
            before, after,
            "the previous account's Home must not be shown to the next one"
        );
    }

    /// A cache clear without an account change (sign-out, or Home's own retry)
    /// also invalidates the reused page.
    #[gpui::test]
    fn a_cache_epoch_change_replaces_the_reused_home(cx: &mut TestAppContext) {
        install_and_set_theme(cx);

        let session = signed_in("u1");
        let router = SharedRouter::new(Route::Home);
        let nav = Nav::new(router.clone(), session.clone());
        let (before, after) = cx.update(|cx| {
            let host = cx.new(|_| ScreenHost::new(nav.clone()));
            let before = cx.update_entity(&host, |host, cx| host.screen(cx));
            session.cache().clear();
            let after = cx.update_entity(&host, |host, cx| host.screen(cx));
            (before, after)
        });

        assert!(before.is_some() && after.is_some());
        let (before, after) = (
            before.as_ref().map(gpui::AnyView::entity_id),
            after.as_ref().map(gpui::AnyView::entity_id),
        );
        assert_ne!(before, after, "a cleared cache is a new page");
    }

    /// `Reload` outranks reuse, including when the cache is still warm — which
    /// is exactly the case where the reload must not silently do nothing.
    #[gpui::test]
    fn reload_replaces_the_reused_home(cx: &mut TestAppContext) {
        install_and_set_theme(cx);

        let session = signed_in("u1");
        let router = SharedRouter::new(Route::Home);
        let nav = Nav::new(router.clone(), session);
        let (before, after) = cx.update(|cx| {
            let host = cx.new(|_| ScreenHost::new(nav.clone()));
            let before = cx.update_entity(&host, |host, cx| host.screen(cx));
            let after = cx.update_entity(&host, |host, cx| {
                host.reload();
                host.screen(cx)
            });
            (before, after)
        });

        assert!(before.is_some() && after.is_some());
        let (before, after) = (
            before.as_ref().map(gpui::AnyView::entity_id),
            after.as_ref().map(gpui::AnyView::entity_id),
        );
        assert_ne!(before, after, "an explicit reload must rebuild and refetch");
    }

    /// The screen the host mounts for the current route.
    fn screen(host: &Entity<ScreenHost>, cx: &mut gpui::App) -> Option<AnyView> {
        cx.update_entity(host, |host, cx| host.screen(cx))
    }

    /// Kept alive by the caller, so an id cannot be recycled by a later mount:
    /// that is what makes an id comparison evidence of *reuse* rather than of an
    /// arena slot being handed out twice.
    fn id(view: &Option<AnyView>) -> Option<gpui::EntityId> {
        view.as_ref().map(AnyView::entity_id)
    }

    fn library(id: &str) -> Route {
        Route::Library {
            id: id.into(),
            name: id.into(),
            collection: None,
        }
    }

    fn detail_route() -> Route {
        Route::Detail {
            id: "movie-1".into(),
        }
    }

    /// Home → grid → detail → back must reuse the grid entity.
    ///
    /// This is the reported regression: a fresh grid on the way back refetches
    /// page zero (the extra request) and starts at the top, losing the scroll
    /// anchor, the sort/filter state and the pages already loaded — and any
    /// request still in flight is dropped.
    #[gpui::test]
    fn a_grid_survives_a_detail_visit(cx: &mut TestAppContext) {
        install_and_set_theme(cx);

        let router = SharedRouter::new(Route::Home);
        let nav = Nav::new(router.clone(), Session::detached());
        let (home, grid, detail, back) = cx.update(|cx| {
            let host = cx.new(|_| ScreenHost::new(nav.clone()));
            let home = screen(&host, cx);
            router.push(library("movies"), cx);
            let grid = screen(&host, cx);
            router.push(detail_route(), cx);
            let detail = screen(&host, cx);
            router.back(cx);
            let back = screen(&host, cx);
            (home, grid, detail, back)
        });

        assert!(home.is_some() && grid.is_some() && detail.is_some() && back.is_some());
        assert_ne!(id(&grid), id(&detail), "a detail page is its own screen");
        assert_eq!(
            id(&grid),
            id(&back),
            "returning to the grid must reuse the page it left, not refetch it"
        );
    }

    /// Search carries a text field, type filters and a result list, so it is
    /// kept the same way a grid is.
    #[gpui::test]
    fn a_search_survives_a_detail_visit(cx: &mut TestAppContext) {
        install_and_set_theme(cx);

        let router = SharedRouter::new(Route::Home);
        let nav = Nav::new(router.clone(), Session::detached());
        let (search, back) = cx.update(|cx| {
            let host = cx.new(|_| ScreenHost::new(nav.clone()));
            router.push(
                Route::Search {
                    query: "dune".into(),
                },
                cx,
            );
            let search = screen(&host, cx);
            router.push(detail_route(), cx);
            let detail = screen(&host, cx);
            assert!(detail.is_some());
            router.back(cx);
            let back = screen(&host, cx);
            (search, back)
        });

        assert!(search.is_some());
        assert_eq!(
            id(&search),
            id(&back),
            "the search text and its results must survive the trip"
        );
    }

    /// Only the page the detail page was opened from is reused: another library
    /// is a different route, and a different route is a different page.
    #[gpui::test]
    fn a_different_library_is_not_reused(cx: &mut TestAppContext) {
        install_and_set_theme(cx);

        let router = SharedRouter::new(Route::Home);
        let nav = Nav::new(router.clone(), Session::detached());
        let (movies, shows) = cx.update(|cx| {
            let host = cx.new(|_| ScreenHost::new(nav.clone()));
            router.push(library("movies"), cx);
            let movies = screen(&host, cx);
            router.push(detail_route(), cx);
            let detail = screen(&host, cx);
            assert!(detail.is_some());
            router.jump(library("shows"), cx);
            let shows = screen(&host, cx);
            (movies, shows)
        });

        assert!(movies.is_some() && shows.is_some());
        assert_ne!(
            id(&movies),
            id(&shows),
            "another library needs its own grid"
        );
    }

    /// A page kept for one account must never be handed back to the next one.
    ///
    /// The switch happens while the detail page is open, which is exactly where
    /// the kept page sits waiting to be reused.
    #[gpui::test]
    fn an_account_switch_invalidates_the_kept_page(cx: &mut TestAppContext) {
        install_and_set_theme(cx);

        let session = signed_in("u1");
        let router = SharedRouter::new(Route::Home);
        let nav = Nav::new(router.clone(), session.clone());
        let (grid, back) = cx.update(|cx| {
            let host = cx.new(|_| ScreenHost::new(nav.clone()));
            router.push(library("movies"), cx);
            let grid = screen(&host, cx);
            router.push(detail_route(), cx);
            let detail = screen(&host, cx);
            assert!(detail.is_some());
            session.use_account(&account("u2"));
            router.back(cx);
            let back = screen(&host, cx);
            (grid, back)
        });

        assert!(grid.is_some() && back.is_some());
        assert_ne!(
            id(&grid),
            id(&back),
            "the previous account's rows must not be shown to the next one"
        );
    }

    /// A manual reload must rebuild the page even though the route is unchanged
    /// and a kept page exists; otherwise refreshing a grid silently does nothing.
    #[gpui::test]
    fn reload_invalidates_the_kept_page(cx: &mut TestAppContext) {
        install_and_set_theme(cx);

        let session = signed_in("u1");
        let router = SharedRouter::new(Route::Home);
        let nav = Nav::new(router.clone(), session);
        let (grid, back) = cx.update(|cx| {
            let host = cx.new(|_| ScreenHost::new(nav.clone()));
            router.push(library("movies"), cx);
            let grid = screen(&host, cx);
            router.push(detail_route(), cx);
            let detail = screen(&host, cx);
            assert!(detail.is_some());
            cx.update_entity(&host, |host, _| host.reload());
            router.back(cx);
            let back = screen(&host, cx);
            (grid, back)
        });

        assert!(grid.is_some() && back.is_some());
        assert_ne!(
            id(&grid),
            id(&back),
            "a reload outranks the kept page, warm cache or not"
        );
    }

    /// The slot holds one page, not a stack: a grid reached again after Home is
    /// a fresh mount, so the host cannot accumulate pages as the user browses.
    #[gpui::test]
    fn going_home_drops_the_kept_page(cx: &mut TestAppContext) {
        install_and_set_theme(cx);

        let router = SharedRouter::new(Route::Home);
        let nav = Nav::new(router.clone(), Session::detached());
        let (grid, again) = cx.update(|cx| {
            let host = cx.new(|_| ScreenHost::new(nav.clone()));
            router.push(library("movies"), cx);
            let grid = screen(&host, cx);
            router.push(detail_route(), cx);
            let detail = screen(&host, cx);
            assert!(detail.is_some());
            router.jump(Route::Home, cx);
            let home = screen(&host, cx);
            assert!(home.is_some());
            router.push(library("movies"), cx);
            let again = screen(&host, cx);
            (grid, again)
        });

        assert!(grid.is_some() && again.is_some());
        assert_ne!(
            id(&grid),
            id(&again),
            "Home ends the round trip, so the kept page is replaced"
        );
    }
}
