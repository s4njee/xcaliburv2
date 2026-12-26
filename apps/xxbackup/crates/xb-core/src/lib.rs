//! Headless backup, restore and repository jobs for xxbackup.

use xb_format as _;
#[cfg(feature = "iroh")]
pub use xb_store::iroh::{ListenOptions, computer_id, listen};
pub use xb_store::serve::{ServeOptions, serve};

pub mod apps;
mod attributes;
pub mod backup;
pub mod browse;
pub mod check;
pub mod dedup;
pub mod drill;
pub mod dump;
pub mod engine;
pub mod files_cache;
pub mod fs_snapshot;
pub mod hooks;
pub mod job;
pub mod keys;
pub mod ledger;
pub mod lock;
mod parallel;
pub mod password;
pub mod preview;
mod process;
pub mod prune;
pub mod rekey;
pub mod repair;
pub mod replicate;
pub mod repository;
pub mod restore;
pub mod retention;
pub mod rewrite;
pub mod role;
pub mod scan;
pub mod select;
pub mod signing;
pub mod snapshots;
mod sqlite;
pub mod stats;
pub mod stdin;
pub mod tape;
pub mod thaw;
pub mod view;

pub use xc_core::resources::parse_size;

pub use xb_store::requests;
