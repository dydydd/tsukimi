//! Row primitives for the advanced-settings page.
//!
//! These are intentionally small and local: the page is the only caller, so each
//! helper takes just the state one row needs and returns one element. No global
//! widget framework is introduced, and nothing here reads or writes mpv — the
//! click handlers call back into [`PlayerView`]'s advanced methods.

use gpui::{
    AnyElement,
    App,
    ClickEvent,
    Context,
    Div,
    FontWeight,
    Hsla,
    InteractiveElement,
    IntoElement,
    ParentElement,
    Rgba,
    SharedString,
    StatefulInteractiveElement,
    Styled,
    TextAlign,
    Window,
    div,
    hsla,
    prelude::FluentBuilder as _,
    px,
    rgb,
    uniform_list,
};
use tsukimi_platform::i18n::t;

use super::{
    ChoiceKey,
    ColorSlot,
    NumericState,
    PlayerView,
    Step,
    Toggle,
    css_channels,
    icons::{
        Icon,
        icon,
    },
    parse_color,
};
use crate::theme::Theme;

/// Adwaita's row height for a one-line `AdwSpinRow`/`AdwSwitchRow`.
pub(super) const ROW_HEIGHT: f32 = 50.0;
const CARD_BG: u32 = 0x1c1c1c;
const DIVIDER: u32 = 0x141414;
const CONTROL_BG: u32 = 0x343434;
const CONTROL_HOVER: u32 = 0x424242;
const BODY_BG: u32 = 0x181818;

/// One numeric row's state, assembled by the page.
pub(super) struct SpinRow {
    pub(super) key: &'static str,
    pub(super) label: String,
    pub(super) subtitle: Option<String>,
    pub(super) icon: Option<Icon>,
    pub(super) state: NumericState,
    pub(super) decimals: usize,
    pub(super) at_min: bool,
    pub(super) at_max: bool,
    pub(super) step: Step,
}

/// A rounded `AdwPreferencesGroup`: a dimmed heading, optional description and a
/// card of rows separated by hairlines.
pub(super) fn group_card(
    theme: Theme, title: &str, description: Option<&str>, header_action: Option<AnyElement>,
    rows: Vec<AnyElement>,
) -> AnyElement {
    let header = div()
        .flex()
        .items_center()
        .justify_between()
        .min_h(px(20.0))
        .px(px(2.0))
        .child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .truncate()
                .text_size(px(13.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.text_muted)
                .child(title.to_string()),
        )
        .when_some(header_action, |row, action| row.child(action));

    let count = rows.len();
    let mut card = div()
        .mt(px(7.0))
        .rounded(px(12.0))
        .bg(rgb(CARD_BG))
        .overflow_hidden()
        .flex()
        .flex_col();
    for (index, row) in rows.into_iter().enumerate() {
        card = card.child(
            div()
                .flex()
                .flex_col()
                .when(index + 1 < count, |cell| {
                    cell.border_b_1().border_color(rgb(DIVIDER))
                })
                .child(row),
        );
    }

    div()
        .flex()
        .flex_col()
        .child(header)
        .when_some(description.map(str::to_string), |column, text| {
            column.child(
                div()
                    .px(px(2.0))
                    .pt(px(2.0))
                    .text_size(px(11.5))
                    .text_color(theme.text_muted)
                    .child(text),
            )
        })
        .child(card)
        .into_any_element()
}

/// The horizontal frame shared by every row.
pub(super) fn row_shell(_theme: Theme) -> Div {
    div()
        .min_h(px(ROW_HEIGHT))
        .px(px(14.0))
        .py(px(7.0))
        .flex()
        .items_center()
        .gap(px(12.0))
        .min_w(px(0.0))
}

