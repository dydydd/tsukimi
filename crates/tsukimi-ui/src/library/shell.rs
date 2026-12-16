//! The library shell: a top navigation bar over a full-width content area.
//!
//! `window.rs` owns a navigation slot and a content slot and deliberately never
//! names the views inside them. So the shell is two views sharing one
//! [`SharedRouter`]:
//!
//! * [`TopNavView`] — the bar from DESIGN.md §3.2: brand, server pill, Home /
//!   Movies / TV Shows / Collections / Search, then the user menu and settings.
//! * [`ContentView`] — a history header and the current route's screen.
//!
//! # Why there is no sidebar
//!
//! The GTK build, and the first GPUI port, put navigation in a permanently
//! visible left rail. DESIGN.md §3.1 says the opposite in as many words: "Do not
//! force a traditional permanently visible left sidebar. Primary navigation
//! should be positioned at the top", and §14 lists an oversized permanent
//! sidebar as an anti-pattern. The rail was replaced, not restyled: navigation
//! is a bar, the content area owns the full window width, and everything the
//! rail held that is not one of the eight items §3.2 names lives in a popover
//! (servers, user, libraries of other kinds).
//!
//! # Responsive behaviour
//!
//! §3.3 requires fewer visible columns and collapsed secondary navigation
//! rather than a scaled-down interface. The breakpoints and the poster-column
//! cap live in [`crate::theme`] beside the design's spacing and radius scales,
//! because the grid needs to read the same numbers. The bar collapses its middle
//! items into an overflow popover below [`BREAKPOINT_COMPACT`] and drops the
//! user's name below [`BREAKPOINT_WIDE`]; nothing shrinks its text.
//!
//! [`BREAKPOINT_COMPACT`]: crate::theme::BREAKPOINT_COMPACT
//! [`BREAKPOINT_WIDE`]: crate::theme::BREAKPOINT_WIDE

use std::{
    cell::RefCell,
    rc::Rc,
    sync::Arc,
};

use gpui::{
    Animation,
    AnimationExt as _,
    AnimationPhase,
    AnyElement,
    App,
    BoxShadow,
    Context,
    Div,
    ElementId,
    Entity,
    FontWeight,
    IntoElement,
    ParentElement as _,
    Render,
    SharedString,
    SpringAnimation,
    SpringConfig,
    Window,
    anchored,
    deferred,
    div,
    ease_out_quint,
    prelude::*,
    px,
};
use tsukimi_core::{
    client::JellyfinClient,
    settings::SettingsHandle,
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
    },
    router::{
        Route,
        Section,
    },
    views,
};
use crate::theme::{
    BREAKPOINT_COMPACT,
    BREAKPOINT_WIDE,
    MOTION_PAGE,
    MOTION_POPOVER,
    RADIUS_DIALOG,
    RADIUS_PILL,
    RADIUS_SMALL_BUTTON,
    SPACE_1,
    SPACE_2,
    SPACE_3,
    SPACE_4,
    SPACE_6,
    Theme,
};

/// Height of the navigation bar.
///
/// 52 px on the §2.3 grid: the tallest content is a 30 px pill inside 11 px of
/// vertical breathing room. Deliberately shorter than the 64 px the GTK header
/// used, because §3.2 asks for a bar that stays "visually secondary to content".
pub const NAV_HEIGHT: f32 = 52.0;

/// Settling spring for the §10.1 120 ms hover wash.
///
/// A spring, not a timed easing, because hover runs in both directions and gets
/// interrupted: `Animation` restarts from zero whenever its element id changes,
/// so every hover-*out* would animate in. The spring carries velocity across
/// target changes. `stiffness / mass = 900` gives ω₀ = 30 rad/s and ζ = 1 is
/// critical damping, which settles in ≈ 4/ω₀ ≈ 133 ms — the design's 120 ms
/// without the overshoot §10.1 forbids.
const SPRING_HOVER: SpringConfig = SpringConfig::new(900.0, 60.0, 1.0);

/// One library the navigation can point at.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NavLibrary {
    pub id: String,
    pub name: String,
    pub collection: Option<String>,
}

/// The server's libraries, shared by the bar and the content area.
///
/// The bar fetches them and draws the nav items; the content area needs the same
/// list for the number shortcuts (`ctrl-2` for Movies), because a shortcut has to
/// resolve a library *id* and only the fetched list knows it. One
/// `RefCell<Vec<_>>` behind an `Rc`, cloned through [`ShellContext`], is the
/// smallest thing that keeps one source of truth instead of two fetches that can
/// disagree.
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
    /// `boxsets`, …), which is what a nav item is keyed on.
    pub fn collection(&self, kind: &str) -> Option<NavLibrary> {
        self.items.try_borrow().ok().and_then(|items| {
            items
                .iter()
                .find(|library| library.collection.as_deref() == Some(kind))
                .cloned()
        })
    }
}

/// Everything both halves need that is not the route: the session, the router,
/// the libraries and the settings handle.
#[derive(Clone)]
pub struct ShellContext {
    pub session: Session,
    pub settings: Option<SettingsHandle>,
    pub router: SharedRouter,
    /// Shared with [`ContentView`] so a shortcut resolves the same ids the bar
    /// drew.
    pub libraries: SharedLibraries,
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
            libraries: SharedLibraries::default(),
        }
    }

    pub fn nav(&self) -> Nav {
        Nav::new(self.router.clone(), self.session.clone())
    }
}

/// Which popover, if any, is open. One at a time by construction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Popover {
    Servers,
    User,
    Overflow,
}

/// One navigation destination.
///
/// `id` and `label` are separate because the element id must not change with the
/// locale: it is a fixed key (`nav-home`, `nav-library-{server id}`), never the
/// translated label.
#[derive(Debug, Clone, PartialEq, Eq)]
struct NavItem {
    id: SharedString,
    label: String,
    section: Section,
    route: Route,
}

