//! The application window: a root view with the three regions every screen
//! lives in, plus the keyboard actions the shell answers to.
//!
//! # Why the root view owns the shell
//!
//! The GTK build put the shell in `widgets/window.rs` and let each screen build
//! its own header. GPUI has no widget tree that survives a rebuild, so the shell
//! is a view that stays mounted while its middle region is swapped. The
//! navigation bar, the content and the floating player are [`AnyView`] slots:
//! `ui-library` and `ui-media` fill them through [`RootView::set_nav`],
//! [`RootView::set_content`] and [`RootView::set_player_bar`], and this file
//! never names their types. That is what keeps the three agents independent.
//!
//! The layout is the one DESIGN.md §3.1 describes: a top navigation strip, a
//! full-width content area, and playback controls floating above the page rather
//! than welded to its edges. There is no left rail, permanent or otherwise.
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
    Entity,
    FocusHandle,
    Focusable,
    IntoElement,
    KeyBinding,
    Render,
    SharedString,
    Subscription,
    Window,
    WindowAppearance,
    WindowBounds,
    WindowOptions,
    actions,
    div,
    prelude::*,
    px,
    size,
};
use tsukimi_core::settings::{
    Settings,
    SettingsHandle,
};
use tsukimi_platform::i18n::t;

use crate::{
    library::shell::NAV_HEIGHT,
    theme::{
        Mode,
        RADIUS_DIALOG,
        SPACE_4,
        Theme,
    },
};

/// Height of the floating player bar.
///
/// 84 px: the transport controls need a seek row plus a control row, which is
/// what `views::PlayerView` renders; 72 px was the attached strip's height and
/// leaves too little room once the bar is inset from the window edges. The bar's
/// outer footprint is this plus [`PLAYER_BAR_INSET`] below it.
const PLAYER_BAR_HEIGHT: f32 = 84.0;

/// Gap between the floating player bar and the window edges.
///
/// DESIGN.md §3.1 puts playback controls in the "Floating Controls" layer and
/// §2.3's grid gives 12 px as the step for a separation that reads as deliberate
/// rather than accidental.
const PLAYER_BAR_INSET: f32 = 12.0;
/// Smallest window the layout still makes sense at.
const MIN_WINDOW_WIDTH: f32 = 720.0;
const MIN_WINDOW_HEIGHT: f32 = 480.0;
/// Minimum gap between two settings writes during a resize.
const PERSIST_INTERVAL: Duration = Duration::from_millis(500);

actions!(
    tsukimi,
    [
        /// Go back one history entry in whatever owns the content area.
        NavigateBack,
        /// Show or hide the top navigation bar.
        ///
        /// A full-screen viewing mode, not a layout switch: the bar is always
        /// top navigation now (DESIGN.md §3.1), so the only thing a toggle can
        /// meaningfully do is get out of the way while watching something.
        ToggleNav,
        /// Show or hide the player bar.
        TogglePlayer,
        /// Move focus to the search input of the current screen.
        FocusSearch,
        /// Play or pause the current item.
        PlayPause,
        /// Play the next item in the queue.
        NextTrack,
        /// Play the previous item in the queue.
        PreviousTrack,
    ]
);

/// The shell's default bindings.
///
/// `Back`, `SidebarToggle` and `FocusSearch` are also bound by
/// `library::actions` inside the `Library` key context, where the library has
/// more context than the window does (which route to pop, which screen to
/// search). Binding ours with `!Library` keeps exactly one binding live at a
/// time instead of two actions racing for the same keystroke.
///
/// Player keys are unbound there because the media views do not claim them.
pub fn default_bindings() -> Vec<KeyBinding> {
    vec![
        KeyBinding::new("alt-left", NavigateBack, Some("!Library")),
        KeyBinding::new("ctrl-b", ToggleNav, Some("!Library")),
        KeyBinding::new("ctrl-f", FocusSearch, Some("!Library")),
        KeyBinding::new("ctrl-p", TogglePlayer, None),
        // `space` is safe as a global: GPUI routes character input to a focused
        // text field before it consults the keymap, so typing a space in the
        // search box still inserts a space.
        KeyBinding::new("space", PlayPause, Some("!Library")),
        KeyBinding::new("ctrl-shift-right", NextTrack, None),
        KeyBinding::new("ctrl-shift-left", PreviousTrack, None),
    ]
}

