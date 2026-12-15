//! Opening URIs and filesystem paths in the user's default handler.
//!
//! # Why this does not just call `open::that`
//!
//! The task calls for a *clear error when no handler exists*, and launcher exit
//! codes cannot deliver that. Measured on this machine (KDE Plasma, `xdg-open`
//! from `xdg-utils`):
//!
//! ```text
//! xdg-open bogusscheme123://x   -> hangs (timed out at 10s)
//! xdg-open /tmp/nonexistent.txt -> hangs (timed out at 10s)
//! gio open bogusscheme123://x   -> exit 2
//! kde-open5 bogusscheme123://x  -> hangs
//! ```
//!
//! and the `open` crate's own fallback walk masks the one launcher that *did*
//! answer: `xdg-open` exits 4 for "no handler" on some setups, but because the
//! walk retries `kde-open5` afterwards and `kde-open5` hangs, `open` returns
//! `Ok(())`. Measured through this crate's own API before the rewrite,
//! `that_detached_with_timeout` reported `Ok(())` in ~1.5 s for both a
//! nonexistent path and an unregistered scheme.
//!
//! So the strategy is inverted: ask the freedesktop MIME registry *before*
//! launching. `xdg-mime query default <type>` answers in milliseconds and
//! prints nothing when no handler is registered, which is exactly the fact we
//! need. Launching is then only attempted for targets that have a handler, and
//! the launch itself stays detached so a slow application cannot block the UI.
//!
//! If `xdg-mime` is unavailable the pre-check is skipped and we fall back to
//! launching, reporting only spawn failures — degraded, but never a false
//! "no handler" claim.

use std::{
    fmt,
    io,
    path::Path,
    process::{
        Command,
        Stdio,
    },
    thread::{
        self,
        JoinHandle,
    },
    time::Duration,
};

/// How long the handler probe may take before we give up and just launch.
const PROBE_TIMEOUT: Duration = Duration::from_secs(2);

/// How long the launcher is observed for an early failure.
const LAUNCH_OBSERVE: Duration = Duration::from_millis(400);

/// Why a target could not be handed to the desktop.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OpenError {
    /// The target is empty, blank, carries a control character, or (for a URI)
    /// has no scheme.
    InvalidTarget(String),
    /// A filesystem target does not exist. Reported separately from
    /// [`OpenError::NoHandler`] because the remedy is different: fix the path
    /// rather than register an application.
    NotFound(String),
    /// No application is registered for this target's type.
    ///
    /// The remedy is environmental, so the message names it.
    NoHandler { target: String, detail: String },
    /// A handler exists but the launcher could not start.
    LaunchFailed { target: String, detail: String },
}

impl fmt::Display for OpenError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidTarget(target) => {
                write!(f, "cannot open `{target}`: not a valid path or URI")
            }
            Self::NotFound(target) => {
                write!(f, "cannot open `{target}`: the path does not exist")
            }
            Self::NoHandler { target, detail } => write!(
                f,
                "cannot open `{target}`: no application is registered to handle it. {detail}"
            ),
            Self::LaunchFailed { target, detail } => {
                write!(f, "failed to open `{target}`: {detail}")
            }
        }
    }
}

impl std::error::Error for OpenError {}

impl OpenError {
    /// Whether the remedy is to install or configure a handler rather than retry.
    pub fn is_missing_handler(&self) -> bool {
        matches!(self, Self::NoHandler { .. })
    }
}

/// True when `target` looks like a URI with a scheme (`http:`, `file:`, ...).
pub fn has_scheme(target: &str) -> bool {
    let Some((scheme, _)) = target.split_once(':') else {
        return false;
    };
    let mut chars = scheme.chars();
    matches!(chars.next(), Some(c) if c.is_ascii_alphabetic())
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
}

fn validate(target: &str, require_scheme: bool) -> Result<&str, OpenError> {
    let trimmed = target.trim();
    if trimmed.is_empty() || target.chars().any(|c| c.is_control()) {
        return Err(OpenError::InvalidTarget(target.to_owned()));
    }
    if require_scheme && !has_scheme(trimmed) {
        return Err(OpenError::InvalidTarget(target.to_owned()));
    }
    // A launcher must never receive a target that looks like its own option.
    if trimmed.starts_with('-') {
        return Err(OpenError::InvalidTarget(target.to_owned()));
    }
    Ok(trimmed)
}

