//! Application settings that are not scoped to an account.
//!
//! The GTK build put these in the `account_settings` dialog's `AdwPreferencesPage`s,
//! bound field by field to GSettings. Here every section is a block of rows written
//! through [`SettingsHandle`], which is observable, so the player, the grids, the
//! window and this screen all read one value and a write here reaches them.
//!
//! # What is editable, and what is not
//!
//! 65 of the schema's 77 keys are editable. The twelve that are not, and why:
//!
//! * `window.width`, `window.height`, `is-maximized`, `is-fullscreen` — the window
//!   layer writes these from the real window state on resize and close. A control
//!   would offer a number the next resize silently overwrites.
//! * `window.is_force_window` — no code in the new tree reads it, so a switch would
//!   be a control that looks like it works and does nothing.
//! * `video.use_external_config`, `video.config_path` — `tsukimi-mpv` does not load
//!   an external mpv configuration yet. Same problem: a control with no effect.
//! * `playback.use_mpv` — "which engine should play". The migration removed the
//!   choice.
//! * `network.ytdl` — marked deprecated in the schema and read by nothing.
//! * `danmaku.cache_map` — a cache document, not a preference.
//! * `account.device_uuid`, `account.accounts` — identity and the account list.
//!   Both are owned by [`super::accounts`] and [`super::super::data::Session`].
//!
//! # Control styles
//!
//! * **Enumerated values** are a row of chips. The element id is built from the
//!   option key, never from the translated label, so ids are stable across
//!   locales. A stored value this build does not know (an `Unrecognized` variant
//!   from a hand-edited file) leaves no chip selected *and* says so, rather than
//!   looking like a choice that was never made.
//! * **Numbers** are a `−` value `+` stepper. One click is one settings write, the
//!   step is chosen per row so the whole range is a reachable number of clicks, and
//!   the displayed unit can be scaled (`0.0..=1.0` opacity shows as a percentage)
//!   without changing what is stored.
//! * **Free-form values** (accent colour, background path, subtitle font and
//!   colours, proxy, the version-descriptor list) are single-line [`TextInput`]s
//!   that commit on Enter, which is the pattern the server forms in
//!   [`super::accounts`] already use. The value is never written back into the
//!   field from settings, so a repaint cannot fight the user mid-edit.
//!
//! # Theme changes apply on the next launch
//!
//! `theme.mode`, `accent_color` and `use_custom_accent_color` are stored like every
//! other key, but the palette is resolved once in `window.rs` when the window opens
//! and that view does not watch the settings handle. Writing the global from here
//! would repaint this screen and nothing else, which looks more broken than waiting.
//! The Appearance caption says so.
//!
//! # Accounts
//!
//! [`AppSettingsView::with_nav`] links this screen to the server screens. Without a
//! [`Nav`] the Accounts section still reports the saved-account count but cannot
//! navigate: the route table constructs every view from a branch that passes only
//! what that branch needs, so `AppSettingsView::new` takes the handle and the nav is
//! attached by the caller.

use std::collections::BTreeMap;

use gpui::{
    AnyElement,
    Context,
    Entity,
    IntoElement,
    Render,
    Rgba,
    SharedString,
    Window,
    div,
    prelude::*,
    px,
};

use tokio::sync::watch;

use tsukimi_core::settings::{
    ActionAfterVideoEnd,
    AudioChannel,
    Hwdec,
    ItemCardStyle,
    ItemTextDisplay,
    PreferredLanguage,
    Renderer,
    Settings,
    SettingsHandle,
    SubtitleBorderStyle,
    SubtitleJustify,
    ThemeMode,
    VideoScale,
};

use super::super::{
    nav::Nav,
    router::Route,
    text_input::{
        self,
        Submitted,
        TextInput,
    },
    widgets,
};
use crate::theme::Theme;
use tsukimi_platform::i18n::{
    t,
    t_fmt,
    tn,
};

/// Width of a settings row, and of the column the sections stack in.
const ROW_WIDTH: f32 = 560.0;
/// Width of a text field, which the font and colour values fit comfortably.
const FIELD_WIDTH: f32 = 360.0;

// Text-field keys: stable element ids and the discriminant [`AppSettingsView::commit_text`]
// matches on. None is translated, and none is derived from a label.
const TEXT_ACCENT: &str = "accent-color";
const TEXT_BACKGROUND_PICTURE: &str = "background-picture";
const TEXT_SUBTITLE_FONT: &str = "subtitle-font";
const TEXT_SUBTITLE_TEXT_COLOR: &str = "subtitle-text-color";
const TEXT_SUBTITLE_BORDER_COLOR: &str = "subtitle-border-color";
const TEXT_SUBTITLE_BACKGROUND_COLOR: &str = "subtitle-background-color";
const TEXT_VERSION_DESCRIPTORS: &str = "version-descriptors";
const TEXT_PROXY: &str = "proxy";
const TEXT_PREFERRED_SERVER: &str = "preferred-server";

// ---------------------------------------------------------------------------
// Option tables
// ---------------------------------------------------------------------------

// Every label is a literal `t("…")` argument inside these functions, not a
// `const` of msgids: `xgettext` reads literal call arguments only, which is the
// same reason `t!`/`t_fmt!` are banned (see `tsukimi-platform/src/i18n.rs`).
//
// Labels that are protocol values are shown with `String` rather than `t`: an
// mpv scaler name is what mpv calls it, and "ewa_lanczos" translated would be a
// name the user cannot match against a config file.

fn theme_mode_options() -> Vec<(&'static str, String, ThemeMode)> {
    vec![
        ("auto", t("Follow system"), ThemeMode::Auto),
        ("light", t("Light"), ThemeMode::Light),
        ("dark", t("Dark"), ThemeMode::Dark),
    ]
}

fn text_display_options() -> Vec<(&'static str, String, ItemTextDisplay)> {
    vec![
        ("compact", t("Compact"), ItemTextDisplay::Compact),
        ("full", t("Full"), ItemTextDisplay::Full),
    ]
}

fn card_style_options() -> Vec<(&'static str, String, ItemCardStyle)> {
    vec![
        ("integrated", t("Integrated"), ItemCardStyle::Integrated),
        ("separated", t("Separated"), ItemCardStyle::Separated),
    ]
}

fn hwdec_options() -> Vec<(&'static str, String, Hwdec)> {
    vec![
        ("no", t("None"), Hwdec::No),
        ("auto-safe", t("Auto (Safety)"), Hwdec::AutoSafe),
        ("vaapi", t("VAAPI"), Hwdec::Vaapi),
    ]
}

fn renderer_options() -> Vec<(&'static str, String, Renderer)> {
    vec![
        ("automatic", t("Automatic"), Renderer::Automatic),
        ("vulkan", t("Vulkan + dmabuf"), Renderer::Vulkan),
        ("opengl", t("OpenGL/EGL + dmabuf"), Renderer::OpenGl),
        ("wlshm", t("Shared memory (wlshm)"), Renderer::Wlshm),
    ]
}

fn video_scale_options() -> Vec<(&'static str, String, VideoScale)> {
    vec![
        ("lanczos", "lanczos".to_string(), VideoScale::Lanczos),
        ("bilinear", "bilinear".to_string(), VideoScale::Bilinear),
        (
            "ewa-lanczos",
            "ewa_lanczos".to_string(),
            VideoScale::EwaLanczos,
        ),
        ("mitchell", "mitchell".to_string(), VideoScale::Mitchell),
        ("hermite", "hermite".to_string(), VideoScale::Hermite),
        (
            "oversample",
            "oversample".to_string(),
            VideoScale::Oversample,
        ),
        ("linear", "linear".to_string(), VideoScale::Linear),
        (
            "ewa-hanning",
            "ewa_hanning".to_string(),
            VideoScale::EwaHanning,
        ),
        (
            "ewa-lanczos-sharp",
            "ewa_lanczossharp".to_string(),
            VideoScale::EwaLanczosSharp,
        ),
    ]
}

fn audio_channel_options() -> Vec<(&'static str, String, AudioChannel)> {
    vec![
        ("auto", t("Auto"), AudioChannel::Auto),
        ("auto-safe", t("Auto (Safety)"), AudioChannel::AutoSafe),
        ("mono", t("Mono"), AudioChannel::Mono),
        // The schema's description says "Dual"; the value mpv honours is stereo,
        // so the label says what the value does.
        ("stereo", t("Stereo"), AudioChannel::Stereo),
    ]
}

/// Shared by `mpv-audio-preferred-lang` and `mpv-subtitle-preferred-lang`: the
/// schema types both as the same four values.
fn language_options() -> Vec<(&'static str, String, PreferredLanguage)> {
    vec![
        ("none", t("No preference"), PreferredLanguage::None),
        ("english", t("English"), PreferredLanguage::English),
        ("chinese", t("Chinese"), PreferredLanguage::Chinese),
        ("japanese", t("Japanese"), PreferredLanguage::Japanese),
    ]
}

fn action_after_end_options() -> Vec<(&'static str, String, ActionAfterVideoEnd)> {
    vec![
        ("play-next", t("Play Next"), ActionAfterVideoEnd::PlayNext),
        ("loop", t("Loop"), ActionAfterVideoEnd::Loop),
        ("stop", t("Stop"), ActionAfterVideoEnd::Stop),
    ]
}

fn justify_options() -> Vec<(&'static str, String, SubtitleJustify)> {
    vec![
        ("left", t("Left"), SubtitleJustify::Left),
        ("center", t("Center"), SubtitleJustify::Center),
        ("right", t("Right"), SubtitleJustify::Right),
    ]
}

fn border_style_options() -> Vec<(&'static str, String, SubtitleBorderStyle)> {
    vec![
        (
            "outline-and-shadow",
            t("Outline and shadow"),
            SubtitleBorderStyle::OutlineAndShadow,
        ),
        (
            "opaque-box",
            t("Opaque box"),
            SubtitleBorderStyle::OpaqueBox,
        ),
        (
            "background-box",
            t("Background box"),
            SubtitleBorderStyle::BackgroundBox,
        ),
    ]
}

/// `playback.music_repeat_mode` is a plain string in the schema (it documents no
/// enumeration), so the wire tokens are the ones
/// `media::now_playing::RepeatMode::from_setting` parses.
fn repeat_mode_options() -> Vec<(&'static str, String, &'static str)> {
    vec![
        ("none", t("None"), "none"),
        ("all", t("Repeat All"), "repeat"),
        ("one", t("Repeat One"), "repeat-one"),
    ]
}

