//! Settings to mpv: the one place that knows what a `VideoSettings` means to the
//! engine.
//!
//! # Why this is a separate module
//!
//! Two different consumers need the same answer: [`crate::media::service`] builds
//! a player at startup and wants the options that must exist **before**
//! `mpv_initialize`; a user changing the subtitle colour at runtime wants the
//! **property** writes that a live player accepts. Both are derivations of the
//! settings document, so both are here, and neither touches an `MpvPlayer`.
//! Everything in this module is pure: `PlayerOptions` is plain data, and every
//! function is total. That is what lets the mapping be asserted for every enum
//! variant without libmpv, a decode thread, or a display.
//!
//! # What cannot be mapped, and why
//!
//! The GTK build configured mpv through `mutsumi`'s initializer, which accepted
//! any option name as a string. Two of the settings it fed have no honest
//! equivalent on this path, and inventing one would be worse than dropping it:
//!
//! * **`video.renderer`** (`gpu-context`/`vo`) chose between Vulkan, OpenGL,
//!   `wlshm` and mpv's own pick. GPUI on Linux has no GPU texture import, so
//!   frames arrive as CPU BGRA through `MPV_RENDER_API_TYPE_SW`
//!   (CONTRACT.md constraint 2). `tsukimi-mpv` hardcodes `vo=libmpv` plus that
//!   software context, so there is no renderer to choose. Mapping the setting
//!   would make the UI claim a choice the engine cannot honour.
//! * **`video.rec2100_pq_enabled`** was a GDK HDR flag, set through
//!   `mutsumi::enable_gdk_hdr`. The software path hands the UI 8-bit sRGB bytes
//!   in a `bgr0` buffer, so an HDR signal cannot survive it even if mpv asked the
//!   compositor for one (`target-colorspace-hint`). Dropped, not faked.
//! * **`video.show_buffer_speed`** drives a label the new player does not draw;
//!   it is a UI concern with no mpv property.
//! * **`video.use_external_config` / `config_path`** would be `config`/
//!   `config-dir`, but `MpvOptions` carries neither and `tsukimi-mpv`'s
//!   `configure()` pins `config=false` so the UI owns all state. Reachable only
//!   by changing `tsukimi-mpv`, which this agent does not own; recorded here and
//!   in the hand-off report rather than worked around.
//!
//! Every other setting maps to a real mpv option name, and those names were
//! checked against the `mpv --list-options` of the mpv on this machine
//! (v0.42.0) rather than copied from the legacy crate blindly. The two places
//! where the check changed the answer are noted inline.

use tsukimi_core::settings::{
    AudioChannel,
    Hwdec,
    PreferredLanguage,
    Renderer,
    SubtitleBorderStyle,
    SubtitleJustify,
    SubtitleSettings,
    VideoScale,
    VideoSettings,
};
use tsukimi_mpv::{
    DEFAULT_PIXEL_FORMAT,
    MpvOptions,
    PropertyValue,
};
use tsukimi_platform::i18n::t;

use crate::media::danmaku::{
    DanmakuStyle,
    Intensity,
};

/// One mpv property write, in a form that can be compared in a test.
///
/// [`PropertyValue`] is a plain data enum, but it derives only `Debug`/`Clone`,
/// so a test could not assert on the mapping. This mirror derives `PartialEq`
/// and converts at the boundary, which is the whole reason it exists.
#[derive(Debug, Clone, PartialEq)]
pub enum Setting {
    Flag(bool),
    Int(i64),
    Number(f64),
    Text(String),
}

impl Setting {
    pub fn to_property(&self) -> PropertyValue {
        match self {
            Self::Flag(flag) => PropertyValue::Flag(*flag),
            Self::Int(int) => PropertyValue::Int(*int),
            Self::Number(number) => PropertyValue::Double(*number),
            Self::Text(text) => PropertyValue::Str(text.clone()),
        }
    }
}

