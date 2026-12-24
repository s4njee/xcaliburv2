//! Headless backup, restore and repository jobs for xxbackup.

use xb_format as _;
use xb_store as _;

mod attributes;
pub mod backup;
pub mod browse;
pub mod check;
pub mod dedup;
pub mod dump;
pub mod engine;
pub mod files_cache;
pub mod job;
pub mod keys;
pub mod ledger;
pub mod lock;
pub mod password;
pub mod prune;
pub mod repository;
pub mod restore;
pub mod retention;
pub mod scan;
pub mod select;
pub mod signing;
pub mod snapshots;
mod sqlite;
pub mod stats;
pub mod stdin;

pub use xc_core::resources::parse_size;