/// The stored repeat token as one of the three the table offers, or
/// [`UNKNOWN_TOKEN`] when it is something else.
///
/// Narrowed to `&'static str` so the choice row can compare values without
/// borrowing the settings snapshot, and so a file carrying a token this build
/// does not know selects no chip instead of being read as "None".
fn repeat_token(stored: &str) -> &'static str {
    match stored {
        "repeat" => "repeat",
        "repeat-one" => "repeat-one",
        // `""` is the schema default and means the key was never set.
        "" | "none" => "none",
        _ => UNKNOWN_TOKEN,
    }
}

/// A token no option table contains, so a row can prove nothing matched.
const UNKNOWN_TOKEN: &str = "\u{0}unknown";

/// `library.list-sort-by`, the legacy `SortBy` indices, with the grid's labels.
fn sort_by_options() -> Vec<(&'static str, String, i32)> {
    vec![
        ("title", t("Title"), 0),
        ("bitrate", t("Bitrate"), 1),
        ("date-created", t("Date created"), 2),
        ("imdb-rating", t("Imdb rating"), 3),
        ("critic-rating", t("Critic rating"), 4),
        ("premiere-date", t("Premiere date"), 5),
        ("official-rating", t("Official rating"), 6),
        ("production-year", t("Production year"), 7),
        ("date-played", t("Date played"), 8),
        ("runtime", t("Runtime"), 9),
        ("updated-at", t("Updated at"), 10),
    ]
}

/// `library.list-sort-order`: `0` ascending, `1` descending, as the schema stores
/// it and as the legacy `SortOrder` enum numbered them.
fn sort_order_options() -> Vec<(&'static str, String, i32)> {
    vec![
        ("ascending", t("Ascending"), 0),
        ("descending", t("Descending"), 1),
    ]
}

/// `danmaku.intensity` stores an index 0-3 in an `f64`. The whole ladder is
/// offered: the renderer maps it onto `media::Intensity`.
fn danmaku_intensity_options() -> Vec<(&'static str, String, f64)> {
    vec![
        ("quarter", t("Quarter"), 0.0),
        ("half", t("Half"), 1.0),
        ("full", t("Full"), 2.0),
        ("overlay", t("Overlay"), 3.0),
    ]
}

// ---------------------------------------------------------------------------
// Row descriptions
// ---------------------------------------------------------------------------

/// One row of mutually exclusive settings choices.
///
/// The label is translated text and each option pairs a locale-independent key
/// with its translated label and value, so grouping them keeps the already-long
/// call signature readable.
struct ChoiceRow<'a, T> {
    label: &'a str,
    key: &'a str,
    options: &'a [(&'a str, String, T)],
}

/// A numeric setting.
///
/// `value` is in the units the settings file uses; the row displays
/// `value * scale` so a `0.0..=1.0` fraction can be shown as a percentage
/// without changing what is stored.
struct NumberRow<'a> {
    label: &'a str,
    key: &'a str,
    value: f64,
    /// Inclusive bounds, in stored units.
    min: f64,
    max: f64,
    /// One click, in display units.
    step: f64,
    /// Stored → display multiplier.
    scale: f64,
    /// Decimal places in the displayed number.
    decimals: usize,
}

impl<'a> NumberRow<'a> {
    /// A row whose displayed and stored units are the same.
    fn plain(label: &'a str, key: &'a str, value: f64, min: f64, max: f64, step: f64) -> Self {
        Self {
            label,
            key,
            value,
            min,
            max,
            step,
            scale: 1.0,
            decimals: 0,
        }
    }

    /// A row that shows a fraction as a percentage.
    fn percent(label: &'a str, key: &'a str, value: f64, step: f64) -> Self {
        Self {
            label,
            key,
            value,
            min: 0.0,
            max: 1.0,
            step,
            scale: 100.0,
            decimals: 0,
        }
    }

    fn decimals(mut self, decimals: usize) -> Self {
        self.decimals = decimals;
        self
    }
}

/// A text field, created on the first frame and kept for the life of the screen.
struct TextField {
    key: &'static str,
    input: Entity<TextInput>,
}

/// Rounds `value` to the nearest multiple of `step` and clamps it to `bounds`.
///
/// Clicking `+` on a value that is not already on the grid must move it by a
/// whole step rather than by an arbitrary amount, or a file hand-edited to `37`
/// would stay off-grid for ever.
fn step_and_clamp(value: f64, bounds: (f64, f64), step: f64) -> f64 {
    let (min, max) = bounds;
    if step <= 0.0 {
        return min;
    }
    // A non-finite value cannot be rounded onto the grid, so it lands on whichever
    // end it came from: `+∞` is "past the top", `-∞` and `NaN` are "past the
    // bottom". Returning the bound rather than propagating keeps a value that a
    // hand-edited file could contain from being written back out.
    if value.is_nan() || value == f64::NEG_INFINITY {
        return min;
    }
    if value == f64::INFINITY {
        return max;
    }
    let stepped = (value / step).round() * step;
    stepped.clamp(min, max)
}

/// Writes the settings to disk in the background.
///
/// Best-effort, as in the rest of the UI: the in-memory value is already applied
/// and every other view has been notified, so a failed write costs the setting on
/// the next launch rather than now.
fn persist<T: 'static>(settings: &SettingsHandle, cx: &mut Context<T>) {
    let settings = settings.clone();
    cx.spawn(async move |_, _| {
        if let Err(error) = settings.save().await {
            tracing::warn!("could not save settings: {error}");
        }
    })
    .detach();
}

// ---------------------------------------------------------------------------
// The view
// ---------------------------------------------------------------------------

/// The settings screen.
pub struct AppSettingsView {
    settings: Option<SettingsHandle>,
    /// Present when the caller attached one; see [`Self::with_nav`].
    nav: Option<Nav>,
    text_fields: Vec<TextField>,
    /// Per-field message shown under a field whose typed value was refused.
    text_errors: BTreeMap<&'static str, String>,
    /// Watches the handle so a write from anywhere else — the sidebar toggling
    /// `window.is_overlay`, a server being added — repaints this screen too.
    changes: Option<watch::Receiver<Settings>>,
    /// Set once the watch loop is running; the loop needs a context, which `new`
    /// does not have.
    watching: bool,
}

impl AppSettingsView {
    pub fn new(settings: Option<SettingsHandle>) -> Self {
        let changes = settings.as_ref().map(SettingsHandle::changes);
        Self {
            settings,
            nav: None,
            text_fields: Vec::new(),
            text_errors: BTreeMap::new(),
            changes,
            watching: false,
        }
    }

    /// Gives the screen a router so the Accounts section can navigate.
    ///
    /// A builder rather than a second `new` parameter: the route table builds this
    /// view from a branch shared with every other screen, and every other branch
    /// passes only what its own screen needs.
    pub fn with_nav(mut self, nav: Nav) -> Self {
        self.nav = Some(nav);
        self
    }

    // -----------------------------------------------------------------
    // Rows
    // -----------------------------------------------------------------

