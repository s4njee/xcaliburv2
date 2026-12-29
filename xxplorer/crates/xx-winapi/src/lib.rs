//! Headless Win32 boundary. Native handles and C layouts are managed here, not in the UI.

#![cfg(windows)]

pub mod apartment;
pub mod awake;
pub mod cancel;
pub mod clipboard;
pub mod cloud;
pub mod console;
pub mod crash;
pub mod directory;
pub mod drag_out;
pub mod drive_dialogs;
pub mod drive_health;
mod drive_leaving;
pub mod drops;
pub mod eject;
pub mod elevated;
pub mod errors;
pub mod file_identity;
pub mod folder_opener;
pub mod folder_watch;
mod id_list;
pub mod instance_pipe;
mod journal_lock;
pub mod known_folders;
pub mod limits;
mod management;
pub mod message;
pub mod names;
pub mod openers;
pub mod owner;
pub mod processes;
pub mod quick_access;
pub mod raw_disk;
pub mod refusal;
mod restart_manager;
mod rights;
pub mod search_index;
pub mod secrets;
pub mod send_to;
pub mod shares;
pub mod shell_icons;
pub mod shell_item;
pub mod shell_new;
mod shell_recycle;
pub mod shortcut;
pub mod side_streams;
pub mod taskbar;
#[cfg(feature = "test-cloud")]
pub mod test_cloud;
pub mod thumbnails;
pub mod toasts;
pub mod ui_preferences;
pub mod virtual_files;
pub mod volumes;
pub mod wake;
pub mod window_chrome;