impl NavItem {
    fn new(id: impl Into<SharedString>, label: String, route: Route) -> Self {
        let section = route
            .section()
            // Every destination the bar offers is a section; a route without one
            // (a detail page) is never a nav item.
            .unwrap_or(Section::Home);
        Self {
            id: id.into(),
            label,
            section,
            route,
        }
    }

    /// A library-backed item: the fixed three get the section's own key and
    /// label, the rest keep their server id and name.
    fn library(library: &NavLibrary, fixed: Option<(&'static str, String)>) -> Self {
        let (id, label) = match fixed {
            Some((id, label)) => (SharedString::from(id), label),
            None => (
                SharedString::from(format!("nav-library-{}", library.id)),
                library.name.clone(),
            ),
        };
        Self::new(
            id,
            label,
            Route::Library {
                id: library.id.clone(),
                name: library.name.clone(),
                collection: library.collection.clone(),
            },
        )
    }
}

// ---------------------------------------------------------------------------
// Top navigation
// ---------------------------------------------------------------------------

/// The top navigation bar (DESIGN.md §3.2).
pub struct TopNavView {
    theme: Theme,
    context: ShellContext,
    /// The route last rendered, so selection is read from the router and never
    /// kept separately from the content area.
    current: Option<Route>,
    /// Guards the library listing; see [`TopNavView::load_libraries`].
    libraries_loaded: bool,
    /// The element id under the pointer, for the animated hover wash.
    hovered: Option<SharedString>,
    popover: Option<Popover>,
    /// Set by the `OpenServerPicker` action, which cannot reach `self` from a
    /// render-time listener without an action handler on the bar itself.
    focus_handle: gpui::FocusHandle,
}

impl TopNavView {
    pub fn new(context: ShellContext, cx: &mut Context<Self>) -> Self {
        context
            .router
            .notify_entity_on_change(cx.entity().entity_id());

        Self {
            theme: *Theme::current(cx),
            current: context.router.current(),
            context,
            libraries_loaded: false,
            hovered: None,
            popover: None,
            focus_handle: cx.focus_handle(),
        }
    }

    /// Lists the libraries once per session, retrying on failure after a delay.
    ///
    /// The retry is deliberately not immediate. Clearing `libraries_loaded`
    /// inside the failure path made the callback notify, the notification
    /// re-render, the render call this function again, and the app re-issue
    /// `Views` requests back to back: against an unreachable server that was
    /// ~600 requests and 596 warnings in eight seconds. A backoff turns that into
    /// one attempt per interval.
    fn load_libraries(&mut self, cx: &mut Context<Self>) {
        if self.libraries_loaded || !self.context.session.is_signed_in() {
            return;
        }
        let Some(client) = self.context.session.client() else {
            return;
        };
        self.libraries_loaded = true;

        let libraries = self.context.libraries.clone();
        cx.spawn(async move |this, cx| {
            let result = super::data::request(async move { client.views().await }).await;
            let retry = this
                .update(cx, |_bar, cx| match result {
                    Ok(views) => {
                        libraries.set(
                            views
                                .into_iter()
                                .map(|view| NavLibrary {
                                    id: view.id,
                                    name: view.name,
                                    collection: view.collection_type,
                                })
                                .collect(),
                        );
                        cx.notify();
                        false
                    }
                    Err(message) => {
                        tracing::warn!("could not list libraries: {message}");
                        true
                    }
                })
                .unwrap_or(false);

            if retry {
                cx.background_executor().timer(LIBRARY_RETRY_INTERVAL).await;
                this.update(cx, |bar, cx| {
                    bar.libraries_loaded = false;
                    cx.notify();
                })
                .ok();
            }
        })
        .detach();
    }

    fn set_hovered(&mut self, id: Option<SharedString>, cx: &mut Context<Self>) {
        if self.hovered != id {
            self.hovered = id;
            cx.notify();
        }
    }

    /// Opens `popover` unless it is already open.
    ///
    /// Deliberately not a toggle: every popover dismisses itself on a click
    /// outside, and that click is delivered before the trigger's own click, so a
    /// toggle would close on mousedown and reopen on mouseup — the trigger would
    /// look like it cancels itself. Opening is idempotent instead, which makes a
    /// second click harmless.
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

    /// §3.2's items, in the order the document lists them, plus the libraries the
    /// bar did not promote.
    ///
    /// Movies, TV Shows and Collections only exist when the server has a library
    /// of that collection type: a nav item that opens an empty grid would be
    /// worse than no item. Every other library (music, books, home videos) goes
    /// to the overflow popover rather than being dropped — the rail listed them,
    /// so the bar must too.
    fn nav_items(&self) -> (Vec<NavItem>, Vec<NavItem>) {
        let libraries = self.context.libraries.list();
        let mut promoted = Vec::new();
        let mut claimed = Vec::new();

        for (kind, id, label) in [
            ("movies", "nav-movies", t("Movies")),
            ("tvshows", "nav-tv", t("TV Shows")),
            ("boxsets", "nav-collections", t("Collections")),
        ] {
            if let Some(library) = libraries
                .iter()
                .find(|library| library.collection.as_deref() == Some(kind))
            {
                claimed.push(library.id.clone());
                promoted.push(NavItem::library(library, Some((id, label))));
            }
        }

        let mut primary = vec![NavItem::new("nav-home", t("Home"), Route::Home)];
        primary.extend(promoted);
        primary.push(NavItem::new(
            "nav-search",
            t("Search"),
            Route::Search {
                query: String::new(),
            },
        ));

        let overflow = libraries
            .iter()
            .filter(|library| !claimed.contains(&library.id))
            .map(|library| NavItem::library(library, None))
            .collect();

        (primary, overflow)
    }

    fn is_selected(&self, item: &NavItem) -> bool {
        self.current
            .as_ref()
            .and_then(|route| route.section())
            .is_some_and(|section| section == item.section)
    }

