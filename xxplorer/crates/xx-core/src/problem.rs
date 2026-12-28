//! Why a folder can't be shown, in words and with the one action that helps (polish backlog
//! B7). Dolphin shows these in a message bar above the view; so does xxplorer.

use std::io;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Kind {
    /// The folder disappeared (deleted, moved, or its drive went away); its nearest existing
    /// parent is shown instead.
    Moved,
    /// The folder can't be read by this user.
    Denied,
    /// The path doesn't exist (typed, or from history).
    Missing,
    /// The folder is on a drive that is no longer mounted. `can_mount` when the drive is still
    /// attached.
    Unmounted { volume: String, can_mount: bool },
    /// The folder is on a network share whose connection dropped.
    Disconnected { server: String },
    /// The folder is on a network share that has stopped answering (share backlog N9): the
    /// listing is still waiting. Dismissing the bar keeps trying.
    NotResponding { server: String },
    /// macOS lists the Trash only for apps with Full Disk Access.
    TrashHidden,
    /// macOS's privacy protection refused the folder (MAC-P2). `full_disk`: only Full Disk
    /// Access opens it (Mail, Messages, other apps' data); otherwise it is one of the folders
    /// System Settings lists under Files and Folders (Desktop, Documents, Downloads, drives,
    /// servers, iCloud Drive).
    Protected { full_disk: bool },
    /// Anything else, with the system's words.
    Failed(String),
    /// The startup folder (S10) isn't there; Home is shown instead.
    StartupGone,
}

/// What the bar's button does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Remedy {
    Retry,
    GoUp,
    Mount,
    Reconnect,
    Disconnect,
    /// System Settings ▸ Privacy & Security ▸ Full Disk Access.
    AllowFullDiskAccess,
    /// System Settings ▸ Privacy & Security ▸ Files and Folders.
    AllowFolderAccess,
}

