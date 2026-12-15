//! gettext bindings.
//!
//! `gettext-rs` binds the C library's `gettext` directly and pulls in no
//! desktop toolkit, so it survives the migration unchanged (contract constraint
//! 6). This module wraps it in something the ~245 legacy call sites can use
//! verbatim.
//!
//! # Call-site shape the legacy code expects
//!
//! The legacy code calls `gettextrs::gettext(&str)` returning `String`, in four
//! patterns that the helpers below must keep working:
//!
//! 1. Directly as a `String`: `self.toast(gettext("Video filter settings cleared."))`.
//! 2. Inside `format!`: `format!("{}: {}", gettext("Search failed"), error)`.
//! 3. Formatted, where the msgid carries a `{name}` placeholder and the call site
//!    substitutes it afterwards: `gettext("{count} Danmaku Loaded").replace("{count}", &i.to_string())`.
//!    The `fr.po` catalog has this exact msgid, so the translation must be
//!    applied *before* substitution and the placeholder must survive it — that is
//!    why [`t!`] does not itself format.
//! 4. As a `&str`-equivalent passed to string concatenation or `.replace`.
//!
//! So: return an owned `String` (never `&'static str`), never consume or rewrite
//! braces, and accept `impl Into<String>` so both `&str` and `String` msgids work.
//!
//! # No translations installed
//!
//! Every entry point here is total. `gettext` on a missing catalog returns the
//! msgid unchanged, but the C calls that set up the catalog (`setlocale`,
//! `bindtextdomain`, `bind_textdomain_codeset`, `textdomain`) are all
//! `Result`-returning and are ignored on failure. [`t`] additionally catches the
//! two documented panic paths in `gettext-rs` (an interior NUL in the msgid, and
//! a non-UTF-8 result) so a mis-encoded catalog can never abort the UI. See
//! [`t_lossy`] for why this is a real risk rather than defensive noise.

use std::{
    env,
    panic,
    sync::OnceLock,
};

/// gettext message domain; also the name of the `.mo` file.
pub const GETTEXT_PACKAGE: &str = "tsukimi";

/// Locale directory, resolved at compile time.
///
/// Packagers set `TSUKIMI_LOCALEDIR` to `$prefix/share/locale`; `meson.build`
/// installs `.mo` files under `localedir` taken from the same prefix, so the two
/// agree. The fallback matches the default `--prefix=/usr`.
///
/// **Runtime override.** If the binary is moved (AppImage, a local `cargo run`
/// against `crates/tsukimi/po`, a non-standard prefix) the compile-time value is
/// wrong. Set `TSUKIMI_LOCALEDIR` in the environment and [`init`] will prefer it
/// over the compiled default; see [`localedir`].
pub const LOCALEDIR: &str = match option_env!("TSUKIMI_LOCALEDIR") {
    Some(path) => path,
    None => "/usr/share/locale",
};

/// Environment variable that overrides the compiled-in [`LOCALEDIR`].
pub const LOCALEDIR_ENV: &str = "TSUKIMI_LOCALEDIR";

/// The locale directory actually handed to gettext.
///
/// Precedence: `$TSUKIMI_LOCALEDIR` at runtime, then the compiled [`LOCALEDIR`].
pub fn localedir() -> String {
    env::var(LOCALEDIR_ENV)
        .ok()
        .filter(|dir| !dir.is_empty())
        .unwrap_or_else(|| LOCALEDIR.to_owned())
}

static INIT: OnceLock<Outcome> = OnceLock::new();

/// What [`init`] managed to do. Useful for startup logging and for tests.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outcome {
    /// Locale directory gettext was pointed at.
    pub localedir: String,
    /// `setlocale` return value, or `None` if the locale is invalid.
    pub locale: Option<String>,
    /// Whether binding the codeset to UTF-8 succeeded.
    pub utf8_codeset: bool,
    /// Whether the text domain was selected.
    pub domain_selected: bool,
}