    /// Splits the items into the ones the bar keeps and the ones that collapse.
    ///
    /// Home and Search always stay — they are the two destinations needed from
    /// anywhere — and the active section stays too, so the bar never hides the
    /// answer to "where am I".
    fn compact_visible(&self, items: &[NavItem]) -> (Vec<NavItem>, Vec<NavItem>) {
        let active = self.current.as_ref().and_then(|route| route.section());
        let mut visible = Vec::new();
        let mut hidden = Vec::new();
        for item in items {
            let keep = item.section == Section::Home
                || item.section == Section::Search
                || active.as_ref() == Some(&item.section);
            if keep {
                visible.push(item.clone());
            } else {
                hidden.push(item.clone());
            }
        }
        (visible, hidden)
    }

    /// The §10.1 120 ms hover wash for `id`.
    ///
    /// `selected` wins outright: a selected item keeps its own wash and does not
    /// animate, so the selection never pulses as the pointer passes over it.
    fn hoverable<E>(&self, id: SharedString, selected: bool, element: E) -> impl IntoElement
    where
        E: Styled + IntoElement + 'static,
    {
        let theme = self.theme;
        let hovered = self.hovered.as_ref() == Some(&id);
        element.with_spring(
            (ElementId::from("nav-hover"), id),
            SpringAnimation::new(SPRING_HOVER).to(hovered),
            move |element, phase: AnimationPhase| {
                if selected {
                    element.bg(theme.selected_overlay)
                } else {
                    element.bg(phase
                        .interpolate_clamped(theme.hover_overlay.opacity(0.0), theme.hover_overlay))
                }
            },
        )
    }

    fn brand(&self) -> Div {
        let theme = self.theme;
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .flex_shrink_0()
            .child(
                // A mark, not an icon asset: the app ships SVG artwork under
                // `resources/icons` that nothing decodes at runtime (no
                // `AssetSource` is registered), so a square of the accent colour
                // with the app's initial is the honest stand-in. It is also the
                // only place the accent appears in the bar, which is what §14's
                // "do not use bright accent colours everywhere" asks for.
                div()
                    .flex()
                    .items_center()
                    .justify_center()
                    .size(px(24.0))
                    .rounded(px(RADIUS_SMALL_BUTTON))
                    .bg(theme.accent)
                    .text_color(theme.on_accent)
                    .text_xs()
                    .font_weight(FontWeight::BOLD)
                    .child("T"),
            )
            .child(
                div()
                    .text_sm()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.text)
                    .child("Tsukimi"),
            )
    }

    fn server_pill(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = self.theme;
        let signed_in = self.context.session.is_signed_in();
        let name = self.context.session.server_name();
        let label = if name.is_empty() {
            t("No server")
        } else {
            name
        };
        let id = SharedString::from("nav-server-pill");
        let open = self.popover == Some(Popover::Servers);

        let inner = div()
            .id(id.clone())
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .h(px(28.0))
            .px(px(SPACE_3))
            .rounded(px(RADIUS_PILL))
            .bg(if open {
                theme.surface_active
            } else {
                theme.surface
            })
            .text_sm()
            .text_color(if signed_in {
                theme.text
            } else {
                theme.text_muted
            })
            .cursor_pointer()
            .max_w(px(220.0))
            .overflow_hidden()
            .on_hover(cx.listener(|bar, is_hovered: &bool, _, cx| {
                let id = SharedString::from("nav-server-pill");
                bar.set_hovered(is_hovered.then_some(id), cx);
            }))
            .on_click(cx.listener(|bar, _, _, cx| bar.open(Popover::Servers, cx)))
            .child(
                // A status dot, not a second label: §7.1 asks the selector to show
                // connection status, and one 6 px circle says "connected" without
                // spending the width a word would.
                div()
                    .size(px(6.0))
                    .flex_shrink_0()
                    .rounded_full()
                    .bg(if signed_in {
                        theme.success
                    } else {
                        theme.text_disabled
                    }),
            )
            .child(
                div()
                    .min_w(px(0.0))
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .child(label),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .text_xs()
                    .text_color(theme.text_tertiary)
                    .child("▾"),
            );

        let pill: AnyElement = if open {
            inner.into_any_element()
        } else {
            self.hoverable(id, false, inner).into_any_element()
        };

        div()
            .relative()
            .flex_shrink_0()
            .when(open, |wrapper| {
                wrapper.on_mouse_down_out(cx.listener(|bar, _, _, cx| bar.close(cx)))
            })
            .child(pill)
            .when(open, |wrapper| {
                wrapper.child(deferred(
                    anchored()
                        .anchor(gpui::Anchor::TopLeft)
                        .offset(gpui::point(px(0.0), px(NAV_HEIGHT - 22.0)))
                        .snap_to_window_with_margin(px(SPACE_2))
                        .child(self.popover_entrance("server-popover", self.server_popover(cx))),
                ))
            })
            .into_any_element()
    }

    fn nav_item(&self, item: &NavItem, cx: &mut Context<Self>) -> AnyElement {
        let theme = self.theme;
        let selected = self.is_selected(item);
        let id = item.id.clone();
        let inner = div()
            .id(id.clone())
            .flex()
            .flex_row()
            .items_center()
            .h(px(30.0))
            .px(px(SPACE_3))
            .rounded(px(RADIUS_SMALL_BUTTON))
            .text_sm()
            .text_color(if selected {
                theme.text
            } else {
                theme.text_muted
            })
            .cursor_pointer()
            .overflow_hidden()
            .whitespace_nowrap()
            .on_hover({
                let id = id.clone();
                cx.listener(move |bar, is_hovered: &bool, _, cx| {
                    bar.set_hovered(is_hovered.then_some(id.clone()), cx);
                })
            })
            .on_click({
                let route = item.route.clone();
                cx.listener(move |bar, _, _, cx| {
                    // A jump, not a push: the sections are places to switch
                    // between, and `jump` is what keeps Back from walking into
                    // another section's history.
                    bar.context.router.jump(route.clone(), cx);
                })
            })
            .child(item.label.clone());

        self.hoverable(id, selected, inner).into_any_element()
    }

