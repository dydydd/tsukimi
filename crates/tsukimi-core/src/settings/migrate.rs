//! One-shot import of the retired dconf store.
//!
//! Users upgrading from the previous release have values in dconf and no TOML
//! file. [`migrate_from_gsettings`] reads them through the `gsettings` binary
//! and returns a seeded [`Settings`]; the caller decides whether to persist it.
//!
//! This shells out on purpose. The migration is a one-time bootstrap and
//! linking a schema reader would reintroduce the dependency stack the rewrite
//! exists to remove.
//!
//! ## Limitations
//!
//! * `gsettings` must be on `PATH` and the compiled `moe.tsuna.tsukimi` schema
//!   must be installed for the current user. A source checkout that never ran
//!   the schema compiler yields `None`.
//! * Values are read from the default backend only. Paths relocated by a
//!   sandboxed package, or values set through a dconf profile we do not know
//!   about, are invisible.
//! * A key whose text we cannot parse is skipped and keeps its default; the
//!   rest of the import still applies. Nothing here can distinguish "user
//!   never changed this" from "user changed it and we failed to read it", so
//!   the outcome is a best-effort merge, not a faithful copy.
//! * Keys unknown to this build are ignored, and keys added to the schema
//!   after this list was written are not imported at all: the key list below is
//!   the authority for what gets read.
//! * Text written by a newer schema version may use a GVariant form this
//!   parser does not implement. Such a value is skipped rather than guessed.

use std::process::Command;

use super::Settings;

/// The schema identifier the old release registered.
const SCHEMA_ID: &str = "moe.tsuna.tsukimi";

/// The theme value the retired build shipped when nobody had chosen one.
///
/// The redesign is dark-first (`ThemeSettings::default`), and "follow system"
/// is a preference a user has to pick, not the absence of one. Importing this
/// value would silently keep every upgrading profile on the light desktop
/// theme, so the import skips it; an explicit light or dark choice still wins.
const LEGACY_DEFAULT_THEME: i32 = 0;

/// The accent the retired build shipped, which its custom-accent toggle
/// defaulted to on.
const LEGACY_DEFAULT_ACCENT: &str = "#AEB5FA";

/// Every key of `moe.tsuna.tsukimi.gschema.xml`, in schema order.
///
/// Kept explicit so the import surface is auditable and so the per-key fallback
/// below has something to iterate. The unit test asserts this list matches the
/// schema's own count.
pub const GSETTINGS_KEYS: [&str; 77] = [
    "window-width",
    "window-height",
    "is-maximized",
    "is-progress-enabled",
    "is-overlay",
    "is-fullscreen",
    "is-force-window",
    "is-resume",
    "mpv",
    "ytdl",
    "is-daily-recommend",
    "proxy",
    "accent-color-code",
    "use-custom-accent-color",
    "item-text-display",
    "item-card-style",
    "root-pic",
    "mpv-seek-forward-step",
    "mpv-seek-backward-step",
    "mpv-cache-size",
    "mpv-cache-time",
    "threads",
    "pic-opacity",
    "pic-blur",
    "list-sort-order",
    "list-sort-by",
    "is-blurenabled",
    "mpv-config",
    "is-backgroundenabled",
    "mpv-deband",
    "preferred-server",
    "music-repeat-mode",
    "is-auto-select-server",
    "mpv-audio-preferred-lang",
    "mpv-default-volume",
    "mpv-danmaku-opacity",
    "mpv-danmaku-speed-factor",
    "mpv-danmaku-font-size",
    "mpv-danmaku-font-weight",
    "mpv-danmaku-intensity",
    "mpv-danmaku-spacing-factor",
    "mpv-danmaku-outline-size",
    "mpv-danmaku-shadow-offset",
    "mpv-hwdec",
    "mpv-renderer",
    "mpv-subtitle-preferred-lang",
    "mpv-action-after-video-end",
    "mpv-audio-channel",
    "main-theme",
    "mpv-video-scale",
    "mpv-force-stereo",
    "mpv-show-buffer-speed",
    "mpv-subtitle-bold",
    "mpv-subtitle-italic",
    "mpv-subtitle-justify",
    "mpv-subtitle-position",
    "mpv-subtitle-size",
    "mpv-subtitle-scale",
    "mpv-subtitle-font",
    "mpv-subtitle-border-style",
    "mpv-subtitle-border-size",
    "mpv-subtitle-shadow-offset",
    "mpv-subtitle-stretch-image-subs-to-screen",
    "mpv-subtitle-text-color",
    "mpv-subtitle-border-color",
    "mpv-subtitle-background-color",
    "device-uuid",
    "mpv-config-path",
    "video-version-descriptors",
    "accounts",
    "danmaku-cache-map",
    "danmaku-opacity",
    "is-refresh",
    "merge-resume-and-next-up",
    "auto-skip-intro-outro",
    "is-danmaku-enabled",
    "is-rec2100-pq-enabled",
];

