//! The navigation handle shared by the sidebar and the content area.
//!
//! The window's root view owns two slots (a sidebar and a content region) and
//! never names the types that fill them. That means the two halves of the
//! library shell are *separate* views, so the current route cannot live in
//! either one. It lives here: a [`SharedRouter`] behind an `Rc`, cloned into
//! both views, which notifies every listener after a navigation.
//!
//! Screens receive a [`Nav`], which is the same router plus a session: a cheap
//! cloneable capability meaning "go to this route".

use gpui::{
    App,
    EntityId,
};

use std::{
    cell::RefCell,
    rc::Rc,
};

use super::{
    data::Session,
    router::{
        NavStack,
        Route,
    },
};

/// A listener the router calls after a navigation.
///
/// It takes `&mut App` because that is the only context a view can reach from a
/// callback that is registered during construction: a `Context` borrows the
/// entity that does not exist yet. Views therefore register themselves by entity
/// id and are repainted with `App::notify`.
///
/// `Rc<dyn Fn>` rather than `Box` so the list can be cloned out of the `RefCell`
/// before it runs — a listener may navigate again, which would re-enter the
/// router while it is mutably borrowed.
type ChangeListener = Rc<dyn Fn(&mut App)>;

/// The shared current route and its history.
#[derive(Clone)]
pub struct SharedRouter {
    inner: Rc<RefCell<RouterInner>>,
}

struct RouterInner {
    stack: NavStack,
    listeners: Vec<ChangeListener>,
}

impl SharedRouter {
    pub fn new(initial: Route) -> Self {
        Self {
            inner: Rc::new(RefCell::new(RouterInner {
                stack: NavStack::new(initial),
                listeners: Vec::new(),
            })),
        }
    }

    /// Registers a callback run after every navigation.
    ///
    /// Callers register during construction of the view that will handle the
    /// callback, so nothing runs immediately.
    pub fn on_change(&self, listener: impl Fn(&mut App) + 'static) {
        if let Ok(mut inner) = self.inner.try_borrow_mut() {
            inner.listeners.push(Rc::new(listener));
        }
    }

    /// Registers a view to be repainted after every navigation.
    ///
    /// This is the common case: a view cares that the route changed, not what it
    /// changed to, because it re-reads [`SharedRouter::current`] on render.
    pub fn notify_entity_on_change(&self, entity: EntityId) {
        self.on_change(move |cx: &mut App| cx.notify(entity));
    }

    pub fn current(&self) -> Option<Route> {
        self.inner
            .try_borrow()
            .ok()
            .and_then(|inner| inner.stack.current().cloned())
    }

    pub fn can_go_back(&self) -> bool {
        self.inner
            .try_borrow()
            .map(|inner| inner.stack.can_go_back())
            .unwrap_or(false)
    }

    pub fn can_go_forward(&self) -> bool {
        self.inner
            .try_borrow()
            .map(|inner| inner.stack.can_go_forward())
            .unwrap_or(false)
    }

    fn notify(&self, cx: &mut App) {
        let listeners = match self.inner.try_borrow() {
            Ok(inner) => inner.listeners.clone(),
            Err(_) => return,
        };
        for listener in listeners {
            listener(cx);
        }
    }

    pub fn push(&self, route: Route, cx: &mut App) {
        let pushed = match self.inner.try_borrow_mut() {
            Ok(mut inner) => inner.stack.push(route),
            Err(_) => false,
        };
        // Re-pushing the current route changes nothing and must not repaint.
        if pushed {
            self.notify(cx);
        }
    }

    pub fn jump(&self, route: Route, cx: &mut App) {
        if let Ok(mut inner) = self.inner.try_borrow_mut() {
            inner.stack.jump(route);
        }
        self.notify(cx);
    }

    pub fn back(&self, cx: &mut App) {
        if let Ok(mut inner) = self.inner.try_borrow_mut() {
            inner.stack.go_back();
        }
        self.notify(cx);
    }

    pub fn forward(&self, cx: &mut App) {
        if let Ok(mut inner) = self.inner.try_borrow_mut() {
            inner.stack.go_forward();
        }
        self.notify(cx);
    }
}

/// Whether the sidebar rail is expanded, shared by both halves of the shell.
///
/// The rail's collapse state cannot live in either view: [`super::SidebarView`]
/// draws it and the content area's `SidebarToggle` action has to reach it, but
/// the two are separate entities with no handle on each other. One `Cell` behind
/// an `Rc`, cloned through the [`super::ShellContext`], is the smallest thing
/// that lets the action and the rail agree.
#[derive(Clone)]
pub struct SharedSidebar {
    expanded: Rc<std::cell::Cell<bool>>,
}

