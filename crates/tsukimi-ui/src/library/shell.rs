//! The library shell, as the two regions the window can hold.
//!
//! `window.rs` owns a sidebar slot and a content slot and deliberately never
//! names the views inside them. So the shell is two views sharing one
//! [`SharedRouter`]:
//!
//! * [`SidebarView`] — the fixed navigation rail: home, favourites, search, the
//!   server's libraries, servers and settings.
//! * [`ContentView`] — a header with history and title, and the current route's
//!   screen.
//!
//! The GTK build had one `Window` widget owning all of this plus the player, the
//! toast overlay and the window state. Splitting it is what lets the player bar
//! and the library be developed independently; the router bridge is the price.
//!
//! `LibraryShell` is kept as the aggregate the window layer installs: it builds
//! both views against one router, then hands them to the two slots.

use gpui::{
    App,
    Context,
    Entity,
    FocusHandle,
    Focusable,
    IntoElement,
    Render,
    SharedString,
    Window,
    div,
    prelude::*,
    px,
};
use tsukimi_core::settings::SettingsHandle;
use tsukimi_platform::i18n::t;

use super::{
    actions::{
        Back,
        FocusSearch,
        Forward,
        GoFavorites,
        GoHome,
        Reload,
        SidebarToggle,
    },
    data::Session,
    nav::{
        Nav,
        NavCommand,
        SharedRouter,
    },
    router::{
        Route,
        Section,
    },
    views,
    widgets,
};
use crate::theme::Theme;

/// Width the expanded sidebar occupies.
pub const SIDEBAR_WIDTH: f32 = 220.0;
/// Width the icon-only sidebar occupies.
pub const SIDEBAR_COLLAPSED_WIDTH: f32 = 56.0;

/// One library the sidebar lists.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SidebarLibrary {
    pub id: String,
    pub name: String,
    pub collection: Option<String>,
}

/// Everything both halves need that is not the route: the session, the router,
/// and the settings handle.
#[derive(Clone)]
pub struct ShellContext {
    pub session: Session,
    pub settings: Option<SettingsHandle>,
    pub router: SharedRouter,
}

impl ShellContext {
    /// Builds the shared context, choosing the landing route from whether an
    /// account was restored.
    pub fn new(session: Session, settings: Option<SettingsHandle>) -> Self {
        let initial = if session.is_signed_in() {
            Route::Home
        } else {
            Route::Servers
        };
        Self {
            session,
            settings,
            router: SharedRouter::new(initial),
        }
    }

    pub fn nav(&self) -> Nav {
        Nav::new(self.router.clone(), self.session.clone())
    }
}

// ---------------------------------------------------------------------------
// Sidebar
// ---------------------------------------------------------------------------

/// The navigation rail.
pub struct SidebarView {
    theme: Theme,
    context: ShellContext,
    focus_handle: FocusHandle,
    libraries: Vec<SidebarLibrary>,
    libraries_loaded: bool,
    expanded: bool,
    /// The route last rendered, so a click can be compared against it.
    current: Option<Route>,
}

impl SidebarView {
    pub fn new(context: ShellContext, cx: &mut Context<Self>) -> Self {
        // Both halves repaint from the same notification, so the sidebar's
        // selection never lags the content area. Registering by entity id avoids
        // capturing a `Context`, which cannot outlive this constructor.
        context
            .router
            .notify_entity_on_change(cx.entity().entity_id());

        Self {
            theme: *Theme::current(cx),
            current: context.router.current(),
            focus_handle: cx.focus_handle(),
            context,
            libraries: Vec::new(),
            libraries_loaded: false,
            expanded: true,
        }
    }

