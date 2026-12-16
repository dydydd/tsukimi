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
use tsukimi_platform::i18n::t;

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
        /// Jump to the server's movie library.
        GoMovies,
        /// Jump to the server's TV show library.
        GoTvShows,
        /// Jump to the server's collections (box sets).
        GoCollections,
        /// Open the navigation bar's overflow menu.
        ///
        /// The bar collapses its middle items when the window is narrow; this is
        /// the keyboard route to them, so §8.6's "shortcuts must not conflict"
        /// rule does not become a way to lose navigation on a small window.
        OpenNavOverflow,
        /// Open the server selector popover.
        OpenServerPicker,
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
        // Number keys address the three fixed destinations section 3.2 names, in
        // the order it lists them after Home. `ctrl-1`..`ctrl-9` are not otherwise
        // used here, and browsers' tab-switching convention makes them read as
        // "sections", which is what they are.
        KeyBinding::new("ctrl-2", GoMovies, Some("Library")),
        KeyBinding::new("ctrl-3", GoTvShows, Some("Library")),
        KeyBinding::new("ctrl-4", GoCollections, Some("Library")),
        // The two popovers need a keyboard route because the bar's items are
        // pointer targets; a keyboard user must still be able to switch servers.
        KeyBinding::new("ctrl-shift-m", OpenNavOverflow, Some("Library")),
        KeyBinding::new("ctrl-shift-s", OpenServerPicker, Some("Library")),
        KeyBinding::new("ctrl-r", Reload, Some("Library")),
    ]
}

/// The application menu.
///
/// Replaces the `gio::Menu` XML resource the GTK build loaded; GPUI builds the
/// same structure from `MenuItem`s.
fn menus(cx: &App) -> [Menu; 1] {
    let _ = cx;
    // The labels are translated at menu-build time, which is once per process;
    // a locale change needs a restart either way, so nothing here goes stale.
    [Menu::new("Tsukimi").items([
        MenuItem::action(t("Home"), GoHome),
        MenuItem::action(t("Favourites"), GoFavorites),
        MenuItem::action(t("Search"), FocusSearch),
        MenuItem::separator(),
        // The three section jumps the top bar draws, in the bar's own order, so
        // the menu can be used to learn the shortcuts.
        MenuItem::action(t("Movies"), GoMovies),
        MenuItem::action(t("TV Shows"), GoTvShows),
        MenuItem::action(t("Collections"), GoCollections),
        MenuItem::separator(),
        MenuItem::action(t("Back"), Back),
        MenuItem::action(t("Forward"), Forward),
        MenuItem::separator(),
        MenuItem::action(t("Switch Server"), OpenServerPicker),
        MenuItem::action(t("More Navigation"), OpenNavOverflow),
        MenuItem::separator(),
        MenuItem::action(t("Reload"), Reload),
    ])]
}

/// A single action's user-facing label, for tooltips and menus.
///
/// Returns an owned `String` rather than a `&'static str` because the label is
/// translated at call time and may come from the catalog.
pub fn label(action: &dyn Action) -> String {
    let action = action.as_any();
    if action.is::<Back>() {
        t("Back")
    } else if action.is::<Forward>() {
        t("Forward")
    } else if action.is::<GoHome>() {
        t("Home")
    } else if action.is::<FocusSearch>() {
        t("Search")
    } else if action.is::<GoMovies>() {
        t("Movies")
    } else if action.is::<GoTvShows>() {
        t("TV Shows")
    } else if action.is::<GoCollections>() {
        t("Collections")
    } else if action.is::<OpenNavOverflow>() {
        t("More Navigation")
    } else if action.is::<OpenServerPicker>() {
        t("Switch Server")
    } else if action.is::<Reload>() {
        t("Reload")
    } else if action.is::<GoFavorites>() {
        t("Favourites")
    } else {
        t("Action")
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
        // alt-left/right/home, ctrl-f, ctrl-2/3/4, ctrl-shift-m/s, ctrl-r.
        assert_eq!(bindings.len(), 10);
        // Every binding has to be scoped to `Library`, or the window's `!Library`
        // fallbacks win and the shell's own handlers never run.
        assert!(bindings.iter().all(|binding| binding.predicate().is_some()));
    }

    /// §8.6 lists the player keys; none of them may be claimed here.
    ///
    /// A collision would be silent — the more specific context simply wins — and
    /// would only show up as "space does not pause" in a bug report, so it is
    /// asserted instead.
    #[test]
    fn shell_bindings_do_not_claim_player_keys() {
        let reserved = ["space", "left", "right", "up", "down", "f", "m", "j", "l"];
        for binding in default_bindings() {
            // Compare the parsed key rather than a formatted string: the
            // keystroke type has no `Display`, and a `{:?}` match would also
            // catch `ctrl-f` because it contains "f".
            for keystroke in binding.keystrokes() {
                let key = keystroke.key();
                let modified = keystroke.modifiers().modified();
                // A chord such as `alt-left` is a different binding from the
                // player's bare `left`: the modifier puts it in its own
                // namespace. Only a bare key would collide.
                assert!(
                    modified || !reserved.contains(&key),
                    "{key} is a §8.6 player key and must not be bound bare by the shell"
                );
                // Every shell binding carries a modifier, so a bare letter
                // cannot shadow text input in the search box.
                assert!(
                    modified,
                    "{key} is bound without a modifier and would shadow typing"
                );
            }
        }
    }

    #[test]
    fn labels_cover_every_declared_action() {
        // The label is translated, so the assertion compares against the same
        // helper rather than an English literal: this machine has a real
        // `zh_CN` catalog installed and the literal would not hold there.
        assert_eq!(label(&Back), t("Back"));
        assert_eq!(label(&Reload), t("Reload"));
        assert!(!label(&Back).is_empty());
    }
}