impl Remedy {
    pub fn label(self) -> &'static str {
        match self {
            Self::Retry => "Retry",
            Self::GoUp => "Go up",
            Self::Mount => "Mount",
            Self::Reconnect => "Reconnect",
            Self::Disconnect => "Disconnect",
            Self::AllowFullDiskAccess | Self::AllowFolderAccess => "Allow access…",
        }
    }

    /// The System Settings page the button opens, if it opens one.
    pub fn settings_page(self) -> Option<&'static str> {
        match self {
            Self::AllowFullDiskAccess => {
                Some("x-apple.systempreferences:com.apple.preference.security?Privacy_AllFiles")
            }
            Self::AllowFolderAccess => Some(
                "x-apple.systempreferences:com.apple.preference.security?Privacy_FilesAndFolders",
            ),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Severity {
    Info,
    Warning,
    Error,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Problem {
    pub kind: Kind,
    /// The folder the problem is about (for `Moved`, the one that went away).
    pub path: PathBuf,
}

impl Problem {
    pub fn new(kind: Kind, path: impl Into<PathBuf>) -> Self {
        Self {
            kind,
            path: path.into(),
        }
    }

    pub fn message(&self) -> String {
        let name = display_name(&self.path);
        match &self.kind {
            Kind::Moved => format!("“{name}” no longer exists; showing the folder that held it."),
            Kind::Denied if cfg!(target_os = "macos") => format!(
                "You don’t have permission to open “{name}”. For protected folders, check xxplorer’s access in System Settings › Privacy & Security."
            ),
            Kind::Denied => format!("You don't have permission to open “{name}”."),
            Kind::Missing => format!("“{}” doesn't exist.", self.path.display()),
            Kind::Unmounted { volume, .. } => {
                let there = if cfg!(windows) {
                    "connected"
                } else {
                    "mounted"
                };
                format!("“{volume}” isn't {there}.")
            }
            Kind::Disconnected { server } => format!("The connection to {server} was lost."),
            Kind::NotResponding { server } => {
                format!("“{server}” isn't responding. xxplorer keeps trying.")
            }
            Kind::TrashHidden => "macOS shows the Trash only to apps with Full Disk Access. Turn \
                 it on for xxplorer in System Settings, then reopen xxplorer. Moving items to \
                 the Trash and Undo work without it."
                .into(),
            Kind::Protected { full_disk: true } => format!(
                "macOS shows “{name}” only to apps with Full Disk Access. Turn it on for xxplorer \
                 in System Settings; this folder opens by itself once it's on."
            ),
            Kind::Protected { full_disk: false } => format!(
                "macOS hasn't let xxplorer into “{name}”. Turn it on in System Settings under \
                 Files and Folders; this folder opens by itself once it's on."
            ),
            Kind::Failed(detail) => format!("Can't open “{name}”: {detail}"),
            Kind::StartupGone => format!(
                "The startup folder “{}” isn't there; showing Home.",
                self.path.display()
            ),
        }
    }

    pub fn remedy(&self) -> Option<Remedy> {
        match &self.kind {
            Kind::Moved | Kind::StartupGone => None,
            Kind::Denied | Kind::Missing => Some(Remedy::GoUp),
            Kind::Unmounted {
                can_mount: true, ..
            } => Some(Remedy::Mount),
            Kind::Unmounted { .. } => Some(Remedy::GoUp),
            Kind::Disconnected { .. } => Some(Remedy::Reconnect),
            Kind::NotResponding { .. } => Some(Remedy::Disconnect),
            Kind::TrashHidden | Kind::Protected { full_disk: true } => {
                Some(Remedy::AllowFullDiskAccess)
            }
            Kind::Protected { full_disk: false } => Some(Remedy::AllowFolderAccess),
            Kind::Failed(_) => Some(Remedy::Retry),
        }
    }

    pub fn severity(&self) -> Severity {
        match self.kind {
            Kind::Moved | Kind::StartupGone => Severity::Info,
            Kind::TrashHidden
            | Kind::Protected { .. }
            | Kind::Denied
            | Kind::Unmounted { .. }
            | Kind::NotResponding { .. } => Severity::Warning,
            _ => Severity::Error,
        }
    }

    /// Whether the folder's contents could be listed anyway (the bar sits above them).
    pub fn shows_listing(&self) -> bool {
        matches!(
            self.kind,
            Kind::Moved | Kind::StartupGone | Kind::NotResponding { .. }
        )
    }
}

/// Sort a listing error into a kind. `network` is whether the folder is on a network share,
/// where I/O and timeout errors mean the connection is gone.
#[cfg(windows)]
pub fn classify(error: &io::Error, network: bool) -> Kind {
    // System error codes of a server or share that is gone, from winerror.h.
    const DROPPED: [i32; 14] = [
        51,   // ERROR_REM_NOT_LIST
        53,   // ERROR_BAD_NETPATH
        54,   // ERROR_NETWORK_BUSY
        55,   // ERROR_DEV_NOT_EXIST
        59,   // ERROR_UNEXP_NET_ERR
        64,   // ERROR_NETNAME_DELETED
        67,   // ERROR_BAD_NET_NAME
        121,  // ERROR_SEM_TIMEOUT
        1167, // ERROR_DEVICE_NOT_CONNECTED
        1222, // ERROR_NO_NETWORK
        1231, // ERROR_NETWORK_UNREACHABLE
        1232, // ERROR_HOST_UNREACHABLE
        1236, // ERROR_CONNECTION_ABORTED
        1256, // ERROR_HOST_DOWN
    ];
    match error.raw_os_error() {
        Some(code) if network && DROPPED.contains(&code) => Kind::Disconnected {
            server: String::new(),
        },
        // FVE_E_LOCKED_VOLUME: BitLocker has the drive. The doctor says so.
        Some(code) if code as u32 == 0x8031_0000 => Kind::Denied,
        // ERROR_DIRECTORY: the path is there, but not as a folder.
        Some(267) => Kind::Missing,
        _ if error.kind() == io::ErrorKind::PermissionDenied => Kind::Denied,
        _ if error.kind() == io::ErrorKind::NotFound => Kind::Missing,
        _ => Kind::Failed(plain(error)),
    }
}

/// Sort a listing error into a kind. `network` is whether the folder is on a network share,
/// where I/O and timeout errors mean the connection is gone.
#[cfg(unix)]
pub fn classify(error: &io::Error, network: bool) -> Kind {
    use rustix::io::Errno;
    let errno = error.raw_os_error().map(Errno::from_raw_os_error);
    let dropped = [
        Errno::NOTCONN,
        Errno::HOSTDOWN,
        Errno::HOSTUNREACH,
        Errno::NETDOWN,
        Errno::NETUNREACH,
        Errno::NETRESET,
        Errno::CONNABORTED,
        Errno::CONNRESET,
        Errno::TIMEDOUT,
        Errno::STALE,
        Errno::IO,
    ];
    match errno {
        Some(Errno::ACCESS | Errno::PERM) => Kind::Denied,
        Some(Errno::NOENT | Errno::NOTDIR) => Kind::Missing,
        Some(e) if network && dropped.contains(&e) => Kind::Disconnected {
            server: String::new(),
        },
        _ if error.kind() == io::ErrorKind::PermissionDenied => Kind::Denied,
        _ if error.kind() == io::ErrorKind::NotFound => Kind::Missing,
        _ => Kind::Failed(plain(error)),
    }
}

/// [`classify`], knowing the folder: on a Mac, EPERM on a folder is macOS's privacy protection
/// (plain permissions say EACCES), and which page of System Settings lifts it depends on where
/// the folder is.
pub fn classify_at(error: &io::Error, network: bool, path: &Path, home: &Path) -> Kind {
    // EPERM, whose number is 1.
    if cfg!(target_os = "macos") && error.raw_os_error() == Some(1) {
        return Kind::Protected {
            full_disk: needs_full_disk_access(path, home),
        };
    }
    classify(error, network)
}

/// Whether only Full Disk Access opens `path`: false for the folders macOS asks about one by one
/// and lists under Files and Folders.
pub fn needs_full_disk_access(path: &Path, home: &Path) -> bool {
    let asked = [
        home.join("Desktop"),
        home.join("Documents"),
        home.join("Downloads"),
        home.join("Library/Mobile Documents"),
        home.join("Library/CloudStorage"),
        PathBuf::from("/Volumes"),
    ];
    !asked
        .iter()
        .any(|folder| path.starts_with(folder) && path != Path::new("/Volumes"))
}

/// Whether this app has Full Disk Access (MAC-P2): only then may it open the system's own list
/// of permissions. Always true off a Mac, where there is no such thing.
pub fn has_full_disk_access() -> bool {
    !cfg!(target_os = "macos")
        || std::fs::File::open("/Library/Application Support/com.apple.TCC/TCC.db").is_ok()
}

/// The nearest existing folder at or above `path`.
pub fn nearest_existing(path: &Path) -> PathBuf {
    let mut up = path.to_path_buf();
    while !up.is_dir() && up.pop() {}
    if up.as_os_str().is_empty() {
        PathBuf::from("/")
    } else {
        up
    }
}

fn display_name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string())
}

