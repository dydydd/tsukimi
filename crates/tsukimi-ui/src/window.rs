//! The application window.
//!
//! The GTK build was an `AdwApplicationWindow` drawn by libadwaita: a header bar
//! at the top, a `GtkStack` that switched between the sign-in placeholder and
//! the library, and an `AdwOverlaySplitView` whose sidebar could be collapsed.
//! This is the same shape, drawn by GPUI.
//!
//! # Division of labour
//!
//! * This file owns the window itself: opening it, restoring and persisting its
//!   geometry, the client-side decorations GPUI has to ask for explicitly, and
//!   the two slots the library and the player fill.
//! * [`crate::library::shell`] owns everything inside: the header bars, the
//!   collapsible sidebar, the screens, and the menus that hang off the header
//!   bars. GPUI has no widget tree that survives a rebuild, so the header bars
//!   live beside the content they belong to rather than in this file.
//!
//! The slots stay [`AnyView`]s so this layer never names the library's types:
//! `ui-library` and `ui-media` fill them through [`RootView::set_content`] and
//! [`RootView::set_player`].
//!
//! # Two states, one window
//!
//! Like the GTK build, the window is not replaced between "signed out" and
//! "signed in". The library shell renders the placeholder when the session has
//! no client and the sidebar + content when it does; the header bar is the same
//! widget in both states, only its title and menu differ. That is why the shell
//! fills a single content slot here.
//!
//! # Window state
//!
//! Size and maximised state round-trip through
//! [`tsukimi_core::settings::Settings`]. Writes are throttled and a final write
//! happens on close, because a resize drag emits a bounds change per frame and
//! one TOML write per frame would be absurd.

use std::time::{
    Duration,
    Instant,
};

use gpui::{
    AnyView,
    App,
    Bounds,
    BoxShadow,
    Context,
    CursorStyle,
    Decorations,
    Entity,
    FocusHandle,
    Focusable,
    IntoElement,
    KeyBinding,
    MouseButton,
    Pixels,
    Point,
    Render,
    ResizeEdge,
    SharedString,
    Subscription,
    Window,
    WindowAppearance,
    WindowBounds,
    WindowControls,
    WindowDecorations,
    WindowOptions,
    actions,
    div,
    prelude::*,
    px,
    size,
};
use tsukimi_core::{
    client::runtime,
    settings::{
        Settings,
        SettingsHandle,
    },
};
use tsukimi_platform::i18n::t;

use crate::{
    media::PlayerChrome,
    theme::{
        Mode,
        RADIUS_DIALOG,
        Theme,
    },
};

/// Height of the minimised player bar (unchanged from the previous shell).
const MINI_PLAYER_HEIGHT: f32 = 64.0;
/// Gap between the minimised player bar and the window edges.
const MINI_PLAYER_INSET: f32 = 12.0;
/// Smallest window the layout still makes sense at.
///
/// The GTK template requested 500 × 350; the sidebar plus one poster column
/// needs a little more, so the minimum is the same 500 × 350 GTK asked for.
const MIN_WINDOW_WIDTH: f32 = 500.0;
const MIN_WINDOW_HEIGHT: f32 = 350.0;
/// Minimum gap between two settings writes during a resize.
const PERSIST_INTERVAL: Duration = Duration::from_millis(500);

/// Thickness of the invisible resize strips along each window edge.
const RESIZE_HANDLE_THICKNESS: f32 = 5.0;
/// Size of the square resize handles in the corners.
const RESIZE_CORNER_SIZE: f32 = 10.0;
/// Movement before a header-bar press becomes a window drag.
///
/// Starting the compositor's move on the press itself would make a second
/// click part of the drag, so a double-click could never reach `zoom_window`.
/// Waiting for a few pixels separates the two gestures.
pub const WINDOW_MOVE_THRESHOLD: f32 = 3.0;

