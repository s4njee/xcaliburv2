//! Thumbnails (plan §6.3): the freedesktop cache shared with Dolphin, the decoders, and the
//! external `.thumbnailer` registry (not on Windows, which has none). Headless; the decoders run in the helper process.

pub mod cache;
pub mod generate;
pub mod helper;
pub mod media;
#[cfg(target_os = "linux")]
pub mod sandbox;
#[cfg(unix)]
pub mod thumbnailers;

pub use cache::{Flavor, Lookup, Source};