impl SharedSidebar {
    pub fn new(expanded: bool) -> Self {
        Self {
            expanded: Rc::new(std::cell::Cell::new(expanded)),
        }
    }

    pub fn is_expanded(&self) -> bool {
        self.expanded.get()
    }

    /// Flips the rail and returns the new state.
    pub fn toggle(&self) -> bool {
        let next = !self.expanded.get();
        self.expanded.set(next);
        next
    }
}

/// What a screen can ask the shell to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NavCommand {
    Go(Route),
    Jump(Route),
    Back,
    Forward,
}

/// A screen's navigation capability.
#[derive(Clone)]
pub struct Nav {
    router: SharedRouter,
    session: Session,
}

impl std::fmt::Debug for Nav {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Nav")
            .field("route", &self.router.current())
            .finish()
    }
}

impl Nav {
    pub fn new(router: SharedRouter, session: Session) -> Self {
        Self { router, session }
    }

    pub fn session(&self) -> &Session {
        &self.session
    }

    pub fn router(&self) -> &SharedRouter {
        &self.router
    }

    pub fn current(&self) -> Option<Route> {
        self.router.current()
    }

    pub fn apply(&self, command: NavCommand, cx: &mut App) {
        match command {
            NavCommand::Go(route) => self.router.push(route, cx),
            NavCommand::Jump(route) => self.router.jump(route, cx),
            NavCommand::Back => self.router.back(cx),
            NavCommand::Forward => self.router.forward(cx),
        }
    }

    pub fn go(&self, route: Route, cx: &mut App) {
        self.router.push(route, cx);
    }

    pub fn jump(&self, route: Route, cx: &mut App) {
        self.router.jump(route, cx);
    }

    pub fn back(&self, cx: &mut App) {
        self.router.back(cx);
    }

    pub fn forward(&self, cx: &mut App) {
        self.router.forward(cx);
    }

    /// Opens an item's detail page.
    pub fn detail(&self, id: impl Into<String>, cx: &mut App) {
        self.router.push(Route::Detail { id: id.into() }, cx);
    }

    /// Opens a library by id.
    pub fn library(
        &self, id: impl Into<String>, name: impl Into<String>, collection: Option<String>,
        cx: &mut App,
    ) {
        self.router.push(
            Route::Library {
                id: id.into(),
                name: name.into(),
                collection,
            },
            cx,
        );
    }

    /// Opens the search screen, optionally with a term already entered.
    pub fn search(&self, query: impl Into<String>, cx: &mut App) {
        self.router.jump(
            Route::Search {
                query: query.into(),
            },
            cx,
        );
    }
}

#[cfg(test)]
mod tests {
    use gpui::TestAppContext;

    use super::*;

    /// Navigation needs a live `App` because listeners repaint entities through
    /// it. `gpui::test` supplies a headless one, so these run without a
    /// compositor.
    #[gpui::test]
    fn pushing_notifies_listeners(cx: &mut TestAppContext) {
        let router = SharedRouter::new(Route::Home);
        let seen = Rc::new(RefCell::new(Vec::new()));
        let sink = seen.clone();
        router.on_change(move |_cx| sink.borrow_mut().push(()));

        cx.update(|cx| router.push(Route::Favorites, cx));
        assert_eq!(seen.borrow().len(), 1);

        // Re-pushing the current route changes nothing and must not notify, or
        // clicking the active sidebar entry would repaint every frame.
        cx.update(|cx| router.push(Route::Favorites, cx));
        assert_eq!(seen.borrow().len(), 1);
    }

    #[gpui::test]
    fn back_and_forward_move_the_stack(cx: &mut TestAppContext) {
        let router = SharedRouter::new(Route::Home);
        cx.update(|cx| router.push(Route::Favorites, cx));
        assert!(router.can_go_back());
        cx.update(|cx| router.back(cx));
        assert_eq!(router.current(), Some(Route::Home));
        assert!(router.can_go_forward());
        cx.update(|cx| router.forward(cx));
        assert_eq!(router.current(), Some(Route::Favorites));
    }

    #[gpui::test]
    fn a_listener_may_navigate_without_deadlocking(cx: &mut TestAppContext) {
        let router = SharedRouter::new(Route::Home);
        let once = Rc::new(RefCell::new(false));
        let inner = router.clone();
        let guard = once.clone();
        router.on_change(move |cx| {
            if !*guard.borrow() {
                *guard.borrow_mut() = true;
                inner.push(Route::Favorites, cx);
            }
        });

        cx.update(|cx| router.push(Route::Search { query: "x".into() }, cx));
        assert!(*once.borrow());
        assert_eq!(router.current(), Some(Route::Favorites));
    }
}