actions!(
    tsukimi,
    [
        /// Go back one history entry in whatever owns the content area.
        NavigateBack,
        /// Show or hide the sidebar (the GTK `win.sidebar` action).
        ToggleNav,
        /// Move the player between the full window and the minimised bar.
        TogglePlayer,
        /// Move focus to the search input of the current screen.
        FocusSearch,
        /// Play or pause the current item.
        PlayPause,
        /// Play the next item in the queue.
        NextTrack,
        /// Play the previous item in the queue.
        PreviousTrack,
        /// Show the keyboard shortcuts overlay (F1, the GTK help overlay).
        ShowShortcuts,
    ]
);

/// The shell's default bindings.
///
/// `Back` and `FocusSearch` are also bound by `library::actions` inside the
/// `Library` key context, where the library has more context than the window
/// does. Binding ours with `!Library` keeps exactly one binding live at a time
/// instead of two actions racing for the same keystroke.
pub fn default_bindings() -> Vec<KeyBinding> {
    vec![
        KeyBinding::new("alt-left", NavigateBack, Some("!Library")),
        KeyBinding::new("ctrl-b", ToggleNav, None),
        KeyBinding::new("ctrl-f", FocusSearch, Some("!Library")),
        KeyBinding::new("ctrl-p", TogglePlayer, None),
        // `space` is safe as a global: GPUI routes character input to a focused
        // text field before it consults the keymap, so typing a space in the
        // search box still inserts a space. The player owns `space` in its own
        // `Player` context; excluding it here keeps the shell action from being
        // a second, out-ranked candidate while a video is up.
        KeyBinding::new("space", PlayPause, Some("!Library && !Player")),
        KeyBinding::new("ctrl-shift-right", NextTrack, None),
        KeyBinding::new("ctrl-shift-left", PreviousTrack, None),
        // F1 is the GTK help-overlay accelerator.
        KeyBinding::new("f1", ShowShortcuts, None),
    ]
}

/// Registers the shell bindings. Idempotent.
///
/// The player's bindings live in their own [`crate::media::player::PLAYER_KEY_CONTEXT`]
/// and are registered after the shell's so that, when a player is focused, its
/// `space`/`f1`/... win over the global fallbacks. Registration is process-wide;
/// the key context is what keeps them inactive while the library is on screen.
pub fn register_bindings(cx: &mut App) {
    cx.bind_keys(default_bindings());
    crate::media::player::register_bindings(cx);
}

/// The window root.
pub struct RootView {
    settings: SettingsHandle,
    theme: Theme,
    /// The window's last reported appearance, used to resolve `Follow system`
    /// when settings change between appearance notifications.
    appearance: WindowAppearance,
    /// Resolved once at construction: enumerating fonts per frame would be
    /// wasted work, and the set cannot change while a window is open.
    ui_font: SharedString,
    focus_handle: FocusHandle,

    /// Whether the (optional) sidebar slot is shown.
    nav_visible: bool,

    nav: Option<AnyView>,
    content: Option<AnyView>,
    /// The full-window player, mounted only while the chrome says it is expanded.
    player: Option<AnyView>,
    /// The minimised bar, mounted only while the player is collapsed.
    mini: Option<AnyView>,

    /// Throttles writes during a resize drag.
    last_persist: Option<Instant>,
    /// Where a header-bar press began, before it became a window drag.
    titlebar_drag: Option<Point<Pixels>>,
    /// True until the platform confirms the maximised state we asked for.
    awaiting_maximize: bool,
    _appearance_watch: Option<Subscription>,
    _theme_watch: Option<Subscription>,
    _bounds_watch: Option<Subscription>,
    _chrome_watch: Option<Subscription>,
}

