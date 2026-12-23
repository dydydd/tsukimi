//! Embedded Lucide icons, tinted by GPUI. See assets/icons for source and licence.

use gpui::{
    AnyElement,
    Hsla,
    IntoElement,
    Styled as _,
    px,
    svg,
};

/// One icon, named for what it means rather than for what it draws.
///
/// Deliberately a single flat enum: the shell, the player and the detail page
/// share it, so `Play` means the same shape in all three places.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Icon {
    // Shell chrome.
    Menu,
    Sidebar,
    Back,
    Logout,
    Home,
    Heart,
    Search,
    Server,
    Settings,
    // Window controls.
    Minimize,
    Maximize,
    Restore,
    Close,
    // Theme choice.
    SystemTheme,
    LightTheme,
    DarkTheme,
    // Playback and item actions.
    Play,
    Pause,
    Restart,
    Check,
    More,
    // Player transport.
    Previous,
    Next,
    Rewind,
    Forward,
    // Player panels and toggles.
    Shortcuts,
    Playlist,
    Info,
    AudioTrack,
    Subtitle,
    Volume,
    Muted,
    Danmaku,
    Cache,
    Fullscreen,
    ExitFullscreen,
    // Mini player and states.
    Warning,
    Music,
}

impl Icon {
    /// The SVG source, embedded at build time.
    ///
    /// `match` over the whole enum, so a variant added without artwork is a
    /// compile error rather than a blank square at runtime.
    fn source(self) -> &'static [u8] {
        match self {
            Icon::Menu => include_bytes!("../../assets/icons/lucide/menu.svg"),
            Icon::Sidebar => include_bytes!("../../assets/icons/lucide/panel-left.svg"),
            Icon::Back => include_bytes!("../../assets/icons/lucide/chevron-left.svg"),
            Icon::Logout => include_bytes!("../../assets/icons/lucide/log-out.svg"),
            Icon::Home => include_bytes!("../../assets/icons/lucide/house.svg"),
            Icon::Heart => include_bytes!("../../assets/icons/lucide/heart.svg"),
            Icon::Search => include_bytes!("../../assets/icons/lucide/search.svg"),
            Icon::Server => include_bytes!("../../assets/icons/lucide/server.svg"),
            Icon::Settings => include_bytes!("../../assets/icons/lucide/settings.svg"),
            Icon::Minimize => include_bytes!("../../assets/icons/lucide/minus.svg"),
            Icon::Maximize => include_bytes!("../../assets/icons/lucide/square.svg"),
            Icon::Restore => include_bytes!("../../assets/icons/lucide/copy.svg"),
            Icon::Close => include_bytes!("../../assets/icons/lucide/x.svg"),
            Icon::SystemTheme => include_bytes!("../../assets/icons/lucide/monitor.svg"),
            Icon::LightTheme => include_bytes!("../../assets/icons/lucide/sun.svg"),
            Icon::DarkTheme => include_bytes!("../../assets/icons/lucide/moon.svg"),
            Icon::Play => include_bytes!("../../assets/icons/lucide/play.svg"),
            Icon::Pause => include_bytes!("../../assets/icons/lucide/pause.svg"),
            Icon::Restart => include_bytes!("../../assets/icons/lucide/rotate-ccw.svg"),
            Icon::Check => include_bytes!("../../assets/icons/lucide/check.svg"),
            Icon::More => include_bytes!("../../assets/icons/lucide/ellipsis.svg"),
            Icon::Previous => include_bytes!("../../assets/icons/lucide/skip-back.svg"),
            Icon::Next => include_bytes!("../../assets/icons/lucide/skip-forward.svg"),
            Icon::Rewind => include_bytes!("../../assets/icons/lucide/rewind.svg"),
            Icon::Forward => include_bytes!("../../assets/icons/lucide/fast-forward.svg"),
            Icon::Shortcuts => include_bytes!("../../assets/icons/lucide/keyboard.svg"),
            Icon::Playlist => include_bytes!("../../assets/icons/lucide/list-video.svg"),
            Icon::Info => include_bytes!("../../assets/icons/lucide/info.svg"),
            Icon::AudioTrack => include_bytes!("../../assets/icons/lucide/audio-lines.svg"),
            Icon::Subtitle => include_bytes!("../../assets/icons/lucide/captions.svg"),
            Icon::Volume => include_bytes!("../../assets/icons/lucide/volume-2.svg"),
            Icon::Muted => include_bytes!("../../assets/icons/lucide/volume-x.svg"),
            Icon::Danmaku => include_bytes!("../../assets/icons/lucide/message-square-text.svg"),
            Icon::Cache => include_bytes!("../../assets/icons/lucide/gauge.svg"),
            Icon::Fullscreen => include_bytes!("../../assets/icons/lucide/maximize.svg"),
            Icon::ExitFullscreen => include_bytes!("../../assets/icons/lucide/minimize.svg"),
            Icon::Warning => include_bytes!("../../assets/icons/lucide/triangle-alert.svg"),
            Icon::Music => include_bytes!("../../assets/icons/lucide/eighth-notes.svg"),
        }
    }
}