/// The title and optional dimmed subtitle column.
pub(super) fn row_text(theme: Theme, label: &str, subtitle: Option<&str>) -> Div {
    div()
        .flex_1()
        .min_w(px(0.0))
        .flex()
        .flex_col()
        .justify_center()
        .gap(px(1.0))
        .child(
            div()
                .truncate()
                .text_size(px(15.0))
                .text_color(theme.text)
                .child(label.to_string()),
        )
        .when_some(subtitle.map(str::to_string), |column, subtitle| {
            // Adwaita lets a long subtitle wrap (the vaapi note is two lines in
            // the legacy page); a single truncated line would hide the caveat.
            column.child(
                div()
                    .text_size(px(12.0))
                    .line_height(px(15.0))
                    .text_color(theme.text_muted)
                    .child(subtitle),
            )
        })
}

/// Number formatting with the row's stated precision (`1.00`, `85`, `0.05`).
pub(super) fn format_value(value: f64, decimals: usize) -> String {
    match decimals {
        0 => format!("{value:.0}"),
        1 => format!("{value:.1}"),
        2 => format!("{value:.2}"),
        _ => format!("{value}"),
    }
}

fn step_button<F>(
    theme: Theme, key: String, glyph: &'static str, enabled: bool, on_click: F,
) -> impl IntoElement
where
    F: Fn(&ClickEvent, &mut Window, &mut App) + 'static,
{
    div()
        .id(SharedString::from(key))
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(px(30.0))
        .rounded_full()
        .bg(if enabled {
            rgb(CONTROL_BG)
        } else {
            rgb(0x252525)
        })
        .text_size(px(17.0))
        .text_color(if enabled {
            theme.text
        } else {
            theme.text_disabled
        })
        .when(enabled, |button| {
            button
                .cursor_pointer()
                .hover(|style| style.bg(rgb(CONTROL_HOVER)))
                .on_click(on_click)
        })
        .child(glyph)
}

/// A `−`/`+` row with a unit subtitle, a right-aligned value and round buttons
/// that go flat at the row's bounds.
pub(super) fn spin_row(
    _view: &PlayerView, cx: &mut Context<PlayerView>, theme: Theme, row: SpinRow,
) -> AnyElement {
    let enabled = matches!(row.state, NumericState::Value(_));
    let text = match &row.state {
        NumericState::Pending => "\u{2026}".to_string(),
        NumericState::Unavailable => t("Unavailable"),
        NumericState::Value(value) => format_value(*value, row.decimals),
    };
    let step = row.step;
    let minus = cx.listener(move |view, _, _, cx| {
        view.advanced_step(step, false, cx);
        cx.notify();
    });
    let plus = cx.listener(move |view, _, _, cx| {
        view.advanced_step(step, true, cx);
        cx.notify();
    });

    let mut shell = row_shell(theme);
    if let Some(kind) = row.icon {
        shell = shell.child(icon(kind, 16.0, theme.text_muted));
    }
    shell
        .child(row_text(theme, &row.label, row.subtitle.as_deref()))
        .child(
            div()
                .flex_none()
                .min_w(px(54.0))
                .text_align(TextAlign::Right)
                .text_size(px(15.0))
                .text_color(if enabled {
                    theme.text
                } else {
                    theme.text_muted
                })
                .child(text),
        )
        .child(step_button(
            theme,
            format!("adv:step:{}:minus", row.key),
            "\u{2212}",
            enabled && !row.at_min,
            minus,
        ))
        .child(step_button(
            theme,
            format!("adv:step:{}:plus", row.key),
            "+",
            enabled && !row.at_max,
            plus,
        ))
        .into_any_element()
}

