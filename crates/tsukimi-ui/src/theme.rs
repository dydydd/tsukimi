//! Colour tokens for the GPUI frontend.
//!
//! Two grounds, one set of semantic tokens: a deep ink blue-grey for dark mode
//! and a mist grey for light mode. Both are defined here, and every widget
//! reads a role rather than a literal, so neither mode can drift from the other.
//! The user's chosen accent (lavender by default) sits on top of both.
//!
//! The palette is installed as a GPUI [`Global`], so any view reads it as
//! `Theme::current(cx)` without constructor threading. A view that needs to
//! repaint when the palette changes calls `cx.observe_global::<Theme>(..)`.
//!
//! Dark mode is resolved once per render from the *window's* appearance, which
//! on Wayland and X11 `gpui_platform_linux` feeds from the XDG Settings Portal
//! (`org.freedesktop.appearance color-scheme`, see
//! `gpui_platform_linux-0.3.0/src/linux/xdg_desktop_portal.rs`), so a desktop
//! theme flip still reaches us without a new dependency.

use gpui::{
    App,
    Context,
    Global,
    Hsla,
    Rgba,
    SharedString,
    Subscription,
    WindowAppearance,
    rgb,
    rgba,
};
use std::time::Duration;
use tsukimi_core::settings::ThemeSettings;

/// Default accent, kept from the GTK build.
///
/// The legacy theme used this lavender rather than libadwaita's blue, and the
/// GTK screenshots this port is matched against show it on every suggested
/// action button.
pub const DEFAULT_ACCENT: &str = "#AEB5FA";

// ---------------------------------------------------------------------------
// Layout, radius and motion constants
// ---------------------------------------------------------------------------

// These live beside the palette because both are "the design document, as
// values": a view that needs a gap or a corner radius reads it from here rather
// than writing a number that only matches DESIGN.md by accident.

/// DESIGN.md §2.3 spacing scale, in logical pixels.
///
/// The scale is a 4 px grid; the tokens are the ones the document names, not a
/// renumbering, so `SPACE_6` means 24 px in the document and in the code.
pub const SPACE_1: f32 = 4.0;
pub const SPACE_2: f32 = 8.0;
pub const SPACE_3: f32 = 12.0;
pub const SPACE_4: f32 = 16.0;
pub const SPACE_5: f32 = 20.0;
pub const SPACE_6: f32 = 24.0;
pub const SPACE_8: f32 = 32.0;
pub const SPACE_10: f32 = 40.0;
pub const SPACE_12: f32 = 48.0;
pub const SPACE_16: f32 = 64.0;

/// DESIGN.md §2.4 corner radii, in logical pixels.
pub const RADIUS_SMALL_BUTTON: f32 = 8.0;
pub const RADIUS_INPUT: f32 = 10.0;
pub const RADIUS_CARD: f32 = 12.0;
pub const RADIUS_DIALOG: f32 = 16.0;
pub const RADIUS_PANEL: f32 = 20.0;
/// Pills are fully rounded: half of any sane height is smaller than 999, so the
/// radius clips to a semicircle and the shape never has to be computed.
pub const RADIUS_PILL: f32 = 999.0;

/// The page gutter: the space between a full-bleed band (a hero, a rail) and
/// the window edge.
///
/// One number for every screen. Screens that used to each pick their own
/// padding (`p_4` here, `px(32)` there) are why the browsing pages did not line
/// up with each other.
pub const PAGE_GUTTER: f32 = 32.0;

/// The widest a page's content column may get.
///
/// Artwork rails may run to the gutter at any window width; text, toolbars and
/// metadata stop here, so a maximised window does not stretch a toolbar's two
/// buttons to opposite ends of a 2560 px display.
pub const CONTENT_MAX_WIDTH: f32 = 1680.0;

/// The widest a reading or form column may get.
///
/// Settings, account screens and dialog bodies use this. Beyond it the eye has
/// to travel too far from a label to its control.
pub const READING_MAX_WIDTH: f32 = 920.0;

/// Height of the home hero band.
pub const HOME_HERO_HEIGHT: f32 = 440.0;

/// Height of the home hero when the featured item has no backdrop.
///
/// Without artwork to fill it, the full band is a third of a window of empty
/// gradient. The shorter band keeps the page's first screen about the title
/// rather than about the space above it.
pub const HOME_HERO_HEIGHT_COMPACT: f32 = 320.0;