    /// Renders a row of mutually exclusive choices and wires the setter.
    ///
    /// Each option carries a key separate from its label: the element id is built
    /// from the key so it does not change with the locale, while the label is
    /// what the user reads.
    fn choice_row<T: Copy + PartialEq + 'static>(
        &self, row: ChoiceRow<'_, T>, current: T, theme: Theme, cx: &mut Context<Self>,
        set: impl Fn(&mut Settings, T) + Send + Sync + 'static,
    ) -> AnyElement {
        let ChoiceRow {
            label,
            key,
            options,
        } = row;
        let settings = self.settings.clone();
        let set = std::sync::Arc::new(set);
        // A stored value outside the table is an `Unrecognized` variant or a
        // hand-edited file. Saying so is better than an empty-looking row that
        // implies the user never chose anything.
        let known = options.iter().any(|(_, _, value)| *value == current);

        div()
            .flex()
            .flex_col()
            .gap_1()
            .w(px(ROW_WIDTH))
            .child(
                div()
                    .text_xs()
                    .text_color(theme.text_muted)
                    .child(SharedString::from(label.to_string())),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .gap_1()
                    .children(options.iter().map(|(option_key, option_label, value)| {
                        let selected = *value == current;
                        let value = *value;
                        let settings = settings.clone();
                        let set = set.clone();
                        let id = format!("setting-{key}-{option_key}");

                        div()
                            .id(gpui::SharedString::from(id))
                            .px_2()
                            .py_1()
                            .rounded_md()
                            .cursor_pointer()
                            .text_xs()
                            .when(selected, |this| this.bg(theme.accent.opacity(0.25)))
                            .when(!selected, |this| this.bg(theme.surface))
                            .hover({
                                let raised = theme.surface_raised;
                                move |style| style.bg(raised)
                            })
                            .text_color(if selected {
                                theme.text
                            } else {
                                theme.text_muted
                            })
                            .on_click(cx.listener(move |_view, _, _, cx| {
                                if let Some(settings) = &settings {
                                    let set = set.clone();
                                    settings.update(|settings| set(settings, value));
                                    persist(settings, cx);
                                }
                                cx.notify();
                            }))
                            .child(option_label.clone())
                    })),
            )
            .when(!known, |this| {
                this.child(
                    div()
                        .text_xs()
                        .text_color(theme.danger)
                        .child(t("The stored value is not one of these choices.")),
                )
            })
            .into_any_element()
    }

    /// A labelled on/off switch.
    ///
    /// `key` builds the element id so the id is independent of the translated
    /// label.
    fn toggle_row(
        &self, label: &str, key: &str, value: bool, theme: Theme, cx: &mut Context<Self>,
        set: impl Fn(&mut Settings, bool) + Send + Sync + 'static,
    ) -> AnyElement {
        let settings = self.settings.clone();
        let set = std::sync::Arc::new(set);

        div()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .w(px(ROW_WIDTH))
            .py_1()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_sm()
                    .text_color(theme.text)
                    .child(SharedString::from(label.to_string())),
            )
            .child(
                div()
                    .id(gpui::SharedString::from(format!("toggle-{key}")))
                    .w(px(36.0))
                    .h(px(20.0))
                    .rounded_full()
                    .cursor_pointer()
                    .p_0p5()
                    .flex()
                    .when(value, |this| this.bg(theme.accent).justify_end())
                    .when(!value, |this| this.bg(theme.border).justify_start())
                    .on_click(cx.listener(move |_view, _, _, cx| {
                        if let Some(settings) = &settings {
                            let set = set.clone();
                            settings.update(|settings| set(settings, !value));
                            persist(settings, cx);
                        }
                        cx.notify();
                    }))
                    .child(
                        div()
                            .w(px(16.0))
                            .h(px(16.0))
                            .rounded_full()
                            .bg(theme.background),
                    ),
            )
            .into_any_element()
    }

    /// A numeric setting: `−`, the value, `+`.
    ///
    /// One click is one write, so holding a key cannot produce a burst of saves,
    /// and the step is per row so a full range is a reachable number of clicks.
    fn number_row(
        &self, row: NumberRow<'_>, theme: Theme, cx: &mut Context<Self>,
        set: impl Fn(&mut Settings, f64) + Send + Sync + 'static,
    ) -> AnyElement {
        let NumberRow {
            label,
            key,
            value,
            min,
            max,
            step,
            scale,
            decimals,
        } = row;
        let settings = self.settings.clone();
        let set = std::sync::Arc::new(set);
        // The displayed value, which is the one the buttons step from: stepping
        // from the stored value would drift once `scale` is not 1.
        let display = value * scale;
        let bounds = (min * scale, max * scale);

        let step_button = |glyph: &'static str, suffix: &'static str, delta: f64| {
            let settings = settings.clone();
            let set = set.clone();
            let id = format!("number-{key}-{suffix}");
            div()
                .id(gpui::SharedString::from(id))
                .flex()
                .items_center()
                .justify_center()
                .w(px(24.0))
                .h(px(24.0))
                .rounded_md()
                .bg(theme.surface)
                .text_color(theme.text)
                .text_sm()
                .cursor_pointer()
                .hover({
                    let raised = theme.surface_raised;
                    move |style| style.bg(raised)
                })
                .on_click(cx.listener(move |_view, _, _, cx| {
                    if let Some(settings) = &settings {
                        let next = step_and_clamp(display + delta, bounds, step) / scale;
                        let set = set.clone();
                        settings.update(|settings| set(settings, next));
                        persist(settings, cx);
                    }
                    cx.notify();
                }))
                .child(glyph)
        };

        div()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .w(px(ROW_WIDTH))
            .py_1()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_sm()
                    .text_color(theme.text)
                    .child(SharedString::from(label.to_string())),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_1()
                    .child(step_button("−", "dec", -step))
                    .child(
                        div()
                            .id(gpui::SharedString::from(format!("number-{key}-value")))
                            .w(px(64.0))
                            .text_center()
                            .text_sm()
                            .text_color(theme.text)
                            // `max(-0.0)` turns a negative zero from the step
                            // arithmetic into `0`, which is what a user expects
                            // to read.
                            .child(SharedString::from(format!(
                                "{:.*}",
                                decimals,
                                if display == 0.0 { 0.0 } else { display }
                            ))),
                    )
                    .child(step_button("+", "inc", step)),
            )
            .into_any_element()
    }

    /// A single-line text field that commits on Enter.
    fn text_row(&self, key: &'static str, label: String, value: &str, theme: Theme) -> AnyElement {
        // The entity is created once, by `ensure_text_fields`, and looked up here.
        // Rendering therefore never creates or destroys a field, so a repaint
        // mid-edit cannot lose the text.
        let Some(field) = self.text_fields.iter().find(|field| field.key == key) else {
            tracing::warn!(key, "text field was not created before render");
            return div().into_any_element();
        };
        let error = self.text_errors.get(key).cloned();

        let mut row = div().flex().flex_col().gap_1().w(px(ROW_WIDTH)).child(
            div()
                .w(px(FIELD_WIDTH))
                .child(text_input::labelled(label, field.input.clone(), theme)),
        );
        if let Some(message) = error {
            row = row.child(
                div()
                    .text_xs()
                    .text_color(theme.danger)
                    .child(SharedString::from(message)),
            );
        }
        // The stored value is shown when the field is empty, so a user can see
        // what is currently in effect without the field fighting their typing.
        if value.is_empty() {
            row = row.child(
                div()
                    .text_xs()
                    .text_color(theme.text_muted)
                    .child(t("Empty means the default.")),
            );
        }
        row.into_any_element()
    }

    /// Creates every text field on the first frame.
    ///
    /// `new` runs from the route table without a context, and a `TextInput` needs
    /// one, so first render is the earliest point a field can exist. Doing all of
    /// them in one place keeps the creation out of the per-row render path.
    fn ensure_text_fields(&mut self, theme: Theme, cx: &mut Context<Self>) {
        if !self.text_fields.is_empty() {
            return;
        }
        let Some(settings) = self.settings.clone() else {
            return;
        };
        let snapshot = settings.settings();

        // (key, placeholder msgid, current value). A placeholder rather than the
        // stored value for the colours and the proxy: those are long, and showing
        // the shape of a valid entry is more useful than repeating the default.
        let fields: [(&'static str, String, &str); 9] = [
            (TEXT_ACCENT, t("#RRGGBB"), &snapshot.theme.accent_color),
            (
                TEXT_BACKGROUND_PICTURE,
                t("Path to an image"),
                &snapshot.background.root_pic,
            ),
            (
                TEXT_SUBTITLE_FONT,
                t("Subtitle Text Font"),
                &snapshot.subtitle.font,
            ),
            (
                TEXT_SUBTITLE_TEXT_COLOR,
                t("rgb(r,g,b)"),
                &snapshot.subtitle.text_color,
            ),
            (
                TEXT_SUBTITLE_BORDER_COLOR,
                t("rgb(r,g,b)"),
                &snapshot.subtitle.border_color,
            ),
            (
                TEXT_SUBTITLE_BACKGROUND_COLOR,
                t("rgba(r,g,b,a)"),
                &snapshot.subtitle.background_color,
            ),
            (
                TEXT_VERSION_DESCRIPTORS,
                "[]".to_string(),
                &snapshot.library.version_descriptors,
            ),
            (
                TEXT_PROXY,
                t("http://host:port, empty for a direct connection"),
                &snapshot.network.proxy,
            ),
            (
                TEXT_PREFERRED_SERVER,
                t("The last server used"),
                &snapshot.network.preferred_server,
            ),
        ];

        for (key, placeholder, value) in fields {
            let input = cx.new(|cx| TextInput::new(theme, placeholder, cx));
            // Start the field showing what is stored, so Enter with no edit is a
            // no-op rather than a clear.
            if !value.is_empty() {
                let initial = value.to_string();
                input.update(cx, |input, cx| input.set_text(initial, cx));
            }
            cx.subscribe(&input, move |view, _input, event: &Submitted, cx| {
                let text = event.0.clone();
                view.commit_text(key, text, cx);
            })
            .detach();
            self.text_fields.push(TextField { key, input });
        }
    }

    /// Applies one typed value, or records why it was refused.
    ///
    /// Only one arm writes a field that can be refused, so this reads as a table:
    /// validate where a bad value would otherwise be silently ignored, store
    /// verbatim everywhere else (the schema keeps these as strings precisely so a
    /// value the UI does not model survives).
    fn commit_text(&mut self, key: &'static str, text: String, cx: &mut Context<Self>) {
        let Some(settings) = self.settings.clone() else {
            return;
        };
        let value = text.trim().to_string();
        self.text_errors.remove(key);

        match key {
            TEXT_ACCENT => {
                // `#RRGGBB` or a named colour. An invalid accent is ignored at
                // startup by `Theme::set_accent` with only a log line, so it is
                // refused here where the user can see why.
                if Rgba::try_from(value.as_str()).is_err() {
                    self.text_errors
                        .insert(key, t("That is not a colour. Use #RRGGBB."));
                } else {
                    settings.update(|settings| settings.theme.accent_color = value);
                }
            }
            TEXT_BACKGROUND_PICTURE => {
                settings.update(|settings| settings.background.root_pic = value);
            }
            TEXT_SUBTITLE_FONT => {
                settings.update(|settings| settings.subtitle.font = value);
            }
            TEXT_SUBTITLE_TEXT_COLOR => {
                settings.update(|settings| settings.subtitle.text_color = value);
            }
            TEXT_SUBTITLE_BORDER_COLOR => {
                settings.update(|settings| settings.subtitle.border_color = value);
            }
            TEXT_SUBTITLE_BACKGROUND_COLOR => {
                settings.update(|settings| settings.subtitle.background_color = value);
            }
            TEXT_VERSION_DESCRIPTORS => {
                // Kept as the schema stores it: a JSON array whose entry shape
                // belongs to the media layer. Checking that it is an array is what
                // stops a typo from silently dropping every version preference,
                // which is how the legacy UI read it.
                let parses_as_list = value.starts_with('[')
                    && serde_json::from_str::<serde_json::Value>(&value).is_ok();
                if parses_as_list {
                    settings.update(|settings| settings.library.version_descriptors = value);
                } else {
                    self.text_errors.insert(key, t("That is not a JSON list."));
                }
            }
            TEXT_PROXY => {
                // An empty string is a direct connection, which is the schema's
                // own default, so clearing it is a valid choice.
                settings.update(|settings| settings.network.proxy = value);
            }
            TEXT_PREFERRED_SERVER => {
                settings.update(|settings| settings.network.preferred_server = value);
            }
            _ => {
                debug_assert!(false, "no setter for the text field {key}");
            }
        }

        persist(&settings, cx);
        cx.notify();
    }

    // -----------------------------------------------------------------
    // Sections
    // -----------------------------------------------------------------

    fn section(
        title: String, caption: Option<String>, rows: Vec<AnyElement>, theme: Theme,
    ) -> AnyElement {
        let mut block = div()
            .flex()
            .flex_col()
            .gap_2()
            .child(div().text_base().text_color(theme.text).child(title));
        if let Some(caption) = caption {
            block = block.child(
                div()
                    .text_xs()
                    .text_color(theme.text_muted)
                    .child(SharedString::from(caption)),
            );
        }
        block
            .child(div().flex().flex_col().gap_2().children(rows))
            .child(widgets::divider(theme))
            .into_any_element()
    }

    fn appearance_section(&self, theme: Theme, cx: &mut Context<Self>) -> AnyElement {
        let Some(settings) = self.settings.clone() else {
            return div().into_any_element();
        };
        let snapshot = settings.settings();
        let modes = theme_mode_options();
        let mut rows = vec![self.choice_row(
            ChoiceRow {
                label: &t("Theme"),
                key: "theme",
                options: &modes,
            },
            snapshot.theme.mode,
            theme,
            cx,
            |settings, value| settings.theme.mode = value,
        )];
        rows.push(self.toggle_row(
            &t("Use Custom Accent Color"),
            "custom-accent",
            snapshot.theme.use_custom_accent_color,
            theme,
            cx,
            |settings, value| settings.theme.use_custom_accent_color = value,
        ));
        rows.push(self.text_row(
            TEXT_ACCENT,
            t("Accent Color"),
            &snapshot.theme.accent_color,
            theme,
        ));
        rows.push(self.toggle_row(
            &t("Overlay the sidebar on the content"),
            "sidebar-overlay",
            snapshot.window.is_overlay,
            theme,
            cx,
            |settings, value| settings.window.is_overlay = value,
        ));
        rows.push(widgets::divider(theme).into_any_element());
        rows.push(self.toggle_row(
            &t("Show the library background"),
            "background-enabled",
            snapshot.background.enabled,
            theme,
            cx,
            |settings, value| settings.background.enabled = value,
        ));
        rows.push(self.text_row(
            TEXT_BACKGROUND_PICTURE,
            t("Background picture"),
            &snapshot.background.root_pic,
            theme,
        ));
        rows.push(
            div()
                .w(px(ROW_WIDTH))
                .child(widgets::ghost_button(
                    "background-clear",
                    t("Clear the background picture"),
                    theme,
                    cx.listener(|view, _, _, cx| {
                        let Some(settings) = view.settings.clone() else {
                            return;
                        };
                        settings.update(|settings| settings.background.root_pic.clear());
                        // Clear the field too, so the screen does not keep
                        // showing a path that is no longer stored.
                        if let Some(field) = view
                            .text_fields
                            .iter()
                            .find(|field| field.key == TEXT_BACKGROUND_PICTURE)
                        {
                            let input = field.input.clone();
                            input.update(cx, |input, cx| input.set_text("", cx));
                        }
                        persist(&settings, cx);
                        cx.notify();
                    }),
                ))
                .into_any_element(),
        );
        rows.push(self.number_row(
            NumberRow::plain(
                &t("Background opacity (%)"),
                "background-opacity",
                f64::from(snapshot.background.opacity),
                0.0,
                100.0,
                5.0,
            ),
            theme,
            cx,
            |settings, value| settings.background.opacity = value.round() as i32,
        ));
        rows.push(self.toggle_row(
            &t("Blur the background"),
            "background-blur",
            snapshot.background.blur_enabled,
            theme,
            cx,
            |settings, value| settings.background.blur_enabled = value,
        ));
        rows.push(self.number_row(
            NumberRow::plain(
                &t("Blur Radius"),
                "background-blur-radius",
                f64::from(snapshot.background.blur),
                0.0,
                64.0,
                1.0,
            ),
            theme,
            cx,
            |settings, value| settings.background.blur = value.round() as i32,
        ));

        Self::section(
            t("Appearance"),
            Some(t(
                "Theme and accent changes take effect the next time the window opens.",
            )),
            rows,
            theme,
        )
    }

    fn library_section(&self, theme: Theme, cx: &mut Context<Self>) -> AnyElement {
        let Some(settings) = self.settings.clone() else {
            return div().into_any_element();
        };
        let snapshot = settings.settings();
        let text_display = text_display_options();
        let card_style = card_style_options();
        let sort_by = sort_by_options();
        let sort_order = sort_order_options();
        let mut rows = vec![self.choice_row(
            ChoiceRow {
                label: &t("Text Display"),
                key: "item-labels",
                options: &text_display,
            },
            snapshot.library.item_text_display,
            theme,
            cx,
            |settings, value| settings.library.item_text_display = value,
        )];
        rows.push(self.choice_row(
            ChoiceRow {
                label: &t("Card Style"),
                key: "card-style",
                options: &card_style,
            },
            snapshot.library.item_card_style,
            theme,
            cx,
            |settings, value| settings.library.item_card_style = value,
        ));
        rows.push(self.choice_row(
            ChoiceRow {
                label: &t("Sort by"),
                key: "sort-by",
                options: &sort_by,
            },
            snapshot.library.list_sort_by,
            theme,
            cx,
            |settings, value| settings.library.list_sort_by = value,
        ));
        rows.push(self.choice_row(
            ChoiceRow {
                label: &t("Sort order"),
                key: "sort-order",
                options: &sort_order,
            },
            snapshot.library.list_sort_order,
            theme,
            cx,
            |settings, value| settings.library.list_sort_order = value,
        ));
        rows.push(self.toggle_row(
            &t("Merge Continue Watching and Next Up"),
            "merge-resume",
            snapshot.library.merge_resume_and_next_up,
            theme,
            cx,
            |settings, value| settings.library.merge_resume_and_next_up = value,
        ));
        rows.push(self.toggle_row(
            &t("Show the Daily Recommend row"),
            "daily-recommend",
            snapshot.library.daily_recommend,
            theme,
            cx,
            |settings, value| settings.library.daily_recommend = value,
        ));
        rows.push(self.toggle_row(
            &t("Refresh when returning to the home page"),
            "refresh-on-return",
            snapshot.library.is_refresh,
            theme,
            cx,
            |settings, value| settings.library.is_refresh = value,
        ));
        rows.push(self.text_row(
            TEXT_VERSION_DESCRIPTORS,
            t("Preferred Video Version"),
            &snapshot.library.version_descriptors,
            theme,
        ));

        Self::section(t("Library"), None, rows, theme)
    }

    fn playback_section(&self, theme: Theme, cx: &mut Context<Self>) -> AnyElement {
        let Some(settings) = self.settings.clone() else {
            return div().into_any_element();
        };
        let snapshot = settings.settings();
        let action = action_after_end_options();
        let repeat = repeat_mode_options();
        // `music_repeat_mode` is a plain string; an empty one means "never set",
        // which the UI shows as None. Narrowed to a token, not a label: the chip
        // matches the wire value, so translating a label can never change what is
        // stored.
        let repeat_value = repeat_token(&snapshot.playback.music_repeat_mode);
        let mut rows = vec![self.toggle_row(
            &t("Resume from the last position"),
            "use-resume",
            snapshot.playback.resume,
            theme,
            cx,
            |settings, value| settings.playback.resume = value,
        )];
        rows.push(self.choice_row(
            ChoiceRow {
                label: &t("When the video ends"),
                key: "action-after-end",
                options: &action,
            },
            snapshot.playback.action_after_video_end,
            theme,
            cx,
            |settings, value| settings.playback.action_after_video_end = value,
        ));
        rows.push(self.toggle_row(
            &t("Automatically skip intros and outros"),
            "auto-skip-intro-outro",
            snapshot.playback.auto_skip_intro_outro,
            theme,
            cx,
            |settings, value| settings.playback.auto_skip_intro_outro = value,
        ));
        rows.push(self.toggle_row(
            &t("Report playback progress"),
            "progress-enabled",
            snapshot.playback.progress_enabled,
            theme,
            cx,
            |settings, value| settings.playback.progress_enabled = value,
        ));
        rows.push(self.choice_row(
            ChoiceRow {
                label: &t("Repeat Mode"),
                key: "music-repeat",
                options: &repeat,
            },
            repeat_value,
            theme,
            cx,
            |settings, value: &'static str| settings.playback.music_repeat_mode = value.to_string(),
        ));

        Self::section(t("Playback"), None, rows, theme)
    }

    fn video_section(&self, theme: Theme, cx: &mut Context<Self>) -> AnyElement {
        let Some(settings) = self.settings.clone() else {
            return div().into_any_element();
        };
        let snapshot = settings.settings();
        let hwdec = hwdec_options();
        let renderer = renderer_options();
        let scale = video_scale_options();
        let channel = audio_channel_options();
        let language = language_options();
        let mut rows = vec![self.choice_row(
            ChoiceRow {
                label: &t("Hardware decoding"),
                key: "hwdec",
                options: &hwdec,
            },
            snapshot.video.hwdec,
            theme,
            cx,
            |settings, value| settings.video.hwdec = value,
        )];
        rows.push(self.choice_row(
            ChoiceRow {
                label: &t("Video renderer"),
                key: "renderer",
                options: &renderer,
            },
            snapshot.video.renderer,
            theme,
            cx,
            |settings, value| settings.video.renderer = value,
        ));
        rows.push(self.choice_row(
            ChoiceRow {
                label: &t("Video Upscale"),
                key: "scale",
                options: &scale,
            },
            snapshot.video.scale,
            theme,
            cx,
            |settings, value| settings.video.scale = value,
        ));
        rows.push(self.toggle_row(
            &t("Video Deband"),
            "deband",
            snapshot.video.deband,
            theme,
            cx,
            |settings, value| settings.video.deband = value,
        ));
        rows.push(self.toggle_row(
            &t("Rec. 2100 PQ"),
            "rec2100-pq",
            snapshot.video.rec2100_pq_enabled,
            theme,
            cx,
            |settings, value| settings.video.rec2100_pq_enabled = value,
        ));
        rows.push(widgets::divider(theme).into_any_element());
        rows.push(self.number_row(
            NumberRow::plain(
                &t("Cache size (MiB)"),
                "cache-size",
                f64::from(snapshot.video.cache_size),
                0.0,
                10240.0,
                50.0,
            ),
            theme,
            cx,
            |settings, value| settings.video.cache_size = value.round() as i32,
        ));
        rows.push(self.number_row(
            NumberRow::plain(
                &t("Cache time (seconds)"),
                "cache-time",
                f64::from(snapshot.video.cache_time),
                0.0,
                3600.0,
                10.0,
            ),
            theme,
            cx,
            |settings, value| settings.video.cache_time = value.round() as i32,
        ));
        rows.push(widgets::divider(theme).into_any_element());
        rows.push(self.number_row(
            NumberRow::plain(
                &t("Seek forward step (seconds)"),
                "seek-forward",
                f64::from(snapshot.video.seek_forward_step),
                1.0,
                600.0,
                1.0,
            ),
            theme,
            cx,
            |settings, value| settings.video.seek_forward_step = value.round() as i32,
        ));
        rows.push(self.number_row(
            NumberRow::plain(
                &t("Seek backward step (seconds)"),
                "seek-backward",
                f64::from(snapshot.video.seek_backward_step),
                1.0,
                600.0,
                1.0,
            ),
            theme,
            cx,
            |settings, value| settings.video.seek_backward_step = value.round() as i32,
        ));
        rows.push(self.number_row(
            NumberRow::plain(
                &t("Default volume"),
                "default-volume",
                f64::from(snapshot.video.default_volume),
                0.0,
                100.0,
                5.0,
            ),
            theme,
            cx,
            |settings, value| settings.video.default_volume = value.round() as i32,
        ));
        rows.push(widgets::divider(theme).into_any_element());
        rows.push(self.toggle_row(
            &t("Force stereo output"),
            "force-stereo",
            snapshot.video.force_stereo,
            theme,
            cx,
            |settings, value| settings.video.force_stereo = value,
        ));
        rows.push(self.choice_row(
            ChoiceRow {
                label: &t("Audio channel"),
                key: "audio-channel",
                options: &channel,
            },
            snapshot.video.audio_channel,
            theme,
            cx,
            |settings, value| settings.video.audio_channel = value,
        ));
        rows.push(self.choice_row(
            ChoiceRow {
                label: &t("Preferred Audio Language"),
                key: "audio-preferred-lang",
                options: &language,
            },
            snapshot.video.audio_preferred_lang,
            theme,
            cx,
            |settings, value| settings.video.audio_preferred_lang = value,
        ));
        rows.push(self.toggle_row(
            &t("Show the buffer speed label"),
            "show-buffer-speed",
            snapshot.video.show_buffer_speed,
            theme,
            cx,
            |settings, value| settings.video.show_buffer_speed = value,
        ));

        Self::section(t("Video"), None, rows, theme)
    }

    fn subtitle_section(&self, theme: Theme, cx: &mut Context<Self>) -> AnyElement {
        let Some(settings) = self.settings.clone() else {
            return div().into_any_element();
        };
        let snapshot = settings.settings();
        let language = language_options();
        let justify = justify_options();
        let border_style = border_style_options();
        let mut rows = vec![self.choice_row(
            ChoiceRow {
                label: &t("Preferred Subtitle Language"),
                key: "subtitle-preferred-lang",
                options: &language,
            },
            snapshot.subtitle.preferred_lang,
            theme,
            cx,
            |settings, value| settings.subtitle.preferred_lang = value,
        )];
        rows.push(self.toggle_row(
            &t("Bold"),
            "subtitle-bold",
            snapshot.subtitle.bold,
            theme,
            cx,
            |settings, value| settings.subtitle.bold = value,
        ));
        rows.push(self.toggle_row(
            &t("Italic"),
            "subtitle-italic",
            snapshot.subtitle.italic,
            theme,
            cx,
            |settings, value| settings.subtitle.italic = value,
        ));
        rows.push(self.choice_row(
            ChoiceRow {
                label: &t("Justification"),
                key: "subtitle-justify",
                options: &justify,
            },
            snapshot.subtitle.justify,
            theme,
            cx,
            |settings, value| settings.subtitle.justify = value,
        ));
        rows.push(self.number_row(
            NumberRow::plain(
                &t("Position"),
                "subtitle-position",
                f64::from(snapshot.subtitle.position),
                0.0,
                150.0,
                5.0,
            ),
            theme,
            cx,
            |settings, value| settings.subtitle.position = value.round() as i32,
        ));
        rows.push(self.number_row(
            NumberRow::plain(
                &t("Subtitle Text Size"),
                "subtitle-size",
                f64::from(snapshot.subtitle.size),
                8.0,
                128.0,
                2.0,
            ),
            theme,
            cx,
            |settings, value| settings.subtitle.size = value.round() as i32,
        ));
        rows.push(
            self.number_row(
                NumberRow::plain(
                    &t("Subtitle Text Scale"),
                    "subtitle-scale",
                    snapshot.subtitle.scale,
                    0.5,
                    3.0,
                    0.05,
                )
                .decimals(2),
                theme,
                cx,
                |settings, value| settings.subtitle.scale = value,
            ),
        );
        rows.push(self.text_row(
            TEXT_SUBTITLE_FONT,
            t("Font family"),
            &snapshot.subtitle.font,
            theme,
        ));
        rows.push(self.choice_row(
            ChoiceRow {
                label: &t("Border Style"),
                key: "subtitle-border-style",
                options: &border_style,
            },
            snapshot.subtitle.border_style,
            theme,
            cx,
            |settings, value| settings.subtitle.border_style = value,
        ));
        rows.push(self.number_row(
            NumberRow::plain(
                &t("Border Size"),
                "subtitle-border-size",
                f64::from(snapshot.subtitle.border_size),
                0.0,
                20.0,
                1.0,
            ),
            theme,
            cx,
            |settings, value| settings.subtitle.border_size = value.round() as i32,
        ));
        rows.push(self.number_row(
            NumberRow::plain(
                &t("Shadow Offset"),
                "subtitle-shadow-offset",
                f64::from(snapshot.subtitle.shadow_offset),
                0.0,
                20.0,
                1.0,
            ),
            theme,
            cx,
            |settings, value| settings.subtitle.shadow_offset = value.round() as i32,
        ));
        rows.push(self.toggle_row(
            &t("Stretch Image Subtitles to Screen"),
            "subtitle-stretch-image-subs",
            snapshot.subtitle.stretch_image_subs_to_screen,
            theme,
            cx,
            |settings, value| settings.subtitle.stretch_image_subs_to_screen = value,
        ));
        rows.push(self.text_row(
            TEXT_SUBTITLE_TEXT_COLOR,
            t("Subtitle Color"),
            &snapshot.subtitle.text_color,
            theme,
        ));
        rows.push(self.text_row(
            TEXT_SUBTITLE_BORDER_COLOR,
            t("Border Color"),
            &snapshot.subtitle.border_color,
            theme,
        ));
        rows.push(self.text_row(
            TEXT_SUBTITLE_BACKGROUND_COLOR,
            t("Background Color"),
            &snapshot.subtitle.background_color,
            theme,
        ));

        Self::section(t("Subtitles"), None, rows, theme)
    }

    fn danmaku_section(&self, theme: Theme, cx: &mut Context<Self>) -> AnyElement {
        let Some(settings) = self.settings.clone() else {
            return div().into_any_element();
        };
        let snapshot = settings.settings();
        let intensity = danmaku_intensity_options();
        let mut rows = vec![self.toggle_row(
            &t("Show danmaku"),
            "danmaku-enabled",
            snapshot.danmaku.enabled,
            theme,
            cx,
            |settings, value| settings.danmaku.enabled = value,
        )];
        // Two opacity keys exist in the schema. `mpv_opacity` is the one the
        // renderer reads, so it is the one labelled plainly; `opacity` is kept
        // separately because the GTK build wrote it and nothing folded the two.
        rows.push(self.number_row(
            NumberRow::percent(
                &t("Danmaku opacity (%)"),
                "danmaku-opacity",
                snapshot.danmaku.mpv_opacity,
                5.0,
            ),
            theme,
            cx,
            |settings, value| settings.danmaku.mpv_opacity = value,
        ));
        rows.push(self.number_row(
            NumberRow::percent(
                &t("Legacy danmaku opacity (%)"),
                "danmaku-legacy-opacity",
                snapshot.danmaku.opacity,
                5.0,
            ),
            theme,
            cx,
            |settings, value| settings.danmaku.opacity = value,
        ));
        rows.push(self.choice_row(
            ChoiceRow {
                label: &t("Danmaku Intensity"),
                key: "danmaku-intensity",
                options: &intensity,
            },
            snapshot.danmaku.intensity,
            theme,
            cx,
            |settings, value| settings.danmaku.intensity = value,
        ));
        rows.push(
            self.number_row(
                NumberRow::plain(
                    &t("Speed factor"),
                    "danmaku-speed-factor",
                    snapshot.danmaku.speed_factor,
                    0.25,
                    3.0,
                    0.25,
                )
                .decimals(2),
                theme,
                cx,
                |settings, value| settings.danmaku.speed_factor = value,
            ),
        );
        rows.push(
            self.number_row(
                NumberRow::plain(
                    &t("Font Size"),
                    "danmaku-font-size",
                    snapshot.danmaku.font_size,
                    8.0,
                    96.0,
                    2.0,
                )
                .decimals(1),
                theme,
                cx,
                |settings, value| settings.danmaku.font_size = value,
            ),
        );
        rows.push(self.number_row(
            NumberRow::plain(
                &t("Font Weight"),
                "danmaku-font-weight",
                snapshot.danmaku.font_weight,
                0.0,
                11.0,
                1.0,
            ),
            theme,
            cx,
            |settings, value| settings.danmaku.font_weight = value,
        ));
        rows.push(
            self.number_row(
                NumberRow::plain(
                    &t("Spacing"),
                    "danmaku-spacing-factor",
                    snapshot.danmaku.spacing_factor,
                    0.5,
                    3.0,
                    0.1,
                )
                .decimals(1),
                theme,
                cx,
                |settings, value| settings.danmaku.spacing_factor = value,
            ),
        );
        rows.push(
            self.number_row(
                NumberRow::plain(
                    &t("Outline size"),
                    "danmaku-outline-size",
                    snapshot.danmaku.outline_size,
                    0.0,
                    8.0,
                    0.5,
                )
                .decimals(1),
                theme,
                cx,
                |settings, value| settings.danmaku.outline_size = value,
            ),
        );
        rows.push(
            self.number_row(
                NumberRow::plain(
                    &t("Shadow Offset"),
                    "danmaku-shadow-offset",
                    snapshot.danmaku.shadow_offset,
                    0.0,
                    8.0,
                    0.5,
                )
                .decimals(1),
                theme,
                cx,
                |settings, value| settings.danmaku.shadow_offset = value,
            ),
        );

        Self::section(
            t("Danmaku"),
            Some(t(
                "The legacy danmaku opacity is kept from the GTK build; the renderer uses the other one.",
            )),
            rows,
            theme,
        )
    }

    fn network_section(&self, theme: Theme, cx: &mut Context<Self>) -> AnyElement {
        let Some(settings) = self.settings.clone() else {
            return div().into_any_element();
        };
        let snapshot = settings.settings();
        let mut rows = vec![self.text_row(TEXT_PROXY, t("Proxy"), &snapshot.network.proxy, theme)];
        rows.push(self.number_row(
            NumberRow::plain(
                &t("Threads"),
                "network-threads",
                f64::from(snapshot.network.threads),
                1.0,
                64.0,
                1.0,
            ),
            theme,
            cx,
            |settings, value| settings.network.threads = value.round() as i32,
        ));
        rows.push(self.text_row(
            TEXT_PREFERRED_SERVER,
            t("Preferred server"),
            &snapshot.network.preferred_server,
            theme,
        ));
        rows.push(self.toggle_row(
            &t("Auto Select Last Server"),
            "auto-select-server",
            snapshot.network.auto_select_server,
            theme,
            cx,
            |settings, value| settings.network.auto_select_server = value,
        ));

        Self::section(
            t("Network"),
            Some(t(
                "The proxy takes effect the next time a server is connected.",
            )),
            rows,
            theme,
        )
    }

    fn accounts_section(&self, theme: Theme, cx: &mut Context<Self>) -> AnyElement {
        let Some(settings) = self.settings.clone() else {
            return div().into_any_element();
        };
        let count = saved_account_count(&settings.settings());
        // `tn` picks the plural form; the placeholder is substituted after
        // translation, which is the whole reason the msgids carry one. There is no
        // `tn_fmt` helper, and passing a translated string to `t_fmt` would look
        // its result up as a msgid, so the substitution is explicit.
        let summary = tn(
            "{count} saved account",
            "{count} saved accounts",
            count as u64,
        )
        .replace("{count}", &count.to_string());

        let mut rows: Vec<AnyElement> = vec![
            div()
                .text_sm()
                .text_color(theme.text)
                .child(SharedString::from(summary))
                .into_any_element(),
        ];

        if let Some(nav) = self.nav.clone() {
            let servers = nav.clone();
            let account = nav.clone();
            rows.push(
                div()
                    .flex()
                    .flex_row()
                    .gap_2()
                    .child(widgets::primary_button(
                        "settings-open-servers",
                        t("Servers"),
                        theme,
                        cx.listener(move |_view, _, _, cx| {
                            servers.go(Route::Servers, cx);
                        }),
                    ))
                    .child(widgets::ghost_button(
                        "settings-open-account",
                        t("Account"),
                        theme,
                        cx.listener(move |_view, _, _, cx| {
                            account.go(Route::AccountSettings, cx);
                        }),
                    ))
                    .into_any_element(),
            );
        } else {
            rows.push(
                div()
                    .text_xs()
                    .text_color(theme.text_muted)
                    .child(t("Open Servers from the sidebar to manage accounts."))
                    .into_any_element(),
            );
        }

        Self::section(t("Accounts"), None, rows, theme)
    }

    /// Starts the settings watch loop, once.
    ///
    /// A task rather than `observe_global`: [`SettingsHandle`] publishes on a
    /// `watch` channel, which conflates a burst of edits into one notification,
    /// so a repaint per burst is exactly what is wanted.
    fn start_watching(&mut self, cx: &mut Context<Self>) {
        if self.watching {
            return;
        }
        let Some(mut changes) = self.changes.clone() else {
            return;
        };
        self.watching = true;
        cx.spawn(async move |this, cx| {
            // The receiver already holds the current value; the first `changed`
            // waits for the next write, which is what avoids a repaint loop.
            while changes.changed().await.is_ok() {
                if this.update(cx, |_view, cx| cx.notify()).is_err() {
                    break;
                }
            }
        })
        .detach();
    }
}

