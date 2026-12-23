//! Player chrome icons.
//!
//! The player used to carry a second `Icon` enum and a second set of hand-drawn
//! paths, which is how one play triangle ended up heavier than the other and why
//! the transport and the shell's buttons never quite matched. There is one icon
//! set now — [`crate::library::shell_icons`] — and this module only keeps the
//! name the rest of the player imports.
//!
//! `Icon` is a superset of what the chrome draws; the transport uses the
//! playback variants, the top bar the window ones.

pub(super) use crate::library::shell_icons::{
    Icon,
    icon,
};