/// Height of the detail page's backdrop band.
pub const DETAIL_HERO_HEIGHT: f32 = 460.0;

/// Height of the detail hero when the item has no backdrop.
pub const DETAIL_HERO_HEIGHT_COMPACT: f32 = 340.0;

/// DESIGN.md §10.1 motion durations.
///
/// Durations only. The curves live where they are used (`ease_out_quint` for
/// entrances, a critically damped spring for hover), because the right curve
/// depends on what is moving.
pub const MOTION_HOVER: Duration = Duration::from_millis(120);
pub const MOTION_BUTTON: Duration = Duration::from_millis(100);
pub const MOTION_POPOVER: Duration = Duration::from_millis(160);
pub const MOTION_DIALOG: Duration = Duration::from_millis(200);
pub const MOTION_PAGE: Duration = Duration::from_millis(250);
pub const MOTION_ARTWORK: Duration = Duration::from_millis(350);

/// Width below which the shell switches to its compact navigation.
///
/// Derived from the bar's contents, not guessed: the brand (28 px), the server
/// pill (160–220 px), five translated nav labels (≈360 px in English, ≈500 px
/// once a long translation such as German is in place), the avatar and the
/// settings button (2 × 32 px) and the gaps between them (≈64 px) total
/// ~900–980 px. 1080 leaves the bar room to breathe above that worst case, so a
/// wide translation does not push the overflow button off the edge.
pub const BREAKPOINT_COMPACT: f32 = 1080.0;

/// Width at or above which the bar also shows the signed-in user's name next
/// to the avatar. The name is the first thing that can go when space is short:
/// the avatar alone still opens the user menu.
pub const BREAKPOINT_WIDE: f32 = 1320.0;

/// Width below which a poster grid shows at most three columns.
///
/// DESIGN.md §3.3 asks for fewer columns rather than a scaled-down interface.
/// This is the narrower of the two grid thresholds; the shell's compact
/// breakpoint is the other. `views/grid.rs` decides the real column count and
/// is expected to clamp it with [`poster_column_cap`].
pub const BREAKPOINT_NARROW: f32 = 860.0;

/// The most poster columns a grid should show at `available_width`.
///
/// A cap rather than a count: the grid already divides the width by a minimum
/// card width, which is what keeps cards from being scaled down. This only
/// bounds the result so a wide window does not become a wall of 14 posters and
/// a narrow one does not show five postcards in a row.
pub fn poster_column_cap(available_width: f32) -> usize {
    if available_width < BREAKPOINT_NARROW {
        3
    } else if available_width < BREAKPOINT_COMPACT {
        5
    } else {
        usize::MAX
    }
}

/// The dark palette.
///
/// The ground is a deep ink blue-grey rather than pure black: artwork is the
/// only saturated thing on the page, and a blue-grey ground lets a poster's
/// edges read without a border on every card. The accent is the legacy lavender,
/// kept because it is the one colour a user recognises from the GTK build.
pub mod tokens {
    use gpui::{
        Hsla,
        rgb,
        rgba,
    };

    /// View background: the deep ink blue-grey page.
    pub const BACKGROUND: u32 = 0x101319;
    /// Header bars and other raised chrome.
    pub const BACKGROUND_SECONDARY: u32 = 0x161a22;
    /// Cards, placeholder tiles and recessed panels.
    pub const SURFACE: u32 = 0x191d26;
    /// Dialogs and popovers.
    pub const SURFACE_ELEVATED: u32 = 0x222833;
    /// Hover states.
    pub const SURFACE_HOVER: u32 = 0x2a3140;
    /// Active states.
    pub const SURFACE_ACTIVE: u32 = 0x333b4c;

    /// Primary text.
    pub const TEXT_PRIMARY: u32 = 0xf4f6fa;
    /// Secondary text.
    pub const TEXT_SECONDARY: u32 = 0xaeb7c6;
    /// Supporting information.
    pub const TEXT_TERTIARY: u32 = 0x7f8998;
    /// Disabled elements.
    pub const TEXT_DISABLED: u32 = 0x5a6371;

