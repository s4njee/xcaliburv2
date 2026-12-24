//! System integration (plan §6.1): the session-bus service that makes xxplorer single-instance
//! and the system file manager, plus xdg-activation tokens for apps we launch (§6.2). On Windows,
//! so far, the single instance, its arguments and terminals.

#[cfg(target_os = "linux")]
pub mod activation;
#[cfg(target_os = "macos")]
pub mod activation {
    pub fn request_token(_: &str) -> Option<String> {
        None
    }

    /// Forget the files this app put there, and no other app's (S36). Main thread.
    pub fn forget_recent() {
        use objc2_app_kit::NSDocumentController;
        if let Some(main) = objc2::MainThreadMarker::new() {
            // SAFETY: the sender of this action may be nil.
            unsafe {
                NSDocumentController::sharedDocumentController(main).clearRecentDocuments(None)
            };
        }
    }

    /// Put an opened file among the system's recent ones (MAC-S9). Main thread.
    pub fn note_recent(file: &std::path::Path) {
        use objc2_app_kit::NSDocumentController;
        use objc2_foundation::NSURL;
        let main = objc2::MainThreadMarker::new();
        if let (Some(main), Some(url)) = (main, NSURL::from_file_path(file)) {
            NSDocumentController::sharedDocumentController(main).noteNewRecentDocumentURL(&url);
        }
    }
}
#[cfg(unix)]
pub mod activity;
#[cfg(unix)]
pub mod apfs;
#[cfg(target_os = "macos")]
pub mod app_info;
#[cfg(unix)]
pub mod appearance;
#[cfg(unix)]
pub mod ark_dnd;
#[cfg(unix)]
pub mod cli_tools;
#[cfg(target_os = "linux")]
pub mod clipboard;
#[cfg(target_os = "macos")]
#[path = "clipboard_macos.rs"]
pub mod clipboard;
#[cfg(unix)]
pub mod cloud;
#[cfg(unix)]
pub mod copied;
#[cfg(unix)]
pub mod dbus;
#[cfg(unix)]
pub mod diskutil;
#[cfg(unix)]
pub mod downloads;
#[cfg(unix)]
pub mod drive_tools;
#[cfg(unix)]
pub mod drives;
#[cfg(unix)]
pub mod feedback;
#[cfg(target_os = "macos")]
pub mod finder_sidebar;
#[cfg(unix)]
pub mod format;
#[cfg(target_os = "macos")]
pub mod get_info;
#[cfg(unix)]
pub mod git;
#[cfg(unix)]
pub mod icons;
#[cfg(target_os = "macos")]
pub mod image_text;
#[cfg(unix)]
pub mod imager;
#[cfg(unix)]
pub mod images;
#[cfg(unix)]
pub mod inhibit;
#[cfg(unix)]
pub mod jobview;
#[cfg(unix)]
pub mod kernel_mount;
#[cfg(unix)]
pub mod link_dnd;
#[cfg(unix)]
pub mod login_servers;
#[cfg(target_os = "macos")]
pub mod media;
#[cfg(target_os = "macos")]
pub mod menu_bar_item;
#[cfg(unix)]
pub mod mounts;
#[cfg(unix)]
pub mod nearby;
#[cfg(unix)]
pub mod network;
#[cfg(unix)]
pub mod nfs;
#[cfg(unix)]
pub mod notifications;
#[cfg(target_os = "macos")]
pub mod open_service;
#[cfg(target_os = "macos")]
pub mod openers;
#[cfg(target_os = "macos")]
pub mod pictures;
#[cfg(target_os = "linux")]
pub mod plasma_activities;
#[cfg(target_os = "linux")]
pub mod print;
#[cfg(target_os = "macos")]
pub mod quick_look;
#[cfg(target_os = "macos")]
pub mod quick_look_view;
#[cfg(unix)]
pub mod quit;
#[cfg(target_os = "macos")]
pub mod scripting;
#[cfg(unix)]
pub mod send_to;
#[cfg(target_os = "macos")]
pub mod services;
#[cfg(unix)]
pub mod share_info;
#[cfg(unix)]
pub mod share_sheet;
#[cfg(unix)]
pub mod site_headers;
#[cfg(target_os = "macos")]
pub mod spotlight;
#[cfg(unix)]
pub mod sync_clients;
#[cfg(unix)]
pub mod tags;
#[cfg(all(target_os = "macos", feature = "test-socket"))]
pub mod test_input;
#[cfg(unix)]
pub mod timemachine;
#[cfg(unix)]
pub mod udisks;
#[cfg(target_os = "macos")]
pub mod user_notifications;
#[cfg(unix)]
pub mod wake;
#[cfg(windows)]
pub mod windows_cli;
#[cfg(windows)]
pub mod windows_instance;
#[cfg(windows)]
pub mod windows_terminal;
#[cfg(unix)]
pub mod zfs;

/// The session bus for outgoing calls (job views, notifications), connected on first use and
/// shared. `None` without a session bus.
#[cfg(unix)]
pub fn session_bus() -> Option<zbus::blocking::Connection> {
    #[cfg(target_os = "linux")]
    {
        static BUS: std::sync::LazyLock<Option<zbus::blocking::Connection>> =
            std::sync::LazyLock::new(|| zbus::blocking::Connection::session().ok());
        BUS.clone()
    }
    #[cfg(target_os = "macos")]
    None
}