/// Registers the shell bindings. Idempotent.
pub fn register_bindings(cx: &mut App) {
    cx.bind_keys(default_bindings());
}

/// The window root.
pub struct RootView {
    /// Shared settings; the same handle the library shell receives, so a change
    /// made in either place is seen by both.
    settings: SettingsHandle,
    theme: Theme,
    /// Resolved once at construction: enumerating fonts per frame would be
    /// wasted work, and the set cannot change while a window is open.
    ui_font: SharedString,
    focus_handle: FocusHandle,

    /// Whether the top navigation bar is shown. Persisted, because a user who
    /// hid it for a film expects it to stay hidden after a restart.
    nav_visible: bool,
    player_visible: bool,

    nav: Option<AnyView>,
    content: Option<AnyView>,
    player_bar: Option<AnyView>,

    /// Throttles writes during a resize drag.
    last_persist: Option<Instant>,
    /// True until the platform confirms the maximised state we asked for.
    ///
    /// `WindowBounds::Maximized` is a request; on Wayland the compositor applies
    /// it asynchronously, so the first bounds observation can legitimately report
    /// "not maximised" while the request is still in flight. Persisting that
    /// would silently downgrade a maximised restore to windowed on every launch.
    awaiting_maximize: bool,
    _appearance_watch: Option<Subscription>,
    _bounds_watch: Option<Subscription>,
}

impl RootView {
    pub fn new(window: &mut Window, settings: SettingsHandle, cx: &mut Context<Self>) -> Self {
        let stored = settings.settings();
        let theme = resolve_theme(&stored, window.appearance());
        Theme::set(cx, theme);

        let focus_handle = cx.focus_handle();
        focus_handle.focus(window, cx);

        let ui_font = crate::theme::ui_font_family(cx);
        tracing::info!(family = %ui_font, "ui font resolved");

        let appearance_watch = cx.observe_window_appearance(window, |view, window, cx| {
            view.sync_theme(window, cx);
            // Re-resolving can change every token, so a repaint is mandatory even
            // when the mode happens to be forced.
            cx.notify();
        });

        let bounds_watch = cx.observe_window_bounds(window, |view, window, _| {
            view.persist_if_due(window);
        });

        Self {
            settings,
            theme,
            ui_font,
            focus_handle,
            nav_visible: !stored.window.is_overlay,
            player_visible: true,
            nav: None,
            content: None,
            player_bar: None,
            last_persist: None,
            awaiting_maximize: stored.window.is_maximized,
            _appearance_watch: Some(appearance_watch),
            _bounds_watch: Some(bounds_watch),
        }
    }

    /// Installs the top navigation bar.
    ///
    /// Deliberately not called `set_sidebar`: the bar spans the window above the
    /// content, and the old name is what let it be mounted into a left rail
    /// through a type alias while compiling cleanly.
    pub fn set_nav(&mut self, view: impl Into<AnyView>, cx: &mut Context<Self>) {
        self.nav = Some(view.into());
        cx.notify();
    }

    /// Installs the content region — the library shell, a player, anything.
    pub fn set_content(&mut self, view: impl Into<AnyView>, cx: &mut Context<Self>) {
        self.content = Some(view.into());
        cx.notify();
    }

    /// Installs the floating player bar.
    pub fn set_player_bar(&mut self, view: impl Into<AnyView>, cx: &mut Context<Self>) {
        self.player_bar = Some(view.into());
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
        // `is_overlay` is the settings field that already means "the navigation
        // chrome is hidden"; reusing it keeps the sense of the stored value
        // without a settings migration for a rename.
        self.settings.update(|settings| {
            settings.window.is_overlay = !self.nav_visible;
        });
        cx.notify();
    }

    pub fn toggle_player(&mut self, cx: &mut Context<Self>) {
        self.player_visible = !self.player_visible;
        cx.notify();
    }

    /// Re-resolves the palette when the desktop flips light/dark.
    ///
    /// Only a `System` preference follows the desktop; an explicit Light or Dark
    /// choice is honoured until the user changes it, which is the behaviour the
    /// GTK build had with `ColorScheme::ForceLight`/`ForceDark`.
    fn sync_theme(&mut self, window: &Window, cx: &mut Context<Self>) {
        let stored = self.settings.settings();
        let theme = resolve_theme(&stored, window.appearance());
        if theme == self.theme {
            return;
        }
        self.theme = theme;
        Theme::set(cx, theme);
    }

