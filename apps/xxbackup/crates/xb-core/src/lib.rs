//! Headless backup, restore and repository jobs for xxbackup.

use xb_format as _;
use xb_store as _;

mod attributes;
pub mod backup;
pub mod dedup;
pub mod files_cache;
pub mod job;
pub mod scan;
pub mod select;