/// Runs `xdg-mime`, returning stdout or `None` if the tool is unusable.
///
/// `xdg-mime` is a shell script; it resolves the desktop's MIME database the same
/// way `xdg-open` does, so its answer is the one the launcher will act on.
fn xdg_mime(args: &[&str]) -> Option<String> {
    let mut child = Command::new("xdg-mime")
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;

    // Bound the probe: a wedged MIME database must not hang the caller.
    let deadline = std::time::Instant::now() + PROBE_TIMEOUT;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if std::time::Instant::now() < deadline => {
                thread::sleep(Duration::from_millis(5));
            }
            Ok(None) => {
                // Still running at the deadline: kill it and treat the probe as
                // unusable rather than reporting a false "no handler".
                let _ = child.kill();
                let _ = child.wait();
                tracing::debug!("xdg-mime probe timed out; skipping the handler pre-check");
                return None;
            }
            Err(err) => {
                tracing::debug!(%err, "xdg-mime probe failed");
                let _ = child.kill();
                return None;
            }
        }
    }

    let output = child.wait_with_output().ok()?;
    if !output.status.success() && output.stdout.is_empty() {
        // `xdg-mime query default` exits 0 even with no handler; a nonzero exit
        // with no stdout means the tool itself is unhappy. Treat as unknown.
        return None;
    }
    Some(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// Best-effort answer to "is any application registered for this target?".
///
/// `Some(true)` = a handler is registered. `Some(false)` = the registry answered
/// that none is. `None` = the registry could not be asked, so the caller must not
/// claim a missing handler.
fn has_registered_handler(target: &str) -> Option<bool> {
    // URIs are dispatched on their scheme.
    if has_scheme(target) {
        let Some((scheme, _)) = target.split_once(':') else {
            return Some(false);
        };
        let mime = format!("x-scheme-handler/{}", scheme.to_ascii_lowercase());
        let answer = xdg_mime(&["query", "default", &mime])?;
        let handler = answer.trim();
        // No fallback to `http`/`https`: a registered browser does not mean an
        // arbitrary scheme is handled, and pretending otherwise would reintroduce
        // the false success this module exists to prevent.
        return Some(!handler.is_empty());
    }

    // Files are dispatched on their detected MIME type. Ask for the type first;
    // `text/plain` is not assumed, because `xdg-mime` infers from the extension
    // exactly as the launcher would.
    let mime = xdg_mime(&["query", "filetype", target])?;
    let mime = mime.trim();
    if mime.is_empty() {
        return None;
    }
    let answer = xdg_mime(&["query", "default", mime])?;
    Some(!answer.trim().is_empty())
}

/// Confirms the hand-off and then leaves the application alone.
///
/// `open` is still doing the process work — inspecting its launcher list keeps
/// our behaviour aligned with other `open` users on the desktop — but the
/// decision to report failure is ours: `xdg-open`'s exit code is the only
/// trustworthy one, and only when it exits promptly.
fn launch(target: &str) -> Result<(), OpenError> {
    match open::that_detached_with_timeout(target, LAUNCH_OBSERVE) {
        Ok(()) => Ok(()),
        Err(err) => {
            let detail = err.to_string();
            if err.kind() == io::ErrorKind::NotFound {
                Err(OpenError::NoHandler {
                    target: target.to_owned(),
                    detail: "no desktop launcher (xdg-open/gio) was found on PATH".to_owned(),
                })
            } else {
                Err(OpenError::LaunchFailed {
                    target: target.to_owned(),
                    detail,
                })
            }
        }
    }
}

fn dispatch(target: &str, require_scheme: bool) -> Result<(), OpenError> {
    validate(target, require_scheme)?;

    // A path that is not there cannot be opened by any handler; say so plainly
    // instead of asking the MIME registry about a file it cannot stat.
    if !require_scheme && !Path::new(target).exists() {
        return Err(OpenError::NotFound(target.to_owned()));
    }

    match has_registered_handler(target) {
        Some(true) => launch(target),
        Some(false) => Err(OpenError::NoHandler {
            target: target.to_owned(),
            detail: "no desktop entry claims this type; set one with \
                     `xdg-mime default <app>.desktop <type>`, or install the \
                     application that should handle it."
                .to_owned(),
        }),
        // Registry could not be asked: launch and let the launcher decide.
        None => launch(target),
    }
}

/// Opens a URI such as `https://…` with the default handler.
///
/// Blocks for the handler probe plus a bounded launch observation (well under a
/// second on a healthy desktop). Call it off the render thread, or use
/// [`open_uri_in_background`].
pub fn open_uri(uri: &str) -> Result<(), OpenError> {
    dispatch(uri, true)
}

/// Opens a filesystem path with the default handler.
pub fn open_path(path: &Path) -> Result<(), OpenError> {
    let Some(path) = path.to_str() else {
        return Err(OpenError::InvalidTarget(path.display().to_string()));
    };
    dispatch(path, false)
}

/// Opens a URI on a helper thread, returning the join handle.
///
/// Prefer this from UI code: it never blocks the caller, and the caller can log
/// the eventual error.
pub fn open_uri_in_background(uri: &str) -> JoinHandle<Result<(), OpenError>> {
    let target = uri.to_owned();
    let spawn_target = target.clone();
    thread::Builder::new()
        .name("open-uri".to_owned())
        .spawn(move || open_uri(&spawn_target))
        .unwrap_or_else(|err| {
            thread::spawn(move || {
                Err(OpenError::LaunchFailed {
                    target,
                    detail: format!("could not start the open helper thread: {err}"),
                })
            })
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_schemes() {
        assert!(has_scheme("https://example.com/a"));
        assert!(has_scheme("file:///tmp/x.mp3"));
        assert!(has_scheme("jellyfin://item/1"));
        assert!(!has_scheme("/tmp/x.mp3"));
        assert!(!has_scheme("relative/path"));
        assert!(!has_scheme("1abc:def"));
    }

    #[test]
    fn rejects_blank_and_control_characters() {
        assert!(matches!(open_uri(""), Err(OpenError::InvalidTarget(_))));
        assert!(matches!(open_uri("   "), Err(OpenError::InvalidTarget(_))));
        assert!(matches!(
            open_uri("https://example.com/\nx"),
            Err(OpenError::InvalidTarget(_))
        ));
    }

    #[test]
    fn rejects_uri_without_scheme() {
        assert!(matches!(
            open_uri("/tmp/x.mp3"),
            Err(OpenError::InvalidTarget(_))
        ));
    }

    #[test]
    fn rejects_option_lookalikes() {
        // A target starting with `-` would be read as a launcher flag.
        assert!(matches!(
            open_path(Path::new("--version")),
            Err(OpenError::InvalidTarget(_))
        ));
    }

    /// The regression this module exists for: an unregistered scheme must be
    /// reported as a missing handler, not as success. On a machine without
    /// `xdg-mime` the registry cannot answer, so the assertion is skipped rather
    /// than asserting behaviour we cannot observe.
    #[test]
    fn unregistered_scheme_reports_no_handler() {
        if xdg_mime(&["query", "default", "x-scheme-handler/https"]).is_none() {
            eprintln!("skipping: xdg-mime is unavailable on this machine");
            return;
        }
        let scheme = "tsukimi-no-such-scheme-9f3c1a";
        let target = format!("{scheme}://probe");
        match open_uri(&target) {
            Err(err) => assert!(
                err.is_missing_handler(),
                "expected a missing-handler error, got: {err}"
            ),
            Ok(()) => panic!("an unregistered scheme must not report success"),
        }
    }

    #[test]
    fn missing_file_reports_not_found() {
        let path = std::env::temp_dir().join("tsukimi-no-such-file-9f3c1a.unknownext");
        match open_path(&path) {
            Err(OpenError::NotFound(_)) => {}
            other => panic!("a nonexistent path must report NotFound, got: {other:?}"),
        }
    }

    /// An undeterminable MIME type must not be reported as a missing handler.
    ///
    /// `xdg-mime query filetype` prints nothing for a file it cannot classify.
    /// That is "we do not know", not "nothing can open this", so the probe must
    /// decline to answer and let the launcher decide — a false "no handler" would
    /// stop the user opening files that would in fact open fine.
    ///
    /// (Constructing an *existing* file whose MIME type is known but unclaimed is
    /// not portable: `xdg-mime` falls back to `text/plain` sniffing, which almost
    /// always has a handler. The scheme case covers the false-negative contract;
    /// this covers the false-positive one.)
    #[test]
    fn unknown_file_type_is_not_reported_as_missing_handler() {
        if xdg_mime(&["query", "filetype", "/etc/hostname"]).is_none() {
            eprintln!("skipping: xdg-mime is unavailable on this machine");
            return;
        }
        let path = std::env::temp_dir().join("tsukimi-probe-undetermined.bin9");
        std::fs::write(&path, [0u8, 1, 2, 3, 0xff, 0xfe, 0, b'b', b'i', b'n'])
            .expect("write temp probe file");
        let probe = has_registered_handler(path.to_str().expect("utf-8 temp path"));
        let _ = std::fs::remove_file(&path);
        // Either the registry resolved a type (Some(_)) or it declined (None);
        // what must never happen is a confident "nobody can open this" that we
        // cannot substantiate.
        assert_ne!(
            probe,
            Some(false),
            "an unclassifiable file must not be reported as having no handler"
        );
    }

    #[test]
    fn registry_reports_a_handler_for_https() {
        // Guards the probe itself: if this regresses, the two tests above would
        // pass vacuously.
        if xdg_mime(&["query", "default", "x-scheme-handler/https"]).is_none() {
            eprintln!("skipping: xdg-mime is unavailable on this machine");
            return;
        }
        assert_eq!(
            has_registered_handler("https://example.com"),
            Some(true),
            "a desktop with a browser must report a https handler"
        );
    }

    #[test]
    fn display_messages_name_the_remedy() {
        let err = OpenError::NotFound("/tmp/x".to_owned());
        assert!(err.to_string().contains("does not exist"));

        let err = OpenError::NoHandler {
            target: "x".to_owned(),
            detail: "d".to_owned(),
        };
        assert!(err.to_string().contains("no application is registered"));

        let err = OpenError::LaunchFailed {
            target: "/tmp/x".to_owned(),
            detail: "denied".to_owned(),
        };
        assert!(!err.is_missing_handler());
        assert!(err.to_string().contains("denied"));
    }
}
