//! System integration (plan §6.1): the session-bus service that makes xxplorer single-instance
//! and the system file manager, plus xdg-activation tokens for apps we launch (§6.2). Most
//! modules are for one system and find nothing on the others.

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
/// Windows needs no token to bring a program's window forward.
#[cfg(windows)]
pub mod activation {
    pub fn request_token(_: &str) -> Option<String> {
        None
    }
}
pub mod activity;
pub mod apfs;
#[cfg(target_os = "macos")]
pub mod app_info;
pub mod appearance;
pub mod ark_dnd;
#[cfg(unix)]
pub mod cli_tools;
#[cfg(target_os = "linux")]
pub mod clipboard;
#[cfg(target_os = "macos")]
#[path = "clipboard_macos.rs"]
pub mod clipboard;
#[cfg(windows)]
#[path = "clipboard_windows.rs"]
pub mod clipboard;
pub mod cloud;
#[cfg(unix)]
pub mod copied;
pub mod dbus;
pub mod diskutil;
pub mod downloads;
pub mod drive_tools;
pub mod drives;
pub mod dropped;
pub mod feedback;
#[cfg(target_os = "macos")]
pub mod finder_sidebar;
pub mod format;
#[cfg(target_os = "macos")]
pub mod get_info;
pub mod git;
pub mod icons;
#[cfg(target_os = "macos")]
pub mod image_text;
pub mod imager;
pub mod images;
pub mod inhibit;
pub mod jobview;
pub mod kernel_mount;
pub mod link_dnd;
pub mod login_servers;
#[cfg(target_os = "macos")]
pub mod media;
#[cfg(target_os = "macos")]
pub mod menu_bar_item;
pub mod mounts;
pub mod nearby;
pub mod network;
pub mod nfs;
pub mod notifications;
#[cfg(target_os = "macos")]
pub mod open_service;
#[cfg(target_os = "macos")]
pub mod openers;
#[cfg(windows)]
#[path = "openers_windows.rs"]
pub mod openers;
pub mod owner;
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
pub mod quit;
#[cfg(target_os = "macos")]
pub mod scripting;
pub mod send_to;
#[cfg(target_os = "macos")]
pub mod services;
pub mod share_info;
pub mod share_sheet;
pub mod site_headers;
#[cfg(target_os = "macos")]
pub mod spotlight;
#[cfg(unix)]
pub mod sync_clients;
pub mod tags;
#[cfg(all(target_os = "macos", feature = "test-socket"))]
pub mod test_input;
pub mod timemachine;
#[cfg(unix)]
pub mod udisks;
#[cfg(target_os = "macos")]
pub mod user_notifications;
#[cfg(windows)]
#[path = "user_notifications_windows.rs"]
pub mod user_notifications;
pub mod wake;
#[cfg(windows)]
pub use xx_winapi::drag_out;
#[cfg(windows)]
pub use xx_winapi::folder_opener;
#[cfg(windows)]
pub mod windows_app;
#[cfg(windows)]
pub mod windows_cli;
#[cfg(windows)]
pub mod windows_terminal;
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
    #[cfg(not(target_os = "linux"))]
    None
}

/// A name from what a program wrote or the system said: its bytes as they are, or on Windows,
/// where names aren't bytes, as text.
pub(crate) fn os_string(bytes: Vec<u8>) -> std::ffi::OsString {
    #[cfg(unix)]
    return std::os::unix::ffi::OsStringExt::from_vec(bytes);
    #[cfg(windows)]
    String::from_utf8_lossy(&bytes).into_owned().into()
}
