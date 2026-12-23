//! The player's Advanced Settings page, ported from GTK's
//! `mpv_control_sidebar.ui` + `control_sidebar.rs`.
//!
//! # What the page is
//!
//! GTK put the page behind the sidebar's second tab as an `AdwNavigationPage`
//! containing an `AdwPreferencesPage`: grouped, rounded `AdwPreferencesGroup`
//! cards, `AdwSpinRow`s with a unit subtitle and round `−`/`+` buttons, switch
//! rows, expander rows with a `large-brush-symbolic` reset button, combo rows,
//! radio groups and the dimmed "Not all settings will be saved" footnote. This
//! module rebuilds that shape with GPUI primitives (see [`widgets`]) while
//! keeping the sidebar's width and page header untouched.
//!
//! # What is real, and what is not
//!
//! Every control writes an mpv property or a settings field that already existed
//! in the GTK build. The mapping is the legacy one, including its quirks:
//!
//! * the subtitle/audio delay rows edit **milliseconds** and write `sub-delay`
//!   and `audio-delay` in seconds;
//! * `mpv-hwdec` maps `2` to `vaapi-copy` (see
//!   `options::hwdec`), and an unconfigured `No` is raised by
//!   [`VideoSettings::effective_hwdec`], so the page opens on `auto-safe`;
//! * the audio channel's fourth entry is the legacy `af=pan` stereo inversion,
//!   not an `audio-channels` value. It is session-only: the schema has no enum
//!   value for it, and the GTK build never re-applied the filter on startup, so
//!   saving it would only make the next launch display a mode it did not apply;
//! * the cache rows write `demuxer-max-bytes` as `MiB` text and `cache-secs` in
//!   seconds, as the legacy callbacks did.
//!
//! Rows GTK never bound to settings (offsets, colour grading, deband tuning,
//! aspect, deinterlacing) still edit the running player only; rows it did bind
//! (seek steps, cache, subtitle presentation, audio channel, deband switch,
//! upscaler, end action, hwdec) are written back to [`SettingsHandle`]. That is
//! the original persistence policy, and the footnote says so.
//!
//! **Subtitle Text Font** is a real picker: opening it asks the GPUI text system
//! for the installed families once, caches them and renders the list through
//! `uniform_list`, so a machine with hundreds of fonts still paints only the
//! visible rows. Choosing a family writes `sub-font` and `settings.subtitle.font`
//! immediately; Default writes the empty string mpv treats as "use its own".
//!
//! Anything mpv refuses to read (a build without `deinterlace`, for instance)
//! is drawn disabled with `Unavailable`, never as a switch that flips locally
//! and does nothing. Writes follow the same rule for every control, not just
//! the font and colour rows: a switch, step, combo or reset only updates the row
//! and the settings file after mpv accepted the property. A rejected write is
//! logged with the property and the reason, and leaves the page showing what the
//! player actually has instead of a state it never accepted; a numerical row
//! whose read-back fails shows `Unavailable` in place of a guessed value.
//!
//! # Threading
//!
//! Reading a dozen mpv properties is a synchronous command-thread round-trip, so
//! it never happens in `render`. Opening the page starts one background read
//! ([`PlayerView::refresh_advanced_properties_background`]) from every entry
//! point — the gear, the sidebar tab and the right-click menu — because they all
//! go through the same opener. Its result is applied on the UI thread property
//! by property, skipping any row the user edited while the read was in flight,
//! so a slow read can never overwrite the value the user just chose. A read
//! started before the next file was loaded is tagged with that file and dropped
//! whole on arrival. Edits write one property and read it straight back (the
//! same round-trip the legacy callbacks made), then update the row from that
//! read-back rather than from a local guess.

use std::collections::HashMap;

use super::*;

use gpui::{
    AnyElement,
    Context,
    IntoElement,
    SharedString,
    div,
    px,
    rgb,
};
use tsukimi_core::settings::{
    ActionAfterVideoEnd,
    AudioChannel,
    Hwdec,
    Settings,
    SettingsHandle,
    SubtitleBorderStyle,
    SubtitleJustify,
    VideoScale,
};
use tsukimi_mpv::{
    MpvPlayer,
    PropertyValue,
    PropertyValueOut,
    PropertyValueType,
};

use crate::theme::Theme;

use crate::media::options::{
    mpv_color,
    parse_color as parse_css_color,
};

mod icons;
mod widgets;

#[cfg(test)]
mod tests;

use icons::Icon;
use widgets::{
    SpinRow,
    group_card,
    row_shell,
    spin_row,
};

/// The mpv properties the page mirrors, plus the metadata of each row.
///
/// `ADVANCED_PROPERTIES` lives in the parent module beside the player's other
/// tables; the imports above bring the item and its persisted-field enum in.

// ---------------------------------------------------------------------------
// Page state
// ---------------------------------------------------------------------------

/// Which inline expanders are open.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct Expanded {
    pub(super) subtitle_layout: bool,
    pub(super) subtitle_color: bool,
    pub(super) subtitle_offset: bool,
    pub(super) video_color: bool,
    pub(super) video_deband: bool,
}

/// What a numeric row currently knows.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum NumericState {
    /// The background read has not landed yet.
    Pending,
    /// mpv refused the read, or there is no player.
    Unavailable,
    Value(f64),
}

/// The persisted subtitle presentation values the page edits.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct SubtitleUi {
    pub(super) bold: bool,
    pub(super) italic: bool,
    /// `SubtitleJustify`'s integer: 0 left, 1 center, 2 right.
    pub(super) justify: i32,
    /// `SubtitleBorderStyle`'s integer: 0 outline, 1 opaque box, 2 background.
    pub(super) border_style: i32,
    pub(super) stretch: bool,
    pub(super) text_color: String,
    pub(super) border_color: String,
    pub(super) background_color: String,
    pub(super) font: String,
}

impl Default for SubtitleUi {
    fn default() -> Self {
        Self {
            bold: false,
            italic: false,
            justify: 1,
            border_style: 0,
            stretch: false,
            text_color: "rgb(255,255,255)".to_string(),
            border_color: "rgb(0,0,0)".to_string(),
            background_color: "rgba(0,0,0,0)".to_string(),
            font: String::new(),
        }
    }
}

/// The video/audio choices that live in settings rather than in a numeric row.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct VideoUi {
    pub(super) cache_size: i32,
    pub(super) cache_time: i32,
    /// `VideoScale`'s integer.
    pub(super) scale: i32,
    /// 0 auto, 1 auto-safe, 2 mono, 3 stereo, 4 stereo inverted.
    pub(super) audio_channel: i32,
    /// `Hwdec`'s integer: 0 no, 1 auto-safe, 2 vaapi-copy.
    pub(super) hwdec: i32,
    /// `deband`, also persisted.
    pub(super) deband: bool,
    /// `deinterlace` as mpv reports it; `None` when mpv refused the read.
    pub(super) deinterlace: Option<bool>,
    /// `panscan > 0.5`; `None` when mpv refused the read.
    pub(super) panscan_crop: Option<bool>,
}

impl Default for VideoUi {
    fn default() -> Self {
        Self {
            cache_size: 100,
            cache_time: 300,
            scale: 0,
            audio_channel: 0,
            hwdec: 1,
            deband: false,
            deinterlace: None,
            panscan_crop: None,
        }
    }
}

