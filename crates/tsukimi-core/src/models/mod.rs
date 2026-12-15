//! Jellyfin wire models.
//!
//! Every type here mirrors the JSON a Jellyfin server actually sends, so the
//! serde renames are load-bearing: they are carried over verbatim from the
//! legacy `client/structs.rs`. `#[serde(default)]` additions only relax the
//! decode (the server omits empty fields); they never change the wire name.
//!
//! Nothing in this module knows about a UI toolkit. The widget-building helpers
//! that used to live alongside these structs (navigation from `SGTitem`, the
//! toolkit enum registration on `SongWidgetView`) belong to the UI layer now.

mod activity;
mod common;
mod image;
mod media;
mod playback;
mod search;
mod server;
mod session;
mod time;

pub use activity::*;
pub use common::*;
pub use image::*;
pub use media::*;
pub use playback::*;
pub use search::*;
pub use server::*;
pub use session::*;
pub use time::*;

#[cfg(test)]
mod tests;
