# GPUI Migration — Status

Committed as `f334f3d` on branch `gpui-rewrite`.

## What works

The application builds, tests and runs as a GPUI program:

| Check | Result |
|---|---|
| `cargo build --workspace` | passes |
| `cargo test --workspace` | 288 tests, 0 failures |
| `cargo clippy` on new crates | 0 errors |
| Runtime on Wayland | window opens, stays up, exits 124 under `timeout` |
| GLib/GTK in new crates | none (comment mentions only) |
| `gpui` imported by core/mpv/platform | none |

Runtime log confirms the full boot path: platform init, 77 settings migrated
from GSettings, theme resolved, HTTP client installed, window opened,
llvmpipe adapter selected (this machine has no `/dev/dri`), font resolved.
Persistence verified by pointing `XDG_CONFIG_HOME` at a writable directory and
reading back a real `settings.toml`.

## Known gaps

These are seams, not silent stubs. Each is a missing wiring point with a
defined boundary.

1. **Danmaku catalogue.** `media::danmaku_search::DanmakuCatalog` is a trait
   with three calls; nothing implements it. Until `tsukimi-core` does, the
   dialog reports `Unavailable`, which matches the old `SecretNotExist` path.
2. **Now-playing cover art.** `QueueEntry` carries no image URL because
   building one needs the client. The view takes the URL from whoever builds
   the queue; the slot renders a placeholder when absent.
3. **Player features not ported.** Transcode fallback on `EndFile{Error}`,
   intro/outro skip segments, and chapters. Chapters are blocked on
   `tsukimi-mpv` not observing `chapter-list`; the other two need the item and
   the client, so they belong above the player.
4. **MPRIS is not called yet.** `tsukimi-platform` implements and has proven
   the server against the live session bus, but nothing constructs it, because
   the shell has no single playback owner to implement `MprisHost` on.
5. **GPU video path.** Frames are CPU BGRA through
   `MPV_RENDER_API_TYPE_SW`. GPUI exposes no texture import on Linux, so this
   is the only working route today. `FrameSink` is the seam.
6. **D-Bus activation.** No `.service` file and no `DBusActivatable`, so a
   second launch does not forward to a running instance. Recorded explicitly
   as `desktop::DBUS_ACTIVATABLE = false`.
7. **i18n extraction.** `po/POTFILES` still lists the pre-rewrite GTK paths, so
   new msgids are not picked up until meson grows a Rust extraction step.

## Decisions worth revisiting

- **The old GTK crates (`mutsumi`, `danmakw`) are still workspace members** and
  still build, though nothing in the new tree references them. They keep the
  build honest about what has been retired only if they are removed
  deliberately; until then `cargo build` compiles code nothing links.
- **The GSettings schema is still installed** so the one-time migration works.
  It should be dropped once users have upgraded.
- **Emby support was dropped** by `tsukimi-core`. This is now a Jellyfin
  client; carrying untested Emby branches forward was judged worse than
  removing them. Restoring it is roughly twenty lines in the auth header and
  endpoint helpers.

## Verification commands

```sh
export CARGO_HOME=/home/li/Dev/tsukimi/.cargo-home   # ~/.cargo is read-only here
cd /home/li/Dev/tsukimi

cargo build --workspace
cargo test --workspace
XDG_CONFIG_HOME=$(mktemp -d) timeout 10 ./target/debug/tsukimi
```

The toolchain is nightly (see `rust-toolchain.toml`).
