//! Root-view render statistics for performance measurements.
//!
//! Off unless `TSUKIMI_FRAME_STATS=1` is set. When on, each call to
//! [`frame_rendered`] costs one relaxed/no-op-ish check plus a clock read and a
//! mutex acquisition every [`REPORT_INTERVAL`].
//!
//! What the numbers mean: a "frame" here is one call to `RootView::render`, i.e.
//! one rebuild of the shell's root view. The reported `fps` is therefore a
//! *root render rate*, not the rate at which frames were actually displayed —
//! the compositor may present more or fewer. Do not read it as a display frame
//! rate.
//!
//! Timestamps are kept as whole microseconds, so `worst_frame_ms` can show
//! sub-millisecond slowdowns instead of rounding them away.

use std::{
    collections::BTreeMap,
    sync::{
        Mutex,
        OnceLock,
    },
    time::{
        Duration,
        Instant,
    },
};

/// How often the counters are reported and reset.
const REPORT_INTERVAL: Duration = Duration::from_secs(2);
const REPORT_INTERVAL_US: u64 = REPORT_INTERVAL.as_micros() as u64;

static ENABLED: OnceLock<bool> = OnceLock::new();
static START: OnceLock<Instant> = OnceLock::new();

/// Whether instrumentation was requested for this process.
pub fn enabled() -> bool {
    *ENABLED
        .get_or_init(|| std::env::var_os("TSUKIMI_FRAME_STATS").is_some_and(|value| value != "0"))
}

/// What one closed measurement window held.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Report {
    /// Root renders counted in the window.
    frames: u64,
    /// Longest gap between two of those renders, in microseconds.
    worst_us: u64,
    /// Window length, in microseconds.
    span_us: u64,
}

impl Report {
    /// Renders per second over the window.
    fn fps(self) -> f64 {
        if self.span_us == 0 {
            return 0.0;
        }
        self.frames as f64 / (self.span_us as f64 / 1_000_000.0)
    }

    fn worst_ms(self) -> f64 {
        self.worst_us as f64 / 1000.0
    }
}

/// The counters for the current window.
///
/// A plain struct with an injected clock rather than globals, so the window
/// arithmetic is testable without a renderer or real time passing.
#[derive(Debug)]
struct Stats {
    /// Start of the current window; `None` until the first frame.
    started_us: Option<u64>,
    frames: u64,
    worst_us: u64,
    /// Timestamp of the previous frame in this window.
    last_us: u64,
}

impl Stats {
    const fn new() -> Self {
        Self {
            started_us: None,
            frames: 0,
            worst_us: 0,
            last_us: 0,
        }
    }

    /// Records a root render at `now_us`, returning the finished window if this
    /// render closed it.
    ///
    /// The frame that closes a window belongs to it alone: the next window
    /// starts empty at that timestamp, so no render is counted twice.
    fn record(&mut self, now_us: u64) -> Option<Report> {
        let Some(started_us) = self.started_us else {
            self.started_us = Some(now_us);
            self.last_us = now_us;
            self.frames = 1;
            return None;
        };

        self.frames += 1;
        self.worst_us = self.worst_us.max(now_us.saturating_sub(self.last_us));
        self.last_us = now_us;

        let span_us = now_us.saturating_sub(started_us);
        if span_us < REPORT_INTERVAL_US {
            return None;
        }

        let report = Report {
            frames: self.frames,
            worst_us: self.worst_us,
            span_us,
        };
        self.started_us = Some(now_us);
        self.frames = 0;
        self.worst_us = 0;
        Some(report)
    }
}

static STATS: Mutex<Stats> = Mutex::new(Stats::new());

/// Per-label time and call counts for the current window.
///
/// A labelled scope rather than a profiler: `perf` is not installed on the
/// machines this is measured on, `ptrace` is restricted to descendants, and the
/// question — "how much of a 4 ms frame is the grid rebuilding cards?" — is
/// answerable by timing the two functions involved.
static TIMERS: OnceLock<Mutex<BTreeMap<&'static str, (u64, u64)>>> = OnceLock::new();

