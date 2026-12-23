//! Coverage for the property table and the legacy mappings.
//!
//! These run against a real libmpv (the crate's other player tests do too), so a
//! property name or an incompatible read format fails here instead of showing up
//! as an `Unavailable` row.

use super::*;
use gpui::AppContext as _;
use tsukimi_mpv::MpvOptions;

#[test]
fn every_advanced_property_is_readable_with_its_declared_type() {
    let player = MpvPlayer::new(MpvOptions::audio_only()).expect("local libmpv starts");
    for spec in ADVANCED_PROPERTIES {
        let read = player.property(spec.name, spec.kind);
        assert!(
            read.is_ok(),
            "{} could not be read as {:?}: {:?}",
            spec.name,
            spec.kind,
            read.err()
        );
    }
    assert!(
        player
            .property("deinterlace", PropertyValueType::Str)
            .is_ok(),
        "the deinterlace switch has no readable property"
    );
    assert!(
        player
            .property("panscan", PropertyValueType::Double)
            .is_ok(),
        "the aspect combo has no readable panscan"
    );
}

#[test]
fn the_delay_rows_edit_milliseconds_and_write_seconds() {
    let delay = advanced_spec("sub-delay").expect("sub-delay row");
    assert_eq!(delay.scale, 1000.0);
    assert_eq!(delay.step, 50.0);
    assert_eq!(delay.min, -10_000.0);
    assert_eq!(delay.max, 10_000.0);
    assert!(matches!(
        property_for(delay, 250.0),
        PropertyValue::Double(seconds) if (seconds - 0.25).abs() < f64::EPSILON
    ));

    let audio = advanced_spec("audio-delay").expect("audio-delay row");
    assert!(matches!(
        property_for(audio, -1_500.0),
        PropertyValue::Double(seconds) if (seconds + 1.5).abs() < f64::EPSILON
    ));
}

#[test]
fn the_bound_persisted_rows_match_the_legacy_bindings() {
    let bound: Vec<&str> = ADVANCED_PROPERTIES
        .iter()
        .filter(|spec| spec.persisted.is_some())
        .map(|spec| spec.name)
        .collect();
    assert_eq!(
        bound,
        [
            "sub-pos",
            "sub-font-size",
            "sub-scale",
            "sub-border-size",
            "sub-shadow-offset",
        ],
        "only the rows GTK bound should write settings"
    );

    let original = AdvancedUi::default();
    assert_eq!(original.subtitle.justify, 1);
    assert_eq!(original.subtitle.border_style, 0);
    assert_eq!(
        original.video.hwdec, 1,
        "default hardware decoding is auto-safe"
    );
    assert_eq!(original.video.cache_size, 100);
    assert_eq!(original.video.cache_time, 300);
}

#[test]
fn the_hwdec_choices_are_the_three_the_legacy_page_listed() {
    // `Hwdec` maps 2 to `vaapi-copy` in options; the page must show the value
    // mpv is actually given, not the old `vaapi` label.
    assert_eq!(Hwdec::No.value(), 0);
    assert_eq!(Hwdec::AutoSafe.value(), 1);
    assert_eq!(Hwdec::Vaapi.value(), 2);
    assert_eq!(Hwdec::from(2), Hwdec::Vaapi);
}

#[test]
fn a_stored_unconfigured_no_still_opens_on_auto_safe() {
    let mut settings = Settings::default();
    settings.video.hwdec = Hwdec::No;
    settings.video.hwdec_configured = false;
    let mut ui = AdvancedUi::default();
    ui.sync_from_settings(&settings);
    assert_eq!(ui.video.hwdec, 1);

    settings.video.hwdec_configured = true;
    ui.sync_from_settings(&settings);
    assert_eq!(ui.video.hwdec, 0);
}