/// Everything the page remembers between renders.
///
/// None of this is per-frame state: it changes on a click, a read-back or a page
/// open, which is why it can live on [`PlayerView`] without touching the frame
/// pump's bookkeeping.
#[derive(Default)]
pub(super) struct AdvancedUi {
    /// Legacy `hide_cache_speed`: the inverse of `mpv-show-buffer-speed`.
    pub(super) hide_cache_speed: bool,
    pub(super) expanded: Expanded,
    pub(super) subtitle: SubtitleUi,
    pub(super) video: VideoUi,
    /// Which inline choice list (combo) is open, if any.
    pub(super) open_choice: Option<&'static str>,
    /// Whether the subtitle font list is unfolded.
    pub(super) font_picker_open: bool,
    /// Installed families, fetched from the text system the first time the font
    /// picker opens. `None` means "not asked yet"; it is never filled in render.
    pub(super) fonts: Option<Vec<SharedString>>,
    /// Which subtitle colour's RGBA editor is unfolded, if any.
    pub(super) editing_color: Option<ColorSlot>,
    /// Per-property edit serials. A background read captures this map when it
    /// starts; an entry whose serial changed is not applied, so a read in flight
    /// can never undo a fresh click while still filling in every untouched row.
    write_serials: HashMap<&'static str, u64>,
    next_serial: u64,
    /// One background read at a time: clicking the tab repeatedly must not queue
    /// a round-trip per click.
    read_in_flight: bool,
    /// Bumped whenever the view loads a different file. A read captures this and
    /// is dropped on arrival if the file changed while it was in flight, so the
    /// previous episode's values can never describe the new one.
    media_generation: u64,
}

impl AdvancedUi {
    /// Invalidates any read that was started for the file being replaced.
    ///
    /// The in-flight flag is cleared so the new file can start its own read
    /// immediately; the stale task notices the generation mismatch and returns
    /// without touching the page or this flag.
    pub(super) fn invalidate_read(&mut self) {
        self.media_generation = self.media_generation.wrapping_add(1);
        self.read_in_flight = false;
    }
    /// Records that the user just wrote `name`, invalidating older read-backs.
    fn mark_written(&mut self, name: &'static str) {
        self.next_serial += 1;
        self.write_serials.insert(name, self.next_serial);
    }

    /// Takes the values the legacy page bound to `SETTINGS`.
    pub(super) fn sync_from_settings(&mut self, settings: &Settings) {
        self.hide_cache_speed = !settings.video.show_buffer_speed;
        self.video.cache_size = settings.video.cache_size.clamp(50, 3000);
        self.video.cache_time = settings.video.cache_time.clamp(30, 3000);
        self.video.scale = match settings.video.scale {
            VideoScale::Unrecognized(value) => value.clamp(0, 8),
            scale => scale.value(),
        };
        // 0-3 are the schema's values. A file from the GTK build may hold the
        // combo's fourth index; it is shown as the stereo mode it decoded to,
        // because the `af=pan` filter itself was never restored on startup.
        self.video.audio_channel = match settings.video.audio_channel.value() {
            0..=3 => settings.video.audio_channel.value(),
            _ => 3,
        };
        self.video.hwdec = match settings.video.effective_hwdec() {
            Hwdec::No => 0,
            Hwdec::Vaapi => 2,
            _ => 1,
        };
        self.video.deband = settings.video.deband;
        // GTK bound the expander's `expanded` to the switch, so a saved deband
        // opens its tuning rows with the page.
        self.expanded.video_deband = settings.video.deband;

        let subtitle = &settings.subtitle;
        self.subtitle.bold = subtitle.bold;
        self.subtitle.italic = subtitle.italic;
        self.subtitle.justify = subtitle.justify.value().clamp(0, 2);
        self.subtitle.border_style = subtitle.border_style.value().clamp(0, 2);
        self.subtitle.stretch = subtitle.stretch_image_subs_to_screen;
        self.subtitle.text_color = subtitle.text_color.clone();
        self.subtitle.border_color = subtitle.border_color.clone();
        self.subtitle.background_color = subtitle.background_color.clone();
        self.subtitle.font = subtitle.font.clone();
    }
}

// ---------------------------------------------------------------------------
// Click vocabulary
// ---------------------------------------------------------------------------

/// A numeric row's `−`/`+` action.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Step {
    Speed,
    SeekBackward,
    SeekForward,
    CacheSize,
    CacheTime,
    /// A row from `ADVANCED_PROPERTIES`; `+` adds its `step`.
    Property(&'static str),
}

/// A switch row's requested state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Toggle {
    BufferSpeed(bool),
    SubtitleBold(bool),
    SubtitleItalic(bool),
    StretchImageSubs(bool),
    Deband(bool),
    Deinterlace(bool),
}

/// A combo/radio row's option.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ChoiceKey {
    Justify,
    BorderStyle,
    AudioChannel,
    Aspect,
    Upscale,
    EndAction,
    Hwdec,
}

/// An expander row's identity.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Expander {
    SubtitleLayout,
    SubtitleColor,
    SubtitleOffset,
    VideoColor,
    VideoDeband,
}

/// A group's brush reset.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Clear {
    SubtitleLayout,
    SubtitleColor,
    SubtitleOffset,
    Audio,
    VideoColor,
    Deband,
}

/// The colour slots of the Subtitle Color expander.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ColorSlot {
    Text,
    Border,
    Background,
}

// ---------------------------------------------------------------------------
// Read-back
// ---------------------------------------------------------------------------

/// One background read of the page's mpv properties.
struct AdvancedSnapshot {
    values: HashMap<&'static str, Result<PropertyValueOut, String>>,
    deinterlace: Option<bool>,
    panscan_crop: Option<bool>,
}

fn read_advanced_snapshot(player: &MpvPlayer) -> AdvancedSnapshot {
    let mut values = HashMap::with_capacity(ADVANCED_PROPERTIES.len());
    for spec in ADVANCED_PROPERTIES {
        values.insert(
            spec.name,
            player
                .property(spec.name, spec.kind)
                .map(|value| quantize_spec(spec, value))
                .map_err(|error| error.to_string()),
        );
    }
    // Not `ADVANCED_PROPERTIES` rows: one is a choice string, one a double. They
    // are read here so the switches and the aspect combo reflect mpv rather than
    // a remembered guess.
    let deinterlace = player
        .property("deinterlace", PropertyValueType::Str)
        .ok()
        .and_then(|value| value.as_str().map(str::to_string))
        .map(|value| value == "yes");
    let panscan_crop = player
        .property("panscan", PropertyValueType::Double)
        .ok()
        .and_then(|value| value.as_f64())
        .map(|value| value >= 0.5);
    AdvancedSnapshot {
        values,
        deinterlace,
        panscan_crop,
    }
}

/// The spec whose row is `name`.
pub(super) fn advanced_spec(name: &str) -> Option<&'static AdvancedProperty> {
    ADVANCED_PROPERTIES.iter().find(|spec| spec.name == name)
}

/// Rounds a read-back value to the precision its row displays.
///
/// The table states the precision in display units; delay rows show whole
/// milliseconds while mpv stores seconds, so the rounding happens before the
/// scale is divided out.
fn quantize_spec(spec: &AdvancedProperty, value: PropertyValueOut) -> PropertyValueOut {
    let Some(raw) = value.as_f64() else {
        return value;
    };
    if !raw.is_finite() {
        return value;
    }
    let display = raw * spec.scale;
    let factor = 10f64.powi(i32::try_from(spec.decimals.min(6)).unwrap_or(6));
    let rounded = (display * factor).round() / factor;
    let quantized = rounded / spec.scale;
    match spec.kind {
        PropertyValueType::Int => PropertyValueOut::Int(quantized.round() as i64),
        PropertyValueType::Double => PropertyValueOut::Double(quantized),
        PropertyValueType::Flag => PropertyValueOut::Flag(quantized != 0.0),
        PropertyValueType::Str => value,
    }
}

// ---------------------------------------------------------------------------
// Player actions
// ---------------------------------------------------------------------------

impl PlayerView {
    /// Installs the settings document the page writes back to.
    pub(crate) fn set_settings_handle(&mut self, handle: SettingsHandle) {
        let settings = handle.settings();
        self.advanced_ui.sync_from_settings(&settings);
        self.end_action = settings.playback.action_after_video_end;
        self.settings = Some(handle);
    }

