//! Process entry point: command line, logging, platform init, settings, and the
//! GPUI run loop.
//!
//! This is the only module that knows the application is a desktop app, so it is
//! where every process-wide side effect lives. Keeping it that way means the
//! views below it can be constructed in a test context with no display server.
//!
//! # What changed from the GTK build
//!
//! `src_legacy/arg.rs` initialised the GSK renderer, redirected GLib logging into
//! `tracing`, and toggled a GDK HDR flag. GSK and GLib are gone, so the renderer
//! flag is dropped rather than ported: `gpui_renderer_wgpu` has no
//! user-selectable backend on this path. The HDR flag belonged to `mutsumi`'s GDK
//! hook and is now a settings-driven mpv option, which the player crate owns.

use std::{
    env,
    fs::File,
    io,
    panic,
    path::PathBuf,
    sync::Mutex,
};

use clap::Parser;
use gpui::{
    App,
    Application,
    QuitMode,
};
use tracing::{
    error,
    info,
    warn,
};
use tracing_subscriber::{
    EnvFilter,
    fmt::time::ChronoLocal,
};
use tsukimi_core::settings::{
    Settings,
    SettingsHandle,
    migrate_from_gsettings,
};

use crate::theme::{
    Mode,
    Theme,
};

/// The levels `--log-level` accepts, in increasing verbosity.
const LOG_LEVELS: [&str; 5] = ["error", "warn", "info", "debug", "trace"];

/// Command line.
///
/// Mirrors `src_legacy/arg.rs` minus `--gsk-renderer`, which no longer has a
/// meaning. `--version` and `--help` come from clap, as before.
#[derive(Parser, Debug)]
#[command(version, about, long_about = None)]
pub struct Args {
    /// File to write the log to. If not specified, logs are written to stderr.
    #[clap(long, short = 'f')]
    pub log_file: Option<PathBuf>,

    /// Log level: error, warn, info, debug, trace.
    #[clap(long, short = 'l')]
    pub log_level: Option<String>,

    /// XDG_CACHE_HOME override.
    #[clap(long)]
    pub xdg_cache_home: Option<PathBuf>,

    /// Ignore the settings file and the previous release's dconf values.
    #[clap(long)]
    pub no_settings: bool,
}

impl Args {
    /// Installs the tracing subscriber, keeping the writer alive via the guard.
    ///
    /// A log file that cannot be opened is reported and then ignored: refusing to
    /// start because a path in a launcher file is stale would be a worse outcome
    /// than starting with stderr logging.
    fn init_tracing(&self) -> Option<TracingGuard> {
        let level = match self.log_level.as_deref() {
            Some(level) if LOG_LEVELS.contains(&level) => level,
            Some(other) => {
                // The GTK build fell back silently; a typo in a `.desktop` file
                // should be visible instead.
                eprintln!("tsukimi: unrecognised log level {other:?}; using info");
                "info"
            }
            None => "info",
        };

        // GPUI adds the complete asset URI (including the image query token)
        // even to URL-free transport errors. Report failures in http.rs instead.
        let filter = EnvFilter::builder().parse_lossy(format!(
            "{level},wgpu=warn,wgpu_hal=warn,gpui::asset_cache=off"
        ));

        let builder = tracing_subscriber::fmt()
            .with_timer(ChronoLocal::rfc_3339())
            .with_env_filter(filter);

        match &self.log_file {
            None => {
                builder.with_writer(io::stderr).init();
                Some(TracingGuard(None))
            }
            Some(path) => {
                let file = match File::create(path) {
                    Ok(file) => file,
                    Err(error) => {
                        eprintln!(
                            "tsukimi: could not open log file {}: {error}; logging to stderr",
                            path.display()
                        );
                        builder.with_writer(io::stderr).init();
                        return Some(TracingGuard(None));
                    }
                };
                builder
                    .with_ansi(false)
                    .with_writer(Mutex::new(file))
                    .init();
                Some(TracingGuard(Some(path.clone())))
            }
        }
    }

