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

use zbus::blocking::{Connection, connection};
use zbus::fdo::RequestNameFlags;
use zbus::interface;

pub const NAME: &str = "dev.xxplorer.Xxplorer";
pub const PATH: &str = "/dev/xxplorer/Xxplorer";
pub const IFACE: &str = "dev.xxplorer.Xxplorer1";
pub const FM1_NAME: &str = "org.freedesktop.FileManager1";
pub const FM1_PATH: &str = "/org/freedesktop/FileManager1";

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

/// Connect requests for the server addresses among `items` (the rest are paths).
fn connects(items: &[String], token: &str) -> Vec<Request> {
    items
        .iter()
        .filter(|item| is_server_address(item))
        .map(|address| Request::Connect {
            address: address.clone(),
            activation_token: Some(token.to_owned()).filter(|t| !t.is_empty()),
        })
        .collect()
}

/// Only server addresses: nothing to open besides connecting.
fn only_servers(items: &[String]) -> bool {
    !items.is_empty() && items.iter().all(|item| is_server_address(item))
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

struct App {
    tx: async_channel::Sender<Request>,
    locations: LocationsSnapshot,
}

#[interface(name = "dev.xxplorer.Xxplorer1")]
impl App {
    fn open(&self, uris: Vec<String>, select: bool, new_window: bool, activation_token: String) {
        for connect in connects(&uris, &activation_token) {
            let _ = self.tx.try_send(connect);
        }
        if only_servers(&uris) {
            return;
        }
        let _ = self.tx.try_send(Request::Open {
            paths: to_paths(&uris),
            select,
            target: if new_window {
                OpenTarget::Window
            } else {
                OpenTarget::Current
            },
            activation_token: Some(activation_token).filter(|t| !t.is_empty()),
        });
    }

    fn open_tabs(&self, uris: Vec<String>, select: bool, activation_token: String) {
        let _ = self.tx.try_send(Request::Open {
            paths: to_paths(&uris),
            select,
            target: OpenTarget::Tab,
            activation_token: Some(activation_token).filter(|token| !token.is_empty()),
        });
    }

    /// Connect to a server address (N10): a second `xxplorer smb://…` hands it over here.
    fn connect(&self, address: String, activation_token: String) {
        let _ = self.tx.try_send(Request::Connect {
            address,
            activation_token: Some(activation_token).filter(|t| !t.is_empty()),
        });
    }

    /// Download links into the folder `folder` names as a `file:` URI, or the usual one if empty
    /// (DL-04.3).
    fn download(&self, links: Vec<String>, folder: String, activation_token: String) {
        let _ = self.tx.try_send(Request::Download {
            links,
            folder: to_paths(&[folder]).pop(),
            activation_token: Some(activation_token).filter(|t| !t.is_empty()),
        });
    }

    fn locations(&self) -> Vec<String> {
        self.locations.lock().unwrap().clone()
    }

    /// Take `org.freedesktop.FileManager1` (a later `xxplorer --claim-file-manager1` launch, or
    /// the activation file, asks the running instance to do this).
    async fn claim_file_manager1(&self, #[zbus(connection)] conn: &zbus::Connection) -> bool {
        let flags = RequestNameFlags::ReplaceExisting | RequestNameFlags::AllowReplacement;
        match conn.request_name_with_flags(FM1_NAME, flags).await {
            Ok(reply) => {
                tracing::info!("{FM1_NAME}: {reply:?}");
                matches!(
                    reply,
                    zbus::fdo::RequestNameReply::PrimaryOwner
                        | zbus::fdo::RequestNameReply::AlreadyOwner
                )
            }
            Err(e) => {
                tracing::warn!("could not claim {FM1_NAME}: {e}");
                false
            }
        }
    }
}

struct FileManager1 {
    tx: async_channel::Sender<Request>,
}

#[interface(name = "org.freedesktop.FileManager1")]
impl FileManager1 {
    #[zbus(name = "ShowFolders")]
    fn show_folders(&self, uris: Vec<String>, startup_id: String) {
        for connect in connects(&uris, &startup_id) {
            let _ = self.tx.try_send(connect);
        }
        if only_servers(&uris) {
            return;
        }
        let _ = self.tx.try_send(Request::Open {
            paths: to_paths(&uris),
            select: false,
            target: OpenTarget::Current,
            activation_token: Some(startup_id).filter(|t| !t.is_empty()),
        });
    }

    #[zbus(name = "ShowItems")]
    fn show_items(&self, uris: Vec<String>, startup_id: String) {
        let _ = self.tx.try_send(Request::Open {
            paths: to_paths(&uris),
            select: true,
            target: OpenTarget::Current,
            activation_token: Some(startup_id).filter(|t| !t.is_empty()),
        });
    }

    #[zbus(name = "ShowItemProperties")]
    fn show_item_properties(&self, uris: Vec<String>, _startup_id: String) {
        let _ = self.tx.try_send(Request::Properties {
            paths: to_paths(&uris),
        });
    }
}

/// A connection to the running instance, if there is one.
pub struct Remote(Connection);

impl Remote {
    pub fn find() -> anyhow::Result<Option<Remote>> {
        let conn = Connection::session()?;
        let dbus = zbus::blocking::fdo::DBusProxy::new(&conn)?;
        Ok(dbus
            .name_has_owner(NAME.try_into()?)?
            .then_some(Remote(conn)))
    }

    /// Hand an open request to the running instance.
    pub fn open(&self, req: &Request) -> anyhow::Result<()> {
        if let Request::Connect {
            address,
            activation_token,
        } = req
        {
            self.0.call_method(
                Some(NAME),
                PATH,
                Some(IFACE),
                "Connect",
                &(address, activation_token.as_deref().unwrap_or_default()),
            )?;
            return Ok(());
        }
        if let Request::Download {
            links,
            folder,
            activation_token,
        } = req
        {
            let folder = folder
                .as_ref()
                .and_then(|folder| url::Url::from_file_path(folder).ok())
                .map(String::from)
                .unwrap_or_default();
            let token = activation_token.as_deref().unwrap_or_default();
            self.0.call_method(
                Some(NAME),
                PATH,
                Some(IFACE),
                "Download",
                &(links, folder, token),
            )?;
            return Ok(());
        }
        let Request::Open {
            paths,
            select,
            target,
            activation_token,
        } = req
        else {
            return Ok(());
        };
        let uris: Vec<String> = paths
            .iter()
            .map(|p| {
                url::Url::from_file_path(p)
                    .map(|u| u.to_string())
                    .unwrap_or_default()
            })
            .collect();
        let token = activation_token.as_deref().unwrap_or_default();
        if *target == OpenTarget::Tab {
            self.0.call_method(
                Some(NAME),
                PATH,
                Some(IFACE),
                "OpenTabs",
                &(uris, *select, token),
            )?;
        } else {
            self.0.call_method(
                Some(NAME),
                PATH,
                Some(IFACE),
                "Open",
                &(uris, *select, *target == OpenTarget::Window, token),
            )?;
        }
        Ok(())
    }

    /// Ask the running instance to own `org.freedesktop.FileManager1`.
    pub fn claim_file_manager1(&self) -> anyhow::Result<bool> {
        let reply = self
            .0
            .call_method(Some(NAME), PATH, Some(IFACE), "ClaimFileManager1", &())?;
        Ok(reply.body().deserialize::<bool>()?)
    }
}

/// Own our name (and optionally FileManager1) and serve requests into `tx`. Keep the returned
/// connection alive for as long as the service should exist.
pub fn serve(
    tx: async_channel::Sender<Request>,
    locations: LocationsSnapshot,
    claim_file_manager1: bool,
) -> anyhow::Result<Connection> {
    let conn = connection::Builder::session()?
        .name(NAME)?
        .serve_at(
            PATH,
            App {
                tx: tx.clone(),
                locations,
            },
        )?
        .serve_at(FM1_PATH, FileManager1 { tx })?
        .build()?;
    if claim_file_manager1 {
        let flags = RequestNameFlags::ReplaceExisting | RequestNameFlags::AllowReplacement;
        match conn.request_name_with_flags(FM1_NAME, flags) {
            Ok(reply) => tracing::info!("{FM1_NAME}: {reply:?}"),
            Err(e) => tracing::warn!("could not claim {FM1_NAME}: {e}"),
        }
    }
    Ok(conn)
}

#[cfg(test)]
mod tests {
    use super::*;

    // Its paths are not Windows'.
    #[cfg(unix)]
    #[test]
    fn uris_and_paths() {
        let p = to_paths(&[
            "file:///home/u/My%20Docs/a.txt".into(),
            "/tmp/x".into(),
            "https://example.com/".into(),
            "sftp://host/x".into(),
        ]);
        assert_eq!(
            p,
            [
                PathBuf::from("/home/u/My Docs/a.txt"),
                PathBuf::from("/tmp/x")
            ]
        );
    }

    #[test]
    fn server_addresses_become_connects() {
        for address in [
            "smb://nas/share",
            "NFS://nas/srv",
            "cifs://nas/x",
            "sftp://me@mars/",
        ] {
            assert!(is_server_address(address), "{address}");
        }
        for other in ["file:///tmp", "/tmp/smb://x", "https://nas/", "smb:nas"] {
            assert!(!is_server_address(other), "{other}");
        }
        // xs browsing needs FUSE, so only Linux takes its addresses.
        assert_eq!(
            is_server_address("xs://mac/Users"),
            cfg!(target_os = "linux")
        );
        let items = vec!["smb://nas/media".to_owned(), "/tmp".to_owned()];
        assert_eq!(
            connects(&items, "tok"),
            [Request::Connect {
                address: "smb://nas/media".into(),
                activation_token: Some("tok".into()),
            }]
        );
        assert!(!only_servers(&items));
        assert!(only_servers(&items[..1]));
        assert!(!only_servers(&[]));
    }
}

/// The program that answers `org.freedesktop.FileManager1` now, by its process name (S38). It
/// isn't started by asking. Blocking.
#[cfg(target_os = "linux")]
pub fn file_manager_owner() -> Option<String> {
    let conn = crate::session_bus()?;
    let bus = zbus::blocking::fdo::DBusProxy::new(&conn).ok()?;
    let name = zbus::names::BusName::try_from(FM1_NAME).ok()?;
    let pid = bus.get_connection_unix_process_id(name).ok()?;
    let program = std::fs::read_to_string(format!("/proc/{pid}/comm")).ok()?;
    Some(program.trim().to_owned()).filter(|program| !program.is_empty())
}

/// Ask whichever file manager owns `org.freedesktop.FileManager1` to show `paths` selected in
/// their folders (`ShowItems`), or their Properties (`ShowItemProperties`). Used where xxplorer
/// isn't the caller's own process: the standalone Disk Usage app (plan-ncdu.md §9.2).
#[cfg(target_os = "linux")]
pub fn file_manager_show(paths: &[PathBuf], properties: bool) -> anyhow::Result<()> {
    let uris: Vec<String> = paths
        .iter()
        .filter_map(|p| url::Url::from_file_path(p).ok())
        .map(|u| u.to_string())
        .collect();
    let conn = Connection::session()?;
    let method = if properties {
        "ShowItemProperties"
    } else {
        "ShowItems"
    };
    let startup_id = std::env::var("XDG_ACTIVATION_TOKEN").unwrap_or_default();
    conn.call_method(
        Some(FM1_NAME),
        FM1_PATH,
        Some(FM1_NAME),
        method,
        &(uris, startup_id),
    )?;
    Ok(())
}

/// In Explorer.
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

pub const IMG_NAME: &str = "dev.xxplorer.DiskImager";
pub const IMG_PATH: &str = "/dev/xxplorer/DiskImager";
pub const IMG_IFACE: &str = "dev.xxplorer.DiskImager1";

struct DiskImagerService {
    tx: async_channel::Sender<Option<PathBuf>>,
    locations: LocationsSnapshot,
}

#[interface(name = "dev.xxplorer.DiskImager1")]
impl DiskImagerService {
    /// Open a window with an image chosen, or none for an empty path. It is a byte array for Unix
    /// names. Nothing is written without the confirmation there.
    fn open(&self, image: Vec<u8>) {
        let image = PathBuf::from(crate::os_string(image));
        let _ = self.tx.try_send(image.is_absolute().then_some(image));
    }

    /// One `flash` line per window, as `dev.xxplorer.Xxplorer1.Locations` has.
    fn locations(&self) -> Vec<String> {
        self.locations.lock().map(|l| l.clone()).unwrap_or_default()
    }
}

/// Disk Imager's single instance, as [`disk_usage_instance`]: `Ok(None)` when another one owns
/// the name and `image` was handed to it.
pub fn disk_imager_instance(
    image: Option<&std::path::Path>,
    tx: async_channel::Sender<Option<PathBuf>>,
    locations: LocationsSnapshot,
) -> anyhow::Result<Option<Connection>> {
    let conn = Connection::session()?;
    let dbus = zbus::blocking::fdo::DBusProxy::new(&conn)?;
    if dbus.name_has_owner(IMG_NAME.try_into()?)? {
        let image = image.map_or(&[][..], |path| path.as_os_str().as_encoded_bytes());
        conn.call_method(Some(IMG_NAME), IMG_PATH, Some(IMG_IFACE), "Open", &(image,))?;
        return Ok(None);
    }
    let conn = connection::Builder::session()?
        .name(IMG_NAME)?
        .serve_at(IMG_PATH, DiskImagerService { tx, locations })?
        .build()?;
    Ok(Some(conn))
}

pub const DU_NAME: &str = "dev.xxplorer.DiskUsage";
pub const DU_PATH: &str = "/dev/xxplorer/DiskUsage";
pub const DU_IFACE: &str = "dev.xxplorer.DiskUsage1";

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

struct DiskUsageService {
    tx: async_channel::Sender<DiskUsageScan>,
    locations: LocationsSnapshot,
}

#[interface(name = "dev.xxplorer.DiskUsage1")]
impl DiskUsageService {
    /// Open a window analyzing `path` with the shared settings.
    fn analyze(&self, path: String) {
        let _ = self.tx.try_send(DiskUsageScan {
            path: PathBuf::from(path),
            overrides: DiskUsageOverrides::default(),
        });
    }

    /// Open a window with per-scan overrides. The path is a byte array for Unix names.
    fn analyze_with_options(
        &self,
        path: Vec<u8>,
        apparent: bool,
        override_filesystem: bool,
        one_filesystem: bool,
        exclude: Vec<String>,
    ) {
        let _ = self.tx.try_send(DiskUsageScan {
            path: PathBuf::from(crate::os_string(path)),
            overrides: DiskUsageOverrides {
                apparent,
                one_filesystem: override_filesystem.then_some(one_filesystem),
                exclude,
            },
        });
    }

    /// One `du` line per window, as `dev.xxplorer.Xxplorer1.Locations` has for disk usage
    /// tabs: for tests and scripts.
    fn locations(&self) -> Vec<String> {
        self.locations.lock().map(|l| l.clone()).unwrap_or_default()
    }
}

/// The standalone Disk Usage app's single instance: `Ok(Some(connection))` when this process
/// now owns the name and serves scan requests into `tx` (keep the connection alive); `Ok(None)`
/// when another instance owns it and the scan was handed to it (this launch should exit).
pub fn disk_usage_instance(
    path: &std::path::Path,
    overrides: &DiskUsageOverrides,
    tx: async_channel::Sender<DiskUsageScan>,
    locations: LocationsSnapshot,
) -> anyhow::Result<Option<Connection>> {
    let conn = Connection::session()?;
    let dbus = zbus::blocking::fdo::DBusProxy::new(&conn)?;
    if dbus.name_has_owner(DU_NAME.try_into()?)? {
        if *overrides == DiskUsageOverrides::default()
            && let Some(path) = path.to_str()
        {
            conn.call_method(Some(DU_NAME), DU_PATH, Some(DU_IFACE), "Analyze", &(path,))?;
        } else {
            conn.call_method(
                Some(DU_NAME),
                DU_PATH,
                Some(DU_IFACE),
                "AnalyzeWithOptions",
                &(
                    path.as_os_str().as_encoded_bytes(),
                    overrides.apparent,
                    overrides.one_filesystem.is_some(),
                    overrides.one_filesystem.unwrap_or_default(),
                    &overrides.exclude,
                ),
            )?;
        }
        return Ok(None);
    }
    let conn = connection::Builder::session()?
        .name(DU_NAME)?
        .serve_at(DU_PATH, DiskUsageService { tx, locations })?
        .build()?;
    Ok(Some(conn))
}
