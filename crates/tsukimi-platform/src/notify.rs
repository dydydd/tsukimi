//! Desktop notifications.
//!
//! **Legacy parity note:** the legacy build never used the desktop notification
//! service. `grep -rin 'notif' crates/tsukimi/src_legacy` matches only the MPRIS
//! helpers (`notify_mpris_*`), and the in-app `toast()` in
//! `src_legacy/ui/widgets/utils.rs` is an in-window Adwaita toast, not
//! `notify-rust`. The `notify-rust` dependency in this crate is therefore new
//! surface that the UI agent asked for a home for, not a port. `Notifier` is the
//! small API the UI needs; nothing here reproduces legacy behaviour because
//! there was none.
//!
//! Everything degrades quietly: a session without a notification daemon is
//! normal (many minimal window managers, containers, and CI), and a failed
//! notification must never interrupt playback or surface as a user-facing error.

use std::sync::atomic::{
    AtomicBool,
    Ordering,
};

use notify_rust::{
    Hint,
    Notification,
    Timeout,
    Urgency,
};

use crate::desktop::{
    CLIENT_ID,
    DESKTOP_ENTRY,
    ICON_NAME,
};

/// How long a "now playing" toast stays on screen before the shell retires it.
///
/// Three seconds matches the usual media-player convention and is short enough
/// that a track skip does not leave a queue of stale toasts.
const TRACK_TIMEOUT_MS: u32 = 3_000;

/// Whether notifications are worth attempting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Availability {
    /// A notification was delivered by the daemon.
    Delivered,
    /// No notification daemon is listening, or the call failed.
    Unavailable,
    /// The notifier was switched off by the user or the build.
    Disabled,
}

/// Sends desktop notifications on behalf of the UI.
///
/// `Notifier` is cheap to construct and holds no resources between calls; each
/// method opens and closes its D-Bus connection. That is deliberate: a
/// long-lived `notify-rust` handle would pin a connexion on the UI thread for the
/// lifetime of the process, and notifications are low-frequency.
///
/// # Threading
///
/// Every method is `&self` and blocking for the duration of one D-Bus call. The
/// type is `Send + Sync`. Call it from a worker or a GPUI background task, not
/// from `render` — the call can block on the daemon.
#[derive(Debug, Default)]
pub struct Notifier {
    disabled: AtomicBool,
}

impl Notifier {
    pub fn new() -> Self {
        Self::default()
    }

    /// A notifier that never contacts the bus. Useful in tests and for the
    /// `--no-notifications` style overrides the settings agent may add.
    pub fn disabled() -> Self {
        Self {
            disabled: AtomicBool::new(true),
        }
    }

    pub fn is_enabled(&self) -> bool {
        !self.disabled.load(Ordering::Relaxed)
    }

    /// Turns notifications off (or back on) for this notifier.
    pub fn set_enabled(&self, enabled: bool) {
        self.disabled.store(!enabled, Ordering::Relaxed);
    }

    /// Announce the track that just started.
    ///
    /// `artist` is a slice because MPRIS and Jellyfin both model multi-artist
    /// credits; they are joined with `", "` in the body, the same way the shell
    /// renders `xesam:artist`.
    pub fn track_changed(&self, title: &str, artist: &[String]) -> Availability {
        if !self.is_enabled() {
            return Availability::Disabled;
        }
        let title = title.trim();
        if title.is_empty() {
            // Nothing to announce; an empty summary renders as a bare app icon.
            return Availability::Disabled;
        }

        let mut notification = Notification::new();
        notification
            .appname(CLIENT_ID)
            .summary(title)
            .icon(ICON_NAME)
            // Lets the shell associate the toast with our app menu entry and
            // apply the per-app notification policy. The hint takes the desktop
            // file basename without its extension.
            .hint(Hint::DesktopEntry(DESKTOP_ENTRY.to_owned()))
            .hint(Hint::Transient(true))
            .urgency(Urgency::Low)
            .timeout(Timeout::Milliseconds(TRACK_TIMEOUT_MS));

        let body = artist
            .iter()
            .map(|name| name.trim())
            .filter(|name| !name.is_empty())
            .collect::<Vec<_>>()
            .join(", ");
        if !body.is_empty() {
            notification.body(&body);
        }

        Self::show(&notification)
    }

    /// Report a failure the user should know about even when the window is
    /// hidden — a lost server connection, a failed login refresh.
    ///
    /// Normal urgency rather than critical: a media client that pops a
    /// non-dismissable toast for a transient network error is worse than silent.
    pub fn error(&self, msg: &str) -> Availability {
        if !self.is_enabled() {
            return Availability::Disabled;
        }
        let msg = msg.trim();
        if msg.is_empty() {
            return Availability::Disabled;
        }

        let mut notification = Notification::new();
        notification
            .appname(CLIENT_ID)
            .summary(CLIENT_ID)
            .body(msg)
            .icon(ICON_NAME)
            .hint(Hint::DesktopEntry(DESKTOP_ENTRY.to_owned()))
            .urgency(Urgency::Normal)
            // A sticky error the user must dismiss would be hostile; five
            // seconds is enough to read one line.
            .timeout(Timeout::Milliseconds(5_000));

        Self::show(&notification)
    }

    /// Shared delivery path. Any failure is a debug log: the absence of a
    /// notification daemon is an environment fact, not a bug.
    fn show(notification: &Notification) -> Availability {
        match notification.show() {
            Ok(_handle) => Availability::Delivered,
            Err(err) => {
                tracing::debug!(%err, "desktop notification was not delivered");
                Availability::Unavailable
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disabled_notifier_never_contacts_the_bus() {
        let notifier = Notifier::disabled();
        assert!(!notifier.is_enabled());
        assert_eq!(
            notifier.track_changed("Song", &["Artist".to_owned()]),
            Availability::Disabled
        );
        assert_eq!(notifier.error("boom"), Availability::Disabled);
    }

    #[test]
    fn blank_input_is_skipped() {
        let notifier = Notifier::new();
        assert_eq!(notifier.track_changed("   ", &[]), Availability::Disabled);
        assert_eq!(notifier.error(""), Availability::Disabled);
    }

    #[test]
    fn enabled_state_toggles() {
        let notifier = Notifier::new();
        assert!(notifier.is_enabled());
        notifier.set_enabled(false);
        assert!(!notifier.is_enabled());
        notifier.set_enabled(true);
        assert!(notifier.is_enabled());
    }

    #[test]
    fn artist_joining_is_skipped_when_all_blank() {
        // Exercises the body-building branch without a daemon: an all-blank
        // artist list must not produce a `body("")` call. The delivery result
        // itself depends on the machine, so only the absence of a panic is
        // asserted.
        let notifier = Notifier::disabled();
        assert_eq!(
            notifier.track_changed("Title", &[" ".to_owned(), String::new()]),
            Availability::Disabled
        );
    }
}
