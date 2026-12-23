# Icon assets

Every icon the UI draws is here. `lucide/*.svg` are Lucide's originals, embedded
with `include_bytes!` by `src/library/shell_icons.rs`; the shell, the player
chrome, the mini player and the detail page all import that one set
(`crate::library::shell_icons::{icon, Icon}`).

## Provenance

* Source: [Lucide](https://lucide.dev) `lucide` npm package, version 1.61.0.
* Licence: ISC. The upstream licence is vendored next to the icons as
  `LICENSE-lucide.txt`; it covers artwork only, not the surrounding Rust.
* Modified: only the wrapper. Each `.mjs` icon is a list of `[element, attrs]`
  pairs; the generator writes them into one `<svg>` with the standard Lucide
  root (`viewBox="0 0 24 24"`, `fill="none"`, `stroke="currentColor"`,
  `stroke-width="2"`, round caps and joins). Path data, rects and circles are
  byte-for-byte Lucide's.

## Why SVG and not painted paths

The set is drawn at 13–20 logical pixels, and GPUI rasterises an SVG to an alpha
mask that it tints and caches per (icon, size) in the window's sprite atlas. A
frame therefore costs a sprite quad, not a tessellation; the 24-unit grid and one
2 px stroke are what make the icons look like one family.

## Regenerating

From a machine with the npm package installed:

```sh
node assets/icons/generate.mjs /path/to/node_modules/lucide
```

The script regenerates the files already present, so upgrading Lucide is one
command. Adding a variant is two steps: add its name's `.svg` here (copy it from
the package with the wrapper above), then add the variant and its
`include_bytes!` row in `src/library/shell_icons.rs` — `Icon::source` matches
every variant, so the build fails until the artwork exists.
