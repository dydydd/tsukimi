//! Vector icons for the advanced-settings page.
//!
//! The GTK page used themed symbolic icons (`playback-options-symbolic`,
//! `skip-backwards-30-symbolic`, `large-brush-symbolic`, …). GPUI has no icon
//! theme, so the handful the page actually needs are drawn here with the same
//! stroke language as the transport icons. Local to this page rather than added
//! to `controls::icons`: their `Icon` enum is `pub(super)` to `controls`, and the
//! advanced page must not need a change to that module to draw a chevron.

use gpui::{
    AnyElement,
    Hsla,
    PathBuilder,
    canvas,
    point,
    prelude::*,
    px,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Icon {
    /// The speedometer on the speed and cache rows.
    Gauge,
    /// `skip-backwards-30-symbolic`.
    SkipBack,
    /// `skip-forward-30-symbolic`.
    SkipForward,
    /// `arrow-pointing-at-line-down-symbolic`, the subtitle position row.
    Position,
    /// `media-view-subtitles-symbolic`.
    Subtitle,
    /// `preferences-desktop-font-symbolic`.
    Font,
    /// The expander arrow, pointing down when closed and up when open.
    Chevron {
        open: bool,
    },
    /// `large-brush-symbolic`, the per-group reset affordance.
    Brush,
    /// The tick beside the selected option of an inline choice list.
    Check,
    /// The three text-justification glyphs for the subtitle style row.
    AlignLeft,
    AlignCenter,
    AlignRight,
}

pub(super) fn icon(kind: Icon, size: f32, color: Hsla) -> AnyElement {
    canvas(
        move |_, _, _| (),
        move |bounds, _, window, _| {
            let x = bounds.origin.x;
            let y = bounds.origin.y;
            let w = f32::from(bounds.size.width);
            let h = f32::from(bounds.size.height);
            let p = |nx: f32, ny: f32| point(x + px(nx * w), y + px(ny * h));
            let radii = |nx: f32, ny: f32| point(px(nx * w), px(ny * h));
            let mut s = PathBuilder::stroke(px((size / 12.0).clamp(1.1, 1.65)));
            match kind {
                Icon::Gauge => {
                    // An arc open at the bottom with a needle, like the legacy
                    // `speedometer5-symbolic`.
                    s.move_to(p(0.12, 0.74));
                    s.arc_to(radii(0.38, 0.38), px(0.), true, false, p(0.88, 0.74));
                    s.move_to(p(0.5, 0.72));
                    s.line_to(p(0.72, 0.42));
                }
                Icon::SkipBack | Icon::SkipForward => {
                    let flip = matches!(kind, Icon::SkipForward);
                    let q = |nx: f32, ny: f32| p(if flip { 1.0 - nx } else { nx }, ny);
                    s.move_to(q(0.22, 0.2));
                    s.line_to(q(0.22, 0.8));
                    s.move_to(q(0.78, 0.2));
                    s.line_to(q(0.36, 0.5));
                    s.line_to(q(0.78, 0.8));
                    s.line_to(q(0.78, 0.2));
                }
                Icon::Position => {
                    s.move_to(p(0.5, 0.14));
                    s.line_to(p(0.5, 0.62));
                    s.move_to(p(0.28, 0.44));
                    s.line_to(p(0.5, 0.66));
                    s.line_to(p(0.72, 0.44));
                    s.move_to(p(0.16, 0.82));
                    s.line_to(p(0.84, 0.82));
                }
                Icon::Subtitle => {
                    s.move_to(p(0.12, 0.24));
                    s.line_to(p(0.88, 0.24));
                    s.line_to(p(0.88, 0.76));
                    s.line_to(p(0.12, 0.76));
                    s.line_to(p(0.12, 0.24));
                    s.move_to(p(0.25, 0.56));
                    s.line_to(p(0.48, 0.56));
                    s.move_to(p(0.56, 0.56));
                    s.line_to(p(0.75, 0.56));
                }
                Icon::Font => {
                    s.move_to(p(0.2, 0.82));
                    s.line_to(p(0.5, 0.18));
                    s.line_to(p(0.8, 0.82));
                    s.move_to(p(0.3, 0.58));
                    s.line_to(p(0.7, 0.58));
                }
                Icon::Chevron { open } => {
                    if open {
                        s.move_to(p(0.24, 0.64));
                        s.line_to(p(0.5, 0.36));
                        s.line_to(p(0.76, 0.64));
                    } else {
                        s.move_to(p(0.24, 0.38));
                        s.line_to(p(0.5, 0.66));
                        s.line_to(p(0.76, 0.38));
                    }
                }
                Icon::Brush => {
                    // Handle plus a bristle wedge: the legacy `large-brush`.
                    s.move_to(p(0.74, 0.18));
                    s.line_to(p(0.48, 0.44));
                    s.move_to(p(0.52, 0.48));
                    s.line_to(p(0.24, 0.78));
                    s.line_to(p(0.62, 0.7));
                    s.line_to(p(0.52, 0.48));
                }
                Icon::Check => {
                    s.move_to(p(0.2, 0.54));
                    s.line_to(p(0.42, 0.76));
                    s.line_to(p(0.8, 0.26));
                }
                Icon::AlignLeft | Icon::AlignCenter | Icon::AlignRight => {
                    for (row, y) in [0.28_f32, 0.5, 0.72].into_iter().enumerate() {
                        let (start, end) = match (kind, row) {
                            // Centre: full line, short line, full line.
                            (Icon::AlignCenter, 0) => (0.18, 0.82),
                            (Icon::AlignCenter, 1) => (0.3, 0.7),
                            (Icon::AlignCenter, _) => (0.18, 0.82),
                            // Right: every line ends at the same edge.
                            (Icon::AlignRight, 0) => (0.18, 0.82),
                            (Icon::AlignRight, 1) => (0.32, 0.82),
                            (Icon::AlignRight, _) => (0.46, 0.82),
                            // Left: every line starts at the same edge.
                            (_, 0) => (0.18, 0.82),
                            (_, 1) => (0.18, 0.68),
                            (_, _) => (0.18, 0.54),
                        };
                        s.move_to(p(start, y));
                        s.line_to(p(end, y));
                    }
                }
            }
            if let Ok(path) = s.build() {
                window.paint_path(path, color);
            }
        },
    )
    .size(px(size))
    .into_any_element()
}