impl Render for AppSettingsView {
    // `Render::render` is declared to return `impl IntoElement`; naming a
    // concrete type here would be a different signature, which clippy flags. The
    // scroll container is a `Stateful<Div>`, so it is the right shape anyway.
    #[allow(refining_impl_trait)]
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = *Theme::current(cx);

        // The no-settings arm returns an element of a different type, so it goes
        // through `into_any_element` while the main arm stays concrete.
        let Some(settings) = self.settings.clone() else {
            return div()
                .flex()
                .flex_col()
                .size_full()
                .p_4()
                .child(widgets::empty_block(
                    &t("Settings are unavailable: the app was started without a settings file."),
                    theme,
                ))
                .into_any_element();
        };

        self.ensure_text_fields(theme, cx);
        self.start_watching(cx);

        let mut container = div()
            .id("settings-scroll")
            .flex()
            .flex_col()
            .gap_3()
            .size_full()
            .p_4()
            .overflow_y_scroll()
            .child(div().text_2xl().text_color(theme.text).child(t("Settings")))
            .child(
                div()
                    .text_xs()
                    .text_color(theme.text_muted)
                    .child(gettext_path_line(&settings)),
            )
            .child(div().text_xs().text_color(theme.text_muted).child(t(
                "Changes are saved immediately. Values with a field are applied when you press Enter.",
            )))
            .child(widgets::divider(theme));

