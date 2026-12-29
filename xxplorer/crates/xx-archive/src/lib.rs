//! Reading archives for xxplorer (plan-extract.md §3, §8): the system libarchive behind a safe
//! streaming [`Reader`], split-set discovery, and the 7z/unrar fallbacks for what libarchive
//! can't read. Headless; all writing and safety checks live in `xx-ops`.

pub mod external;
mod ffi;
#[cfg(windows)]
#[doc(hidden)]
pub mod locale_windows;
pub mod reader;
pub mod volumes;

// The bundled libarchive calls zstd-sys's and lzma-sys's libraries (build.rs), which nothing
// else names here.
#[cfg(windows)]
use {libbz2_rs_sys as _, libz_sys as _, lzma_sys as _, zstd_sys as _};
#[cfg(target_os = "macos")]
use {lzma_sys as _, zstd_sys as _};

pub use reader::{Error, Family, FormatInfo, Header, Kind, OpenOptions, Reader, version};