/// Everything the engine must be told, split by when it can be told.
///
/// `mpv` carries the options that are only read at initialisation. `properties`
/// are writes that a live player also accepts, so the same list serves a settings
/// change without restarting playback.
/// `PartialEq` compares the property list and the seek steps but not `mpv`:
/// `MpvOptions` derives no `PartialEq` (`LogLevel` is an FFI enum without one), so
/// the engine options are compared through their mapped fields in the tests.
#[derive(Debug, Clone)]
pub struct PlayerOptions {
    /// Options for [`tsukimi_mpv::MpvPlayer::new`]. The caller decides `video`.
    pub mpv: MpvOptions,
    /// Post-initialisation property writes, in the order they should be applied.
    pub properties: Vec<(&'static str, Setting)>,
    /// Forward seek step in seconds, from `mpv-seek-forward-step`.
    ///
    /// Not an mpv option: the legacy player used it for its own `forward` action,
    /// so it travels with the options for the same reason the properties do —
    /// the caller that opens a stream is the caller that seeks in it.
    pub seek_forward_step: i32,
    /// Backward seek step in seconds, from `mpv-seek-backward-step`.
    pub seek_backward_step: i32,
}

impl PlayerOptions {
    /// Derives the engine options from the settings document.
    ///
    /// `video` selects the family: `true` builds the video player (software
    /// render context, `vo=libmpv`), `false` the audio-only one (`vid=no`, no
    /// renderer). mpv decides this per core, which is why the caller must pass
    /// it rather than expecting the settings to say.
    pub fn from_settings(
        video: &VideoSettings, subtitle: &SubtitleSettings, video_mode: bool,
    ) -> Self {
        let mut properties: Vec<(&'static str, Setting)> = Vec::new();

        // `scale` is an option, but `MpvOptions` does not carry it and it is
        // readable and writable at runtime, so it goes through the property path.
        if let Some(scale) = video_scale(video.scale) {
            properties.push(("scale", Setting::Text(scale.to_string())));
        }
        properties.push(("deband", Setting::Flag(video.deband)));

        // MiB of demuxer cache. Verified against mpv 0.42.0: a value of `0MiB` is
        // accepted by the option parser but makes the demuxer fail with "Too
        // many packets in the demuxer packet queues" on the first read, so the
        // floor is 1 MiB rather than 0. `cache-secs` of 0, by contrast, really
        // does mean "no time-based cap" and is passed through.
        let cache_mib = video.cache_size.max(1);
        properties.push((
            "demuxer-max-bytes",
            Setting::Text(format!("{cache_mib}MiB")),
        ));
        properties.push((
            "cache-secs",
            Setting::Number(f64::from(video.cache_time.max(0))),
        ));

        // Audio and subtitle track preferences. mpv matches these as a prefix
        // list, so each language is spelled the way both mpv and Jellyfin tag it.
        if let Some(alang) = preferred_language(video.audio_preferred_lang) {
            properties.push(("alang", Setting::Text(alang.to_string())));
        }
        if let Some(slang) = preferred_language(subtitle.preferred_lang) {
            properties.push(("slang", Setting::Text(slang.to_string())));
        }

        // Subtitle presentation. The legacy build applied these through the
        // initializer; they are properties, so the same values are re-appliable
        // from a settings dialog later.
        properties.push(("sub-bold", Setting::Flag(subtitle.bold)));
        properties.push(("sub-italic", Setting::Flag(subtitle.italic)));
        properties.push((
            "sub-justify",
            Setting::Text(sub_justify(subtitle.justify).to_string()),
        ));
        // `sub-pos` and `sub-font-size` have hard ranges in mpv (0-150 and
        // 1-9000). A settings file with a stale out-of-range value would have the
        // write rejected, so it is clamped here instead of logged as an error.
        properties.push((
            "sub-pos",
            Setting::Number(f64::from(subtitle.position.clamp(0, 150))),
        ));
        properties.push((
            "sub-font-size",
            Setting::Number(f64::from(subtitle.size.clamp(1, 9000))),
        ));
        properties.push(("sub-scale", Setting::Number(subtitle.scale.max(0.0))));
        // An empty font means "mpv's default", so the property is left unset
        // rather than written as an empty string, which mpv would try to resolve.
        if !subtitle.font.trim().is_empty() {
            properties.push(("sub-font", Setting::Text(subtitle.font.clone())));
        }
        properties.push((
            "sub-border-style",
            Setting::Text(sub_border_style(subtitle.border_style).to_string()),
        ));
        properties.push((
            "sub-border-size",
            Setting::Number(f64::from(subtitle.border_size.max(0))),
        ));
        properties.push((
            "sub-shadow-offset",
            Setting::Number(f64::from(subtitle.shadow_offset.max(0))),
        ));
        properties.push((
            "stretch-image-subs-to-screen",
            Setting::Flag(subtitle.stretch_image_subs_to_screen),
        ));
        // mpv wants `#AARRGGBB`; the settings store CSS `rgb()`/`rgba()`. Verified
        // against mpv 0.42.0 that `rgb(255,0,0)` is rejected outright ("invalid
        // color") while `#RRGGBBAA`-style hex is accepted, so this conversion is
        // load-bearing rather than cosmetic.
        properties.push((
            "sub-color",
            Setting::Text(mpv_color(&subtitle.text_color, (255, 255, 255, 255))),
        ));
        properties.push((
            "sub-border-color",
            Setting::Text(mpv_color(&subtitle.border_color, (0, 0, 0, 255))),
        ));
        properties.push((
            "sub-back-color",
            Setting::Text(mpv_color(&subtitle.background_color, (0, 0, 0, 0))),
        ));

        // Built from mpv's own defaults rather than by naming every field: this
        // module owns the *mapping*, not the engine's option set, and spelling out
        // ten fields would break every time `MpvOptions` grows one.
        let mut mpv = MpvOptions::default();
        mpv.hwdec = hwdec(video.effective_hwdec()).to_string();
        mpv.audio_channels = audio_channels(video).to_string();
        mpv.subtitle_font_size = f64::from(subtitle.size.clamp(1, 9000));
        // The settings store a 0-100 start level, which is what `volume` means to
        // mpv; `volume-max` is deliberately left at mpv's own default.
        mpv.volume = f64::from(video.default_volume.clamp(0, 100));
        // The UI drives pause: `PlayerView::open` loads the stream and lets mpv
        // play, then reports the state mpv chose. Starting paused would require the
        // view to resume explicitly, which it does not do.
        mpv.pause_on_open = false;
        // Software rendering only: on Linux GPUI exposes no GPU texture import, so
        // frames arrive as CPU BGRA (CONTRACT.md constraint 2).
        mpv.pixel_format = DEFAULT_PIXEL_FORMAT.to_string();
        mpv.video = video_mode;

        Self {
            mpv,
            properties,
            seek_forward_step: video.seek_forward_step,
            seek_backward_step: video.seek_backward_step,
        }
    }

    /// The audio-only variant: identical settings, no video output.
    pub fn audio_from_settings(video: &VideoSettings, subtitle: &SubtitleSettings) -> Self {
        Self::from_settings(video, subtitle, false)
    }

    /// Whether the player this describes renders video.
    pub fn has_video(&self) -> bool {
        self.mpv.video
    }
}

impl Default for PlayerOptions {
    fn default() -> Self {
        Self::from_settings(
            &VideoSettings::default(),
            &SubtitleSettings::default(),
            true,
        )
    }
}

/// `mpv-hwdec` to libmpv's `hwdec`.
///
/// Every value here is a real mpv `hwdec` entry. `auto-safe` is the default: it
/// picks a hardware decoder when one is usable and falls back to software
/// otherwise, and mpv logs which of the two it chose (see
/// `tsukimi-mpv`'s `hwdec-current` report). `no` is only ever requested by a
/// user who turned hardware decoding off in Settings; the schema's old default
/// `No` is raised by [`VideoSettings::effective_hwdec`] before it gets here.
///
/// `Vaapi` maps to `vaapi-copy`, not `vaapi`. This build consumes frames through
/// `MPV_RENDER_API_TYPE_SW` (CONTRACT.md constraint 2), and plain `vaapi` wants
/// the decoded surface to stay on the GPU for a hardware frame output. Without
/// that output mpv falls back to software decoding, which is the opposite of
/// what the user chose. `vaapi-copy` decodes on the VA-API engine and copies the
/// frames back to system memory, which the software context can display.
fn hwdec(setting: Hwdec) -> &'static str {
    match setting {
        Hwdec::No => "no",
        Hwdec::AutoSafe => "auto-safe",
        Hwdec::Vaapi => "vaapi-copy",
        // A value from a newer build is not a name mpv knows; prefer the
        // safe hardware decoder rather than either rejecting it or silently
        // pinning software decoding.
        Hwdec::Unrecognized(_) => "auto-safe",
    }
}

/// `mpv-audio-channel` and `mpv-force-stereo` to `audio-channels`.
///
/// `force_stereo` wins when both are set: it is the narrower statement, and a
/// user who ticked "force stereo" means it regardless of the channel mode.
/// `mpv-force-stereo` had no reader in the GTK build either, so this is the
/// setting's first effect — worth stating rather than silently inheriting.
fn audio_channels(video: &VideoSettings) -> &'static str {
    if video.force_stereo {
        return "stereo";
    }
    match video.audio_channel {
        AudioChannel::Auto => "auto",
        AudioChannel::AutoSafe => "auto-safe",
        AudioChannel::Mono => "mono",
        AudioChannel::Stereo => "stereo",
        AudioChannel::Unrecognized(_) => "auto-safe",
    }
}

