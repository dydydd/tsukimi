//! Integration tests for the software renderer and the player facade.
//!
//! The video tests use an FFmpeg `lavfi` source through mpv's `av://` protocol,
//! so they need no media file on disk. `lavfi` `color` and `drawbox` give a
//! deterministic image, which is what makes the orientation and channel-order
//! assertions possible rather than merely checking that *some* bytes appeared.

use std::{
    thread,
    time::{
        Duration,
        Instant,
    },
};

use tsukimi_mpv::{
    MpvOptions,
    MpvPlayer,
    PlayerError,
    PropertyChange,
    PropertyValueType,
};

/// Top half red, bottom half blue, 64x64 at 1 fps.
const HALVES: &str =
    "av://lavfi:color=c=blue:s=64x64:r=1:d=2,drawbox=x=0:y=0:w=64:h=32:color=red:t=fill";

/// Polls `pump_frame` until a frame is published or `timeout` expires.
fn wait_for_frame(player: &MpvPlayer, timeout: Duration) -> Option<tsukimi_mpv::VideoFrame> {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if player.pump_frame().ok().flatten().is_some()
            && let Some(frame) = player.frame()
        {
            return Some(frame);
        }
        thread::sleep(Duration::from_millis(10));
    }
    None
}

fn pixel(frame: &tsukimi_mpv::VideoFrame, x: u32, y: u32) -> [u8; 4] {
    let index = ((y as usize * frame.width as usize) + x as usize) * 4;
    frame.bgra[index..index + 4]
        .try_into()
        // SAFETY (of the test assertion): the slice is exactly 4 bytes by
        // construction, so this cannot fail.
        .expect("pixel slice is 4 bytes")
}

#[test]
fn renders_a_frame_with_the_expected_buffer_size() {
    let player = MpvPlayer::new(MpvOptions::default()).expect("player starts");
    player.load(HALVES, None).expect("load accepted");

    let frame = wait_for_frame(&player, Duration::from_secs(15)).expect("a frame was produced");

    assert_eq!((frame.width, frame.height), (64, 64));
    assert_eq!(
        frame.bgra.len(),
        frame.width as usize * frame.height as usize * 4,
        "BGRA buffer must be tightly packed at width * height * 4"
    );
    assert!(
        frame.bgra.as_chunks::<4>().0.iter().all(|px| px[3] == 255),
        "every alpha byte must be forced opaque for GPUI"
    );
}

#[test]
fn frame_bytes_are_bgra_top_down() {
    let player = MpvPlayer::new(MpvOptions::default()).expect("player starts");
    player.load(HALVES, None).expect("load accepted");

    let frame = wait_for_frame(&player, Duration::from_secs(15)).expect("a frame was produced");

    // The source is red on top and blue below. Checking the top row is red and
    // the bottom row is blue pins down both the channel order (BGRA, not RGBA)
    // and the row order (top-down, no vertical flip).
    let top = pixel(&frame, 32, 8);
    let bottom = pixel(&frame, 32, 56);
    let middle = pixel(&frame, 32, 32);

    assert!(
        top[2] > 200 && top[0] < 60,
        "top row should be red (R high, B low), got B={} G={} R={}",
        top[0],
        top[1],
        top[2]
    );
    assert!(
        bottom[0] > 200 && bottom[2] < 60,
        "bottom row should be blue (B high, R low), got B={} G={} R={}",
        bottom[0],
        bottom[1],
        bottom[2]
    );
    assert!(middle[3] == 255 && top[3] == 255 && bottom[3] == 255);
}

#[test]
fn image_frame_is_a_verbatim_bgra_passthrough() {
    let player = MpvPlayer::new(MpvOptions::default()).expect("player starts");
    player.load(HALVES, None).expect("load accepted");
    let frame = wait_for_frame(&player, Duration::from_secs(15)).expect("a frame was produced");

    let converted = frame
        .to_image_frame()
        .expect("frame bytes match its dimensions");
    let buffer = converted.buffer();
    assert_eq!(buffer.width(), frame.width);
    assert_eq!(buffer.height(), frame.height);

    // GPUI's decoder swaps RGBA to BGRA before building a `Frame`, and the
    // desktop atlas is `Bgra8Unorm`, which the renderer uploads untouched. So the
    // bytes `Frame` carries must equal `bgra` exactly: no swap, no reorder.
    assert_eq!(
        buffer.as_raw().as_slice(),
        frame.bgra.as_ref(),
        "the image frame must be a verbatim copy of the BGRA bytes"
    );

    // Restated in pixel terms against the source image (red above, blue below),
    // so a future change that reintroduces a swizzle fails and says why.
    let top = buffer.get_pixel(32, 8).0;
    assert!(
        top[2] > 200 && top[0] < 60,
        "top pixel must stay B=low G=low R=high (red in BGRA order), got {top:?}"
    );
    let bottom = buffer.get_pixel(32, 56).0;
    assert!(
        bottom[0] > 200 && bottom[2] < 60,
        "bottom pixel must stay B=high R=low (blue in BGRA order), got {bottom:?}"
    );
    assert_eq!(top[3], 255, "alpha must stay opaque");
}

#[test]
fn image_frame_is_none_for_mismatched_dimensions() {
    let frame = tsukimi_mpv::VideoFrame {
        width: 8,
        height: 8,
        // Deliberately too short: 8 * 8 * 4 would be 256 bytes.
        bgra: vec![0u8; 16].into(),
        timestamp: None,
    };
    assert!(
        frame.to_image_frame().is_none(),
        "a malformed frame must be reported, not drawn as black"
    );
}

