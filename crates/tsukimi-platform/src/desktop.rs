//! Desktop identity constants shared by MPRIS, notifications and URI handling.
//!
//! The values here are the ones the packaging actually installs, so they are the
//! single place to change if an id ever moves:
//!
//! | Declared in | What it declares |
//! |---|---|
//! | `flatpak/moe.tsuna.tsukimi.yml` (`id:`) | Flatpak/app id `moe.tsuna.tsukimi` |
//! | `crates/tsukimi/resources/moe.tsuna.tsukimi.desktop.in` | `Icon`, `StartupWMClass`, file name |
//! | `crates/tsukimi/resources/meson.build` | installs the desktop file into `$datadir/applications` |
//! | `meson.build` | `localedir = prefix/localedir`, `pkgdatadir = datadir/tsukimi` |
//!
//! There is no `.service` file and the desktop entry has no
//! `DBusActivatable=true`, so the application is *not* D-Bus activatable: MPRIS
//! can only be owned by a running instance and the desktop cannot start us on
//! demand. See `docs` note in [`MPRIS_BUS_NAME`].

/// Reverse-DNS application id. Also the Flatpak id and the icon name.
///
/// Re-exported from `tsukimi-core` rather than repeated, so the client handshake
/// and the desktop integration cannot drift apart.
pub use tsukimi_core::APP_ID;

/// Human-readable client name reported to servers and to MPRIS `Identity`.
pub use tsukimi_core::CLIENT_ID;

/// Basename of the installed desktop entry, with its extension.
pub const DESKTOP_FILE: &str = "moe.tsuna.tsukimi.desktop";

/// Value for the MPRIS `DesktopEntry` property.
///
/// Per the MPRIS spec this is the desktop file basename *without* `.desktop`,
/// which is what portals and shell app menus match on.
pub const DESKTOP_ENTRY: &str = APP_ID;

/// Well-known bus name owned while the player is running.
pub const MPRIS_BUS_NAME: &str = "org.mpris.MediaPlayer2.tsukimi";

/// Suffix passed to `mpris-server`, which prefixes `org.mpris.MediaPlayer2.`.
pub const MPRIS_BUS_SUFFIX: &str = "tsukimi";

/// Icon name; matches `Icon=` in the desktop entry and the installed hicolor theme.
pub const ICON_NAME: &str = APP_ID;

/// Compile-time install prefix data dir, overridable with `TSUKIMI_PKGDATADIR`.
///
/// Nothing in the GPUI build loads GResources, but the legacy build installed
/// them here and packagers still set the variable.
pub const PKGDATADIR: &str = match option_env!("TSUKIMI_PKGDATADIR") {
    Some(path) => path,
    None => "/usr/share/tsukimi",
};

/// URI schemes the player can open via MPRIS `OpenUri`.
///
/// Empty on purpose: neither the desktop entry nor the Flatpak manifest
/// (`finish-args`) registers a custom scheme, and there is no `MimeType=` key
/// for Jellyfin content. Advertising a scheme here would claim a capability the
/// packaging does not back, so `OpenUri` answers `NotSupported` instead.
pub const SUPPORTED_URI_SCHEMES: &[&str] = &[];

/// MIME types accepted through `OpenUri`. Empty for the same reason as
/// [`SUPPORTED_URI_SCHEMES`].
pub const SUPPORTED_MIME_TYPES: &[&str] = &[];

/// Whether the desktop can start a stopped instance over D-Bus.
///
/// False because no D-Bus service file is installed and the desktop entry does
/// not set `DBusActivatable=true`. MPRIS `Raise` therefore only works against a
/// live instance; a second launch will not reach the running one through MPRIS.
pub const DBUS_ACTIVATABLE: bool = false;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desktop_entry_is_stem_of_desktop_file() {
        assert_eq!(DESKTOP_FILE, concat!("moe.tsuna.tsukimi", ".desktop"));
        assert_eq!(DESKTOP_ENTRY, "moe.tsuna.tsukimi");
        assert!(!DESKTOP_ENTRY.ends_with(".desktop"));
    }

    #[test]
    fn bus_name_matches_suffix() {
        assert_eq!(
            MPRIS_BUS_NAME,
            format!("org.mpris.MediaPlayer2.{MPRIS_BUS_SUFFIX}")
        );
    }
}