fn switch_knob(
    theme: Theme, key: String, on: bool, enabled: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> gpui::Stateful<Div> {
    div()
        .id(SharedString::from(format!("adv:switch:{key}")))
        .relative()
        .flex_none()
        .w(px(46.0))
        .h(px(26.0))
        .rounded_full()
        .bg(if on {
            theme.accent
        } else {
            Hsla::from(rgb(0x4a4a4a))
        })
        .when(!enabled, |track| track.opacity(0.45))
        .when(enabled, |track| {
            track
                .cursor_pointer()
                .on_click(on_click)
                .hover(|style| style.opacity(0.92))
        })
        .child(
            div()
                .absolute()
                .top(px(3.0))
                .left(px(if on { 23.0 } else { 3.0 }))
                .size(px(20.0))
                .rounded_full()
                .bg(rgb(0xf2f2f2)),
        )
}

/// A switch without a row frame, for the deband expander's suffix.
pub(super) fn switch(
    theme: Theme, key: &str, on: bool, enabled: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    switch_knob(theme, key.to_string(), on, enabled, on_click).into_any_element()
}

#[allow(clippy::too_many_arguments)]
pub(super) fn switch_row(
    _view: &PlayerView, cx: &mut Context<PlayerView>, theme: Theme, key: &'static str, label: &str,
    subtitle: Option<&str>, icon_kind: Option<Icon>, on: bool, enabled: bool, toggle: Toggle,
) -> AnyElement {
    let listener = cx.listener(move |view, _, _, cx| {
        view.advanced_toggle(toggle, cx);
        cx.notify();
    });
    let mut shell = row_shell(theme);
    if let Some(kind) = icon_kind {
        shell = shell.child(icon(kind, 16.0, theme.text_muted));
    }
    shell
        .child(row_text(theme, label, subtitle))
        .child(switch_knob(theme, key.to_string(), on, enabled, listener))
        .into_any_element()
}

/// The circle a radio row draws: empty when unselected, accent-filled inside a
/// ring when selected.
fn radio_dot(theme: Theme, selected: bool) -> Div {
    div()
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .size(px(20.0))
        .rounded_full()
        .border_2()
        .border_color(if selected {
            theme.accent
        } else {
            theme.text_muted
        })
        .child(
            div()
                .size(px(10.0))
                .rounded_full()
                .bg(theme.accent)
                .when(!selected, |dot| dot.opacity(0.0)),
        )
}

/// A radio row: circle on the left, label (and optional subtitle) beside it.
pub(super) fn radio_row(
    _view: &PlayerView, cx: &mut Context<PlayerView>, theme: Theme, key: &'static str, label: &str,
    subtitle: Option<&str>, selected: bool, choice: ChoiceKey, index: i32,
) -> AnyElement {
    div()
        .id(SharedString::from(format!("adv:radio:{key}")))
        .min_h(px(ROW_HEIGHT))
        .px(px(14.0))
        .py(px(7.0))
        .flex()
        .items_center()
        .gap(px(12.0))
        .cursor_pointer()
        .hover(|style| style.bg(rgb(0x232323)))
        .child(radio_dot(theme, selected))
        .child(row_text(theme, label, subtitle))
        .on_click(cx.listener(move |view, _, _, cx| {
            view.advanced_choose(choice, index, cx);
            cx.notify();
        }))
        .into_any_element()
}

/// A combo row. GPUI has no popover, so the options unfold inline under the row
/// inside the same card; only one list is open at a time.
pub(super) fn choice_row(
    view: &PlayerView, cx: &mut Context<PlayerView>, theme: Theme, key: &'static str, label: &str,
    options: &[String], selected: i32, enabled: bool, choice: ChoiceKey,
) -> AnyElement {
    let open = enabled && view.advanced_ui.open_choice == Some(key);
    let selected_label = usize::try_from(selected)
        .ok()
        .and_then(|index| options.get(index))
        .cloned()
        .unwrap_or_default();
    let value = div()
        .flex()
        .flex_none()
        .items_center()
        .gap(px(7.0))
        .text_size(px(15.0))
        .text_color(if enabled {
            theme.text
        } else {
            theme.text_muted
        })
        .child(selected_label)
        .child(icon(Icon::Chevron { open }, 14.0, theme.text_muted));

    let header = div()
        .id(SharedString::from(format!("adv:choice:{key}")))
        .min_h(px(ROW_HEIGHT))
        .px(px(14.0))
        .py(px(7.0))
        .flex()
        .items_center()
        .gap(px(12.0))
        .when(enabled, |row| {
            row.cursor_pointer()
                .hover(|style| style.bg(rgb(0x232323)))
                .on_click(cx.listener(move |view, _, _, cx| {
                    view.advanced_toggle_choice(key);
                    cx.notify();
                }))
        })
        .child(row_text(theme, label, None))
        .child(value);

    let mut column = div().flex().flex_col().child(header);
    if open {
        let mut list = div().flex().flex_col().bg(rgb(BODY_BG));
        for (index, option) in options.iter().enumerate() {
            let index = i32::try_from(index).unwrap_or(i32::MAX);
            let is_selected = index == selected;
            list = list.child(
                div()
                    .id(SharedString::from(format!("adv:choice:{key}:{index}")))
                    .min_h(px(42.0))
                    .px(px(24.0))
                    .py(px(6.0))
                    .flex()
                    .items_center()
                    .gap(px(10.0))
                    .cursor_pointer()
                    .text_size(px(15.0))
                    .text_color(if is_selected {
                        theme.accent
                    } else {
                        theme.text
                    })
                    .hover(|style| style.bg(rgb(0x232323)))
                    .child(div().flex_none().w(px(16.0)).when(is_selected, |cell| {
                        cell.child(icon(Icon::Check, 16.0, theme.accent))
                    }))
                    .child(option.clone())
                    .on_click(cx.listener(move |view, _, _, cx| {
                        view.advanced_choose(choice, index, cx);
                        cx.notify();
                    })),
            );
        }
        column = column.child(list);
    }
    column.into_any_element()
}

/// A round flat brush button, the reset affordance on expander and group heads.
pub(super) fn brush_button<F>(theme: Theme, key: &str, on_click: F) -> AnyElement
where
    F: Fn(&ClickEvent, &mut Window, &mut App) + 'static,
{
    div()
        .id(SharedString::from(format!("adv:clear:{key}")))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .size(px(28.0))
        .rounded_full()
        .cursor_pointer()
        .hover(|style| style.bg(hsla(0.0, 0.0, 1.0, 0.10)))
        .child(icon(Icon::Brush, 16.0, theme.text_muted))
        .on_click(on_click)
        .into_any_element()
}

/// A square icon button, used for the expander chevrons.
pub(super) fn icon_button<F>(theme: Theme, key: String, kind: Icon, on_click: F) -> AnyElement
where
    F: Fn(&ClickEvent, &mut Window, &mut App) + 'static,
{
    div()
        .id(SharedString::from(format!("adv:icon:{key}")))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .size(px(28.0))
        .rounded(px(6.0))
        .cursor_pointer()
        .hover(|style| style.bg(hsla(0.0, 0.0, 1.0, 0.10)))
        .child(icon(kind, 16.0, theme.text))
        .on_click(on_click)
        .into_any_element()
}

/// The Bold/Italic toggles and the three-way justification group.
pub(super) fn text_style_row(
    view: &PlayerView, cx: &mut Context<PlayerView>, theme: Theme,
) -> AnyElement {
    let subtitle = &view.advanced_ui.subtitle;
    let bold_active = subtitle.bold;
    let italic_active = subtitle.italic;
    let justify = subtitle.justify;

    let bold = style_toggle(
        theme,
        "sub-bold",
        "B",
        false,
        true,
        bold_active,
        cx.listener(|view, _, _, cx| {
            let value = !view.advanced_ui.subtitle.bold;
            view.advanced_toggle(Toggle::SubtitleBold(value), cx);
            cx.notify();
        }),
    );
    let italic = style_toggle(
        theme,
        "sub-italic",
        "I",
        true,
        false,
        italic_active,
        cx.listener(|view, _, _, cx| {
            let value = !view.advanced_ui.subtitle.italic;
            view.advanced_toggle(Toggle::SubtitleItalic(value), cx);
            cx.notify();
        }),
    );

    let mut group = div()
        .flex()
        .flex_none()
        .rounded(px(7.0))
        .bg(rgb(CONTROL_BG))
        .overflow_hidden();
    for (index, kind) in [
        (0, Icon::AlignLeft),
        (1, Icon::AlignCenter),
        (2, Icon::AlignRight),
    ] {
        let active = justify == index;
        group = group.child(
            div()
                .id(SharedString::from(format!("adv:justify:{index}")))
                .flex()
                .items_center()
                .justify_center()
                .w(px(30.0))
                .h(px(28.0))
                .cursor_pointer()
                .when(active, |cell| cell.bg(theme.accent))
                .when(!active, |cell| {
                    cell.hover(|style| style.bg(rgb(CONTROL_HOVER)))
                })
                .child(icon(
                    kind,
                    15.0,
                    if active { theme.on_accent } else { theme.text },
                ))
                .on_click(cx.listener(move |view, _, _, cx| {
                    view.advanced_choose(ChoiceKey::Justify, index, cx);
                    cx.notify();
                })),
        );
    }

    row_shell(theme)
        .min_h(px(46.0))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(6.0))
                .child(bold)
                .child(italic),
        )
        .child(div().flex_1())
        .child(group)
        .into_any_element()
}

