//! Blackbird: the GUI kit xxplorer, xxtract, xxbackup and xxdu share (BLACKBIRD, plan §3).
//!
//! - [`theme`]: the five themes (Blackbird dark and light, mkit dark and light, high contrast)
//!   as one [`theme::Palette`], each app's Blackbird [`theme::Accent`], and mkit's theme for its
//!   components.
//! - [`fonts`]: Geist and IBM Plex, bundled.
//! - [`scale`]: the UI scale every design size goes through.
//! - [`csd`]: client-side window decorations: edge, rounding, shadow and edge resize.
//! - [`widgets`] and [`bb`]: Blackbird's element builders and components.

pub mod bb;
pub mod csd;
pub mod fonts;
pub mod scale;
pub mod theme;
pub mod widgets;

pub use theme::{Accent, Choice, Palette, Scheme};