#[test]
fn a_legacy_inverted_stereo_value_opens_as_stereo_instead_of_lying() {
    // GTK's combo could store `4`; this schema has no such mode and mpv options
    // never restored the `af=pan` filter, so the page shows the stereo mode the
    // audio actually gets rather than a remembered "Invert" that does nothing.
    let mut settings = Settings::default();
    settings.video.audio_channel = AudioChannel::Unrecognized(4);
    let mut ui = AdvancedUi::default();
    ui.sync_from_settings(&settings);
    assert_eq!(ui.video.audio_channel, 3);
}

#[test]
fn colours_convert_to_mpvs_exact_argb_hex() {
    assert_eq!(mpv_color("rgb(255,0,0)", (0, 0, 0, 0)), "#FFFF0000");
    assert_eq!(
        mpv_color("rgba(0,0,0,0)", (255, 255, 255, 255)),
        "#00000000"
    );
    assert_eq!(
        mpv_color("not a colour", (1, 2, 3, 4)),
        "#04010203",
        "a malformed stored colour falls back to a valid colour, not a rejected property"
    );
}

#[test]
fn the_number_formatting_matches_the_legacy_spin_rows() {
    assert_eq!(widgets::format_value(1.0, 2), "1.00");
    assert_eq!(widgets::format_value(85.0, 0), "85");
    assert_eq!(widgets::format_value(0.25, 2), "0.25");
}

#[test]
fn pending_and_unavailable_are_distinct_states() {
    let mut view = PlayerView::failed(
        "x",
        crate::theme::Theme::for_mode(crate::theme::Mode::Dark),
        DanmakuStyle::default(),
    );
    assert_eq!(
        view.advanced_display("brightness"),
        NumericState::Pending,
        "no read yet is pending, not unavailable"
    );
    view.advanced_properties
        .insert("brightness", Err("nope".to_string()));
    assert_eq!(
        view.advanced_display("brightness"),
        NumericState::Unavailable
    );
}

/// The whole page — every group, every expander open, one inline choice list and
/// the colour palettes — paints at the sidebar's width.
///
/// A panic while laying out the page would take the window down on the first
/// click of the Advanced tab, and that is exactly what a state-only test cannot
/// see.
#[gpui::test]
fn the_page_paints_with_every_group_and_expander_open(cx: &mut gpui::TestAppContext) {
    use gpui::{
        AppContext as _,
        ParentElement as _,
        Render,
        Styled as _,
        VisualTestContext,
        div,
        px,
    };

    struct Host {
        view: gpui::Entity<PlayerView>,
    }

    impl Render for Host {
        fn render(
            &mut self, _window: &mut gpui::Window, _cx: &mut gpui::Context<Self>,
        ) -> impl IntoElement {
            div()
                .w(px(470.0))
                .h(px(1_200.0))
                .flex()
                .bg(gpui::rgb(0x060606))
                .child(self.view.clone())
        }
    }

    let theme = crate::theme::Theme::for_mode(crate::theme::Mode::Dark);
    let view = cx.update(|cx| {
        cx.new(|_cx| {
            let mut view = PlayerView::failed("x", theme, DanmakuStyle::default());
            view.set_playlist_open(true);
            view.sidebar_page = SidebarPage::Advanced;
            view.advanced_ui.expanded = Expanded {
                subtitle_layout: true,
                subtitle_color: true,
                subtitle_offset: true,
                video_color: true,
                video_deband: true,
            };
            view.advanced_ui.open_choice = Some("audio-channel");
            view.advanced_ui.font_picker_open = true;
            view.advanced_ui.fonts = Some(vec![
                gpui::SharedString::from("Noto Sans"),
                gpui::SharedString::from(
                    "A Very Long Subtitle Font Family Name That Must Truncate In The Sidebar",
                ),
            ]);
            view.advanced_ui.editing_color = Some(ColorSlot::Background);
            view
        })
    });
    let window = cx.add_window(|_, _cx| Host { view: view.clone() });
    let mut visual = VisualTestContext::from_window(window.into(), cx);
    visual.run_until_parked();
    let painted = visual.update(|window, cx| {
        window.refresh();
        cx.refresh_windows();
        window.painted_quads().len()
    });
    assert!(painted > 0, "the advanced page must paint");
}

