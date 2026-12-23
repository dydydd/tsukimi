//! Navigation state for the library shell.
//!
//! The GTK window pushed `AdwNavigationPage`s onto an `AdwNavigationView` stack
//! and drove sidebar selection through `gio::Action`s. Both are replaced here by
//! a plain value: [`Route`] is the whole navigable surface, and [`NavStack`] keeps
//! a back/forward history of routes. Views are rebuilt from their route, so the
//! history never holds widget pointers that could go stale.

use tsukimi_platform::i18n::t;

/// One destination in the shell.
///
/// Payloads are owned `String`s rather than model references: a route outlives
/// the request that produced it, and a stale `MediaItem` must not keep an item
/// alive after the server has deleted it.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Route {
    /// Continue watching, next up, and one "latest" rail per library.
    Home,
    /// The server's next-up queue.
    NextUp {
        merged: bool,
    },
    /// Favourites across every library.
    Favorites,
    FavoriteCategory {
        kind: &'static str,
        title: String,
    },
    /// A search, optionally already carrying a term (used when returning to it).
    Search {
        query: String,
    },
    /// One library's contents, as a poster grid or a row list.
    Library {
        id: String,
        name: String,
        collection: Option<String>,
    },
    /// A film, series, season, album or song.
    Detail {
        id: String,
    },
    /// The server list: the entry point before any account exists.
    Servers,
    /// "Add server": URL probe, then login.
    AddServer,
    /// Per-account settings for the active account.
    AccountSettings,
    /// Application settings that are not scoped to an account.
    AppSettings,
}

impl Route {
    /// The text shown in the content header.
    ///
    /// A library's own name is server data and is shown as the server spelled
    /// it; every fixed destination is translated.
    pub fn title(&self) -> String {
        match self {
            Route::Home => t("Home"),
            Route::NextUp { merged } => {
                if *merged {
                    t("Continue Watching")
                } else {
                    t("Next Up")
                }
            }
            Route::Favorites => t("Liked"),
            Route::FavoriteCategory { title, .. } => title.clone(),
            Route::Search { .. } => t("Search"),
            Route::Library { name, .. } => name.clone(),
            Route::Detail { .. } => t("Details"),
            Route::Servers => t("Servers"),
            Route::AddServer => t("Add Server"),
            Route::AccountSettings => t("Account"),
            Route::AppSettings => t("Settings"),
        }
    }

    /// Whether this route is the item's home in the sidebar, for highlighting.
    ///
    /// Detail pages deliberately do not highlight anything: they are reachable
    /// from every section, so highlighting the section you arrived from would
    /// misreport where you are.
    pub fn section(&self) -> Option<Section> {
        match self {
            Route::Home => Some(Section::Home),
            Route::Favorites | Route::FavoriteCategory { .. } => Some(Section::Favorites),
            Route::NextUp { .. } => Some(Section::Home),
            Route::Search { .. } => Some(Section::Search),
            Route::Library { id, .. } => Some(Section::Library(id.clone())),
            Route::Servers | Route::AddServer => Some(Section::Servers),
            Route::AccountSettings | Route::AppSettings => Some(Section::Settings),
            Route::Detail { .. } => None,
        }
    }
}

/// Sidebar entries, kept separate from [`Route`] because a section is a stable
/// place while several routes can belong to it.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Section {
    Home,
    Favorites,
    Search,
    Library(String),
    Servers,
    Settings,
}

/// Back/forward history.
#[derive(Debug, Default)]
pub struct NavStack {
    back: Vec<Route>,
    current: Option<Route>,
    forward: Vec<Route>,
}

impl NavStack {
    pub fn new(initial: Route) -> Self {
        Self {
            back: Vec::new(),
            current: Some(initial),
            forward: Vec::new(),
        }
    }

    pub fn current(&self) -> Option<&Route> {
        self.current.as_ref()
    }

    pub fn can_go_back(&self) -> bool {
        !self.back.is_empty()
    }

    pub fn can_go_forward(&self) -> bool {
        !self.forward.is_empty()
    }

    /// Pushes a new destination.
    ///
    /// Re-navigating to the current route is a no-op: clicking the sidebar entry
    /// you are already on must not stack a duplicate, which is what made the GTK
    /// build require "back" twice to leave a section.
    pub fn push(&mut self, route: Route) -> bool {
        if self.current.as_ref() == Some(&route) {
            return false;
        }
        if let Some(current) = self.current.take() {
            self.back.push(current);
        }
        self.current = Some(route);
        self.forward.clear();
        true
    }

    /// Returns to the previous destination.
    pub fn go_back(&mut self) -> Option<&Route> {
        let previous = self.back.pop()?;
        if let Some(current) = self.current.replace(previous) {
            self.forward.push(current);
        }
        self.current.as_ref()
    }

    /// Re-advances after [`NavStack::go_back`].
    pub fn go_forward(&mut self) -> Option<&Route> {
        let next = self.forward.pop()?;
        if let Some(current) = self.current.replace(next) {
            self.back.push(current);
        }
        self.current.as_ref()
    }

    /// Navigates to a sidebar section, collapsing the history when the section
    /// is one of the top-level ones.
    ///
    /// This mirrors the legacy `select_view`: switching sections reset the stack
    /// instead of growing it, so a user can never "back" into a different
    /// section's detail page.
    pub fn jump(&mut self, route: Route) {
        self.back.clear();
        self.forward.clear();
        self.current = Some(route);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn push_back_and_forward_round_trip() {
        let mut stack = NavStack::new(Route::Home);
        assert!(stack.push(Route::Favorites));
        assert!(stack.can_go_back());

        assert_eq!(stack.go_back(), Some(&Route::Home));
        assert!(stack.can_go_forward());
        assert_eq!(stack.go_forward(), Some(&Route::Favorites));
    }

    #[test]
    fn pushing_the_current_route_is_ignored() {
        let mut stack = NavStack::new(Route::Home);
        assert!(!stack.push(Route::Home));
        assert!(!stack.can_go_back());
    }

    #[test]
    fn next_up_is_a_real_navigable_route() {
        let mut stack = NavStack::new(Route::Home);
        assert!(stack.push(Route::NextUp { merged: false }));
        assert_eq!(stack.current(), Some(&Route::NextUp { merged: false }));
        assert_eq!(stack.go_back(), Some(&Route::Home));
    }

    #[test]
    fn jump_drops_history() {
        let mut stack = NavStack::new(Route::Home);
        stack.push(Route::Library {
            id: "1".into(),
            name: "Movies".into(),
            collection: None,
        });
        stack.jump(Route::Favorites);
        assert!(!stack.can_go_back());
    }
}