    fn icon_button(
        &self, id: &'static str, glyph: SharedString, label: String, cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = self.theme;
        let inner = div()
            .id(SharedString::from(id))
            .flex()
            .flex_row()
            .items_center()
            .gap_1()
            .h(px(30.0))
            .px(px(SPACE_2))
            .rounded(px(RADIUS_SMALL_BUTTON))
            .text_sm()
            .text_color(theme.text_muted)
            .cursor_pointer()
            .on_hover(cx.listener(move |bar, is_hovered: &bool, _, cx| {
                bar.set_hovered(is_hovered.then_some(SharedString::from(id)), cx);
            }))
            .on_click({
                let router = self.context.router.clone();
                cx.listener(move |_, _, _, cx| {
                    router.jump(Route::AppSettings, cx);
                })
            })
            .child(glyph)
            .when(!label.is_empty(), |button| button.child(label));

        self.hoverable(SharedString::from(id), false, inner)
            .into_any_element()
    }

    /// The avatar: a circle with the signed-in user's initial, opening the user
    /// menu. §9.4 lists "user menus" among popover uses, so this is a popover and
    /// not a screen.
    fn user_menu(&self, wide: bool, cx: &mut Context<Self>) -> AnyElement {
        let theme = self.theme;
        let user = self.context.session.user_name();
        let signed_in = self.context.session.is_signed_in();
        let open = self.popover == Some(Popover::User);
        let id = SharedString::from("nav-user");

        let initial = user
            .chars()
            .next()
            .map(|first| first.to_uppercase().to_string())
            .unwrap_or_else(|| "?".to_string());

        let inner = div()
            .id(id.clone())
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .h(px(30.0))
            .px(px(SPACE_1))
            .rounded(px(RADIUS_PILL))
            .cursor_pointer()
            .on_hover(cx.listener(|bar, is_hovered: &bool, _, cx| {
                let id = SharedString::from("nav-user");
                bar.set_hovered(is_hovered.then_some(id), cx);
            }))
            .on_click(cx.listener(|bar, _, _, cx| bar.open(Popover::User, cx)))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_center()
                    .size(px(26.0))
                    .flex_shrink_0()
                    .rounded_full()
                    .bg(theme.surface_active)
                    .text_xs()
                    .text_color(theme.text)
                    .child(initial),
            )
            .when(wide && !user.is_empty(), |row| {
                row.child(
                    div()
                        .max_w(px(140.0))
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .text_sm()
                        .text_color(theme.text_muted)
                        .child(user.clone()),
                )
            })
            .when(!signed_in, |row| {
                row.child(
                    div()
                        .text_sm()
                        .text_color(theme.text_muted)
                        .child(t("Sign in")),
                )
            });

        let button: AnyElement = if open {
            inner.into_any_element()
        } else {
            self.hoverable(id, false, inner).into_any_element()
        };