/// The icon, `size` logical pixels square, tinted `color`.
///
/// The tint is the element's text colour: GPUI rasterises an SVG to an alpha
/// mask and paints it with `style.text.color`, so one embedded file serves every
/// colour the UI asks for and a theme flip costs no new texture.
pub fn icon(kind: Icon, size: f32, color: Hsla) -> AnyElement {
    svg()
        .data(kind.source())
        // An icon is never the thing that takes the slack in a flex row; without
        // this a long sibling can squeeze it into an ellipse.
        .flex_shrink(0.0)
        .size(px(size))
        .text_color(color)
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every variant has artwork, and it is an SVG document.
    ///
    /// `Icon::source` is exhaustive by construction, but "is a valid SVG" is not:
    /// a truncated or mis-merged asset would only show up as a missing button in
    /// a running window, which is exactly the thing no test here can see.
    #[test]
    fn every_icon_is_an_svg_document() {
        for kind in [
            Icon::Menu,
            Icon::Sidebar,
            Icon::Back,
            Icon::Logout,
            Icon::Home,
            Icon::Heart,
            Icon::Search,
            Icon::Server,
            Icon::Settings,
            Icon::Minimize,
            Icon::Maximize,
            Icon::Restore,
            Icon::Close,
            Icon::SystemTheme,
            Icon::LightTheme,
            Icon::DarkTheme,
            Icon::Play,
            Icon::Pause,
            Icon::Restart,
            Icon::Check,
            Icon::More,
            Icon::Previous,
            Icon::Next,
            Icon::Rewind,
            Icon::Forward,
            Icon::Shortcuts,
            Icon::Playlist,
            Icon::Info,
            Icon::AudioTrack,
            Icon::Subtitle,
            Icon::Volume,
            Icon::Muted,
            Icon::Danmaku,
            Icon::Cache,
            Icon::Fullscreen,
            Icon::ExitFullscreen,
            Icon::Warning,
            Icon::Music,
        ] {
            let source = std::str::from_utf8(kind.source()).expect("SVG assets are UTF-8");
            assert!(
                source.starts_with("<svg") && source.trim_end().ends_with("</svg>"),
                "{kind:?} is not a whole SVG document"
            );
            assert!(
                source.contains(r#"viewBox="0 0 24 24""#),
                "{kind:?} is not on the 24-unit grid"
            );
            assert!(
                source.contains(r#"stroke="currentColor""#),
                "{kind:?} would not take the tint"
            );
        }
    }

    /// The icons are shared with the player and the detail page, so the names
    /// they need must exist under this module path.
    #[test]
    fn the_detail_page_and_player_variants_are_present() {
        let _ = [
            Icon::Play,
            Icon::Restart,
            Icon::Heart,
            Icon::Check,
            Icon::More,
            Icon::Shortcuts,
            Icon::Fullscreen,
            Icon::ExitFullscreen,
        ];
    }
}