impl RootView {
    pub fn new(window: &mut Window, settings: SettingsHandle, cx: &mut Context<Self>) -> Self {
        let stored = settings.settings();
        let appearance = window.appearance();
        let theme = resolve_theme(&stored, appearance);
        Theme::set(cx, theme);

        let focus_handle = cx.focus_handle();
        focus_handle.focus(window, cx);

        let ui_font = crate::theme::ui_font_family(cx);
        tracing::info!(family = %ui_font, "ui font resolved");

        let appearance_watch = cx.observe_window_appearance(window, |view, window, cx| {
            view.sync_theme(window, cx);
            cx.notify();
        });

        let mut settings_changes = settings.changes();
        cx.spawn(async move |this, cx| {
            while settings_changes.changed().await.is_ok() {
                if this
                    .update(cx, |view, cx| view.sync_theme_from_settings(cx))
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();

        let theme_watch = cx.observe_global::<Theme>(|view, cx| {
            let theme = *Theme::current(cx);
            if view.theme == theme {
                return;
            }
            view.theme = theme;
            cx.notify();
        });

        let bounds_watch = cx.observe_window_bounds(window, |view, window, cx| {
            view.persist_if_due(window);
            cx.notify();
        });

        let chrome_watch = cx.observe_global::<PlayerChrome>(|_view, cx| {
            cx.notify();
        });

        Self {
            settings,
            theme,
            appearance,
            ui_font,
            focus_handle,
            nav_visible: true,
            nav: None,
            content: None,
            player: None,
            mini: None,
            last_persist: None,
            titlebar_drag: None,
            awaiting_maximize: stored.window.is_maximized,
            _appearance_watch: Some(appearance_watch),
            _theme_watch: Some(theme_watch),
            _bounds_watch: Some(bounds_watch),
            _chrome_watch: Some(chrome_watch),
        }
    }

    /// Installs an optional left column. The library shell draws its sidebar
    /// inside its own content region, so this slot stays empty in the default
    /// wiring; it exists for a layout that really is two peer regions.
    pub fn set_nav(&mut self, view: impl Into<AnyView>, cx: &mut Context<Self>) {
        self.nav = Some(view.into());
        cx.notify();
    }

    /// Installs the content region — the library shell, a player, anything.
    pub fn set_content(&mut self, view: impl Into<AnyView>, cx: &mut Context<Self>) {
        self.content = Some(view.into());
        cx.notify();
    }

    /// Installs both player views for one stream.
    pub fn set_player(
        &mut self, player: impl Into<AnyView>, mini: impl Into<AnyView>, cx: &mut Context<Self>,
    ) {
        self.player = Some(player.into());
        self.mini = Some(mini.into());
        cx.notify();
    }

    /// Removes both player views: nothing is playing any more.
    pub fn clear_player(&mut self, cx: &mut Context<Self>) {
        self.player = None;
        self.mini = None;
        cx.notify();
    }

    pub fn theme(&self) -> Theme {
        self.theme
    }

    pub fn settings(&self) -> &SettingsHandle {
        &self.settings
    }

    pub fn toggle_nav(&mut self, cx: &mut Context<Self>) {
        self.nav_visible = !self.nav_visible;
        self.settings.update(|settings| {
            settings.window.is_overlay = !self.nav_visible;
        });
        cx.notify();
    }

    pub fn toggle_player(&mut self, cx: &mut Context<Self>) {
        if self.player.is_some() {
            PlayerChrome::set_expanded(!PlayerChrome::is_expanded(cx), cx);
        }
    }

    /// Starts a compositor move from the header bar unless the press was a
    /// double-click, which is the restore/zoom gesture.
    pub fn begin_titlebar_press(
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

    /// Moves the window once the pointer has travelled far enough.
    pub fn titlebar_moved(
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
        if dx >= WINDOW_MOVE_THRESHOLD || dy >= WINDOW_MOVE_THRESHOLD {
            self.titlebar_drag = None;
            window.start_window_move();
        }
    }

    pub fn end_titlebar_press(&mut self) {
        self.titlebar_drag = None;
    }

    fn sync_theme(&mut self, window: &Window, cx: &mut Context<Self>) {
        self.appearance = window.appearance();
        let stored = self.settings.settings();
        let theme = resolve_theme(&stored, self.appearance);
        if theme == self.theme {
            return;
        }
        self.theme = theme;
        Theme::set(cx, theme);
    }

    fn sync_theme_from_settings(&mut self, cx: &mut Context<Self>) {
        let stored = self.settings.settings();
        let theme = resolve_theme(&stored, self.appearance);
        if theme == self.theme {
            return;
        }
        self.theme = theme;
        Theme::set(cx, theme);
        cx.notify();
    }

    fn persist_if_due(&mut self, window: &Window) {
        if let Some(last) = self.last_persist
            && last.elapsed() < PERSIST_INTERVAL
        {
            return;
        }
        self.last_persist = Some(Instant::now());
        self.persist_later(window);
    }

    /// Records the window geometry, returning whether a write is wanted.
    ///
    /// A platform that has not confirmed the maximised state yet must not be
    /// recorded as a small windowed size.
    fn store_window_state(&mut self, window: &Window) -> bool {
        let maximized = window.is_maximized();
        let fullscreen = window.is_fullscreen();

        if maximized || fullscreen {
            self.awaiting_maximize = false;
        }
        if self.awaiting_maximize && !maximized && !fullscreen {
            return false;
        }

        let restore = window.window_bounds().get_bounds().size;
        self.settings.update(|settings| {
            if !maximized && !fullscreen {
                settings.window.width = f32::from(restore.width).round() as i32;
                settings.window.height = f32::from(restore.height).round() as i32;
            }
            settings.window.is_maximized = maximized || fullscreen;
            settings.window.is_fullscreen = fullscreen;
        });
        true
    }

    /// A resize update: the file write happens off the UI thread.
    ///
    /// A window drag emits a bounds change per frame. Saving here was a
    /// synchronous `write + fsync + rename` on the render thread, which is
    /// exactly the kind of work that turns a smooth resize into a stutter.
    fn persist_later(&mut self, window: &Window) {
        if !self.store_window_state(window) {
            return;
        }
        let settings = self.settings.clone();
        runtime::spawn_detached(async move {
            if let Err(error) = settings.save().await {
                tracing::warn!(%error, "could not persist window state");
            }
        });
    }

    /// Stores size and maximised state, synchronously.
    ///
    /// Used only when the window is closing: the process may end immediately
    /// after this returns, so a spawned write would race the exit.
    fn persist(&mut self, window: &Window) {
        if !self.store_window_state(window) {
            return;
        }
        let path = self.settings.path();
        let snapshot = self.settings.settings();
        if let Err(error) = snapshot.save(&path) {
            tracing::warn!(path = %path.display(), %error, "could not persist window state");
        }
    }

    /// Invisible strips that turn window edges into resize targets.
    fn render_resize_handles(&self) -> impl IntoElement {
        let corner = px(RESIZE_CORNER_SIZE);
        let thickness = px(RESIZE_HANDLE_THICKNESS);

        div()
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .child(
                resize_handle(ResizeEdge::Top, CursorStyle::ResizeUpDown)
                    .id("resize-top")
                    .top_0()
                    .left(corner)
                    .right(corner)
                    .h(thickness),
            )
            .child(
                resize_handle(ResizeEdge::Bottom, CursorStyle::ResizeUpDown)
                    .id("resize-bottom")
                    .bottom_0()
                    .left(corner)
                    .right(corner)
                    .h(thickness),
            )
            .child(
                resize_handle(ResizeEdge::Left, CursorStyle::ResizeLeftRight)
                    .id("resize-left")
                    .left_0()
                    .top(corner)
                    .bottom(corner)
                    .w(thickness),
            )
            .child(
                resize_handle(ResizeEdge::Right, CursorStyle::ResizeLeftRight)
                    .id("resize-right")
                    .right_0()
                    .top(corner)
                    .bottom(corner)
                    .w(thickness),
            )
            .child(
                resize_handle(ResizeEdge::TopLeft, CursorStyle::ResizeUpLeftDownRight)
                    .id("resize-top-left")
                    .top_0()
                    .left_0()
                    .size(corner),
            )
            .child(
                resize_handle(ResizeEdge::TopRight, CursorStyle::ResizeUpRightDownLeft)
                    .id("resize-top-right")
                    .top_0()
                    .right_0()
                    .size(corner),
            )
            .child(
                resize_handle(ResizeEdge::BottomLeft, CursorStyle::ResizeUpRightDownLeft)
                    .id("resize-bottom-left")
                    .bottom_0()
                    .left_0()
                    .size(corner),
            )
            .child(
                resize_handle(ResizeEdge::BottomRight, CursorStyle::ResizeUpLeftDownRight)
                    .id("resize-bottom-right")
                    .bottom_0()
                    .right_0()
                    .size(corner),
            )
    }

    fn render_content(&self) -> impl IntoElement {
        let theme = self.theme;
        let base = || {
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_h(px(0.0))
                .h_full()
                .overflow_hidden()
                .bg(theme.background)
        };

        if let Some(view) = self.content.clone() {
            return base().child(view);
        }

        // Only reached before the library shell is installed (tests, or a
        // wiring mistake): mirror the GTK placeholder rather than showing an
        // empty window.
        base().child(
            div()
                .flex()
                .flex_col()
                .flex_1()
                .items_center()
                .justify_center()
                .gap_2()
                .child(
                    div()
                        .text_lg()
                        .font_weight(gpui::FontWeight::BOLD)
                        .text_color(theme.text)
                        .child("Tsukimi"),
                )
                .child(
                    div()
                        .text_sm()
                        .text_color(theme.text_muted)
                        .child(t("No Server")),
                ),
        )
    }

    /// The minimised player bar's surface.
    fn render_mini_player(&self, view: AnyView) -> impl IntoElement {
        let theme = self.theme;
        div()
            .flex()
            .items_center()
            .flex_shrink_0()
            .w_full()
            .h(px(MINI_PLAYER_HEIGHT))
            .rounded(px(RADIUS_DIALOG))
            .bg(theme.surface_elevated)
            .border_1()
            .border_color(theme.border)
            .shadow(vec![
                BoxShadow::new(px(0.0), px(6.0), theme.shadow)
                    .blur_radius(px(18.0))
                    .spread_radius(px(-4.0)),
            ])
            .child(view)
    }
}

/// An invisible edge strip that starts a compositor resize on press.
fn resize_handle(edge: ResizeEdge, cursor: CursorStyle) -> gpui::Div {
    div()
        .absolute()
        .cursor(cursor)
        .on_mouse_down(MouseButton::Left, move |_, window, _| {
            window.prevent_default();
            window.start_window_resize(edge);
        })
}

impl Focusable for RootView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for RootView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        crate::perf::frame_rendered("window");
        let _timer = crate::perf::time("root.render");
        // `TSUKIMI_REPAINT_STRESS=1` keeps the frame loop fed for measurements.
        // Off, this is a cached `bool` check; normal rendering is unaffected.
        if crate::perf::stress_requested() {
            window.request_animation_frame();
        }
        let theme = self.theme;
        // Adwaita draws its own title bar; GPUI has to be told to leave the
        // decoration to us, and only then are the header bars the shell paints
        // the window's real chrome.
        let client_decorations = matches!(window.window_decorations(), Decorations::Client { .. });
        let resizable_edges =
            client_decorations && !window.is_maximized() && !window.is_fullscreen();
        let expanded = self.player.is_some() && PlayerChrome::is_expanded(cx);
        let player_view = self.player.clone();
        let mini_view = self.mini.clone();
        let nav_view = self.nav.clone();

        div()
            .id("tsukimi-root")
            .flex()
            .flex_col()
            .size_full()
            .bg(theme.background)
            .font_family(self.ui_font.clone())
            .text_color(theme.text)
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(|view, _: &NavigateBack, _, cx| {
                tracing::debug!("NavigateBack reached the shell with no handler below");
                let _ = view;
                cx.propagate();
            }))
            .on_action(cx.listener(|view, _: &ToggleNav, _, cx| {
                view.toggle_nav(cx);
            }))
            .on_action(cx.listener(|view, _: &TogglePlayer, _, cx| {
                view.toggle_player(cx);
            }))
            .on_action(cx.listener(|_view, _: &FocusSearch, _, cx| {
                cx.propagate();
            }))
            .on_action(cx.listener(|_view, _: &PlayPause, _, cx| {
                cx.propagate();
            }))
            .on_action(cx.listener(|_view, _: &NextTrack, _, cx| {
                cx.propagate();
            }))
            .on_action(cx.listener(|_view, _: &PreviousTrack, _, cx| {
                cx.propagate();
            }))
            .when(expanded, |root| match player_view {
                Some(view) => root.child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_h(px(0.0))
                        .w_full()
                        .overflow_hidden()
                        .bg(gpui::rgb(0x000000))
                        .child(view),
                ),
                None => root,
            })
            .when(!expanded, |root| {
                root.when(
                    self.nav_visible && nav_view.is_some(),
                    |root| match nav_view {
                        Some(view) => root.child(view),
                        None => root,
                    },
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_h(px(0.0))
                        .w_full()
                        .overflow_hidden()
                        .child(self.render_content()),
                )
                .when(mini_view.is_some(), |column| match mini_view {
                    Some(view) => column.child(
                        div()
                            .flex()
                            .flex_shrink_0()
                            .w_full()
                            .pt(px(MINI_PLAYER_INSET))
                            .px(px(MINI_PLAYER_INSET))
                            .pb(px(MINI_PLAYER_INSET))
                            .child(self.render_mini_player(view)),
                    ),
                    None => column,
                })
            })
            .when(resizable_edges, |root| {
                root.child(self.render_resize_handles())
            })
    }
}