    /// Primary interactive elements: the legacy lavender accent.
    pub const ACCENT: u32 = 0xaeb5fa;
    /// Hover emphasis.
    pub const ACCENT_HOVER: u32 = 0xc6cbff;
    /// Successful operations.
    pub const SUCCESS: u32 = 0x3fbf8f;
    /// Warnings.
    pub const WARNING: u32 = 0xe0a93b;
    /// Errors and destructive actions.
    pub const DANGER: u32 = 0xf0706b;

    /// The light palette, which DESIGN.md calls the mist-grey ground.
    ///
    /// It is defined beside the dark one so the two are edited together: a
    /// token that only one mode redefines is how the light theme drifts.
    pub mod light {
        /// Page background: the mist grey.
        pub const BACKGROUND: u32 = 0xf6f7fa;
        /// Raised chrome and recessed bands.
        pub const BACKGROUND_SECONDARY: u32 = 0xeff1f5;
        /// Cards, placeholder tiles and recessed panels.
        pub const SURFACE: u32 = 0xe9ecf2;

        /// Primary text.
        pub const TEXT_PRIMARY: u32 = 0x171a20;

        /// Errors and destructive actions.
        pub const DANGER: u32 = 0xd94f45;
        /// Warnings.
        pub const WARNING: u32 = 0xa06a00;
    }

    /// Convert a `0xRRGGBB` token to a colour.
    pub fn color(value: u32) -> Hsla {
        rgb(value).into()
    }

    /// A translucent white wash, for hover affordances over artwork.
    pub fn wash(alpha: u8) -> Hsla {
        rgba(0xffffff00 | u32::from(alpha)).into()
    }

    /// A translucent black wash, for light-mode hover and borders.
    pub fn ink(alpha: u8) -> Hsla {
        rgba(u32::from(alpha)).into()
    }
}

/// Families tried in order for the UI, before falling back to whatever the text
/// system already has.
///
/// GPUI's own default is the virtual name `.SystemUIFont`, which
/// `gpui_renderer_wgpu` resolves to `IBM Plex Sans`. That family is bundled with
/// GPUI's examples, not installed as a system font on most Linux machines, and
/// when it is missing the text system loads no face at all: every string paints
/// blank, with only a warning in the log to say so. Naming real system families
/// first, and then picking anything the system reports, keeps the window legible
/// on a stock desktop.
const UI_FONT_CANDIDATES: [&str; 6] = [
    "Inter",
    "Cantarell",
    "Noto Sans",
    "DejaVu Sans",
    "Liberation Sans",
    "Noto Sans CJK SC",
];

/// Which palette to paint with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Light,
    Dark,
}

impl Mode {
    /// Maps the settings string form (`"system"`, `"light"`, `"dark"`).
    pub fn from_preference(preference: &str) -> Self {
        match preference {
            "light" => Mode::Light,
            "dark" => Mode::Dark,
            // "system" and anything unrecognised: the desktop decides.
            _ => system_mode(),
        }
    }

    /// Maps the appearance GPUI reports for a window.
    pub fn from_appearance(appearance: WindowAppearance) -> Self {
        match appearance {
            WindowAppearance::Light | WindowAppearance::VibrantLight => Mode::Light,
            WindowAppearance::Dark | WindowAppearance::VibrantDark => Mode::Dark,
        }
    }

    pub fn is_dark(self) -> bool {
        matches!(self, Mode::Dark)
    }
}

/// Best-effort desktop preference for callers that have no window yet.
///
/// Once a window exists, prefer [`Mode::from_appearance`] on
/// `window.appearance()`: that value comes from the XDG Settings Portal and is
/// live. This function only reads what is in the environment at startup.
///
/// `GTK_THEME` is honoured because desktops that set it (`Adw-Dark`,
/// `Yaru-dark`, …) are telling every toolkit the same thing, and it costs one
/// `std::env` read. A `-dark` suffix is the convention libadwaita and GTK both
/// follow.
pub fn system_mode() -> Mode {
    if let Ok(theme) = std::env::var("GTK_THEME") {
        let theme = theme.to_ascii_lowercase();
        if theme.contains("dark") {
            return Mode::Dark;
        }
        if theme.contains("light") {
            return Mode::Light;
        }
    }

    // `COLORFGBG` is the classic terminal convention: a dark background reports
    // 0 or 16 as the background index. It is only a hint, so it is consulted
    // after the theme name.
    if let Ok(fgbg) = std::env::var("COLORFGBG")
        && let Some(background) = fgbg.rsplit(';').next()
        && let Ok(index) = background.trim().parse::<u32>()
        && (index == 0 || index >= 16)
    {
        return Mode::Dark;
    }

    // TODO(platform): the authoritative source is the XDG Settings Portal
    // (`org.freedesktop.portal.Settings` /
    // `org.freedesktop.appearance color-scheme`). Reading it needs a D-Bus
    // client; `tsukimi-platform` already depends on `zbus`, so that crate is the
    // right home for a `subscription()` that emits on change. Until then this
    // function stays a startup hint and windows use GPUI's appearance, which
    // already reads the same portal.
    Mode::Light
}

