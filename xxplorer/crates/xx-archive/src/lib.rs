//! Reading archives for xxplorer (plan-extract.md §3, §8): the system libarchive behind a safe
//! streaming [`Reader`], split-set discovery, and the 7z/unrar fallbacks for what libarchive
//! can't read. Headless; all writing and safety checks live in `xx-ops`.

pub mod external;
mod ffi;
pub mod reader;
pub mod volumes;

pub use reader::{Error, Family, FormatInfo, Header, Kind, OpenOptions, Reader, version};
