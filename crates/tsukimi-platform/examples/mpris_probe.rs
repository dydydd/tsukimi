//! Live MPRIS registration check against the real session bus.
//!
//! Run with `cargo run -p tsukimi-platform --example mpris_probe`. It registers
//! the service, prints the handle state, waits for an external `busctl`/`gdbus`
//! probe, then shuts down.
//!
//! This exists so the registration claim in the migration report is backed by a
//! real bus round-trip rather than by reading the code.

use std::{
    sync::{
        Arc,
        Mutex,
        atomic::{
            AtomicBool,
            Ordering,
        },
    },
    thread,
    time::Duration,
};

use mpris_server::{
    LoopStatus,
    PlaybackStatus,
    Time,
};
use tsukimi_platform::mpris::{
    Command,
    MprisConfig,
    MprisHost,
    MprisStart,
    PlaybackSnapshot,
};

/// A host that records what the desktop asked for, so the probe can print it.
#[derive(Default)]
struct ProbeHost {
    snapshot: Mutex<PlaybackSnapshot>,
    commands: Mutex<Vec<String>>,
    raised: AtomicBool,
    quit: AtomicBool,
}

impl ProbeHost {
    fn new() -> Self {
        let host = Self::default();
        *host.snapshot.lock().expect("fresh mutex") = PlaybackSnapshot {
            playback_status: PlaybackStatus::Playing,
            loop_status: LoopStatus::Playlist,
            shuffle: true,
            rate: 1.0,
            minimum_rate: 0.25,
            maximum_rate: 4.0,
            volume: 0.8,
            title: "Probe Title".to_owned(),
            artist: vec!["Probe Artist".to_owned()],
            album_artist: vec!["Probe Album Artist".to_owned()],
            album: Some("Probe Album".to_owned()),
            art_url: Some("file:///tmp/probe-cover.jpg".to_owned()),
            length: Some(Time::from_secs(240)),
            track_id: Some("probe-track-0001".to_owned()),
            position: Time::from_secs(30),
            can_go_next: true,
            can_go_previous: true,
            can_play: true,
            can_pause: true,
            can_seek: true,
        };
        host
    }

    fn take_commands(&self) -> Vec<String> {
        std::mem::take(&mut *self.commands.lock().expect("mutex"))
    }
}

impl MprisHost for ProbeHost {
    fn snapshot(&self) -> PlaybackSnapshot {
        self.snapshot.lock().expect("mutex").clone()
    }

    fn command(&self, command: Command) {
        self.commands
            .lock()
            .expect("mutex")
            .push(format!("{command:?}"));
    }

    fn raise(&self) -> bool {
        self.raised.store(true, Ordering::SeqCst);
        true
    }

    fn quit(&self) -> bool {
        self.quit.store(true, Ordering::SeqCst);
        true
    }

    fn open_uri(&self, uri: &str) -> bool {
        self.commands
            .lock()
            .expect("mutex")
            .push(format!("OpenUri({uri})"));
        true
    }
}

fn main() {
    tsukimi_platform::init();

    let host = Arc::new(ProbeHost::new());
    let as_host: Arc<dyn MprisHost> = Arc::clone(&host) as Arc<dyn MprisHost>;
    let start = tsukimi_platform::mpris::start(as_host, MprisConfig::default());

    let handle = match start {
        MprisStart::Running(handle) => {
            println!("REGISTERED: org.mpris.MediaPlayer2.tsukimi");
            handle
        }
        MprisStart::NameTaken => {
            println!("NAME-TAKEN: another instance owns org.mpris.MediaPlayer2.tsukimi");
            return;
        }
        MprisStart::Failed(reason) => {
            println!("FAILED: {reason}");
            std::process::exit(1);
        }
    };

    println!("PID {}", std::process::id());
    println!("WINDOW seconds=8");
    std::io::Write::flush(&mut std::io::stdout()).expect("stdout");

    // Give an external prober time to introspect and call methods.
    thread::sleep(Duration::from_secs(8));

    println!("COMMANDS {:?}", host.take_commands());
    println!("RAISED {}", host.raised.load(Ordering::SeqCst));
    println!("QUIT {}", host.quit.load(Ordering::SeqCst));

    // Exercise the emission paths; a broken signal path logs a warning above.
    handle.state_changed();
    handle.seeked(Time::from_secs(99));
    thread::sleep(Duration::from_millis(300));

    // Now mutate the snapshot and emit again: this is the only way to see a
    // non-empty `PropertiesChanged`, since an unchanged diff is correctly
    // suppressed.
    {
        let mut snapshot = host.snapshot.lock().expect("mutex");
        snapshot.playback_status = PlaybackStatus::Paused;
        snapshot.title = "Probe Title Two".to_owned();
        snapshot.track_id = Some("probe-track-0002".to_owned());
        snapshot.can_go_next = false;
        snapshot.volume = 0.25;
    }
    handle.state_changed();
    thread::sleep(Duration::from_millis(300));

    handle.shutdown();
    thread::sleep(Duration::from_millis(300));
    println!("SHUTDOWN running={}", handle.is_running());
    println!("DONE");
}