/// io::Error's text without the "(os error 5)" suffix.
fn plain(error: &io::Error) -> String {
    let text = error.to_string();
    match text.rfind(" (os error ") {
        Some(at) => text[..at].to_owned(),
        None => text,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn os(code: i32) -> io::Error {
        io::Error::from_raw_os_error(code)
    }

    #[cfg(windows)]
    #[test]
    fn windows_errors_map_to_what_the_user_can_do() {
        assert_eq!(classify(&os(5), false), Kind::Denied);
        for missing in [2, 3, 267] {
            assert_eq!(classify(&os(missing), true), Kind::Missing);
        }
        // ERROR_NETNAME_DELETED: a share that went away, or a fault of a disk here.
        assert!(matches!(classify(&os(64), true), Kind::Disconnected { .. }));
        assert!(matches!(classify(&os(64), false), Kind::Failed(_)));
    }

    #[cfg(unix)]
    #[test]
    fn errors_map_to_what_the_user_can_do() {
        assert_eq!(classify(&os(13), false), Kind::Denied);
        assert_eq!(classify(&os(2), false), Kind::Missing);
        // ENOTCONN on a network share is a dropped connection; on a local disk it's a failure.
        assert!(matches!(
            classify(&os(libc::ENOTCONN), true),
            Kind::Disconnected { .. }
        ));
        assert!(matches!(
            classify(&os(libc::ENOTCONN), false),
            Kind::Failed(_)
        ));
        assert_eq!(classify(&os(5), false), Kind::Failed(plain(&os(libc::EIO))));
    }

    #[cfg(unix)]
    #[test]
    fn a_protected_folder_opens_the_right_settings_page() {
        let home = Path::new("/Users/me");
        for (path, full_disk) in [
            ("/Users/me/Desktop", false),
            ("/Users/me/Documents/taxes", false),
            ("/Users/me/Downloads", false),
            (
                "/Users/me/Library/Mobile Documents/com~apple~CloudDocs",
                false,
            ),
            ("/Volumes/STICK/DCIM", false),
            ("/Users/me/Library/Mail", true),
            ("/Users/me/Library/Messages", true),
            ("/Users/me/.Trash", true),
            ("/Users/me/Desktops", true),
            ("/Library/Application Support/com.apple.TCC", true),
        ] {
            assert_eq!(
                needs_full_disk_access(Path::new(path), home),
                full_disk,
                "{path}"
            );
            let problem = Problem::new(Kind::Protected { full_disk }, path);
            let remedy = problem.remedy().unwrap();
            assert_eq!(remedy.label(), "Allow access…");
            let page = remedy.settings_page().unwrap();
            assert_eq!(page.ends_with("Privacy_AllFiles"), full_disk, "{path}");
            assert!(problem.message().contains("opens by itself"));
            assert!(!problem.shows_listing());
        }
        assert_eq!(Remedy::Retry.settings_page(), None);
        // Plain permissions stay what they were, on a Mac too.
        assert_eq!(
            classify_at(&os(libc::EACCES), false, Path::new("/Users/me/x"), home),
            Kind::Denied
        );
        let eperm = classify_at(
            &os(libc::EPERM),
            false,
            Path::new("/Users/me/Library/Mail"),
            home,
        );
        if cfg!(target_os = "macos") {
            assert_eq!(eperm, Kind::Protected { full_disk: true });
        } else {
            assert_eq!(eperm, Kind::Denied);
        }
    }

    /// Against the Mac itself: what macOS refuses comes back as needing Full Disk Access.
    #[cfg(target_os = "macos")]
    #[test]
    fn the_macs_own_refusals_ask_for_full_disk_access() {
        let home = crate::paths::home();
        let trash = std::fs::read_dir(home.join(".Trash")).is_ok();
        assert_eq!(has_full_disk_access(), trash);
        let mail = home.join("Library/Mail");
        match std::fs::read_dir(&mail) {
            Err(error) if !trash => assert_eq!(
                classify_at(&error, false, &mail, &home),
                Kind::Protected { full_disk: true }
            ),
            _ => eprintln!("has Full Disk Access, or no Mail folder: nothing refused to check"),
        }
    }

    #[test]
    fn each_kind_has_words_and_one_action() {
        let p = Problem::new(Kind::Denied, "/root/secret");
        #[cfg(target_os = "linux")]
        assert_eq!(p.message(), "You don't have permission to open “secret”.");
        #[cfg(target_os = "macos")]
        assert!(p.message().contains("Privacy & Security"));
        assert_eq!(p.remedy(), Some(Remedy::GoUp));
        assert_eq!(p.severity(), Severity::Warning);
        let unplugged = Problem::new(
            Kind::Unmounted {
                volume: "STICK".into(),
                can_mount: false,
            },
            "/run/media/me/STICK/photos",
        );
        assert_eq!(unplugged.remedy(), Some(Remedy::GoUp));
        let attached = Problem::new(
            Kind::Unmounted {
                volume: "STICK".into(),
                can_mount: true,
            },
            "/run/media/me/STICK",
        );
        assert_eq!(attached.remedy().map(Remedy::label), Some("Mount"));
        let moved = Problem::new(Kind::Moved, "/tmp/gone");
        assert!(moved.shows_listing() && moved.remedy().is_none());
        assert_eq!(moved.severity(), Severity::Info);
        let lost = Problem::new(
            Kind::Disconnected {
                server: "mars".into(),
            },
            "/x",
        );
        assert_eq!(lost.message(), "The connection to mars was lost.");
        assert_eq!(lost.remedy(), Some(Remedy::Reconnect));
    }

    #[test]
    fn nearest_existing_climbs_to_a_real_folder() {
        let dir = tempfile::tempdir().unwrap();
        let gone = dir.path().join("a/b/c");
        assert_eq!(nearest_existing(&gone), dir.path());
        assert_eq!(nearest_existing(Path::new("/")), Path::new("/"));
    }

    #[test]
    fn a_hidden_trash_leads_to_the_setting_that_shows_it() {
        let problem = Problem::new(Kind::TrashHidden, "/Users/me/.Trash");
        assert_eq!(problem.remedy(), Some(Remedy::AllowFullDiskAccess));
        assert!(!problem.shows_listing());
        assert!(problem.message().contains("Full Disk Access"));
    }
}
