//! Typed sections of the settings document.
//!
//! Each struct is one TOML table. Every field names one key of the retired
//! `moe.tsuna.tsukimi` GSettings schema with the redundant section prefix
//! dropped: `video.hwdec` is `mpv-hwdec`, `danmaku.opacity` is
//! `mpv-danmaku-opacity`. The doc comment on each field records the original
//! key so the two lists can be audited against each other.
//!
//! Defaults are copied verbatim from the schema, so a user who never touched a
//! setting gets exactly the old behaviour.
//!
//! Integer-valued schema keys are enums here. Serde cannot express a non-string
//! `rename`, so the mapping is an explicit `From<i32>`/`Into<i32>` pair whose
//! discriminants are the schema's own numbers. A value outside the documented
//! range is kept verbatim in `Unrecognized` rather than failing the whole
//! document: one stale dconf value must not wipe every other setting.

use serde::{
    Deserialize,
    Serialize,
};
use std::{
    convert::Infallible,
    str::FromStr,
};

/// Declares an enum with the same name/value mapping as an integer schema key.
macro_rules! int_enum {
    (
        $(#[$meta:meta])*
        $vis:vis enum $name:ident($default:ident) {
            $(
                $(#[$vmeta:meta])*
                $variant:ident => $value:literal
            ),+ $(,)?
        }
    ) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
        #[serde(into = "i32", from = "i32")]
        $vis enum $name {
            $( $(#[$vmeta])* $variant, )+
            /// A value this build does not know, preserved verbatim.
            Unrecognized(i32),
        }

        impl Default for $name {
            fn default() -> Self {
                Self::$default
            }
        }

        impl $name {
            /// The integer the schema stores for this variant.
            pub const fn value(self) -> i32 {
                match self {
                    $( Self::$variant => $value, )+
                    Self::Unrecognized(value) => value,
                }
            }
        }

        impl From<i32> for $name {
            fn from(value: i32) -> Self {
                match value {
                    $( $value => Self::$variant, )+
                    other => Self::Unrecognized(other),
                }
            }
        }

        impl From<$name> for i32 {
            fn from(value: $name) -> Self {
                value.value()
            }
        }
    };
}

/// Declares an enum for a string schema key whose description enumerates the
/// accepted values.
macro_rules! str_enum {
    (
        $(#[$meta:meta])*
        $vis:vis enum $name:ident($default:ident) {
            $(
                $(#[$vmeta:meta])*
                $variant:ident => $value:literal
            ),+ $(,)?
        }
    ) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
        $vis enum $name {
            $( $(#[$vmeta])* #[serde(rename = $value)] $variant, )+
            /// A string this build does not know.
            #[serde(other)]
            Unrecognized,
        }

        impl Default for $name {
            fn default() -> Self {
                Self::$default
            }
        }

        impl FromStr for $name {
            type Err = Infallible;

            fn from_str(text: &str) -> Result<Self, Self::Err> {
                Ok(match text {
                    $( $value => Self::$variant, )+
                    _ => Self::Unrecognized,
                })
            }
        }

        impl $name {
            /// The string the schema stores for this variant, for the known
            /// spellings only; an unknown value has no textual form.
            pub const fn as_str(self) -> Option<&'static str> {
                match self {
                    $( Self::$variant => Some($value), )+
                    Self::Unrecognized => None,
                }
            }
        }

        impl std::fmt::Display for $name {
            fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter.write_str(self.as_str().unwrap_or(""))
            }
        }
    };
}

int_enum! {
    /// `main-theme`
    pub enum ThemeMode(Auto) {
        /// Follow the desktop preference.
        Auto => 0,
        Light => 1,
        Dark => 2,
    }
}

impl ThemeMode {
    /// The string form `theme.mode` used before the schema key became an enum.
    ///
    /// The UI's theme chooser keys off `"light"`/`"dark"`/`"system"`, so this
    /// bridge keeps that match expression working while the stored value stays
    /// the schema's integer.
    pub const fn as_preference(self) -> &'static str {
        match self {
            Self::Auto => "system",
            Self::Light => "light",
            Self::Dark => "dark",
            Self::Unrecognized(_) => "system",
        }
    }
}

str_enum! {
    /// `item-text-display`
    pub enum ItemTextDisplay(Compact) {
        Compact => "compact",
        Full => "full",
    }
}

str_enum! {
    /// `item-card-style`
    pub enum ItemCardStyle(Integrated) {
        Integrated => "integrated",
        Separated => "separated",
    }
}

int_enum! {
    /// `mpv-hwdec`
    ///
    /// The default is `AutoSafe`, not the schema's old `0`: hardware decoding is
    /// what makes a 4K stream playable on a laptop, and mpv's `auto-safe`
    /// already falls back to software when no decoder is usable. Because `0`
    /// was also the old schema's default, a stored `No` only means "software"
    /// when [`VideoSettings::hwdec_configured`] says the user picked it; see
    /// [`VideoSettings::effective_hwdec`].
    pub enum Hwdec(AutoSafe) {
        No => 0,
        AutoSafe => 1,
        Vaapi => 2,
    }
}

int_enum! {
    /// `mpv-renderer`: how mpv hands decoded frames to the compositor.
    pub enum Renderer(Automatic) {
        /// Let mpv pick.
        Automatic => 0,
        /// Vulkan with linux-dmabuf.
        Vulkan => 1,
        /// OpenGL/EGL with linux-dmabuf.
        OpenGl => 2,
        /// Shared-memory fallback, no dmabuf.
        Wlshm => 3,
    }
}

int_enum! {
    /// `mpv-video-scale`: the scaler passed to mpv's `scale` option.
    pub enum VideoScale(Lanczos) {
        Lanczos => 0,
        Bilinear => 1,
        EwaLanczos => 2,
        Mitchell => 3,
        Hermite => 4,
        Oversample => 5,
        Linear => 6,
        EwaHanning => 7,
        EwaLanczosSharp => 8,
    }
}

int_enum! {
    /// `mpv-audio-channel`.
    pub enum AudioChannel(Auto) {
        Auto => 0,
        AutoSafe => 1,
        Mono => 2,
        /// The schema description calls this "Dual"; the legacy matcher passed
        /// `stereo` to mpv, which is the value that actually has an effect.
        Stereo => 3,
    }
}

int_enum! {
    /// `mpv-audio-preferred-lang` and `mpv-subtitle-preferred-lang`.
    pub enum PreferredLanguage(None) {
        /// No preference: always the stream's default track.
        None => 0,
        English => 1,
        Chinese => 2,
        Japanese => 3,
    }
}

int_enum! {
    /// `mpv-action-after-video-end`.
    pub enum ActionAfterVideoEnd(PlayNext) {
        PlayNext => 0,
        Loop => 1,
        Stop => 2,
    }
}

int_enum! {
    /// `mpv-subtitle-justify`.
    pub enum SubtitleJustify(Center) {
        Left => 0,
        Center => 1,
        Right => 2,
    }
}

int_enum! {
    /// `mpv-subtitle-border-style`.
    pub enum SubtitleBorderStyle(OutlineAndShadow) {
        OutlineAndShadow => 0,
        OpaqueBox => 1,
        BackgroundBox => 2,
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct WindowSettings {
    /// `window-width`. `-1` means "no stored size", not a zero-width window.
    pub width: i32,
    /// `window-height`.
    pub height: i32,
    /// `is-maximized`
    pub is_maximized: bool,
    /// `is-fullscreen`
    pub is_fullscreen: bool,
    /// `is-force-window`: keep the window alive when playback ends.
    pub is_force_window: bool,
    /// `is-overlay`: the sidebar overlays content instead of collapsing it.
    pub is_overlay: bool,
    /// Draw the window titlebar ourselves instead of letting the compositor.
    ///
    /// This has no retired GSettings key: the GTK build always used the
    /// platform's decorations. It is off by default so an upgrade keeps that
    /// behaviour, and on means `open_main_window` requests client-side
    /// decorations and the root view paints the titlebar and resize edges.
    pub client_side_decorations: bool,
}

impl Default for WindowSettings {
    fn default() -> Self {
        Self {
            width: -1,
            height: -1,
            is_maximized: false,
            is_fullscreen: false,
            is_force_window: true,
            is_overlay: false,
            client_side_decorations: false,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct ThemeSettings {
    /// `main-theme`
    pub mode: ThemeMode,
    /// `accent-color-code`, `#RRGGBB`.
    pub accent_color: String,
    /// `use-custom-accent-color`
    pub use_custom_accent_color: bool,
}

impl Default for ThemeSettings {
    fn default() -> Self {
        Self {
            // DESIGN.md §2.1 is dark-first, so a profile that has never been
            // touched opens dark. "Follow system" stays one click away in
            // Settings; it is simply not what a media player shows first.
            mode: ThemeMode::Dark,
            accent_color: "#AEB5FA".to_string(),
            // The neutral near-white accent is the design's own (§2.1: "the
            // artwork supplies the colour"). A custom accent is opt-in, so the
            // stored colour above is inert until the user turns the toggle on.
            use_custom_accent_color: false,
        }
    }
}

/// The artwork painted behind the library.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct BackgroundSettings {
    /// `root-pic`, an absolute path, or empty for none.
    pub root_pic: String,
    /// `pic-opacity`, percent.
    pub opacity: i32,
    /// `pic-blur`, radius.
    pub blur: i32,
    /// `is-blurenabled`
    pub blur_enabled: bool,
    /// `is-backgroundenabled`
    pub enabled: bool,
}

impl Default for BackgroundSettings {
    fn default() -> Self {
        Self {
            root_pic: String::new(),
            opacity: 15,
            blur: 15,
            blur_enabled: false,
            enabled: true,
        }
    }
}

/// How library items are listed and how the home rows behave.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct LibrarySettings {
    /// `item-text-display`
    pub item_text_display: ItemTextDisplay,
    /// `item-card-style`
    pub item_card_style: ItemCardStyle,
    /// `list-sort-by`
    pub list_sort_by: i32,
    /// `list-sort-order`
    pub list_sort_order: i32,
    /// `is-refresh`: refresh the home rows when returning to them.
    pub is_refresh: bool,
    /// `is-daily-recommend`: show the Daily Recommend row.
    pub daily_recommend: bool,
    /// `merge-resume-and-next-up`: fold Next Up into Continue Watching.
    pub merge_resume_and_next_up: bool,
    /// `video-version-descriptors`.
    ///
    /// Kept as the schema's raw JSON string (default `[]`) rather than a typed
    /// list: the element shape belongs to the media layer, and the schema's own
    /// description (`[(descriptor, is_regex, weight)]`) disagrees with the JSON
    /// the legacy code actually wrote (`[{"content":…,"type_":…}]`), where
    /// `type_` is `"String"` or `"Regex"`. Keeping the bytes verbatim means a
    /// user's preference list survives that ambiguity instead of being dropped.
    pub version_descriptors: String,
}

impl Default for LibrarySettings {
    fn default() -> Self {
        Self {
            item_text_display: ItemTextDisplay::Compact,
            item_card_style: ItemCardStyle::Integrated,
            list_sort_by: 5,
            list_sort_order: 0,
            is_refresh: false,
            daily_recommend: true,
            merge_resume_and_next_up: false,
            version_descriptors: "[]".to_string(),
        }
    }
}

/// Everything that configures mpv as a decode/render engine.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct VideoSettings {
    /// `mpv-hwdec`
    pub hwdec: Hwdec,
    /// Whether [`VideoSettings::hwdec`] is the user's own choice.
    ///
    /// Files written before this field existed carry the schema's old default
    /// (`Hwdec::No`) whether or not anybody chose it. Treating that as a
    /// deliberate request for software decoding would pin every upgraded profile
    /// to the CPU, so an unset value is read as "never chosen" and
    /// [`VideoSettings::effective_hwdec`] raises it to hardware decoding. The
    /// settings screen sets this to `true` the moment the value is edited.
    pub hwdec_configured: bool,
    /// `mpv-renderer`
    pub renderer: Renderer,
    /// `mpv-video-scale`
    pub scale: VideoScale,
    /// `mpv-deband`
    pub deband: bool,
    /// `mpv-cache-size`, MiB of demuxer cache.
    pub cache_size: i32,
    /// `mpv-cache-time`, seconds.
    pub cache_time: i32,
    /// `mpv-config`: load an external mpv configuration at all.
    pub use_external_config: bool,
    /// `mpv-config-path`; the literal string `None` means "mpv's default".
    pub config_path: String,
    /// `mpv-seek-forward-step`
    pub seek_forward_step: i32,
    /// `mpv-seek-backward-step`
    pub seek_backward_step: i32,
    /// `mpv-default-volume`, 0-100.
    pub default_volume: i32,
    /// `mpv-force-stereo`
    pub force_stereo: bool,
    /// `mpv-audio-channel`
    pub audio_channel: AudioChannel,
    /// `mpv-audio-preferred-lang`
    pub audio_preferred_lang: PreferredLanguage,
    /// `is-rec2100-pq-enabled`
    pub rec2100_pq_enabled: bool,
    /// `mpv-show-buffer-speed`: the top-left buffer speed label.
    pub show_buffer_speed: bool,
}

impl Default for VideoSettings {
    fn default() -> Self {
        Self {
            hwdec: Hwdec::AutoSafe,
            hwdec_configured: false,
            renderer: Renderer::Automatic,
            scale: VideoScale::Lanczos,
            deband: false,
            cache_size: 100,
            cache_time: 300,
            use_external_config: false,
            config_path: "None".to_string(),
            seek_forward_step: 20,
            seek_backward_step: 85,
            default_volume: 75,
            force_stereo: false,
            audio_channel: AudioChannel::Auto,
            audio_preferred_lang: PreferredLanguage::None,
            rec2100_pq_enabled: false,
            show_buffer_speed: true,
        }
    }
}

impl VideoSettings {
    /// The decoder to ask mpv for, honouring the stored choice.
    ///
    /// `hwdec_configured` is the whole distinction between the two meanings of
    /// `No`: a file from the GTK build carries the schema's old default `0`
    /// without ever recording a choice, while the Settings screen writes `true`
    /// on every hardware-decoding edit, including the edit that selects `No`.
    /// The former becomes `AutoSafe` (nobody asked for software decoding); the
    /// latter is returned untouched (the user explicitly did).
    pub fn effective_hwdec(&self) -> Hwdec {
        match self.hwdec {
            Hwdec::No if !self.hwdec_configured => Hwdec::AutoSafe,
            other => other,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct SubtitleSettings {
    /// `mpv-subtitle-preferred-lang`
    pub preferred_lang: PreferredLanguage,
    /// `mpv-subtitle-bold`
    pub bold: bool,
    /// `mpv-subtitle-italic`
    pub italic: bool,
    /// `mpv-subtitle-justify`
    pub justify: SubtitleJustify,
    /// `mpv-subtitle-position`, 0-150 in mpv's scale.
    pub position: i32,
    /// `mpv-subtitle-size`
    pub size: i32,
    /// `mpv-subtitle-scale`
    pub scale: f64,
    /// `mpv-subtitle-font`, empty for mpv's default.
    pub font: String,
    /// `mpv-subtitle-border-style`
    pub border_style: SubtitleBorderStyle,
    /// `mpv-subtitle-border-size`
    pub border_size: i32,
    /// `mpv-subtitle-shadow-offset`
    pub shadow_offset: i32,
    /// `mpv-subtitle-stretch-image-subs-to-screen`
    pub stretch_image_subs_to_screen: bool,
    /// `mpv-subtitle-text-color`, `rgb(r,g,b)` or `rgba(r,g,b,a)`.
    pub text_color: String,
    /// `mpv-subtitle-border-color`
    pub border_color: String,
    /// `mpv-subtitle-background-color`
    pub background_color: String,
}

impl Default for SubtitleSettings {
    fn default() -> Self {
        Self {
            preferred_lang: PreferredLanguage::None,
            bold: false,
            italic: false,
            justify: SubtitleJustify::Center,
            position: 100,
            size: 55,
            scale: 1.0,
            font: String::new(),
            border_style: SubtitleBorderStyle::OutlineAndShadow,
            border_size: 3,
            shadow_offset: 0,
            stretch_image_subs_to_screen: false,
            text_color: "rgb(255,255,255)".to_string(),
            border_color: "rgb(0,0,0)".to_string(),
            background_color: "rgba(0,0,0,0)".to_string(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct DanmakuSettings {
    /// `is-danmaku-enabled`
    pub enabled: bool,
    /// `danmaku-opacity`.
    ///
    /// A second, independent opacity key that the schema keeps alongside
    /// `mpv-danmaku-opacity`. Nothing in the legacy tree read it, so it is
    /// preserved here rather than folded into `mpv_opacity`.
    pub opacity: f64,
    /// `mpv-danmaku-opacity`. This is the one the legacy danmaku panel bound
    /// and the one the renderer should use.
    pub mpv_opacity: f64,
    /// `mpv-danmaku-speed-factor`
    pub speed_factor: f64,
    /// `mpv-danmaku-font-size`, in points.
    pub font_size: f64,
    /// `mpv-danmaku-font-weight`, a font weight index (8 is bold).
    pub font_weight: f64,
    /// `mpv-danmaku-intensity`: 0 quarter, 1 half, 2 full, 3 allow overlay.
    pub intensity: f64,
    /// `mpv-danmaku-spacing-factor`, line spacing multiplier.
    pub spacing_factor: f64,
    /// `mpv-danmaku-outline-size`
    pub outline_size: f64,
    /// `mpv-danmaku-shadow-offset`
    pub shadow_offset: f64,
    /// `danmaku-cache-map`.
    ///
    /// Raw JSON object (default `{}`) mapping a cache key to a cached match.
    /// Kept as a string for the same reason as `version_descriptors`: the entry
    /// shape is owned by the danmaku layer, not the settings layer.
    pub cache_map: String,
}

impl Default for DanmakuSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            opacity: 1.0,
            mpv_opacity: 0.7,
            speed_factor: 1.0,
            font_size: 24.0,
            font_weight: 8.0,
            intensity: 1.0,
            spacing_factor: 1.5,
            outline_size: 1.0,
            shadow_offset: 1.0,
            cache_map: "{}".to_string(),
        }
    }
}

/// What happens around playback, as opposed to how it is decoded.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct PlaybackSettings {
    /// `is-resume`: offer to resume from the last position.
    pub resume: bool,
    /// `mpv-action-after-video-end`
    pub action_after_video_end: ActionAfterVideoEnd,
    /// `auto-skip-intro-outro`
    pub auto_skip_intro_outro: bool,
    /// `is-progress-enabled`.
    ///
    /// No accessor in the legacy tree read this key, so its exact meaning is
    /// unverified; the name and the schema summary both point at playback
    /// progress reporting.
    pub progress_enabled: bool,
    /// `mpv`. Also unused by the legacy tree; the name suggests a switch
    /// between the old GStreamer pipeline and mpv, which the migration makes
    /// moot. Retained so the value is not silently lost.
    pub use_mpv: bool,
    /// `music-repeat-mode`: `""`, `none`, `repeat` or `repeat-one`.
    ///
    /// Left as a plain string because the schema types it `s` and documents no
    /// enumeration, unlike `item-text-display` and friends.
    pub music_repeat_mode: String,
}

impl Default for PlaybackSettings {
    fn default() -> Self {
        Self {
            resume: true,
            action_after_video_end: ActionAfterVideoEnd::PlayNext,
            auto_skip_intro_outro: false,
            progress_enabled: true,
            use_mpv: false,
            music_repeat_mode: String::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct NetworkSettings {
    /// `proxy`, an HTTP proxy URL, or empty for a direct connection.
    pub proxy: String,
    /// `threads`, concurrent request limit.
    pub threads: i32,
    /// `preferred-server`, the last server URL used.
    pub preferred_server: String,
    /// `is-auto-select-server`
    pub auto_select_server: bool,
    /// `ytdl`.
    ///
    /// The schema summary marks this deprecated and nothing read it, but a
    /// user's value must not vanish on upgrade.
    pub ytdl: bool,
}

impl Default for NetworkSettings {
    fn default() -> Self {
        Self {
            proxy: String::new(),
            threads: 1,
            preferred_server: String::new(),
            auto_select_server: false,
            ytdl: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct AccountSettings {
    /// `device-uuid`: presented to Jellyfin as this install's device identity.
    pub device_uuid: String,
    /// `accounts`.
    ///
    /// Raw JSON array (default `[]`). It remains text here so unknown fields and
    /// entries survive migration. The migration strips the obsolete plaintext
    /// `password`; `models::Account` accepts both the GTK and current shapes at
    /// the point where a session actually reads the list.
    pub accounts: String,
}

impl Default for AccountSettings {
    fn default() -> Self {
        Self {
            device_uuid: String::new(),
            accounts: "[]".to_string(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::Settings;

    #[test]
    fn theme_mode_round_trips_through_its_integer() {
        for mode in [ThemeMode::Auto, ThemeMode::Light, ThemeMode::Dark] {
            assert_eq!(ThemeMode::from(mode.value()), mode);
        }
        assert_eq!(ThemeMode::Auto.value(), 0);
        assert_eq!(ThemeMode::Light.value(), 1);
        assert_eq!(ThemeMode::Dark.value(), 2);
    }

    #[test]
    fn theme_mode_exposes_the_legacy_preference_string() {
        assert_eq!(ThemeMode::Auto.as_preference(), "system");
        assert_eq!(ThemeMode::Light.as_preference(), "light");
        assert_eq!(ThemeMode::Dark.as_preference(), "dark");
        assert_eq!(ThemeMode::Unrecognized(9).as_preference(), "system");
    }

    #[test]
    fn string_enums_match_the_schema_spellings() {
        assert_eq!(ItemTextDisplay::Compact.to_string(), "compact");
        assert_eq!(ItemTextDisplay::Full.to_string(), "full");
        assert_eq!(ItemCardStyle::Integrated.to_string(), "integrated");
        assert_eq!(ItemCardStyle::Separated.to_string(), "separated");
    }

    #[test]
    fn integer_enums_match_the_schema_descriptions() {
        assert_eq!(Hwdec::AutoSafe.value(), 1);
        assert_eq!(Renderer::Wlshm.value(), 3);
        assert_eq!(VideoScale::EwaLanczosSharp.value(), 8);
        assert_eq!(AudioChannel::Stereo.value(), 3);
        assert_eq!(PreferredLanguage::Japanese.value(), 3);
        assert_eq!(ActionAfterVideoEnd::Loop.value(), 1);
        assert_eq!(SubtitleJustify::Center.value(), 1);
        assert_eq!(SubtitleBorderStyle::BackgroundBox.value(), 2);
    }

    #[test]
    fn window_decorations_default_to_the_platform() {
        // Opt-in: a profile that upgrades from the GTK build has no key to
        // migrate, and requesting CSD would replace the titlebar it already has.
        assert!(!WindowSettings::default().client_side_decorations);
    }

    #[test]
    fn a_new_profile_asks_for_auto_safe_and_records_no_choice() {
        let settings = Settings::default();
        assert_eq!(settings.video.hwdec, Hwdec::AutoSafe);
        assert!(!settings.video.hwdec_configured);
        assert_eq!(settings.video.effective_hwdec(), Hwdec::AutoSafe);

        let text = toml::to_string_pretty(&settings).expect("defaults must serialise");
        assert!(text.contains("hwdec = 1"), "{text}");
        assert!(text.contains("hwdec_configured = false"), "{text}");

        let parsed: Settings = toml::from_str(&text).expect("defaults must parse back");
        assert_eq!(parsed.video.hwdec, Hwdec::AutoSafe);
        assert!(!parsed.video.hwdec_configured);
        assert_eq!(parsed.video.effective_hwdec(), Hwdec::AutoSafe);
    }

    #[test]
    fn an_upgraded_profile_with_the_old_default_decodes_in_hardware() {
        // The GTK schema's default was `mpv-hwdec = 0`, and a file upgraded from
        // it has no `hwdec_configured` key, so that zero is not a request for
        // software decoding.
        let settings: Settings =
            toml::from_str("[video]\nhwdec = 0\n").expect("an upgraded file must parse");

        assert_eq!(settings.video.hwdec, Hwdec::No);
        assert!(!settings.video.hwdec_configured);
        assert_eq!(settings.video.effective_hwdec(), Hwdec::AutoSafe);
    }

    #[test]
    fn an_explicit_software_choice_survives_a_round_trip() {
        let mut settings = Settings::default();
        settings.video.hwdec = Hwdec::No;
        // Exactly what the Settings screen writes when "None" is chosen.
        settings.video.hwdec_configured = true;

        let text = toml::to_string_pretty(&settings).expect("an explicit choice must serialise");
        assert!(text.contains("hwdec = 0"), "{text}");
        assert!(text.contains("hwdec_configured = true"), "{text}");

        let parsed: Settings = toml::from_str(&text).expect("an explicit choice must parse back");
        assert_eq!(parsed.video.hwdec, Hwdec::No);
        assert!(parsed.video.hwdec_configured);
        assert_eq!(parsed.video.effective_hwdec(), Hwdec::No);
    }

    #[test]
    fn a_future_hwdec_value_is_preserved_for_the_mapping_to_downgrade() {
        let settings: Settings =
            toml::from_str("[video]\nhwdec = 99\n").expect("an unknown value must not fail");

        assert_eq!(settings.video.hwdec, Hwdec::Unrecognized(99));
        // The schema keeps what it does not understand; `media::options` is the
        // layer that decides what mpv is asked for.
        assert_eq!(settings.video.effective_hwdec(), Hwdec::Unrecognized(99));
    }
}