        container = container
            .child(self.appearance_section(theme, cx))
            .child(self.library_section(theme, cx))
            .child(self.playback_section(theme, cx))
            .child(self.video_section(theme, cx))
            .child(self.subtitle_section(theme, cx))
            .child(self.danmaku_section(theme, cx))
            .child(self.network_section(theme, cx))
            .child(self.accounts_section(theme, cx));

        container.into_any_element()
    }
}

/// `settings.toml`'s path, so a user reporting a problem can find the file.
fn gettext_path_line(settings: &SettingsHandle) -> SharedString {
    SharedString::from(t_fmt(
        "Stored at {path}",
        &[("path", &settings.path().display().to_string())],
    ))
}

/// How many usable accounts the settings document holds.
///
/// Mirrors the filter in `library::data`'s account loader — an entry counts only
/// when it decodes as an [`tsukimi_core::models::Account`] and carries both a
/// token and a server URL — because this screen has the settings handle but no
/// [`super::super::data::Session`] to ask. A count is all it needs; the list
/// itself belongs to the server screen.
fn saved_account_count(settings: &Settings) -> usize {
    let Ok(value) = serde_json::from_str::<serde_json::Value>(&settings.account.accounts) else {
        return 0;
    };
    let Some(entries) = value.as_array() else {
        return 0;
    };
    entries
        .iter()
        .filter_map(|entry| {
            serde_json::from_value::<tsukimi_core::models::Account>(entry.clone()).ok()
        })
        .filter(|account| !account.access_token.is_empty() && !account.server_url.is_empty())
        .count()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every option table, so a test can assert exhaustiveness over the schema's
    /// variants without repeating the tables.
    fn all_labelled_keys() -> Vec<&'static str> {
        vec![
            TEXT_ACCENT,
            TEXT_BACKGROUND_PICTURE,
            TEXT_SUBTITLE_FONT,
            TEXT_SUBTITLE_TEXT_COLOR,
            TEXT_SUBTITLE_BORDER_COLOR,
            TEXT_SUBTITLE_BACKGROUND_COLOR,
            TEXT_VERSION_DESCRIPTORS,
            TEXT_PROXY,
            TEXT_PREFERRED_SERVER,
        ]
    }

    /// A settings handle that never writes: every save targets a path in a
    /// directory that does not exist, and `persist` only logs the failure.
    fn handle() -> SettingsHandle {
        SettingsHandle::new(Settings::default(), "/nonexistent/tsukimi/settings.toml")
    }

    // -----------------------------------------------------------------
    // Option tables: exhaustiveness over the real enum variants
    // -----------------------------------------------------------------

    #[test]
    fn every_theme_mode_has_a_chip() {
        let offered: Vec<ThemeMode> = theme_mode_options()
            .into_iter()
            .map(|(_, _, value)| value)
            .collect();
        // `Unrecognized` is deliberately absent: it is a value from outside this
        // build, so no chip can represent it. The row reports it instead.
        for mode in [ThemeMode::Auto, ThemeMode::Light, ThemeMode::Dark] {
            assert!(offered.contains(&mode), "{mode:?} must be selectable");
        }
        assert_eq!(offered.len(), 3, "no duplicate chips");
    }

    #[test]
    fn every_hwdec_and_renderer_and_scale_variant_has_a_chip() {
        let hwdec: Vec<Hwdec> = hwdec_options()
            .into_iter()
            .map(|(_, _, value)| value)
            .collect();
        for value in [Hwdec::No, Hwdec::AutoSafe, Hwdec::Vaapi] {
            assert!(hwdec.contains(&value), "hwdec {value:?} must be selectable");
        }

        let renderer: Vec<Renderer> = renderer_options()
            .into_iter()
            .map(|(_, _, value)| value)
            .collect();
        for value in [
            Renderer::Automatic,
            Renderer::Vulkan,
            Renderer::OpenGl,
            Renderer::Wlshm,
        ] {
            assert!(
                renderer.contains(&value),
                "renderer {value:?} must be selectable"
            );
        }

        let scales: Vec<VideoScale> = video_scale_options()
            .into_iter()
            .map(|(_, _, value)| value)
            .collect();
        for value in [
            VideoScale::Lanczos,
            VideoScale::Bilinear,
            VideoScale::EwaLanczos,
            VideoScale::Mitchell,
            VideoScale::Hermite,
            VideoScale::Oversample,
            VideoScale::Linear,
            VideoScale::EwaHanning,
            VideoScale::EwaLanczosSharp,
        ] {
            assert!(
                scales.contains(&value),
                "scale {value:?} must be selectable"
            );
        }
    }

    #[test]
    fn every_audio_and_subtitle_enum_variant_has_a_chip() {
        let channels: Vec<AudioChannel> = audio_channel_options()
            .into_iter()
            .map(|(_, _, value)| value)
            .collect();
        for value in [
            AudioChannel::Auto,
            AudioChannel::AutoSafe,
            AudioChannel::Mono,
            AudioChannel::Stereo,
        ] {
            assert!(
                channels.contains(&value),
                "channel {value:?} must be selectable"
            );
        }

        let languages: Vec<PreferredLanguage> = language_options()
            .into_iter()
            .map(|(_, _, value)| value)
            .collect();
        for value in [
            PreferredLanguage::None,
            PreferredLanguage::English,
            PreferredLanguage::Chinese,
            PreferredLanguage::Japanese,
        ] {
            assert!(
                languages.contains(&value),
                "language {value:?} must be selectable"
            );
        }

        let actions: Vec<ActionAfterVideoEnd> = action_after_end_options()
            .into_iter()
            .map(|(_, _, value)| value)
            .collect();
        for value in [
            ActionAfterVideoEnd::PlayNext,
            ActionAfterVideoEnd::Loop,
            ActionAfterVideoEnd::Stop,
        ] {
            assert!(
                actions.contains(&value),
                "action {value:?} must be selectable"
            );
        }

        let justifies: Vec<SubtitleJustify> = justify_options()
            .into_iter()
            .map(|(_, _, value)| value)
            .collect();
        for value in [
            SubtitleJustify::Left,
            SubtitleJustify::Center,
            SubtitleJustify::Right,
        ] {
            assert!(
                justifies.contains(&value),
                "justify {value:?} must be selectable"
            );
        }

        let borders: Vec<SubtitleBorderStyle> = border_style_options()
            .into_iter()
            .map(|(_, _, value)| value)
            .collect();
        for value in [
            SubtitleBorderStyle::OutlineAndShadow,
            SubtitleBorderStyle::OpaqueBox,
            SubtitleBorderStyle::BackgroundBox,
        ] {
            assert!(
                borders.contains(&value),
                "border {value:?} must be selectable"
            );
        }
    }

    #[test]
    fn every_sort_index_the_legacy_enum_had_is_offered() {
        let offered: Vec<i32> = sort_by_options()
            .into_iter()
            .map(|(_, _, value)| value)
            .collect();
        // The legacy `SortBy` enum ran 0..=10 with no gaps; a missing index would
        // be a sort the user cannot choose.
        assert_eq!(offered, (0..=10).collect::<Vec<_>>());
        let order: Vec<i32> = sort_order_options()
            .into_iter()
            .map(|(_, _, value)| value)
            .collect();
        assert_eq!(order, vec![0, 1], "ascending 0, descending 1");
    }

    #[test]
    fn every_danmaku_intensity_step_is_offered() {
        // `media::Intensity` maps 0..=3 onto Quarter/Half/Full/Overlay.
        let offered: Vec<f64> = danmaku_intensity_options()
            .into_iter()
            .map(|(_, _, value)| value)
            .collect();
        assert_eq!(offered, vec![0.0, 1.0, 2.0, 3.0]);
    }

    #[test]
    fn option_keys_are_unique_and_locale_independent() {
        // The id is built from the key, so two chips sharing a key would share an
        // element id; and a key that changed with the locale would change every
        // id with it.
        let tables: Vec<Vec<(&'static str, String, ())>> = vec![
            theme_mode_options()
                .into_iter()
                .map(|(key, label, _)| (key, label, ()))
                .collect(),
            hwdec_options()
                .into_iter()
                .map(|(key, label, _)| (key, label, ()))
                .collect(),
            sort_by_options()
                .into_iter()
                .map(|(key, label, _)| (key, label, ()))
                .collect(),
        ];
        for table in tables {
            let mut keys: Vec<&str> = table.iter().map(|(key, _, _)| *key).collect();
            let before = keys.len();
            keys.sort_unstable();
            keys.dedup();
            assert_eq!(keys.len(), before, "duplicate option key in a table");
            for key in keys {
                assert!(
                    key.is_ascii() && !key.contains(' '),
                    "a key must be a stable identifier, not prose: {key:?}"
                );
            }
        }
    }

    // -----------------------------------------------------------------
    // Repeat mode: the one string-valued choice
    // -----------------------------------------------------------------

    #[test]
    fn repeat_mode_tokens_match_what_the_player_parses() {
        // The player parses these three tokens; if they drift the setting becomes
        // a no-op that looks like it works.
        let tokens: Vec<&str> = repeat_mode_options()
            .into_iter()
            .map(|(_, _, token)| token)
            .collect();
        assert_eq!(tokens, vec!["none", "repeat", "repeat-one"]);
    }

    #[test]
    fn a_repeat_token_round_trips_and_the_unset_default_reads_as_none() {
        for (_, _, token) in repeat_mode_options() {
            assert_eq!(repeat_token(token), token);
        }
        // `""` is the schema's default and means the key was never written.
        assert_eq!(repeat_token(""), "none");
        assert_eq!(repeat_token("none"), "none");
    }

    #[test]
    fn an_unknown_repeat_token_selects_no_chip() {
        let selected = repeat_token("shuffle-everything");
        assert_eq!(selected, UNKNOWN_TOKEN);
        assert!(
            !repeat_mode_options()
                .iter()
                .any(|(_, _, token)| *token == selected),
            "a token outside the table must not match any chip"
        );
    }

    // -----------------------------------------------------------------
    // Numeric stepping
    // -----------------------------------------------------------------

    #[test]
    fn stepping_moves_a_whole_step_and_stays_in_range() {
        // From the middle: one click is exactly one step.
        assert_eq!(step_and_clamp(50.0, (0.0, 100.0), 5.0), 50.0);
        assert_eq!(step_and_clamp(55.0, (0.0, 100.0), 5.0), 55.0);
        // A hand-edited value off the grid snaps onto it rather than staying off,
        // or repeated clicks would never reach a round number.
        assert_eq!(step_and_clamp(37.0, (0.0, 100.0), 5.0), 35.0);
        assert_eq!(step_and_clamp(38.0, (0.0, 100.0), 5.0), 40.0);
    }

    #[test]
    fn stepping_clamps_at_both_ends() {
        assert_eq!(step_and_clamp(-10.0, (0.0, 100.0), 5.0), 0.0);
        assert_eq!(step_and_clamp(140.0, (0.0, 100.0), 5.0), 100.0);
        // A non-finite value cannot escape the range: `NaN` compares false against
        // everything, so the clamp has to be reached explicitly.
        assert_eq!(step_and_clamp(f64::NAN, (0.0, 100.0), 5.0), 0.0);
        assert_eq!(step_and_clamp(f64::INFINITY, (3.0, 9.0), 1.0), 9.0);
    }

    #[test]
    fn a_non_positive_step_falls_back_to_the_lower_bound() {
        // Not reachable from a row's own table, but a zero step would divide by
        // zero and produce `NaN`, which would then be written to the settings file.
        assert_eq!(step_and_clamp(50.0, (0.0, 100.0), 0.0), 0.0);
        assert_eq!(step_and_clamp(50.0, (0.0, 100.0), -1.0), 0.0);
    }

    #[test]
    fn a_percentage_row_shows_and_steps_a_fraction() {
        // `mpv_danmaku_opacity` is stored 0.0..=1.0 and displayed as a percentage.
        let row = NumberRow::percent("Danmaku opacity (%)", "opacity", 0.7, 5.0);
        assert_eq!(row.scale, 100.0);
        assert_eq!(row.value * row.scale, 70.0);
        // One click is five percentage points, i.e. 0.05 stored.
        let display = row.value * row.scale + row.step;
        assert_eq!(display, 75.0);
        assert_eq!(
            step_and_clamp(display, (0.0, 100.0), row.step) / row.scale,
            0.75
        );
    }

    // -----------------------------------------------------------------
    // Account count
    // -----------------------------------------------------------------

    #[test]
    fn the_account_count_matches_the_session_loaders_filter() {
        let mut settings = Settings::default();
        // Tenable: a token and a URL.
        settings.account.accounts = serde_json::json!([
            {
                "server_url": "https://a.example/",
                "server_name": "A",
                "user_id": "u1",
                "username": "alice",
                "access_token": "token"
            },
            {
                "server_url": "https://b.example/",
                "server_name": "B",
                "user_id": "u2",
                "username": "bob",
                "access_token": ""
            }
        ])
        .to_string();
        assert_eq!(
            saved_account_count(&settings),
            1,
            "an entry without a token is not a usable account"
        );
    }

    #[test]
    fn an_unreadable_account_blob_counts_zero_instead_of_panicking() {
        let mut settings = Settings::default();
        // A GTK-era blob: objects with `servername`/`server`/`port`, which the
        // session loader skips. The screen must not panic on the way to showing
        // the same number the sidebar shows.
        settings.account.accounts = "not json".to_string();
        assert_eq!(saved_account_count(&settings), 0);

        settings.account.accounts = serde_json::json!({"accounts": []}).to_string();
        assert_eq!(saved_account_count(&settings), 0, "not an array");

        settings.account.accounts = "[]".to_string();
        assert_eq!(saved_account_count(&settings), 0);
    }

    // -----------------------------------------------------------------
    // Text-field keys
    // -----------------------------------------------------------------

    #[test]
    fn every_text_field_key_is_distinct_and_ascii() {
        let keys = all_labelled_keys();
        let mut sorted = keys.clone();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(sorted.len(), keys.len(), "two fields share a key");
        for key in keys {
            assert!(
                key.is_ascii() && !key.contains(' '),
                "a key is an identifier, never a label: {key:?}"
            );
        }
    }

    #[test]
    fn a_settings_write_reaches_other_views_through_the_handle() {
        // This is the property the whole screen depends on: a write here is not
        // local state, it is the shared value the player and the shell read.
        let handle = handle();
        let mut receiver = handle.changes();

        handle.update(|settings| settings.video.hwdec = Hwdec::Vaapi);

        assert_eq!(
            receiver.borrow_and_update().video.hwdec,
            Hwdec::Vaapi,
            "the watch channel must carry the change"
        );
        assert_eq!(handle.settings().video.hwdec, Hwdec::Vaapi);
    }

    #[test]
    fn a_single_update_can_write_several_fields_in_one_notification() {
        // The requirement is one `update` per edit, not one per field: a row that
        // must change two values (audio channel plus force-stereo, say) has to do
        // it in a single call or the player sees a half-applied state.
        let handle = handle();
        let mut receiver = handle.changes();

        handle.update(|settings| {
            settings.video.force_stereo = true;
            settings.video.audio_channel = AudioChannel::Stereo;
        });

        let snapshot = receiver.borrow_and_update();
        assert!(snapshot.video.force_stereo);
        assert_eq!(snapshot.video.audio_channel, AudioChannel::Stereo);
    }

    #[test]
    fn a_view_without_a_settings_handle_reports_nothing_rather_than_panicking() {
        // The headless entry point has no settings file, which is a supported
        // start (the shell shows an empty block); construction must not unwrap.
        let view = AppSettingsView::new(None);
        assert!(view.settings.is_none());
        assert!(view.changes.is_none());
        assert!(view.nav.is_none());
    }

    // -----------------------------------------------------------------
    // Version descriptors: the one validated text field
    // -----------------------------------------------------------------

    #[test]
    fn a_version_descriptor_list_is_stored_verbatim_when_it_is_a_list() {
        let handle = handle();
        let stored = r#"[{"content":"1080p","type_":"String"}]"#;
        handle.update(|settings| settings.library.version_descriptors = stored.to_string());
        // Verbatim is the point: the entry shape belongs to the media layer, so the
        // settings layer must not normalise it.
        assert_eq!(
            handle.settings().library.version_descriptors,
            stored,
            "the bytes must survive unchanged"
        );
    }

    #[test]
    fn the_descriptor_list_validation_rejects_anything_that_is_not_an_array() {
        // Mirrors the check `commit_text` applies, so the rule is pinned without a
        // rendered field.
        for bad in ["", "{}", "1080p", "[", "[1,"] {
            let ok = bad.starts_with('[') && serde_json::from_str::<serde_json::Value>(bad).is_ok();
            assert!(!ok, "{bad:?} must be refused");
        }
        for good in ["[]", "[{}]", r#"[{"content":"x","type_":"Regex"}]"#] {
            let ok =
                good.starts_with('[') && serde_json::from_str::<serde_json::Value>(good).is_ok();
            assert!(ok, "{good:?} must be accepted");
        }
    }

    #[test]
    fn the_accent_colour_check_accepts_what_the_theme_parser_accepts() {
        // A value that passes here but fails `Theme::set_accent` would be stored and
        // then ignored at startup with only a log line.
        for good in ["#AEB5FA", "#000000", "#ffffff"] {
            assert!(Rgba::try_from(good).is_ok(), "{good:?} must be accepted");
        }
        for bad in ["", "AEB5FA", "#GGGGGG", "red-ish"] {
            assert!(Rgba::try_from(bad).is_err(), "{bad:?} must be refused");
        }
    }
}

