//! The player's chrome: the top bar and the bottom control overlay.
//!
//! # The look
//!
//! IINA and Infuse both float their controls over the picture on a *fading*
//! scrim rather than on a solid band: the chrome is legible where it sits and
//! disappears into the video a few pixels away from the text. This module does
//! the same — a top gradient that is dark at the window edge and clear below the
//! title row, and a bottom gradient that is clear at the top of the row and dark
//! at the window edge — so no rectangle of grey cuts across the film.
//!
//! The colours here are deliberately *not* `theme.text`. The scrims are dark in
//! both themes, because the thing behind them is video and almost never the page
//! background; a light-mode palette would paint near-black text on a dark scrim
//! and lose every label. The accent is the exception, and it is the user's own:
//! the played part of the timeline and an active toggle use `theme.accent`, so
//! the player honours a custom accent like the rest of the UI.
//!
//! # The grouping
//!
//! Transport on the left: previous, seek back, play/pause, seek forward, next —
//! with the play button larger and on its own surface, because it is the one
//! control a thumb reaches for blind. Configuration on the right: speed, audio,
//! subtitle, volume, danmaku, then the gear and full screen behind a hairline,
//! which is the split IINA and Infuse both use between "what is playing" and
//! "how it is playing".
//!
//! # Narrow windows
//!
//! Below [`COMPACT_CHROME_WIDTH`] the row drops what it can live without —
//! playlist skip (a duplicate of rewind/forward here), the speed chip, and the
//! separate audio and subtitle menus, which merge into the combined track menu —
//! so the gear and full screen never get pushed off the edge. The gear in
//! particular stays: it is the only way into the advanced page.

use super::*;

use gpui::{
    Hsla,
    linear_color_stop,
    linear_gradient,
};

mod icons;
use icons::{
    Icon,
    icon,
};

/// Chrome text: white, slightly softened so it does not glare on black.
const CHROME_TEXT: Hsla = hsla(0.0, 0.0, 1.0, 0.94);
/// The second line of the title, and the duration.
const CHROME_TEXT_MUTED: Hsla = hsla(0.0, 0.0, 1.0, 0.62);
/// Hover wash for a chrome button.
const CHROME_HOVER: Hsla = hsla(0.0, 0.0, 1.0, 0.16);
/// The play button's own surface: a step lighter than the scrim behind it.
const CHROME_PRIMARY: Hsla = hsla(0.0, 0.0, 1.0, 0.18);
/// The pill a cluster of controls sits in.
const CHROME_GROUP: Hsla = hsla(0.0, 0.0, 0.0, 0.3);
/// Hairlines: group separators and the timeline's unfilled part.
const CHROME_RULE: Hsla = hsla(0.0, 0.0, 1.0, 0.2);

/// The scrim both bars paint: opaque black at the window edge, clear away from it.
fn scrim(from: Hsla, to: Hsla) -> gpui::Background {
    linear_gradient(
        180.0,
        linear_color_stop(from, 0.0),
        linear_color_stop(to, 1.0),
    )
}

/// Width below which the chrome drops its secondary controls.
///
/// Derived from what has to survive: five transport buttons (≈160 px), six
/// configuration buttons (≈220 px), the timeline and its two labels. 640 keeps
/// the row from ever wrapping or clipping; below it the layout is still usable
/// with the trimmed set described in the module docs.
const COMPACT_CHROME_WIDTH: f32 = 640.0;

/// Bottom offset for the popovers that open from the control row.
///
/// The overlay is ~112 px tall; a menu anchored at its top hangs above the
/// controls instead of covering them. `player.rs` anchors every menu with this.
pub(super) const MENU_OFFSET: f32 = 112.0;

/// Whether the chrome is being laid out in a narrow window.
///
/// The width comes from the previous frame's laid-out picture, so the first
/// frame reads 0 and starts wide: a flash of trimmed chrome would be worse than
/// a single frame of a wide row in a narrow window.
fn chrome_is_compact(view: &PlayerView) -> bool {
    let width = f32::from(view.picture_bounds.size.width);
    width > 0.0 && width < COMPACT_CHROME_WIDTH
}

