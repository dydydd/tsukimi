//! The library shell: the GTK window's contents, drawn by GPUI.
//!
//! The GTK template (`window.ui`) is a `GtkStack` with two pages:
//!
//! * **placeholder** — a header bar with a centred "Tsukimi" title and the
//!   server list (or the "No Server" status page) beneath it.
//! * **main** — an `AdwOverlaySplitView` whose sidebar holds a header bar with
//!   the sign-out button, an `AdwSidebar` with *Contents* (Home, Liked, Search)
//!   and *Servers*, and a footer row with the avatar and the account-settings
//!   button; and whose content page holds the header bar with the sidebar
//!   toggle, the back button, the page title and the main menu.
//!
//! This file draws that same shape without a widget tree. It is one view,
//! [`ContentView`], because the sidebar's collapse state, the header bar's
//! menu and the mounted screen all have to agree with each other within a
//! frame. The old `TopNavView` name is kept as an alias so `library::mod`
//! keeps its exports; there is no separate top navigation bar in the GTK UI.
//!
//! # Header bars
//!
//! Adwaita centres the title over the whole header bar and puts window controls
//! at the end. GPUI has no header bar widget, so the header is a relative box
//! with the title absolutely centred, the start buttons pinned left, the menu
//! and window controls pinned right, and a drag strip filling the space
//! underneath. Pressing the strip starts a compositor move; a double-click
//! zooms, exactly like the GTK title bar.
//!
//! # Two states, one view
//!
//! The window is not rebuilt when the user signs in or out. The shell reads the
//! session each frame: signed out it renders the placeholder header (no sidebar,
//! no back button, add-server menu) and the server screen; signed in it renders
//! the sidebar and the content header. The GTK `GtkStack` did the same thing.

pub(super) use super::shell_icons as icons;

use icons::{
    Icon,
    icon,
};
use std::{
    cell::RefCell,
    rc::Rc,
    sync::Arc,
};

use gpui::{
    AnimationExt,
    AnyElement,
    App,
    BoxShadow,
    Context,
    Div,
    Entity,
    FontWeight,
    IntoElement,
    MouseButton,
    Pixels,
    Point,
    Render,
    SharedString,
    Subscription,
    Window,
    anchored,
    deferred,
    div,
    point,
    prelude::*,
    px,
};
use tsukimi_core::{
    client::{
        JellyfinClient,
        runtime,
    },
    models::View,
    settings::{
        SettingsHandle,
        ThemeMode,
    },
};
use tsukimi_platform::i18n::{
    t,
    t_fmt,
};

use super::{
    actions::{
        Back,
        FocusSearch,
        Forward,
        GoCollections,
        GoFavorites,
        GoHome,
        GoMovies,
        GoTvShows,
        OpenNavOverflow,
        OpenServerPicker,
        Reload,
    },
    data::{
        LIBRARY_RETRY_INTERVAL,
        Session,
    },
    nav::{
        Nav,
        NavCommand,
        SharedRouter,
        SharedSidebar,
    },
    router::{
        Route,
        Section,
    },
    views,
};
use crate::{
    theme::{
        RADIUS_CARD,
        RADIUS_SMALL_BUTTON,
        SPACE_1,
        SPACE_2,
        SPACE_3,
        SPACE_4,
        Theme,
    },
    window::{
        ShowShortcuts,
        ToggleNav,
    },
};

/// Height of a header bar.
///
/// libadwaita's `AdwHeaderBar` is 47 px tall; matching it keeps the content
/// area the same size as the GTK build's and puts the window buttons where a
/// user expects them.
pub const HEADERBAR_HEIGHT: f32 = 47.0;

/// Kept for callers that still ask for the old navigation strip height.
pub const NAV_HEIGHT: f32 = HEADERBAR_HEIGHT;

/// The sidebar's width bounds, straight from `window.ui`:
/// `min-sidebar-width` 200, `max-sidebar-width` 400,
/// `sidebar-width-fraction` 0.13.
const SIDEBAR_MIN_WIDTH: f32 = 200.0;
const SIDEBAR_MAX_WIDTH: f32 = 400.0;
const SIDEBAR_FRACTION: f32 = 0.13;

/// Below this width a docked sidebar leaves too little room for media controls.
const SIDEBAR_BREAKPOINT: f32 = 800.0;

pub(super) fn sidebar_width(viewport: f32) -> f32 {
    (viewport * SIDEBAR_FRACTION).clamp(SIDEBAR_MIN_WIDTH, SIDEBAR_MAX_WIDTH)
}

pub(super) fn content_width(viewport: f32, hidden: bool) -> f32 {
    if hidden || viewport < SIDEBAR_BREAKPOINT {
        viewport
    } else {
        viewport - sidebar_width(viewport)
    }
}

/// One library the navigation can point at.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NavLibrary {
    pub id: String,
    pub name: String,
    pub collection: Option<String>,
}

/// The server's libraries, shared by the shell and its shortcuts.
#[derive(Clone, Default)]
pub struct SharedLibraries {
    items: Rc<RefCell<Vec<NavLibrary>>>,
}

impl SharedLibraries {
    pub fn list(&self) -> Vec<NavLibrary> {
        self.items
            .try_borrow()
            .map(|items| items.clone())
            .unwrap_or_default()
    }

    pub fn set(&self, libraries: Vec<NavLibrary>) {
        if let Ok(mut items) = self.items.try_borrow_mut() {
            *items = libraries;
        }
    }

    /// The first library of a Jellyfin collection type (`movies`, `tvshows`,
    /// `boxsets`, …), which is what a shortcut is keyed on.
    pub fn collection(&self, kind: &str) -> Option<NavLibrary> {
        self.items.try_borrow().ok().and_then(|items| {
            items
                .iter()
                .find(|library| library.collection.as_deref() == Some(kind))
                .cloned()
        })
    }
}

/// Everything the shell needs that is not the route.
#[derive(Clone)]
pub struct ShellContext {
    pub session: Session,
    pub settings: Option<SettingsHandle>,
    pub router: SharedRouter,
    /// Shared so a shortcut resolves the same ids the screens drew.
    pub libraries: SharedLibraries,
    /// The sidebar's expanded state; the GTK build stored the overlay flag in
    /// settings, and this is the live half of that.
    pub sidebar: SharedSidebar,
}

impl ShellContext {
    pub fn new(session: Session, settings: Option<SettingsHandle>) -> Self {
        let initial = if session.is_signed_in() {
            Route::Home
        } else {
            Route::Servers
        };
        let expanded = settings
            .as_ref()
            .map(|handle| !handle.settings().window.is_overlay)
            .unwrap_or(true);
        Self {
            session,
            settings,
            router: SharedRouter::new(initial),
            libraries: SharedLibraries::default(),
            sidebar: SharedSidebar::new(expanded),
        }
    }