/// Tests that need a GPUI context, so a frame is actually drawn.
#[cfg(test)]
mod gpui_tests {
    use super::*;
    use gpui::TestAppContext;

    /// A root that renders one screen, so a window has something `Render`-able.
    ///
    /// `TestAppContext::add_window` needs a root view, and the screen is not one:
    /// whatever the window layer mounts owns it. This is the smallest equivalent,
    /// and it keeps the entity reachable so a test can read the screen's state
    /// after a frame.
    struct ScreenRoot {
        screen: Entity<AppSettingsView>,
    }

    impl Render for ScreenRoot {
        fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            self.screen.clone()
        }
    }

    /// A handle whose writes fail: the path is in a directory that does not exist,
    /// so `persist`'s background task logs rather than touching a real settings
    /// file while these tests exercise the save path.
    fn handle_with(settings: Settings) -> SettingsHandle {
        SettingsHandle::new(settings, "/nonexistent/tsukimi/settings.toml")
    }

    fn handle() -> SettingsHandle {
        handle_with(Settings::default())
    }

    /// Opens a window, draws one frame, and returns the mounted root.
    ///
    /// The frame is the point: `ensure_text_fields` and `start_watching` both need
    /// a `Context<AppSettingsView>`, which only a render supplies, and every row
    /// closure is built for the first time here — a setter whose type does not
    /// match its field fails at this call.
    fn frame(
        cx: &mut TestAppContext, settings: Option<SettingsHandle>,
    ) -> (gpui::WindowHandle<ScreenRoot>, Entity<AppSettingsView>) {
        cx.update(crate::library::install);
        cx.update(|cx| Theme::set(cx, Theme::for_mode(crate::theme::Mode::Dark)));
        let mut screen = None;
        let window = cx.add_window(|_, cx| {
            let view = cx.new(|_| AppSettingsView::new(settings));
            screen = Some(view.clone());
            ScreenRoot { screen: view }
        });
        cx.run_until_parked();
        let view = screen.expect("the root must have been built");
        (window, view)
    }

    #[test]
    fn the_accounts_section_is_informational_until_a_nav_is_attached() {
        // The route table builds this view from a branch shared with every other
        // screen, so it passes the settings handle only. The nav is attached by
        // `with_nav`, and until then the Accounts section can report a count but
        // has nothing to navigate with.
        let view = AppSettingsView::new(None);
        assert!(view.nav.is_none());

        let nav = Nav::new(
            super::super::super::nav::SharedRouter::new(super::super::super::router::Route::Home),
            crate::library::data::Session::detached(),
        );
        let view = view.with_nav(nav);
        assert!(view.nav.is_some(), "with_nav must attach the router");
    }

    #[gpui::test]
    fn a_frame_creates_every_text_field(cx: &mut TestAppContext) {
        // Nine fields exist in the table; a frame must create all of them, or the
        // row that draws one logs a warning and shows nothing.
        let (_window, view) = frame(cx, Some(handle()));
        let created = cx.update(|cx| view.read(cx).text_fields.len());
        assert_eq!(created, 9, "every text field must exist after one frame");
    }

    #[gpui::test]
    fn a_frame_with_no_settings_file_shows_the_unavailable_block(cx: &mut TestAppContext) {
        // The headless start has no settings file. The screen must render the
        // explanation rather than panic on an unwrapped handle.
        let (_window, view) = frame(cx, None);
        let fields = cx.update(|cx| view.read(cx).text_fields.len());
        assert_eq!(fields, 0, "no handle means no fields, and no panic");
    }

    #[gpui::test]
    fn the_first_frame_arms_the_settings_watch(cx: &mut TestAppContext) {
        // Without the watch, a change made elsewhere (the sidebar toggling
        // `is_overlay`, the player writing a resume point) would leave this screen
        // showing a stale value until the user navigated away and back.
        let settings = handle();
        let (_window, view) = frame(cx, Some(settings.clone()));
        assert!(cx.update(|cx| view.read(cx).watching));

        let mut watcher = settings.changes();
        settings.update(|settings| settings.video.hwdec = Hwdec::Vaapi);
        cx.run_until_parked();

        assert_eq!(
            watcher.borrow_and_update().video.hwdec,
            Hwdec::Vaapi,
            "a write must reach an independent holder of the handle"
        );
    }

    #[gpui::test]
    fn the_accent_field_starts_holding_the_stored_colour(cx: &mut TestAppContext) {
        // Seeded from storage, so pressing Enter without editing is a no-op
        // rather than a clear.
        let mut bootstrap = Settings::default();
        bootstrap.theme.accent_color = "#123456".to_string();
        let (_window, view) = frame(cx, Some(handle_with(bootstrap)));

        let text = cx.update(|cx| {
            let screen = view.read(cx);
            let field = screen
                .text_fields
                .iter()
                .find(|field| field.key == TEXT_ACCENT)
                .expect("the accent field exists");
            field.input.read(cx).text()
        });
        assert_eq!(text, "#123456");
    }
}