        div()
            .relative()
            .flex_shrink_0()
            .when(open, |wrapper| {
                wrapper.on_mouse_down_out(cx.listener(|bar, _, _, cx| bar.close(cx)))
            })
            .child(button)
            .when(open, |wrapper| {
                wrapper.child(deferred(
                    anchored()
                        .anchor(gpui::Anchor::TopRight)
                        .offset(gpui::point(px(0.0), px(NAV_HEIGHT - 22.0)))
                        .snap_to_window_with_margin(px(SPACE_2))
                        .child(self.popover_entrance("user-popover", self.user_popover(cx))),
                ))
            })
            .into_any_element()
    }

    fn overflow_menu(&self, hidden: &[NavItem], cx: &mut Context<Self>) -> Option<AnyElement> {
        if hidden.is_empty() {
            return None;
        }
        let theme = self.theme;
        let open = self.popover == Some(Popover::Overflow);
        let id = SharedString::from("nav-overflow");

        let inner = div()
            .id(id.clone())
            .flex()
            .flex_row()
            .items_center()
            .gap_1()
            .h(px(30.0))
            .px(px(SPACE_2))
            .rounded(px(RADIUS_SMALL_BUTTON))
            .text_sm()
            .text_color(theme.text_muted)
            .cursor_pointer()
            .on_hover(cx.listener(|bar, is_hovered: &bool, _, cx| {
                let id = SharedString::from("nav-overflow");
                bar.set_hovered(is_hovered.then_some(id), cx);
            }))
            .on_click(cx.listener(|bar, _, _, cx| bar.open(Popover::Overflow, cx)))
            .child(t("More"))
            .child(div().text_xs().text_color(theme.text_tertiary).child("▾"));

        let button: AnyElement = if open {
            inner.into_any_element()
        } else {
            self.hoverable(id, false, inner).into_any_element()
        };

        let popover = self.overflow_popover(hidden, cx);

        Some(
            div()
                .relative()
                .flex_shrink_0()
                .when(open, |wrapper| {
                    wrapper.on_mouse_down_out(cx.listener(|bar, _, _, cx| bar.close(cx)))
                })
                .child(button)
                .when(open, |wrapper| {
                    wrapper.child(deferred(
                        anchored()
                            .anchor(gpui::Anchor::TopLeft)
                            .offset(gpui::point(px(0.0), px(NAV_HEIGHT - 22.0)))
                            .snap_to_window_with_margin(px(SPACE_2))
                            .child(self.popover_entrance("overflow-popover", popover)),
                    ))
                })
                .into_any_element(),
        )
    }

    /// Wraps a popover in the §10.1 160 ms entrance.
    ///
    /// Only the entrance is animated. GPUI animates a mounted element, so an exit
    /// would mean keeping a dismissed popover in the tree until its timer
    /// expired — mounted state for a transition §10.1 already asks to keep short.
    fn popover_entrance<E>(&self, id: &'static str, panel: E) -> AnyElement
    where
        E: IntoElement + Styled + 'static,
    {
        panel
            .with_animation(
                id,
                Animation::new(MOTION_POPOVER).with_easing(ease_out_quint()),
                |element, delta| element.opacity(delta.clamp(0.0, 1.0)),
            )
            .into_any_element()
    }

    /// The shared popover body: elevated surface, §2.4 dialog radius, and the
    /// ambient shadow §2.5 asks for.
    fn popover_surface(&self) -> Div {
        let theme = self.theme;
        div()
            .flex()
            .flex_col()
            .gap_0p5()
            .p(px(SPACE_1))
            .rounded(px(RADIUS_DIALOG))
            .bg(theme.surface_elevated)
            .border_1()
            .border_color(theme.border)
            // One offset layer rather than `shadow_lg`'s three: §2.5 wants a soft
            // ambient shadow, and a 20 px blur at -4 px spread reads as depth
            // without the halo that stacked layers produce.
            .shadow(vec![
                BoxShadow::new(px(0.0), px(8.0), theme.shadow)
                    .blur_radius(px(20.0))
                    .spread_radius(px(-4.0)),
            ])
            .text_color(theme.text)
            .text_sm()
    }

    /// A row inside a popover, with its click handler attached before the hover
    /// spring so the whole row stays one hover target.
    fn popover_row(
        &self, id: String, label: String, selected: bool,
        on_click: impl Fn(&mut Self, &gpui::ClickEvent, &mut Window, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = self.theme;
        let key = SharedString::from(id);
        let inner = div()
            .id(key.clone())
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap_2()
            .px(px(SPACE_2))
            .py(px(SPACE_2))
            .rounded(px(RADIUS_SMALL_BUTTON))
            .cursor_pointer()
            .text_color(if selected {
                theme.text
            } else {
                theme.text_muted
            })
            .on_hover({
                let key = key.clone();
                cx.listener(move |bar, is_hovered: &bool, _, cx| {
                    bar.set_hovered(is_hovered.then_some(key.clone()), cx);
                })
            })
            .on_click(cx.listener(move |bar, event, window, cx| {
                on_click(bar, event, window, cx);
            }))
            .child(
                div()
                    .min_w(px(0.0))
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .child(label),
            )
            .when(selected, |row| {
                row.child(div().text_xs().text_color(theme.accent).child("✓"))
            });

        self.hoverable(key, selected, inner).into_any_element()
    }

    fn server_popover(&self, cx: &mut Context<Self>) -> Div {
        let theme = self.theme;
        let accounts = self.context.session.accounts();
        let active_server = self.context.session.server_name();
        let active_user = self.context.session.user_name();

        let mut panel = self.popover_surface().w(px(260.0)).child(
            div()
                .px(px(SPACE_2))
                .py(px(SPACE_1))
                .text_xs()
                .text_color(theme.text_tertiary)
                .child(t("Servers")),
        );

        if accounts.is_empty() {
            panel = panel.child(
                div()
                    .px(px(SPACE_2))
                    .py(px(SPACE_2))
                    .text_color(theme.text_muted)
                    .child(t("No servers yet.")),
            );
        }

        for (index, account) in accounts.iter().enumerate() {
            let selected = account.server_name == active_server && account.username == active_user;
            // Both halves of the identity, because §7.1 wants different user
            // accounts on different servers to stay distinguishable.
            let label = if account.username.is_empty() {
                account.server_name.clone()
            } else {
                format!("{} · {}", account.server_name, account.username)
            };
            let account = account.clone();
            panel = panel.child(self.popover_row(
                format!("popover-server-{index}"),
                label,
                selected,
                move |bar: &mut Self, _, _, cx| {
                    bar.context.session.use_account(&account);
                    bar.close(cx);
                    // The route may name a library on the old server, so it cannot
                    // survive the switch; Home means the same thing everywhere.
                    bar.context.router.jump(Route::Home, cx);
                },
                cx,
            ));
        }

        panel
            .child(div().h(px(1.0)).my(px(SPACE_1)).bg(theme.border))
            .child(self.popover_row(
                "popover-manage-servers".to_string(),
                t("Manage servers"),
                false,
                |bar: &mut Self, _, _, cx| {
                    bar.close(cx);
                    bar.context.router.jump(Route::Servers, cx);
                },
                cx,
            ))
    }

    fn user_popover(&self, cx: &mut Context<Self>) -> Div {
        let theme = self.theme;
        let user = self.context.session.user_name();
        let signed_in = self.context.session.is_signed_in();

        let mut panel = self.popover_surface().w(px(220.0));

        if !user.is_empty() {
            panel = panel.child(
                div()
                    .px(px(SPACE_2))
                    .py(px(SPACE_2))
                    .text_color(theme.text)
                    .child(user),
            );
        }

        panel = panel
            .child(self.popover_row(
                "popover-favourites".to_string(),
                t("Favourites"),
                false,
                |bar: &mut Self, _, _, cx| {
                    bar.close(cx);
                    bar.context.router.jump(Route::Favorites, cx);
                },
                cx,
            ))
            .child(self.popover_row(
                "popover-account".to_string(),
                t("Account"),
                false,
                |bar: &mut Self, _, _, cx| {
                    bar.close(cx);
                    bar.context.router.jump(Route::AccountSettings, cx);
                },
                cx,
            ))
            .child(self.popover_row(
                "popover-app-settings".to_string(),
                t("Settings"),
                false,
                |bar: &mut Self, _, _, cx| {
                    bar.close(cx);
                    bar.context.router.jump(Route::AppSettings, cx);
                },
                cx,
            ));

        if signed_in {
            panel = panel.child(
                div()
                    .id("popover-sign-out")
                    .px(px(SPACE_2))
                    .py(px(SPACE_2))
                    .rounded(px(RADIUS_SMALL_BUTTON))
                    .cursor_pointer()
                    .text_color(theme.danger)
                    .hover(move |style| style.bg(theme.surface_hover))
                    .on_click(cx.listener(|bar, _, _, cx| {
                        bar.context.session.sign_out();
                        bar.close(cx);
                        // Signing out leaves no client, so every screen's data came
                        // from a session that no longer exists; the server list is
                        // the one route that can rebuild honestly.
                        bar.context.router.jump(Route::Servers, cx);
                    }))
                    .child(t("Sign out")),
            );
        }

        panel
    }

    fn overflow_popover(&self, hidden: &[NavItem], cx: &mut Context<Self>) -> Div {
        let theme = self.theme;
        let count = hidden.len();
        let mut panel = self.popover_surface().w(px(240.0)).child(
            div()
                .px(px(SPACE_2))
                .py(px(SPACE_1))
                .text_xs()
                .text_color(theme.text_tertiary)
                .child(t_fmt("{count} hidden", &[("count", &count.to_string())])),
        );

        for item in hidden {
            let route = item.route.clone();
            panel = panel.child(self.popover_row(
                format!("popover-{}", item.id),
                item.label.clone(),
                self.is_selected(item),
                move |bar: &mut Self, _, _, cx| {
                    bar.close(cx);
                    bar.context.router.jump(route.clone(), cx);
                },
                cx,
            ));
        }

        panel
    }
}

impl gpui::Focusable for TopNavView {
    fn focus_handle(&self, _: &App) -> gpui::FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for TopNavView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.load_libraries(cx);
        self.theme = *Theme::current(cx);
        self.current = self.context.router.current();

        let theme = self.theme;
        // The bar is the window's full width, so the viewport is its width. See
        // `theme::BREAKPOINT_COMPACT` for where the two numbers come from.
        let width = f32::from(window.viewport_size().width);
        let compact = width < BREAKPOINT_COMPACT;
        let wide = width >= BREAKPOINT_WIDE;

        let (primary, other_libraries) = self.nav_items();
        let (visible, collapsed) = if compact {
            self.compact_visible(&primary)
        } else {
            (primary.clone(), Vec::new())
        };

        // The overflow carries both the sections that lost their slot and the
        // libraries §3.2 does not name.
        let mut overflow: Vec<NavItem> = collapsed;
        overflow.extend(other_libraries);

        let mut bar = div()
            .id("library-top-nav")
            .key_context("Library")
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(|bar, _: &OpenServerPicker, _, cx| {
                bar.open(Popover::Servers, cx);
            }))
            .on_action(cx.listener(|bar, _: &OpenNavOverflow, _, cx| {
                bar.open(Popover::Overflow, cx);
            }))
            .flex()
            .flex_row()
            .items_center()
            .flex_shrink_0()
            .w_full()
            .h(px(NAV_HEIGHT))
            .px(px(if compact { SPACE_3 } else { SPACE_4 }))
            // §3.2: "no heavy backgrounds, no unnecessary borders". The bar sits
            // directly on the page background with no bottom hairline: the
            // hairline the design allows exists for a bar that changes with
            // scroll, and this one does not.
            .bg(theme.background)
            .text_color(theme.text)
            .child(self.brand())
            .child(div().w(px(SPACE_3)))
            .child(self.server_pill(cx))
            .child(div().w(px(SPACE_2)));

        for item in &visible {
            bar = bar.child(self.nav_item(item, cx));
        }

        if let Some(overflow) = self.overflow_menu(&overflow, cx) {
            bar = bar.child(overflow);
        }

        bar.child(div().flex_1())
            .child(self.icon_button(
                "nav-settings",
                SharedString::from("⚙"),
                if compact {
                    String::new()
                } else {
                    t("Settings")
                },
                cx,
            ))
            .child(div().w(px(SPACE_1)))
            .child(self.user_menu(wide, cx))
    }
}

