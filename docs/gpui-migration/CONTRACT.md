# GPUI Migration — Shared Contract

Read this before writing code. It is binding.

## Build gate

Every agent must leave the workspace compiling:

```sh
export CARGO_HOME=/home/li/Dev/tsukimi/.cargo-home
cargo build 2>&1 | tail -40
```

Toolchain is **nightly** (pinned in `rust-toolchain.toml`). `gpui-macros` uses
`str::trim_prefix`, which is unstable — stable rustc fails with `E0658`.

`CARGO_HOME` **must** point inside the repo. `~/.cargo` is mounted read-only on
this machine and `cargo` fails with `os error 30` otherwise.

## Architecture

```
crates/tsukimi          binary; main.rs is 3 lines. No logic belongs here.
crates/tsukimi-ui       GPUI views, widgets, windows. Depends on core + mpv.
crates/tsukimi-core     models, Jellyfin client, settings. No UI toolkit.
crates/tsukimi-mpv      libmpv playback + frame extraction. No UI toolkit.
crates/tsukimi-platform MPRIS, i18n, open-uri, notifications. No UI toolkit.
crates/tsukimi/src_legacy   OLD GTK CODE. Reference only. Never edit, never compile.
```

Dependency direction is strictly one-way: `ui -> {core, mpv, platform}`.
`core`, `mpv` and `platform` must never import `gpui`.

`src_legacy` is excluded from the crate (not declared in `main.rs`/`lib.rs`) and
is untracked work-in-progress reference. Do not add `mod` declarations for it.

## Ownership

Each agent owns exactly one area. **Do not edit files outside your area.** If you
need a change elsewhere, message `lead` instead of making it.

| Agent | Owns |
|---|---|
| core-models | `crates/tsukimi-core/src/models/**`, `.../error.rs` |
| core-client | `crates/tsukimi-core/src/client/**` |
| core-settings | `crates/tsukimi-core/src/settings/**` |
| mpv-player | `crates/tsukimi-mpv/**` |
| ui-foundation | `crates/tsukimi-ui/src/theme.rs`, `.../app.rs`, `.../window.rs` |
| ui-media | `crates/tsukimi-ui/src/media/**` |
| ui-library | `crates/tsukimi-ui/src/library/**` |
| platform | `crates/tsukimi-platform/**` |

`crates/tsukimi/Cargo.toml`, the root `Cargo.toml`, and `crates/tsukimi-ui/Cargo.toml`
belong to `lead`. Request additions.

## Naming and style

- `rustfmt.toml` uses `imports_granularity = "Crate"` and `imports_layout = "Vertical"`.
  Run `cargo +nightly fmt` on files you touch.
- Snake case for functions, `UpperCamel` for types. No `get_` prefix on accessors.
- Errors: `thiserror` in libraries, `anyhow` at boundaries.
- No `unwrap()`/`expect()` in library code except where an invariant is locally
  proven and documented with a `// SAFETY:`-style comment.
- Keep comments at the level of *why*, not *what*. Do not narrate obvious code.

## Hard technical constraints

1. **No GLib, no GTK, no GDK, no GObject, no GIO, no GSettings, no Pango, no
   GStreamer, no libadwaita** anywhere in the new crates. This is the whole point
   of the migration. `grep -r 'glib\|gtk\|adw' crates/tsukimi-{core,ui,mpv,platform}`
   must come back empty.
2. **GPUI on Linux has no GPU texture import.** `NativeView` and `Surface` are
   macOS-only (`gpui/src/window/native_view.rs`, `gpui/src/elements/surface.rs`).
   `ImageSource::Render` accepts only CPU BGRA bytes in an
   `image::Frame`/`RenderImage`. Therefore video frames arrive as CPU buffers.
3. **GPUI is nightly-only** and its Linux backend is split into
   `gpui_platform_linux` + `gpui_renderer_wgpu`, selected by `gpui_platform`.
   Use `gpui_platform::application()`, not `gpui::Application::new`.
4. `libmpv2` has **no** GLib dependency (only `libmpv2-sys`). It is the audio and
   video engine. Replace `gstreamer` usage with it.
5. `mpris-server` has **no** GLib dependency (zbus only). Keep it.
6. `gettext-rs` has **no** GLib dependency. Keep it.
7. `glycin` 3.x **does** depend on glib/gio unconditionally and must not be used.
   Decode images with `image` (already a gpui dependency).
8. Time is `chrono`. Durations in Jellyfin ticks are 100-ns units: `ticks / 10_000_000 = seconds`.

## Verification before you report done

```sh
export CARGO_HOME=/home/li/Dev/tsukimi/.cargo-home
cargo +nightly fmt --all
cargo build -p <your-crate> 2>&1 | tail -20
cargo clippy -p <your-crate> --all-targets 2>&1 | grep -E '^(error|warning: unused)' | head
```

Report: what you implemented, which files changed, build status, and anything you
could not do. Do not claim success without having run the build.