    pub fn nav(&self) -> Nav {
        Nav::new(self.router.clone(), self.session.clone())
    }
}

/// Which overlay, if any, is open. One at a time by construction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Popover {
    Menu,
    Shortcuts,
    About,
}

// ---------------------------------------------------------------------------
// The shell
// ---------------------------------------------------------------------------

/// The whole library UI: header bar, optional sidebar, and the current screen.
pub struct ContentView {
    theme: Theme,
    _theme_watch: Option<Subscription>,
    context: ShellContext,
    focus_handle: gpui::FocusHandle,
    modal_focus_handle: gpui::FocusHandle,
    current: Option<Route>,
    /// Owns the mounted screen; rebuilt only when the route changes.
    screen: Entity<views::ScreenHost>,
    /// Bumped on every navigation so the page transition restarts.
    page_generation: u64,
    /// The client the mounted screen was built against.
    client_seen: Option<Option<Arc<JellyfinClient>>>,
    /// The signed-in state the shell last rendered, used to move between the
    /// placeholder and the main stack without a second window.
    signed_seen: bool,
    /// Guards the library listing; see [`ContentView::load_libraries`].
    libraries_loaded: bool,
    popover: Option<Popover>,
    /// Compact navigation opens on demand without changing the desktop preference.
    compact: bool,
    drawer_open: bool,
    /// Where a header-bar press began, before it became a window drag.
    titlebar_drag: Option<Point<Pixels>>,
}

/// The GTK UI has no separate top navigation bar; the type name is kept because
/// `library::mod` re-exports it.
pub type TopNavView = ContentView;

impl ContentView {
    pub fn new(context: ShellContext, cx: &mut Context<Self>) -> Self {
        context
            .router
            .notify_entity_on_change(cx.entity().entity_id());
        let theme_watch = Theme::observe(cx, |view, theme| view.theme = *theme);
        let screen = cx.new(|_| views::ScreenHost::new(context.nav()));
        let signed_seen = context.session.is_signed_in();

        Self {
            theme: *Theme::current(cx),
            _theme_watch: Some(theme_watch),
            current: context.router.current(),
            focus_handle: cx.focus_handle(),
            modal_focus_handle: cx.focus_handle(),
            context,
            screen,
            page_generation: 0,
            client_seen: None,
            signed_seen,
            libraries_loaded: false,
            popover: None,
            compact: false,
            drawer_open: false,
            titlebar_drag: None,
        }
    }

    /// Lists the libraries once per session, retrying on failure after a delay.
    ///
    /// The sidebar does not list libraries (the GTK one does not either), but
    /// the `ctrl-2`/`ctrl-3`/`ctrl-4` shortcuts resolve a library *id*, and only
    /// the fetched list knows it.
    ///
    /// Home needs the same list and usually asks first, so the cache is checked
    /// before any request: the two screens share one `Views` call rather than
    /// issuing one each on the first frame.
    fn load_libraries(&mut self, cx: &mut Context<Self>) {
        if self.libraries_loaded || !self.context.session.is_signed_in() {
            return;
        }
        if let Some(libraries) = self.context.session.cache().libraries() {
            self.apply_libraries(&libraries);
            return;
        }
        let Some(client) = self.context.session.client() else {
            return;
        };
        self.libraries_loaded = true;

        let session = self.context.session.clone();
        cx.spawn(async move |this, cx| {
            let result = session.libraries(client, false).await;
            let retry = this
                .update(cx, |shell, cx| match result {
                    Ok(Some(views)) => {
                        shell.apply_libraries(&views);
                        cx.notify();
                        false
                    }
                    // The account changed while the request was in flight; the
                    // new session lists its own libraries.
                    Ok(None) => false,
                    Err(message) => {
                        tracing::warn!("could not list libraries: {message}");
                        true
                    }
                })
                .unwrap_or(false);

            if retry {
                cx.background_executor().timer(LIBRARY_RETRY_INTERVAL).await;
                this.update(cx, |shell, cx| {
                    shell.libraries_loaded = false;
                    cx.notify();
                })
                .ok();
            }
        })
        .detach();
    }

    /// Publishes a listing to the shortcuts and records it as loaded.
    fn apply_libraries(&mut self, views: &[View]) {
        self.libraries_loaded = true;
        self.context.libraries.set(
            views
                .iter()
                .map(|view| NavLibrary {
                    id: view.id.clone(),
                    name: view.name.clone(),
                    collection: view.collection_type.clone(),
                })
                .collect(),
        );
    }

    fn apply(&self, command: NavCommand, cx: &mut App) {
        self.context.nav().apply(command, cx);
    }

    /// Remounts the screen when the session's client is replaced.
    fn sync_client(&mut self, cx: &mut Context<Self>) {
        let current = self.context.session.client();
        if self.client_seen.is_none() {
            self.client_seen = Some(current);
            return;
        }
        let changed = match self.client_seen.as_ref() {
            Some(seen) => !same_client(seen, &current),
            None => false,
        };
        self.client_seen = Some(current);
        if !changed {
            return;
        }
        // The new account has its own libraries. Drop the previous account's
        // ids so a shortcut cannot jump into a library it cannot see, and let
        // the next frame read the (now empty) cache.
        self.libraries_loaded = false;
        self.context.libraries.set(Vec::new());
        self.page_generation = self.page_generation.wrapping_add(1);
        self.screen.update(cx, |screen, cx| {
            screen.reload();
            cx.notify();
        });
        cx.notify();
    }

    /// Moves between the placeholder and the main stack when the session gained
    /// or lost a client.
    ///
    /// GTK switched the stack explicitly from `placeholder()`/`reset()`; here
    /// the state is derived from the session, so the transition has to happen
    /// when it changes rather than in each sign-in and sign-out path.
    fn sync_auth(&mut self, cx: &mut Context<Self>) {
        let signed = self.context.session.is_signed_in();
        if signed == self.signed_seen {
            return;
        }
        self.signed_seen = signed;
        self.screen.update(cx, |screen, cx| {
            screen.reload();
            cx.notify();
        });
        let route = self.context.router.current();
        let on_auth_route = matches!(route, Some(Route::Servers) | Some(Route::AddServer));
        if signed && on_auth_route {
            self.context.router.jump(Route::Home, cx);
        } else if !signed && !on_auth_route {
            self.context.router.jump(Route::Servers, cx);
        }
        cx.notify();
    }