// ---------------------------------------------------------------------------
// Content
// ---------------------------------------------------------------------------

/// The content region: history header plus the current screen.
pub struct ContentView {
    theme: Theme,
    context: ShellContext,
    focus_handle: gpui::FocusHandle,
    current: Option<Route>,
    /// Owns the mounted screen. The screen is an entity with request state, so
    /// it must outlive a frame: rebuilding it inside `render` resets it to `Idle`
    /// and re-issues every request forever.
    screen: Entity<views::ScreenHost>,
    /// Bumped on every navigation so the §10.1 page transition restarts.
    ///
    /// A counter rather than the route itself because the animation is keyed by
    /// element id, and a route-derived id would change whenever a search term
    /// did — every keystroke would restart the fade.
    page_generation: u64,
    /// The client the mounted screen was built against. An account switch has to
    /// remount it: its loaded items came from the old server.
    client_seen: Option<Option<Arc<JellyfinClient>>>,
}

impl ContentView {
    pub fn new(context: ShellContext, cx: &mut Context<Self>) -> Self {
        context
            .router
            .notify_entity_on_change(cx.entity().entity_id());

        let screen = cx.new(|_| views::ScreenHost::new(context.nav()));

        Self {
            theme: *Theme::current(cx),
            current: context.router.current(),
            focus_handle: cx.focus_handle(),
            context,
            screen,
            page_generation: 0,
            client_seen: None,
        }
    }

    fn apply(&self, command: NavCommand, cx: &mut App) {
        self.context.nav().apply(command, cx);
    }