    /// Applies the `--xdg-cache-home` override before anything reads the cache.
    fn apply_cache_home(&self) {
        let Some(path) = &self.xdg_cache_home else {
            return;
        };
        // SAFETY: called before the GPUI run loop starts, so no other thread has
        // read the environment yet. GPUI spawns its threads inside `run`.
        unsafe { env::set_var("XDG_CACHE_HOME", path) };
        info!(path = %path.display(), "XDG_CACHE_HOME overridden");
    }
}

/// Keeps the log destination alive for the process lifetime.
///
/// `tracing`'s `File` writer buffers; the drop is where the last lines are
/// flushed, so this must outlive the run loop.
struct TracingGuard(Option<PathBuf>);

impl Drop for TracingGuard {
    fn drop(&mut self) {
        if let Some(path) = &self.0 {
            info!(path = %path.display(), "log stream closing");
        }
    }
}

/// Everything the run loop needs, resolved before the first window opens.
pub struct Boot {
    pub settings: SettingsHandle,
    /// Resolved at startup so the very first frame is themed. The root view
    /// refines it from the window's own appearance once the window exists.
    pub theme: Theme,
}

impl Boot {
    /// Loads settings, importing the GTK build's dconf values on first run.
    pub fn load(args: &Args) -> Self {
        let path = Settings::default_path();

        let (loaded, used_defaults) = if args.no_settings {
            info!("--no-settings: ignoring stored settings");
            (Settings::default(), true)
        } else {
            Settings::load_or_default(&path)
        };

        // A first run on a machine that ran the previous release: the schema is
        // gone but dconf still holds every value, so importing beats making the
        // user re-pick their theme, accent and server.
        let settings = match (used_defaults, args.no_settings) {
            (true, false) => migrate_from_gsettings().unwrap_or(loaded),
            _ => loaded,
        };

        if used_defaults && let Err(error) = settings.save(&path) {
            warn!(%error, "could not persist default settings");
        }

        info!(path = %path.display(), "settings ready");

        // The stored preference decides, except for `Auto`: the desktop's answer
        // is only knowable from a window, which does not exist yet, so that case
        // falls back to `Mode::system_mode`'s environment hint and `RootView::new`
        // re-resolves from the window's portal-backed appearance on first frame.
        let theme = Theme::from_settings(
            &settings.theme,
            Mode::from_preference(settings.theme.mode.as_preference()),
        );

        Self {
            settings: SettingsHandle::new(settings, path),
            theme,
        }
    }
}

fn log_startup(args: &Args) {
    info!(?args, "arguments");
    info!(
        version = tsukimi_core::version(),
        os = env::consts::OS,
        family = env::consts::FAMILY,
        arch = env::consts::ARCH,
        "application starting"
    );
}

/// Entry point. Blocks until the last window closes.
///
/// Returns nothing so `crates/tsukimi/src/main.rs` stays three lines. A failure
/// before the run loop is logged and ends the process; a failure inside it is
/// reported by GPUI itself.
pub fn run() {
    let args = Args::parse();
    args.apply_cache_home();

    let guard = args.init_tracing();

    log_startup(&args);

    panic::set_hook(Box::new(|info| {
        // Keep the old behaviour of printing the message and location, but go
        // through `tracing` so a panic in a release build lands in the log file
        // rather than on a terminal nobody is watching.
        let payload = info
            .payload()
            .downcast_ref::<&str>()
            .copied()
            .or_else(|| info.payload().downcast_ref::<String>().map(String::as_str))
            .unwrap_or("panic with a non-string payload");
        let location = info
            .location()
            .map(|location| format!("{}:{}", location.file(), location.line()))
            .unwrap_or_else(|| "<unknown>".to_string());
        error!(payload, location, "panic");
    }));

    // Text domain and locale. Must run before the first translated string is
    // built, which is the first render.
    tsukimi_platform::init();
    info!("platform integrations initialised");

    let boot = Boot::load(&args);
    info!(mode = ?boot.theme.mode, "theme resolved");

    let app: Application = gpui_platform::application();
    app.with_quit_mode(QuitMode::LastWindowClosed)
        .run(move |cx: &mut App| {
            install_http_client(cx);
            crate::window::open_main_window(boot.settings, cx);
            install_mpris(cx);
        });

    drop(guard);
}