/// `mpv-video-scale` to mpv's `scale`.
///
/// All nine names were checked against `mpv --list-options`; `ewa_lanczossharp`
/// and `ewa_lanczos4sharpest` are both real entries and distinct. `None` means
/// "leave mpv's default alone", which is `lanczos` anyway — declining to write a
/// property the user never chose, rather than pinning a value that would then
/// stop following mpv's own default.
fn video_scale(setting: VideoScale) -> Option<&'static str> {
    Some(match setting {
        VideoScale::Lanczos => "lanczos",
        VideoScale::Bilinear => "bilinear",
        VideoScale::EwaLanczos => "ewa_lanczos",
        VideoScale::Mitchell => "mitchell",
        VideoScale::Hermite => "hermite",
        VideoScale::Oversample => "oversample",
        VideoScale::Linear => "linear",
        VideoScale::EwaHanning => "ewa_hanning",
        VideoScale::EwaLanczosSharp => "ewa_lanczossharp",
        VideoScale::Unrecognized(_) => return None,
    })
}

/// `mpv-audio-preferred-lang` / `mpv-subtitle-preferred-lang` to `alang`/`slang`.
///
/// The GTK build wrote a single tag (`eng`, `chs`, `jpn`). `chs` is not an ISO
/// 639 code — real streams are tagged `chi`, `zho` or `zh`, and mpv matches a
/// comma-separated prefix list — so Chinese expands to all three spellings
/// instead of continuing to miss tracks that `chs` never matched. The other two
/// are unambiguous.
fn preferred_language(setting: PreferredLanguage) -> Option<&'static str> {
    match setting {
        PreferredLanguage::None => None,
        PreferredLanguage::English => Some("eng,en"),
        PreferredLanguage::Chinese => Some("chi,zho,chs,zh"),
        PreferredLanguage::Japanese => Some("jpn,ja"),
        PreferredLanguage::Unrecognized(_) => None,
    }
}

/// `mpv-subtitle-justify` to mpv's `sub-justify`.
///
/// mpv's choice list is `auto left center right`. `auto` is only produced for an
/// unrecognised stored value: it is the least surprising fallback, since libass
/// then uses the ASS script's own alignment, which is what the file's author
/// intended.
fn sub_justify(setting: SubtitleJustify) -> &'static str {
    match setting {
        SubtitleJustify::Left => "left",
        SubtitleJustify::Center => "center",
        SubtitleJustify::Right => "right",
        SubtitleJustify::Unrecognized(_) => "auto",
    }
}

/// `mpv-subtitle-border-style` to mpv's `sub-border-style`.
fn sub_border_style(setting: SubtitleBorderStyle) -> &'static str {
    match setting {
        SubtitleBorderStyle::OutlineAndShadow => "outline-and-shadow",
        SubtitleBorderStyle::OpaqueBox => "opaque-box",
        SubtitleBorderStyle::BackgroundBox => "background-box",
        SubtitleBorderStyle::Unrecognized(_) => "outline-and-shadow",
    }
}