/// A read-back cannot replace a row the user edited while it was in flight, but
/// it still fills in every row the user did not touch.
#[test]
fn a_slow_read_does_not_overwrite_a_fresh_edit() {
    let mut view = PlayerView::failed(
        "x",
        crate::theme::Theme::for_mode(crate::theme::Mode::Dark),
        DanmakuStyle::default(),
    );
    view.advanced_properties
        .insert("brightness", Ok(PropertyValueOut::Double(1.0)));
    let serials = view.advanced_ui.write_serials.clone();

    // The user steps brightness after the read started.
    view.advanced_ui.mark_written("brightness");

    let mut values = HashMap::new();
    values.insert("brightness", Ok(PropertyValueOut::Double(9.0)));
    values.insert("hue", Ok(PropertyValueOut::Double(5.0)));
    let snapshot = AdvancedSnapshot {
        values,
        deinterlace: Some(true),
        panscan_crop: Some(false),
    };
    let generation = view.advanced_ui.media_generation;
    view.apply_advanced_snapshot(snapshot, &serials, generation);

    assert_eq!(
        view.advanced_properties["brightness"].as_ref().unwrap(),
        &PropertyValueOut::Double(1.0),
        "the edit must survive the older read"
    );
    assert_eq!(
        view.advanced_properties["hue"].as_ref().unwrap(),
        &PropertyValueOut::Double(5.0),
        "untouched rows still take the read"
    );
    assert_eq!(view.advanced_ui.video.deinterlace, Some(true));
    assert_eq!(view.advanced_ui.video.panscan_crop, Some(false));
}

/// A read started for the previous file is dropped whole when the next file is
/// loaded, and it does not clear the in-flight flag owned by the new read.
#[test]
fn a_read_from_the_previous_file_cannot_describe_the_new_one() {
    let mut view = PlayerView::failed(
        "x",
        crate::theme::Theme::for_mode(crate::theme::Mode::Dark),
        DanmakuStyle::default(),
    );
    view.advanced_ui.read_in_flight = true;
    let serials = view.advanced_ui.write_serials.clone();
    let stale = view.advanced_ui.media_generation;

    // The host opens the next episode while that read is still travelling.
    view.advanced_ui.invalidate_read();
    view.advanced_ui.read_in_flight = true;

    let mut values = HashMap::new();
    values.insert("brightness", Ok(PropertyValueOut::Double(9.0)));
    let snapshot = AdvancedSnapshot {
        values,
        deinterlace: Some(true),
        panscan_crop: Some(true),
    };
    view.apply_advanced_snapshot(snapshot, &serials, stale);

    assert!(
        view.advanced_properties.is_empty(),
        "the old file's rows must not appear on the new one"
    );
    assert_eq!(view.advanced_ui.video.deinterlace, None);
    assert_eq!(view.advanced_ui.video.panscan_crop, None);
    assert!(
        view.advanced_ui.read_in_flight,
        "a stale read must not release the new file's in-flight slot"
    );
}