    /// Reads every property the page shows, synchronously.
    ///
    /// Only for tests and callers that already have no UI thread to block. The
    /// page itself uses [`Self::refresh_advanced_properties_background`].
    #[cfg(test)]
    pub(super) fn refresh_advanced_properties(&mut self) {
        if let Some(handle) = self.settings.clone() {
            // Re-read the bound values too: another screen may have edited them.
            let settings = handle.settings();
            self.advanced_ui.sync_from_settings(&settings);
            self.end_action = settings.playback.action_after_video_end;
        }
        let Some(player) = &self.player else {
            self.advanced_properties.clear();
            return;
        };
        let snapshot = read_advanced_snapshot(player);
        let serials = self.advanced_ui.write_serials.clone();
        let generation = self.advanced_ui.media_generation;
        self.apply_advanced_snapshot(snapshot, &serials, generation);
    }

    /// Reads the page's properties off the UI thread and applies them on the next
    /// foreground turn.
    pub(super) fn refresh_advanced_properties_background(&mut self, cx: &mut Context<Self>) {
        if let Some(handle) = self.settings.clone() {
            let settings = handle.settings();
            self.advanced_ui.sync_from_settings(&settings);
            self.end_action = settings.playback.action_after_video_end;
        }
        if self.advanced_ui.read_in_flight {
            return;
        }
        let Some(player) = self.player.clone() else {
            self.advanced_properties.clear();
            return;
        };
        self.advanced_ui.read_in_flight = true;
        let serials = self.advanced_ui.write_serials.clone();
        let generation = self.advanced_ui.media_generation;
        let task = cx
            .background_executor()
            .spawn(async move { read_advanced_snapshot(&player) });
        cx.spawn(async move |this, cx| {
            let snapshot = task.await;
            let _ = this.update(cx, |view, cx| {
                view.apply_advanced_snapshot(snapshot, &serials, generation);
                cx.notify();
            });
        })
        .detach();
    }

    /// Merges a read-back, keeping any property edited since it started.
    ///
    /// `serials` is the page's write map at the moment the read was requested.
    /// A property whose current serial differs was written by the user while the
    /// read was in flight, so mpv's older value must not replace the row. A read
    /// whose `generation` is stale belongs to the previous file and is dropped
    /// whole: not even `read_in_flight` is cleared, because a read for the new
    /// file may already own it.
    fn apply_advanced_snapshot(
        &mut self, snapshot: AdvancedSnapshot, serials: &HashMap<&'static str, u64>,
        generation: u64,
    ) {
        if generation != self.advanced_ui.media_generation {
            return;
        }
        self.advanced_ui.read_in_flight = false;
        let unchanged =
            |name: &'static str, ui: &AdvancedUi| ui.write_serials.get(name) == serials.get(name);
        if unchanged("deband", &self.advanced_ui)
            && let Some(on) = snapshot
                .values
                .get("deband")
                .and_then(|value| value.as_ref().ok())
                .and_then(PropertyValueOut::as_bool)
        {
            self.advanced_ui.video.deband = on;
        }
        if unchanged("deinterlace", &self.advanced_ui) {
            self.advanced_ui.video.deinterlace = snapshot.deinterlace;
        }
        if unchanged("panscan", &self.advanced_ui) {
            self.advanced_ui.video.panscan_crop = snapshot.panscan_crop;
        }
        let values = std::mem::take(&mut self.advanced_properties);
        let mut merged = snapshot.values;
        for (name, value) in values {
            if self.advanced_ui.write_serials.get(name) != serials.get(name) {
                merged.insert(name, value);
            }
        }
        self.advanced_properties = merged;
    }

    /// The display value of one numeric row, if mpv answered.
    pub(super) fn advanced_display(&self, name: &'static str) -> NumericState {
        let Some(spec) = advanced_spec(name) else {
            return NumericState::Unavailable;
        };
        match self.advanced_properties.get(name) {
            None => NumericState::Pending,
            Some(Err(_)) => NumericState::Unavailable,
            Some(Ok(value)) => value.as_f64().map_or(NumericState::Unavailable, |raw| {
                NumericState::Value(raw * spec.scale)
            }),
        }
    }

    /// Whether a `−`/`+` button has reached its bound.
    pub(super) fn advanced_at_bounds(&self, name: &'static str, value: f64) -> (bool, bool) {
        advanced_spec(name).map_or((false, false), |spec| {
            (
                value <= spec.min + spec.step / 2.0,
                value >= spec.max - spec.step / 2.0,
            )
        })
    }

    /// Adds or subtracts one step of `name`, clamping to the row's range.
    ///
    /// Synchronous by design: it is one property write and one read on a click,
    /// which is what makes the displayed value an mpv read-back rather than a
    /// guessed local value.
    pub(super) fn adjust_advanced_property(&mut self, name: &'static str, direction: f64) {
        let Some(spec) = advanced_spec(name) else {
            return;
        };
        let Some(player) = &self.player else {
            return;
        };
        let result = player
            .property(spec.name, spec.kind)
            .map_err(|error| error.to_string())
            .and_then(|current| {
                let raw = current
                    .as_f64()
                    .ok_or_else(|| format!("{} is not numeric", spec.name))?;
                let display = raw * spec.scale;
                let next = (display + spec.step * direction.signum()).clamp(spec.min, spec.max);
                player
                    .set_property(spec.name, property_for(spec, next))
                    .map_err(|error| error.to_string())?;
                player
                    .property(spec.name, spec.kind)
                    .map(|value| quantize_spec(spec, value))
                    .map_err(|error| error.to_string())
            });
        self.advanced_properties.insert(name, result);
        self.advanced_ui.mark_written(name);
    }

    /// Writes an absolute display value and stores mpv's read-back.
    fn write_advanced_value(&mut self, name: &'static str, display: f64) -> Result<(), String> {
        let Some(spec) = advanced_spec(name) else {
            return Err(format!("{name} is not an advanced property"));
        };
        let Some(player) = &self.player else {
            return Err("no player".to_string());
        };
        if let Err(error) = player.set_property(spec.name, property_for(spec, display)) {
            let error = error.to_string();
            self.advanced_properties.insert(name, Err(error.clone()));
            self.advanced_ui.mark_written(name);
            return Err(error);
        }
        let read = player
            .property(spec.name, spec.kind)
            .map(|value| quantize_spec(spec, value))
            .map_err(|error| error.to_string());
        self.advanced_properties.insert(name, read.clone());
        self.advanced_ui.mark_written(name);
        read.map(|_| ())
    }

    /// Writes a flag and stores mpv's read-back.
    fn write_advanced_flag(&mut self, name: &'static str, on: bool) -> Result<(), String> {
        let Some(player) = &self.player else {
            return Err("no player".to_string());
        };
        let result = player
            .set_property(name, PropertyValue::Flag(on))
            .map_err(|error| error.to_string())
            .and_then(|()| {
                player
                    .property(name, PropertyValueType::Flag)
                    .map_err(|error| error.to_string())
            });
        self.advanced_properties.insert(name, result.clone());
        self.advanced_ui.mark_written(name);
        result.map(|_| ())
    }

    /// Writes a string property and remembers the written value.
    fn write_advanced_text(&mut self, name: &'static str, value: &str) -> Result<(), String> {
        let Some(player) = &self.player else {
            return Err("no player".to_string());
        };
        if let Err(error) = player.set_property(name, PropertyValue::Str(value.to_string())) {
            let error = error.to_string();
            self.advanced_properties.insert(name, Err(error.clone()));
            self.advanced_ui.mark_written(name);
            return Err(error);
        }
        self.advanced_properties
            .insert(name, Ok(PropertyValueOut::Str(value.to_string())));
        self.advanced_ui.mark_written(name);
        Ok(())
    }

    /// Toggles `deband` against mpv's current value.
    #[cfg(test)]
    pub(super) fn toggle_deband(&mut self) {
        let on = self
            .advanced_properties
            .get("deband")
            .and_then(|value| value.as_ref().ok())
            .and_then(PropertyValueOut::as_bool)
            .unwrap_or(self.advanced_ui.video.deband);
        let result = self.write_advanced_flag("deband", !on);
        if self.applied("deband", result) {
            self.advanced_ui.video.deband = !on;
        }
    }

