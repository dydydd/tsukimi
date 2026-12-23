//! Settings store: the typed replacement for the 77-key `moe.tsuna.tsukimi`
//! GSettings schema.
//!
//! The document is pretty-printed TOML at `$XDG_CONFIG_HOME/tsukimi/settings.toml`.
//! Each of the sections below is one TOML table, and every schema key has a home;
//! see [`schema`] for the key-by-key mapping.
//!
//! Two properties matter for a settings file and are worth stating explicitly:
//!
//! * **Writes are atomic.** [`Settings::save`] writes a sibling temporary file,
//!   flushes it, and renames it over the target. dconf gave the old build this
//!   for free; without it a crash mid-write would leave a truncated TOML and lose
//!   every setting at once.
//! * **Partial files degrade to defaults per field.** Every section is
//!   `#[serde(default)]`, so a file written by an older (or newer) build loads
//!   with the missing keys defaulted instead of failing.

mod handle;
mod migrate;
mod schema;

pub use handle::{
    SettingsHandle,
    SubscriptionId,
};
pub use migrate::{
    GSETTINGS_KEYS,
    gvariant,
    migrate_from_gsettings,
};
pub use schema::*;

use serde::{
    Deserialize,
    Serialize,
};
use std::path::{
    Path,
    PathBuf,
};

use crate::error::Result;

/// The whole settings document, grouped by the part of the app that owns it.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Settings {
    pub window: WindowSettings,
    pub theme: ThemeSettings,
    pub background: BackgroundSettings,
    pub library: LibrarySettings,
    pub video: VideoSettings,
    pub subtitle: SubtitleSettings,
    pub danmaku: DanmakuSettings,
    pub playback: PlaybackSettings,
    pub network: NetworkSettings,
    pub account: AccountSettings,
}

impl Settings {
    /// `$XDG_CONFIG_HOME/tsukimi/settings.toml`, falling back to the platform
    /// config directory and then to the working directory.
    pub fn default_path() -> PathBuf {
        dirs::config_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join("tsukimi")
            .join("settings.toml")
    }

    /// Reads the document, failing on a missing or malformed file.
    pub fn load(path: &Path) -> Result<Self> {
        let text = std::fs::read_to_string(path)?;
        Ok(toml::from_str(&text)?)
    }

    /// Reads the document, substituting defaults instead of failing.
    ///
    /// The boolean is `true` when the result did not come from an existing,
    /// parseable file — the caller can then choose to write the defaults out so
    /// the next launch takes the fast path.
    pub fn load_or_default(path: &Path) -> (Self, bool) {
        match std::fs::read_to_string(path) {
            Ok(text) => match toml::from_str::<Self>(&text) {
                Ok(settings) => (settings, false),
                Err(error) => {
                    tracing::warn!(
                        path = %path.display(),
                        %error,
                        "settings file is unreadable; falling back to defaults"
                    );
                    (Self::default(), true)
                }
            },
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => (Self::default(), true),
            Err(error) => {
                tracing::warn!(
                    path = %path.display(),
                    %error,
                    "settings file could not be read; falling back to defaults"
                );
                (Self::default(), true)
            }
        }
    }

    /// Persists the document atomically.
    ///
    /// The temporary file is a sibling of the target, so the rename stays within
    /// one filesystem and is therefore atomic. It is explicitly flushed and
    /// synced before the rename: on a crash, either the old complete file or the
    /// new complete file exists, never a partial one.
    pub fn save(&self, path: &Path) -> Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }

        let text = toml::to_string_pretty(self)?;
        let temporary = temporary_path(path);

        {
            use std::io::Write;
            let mut file = std::fs::File::create(&temporary)?;
            file.write_all(text.as_bytes())?;
            file.sync_all()?;
        }

        // A failed rename leaves the previous file untouched; remove the
        // temporary so a retry does not find stale content in the way.
        if let Err(error) = std::fs::rename(&temporary, path) {
            let _ = std::fs::remove_file(&temporary);
            return Err(error.into());
        }

        Ok(())
    }
}

