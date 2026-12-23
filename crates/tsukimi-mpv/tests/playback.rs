//! Integration tests for the software renderer and the player facade.
//!
//! The video tests use an FFmpeg `lavfi` source through mpv's `av://` protocol,
//! so they need no media file on disk. `lavfi` `color` and `drawbox` give a
//! deterministic image, which is what makes the orientation and channel-order
//! assertions possible rather than merely checking that *some* bytes appeared.

use std::{
    process::Command,
    sync::OnceLock,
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
    PlayerEvent,
    PropertyChange,
    PropertyValue,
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
        frame
            .bgra
            .as_ref()
            .as_chunks::<4>()
            .0
            .iter()
            .all(|px| px[3] == 255),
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
        &frame.bgra[..],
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
        bgra: std::sync::Arc::new(tsukimi_mpv::FrameBytes::from(vec![0u8; 16])),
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
    assert!(player.pump_video_frame().expect("pump succeeds").is_none());
    assert!(player.pump_image().expect("image pump succeeds").is_none());
    assert!(player.frame().is_none());
}

#[test]
fn owned_image_is_tightly_packed_bgra_even_with_a_non_simd_width() {
    let player = MpvPlayer::new(MpvOptions::default()).expect("player starts");
    player.load(HALVES, None).expect("load accepted");
    player.set_render_size(Some((65, 65)));
    let deadline = Instant::now() + Duration::from_secs(5);
    let frame = loop {
        assert!(Instant::now() < deadline, "missing image");
        if let Some(frame) = player.pump_image().expect("pump succeeds") {
            break frame;
        }
        thread::sleep(Duration::from_millis(10));
    };
    let image = frame.buffer();
    assert_eq!(image.dimensions(), (65, 65));
    assert_eq!(image.as_raw().len(), 65 * 65 * 4);
    assert!(image.pixels().all(|pixel| pixel[3] == 255));
    assert!(image.get_pixel(32, 8)[2] > 200);
    assert!(image.get_pixel(32, 56)[0] > 200);
    assert!(player.frame().is_none(), "no shared copy");
    assert_eq!(player.frame_serial(), 1);
}

/// The frame the background pump converts must be the one the render produced,
/// handed over in the reply rather than re-read from the sink, which a `loadfile`
/// can replace in between.
#[test]
fn pump_video_frame_hands_back_the_frame_it_rendered() {
    let player = MpvPlayer::new(MpvOptions::default()).expect("player starts");
    player.load(HALVES, None).expect("load accepted");

    let deadline = Instant::now() + Duration::from_secs(15);
    let mut produced = None;
    while Instant::now() < deadline {
        if let Some(frame) = player.pump_video_frame().expect("pump succeeds") {
            produced = Some(frame);
            break;
        }
        thread::sleep(Duration::from_millis(10));
    }

    let frame = produced.expect("a frame was produced");
    assert_eq!((frame.width, frame.height), (64, 64));
    assert_eq!(
        frame.bgra.len(),
        64 * 64 * 4,
        "the reply carries the rendered frame tightly packed"
    );
    // The sink and the reply must agree, so the caller sees the picture and not
    // a stale or blank buffer.
    let in_sink = player.frame().expect("the frame is also published");
    assert_eq!((in_sink.width, in_sink.height), (frame.width, frame.height));
}

