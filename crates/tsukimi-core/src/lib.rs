//! Non-UI core of Tsukimi: Jellyfin client, domain models, settings store.
//!
//! This crate must not depend on any UI toolkit. Everything here is plain Rust
//! plus tokio, so both the GPUI frontend and any future frontend can use it.

pub mod client;
pub mod danmaku;
pub mod error;
pub mod models;
pub mod settings;

pub use error::Error;

/// Application identity used for the Jellyfin device handshake and on-disk paths.
pub const APP_ID: &str = "moe.tsuna.tsukimi";
pub const CLIENT_ID: &str = "Tsukimi";

pub const VERSION: &str = compile_version();

const fn compile_version() -> &'static str {
    const fn fallback(version: Option<&'static str>) -> &'static str {
        match version {
            Some(version) => version,
            None => env!("CARGO_PKG_VERSION"),
        }
    }

    if option_env!("TSUKIMI_RELEASE").is_none() {
        return fallback(option_env!("TSUKIMI_GIT_VERSION"));
    };

    fallback(option_env!("TSUKIMI_VERSION"))
}

pub fn version() -> &'static str {
    VERSION
}