/// Registers the MPRIS service once the application exists.
///
/// Bounded by `tsukimi_platform::mpris`'s own 5 s startup timeout, which only
/// elapses against a hung bus; an absent session bus fails immediately and
/// degrades to a log line. `NameTaken` is ordinary for a second instance and is
/// never fatal, so nothing here can panic or refuse to start.
fn install_mpris(cx: &mut App) {
    match crate::mpris_host::install(cx) {
        crate::mpris_host::MprisStatus::Running => {
            // Read back through the installed global rather than trusting the
            // start result alone: this is the only line that shows the handle
            // actually reached the service that owns it.
            let serving = cx
                .try_global::<crate::mpris_host::MprisService>()
                .is_some_and(crate::mpris_host::MprisService::is_running);
            info!(
                serving,
                "MPRIS registered as org.mpris.MediaPlayer2.tsukimi"
            );
        }
        crate::mpris_host::MprisStatus::NameTaken => {
            info!("MPRIS left to the instance that already owns the bus name");
        }
        crate::mpris_host::MprisStatus::Unavailable(reason) => {
            warn!(%reason, "MPRIS disabled; desktop media controls will not work");
        }
    }
}

/// Installs the reqwest-backed client GPUI needs for remote images.
///
/// Without this, `img()` with a URI source fetches through `NullHttpClient`,
/// whose `send` always fails: every Jellyfin poster would render blank.
fn install_http_client(cx: &mut App) {
    let user_agent = format!("{}/{}", tsukimi_core::CLIENT_ID, tsukimi_core::version());
    match crate::http::ReqwestHttpClient::new(user_agent) {
        Ok(client) => {
            info!("http client installed");
            cx.set_http_client(client);
        }
        Err(error) => warn!(
            %error,
            "no http client installed; remote images will not load"
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn log_levels_are_the_documented_set() {
        assert_eq!(LOG_LEVELS, ["error", "warn", "info", "debug", "trace"]);
    }

    #[test]
    fn args_parse_the_legacy_long_flags() {
        let args = Args::try_parse_from([
            "tsukimi",
            "--log-file",
            "/tmp/x.log",
            "--log-level",
            "debug",
            "--xdg-cache-home",
            "/tmp/cache",
            "--no-settings",
        ])
        .expect("documented flags must parse");

        assert_eq!(args.log_file, Some(PathBuf::from("/tmp/x.log")));
        assert_eq!(args.log_level.as_deref(), Some("debug"));
        assert_eq!(args.xdg_cache_home, Some(PathBuf::from("/tmp/cache")));
        assert!(args.no_settings);
    }

    #[test]
    fn short_flags_match_the_legacy_cli() {
        let args = Args::try_parse_from(["tsukimi", "-f", "/tmp/x.log", "-l", "warn"])
            .expect("short flags must parse");
        assert_eq!(args.log_file, Some(PathBuf::from("/tmp/x.log")));
        assert_eq!(args.log_level.as_deref(), Some("warn"));
    }

    #[test]
    fn gsk_renderer_is_gone_on_purpose() {
        // A stale launcher entry that still passes it must fail loudly: the
        // flag no longer has any effect, and silently accepting it would hide a
        // configuration that the user believes is doing something.
        assert!(Args::try_parse_from(["tsukimi", "--gsk-renderer", "gl"]).is_err());
    }

    #[test]
    fn no_settings_still_produces_a_usable_handle() {
        let args = Args::try_parse_from(["tsukimi", "--no-settings"]).expect("flag parses");
        let boot = Boot::load(&args);
        assert_eq!(boot.settings.settings(), Settings::default());
    }
}