/// Resolves the palette from settings and the window's reported appearance.
fn resolve_theme(settings: &Settings, appearance: WindowAppearance) -> Theme {
    let mode = match settings.theme.mode.as_preference() {
        "light" => Mode::Light,
        "dark" => Mode::Dark,
        _ => Mode::from_appearance(appearance),
    };
    Theme::from_settings(&settings.theme, mode)
}

/// Opens the main window and installs its root view.
pub fn open_main_window(settings: SettingsHandle, cx: &mut App) {
    register_bindings(cx);

    let stored = settings.settings();
    let bounds = restore_bounds(&stored, cx);

    let window_settings = stored.window.clone();
    let handle = settings.clone();

    cx.open_window(
        WindowOptions {
            window_bounds: Some(bounds),
            window_min_size: Some(size(px(MIN_WINDOW_WIDTH), px(MIN_WINDOW_HEIGHT))),
            app_id: Some(tsukimi_core::APP_ID.to_string()),
            // Adwaita always draws client-side decorations. The GTK build had
            // no server title bar, and the shell's header bars are the window
            // chrome now.
            window_decorations: Some(WindowDecorations::Client),
            ..Default::default()
        },
        move |window, cx| {
            let fullscreen = window_settings.is_fullscreen;
            let root = cx.new(|cx| {
                let mut root = RootView::new(window, handle.clone(), cx);
                // One session, shared by the shell and (through its settings
                // handle) the media service. Auto-connect happens in
                // `Session::new`, using the same preferred-server rule the GTK
                // window used.
                let session = crate::library::data::Session::new(Some(handle.clone()));
                let shell = crate::library::LibraryShell::new(session, Some(handle.clone()), cx);
                root.set_content(shell.content, cx);
                root
            });

            if fullscreen {
                window.toggle_fullscreen();
            }

            if !crate::media::service::install(root.read(cx).settings().clone(), cx) {
                tracing::debug!("a playback handler was already installed");
            }
            crate::media::service::attach_root(&root, cx);

            room_for_close(&root, window, cx);
            root
        },
    )
    .detach_and_log_err(cx);

    tracing::info!(
        width = window_settings.width,
        height = window_settings.height,
        maximized = window_settings.is_maximized,
        fullscreen = window_settings.is_fullscreen,
        "opening main window"
    );

    cx.activate(true);
}