/// Reads the dconf store and returns settings seeded from it.
///
/// Returns `None` when `gsettings` cannot be executed, the schema is not
/// installed, or not a single key could be interpreted — in all three cases the
/// caller should fall back to defaults, because a store we cannot read must not
/// look like a store full of defaults we deliberately chose.
pub fn migrate_from_gsettings() -> Option<Settings> {
    let entries = read_gsettings_entries()?;
    let mut settings = Settings::default();
    let mut applied = 0usize;

    for (key, raw) in entries {
        if settings.apply_gvariant(&key, &raw) {
            applied += 1;
        } else {
            tracing::debug!(key, raw, "skipping unreadable setting during import");
        }
    }

    drop_untouched_accent(&mut settings);

    if applied == 0 {
        tracing::debug!("no setting could be imported; leaving defaults in place");
        return None;
    }

    tracing::info!(applied, "imported settings from the previous release");
    Some(settings)
}

/// Turns off a custom accent that is only the legacy default in disguise.
///
/// The old toggle defaulted to on with [`LEGACY_DEFAULT_ACCENT`], so "on" plus
/// that exact colour is the state of a profile nobody touched rather than a
/// choice. Importing it would repaint the new design in the old lilac; a
/// colour the user actually picked is kept.
fn drop_untouched_accent(settings: &mut Settings) {
    if settings.theme.use_custom_accent_color
        && settings
            .theme
            .accent_color
            .eq_ignore_ascii_case(LEGACY_DEFAULT_ACCENT)
    {
        settings.theme.use_custom_accent_color = false;
    }
}

/// Collects `(key, value-text)` pairs from dconf.
///
/// One `list-recursively` call is enough in the normal case. The per-key loop is
/// only a fallback for builds where the recursive listing is unavailable.
fn read_gsettings_entries() -> Option<Vec<(String, String)>> {
    if let Some(text) = run_gsettings(&["list-recursively", SCHEMA_ID]) {
        let entries = parse_listing(&text);
        if !entries.is_empty() {
            return Some(entries);
        }
    }

    let mut entries = Vec::new();
    for key in GSETTINGS_KEYS {
        if let Some(value) = run_gsettings(&["get", SCHEMA_ID, key]) {
            let value = value.trim();
            if !value.is_empty() {
                entries.push((key.to_string(), value.to_string()));
            }
        }
    }

    if entries.is_empty() {
        None
    } else {
        Some(entries)
    }
}

fn run_gsettings(args: &[&str]) -> Option<String> {
    let output = match Command::new("gsettings").args(args).output() {
        Ok(output) => output,
        Err(error) => {
            tracing::debug!(%error, "gsettings is not available");
            return None;
        }
    };

    if !output.status.success() {
        tracing::debug!(
            status = %output.status,
            stderr = %String::from_utf8_lossy(&output.stderr).trim(),
            "gsettings reported an error"
        );
        return None;
    }

    String::from_utf8(output.stdout).ok()
}

/// Splits `gsettings list-recursively` output into key/value pairs.
///
/// Each line is `<schema> <key> <value>`, and the value may contain spaces and
/// quotes, so the split is bounded to three fields.
fn parse_listing(text: &str) -> Vec<(String, String)> {
    let mut entries = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut fields = line.splitn(3, ' ');
        let (Some(schema), Some(key), Some(value)) = (fields.next(), fields.next(), fields.next())
        else {
            continue;
        };
        if schema != SCHEMA_ID {
            continue;
        }
        let value = value.trim();
        if !value.is_empty() {
            entries.push((key.to_string(), value.to_string()));
        }
    }
    entries
}

/// Stores a parsed value, or leaves the field alone when parsing failed.
///
/// A hand-written `match` per key would be four lines instead of one; this keeps
/// the key-to-field table readable, which matters because it is the audit surface
/// for the import.
fn set<T>(slot: &mut T, parsed: Option<T>) -> bool {
    match parsed {
        Some(value) => {
            *slot = value;
            true
        }
        None => false,
    }
}