/// `settings.toml` -> `settings.toml.tmp`, next to the target.
fn temporary_path(path: &Path) -> PathBuf {
    let mut name = path
        .file_name()
        .map(|name| name.to_os_string())
        .unwrap_or_else(|| std::ffi::OsString::from("settings.toml"));
    name.push(".tmp");
    path.with_file_name(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_survive_a_serialisation_round_trip() {
        let original = Settings::default();

        let text = toml::to_string_pretty(&original).expect("defaults must serialise");
        let parsed: Settings = toml::from_str(&text).expect("defaults must parse back");

        assert_eq!(parsed, original);
    }

    #[test]
    fn defaults_carry_the_schema_values() {
        let settings = Settings::default();

        assert_eq!(settings.window.width, -1);
        assert_eq!(settings.window.height, -1);
        assert!(settings.window.is_force_window);
        assert!(!settings.window.client_side_decorations);
        assert_eq!(settings.theme.mode, ThemeMode::Dark);
        assert_eq!(settings.theme.accent_color, "#AEB5FA");
        assert!(!settings.theme.use_custom_accent_color);
        assert!(settings.library.daily_recommend);
        assert_eq!(settings.library.item_text_display, ItemTextDisplay::Compact);
        assert_eq!(settings.video.scale, VideoScale::Lanczos);
        assert_eq!(settings.video.seek_backward_step, 85);
        assert_eq!(settings.video.default_volume, 75);
        assert_eq!(settings.subtitle.justify, SubtitleJustify::Center);
        assert_eq!(settings.subtitle.position, 100);
        assert!((settings.danmaku.mpv_opacity - 0.7).abs() < f64::EPSILON);
        assert!((settings.danmaku.font_weight - 8.0).abs() < f64::EPSILON);
        assert!((settings.danmaku.spacing_factor - 1.5).abs() < f64::EPSILON);
        assert_eq!(settings.network.threads, 1);
        assert!(settings.network.ytdl);
        assert_eq!(settings.account.accounts, "[]");
        assert_eq!(settings.danmaku.cache_map, "{}");
    }

    #[test]
    fn an_empty_file_yields_defaults() {
        let directory = tempdir();
        let path = directory.join("settings.toml");
        std::fs::write(&path, "").expect("write empty file");

        let (settings, used_defaults) = Settings::load_or_default(&path);
        assert_eq!(settings, Settings::default());
        assert!(!used_defaults, "an empty document is valid TOML");

        std::fs::remove_dir_all(&directory).ok();
    }

    #[test]
    fn a_partial_file_yields_defaults_for_missing_keys() {
        let directory = tempdir();
        let path = directory.join("settings.toml");
        std::fs::write(
            &path,
            "[window]\nwidth = 1920\n\n[danmaku]\nenabled = true\n",
        )
        .expect("write partial file");

        let (settings, used_defaults) = Settings::load_or_default(&path);
        assert!(!used_defaults);

        assert_eq!(settings.window.width, 1920);
        assert_eq!(settings.window.height, -1, "missing key keeps its default");
        assert!(
            !settings.window.client_side_decorations,
            "an older file keeps the platform titlebar"
        );
        assert!(settings.danmaku.enabled);
        assert!(
            (settings.danmaku.mpv_opacity - 0.7).abs() < f64::EPSILON,
            "unspecified sibling keeps its default"
        );

        std::fs::remove_dir_all(&directory).ok();
    }

    #[test]
    fn a_malformed_file_reports_that_defaults_were_used() {
        let directory = tempdir();
        let path = directory.join("settings.toml");
        std::fs::write(&path, "[window\nwidth = oops\n").expect("write malformed file");

        let (settings, used_defaults) = Settings::load_or_default(&path);
        assert_eq!(settings, Settings::default());
        assert!(used_defaults);

        std::fs::remove_dir_all(&directory).ok();
    }

    #[test]
    fn a_missing_file_reports_that_defaults_were_used() {
        let directory = tempdir();
        let path = directory.join("nested").join("settings.toml");

        let (settings, used_defaults) = Settings::load_or_default(&path);
        assert_eq!(settings, Settings::default());
        assert!(used_defaults);

        std::fs::remove_dir_all(&directory).ok();
    }

    #[test]
    fn save_creates_parents_and_leaves_no_temporary_behind() {
        let directory = tempdir();
        let path = directory.join("tsukimi").join("settings.toml");

        let mut settings = Settings::default();
        settings.subtitle.font = "Noto Sans".to_string();
        settings
            .save(&path)
            .expect("save must create parent directories");

        assert_eq!(Settings::load(&path).expect("reload"), settings);
        assert!(
            !temporary_path(&path).exists(),
            "temporary must be renamed away"
        );

        std::fs::remove_dir_all(&directory).ok();
    }

    #[test]
    fn save_replaces_an_existing_file_completely() {
        let directory = tempdir();
        let path = directory.join("settings.toml");

        let mut long = Settings::default();
        long.network.proxy = "socks5://a-very-long-proxy-host:1080".repeat(20);
        long.save(&path).expect("first save");

        let mut short = Settings::default();
        short.network.proxy = "http://localhost:8080".to_string();
        short.save(&path).expect("second save");

        let reloaded = Settings::load(&path).expect("reload");
        assert_eq!(reloaded.network.proxy, "http://localhost:8080");

        std::fs::remove_dir_all(&directory).ok();
    }

    #[test]
    fn enums_keep_unknown_values_instead_of_failing() {
        let directory = tempdir();
        let path = directory.join("settings.toml");
        std::fs::write(&path, "[theme]\nmode = 7\n").expect("write future value");

        let settings = Settings::load(&path).expect("unknown variant must not fail the load");
        assert_eq!(settings.theme.mode, ThemeMode::Unrecognized(7));
        assert_eq!(settings.theme.mode.value(), 7);

        std::fs::remove_dir_all(&directory).ok();
    }

    #[test]
    fn string_enums_keep_unknown_values_instead_of_failing() {
        let directory = tempdir();
        let path = directory.join("settings.toml");
        std::fs::write(&path, "[library]\nitem_text_display = \"grid\"\n")
            .expect("write future value");

        let settings = Settings::load(&path).expect("unknown variant must not fail the load");
        assert_eq!(
            settings.library.item_text_display,
            ItemTextDisplay::Unrecognized
        );
        assert_eq!(
            settings.library.item_card_style,
            ItemCardStyle::Integrated,
            "a bad sibling does not reset other keys"
        );

        std::fs::remove_dir_all(&directory).ok();
    }

    /// A unique scratch directory, removed by each test.
    fn tempdir() -> PathBuf {
        use std::sync::atomic::{
            AtomicU64,
            Ordering,
        };
        static COUNTER: AtomicU64 = AtomicU64::new(0);

        let unique = COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "tsukimi-settings-test-{}-{unique}",
            std::process::id()
        ));
        std::fs::create_dir_all(&path).expect("create scratch directory");
        path
    }
}
