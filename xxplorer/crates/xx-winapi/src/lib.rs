//! Headless Win32 boundary. Native handles and C layouts are managed here, not in the UI.

#![cfg(windows)]

pub mod apartment;
pub mod clipboard;
pub mod directory;
pub mod errors;
pub mod file_identity;
pub mod instance_pipe;
mod journal_lock;
pub mod known_folders;
pub mod limits;
pub mod names;
mod private_directory;
pub mod processes;
mod restart_manager;
pub mod shell_item;
pub mod shell_new;
pub mod shell_recycle;
mod shortcut;
pub mod ui_preferences;
pub mod volumes;
pub mod window_chrome;