    /// Runs a `−`/`+` click.
    pub(super) fn advanced_step(&mut self, step: Step, plus: bool, cx: &mut Context<Self>) {
        match step {
            Step::Speed => {
                let delta = if plus { 0.05 } else { -0.05 };
                let next = ((self.state.speed + delta) * 100.0).round() / 100.0;
                self.set_speed(next.clamp(0.10, 5.0));
            }
            Step::SeekBackward => {
                let next = (self.seek_back_step + if plus { 5 } else { -5 }).clamp(1, 1000);
                self.set_seek_steps(next, self.seek_forward_step);
                self.persist_advanced(cx, move |settings| {
                    settings.video.seek_backward_step = next;
                });
            }
            Step::SeekForward => {
                let next = (self.seek_forward_step + if plus { 5 } else { -5 }).clamp(1, 1000);
                self.set_seek_steps(self.seek_back_step, next);
                self.persist_advanced(cx, move |settings| {
                    settings.video.seek_forward_step = next;
                });
            }
            Step::CacheSize => {
                let next = (self.advanced_ui.video.cache_size + if plus { 50 } else { -50 })
                    .clamp(50, 3000);
                let result = self.write_advanced_text("demuxer-max-bytes", &format!("{next}MiB"));
                if !self.applied("cache size", result) {
                    return;
                }
                self.advanced_ui.video.cache_size = next;
                self.persist_advanced(cx, move |settings| {
                    settings.video.cache_size = next;
                });
            }
            Step::CacheTime => {
                let next = (self.advanced_ui.video.cache_time + if plus { 30 } else { -30 })
                    .clamp(30, 3000);
                let result = self.write_double("cache-secs", f64::from(next));
                if !self.applied("cache time", result) {
                    return;
                }
                self.advanced_ui.video.cache_time = next;
                self.persist_advanced(cx, move |settings| {
                    settings.video.cache_time = next;
                });
            }
            Step::Property(name) => {
                self.adjust_advanced_property(name, if plus { 1.0 } else { -1.0 });
                let Some(spec) = advanced_spec(name) else {
                    return;
                };
                let Some(persisted) = spec.persisted else {
                    return;
                };
                let NumericState::Value(value) = self.advanced_display(name) else {
                    return;
                };
                self.persist_number(persisted, value, cx);
            }
        }
    }

    fn write_double(&mut self, name: &'static str, value: f64) -> Result<(), String> {
        let Some(player) = &self.player else {
            return Err("no player".to_string());
        };
        if let Err(error) = player.set_property(name, PropertyValue::Double(value)) {
            let error = error.to_string();
            self.advanced_properties.insert(name, Err(error.clone()));
            self.advanced_ui.mark_written(name);
            return Err(error);
        }
        self.advanced_properties
            .insert(name, Ok(PropertyValueOut::Double(value)));
        self.advanced_ui.mark_written(name);
        Ok(())
    }

    /// Runs a switch-row click.
    pub(super) fn advanced_toggle(&mut self, toggle: Toggle, cx: &mut Context<Self>) {
        match toggle {
            Toggle::BufferSpeed(on) => {
                self.set_hide_cache_speed(!on);
                self.persist_advanced(cx, move |settings| {
                    settings.video.show_buffer_speed = on;
                });
            }
            Toggle::SubtitleBold(on) => {
                let result = self.write_advanced_flag("sub-bold", on);
                if !self.applied("subtitle bold", result) {
                    return;
                }
                self.advanced_ui.subtitle.bold = on;
                self.persist_advanced(cx, move |settings| {
                    settings.subtitle.bold = on;
                });
            }
            Toggle::SubtitleItalic(on) => {
                let result = self.write_advanced_flag("sub-italic", on);
                if !self.applied("subtitle italic", result) {
                    return;
                }
                self.advanced_ui.subtitle.italic = on;
                self.persist_advanced(cx, move |settings| {
                    settings.subtitle.italic = on;
                });
            }
            Toggle::StretchImageSubs(on) => {
                let result = self.write_advanced_flag("stretch-image-subs-to-screen", on);
                if !self.applied("stretch image subtitles", result) {
                    return;
                }
                self.advanced_ui.subtitle.stretch = on;
                self.persist_advanced(cx, move |settings| {
                    settings.subtitle.stretch_image_subs_to_screen = on;
                });
            }
            Toggle::Deband(on) => {
                let result = self.write_advanced_flag("deband", on);
                if !self.applied("deband", result) {
                    return;
                }
                self.advanced_ui.video.deband = on;
                self.advanced_ui.expanded.video_deband = on;
                self.persist_advanced(cx, move |settings| {
                    settings.video.deband = on;
                });
            }
            Toggle::Deinterlace(on) => {
                let result = self.write_advanced_text("deinterlace", if on { "yes" } else { "no" });
                if !self.applied("deinterlace", result) {
                    return;
                }
                self.advanced_ui.video.deinterlace = Some(on);
            }
        }
    }

    /// Runs a combo/radio click.
    pub(super) fn advanced_choose(
        &mut self, choice: ChoiceKey, index: i32, cx: &mut Context<Self>,
    ) {
        self.advanced_ui.open_choice = None;
        match choice {
            ChoiceKey::Justify => {
                let index = index.clamp(0, 2);
                let name = ["left", "center", "right"][usize::try_from(index).unwrap_or(1)];
                let result = self.write_advanced_text("sub-justify", name);
                if !self.applied("subtitle justification", result) {
                    return;
                }
                self.advanced_ui.subtitle.justify = index;
                self.persist_advanced(cx, move |settings| {
                    settings.subtitle.justify = SubtitleJustify::from(index);
                });
            }
            ChoiceKey::BorderStyle => {
                let index = index.clamp(0, 2);
                let name = ["outline-and-shadow", "opaque-box", "background-box"]
                    [usize::try_from(index).unwrap_or(0)];
                let result = self.write_advanced_text("sub-border-style", name);
                if !self.applied("subtitle border style", result) {
                    return;
                }
                self.advanced_ui.subtitle.border_style = index;
                self.persist_advanced(cx, move |settings| {
                    settings.subtitle.border_style = SubtitleBorderStyle::from(index);
                });
            }
            ChoiceKey::AudioChannel => {
                let index = index.clamp(0, 4);
                let result = if index == 4 {
                    // Legacy `af=pan=[stereo|c0=c1|c1=c0]`.
                    self.write_advanced_text("af", "pan=[stereo|c0=c1|c1=c0]")
                } else {
                    let mut result = self.write_advanced_text("af", "");
                    if result.is_ok() {
                        let name = match index {
                            1 => "auto-safe",
                            2 => "mono",
                            3 => "stereo",
                            _ => "auto",
                        };
                        result = self.write_advanced_text("audio-channels", name);
                    }
                    result
                };
                if !self.applied("audio channel", result) {
                    return;
                }
                self.advanced_ui.video.audio_channel = index;
                // The inverted stereo filter has no schema value and is not
                // re-applied on startup by mpv options, so only the underlying
                // stereo mode is saved.
                let stored = if index == 4 { 3 } else { index };
                self.persist_advanced(cx, move |settings| {
                    settings.video.audio_channel = AudioChannel::from(stored);
                });
            }
            ChoiceKey::Aspect => {
                let crop = index == 1;
                let result = self.write_double("panscan", if crop { 1.0 } else { 0.0 });
                if !self.applied("video aspect", result) {
                    return;
                }
                self.advanced_ui.video.panscan_crop = Some(crop);
            }
            ChoiceKey::Upscale => {
                let index = index.clamp(0, 8);
                let name = UPSCALERS[usize::try_from(index).unwrap_or(0)];
                let result = self.write_advanced_text("scale", name);
                if !self.applied("upscaler", result) {
                    return;
                }
                self.advanced_ui.video.scale = index;
                self.persist_advanced(cx, move |settings| {
                    settings.video.scale = VideoScale::from(index);
                });
            }
            ChoiceKey::EndAction => {
                let index = index.clamp(0, 2);
                let action = ActionAfterVideoEnd::from(index);
                self.set_end_action(action);
                self.persist_advanced(cx, move |settings| {
                    settings.playback.action_after_video_end = action;
                });
            }
            ChoiceKey::Hwdec => {
                let index = index.clamp(0, 2);
                let name = match index {
                    0 => "no",
                    2 => "vaapi-copy",
                    _ => "auto-safe",
                };
                let result = self.write_advanced_text("hwdec", name);
                if !self.applied("hardware decoding", result) {
                    return;
                }
                self.advanced_ui.video.hwdec = index;
                self.persist_advanced(cx, move |settings| {
                    settings.video.hwdec = Hwdec::from(index);
                    // The schema distinguishes "never chosen" from "chose no".
                    settings.video.hwdec_configured = true;
                });
            }
        }
    }

