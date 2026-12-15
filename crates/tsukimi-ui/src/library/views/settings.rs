//! Application settings that are not scoped to an account.
//!
//! The GTK build put these in the `account_settings` dialog's second page, driven
//! by `AdwPreferencesPage`s bound to GSettings. This is the subset the browsing UI
//! actually reads — theme mode, item text display, the merge flag, and the list
//! sort defaults — written through [`SettingsHandle`], which is observable, so the
//! shell and the grids pick a change up on the next frame.

use gpui::{
    Context,
    IntoElement,
    Render,
    SharedString,
    Window,
    div,
    prelude::*,
    px,
};
use tsukimi_core::settings::{
    ItemCardStyle,
    ItemTextDisplay,
    SettingsHandle,
    ThemeMode,
};

use super::super::widgets;
use crate::theme::Theme;
use tsukimi_platform::i18n::t;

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

/// The settings screen.
pub struct AppSettingsView {
    settings: Option<SettingsHandle>,
}

impl AppSettingsView {
    pub fn new(settings: Option<SettingsHandle>) -> Self {
        Self { settings }
    }

    /// Renders a row of mutually exclusive choices and wires the setter.
    ///
    /// Each option carries a key separate from its label: the element id is built
    /// from the key so it does not change with the locale, while the label is
    /// what the user reads.
    fn choice_row<T: Copy + PartialEq + 'static>(
        &self, row: ChoiceRow<'_, T>, current: T, theme: Theme, cx: &mut Context<Self>,
        set: impl Fn(&mut tsukimi_core::settings::Settings, T) + Send + Sync + 'static,
    ) -> impl IntoElement {
        let ChoiceRow {
            label,
            key,
            options,
        } = row;
        let settings = self.settings.clone();
        let set = std::sync::Arc::new(set);

        div()
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .text_xs()
                    .text_color(theme.text_muted)
                    .child(SharedString::from(label.to_string())),
            )
            .child(div().flex().flex_row().gap_1().children(options.iter().map(
                |(option_key, option_label, value)| {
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
                        .text_color(if selected {
                            theme.text
                        } else {
                            theme.text_muted
                        })
                        .on_click(cx.listener(move |_view, _, _, cx| {
                            if let Some(settings) = &settings {
                                let set = set.clone();
                                settings.update(|settings| set(settings, value));
                                // Persisting is best-effort: the in-memory
                                // value is already applied, so a failed write
                                // costs the setting on the next launch, not now.
                                let settings = settings.clone();
                                cx.spawn(async move |_, _| {
                                    if let Err(error) = settings.save().await {
                                        tracing::warn!("could not save settings: {error}");
                                    }
                                })
                                .detach();
                            }
                            cx.notify();
                        }))
                        .child(option_label.clone())
                },
            )))
    }
}

impl Render for AppSettingsView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> gpui::AnyElement {
        let theme = *Theme::current(cx);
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

        let snapshot = settings.settings();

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
                    .child(settings.path().display().to_string()),
            )
            .child(widgets::divider(theme));

        container = container
            .child(self.choice_row(
                ChoiceRow {
                    label: &t("Theme"),
                    key: "theme",
                    options: &[
                        ("auto", t("Follow system"), ThemeMode::Auto),
                        ("light", t("Light"), ThemeMode::Light),
                        ("dark", t("Dark"), ThemeMode::Dark),
                    ],
                },
                snapshot.theme.mode,
                theme,
                cx,
                |settings, value| settings.theme.mode = value,
            ))
            .child(self.choice_row(
                ChoiceRow {
                    label: &t("Item labels"),
                    key: "item-labels",
                    options: &[
                        ("compact", t("Compact"), ItemTextDisplay::Compact),
                        ("full", t("Full"), ItemTextDisplay::Full),
                    ],
                },
                snapshot.library.item_text_display,
                theme,
                cx,
                |settings, value| settings.library.item_text_display = value,
            ))
            .child(self.choice_row(
                ChoiceRow {
                    label: &t("Card style"),
                    key: "card-style",
                    options: &[
                        ("integrated", t("Integrated"), ItemCardStyle::Integrated),
                        ("separated", t("Separated"), ItemCardStyle::Separated),
                    ],
                },
                snapshot.library.item_card_style,
                theme,
                cx,
                |settings, value| settings.library.item_card_style = value,
            ))
            .child(widgets::divider(theme))
            .child(self.toggle_row(
                &t("Merge next-up into Continue Watching"),
                "merge-resume",
                snapshot.library.merge_resume_and_next_up,
                theme,
                cx,
                |settings, value| settings.library.merge_resume_and_next_up = value,
            ))
            .child(self.toggle_row(
                &t("Show the Daily Recommend row"),
                "daily-recommend",
                snapshot.library.daily_recommend,
                theme,
                cx,
                |settings, value| settings.library.daily_recommend = value,
            ))
            .child(self.toggle_row(
                &t("Refresh home rows on return"),
                "refresh-on-return",
                snapshot.library.is_refresh,
                theme,
                cx,
                |settings, value| settings.library.is_refresh = value,
            ));

        container
            .child(div().text_xs().text_color(theme.text_muted).child(t(
                "Player, subtitle and network settings are owned by ui-media and ui-foundation.",
            )))
            .into_any_element()
    }
}

impl AppSettingsView {
    /// A labelled on/off switch.
    ///
    /// `key` builds the element id so the id is independent of the translated
    /// label.
    fn toggle_row(
        &self, label: &str, key: &str, value: bool, theme: Theme, cx: &mut Context<Self>,
        set: impl Fn(&mut tsukimi_core::settings::Settings, bool) + Send + Sync + 'static,
    ) -> impl IntoElement {
        let settings = self.settings.clone();
        let set = std::sync::Arc::new(set);

        div()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .w(px(520.0))
            .py_1()
            .child(
                div()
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
                            let settings = settings.clone();
                            cx.spawn(async move |_, _| {
                                if let Err(error) = settings.save().await {
                                    tracing::warn!("could not save settings: {error}");
                                }
                            })
                            .detach();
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
    }
}