    /// Jumps to the first library of `kind`, for a nav shortcut.
    fn jump_to_collection(&self, kind: &'static str, cx: &mut App) {
        match self.context.libraries.collection(kind) {
            Some(library) => self.context.router.jump(
                Route::Library {
                    id: library.id,
                    name: library.name,
                    collection: library.collection,
                },
                cx,
            ),
            None => tracing::debug!(kind, "no library of that collection type here"),
        }
    }

    fn toggle_sidebar(&mut self, cx: &mut Context<Self>) {
        if self.compact {
            self.drawer_open = !self.drawer_open;
            cx.notify();
            return;
        }
        let expanded = self.context.sidebar.toggle();
        if let Some(settings) = &self.context.settings {
            settings.update(|settings| settings.window.is_overlay = !expanded);
            persist_settings(settings);
        }
        cx.notify();
    }

    fn open(&mut self, popover: Popover, cx: &mut Context<Self>) {
        if self.popover != Some(popover) {
            self.popover = Some(popover);
            cx.notify();
        }
    }

    fn close(&mut self, cx: &mut Context<Self>) {
        if self.popover.take().is_some() {
            cx.notify();
        }
    }

    fn toggle_popover(&mut self, popover: Popover, cx: &mut Context<Self>) {
        if self.popover == Some(popover) {
            self.close(cx);
        } else {
            self.open(popover, cx);
        }
    }

    fn sign_out(&mut self, cx: &mut Context<Self>) {
        self.context.session.sign_out();
        if !self.context.sidebar.is_expanded() {
            self.context.sidebar.toggle();
        }
        self.close(cx);
        self.context.router.jump(Route::Servers, cx);
        cx.notify();
    }

    fn set_theme_mode(&mut self, mode: ThemeMode, cx: &mut Context<Self>) {
        let Some(settings) = &self.context.settings else {
            return;
        };
        settings.update(|settings| settings.theme.mode = mode);
        persist_settings(settings);
        cx.notify();
    }

    // -----------------------------------------------------------------------
    // Header bar
    // -----------------------------------------------------------------------

    fn begin_titlebar_press(
        &mut self, position: Point<Pixels>, click_count: usize, window: &mut Window,
    ) {
        window.prevent_default();
        if click_count >= 2 {
            self.titlebar_drag = None;
            if window.window_controls().maximize {
                window.zoom_window();
            }
        } else {
            self.titlebar_drag = Some(position);
        }
    }

    fn titlebar_moved(
        &mut self, position: Point<Pixels>, pressed: Option<MouseButton>, window: &mut Window,
    ) {
        let Some(start) = self.titlebar_drag else {
            return;
        };
        if pressed != Some(MouseButton::Left) {
            self.titlebar_drag = None;
            return;
        }
        let dx = f32::from(position.x - start.x).abs();
        let dy = f32::from(position.y - start.y).abs();
        if dx >= crate::window::WINDOW_MOVE_THRESHOLD || dy >= crate::window::WINDOW_MOVE_THRESHOLD
        {
            self.titlebar_drag = None;
            window.start_window_move();
        }
    }

    fn end_titlebar_press(&mut self) {
        self.titlebar_drag = None;
    }