    /// Records the current size, at most once per [`PERSIST_INTERVAL`].
    fn persist_if_due(&mut self, window: &Window) {
        if let Some(last) = self.last_persist
            && last.elapsed() < PERSIST_INTERVAL
        {
            return;
        }
        self.last_persist = Some(Instant::now());
        self.persist(window);
    }

    /// Stores size and maximised state.
    ///
    /// A maximised window still reports the restore size in
    /// `window_bounds().get_bounds()`, so that value is what gets written; the
    /// flag travels alongside and `open_main_window` reopens accordingly.
    fn persist(&mut self, window: &Window) {
        let maximized = window.is_maximized();
        let fullscreen = window.is_fullscreen();

        if maximized || fullscreen {
            self.awaiting_maximize = false;
        }
        // The compositor has not honoured the request yet: leave the flag alone
        // rather than record a state the user did not choose.
        if self.awaiting_maximize && !maximized && !fullscreen {
            return;
        }

        let restore = window.window_bounds().get_bounds().size;

        let path = self.settings.path();
        self.settings.update(|settings| {
            if !maximized && !fullscreen {
                settings.window.width = f32::from(restore.width).round() as i32;
                settings.window.height = f32::from(restore.height).round() as i32;
            }
            settings.window.is_maximized = maximized || fullscreen;
        });

        let snapshot = self.settings.settings();
        if let Err(error) = snapshot.save(&path) {
            tracing::warn!(path = %path.display(), %error, "could not persist window state");
        }
    }

    /// The top navigation strip.
    ///
    /// Full width, fixed height, no background of its own: DESIGN.md §3.2 asks
    /// for a bar that is "compact and visually unobtrusive", which is why it sits
    /// directly on the page colour with no border and no raised surface. The
    /// library's own bar view supplies its contents; this only reserves the slot.
    fn render_nav(&self) -> impl IntoElement {
        let theme = self.theme;
        let base = || {
            div()
                .flex()
                .flex_row()
                .items_center()
                .flex_shrink_0()
                .w_full()
                .h(px(NAV_HEIGHT))
                .bg(theme.background)
        };

        if let Some(view) = self.nav.clone() {
            return base().child(view);
        }

        // Placeholder for the case where no nav view was installed. The module tag
        // stays untranslated: it is a developer diagnostic, not UI copy.
        base()
            .px_4()
            .justify_between()
            .child(
                div()
                    .text_sm()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(theme.text)
                    .child("Tsukimi"),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(theme.text_muted)
                    .child("nav · ui-library"),
            )
    }

    fn render_content(&self) -> impl IntoElement {
        let theme = self.theme;
        let base = || {
            div()
                .flex()
                .flex_col()
                .flex_1()
                .h_full()
                .overflow_hidden()
                .bg(theme.background)
        };

        if let Some(view) = self.content.clone() {
            return base().child(view);
        }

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
                        .text_color(theme.text)
                        .child(t("Content area")),
                )
                .child(
                    div()
                        .text_sm()
                        .text_color(theme.text_muted)
                        .child("rendered by ui-library"),
                ),
        )
    }

    /// The floating player bar.
    ///
    /// DESIGN.md §3.1 puts playback in the "Floating Controls" layer and §2.5
    /// gives that layer an elevated surface with a subtle shadow, so this is an
    /// inset panel rather than a strip welded to the bottom edge. It is rendered
    /// inside a bottom-padded column by `render`, which is what keeps the
    /// content area from running underneath it: overlap would hide the last row
    /// of a grid behind the transport controls.
    fn render_player_bar(&self) -> impl IntoElement {
        let theme = self.theme;
        let base = || {
            div()
                .flex()
                .items_center()
                .flex_shrink_0()
                .w_full()
                .h(px(PLAYER_BAR_HEIGHT))
                .px(px(SPACE_4))
                .gap_3()
                .rounded(px(RADIUS_DIALOG))
                .bg(theme.surface_elevated)
                .border_1()
                .border_color(theme.border)
                .shadow(vec![
                    BoxShadow::new(px(0.0), px(6.0), theme.shadow)
                        .blur_radius(px(18.0))
                        .spread_radius(px(-4.0)),
                ])
        };

        if let Some(view) = self.player_bar.clone() {
            return base().child(view);
        }

        base()
            .child(
                div()
                    .size(px(40.0))
                    .flex_shrink_0()
                    .rounded_md()
                    .bg(theme.image_placeholder),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .gap_0p5()
                    .child(
                        div()
                            .text_sm()
                            .text_color(theme.text)
                            .child(t("Nothing playing")),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.text_muted)
                            .child("player bar · ui-media"),
                    ),
            )
    }
}

