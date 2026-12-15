//! Playback session reporting.

use serde::{
    Deserialize,
    Serialize,
};

use super::time::TICKS_PER_SECOND;

/// How the server expects the stream to be delivered.
pub const PLAY_METHOD_DIRECT_PLAY: &str = "DirectPlay";
pub const PLAY_METHOD_DIRECT_STREAM: &str = "DirectStream";
pub const PLAY_METHOD_TRANSCODE: &str = "Transcode";

/// The state the client reports back on `Sessions/Playing*`.
///
/// Not a server wire type: the legacy code assembled the JSON body by hand from
/// these fields. `playmethod` was `&'static str` there, which cannot derive
/// `Deserialize`, so it is an owned `String` here; use the
/// [`PLAY_METHOD_DIRECT_PLAY`] family of constants for the three legal values.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Hash, Default)]
pub struct Back {
    pub id: String,
    #[serde(default)]
    pub series_id: Option<String>,
    #[serde(default)]
    pub playsessionid: Option<String>,
    pub mediasourceid: String,
    #[serde(default)]
    pub livestreamid: Option<String>,
    pub playmethod: String,
    /// Current position, in Jellyfin ticks.
    pub tick: u64,
    /// Wall-clock start of playback, in Jellyfin ticks.
    pub start_tick: u64,
}

impl Back {
    /// Rebuilds the report with the current position.
    pub fn at_seconds(&self, seconds: f64) -> Self {
        let mut next = self.clone();
        next.tick = (seconds.max(0.0) * TICKS_PER_SECOND as f64) as u64;
        next
    }

    pub fn position_seconds(&self) -> f64 {
        super::time::ticks_to_seconds(self.tick)
    }
}