/// The gear in the player's bottom bar is the entry point the tab and the
/// right-click menu already had; it must open the page *and* start the
/// background read, or every row paints `Pending` forever.
#[gpui::test]
fn the_gear_button_opens_advanced_settings_with_a_background_read(cx: &mut gpui::TestAppContext) {
    use std::sync::Arc;

    use gpui::{
        AppContext as _,
        ParentElement as _,
        Render,
        Styled as _,
        VisualTestContext,
        div,
    };

    struct Host {
        view: gpui::Entity<PlayerView>,
    }

    impl Render for Host {
        fn render(
            &mut self, _window: &mut gpui::Window, _cx: &mut gpui::Context<Self>,
        ) -> impl IntoElement {
            div().size_full().child(self.view.clone())
        }
    }

    let player = Arc::new(MpvPlayer::new(MpvOptions::audio_only()).expect("local libmpv starts"));
    let theme = crate::theme::Theme::for_mode(crate::theme::Mode::Dark);
    let view = cx.update(|cx| {
        cx.new(|_cx| PlayerView::new(Arc::clone(&player), theme, DanmakuStyle::default()))
    });
    let window = cx.add_window(|_, _cx| Host { view: view.clone() });
    let mut visual = VisualTestContext::from_window(window.into(), cx);
    visual.run_until_parked();
    visual.update(|window, cx| {
        window.refresh();
        cx.refresh_windows();
    });
    let bounds = visual
        .debug_bounds("player-control:player-settings")
        .expect("the gear button is laid out");
    visual.simulate_click(bounds.center(), gpui::Modifiers::none());
    visual.run_until_parked();

    cx.update(|cx| {
        let view = view.read(cx);
        assert!(view.is_playlist_open(), "the gear opens the sidebar");
        assert_eq!(view.sidebar_page, SidebarPage::Advanced);
        assert!(
            view.advanced_ui.read_in_flight
                || view.advanced_display("brightness") != NumericState::Pending,
            "opening from the gear must start the page's background read"
        );
    });
}

/// A rejected write must not update the row or the settings file: the page would
/// otherwise show a state the player never accepted.
#[gpui::test]
fn rejected_switch_and_step_writes_leave_the_row_and_settings_alone(cx: &mut gpui::TestAppContext) {
    let settings = SettingsHandle::new(Settings::default(), "/nonexistent/tsukimi/settings.toml");
    let view = cx.update(|cx| {
        cx.new(|_cx| {
            let mut view = PlayerView::failed(
                "x",
                crate::theme::Theme::for_mode(crate::theme::Mode::Dark),
                DanmakuStyle::default(),
            );
            view.set_settings_handle(settings.clone());
            view
        })
    });
    view.update(cx, |view, cx| {
        let before = settings.settings();
        view.advanced_step(Step::CacheSize, true, cx);
        view.advanced_step(Step::CacheTime, true, cx);
        view.advanced_toggle(Toggle::Deband(true), cx);
        view.advanced_toggle(Toggle::Deinterlace(true), cx);
        view.advanced_choose(ChoiceKey::Hwdec, 0, cx);
        view.advanced_choose(ChoiceKey::Aspect, 1, cx);
        view.advanced_choose(ChoiceKey::Upscale, 2, cx);
        view.advanced_choose(ChoiceKey::BorderStyle, 2, cx);

        assert_eq!(view.advanced_ui.video.cache_size, before.video.cache_size);
        assert_eq!(view.advanced_ui.video.cache_time, before.video.cache_time);
        assert!(!view.advanced_ui.video.deband);
        assert_eq!(view.advanced_ui.video.deinterlace, None);
        assert_eq!(view.advanced_ui.video.hwdec, 1);
        assert_eq!(view.advanced_ui.video.panscan_crop, None);
        assert_eq!(view.advanced_ui.video.scale, 0);
        assert_eq!(view.advanced_ui.subtitle.border_style, 0);

        let after = settings.settings();
        assert_eq!(after.video.cache_size, before.video.cache_size);
        assert_eq!(after.video.cache_time, before.video.cache_time);
        assert_eq!(after.video.deband, before.video.deband);
        assert_eq!(after.video.hwdec, before.video.hwdec);
        assert_eq!(after.video.audio_channel, before.video.audio_channel);
        assert_eq!(after.video.scale, before.video.scale);
        assert_eq!(after.subtitle.border_style, before.subtitle.border_style);
    });
}