/// A running timer for one label, or a no-op when instrumentation is off.
pub struct Timer(Option<(&'static str, Instant)>);

impl Drop for Timer {
    fn drop(&mut self) {
        let Some((label, started)) = self.0 else {
            return;
        };
        let nanos = started.elapsed().as_nanos() as u64;
        let Ok(mut timers) = TIMERS.get_or_init(Default::default).lock() else {
            return;
        };
        let entry = timers.entry(label).or_insert((0, 0));
        entry.0 += nanos;
        entry.1 += 1;
    }
}

/// Starts timing `label`, unless instrumentation is off.
pub fn time(label: &'static str) -> Timer {
    if !enabled() {
        return Timer(None);
    }
    Timer(Some((label, Instant::now())))
}

/// Reports and resets the per-label timers.
fn report_timers() {
    let Ok(mut timers) = TIMERS.get_or_init(Default::default).lock() else {
        return;
    };
    for (label, (nanos, calls)) in std::mem::take(&mut *timers) {
        if calls == 0 {
            continue;
        }
        tracing::info!(
            target: "tsukimi::perf",
            label,
            calls,
            total_ms = (nanos as f64 / 1_000_000.0 * 10.0).round() / 10.0,
            each_us = (nanos as f64 / calls as f64 / 1000.0 * 10.0).round() / 10.0,
            "frame work"
        );
    }
}

/// Whether `TSUKIMI_REPAINT_STRESS=1` asked for continuous repaints.
///
/// A measurement switch, not a feature: the shell then asks for one animation
/// frame per render, which keeps the frame loop fed when there is no input to
/// generate. Off by default, and when off it costs one cached `bool` read per
/// root render. Logs when it is on, so such a run is recognisable in the logs.
pub fn stress_requested() -> bool {
    static STRESS: OnceLock<bool> = OnceLock::new();
    *STRESS.get_or_init(|| {
        let on = std::env::var_os("TSUKIMI_REPAINT_STRESS").is_some_and(|value| value != "0");
        if on {
            tracing::warn!("TSUKIMI_REPAINT_STRESS set: root view requests a frame per render");
        }
        on
    })
}

/// Records one root render and reports the previous window when it closes.
///
/// `label` names the caller, so statistics from another view are not mixed into
/// the root's window.
pub fn frame_rendered(label: &'static str) {
    if !enabled() {
        return;
    }
    let now_us = START.get_or_init(Instant::now).elapsed().as_micros() as u64;
    let report = {
        let Ok(mut stats) = STATS.lock() else {
            return;
        };
        stats.record(now_us)
    };
    let Some(report) = report else {
        return;
    };
    tracing::info!(
        target: "tsukimi::perf",
        view = label,
        frames = report.frames,
        root_render_fps = (report.fps() * 10.0).round() / 10.0,
        worst_frame_ms = (report.worst_ms() * 10.0).round() / 10.0,
        "frame statistics"
    );
    report_timers();
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: u64 = 1000;
    const INTERVAL: u64 = REPORT_INTERVAL_US;

    /// Instrumentation must be free when nobody asked for it.
    #[test]
    fn disabled_by_default() {
        assert!(!enabled() || std::env::var_os("TSUKIMI_FRAME_STATS").is_some());
    }

    /// A frame with instrumentation off must not touch the counters.
    #[test]
    fn counting_is_a_no_op_when_disabled() {
        if std::env::var_os("TSUKIMI_FRAME_STATS").is_some() {
            return;
        }
        let before = STATS.lock().unwrap().frames;
        frame_rendered("test");
        assert_eq!(STATS.lock().unwrap().frames, before);
    }

    /// The first frame only opens the window.
    #[test]
    fn first_frame_opens_the_window() {
        let mut stats = Stats::new();
        assert_eq!(stats.record(5 * MS), None);
        assert_eq!(stats.frames, 1);
        assert_eq!(stats.started_us, Some(5 * MS));
        assert_eq!(stats.worst_us, 0);
    }

    /// A window reports exactly the frames it saw, and the frame that closes it
    /// is not counted again in the next window.
    #[test]
    fn closing_frame_is_counted_once() {
        let mut stats = Stats::new();
        let mut frames = 0;
        for i in 0..4 {
            // 500 µs apart is below the reporting interval.
            frames += 1;
            assert_eq!(stats.record(i * 500), None);
        }
        assert_eq!(frames, 4);

        // This render both closes the window and starts the next one.
        let report = stats.record(INTERVAL).expect("window should close");
        assert_eq!(report.frames, 5);
        assert_eq!(report.span_us, INTERVAL);
        assert_eq!(
            stats.frames, 0,
            "the closing frame belongs to one window only"
        );
        assert_eq!(stats.started_us, Some(INTERVAL));

        // The next window holds only the frames rendered after it.
        assert_eq!(stats.record(INTERVAL + 500), None);
        assert_eq!(stats.frames, 1);
        assert_eq!(stats.worst_us, 500);
    }

    /// Nothing is reported before the interval has elapsed.
    #[test]
    fn no_report_before_the_interval() {
        let mut stats = Stats::new();
        stats.record(0);
        assert_eq!(stats.record(INTERVAL - 1), None);
        assert_eq!(stats.frames, 2);
    }

    /// The worst frame is the longest gap, to the microsecond.
    #[test]
    fn worst_frame_keeps_microsecond_precision() {
        let mut stats = Stats::new();
        stats.record(0);
        stats.record(1_500); // 1.5 ms
        stats.record(2_000); // 0.5 ms
        assert_eq!(
            stats.worst_us, 1_500,
            "sub-millisecond gaps are not rounded"
        );
        let report = stats.record(INTERVAL).expect("window should close");
        assert_eq!(report.worst_us, INTERVAL - 2_000);
        assert_eq!(report.worst_ms(), report.worst_us as f64 / 1000.0);
    }

    /// The reported rate is frames over the window's actual span.
    #[test]
    fn fps_uses_the_window_span() {
        let mut stats = Stats::new();
        stats.record(0);
        for i in 1..100 {
            stats.record(i * (INTERVAL / 100));
        }
        let report = stats.record(INTERVAL).expect("window should close");
        // 101 frames over 2 s.
        assert_eq!(report.frames, 101);
        assert!(
            (report.fps() - 50.5).abs() < 1e-9,
            "fps was {}",
            report.fps()
        );
    }
}
