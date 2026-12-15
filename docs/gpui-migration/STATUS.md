# GPUI Migration — Status

Committed as `f334f3d`, then extended by the parallel work described below.
Working tree as of this update: branch `gpui-rewrite`.

## What works

The application builds, tests and runs as a GPUI program:

| Check | Result |
|---|---|
| `cargo build --workspace` | passes |
| `cargo test --workspace` | 379 tests, 0 failures |
| `cargo clippy` on new crates | 0 errors |
| Runtime on Wayland | window opens, stays up, exits 124 under `timeout` |
| GLib/GTK in new crates | none (comment mentions only) |
| `gpui` imported by core/mpv/platform | none |
| MPRIS on the session bus | registers as `org.mpris.MediaPlayer2.tsukimi` |
| `xgettext` extraction | 205 msgids, 260 source refs from `tsukimi-ui` |

Runtime log confirms the full boot path: platform init, 77 settings migrated
from GSettings, theme resolved, HTTP client installed, window opened,
llvmpipe adapter selected (this machine has no `/dev/dri`), font resolved.
Persistence verified by pointing `XDG_CONFIG_HOME` at a writable directory and
reading back a real `settings.toml`.

## Closed in the follow-up round

| Item | Outcome |
|---|---|
| Retired GTK crates | `danmakw`, `mutsumi`, `mutsumi-prelude` deleted (110 files); workspace deps 71 → 40 |
| Emby support | restored in the client: 6 legacy `ServerType::Emby` arms + 2 guards, 37 new tests |
| MPRIS | wired and proven on the live bus; `Quit` drives a real process exit |
| Danmaku catalogue | `tsukimi-core::danmaku` + UI adapter; credentials via env or gated `yzlm` |
| UI i18n | ~200 call sites translated; extraction pipeline repaired |

## Known gaps

These are seams, not silent stubs. Each is a missing wiring point with a
defined boundary.

1. **No player UI is constructed.** `PlayerView` and `NowPlaying` exist and
   compile but nothing instantiates them, so the bottom bar renders its
   placeholder. MPRIS is wired to a `Transport` seam that has no implementation
   installed, which is why transport commands are plumbed but unproven.
   This is the single largest remaining gap before the app is usable.
2. **Danmaku authentication is unverified.** Mapping is fixture-tested; no
   credential exists in this checkout, so the three calls have never touched the
   live API. A release build must pass `--features danmaku-bundled-secret` and
   have `TSUKIMI_DANDANPLAY_APPID` set **at compile time** (`option_env!`), else
   search reports `Unavailable` by design.
3. **Emby is untested against a live server.** Request construction is
   unit-tested against the legacy protocol. Unverified: whether current Emby
   accepts unquoted auth headers, whether `/emby/` still prefixes every
   endpoint, whether `api_key` is still the parameter name, and `ListItemIds`
   behaviour. `Account` has no `server_type` field, so `from_account()`
   falls back to `ServerType::default()` = **Emby**; the UI hardcodes
   `Jellyfin` at its two call sites, so no live bug exists, but the fallback is
   a trap with a pinning test that will fail the day the field is added.
4. **`t!` / `t_fmt!` macros are not extractable.** `xgettext`'s Rust parser does
   not descend into macro token trees, so macro call sites are permanently
   untranslatable. All UI code uses the function forms; the macros are unused
   and documented as deprecated in `i18n.rs`.
5. **Now-playing cover art.** `QueueEntry` carries no image URL because
   building one needs the client. The view takes the URL from whoever builds
   the queue; the slot renders a placeholder when absent.
6. **Player features not ported.** Transcode fallback on `EndFile{Error}`,
   intro/outro skip segments, and chapters. Chapters are blocked on
   `tsukimi-mpv` not observing `chapter-list`; the other two need the item and
   the client, so they belong above the player.
7. **GPU video path.** Frames are CPU BGRA through
   `MPV_RENDER_API_TYPE_SW`. GPUI exposes no texture import on Linux, so this
   is the only working route today. `FrameSink` is the seam.
8. **D-Bus activation.** No `.service` file and no `DBusActivatable`, so a
   second launch does not forward to a running instance. Recorded explicitly
   as `desktop::DBUS_ACTIVATABLE = false`.
9. **Translations coverage.** 205 msgids extract, 60 of which already have
   legacy translations. 135 are new and untranslated until Weblate catches up.

## Decisions worth revisiting

- **The old GTK crates (`mutsumi`, `danmakw`) are still workspace members** and
  still build, though nothing in the new tree references them. They keep the
  build honest about what has been retired only if they are removed
  deliberately; until then `cargo build` compiles code nothing links.
- **The GSettings schema is still installed** so the one-time migration works.
  It should be dropped once users have upgraded.
- **`danmaku-bundled-secret` is off by default.** Flipping it on would make every
  ordinary build pull the obfuscation crate and ship secret material, which is
  the property the split deliberately protects. The cost is a packaging landmine:
  a release built without the feature has danmaku search permanently
  unavailable. The failure is self-announcing in the UI, so it is a docs problem
  rather than a silent one.
- **`Client::init` in `dandanapi-client` is process-global and the first
  credential wins.** A second `init` returns an error the old code swallowed, so
  two catalogs with different appids would both sign as the first. This now
  raises `DanmakuError::CredentialConflict` instead. Consequence: a running
  process cannot be re-keyed, so a future "paste an appid in settings" feature
  needs a restart, not a re-construct.

## Verification commands

```sh
export CARGO_HOME=/home/li/Dev/tsukimi/.cargo-home   # ~/.cargo is read-only here
cd /home/li/Dev/tsukimi

cargo build --workspace
cargo test --workspace
XDG_CONFIG_HOME=$(mktemp -d) timeout 10 ./target/debug/tsukimi
```

The toolchain is nightly (see `rust-toolchain.toml`).