#[allow(clippy::too_many_arguments)]
fn style_toggle<F>(
    theme: Theme, key: &str, glyph: &'static str, italic: bool, bold: bool, active: bool,
    on_click: F,
) -> gpui::Stateful<Div>
where
    F: Fn(&ClickEvent, &mut Window, &mut App) + 'static,
{
    let mut button = div()
        .id(SharedString::from(format!("adv:style:{key}")))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .size(px(30.0))
        .rounded(px(7.0))
        .cursor_pointer()
        .text_size(px(15.0))
        .bg(if active {
            theme.accent
        } else {
            Hsla::from(rgb(CONTROL_BG))
        })
        .text_color(if active { theme.on_accent } else { theme.text })
        .when(!active, |button| {
            button.hover(|style| style.bg(rgb(CONTROL_HOVER)))
        })
        .on_click(on_click);
    if bold {
        button = button.font_weight(FontWeight::BOLD);
    }
    if italic {
        button = button.italic();
    }
    button.child(glyph)
}

/// One font row's height inside the virtualised list.
const FONT_ROW_HEIGHT: f32 = 34.0;

/// The subtitle font picker.
///
/// The families are read from the GPUI text system only when the row is opened,
/// then cached on [`super::AdvancedUi`]; rendering never enumerates fonts. The
/// list is a `uniform_list`, so only the visible slice is built out of a machine
/// with hundreds of families, and long names truncate instead of widening the
/// sidebar.
pub(super) fn font_row(
    view: &PlayerView, cx: &mut Context<PlayerView>, theme: Theme,
) -> AnyElement {
    let open = view.advanced_ui.font_picker_open;
    let current = view.advanced_ui.subtitle.font.clone();
    let shown = if current.trim().is_empty() {
        t("Default")
    } else {
        current.clone()
    };
    let header = div()
        .id("adv:font")
        .min_h(px(ROW_HEIGHT))
        .px(px(14.0))
        .py(px(7.0))
        .flex()
        .items_center()
        .gap(px(12.0))
        .cursor_pointer()
        .hover(|style| style.bg(rgb(0x232323)))
        .on_click(cx.listener(|view, _, _, cx| {
            view.advanced_toggle_font_picker(cx);
            cx.notify();
        }))
        .child(icon(Icon::Font, 16.0, theme.text_muted))
        .child(row_text(
            theme,
            &t("Subtitle Text Font"),
            Some(&t(
                "Specify font to use for subtitles that do not themselves specify a particular font",
            )),
        ))
        .child(
            div()
                .flex()
                .flex_none()
                .items_center()
                .gap(px(7.0))
                .text_size(px(14.0))
                .text_color(if current.trim().is_empty() {
                    theme.text_muted
                } else {
                    theme.text
                })
                .child(div().max_w(px(150.0)).truncate().child(shown))
                .child(icon(Icon::Chevron { open }, 14.0, theme.text_muted)),
        );

    let mut column = div().flex().flex_col().child(header);
    if open {
        let count = view
            .advanced_ui
            .fonts
            .as_ref()
            .map_or(1, |fonts| fonts.len() + 1);
        let height = (count as f32 * FONT_ROW_HEIGHT).clamp(FONT_ROW_HEIGHT, 280.0);
        let list = uniform_list(
            "advanced-subtitle-fonts",
            count,
            cx.processor(move |view, range: std::ops::Range<usize>, _window, cx| {
                range
                    .map(|index| {
                        let (label, selected, chosen) = if index == 0 {
                            (
                                t("Default"),
                                view.advanced_ui.subtitle.font.trim().is_empty(),
                                String::default(),
                            )
                        } else {
                            let font = view
                                .advanced_ui
                                .fonts
                                .as_ref()
                                .and_then(|fonts| fonts.get(index - 1))
                                .map(ToString::to_string)
                                .unwrap_or_default();
                            let selected = view.advanced_ui.subtitle.font == font;
                            (font.clone(), selected, font)
                        };
                        div()
                            .id(SharedString::from(format!("adv:font:{index}")))
                            .h(px(FONT_ROW_HEIGHT))
                            .px(px(20.0))
                            .flex()
                            .items_center()
                            .gap(px(10.0))
                            .cursor_pointer()
                            .text_size(px(14.0))
                            .text_color(if selected { theme.accent } else { theme.text })
                            .hover(|style| style.bg(rgb(0x232323)))
                            .child(div().flex_none().w(px(16.0)).when(selected, |cell| {
                                cell.child(icon(Icon::Check, 16.0, theme.accent))
                            }))
                            .child(div().flex_1().min_w(px(0.0)).truncate().child(label))
                            .on_click(cx.listener(move |view, _, _, cx| {
                                view.set_subtitle_font(&chosen, cx);
                                cx.notify();
                            }))
                            .into_any_element()
                    })
                    .collect::<Vec<_>>()
            }),
        )
        .w_full()
        .h(px(height));
        column = column.child(
            div()
                .flex()
                .flex_col()
                .bg(rgb(BODY_BG))
                .border_t_1()
                .border_color(rgb(DIVIDER))
                .child(list),
        );
    }
    column.into_any_element()
}