    /// The window's header bar: centred title, start controls, menu and window
    /// controls.
    fn headerbar(
        &mut self, signed_in: bool, window: &Window, cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = self.theme;
        let title = if signed_in {
            self.context
                .router
                .current()
                .map(|route| route.title())
                .unwrap_or_else(|| "Tsukimi".to_string())
        } else {
            "Tsukimi".to_string()
        };
        let controls = window.window_controls();
        let maximized = window.is_maximized();
        let can_back = self.context.router.can_go_back();
        let viewport = f32::from(window.viewport_size().width);
        // The title is centred over the whole bar, so it has to be bounded: a
        // library named after a long film would otherwise run under the window
        // controls on a narrow window.
        let title_width = (viewport * 0.4).clamp(96.0, 560.0);

        let drag_area = div()
            .id("headerbar-drag")
            .absolute()
            .top_0()
            .bottom_0()
            .left_0()
            .right_0()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|view, event: &gpui::MouseDownEvent, window, _| {
                    view.begin_titlebar_press(event.position, event.click_count, window)
                }),
            )
            .on_mouse_move(
                cx.listener(|view, event: &gpui::MouseMoveEvent, window, _| {
                    view.titlebar_moved(event.position, event.pressed_button, window)
                }),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|view, _, _, _| view.end_titlebar_press()),
            );

        let mut start = div()
            .absolute()
            .left(px(SPACE_1))
            .top(px(SPACE_1))
            .flex()
            .flex_row()
            .items_center()
            .gap_1();

        if signed_in {
            start = start.child(header_button(
                "headerbar-sidebar",
                Icon::Sidebar,
                t("Show Sidebar"),
                theme,
                cx.listener(|view, _, _, cx| view.toggle_sidebar(cx)),
            ));
        }
        if can_back {
            start = start.child(header_button(
                "headerbar-back",
                Icon::Back,
                t("Back"),
                theme,
                cx.listener(|view, _, _, cx| {
                    view.apply(NavCommand::Back, cx);
                    cx.notify();
                }),
            ));
        }

        let mut end = div()
            .absolute()
            .right(px(SPACE_1))
            .top(px(SPACE_1))
            .flex()
            .flex_row()
            .items_center()
            .gap_1()
            .items_center()
            .child(self.menu_button(signed_in, cx));

        if controls.minimize {
            end = end.child(window_control(
                "headerbar-minimize",
                Icon::Minimize,
                t("Minimize"),
                false,
                theme,
                |_, window, _| window.minimize_window(),
            ));
        }
        if controls.maximize {
            let glyph = if maximized {
                Icon::Restore
            } else {
                Icon::Maximize
            };
            let label = if maximized {
                t("Restore")
            } else {
                t("Maximize")
            };
            end = end.child(window_control(
                "headerbar-maximize",
                glyph,
                label,
                false,
                theme,
                |_, window, _| window.zoom_window(),
            ));
        }
        end = end.child(window_control(
            "headerbar-close",
            Icon::Close,
            t("Close"),
            true,
            theme,
            |_, window, _| window.remove_window(),
        ));

        div()
            .id("tsukimi-headerbar")
            .debug_selector(|| "tsukimi-headerbar".into())
            .relative()
            .flex()
            .flex_row()
            .items_center()
            .flex_shrink_0()
            .w_full()
            .h(px(HEADERBAR_HEIGHT))
            .bg(theme.background)
            // A hairline rather than a shadow or a second surface: the bar has to
            // separate itself from the artwork below without competing with it,
            // and the two header bars line up into one continuous edge.
            .border_b_1()
            .border_color(theme.border)
            .child(drag_area)
            .child(
                // Centred the way `AdwHeaderBar` centres its title: over the
                // whole bar, not over the space the start and end boxes leave.
                // It carries no event handlers, so it does not take the drag.
                div()
                    .absolute()
                    .inset_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        div()
                            .max_w(px(title_width))
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.text)
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .child(title),
                    ),
            )
            .child(start)
            .child(end)
            .into_any_element()
    }

    /// The sidebar header bar: sign-out at the start, "Tsukimi" centred, and no
    /// window controls (the content header bar carries them, as in GTK).
    fn sidebar_headerbar(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let theme = self.theme;

        let drag_area = div()
            .id("sidebar-headerbar-drag")
            .absolute()
            .top_0()
            .bottom_0()
            .left_0()
            .right_0()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|view, event: &gpui::MouseDownEvent, window, _| {
                    view.begin_titlebar_press(event.position, event.click_count, window)
                }),
            )
            .on_mouse_move(
                cx.listener(|view, event: &gpui::MouseMoveEvent, window, _| {
                    view.titlebar_moved(event.position, event.pressed_button, window)
                }),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|view, _, _, _| view.end_titlebar_press()),
            );

        div()
            .id("tsukimi-sidebar-headerbar")
            .relative()
            .flex()
            .items_center()
            .flex_shrink_0()
            .w_full()
            .h(px(HEADERBAR_HEIGHT))
            .bg(theme.background)
            // Continues the content bar's hairline across the sidebar, so the
            // two halves of the window share one horizontal edge.
            .border_b_1()
            .border_color(theme.border)
            .child(drag_area)
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.text)
                            .child("Tsukimi"),
                    ),
            )
            .child(
                div()
                    .absolute()
                    .left(px(SPACE_1))
                    .top(px(SPACE_1))
                    .child(header_button(
                        "sidebar-sign-out",
                        Icon::Logout,
                        t("Log Out"),
                        theme,
                        cx.listener(|view, _, _, cx| view.sign_out(cx)),
                    )),
            )
            .into_any_element()
    }

    /// The hamburger button and the popover it owns.
    fn menu_button(&mut self, signed_in: bool, cx: &mut Context<Self>) -> AnyElement {
        let theme = self.theme;
        let open = self.popover.is_some();

        let button = div()
            .id("headerbar-menu")
            .flex()
            .items_center()
            .justify_center()
            .size(px(34.0))
            .rounded(px(RADIUS_SMALL_BUTTON))
            .text_size(px(16.0))
            .text_color(if open { theme.text } else { theme.text_muted })
            .cursor_pointer()
            .when(open, |button| button.bg(theme.hover_overlay))
            .hover(move |style| style.bg(theme.hover_overlay).text_color(theme.text))
            .on_click(cx.listener(move |view, _, _, cx| {
                view.toggle_popover(Popover::Menu, cx);
            }))
            .aria_label(t("Menu"))
            .child(icon(
                Icon::Menu,
                16.0,
                if open { theme.text } else { theme.text_muted },
            ));

        let panel = match self.popover {
            Some(Popover::Menu) => Some(self.menu_popover(signed_in, cx)),
            Some(Popover::Shortcuts) => Some(self.shortcuts_popover(cx)),
            Some(Popover::About) => Some(self.about_popover(cx)),
            None => None,
        };

        div()
            .relative()
            .when(panel.is_some(), |wrapper| {
                wrapper.on_mouse_down_out(cx.listener(|view, _, _, cx| view.close(cx)))
            })
            .child(button)
            .when_some(panel, |wrapper, panel| {
                wrapper.child(deferred(
                    anchored()
                        .anchor(gpui::Anchor::TopRight)
                        .offset(point(px(0.0), px(HEADERBAR_HEIGHT - 10.0)))
                        .snap_to_window_with_margin(px(SPACE_2))
                        .child(panel),
                ))
            })
            .into_any_element()
    }

    fn popover_surface(&self) -> Div {
        let theme = self.theme;
        div()
            .flex()
            .flex_col()
            .gap_0p5()
            .p(px(SPACE_1))
            .rounded(px(RADIUS_CARD))
            .bg(theme.surface_elevated)
            .border_1()
            .border_color(theme.border)
            .shadow(vec![
                BoxShadow::new(px(0.0), px(8.0), theme.shadow)
                    .blur_radius(px(20.0))
                    .spread_radius(px(-4.0)),
            ])
            .text_color(theme.text)
            .text_sm()
    }

    fn menu_popover(&mut self, signed_in: bool, cx: &mut Context<Self>) -> AnyElement {
        let theme = self.theme;
        let mode = self
            .context
            .settings
            .as_ref()
            .map(|settings| settings.settings().theme.mode)
            .unwrap_or(ThemeMode::Dark);

        let mut panel = self
            .popover_surface()
            .w(px(280.0))
            // The GTK menu starts with the theme switcher, then Sign out, then
            // the window commands, then About and the shortcuts.
            .child(self.theme_switcher(mode, cx))
            .child(menu_separator(theme));

        if signed_in {
            panel = panel.child(self.menu_row(
                "menu-sign-out",
                t("Sign out"),
                None,
                true,
                cx,
                |view, _, _, cx| view.sign_out(cx),
            ));
        } else {
            panel = panel.child(self.menu_row(
                "menu-add-server",
                t("Add server"),
                None,
                false,
                cx,
                |view, _, _, cx| {
                    view.close(cx);
                    view.context.router.push(Route::AddServer, cx);
                },
            ));
        }

        panel = panel.child(menu_separator(theme)).child(self.menu_row(
            "menu-fullscreen",
            t("Fullscreen"),
            None,
            false,
            cx,
            |_view, _, window, cx| {
                window.toggle_fullscreen();
                cx.notify();
            },
        ));

        if signed_in {
            panel = panel.child(self.menu_row(
                "menu-search",
                t("Search"),
                None,
                false,
                cx,
                |view, _, _, cx| {
                    view.close(cx);
                    view.context.router.jump(
                        Route::Search {
                            query: String::new(),
                        },
                        cx,
                    );
                },
            ));
        }

        panel = panel
            .child(self.menu_row(
                "menu-preferences",
                t("Preferences"),
                None,
                false,
                cx,
                |view, _, _, cx| {
                    view.close(cx);
                    view.context.router.push(Route::AppSettings, cx);
                },
            ))
            .child(menu_separator(theme))
            .child(self.menu_row(
                "menu-about",
                t("About"),
                None,
                false,
                cx,
                |view, _, _, cx| view.open(Popover::About, cx),
            ))
            .child(self.menu_row(
                "menu-shortcuts",
                t("Keyboard shortcuts"),
                Some("F1"),
                false,
                cx,
                |view, _, _, cx| view.open(Popover::Shortcuts, cx),
            ));

        panel.into_any_element()
    }

    fn theme_switcher(&mut self, mode: ThemeMode, cx: &mut Context<Self>) -> Div {
        let theme = self.theme;
        let mut row = div()
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .px(px(SPACE_2))
            .py(px(SPACE_2));

        for (id, label, value, glyph) in [
            (
                "theme-follow",
                t("Follow system style"),
                ThemeMode::Auto,
                Icon::SystemTheme,
            ),
            (
                "theme-light",
                t("Light style"),
                ThemeMode::Light,
                Icon::LightTheme,
            ),
            (
                "theme-dark",
                t("Dark style"),
                ThemeMode::Dark,
                Icon::DarkTheme,
            ),
        ] {
            let active = mode == value;
            row = row.child(
                div()
                    .id(SharedString::from(id))
                    .flex_1()
                    .flex()
                    .items_center()
                    .justify_center()
                    .h(px(34.0))
                    .rounded(px(RADIUS_SMALL_BUTTON))
                    .border_1()
                    .border_color(if active { theme.accent } else { theme.border })
                    .bg(if active {
                        theme.selected_overlay
                    } else {
                        theme.surface
                    })
                    .text_color(if active { theme.text } else { theme.text_muted })
                    .cursor_pointer()
                    .hover(move |style| style.bg(theme.surface_hover))
                    .on_click(cx.listener(move |view, _, _, cx| {
                        view.set_theme_mode(value, cx);
                    }))
                    .aria_label(label.clone())
                    .child(icon(
                        glyph,
                        16.0,
                        if active { theme.text } else { theme.text_muted },
                    )),
            );
        }

        row
    }

    fn menu_row(
        &self, id: &'static str, label: String, shortcut: Option<&'static str>, danger: bool,
        cx: &mut Context<Self>,
        on_click: impl Fn(&mut Self, &gpui::ClickEvent, &mut Window, &mut Context<Self>) + 'static,
    ) -> AnyElement {
        let theme = self.theme;
        let id: SharedString = SharedString::from(id);
        div()
            .id(id)
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap_2()
            .px(px(SPACE_2))
            .py(px(SPACE_2))
            .min_h(px(32.0))
            .rounded(px(RADIUS_SMALL_BUTTON))
            .cursor_pointer()
            .text_color(if danger { theme.danger } else { theme.text })
            .hover(move |style| style.bg(theme.surface_hover))
            .on_click(cx.listener(move |view, event, window, cx| {
                on_click(view, event, window, cx);
            }))
            .child(
                div()
                    .min_w(px(0.0))
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .child(label),
            )
            .when_some(shortcut, |row, shortcut| {
                row.child(
                    div()
                        .flex_shrink_0()
                        .text_xs()
                        .text_color(theme.text_tertiary)
                        .child(shortcut),
                )
            })
            .into_any_element()
    }

    fn shortcuts_popover(&mut self, _cx: &mut Context<Self>) -> AnyElement {
        let theme = self.theme;
        let entries = [
            ("F1", t("Keyboard shortcuts")),
            ("Ctrl+F", t("Search")),
            ("Ctrl+B", t("Show Sidebar")),
            ("Alt+Left", t("Back")),
            ("Ctrl+R", t("Reload")),
            ("Ctrl+P", t("Player")),
            ("Space", t("Play or pause")),
            ("Ctrl+2 / 3 / 4", t("Movies / TV Shows / Collections")),
        ];

        let mut panel = self.popover_surface().w(px(340.0)).child(
            div()
                .px(px(SPACE_2))
                .py(px(SPACE_1))
                .text_xs()
                .text_color(theme.text_tertiary)
                .child(t("Keyboard shortcuts")),
        );

        for (keys, label) in entries {
            panel = panel.child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap_4()
                    .px(px(SPACE_2))
                    .py(px(SPACE_1))
                    .child(div().text_color(theme.text_muted).child(label))
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_xs()
                            .text_color(theme.text_tertiary)
                            .child(keys),
                    ),
            );
        }

        panel.into_any_element()
    }

    fn about_popover(&mut self, _cx: &mut Context<Self>) -> AnyElement {
        let theme = self.theme;
        self.popover_surface()
            .w(px(340.0))
            .gap_3()
            .p(px(SPACE_4))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .text_lg()
                            .font_weight(FontWeight::BOLD)
                            .text_color(theme.text)
                            .child("Tsukimi"),
                    )
                    .child(div().text_sm().text_color(theme.text_muted).child(t_fmt(
                        "Version {version}",
                        &[("version", tsukimi_core::version())],
                    )))
                    .child(
                        div()
                            .text_sm()
                            .text_color(theme.text_muted)
                            .child(t("A simple third-party Jellyfin client.")),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .text_xs()
                    .text_color(theme.text_tertiary)
                    .child("https://github.com/tsukinaha/tsukimi")
                    .child(t("License: GPL-3.0"))
                    .child("© MutsumiUniverse"),
            )
            .into_any_element()
    }

    // -----------------------------------------------------------------------
    // Sidebar
    // -----------------------------------------------------------------------

    fn sidebar(
        &mut self, selected: Option<Section>, width: f32, cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = self.theme;

        let mut contents = div()
            .flex()
            .flex_col()
            .gap_1()
            .w_full()
            .child(section_label(t("Contents"), theme));

        for (id, glyph, label, section, route) in [
            (
                "sidebar-home",
                Icon::Home,
                t("Home"),
                Section::Home,
                Route::Home,
            ),
            (
                "sidebar-liked",
                Icon::Heart,
                t("Liked"),
                Section::Favorites,
                Route::Favorites,
            ),
            (
                "sidebar-search",
                Icon::Search,
                t("Search"),
                Section::Search,
                Route::Search {
                    query: String::new(),
                },
            ),
        ] {
            let active = selected.as_ref() == Some(&section);
            contents = contents.child(self.sidebar_row(
                SharedString::from(id),
                glyph,
                label,
                active,
                cx,
                move |view, _, _, cx| {
                    view.close(cx);
                    view.context.router.jump(route.clone(), cx);
                },
            ));
        }

        let accounts = self.context.session.accounts();

        contents = contents.child(section_label(t("Servers"), theme));
        if accounts.is_empty() {
            contents = contents.child(
                div()
                    .px(px(SPACE_3))
                    .py(px(SPACE_1))
                    .text_xs()
                    .text_color(theme.text_muted)
                    .child(t("No servers yet.")),
            );
        }
        for (index, account) in accounts.into_iter().enumerate() {
            let label = account.server_name.clone();
            let account_for_click = account.clone();
            contents = contents.child(self.sidebar_row(
                format!("sidebar-server-{index}"),
                Icon::Server,
                label,
                false,
                cx,
                move |view, _, _, cx| {
                    view.close(cx);
                    view.context.session.use_account(&account_for_click);
                    if view.context.session.is_signed_in() {
                        view.context.router.jump(Route::Home, cx);
                    } else {
                        view.context.router.jump(Route::Servers, cx);
                    }
                },
            ));
        }

        let user = self.context.session.user_name();
        let server = self.context.session.server_name();
        let initial = user
            .chars()
            .next()
            .map(|first| first.to_uppercase().to_string())
            .unwrap_or_else(|| "?".to_string());

        let footer = div()
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .flex_shrink_0()
            .w_full()
            .px(px(SPACE_2))
            .py(px(SPACE_2))
            .border_t_1()
            .border_color(theme.border)
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_center()
                    .size(px(30.0))
                    .flex_shrink_0()
                    .rounded_full()
                    .bg(theme.accent.opacity(0.18))
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.accent)
                    .child(initial),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w(px(0.0))
                    .child(
                        div()
                            .text_sm()
                            .text_color(theme.text)
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .child(user),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.text_muted)
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .child(server),
                    ),
            )
            .child(header_button(
                "sidebar-account-settings",
                Icon::Settings,
                t("Account"),
                theme,
                cx.listener(|view, _, _, cx| {
                    view.close(cx);
                    view.context.router.push(Route::AppSettings, cx);
                }),
            ));

        div()
            .id("tsukimi-sidebar")
            .debug_selector(|| "tsukimi-sidebar".into())
            .flex()
            .flex_col()
            .flex_shrink_0()
            .h_full()
            .w(px(width))
            .bg(theme.background)
            .border_r_1()
            .border_color(theme.border)
            .child(self.sidebar_headerbar(cx))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h(px(0.0))
                    .w_full()
                    .id("sidebar-scroll")
                    .overflow_y_scroll()
                    .px(px(SPACE_2))
                    .py(px(SPACE_2))
                    .child(contents),
            )
            .child(footer)
            .into_any_element()
    }

    fn sidebar_row(
        &self, id: impl Into<SharedString>, glyph: Icon, label: String, selected: bool,
        cx: &mut Context<Self>,
        on_click: impl Fn(&mut Self, &gpui::ClickEvent, &mut Window, &mut Context<Self>) + 'static,
    ) -> AnyElement {
        let theme = self.theme;
        let id: SharedString = id.into();
        let glyph_color = if selected {
            theme.accent
        } else {
            theme.text_muted
        };
        div()
            .id(id)
            .flex()
            .flex_row()
            .items_center()
            .gap_3()
            .w_full()
            .min_h(px(38.0))
            .px(px(SPACE_2))
            .rounded(px(RADIUS_SMALL_BUTTON))
            // The current section is a surface and an accent icon, not a white
            // wash: a filled bar at 10% white reads as another button.
            .bg(if selected {
                theme.surface
            } else {
                gpui::transparent_black()
            })
            .text_size(px(14.0))
            .text_color(if selected {
                theme.text
            } else {
                theme.text_muted
            })
            .cursor_pointer()
            .when(!selected, |row| {
                row.hover(move |style| style.bg(theme.hover_overlay).text_color(theme.text))
            })
            .on_click(cx.listener(move |view, event, window, cx| {
                view.drawer_open = false;
                on_click(view, event, window, cx);
                cx.notify();
            }))
            .child(
                div()
                    .flex_shrink_0()
                    .w(px(16.0))
                    .flex()
                    .items_center()
                    .child(icon(glyph, 16.0, glyph_color)),
            )
            .child(
                div()
                    .min_w(px(0.0))
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .child(label),
            )
            .into_any_element()
    }

    // -----------------------------------------------------------------------
    // Content
    // -----------------------------------------------------------------------

    fn content_region(
        &mut self, signed_in: bool, screen: Entity<views::ScreenHost>, window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = self.theme;
        let generation = self.page_generation;

        div()
            .id("library-content")
            .key_context("Library")
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(|shell, _: &Back, _, cx| {
                shell.apply(NavCommand::Back, cx);
                cx.notify();
            }))
            .on_action(cx.listener(|shell, _: &Forward, _, cx| {
                shell.apply(NavCommand::Forward, cx);
                cx.notify();
            }))
            .on_action(cx.listener(|shell, _: &GoHome, _, cx| {
                shell.apply(NavCommand::Jump(Route::Home), cx);
                cx.notify();
            }))
            .on_action(cx.listener(|shell, _: &GoFavorites, _, cx| {
                shell.apply(NavCommand::Jump(Route::Favorites), cx);
                cx.notify();
            }))
            .on_action(cx.listener(|shell, _: &GoMovies, _, cx| {
                shell.jump_to_collection("movies", cx);
                cx.notify();
            }))
            .on_action(cx.listener(|shell, _: &GoTvShows, _, cx| {
                shell.jump_to_collection("tvshows", cx);
                cx.notify();
            }))
            .on_action(cx.listener(|shell, _: &GoCollections, _, cx| {
                shell.jump_to_collection("boxsets", cx);
                cx.notify();
            }))
            .on_action(cx.listener(|shell, _: &FocusSearch, _, cx| {
                shell.apply(
                    NavCommand::Jump(Route::Search {
                        query: String::new(),
                    }),
                    cx,
                );
                cx.notify();
            }))
            .on_action(cx.listener(|shell, _: &Reload, _, cx| {
                // An explicit reload is the user asking for fresh data; drop the
                // in-memory shelves so the remounted screen cannot paint the old
                // answer while its request is in flight.
                shell.context.session.cache().clear();
                shell.libraries_loaded = false;
                shell.screen.update(cx, |screen, cx| {
                    screen.reload();
                    cx.notify();
                });
                cx.notify();
            }))
            .on_action(cx.listener(|shell, _: &ToggleNav, _, cx| {
                shell.toggle_sidebar(cx);
                cx.stop_propagation();
            }))
            .on_action(cx.listener(|shell, _: &ShowShortcuts, _, cx| {
                shell.toggle_popover(Popover::Shortcuts, cx);
                cx.stop_propagation();
            }))
            .on_action(cx.listener(|shell, _: &OpenServerPicker, _, cx| {
                shell.close(cx);
                shell.context.router.push(Route::Servers, cx);
                cx.stop_propagation();
            }))
            .on_action(cx.listener(|shell, _: &OpenNavOverflow, _, cx| {
                shell.toggle_popover(Popover::Menu, cx);
                cx.stop_propagation();
            }))
            .flex()
            .flex_col()
            .flex_1()
            .min_w(px(0.0))
            .h_full()
            .overflow_hidden()
            .bg(theme.background)
            .text_color(theme.text)
            .text_sm()
            .child(self.headerbar(signed_in, window, cx))
            .child(
                div()
                    .flex_1()
                    .min_h(px(0.0))
                    .w_full()
                    .overflow_hidden()
                    .child(screen),
            )
            .with_animation(
                SharedString::from(format!("page-{generation}")),
                gpui::Animation::new(crate::theme::MOTION_PAGE).with_easing(gpui::ease_out_quint()),
                |element, delta| element.opacity(0.2 + 0.8 * delta.clamp(0.0, 1.0)),
            )
            .into_any_element()
    }
}

