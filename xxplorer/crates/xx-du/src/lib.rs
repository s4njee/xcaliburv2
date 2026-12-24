//! Disk usage for xxplorer (plan-ncdu.md): a parallel scanner, a compact tree of what it found,
//! file-type classes, the treemap's layout, and ncdu JSON import and export. Headless; the treemap and list live in
//! `xx-ui/src/diskusage/`.

#[cfg_attr(windows, path = "cache_windows.rs")]
pub mod cache;
pub mod chunk;
pub mod classes;
pub mod devclean;
pub mod fs;
#[cfg_attr(windows, path = "mounts_windows.rs")]
pub mod mounts;
mod native_name;
pub mod ncdu;
#[cfg(unix)]
pub mod protect;
pub mod scan;
#[cfg(unix)]
pub mod total;
pub mod tree;
pub mod treemap;
#[cfg_attr(windows, path = "verify_windows.rs")]
pub mod verify;

pub use classes::Class;
pub use scan::{Progress, ScanOptions, firmlinked, scan, scan_path};
#[cfg(unix)]
pub use total::total_size;
pub use tree::{Kind, NodeData, NodeId, ROOT, ScanError, ScanInfo, SizeMode, Tree, flags};