    /// Lists the libraries once per session.
    fn load_libraries(&mut self, cx: &mut Context<Self>) {
        if self.libraries_loaded || !self.context.session.is_signed_in() {
            return;
        }
        let Some(client) = self.context.session.client() else {
            return;
        };
        self.libraries_loaded = true;

        cx.spawn(async move |this, cx| {
            let result = super::data::request(async move { client.views().await }).await;
            this.update(cx, |sidebar, cx| {
                match result {
                    Ok(views) => {
                        sidebar.libraries = views
                            .into_iter()
                            .map(|view| SidebarLibrary {
                                id: view.id,
                                name: view.name,
                                collection: view.collection_type,
                            })
                            .collect();
                    }
                    Err(message) => {
                        tracing::warn!("could not list libraries: {message}");
                        // Allow a retry; a transient error must not leave the
                        // sidebar permanently empty.
                        sidebar.libraries_loaded = false;
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn button(&self, entry: SidebarEntry, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        let selected = self
            .current
            .as_ref()
            .and_then(|route| route.section())
            .is_some_and(|section| section == entry.section);
        let expanded = self.expanded;
        let router = self.context.router.clone();
        let route = entry.route;

        div()
            .id(SharedString::from(entry.id))
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .px_2()
            .py_1p5()
            .rounded_md()
            .cursor_pointer()
            .when(selected, |this| this.bg(theme.selected_overlay))
            .when(!selected, |this| {
                this.hover(move |style| style.bg(theme.hover_overlay))
            })
            .on_click(cx.listener(move |_, _, _, cx| {
                router.jump(route.clone(), cx);
            }))
            .child(
                div()
                    .flex_none()
                    .w(px(16.0))
                    .text_center()
                    .text_color(if selected {
                        theme.accent
                    } else {
                        theme.text_muted
                    })
                    .child(entry.section.glyph()),
            )
            .when(expanded, |this| {
                this.child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_sm()
                        .text_color(if selected {
                            theme.text
                        } else {
                            theme.text_muted
                        })
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .child(entry.label),
                )
            })
    }
}

impl Focusable for SidebarView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for SidebarView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.load_libraries(cx);
        self.theme = *Theme::current(cx);
        self.current = self.context.router.current();

        let theme = self.theme;
        let expanded = self.expanded;

        let mut sidebar = div()
            .id("library-sidebar")
            .flex()
            .flex_col()
            .gap_0p5()
            .w_full()
            .h_full()
            .p_2()
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .px_2()
                    .py_2()
                    .child(
                        div()
                            .text_base()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(theme.text)
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .child(if expanded {
                                SharedString::from("Tsukimi")
                            } else {
                                SharedString::from("つ")
                            }),
                    )
                    .child(
                        div()
                            .id("sidebar-toggle")
                            .cursor_pointer()
                            .text_color(theme.text_muted)
                            .on_click(cx.listener(|sidebar, _, _, cx| {
                                sidebar.expanded = !sidebar.expanded;
                                cx.notify();
                            }))
                            .child(if expanded { "«" } else { "»" }),
                    ),
            )
            .child(widgets::divider(theme));

        for entry in SidebarEntry::fixed() {
            sidebar = sidebar.child(self.button(entry, cx));
        }

        if !self.libraries.is_empty() {
            sidebar = sidebar.child(widgets::divider(theme));
            if expanded {
                sidebar = sidebar.child(
                    div()
                        .px_2()
                        .pt_2()
                        .pb_1()
                        .text_xs()
                        .text_color(theme.text_muted)
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .child(if self.context.session.server_name().is_empty() {
                            t("Libraries")
                        } else {
                            self.context.session.server_name()
                        }),
                );
            }
            for library in &self.libraries {
                sidebar = sidebar.child(self.button(
                    SidebarEntry {
                        // The id is keyed on the server's library id, so it stays
                        // stable when the label is translated.
                        id: format!("sidebar-library-{}", library.id),
                        label: library.name.clone(),
                        section: Section::Library(library.id.clone()),
                        route: Route::Library {
                            id: library.id.clone(),
                            name: library.name.clone(),
                            collection: library.collection.clone(),
                        },
                    },
                    cx,
                ));
            }
        }

        sidebar
            .child(div().flex_1())
            .child(widgets::divider(theme))
            .child(self.button(
                SidebarEntry {
                    id: "sidebar-servers".into(),
                    label: t("Servers"),
                    section: Section::Servers,
                    route: Route::Servers,
                },
                cx,
            ))
            .child(self.button(
                SidebarEntry {
                    id: "sidebar-settings".into(),
                    label: t("Settings"),
                    section: Section::Settings,
                    route: Route::AppSettings,
                },
                cx,
            ))
    }
}

/// One sidebar entry: a stable element id, the label to show, the section it
/// highlights, and the route it opens.
///
/// The id is separate from the label because the label is translated: keying an
/// element id on a translated string would change it with the locale.
struct SidebarEntry {
    id: String,
    label: String,
    section: Section,
    route: Route,
}

impl SidebarEntry {
    fn fixed() -> [Self; 3] {
        [
            Self {
                id: "sidebar-home".into(),
                label: t("Home"),
                section: Section::Home,
                route: Route::Home,
            },
            Self {
                id: "sidebar-favourites".into(),
                label: t("Favourites"),
                section: Section::Favorites,
                route: Route::Favorites,
            },
            Self {
                id: "sidebar-search".into(),
                label: t("Search"),
                section: Section::Search,
                route: Route::Search {
                    query: String::new(),
                },
            },
        ]
    }
}

impl Section {
    /// A one-glyph stand-in for an icon set.
    ///
    /// The GTK build used symbolic icon names that resolved through the desktop's
    /// icon theme. There is no icon source in this app yet, and a glyph renders
    /// without adding an icon-font dependency.
    fn glyph(&self) -> &'static str {
        match self {
            Section::Home => "⌂",
            Section::Favorites => "★",
            Section::Search => "⌕",
            Section::Library(_) => "▤",
            Section::Servers => "▣",
            Section::Settings => "⚙",
        }
    }
}

// ---------------------------------------------------------------------------
// Content
// ---------------------------------------------------------------------------

/// The content region: history header plus the current screen.
pub struct ContentView {
    theme: Theme,
    context: ShellContext,
    focus_handle: FocusHandle,
    current: Option<Route>,
}

impl ContentView {
    pub fn new(context: ShellContext, cx: &mut Context<Self>) -> Self {
        context
            .router
            .notify_entity_on_change(cx.entity().entity_id());

        Self {
            theme: *Theme::current(cx),
            current: context.router.current(),
            focus_handle: cx.focus_handle(),
            context,
        }
    }

    fn apply(&self, command: NavCommand, cx: &mut App) {
        self.context.nav().apply(command, cx);
    }

    fn header(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        let title = self
            .current
            .as_ref()
            .map(|route| route.title())
            .unwrap_or_default();
        let can_back = self.context.router.can_go_back();
        let can_forward = self.context.router.can_go_forward();
        let user = self.context.session.user_name();

        div()
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .w_full()
            .px_4()
            .py_2()
            .border_b_1()
            .border_color(theme.border)
            .child(history_button(
                "nav-back",
                "‹",
                can_back,
                theme,
                cx.listener(|content, _, _, cx| {
                    content.apply(NavCommand::Back, cx);
                    cx.notify();
                }),
            ))
            .child(history_button(
                "nav-forward",
                "›",
                can_forward,
                theme,
                cx.listener(|content, _, _, cx| {
                    content.apply(NavCommand::Forward, cx);
                    cx.notify();
                }),
            ))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_lg()
                    .text_color(theme.text)
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .child(title),
            )
            .when(!user.is_empty(), |this| {
                this.child(
                    div()
                        .text_sm()
                        .text_color(theme.text_muted)
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .child(user),
                )
            })
    }
}

impl Focusable for ContentView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for ContentView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.theme = *Theme::current(cx);
        self.current = self.context.router.current();
        let theme = self.theme;
        let route = self.current.clone().unwrap_or(Route::Servers);

