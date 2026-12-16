//! Disk usage for xxplorer (plan-ncdu.md): a parallel scanner, a compact tree of what it found,
//! file-type classes, the treemap's layout, and ncdu JSON import and export. Headless; the treemap and list live in
//! `xx-ui/src/diskusage/`.

pub mod cache;
pub mod chunk;
pub mod classes;
pub mod devclean;
pub mod fs;
pub mod mounts;
pub mod ncdu;
pub mod protect;
pub mod scan;
pub mod total;
pub mod tree;
pub mod treemap;
pub mod verify;

pub use classes::Class;
pub use scan::{Progress, ScanOptions, firmlinked, scan, scan_path};
pub use total::total_size;
pub use tree::{Kind, NodeData, NodeId, ROOT, ScanError, ScanInfo, SizeMode, Tree, flags};