#[gpui::test]
fn the_end_action_radios_change_what_happens_at_eof(cx: &mut gpui::TestAppContext) {
    let view = cx.update(|cx| {
        cx.new(|_cx| {
            PlayerView::failed(
                "x",
                crate::theme::Theme::for_mode(crate::theme::Mode::Dark),
                DanmakuStyle::default(),
            )
        })
    });
    for (index, expected) in [
        (1, ActionAfterVideoEnd::Loop),
        (2, ActionAfterVideoEnd::Stop),
        (0, ActionAfterVideoEnd::PlayNext),
    ] {
        view.update(cx, |view, cx| {
            view.advanced_choose(ChoiceKey::EndAction, index, cx);
            assert_eq!(view.end_action, expected);
        });
    }
}

#[gpui::test]
fn the_deinterlace_switch_turns_off_as_well_as_on(cx: &mut gpui::TestAppContext) {
    use std::sync::Arc;

    let player = Arc::new(MpvPlayer::new(MpvOptions::audio_only()).expect("local libmpv starts"));
    let view = cx.update(|cx| {
        cx.new(|_cx| {
            PlayerView::new(
                Arc::clone(&player),
                crate::theme::Theme::for_mode(crate::theme::Mode::Dark),
                DanmakuStyle::default(),
            )
        })
    });
    view.update(cx, |view, cx| {
        view.advanced_toggle(Toggle::Deinterlace(true), cx);
        assert_eq!(view.advanced_ui.video.deinterlace, Some(true));
        view.advanced_toggle(Toggle::Deinterlace(false), cx);
        assert_eq!(
            view.advanced_ui.video.deinterlace,
            Some(false),
            "the legacy page could only switch it on; this one must switch it off too"
        );
    });
}

#[gpui::test]
fn expanders_and_inline_choices_keep_their_own_state(cx: &mut gpui::TestAppContext) {
    let view = cx.update(|cx| {
        cx.new(|_cx| {
            PlayerView::failed(
                "x",
                crate::theme::Theme::for_mode(crate::theme::Mode::Dark),
                DanmakuStyle::default(),
            )
        })
    });
    view.update(cx, |view, _cx| {
        view.advanced_toggle_expander(Expander::SubtitleColor);
        assert!(view.advanced_ui.expanded.subtitle_color);
        view.advanced_toggle_expander(Expander::VideoColor);
        assert!(view.advanced_ui.expanded.video_color);
        assert!(
            view.advanced_ui.expanded.subtitle_color,
            "expanders are independent"
        );

        view.advanced_toggle_choice("audio-channel");
        assert_eq!(view.advanced_ui.open_choice, Some("audio-channel"));
        view.advanced_toggle_choice("video-upscale");
        assert_eq!(
            view.advanced_ui.open_choice,
            Some("video-upscale"),
            "only one inline list is open at a time"
        );
        view.advanced_toggle_choice("video-upscale");
        assert_eq!(view.advanced_ui.open_choice, None);

        view.advanced_toggle_expander(Expander::SubtitleColor);
        assert!(!view.advanced_ui.expanded.subtitle_color);
    });
}

#[gpui::test]
fn the_bold_and_italic_rows_toggle_both_ways(cx: &mut gpui::TestAppContext) {
    use std::sync::Arc;

    let player = Arc::new(MpvPlayer::new(MpvOptions::audio_only()).expect("local libmpv starts"));
    let view = cx.update(|cx| {
        cx.new(|_cx| {
            PlayerView::new(
                Arc::clone(&player),
                crate::theme::Theme::for_mode(crate::theme::Mode::Dark),
                DanmakuStyle::default(),
            )
        })
    });
    view.update(cx, |view, cx| {
        view.advanced_toggle(Toggle::SubtitleBold(true), cx);
        view.advanced_toggle(Toggle::SubtitleItalic(true), cx);
        assert!(view.advanced_ui.subtitle.bold);
        assert!(view.advanced_ui.subtitle.italic);
        view.advanced_clear(Clear::SubtitleLayout, cx);
        assert!(!view.advanced_ui.subtitle.bold);
        assert!(!view.advanced_ui.subtitle.italic);
        assert_eq!(view.advanced_ui.subtitle.justify, 1);
        assert_eq!(view.advanced_ui.subtitle.border_style, 0);
    });
}

