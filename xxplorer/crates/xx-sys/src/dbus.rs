//! Session-bus service (plan §6.1).
//!
//! - `dev.xxplorer.Xxplorer` at `/dev/xxplorer/Xxplorer`, interface `dev.xxplorer.Xxplorer1`:
//!   a second launch forwards its arguments here and exits (single instance). `Locations` lets
//!   tests and scripts read what each window shows.
//! - `org.freedesktop.FileManager1` at `/org/freedesktop/FileManager1`: what browsers' "Show in
//!   folder" and Plasma call. Claimed only when asked (`claim_file_manager1`), because Dolphin
//!   also owns it and taking it is a system-level choice the user makes.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpenTarget {
    Current,
    Tab,
    Window,
}

/// What the running instance is asked to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Request {
    /// Open folders. `select` means the paths are items to reveal inside their parent folder.
    Open {
        paths: Vec<PathBuf>,
        select: bool,
        target: OpenTarget,
        activation_token: Option<String>,
    },
    /// Show Properties for the requested local items.
    Properties { paths: Vec<PathBuf> },
    /// Connect to a server (`smb://nas/share`, `nfs://nas/srv`, share backlog N10): a link
    /// opened from another app, or `xxplorer smb://…`.
    Connect {
        address: String,
        activation_token: Option<String>,
    },
    /// `xxplorer --download URL…` (DL-04.3): add web links to the download list.
    Download {
        links: Vec<String>,
        /// Where the files go; the usual downloads folder without one.
        folder: Option<PathBuf>,
        activation_token: Option<String>,
    },
}

/// Whether `item` is a server address Connect to Server takes (`smb:`, `cifs:`, `nfs:`,
/// `sftp:`, and `xs:` on Linux), rather than a path or `file:` URI.
pub fn is_server_address(item: &str) -> bool {
    let Some((scheme, _)) = item.split_once("://") else {
        return false;
    };
    let known: &[&str] = if cfg!(target_os = "linux") {
        &["smb", "cifs", "nfs", "sftp", "xs"]
    } else {
        &["smb", "cifs", "nfs", "sftp"]
    };
    known.iter().any(|known| scheme.eq_ignore_ascii_case(known))
}

/// Snapshot the UI publishes for `Locations`: one line per visible pane of each window's
/// selected tab, active pane first.
/// `<location>\t<item count>\t<selected path>\t<selected path>...` (count ends in `…` while
/// the folder is still loading).
pub type LocationsSnapshot = Arc<Mutex<Vec<String>>>;

/// Parse URIs or paths from D-Bus callers into absolute paths. Non-file URIs are dropped.
pub fn to_paths(items: &[String]) -> Vec<PathBuf> {
    items
        .iter()
        .filter_map(|s| {
            if s.contains("://") || s.starts_with("file:") {
                xx_core::paths::from_file_url(&url::Url::parse(s).ok()?)
            } else {
                Some(PathBuf::from(s))
            }
        })
        .collect()
}

/// Show items selected in Explorer, or open the Properties dialog for each item.
#[cfg(windows)]
pub fn file_manager_show(paths: &[PathBuf], properties: bool) -> anyhow::Result<()> {
    for path in paths {
        xx_winapi::shell_item::show(path, properties)?;
    }
    Ok(())
}

#[cfg(target_os = "macos")]
pub fn file_manager_show(paths: &[PathBuf], properties: bool) -> anyhow::Result<()> {
    let mut command;
    if properties {
        command = std::process::Command::new("/usr/bin/osascript");
        command.args([
            "-e",
            "on run itemsToShow",
            "-e",
            "tell application \"Finder\"",
            "-e",
            "repeat with p in itemsToShow",
            "-e",
            "open information window of (POSIX file p as alias)",
            "-e",
            "end repeat",
            "-e",
            "activate",
            "-e",
            "end tell",
            "-e",
            "end run",
            "--",
        ]);
    } else {
        command = std::process::Command::new("/usr/bin/open");
        command.args(["-R", "--"]);
    }
    let output = command.args(paths).output()?;
    anyhow::ensure!(
        output.status.success(),
        "Finder: {}",
        String::from_utf8_lossy(&output.stderr).trim()
    );
    Ok(())
}

/// Per-window command-line choices over the shared disk usage settings.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DiskUsageOverrides {
    pub apparent: bool,
    pub one_filesystem: Option<bool>,
    pub exclude: Vec<String>,
}

pub struct DiskUsageScan {
    pub path: PathBuf,
    pub overrides: DiskUsageOverrides,
}

#[cfg(unix)]
mod bus;
#[cfg(unix)]
pub use bus::*;