/// The semantic colour set the widgets paint with.
///
/// Every token is here because something in the library or player needs it; the
/// point of the set is that a widget never invents a literal colour, so a mode
/// switch only has to change this struct.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Theme {
    pub mode: Mode,

    /// Page background, behind every panel.
    pub background: Hsla,
    /// A recessed surface one step above `background`.
    pub background_secondary: Hsla,
    /// Sidebar and other recessed panels.
    pub surface: Hsla,
    /// Dialogs and popovers.
    pub surface_elevated: Hsla,
    /// Hover wash for rows and cards that are not over artwork.
    pub surface_hover: Hsla,
    /// Pressed or current-selection wash.
    pub surface_active: Hsla,
    /// Cards, popovers and rows that sit above `surface`.
    pub surface_raised: Hsla,

    pub text: Hsla,
    pub text_muted: Hsla,
    /// Supporting information below `text_muted`.
    pub text_tertiary: Hsla,
    /// Disabled labels and icons.
    pub text_disabled: Hsla,
    pub border: Hsla,

    pub accent: Hsla,
    /// Hover emphasis for `accent`.
    pub accent_hover: Hsla,
    /// Readable foreground on top of `accent`.
    pub on_accent: Hsla,

    pub success: Hsla,
    pub warning: Hsla,
    /// Translucent wash for `on_hover` affordances.
    pub hover_overlay: Hsla,
    /// Translucent accent wash for the selected row or card.
    pub selected_overlay: Hsla,
    /// Destructive actions and error text.
    pub danger: Hsla,
    /// Fill behind a poster that has not decoded yet.
    pub image_placeholder: Hsla,
    /// Ambient shadow colour for floating panels.
    ///
    /// DESIGN.md §2.5: "soft ambient shadow" for dialogs, "minimal shadow" for
    /// cards. One token covers both because the two differ only in the shadow's
    /// geometry, not its colour. It is translucent black in either mode: a
    /// shadow tinted lighter than the surface it falls on reads as a glow, not a
    /// shadow, and the design forbids that ("avoid excessive glassmorphism").
    pub shadow: Hsla,
}

/// A font family that is actually installed, chosen once at startup.
///
/// Resolved from [`App::text_system`] rather than from a hard-coded list alone: a
/// desktop may have none of [`UI_FONT_CANDIDATES`], and the sorted first family
/// the text system reports is a better last resort than a known-missing name.
pub fn ui_font_family(cx: &App) -> SharedString {
    let available = cx.text_system().all_font_names();

    for candidate in UI_FONT_CANDIDATES {
        // Font names are matched exactly by the text system, so the comparison
        // has to be exact too rather than case-insensitive.
        if available.iter().any(|family| family == candidate) {
            return SharedString::from(candidate);
        }
    }

    match available.first() {
        Some(family) => {
            tracing::debug!(
                family,
                "no preferred UI font installed; using the first available"
            );
            SharedString::from(family.clone())
        }
        None => {
            // No fonts at all: the platform has nothing to shape with, and
            // naming one would only move the failure. GPUI's virtual name at
            // least keeps the intent visible in the warning it logs.
            tracing::warn!("the text system reports no fonts; text will not render");
            SharedString::from(".SystemUIFont")
        }
    }
}

impl Global for Theme {}

impl Theme {
    /// The palette installed for this process. Panics if `app.rs` did not set
    /// one, which would be a bootstrap bug rather than a runtime condition.
    pub fn current(cx: &App) -> &Theme {
        cx.global::<Theme>()
    }

