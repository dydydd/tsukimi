//! Jellyfin HTTP client. Plain `reqwest`; no toolkit coupling.
//!
//! Layout:
//!
//! - [`jellyfin`] — transport, device identity, authentication, `QueryPairs`
//! - [`runtime`] — the shared tokio runtime and spawn helpers
//! - [`query`] — typed list-query builders and the filter panel's wire mapping
//! - [`library`] — items, views, search, TV and music hierarchy
//! - [`playback`] — playback negotiation, stream URLs, session reporting
//! - [`image`] — image URLs, downloads, uploads, remote image search
//! - [`activity`] — server info, activity log, scheduled tasks, maintenance
//!   (endpoint methods only; nothing to re-export)
//! - [`users`] — the signed-in user, remote metadata search, live TV
//!
//! Endpoint methods are spread across those modules as `impl JellyfinClient`
//! blocks; [`JellyfinClient`] itself is defined once, in [`jellyfin`].

// Submodules are public so callers can use either the flat re-exports below
// (`client::ItemQuery`) or the qualified path (`client::query::ItemQuery`).
// Both spellings are supported deliberately: the UI layer imports by path to
// keep the endpoint domain visible at the call site.
pub mod activity;
pub mod image;
pub mod jellyfin;
pub mod library;
pub mod playback;
pub mod query;
pub mod runtime;
pub mod users;

#[cfg(test)]
mod tests;

pub use image::*;
pub use jellyfin::*;
pub use library::*;
pub use playback::*;
pub use query::*;
pub use runtime::*;
pub use users::*;