/// Saves the window state when the window is told to close.
fn room_for_close(root: &Entity<RootView>, window: &mut Window, cx: &mut App) {
    let weak = root.downgrade();
    window.on_window_should_close(cx, move |window, cx| {
        if let Ok(()) = weak.update(cx, |view, _| {
            view.persist(window);
        }) {
            tracing::debug!("window state saved before close");
        }
        true
    });
}

/// Turns stored settings into a window bound.
fn restore_bounds(settings: &Settings, cx: &App) -> WindowBounds {
    let width = if settings.window.width > 0 {
        settings.window.width as f32
    } else {
        960.0
    }
    .max(MIN_WINDOW_WIDTH);
    let height = if settings.window.height > 0 {
        settings.window.height as f32
    } else {
        640.0
    }
    .max(MIN_WINDOW_HEIGHT);

    let bounds = Bounds::centered(None, size(px(width), px(height)), cx);
    if settings.window.is_maximized {
        WindowBounds::Maximized(bounds)
    } else {
        WindowBounds::Windowed(bounds)
    }
}

/// Window-control flags for the header bar, exposed so the shell can decide
/// which buttons to draw without importing the platform type itself.
pub fn window_controls(window: &Window) -> WindowControls {
    window.window_controls()
}

#[cfg(test)]
mod tests {
    use gpui::{
        Action as _,
        TestAppContext,
    };