/// The translucent player header from `mpvpage.ui`.  The expanded player owns
/// the complete window, so its window buttons live here rather than in the
/// library header bar.
pub(super) fn top_bar(view: &PlayerView, cx: &mut Context<PlayerView>) -> impl IntoElement {
    let theme = view.theme;
    let compact = chrome_is_compact(view);
    let cache_speed = (!view.advanced_ui.hide_cache_speed)
        .then_some(view.cache_speed)
        .flatten()
        .map(format_cache_speed);

    let back = round_button(
        "player-back",
        Icon::Back,
        t("Stop and quit"),
        34.0,
        false,
        theme,
        cx.listener(|view, _, window, cx| {
            if view.is_fullscreen() {
                view.toggle_fullscreen(window);
                view.sync_fullscreen(window);
            }
            // Leaving the player stops it: GTK's back button is "Stop and quit",
            // and a stream nobody is watching should not keep the core busy.
            crate::media::service::request_stop(cx);
            cx.notify();
        }),
    );

    let mut title_block = div()
        .flex()
        .flex_col()
        .flex_1()
        .min_w(px(0.0))
        .justify_center()
        .gap(gpui::px(1.0))
        .child(
            div()
                .truncate()
                .text_size(px(14.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(CHROME_TEXT)
                .child(
                    view.title
                        .clone()
                        .map(SharedString::from)
                        .unwrap_or_else(|| SharedString::from("Tsukimi")),
                ),
        );
    if let Some(subtitle) = view.subtitle.clone() {
        title_block = title_block.child(
            div()
                .truncate()
                .text_size(px(11.0))
                .text_color(CHROME_TEXT_MUTED)
                .child(SharedString::from(subtitle)),
        );
    }

    let mut actions = div()
        .flex()
        .flex_row()
        .items_center()
        .flex_shrink_0()
        .gap(px(2.0));

    // Shortcuts and the media info panel are secondary; the playlist is the one
    // panel a viewer opens while watching, so it survives the narrow layout.
    if !compact {
        actions = actions
            .child(round_button(
                "player-shortcuts",
                Icon::Shortcuts,
                t("Shortcuts"),
                ROUND_BUTTON_SIZE,
                view.open_menu == OpenMenu::Shortcuts,
                theme,
                cx.listener(|view, _, _, cx| {
                    view.open_menu = if view.open_menu == OpenMenu::Shortcuts {
                        OpenMenu::None
                    } else {
                        OpenMenu::Shortcuts
                    };
                    cx.notify();
                }),
            ))
            .child(round_button(
                "player-info",
                Icon::Info,
                t("Media info (MPV)"),
                ROUND_BUTTON_SIZE,
                view.info_visible,
                theme,
                cx.listener(|view, _, _, cx| {
                    view.toggle_info();
                    cx.notify();
                }),
            ));
    }

    actions = actions.child(round_button(
        "player-playlist",
        Icon::Playlist,
        t("Playlist"),
        ROUND_BUTTON_SIZE,
        view.playlist_open && view.sidebar_page == SidebarPage::Playlist,
        theme,
        cx.listener(|view, _, _, cx| {
            view.toggle_playlist_sidebar();
            cx.notify();
        }),
    ));

    // Window controls, grouped behind a hairline: they act on the window, not on
    // the playback, and putting them in the same run as the player's own buttons
    // is how a close button gets pressed by accident.
    actions = actions.child(
        div()
            .mx(px(4.0))
            .w(px(1.0))
            .h(px(16.0))
            .flex_none()
            .bg(CHROME_RULE),
    );
    if !compact {
        actions = actions.child(window_button(
            "player-window-minimize",
            Icon::Minimize,
            t("Minimize"),
            |_, window, _| window.minimize_window(),
        ));
    }
    actions = actions
        .child(window_button(
            "player-window-maximize",
            Icon::Maximize,
            t("Maximize or restore"),
            |_, window, _| window.zoom_window(),
        ))
        .child(window_button(
            "player-window-close",
            Icon::Close,
            t("Close"),
            |_, window, _| window.remove_window(),
        ));

    div()
        .id("player-top-bar")
        .absolute()
        .top_0()
        .left_0()
        .right_0()
        .h(px(TOP_BAR_HEIGHT + 26.0))
        .px(px(16.0))
        .pt(px(2.0))
        .pb(px(26.0))
        .flex()
        .flex_row()
        .items_center()
        .gap_2()
        // GTK's three-stop top gradient is visually almost black at the row and
        // transparent at its lower edge. A two-stop gradient in the same range
        // reads the same at these heights and costs one fewer stop per frame.
        .bg(scrim(hsla(0.0, 0.0, 0.0, 0.72), hsla(0.0, 0.0, 0.0, 0.0)))
        .occlude()
        .on_hover(cx.listener(|view, hovering: &bool, _, _| {
            if *hovering {
                view.idle.reveal();
            }
        }))
        .child(back)
        .child(title_block)
        .children(cache_speed.filter(|_| !compact).map(|speed| {
            div()
                .flex()
                .flex_shrink_0()
                .items_center()
                .gap(px(6.0))
                .px(px(8.0))
                .h(px(24.0))
                .rounded(px(6.0))
                .bg(hsla(0.0, 0.0, 0.0, 0.34))
                .text_size(px(11.0))
                .font_family("monospace")
                .text_color(theme.accent)
                .child(icon(Icon::Cache, 13.0, theme.accent))
                .child(SharedString::from(speed))
        }))
        .child(actions)
}

fn format_cache_speed(bytes: i64) -> String {
    if bytes >= 2 * 1024 * 1024 {
        format!("{:.2} MiB/s", bytes as f64 / (1024.0 * 1024.0))
    } else {
        format!("{} KiB/s", bytes.max(0) / 1024)
    }
}

/// The transport and the progress bar, stacked the way IINA lays them out: the
/// button row above the timeline, the timeline on the window edge.
pub(super) fn controls_overlay(
    view: &PlayerView, cx: &mut Context<PlayerView>,
) -> impl IntoElement {
    let theme = view.theme;
    div()
        .id("player-bottom-bar")
        .absolute()
        .left_0()
        .right_0()
        .bottom_0()
        .px(px(16.0))
        .pt(px(30.0))
        .pb(px(12.0))
        .flex()
        .flex_col()
        .gap(px(4.0))
        .bg(scrim(hsla(0.0, 0.0, 0.0, 0.0), hsla(0.0, 0.0, 0.0, 0.84)))
        .occlude()
        .on_hover(cx.listener(|view, hovering: &bool, _, _| {
            if *hovering {
                view.idle.reveal();
            }
        }))
        .child(transport_row(view, cx, theme))
        .child(progress_row(view, cx))
}

/// A cluster of controls on its own soft pill, so the transport reads as one
/// object and the configuration as another.
fn control_group() -> Div {
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(2.0))
        .p(px(3.0))
        .rounded_full()
        .bg(CHROME_GROUP)
}

/// Skip back, previous, play/pause, next, skip forward — then the configuration
/// cluster on the right, as `mpvpage.ui`'s `GtkCenterBox` has them.
pub(super) fn transport_row(
    view: &PlayerView, cx: &mut Context<PlayerView>, theme: Theme,
) -> impl IntoElement {
    let paused = view.state.paused;
    let compact = chrome_is_compact(view);
    let (back_step, forward_step) = view.seek_steps();
    let has_playlist = !view.playlist.is_empty();
    let speed = view.state.speed;

    let mut left = control_group().flex_shrink_0();

    // With no playlist there is no "previous" to go to, so the button restarts
    // the file — what skip-back means in a player that only ever holds one.
    // Narrow windows drop the pair entirely: rewind and forward are here too and
    // the playlist can also be moved from its sidebar.
    if !compact {
        left = left.child(round_button(
            "player-previous",
            Icon::Previous,
            t("Previous"),
            ROUND_BUTTON_SIZE,
            false,
            theme,
            cx.listener(|view, _, _, cx| {
                if view.playlist().is_empty() {
                    view.seek_to(0.0);
                    view.idle.reveal();
                } else {
                    view.navigate_playlist(-1, cx);
                }
                cx.notify();
            }),
        ));
    }

    left = left.child(round_button(
        "player-rewind",
        Icon::Rewind,
        t_fmt("{seconds} s back", &[("seconds", &back_step.to_string())]),
        ROUND_BUTTON_SIZE,
        false,
        theme,
        cx.listener(move |view, _, _, cx| {
            view.seek_back(back_step);
            view.idle.reveal();
            cx.notify();
        }),
    ));

    left = left
        .child(primary_button(
            "player-play-pause",
            if paused { Icon::Play } else { Icon::Pause },
            if paused { t("Play") } else { t("Pause") },
            cx.listener(|view, _, _, cx| {
                view.toggle_pause();
                if !view.state.paused {
                    view.idle.reveal();
                }
                cx.notify();
            }),
        ))
        .child(round_button(
            "player-forward",
            Icon::Forward,
            t_fmt(
                "{seconds} s forward",
                &[("seconds", &forward_step.to_string())],
            ),
            ROUND_BUTTON_SIZE,
            false,
            theme,
            cx.listener(move |view, _, _, cx| {
                view.seek_forward(forward_step);
                view.idle.reveal();
                cx.notify();
            }),
        ));

    if !compact {
        left = left.child(round_button(
            "player-next",
            Icon::Next,
            t("Next"),
            ROUND_BUTTON_SIZE,
            false,
            theme,
            cx.listener(move |view, _, _, cx| {
                if has_playlist {
                    view.navigate_playlist(1, cx);
                }
                cx.notify();
            }),
        ));
    }

    let mut right = control_group().flex_shrink_0();

    // GTK's speed indicator is only shown once the speed is not 1.00x, so the
    // row does not carry a permanent "1.00x" that means nothing.
    if !compact && (speed - 1.0).abs() > 0.001 {
        right = right.child(text_button(
            "player-speed-indicator",
            &format!("{speed:.2}x"),
            t("Playback speed"),
            ROUND_BUTTON_SIZE + 8.0,
            view.open_menu == OpenMenu::Speed,
            theme,
            cx.listener(|view, _, _, cx| {
                view.open_menu = if view.open_menu == OpenMenu::Speed {
                    OpenMenu::None
                } else {
                    OpenMenu::Speed
                };
                cx.notify();
            }),
        ));
    }

    // Audio and subtitles are two menus in a wide window and one combined
    // "Tracks" menu in a narrow one, where two more buttons would not fit. The
    // combined menu is the same panel GTK's `Tracks` entry opened.
    if compact {
        let tracks_open = matches!(
            view.open_menu,
            OpenMenu::Tracks | OpenMenu::AudioTrack | OpenMenu::SubtitleTrack
        );
        right = right.child(round_button(
            "player-tracks",
            Icon::AudioTrack,
            t("Tracks"),
            ROUND_BUTTON_SIZE,
            tracks_open,
            theme,
            cx.listener(|view, _, _, cx| {
                view.open_menu = if view.open_menu == OpenMenu::Tracks {
                    OpenMenu::None
                } else {
                    OpenMenu::Tracks
                };
                cx.notify();
            }),
        ));
    } else {
        right = right
            .child(round_button(
                "player-audio",
                Icon::AudioTrack,
                t("Audio"),
                ROUND_BUTTON_SIZE,
                view.open_menu == OpenMenu::AudioTrack,
                theme,
                cx.listener(|view, _, _, cx| {
                    view.open_menu = if view.open_menu == OpenMenu::AudioTrack {
                        OpenMenu::None
                    } else {
                        OpenMenu::AudioTrack
                    };
                    cx.notify();
                }),
            ))
            .child(round_button(
                "player-subtitle",
                Icon::Subtitle,
                t("Subtitle"),
                ROUND_BUTTON_SIZE,
                view.open_menu == OpenMenu::SubtitleTrack,
                theme,
                cx.listener(|view, _, _, cx| {
                    view.open_menu = if view.open_menu == OpenMenu::SubtitleTrack {
                        OpenMenu::None
                    } else {
                        OpenMenu::SubtitleTrack
                    };
                    cx.notify();
                }),
            ));
    }

    right = right
        .child(round_button(
            "player-volume",
            if view.state.muted {
                Icon::Muted
            } else {
                Icon::Volume
            },
            if view.state.muted {
                t("Unmute")
            } else {
                t("Adjust Volume")
            },
            ROUND_BUTTON_SIZE,
            view.open_menu == OpenMenu::Volume,
            theme,
            cx.listener(|view, _, _, cx| {
                view.open_menu = if view.open_menu == OpenMenu::Volume {
                    OpenMenu::None
                } else {
                    OpenMenu::Volume
                };
                cx.notify();
            }),
        ))
        .child(round_button(
            "player-danmaku",
            Icon::Danmaku,
            t("Danmaku"),
            ROUND_BUTTON_SIZE,
            view.danmaku_enabled,
            theme,
            cx.listener(|view, _, _, cx| {
                view.open_menu = if view.open_menu == OpenMenu::Danmaku {
                    OpenMenu::None
                } else {
                    OpenMenu::Danmaku
                };
                cx.notify();
            }),
        ))
        // The gear and full screen sit behind a hairline: they change the
        // session or the window, not the stream.
        .child(
            div()
                .mx(px(3.0))
                .w(px(1.0))
                .h(px(16.0))
                .flex_none()
                .bg(CHROME_RULE),
        )
        .child(round_button(
            "player-settings",
            Icon::Settings,
            t("Advanced settings"),
            ROUND_BUTTON_SIZE,
            view.playlist_open && view.sidebar_page == SidebarPage::Advanced,
            theme,
            cx.listener(|view, _, _, cx| {
                view.toggle_advanced_settings(cx);
                cx.notify();
            }),
        ))
        .child(round_button(
            "player-fullscreen",
            if view.fullscreen {
                Icon::ExitFullscreen
            } else {
                Icon::Fullscreen
            },
            if view.fullscreen {
                t("Exit Fullscreen")
            } else {
                t("Fullscreen")
            },
            ROUND_BUTTON_SIZE,
            false,
            theme,
            cx.listener(|view, _, window, cx| {
                view.toggle_fullscreen(window);
                // The platform applies the request asynchronously (and silently
                // does nothing if the compositor refuses it), so the local flag is
                // refreshed from the window rather than assumed.
                view.sync_fullscreen(window);
                cx.notify();
            }),
        ));

    div()
        .flex()
        .flex_row()
        .items_center()
        .w_full()
        .gap_3()
        .child(left)
        .child(div().flex_1())
        .child(right)
}

/// `0:00 ——— 0:00`, the way GTK's `video_scale` row reads.
pub(super) fn progress_row(view: &PlayerView, cx: &mut Context<PlayerView>) -> impl IntoElement {
    let (position, duration) = view
        .time_label()
        .unwrap_or_else(|| ("0:00".to_string(), "0:00".to_string()));

    div()
        .flex()
        .flex_row()
        .items_center()
        .gap_2()
        .w_full()
        .px(px(4.0))
        .child(time_label(position, true))
        .child(seek_bar(view, cx))
        .child(time_label(duration, false))
}

/// One end of the timeline.
///
/// `strong` marks the elapsed time, which is what the eye checks while watching;
/// the total is reference information and is dimmed.
pub(super) fn time_label(text: String, strong: bool) -> impl IntoElement {
    div()
        .flex_shrink_0()
        // Tabular figures, as GTK's `font-features="tnum=1"` asked for: without
        // them the label jitters as the digits change.
        .font_family("monospace")
        .text_size(px(11.0))
        .text_color(if strong {
            CHROME_TEXT
        } else {
            CHROME_TEXT_MUTED
        })
        .child(SharedString::from(text))
}

/// The timeline: buffered fill, played fill, chapter ticks, and drag seeking.
pub(super) fn seek_bar(view: &PlayerView, cx: &mut Context<PlayerView>) -> impl IntoElement {
    let track = CHROME_RULE;
    let fill = view.theme.accent;

    let mut bar = div()
        .relative()
        .h(px(3.0))
        .w_full()
        .rounded_full()
        .bg(track);

    // Chapter markers, drawn only when a list is supplied: nothing populates it
    // today (`tsukimi-mpv` does not observe `chapter-list`), so the bar looks the
    // same whether or not chapters exist. See the module docs.
    if let Some(duration) = view.state.duration.filter(|duration| *duration > 0.0) {
        for start in &view.chapters {
            let fraction = (start / duration).clamp(0.0, 1.0) as f32;
            if !(0.001..0.999).contains(&fraction) {
                continue;
            }
            bar = bar.child(
                div()
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .left(gpui::relative(fraction))
                    .w(px(2.0))
                    .bg(hsla(0.0, 0.0, 1.0, 0.85)),
            );
        }
    }

    let played = view.display_progress();
    let buffered = view.state.buffered_progress();
    if buffered > 0.0 {
        bar = bar.child(
            div()
                .absolute()
                .left_0()
                .top_0()
                .bottom_0()
                .w(gpui::relative(buffered as f32))
                .rounded_full()
                .bg(hsla(0.0, 0.0, 1.0, 0.34)),
        );
    }
    if played > 0.0 {
        bar = bar.child(
            div()
                .absolute()
                .left_0()
                .top_0()
                .bottom_0()
                .w(gpui::relative(played as f32))
                .rounded_full()
                .bg(fill),
        );
    }

    // The scrub handle, as `VideoScale`'s own knob draws attention to the point
    // being seeked to.
    bar = bar.child(
        div()
            .absolute()
            .top(px(-3.5))
            .left(gpui::relative(played as f32))
            .size(px(10.0))
            .rounded_full()
            .bg(fill),
    );

    let seekable = view.state.seekable;
    let track_element = if seekable {
        bar.cursor_pointer()
            .on_mouse_down(
                gpui::MouseButton::Left,
                cx.listener(|view, event: &gpui::MouseDownEvent, _, cx| {
                    let fraction = seek_fraction_from(event.position, view.seek_bar_bounds);
                    view.scrubbing = Some(fraction);
                    view.idle.reveal();
                    cx.notify();
                }),
            )
            .on_mouse_move(cx.listener(|view, event: &gpui::MouseMoveEvent, _, cx| {
                if view.scrubbing.is_none() || event.pressed_button != Some(gpui::MouseButton::Left)
                {
                    return;
                }
                let fraction = seek_fraction_from(event.position, view.seek_bar_bounds);
                view.scrubbing = Some(fraction);
                cx.notify();
            }))
            .on_mouse_up(
                gpui::MouseButton::Left,
                cx.listener(|view, _: &gpui::MouseUpEvent, _, cx| {
                    if let Some(fraction) = view.scrubbing.take() {
                        view.seek_fraction(fraction);
                    }
                    cx.notify();
                }),
            )
            .on_mouse_up_out(
                gpui::MouseButton::Left,
                cx.listener(|view, _: &gpui::MouseUpEvent, _, cx| {
                    // A drag that ends outside the bar must still seek; dropping
                    // the gesture would leave the playhead where the press was.
                    if let Some(fraction) = view.scrubbing.take() {
                        view.seek_fraction(fraction);
                    }
                    cx.notify();
                }),
            )
    } else {
        bar
    };

    // The bar's own laid-out rectangle is what a press is measured against;
    // `video_bounds` is the picture's letterboxed rectangle, which is a different
    // rectangle whenever the picture does not fill the window. `prepaint` reports
    // the child's bounds, so the wrapper is a measuring device, not a container.
    let this = cx.weak_entity();
    div()
        .flex_1()
        .min_w(px(0.0))
        .h(px(18.0))
        .flex()
        .items_center()
        .on_children_prepainted(move |bounds: Vec<Bounds<Pixels>>, _, cx| {
            let Some(bounds) = bounds.first().copied() else {
                return;
            };
            this.update(cx, |view, _| view.seek_bar_bounds = bounds)
                .ok();
        })
        .id("player-seek-bar")
        .child(div().w_full().child(track_element))
}

/// Pointer x as a fraction of the bar's width, clamped.
pub(super) fn seek_fraction_from(position: gpui::Point<Pixels>, bounds: Bounds<Pixels>) -> f64 {
    let width = f32::from(bounds.size.width);
    if width <= 0.0 {
        return 0.0;
    }
    let offset = f32::from(position.x - bounds.origin.x);
    f64::from((offset / width).clamp(0.0, 1.0))
}

fn window_button(
    key: &'static str, kind: Icon, label: impl Into<SharedString>,
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    div()
        .id(key)
        .size(px(30.0))
        .flex()
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .rounded_full()
        .cursor_pointer()
        .hover(|style| style.bg(CHROME_HOVER))
        .aria_label(label.into())
        .child(icon(kind, 14.0, CHROME_TEXT))
        .on_click(on_click)
}

/// A square, round icon button in the chrome.
///
/// `active` marks a control whose panel is open (or whose feature is on), which
/// is how GTK's `GtkToggleButton` reads: filled accent, not just a hover tint.
/// Private: the icon type it accepts is private to this module, and every caller
/// is one of the chrome builders above.
fn round_button(
    key: &'static str, kind: Icon, label: impl Into<SharedString>, size: f32, active: bool,
    theme: Theme, on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let color = if active { theme.on_accent } else { CHROME_TEXT };
    let selector = format!("player-control:{key}");
    div()
        .id(SharedString::from(selector.clone()))
        .debug_selector(move || selector)
        .flex()
        .items_center()
        .justify_center()
        .size(px(size))
        .flex_shrink_0()
        .rounded_full()
        .cursor_pointer()
        .when(active, |button| button.bg(theme.accent))
        .when(!active, |button| {
            button.hover(move |style| style.bg(CHROME_HOVER))
        })
        .aria_label(label.into())
        .child(icon(kind, if size >= 40.0 { 19.0 } else { 15.0 }, color))
        .on_click(on_click)
}

/// Play/pause: the one control that is larger than the rest and sits on its own
/// surface, so a hand can find it without looking.
fn primary_button(
    key: &'static str, kind: Icon, label: impl Into<SharedString>,
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let selector = format!("player-control:{key}");
    div()
        .id(SharedString::from(selector.clone()))
        .debug_selector(move || selector)
        .flex()
        .items_center()
        .justify_center()
        .size(px(PLAY_BUTTON_SIZE))
        .flex_shrink_0()
        .mx(px(2.0))
        .rounded_full()
        .bg(CHROME_PRIMARY)
        .cursor_pointer()
        .hover(|style| style.bg(CHROME_HOVER))
        .aria_label(label.into())
        .child(icon(kind, 20.0, CHROME_TEXT))
        .on_click(on_click)
}

fn text_button(
    key: &'static str, text: &str, label: impl Into<SharedString>, size: f32, active: bool,
    theme: Theme, on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    div()
        .id(SharedString::from(format!("player-control:{key}")))
        .flex()
        .items_center()
        .justify_center()
        .size(px(size))
        .flex_shrink_0()
        .rounded_full()
        .cursor_pointer()
        .text_size(px(12.0))
        .text_color(if active { theme.on_accent } else { CHROME_TEXT })
        .when(active, |button| button.bg(theme.accent))
        .when(!active, |button| {
            button.hover(|style| style.bg(CHROME_HOVER))
        })
        .aria_label(label.into())
        .child(SharedString::from(text.to_string()))
        .on_click(on_click)
}

pub(super) fn tab_icon(page: SidebarPage) -> impl IntoElement {
    icon(
        if page == SidebarPage::Playlist {
            Icon::Playlist
        } else {
            Icon::Settings
        },
        16.,
        rgb(0xeaeaea).into(),
    )
}