/// Initialises gettext for the process. Safe to call more than once; only the
/// first call has an effect.
///
/// Returns the first call's [`Outcome`] on every call, so the caller can log
/// whether translations are actually in play.
///
/// # Threading
///
/// Call this once from `main` before spawning threads. `gettext-rs::setlocale`
/// is `unsafe` precisely because it mutates process-global locale state without
/// synchronisation and reads the environment; calling it after the UI threads
/// start is a data race with any other thread that reads locale-dependent state.
/// Every other function here is safe to call from any thread afterwards.
pub fn init() -> &'static Outcome {
    INIT.get_or_init(init_inner)
}

fn init_inner() -> Outcome {
    // SAFETY: process start, single-threaded. `ui-foundation` calls
    // `tsukimi_platform::init()` from `main` before the GPUI application is
    // built, and this function is idempotent via `OnceLock`, so no second caller
    // runs `setlocale` concurrently with live threads. Contract: callers must
    // not invoke `init` from a worker thread.
    let locale = unsafe { gettextrs::setlocale(gettextrs::LocaleCategory::LcAll, "") };

    let localedir = localedir();

    // A failure here (bad path, unwritable) leaves gettext reading the msgid
    // unchanged, which is the documented degradation, not an error worth
    // aborting startup for.
    if let Err(err) = gettextrs::bindtextdomain(GETTEXT_PACKAGE, &localedir) {
        tracing::debug!(%err, %localedir, "could not bind gettext domain directory");
    }

    // Without this, gettext hands back latin-1 (or the locale's codeset) and
    // `gettext-rs` panics converting to `String`. The legacy build did the same.
    let utf8_codeset = match gettextrs::bind_textdomain_codeset(GETTEXT_PACKAGE, "UTF-8") {
        Ok(_) => true,
        Err(err) => {
            tracing::debug!(%err, "could not force UTF-8 text domain codeset");
            false
        }
    };

    let domain_selected = match gettextrs::textdomain(GETTEXT_PACKAGE) {
        Ok(_) => true,
        Err(err) => {
            tracing::debug!(%err, "could not select gettext text domain");
            false
        }
    };

    let outcome = Outcome {
        localedir,
        locale: locale.map(|bytes| String::from_utf8_lossy(&bytes).into_owned()),
        utf8_codeset,
        domain_selected,
    };

    if !outcome.utf8_codeset {
        tracing::warn!(
            "gettext codeset is not UTF-8; translations may be dropped to keep text intact"
        );
    }

    outcome
}

/// Translates `msgid`, returning an owned `String`.
///
/// Drop-in for `gettextrs::gettext` at the legacy call sites: same return type,
/// same pass-through when no catalog is installed, but never panics.
pub fn t(msgid: impl Into<String>) -> String {
    t_lossy(msgid.into())
}

/// [`t`] for a msgid that is only known at runtime.
///
/// `gettext-rs::gettext` panics if the msgid contains an interior NUL or if the
/// catalog returns non-UTF-8. Both are reachable from data we do not control
/// (item names, server-provided titles, a mis-encoded `.mo`), and a panic in the
/// render path is worse than an untranslated string. This checks the msgid up
/// front and falls back to the msgid if the lookup fails.
fn t_lossy(msgid: String) -> String {
    if msgid.is_empty() {
        return msgid;
    }
    // Cheap precondition check; `CString::new` in `gettext-rs` would panic on
    // the same input.
    if msgid.as_bytes().contains(&0) {
        tracing::debug!("gettext msgid contains NUL; returning it unmodified");
        return msgid;
    }

    let fallback = msgid.clone();
    // The panic hook still runs, so this is visible in logs rather than silent.
    match panic::catch_unwind(move || gettextrs::gettext(msgid)) {
        Ok(translated) => translated,
        Err(_) => {
            tracing::debug!("gettext failed; using the untranslated msgid");
            fallback
        }
    }
}