/// The preset colours the three subtitle colour rows offer.
///
/// mpv accepts arbitrary colours; GPUI has no colour dialog, so the page offers
/// the same kind of palette a desktop colour picker would, and the schema still
/// stores CSS `rgb()`/`rgba()`. The last entry is transparent, which is only
/// meaningful for the background.
const SWATCHES: [&str; 11] = [
    "rgb(255,255,255)",
    "rgb(255,214,0)",
    "rgb(255,138,0)",
    "rgb(235,64,52)",
    "rgb(224,64,251)",
    "rgb(114,92,255)",
    "rgb(0,160,255)",
    "rgb(0,220,220)",
    "rgb(80,220,120)",
    "rgb(0,0,0)",
    "rgba(0,0,0,0)",
];

fn color_hsla(css: &str) -> Hsla {
    let (r, g, b, a) = parse_color(css).unwrap_or((1.0, 1.0, 1.0, 1.0));
    Hsla::from(Rgba { r, g, b, a })
}

/// A colour row: the current colour, then a wrapping palette of presets. The
/// current chip unfolds an RGBA editor so any 0-255 colour, alpha included, is
/// reachable without a native colour dialog.
pub(super) fn swatch_row(
    view: &PlayerView, cx: &mut Context<PlayerView>, theme: Theme, key: &'static str, label: &str,
    slot: ColorSlot, current: &str,
) -> AnyElement {
    let mut palette = div()
        .flex()
        .flex_wrap()
        .justify_end()
        .gap(px(3.0))
        .max_w(px(214.0));
    for (index, css) in SWATCHES.iter().enumerate() {
        let selected = colors_match(current, css);
        let swatch = *css;
        palette = palette.child(
            div()
                .id(SharedString::from(format!("adv:swatch:{key}:{index}")))
                .size(px(16.0))
                .flex_none()
                .rounded_full()
                .bg(color_hsla(swatch))
                .border_1()
                .border_color(if selected {
                    rgb(0xffffff)
                } else {
                    rgb(0x5a5a5a)
                })
                .when(selected, |dot| dot.border_2())
                .cursor_pointer()
                .hover(|style| style.opacity(0.75))
                .on_click(cx.listener(move |view, _, _, cx| {
                    view.set_color(slot, swatch, cx);
                    cx.notify();
                })),
        );
    }

    let editing = view.advanced_ui.editing_color == Some(slot);
    let row = row_shell(theme)
        .child(
            div()
                .id(SharedString::from(format!("adv:color-current:{key}")))
                .flex_none()
                .size(px(18.0))
                .rounded_full()
                .bg(color_hsla(current))
                .border_1()
                .border_color(if editing {
                    theme.accent
                } else {
                    Hsla::from(rgb(0x5a5a5a))
                })
                .cursor_pointer()
                .hover(|style| style.opacity(0.8))
                .on_click(cx.listener(move |view, _, _, cx| {
                    view.advanced_toggle_color_editor(slot);
                    cx.notify();
                })),
        )
        .child(row_text(theme, label, None))
        .child(palette);

    let mut column = div().flex().flex_col().child(row);
    if editing {
        column = column.child(color_editor(cx, theme, slot, current));
    }
    column.into_any_element()
}