/// The rows that are not in `ADVANCED_PROPERTIES` also reach real mpv: the
/// aspect combo, the deinterlace switch and the cache pair.
#[test]
fn the_non_table_rows_accept_the_pages_writes() {
    use std::sync::Arc;

    let player = Arc::new(MpvPlayer::new(MpvOptions::audio_only()).expect("local libmpv starts"));
    let mut view = PlayerView::new(
        Arc::clone(&player),
        crate::theme::Theme::for_mode(crate::theme::Mode::Dark),
        DanmakuStyle::default(),
    );

    view.write_double("panscan", 1.0)
        .expect("panscan is writable");
    assert_eq!(
        player
            .property("panscan", PropertyValueType::Double)
            .expect("panscan reads")
            .as_f64(),
        Some(1.0),
        "Crop must be real, not just a highlighted row"
    );

    view.write_advanced_text("deinterlace", "yes")
        .expect("deinterlace turns on");
    assert_eq!(
        player
            .property("deinterlace", PropertyValueType::Str)
            .expect("deinterlace reads")
            .as_str(),
        Some("yes")
    );
    view.write_advanced_text("deinterlace", "no")
        .expect("deinterlace turns off");
    assert_eq!(
        player
            .property("deinterlace", PropertyValueType::Str)
            .expect("deinterlace reads")
            .as_str(),
        Some("no")
    );

    view.write_advanced_text("demuxer-max-bytes", "120MiB")
        .expect("the cache size write is accepted");
    view.write_double("cache-secs", 120.0)
        .expect("the cache time write is accepted");
    assert_eq!(
        player
            .property("cache-secs", PropertyValueType::Double)
            .expect("cache-secs reads")
            .as_f64(),
        Some(120.0)
    );
}

#[test]
fn the_round_buttons_go_flat_at_each_rows_bounds() {
    let view = PlayerView::failed(
        "x",
        crate::theme::Theme::for_mode(crate::theme::Mode::Dark),
        DanmakuStyle::default(),
    );
    assert_eq!(
        view.advanced_at_bounds("sub-pos", 1.0),
        (true, false),
        "Position cannot go below 1"
    );
    assert_eq!(
        view.advanced_at_bounds("sub-pos", 150.0),
        (false, true),
        "Position cannot go above 150"
    );
    assert_eq!(view.advanced_at_bounds("sub-pos", 75.0), (false, false));
    assert_eq!(
        view.advanced_at_bounds("sub-delay", -10_000.0),
        (true, false),
        "the millisecond floor disables the minus button"
    );
    assert_eq!(
        view.advanced_at_bounds("sub-delay", 10_000.0),
        (false, true)
    );
}

#[test]
fn colours_keep_every_0_to_255_component_and_accept_fractional_alpha() {
    assert_eq!(css_channels("rgb(1,2,3)"), [1, 2, 3, 255]);
    assert_eq!(css_channels("rgba(255,0,128,0)"), [255, 0, 128, 0]);
    assert_eq!(
        css_channels("rgba(255,0,128,0.5)"),
        [255, 0, 128, 128],
        "the GTK build saved alpha as a 0.0-1.0 fraction"
    );
    assert_eq!(css_channels("rgba(1,2,3,128)"), [1, 2, 3, 128]);

    assert_eq!(css_from_channels([1, 2, 3, 255]), "rgb(1,2,3)");
    assert_eq!(css_from_channels([1, 2, 3, 0]), "rgba(1,2,3,0)");
    assert_eq!(
        css_from_channels([255, 255, 255, 128]),
        "rgba(255,255,255,128)"
    );

    let (r, g, b, a) = parse_css_color("rgba(10,20,30,128)").expect("strict RGBA parses");
    assert_eq!((r, g, b, a), (10, 20, 30, 128));
    assert_eq!(mpv_color("rgba(10,20,30,128)", (0, 0, 0, 0)), "#800A141E");

    assert!(parse_css_color("rgb(256,0,0)").is_none());
    assert!(parse_css_color("rgba(0,0,0,256)").is_none());
}