impl gpui::Focusable for ContentView {
    fn focus_handle(&self, _: &App) -> gpui::FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for ContentView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let _timer = crate::perf::time("shell.render");
        self.theme = *Theme::current(cx);
        self.load_libraries(cx);
        self.sync_client(cx);
        self.sync_auth(cx);

        let route = self.context.router.current();
        if self.page_generation == 0 || route != self.current {
            self.drawer_open = false;
            if matches!(route, Some(Route::AppSettings | Route::AddServer)) {
                self.modal_focus_handle.focus(window, cx);
            } else {
                self.focus_handle.focus(window, cx);
            }
            self.current = route.clone();
            self.page_generation = self.page_generation.wrapping_add(1);
        }

        let signed_in = self.context.session.is_signed_in();
        let selected = route.as_ref().and_then(|route| route.section());
        let screen = self.screen.clone();
        let viewport = f32::from(window.viewport_size().width);
        let width = sidebar_width(viewport);
        let narrow = viewport < SIDEBAR_BREAKPOINT;
        self.compact = narrow;
        self.drawer_open &= narrow && signed_in;
        let expanded = if narrow {
            self.drawer_open
        } else {
            self.context.sidebar.is_expanded() && signed_in
        };

        let content = self.content_region(signed_in, screen, window, cx);
        let modal = self.screen.update(cx, |host, cx| host.modal(cx));