    /// Installs this palette, replacing any previous one.
    ///
    /// Callers only do this from a live context: `set_global` notifies
    /// `observe_global::<Theme>` subscribers, which is how mounted views learn to
    /// repaint after a desktop light/dark flip.
    pub fn set(cx: &mut App, theme: Theme) {
        cx.set_global(theme);
    }

    /// Keeps a view's cached palette in sync and requests a repaint on change.
    pub(crate) fn observe<T: 'static>(
        cx: &mut Context<T>, apply: impl Fn(&mut T, &Theme) + 'static,
    ) -> Subscription {
        cx.observe_global::<Theme>(move |view, cx| {
            apply(view, Theme::current(cx));
            cx.notify();
        })
    }

    /// Requests a repaint on palette change for a view that reads the global
    /// during each render rather than caching it.
    pub(crate) fn observe_repaint<T: 'static>(cx: &mut Context<T>) -> Subscription {
        Self::observe(cx, |_, _| {})
    }

    /// The palette for `mode`, with the built-in accent.
    pub fn for_mode(mode: Mode) -> Self {
        match mode {
            Mode::Light => Self::light(),
            Mode::Dark => Self::dark(),
        }
    }

    /// The palette resolved from stored settings.
    ///
    /// `accent_color` is only applied when the user opted into a custom accent;
    /// the stored default (`#AEB5FA`) is deliberately *not* used otherwise, or a
    /// fresh profile would silently look different from the GTK build.
    pub fn from_settings(settings: &ThemeSettings, mode: Mode) -> Self {
        let mut theme = Self::for_mode(mode);
        if settings.use_custom_accent_color {
            theme.set_accent(&settings.accent_color);
        }
        theme
    }

    fn dark() -> Self {
        use tokens as t;

        // The legacy accent is a light lavender, so a filled accent button carries
        // dark text (libadwaita's own default is the same shape).
        let accent = t::color(t::ACCENT);
        let background = t::color(t::BACKGROUND);
        Self {
            mode: Mode::Dark,
            background,
            background_secondary: t::color(t::BACKGROUND_SECONDARY),
            surface: t::color(t::SURFACE),
            surface_elevated: t::color(t::SURFACE_ELEVATED),
            surface_hover: t::color(t::SURFACE_HOVER),
            surface_active: t::color(t::SURFACE_ACTIVE),
            surface_raised: t::color(t::SURFACE_ELEVATED),
            text: t::color(t::TEXT_PRIMARY),
            text_muted: t::color(t::TEXT_SECONDARY),
            text_tertiary: t::color(t::TEXT_TERTIARY),
            text_disabled: t::color(t::TEXT_DISABLED),
            border: t::wash(0x24),
            accent,
            accent_hover: t::color(t::ACCENT_HOVER),
            on_accent: t::color(0x1e1e1e),
            success: t::color(t::SUCCESS),
            warning: t::color(t::WARNING),
            hover_overlay: t::wash(0x14),
            // Adwaita marks selection with the accent at low alpha.
            selected_overlay: accent.opacity(0.28),
            danger: t::color(t::DANGER),
            image_placeholder: t::color(t::SURFACE),
            // Heavier than `surface`: the ambient shadow is the only cue that a
            // floating panel sits above the page.
            shadow: rgba(0x00000066).into(),
        }
    }

    fn light() -> Self {
        // The same token roles over the mist-grey ground. Text and hairlines are
        // translucent black rather than fixed greys, so they sit correctly on
        // both the page and a white dialog.
        let accent = tokens::color(tokens::ACCENT);
        Self {
            mode: Mode::Light,
            background: rgb(tokens::light::BACKGROUND).into(),
            background_secondary: rgb(tokens::light::BACKGROUND_SECONDARY).into(),
            surface: rgb(tokens::light::SURFACE).into(),
            surface_elevated: rgb(0xffffff).into(),
            surface_hover: tokens::ink(0x12),
            surface_active: tokens::ink(0x22),
            surface_raised: rgb(0xffffff).into(),
            text: rgb(tokens::light::TEXT_PRIMARY).into(),
            text_muted: tokens::ink(0xb0),
            text_tertiary: tokens::ink(0x7d),
            text_disabled: tokens::ink(0x4d),
            border: tokens::ink(0x1f),
            accent,
            accent_hover: tokens::color(tokens::ACCENT_HOVER),
            on_accent: rgb(0x1e1e1e).into(),
            success: rgb(0x147d4f).into(),
            warning: rgb(tokens::light::WARNING).into(),
            hover_overlay: tokens::ink(0x0d),
            selected_overlay: accent.opacity(0.18),
            danger: rgb(tokens::light::DANGER).into(),
            image_placeholder: rgb(0xe1e5ec).into(),
            shadow: rgba(0x0000001f).into(),
        }
    }

    /// Replaces the accent, keeping the derived tokens consistent.
    ///
    /// An unparseable value is ignored: a bad accent in the settings file must
    /// not take the window down, and the widget set has no meaningful "no
    /// accent" state.
    pub fn set_accent(&mut self, hex: &str) -> bool {
        let Ok(color) = Rgba::try_from(hex) else {
            tracing::warn!(hex, "ignoring unparseable accent colour");
            return false;
        };
        let accent: Hsla = color.into();
        self.accent = accent;
        self.selected_overlay = accent.opacity(if self.mode.is_dark() { 0.28 } else { 0.18 });
        self.on_accent = readable_on(accent);
        true
    }
}