#[gpui::test]
fn the_font_picker_loads_the_text_systems_families_once(cx: &mut gpui::TestAppContext) {
    let view = cx.update(|cx| {
        cx.new(|_cx| {
            PlayerView::failed(
                "x",
                crate::theme::Theme::for_mode(crate::theme::Mode::Dark),
                DanmakuStyle::default(),
            )
        })
    });
    view.update(cx, |view, cx| {
        assert!(!view.advanced_ui.font_picker_open);
        view.advanced_toggle_font_picker(cx);
        assert!(view.advanced_ui.font_picker_open);
        assert!(
            view.advanced_ui.fonts.is_some(),
            "opening the picker asks the text system for its families"
        );

        // Closing and reopening must keep the cache rather than enumerate again.
        view.advanced_toggle_font_picker(cx);
        let sentinel = gpui::SharedString::from("Cached Sentry");
        view.advanced_ui.fonts = Some(vec![sentinel.clone()]);
        view.advanced_toggle_font_picker(cx);
        assert_eq!(
            view.advanced_ui
                .fonts
                .as_ref()
                .and_then(|fonts| fonts.first()),
            Some(&sentinel),
            "a reopened picker reuses its cached list"
        );
    });
}

#[gpui::test]
fn a_chosen_font_reaches_mpv_and_the_settings_and_reset_clears_both(cx: &mut gpui::TestAppContext) {
    use std::sync::Arc;

    let player = Arc::new(MpvPlayer::new(MpvOptions::audio_only()).expect("local libmpv starts"));
    let settings = SettingsHandle::new(Settings::default(), "/nonexistent/tsukimi/settings.toml");
    let view = cx.update(|cx| {
        cx.new(|_cx| {
            let mut view = PlayerView::new(
                Arc::clone(&player),
                crate::theme::Theme::for_mode(crate::theme::Mode::Dark),
                DanmakuStyle::default(),
            );
            view.set_settings_handle(settings.clone());
            view
        })
    });
    view.update(cx, |view, cx| {
        view.set_subtitle_font("Noto Sans", cx);
        assert_eq!(view.advanced_ui.subtitle.font, "Noto Sans");
        assert_eq!(
            player
                .property("sub-font", PropertyValueType::Str)
                .expect("sub-font reads")
                .as_str(),
            Some("Noto Sans")
        );
        assert_eq!(settings.settings().subtitle.font, "Noto Sans");

        view.advanced_clear(Clear::SubtitleLayout, cx);
        assert_eq!(view.advanced_ui.subtitle.font, "");
        assert_eq!(
            player
                .property("sub-font", PropertyValueType::Str)
                .expect("sub-font reads")
                .as_str(),
            Some(""),
            "the brush reset must clear the family on the running player too"
        );
        assert_eq!(settings.settings().subtitle.font, "");
    });
}

#[gpui::test]
fn a_rejected_font_or_colour_write_leaves_the_row_alone(cx: &mut gpui::TestAppContext) {
    let view = cx.update(|cx| {
        cx.new(|_cx| {
            PlayerView::failed(
                "x",
                crate::theme::Theme::for_mode(crate::theme::Mode::Dark),
                DanmakuStyle::default(),
            )
        })
    });
    view.update(cx, |view, cx| {
        let font = view.advanced_ui.subtitle.font.clone();
        let colour = view.advanced_ui.subtitle.text_color.clone();
        view.set_subtitle_font("Noto Sans", cx);
        view.set_color(ColorSlot::Text, "rgb(1,2,3)", cx);
        assert_eq!(
            view.advanced_ui.subtitle.font, font,
            "a failed property write must not be shown as success"
        );
        assert_eq!(view.advanced_ui.subtitle.text_color, colour);
    });
}