/// The four 0-255 component steppers under an open colour row.
fn color_editor(
    cx: &mut Context<PlayerView>, theme: Theme, slot: ColorSlot, current: &str,
) -> AnyElement {
    let channels = css_channels(current);
    let mut editor = row_shell(theme)
        .min_h(px(38.0))
        .py(px(4.0))
        .gap(px(10.0))
        .flex_wrap()
        .child(
            div()
                .flex_none()
                .text_size(px(11.5))
                .text_color(theme.text_muted)
                .child(t("RGBA")),
        );
    for (index, (label, value)) in ["R", "G", "B", "A"].iter().zip(channels).enumerate() {
        let minus = cx.listener(move |view, _, _, cx| {
            view.set_color_channel(slot, index, -1, cx);
            cx.notify();
        });
        let plus = cx.listener(move |view, _, _, cx| {
            view.set_color_channel(slot, index, 1, cx);
            cx.notify();
        });
        editor = editor.child(
            div()
                .flex()
                .flex_none()
                .items_center()
                .gap(px(3.0))
                .text_size(px(12.0))
                .text_color(theme.text_muted)
                .child(*label)
                .child(step_button(
                    theme,
                    format!("adv:rgba:{slot:?}:{index}:minus"),
                    "\u{2212}",
                    value > 0,
                    minus,
                ))
                .child(
                    div()
                        .min_w(px(26.0))
                        .text_align(TextAlign::Right)
                        .text_size(px(13.0))
                        .text_color(theme.text)
                        .child(value.to_string()),
                )
                .child(step_button(
                    theme,
                    format!("adv:rgba:{slot:?}:{index}:plus"),
                    "+",
                    value < 255,
                    plus,
                )),
        );
    }
    editor.into_any_element()
}

fn colors_match(left: &str, right: &str) -> bool {
    match (parse_color(left), parse_color(right)) {
        (Some(left), Some(right)) => {
            (left.0 - right.0).abs() < 0.002
                && (left.1 - right.1).abs() < 0.002
                && (left.2 - right.2).abs() < 0.002
                && (left.3 - right.3).abs() < 0.002
        }
        _ => false,
    }
}