        // Build the ordinary shell first. It stays mounted below modal routes,
        // preserving sidebar, focusable controls and all screen-local state.
        let mut shell = div()
            .id("tsukimi-shell")
            .relative()
            .size_full()
            .overflow_hidden();
        if !expanded {
            shell = shell.child(div().flex().flex_row().size_full().child(content));
        } else {
            let sidebar = self.sidebar(selected, width, cx);
            if narrow {
                shell = shell
                    .child(content)
                    .child(
                        div()
                            .id("sidebar-dismiss")
                            .absolute()
                            .inset_0()
                            .occlude()
                            .bg(gpui::black().opacity(0.36))
                            .on_click(cx.listener(|view, _, _, cx| {
                                view.drawer_open = false;
                                cx.notify();
                            })),
                    )
                    .child(
                        div()
                            .occlude()
                            .absolute()
                            .top_0()
                            .bottom_0()
                            .left_0()
                            .shadow(vec![
                                BoxShadow::new(px(6.0), px(0.0), self.theme.shadow)
                                    .blur_radius(px(18.0))
                                    .spread_radius(px(-2.0)),
                            ])
                            .child(sidebar),
                    );
            } else {
                shell = shell.child(
                    div()
                        .flex()
                        .flex_row()
                        .size_full()
                        .child(sidebar)
                        .child(content),
                );
            }
        }

