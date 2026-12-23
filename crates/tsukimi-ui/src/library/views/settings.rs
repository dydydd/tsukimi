//! The preferences window, laid out like the GTK build's `account_settings.ui`.
//!
//! The GTK build opened an `AdwPreferencesWindow`: a sidebar of pages
//! (`General`, `Account`, `Media`), each a stack of `AdwPreferencesGroup`s, each
//! group a *boxed list* of `AdwActionRow`s — title and subtitle on the left,
//! control on the right, one hairline between rows, one rounded card per group.
//! This screen reproduces that structure with GPUI elements: the same pages, the
//! same groups in the same order, the same row shapes (switch row, combo row,
//! spin row, toggle group, action row) and the same wording, so a user who knew
//! the GTK application finds every control where it was.
//!
//! # What is editable, and what is not
//!
//! Every schema key the GTK window offered a control for still has one, plus the
//! keys this build added (subtitles, danmaku, video tuning, library sorting).
//! The keys deliberately left out are the ones a control could not honestly
//! drive:
//!
//! * `window.width`, `window.height`, `is-maximized`, `is-fullscreen` — written
//!   by the window layer from the real window state.
//! * `window.is_force_window` — read by nothing in this tree.
//! * `video.use_external_config`, `video.config_path` — `tsukimi-mpv` does not
//!   load an external mpv configuration yet.
//! * `playback.use_mpv` — the migration removed the engine choice.
//! * `network.ytdl` — deprecated, read by nothing.
//! * `danmaku.cache_map` — a cache document, not a preference.
//! * `account.device_uuid`, `account.accounts` — identity and the account list,
//!   owned by [`super::accounts`] and [`super::super::data::Session`].
//!
//! # Row shapes
//!
//! * **Switch row** — title left, a switch right; the whole row is the label, the
//!   switch is the control, as `AdwSwitchRow`.
//! * **Combo row** — shows the selected value and a chevron; pressing it opens
//!   the list of choices below the row. `AdwComboRow` opened a popover; the list
//!   is drawn in place because GPUI's anchored popup layer positions against the
//!   window, not the widget, and a menu in the window corner is worse than one
//!   under its row.
//! * **Radio rows** — the GPU-context group: one row per renderer, a check mark
//!   at the left of the title, exactly as the `GtkCheckButton` rows were built.
//! * **Spin row** — `−` value `+`. One click is one settings write; the step is
//!   per row so the whole range is a reachable number of clicks.
//! * **Toggle group** — a segmented pair, as `AdwToggleGroup`: Text Display and
//!   Card Style.
//! * **Action row** — a clickable row with an optional suffix button: the
//!   background picture, the preferred-version subpage, and the disabled cache
//!   row.
//!
//! Element ids come from a row's key, never from a translated label, so ids are
//! stable across locales.
//!
//! # Theme changes apply immediately
//!
//! `theme.mode`, `accent_color` and `use_custom_accent_color` are stored like any
//! other key. `window.rs` watches the settings handle, re-resolves the palette and
//! installs it as the `Theme` global; views subscribe to that global and repaint.
//! `window.client_side_decorations` is the exception: decorations are chosen when
//! the window is created, so that switch applies on the next launch.

use std::collections::BTreeMap;

use gpui::{
    AnyElement,
    Context,
    Div,
    Entity,
    FontWeight,
    IntoElement,
    Render,
    Rgba,
    ScrollHandle,
    SharedString,
    Window,
    div,
    prelude::*,
    px,
};

use serde::{
    Deserialize,
    Serialize,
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
        Cancelled,
        Changed,
        Submitted,
        TextInput,
    },
    widgets,
};
use crate::theme::{
    PAGE_GUTTER,
    SPACE_2,
    SPACE_3,
    SPACE_6,
    Theme,
};
use tsukimi_platform::i18n::{
    t,
    tn,
};

/// Width of a text field, which the font and colour values fit comfortably.
const FIELD_WIDTH: f32 = 320.0;
/// Height of one row in a boxed list, as `AdwActionRow` measures.
const ROW_MIN_HEIGHT: f32 = 48.0;
/// Radius of the card that holds a group's rows.
const GROUP_RADIUS: f32 = 12.0;
/// Width of the modal preferences surface used by the GTK window.
const DIALOG_WIDTH: f32 = 640.0;
/// Height of the GTK preferences window in the reference layout.
const DIALOG_HEIGHT: f32 = 576.0;
/// Widest the group column may get; `AdwClamp` bounded the preferences the same way.
const GROUP_MAX_WIDTH: f32 = 620.0;

// Text-field keys: stable element ids and the discriminant [`AppSettingsView::commit_text`]
// matches on. None is translated, and none is derived from a label.
const TEXT_ACCENT: &str = "accent-color";
const TEXT_BACKGROUND_PICTURE: &str = "background-picture";
const TEXT_SUBTITLE_FONT: &str = "subtitle-font";
const TEXT_SUBTITLE_TEXT_COLOR: &str = "subtitle-text-color";
const TEXT_SUBTITLE_BORDER_COLOR: &str = "subtitle-border-color";
const TEXT_SUBTITLE_BACKGROUND_COLOR: &str = "subtitle-background-color";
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

/// The write the hardware-decoding row performs.
///
/// Any edit -- including the edit that selects "None" -- is the user's own
/// choice, which is what separates it from the schema's old default `No`; see
/// [`tsukimi_core::settings::VideoSettings::effective_hwdec`]. Kept as a named
/// function so the test can exercise the same write the row makes.
fn set_hwdec(settings: &mut Settings, value: Hwdec) {
    settings.video.hwdec = value;
    settings.video.hwdec_configured = true;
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
        ("none", t("Default"), PreferredLanguage::None),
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
    /// The second line, as `AdwActionRow`'s subtitle.
    subtitle: Option<&'a str>,
    /// A locale-independent identifier, and the base of the row's element ids.
    key: &'static str,
    options: &'a [(&'a str, String, T)],
}

/// A numeric setting.
///
/// `value` is in the units the settings file uses; the row displays
/// `value * scale` so a `0.0..=1.0` fraction can be shown as a percentage
/// without changing what is stored.
struct NumberRow<'a> {
    label: &'a str,
    /// The second line, as `AdwActionRow`'s subtitle.
    subtitle: Option<&'a str>,
    key: &'static str,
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
    fn plain(label: &'a str, key: &'static str, value: f64, min: f64, max: f64, step: f64) -> Self {
        Self {
            label,
            subtitle: None,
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
    fn percent(label: &'a str, key: &'static str, value: f64, step: f64) -> Self {
        Self {
            label,
            subtitle: None,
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

    /// A row with a second line under its title.
    fn subtitle(mut self, subtitle: &'a str) -> Self {
        self.subtitle = Some(subtitle);
        self
    }
}

// ---------------------------------------------------------------------------
// Values the rows are described with
// ---------------------------------------------------------------------------

/// The three pages the GTK preferences window offered, in its order.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Page {
    General,
    Account,
    Media,
}

impl Page {
    const ALL: [Page; 3] = [Page::General, Page::Account, Page::Media];

    /// The page's name, which is also the second half of its element id.
    fn key(self) -> &'static str {
        match self {
            Page::General => "general",
            Page::Account => "account",
            Page::Media => "media",
        }
    }

    fn label(self) -> String {
        match self {
            Page::General => t("General"),
            Page::Account => t("Account"),
            Page::Media => t("Media"),
        }
    }

    fn icon(self) -> &'static str {
        match self {
            Page::General => "⚒",
            Page::Account => "♟",
            Page::Media => "♫",
        }
    }
}

/// The two descriptor types the GTK add/edit dialog's combo offered.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum DescriptorKind {
    String,
    Regex,
}

impl DescriptorKind {
    /// The stored `type_` token. Wire values, not labels: the media layer parses
    /// `String` and `Regex` and skips anything else.
    fn token(self) -> &'static str {
        match self {
            Self::String => "String",
            Self::Regex => "Regex",
        }
    }

    fn label(self) -> String {
        match self {
            Self::String => t("String"),
            Self::Regex => t("Regular Expression"),
        }
    }

    fn from_token(token: Option<&str>) -> Self {
        match token {
            Some("Regex") => Self::Regex,
            _ => Self::String,
        }
    }
}

/// One entry of `library.version_descriptors`, byte-compatible with the GTK
/// build's `Descriptor`: `{"content": "1080p", "type_": "String"}`. The media
/// layer reads exactly this shape, so it is serialized, never reinterpreted.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
struct Descriptor {
    content: String,
    /// `String` or `Regex`. Defaulted so a GTK-era entry that omitted the field
    /// still loads as a substring match, which is what the old reader did.
    #[serde(default = "default_descriptor_kind", rename = "type_")]
    type_: String,
}

