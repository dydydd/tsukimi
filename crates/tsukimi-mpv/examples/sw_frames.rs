//! Pulls real frames out of the software renderer and inspects their bytes.
//!
//! Run with:
//!
//! ```sh
//! cargo run -p tsukimi-mpv --example sw_frames
//! ```
//!
//! The source is an FFmpeg `lavfi` test pattern fed through mpv's `av://`
//! protocol, so no media file is needed. A plain red fill is used first because
//! it pins down the channel order: BGRA red is `B=0, G=0, R=255, A=255`, so a
//! swapped swizzle would show `B=255` instead.

use std::{
    thread,
    time::Duration,
};

use tsukimi_mpv::{
    MpvOptions,
    MpvPlayer,
};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let url = std::env::args().nth(1).unwrap_or_else(|| {
        // 64x64 solid red, 10 fps, 3 s: deterministic in both size and colour.
        "av://lavfi:color=c=red:s=64x64:r=10:d=3".to_string()
    });

    println!("source: {url}");

    let options = MpvOptions::default();
    let player = MpvPlayer::new(options)?;

    player.load(url, None)?;

    // Pump at roughly display rate until a frame with real geometry arrives.
    let deadline = std::time::Instant::now() + Duration::from_secs(15);
    let mut frames = 0usize;
    let mut last_size = None;

    while std::time::Instant::now() < deadline {
        if let Some(size) = player.pump_frame()? {
            frames += 1;
            last_size = Some(size);
            if let Some(frame) = player.frame() {
                let expected = frame.width as usize * frame.height as usize * 4;
                println!(
                    "frame #{frames}: {}x{} bytes={} (expected {expected}) timestamp={:?}",
                    frame.width,
                    frame.height,
                    frame.bgra.len(),
                    frame.timestamp
                );

                // Sample the four channels of the centre pixel and of the
                // top-left pixel, which is where an orientation bug shows up.
                let centre = ((frame.height / 2) as usize * frame.width as usize
                    + (frame.width / 2) as usize)
                    * 4;
                let quadruple = &frame.bgra[centre..centre + 4];
                println!(
                    "  centre pixel B={} G={} R={} A={}",
                    quadruple[0], quadruple[1], quadruple[2], quadruple[3]
                );

                let pixels = frame.bgra.as_chunks::<4>().0;
                let alphas_ok = pixels.iter().all(|px| px[3] == 255);
                let uniform = pixels.iter().all(|px| px == quadruple);
                println!("  all alpha == 255: {alphas_ok}, all pixels identical: {uniform}");

                if frames >= 3 {
                    break;
                }
            }
        }
        thread::sleep(Duration::from_millis(16));
    }

    // Drain a few events so the printed stream shows the typed mapping working.
    while let Some(event) = player.recv_event_timeout(Duration::from_millis(50)) {
        match event {
            tsukimi_mpv::PlayerEvent::Property(change) => {
                // `time-pos` fires constantly; summarise instead of spamming.
                if !matches!(change, tsukimi_mpv::PropertyChange::Position(_)) {
                    println!("event: Property({change:?})");
                }
            }
            other => println!("event: {other:?}"),
        }
    }

    println!("\nframes rendered: {frames}, last size: {last_size:?}");
    if frames == 0 {
        return Err("no frames were produced".into());
    }
    Ok(())
}