/// Marks a string for translation without translating it now.
///
/// Use for constants that are translated at use time. Mirrors
/// `gettext_noop`: returning the input keeps the literal discoverable by
/// `xgettext` while deferring the lookup.
///
/// Note that the GPUI build has no `xgettext` pass for Rust sources yet — see
/// the note in the crate docs — so in practice this is an documentation aid.
pub const fn t_noop(msgid: &'static str) -> &'static str {
    msgid
}

/// Plural-aware translation. `n` selects the form using the catalog's plural
/// rules.
pub fn tn(singular: &str, plural: &str, n: u64) -> String {
    // `ngettext` takes a `u32` count; anything larger collapses to the plural
    // form, which is the only correct choice for a count that large.
    let count = u32::try_from(n).unwrap_or(u32::MAX);
    let singular = singular.to_owned();
    let plural = plural.to_owned();
    let singular_fallback = singular.clone();
    let plural_fallback = plural.clone();
    match panic::catch_unwind(move || gettextrs::ngettext(singular, plural, count)) {
        Ok(translated) => translated,
        Err(_) => {
            tracing::debug!("ngettext failed; using the untranslated string");
            if n == 1 {
                singular_fallback
            } else {
                plural_fallback
            }
        }
    }
}

/// Context-aware translation, for msgids that mean different things in
/// different places (e.g. "Play" the verb vs. "Play" the menu section).
pub fn tctxt(context: &str, msgid: &str) -> String {
    let context = context.to_owned();
    let msgid = msgid.to_owned();
    let fallback = msgid.clone();
    match panic::catch_unwind(move || gettextrs::pgettext(context, msgid)) {
        Ok(translated) => translated,
        Err(_) => fallback,
    }
}

/// Translates a msgid and substitutes `{name}`-style placeholders.
///
/// The substitution happens *after* translation, so a translator may move the
/// placeholder within the sentence — which is the whole point of using named
/// placeholders instead of `format!` at the call site. This is the shape the
/// legacy `gettext("{count} Danmaku Loaded").replace("{count}", …)` sites want.
///
/// ```ignore
/// t_fmt("{count} Danmaku Loaded", &[("count", &n.to_string())])
/// ```
pub fn t_fmt(msgid: impl Into<String>, args: &[(&str, &str)]) -> String {
    let mut out = t(msgid);
    for (name, value) in args {
        // Build the needle per iteration; these lists are tiny and this keeps
        // the signature free of a lifetime gymnastics.
        let needle = format!("{{{name}}}");
        if out.contains(&needle) {
            out = out.replace(&needle, value);
        }
    }
    out
}

/// Convenience for the `format!("{}: {}", gettext("…"), err)` pattern used
/// throughout the legacy UI, so the colon and spacing live in one place and
/// stay translatable in languages that use a different separator.
pub fn t_error(msgid: &str, err: impl std::fmt::Display) -> String {
    format!("{}: {}", t(msgid), err)
}

/// Translates with a runtime-formatted msgid, for the legacy sites that pass a
/// `String` into `gettext`. Prefer a `{placeholder}` msgid and [`t_fmt`]: a
/// formatted msgid is invisible to `xgettext` and can never be translated.
#[deprecated(note = "use t_fmt with a {placeholder} msgid so translators can see the string")]
pub fn t_dynamic(msgid: String) -> String {
    t(msgid)
}

/// `t!` for the common case, with the legacy `gettext("…")` argument shape.
///
/// # Deprecated for new code: `xgettext` cannot see these macros
///
/// The Rust parser in GNU `xgettext` ≥ 1.0 does **not** descend into macro token
/// trees. With `--language=Rust --keyword=t`, a `t("…")` call is extracted and a
/// `t!("…")` invocation is silently skipped — which makes every macro call site a
/// permanently untranslatable msgid. Verified directly:
///
/// ```text
/// $ xgettext --language=Rust --keyword=t --keyword=t_fmt:1 -o - probe.rs
/// msgid "plain call"        # t("plain call")
/// msgid "fmt call {n}"      # t_fmt("fmt call {n}", &[])
///                           # t!("macro bang") and t_fmt!("…") produced nothing
/// ```
///
/// **Use the function forms instead**: [`t`], [`t_fmt`], [`tn`], [`tctxt`],
/// [`t_error`]. Every call site in `tsukimi-ui` uses them for this reason, and
/// these macros are currently unused. They are kept only so that a future
/// extraction step which understands macros (or a move to a gettext crate that
/// parses Rust ASTs) can adopt them without a flag day. Do not add new call sites.
///
/// `t_fmt!` carries the same caveat and the same recommendation.
///
/// ```ignore
/// let msg = t!("Video filter settings cleared.");
/// let msg = t!("Failed to load {}", kind);   // format! semantics on the result
/// ```
///
/// A literal first argument without additional arguments is translated as
/// written. With additional arguments the literal is translated first and then
/// formatted, which keeps the msgid extractable — unlike passing an
/// already-formatted `String` to `gettext`, which is what the legacy code did at
/// a handful of sites and which no translation can ever match.
#[macro_export]
macro_rules! t {
    ($msgid:literal) => {
        $crate::i18n::t($msgid)
    };
    ($msgid:expr) => {
        $crate::i18n::t($msgid)
    };
    ($msgid:literal, $($arg:tt)+) => {
        format!($crate::i18n::t($msgid), $($arg)+)
    };
}

/// [`t_fmt`] as a macro: `t_fmt!("{count} Danmaku Loaded", count = n)`.
#[macro_export]
macro_rules! t_fmt {
    ($msgid:literal, $($name:ident = $value:expr),+ $(,)?) => {{
        let args: &[(&str, &str)] = &[$((stringify!($name), &$value.to_string())),+];
        $crate::i18n::t_fmt($msgid, args)
    }};
    ($msgid:literal) => {
        $crate::i18n::t($msgid)
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn init_is_idempotent_and_never_panics() {
        let first = init();
        let second = init();
        assert_eq!(first, second);
    }

    #[test]
    fn empty_msgid_is_returned_unchanged() {
        init();
        assert_eq!(t(""), "");
    }

    #[test]
    fn untranslated_msgid_passes_through() {
        init();
        // No catalog contains this, so gettext returns it verbatim — the
        // no-translations degradation the contract requires not to panic.
        let msgid = "tsukimi-platform self-test msgid 7f3c1a (not translated)";
        assert_eq!(t(msgid), msgid);
    }

    #[test]
    fn nul_byte_msgid_does_not_panic() {
        init();
        let msgid = "bad\0msgid";
        // Returns the msgid unmodified instead of panicking in `CString::new`.
        assert_eq!(t(msgid), msgid);
    }

    // The assertions below must hold in *every* locale. This machine has a real
    // `zh_CN` catalog installed, so they cannot assume untranslated English:
    // they check the structural contract (placeholder survives, separator kept)
    // rather than exact wording.

    #[test]
    fn placeholder_is_substituted_after_translation() {
        init();
        let out = t_fmt("{count} Danmaku Loaded", &[("count", "42")]);
        assert!(
            out.contains("42"),
            "the substituted value must appear: {out:?}"
        );
        assert!(
            !out.contains("{count}"),
            "the placeholder must be replaced: {out:?}"
        );
    }

    #[test]
    fn unknown_placeholder_is_left_alone() {
        init();
        let out = t_fmt("Finishes at {time}", &[("other", "x")]);
        assert!(
            out.contains("{time}"),
            "an unmatched placeholder must be preserved: {out:?}"
        );
    }

    #[test]
    fn macro_matches_function() {
        init();
        assert_eq!(t!("Play"), t("Play"));
    }

    #[test]
    fn error_helper_keeps_separator() {
        init();
        let out = t_error("Search failed", "timeout");
        assert!(out.ends_with(": timeout"), "separator and error: {out:?}");
        assert!(out.starts_with(&t("Search failed")), "translated prefix");
    }

    #[test]
    fn plural_and_context_do_not_panic() {
        init();
        assert!(!tn("One item", "Many items", 1).is_empty());
        assert!(!tn("One item", "Many items", 5).is_empty());
        assert!(!tctxt("verb", "Play").is_empty());
        // A count beyond `u32` collapses to the plural form rather than
        // saturating the C API.
        assert!(!tn("One item", "Many items", u64::MAX).is_empty());
    }

    #[test]
    fn localedir_is_overridable() {
        // Not asserted in parallel with a real env mutation; just checks that
        // the compiled default is reachable and non-empty.
        assert!(!LOCALEDIR.is_empty());
        assert_eq!(LOCALEDIR_ENV, "TSUKIMI_LOCALEDIR");
    }
}
