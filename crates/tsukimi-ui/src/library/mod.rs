//! The library browsing UI: shell, home, grids, detail, search and accounts.
//!
//! This is the GPUI port of the GTK tree's `ui/widgets` — the window, the home
//! page, the grids, the item page, search, the server panel and the filter panel.
//! Every file here is a *view*: it holds request state and renders from it, so a
//! repaint is always a pure function of that state.
//!
//! What is deliberately absent, and why:
//!
//! * No `gio::ListStore`. Item collections are `Vec<MediaItem>` inside the view
//!   that fetched them. There is one model of record and it is `tsukimi_core`'s.
//! * No `gio::ActionEntry`. Keyboard commands are GPUI `Action` types in
//!   [`actions`], bound by a keymap rather than installed on a window.
//! * No `gio::Menu` XML. The application menu is built from GPUI `MenuItem`s.
//! * No `AdwNavigationView`. [`router::NavStack`] is a `Vec<Route>` with back and
//!   forward; views are rebuilt from the route.
//! * No `lazy_diff_view`. `uniform_list` renders only the visible rows, which is
//!   the thing `lazy_diff_view` existed to work around.
//! * No custom `picture_loader` paintable. `img()` takes a URI and fetches it
//!   through the app's `HttpClient`, which [`crate::http`] installs.
//!
//! Load order that matters: [`install`] must run before a window opens, because
//! it binds the text-input keys. [`shell::open`] builds the shell.

pub mod actions;
pub mod cache;
pub mod data;
pub mod nav;
pub mod playback;
pub mod router;
pub mod shell;
pub(crate) mod shell_icons;
pub mod text_input;
pub mod views;
pub mod widgets;

pub use shell::{
    ContentView,
    LibraryShell,
    NavLibrary,
    SharedLibraries,
    ShellContext,
    TopNavView,
};

/// Binds the keymaps this module's views listen for.
///
/// Called once by the window layer before opening a window. Separate from
/// [`shell::open`] so a test can bind them without opening anything.
pub fn install(cx: &mut gpui::App) {
    actions::register(cx);
    text_input::bind_keys(cx);
}