#[test]
fn audio_only_player_never_renders() {
    let player = MpvPlayer::audio_only().expect("audio-only player starts");

    // No video track, and `pump_frame` must short-circuit before the renderer.
    assert!(player.pump_frame().expect("pump succeeds").is_none());
    assert!(player.frame().is_none());
}

#[test]
fn bogus_url_reports_an_error_without_panicking() {
    let player = MpvPlayer::new(MpvOptions::default()).expect("player starts");

    // A nonexistent local file: mpv reports it asynchronously as `EndFile`, so
    // `load` itself may succeed; what must not happen is a panic, and the sink
    // must stay empty.
    let _ = player.load("/nonexistent/definitely-not-here.mkv", None);

    thread::sleep(Duration::from_millis(500));
    assert!(player.frame().is_none(), "no frame for a missing file");
    // The player must still be usable for queries afterwards.
    assert!(player.duration().is_ok());
}

#[test]
fn transport_controls_round_trip() {
    let player = MpvPlayer::new(MpvOptions::default()).expect("player starts");
    player.load(HALVES, None).expect("load accepted");
    assert!(wait_for_frame(&player, Duration::from_secs(15)).is_some());

    player.set_volume(42.0).expect("volume set");
    assert!((player.volume().expect("volume read") - 42.0).abs() < 0.01);

    player.set_muted(true).expect("mute set");
    assert!(player.muted().expect("mute read"));

    player.pause().expect("pause");
    assert!(player.paused().expect("pause read"));
    player.toggle_pause().expect("unpause");
    assert!(!player.paused().expect("pause read"));

    player.set_speed(1.5).expect("speed set");
    assert!((player.speed().expect("speed read") - 1.5).abs() < 0.01);
    assert!(
        player.set_speed(0.0).is_err(),
        "zero speed must be rejected before it reaches mpv"
    );

    // Seeking must not error, and position must stay within the file.
    player.seek(1.0).expect("seek");
    thread::sleep(Duration::from_millis(200));
    let position = player.position().expect("position read");
    if let Some(position) = position {
        assert!(
            (0.0..=2.5).contains(&position),
            "position {position} out of range"
        );
    }
}

#[test]
fn track_list_and_selection_are_reported() {
    let player = MpvPlayer::new(MpvOptions::default()).expect("player starts");
    player.load(HALVES, None).expect("load accepted");
    assert!(wait_for_frame(&player, Duration::from_secs(15)).is_some());

    let tracks = player.tracks().expect("track list read");
    assert!(!tracks.is_empty(), "a video track should be listed");
    let video = tracks
        .iter()
        .find(|track| track.kind == tsukimi_mpv::TrackKind::Video)
        .expect("video track present");
    assert!(video.selected, "the only video track should be selected");
    // The codec depends on the source: `av://lavfi` hands mpv decoded frames,
    // which it reports as `wrapped_avframe`. Asserting the field is populated
    // rather than pinning a name keeps the test about track plumbing.
    assert!(video.codec.is_some(), "codec should be reported");

    // This file has no audio track. mpv accepts an unavailable track id without
    // complaint and simply selects nothing, so the assertion is that the call is
    // wired through and that `aid` can be disabled, not that it rejects the id.
    assert!(player.select_audio(99).is_ok());
    assert!(player.disable_subtitles().is_ok());
}

#[test]
fn events_include_file_loaded_and_duration() {
    let player = MpvPlayer::new(MpvOptions::default()).expect("player starts");
    player.load(HALVES, None).expect("load accepted");

    let deadline = Instant::now() + Duration::from_secs(15);
    let mut saw_file_loaded = false;
    let mut saw_duration = false;

    while Instant::now() < deadline && !(saw_file_loaded && saw_duration) {
        player.pump_frame().ok();
        if let Some(event) = player.recv_event_timeout(Duration::from_millis(100)) {
            match event {
                tsukimi_mpv::PlayerEvent::FileLoaded { .. } => saw_file_loaded = true,
                tsukimi_mpv::PlayerEvent::Property(PropertyChange::Duration(Some(_))) => {
                    saw_duration = true;
                }
                _ => {}
            }
        }
    }

    assert!(saw_file_loaded, "FileLoaded should be delivered");
    assert!(saw_duration, "duration should be reported");
}

#[test]
fn property_reads_use_the_requested_type() {
    let player = MpvPlayer::new(MpvOptions::audio_only()).expect("player starts");

    // `volume` is a double and readable before any file is loaded.
    let volume = player
        .property("volume", PropertyValueType::Double)
        .expect("volume");
    assert!(volume.as_f64().is_some());

    // Reading a nonexistent property is an error, not a panic.
    assert!(
        player
            .property("no-such-property", PropertyValueType::Str)
            .is_err()
    );
}

#[test]
fn shutdown_is_idempotent_and_player_closed_afterwards() {
    let player = MpvPlayer::new(MpvOptions::default()).expect("player starts");
    player.shutdown();
    player.shutdown();

    // The command thread is gone, so further calls report `Closed`.
    let result = player.command("stop", &[]);
    assert!(
        matches!(
            result,
            Err(PlayerError::Closed) | Err(PlayerError::Timeout(_))
        ),
        "expected Closed after shutdown, got {result:?}"
    );
}