#[gpui::test]
fn rgba_steppers_write_every_component_and_the_reset_restores_the_defaults(
    cx: &mut gpui::TestAppContext,
) {
    use std::sync::Arc;

    let player = Arc::new(MpvPlayer::new(MpvOptions::audio_only()).expect("local libmpv starts"));
    let settings = SettingsHandle::new(Settings::default(), "/nonexistent/tsukimi/settings.toml");
    let view = cx.update(|cx| {
        cx.new(|_cx| {
            let mut view = PlayerView::new(
                Arc::clone(&player),
                crate::theme::Theme::for_mode(crate::theme::Mode::Dark),
                DanmakuStyle::default(),
            );
            view.set_settings_handle(settings.clone());
            view
        })
    });
    view.update(cx, |view, cx| {
        // Green 255 -> 254, alpha stays opaque, so the CSS is still `rgb()`.
        view.set_color_channel(ColorSlot::Text, 1, -1, cx);
        assert_eq!(view.advanced_ui.subtitle.text_color, "rgb(255,254,255)");
        assert_eq!(settings.settings().subtitle.text_color, "rgb(255,254,255)");
        // libmpv stores colours in ARGB and reports exactly what it was given:
        // the #AARRGGBB write keeps 254 as FE, where a normalised `r/g/b/a`
        // value would round the last step away.
        assert_eq!(
            player
                .property("sub-color", PropertyValueType::Str)
                .expect("sub-color reads")
                .as_str(),
            Some("#FFFFFEFF")
        );

        // Background starts fully transparent; walk alpha 1 -> 128 -> 255 and
        // check each exact ARGB value and the CSS form that is persisted.
        view.set_color_channel(ColorSlot::Background, 3, 1, cx);
        let one = css_from_channels([0, 0, 0, 1]);
        assert_eq!(view.advanced_ui.subtitle.background_color, one);
        assert_eq!(settings.settings().subtitle.background_color, one);
        assert_eq!(css_channels(&one), [0, 0, 0, 1]);
        assert_eq!(
            player
                .property("sub-back-color", PropertyValueType::Str)
                .expect("sub-back-color reads")
                .as_str(),
            Some("#01000000")
        );

        view.set_color_channel(ColorSlot::Background, 3, 127, cx);
        assert_eq!(
            view.advanced_ui.subtitle.background_color,
            "rgba(0,0,0,128)"
        );
        assert_eq!(
            player
                .property("sub-back-color", PropertyValueType::Str)
                .expect("sub-back-color reads")
                .as_str(),
            Some("#80000000")
        );

        view.set_color_channel(ColorSlot::Background, 3, 127, cx);
        assert_eq!(view.advanced_ui.subtitle.background_color, "rgb(0,0,0)");
        assert_eq!(
            player
                .property("sub-back-color", PropertyValueType::Str)
                .expect("sub-back-color reads")
                .as_str(),
            Some("#FF000000")
        );

        // Bounds clamp instead of wrapping around.
        view.set_color_channel(ColorSlot::Background, 3, -300, cx);
        assert_eq!(view.advanced_ui.subtitle.background_color, "rgba(0,0,0,0)");

        view.advanced_clear(Clear::SubtitleColor, cx);
        assert_eq!(view.advanced_ui.subtitle.text_color, "rgb(255,255,255)");
        assert_eq!(view.advanced_ui.subtitle.border_color, "rgb(0,0,0)");
        assert_eq!(view.advanced_ui.subtitle.background_color, "rgba(0,0,0,0)");
        assert_eq!(settings.settings().subtitle.text_color, "rgb(255,255,255)");
        assert_eq!(settings.settings().subtitle.border_color, "rgb(0,0,0)");
        assert_eq!(
            settings.settings().subtitle.background_color,
            "rgba(0,0,0,0)"
        );
    });
}
