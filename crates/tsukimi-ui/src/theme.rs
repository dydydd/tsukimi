//! Colour tokens for the GPUI frontend.
//!
//! This replaces `adw::StyleManager`. Two things are different from the GTK
//! build and both matter to callers:
//!
//! * The palette is a value, not a singleton. It is installed as a GPUI
//!   [`Global`], so any view reads it as `Theme::current(cx)` without the
//!   constructor threading of the libadwaita days. A view that needs to repaint
//!   when the palette changes calls `cx.observe_global::<Theme>(..)`.
//! * Dark mode is resolved once per render from the *window's* appearance, which
//!   on Wayland and X11 `gpui_platform_linux` feeds from the XDG Settings Portal
//!   (`org.freedesktop.appearance color-scheme`, see
//!   `gpui_platform_linux-0.3.0/src/linux/xdg_desktop_portal.rs`). That is the
//!   same source `StyleManager` used, so a desktop theme flip still reaches us
//!   without a new dependency.

use gpui::{
    App,
    Global,
    Hsla,
    Rgba,
    SharedString,
    WindowAppearance,
    rgb,
    rgba,
};
use tsukimi_core::settings::ThemeSettings;

/// Default accent, kept from the GTK build.
pub const DEFAULT_ACCENT: &str = "#3584e4";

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
    /// Sidebar and other recessed panels.
    pub surface: Hsla,
    /// Cards, popovers and rows that sit above `surface`.
    pub surface_raised: Hsla,

    pub text: Hsla,
    pub text_muted: Hsla,
    pub border: Hsla,

    pub accent: Hsla,
    /// Readable foreground on top of `accent`.
    pub on_accent: Hsla,

    /// Translucent wash for `on_hover` affordances.
    pub hover_overlay: Hsla,
    /// Translucent accent wash for the selected row or card.
    pub selected_overlay: Hsla,
    /// Destructive actions and error text.
    pub danger: Hsla,
    /// Fill behind a poster that has not decoded yet.
    pub image_placeholder: Hsla,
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
        let accent: Hsla = rgb(0x3584e4).into();
        Self {
            mode: Mode::Dark,
            background: rgb(0x1e1e1e).into(),
            surface: rgb(0x262626).into(),
            surface_raised: rgb(0x333333).into(),
            text: rgb(0xf2f2f2).into(),
            text_muted: rgb(0xa6a6a6).into(),
            border: rgb(0x3a3a3a).into(),
            accent,
            on_accent: rgb(0xffffff).into(),
            hover_overlay: rgba(0xffffff14).into(),
            selected_overlay: accent.opacity(0.28),
            danger: rgb(0xff7b72).into(),
            image_placeholder: rgb(0x3a3a3c).into(),
        }
    }

    fn light() -> Self {
        let accent: Hsla = rgb(0x3584e4).into();
        Self {
            mode: Mode::Light,
            background: rgb(0xfafafa).into(),
            surface: rgb(0xf2f2f4).into(),
            surface_raised: rgb(0xffffff).into(),
            text: rgb(0x1a1a1a).into(),
            text_muted: rgb(0x6a6a6a).into(),
            border: rgb(0xd8d8d8).into(),
            accent,
            on_accent: rgb(0xffffff).into(),
            hover_overlay: rgba(0x0000000f).into(),
            selected_overlay: accent.opacity(0.18),
            danger: rgb(0xc01c28).into(),
            image_placeholder: rgb(0xdcdcde).into(),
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
        ] {
            assert_ne!(left, right);
        }
    }
}