/// Converts a CSS `rgb()`/`rgba()` string from the settings to `#AARRGGBB`.
///
/// `fallback` is used for anything unparseable. Returning the fallback rather
/// than an empty string matters: mpv rejects a malformed colour and the property
/// write would be lost, leaving the previous colour on screen with no
/// explanation. Alpha may be given as 0-255 or as 0.0-1.0, because the settings
/// file's own defaults use both forms across keys.
///
/// The advanced-settings page writes through this same function, so a colour
/// chosen there and the same colour re-applied on the next start are byte for
/// byte the property mpv received. The hex form is exact: a normalised
/// `r/g/b/a` form rounds 8-bit channels through `f32` and loses the last step.
pub(crate) fn mpv_color(value: &str, fallback: (u8, u8, u8, u8)) -> String {
    let (red, green, blue, alpha) = parse_color(value).unwrap_or(fallback);
    format!("#{alpha:02X}{red:02X}{green:02X}{blue:02X}")
}

pub(crate) fn parse_color(value: &str) -> Option<(u8, u8, u8, u8)> {
    let text = value.trim();
    let body = text
        .strip_prefix("rgba(")
        .or_else(|| text.strip_prefix("rgb("))?
        .strip_suffix(')')?;

    let mut parts = body.split(',').map(|part| part.trim().parse::<f64>().ok());
    let red = channel(parts.next()??)?;
    let green = channel(parts.next()??)?;
    let blue = channel(parts.next()??)?;
    // `rgb()` has no alpha and means opaque; a fourth, absent component after
    // `rgba(` is a malformed value rather than transparent.
    let alpha = match parts.next() {
        None => 255,
        Some(Some(alpha)) => alpha_channel(alpha)?,
        Some(None) => return None,
    };
    Some((red, green, blue, alpha))
}

/// An r/g/b channel, 0-255.
fn channel(value: f64) -> Option<u8> {
    let rounded = value.round();
    (0.0..=255.0).contains(&rounded).then_some(rounded as u8)
}

/// An alpha channel, accepted as 0-255 or as the 0.0-1.0 fraction CSS allows.
fn alpha_channel(value: f64) -> Option<u8> {
    if (0.0..=1.0).contains(&value) {
        // A fractional alpha is a CSS fraction; 255 saturates exactly.
        return Some((value * 255.0).round() as u8);
    }
    channel(value)
}

/// `settings.danmaku` to the overlay's layout style.
///
/// Two decisions worth recording:
///
/// * **Disabled means zero opacity.** `PlayerView` enables danmaku from
///   `style.opacity > 0.0`, and there is no separate enabled flag in
///   [`DanmakuStyle`], so `enabled: false` is expressed by opening the video with
///   opacity zero rather than by constructing a second style type.
/// * **`mpv_opacity`, not `opacity`,** because the schema documents
///   `mpv-danmaku-opacity` as the one the legacy danmaku panel bound and the one
///   the renderer should use; `danmaku.opacity` has no reader anywhere.
pub fn danmaku_style(settings: &tsukimi_core::settings::DanmakuSettings) -> DanmakuStyle {
    DanmakuStyle {
        // A zero-font-size overlay would collapse every lane; the default keeps a
        // nonsense value from producing an unreadable layer.
        font_size: if settings.font_size > 0.0 {
            settings.font_size
        } else {
            DanmakuStyle::default().font_size
        },
        font_weight: settings.font_weight.round().clamp(0.0, 11.0) as i32,
        intensity: intensity(settings.intensity),
        spacing_factor: settings.spacing_factor.max(1.0) as f32,
        outline_size: settings.outline_size.max(0.0) as f32,
        shadow_offset: settings.shadow_offset.max(0.0) as f32,
        speed_factor: if settings.speed_factor > 0.0 {
            settings.speed_factor
        } else {
            1.0
        },
        opacity: if settings.enabled {
            settings.mpv_opacity.clamp(0.0, 1.0) as f32
        } else {
            0.0
        },
    }
}

/// `mpv-danmaku-intensity` to the engine's lane budget.
fn intensity(value: f64) -> Intensity {
    match value.round() as i32 {
        0 => Intensity::Quarter,
        1 => Intensity::Half,
        2 => Intensity::Full,
        3 => Intensity::Overlay,
        _ => Intensity::default(),
    }
}

/// Whether the settings ask for danmaku at all.
///
/// Separate from [`danmaku_style`] because the player bar wants to say "this is a
/// video with danmaku" without inspecting an opacity.
pub fn danmaku_enabled(settings: &tsukimi_core::settings::DanmakuSettings) -> bool {
    settings.enabled && settings.mpv_opacity > 0.0
}

/// A user-facing description of the unmappable settings, for the report and for
/// a settings screen that wants to explain why a control does nothing.
pub fn unmappable_notes() -> Vec<(&'static str, String)> {
    vec![
        (
            "video.renderer",
            t(
                "Ignored: this build renders video frames on the CPU, so the GPU context is not selectable.",
            ),
        ),
        (
            "video.rec2100_pq_enabled",
            t(
                "Ignored: the software renderer produces 8-bit SDR frames, so HDR output cannot be honoured.",
            ),
        ),
        (
            "video.use_external_config",
            t("Ignored: the player owns its mpv configuration; an external config is not loaded."),
        ),
        (
            "video.show_buffer_speed",
            t("Not wired: the player does not draw a buffer speed label."),
        ),
    ]
}