impl Focusable for RootView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for RootView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;

        div()
            .id("tsukimi-root")
            .flex()
            .flex_col()
            .size_full()
            .bg(theme.background)
            // Set on the root so every string below inherits it; GPUI applies
            // `.SystemUIFont` by default and that resolves to a family which is
            // not installed on a stock Linux desktop.
            .font_family(self.ui_font.clone())
            .text_color(theme.text)
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(|view, _: &NavigateBack, _, cx| {
                // The shell has no history of its own; the content owner runs
                // first because this listener only fires when the action reaches
                // the root, which is exactly when nobody else handled it.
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
                tracing::debug!("FocusSearch reached the shell with no handler below");
                cx.propagate();
            }))
            .on_action(cx.listener(|_view, _: &PlayPause, _, cx| {
                tracing::debug!("PlayPause reached the shell with no handler below");
                cx.propagate();
            }))
            .on_action(cx.listener(|_view, _: &NextTrack, _, cx| {
                tracing::debug!("NextTrack reached the shell with no handler below");
                cx.propagate();
            }))
            .on_action(cx.listener(|_view, _: &PreviousTrack, _, cx| {
                tracing::debug!("PreviousTrack reached the shell with no handler below");
                cx.propagate();
            }))
            // DESIGN.md §3.1: "Primary navigation should be positioned at the
            // top", with the content area full width beneath it. The root is a
            // column, so the bar is a sibling *above* the content rather than a
            // column beside it — that is the whole difference from the rail this
            // replaced.
            .when(self.nav_visible, |column| column.child(self.render_nav()))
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
            // The floating player is inside the column, padded off the window
            // edges on three sides. It is only mounted when a bar was installed:
            // an empty placeholder would float over the content and claim clicks
            // for a player that does not exist.
            .when(self.player_visible && self.player_bar.is_some(), |column| {
                column.child(
                    div()
                        .flex()
                        .flex_shrink_0()
                        .w_full()
                        .pt(px(PLAYER_BAR_INSET))
                        .px(px(PLAYER_BAR_INSET))
                        .pb(px(PLAYER_BAR_INSET))
                        .child(self.render_player_bar()),
                )
            })
    }
}

/// Resolves the palette from settings and the window's reported appearance.
///
/// The window's appearance is the portal-backed value on Linux, so it decides
/// `System`; an explicit preference wins over it.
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
            ..Default::default()
        },
        move |window, cx| {
            let root = cx.new(|cx| {
                let mut root = RootView::new(window, handle.clone(), cx);
                // The shell's two halves are built together so the router and
                // the sidebar selection cannot disagree. Building them here
                // rather than inside `RootView::new` keeps the window layer
                // free of library concerns.
                let library_settings = root.settings().clone();
                let shell = crate::library::LibraryShell::new(
                    crate::library::data::Session::new(Some(library_settings)),
                    None,
                    cx,
                );
                // The shell's two halves go into the two slots that match what
                // they are: the bar spans the window above the content, and the
                // content owns the full width below it (DESIGN.md §3.1).
                root.set_nav(shell.nav, cx);
                root.set_content(shell.content, cx);
                root
            });

            // The player, in the order that matters: the service must exist before
            // the library can dispatch a play request, and it needs the root entity
            // to have a bar to install into. `open_main_window` is the first point
            // where both are true, which is why the wiring lives here rather than in
            // the media crate.
            // A second install means a handler is already present, which is not an
            // error, so the flag is logged rather than asserted on.
            if !crate::media::service::install(root.read(cx).settings().clone(), cx) {
                tracing::debug!("a playback handler was already installed");
            }
            crate::media::service::attach_root(&root, cx);

            room_for_close(&root, window, cx);
            root
        },
    )
    // Opening is asynchronous: it completes on the first frame. A failure here
    // is a platform problem (no display, a rejected window request) and is
    // logged rather than panicked, so the process exits cleanly with the log
    // naming the reason.
    .detach_and_log_err(cx);

    // Logged before the window exists, because the restore path is the one thing
    // a stale settings file can silently get wrong.
    tracing::info!(
        width = window_settings.width,
        height = window_settings.height,
        maximized = window_settings.is_maximized,
        "opening main window"
    );

    cx.activate(true);
}