/// The editability inventory, pinned.
///
/// The schema has 77 keys. This module's docs claim 65 are editable and name the
/// twelve that are not; a key added to the schema without a control here would
/// make that sentence wrong, and a control that writes a key the docs call
/// ineditable would make it contradictory. Both are checked below against an
/// explicit list rather than a count, so the failure names the key.
#[cfg(test)]
mod inventory {
    /// Every schema key this screen writes, minus `account.accounts`, which only
    /// the account screen and these tests write.
    ///
    /// Kept as literals because the point is to be auditable against
    /// `settings/schema.rs` by eye and by diff, not to be derived from the code
    /// that would then agree with itself.
    const EDITABLE: [&str; 65] = [
        "theme.mode",
        "theme.accent_color",
        "theme.use_custom_accent_color",
        "background.root_pic",
        "background.opacity",
        "background.blur",
        "background.blur_enabled",
        "background.enabled",
        "window.is_overlay",
        "library.item_text_display",
        "library.item_card_style",
        "library.list_sort_by",
        "library.list_sort_order",
        "library.is_refresh",
        "library.daily_recommend",
        "library.merge_resume_and_next_up",
        "library.version_descriptors",
        "playback.resume",
        "playback.action_after_video_end",
        "playback.auto_skip_intro_outro",
        "playback.progress_enabled",
        "playback.music_repeat_mode",
        "video.hwdec",
        "video.renderer",
        "video.scale",
        "video.deband",
        "video.cache_size",
        "video.cache_time",
        "video.seek_forward_step",
        "video.seek_backward_step",
        "video.default_volume",
        "video.force_stereo",
        "video.audio_channel",
        "video.audio_preferred_lang",
        "video.rec2100_pq_enabled",
        "video.show_buffer_speed",
        "subtitle.preferred_lang",
        "subtitle.bold",
        "subtitle.italic",
        "subtitle.justify",
        "subtitle.position",
        "subtitle.size",
        "subtitle.scale",
        "subtitle.font",
        "subtitle.border_style",
        "subtitle.border_size",
        "subtitle.shadow_offset",
        "subtitle.stretch_image_subs_to_screen",
        "subtitle.text_color",
        "subtitle.border_color",
        "subtitle.background_color",
        "danmaku.enabled",
        "danmaku.opacity",
        "danmaku.mpv_opacity",
        "danmaku.speed_factor",
        "danmaku.font_size",
        "danmaku.font_weight",
        "danmaku.intensity",
        "danmaku.spacing_factor",
        "danmaku.outline_size",
        "danmaku.shadow_offset",
        "network.proxy",
        "network.threads",
        "network.preferred_server",
        "network.auto_select_server",
    ];