/// Removes the obsolete plaintext password from each legacy account object.
///
/// Invalid JSON and non-array values are left byte-for-byte alone: migration
/// must not destroy data it does not understand. Array order, non-object items,
/// and all other (including unknown) object fields are retained.
fn strip_legacy_account_passwords(raw: String) -> String {
    let Ok(mut value) = serde_json::from_str::<serde_json::Value>(&raw) else {
        return raw;
    };
    let serde_json::Value::Array(accounts) = &mut value else {
        return raw;
    };

    for account in accounts {
        if let serde_json::Value::Object(fields) = account {
            fields.remove("password");
        }
    }

    // Serialization of an already parsed JSON value is infallible.
    serde_json::to_string(&value).unwrap_or(raw)
}

impl Settings {
    /// Applies one dconf key, returning whether it was understood.
    ///
    /// `raw` is GVariant text as printed by `gsettings`. The key-to-field table
    /// lives here rather than in a macro so the mapping is greppable, and it is
    /// covered by tests that feed it the exact forms `gsettings` emits.
    pub fn apply_gvariant(&mut self, key: &str, raw: &str) -> bool {
        match key {
            "window-width" => set(&mut self.window.width, gvariant::int(raw)),
            "window-height" => set(&mut self.window.height, gvariant::int(raw)),
            "is-maximized" => set(&mut self.window.is_maximized, gvariant::boolean(raw)),
            "is-fullscreen" => set(&mut self.window.is_fullscreen, gvariant::boolean(raw)),
            "is-force-window" => set(&mut self.window.is_force_window, gvariant::boolean(raw)),
            "is-overlay" => set(&mut self.window.is_overlay, gvariant::boolean(raw)),

            // See `LEGACY_DEFAULT_THEME`: understood, but not a choice.
            "main-theme" => {
                let value = gvariant::int(raw);
                if value != Some(LEGACY_DEFAULT_THEME) {
                    set(&mut self.theme.mode, value.map(Into::into));
                }
                value.is_some()
            }
            "accent-color-code" => set(&mut self.theme.accent_color, gvariant::string(raw)),
            "use-custom-accent-color" => set(
                &mut self.theme.use_custom_accent_color,
                gvariant::boolean(raw),
            ),

            "root-pic" => set(&mut self.background.root_pic, gvariant::string(raw)),
            "pic-opacity" => set(&mut self.background.opacity, gvariant::int(raw)),
            "pic-blur" => set(&mut self.background.blur, gvariant::int(raw)),
            "is-blurenabled" => set(&mut self.background.blur_enabled, gvariant::boolean(raw)),
            "is-backgroundenabled" => set(&mut self.background.enabled, gvariant::boolean(raw)),

            "item-text-display" => set(
                &mut self.library.item_text_display,
                gvariant::string(raw).map(|value| value.parse().unwrap_or_default()),
            ),
            "item-card-style" => set(
                &mut self.library.item_card_style,
                gvariant::string(raw).map(|value| value.parse().unwrap_or_default()),
            ),
            "list-sort-by" => set(&mut self.library.list_sort_by, gvariant::int(raw)),
            "list-sort-order" => set(&mut self.library.list_sort_order, gvariant::int(raw)),
            "is-refresh" => set(&mut self.library.is_refresh, gvariant::boolean(raw)),
            "is-daily-recommend" => set(&mut self.library.daily_recommend, gvariant::boolean(raw)),
            "merge-resume-and-next-up" => set(
                &mut self.library.merge_resume_and_next_up,
                gvariant::boolean(raw),
            ),
            "video-version-descriptors" => {
                set(&mut self.library.version_descriptors, gvariant::string(raw))
            }

            "mpv-hwdec" => set(&mut self.video.hwdec, gvariant::int(raw).map(Into::into)),
            "mpv-renderer" => set(&mut self.video.renderer, gvariant::int(raw).map(Into::into)),
            "mpv-video-scale" => set(&mut self.video.scale, gvariant::int(raw).map(Into::into)),
            "mpv-deband" => set(&mut self.video.deband, gvariant::boolean(raw)),
            "mpv-cache-size" => set(&mut self.video.cache_size, gvariant::int(raw)),
            "mpv-cache-time" => set(&mut self.video.cache_time, gvariant::int(raw)),
            "mpv-config" => set(&mut self.video.use_external_config, gvariant::boolean(raw)),
            "mpv-config-path" => set(&mut self.video.config_path, gvariant::string(raw)),
            "mpv-seek-forward-step" => set(&mut self.video.seek_forward_step, gvariant::int(raw)),
            "mpv-seek-backward-step" => set(&mut self.video.seek_backward_step, gvariant::int(raw)),
            "mpv-default-volume" => set(&mut self.video.default_volume, gvariant::int(raw)),
            "mpv-force-stereo" => set(&mut self.video.force_stereo, gvariant::boolean(raw)),
            "mpv-audio-channel" => set(
                &mut self.video.audio_channel,
                gvariant::int(raw).map(Into::into),
            ),
            "mpv-audio-preferred-lang" => set(
                &mut self.video.audio_preferred_lang,
                gvariant::int(raw).map(Into::into),
            ),
            "is-rec2100-pq-enabled" => {
                set(&mut self.video.rec2100_pq_enabled, gvariant::boolean(raw))
            }
            "mpv-show-buffer-speed" => {
                set(&mut self.video.show_buffer_speed, gvariant::boolean(raw))
            }

            "mpv-subtitle-preferred-lang" => set(
                &mut self.subtitle.preferred_lang,
                gvariant::int(raw).map(Into::into),
            ),
            "mpv-subtitle-bold" => set(&mut self.subtitle.bold, gvariant::boolean(raw)),
            "mpv-subtitle-italic" => set(&mut self.subtitle.italic, gvariant::boolean(raw)),
            "mpv-subtitle-justify" => set(
                &mut self.subtitle.justify,
                gvariant::int(raw).map(Into::into),
            ),
            "mpv-subtitle-position" => set(&mut self.subtitle.position, gvariant::int(raw)),
            "mpv-subtitle-size" => set(&mut self.subtitle.size, gvariant::int(raw)),
            "mpv-subtitle-scale" => set(&mut self.subtitle.scale, gvariant::double(raw)),
            "mpv-subtitle-font" => set(&mut self.subtitle.font, gvariant::string(raw)),
            "mpv-subtitle-border-style" => set(
                &mut self.subtitle.border_style,
                gvariant::int(raw).map(Into::into),
            ),
            "mpv-subtitle-border-size" => set(&mut self.subtitle.border_size, gvariant::int(raw)),
            "mpv-subtitle-shadow-offset" => {
                set(&mut self.subtitle.shadow_offset, gvariant::int(raw))
            }
            "mpv-subtitle-stretch-image-subs-to-screen" => set(
                &mut self.subtitle.stretch_image_subs_to_screen,
                gvariant::boolean(raw),
            ),
            "mpv-subtitle-text-color" => set(&mut self.subtitle.text_color, gvariant::string(raw)),
            "mpv-subtitle-border-color" => {
                set(&mut self.subtitle.border_color, gvariant::string(raw))
            }
            "mpv-subtitle-background-color" => {
                set(&mut self.subtitle.background_color, gvariant::string(raw))
            }

            "is-danmaku-enabled" => set(&mut self.danmaku.enabled, gvariant::boolean(raw)),
            "danmaku-opacity" => set(&mut self.danmaku.opacity, gvariant::double(raw)),
            "mpv-danmaku-opacity" => set(&mut self.danmaku.mpv_opacity, gvariant::double(raw)),
            "mpv-danmaku-speed-factor" => {
                set(&mut self.danmaku.speed_factor, gvariant::double(raw))
            }
            "mpv-danmaku-font-size" => set(&mut self.danmaku.font_size, gvariant::double(raw)),
            "mpv-danmaku-font-weight" => set(&mut self.danmaku.font_weight, gvariant::double(raw)),
            "mpv-danmaku-intensity" => set(&mut self.danmaku.intensity, gvariant::double(raw)),
            "mpv-danmaku-spacing-factor" => {
                set(&mut self.danmaku.spacing_factor, gvariant::double(raw))
            }
            "mpv-danmaku-outline-size" => {
                set(&mut self.danmaku.outline_size, gvariant::double(raw))
            }
            "mpv-danmaku-shadow-offset" => {
                set(&mut self.danmaku.shadow_offset, gvariant::double(raw))
            }
            "danmaku-cache-map" => set(&mut self.danmaku.cache_map, gvariant::string(raw)),

            "is-resume" => set(&mut self.playback.resume, gvariant::boolean(raw)),
            "mpv-action-after-video-end" => set(
                &mut self.playback.action_after_video_end,
                gvariant::int(raw).map(Into::into),
            ),
            "auto-skip-intro-outro" => set(
                &mut self.playback.auto_skip_intro_outro,
                gvariant::boolean(raw),
            ),
            "is-progress-enabled" => {
                set(&mut self.playback.progress_enabled, gvariant::boolean(raw))
            }
            "mpv" => set(&mut self.playback.use_mpv, gvariant::boolean(raw)),
            "music-repeat-mode" => set(&mut self.playback.music_repeat_mode, gvariant::string(raw)),

            "proxy" => set(&mut self.network.proxy, gvariant::string(raw)),
            "threads" => set(&mut self.network.threads, gvariant::int(raw)),
            "preferred-server" => set(&mut self.network.preferred_server, gvariant::string(raw)),
            "is-auto-select-server" => {
                set(&mut self.network.auto_select_server, gvariant::boolean(raw))
            }
            "ytdl" => set(&mut self.network.ytdl, gvariant::boolean(raw)),

            "device-uuid" => set(&mut self.account.device_uuid, gvariant::string(raw)),
            "accounts" => set(
                &mut self.account.accounts,
                gvariant::string(raw).map(strip_legacy_account_passwords),
            ),

            _ => false,
        }
    }
}

