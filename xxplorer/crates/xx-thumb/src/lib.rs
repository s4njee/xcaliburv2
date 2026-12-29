//! Thumbnails (plan §6.3): the freedesktop cache shared with Dolphin, the decoders, and the
//! external `.thumbnailer` registry (empty on Windows). Headless; the decoders run in the helper process.

pub mod cache;
#[cfg(windows)]
mod documents;
pub mod generate;
pub mod helper;
pub mod media;
#[cfg(target_os = "linux")]
pub mod sandbox;
pub mod thumbnailers;

pub use cache::{Flavor, Lookup, Source};