    /// Remounts the screen when the session's client is replaced.
    ///
    /// Switching servers or signing out keeps the route but invalidates every
    /// item the mounted screen holds. There is no in-place refresh to call, so a
    /// remount is the reload.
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
        self.page_generation = self.page_generation.wrapping_add(1);
        self.screen.update(cx, |screen, cx| {
            screen.reload();
            cx.notify();
        });
        cx.notify();
    }

    /// Jumps to the first library of `kind`, for a nav shortcut.
    ///
    /// A shortcut that fires with no such library does nothing but leave a debug
    /// line. Silently doing something else would be worse than the keystroke
    /// having no effect.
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

    fn header(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        let title = self
            .current
            .as_ref()
            .map(|route| route.title())
            .unwrap_or_default();
        let can_back = self.context.router.can_go_back();
        let can_forward = self.context.router.can_go_forward();

        div()
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .w_full()
            .px(px(SPACE_6))
            .pt(px(SPACE_4))
            .pb(px(SPACE_2))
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
                // §2.2: the page title is one step below the display sizes that
                // belong to artwork, so it heads the page without competing.
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .text_xl()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.text)
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .child(title),
            )
    }
}

impl gpui::Focusable for ContentView {
    fn focus_handle(&self, _: &App) -> gpui::FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for ContentView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.theme = *Theme::current(cx);
        self.sync_client(cx);

        let route = self.context.router.current();
        if route != self.current {
            self.current = route;
            self.page_generation = self.page_generation.wrapping_add(1);
        }

