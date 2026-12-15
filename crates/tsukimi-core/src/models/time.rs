//! Jellyfin hands out `RunTimeTicks`/`PositionTicks` as 100-ns units, so every
//! duration in the client passes through here instead of each call site
//! re-deriving the divisor (and getting the `H:MM:SS` threshold wrong).

/// 100-ns units per second. Jellyfin calls these "ticks".
pub const TICKS_PER_SECOND: u64 = 10_000_000;

/// Converts Jellyfin ticks to seconds, keeping the fractional part.
pub fn ticks_to_seconds(ticks: u64) -> f64 {
    ticks as f64 / TICKS_PER_SECOND as f64
}

/// Inverse of [`ticks_to_seconds`], rounded to the nearest tick.
pub fn seconds_to_ticks(seconds: f64) -> u64 {
    (seconds.max(0.0) * TICKS_PER_SECOND as f64).round() as u64
}

/// `H:MM:SS` when the duration reaches an hour, `M:SS` below it.
///
/// Seconds are truncated, matching the server's own display of the same value.
pub fn format_seconds(seconds: i64) -> String {
    let seconds = seconds.max(0);
    let hours = seconds / 3600;
    let minutes = (seconds % 3600) / 60;
    let seconds = seconds % 60;

    if hours > 0 {
        format!("{hours}:{minutes:02}:{seconds:02}")
    } else {
        format!("{minutes}:{seconds:02}")
    }
}

/// [`format_seconds`] for a tick count.
pub fn format_ticks(ticks: u64) -> String {
    format_seconds((ticks / TICKS_PER_SECOND) as i64)
}