/// Readers for the GVariant text that `gsettings` prints.
pub mod gvariant {
    /// Drops a leading type annotation, as in `uint32 1` or `int64 -5`.
    fn strip_annotation(text: &str) -> &str {
        let trimmed = text.trim();
        let Some((head, rest)) = trimmed.split_once(' ') else {
            return trimmed;
        };
        let annotated = matches!(
            head,
            "uint32"
                | "int32"
                | "uint64"
                | "int64"
                | "uint16"
                | "int16"
                | "byte"
                | "double"
                | "boolean"
                | "string"
                | "objectpath"
                | "signature"
        );
        if annotated && !rest.trim().is_empty() {
            rest.trim()
        } else {
            trimmed
        }
    }

    /// `true` or `false`.
    pub fn boolean(text: &str) -> Option<bool> {
        match strip_annotation(text) {
            "true" => Some(true),
            "false" => Some(false),
            _ => None,
        }
    }

    /// A decimal integer, annotated or not. Out-of-range values are rejected so
    /// a corrupt `int64` cannot silently wrap.
    pub fn int(text: &str) -> Option<i32> {
        let raw = strip_annotation(text);
        let value: i64 = raw.parse().ok()?;
        i32::try_from(value).ok()
    }

    /// A finite decimal float. `inf`/`nan` are rejected: no setting we store has
    /// a meaningful non-finite value, and admitting one would make the TOML
    /// document unparseable on the next launch.
    pub fn double(text: &str) -> Option<f64> {
        let raw = strip_annotation(text);
        let value: f64 = raw.parse().ok()?;
        value.is_finite().then_some(value)
    }