    /// The keys deliberately left uneditable, with the reason in the module docs.
    ///
    /// Each one is either written by code that observes the real world (the window
    /// manager), read by nothing in the new tree, or owned by another screen. A
    /// control for any of them would look like it works and would not.
    const NOT_EDITABLE: [&str; 12] = [
        "window.width",
        "window.height",
        "window.is_maximized",
        "window.is_fullscreen",
        "window.is_force_window",
        "video.use_external_config",
        "video.config_path",
        "playback.use_mpv",
        "network.ytdl",
        "danmaku.cache_map",
        "account.device_uuid",
        "account.accounts",
    ];

    #[test]
    fn the_two_lists_cover_the_schema_exactly_and_do_not_overlap() {
        let mut all: Vec<&str> = EDITABLE.into_iter().chain(NOT_EDITABLE).collect();
        let declared = all.len();
        all.sort_unstable();
        all.dedup();
        assert_eq!(
            all.len(),
            declared,
            "a key is in both lists, or listed twice"
        );
        assert_eq!(
            declared, 77,
            "the schema has 77 keys; the inventory must account for every one"
        );
        assert_eq!(EDITABLE.len(), 65, "65 keys are editable");
        assert_eq!(NOT_EDITABLE.len(), 12, "12 keys deliberately are not");
    }

    #[test]
    fn the_inventory_matches_the_writes_the_screen_actually_makes() {
        // The source is the authority for what is editable, so the list above is
        // checked against it. Test modules are cut first: a test that writes a key
        // directly must not be able to satisfy a claim that the *screen* writes it.
        let source = include_str!("settings.rs");
        let source = source
            .split("\n#[cfg(test)]")
            .next()
            .expect("the file has a body before its tests");

        let mut written = writes_in(source);
        written.sort();
        written.dedup();

        for key in &EDITABLE {
            assert!(
                written.iter().any(|field| field == key),
                "the inventory claims {key} is editable, but nothing writes it"
            );
        }
        for field in &written {
            assert!(
                EDITABLE.iter().any(|key| key == field),
                "{field} is written but missing from the inventory"
            );
        }
    }

    /// Every `settings.<section>.<field> = ` assignment in `source`.
    ///
    /// Handles the closure shape the rows use
    /// (`settings.update(|settings| settings.x.y = value)`) by scanning for each
    /// occurrence rather than only the start of the line, and requires a bare
    /// `=` so a comparison is not mistaken for a write.
    fn writes_in(source: &str) -> Vec<String> {
        let mut found = Vec::new();
        for line in source.lines() {
            let mut offset = 0;
            while let Some(index) = line[offset..].find("settings.") {
                let start = offset + index + "settings.".len();
                let rest = &line[start..];
                if let Some(field) = assignment_target(rest) {
                    found.push(field);
                }
                offset = start.max(offset + 1);
            }
        }
        found
    }

    /// `section.field = ` at the start of `rest`, or `None`.
    ///
    /// Deliberately narrow: the path must be two lowercase identifiers and must be
    /// followed by a bare `=`. A method call (`settings.update(`), a field read
    /// (`settings.x.y;`), and a comparison (`settings.x.y ==`) all return `None`.
    fn assignment_target(rest: &str) -> Option<String> {
        let (path, tail) = rest.split_once('=')?;
        // A bare assignment, not `==`.
        if tail.starts_with('=') {
            return None;
        }
        let path = path.trim_end();
        if path.is_empty() {
            return None;
        }
        let (section, field) = path.split_once('.')?;
        let is_ident = |text: &str| {
            !text.is_empty()
                && text.starts_with(|c: char| c.is_ascii_lowercase())
                && text
                    .chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
        };
        if !is_ident(section) || !is_ident(field) {
            return None;
        }
        Some(format!("{section}.{field}"))
    }
}