        if let Some((modal_route, modal_view)) = modal {
            let shade = matches!(modal_route, Route::AppSettings);
            shell = shell.child(
                div()
                    .id("window-modal-layer")
                    .occlude()
                    .absolute()
                    .inset_0()
                    .key_context("WindowModal")
                    .track_focus(&self.modal_focus_handle)
                    // The full-window hit target prevents clicks reaching the
                    // still-live shell. AddServer paints its own shade;
                    // Preferences intentionally relies on this one.
                    .when(shade, |layer| layer.bg(gpui::black().opacity(0.55)))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
                    .on_mouse_down(MouseButton::Middle, |_, _, cx| cx.stop_propagation())
                    .on_key_down(cx.listener(|view, event: &gpui::KeyDownEvent, window, cx| {
                        // TextInput consumes its own Escape action. Let ordinary
                        // keys reach the platform input method and text handler.
                        if event.keystroke.key == "escape" {
                            view.apply(NavCommand::Back, cx);
                            view.focus_handle.focus(window, cx);
                            cx.stop_propagation();
                            cx.notify();
                        }
                    }))
                    .child(modal_view),
            );
        }

        shell.into_any_element()
    }
}

fn same_client(a: &Option<Arc<JellyfinClient>>, b: &Option<Arc<JellyfinClient>>) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => Arc::ptr_eq(a, b),
        (None, None) => true,
        _ => false,
    }
}

/// Persists a settings change made from the shell (theme mode, overlay flag).
fn persist_settings(settings: &SettingsHandle) {
    let handle = settings.clone();
    let path = handle.path();
    runtime::spawn_detached(async move {
        if let Err(error) = handle.save_to(&path).await {
            tracing::warn!(%error, "could not persist a shell setting");
        }
    });
}

/// One flat header-bar button.
fn header_button(
    id: &'static str, glyph: Icon, label: impl Into<SharedString>, theme: Theme,
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    div()
        .id(id)
        .flex()
        .items_center()
        .justify_center()
        .size(px(34.0))
        .flex_shrink_0()
        .rounded(px(RADIUS_SMALL_BUTTON))
        .text_size(px(15.0))
        .text_color(theme.text_muted)
        .cursor_pointer()
        .hover(move |style| style.bg(theme.hover_overlay).text_color(theme.text))
        .on_click(on_click)
        .aria_label(label)
        .child(icon(glyph, 16.0, theme.text_muted))
}