    use super::*;

    #[test]
    fn bindings_are_parseable_and_unique_outside_the_library_context() {
        let bindings = default_bindings();
        let mut seen = Vec::new();
        for binding in &bindings {
            let name = binding.action().name();
            assert!(!seen.contains(&name.to_string()), "duplicate action {name}");
            seen.push(name.to_string());
        }
    }

    #[test]
    fn actions_are_namespaced_so_they_cannot_collide_with_library() {
        assert_eq!(PlayPause::name_for_type(), "tsukimi::PlayPause");
        assert_eq!(NavigateBack::name_for_type(), "tsukimi::NavigateBack");
    }

    #[test]
    fn explicit_preference_overrides_the_desktop() {
        let mut settings = Settings::default();
        settings.theme.mode = tsukimi_core::settings::ThemeMode::Dark;
        let theme = resolve_theme(&settings, WindowAppearance::Light);
        assert_eq!(theme.mode, Mode::Dark);

        settings.theme.mode = tsukimi_core::settings::ThemeMode::Light;
        let theme = resolve_theme(&settings, WindowAppearance::Dark);
        assert_eq!(theme.mode, Mode::Light);
    }

    #[test]
    fn system_follows_the_window_appearance() {
        let mut settings = Settings::default();
        settings.theme.mode = tsukimi_core::settings::ThemeMode::Auto;
        assert_eq!(
            resolve_theme(&settings, WindowAppearance::Dark).mode,
            Mode::Dark
        );
        assert_eq!(
            resolve_theme(&settings, WindowAppearance::Light).mode,
            Mode::Light
        );
    }