/// A smaller render target is applied to the current picture, without waiting for
/// the next decoded frame: that is what makes a window resize work while paused.
#[test]
fn a_smaller_render_target_is_repainted_at_once() {
    let player = MpvPlayer::new(MpvOptions::default()).expect("player starts");
    player.load(HALVES, None).expect("load accepted");
    wait_for_frame(&player, Duration::from_secs(15)).expect("a frame was produced");

    player.set_render_size(Some((32, 32)));

    let deadline = Instant::now() + Duration::from_secs(5);
    let mut resized = None;
    while Instant::now() < deadline {
        if let Some(frame) = player.pump_video_frame().expect("pump succeeds")
            && (frame.width, frame.height) == (32, 32)
        {
            resized = Some(frame);
            break;
        }
        thread::sleep(Duration::from_millis(10));
    }

    assert!(
        resized.is_some(),
        "the renderer must re-render the current frame at the new target size"
    );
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

/// A real one-second clip for the end-of-file tests.
///
/// FFmpeg writes an H.264 file to the temp directory when the binary is present,
/// which is the same demuxer path a library file takes. Without ffmpeg the libav
/// `lavfi` source is used instead: libmpv still decodes it, plays it to its real
/// end and reports the same properties, it just never touches the disk. Either
/// way the test drives an actual mpv core, so the observed transitions are mpv's
/// own and not a simulation.
fn short_clip() -> String {
    static CLIP: OnceLock<String> = OnceLock::new();
    CLIP.get_or_init(|| {
        let path = std::env::temp_dir().join(format!("tsukimi-eof-{}.mp4", std::process::id()));
        let status = Command::new("ffmpeg")
            .args([
                "-nostdin",
                "-v",
                "error",
                "-y",
                "-f",
                "lavfi",
                "-i",
                "color=c=blue:s=128x72:r=10:d=1",
                "-c:v",
                "libx264",
                "-pix_fmt",
                "yuv420p",
            ])
            .arg(&path)
            .status();
        match status {
            Ok(status) if status.success() => path.to_string_lossy().into_owned(),
            _ => "av://lavfi:color=c=blue:s=128x72:r=10:d=1".to_string(),
        }
    })
    .clone()
}

#[test]
fn resume_starts_on_the_requested_frame_and_does_not_leak_to_the_next_load() {
    let clip = short_clip();
    if clip.starts_with("av://") {
        // The lavfi fallback is a non-seekable live source.
        return;
    }
    let player = MpvPlayer::new(MpvOptions::default()).expect("player starts");
    player.pause().expect("hold the first frame");
    for (position, expected) in [(Some(0.6), 0.6_f64), (None, 0.0)] {
        player.reset_stream();
        player.load(&clip, position).expect("load accepted");
        // mpv can request a repaint before the file has a timestamp.
        // PlaybackRestart marks the first decoded frame after a load.
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            assert!(Instant::now() < deadline, "no decoded frame");
            player.pump_frame().expect("pump paused player");
            if let Some(PlayerEvent::PlaybackRestart) =
                player.recv_event_timeout(Duration::from_millis(10))
            {
                break;
            }
        }
        let time = player
            .position()
            .expect("read position")
            .expect("decoded time");
        assert!(
            (time - expected).abs() < 0.11,
            "wanted {expected}, got {time}"
        );
    }
}

/// What the observed properties reported while the player was driven.
#[derive(Default)]
struct EndOfFileLog {
    /// Every `eof-reached` value, in arrival order.
    eof: Vec<bool>,
    /// The last `pause` value, in arrival order.
    paused: bool,
    /// `EndFile` reasons; a keep-open end must not produce one while the UI owns
    /// the decision.
    end_files: Vec<tsukimi_mpv::EndReason>,
}

impl EndOfFileLog {
    fn ends(&self) -> usize {
        self.eof.iter().filter(|value| **value).count()
    }
}

/// Pumps frames and drains events for `span`, so video playback actually advances
/// (the software renderer is demand-driven) and the observed properties arrive.
fn drive(player: &MpvPlayer, log: &mut EndOfFileLog, span: Duration) {
    let deadline = Instant::now() + span;
    while Instant::now() < deadline {
        player.pump_frame().ok();
        while let Some(event) = player.recv_event_timeout(Duration::from_millis(5)) {
            match event {
                PlayerEvent::Property(PropertyChange::EofReached(value)) => log.eof.push(value),
                PlayerEvent::Property(PropertyChange::Paused(value)) => log.paused = value,
                PlayerEvent::EndFile { reason, .. } => log.end_files.push(reason),
                _ => {}
            }
        }
        thread::sleep(Duration::from_millis(5));
    }
}

/// `keep-open=yes` means `EndFile` never arrives at a normal end: the core pauses
/// on the last frame and `eof-reached` is the only signal. This pins that signal
/// against real libmpv, including the rising edge being delivered exactly once and
/// the keep-open auto-pause that follows it.
#[test]
fn a_keep_open_end_is_observed_once_and_auto_pauses() {
    let player = MpvPlayer::new(MpvOptions::default()).expect("player starts");
    player.load(short_clip(), None).expect("load accepted");

    let mut log = EndOfFileLog::default();
    drive(&player, &mut log, Duration::from_secs(5));

    assert!(
        log.eof.contains(&false),
        "the flag must start clear at load, saw {:?}",
        log.eof
    );
    assert_eq!(
        log.ends(),
        1,
        "a keep-open end is reported once, saw {:?}",
        log.eof
    );
    assert!(
        player.eof_reached().expect("eof readable"),
        "the observed end must agree with an on-demand read"
    );
    assert!(
        log.paused,
        "keep-open pauses at the end; the end action must work from that state"
    );
    assert!(
        log.end_files.is_empty(),
        "a keep-open end must not emit EndFile while the UI decides what is next"
    );

    // Staying at the end must not repeat the transition: a doubling loop or a
    // second auto-advance would be visible here.
    drive(&player, &mut log, Duration::from_millis(400));
    assert_eq!(log.ends(), 1, "saw a duplicate end: {:?}", log.eof);
}