        let theme = self.theme;
        let generation = self.page_generation;
        // The screen is cloned, not rebuilt: it is the one entity that owns
        // request state. `ScreenHost` rebuilds its *inner* screen when the route
        // changes, which is the only place that may happen.
        let screen = self.screen.clone();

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
            .on_action(cx.listener(|content, _: &GoMovies, _, cx| {
                content.jump_to_collection("movies", cx);
                cx.notify();
            }))
            .on_action(cx.listener(|content, _: &GoTvShows, _, cx| {
                content.jump_to_collection("tvshows", cx);
                cx.notify();
            }))
            .on_action(cx.listener(|content, _: &GoCollections, _, cx| {
                content.jump_to_collection("boxsets", cx);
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
            .on_action(cx.listener(|content, _: &Reload, _, cx| {
                content.screen.update(cx, |screen, cx| {
                    screen.reload();
                    cx.notify();
                });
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
                    .min_h(px(0.0))
                    .w_full()
                    .overflow_hidden()
                    .child(screen),
            )
            // §10.1: page transition 250 ms. The region fades rather than slides: a
            // translate on a scrollable region makes the pointer's position and the
            // element's hitboxes disagree for the length of the transition, which is
            // the unpredictable adjacency §9.2 warns about.
            .with_animation(
                SharedString::from(format!("page-{generation}")),
                Animation::new(MOTION_PAGE).with_easing(ease_out_quint()),
                |element, delta| element.opacity(0.15 + 0.85 * delta.clamp(0.0, 1.0)),
            )
    }
}

fn same_client(a: &Option<Arc<JellyfinClient>>, b: &Option<Arc<JellyfinClient>>) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => Arc::ptr_eq(a, b),
        (None, None) => true,
        _ => false,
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
        .size(px(26.0))
        .rounded(px(RADIUS_SMALL_BUTTON))
        .text_lg()
        .when(enabled, |button| {
            button
                .text_color(theme.text_muted)
                .cursor_pointer()
                .hover(move |style| style.bg(theme.hover_overlay))
                .on_click(on_click)
        })
        .when(!enabled, |button| {
            // 0.4, not 0.0: a fully invisible control reads as a missing one, and
            // §10.2 wants states to stay legible.
            button.text_color(theme.text_disabled.opacity(0.4))
        })
        .child(glyph)
}

// ---------------------------------------------------------------------------
// Aggregate
// ---------------------------------------------------------------------------

/// Both halves of the shell, built against one router.
///
/// The window layer takes the two entities and installs them in its slots:
/// [`TopNavView`] as the top navigation bar, [`ContentView`] as the content.
/// This type exists so that pairing cannot be got wrong — building either half
/// twice would produce two routers and two disagreeing selections.
pub struct LibraryShell {
    pub nav: Entity<TopNavView>,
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
        let nav = cx.new(|cx| TopNavView::new(context.clone(), cx));
        let content = cx.new(|cx| ContentView::new(context, cx));

        Self { nav, content }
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

    fn shell(cx: &mut TestAppContext) -> LibraryShell {
        cx.update(crate::library::install);
        cx.update(|cx| Theme::set(cx, Theme::for_mode(Mode::Dark)));
        let settings = SettingsHandle::new(Settings::default(), "/nonexistent/settings.toml");
        cx.update(|cx| LibraryShell::new(Session::new(Some(settings)), None, cx))
    }

    /// The two halves must be distinct entities, and the bar must not be the
    /// content: the whole point of replacing the rail is that navigation and the
    /// browsing area are separate regions.
    #[gpui::test]
    fn nav_and_content_are_distinct_entities(cx: &mut TestAppContext) {
        let shell = shell(cx);
        assert_ne!(shell.nav.entity_id(), shell.content.entity_id());
    }

    /// A tiny root so the nav bar has a window to be drawn in.
    ///
    /// `TopNavView::current` is refreshed when the bar renders, and a router
    /// change schedules that repaint rather than performing it. Without a window
    /// the headless test never draws, so `current` would stay at its
    /// construction-time value and the test would read a stale cache.
    struct NavRoot {
        nav: Entity<TopNavView>,
    }

    impl Render for NavRoot {
        fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            self.nav.clone()
        }
    }

    /// Both halves subscribe to the router, so a route change repaints both and
    /// the bar's selection can never lag the content.
    #[gpui::test]
    fn the_bar_follows_the_router(cx: &mut TestAppContext) {
        let shell = shell(cx);
        let nav = shell.nav.clone();
        let router = cx.update_entity(&shell.nav, |nav, _| nav.context.router.clone());

        cx.add_window(|_, _| NavRoot { nav });
        cx.run_until_parked();

        cx.update(|cx| router.jump(Route::Favorites, cx));
        cx.run_until_parked();

        let selected = cx.update_entity(&shell.nav, |nav, _| {
            nav.current.as_ref().and_then(|route| route.section())
        });
        assert_eq!(selected, Some(Section::Favorites));
    }

    /// The nav items are what §3.2 lists, in its order, and their element ids are
    /// fixed strings rather than translated labels.
    #[gpui::test]
    fn nav_items_follow_the_design_order(cx: &mut TestAppContext) {
        let shell = shell(cx);
        let (primary, overflow) = cx.update_entity(&shell.nav, |nav, _| nav.nav_items());

        // With no libraries fetched yet, only Home and Search have a fixed slot;
        // the three library slots appear only when the server has them.
        let ids: Vec<String> = primary.iter().map(|item| item.id.to_string()).collect();
        assert_eq!(ids, vec!["nav-home", "nav-search"]);
        assert!(overflow.is_empty());

        // Home leads and Search trails, whatever the library list contains.
        assert_eq!(
            primary.first().map(|item| item.section.clone()),
            Some(Section::Home)
        );
        assert_eq!(
            primary.last().map(|item| item.section.clone()),
            Some(Section::Search)
        );
    }

    /// Element ids must survive translation. A locale change must not move a
    /// nav item's identity, or GPUI would treat it as a different element and
    /// lose its hover and focus state.
    #[gpui::test]
    fn nav_element_ids_are_not_translated(cx: &mut TestAppContext) {
        let shell = shell(cx);
        let (primary, _) = cx.update_entity(&shell.nav, |nav, _| nav.nav_items());
        for item in &primary {
            assert!(
                item.id.chars().all(|c| c.is_ascii()),
                "nav id {:?} must be a fixed ASCII key, not a label",
                item.id
            );
        }
    }

    /// A library the server has gets promoted into its fixed slot with the
    /// translated label, and everything else is reachable from the overflow.
    #[gpui::test]
    fn libraries_are_promoted_or_overflowed_but_never_dropped(cx: &mut TestAppContext) {
        let shell = shell(cx);
        cx.update_entity(&shell.nav, |nav, _| {
            nav.context.libraries.set(vec![
                NavLibrary {
                    id: "lib-movies".into(),
                    name: "Films".into(),
                    collection: Some("movies".into()),
                },
                NavLibrary {
                    id: "lib-music".into(),
                    name: "Music".into(),
                    collection: Some("music".into()),
                },
            ]);
        });

        let (primary, overflow) = cx.update_entity(&shell.nav, |nav, _| nav.nav_items());
        let ids: Vec<String> = primary.iter().map(|item| item.id.to_string()).collect();
        assert_eq!(
            ids,
            vec!["nav-home", "nav-movies", "nav-search"],
            "Movies takes its fixed slot between Home and Search"
        );
        // The music library is not one of §3.2's items, but it must still be
        // reachable: the rail listed it, so hiding it entirely would be a
        // regression dressed as a redesign.
        assert_eq!(overflow.len(), 1);
        assert_eq!(overflow[0].id.to_string(), "nav-library-lib-music");
    }

    /// Compact mode keeps the destination the user is on.
    ///
    /// This is the narrow-window equivalent of a breadcrumb: collapsing the bar
    /// must never hide where you are.
    #[gpui::test]
    fn compact_mode_keeps_home_search_and_the_active_section(cx: &mut TestAppContext) {
        let shell = shell(cx);
        cx.update_entity(&shell.nav, |nav, _| {
            nav.context.libraries.set(vec![
                NavLibrary {
                    id: "lib-movies".into(),
                    name: "Films".into(),
                    collection: Some("movies".into()),
                },
                NavLibrary {
                    id: "lib-tv".into(),
                    name: "Shows".into(),
                    collection: Some("tvshows".into()),
                },
            ]);
            nav.current = Some(Route::Library {
                id: "lib-tv".into(),
                name: "Shows".into(),
                collection: Some("tvshows".into()),
            });
        });

        let (visible, hidden) = cx.update_entity(&shell.nav, |nav, _| {
            let (primary, _) = nav.nav_items();
            nav.compact_visible(&primary)
        });

        let visible: Vec<String> = visible.iter().map(|item| item.id.to_string()).collect();
        assert!(visible.contains(&"nav-home".to_string()));
        assert!(visible.contains(&"nav-search".to_string()));
        assert!(
            visible.contains(&"nav-tv".to_string()),
            "the active section must stay visible: {visible:?}"
        );
        assert!(
            hidden.iter().any(|item| item.id == "nav-movies"),
            "the inactive section collapses"
        );
    }

    /// The shortcut resolves through the same list the bar drew, so `ctrl-2`
    /// cannot open a library the bar never showed.
    #[gpui::test]
    fn a_collection_shortcut_finds_the_bar_s_library(cx: &mut TestAppContext) {
        let shell = shell(cx);
        cx.update_entity(&shell.nav, |nav, _| {
            nav.context.libraries.set(vec![NavLibrary {
                id: "lib-movies".into(),
                name: "Films".into(),
                collection: Some("movies".into()),
            }]);
        });

        let found = cx.update_entity(&shell.content, |content, _| {
            content.context.libraries.collection("movies")
        });
        assert_eq!(
            found.map(|library| library.id),
            Some("lib-movies".to_string())
        );

        let missing = cx.update_entity(&shell.content, |content, _| {
            content.context.libraries.collection("boxsets")
        });
        assert!(missing.is_none(), "an absent library resolves to nothing");
    }

    /// Popovers are exclusive: opening one closes the other by construction.
    #[gpui::test]
    fn only_one_popover_is_open_at_a_time(cx: &mut TestAppContext) {
        let shell = shell(cx);
        cx.update_entity(&shell.nav, |nav, cx| {
            nav.open(Popover::Servers, cx);
            assert_eq!(nav.popover, Some(Popover::Servers));
            nav.open(Popover::User, cx);
            assert_eq!(nav.popover, Some(Popover::User));
            nav.close(cx);
            assert_eq!(nav.popover, None);
        });
    }
}
