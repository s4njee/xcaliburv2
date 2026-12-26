//! xxplorer core model. Headless: no GPUI types (plan §4.1).
//! What is `cfg(unix)` here has no Windows version yet (backlog, "Windows").

#[macro_use]
mod setting_tokens;

pub mod access;
pub mod alias;
pub mod cloud;
pub mod config;
#[cfg(unix)]
pub mod copied;
pub mod data_format;
pub mod dates;
pub mod destinations;
pub mod diagnostics;
pub mod dirs;
pub mod disk_usage_prefs;
pub mod draft;
pub mod entry;
pub mod facet;
pub mod folder_size;
pub mod folder_tree;
pub mod frecency;
pub mod fs;
pub mod fuzzy;
pub mod group;
pub mod hidden;
pub mod history;
pub mod image_text;
pub mod info;
pub mod keymap;
pub mod libraries;
pub mod listing;
#[cfg(windows)]
mod local_metadata;
pub mod localized;
pub mod logs;
pub mod media;
pub mod name_pattern;
pub mod names;
pub mod notes;
mod numbers;
pub mod pairs;
pub mod path_codec;
pub mod paths;
pub mod pinned;
pub mod plugged;
pub mod problem;
pub mod rename;
pub mod searches;
pub mod servers;
pub mod session;
pub mod shares;
pub mod smart_folder;
pub mod sort;
pub mod tags;
pub mod terminal;
pub mod versions;
pub mod view;
#[cfg(windows)]
pub mod windows_identity;
#[cfg(windows)]
pub mod windows_listing;
#[cfg(windows)]
pub mod windows_path;
#[cfg(windows)]
mod windows_state;
pub mod worker;

pub use entry::{Entry, EntryKind};
pub use listing::{BandMode, Listing};
pub use media::Media;
pub use numbers::{format_count, format_count_short, format_size};
pub use sort::natural_cmp;
pub use view::{
    Column, FolderType, IconStyle, Rows, SortKey, SortSpec, ViewMode, ViewSettings, ViewStore,
};

/// The version of SQLite in this program, or of the system's.
pub fn sqlite_version() -> &'static str {
    rusqlite::version()
}
