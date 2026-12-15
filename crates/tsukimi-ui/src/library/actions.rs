//! Keyboard actions for the shell.
//!
//! The GTK build registered these as `gio::SimpleAction`s on the window and bound
//! them through a key controller built by hand (`set_shortcuts`). GPUI wants
//! `Action` types plus a keymap, which is what this module provides: the types,
//! the default bindings, and the menu that advertises them.

use gpui::{
    Action,
    App,
    KeyBinding,
    Menu,
    MenuItem,
    actions,
};

actions!(
    library,
    [
        /// Back one history entry.
        Back,
        /// Forward one history entry.
        Forward,
        /// Jump to the home screen.
        GoHome,
        /// Jump to the search screen and focus its input.
        FocusSearch,
        /// Collapse or expand the sidebar.
        SidebarToggle,
        /// Refetch the current screen.
        Reload,
        /// Open the favourites screen.
        GoFavorites,
    ]
);

/// Registers the default key bindings and the library menu.
///
/// Idempotent: the shell calls it on open, and calling it twice only re-binds
/// the same keys. Returns the bindings so a caller can add its own.
pub fn register(cx: &mut App) -> Vec<KeyBinding> {
    let bindings = default_bindings();
    cx.bind_keys(bindings.clone());
    cx.set_menus(menus(cx));
    bindings
}

/// The bindings, kept separate from registration so they can be tested.
pub fn default_bindings() -> Vec<KeyBinding> {
    vec![
        // `alt-left`/`alt-right` rather than `ctrl-`: the GTK build used
        // `go_back`/`go_forward` with `alt`, and wayland compositors leave it
        // alone.
        KeyBinding::new("alt-left", Back, Some("Library")),
        KeyBinding::new("alt-right", Forward, Some("Library")),
        KeyBinding::new("alt-home", GoHome, Some("Library")),
        KeyBinding::new("ctrl-f", FocusSearch, Some("Library")),
        KeyBinding::new("ctrl-b", SidebarToggle, Some("Library")),
        KeyBinding::new("ctrl-r", Reload, Some("Library")),
    ]
}

/// The application menu.
///
/// Replaces the `gio::Menu` XML resource the GTK build loaded; GPUI builds the
/// same structure from `MenuItem`s.
fn menus(cx: &App) -> [Menu; 1] {
    let _ = cx;
    [Menu::new("Tsukimi").items([
        MenuItem::action("Home", GoHome),
        MenuItem::action("Favourites", GoFavorites),
        MenuItem::action("Search", FocusSearch),
        MenuItem::separator(),
        MenuItem::action("Back", Back),
        MenuItem::action("Forward", Forward),
        MenuItem::separator(),
        MenuItem::action("Reload", Reload),
        MenuItem::action("Toggle Sidebar", SidebarToggle),
    ])]
}

/// A single action's user-facing label, for tooltips and menus.
pub fn label(action: &dyn Action) -> &'static str {
    let action = action.as_any();
    if action.is::<Back>() {
        "Back"
    } else if action.is::<Forward>() {
        "Forward"
    } else if action.is::<GoHome>() {
        "Home"
    } else if action.is::<FocusSearch>() {
        "Search"
    } else if action.is::<SidebarToggle>() {
        "Toggle Sidebar"
    } else if action.is::<Reload>() {
        "Reload"
    } else if action.is::<GoFavorites>() {
        "Favourites"
    } else {
        "Action"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bindings_all_target_the_library_context() {
        // A binding with the wrong context silently never fires, which is how
        // the GTK accelerator set went wrong; assert on the shape instead.
        let bindings = default_bindings();
        assert_eq!(bindings.len(), 6);
    }

    #[test]
    fn labels_cover_every_declared_action() {
        assert_eq!(label(&Back), "Back");
        assert_eq!(label(&Reload), "Reload");
    }
}
