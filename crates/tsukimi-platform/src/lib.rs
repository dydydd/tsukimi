//! Desktop integration that must not pull in a UI toolkit.
//!
//! This crate is the boundary between the GPUI frontend and the desktop
//! environment: MPRIS media control, desktop notifications, URI/file opening,
//! and gettext. It deliberately knows nothing about the UI toolkit, and nothing
//! about the legacy toolkit stack — that is the whole point of the migration.
//!
//! # What lives here
//!
//! | Module | Purpose | Legacy origin |
//! |---|---|---|
//! | [`mpris`] | `org.mpris.MediaPlayer2` service | `src_legacy/gstl/mpris.rs`, `src_legacy/ui/mpv/mpris/`, `src_legacy/mpris_common.rs` |
//! | [`i18n`] | gettext bindings and `t!` helpers | `src_legacy/lib.rs`, `src_legacy/config.rs` |
//! | [`notify`] | desktop notifications | **new** — the legacy build had none |
//! | [`open_uri`] | open URIs/paths in default handlers | new |
//! | [`desktop`] | app id, desktop entry, bus name | `src_legacy/lib.rs`, packaging files |
//!
//! # Wiring it up
//!
//! ```ignore
//! // main, before any threads:
//! let outcome = tsukimi_platform::init();
//! tracing::info!(?outcome, "gettext initialised");
//!
//! // after the UI exists:
//! struct PlayerHost { /* channels into the GPUI loop */ }
//! impl tsukimi_platform::mpris::MprisHost for PlayerHost { /* … */ }
//!
//! match tsukimi_platform::mpris::start(Arc::new(host), MprisConfig::default()) {
//!     MprisStart::Running(handle) => { /* keep it; call handle.state_changed() */ }
//!     MprisStart::NameTaken => tracing::info!("another instance owns MPRIS"),
//!     MprisStart::Failed(reason) => tracing::warn!(%reason, "MPRIS unavailable"),
//! }
//! ```
//!
//! # Translation note for the UI agent
//!
//! `crates/tsukimi/po/POTFILES` lists only `crates/tsukimi/src/**` and `.ui`
//! files — there is no `xgettext` pass configured for Rust sources here, and the
//! listed paths still point at the pre-rewrite tree. Until `meson.build` grows a
//! Rust extraction step (not this agent's area), every msgid in new code will
//! fall through to the untranslated English string. The helpers here are built
//! so that wiring up extraction later is a packaging change only: msgids stay
//! literals, placeholders stay `{named}`, and no call site formats before
//! translating.

pub mod desktop;
pub mod i18n;
pub mod mpris;
pub mod notify;
pub mod open_uri;

pub use desktop::{
    APP_ID,
    CLIENT_ID,
    DESKTOP_ENTRY,
    MPRIS_BUS_NAME,
};
pub use i18n::{
    Outcome,
    t,
    tn,
};
pub use notify::{
    Availability,
    Notifier,
};
pub use open_uri::{
    OpenError,
    open_path,
    open_uri,
};

/// Initialises the process-wide desktop bindings.
///
/// Call once from `main`, before the UI toolkit starts and before any thread is
/// spawned: it runs `setlocale`, which is only safe while the process is
/// single-threaded. Idempotent, so a second call is harmless.
///
/// Returns what `gettext` managed to configure — useful for a startup log line
/// when a user reports missing translations.
pub fn init() -> &'static Outcome {
    i18n::init()
}