/// Black or white, whichever contrasts more with `background`.
fn readable_on(background: Hsla) -> Hsla {
    let rgba: Rgba = background.into();
    // Rec. 709 luma. Mid-grey sits near 0.5, which is where white text stops
    // being the better choice.
    let luma = 0.2126 * rgba.r + 0.7152 * rgba.g + 0.0722 * rgba.b;
    if luma > 0.5 {
        rgb(0x000000).into()
    } else {
        rgb(0xffffff).into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preference_maps_known_strings() {
        assert_eq!(Mode::from_preference("light"), Mode::Light);
        assert_eq!(Mode::from_preference("dark"), Mode::Dark);
    }

    #[test]
    fn appearance_maps_to_mode() {
        assert_eq!(Mode::from_appearance(WindowAppearance::Dark), Mode::Dark);
        assert_eq!(
            Mode::from_appearance(WindowAppearance::VibrantLight),
            Mode::Light
        );
    }

    #[test]
    fn custom_accent_applies_only_when_enabled() {
        let mut settings = ThemeSettings::default();
        settings.accent_color = "#112233".to_string();

        settings.use_custom_accent_color = false;
        let kept = Theme::from_settings(&settings, Mode::Dark);
        assert_eq!(kept.accent, Theme::dark().accent);

        settings.use_custom_accent_color = true;
        let themed = Theme::from_settings(&settings, Mode::Dark);
        assert_eq!(themed.accent, rgb(0x112233).into());
    }

    #[test]
    fn bad_accent_is_rejected_without_touching_the_palette() {
        let mut theme = Theme::dark();
        let before = theme;
        assert!(!theme.set_accent("not a colour"));
        assert_eq!(theme, before);
    }

    #[test]
    fn dark_and_light_differ_on_every_surface_token() {
        let dark = Theme::dark();
        let light = Theme::light();
        for (left, right) in [
            (dark.background, light.background),
            (dark.surface, light.surface),
            (dark.surface_raised, light.surface_raised),
            (dark.text, light.text),
            (dark.shadow, light.shadow),
        ] {
            assert_ne!(left, right);
        }
    }

    /// The column cap must narrow monotonically with the width, and must never
    /// return zero: a zero-column grid renders an empty page at the size the cap
    /// is most needed.
    #[test]
    fn poster_columns_narrow_with_the_window() {
        assert_eq!(poster_column_cap(600.0), 3);
        assert_eq!(poster_column_cap(BREAKPOINT_NARROW - 1.0), 3);
        assert_eq!(poster_column_cap(BREAKPOINT_NARROW), 5);
        assert_eq!(poster_column_cap(BREAKPOINT_COMPACT - 1.0), 5);
        // Unbounded at desktop widths: the grid's own minimum card width decides.
        assert!(poster_column_cap(BREAKPOINT_COMPACT) > 5);
        assert!(poster_column_cap(0.0) >= 1);
    }

    /// The breakpoints have to be ordered, or the cap's `else if` chain would
    /// make a narrow window wider than a compact one.
    #[test]
    fn breakpoints_are_ordered() {
        assert!(BREAKPOINT_NARROW < BREAKPOINT_COMPACT);
        assert!(BREAKPOINT_COMPACT < BREAKPOINT_WIDE);
    }
}