/// Leaving the end clears the observed flag, which is what re-arms the next end;
/// a manual stop makes the flag unavailable and must not be mistaken for one.
///
/// `keep-open` keeps the flag set for the whole pause, so without this clear a
/// `Loop` setting would fire once and then never again.
#[test]
fn seeking_and_stopping_rearm_the_observed_end() {
    let player = MpvPlayer::new(MpvOptions::default()).expect("player starts");
    player.load(short_clip(), None).expect("load accepted");

    let mut before = EndOfFileLog::default();
    drive(&player, &mut before, Duration::from_secs(5));
    assert_eq!(
        before.ends(),
        1,
        "the clip must end first: {:?}",
        before.eof
    );

    // Seek back to the start and resume: mpv leaves the end (the flag clears) and
    // the second end is a fresh rising edge, not a suppressed repeat.
    player.seek(0.0).expect("seek");
    player.resume().expect("resume");
    let mut after_seek = EndOfFileLog::default();
    drive(&player, &mut after_seek, Duration::from_secs(5));
    assert!(
        after_seek.eof.contains(&false),
        "a seek away from the end must clear the flag, saw {:?}",
        after_seek.eof
    );
    assert_eq!(
        after_seek.ends(),
        1,
        "the next end is a fresh trigger, saw {:?}",
        after_seek.eof
    );
    let first_end = after_seek
        .eof
        .iter()
        .position(|value| *value)
        .expect("the replay must end");
    assert!(
        after_seek.eof[..first_end].contains(&false),
        "the clear must arrive before the new end, saw {:?}",
        after_seek.eof
    );

    // A manual stop unloads the file: unavailable, never a `true` edge.
    player.stop().expect("stop");
    let mut after_stop = EndOfFileLog::default();
    drive(&player, &mut after_stop, Duration::from_millis(500));
    assert_eq!(
        after_stop.ends(),
        0,
        "a manual stop is not an end of file, saw {:?}",
        after_stop.eof
    );
    assert!(
        after_stop.end_files.contains(&tsukimi_mpv::EndReason::Stop),
        "the stop must still be reported as such: {:?}",
        after_stop.end_files
    );
}

/// The buffered bar's input: mpv reports the end of the demuxer cache while one is
/// active, and reports it unavailable once the file is gone, which the UI draws as
/// "no fill" instead of keeping a stale extent.
#[test]
fn the_demuxer_cache_extent_is_observed_and_cleared() {
    let player = MpvPlayer::new(MpvOptions::default()).expect("player starts");
    // Local files do not cache by default; the property is only reported when the
    // cache is on, which is the state a stream is in without asking.
    player
        .set_property("cache", PropertyValue::Str("yes".to_string()))
        .expect("cache can be enabled at runtime");
    player.load(short_clip(), None).expect("load accepted");

    let deadline = Instant::now() + Duration::from_secs(5);
    let mut extents = Vec::new();
    // The cache end can be reported behind the playhead (an empty cache) before it
    // has read ahead, so wait for a positive extent: that is what fills the bar.
    while Instant::now() < deadline && !extents.iter().any(|seconds| *seconds > 0.0) {
        player.pump_frame().ok();
        while let Some(event) = player.recv_event_timeout(Duration::from_millis(10)) {
            if let PlayerEvent::Property(PropertyChange::CacheTime(Some(seconds))) = event {
                extents.push(seconds);
            }
        }
    }

    assert!(
        !extents.is_empty(),
        "an active cache must report its extent, or the bar can never fill"
    );
    assert!(
        extents.iter().all(|seconds| seconds.is_finite()),
        "the cache extent is a real position, got {extents:?}"
    );
    assert!(
        extents.iter().any(|seconds| *seconds > 0.0),
        "a cache that read ahead must report a positive end, got {extents:?}"
    );

    player.stop().expect("stop");
    let deadline = Instant::now() + Duration::from_secs(3);
    let mut cleared = false;
    while Instant::now() < deadline && !cleared {
        player.pump_frame().ok();
        while let Some(event) = player.recv_event_timeout(Duration::from_millis(10)) {
            if event == PlayerEvent::Property(PropertyChange::CacheTime(None)) {
                cleared = true;
            }
        }
    }
    assert!(
        cleared,
        "unloading the file must clear the extent rather than keep a stale one"
    );
}