    /// The shell must be installed by the time the first frame is drawn.
    #[gpui::test]
    fn the_library_shell_can_be_built_for_a_window(cx: &mut TestAppContext) {
        cx.update(crate::library::install);
        cx.update(|cx| Theme::set(cx, Theme::for_mode(Mode::Dark)));

        let settings = SettingsHandle::new(Settings::default(), "/nonexistent/settings.toml");
        cx.update(|cx| {
            let session = crate::library::data::Session::new(Some(settings.clone()));
            let shell = crate::library::LibraryShell::new(session, Some(settings.clone()), cx);
            // The content view is the whole shell: sidebar, header bar, screen.
            // Reading it back proves the entity is live rather than dropped.
            let _ = shell.content.read(cx);
        });
    }

    /// A theme write must reach the live global, not wait for a new window.
    #[gpui::test]
    fn theme_settings_update_without_reopening_the_window(cx: &mut TestAppContext) {
        let stored = Settings {
            theme: tsukimi_core::settings::ThemeSettings {
                mode: tsukimi_core::settings::ThemeMode::Dark,
                ..Default::default()
            },
            ..Default::default()
        };
        let settings = SettingsHandle::new(stored, "/nonexistent/settings.toml");
        let (_root, cx) =
            cx.add_window_view(|window, cx| RootView::new(window, settings.clone(), cx));

        cx.update(|_, cx| assert_eq!(Theme::current(cx).mode, Mode::Dark));

        settings.update(|settings| {
            settings.theme.mode = tsukimi_core::settings::ThemeMode::Light;
            settings.theme.use_custom_accent_color = true;
            settings.theme.accent_color = "#112233".to_string();
        });
        cx.run_until_parked();

        cx.update(|_, cx| {
            let theme = Theme::current(cx);
            assert_eq!(theme.mode, Mode::Light);
            assert_eq!(theme.accent, gpui::rgb(0x112233).into());
        });
    }
}