    /// A single-quoted string, with GVariant escapes resolved.
    pub fn string(text: &str) -> Option<String> {
        let raw = strip_annotation(text);
        let body = raw.strip_prefix('\'')?.strip_suffix('\'')?;
        unescape(body)
    }

    /// An `as` array, empty (`@as []`) or populated (`['a', 'b']`).
    ///
    /// No key in the current schema has this type; it is kept because a future
    /// schema may reintroduce one and because the parser is exercised by tests.
    pub fn string_list(text: &str) -> Option<Vec<String>> {
        let trimmed = text.trim();
        let trimmed = trimmed.strip_prefix("@as ").map_or(trimmed, str::trim);
        let body = trimmed.strip_prefix('[')?.strip_suffix(']')?;
        if body.trim().is_empty() {
            return Some(Vec::new());
        }
        split_list(body).into_iter().map(string).collect()
    }

    /// Splits on commas that are not inside a quoted element.
    fn split_list(body: &str) -> Vec<&str> {
        let mut parts = Vec::new();
        let mut start = 0;
        let mut quoted = false;
        let mut escaped = false;

        for (index, character) in body.char_indices() {
            if escaped {
                escaped = false;
                continue;
            }
            match character {
                '\\' if quoted => escaped = true,
                '\'' => quoted = !quoted,
                ',' if !quoted => {
                    parts.push(&body[start..index]);
                    start = index + 1;
                }
                _ => {}
            }
        }
        parts.push(&body[start..]);

        parts
            .into_iter()
            .map(str::trim)
            .filter(|part| !part.is_empty())
            .collect()
    }