// A `Renderer` value is deliberately consumed and ignored; naming the arm keeps
// the enum's growth from silently changing behaviour.
#[allow(dead_code)]
fn renderer_is_unmappable(setting: Renderer) -> Option<()> {
    match setting {
        Renderer::Automatic
        | Renderer::Vulkan
        | Renderer::OpenGl
        | Renderer::Wlshm
        | Renderer::Unrecognized(_) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tsukimi_core::settings::DanmakuSettings;

    fn properties_of(
        video: &VideoSettings, subtitle: &SubtitleSettings,
    ) -> Vec<(&'static str, Setting)> {
        PlayerOptions::from_settings(video, subtitle, true).properties
    }

    fn property<'a>(properties: &'a [(&'static str, Setting)], name: &str) -> Option<&'a Setting> {
        properties
            .iter()
            .find(|(key, _)| *key == name)
            .map(|(_, value)| value)
    }

    /// Every `Hwdec` variant, with both meanings of `No`, asserted one by one.
    ///
    /// Written as an exhaustive list rather than a loop over `ALL` because the
    /// point is that adding a variant to the schema must fail to compile here
    /// until its mpv name is decided. `hwdec_configured` is part of every case:
    /// it is what separates an upgraded profile's old default `No` from a user
    /// who explicitly turned hardware decoding off.
    #[test]
    fn every_hwdec_variant_has_an_mpv_name() {
        let cases = [
            // A file upgraded from the GTK build: nobody chose this `No`.
            (Hwdec::No, false, "auto-safe"),
            // The user chose "None" in Settings.
            (Hwdec::No, true, "no"),
            (Hwdec::AutoSafe, false, "auto-safe"),
            (Hwdec::AutoSafe, true, "auto-safe"),
            // Plain `vaapi` needs a hardware frame output the software render
            // context does not have; the copy-back decoder is the one that
            // actually decodes in hardware here.
            (Hwdec::Vaapi, false, "vaapi-copy"),
            (Hwdec::Vaapi, true, "vaapi-copy"),
            // An integer from a newer build must not reach mpv as a bad name.
            (Hwdec::Unrecognized(99), false, "auto-safe"),
            (Hwdec::Unrecognized(99), true, "auto-safe"),
        ];
        for (setting, configured, expected) in cases {
            let options = PlayerOptions::from_settings(
                &VideoSettings {
                    hwdec: setting,
                    hwdec_configured: configured,
                    ..VideoSettings::default()
                },
                &SubtitleSettings::default(),
                true,
            );
            assert_eq!(
                options.mpv.hwdec, expected,
                "hwdec {setting:?}, configured {configured}"
            );
        }
    }

    #[test]
    fn an_explicit_no_is_not_upgraded_to_auto_safe() {
        let upgraded = VideoSettings {
            hwdec: Hwdec::No,
            hwdec_configured: false,
            ..VideoSettings::default()
        };
        let disabled = VideoSettings {
            hwdec: Hwdec::No,
            hwdec_configured: true,
            ..VideoSettings::default()
        };

        let upgraded = PlayerOptions::from_settings(&upgraded, &SubtitleSettings::default(), true);
        let disabled = PlayerOptions::from_settings(&disabled, &SubtitleSettings::default(), true);

        assert_eq!(upgraded.mpv.hwdec, "auto-safe");
        assert_eq!(disabled.mpv.hwdec, "no");
    }

    #[test]
    fn vaapi_uses_the_copy_back_decoder_for_the_software_context() {
        let options = PlayerOptions::from_settings(
            &VideoSettings {
                hwdec: Hwdec::Vaapi,
                hwdec_configured: true,
                ..VideoSettings::default()
            },
            &SubtitleSettings::default(),
            true,
        );

        assert_eq!(options.mpv.hwdec, "vaapi-copy");
        // The reason for the copy-back variant: this player receives CPU frames.
        assert_eq!(options.mpv.pixel_format, DEFAULT_PIXEL_FORMAT);
        assert!(options.mpv.video);
    }

    #[test]
    fn every_video_scale_variant_has_an_mpv_name() {
        let cases = [
            (VideoScale::Lanczos, Some("lanczos")),
            (VideoScale::Bilinear, Some("bilinear")),
            (VideoScale::EwaLanczos, Some("ewa_lanczos")),
            (VideoScale::Mitchell, Some("mitchell")),
            (VideoScale::Hermite, Some("hermite")),
            (VideoScale::Oversample, Some("oversample")),
            (VideoScale::Linear, Some("linear")),
            (VideoScale::EwaHanning, Some("ewa_hanning")),
            (VideoScale::EwaLanczosSharp, Some("ewa_lanczossharp")),
            // Unknown: leave mpv's default rather than pin one.
            (VideoScale::Unrecognized(42), None),
        ];
        for (setting, expected) in cases {
            assert_eq!(video_scale(setting), expected, "scale {setting:?}");
        }
    }

    #[test]
    fn every_audio_channel_variant_has_an_mpv_name() {
        let cases = [
            (AudioChannel::Auto, "auto"),
            (AudioChannel::AutoSafe, "auto-safe"),
            (AudioChannel::Mono, "mono"),
            (AudioChannel::Stereo, "stereo"),
            (AudioChannel::Unrecognized(77), "auto-safe"),
        ];
        for (setting, expected) in cases {
            let video = VideoSettings {
                audio_channel: setting,
                ..VideoSettings::default()
            };
            assert_eq!(audio_channels(&video), expected, "channels {setting:?}");
        }
    }

    #[test]
    fn force_stereo_overrides_the_channel_mode() {
        let video = VideoSettings {
            force_stereo: true,
            audio_channel: AudioChannel::Mono,
            ..VideoSettings::default()
        };
        assert_eq!(
            audio_channels(&video),
            "stereo",
            "an explicit force-stereo wins over the channel mode"
        );
        // And it reaches `MpvOptions`, not just the helper.
        let options = PlayerOptions::from_settings(&video, &SubtitleSettings::default(), true);
        assert_eq!(options.mpv.audio_channels, "stereo");
    }

    #[test]
    fn every_preferred_language_variant_maps_or_declines() {
        let cases = [
            (PreferredLanguage::None, None),
            // The legacy build wrote `eng`; `en` is added because mpv prefix-matches.
            (PreferredLanguage::English, Some("eng,en")),
            (PreferredLanguage::Chinese, Some("chi,zho,chs,zh")),
            (PreferredLanguage::Japanese, Some("jpn,ja")),
            (PreferredLanguage::Unrecognized(9), None),
        ];
        for (setting, expected) in cases {
            assert_eq!(preferred_language(setting), expected, "lang {setting:?}");
        }
    }

    #[test]
    fn language_preferences_reach_alang_and_slang_independently() {
        let video = VideoSettings {
            audio_preferred_lang: PreferredLanguage::Japanese,
            ..VideoSettings::default()
        };
        let subtitle = SubtitleSettings {
            preferred_lang: PreferredLanguage::English,
            ..SubtitleSettings::default()
        };
        let properties = properties_of(&video, &subtitle);
        assert_eq!(
            property(&properties, "alang"),
            Some(&Setting::Text("jpn,ja".into()))
        );
        assert_eq!(
            property(&properties, "slang"),
            Some(&Setting::Text("eng,en".into()))
        );

        // `None` must not write the property at all: an empty list is not the
        // same statement as "leave mpv's own default".
        let none = properties_of(&VideoSettings::default(), &SubtitleSettings::default());
        assert_eq!(property(&none, "alang"), None);
        assert_eq!(property(&none, "slang"), None);
    }

    #[test]
    fn every_justify_variant_has_an_mpv_name() {
        let cases = [
            (SubtitleJustify::Left, "left"),
            (SubtitleJustify::Center, "center"),
            (SubtitleJustify::Right, "right"),
            (SubtitleJustify::Unrecognized(5), "auto"),
        ];
        for (setting, expected) in cases {
            assert_eq!(sub_justify(setting), expected, "justify {setting:?}");
        }
    }

    #[test]
    fn every_border_style_variant_has_an_mpv_name() {
        let cases = [
            (SubtitleBorderStyle::OutlineAndShadow, "outline-and-shadow"),
            (SubtitleBorderStyle::OpaqueBox, "opaque-box"),
            (SubtitleBorderStyle::BackgroundBox, "background-box"),
            (SubtitleBorderStyle::Unrecognized(3), "outline-and-shadow"),
        ];
        for (setting, expected) in cases {
            assert_eq!(sub_border_style(setting), expected, "border {setting:?}");
        }
    }

    /// `Renderer` has no mpv equivalent on this path; the assertion is that the
    /// mapping declines for every variant rather than that it silently picks one.
    #[test]
    fn every_renderer_variant_is_declined() {
        for setting in [
            Renderer::Automatic,
            Renderer::Vulkan,
            Renderer::OpenGl,
            Renderer::Wlshm,
            Renderer::Unrecognized(4),
        ] {
            assert_eq!(renderer_is_unmappable(setting), None);
        }
        // And no `gpu-context` or `vo` write leaks into the property list.
        let properties = properties_of(&VideoSettings::default(), &SubtitleSettings::default());
        assert_eq!(property(&properties, "gpu-context"), None);
        assert_eq!(property(&properties, "vo"), None);
    }

    #[test]
    fn colours_convert_from_css_to_mpv_argb() {
        assert_eq!(mpv_color("rgb(255,255,255)", (0, 0, 0, 0)), "#FFFFFFFF");
        assert_eq!(
            mpv_color("rgba(0,0,0,0)", (255, 255, 255, 255)),
            "#00000000"
        );
        assert_eq!(mpv_color("rgb(0,0,0)", (255, 255, 255, 255)), "#FF000000");
        assert_eq!(mpv_color("rgba(255,0,0,255)", (0, 0, 0, 0)), "#FFFF0000");
        // Fractional alpha, as CSS allows.
        assert_eq!(mpv_color("rgba(0,255,0,0.5)", (0, 0, 0, 0)), "#8000FF00");
        // Unparseable falls back rather than producing a string mpv would reject.
        assert_eq!(mpv_color("not-a-colour", (1, 2, 3, 4)), "#04010203");
        assert_eq!(mpv_color("", (1, 2, 3, 4)), "#04010203");
        assert_eq!(mpv_color("rgb(300,0,0)", (1, 2, 3, 4)), "#04010203");
        assert_eq!(mpv_color("rgb(1,2)", (1, 2, 3, 4)), "#04010203");
    }

    /// A colour stepped on the player page and the same colour re-applied on the
    /// next start must reach mpv as the same exact `#AARRGGBB`, including the
    /// alpha boundaries the RGBA editor exposes.
    #[test]
    fn stepped_subtitle_colours_survive_the_startup_conversion() {
        for (css, expected) in [
            ("rgb(255,254,255)", "#FFFFFEFF"),
            ("rgba(0,0,0,0)", "#00000000"),
            ("rgba(0,0,0,0.0039216)", "#01000000"),
            ("rgba(0,0,0,128)", "#80000000"),
            ("rgb(0,0,0)", "#FF000000"),
        ] {
            let subtitle = SubtitleSettings {
                text_color: css.into(),
                background_color: css.into(),
                ..SubtitleSettings::default()
            };
            let properties = properties_of(&VideoSettings::default(), &subtitle);
            assert_eq!(
                property(&properties, "sub-color"),
                Some(&Setting::Text(expected.into())),
                "the startup path must match the page write for {css}"
            );
            assert_eq!(
                property(&properties, "sub-back-color"),
                Some(&Setting::Text(expected.into()))
            );
        }
    }

    #[test]
    fn subtitle_properties_are_all_present_and_clamped() {
        let subtitle = SubtitleSettings {
            bold: true,
            italic: true,
            justify: SubtitleJustify::Right,
            // Out of mpv's 0-150 range: the write must stay inside it.
            position: 400,
            size: 40,
            scale: 1.5,
            font: "Noto Sans".into(),
            border_style: SubtitleBorderStyle::OpaqueBox,
            border_size: 4,
            shadow_offset: 2,
            stretch_image_subs_to_screen: true,
            ..SubtitleSettings::default()
        };
        let properties = properties_of(&VideoSettings::default(), &subtitle);

        assert_eq!(
            property(&properties, "sub-bold"),
            Some(&Setting::Flag(true))
        );
        assert_eq!(
            property(&properties, "sub-italic"),
            Some(&Setting::Flag(true))
        );
        assert_eq!(
            property(&properties, "sub-justify"),
            Some(&Setting::Text("right".into()))
        );
        assert_eq!(
            property(&properties, "sub-pos"),
            Some(&Setting::Number(150.0))
        );
        assert_eq!(
            property(&properties, "sub-font-size"),
            Some(&Setting::Number(40.0))
        );
        assert_eq!(
            property(&properties, "sub-scale"),
            Some(&Setting::Number(1.5))
        );
        assert_eq!(
            property(&properties, "sub-font"),
            Some(&Setting::Text("Noto Sans".into()))
        );
        assert_eq!(
            property(&properties, "sub-border-style"),
            Some(&Setting::Text("opaque-box".into()))
        );
        assert_eq!(
            property(&properties, "sub-border-size"),
            Some(&Setting::Number(4.0))
        );
        assert_eq!(
            property(&properties, "sub-shadow-offset"),
            Some(&Setting::Number(2.0))
        );
        assert_eq!(
            property(&properties, "stretch-image-subs-to-screen"),
            Some(&Setting::Flag(true))
        );
        assert_eq!(
            property(&properties, "sub-color"),
            Some(&Setting::Text("#FFFFFFFF".into()))
        );
        assert_eq!(
            property(&properties, "sub-border-color"),
            Some(&Setting::Text("#FF000000".into()))
        );
        assert_eq!(
            property(&properties, "sub-back-color"),
            Some(&Setting::Text("#00000000".into()))
        );
    }

    #[test]
    fn an_empty_subtitle_font_does_not_write_the_property() {
        let subtitle = SubtitleSettings {
            font: "   ".into(),
            ..SubtitleSettings::default()
        };
        let properties = properties_of(&VideoSettings::default(), &subtitle);
        assert_eq!(
            property(&properties, "sub-font"),
            None,
            "mpv's default must stay in force rather than being set to a blank name"
        );
    }

    #[test]
    fn cache_settings_map_to_the_demuxer_options() {
        let video = VideoSettings {
            cache_size: 250,
            cache_time: 90,
            ..VideoSettings::default()
        };
        let props = properties_of(&video, &SubtitleSettings::default());
        assert_eq!(
            property(&props, "demuxer-max-bytes"),
            Some(&Setting::Text("250MiB".into()))
        );
        assert_eq!(property(&props, "cache-secs"), Some(&Setting::Number(90.0)));

        // mpv accepts `0MiB` but then fails to demux; the floor keeps a stored
        // zero from turning every stream into a load error.
        let zero = VideoSettings {
            cache_size: 0,
            cache_time: -5,
            ..VideoSettings::default()
        };
        let props = properties_of(&zero, &SubtitleSettings::default());
        assert_eq!(
            property(&props, "demuxer-max-bytes"),
            Some(&Setting::Text("1MiB".into()))
        );
        assert_eq!(property(&props, "cache-secs"), Some(&Setting::Number(0.0)));
    }

    #[test]
    fn volume_and_seek_steps_come_from_the_video_settings() {
        let video = VideoSettings {
            default_volume: 42,
            seek_forward_step: 10,
            seek_backward_step: 5,
            ..VideoSettings::default()
        };
        let options = PlayerOptions::from_settings(&video, &SubtitleSettings::default(), true);
        assert_eq!(options.mpv.volume, 42.0);
        assert_eq!(options.seek_forward_step, 10);
        assert_eq!(options.seek_backward_step, 5);

        // An out-of-range stored volume stays inside mpv's 0-100 start level.
        assert_eq!(options_with_volume(900).mpv.volume, 100.0);
        assert_eq!(options_with_volume(-20).mpv.volume, 0.0);
    }

    /// Builds options from a bare `default_volume`, so a clamp case is one line.
    fn options_with_volume(volume: i32) -> PlayerOptions {
        PlayerOptions::from_settings(
            &VideoSettings {
                default_volume: volume,
                ..VideoSettings::default()
            },
            &SubtitleSettings::default(),
            true,
        )
    }

    #[test]
    fn the_video_flag_selects_the_player_family() {
        let video = VideoSettings::default();
        let subtitle = SubtitleSettings::default();

        let with_video = PlayerOptions::from_settings(&video, &subtitle, true);
        assert!(with_video.mpv.video);
        assert!(with_video.has_video());
        assert_eq!(with_video.mpv.pixel_format, "bgr0");

        let audio = PlayerOptions::audio_from_settings(&video, &subtitle);
        assert!(!audio.mpv.video);
        assert!(!audio.has_video());
        // The non-render options are identical: only the output changes.
        assert_eq!(audio.mpv.hwdec, with_video.mpv.hwdec);
        assert_eq!(audio.mpv.volume, with_video.mpv.volume);
        assert_eq!(audio.properties, with_video.properties);
    }

    #[test]
    fn default_options_match_the_default_settings() {
        let options = PlayerOptions::default();
        let expected = PlayerOptions::from_settings(
            &VideoSettings::default(),
            &SubtitleSettings::default(),
            true,
        );
        assert_eq!(options.properties, expected.properties);
        assert_eq!(options.seek_forward_step, expected.seek_forward_step);
        assert_eq!(options.mpv.hwdec, expected.mpv.hwdec);
        assert_eq!(options.mpv.volume, expected.mpv.volume);
        // The schema's default scaler is Lanczos, and it must be written so the
        // engine agrees with the settings screen.
        assert_eq!(
            property(&options.properties, "scale"),
            Some(&Setting::Text("lanczos".into()))
        );
    }

    #[test]
    fn every_danmaku_intensity_maps() {
        let cases = [
            (0.0, Intensity::Quarter),
            (1.0, Intensity::Half),
            (2.0, Intensity::Full),
            (3.0, Intensity::Overlay),
            // Out of range falls back to the engine's own default.
            (9.0, Intensity::default()),
        ];
        for (value, expected) in cases {
            assert_eq!(intensity(value), expected, "intensity {value}");
        }
    }

    #[test]
    fn danmaku_style_reads_the_mpv_opacity_key_and_disables_at_zero() {
        let enabled = DanmakuSettings {
            enabled: true,
            mpv_opacity: 0.6,
            font_size: 30.0,
            font_weight: 8.0,
            intensity: 2.0,
            spacing_factor: 1.4,
            outline_size: 2.0,
            shadow_offset: 1.0,
            speed_factor: 1.2,
            // The sibling key with no reader must not win.
            opacity: 0.1,
            ..DanmakuSettings::default()
        };
        let style = danmaku_style(&enabled);
        assert!((style.opacity - 0.6).abs() < 1e-6, "mpv_opacity is the key");
        assert_eq!(style.font_size, 30.0);
        assert_eq!(style.font_weight, 8);
        assert_eq!(style.intensity, Intensity::Full);
        assert!(danmaku_enabled(&enabled));

        // Disabled must reach the overlay as zero opacity: `PlayerView` turns
        // danmaku on exactly when opacity is non-zero.
        let disabled = DanmakuSettings {
            enabled: false,
            ..enabled.clone()
        };
        assert_eq!(danmaku_style(&disabled).opacity, 0.0);
        assert!(!danmaku_enabled(&disabled));

        // A zero opacity with the switch on is still off.
        let transparent = DanmakuSettings {
            mpv_opacity: 0.0,
            ..enabled
        };
        assert!(!danmaku_enabled(&transparent));
    }

    #[test]
    fn a_nonsense_danmaku_font_size_keeps_a_readable_default() {
        let settings = DanmakuSettings {
            font_size: 0.0,
            spacing_factor: 0.1,
            speed_factor: 0.0,
            ..DanmakuSettings::default()
        };
        let style = danmaku_style(&settings);
        assert_eq!(style.font_size, DanmakuStyle::default().font_size);
        assert_eq!(style.spacing_factor, 1.0, "lanes must not collapse");
        assert_eq!(style.speed_factor, 1.0);
    }

    /// Each `Setting` must become the `PropertyValue` variant whose native type
    /// matches the mpv property, because mpv reports `PROPERTY_FORMAT` for a
    /// mismatch rather than converting.
    #[test]
    fn settings_convert_to_the_property_values_mpv_expects() {
        assert!(matches!(
            Setting::Flag(true).to_property(),
            PropertyValue::Flag(true)
        ));
        assert!(matches!(
            Setting::Int(3).to_property(),
            PropertyValue::Int(3)
        ));
        assert!(matches!(
            Setting::Number(1.5).to_property(),
            PropertyValue::Double(value) if (value - 1.5).abs() < f64::EPSILON
        ));
        assert!(matches!(
            Setting::Text("x".into()).to_property(),
            PropertyValue::Str(value) if value == "x"
        ));
    }

    #[test]
    fn the_unmappable_settings_are_named_for_the_ui() {
        let notes = unmappable_notes();
        let keys: Vec<&str> = notes.iter().map(|(key, _)| *key).collect();
        assert!(keys.contains(&"video.renderer"));
        assert!(keys.contains(&"video.rec2100_pq_enabled"));
        assert!(keys.contains(&"video.use_external_config"));
        assert!(keys.contains(&"video.show_buffer_speed"));
        assert!(
            notes.iter().all(|(_, text)| !text.is_empty()),
            "a note the UI would render empty is worse than no note"
        );
    }
}