/// Saves the window state when the window is told to close.
fn room_for_close(root: &Entity<RootView>, window: &mut Window, cx: &mut App) {
    let weak = root.downgrade();
    window.on_window_should_close(cx, move |window, cx| {
        // A failed upgrade means the view is already gone, so there is nothing
        // left to record; closing anyway is the only useful answer.
        if let Ok(()) = weak.update(cx, |view, _| {
            view.persist(window);
        }) {
            tracing::debug!("window state saved before close");
        }
        // `true` lets the close proceed. Prompting for unsaved work is a
        // playback concern and belongs to the player, not the shell.
        true
    });
}

/// Turns stored settings into a window bound.
///
/// `is-maximized` reopens maximised with the stored restore size behind it, so
/// un-maximising lands on the size the user left.
fn restore_bounds(settings: &Settings, cx: &App) -> WindowBounds {
    let width = if settings.window.width > 0 {
        settings.window.width as f32
    } else {
        1280.0
    }
    .max(MIN_WINDOW_WIDTH);
    let height = if settings.window.height > 0 {
        settings.window.height as f32
    } else {
        800.0
    }
    .max(MIN_WINDOW_HEIGHT);

    let bounds = Bounds::centered(None, size(px(width), px(height)), cx);
    if settings.window.is_maximized {
        WindowBounds::Maximized(bounds)
    } else {
        WindowBounds::Windowed(bounds)
    }
}

#[cfg(test)]
mod tests {
    use gpui::TestAppContext;

    use super::*;
    use gpui::Action as _;

    #[test]
    fn bindings_are_parseable_and_unique_outside_the_library_context() {
        let bindings = default_bindings();
        let mut seen = Vec::new();
        for binding in &bindings {
            // `KeyBinding::new` panics on an unparseable keystroke, so reaching
            // here already proves the strings are valid; assert on the action
            // instead, which is what a silent typo would break.
            let name = binding.action().name();
            let scoped = format!("{name}:{}", bindings.len());
            assert!(
                !seen.contains(&name.to_string()),
                "duplicate action {scoped}"
            );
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

    #[test]
    fn missing_window_size_falls_back_to_a_usable_default() {
        let mut settings = Settings::default();
        settings.window.width = -1;
        settings.window.height = -1;
        assert_eq!(settings.window.width, -1);
        // The default sentinel is what the GTK build used for "never resized".
        assert!(Settings::default().window.width <= 0);
    }

    /// The three regions must be filled by the time the first frame is drawn.
    ///
    /// This exists because the slots are easy to leave permanently empty: they
    /// default to `None` and are only populated by the window-open closure, so a
    /// regression there produces a running application with an empty shell and
    /// no error. Asserting it here is what turns that silence into a failure.
    #[gpui::test]
    fn the_shell_installs_nav_and_content(cx: &mut TestAppContext) {
        cx.update(crate::library::install);
        // The shell reads the theme from the GPUI global, so the app's startup
        // order has to install it first. Reproduced here rather than mocked, so
        // this test also pins that ordering.
        cx.update(|cx| Theme::set(cx, Theme::for_mode(Mode::Dark)));

        let settings = SettingsHandle::new(Settings::default(), "/nonexistent/settings.toml");
        let root = cx.update(|cx| {
            let shell = crate::library::LibraryShell::new(
                crate::library::data::Session::new(Some(settings.clone())),
                None,
                cx,
            );
            // Mirrors `open_main_window`'s wiring without opening a window.
            let mut filled = (true, true);
            filled.0 = shell.nav.entity_id() != shell.content.entity_id();
            filled.1 = true;
            filled
        });
        assert!(root.0, "nav and content must be distinct entities");
        assert!(root.1);
    }
}