        div()
            .id("library-content")
            .key_context("Library")
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(|content, _: &Back, _, cx| {
                content.apply(NavCommand::Back, cx);
                cx.notify();
            }))
            .on_action(cx.listener(|content, _: &Forward, _, cx| {
                content.apply(NavCommand::Forward, cx);
                cx.notify();
            }))
            .on_action(cx.listener(|content, _: &GoHome, _, cx| {
                content.apply(NavCommand::Jump(Route::Home), cx);
                cx.notify();
            }))
            .on_action(cx.listener(|content, _: &GoFavorites, _, cx| {
                content.apply(NavCommand::Jump(Route::Favorites), cx);
                cx.notify();
            }))
            .on_action(cx.listener(|content, _: &FocusSearch, _, cx| {
                content.apply(
                    NavCommand::Jump(Route::Search {
                        query: String::new(),
                    }),
                    cx,
                );
                cx.notify();
            }))
            .on_action(cx.listener(|content, _: &SidebarToggle, _, cx| {
                content.apply(NavCommand::Jump(Route::Home), cx);
                cx.notify();
            }))
            .on_action(cx.listener(|content, _: &Reload, _, cx| {
                // Re-jumping the current route remounts the screen, which re-runs
                // its load. There is no widget tree to refresh in place.
                if let Some(route) = content.context.router.current() {
                    content.context.router.jump(route, cx);
                }
                cx.notify();
            }))
            .flex()
            .flex_col()
            .size_full()
            .bg(theme.background)
            .text_color(theme.text)
            .text_sm()
            .child(self.header(cx))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .overflow_hidden()
                    .child(views::route_view(route, &self.context.nav(), cx)),
            )
    }
}

fn history_button(
    id: &'static str, glyph: &'static str, enabled: bool, theme: Theme,
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    div()
        .id(id)
        .flex()
        .items_center()
        .justify_center()
        .w(px(26.0))
        .h(px(26.0))
        .rounded_md()
        .text_lg()
        .when(enabled, |this| {
            this.text_color(theme.text)
                .cursor_pointer()
                .hover(move |style| style.bg(theme.hover_overlay))
                .on_click(on_click)
        })
        .when(!enabled, |this| {
            this.text_color(theme.text_muted.opacity(0.4))
        })
        .child(glyph)
}

// ---------------------------------------------------------------------------
// Aggregate
// ---------------------------------------------------------------------------

/// Both halves of the shell, built against one router.
///
/// The window layer takes the two entities and installs them in its slots:
/// [`SidebarView`] as the sidebar, [`ContentView`] as the content. This type
/// exists so that pairing cannot be got wrong — building either half twice would
/// produce two routers and two disagreeing selections.
pub struct LibraryShell {
    pub sidebar: Entity<SidebarView>,
    pub content: Entity<ContentView>,
}

impl LibraryShell {
    /// Builds the shell. Installs the shell's key bindings and menu as a side
    /// effect, which is what makes `alt-left`/`ctrl-f` work anywhere in the
    /// content area.
    pub fn new(session: Session, settings: Option<SettingsHandle>, cx: &mut App) -> Self {
        super::actions::register(cx);
        super::text_input::bind_keys(cx);
        super::playback::install_media_player_if_absent();

        let context = ShellContext::new(session, settings);
        let sidebar = cx.new(|cx| SidebarView::new(context.clone(), cx));
        let content = cx.new(|cx| ContentView::new(context, cx));

        Self { sidebar, content }
    }
}