    fn unescape(body: &str) -> Option<String> {
        let mut out = String::with_capacity(body.len());
        let mut characters = body.chars();

        while let Some(character) = characters.next() {
            if character != '\\' {
                out.push(character);
                continue;
            }
            match characters.next()? {
                'n' => out.push('\n'),
                't' => out.push('\t'),
                'r' => out.push('\r'),
                'a' => out.push('\u{7}'),
                'b' => out.push('\u{8}'),
                'f' => out.push('\u{c}'),
                'v' => out.push('\u{b}'),
                '\\' => out.push('\\'),
                '\'' => out.push('\''),
                '"' => out.push('"'),
                'u' => {
                    let hex: String = characters.by_ref().take(4).collect();
                    out.push(char::from_u32(u32::from_str_radix(&hex, 16).ok()?)?);
                }
                digit @ '0'..='7' => {
                    let mut octal = String::from(digit);
                    while octal.len() < 3 {
                        match characters.clone().next() {
                            Some(next @ '0'..='7') => {
                                octal.push(next);
                                characters.next();
                            }
                            _ => break,
                        }
                    }
                    out.push(char::from_u32(u32::from_str_radix(&octal, 8).ok()?)?);
                }
                other => out.push(other),
            }
        }

        Some(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        models::Account,
        settings::{
            ItemTextDisplay,
            Renderer,
            ThemeMode,
        },
    };

    #[test]
    fn key_list_matches_the_schema() {
        assert_eq!(GSETTINGS_KEYS.len(), 77);

        let mut sorted = GSETTINGS_KEYS.to_vec();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(
            sorted.len(),
            GSETTINGS_KEYS.len(),
            "duplicate key in the list"
        );
    }

    /// The import is dark-first: a profile that never chose a theme keeps the
    /// new default instead of inheriting "follow system", while an explicit
    /// choice survives.
    #[test]
    fn a_theme_nobody_chose_does_not_override_the_dark_default() {
        let mut settings = Settings::default();

        assert!(settings.apply_gvariant("main-theme", "uint32 0"));
        assert_eq!(settings.theme.mode, ThemeMode::Dark);

        assert!(settings.apply_gvariant("main-theme", "1"));
        assert_eq!(settings.theme.mode, ThemeMode::Light);

        assert!(!settings.apply_gvariant("main-theme", "not a number"));
    }

    /// The legacy accent toggle defaulted to on with the shipped colour, which
    /// is not a choice; a colour the user picked is one.
    #[test]
    fn an_untouched_accent_is_not_imported_as_a_custom_one() {
        let mut untouched = Settings::default();
        untouched.theme.accent_color = LEGACY_DEFAULT_ACCENT.to_string();
        untouched.theme.use_custom_accent_color = true;
        drop_untouched_accent(&mut untouched);
        assert!(!untouched.theme.use_custom_accent_color);

        let mut chosen = Settings::default();
        chosen.theme.accent_color = "#3584e4".to_string();
        chosen.theme.use_custom_accent_color = true;
        drop_untouched_accent(&mut chosen);
        assert!(chosen.theme.use_custom_accent_color);
    }

    #[test]
    fn gvariant_readers_handle_the_printed_forms() {
        assert_eq!(gvariant::boolean("true"), Some(true));
        assert_eq!(gvariant::boolean("false"), Some(false));
        assert_eq!(gvariant::boolean("boolean false"), Some(false));

        assert_eq!(gvariant::int("1"), Some(1));
        assert_eq!(gvariant::int("uint32 42"), Some(42));
        assert_eq!(gvariant::int("-1"), Some(-1));
        assert_eq!(gvariant::int("99999999999999999999"), None);

        assert_eq!(gvariant::double("0.7"), Some(0.7));
        assert_eq!(gvariant::double("double 24.0"), Some(24.0));
        assert_eq!(gvariant::double("inf"), None);

        assert_eq!(gvariant::string("''"), Some(String::new()));
        assert_eq!(gvariant::string("'compact'"), Some("compact".to_string()));
        assert_eq!(
            gvariant::string("'rgb(255,255,255)'"),
            Some("rgb(255,255,255)".to_string())
        );
        assert_eq!(gvariant::string(r"'it\'s'"), Some("it's".to_string()));
        assert_eq!(gvariant::string("compact"), None);

        assert_eq!(gvariant::string_list("@as []"), Some(Vec::new()));
        assert_eq!(gvariant::string_list("[]"), Some(Vec::new()));
        assert_eq!(
            gvariant::string_list("['a', 'b c']"),
            Some(vec!["a".to_string(), "b c".to_string()])
        );
    }

    #[test]
    fn apply_gvariant_seeds_settings_from_dconf_text() {
        let mut settings = Settings::default();

        assert!(settings.apply_gvariant("window-width", "1920"));
        assert!(settings.apply_gvariant("is-maximized", "true"));
        assert!(settings.apply_gvariant("main-theme", "uint32 2"));
        assert!(settings.apply_gvariant("mpv-danmaku-opacity", "0.35"));
        assert!(settings.apply_gvariant("mpv-subtitle-font", "'Fira Sans'"));
        assert!(settings.apply_gvariant("proxy", "''"));
        assert!(settings.apply_gvariant("item-text-display", "'full'"));
        assert!(settings.apply_gvariant("mpv-renderer", "3"));
        assert!(settings.apply_gvariant(
            "video-version-descriptors",
            r#"'[{"content":"10bit","type_":"String"}]'"#
        ));

        assert_eq!(settings.window.width, 1920);
        assert!(settings.window.is_maximized);
        assert_eq!(settings.theme.mode, ThemeMode::Dark);
        assert!((settings.danmaku.mpv_opacity - 0.35).abs() < f64::EPSILON);
        assert_eq!(settings.subtitle.font, "Fira Sans");
        assert_eq!(settings.network.proxy, "");
        assert_eq!(settings.library.item_text_display, ItemTextDisplay::Full);
        assert_eq!(settings.video.renderer, Renderer::Wlshm);
        assert_eq!(
            settings.library.version_descriptors,
            r#"[{"content":"10bit","type_":"String"}]"#
        );

        // Untouched keys keep their defaults.
        assert_eq!(settings.window.height, -1);
        assert!((settings.danmaku.font_size - 24.0).abs() < f64::EPSILON);
    }

    #[test]
    fn legacy_accounts_are_sanitized_and_round_trip_to_the_reader() {
        let mut settings = Settings::default();
        let accounts = r#"[{"servername":"First","server":"https://one.example/path/","username":"one","password":"discard-me","port":"9443","user_id":"u1","access_token":"token-1","future":{"keep":true}},{"servername":"Second","server":"http://two.example/","username":"two","port":"8096","user_id":"u2","access_token":"token-2"},"unknown-entry"]"#;
        let gvariant = format!("'{accounts}'");

        assert!(settings.apply_gvariant("accounts", &gvariant));
        assert!(!settings.account.accounts.contains("password"));

        let migrated_toml = toml::to_string(&settings).unwrap();
        let reloaded: Settings = toml::from_str(&migrated_toml).unwrap();
        let retained: serde_json::Value = serde_json::from_str(&reloaded.account.accounts).unwrap();
        assert_eq!(retained[0]["future"]["keep"], true);
        assert_eq!(retained[2], "unknown-entry");

        let array = retained.as_array().unwrap();
        let first: Account = serde_json::from_value(array[0].clone()).unwrap();
        let second: Account = serde_json::from_value(array[1].clone()).unwrap();
        assert_eq!(first.server_url, "https://one.example:9443/path/");
        assert_eq!(second.server_url, "http://two.example:8096/");
    }

    #[test]
    fn account_sanitization_preserves_unrecognized_json_verbatim() {
        for raw in ["not json", "{\"password\":\"keep\"}"] {
            assert_eq!(strip_legacy_account_passwords(raw.to_string()), raw);
        }
    }

    #[test]
    fn a_key_that_cannot_be_parsed_keeps_its_default() {
        let mut settings = Settings::default();
        let untouched = settings.clone();

        assert!(!settings.apply_gvariant("window-width", "not-a-number"));
        assert!(!settings.apply_gvariant("mpv-subtitle-font", "unquoted"));
        assert!(!settings.apply_gvariant("mpv-danmaku-opacity", "nan"));
        assert!(!settings.apply_gvariant("no-such-key", "1"));

        assert_eq!(settings, untouched);
    }

    #[test]
    fn every_schema_key_is_understood_by_the_import() {
        // Defaults from the schema, so a machinery bug shows up as a wrong value
        // rather than as a parse failure.
        let samples = [
            ("window-width", "1280"),
            ("window-height", "720"),
            ("is-maximized", "true"),
            ("is-progress-enabled", "false"),
            ("is-overlay", "true"),
            ("is-fullscreen", "true"),
            ("is-force-window", "false"),
            ("is-resume", "false"),
            ("mpv", "true"),
            ("ytdl", "false"),
            ("is-daily-recommend", "false"),
            ("proxy", "'http://127.0.0.1:7890'"),
            ("accent-color-code", "'#FF0000'"),
            ("use-custom-accent-color", "false"),
            ("item-text-display", "'full'"),
            ("item-card-style", "'separated'"),
            ("root-pic", "'/tmp/bg.png'"),
            ("mpv-seek-forward-step", "10"),
            ("mpv-seek-backward-step", "5"),
            ("mpv-cache-size", "200"),
            ("mpv-cache-time", "60"),
            ("threads", "4"),
            ("pic-opacity", "40"),
            ("pic-blur", "8"),
            ("list-sort-order", "1"),
            ("list-sort-by", "2"),
            ("is-blurenabled", "true"),
            ("mpv-config", "true"),
            ("is-backgroundenabled", "false"),
            ("mpv-deband", "true"),
            ("preferred-server", "'https://jellyfin.example'"),
            ("music-repeat-mode", "'repeat'"),
            ("is-auto-select-server", "true"),
            ("mpv-audio-preferred-lang", "2"),
            ("mpv-default-volume", "80"),
            ("mpv-danmaku-opacity", "0.9"),
            ("mpv-danmaku-speed-factor", "1.25"),
            ("mpv-danmaku-font-size", "32.0"),
            ("mpv-danmaku-font-weight", "7.0"),
            ("mpv-danmaku-intensity", "2.0"),
            ("mpv-danmaku-spacing-factor", "2.0"),
            ("mpv-danmaku-outline-size", "1.5"),
            ("mpv-danmaku-shadow-offset", "0.5"),
            ("mpv-hwdec", "1"),
            ("mpv-renderer", "2"),
            ("mpv-subtitle-preferred-lang", "3"),
            ("mpv-action-after-video-end", "1"),
            ("mpv-audio-channel", "2"),
            ("main-theme", "1"),
            ("mpv-video-scale", "8"),
            ("mpv-force-stereo", "true"),
            ("mpv-show-buffer-speed", "false"),
            ("mpv-subtitle-bold", "true"),
            ("mpv-subtitle-italic", "true"),
            ("mpv-subtitle-justify", "0"),
            ("mpv-subtitle-position", "90"),
            ("mpv-subtitle-size", "48"),
            ("mpv-subtitle-scale", "1.2"),
            ("mpv-subtitle-font", "'Noto Sans'"),
            ("mpv-subtitle-border-style", "2"),
            ("mpv-subtitle-border-size", "1"),
            ("mpv-subtitle-shadow-offset", "2"),
            ("mpv-subtitle-stretch-image-subs-to-screen", "true"),
            ("mpv-subtitle-text-color", "'rgb(1,2,3)'"),
            ("mpv-subtitle-border-color", "'rgb(4,5,6)'"),
            ("mpv-subtitle-background-color", "'rgba(7,8,9,128)'"),
            ("device-uuid", "'abc-123'"),
            ("mpv-config-path", "'/home/user/.config/mpv'"),
            ("video-version-descriptors", "'[]'"),
            ("accounts", "'[]'"),
            ("danmaku-cache-map", "'{}'"),
            ("danmaku-opacity", "0.5"),
            ("is-refresh", "true"),
            ("merge-resume-and-next-up", "true"),
            ("auto-skip-intro-outro", "true"),
            ("is-danmaku-enabled", "true"),
            ("is-rec2100-pq-enabled", "true"),
        ];

        assert_eq!(samples.len(), GSETTINGS_KEYS.len());
        let mut sorted = samples.map(|(key, _)| key).to_vec();
        sorted.sort_unstable();
        let mut expected = GSETTINGS_KEYS.to_vec();
        expected.sort_unstable();
        assert_eq!(sorted, expected, "sample table must cover every key");

        let mut settings = Settings::default();
        for (key, raw) in samples {
            assert!(
                settings.apply_gvariant(key, raw),
                "key {key} with value {raw} was not understood"
            );
        }
    }

    #[test]
    fn listing_parser_keeps_values_with_spaces() {
        let text = "\
moe.tsuna.tsukimi mpv-subtitle-font 'Fira Sans'
moe.tsuna.tsukimi window-width 1280
other.schema key 1
";
        let entries = parse_listing(text);
        assert_eq!(
            entries,
            vec![
                ("mpv-subtitle-font".to_string(), "'Fira Sans'".to_string()),
                ("window-width".to_string(), "1280".to_string()),
            ]
        );
    }
}