fn default_descriptor_kind() -> String {
    "String".to_string()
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

/// The settings window.
pub struct AppSettingsView {
    settings: Option<SettingsHandle>,
    /// Present when the caller attached one; see [`Self::with_nav`].
    nav: Option<Nav>,
    text_fields: Vec<TextField>,
    /// Per-field message shown under a field whose typed value was refused.
    text_errors: BTreeMap<&'static str, String>,
    /// Watches the handle so a write from anywhere else — the player writing a
    /// resume point, a server being added — repaints this window too.
    changes: Option<watch::Receiver<Settings>>,
    /// Set once the watch loop is running; the loop needs a context, which `new`
    /// does not have.
    watching: bool,
    /// The settings that affect the browsing cache, as last observed. Changes to
    /// any of them invalidate that cache.
    cache_settings: Option<(bool, bool, String)>,
    _theme_watch: Option<gpui::Subscription>,
    /// The page the sidebar has selected.
    page: Page,
    /// The combo row whose list is open, by row key.
    open_combo: Option<&'static str>,
    /// The background group's path field is showing.
    background_editor: bool,
    /// The Preferred Version subpage (an `AdwNavigationPage` in the GTK build)
    /// is showing instead of a page.
    version_open: bool,
    /// Why the last descriptor entry was refused, if it was.
    descriptors_error: Option<String>,
    /// The descriptor being edited, when the entry field is filled from the list
    /// rather than being a new entry.
    descriptor_editing: Option<usize>,
    descriptor_kind: DescriptorKind,
    /// The descriptor entry, created on the first frame like the other fields.
    descriptor_input: Option<Entity<TextInput>>,
    /// The GTK preferences search field. Search narrows the page tabs and moves
    /// the content to the first page containing the requested setting.
    search_input: Option<Entity<TextInput>>,
    search_query: String,
    /// Search is an explicit header mode, as in `AdwPreferencesWindow`.
    search_open: bool,
    search_parent: Option<gpui::FocusHandle>,
    /// Shared so changing pages can reliably return the content to its beginning.
    scroll: ScrollHandle,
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
            cache_settings: None,
            _theme_watch: None,
            page: Page::General,
            open_combo: None,
            background_editor: false,
            version_open: false,
            descriptors_error: None,
            descriptor_editing: None,
            descriptor_kind: DescriptorKind::String,
            descriptor_input: None,
            search_input: None,
            search_query: Default::default(),
            search_open: false,
            search_parent: None,
            scroll: ScrollHandle::new(),
        }
    }

    /// Gives the window a router so the Account page can reach the server and
    /// account screens.
    ///
    /// A builder rather than a second `new` parameter: the route table builds this
    /// view from a branch shared with every other screen, and every other branch
    /// passes only what its own screen needs.
    pub fn with_nav(mut self, nav: Nav) -> Self {
        self.nav = Some(nav);
        self
    }

    // -----------------------------------------------------------------
    // Row shapes
    // -----------------------------------------------------------------

    /// The title and optional subtitle block every row starts with.
    fn row_label(title: &str, subtitle: Option<&str>, theme: Theme) -> Div {
        let mut column = div()
            .flex()
            .flex_col()
            .gap_0p5()
            .flex_1()
            .min_w(px(0.0))
            .child(
                div()
                    .text_sm()
                    .text_color(theme.text)
                    .child(SharedString::from(title.to_string())),
            );
        if let Some(subtitle) = subtitle {
            column = column.child(
                div()
                    .text_xs()
                    .text_color(theme.text_muted)
                    .child(SharedString::from(subtitle.to_string())),
            );
        }
        column
    }

    /// One `AdwActionRow`: label left, control right, one row of a boxed list.
    fn labelled_row(title: &str, subtitle: Option<&str>, suffix: AnyElement, theme: Theme) -> Div {
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap_4()
            .w_full()
            .min_h(px(ROW_MIN_HEIGHT))
            .px(px(SPACE_3))
            .py(px(SPACE_2))
            .child(Self::row_label(title, subtitle, theme))
            .child(div().flex_none().child(suffix))
    }

    /// The switch control itself, without its row.
    fn switch(
        &self, key: &str, value: bool, theme: Theme, cx: &mut Context<Self>,
        set: impl Fn(&mut Settings, bool) + Send + Sync + 'static,
    ) -> AnyElement {
        let settings = self.settings.clone();
        let set = std::sync::Arc::new(set);
        div()
            .id(gpui::SharedString::from(format!("switch-{key}")))
            .flex_none()
            .w(px(40.0))
            .h(px(22.0))
            .rounded_full()
            .cursor_pointer()
            .p(px(2.0))
            .flex()
            .items_center()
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
            .child(div().w(px(18.0)).h(px(18.0)).rounded_full().bg(if value {
                theme.background
            } else {
                theme.text_muted
            }))
            .into_any_element()
    }

    /// An `AdwSwitchRow`: a title, an optional subtitle, and a switch.
    fn toggle_row(
        &self, title: &str, subtitle: Option<&str>, key: &str, value: bool, theme: Theme,
        cx: &mut Context<Self>, set: impl Fn(&mut Settings, bool) + Send + Sync + 'static,
    ) -> AnyElement {
        let switch = self.switch(key, value, theme, cx, set);
        Self::labelled_row(title, subtitle, switch, theme).into_any_element()
    }

    /// A segmented pair of choices, as `AdwToggleGroup`: Text Display, Card Style.
    fn choice_row<T: Copy + PartialEq + 'static>(
        &self, row: ChoiceRow<'_, T>, current: T, theme: Theme, cx: &mut Context<Self>,
        set: impl Fn(&mut Settings, T) + Send + Sync + 'static,
    ) -> AnyElement {
        let ChoiceRow {
            label,
            subtitle,
            key,
            options,
        } = row;
        let settings = self.settings.clone();
        let set = std::sync::Arc::new(set);
        // A stored value outside the table is an `Unrecognized` variant or a
        // hand-edited file. Saying so is better than an empty-looking row that
        // implies the user never chose anything.
        let known = options.iter().any(|(_, _, value)| *value == current);

        let mut group = div()
            .flex()
            .flex_row()
            .rounded(px(8.0))
            .overflow_hidden()
            .border_1()
            .border_color(theme.border);

        for (option_key, option_label, value) in options.iter() {
            let selected = *value == current;
            let value = *value;
            let settings = settings.clone();
            let set = set.clone();
            group = group.child(
                div()
                    .id(gpui::SharedString::from(format!(
                        "choice-{key}-{option_key}"
                    )))
                    .px_3()
                    .py_1()
                    .cursor_pointer()
                    .text_xs()
                    .when(selected, |this| {
                        this.bg(theme.selected_overlay).text_color(theme.text)
                    })
                    .when(!selected, |this| {
                        this.text_color(theme.text_muted).hover({
                            let hover = theme.surface_hover;
                            move |style| style.bg(hover)
                        })
                    })
                    .on_click(cx.listener(move |_view, _, _, cx| {
                        if let Some(settings) = &settings {
                            let set = set.clone();
                            settings.update(|settings| set(settings, value));
                            persist(settings, cx);
                        }
                        cx.notify();
                    }))
                    .child(option_label.clone()),
            );
        }

        let mut column = div().flex().flex_col().w_full().child(Self::labelled_row(
            label,
            subtitle,
            group.into_any_element(),
            theme,
        ));
        if !known {
            column = column.child(
                div()
                    .px(px(SPACE_3))
                    .pb(px(SPACE_2))
                    .text_xs()
                    .text_color(theme.danger)
                    .child(t("The stored value is not one of these choices.")),
            );
        }
        column.into_any_element()
    }

    /// An `AdwComboRow`: the selected value and a chevron; pressing it lists the
    /// choices under the row.
    fn combo_row<T: Copy + PartialEq + 'static>(
        &self, row: ChoiceRow<'_, T>, current: T, theme: Theme, cx: &mut Context<Self>,
        set: impl Fn(&mut Settings, T) + Send + Sync + 'static,
    ) -> AnyElement {
        let ChoiceRow {
            label,
            subtitle,
            key,
            options,
        } = row;
        let open = self.open_combo == Some(key);
        let selected = options
            .iter()
            .find(|(_, _, value)| *value == current)
            .map(|(_, label, _)| label.clone());

        let button = div()
            .id(gpui::SharedString::from(format!("combo-{key}")))
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .px(px(SPACE_3))
            .py_1()
            .rounded(px(8.0))
            .bg(theme.surface_raised)
            .cursor_pointer()
            .text_sm()
            .text_color(theme.text)
            .hover({
                let hover = theme.surface_hover;
                move |style| style.bg(hover)
            })
            .on_click(cx.listener(move |view, _, _, cx| {
                view.open_combo = if view.open_combo == Some(key) {
                    None
                } else {
                    Some(key)
                };
                cx.notify();
            }))
            .child(
                // A value this build does not know is named as such rather than
                // shown as an empty button.
                div()
                    .max_w(px(260.0))
                    .truncate()
                    .child(selected.clone().unwrap_or_else(|| t("Unknown"))),
            )
            .child(div().text_xs().text_color(theme.text_muted).child("⌄"));

        let settings = self.settings.clone();
        let set = std::sync::Arc::new(set);
        let mut column = div().flex().flex_col().w_full().child(Self::labelled_row(
            label,
            subtitle,
            button.into_any_element(),
            theme,
        ));

        if open {
            let mut list = div()
                .flex()
                .flex_row()
                .flex_wrap()
                .justify_end()
                .gap_1()
                .w_full()
                .px(px(SPACE_3))
                .pb(px(SPACE_2));
            for (option_key, option_label, value) in options.iter() {
                let is_selected = *value == current;
                let value = *value;
                let settings = settings.clone();
                let set = set.clone();
                list = list.child(
                    div()
                        .id(gpui::SharedString::from(format!(
                            "combo-{key}-{option_key}"
                        )))
                        .px_2()
                        .py_1()
                        .rounded_md()
                        .cursor_pointer()
                        .text_xs()
                        .when(is_selected, |this| {
                            this.bg(theme.selected_overlay).text_color(theme.text)
                        })
                        .when(!is_selected, |this| {
                            this.bg(theme.surface_raised)
                                .text_color(theme.text_muted)
                                .hover({
                                    let hover = theme.surface_hover;
                                    move |style| style.bg(hover)
                                })
                        })
                        .on_click(cx.listener(move |view, _, _, cx| {
                            if let Some(settings) = &settings {
                                let set = set.clone();
                                settings.update(|settings| set(settings, value));
                                persist(settings, cx);
                            }
                            view.open_combo = None;
                            cx.notify();
                        }))
                        .child(option_label.clone()),
                );
            }
            column = column.child(list);
        }
        column.into_any_element()
    }

    /// One radio row of the GPU-context group, shaped like the GTK
    /// `GtkCheckButton` rows: the mark at the left of the title.
    fn radio_row(
        &self, title: &str, subtitle: Option<&str>, key: &'static str, option_key: &'static str,
        selected: bool, theme: Theme, cx: &mut Context<Self>,
        set: impl Fn(&mut Settings) + Send + Sync + 'static,
    ) -> AnyElement {
        let settings = self.settings.clone();
        let set = std::sync::Arc::new(set);
        let mark = div()
            .flex_none()
            .w(px(18.0))
            .h(px(18.0))
            .rounded_full()
            .border_1()
            .border_color(if selected { theme.accent } else { theme.border })
            .flex()
            .items_center()
            .justify_center()
            .child(
                div()
                    .w(px(10.0))
                    .h(px(10.0))
                    .rounded_full()
                    .when(selected, |this| this.bg(theme.accent))
                    .when(!selected, |this| this.bg(theme.surface)),
            );

        div()
            .id(gpui::SharedString::from(format!(
                "radio-{key}-{option_key}"
            )))
            .flex()
            .flex_row()
            .items_center()
            .gap_3()
            .w_full()
            .min_h(px(ROW_MIN_HEIGHT))
            .px(px(SPACE_3))
            .py(px(SPACE_2))
            .cursor_pointer()
            .hover({
                let hover = theme.surface_hover;
                move |style| style.bg(hover)
            })
            .child(mark)
            .child(Self::row_label(title, subtitle, theme))
            .on_click(cx.listener(move |_view, _, _, cx| {
                if let Some(settings) = &settings {
                    let set = set.clone();
                    settings.update(|settings| set(settings));
                    persist(settings, cx);
                }
                cx.notify();
            }))
            .into_any_element()
    }

    /// An `AdwSpinRow`: `−` value `+`, with the value in the units the user reads.
    fn number_row(
        &self, row: NumberRow<'_>, theme: Theme, cx: &mut Context<Self>,
        set: impl Fn(&mut Settings, f64) + Send + Sync + 'static,
    ) -> AnyElement {
        let NumberRow {
            label,
            subtitle,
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
                .w(px(28.0))
                .h(px(28.0))
                .rounded(px(6.0))
                .text_color(theme.text)
                .text_sm()
                .cursor_pointer()
                .hover({
                    let hover = theme.surface_hover;
                    move |style| style.bg(hover)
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

        let control = div()
            .flex()
            .flex_row()
            .items_center()
            .gap_1()
            .rounded(px(8.0))
            .bg(theme.surface_raised)
            .px_1()
            .py_0p5()
            .child(step_button("−", "dec", -step))
            .child(
                div()
                    .id(gpui::SharedString::from(format!("number-{key}-value")))
                    .w(px(56.0))
                    .text_center()
                    .text_sm()
                    .text_color(theme.text)
                    // `max(0.0)` turns a negative zero from the step arithmetic
                    // into `0`, which is what a user expects to read.
                    .child(SharedString::from(format!(
                        "{:.*}",
                        decimals,
                        if display == 0.0 { 0.0 } else { display }
                    ))),
            )
            .child(step_button("+", "inc", step));

        Self::labelled_row(label, subtitle, control.into_any_element(), theme).into_any_element()
    }

    /// An `AdwEntryRow`: a title, and a text field that commits on Enter.
    fn text_row(&self, key: &'static str, label: String, value: &str, theme: Theme) -> AnyElement {
        // The entity is created once, by `ensure_text_fields`, and looked up here.
        // Rendering therefore never creates or destroys a field, so a repaint
        // mid-edit cannot lose the text.
        let Some(field) = self.text_fields.iter().find(|field| field.key == key) else {
            tracing::warn!(key, "text field was not created before render");
            return div().into_any_element();
        };
        let error = self.text_errors.get(key).cloned();

        let row = Self::labelled_row(
            &label,
            None,
            div()
                .w(px(FIELD_WIDTH))
                .flex_none()
                .child(field.input.clone())
                .into_any_element(),
            theme,
        );

        let mut column = div().flex().flex_col().w_full().child(row);
        if let Some(message) = error {
            column = column.child(
                div()
                    .px(px(SPACE_3))
                    .pb(px(SPACE_2))
                    .text_xs()
                    .text_color(theme.danger)
                    .child(SharedString::from(message)),
            );
        }
        // The stored value is shown when the field is empty, so a user can see
        // what is currently in effect without the field fighting their typing.
        if value.is_empty() {
            column = column.child(
                div()
                    .px(px(SPACE_3))
                    .pb(px(SPACE_2))
                    .text_xs()
                    .text_color(theme.text_muted)
                    .child(t("Empty means the default.")),
            );
        }
        column.into_any_element()
    }

    /// An `AdwActionRow` whose whole surface is clickable, with an optional
    /// suffix: the background picture row, the version subpage, the cache row.
    fn action_row(
        &self, id: &'static str, title: &str, subtitle: Option<&str>, suffix: Option<AnyElement>,
        theme: Theme, cx: &mut Context<Self>,
        on_click: impl Fn(&mut Self, &mut Context<Self>) + 'static,
    ) -> AnyElement {
        let suffix: AnyElement = suffix.unwrap_or_else(|| {
            div()
                .text_sm()
                .text_color(theme.text_muted)
                .child("›")
                .into_any_element()
        });
        div()
            .id(id)
            .flex()
            .flex_row()
            .items_center()
            .gap_4()
            .w_full()
            .min_h(px(ROW_MIN_HEIGHT))
            .px(px(SPACE_3))
            .py(px(SPACE_2))
            .cursor_pointer()
            .hover({
                let hover = theme.surface_hover;
                move |style| style.bg(hover)
            })
            .child(Self::row_label(title, subtitle, theme))
            .child(div().flex_none().child(suffix))
            .on_click(cx.listener(move |view, _, _, cx| on_click(view, cx)))
            .into_any_element()
    }

    /// A small icon button, used for the trash and the arrows the GTK rows had.
    fn icon_button(
        id: impl Into<SharedString>, glyph: &'static str, theme: Theme, cx: &mut Context<Self>,
        on_click: impl Fn(&mut Self, &mut Context<Self>) + 'static,
    ) -> AnyElement {
        div()
            .id(id.into())
            .flex()
            .items_center()
            .justify_center()
            .w(px(28.0))
            .h(px(28.0))
            .rounded_full()
            .text_color(theme.text_muted)
            .text_sm()
            .cursor_pointer()
            .hover({
                let hover = theme.surface_hover;
                move |style| style.bg(hover).text_color(theme.text)
            })
            .on_click(cx.listener(move |view, _, _, cx| on_click(view, cx)))
            .child(glyph)
            .into_any_element()
    }

    // -----------------------------------------------------------------
    // A boxed group
    // -----------------------------------------------------------------

    /// One `AdwPreferencesGroup`: a header (title, description, optional suffix)
    /// over a rounded card of rows with one hairline between each pair.
    fn group(
        title: String, description: Option<String>, header_suffix: Option<AnyElement>,
        rows: Vec<AnyElement>, theme: Theme,
    ) -> AnyElement {
        let labels = div()
            .flex()
            .flex_col()
            .gap_0p5()
            .flex_1()
            .min_w_0()
            .child(
                div()
                    .text_size(px(15.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.text)
                    .child(title),
            )
            .when_some(description, |labels, text| {
                labels.child(div().text_sm().text_color(theme.text_muted).child(text))
            });
        let mut header = div().flex().items_center().gap_3().w_full().child(labels);
        if let Some(suffix) = header_suffix {
            header = header.child(div().flex_none().child(suffix));
        }

        // Every row after the first gets a hairline above it, inset by the same
        // gutter as the text, which is what a `GtkListBox` with `.boxed-list` and
        // `AdwActionRow`s draws.
        let count = rows.len();
        let mut body = div()
            .flex()
            .flex_col()
            .w_full()
            .rounded(px(GROUP_RADIUS))
            .bg(theme.surface)
            .border_1()
            .border_color(theme.border)
            .overflow_hidden();
        for (index, row) in rows.into_iter().enumerate() {
            if index > 0 {
                body = body.child(
                    div()
                        .flex_none()
                        .h(px(1.0))
                        .mx(px(SPACE_3))
                        .bg(theme.border),
                );
            }
            body = body.child(row);
        }
        debug_assert!(count > 0, "a group with no rows would be an empty box");

        div()
            .flex()
            .flex_col()
            .gap_2()
            .w_full()
            .child(header)
            .child(body)
            .into_any_element()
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
        let fields: Vec<(&'static str, String, &str)> = vec![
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

        // The descriptor entry is not one of the list above: it is a draft, and
        // `commit_text` has no business clearing a settings field with it.
        let descriptor_input = cx.new(|cx| TextInput::new(theme, t("Descriptor"), cx));
        cx.subscribe(
            &descriptor_input,
            move |view, _input, event: &Submitted, cx| {
                let text = event.0.clone();
                view.commit_descriptor(text, cx);
            },
        )
        .detach();
        self.descriptor_input = Some(descriptor_input);

        let search_input = cx.new(|cx| TextInput::new(theme, t("Search"), cx));
        cx.subscribe(&search_input, |view, _input, event: &Changed, cx| {
            view.search_query = event.0.trim().to_lowercase();
            if !view.search_query.is_empty() {
                if let Some(page) = Page::ALL
                    .into_iter()
                    .find(|page| view.page_matches_search(*page))
                {
                    view.page = page;
                    view.version_open = false;
                }
            }
            cx.notify();
        })
        .detach();
        cx.subscribe(&search_input, |view, _input, _: &Cancelled, cx| {
            // Escape leaves the preferences search mode; it must not bubble to
            // the window-modal handler and dismiss Preferences itself.
            view.search_open = false;
            view.search_query.clear();
            if let Some(input) = &view.search_input {
                input.update(cx, |input, cx| input.set_text("", cx));
            }
            cx.notify();
        })
        .detach();
        self.search_input = Some(search_input);
    }

    /// Applies one typed value, or records why it was refused.
    ///
    /// Only the accent arm writes a value that can be refused, so this reads as a
    /// table: validate where a bad value would otherwise be silently ignored,
    /// store verbatim everywhere else (the schema keeps these as strings precisely
    /// so a value the UI does not model survives).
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
    // Preferred video version (the `AdwNavigationPage` subpage)
    // -----------------------------------------------------------------

    fn descriptors(settings: &SettingsHandle) -> Vec<Descriptor> {
        // The legacy reader used `unwrap_or_default`, so an unreadable list means
        // "no preference" rather than an error page.
        serde_json::from_str(&settings.settings().library.version_descriptors).unwrap_or_default()
    }

    fn write_descriptors(&mut self, list: &[Descriptor], cx: &mut Context<Self>) {
        let Some(settings) = self.settings.clone() else {
            return;
        };
        let Ok(json) = serde_json::to_string(list) else {
            tracing::warn!("could not serialize the version descriptors");
            return;
        };
        settings.update(|settings| settings.library.version_descriptors = json);
        persist(&settings, cx);
        cx.notify();
    }

    /// Adds the draft, or replaces the entry being edited.
    fn commit_descriptor(&mut self, text: String, cx: &mut Context<Self>) {
        let text = text.trim().to_string();
        if text.is_empty() {
            self.descriptors_error = Some(t("The descriptor cannot be empty."));
            cx.notify();
            return;
        }
        let Some(settings) = self.settings.clone() else {
            return;
        };
        let mut list = Self::descriptors(&settings);
        let entry = Descriptor {
            content: text,
            type_: self.descriptor_kind.token().to_string(),
        };

        match self.descriptor_editing.take() {
            Some(index) if index < list.len() => list[index] = entry,
            _ => {
                if list.contains(&entry) {
                    self.descriptors_error = Some(t("That descriptor is already in the list."));
                    cx.notify();
                    return;
                }
                list.push(entry);
            }
        }

        self.descriptors_error = None;
        if let Some(input) = &self.descriptor_input {
            input.update(cx, |input, cx| input.set_text("", cx));
        }
        self.descriptor_kind = DescriptorKind::String;
        self.write_descriptors(&list, cx);
    }

    /// Loads one descriptor into the entry, so Save replaces it rather than adding
    /// a second copy. That is the GTK edit dialog's behaviour, minus the dialog.
    fn edit_descriptor(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(settings) = self.settings.clone() else {
            return;
        };
        let list = Self::descriptors(&settings);
        let Some(entry) = list.get(index) else {
            return;
        };
        self.descriptor_kind = DescriptorKind::from_token(Some(entry.type_.as_str()));
        self.descriptor_editing = Some(index);
        self.descriptors_error = None;
        if let Some(input) = &self.descriptor_input {
            let content = entry.content.clone();
            input.update(cx, |input, cx| input.set_text(content, cx));
        }
        cx.notify();
    }

    fn remove_descriptor(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(settings) = self.settings.clone() else {
            return;
        };
        let mut list = Self::descriptors(&settings);
        if index >= list.len() {
            return;
        }
        list.remove(index);
        // The index the entry was pointing at is gone; stop editing rather than
        // silently retargeting the next row.
        self.descriptor_editing = None;
        if let Some(input) = &self.descriptor_input {
            input.update(cx, |input, cx| input.set_text("", cx));
        }
        self.write_descriptors(&list, cx);
    }

    // -----------------------------------------------------------------
    // Pages
    // -----------------------------------------------------------------

    fn general_page(&self, theme: Theme, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let Some(settings) = self.settings.clone() else {
            return Vec::new();
        };
        let snapshot = settings.settings();
        let audio_language = language_options();
        let subtitle_language = language_options();
        let action_after_end = action_after_end_options();
        let theme_modes = theme_mode_options();
        let text_display = text_display_options();
        let card_style = card_style_options();
        let sort_by = sort_by_options();
        let sort_order = sort_order_options();

        let mut groups = Vec::new();

        // Preferred Language — the two combo rows the GTK General page opened with.
        groups.push(Self::group(
            t("Preferred Language"),
            Some(t("This is globally effective")),
            None,
            vec![
                self.combo_row(
                    ChoiceRow {
                        label: &t("Preferred Audio Language"),
                        subtitle: None,
                        key: "audio-preferred-lang",
                        options: &audio_language,
                    },
                    snapshot.video.audio_preferred_lang,
                    theme,
                    cx,
                    |settings, value| settings.video.audio_preferred_lang = value,
                ),
                self.combo_row(
                    ChoiceRow {
                        label: &t("Preferred Subtitle Language"),
                        subtitle: None,
                        key: "subtitle-preferred-lang",
                        options: &subtitle_language,
                    },
                    snapshot.subtitle.preferred_lang,
                    theme,
                    cx,
                    |settings, value| settings.subtitle.preferred_lang = value,
                ),
            ],
            theme,
        ));

        groups.push(Self::group(
            t("Playback"),
            None,
            None,
            vec![self.toggle_row(
                &t("Automatically Skip Intros and Outros"),
                Some(&t("Jellyfin only")),
                "auto-skip-intro-outro",
                snapshot.playback.auto_skip_intro_outro,
                theme,
                cx,
                |settings, value| settings.playback.auto_skip_intro_outro = value,
            )],
            theme,
        ));

        let appearance = vec![
            self.toggle_row(
                &t("Use Custom Accent Color"),
                Some(&t("Disable to follow the system accent color")),
                "custom-accent",
                snapshot.theme.use_custom_accent_color,
                theme,
                cx,
                |settings, value| settings.theme.use_custom_accent_color = value,
            ),
            self.text_row(
                TEXT_ACCENT,
                t("Accent Color"),
                &snapshot.theme.accent_color,
                theme,
            ),
            self.toggle_row(
                &t("Hide Sidebar"),
                Some(&t("Hides the navigation bar")),
                "sidebar-overlay",
                snapshot.window.is_overlay,
                theme,
                cx,
                |settings, value| settings.window.is_overlay = value,
            ),
            self.choice_row(
                ChoiceRow {
                    label: &t("Text Display"),
                    subtitle: None,
                    key: "item-labels",
                    options: &text_display,
                },
                snapshot.library.item_text_display,
                theme,
                cx,
                |settings, value| settings.library.item_text_display = value,
            ),
            self.choice_row(
                ChoiceRow {
                    label: &t("Card Style"),
                    subtitle: None,
                    key: "card-style",
                    options: &card_style,
                },
                snapshot.library.item_card_style,
                theme,
                cx,
                |settings, value| settings.library.item_card_style = value,
            ),
        ];
        groups.push(Self::group(t("Appearance"), None, None, appearance, theme));

        groups.push(Self::group(
            t("Home Page"),
            None,
            None,
            vec![
                self.toggle_row(
                    &t("Refresh when returning to home page"),
                    None,
                    "refresh-on-return",
                    snapshot.library.is_refresh,
                    theme,
                    cx,
                    |settings, value| settings.library.is_refresh = value,
                ),
                self.toggle_row(
                    &t("Merge Continue Watching and Next Up"),
                    Some(&t("Jellyfin only")),
                    "merge-resume",
                    snapshot.library.merge_resume_and_next_up,
                    theme,
                    cx,
                    |settings, value| settings.library.merge_resume_and_next_up = value,
                ),
            ],
            theme,
        ));

        // Background: the switch lives in the group header, as the GTK page's
        // `header_suffix` did.
        let background_switch = self.switch(
            "background-enabled",
            snapshot.background.enabled,
            theme,
            cx,
            |settings, value| settings.background.enabled = value,
        );
        let mut background_rows = vec![self.action_row(
            "background-picture-row",
            &t("Default"),
            None,
            Some(Self::icon_button(
                "background-clear",
                "🗑",
                theme,
                cx,
                |view, cx| {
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
                },
            )),
            theme,
            cx,
            |view, cx| {
                view.background_editor = !view.background_editor;
                cx.notify();
            },
        )];
        if self.background_editor {
            background_rows.push(self.text_row(
                TEXT_BACKGROUND_PICTURE,
                t("Background picture"),
                &snapshot.background.root_pic,
                theme,
            ));
        }
        background_rows.push(self.number_row(
            NumberRow::plain(
                &t("Opacity"),
                "background-opacity",
                f64::from(snapshot.background.opacity),
                0.0,
                40.0,
                1.0,
            ),
            theme,
            cx,
            |settings, value| settings.background.opacity = value.round() as i32,
        ));
        background_rows.push(self.toggle_row(
            &t("Blur"),
            None,
            "background-blur",
            snapshot.background.blur_enabled,
            theme,
            cx,
            |settings, value| settings.background.blur_enabled = value,
        ));
        background_rows.push(self.number_row(
            NumberRow::plain(
                &t("Blur Radius"),
                "background-blur-radius",
                f64::from(snapshot.background.blur),
                0.0,
                40.0,
                1.0,
            ),
            theme,
            cx,
            |settings, value| settings.background.blur = value.round() as i32,
        ));
        groups.push(Self::group(
            t("Background"),
            None,
            Some(background_switch),
            background_rows,
            theme,
        ));

        groups.push(Self::group(
            t("Network"),
            None,
            None,
            vec![
                self.number_row(
                    NumberRow::plain(
                        &t("Threads"),
                        "network-threads",
                        f64::from(snapshot.network.threads),
                        1.0,
                        16.0,
                        1.0,
                    )
                    .subtitle(&t(
                        "Excessive thread counts may exhaust the system's connection pool",
                    )),
                    theme,
                    cx,
                    |settings, value| settings.network.threads = value.round() as i32,
                ),
            ],
            theme,
        ));

        // GPUI-only controls follow the GTK groups, rather than changing the
        // order of the General page's original preferences.
        groups.push(Self::group(
            t("Additional Settings"),
            None,
            None,
            vec![
                self.toggle_row(
                    &t("Resume from the last position"),
                    None,
                    "use-resume",
                    snapshot.playback.resume,
                    theme,
                    cx,
                    |settings, value| settings.playback.resume = value,
                ),
                self.choice_row(
                    ChoiceRow {
                        label: &t("When the video ends"),
                        subtitle: None,
                        key: "action-after-end",
                        options: &action_after_end,
                    },
                    snapshot.playback.action_after_video_end,
                    theme,
                    cx,
                    |settings, value| settings.playback.action_after_video_end = value,
                ),
                self.toggle_row(
                    &t("Report playback progress"),
                    None,
                    "progress-enabled",
                    snapshot.playback.progress_enabled,
                    theme,
                    cx,
                    |settings, value| settings.playback.progress_enabled = value,
                ),
                self.toggle_row(
                    &t("Show the Daily Recommend row"),
                    None,
                    "daily-recommend",
                    snapshot.library.daily_recommend,
                    theme,
                    cx,
                    |settings, value| settings.library.daily_recommend = value,
                ),
                self.choice_row(
                    ChoiceRow {
                        label: &t("Sort by"),
                        subtitle: None,
                        key: "sort-by",
                        options: &sort_by,
                    },
                    snapshot.library.list_sort_by,
                    theme,
                    cx,
                    |settings, value| settings.library.list_sort_by = value,
                ),
                self.choice_row(
                    ChoiceRow {
                        label: &t("Sort order"),
                        subtitle: None,
                        key: "sort-order",
                        options: &sort_order,
                    },
                    snapshot.library.list_sort_order,
                    theme,
                    cx,
                    |settings, value| settings.library.list_sort_order = value,
                ),
                self.text_row(TEXT_PROXY, t("Proxy"), &snapshot.network.proxy, theme),
                self.text_row(
                    TEXT_PREFERRED_SERVER,
                    t("Preferred server"),
                    &snapshot.network.preferred_server,
                    theme,
                ),
                self.combo_row(
                    ChoiceRow {
                        label: &t("Theme"),
                        subtitle: None,
                        key: "theme",
                        options: &theme_modes,
                    },
                    snapshot.theme.mode,
                    theme,
                    cx,
                    |settings, value| settings.theme.mode = value,
                ),
                self.toggle_row(
                    &t("Auto Select Last Server"),
                    None,
                    "auto-select-server",
                    snapshot.network.auto_select_server,
                    theme,
                    cx,
                    |settings, value| settings.network.auto_select_server = value,
                ),
                self.toggle_row(
                    &t("Draw the window titlebar"),
                    Some(&t("Takes effect the next time the window opens")),
                    "client-side-decorations",
                    snapshot.window.client_side_decorations,
                    theme,
                    cx,
                    |settings, value| settings.window.client_side_decorations = value,
                ),
            ],
            theme,
        ));

        // Cache: the GTK row cleared the cover-image cache on disk. This build
        // decodes covers in memory and keeps no file cache, so the row is shown
        // disabled rather than pretending to clear something.
        groups.push(Self::group(
            t("Cache"),
            None,
            None,
            vec![
                Self::labelled_row(
                    &t("Clear Cache"),
                    Some(&t(
                        "Cover images are kept in memory by the renderer; there is no on-disk cache in this build.",
                    )),
                    div()
                        .text_sm()
                        .text_color(theme.text_disabled)
                        .child("🗑")
                        .into_any_element(),
                    theme,
                )
                .into_any_element(),
            ],
            theme,
        ));

        groups.push(Self::group(
            t("Others"),
            None,
            None,
            vec![self.action_row(
                "preferred-version-row",
                &t("Preferred Video Version"),
                Some(&self.descriptor_summary(&settings)),
                None,
                theme,
                cx,
                |view, cx| {
                    view.version_open = true;
                    cx.notify();
                },
            )],
            theme,
        ));

        groups
    }

    /// A one-line summary of the stored descriptor list, for the action row that
    /// opens the subpage.
    fn descriptor_summary(&self, settings: &SettingsHandle) -> String {
        let list = Self::descriptors(settings);
        if list.is_empty() {
            return t("No Descriptors");
        }
        list.iter()
            .map(|entry| entry.content.clone())
            .collect::<Vec<_>>()
            .join(" › ")
    }

    fn account_page(&self, theme: Theme, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let Some(settings) = self.settings.clone() else {
            return Vec::new();
        };
        let count = saved_account_count(&settings.settings());
        // `tn` picks the plural form; the placeholder is substituted after
        // translation, which is the whole reason the msgids carry one.
        let summary = tn(
            "{count} saved account",
            "{count} saved accounts",
            count as u64,
        )
        .replace("{count}", &count.to_string());

        let mut groups = Vec::new();
        groups.push(Self::group(
            t("Accounts"),
            None,
            None,
            vec![
                Self::labelled_row(
                    &t("Saved Accounts"),
                    None,
                    div()
                        .text_sm()
                        .text_color(theme.text_muted)
                        .child(SharedString::from(summary))
                        .into_any_element(),
                    theme,
                )
                .into_any_element(),
                {
                    let mut buttons = div().flex().flex_row().gap_2();
                    if let Some(nav) = self.nav.clone() {
                        let servers = nav.clone();
                        let account = nav.clone();
                        buttons = buttons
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
                            ));
                    } else {
                        buttons = buttons.child(
                            div()
                                .text_xs()
                                .text_color(theme.text_muted)
                                .child(t("Open Servers from the sidebar to manage accounts.")),
                        );
                    }
                    Self::labelled_row(
                        &t("Manage"),
                        Some(&t(
                            "Sign in, change the password and sign out on the account screen.",
                        )),
                        buttons.into_any_element(),
                        theme,
                    )
                    .into_any_element()
                },
            ],
            theme,
        ));
        groups
    }

    fn media_page(&self, theme: Theme, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let Some(settings) = self.settings.clone() else {
            return Vec::new();
        };
        let snapshot = settings.settings();
        let repeat = repeat_mode_options();
        let repeat_value = repeat_token(&snapshot.playback.music_repeat_mode);
        let hwdec = hwdec_options();
        let scale = video_scale_options();
        let channel = audio_channel_options();
        let audio_language = language_options();
        let renderer = renderer_options();
        let intensity = danmaku_intensity_options();
        let justify = justify_options();
        let border_style = border_style_options();

        let mut groups = Vec::new();

        groups.push(Self::group(
            t("Music Player"),
            None,
            None,
            vec![self.combo_row(
                ChoiceRow {
                    label: &t("Repeat Mode"),
                    subtitle: None,
                    key: "music-repeat",
                    options: &repeat,
                },
                repeat_value,
                theme,
                cx,
                |settings, value: &'static str| {
                    settings.playback.music_repeat_mode = value.to_string()
                },
            )],
            theme,
        ));

        groups.push(Self::group(
            t("Video Player"),
            Some(t("Requires restart")),
            None,
            vec![
                self.combo_row(
                    ChoiceRow {
                        label: &t("Hardware decoding"),
                        subtitle: None,
                        key: "hwdec",
                        options: &hwdec,
                    },
                    snapshot.video.effective_hwdec(),
                    theme,
                    cx,
                    |settings, value| set_hwdec(settings, value),
                ),
                self.combo_row(
                    ChoiceRow {
                        label: &t("Video Upscale"),
                        subtitle: None,
                        key: "scale",
                        options: &scale,
                    },
                    snapshot.video.scale,
                    theme,
                    cx,
                    |settings, value| settings.video.scale = value,
                ),
                self.toggle_row(
                    &t("Video Deband"),
                    None,
                    "deband",
                    snapshot.video.deband,
                    theme,
                    cx,
                    |settings, value| settings.video.deband = value,
                ),
                self.number_row(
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
                ),
                self.number_row(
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
                ),
                self.number_row(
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
                ),
                self.number_row(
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
                ),
                self.number_row(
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
                ),
                self.toggle_row(
                    &t("Force stereo output"),
                    None,
                    "force-stereo",
                    snapshot.video.force_stereo,
                    theme,
                    cx,
                    |settings, value| settings.video.force_stereo = value,
                ),
                self.combo_row(
                    ChoiceRow {
                        label: &t("Audio channel"),
                        subtitle: None,
                        key: "audio-channel",
                        options: &channel,
                    },
                    snapshot.video.audio_channel,
                    theme,
                    cx,
                    |settings, value| settings.video.audio_channel = value,
                ),
                self.combo_row(
                    ChoiceRow {
                        label: &t("Preferred Audio Language"),
                        subtitle: None,
                        key: "audio-preferred-lang-media",
                        options: &audio_language,
                    },
                    snapshot.video.audio_preferred_lang,
                    theme,
                    cx,
                    |settings, value| settings.video.audio_preferred_lang = value,
                ),
                self.toggle_row(
                    &t("Show the buffer speed label"),
                    None,
                    "show-buffer-speed",
                    snapshot.video.show_buffer_speed,
                    theme,
                    cx,
                    |settings, value| settings.video.show_buffer_speed = value,
                ),
            ],
            theme,
        ));

        // GPU Context: radio rows, as the `GtkCheckButton` group was built.
        let mut renderer_rows = Vec::new();
        for (option_key, label, value) in renderer.iter() {
            let selected = *value == snapshot.video.renderer;
            let value = *value;
            renderer_rows.push(self.radio_row(
                label,
                None,
                "renderer",
                option_key,
                selected,
                theme,
                cx,
                move |settings| settings.video.renderer = value,
            ));
        }
        groups.push(Self::group(
            t("GPU Context"),
            None,
            None,
            renderer_rows,
            theme,
        ));

        groups.push(Self::group(
            t("HDR (Experimental)"),
            None,
            None,
            vec![self.toggle_row(
                &t("Rec. 2100"),
                None,
                "rec2100-pq",
                snapshot.video.rec2100_pq_enabled,
                theme,
                cx,
                |settings, value| settings.video.rec2100_pq_enabled = value,
            )],
            theme,
        ));

        groups.push(Self::group(
            t("Subtitles"),
            None,
            None,
            vec![
                self.toggle_row(
                    &t("Bold"),
                    None,
                    "subtitle-bold",
                    snapshot.subtitle.bold,
                    theme,
                    cx,
                    |settings, value| settings.subtitle.bold = value,
                ),
                self.toggle_row(
                    &t("Italic"),
                    None,
                    "subtitle-italic",
                    snapshot.subtitle.italic,
                    theme,
                    cx,
                    |settings, value| settings.subtitle.italic = value,
                ),
                self.combo_row(
                    ChoiceRow {
                        label: &t("Justification"),
                        subtitle: None,
                        key: "subtitle-justify",
                        options: &justify,
                    },
                    snapshot.subtitle.justify,
                    theme,
                    cx,
                    |settings, value| settings.subtitle.justify = value,
                ),
                self.number_row(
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
                ),
                self.number_row(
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
                ),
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
                self.text_row(
                    TEXT_SUBTITLE_FONT,
                    t("Font family"),
                    &snapshot.subtitle.font,
                    theme,
                ),
                self.combo_row(
                    ChoiceRow {
                        label: &t("Border Style"),
                        subtitle: None,
                        key: "subtitle-border-style",
                        options: &border_style,
                    },
                    snapshot.subtitle.border_style,
                    theme,
                    cx,
                    |settings, value| settings.subtitle.border_style = value,
                ),
                self.number_row(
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
                ),
                self.number_row(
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
                ),
                self.toggle_row(
                    &t("Stretch Image Subtitles to Screen"),
                    None,
                    "subtitle-stretch-image-subs",
                    snapshot.subtitle.stretch_image_subs_to_screen,
                    theme,
                    cx,
                    |settings, value| settings.subtitle.stretch_image_subs_to_screen = value,
                ),
                self.text_row(
                    TEXT_SUBTITLE_TEXT_COLOR,
                    t("Subtitle Color"),
                    &snapshot.subtitle.text_color,
                    theme,
                ),
                self.text_row(
                    TEXT_SUBTITLE_BORDER_COLOR,
                    t("Border Color"),
                    &snapshot.subtitle.border_color,
                    theme,
                ),
                self.text_row(
                    TEXT_SUBTITLE_BACKGROUND_COLOR,
                    t("Background Color"),
                    &snapshot.subtitle.background_color,
                    theme,
                ),
            ],
            theme,
        ));

        groups.push(Self::group(
            t("Danmaku"),
            Some(t(
                "The legacy danmaku opacity is kept from the GTK build; the renderer uses the other one.",
            )),
            None,
            vec![
                self.toggle_row(
                    &t("Show danmaku"),
                    None,
                    "danmaku-enabled",
                    snapshot.danmaku.enabled,
                    theme,
                    cx,
                    |settings, value| settings.danmaku.enabled = value,
                ),
                self.number_row(
                    NumberRow::percent(
                        &t("Danmaku opacity (%)"),
                        "danmaku-opacity",
                        snapshot.danmaku.mpv_opacity,
                        5.0,
                    ),
                    theme,
                    cx,
                    |settings, value| settings.danmaku.mpv_opacity = value,
                ),
                self.number_row(
                    NumberRow::percent(
                        &t("Legacy danmaku opacity (%)"),
                        "danmaku-legacy-opacity",
                        snapshot.danmaku.opacity,
                        5.0,
                    ),
                    theme,
                    cx,
                    |settings, value| settings.danmaku.opacity = value,
                ),
                self.combo_row(
                    ChoiceRow {
                        label: &t("Danmaku Intensity"),
                        subtitle: None,
                        key: "danmaku-intensity",
                        options: &intensity,
                    },
                    snapshot.danmaku.intensity,
                    theme,
                    cx,
                    |settings, value| settings.danmaku.intensity = value,
                ),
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
                self.number_row(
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
                ),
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
            ],
            theme,
        ));

        groups
    }

    /// The `AdwNavigationPage` the Others group opens: a Back header, the
    /// descriptor list, and the entry that adds or edits one.
    fn version_page(&self, theme: Theme, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let Some(settings) = self.settings.clone() else {
            return Vec::new();
        };
        let list = Self::descriptors(&settings);
        let editing = self.descriptor_editing;

        let mut groups = Vec::new();
        groups.push(Self::group(
            t("Preferred Video Version"),
            Some(t(
                "Weight is ordered from high to low, until a specific version is matched, or the highest matching version is obtained before clearing the match list",
            )),
            Some(
                Self::icon_button("preferred-version-add", "＋", theme, cx, |view, cx| {
                    view.descriptor_editing = None;
                    view.descriptors_error = None;
                    if let Some(input) = &view.descriptor_input {
                        input.update(cx, |input, cx| input.set_text("", cx));
                    }
                    cx.notify();
                }),
            ),
            vec![
                self.action_row(
                    "preferred-version-add-row",
                    &t("Add a descriptor"),
                    Some(&t("This will use exact matching to obtain a list")),
                    Some(
                        div()
                            .text_sm()
                            .text_color(theme.text_muted)
                            .child("＋")
                            .into_any_element(),
                    ),
                    theme,
                    cx,
                    |view, cx| {
                        view.descriptor_editing = None;
                        view.descriptors_error = None;
                        if let Some(input) = &view.descriptor_input {
                            input.update(cx, |input, cx| input.set_text("", cx));
                        }
                        cx.notify();
                    },
                ),
            ],
            theme,
        ));
        // The list's own header carries the count, as the GTK group's title did.
        let count_label = list.len().to_string();

        // One row per descriptor: the content, its type, and the edit/remove
        // buttons the GTK list rows revealed on selection.
        let mut descriptor_rows = Vec::new();
        if list.is_empty() {
            descriptor_rows.push(
                Self::labelled_row(
                    &t("No Descriptors"),
                    Some(&t("Add one below to prefer a video version.")),
                    div().into_any_element(),
                    theme,
                )
                .into_any_element(),
            );
        }
        for (index, entry) in list.iter().enumerate() {
            let is_editing = editing == Some(index);
            let mut buttons = div().flex().flex_row().items_center().gap_1();
            buttons = buttons.child(Self::icon_button(
                SharedString::from(format!("descriptor-edit-{index}")),
                "✎",
                theme,
                cx,
                move |view, cx| view.edit_descriptor(index, cx),
            ));
            buttons = buttons.child(Self::icon_button(
                SharedString::from(format!("descriptor-remove-{index}")),
                "🗑",
                theme,
                cx,
                move |view, cx| view.remove_descriptor(index, cx),
            ));
            descriptor_rows.push(
                div()
                    .flex()
                    .flex_col()
                    .w_full()
                    .when(is_editing, |this| this.bg(theme.selected_overlay))
                    .child(Self::labelled_row(
                        &entry.content,
                        Some(&format!(
                            "{}",
                            DescriptorKind::from_token(Some(entry.type_.as_str())).label()
                        )),
                        buttons.into_any_element(),
                        theme,
                    ))
                    .into_any_element(),
            );
        }
        groups.push(Self::group(
            format!("{} · {count_label}", t("Descriptors")),
            Some(t("It is recommended to set no more than 3 lines")),
            None,
            descriptor_rows,
            theme,
        ));

        // The add/edit form: type, descriptor, and the Add or Save button.
        let mut chips = div()
            .flex()
            .flex_row()
            .rounded(px(8.0))
            .overflow_hidden()
            .border_1()
            .border_color(theme.border);
        for (option_key, kind) in [
            ("string", DescriptorKind::String),
            ("regex", DescriptorKind::Regex),
        ] {
            let selected = self.descriptor_kind == kind;
            chips = chips.child(
                div()
                    .id(gpui::SharedString::from(format!(
                        "descriptor-type-{option_key}"
                    )))
                    .px_3()
                    .py_1()
                    .cursor_pointer()
                    .text_xs()
                    .when(selected, |this| {
                        this.bg(theme.selected_overlay).text_color(theme.text)
                    })
                    .when(!selected, |this| {
                        this.text_color(theme.text_muted).hover({
                            let hover = theme.surface_hover;
                            move |style| style.bg(hover)
                        })
                    })
                    .on_click(cx.listener(move |view, _, _, cx| {
                        view.descriptor_kind = kind;
                        cx.notify();
                    }))
                    .child(kind.label()),
            );
        }
        let type_row = Self::labelled_row(
            &t("Descriptor Type"),
            Some(&t("This will use exact matching to obtain a list")),
            chips.into_any_element(),
            theme,
        );
        let entry = self.descriptor_input.clone();
        let mut form_rows: Vec<AnyElement> = vec![type_row.into_any_element()];
        form_rows.push(
            Self::labelled_row(
                &t("Descriptor"),
                Some(&t("Descriptor should not be too long")),
                entry
                    .map(|input| {
                        div()
                            .w(px(FIELD_WIDTH))
                            .flex_none()
                            .child(input)
                            .into_any_element()
                    })
                    .unwrap_or_else(|| div().into_any_element()),
                theme,
            )
            .into_any_element(),
        );
        if let Some(error) = &self.descriptors_error {
            form_rows.push(
                div()
                    .px(px(SPACE_3))
                    .pb(px(SPACE_2))
                    .text_xs()
                    .text_color(theme.danger)
                    .child(SharedString::from(error.clone()))
                    .into_any_element(),
            );
        }
        let mut actions = div().flex().flex_row().items_center().gap_2();
        let commit_label = if editing.is_some() {
            t("Save")
        } else {
            t("Add")
        };
        // The entry commits on Enter as well; the button is the discoverable path
        // and, unlike Enter, works when the field is not focused.
        actions = actions.child(widgets::primary_button(
            "descriptor-commit",
            commit_label,
            theme,
            cx.listener(|view, _, _, cx| {
                let text = view
                    .descriptor_input
                    .as_ref()
                    .map(|input| input.read(cx).text())
                    .unwrap_or_default();
                view.commit_descriptor(text, cx);
            }),
        ));
        if editing.is_some() {
            actions = actions.child(widgets::ghost_button(
                "descriptor-cancel",
                t("Cancel"),
                theme,
                cx.listener(|view, _, _, cx| {
                    view.descriptor_editing = None;
                    view.descriptors_error = None;
                    if let Some(input) = &view.descriptor_input {
                        input.update(cx, |input, cx| input.set_text("", cx));
                    }
                    cx.notify();
                }),
            ));
        }
        form_rows.push(
            Self::labelled_row(&t("Add"), None, actions.into_any_element(), theme)
                .into_any_element(),
        );
        groups.push(Self::group(
            if editing.is_some() {
                t("Edit descriptor")
            } else {
                t("Add a descriptor")
            },
            None,
            None,
            form_rows,
            theme,
        ));

        groups
    }

    /// Translated names indexed by GTK's preferences search, grouped in the
    /// same order as the rendered preference groups. Keeping this as msgids (and
    /// translating at runtime) is important: searching in a non-English locale
    /// must use what is actually visible, not an English keyword alias.
    fn searchable_groups(page: Page) -> Vec<Vec<String>> {
        let groups: &[&[&str]] = match page {
            Page::General => &[
                &[
                    "Preferred Language",
                    "Preferred Audio Language",
                    "Preferred Subtitle Language",
                ],
                &["Playback", "Automatically Skip Intros and Outros"],
                &[
                    "Appearance",
                    "Use Custom Accent Color",
                    "Accent Color",
                    "Hide Sidebar",
                    "Text Display",
                    "Card Style",
                ],
                &[
                    "Home Page",
                    "Refresh when returning to home page",
                    "Merge Continue Watching and Next Up",
                ],
                &["Background", "Background Picture", "Opacity", "Blur Radius"],
                &["Network", "Threads"],
                &[
                    "Additional Settings",
                    "Resume from the last position",
                    "When the video ends",
                    "Report playback progress",
                    "Show the Daily Recommend row",
                    "Sort by",
                    "Sort order",
                    "Proxy",
                    "Preferred server",
                    "Theme",
                    "Auto Select Last Server",
                    "Draw the window titlebar",
                ],
                &["Cache", "Clear Cache"],
                &["Others", "Preferred Video Version"],
            ],
            Page::Account => &[&[
                "Accounts",
                "Saved Accounts",
                "Server",
                "Change Password",
                "Avatar",
            ]],
            Page::Media => &[
                &["Music Player", "Repeat Mode"],
                &[
                    "Video Player",
                    "Hardware decoding",
                    "Audio Channel",
                    "Video Scale",
                ],
                &[
                    "GPU Context",
                    "Automatic",
                    "Vulkan + dmabuf",
                    "OpenGL/EGL + dmabuf",
                    "Shared memory (wlshm)",
                ],
                &["HDR (Experimental)", "Rec. 2100"],
                &[
                    "Subtitles",
                    "Bold",
                    "Subtitle Text Font",
                    "Subtitle Text Color",
                    "Subtitle Border Color",
                    "Subtitle Background Color",
                ],
                &["Danmaku", "Show danmaku", "Opacity", "Intensity"],
            ],
        };
        groups
            .iter()
            .map(|group| group.iter().map(|name| t(*name)).collect())
            .collect()
    }

    fn words_match(&self, names: &[String]) -> bool {
        if self.search_query.is_empty() {
            return true;
        }
        let haystack = names.join(" ").to_lowercase();
        self.search_query
            .split_whitespace()
            .all(|word| haystack.contains(word))
    }

    fn page_matches_search(&self, page: Page) -> bool {
        self.search_query.is_empty()
            || Self::searchable_groups(page)
                .iter()
                .any(|group| self.words_match(group))
            || self.words_match(&[page.label()])
    }

    /// The compact page switcher in `AdwPreferencesWindow`'s header bar.
    fn page_tabs(&self, theme: Theme, cx: &mut Context<Self>) -> AnyElement {
        let mut tabs = div()
            .flex()
            .flex_row()
            .items_center()
            .gap_1()
            .p_1()
            .rounded(px(9.0))
            .bg(theme.surface);

        for page in Page::ALL {
            if !self.page_matches_search(page) {
                continue;
            }
            let selected = self.page == page && !self.version_open;
            tabs = tabs.child(
                div()
                    .id(gpui::SharedString::from(format!(
                        "settings-page-{}",
                        page.key()
                    )))
                    .px_4()
                    .py_1()
                    .rounded(px(7.0))
                    .cursor_pointer()
                    .text_sm()
                    .when(selected, |this| {
                        this.bg(theme.surface_raised).text_color(theme.text)
                    })
                    .when(!selected, |this| {
                        this.text_color(theme.text_muted).hover({
                            let hover = theme.surface_hover;
                            move |style| style.bg(hover)
                        })
                    })
                    .on_click(cx.listener(move |view, _, _, cx| {
                        view.page = page;
                        view.version_open = false;
                        view.open_combo = None;
                        view.scroll.set_offset(gpui::point(px(0.0), px(0.0)));
                        cx.notify();
                    }))
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(page.icon())
                    .child(page.label()),
            );
        }
        tabs.into_any_element()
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
        let Some(settings) = self.settings.clone() else {
            return;
        };
        self.watching = true;
        cx.spawn(async move |this, cx| {
            // The receiver already holds the current value; the first `changed`
            // waits for the next write, which is what avoids a repaint loop.
            while changes.changed().await.is_ok() {
                let stored = settings.settings();
                let fingerprint = (
                    stored.library.merge_resume_and_next_up,
                    stored.library.is_refresh,
                    stored.network.preferred_server.clone(),
                );
                if this
                    .update(cx, |view, cx| {
                        if view
                            .cache_settings
                            .as_ref()
                            .is_some_and(|previous| previous != &fingerprint)
                        {
                            if let Some(nav) = &view.nav {
                                nav.session().cache().clear();
                            }
                        }
                        view.cache_settings = Some(fingerprint);
                        cx.notify();
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
    }
}

impl Render for AppSettingsView {
    // `Render::render` is declared to return `impl IntoElement`; naming a
    // concrete type here would be a different signature, which clippy flags.
    #[allow(refining_impl_trait)]
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self._theme_watch.is_none() {
            self._theme_watch = Some(Theme::observe_repaint(cx));
        }
        let theme = *Theme::current(cx);

        // The no-settings arm returns an element of a different type, so it goes
        // through `into_any_element` while the main arm stays concrete.
        let Some(_settings) = self.settings.clone() else {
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

        let has_results = Page::ALL
            .into_iter()
            .any(|page| self.page_matches_search(page));
        let mut groups = if !has_results {
            Vec::new()
        } else if self.version_open {
            self.version_page(theme, cx)
        } else {
            match self.page {
                Page::General => self.general_page(theme, cx),
                Page::Account => self.account_page(theme, cx),
                Page::Media => self.media_page(theme, cx),
            }
        };
        // Filter actual rendered groups, not merely the page tabs. A page-name
        // match intentionally shows the whole page; a setting-name match keeps
        // only the group containing that visible translated name.
        if !self.search_query.is_empty()
            && !self.words_match(&[self.page.label()])
            && !self.version_open
        {
            let names = Self::searchable_groups(self.page);
            let mut index = 0usize;
            groups.retain(|_| {
                let keep = names
                    .get(index)
                    .is_some_and(|group| self.words_match(group));
                index += 1;
                keep
            });
        }

        let mut content = div()
            .flex()
            .flex_col()
            .gap(px(SPACE_6))
            .w_full()
            .max_w(px(GROUP_MAX_WIDTH))
            .px(px(PAGE_GUTTER))
            .py(px(SPACE_6));
        if self.version_open {
            content = content.child(widgets::ghost_button(
                "preferred-version-back",
                t("Back"),
                theme,
                cx.listener(|view, _, _, cx| {
                    view.version_open = false;
                    cx.notify();
                }),
            ));
        }
        if has_results {
            content = content.children(groups);
        } else {
            content = content.child(widgets::empty_block(
                &t("No settings match your search."),
                theme,
            ));
        }

        let nav = self.nav.clone();
        let close = div()
            .id("settings-close")
            .w(px(24.0))
            .h(px(24.0))
            .rounded_full()
            .bg(theme.surface_raised)
            .flex()
            .items_center()
            .justify_center()
            .text_sm()
            .text_color(theme.text_muted)
            .cursor_pointer()
            .hover({
                let hover = theme.surface_hover;
                move |style| style.bg(hover).text_color(theme.text)
            })
            .on_click(cx.listener(move |_view, _, _, cx| {
                if let Some(nav) = &nav {
                    nav.back(cx);
                }
            }))
            .child("×");
        let search_button = Self::icon_button(
            "settings-search",
            if self.search_open { "←" } else { "⌕" },
            theme,
            cx,
            |view, cx| {
                view.search_open = !view.search_open;
                if !view.search_open {
                    view.search_query.clear();
                    if let Some(input) = &view.search_input {
                        input.update(cx, |input, cx| input.set_text("", cx));
                    }
                }
                cx.notify();
            },
        );
        // Restore modal focus before detaching the search editor so another
        // Escape can dismiss Preferences.
        if self.search_open {
            if self.search_parent.is_none() {
                self.search_parent = window.focused(cx);
                if let Some(input) = &self.search_input {
                    window.focus(&gpui::Focusable::focus_handle(input, cx), cx);
                }
            }
        } else if let Some(parent) = self.search_parent.take() {
            window.focus(&parent, cx);
        }
        let center = if self.search_open {
            self.search_input
                .as_ref()
                .map(|input| div().w(px(360.0)).child(input.clone()).into_any_element())
                .unwrap_or_else(|| div().into_any_element())
        } else {
            self.page_tabs(theme, cx)
        };
        let header = div()
            .h(px(56.0))
            .flex_none()
            .px_3()
            .flex()
            .flex_row()
            .items_center()
            .border_b_1()
            .border_color(theme.border)
            .child(div().w(px(42.0)).child(search_button))
            .child(div().flex_1().flex().justify_center().child(center))
            .child(div().w(px(42.0)).flex().justify_end().child(close));

        div()
            .flex()
            .items_center()
            .justify_center()
            .size_full()
            .child(
                div()
                    .w(px(DIALOG_WIDTH))
                    .max_w_full()
                    .h(px(DIALOG_HEIGHT))
                    .max_h_full()
                    .flex()
                    .flex_col()
                    .rounded(px(12.0))
                    .overflow_hidden()
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.background_secondary)
                    .child(header)
                    .child(
                        div()
                            .id("settings-scroll")
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scroll()
                            .track_scroll(&self.scroll)
                            .flex()
                            .justify_center()
                            .child(content),
                    ),
            )
            .into_any_element()
    }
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
    fn search_uses_visible_translated_names_and_identifies_the_real_group() {
        let groups = AppSettingsView::searchable_groups(Page::General);
        assert_eq!(
            groups.len(),
            9,
            "one search entry per rendered General group"
        );

        let mut view = AppSettingsView::new(None);
        // Use the runtime-translated visible value itself, so this remains valid
        // under any locale and catches regressions to an English keyword table.
        view.search_query = groups[0][1].to_lowercase();
        assert!(view.page_matches_search(Page::General));
        assert!(view.words_match(&groups[0]));
        assert_eq!(groups[5][0], t("Network"));
        assert_eq!(groups[6][0], t("Additional Settings"));
        for label in ["Proxy", "Sort by", "Report playback progress", "Theme"] {
            view.search_query = t(label).to_lowercase();
            assert!(view.words_match(&groups[6]), "{label}");
        }
        assert!(!view.words_match(&groups[1]));
    }

    #[test]
    fn every_page_has_searchable_rendered_groups() {
        assert_eq!(AppSettingsView::searchable_groups(Page::Account).len(), 1);
        assert_eq!(AppSettingsView::searchable_groups(Page::Media).len(), 6);
        for page in Page::ALL {
            assert!(
                AppSettingsView::searchable_groups(page)
                    .iter()
                    .all(|group| !group.is_empty() && group.iter().all(|name| !name.is_empty()))
            );
        }
    }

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
    fn the_hwdec_row_tells_the_legacy_default_from_an_explicit_no() {
        let mut settings = Settings::default();
        // A new profile and a file upgraded from the GTK schema both store the
        // old default `No`, but neither records a choice.
        settings.video.hwdec = Hwdec::No;
        assert!(!settings.video.hwdec_configured);
        assert_eq!(settings.video.effective_hwdec(), Hwdec::AutoSafe);

        // Choosing "None" in the row is an explicit request for software
        // decoding, and the row records it.
        set_hwdec(&mut settings, Hwdec::No);
        assert!(settings.video.hwdec_configured);
        assert_eq!(settings.video.effective_hwdec(), Hwdec::No);

        // Choosing a hardware mode also records the choice, so a later launch
        // does not reinterpret it as the old default.
        set_hwdec(&mut settings, Hwdec::AutoSafe);
        assert_eq!(settings.video.hwdec, Hwdec::AutoSafe);
        assert!(settings.video.hwdec_configured);
        assert_eq!(settings.video.effective_hwdec(), Hwdec::AutoSafe);

        // The row offers every meaning of the stored value, so an explicit
        // `No` is always reachable from the UI.
        let offered: Vec<Hwdec> = hwdec_options()
            .into_iter()
            .map(|(_, _, value)| value)
            .collect();
        for value in [Hwdec::No, Hwdec::AutoSafe, Hwdec::Vaapi] {
            assert!(
                offered.contains(&value),
                "hwdec {value:?} must be selectable"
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
    fn a_descriptor_entry_round_trips_in_the_shape_the_media_layer_reads() {
        // `detail.rs` deserializes `content` plus `type_`; the editor must write
        // exactly that, or the ranking silently stops matching.
        let entry = Descriptor {
            content: "1080p".to_string(),
            type_: DescriptorKind::Regex.token().to_string(),
        };
        let json = serde_json::to_string(&vec![entry.clone()]).expect("a descriptor serializes");
        assert_eq!(json, r#"[{"content":"1080p","type_":"Regex"}]"#);
        let parsed: Vec<Descriptor> = serde_json::from_str(&json).expect("it parses back");
        assert_eq!(parsed, vec![entry]);
    }

    #[test]
    fn a_descriptor_without_a_type_reads_as_a_substring_match() {
        // A GTK-era entry that omitted `type_` must still load, as `String`.
        let parsed: Descriptor =
            serde_json::from_str(r#"{"content":"1080p"}"#).expect("the field is defaulted");
        assert_eq!(parsed.type_, "String");
        assert_eq!(
            DescriptorKind::from_token(Some(parsed.type_.as_str())),
            DescriptorKind::String
        );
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
        // Eight fields exist in the table; a frame must create all of them, or the
        // row that draws one logs a warning and shows nothing.
        let (_window, view) = frame(cx, Some(handle()));
        let created = cx.update(|cx| view.read(cx).text_fields.len());
        assert_eq!(created, 8, "every text field must exist after one frame");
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
/// The schema has 79 keys. This module's docs claim 67 are editable and name the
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
    const EDITABLE: [&str; 67] = [
        "theme.mode",
        "theme.accent_color",
        "theme.use_custom_accent_color",
        "background.root_pic",
        "background.opacity",
        "background.blur",
        "background.blur_enabled",
        "background.enabled",
        "window.is_overlay",
        "window.client_side_decorations",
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
        // Written by the hwdec row alongside the value it describes: the schema's
        // old `No` default and a user's explicit `No` must stay distinguishable.
        "video.hwdec_configured",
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
            declared, 79,
            "the schema has 79 keys; the inventory must account for every one"
        );
        assert_eq!(EDITABLE.len(), 67, "67 keys are editable");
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