    /// Opens or closes one inline expander.
    pub(super) fn advanced_toggle_expander(&mut self, expander: Expander) {
        let expanded = &mut self.advanced_ui.expanded;
        match expander {
            Expander::SubtitleLayout => {
                expanded.subtitle_layout = !expanded.subtitle_layout;
            }
            Expander::SubtitleColor => {
                expanded.subtitle_color = !expanded.subtitle_color;
            }
            Expander::SubtitleOffset => {
                expanded.subtitle_offset = !expanded.subtitle_offset;
            }
            Expander::VideoColor => {
                expanded.video_color = !expanded.video_color;
            }
            Expander::VideoDeband => {
                expanded.video_deband = !expanded.video_deband;
            }
        }
        self.advanced_ui.open_choice = None;
    }

    /// Opens or closes one inline choice list.
    pub(super) fn advanced_toggle_choice(&mut self, key: &'static str) {
        self.advanced_ui.open_choice = if self.advanced_ui.open_choice == Some(key) {
            None
        } else {
            Some(key)
        };
    }

    /// Applies one of the group-header brushes.
    pub(super) fn advanced_clear(&mut self, clear: Clear, cx: &mut Context<Self>) {
        match clear {
            Clear::SubtitleLayout => {
                // Every write must land before the page claims the reset: a
                // partially rejected reset keeps the rows showing what mpv has.
                let results = vec![
                    ("subtitle font", self.write_subtitle_font("")),
                    ("subtitle bold", self.write_advanced_flag("sub-bold", false)),
                    (
                        "subtitle italic",
                        self.write_advanced_flag("sub-italic", false),
                    ),
                    (
                        "subtitle justify",
                        self.write_advanced_text("sub-justify", "center"),
                    ),
                    (
                        "subtitle border style",
                        self.write_advanced_text("sub-border-style", "outline-and-shadow"),
                    ),
                    (
                        "stretch image subtitles",
                        self.write_advanced_flag("stretch-image-subs-to-screen", false),
                    ),
                    (
                        "subtitle position",
                        self.write_advanced_value("sub-pos", 100.0),
                    ),
                    (
                        "subtitle font size",
                        self.write_advanced_value("sub-font-size", 55.0),
                    ),
                    (
                        "subtitle scale",
                        self.write_advanced_value("sub-scale", 1.0),
                    ),
                    (
                        "subtitle border size",
                        self.write_advanced_value("sub-border-size", 3.0),
                    ),
                    (
                        "subtitle shadow offset",
                        self.write_advanced_value("sub-shadow-offset", 0.0),
                    ),
                ];
                if !self.writes_applied("subtitle layout reset", results) {
                    return;
                }
                self.advanced_ui.subtitle.bold = false;
                self.advanced_ui.subtitle.italic = false;
                self.advanced_ui.subtitle.justify = 1;
                self.advanced_ui.subtitle.border_style = 0;
                self.advanced_ui.subtitle.stretch = false;
                self.advanced_ui.subtitle.font.clear();
                self.advanced_ui.font_picker_open = false;
                self.persist_advanced(cx, move |settings| {
                    settings.subtitle.bold = false;
                    settings.subtitle.italic = false;
                    settings.subtitle.justify = SubtitleJustify::Center;
                    settings.subtitle.position = 100;
                    settings.subtitle.size = 55;
                    settings.subtitle.scale = 1.0;
                    settings.subtitle.font.clear();
                    settings.subtitle.border_style = SubtitleBorderStyle::OutlineAndShadow;
                    settings.subtitle.border_size = 3;
                    settings.subtitle.shadow_offset = 0;
                    settings.subtitle.stretch_image_subs_to_screen = false;
                });
            }
            Clear::SubtitleColor => {
                self.set_color(ColorSlot::Text, "rgb(255,255,255)", cx);
                self.set_color(ColorSlot::Border, "rgb(0,0,0)", cx);
                self.set_color(ColorSlot::Background, "rgba(0,0,0,0)", cx);
            }
            Clear::SubtitleOffset => {
                let results = vec![
                    (
                        "subtitle delay",
                        self.write_advanced_value("sub-delay", 0.0),
                    ),
                    (
                        "subtitle speed",
                        self.write_advanced_value("sub-speed", 1.0),
                    ),
                ];
                self.writes_applied("subtitle offset reset", results);
            }
            Clear::Audio => {
                let result = self.write_advanced_value("audio-delay", 0.0);
                if self.applied("audio delay", result) {
                    self.advanced_choose(ChoiceKey::AudioChannel, 1, cx);
                }
            }
            Clear::VideoColor => {
                let results: Vec<(&'static str, Result<(), String>)> =
                    ["brightness", "contrast", "saturation", "hue", "gamma"]
                        .into_iter()
                        .map(|name| (name, self.write_advanced_value(name, 0.0)))
                        .collect();
                self.writes_applied("video colour reset", results);
            }
            Clear::Deband => {
                let results = vec![
                    (
                        "deband iterations",
                        self.write_advanced_value("deband-iterations", 1.0),
                    ),
                    (
                        "deband threshold",
                        self.write_advanced_value("deband-threshold", 48.0),
                    ),
                    (
                        "deband range",
                        self.write_advanced_value("deband-range", 16.0),
                    ),
                    (
                        "deband grain",
                        self.write_advanced_value("deband-grain", 32.0),
                    ),
                ];
                self.writes_applied("deband reset", results);
            }
        }
    }

    /// Reports a rejected write and tells the caller whether the row may change.
    fn applied(&mut self, action: &str, result: Result<(), String>) -> bool {
        if let Err(error) = result {
            tracing::warn!(
                target: "tsukimi::media",
                %error,
                action,
                "mpv rejected an advanced setting; leaving the row unchanged"
            );
            return false;
        }
        true
    }

    /// `true` only when every property of a multi-property reset was accepted.
    fn writes_applied(
        &mut self, action: &str, results: Vec<(&'static str, Result<(), String>)>,
    ) -> bool {
        let mut all = true;
        for (property, result) in results {
            all &= self.applied(property, result);
        }
        if !all {
            tracing::warn!(
                target: "tsukimi::media",
                action,
                "advanced reset was not fully applied"
            );
        }
        all
    }

    /// Applies a subtitle colour and persists the CSS string the schema stores.
    ///
    /// Nothing local changes until mpv accepted the property: a rejected colour
    /// used to leave the swatch and the settings file describing a colour the
    /// player never received.
    pub(super) fn set_color(&mut self, slot: ColorSlot, css: &str, cx: &mut Context<Self>) {
        if parse_color(css).is_none() {
            tracing::warn!(target: "tsukimi::media", %css, "ignoring a malformed subtitle colour");
            return;
        }
        let property = match slot {
            ColorSlot::Text => "sub-color",
            ColorSlot::Border => "sub-border-color",
            ColorSlot::Background => "sub-back-color",
        };
        let mpv = mpv_color(css, color_fallback(slot));
        if let Err(error) = self.write_advanced_text(property, &mpv) {
            tracing::warn!(
                target: "tsukimi::media",
                %error,
                %property,
                "could not set the subtitle colour"
            );
            return;
        }
        let css = css.to_string();
        match slot {
            ColorSlot::Text => self.advanced_ui.subtitle.text_color = css.clone(),
            ColorSlot::Border => self.advanced_ui.subtitle.border_color = css.clone(),
            ColorSlot::Background => self.advanced_ui.subtitle.background_color = css.clone(),
        }
        self.persist_advanced(cx, move |settings| match slot {
            ColorSlot::Text => settings.subtitle.text_color = css,
            ColorSlot::Border => settings.subtitle.border_color = css,
            ColorSlot::Background => settings.subtitle.background_color = css,
        });
    }

    /// Opens or closes one colour's RGBA editor.
    pub(super) fn advanced_toggle_color_editor(&mut self, slot: ColorSlot) {
        self.advanced_ui.editing_color = if self.advanced_ui.editing_color == Some(slot) {
            None
        } else {
            Some(slot)
        };
    }

    /// Steps one RGBA component by `delta`, clamped to 0-255, then writes it.
    pub(super) fn set_color_channel(
        &mut self, slot: ColorSlot, channel: usize, delta: i32, cx: &mut Context<Self>,
    ) {
        let mut rgba = css_channels(self.current_color(slot));
        let index = channel.min(3);
        let next = (i32::from(rgba[index]) + delta).clamp(0, 255);
        rgba[index] = u8::try_from(next).unwrap_or(0);
        let css = css_from_channels(rgba);
        self.set_color(slot, &css, cx);
    }

    fn current_color(&self, slot: ColorSlot) -> &str {
        match slot {
            ColorSlot::Text => &self.advanced_ui.subtitle.text_color,
            ColorSlot::Border => &self.advanced_ui.subtitle.border_color,
            ColorSlot::Background => &self.advanced_ui.subtitle.background_color,
        }
    }

    /// Opens or closes the inline font list, loading the families only on the
    /// first open. The cached list survives closing the picker.
    pub(super) fn advanced_toggle_font_picker(&mut self, cx: &mut Context<Self>) {
        if self.advanced_ui.font_picker_open {
            self.advanced_ui.font_picker_open = false;
            return;
        }
        if self.advanced_ui.fonts.is_none() {
            let fonts = cx
                .text_system()
                .all_font_names()
                .into_iter()
                .map(SharedString::from)
                .collect();
            self.advanced_ui.fonts = Some(fonts);
        }
        self.advanced_ui.font_picker_open = true;
        self.advanced_ui.open_choice = None;
    }

    /// Writes `sub-font` and updates the row only when mpv accepted it.
    /// The one font write. It only touches mpv; callers update the row after it
    /// succeeded, so a rejection cannot leave the picker claiming a new family.
    fn write_subtitle_font(&mut self, font: &str) -> Result<(), String> {
        self.write_advanced_text("sub-font", font)
    }

    /// Chooses a subtitle family (an empty string means mpv's default) and
    /// persists it with the same value the player received.
    pub(super) fn set_subtitle_font(&mut self, font: &str, cx: &mut Context<Self>) {
        let result = self.write_subtitle_font(font);
        if !self.applied("subtitle font", result) {
            return;
        }
        self.advanced_ui.subtitle.font = font.to_string();
        self.advanced_ui.font_picker_open = false;
        let font = font.to_string();
        self.persist_advanced(cx, move |settings| settings.subtitle.font = font);
    }

    fn persist_number(&mut self, field: PersistedNumber, value: f64, cx: &mut Context<Self>) {
        match field {
            PersistedNumber::SubtitlePosition => {
                let value = value.round() as i32;
                self.persist_advanced(cx, move |settings| {
                    settings.subtitle.position = value.clamp(1, 150);
                });
            }
            PersistedNumber::SubtitleSize => {
                let value = value.round() as i32;
                self.persist_advanced(cx, move |settings| {
                    settings.subtitle.size = value.clamp(1, 9000);
                });
            }
            PersistedNumber::SubtitleScale => {
                self.persist_advanced(cx, move |settings| {
                    settings.subtitle.scale = value.max(0.0);
                });
            }
            PersistedNumber::SubtitleBorderSize => {
                let value = value.round() as i32;
                self.persist_advanced(cx, move |settings| {
                    settings.subtitle.border_size = value.max(0);
                });
            }
            PersistedNumber::SubtitleShadowOffset => {
                let value = value.round() as i32;
                self.persist_advanced(cx, move |settings| {
                    settings.subtitle.shadow_offset = value.max(0);
                });
            }
        }
    }

    fn persist_advanced(
        &mut self, cx: &mut Context<Self>, mutate: impl FnOnce(&mut Settings) + 'static,
    ) {
        let Some(handle) = self.settings.clone() else {
            return;
        };
        handle.update(mutate);
        let saver = handle.clone();
        cx.spawn(async move |_, _| {
            if let Err(error) = saver.save().await {
                tracing::warn!(
                    target: "tsukimi::media",
                    %error,
                    "could not save advanced player settings"
                );
            }
        })
        .detach();
    }
}

/// Builds the mpv property value for a row's displayed value.
fn property_for(spec: &AdvancedProperty, display: f64) -> PropertyValue {
    let raw = display / spec.scale;
    match spec.kind {
        PropertyValueType::Flag => PropertyValue::Flag(raw != 0.0),
        PropertyValueType::Int => PropertyValue::Int(raw.round() as i64),
        PropertyValueType::Double => PropertyValue::Double(raw),
        PropertyValueType::Str => PropertyValue::Str(format!("{display}")),
    }
}

/// The nine scalers the legacy combo listed, in its order.
const UPSCALERS: [&str; 9] = [
    "lanczos",
    "bilinear",
    "ewa_lanczos",
    "mitchell",
    "hermite",
    "oversample",
    "linear",
    "ewa_hanning",
    "ewa_lanczossharp",
];

/// The fallback for a colour slot when a stored value is malformed. These are
/// the same defaults the startup options use for the same properties.
fn color_fallback(slot: ColorSlot) -> (u8, u8, u8, u8) {
    match slot {
        ColorSlot::Text => (255, 255, 255, 255),
        ColorSlot::Border => (0, 0, 0, 255),
        ColorSlot::Background => (0, 0, 0, 0),
    }
}

/// A stored CSS colour as the four 0-255 components the RGBA editor shows.
pub(super) fn css_channels(css: &str) -> [u8; 4] {
    parse_css_color(css).map_or([255, 255, 255, 255], |(r, g, b, a)| [r, g, b, a])
}

/// The same colour as the 0-1 components the swatch renderer paints with.
pub(super) fn parse_color(css: &str) -> Option<(f32, f32, f32, f32)> {
    let (r, g, b, a) = parse_css_color(css)?;
    Some((
        f32::from(r) / 255.0,
        f32::from(g) / 255.0,
        f32::from(b) / 255.0,
        f32::from(a) / 255.0,
    ))
}

/// The canonical CSS form this page persists: `rgb()` when opaque, otherwise
/// `rgba()` with a 0-255 alpha to match the settings schema's other colours.
///
/// Alpha 1 is written as its fraction (`0.0039216`) because a bare `rgba(...,1)`
/// is CSS for fully opaque and would otherwise change when the player starts and
/// re-reads the setting.
pub(super) fn css_from_channels([r, g, b, a]: [u8; 4]) -> String {
    if a == 255 {
        format!("rgb({r},{g},{b})")
    } else if a == 1 {
        format!("rgba({r},{g},{b},{:.7})", 1.0 / 255.0)
    } else {
        format!("rgba({r},{g},{b},{a})")
    }
}

// ---------------------------------------------------------------------------
// The page
// ---------------------------------------------------------------------------

/// GTK's advanced-settings page inside the existing sidebar shell.
pub(super) fn advanced_sidebar(
    view: &PlayerView, cx: &mut Context<PlayerView>,
) -> impl IntoElement {
    let theme = view.theme;
    div()
        .id("player-advanced-page")
        .size_full()
        .min_w(px(0.0))
        .flex()
        .flex_col()
        .overflow_y_scroll()
        .text_color(theme.text)
        .child(
            div()
                .w_full()
                .min_w(px(0.0))
                .px(px(15.0))
                .pt(px(12.0))
                .pb(px(28.0))
                .flex()
                .flex_col()
                .gap(px(26.0))
                .child(seek_group(view, cx, theme))
                .child(cache_group(view, cx, theme))
                .child(subtitle_group(view, cx, theme))
                .child(audio_group(view, cx, theme))
                .child(video_group(view, cx, theme))
                .child(end_group(view, cx, theme))
                .child(hwdec_group(view, cx, theme))
                .child(
                    div()
                        .px(px(2.0))
                        .pt(px(2.0))
                        .text_size(px(12.5))
                        .text_color(theme.text_muted)
                        .child(t("Not all settings will be saved")),
                ),
        )
}

fn seek_group(view: &PlayerView, cx: &mut Context<PlayerView>, theme: Theme) -> AnyElement {
    let rows = vec![
        spin_row(
            view,
            cx,
            theme,
            SpinRow {
                key: "speed",
                label: t("Playback speed"),
                subtitle: None,
                icon: Some(Icon::Gauge),
                state: NumericState::Value(view.state.speed),
                decimals: 2,
                at_min: view.state.speed <= 0.10,
                at_max: view.state.speed >= 5.0,
                step: Step::Speed,
            },
        ),
        spin_row(
            view,
            cx,
            theme,
            SpinRow {
                key: "seek-back",
                label: t("Seek Backward"),
                subtitle: Some(t("Unit: Seconds")),
                icon: Some(Icon::SkipBack),
                state: NumericState::Value(f64::from(view.seek_back_step)),
                decimals: 0,
                at_min: view.seek_back_step <= 1,
                at_max: view.seek_back_step >= 1000,
                step: Step::SeekBackward,
            },
        ),
        spin_row(
            view,
            cx,
            theme,
            SpinRow {
                key: "seek-forward",
                label: t("Seek Forward"),
                subtitle: Some(t("Unit: Seconds")),
                icon: Some(Icon::SkipForward),
                state: NumericState::Value(f64::from(view.seek_forward_step)),
                decimals: 0,
                at_min: view.seek_forward_step <= 1,
                at_max: view.seek_forward_step >= 1000,
                step: Step::SeekForward,
            },
        ),
    ];
    group_card(theme, &t("Seek Action"), None, None, rows)
}

fn cache_group(view: &PlayerView, cx: &mut Context<PlayerView>, theme: Theme) -> AnyElement {
    let size = f64::from(view.advanced_ui.video.cache_size);
    let time = f64::from(view.advanced_ui.video.cache_time);
    let rows = vec![
        widgets::switch_row(
            view,
            cx,
            theme,
            "cache-speed",
            &t("Show Buffer Speed"),
            None,
            Some(Icon::Gauge),
            !view.advanced_ui.hide_cache_speed,
            true,
            Toggle::BufferSpeed(!view.advanced_ui.hide_cache_speed),
        ),
        spin_row(
            view,
            cx,
            theme,
            SpinRow {
                key: "cache-size",
                label: t("Cache Size"),
                subtitle: Some(t("Unit: MB")),
                icon: None,
                state: NumericState::Value(size),
                decimals: 0,
                at_min: size <= 50.0,
                at_max: size >= 3000.0,
                step: Step::CacheSize,
            },
        ),
        spin_row(
            view,
            cx,
            theme,
            SpinRow {
                key: "cache-time",
                label: t("Cache Time"),
                subtitle: Some(t("Unit: Seconds")),
                icon: None,
                state: NumericState::Value(time),
                decimals: 0,
                at_min: time <= 30.0,
                at_max: time >= 3000.0,
                step: Step::CacheTime,
            },
        ),
    ];
    group_card(theme, &t("Cache"), None, None, rows)
}

fn subtitle_group(view: &PlayerView, cx: &mut Context<PlayerView>, theme: Theme) -> AnyElement {
    let expanded = view.advanced_ui.expanded;
    // Build the bodies first: each `cx.listener` borrows the context, and the
    // expander call already holds one.
    let layout_body = subtitle_layout_body(view, cx, theme);
    let color_body = subtitle_color_body(view, cx, theme);
    let offset_body = subtitle_offset_body(view, cx, theme);
    let rows = vec![
        expander_row(
            view,
            cx,
            theme,
            Expander::SubtitleLayout,
            &t("Subtitle Composing"),
            expanded.subtitle_layout,
            Some(Clear::SubtitleLayout),
            None,
            layout_body,
        ),
        expander_row(
            view,
            cx,
            theme,
            Expander::SubtitleColor,
            &t("Subtitle Color"),
            expanded.subtitle_color,
            Some(Clear::SubtitleColor),
            None,
            color_body,
        ),
        expander_row(
            view,
            cx,
            theme,
            Expander::SubtitleOffset,
            &t("Subtitle Offset"),
            expanded.subtitle_offset,
            Some(Clear::SubtitleOffset),
            None,
            offset_body,
        ),
    ];
    group_card(theme, &t("Subtitle"), None, None, rows)
}

fn subtitle_layout_body(
    view: &PlayerView, cx: &mut Context<PlayerView>, theme: Theme,
) -> Vec<AnyElement> {
    let mut rows = Vec::new();
    rows.push(widgets::text_style_row(view, cx, theme));

    for name in ["sub-pos", "sub-font-size", "sub-scale"] {
        rows.push(spec_spin_row(view, cx, theme, name));
    }

    // A GPUI-native picker: the installed families come from the text system,
    // not a hard-coded list, and the list is virtualised when it opens.
    rows.push(widgets::font_row(view, cx, theme));

    rows.push(widgets::choice_row(
        view,
        cx,
        theme,
        "sub-border-style",
        &t("Border Style"),
        &[
            t("Outline and shadow"),
            t("Opaque box"),
            t("Background box"),
        ],
        view.advanced_ui.subtitle.border_style,
        true,
        ChoiceKey::BorderStyle,
    ));

    for name in ["sub-border-size", "sub-shadow-offset"] {
        rows.push(spec_spin_row(view, cx, theme, name));
    }

    rows.push(widgets::switch_row(
        view,
        cx,
        theme,
        "stretch-subs",
        &t("Stretch Image Subtitles to Screen"),
        None,
        None,
        view.advanced_ui.subtitle.stretch,
        true,
        Toggle::StretchImageSubs(view.advanced_ui.subtitle.stretch),
    ));
    rows
}

fn subtitle_color_body(
    view: &PlayerView, cx: &mut Context<PlayerView>, theme: Theme,
) -> Vec<AnyElement> {
    vec![
        widgets::swatch_row(
            view,
            cx,
            theme,
            "sub-text-color",
            &t("Text"),
            ColorSlot::Text,
            &view.advanced_ui.subtitle.text_color,
        ),
        widgets::swatch_row(
            view,
            cx,
            theme,
            "sub-border-color",
            &t("Border"),
            ColorSlot::Border,
            &view.advanced_ui.subtitle.border_color,
        ),
        widgets::swatch_row(
            view,
            cx,
            theme,
            "sub-background-color",
            &t("Background"),
            ColorSlot::Background,
            &view.advanced_ui.subtitle.background_color,
        ),
    ]
}

fn subtitle_offset_body(
    view: &PlayerView, cx: &mut Context<PlayerView>, theme: Theme,
) -> Vec<AnyElement> {
    vec![
        spec_spin_row(view, cx, theme, "sub-delay"),
        spec_spin_row(view, cx, theme, "sub-speed"),
    ]
}

fn audio_group(view: &PlayerView, cx: &mut Context<PlayerView>, theme: Theme) -> AnyElement {
    let clear = widgets::brush_button(
        theme,
        "audio-clear",
        cx.listener(|view, _, _, cx| {
            view.advanced_clear(Clear::Audio, cx);
            cx.notify();
        }),
    );
    let rows = vec![
        spec_spin_row(view, cx, theme, "audio-delay"),
        widgets::choice_row(
            view,
            cx,
            theme,
            "audio-channel",
            &t("Audio Channel"),
            &[
                t("Auto"),
                t("Auto (Safety)"),
                t("Mono"),
                t("Dual Channel"),
                t("Dual Channel (Invert)"),
            ],
            view.advanced_ui.video.audio_channel,
            true,
            ChoiceKey::AudioChannel,
        ),
    ];
    group_card(theme, &t("Audio"), None, Some(clear), rows)
}

fn video_group(view: &PlayerView, cx: &mut Context<PlayerView>, theme: Theme) -> AnyElement {
    let expanded = view.advanced_ui.expanded;
    let deinterlace = view.advanced_ui.video.deinterlace;
    let deinterlace_note = deinterlace.is_none().then(|| t("Unavailable"));
    let deband = view.advanced_ui.video.deband;
    let color_body = video_color_body(view, cx, theme);
    let deband_body = deband_body(view, cx, theme);
    let deband_switch = widgets::switch(
        theme,
        "deband-switch",
        deband,
        true,
        cx.listener(|view, _, _, cx| {
            view.advanced_toggle(Toggle::Deband(!view.advanced_ui.video.deband), cx);
            cx.notify();
        }),
    );
    let rows = vec![
        widgets::choice_row(
            view,
            cx,
            theme,
            "video-aspect",
            &t("Video Aspect"),
            &[t("Fit"), t("Crop")],
            i32::from(view.advanced_ui.video.panscan_crop.unwrap_or(false)),
            view.advanced_ui.video.panscan_crop.is_some(),
            ChoiceKey::Aspect,
        ),
        expander_row(
            view,
            cx,
            theme,
            Expander::VideoColor,
            &t("Video color grading"),
            expanded.video_color,
            Some(Clear::VideoColor),
            None,
            color_body,
        ),
        expander_row(
            view,
            cx,
            theme,
            Expander::VideoDeband,
            &t("Video Deband"),
            expanded.video_deband,
            Some(Clear::Deband),
            Some(deband_switch),
            deband_body,
        ),
        widgets::switch_row(
            view,
            cx,
            theme,
            "deinterlace",
            &t("Video Deinterlace"),
            deinterlace_note.as_deref(),
            None,
            deinterlace.unwrap_or(false),
            deinterlace.is_some(),
            Toggle::Deinterlace(!deinterlace.unwrap_or(false)),
        ),
        widgets::choice_row(
            view,
            cx,
            theme,
            "video-upscale",
            &t("Video Upscale"),
            &UPSCALERS.map(str::to_string),
            view.advanced_ui.video.scale,
            true,
            ChoiceKey::Upscale,
        ),
    ];
    group_card(theme, &t("Video"), None, None, rows)
}

fn video_color_body(
    view: &PlayerView, cx: &mut Context<PlayerView>, theme: Theme,
) -> Vec<AnyElement> {
    ["brightness", "contrast", "saturation", "hue", "gamma"]
        .into_iter()
        .map(|name| spec_spin_row(view, cx, theme, name))
        .collect()
}

fn deband_body(view: &PlayerView, cx: &mut Context<PlayerView>, theme: Theme) -> Vec<AnyElement> {
    [
        "deband-iterations",
        "deband-threshold",
        "deband-range",
        "deband-grain",
    ]
    .into_iter()
    .map(|name| spec_spin_row(view, cx, theme, name))
    .collect()
}

fn end_group(view: &PlayerView, cx: &mut Context<PlayerView>, theme: Theme) -> AnyElement {
    let selected = view.end_action.value();
    let rows = vec![
        widgets::radio_row(
            view,
            cx,
            theme,
            "end-next",
            &t("Play Next"),
            None,
            selected == 0,
            ChoiceKey::EndAction,
            0,
        ),
        widgets::radio_row(
            view,
            cx,
            theme,
            "end-loop",
            &t("Loop Playback"),
            None,
            selected == 1,
            ChoiceKey::EndAction,
            1,
        ),
        widgets::radio_row(
            view,
            cx,
            theme,
            "end-stop",
            &t("Stop"),
            None,
            selected == 2,
            ChoiceKey::EndAction,
            2,
        ),
    ];
    group_card(theme, &t("Action after video ends"), None, None, rows)
}

fn hwdec_group(view: &PlayerView, cx: &mut Context<PlayerView>, theme: Theme) -> AnyElement {
    let selected = view.advanced_ui.video.hwdec;
    let rows = vec![
        widgets::radio_row(
            view,
            cx,
            theme,
            "hwdec-no",
            "no",
            None,
            selected == 0,
            ChoiceKey::Hwdec,
            0,
        ),
        widgets::radio_row(
            view,
            cx,
            theme,
            "hwdec-auto-safe",
            "auto-safe",
            None,
            selected == 1,
            ChoiceKey::Hwdec,
            1,
        ),
        widgets::radio_row(
            view,
            cx,
            theme,
            "hwdec-vaapi",
            "vaapi-copy",
            Some(&t(
                "requires --vo=gpu, --vo=vaapi or --vo=dmabuf-wayland (Linux only)",
            )),
            selected == 2,
            ChoiceKey::Hwdec,
            2,
        ),
    ];
    group_card(theme, &t("Hardware decoding"), Some("--hwdec"), None, rows)
}

// ---------------------------------------------------------------------------
// Row composition helpers
// ---------------------------------------------------------------------------

/// A numeric row whose value is an mpv read-back from `ADVANCED_PROPERTIES`.
fn spec_spin_row(
    view: &PlayerView, cx: &mut Context<PlayerView>, theme: Theme, name: &'static str,
) -> AnyElement {
    let Some(spec) = advanced_spec(name) else {
        return div().into_any_element();
    };
    let state = view.advanced_display(name);
    let value = match &state {
        NumericState::Value(value) => Some(*value),
        _ => None,
    };
    let (at_min, at_max) =
        value.map_or((false, false), |value| view.advanced_at_bounds(name, value));
    let icon_kind = match spec.name {
        "sub-pos" => Some(Icon::Position),
        "sub-font-size" | "sub-scale" => Some(Icon::Subtitle),
        _ => None,
    };
    spin_row(
        view,
        cx,
        theme,
        SpinRow {
            key: spec.name,
            label: t(spec.label),
            subtitle: spec.subtitle.map(|subtitle| t(subtitle)),
            icon: icon_kind,
            state,
            decimals: spec.decimals,
            at_min,
            at_max,
            step: Step::Property(spec.name),
        },
    )
}

/// An expander header with its optional brush reset and switch suffix.
#[allow(clippy::too_many_arguments)]
fn expander_row(
    _view: &PlayerView, cx: &mut Context<PlayerView>, theme: Theme, expander: Expander,
    label: &str, open: bool, clear: Option<Clear>, switch: Option<AnyElement>,
    body: Vec<AnyElement>,
) -> AnyElement {
    let chevron = widgets::icon_button(
        theme,
        format!("expander:{label}"),
        Icon::Chevron { open },
        cx.listener(move |view, _, _, cx| {
            view.advanced_toggle_expander(expander);
            cx.notify();
        }),
    );
    let title = div()
        .id(SharedString::from(format!("expander-title:{label}")))
        .flex()
        .flex_1()
        .min_w(px(0.0))
        .items_center()
        .gap(px(12.0))
        .cursor_pointer()
        .on_click(cx.listener(move |view, _, _, cx| {
            view.advanced_toggle_expander(expander);
            cx.notify();
        }))
        .child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .truncate()
                .text_size(px(15.0))
                .text_color(theme.text)
                .child(label.to_string()),
        );
    let mut header = row_shell(theme).child(title);
    if let Some(switch) = switch {
        header = header.child(div().flex_none().child(switch));
    }
    if let Some(clear) = clear {
        header = header.child(widgets::brush_button(
            theme,
            &format!("{label}-clear"),
            cx.listener(move |view, _, _, cx| {
                view.advanced_clear(clear, cx);
                cx.notify();
            }),
        ));
    }
    header = header.child(div().flex_none().child(chevron));

    let mut column = div().flex().flex_col().child(header);
    if open {
        column = column.child(
            div()
                .flex()
                .flex_col()
                .bg(rgb(0x181818))
                .border_t_1()
                .border_color(rgb(0x141414))
                .children(body),
        );
    }
    column.into_any_element()
}