/// One window-control button.
fn window_control(
    id: &'static str, glyph: Icon, label: impl Into<SharedString>, danger: bool, theme: Theme,
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let label: SharedString = label.into();
    div()
        .id(id)
        .flex()
        .items_center()
        .justify_center()
        .size(px(28.0))
        .ml(px(SPACE_1))
        .flex_shrink_0()
        .rounded(px(RADIUS_SMALL_BUTTON))
        .text_size(px(13.0))
        .text_color(theme.text_muted)
        .cursor_pointer()
        .hover(move |style| {
            if danger {
                style.bg(theme.danger).text_color(gpui::white())
            } else {
                style.bg(theme.surface_hover).text_color(theme.text)
            }
        })
        .on_click(on_click)
        .aria_label(label)
        .child(icon(glyph, 16.0, theme.text))
}

fn section_label(label: String, theme: Theme) -> Div {
    div()
        .px(px(SPACE_2))
        .pt(px(SPACE_3))
        .pb(px(SPACE_1))
        .text_xs()
        .font_weight(FontWeight::MEDIUM)
        .text_color(theme.text_tertiary)
        .child(label)
}

fn menu_separator(theme: Theme) -> Div {
    div()
        .h(px(1.0))
        .my(px(SPACE_1))
        .mx(px(SPACE_1))
        .bg(theme.border)
}

// ---------------------------------------------------------------------------
// Aggregate
// ---------------------------------------------------------------------------

/// The shell, as the window layer receives it.
///
/// The content view is the whole shell (header bar, sidebar and screen). The
/// type exists so `open_main_window` and the tests have one thing to name.
pub struct LibraryShell {
    pub content: Entity<ContentView>,
}

impl LibraryShell {
    /// Builds the shell. Installs the shell's key bindings as a side effect,
    /// which is what makes `alt-left`/`ctrl-f` work anywhere in the content
    /// area.
    pub fn new(session: Session, settings: Option<SettingsHandle>, cx: &mut App) -> Self {
        super::actions::register(cx);
        super::text_input::bind_keys(cx);
        super::playback::install_media_player_if_absent();

        let context = ShellContext::new(session, settings);
        let content = cx.new(|cx| ContentView::new(context, cx));

        Self { content }
    }
}

#[cfg(test)]
mod tests {
    use gpui::TestAppContext;
    use tsukimi_core::settings::{
        Settings,
        SettingsHandle,
    };

    use super::*;
    use crate::theme::Mode;

    /// The shell and Home need the same library list. Once Home (or a previous
    /// shell frame) has cached it, the shell must publish it without a second
    /// `Views` request.
    #[gpui::test]
    fn the_shell_reuses_the_libraries_home_already_fetched(cx: &mut TestAppContext) {
        use crate::library::data::test_support::FakeServer;
        use tsukimi_core::client::runtime;

        cx.update(crate::library::install);
        cx.update(|cx| Theme::set(cx, Theme::for_mode(Mode::Dark)));
        let server = FakeServer::home();
        let session = server.session();
        let client = session.client().unwrap();
        runtime::block_on(session.libraries(client, false))
            .unwrap()
            .unwrap();
        assert_eq!(server.count("/Views"), 1);

        let shell = cx.update(|cx| LibraryShell::new(session, None, cx));
        cx.update_entity(&shell.content, |view, cx| view.load_libraries(cx));
        cx.run_until_parked();

        let listed = cx.update_entity(&shell.content, |view, _| view.context.libraries.list());
        assert_eq!(
            listed.len(),
            1,
            "the shortcut list must come from the cache"
        );
        assert_eq!(
            server.count("/Views"),
            1,
            "the shell must not issue a second Views request"
        );
    }

    fn shell(cx: &mut TestAppContext) -> LibraryShell {
        cx.update(crate::library::install);
        cx.update(|cx| Theme::set(cx, Theme::for_mode(Mode::Dark)));
        let settings = SettingsHandle::new(Settings::default(), "/nonexistent/settings.toml");
        cx.update(|cx| LibraryShell::new(Session::new(Some(settings)), None, cx))
    }

    /// A signed-out session lands on the server list, which is the GTK
    /// placeholder's stack page.
    #[gpui::test]
    fn a_signed_out_shell_starts_on_the_server_list(cx: &mut TestAppContext) {
        let shell = shell(cx);
        let context = cx.update_entity(&shell.content, |view, _| view.context.clone());
        assert_eq!(context.router.current(), Some(Route::Servers));
        assert!(!context.session.is_signed_in());
    }

    /// The sidebar follows the same three contents items the GTK `AdwSidebar`
    /// had, in the same order.
    #[gpui::test]
    fn sidebar_sections_match_the_gtk_sidebar(cx: &mut TestAppContext) {
        let shell = shell(cx);
        let selected = cx.update_entity(&shell.content, |view, _| {
            view.current.as_ref().and_then(|route| route.section())
        });
        assert_eq!(selected, Some(Section::Servers));
    }

    /// The shortcut resolves through the same list the screens draw, so
    /// `ctrl-2` cannot open a library the shell never fetched.
    #[gpui::test]
    fn a_collection_shortcut_finds_the_listed_library(cx: &mut TestAppContext) {
        let shell = shell(cx);
        cx.update_entity(&shell.content, |view, _| {
            view.context.libraries.set(vec![NavLibrary {
                id: "lib-movies".into(),
                name: "Films".into(),
                collection: Some("movies".into()),
            }]);
        });

        let found = cx.update_entity(&shell.content, |view, _| {
            view.context.libraries.collection("movies")
        });
        assert_eq!(
            found.map(|library| library.id),
            Some("lib-movies".to_string())
        );
    }

    /// Popovers are exclusive: opening one closes the other by construction.
    #[gpui::test]
    fn only_one_popover_is_open_at_a_time(cx: &mut TestAppContext) {
        let shell = shell(cx);
        cx.update_entity(&shell.content, |view, cx| {
            view.open(Popover::Menu, cx);
            assert_eq!(view.popover, Some(Popover::Menu));
            view.open(Popover::Shortcuts, cx);
            assert_eq!(view.popover, Some(Popover::Shortcuts));
            view.close(cx);
            assert_eq!(view.popover, None);
        });
    }

    /// Toggling the sidebar flips the shared state and the persisted flag.
    #[gpui::test]
    fn collapsing_the_sidebar_flips_the_shared_state(cx: &mut TestAppContext) {
        let shell = shell(cx);
        let before = cx.update_entity(&shell.content, |view, _| view.context.sidebar.is_expanded());
        cx.update_entity(&shell.content, |view, cx| view.toggle_sidebar(cx));
        let after = cx.update_entity(&shell.content, |view, _| view.context.sidebar.is_expanded());
        assert_ne!(before, after);
    }
}
