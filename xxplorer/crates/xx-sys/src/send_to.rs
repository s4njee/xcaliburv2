//! Send to (research.md "Send to"; Explorer's Send to submenu): where a selection can go in one
//! step. The mounted removable drives (a copy into the drive's top folder), the other pane,
//! the Desktop (a link, as Explorer's "Desktop (create shortcut)"), KDE Connect devices in
//! reach, Bluetooth through Plasma's own file sender, and a new message in the email app.
//!
//! Which targets apply is decided here, headless; copies go through the job engine and links
//! through `xx_ops::UndoHistory` in the UI. KDE Connect is read and driven over the session
//! bus (`org.kde.kdeconnect`), never on the UI thread.

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};

use zbus::blocking::Connection;

use crate::mounts::{Volume, VolumeKind};

/// A KDE Connect device in reach that accepts files.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Device {
    pub id: String,
    pub name: String,
    /// KDE Connect's type: `phone`, `tablet`, `desktop`, `laptop`, `tv`.
    pub kind: String,
}

/// One entry of the Send to submenu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    /// A mounted removable drive: copy into its top folder.
    Drive { label: String, mount: PathBuf },
    /// The other pane of a split window: copy there (F5's job).
    OtherPane,
    /// A symbolic link to each item on the Desktop.
    DesktopLink { desktop: PathBuf },
    /// A KDE Connect device: send the files.
    Device(Device),
    /// Plasma's Bluetooth sender, which asks for the device itself.
    Bluetooth,
    /// A new message in the default email app, with the files attached.
    Email,
    /// An item of Windows' own Send to folder.
    #[cfg(windows)]
    Own(Own),
}

#[cfg(windows)]
pub use xx_winapi::send_to::{Goes, Item as Own, items as own, send};

impl Target {
    pub fn label(&self) -> String {
        match self {
            Target::Drive { label, .. } => label.clone(),
            Target::OtherPane => "Other pane".into(),
            #[cfg(windows)]
            Target::DesktopLink { .. } => "Desktop (create shortcut)".into(),
            #[cfg(unix)]
            Target::DesktopLink { .. } => "Desktop (create link)".into(),
            Target::Device(d) => d.name.clone(),
            Target::Bluetooth => "Bluetooth device…".into(),
            Target::Email => "Email…".into(),
            #[cfg(windows)]
            Target::Own(item) => item.name.clone(),
        }
    }
}

/// What the menu is opened on.
pub struct Situation<'a> {
    /// The sidebar's volumes (`crate::mounts` merged with udisks2).
    pub volumes: &'a [Volume],
    /// The folder the selection is in.
    pub location: &'a Path,
    /// Whether the window is split (there is an other pane).
    pub split: bool,
    /// The XDG desktop folder, if it exists.
    pub desktop: Option<&'a Path>,
    /// KDE Connect devices in reach that take files.
    pub devices: &'a [Device],
    /// Whether `bluedevil-sendfile` is installed.
    pub bluetooth: bool,
    /// Whether `xdg-email` is installed, on Linux (the Mac has its share sheet).
    pub email: bool,
    /// What Windows' own Send to folder has.
    #[cfg(windows)]
    pub own: &'a [Own],
    /// Whether every selected item is a file (devices, Bluetooth and email take no folders).
    pub only_files: bool,
}

/// The Send to entries, in menu order: drives, the other pane, the Desktop, devices,
/// Bluetooth, email. A drive the selection is already on is left out, as is the Desktop when the
/// selection is on it.
pub fn targets(s: &Situation) -> Vec<Target> {
    let mut drives: Vec<Target> = s
        .volumes
        .iter()
        .filter(|v| (v.removable || v.can_eject) && v.kind == VolumeKind::Local && !v.locked)
        .filter_map(|v| {
            let mount = v.mount_point.clone()?;
            (!s.location.starts_with(&mount)).then(|| Target::Drive {
                label: v.label.clone(),
                mount,
            })
        })
        .collect();
    drives.sort_by_key(Target::label);
    let mut out = drives;
    if s.split {
        out.push(Target::OtherPane);
    }
    if let Some(desktop) = s.desktop
        && s.location != desktop
    {
        out.push(Target::DesktopLink {
            desktop: desktop.to_owned(),
        });
    }
    if s.only_files {
        out.extend(s.devices.iter().cloned().map(Target::Device));
        if s.bluetooth {
            out.push(Target::Bluetooth);
        }
        if s.email {
            out.push(Target::Email);
        }
    }
    #[cfg(windows)]
    out.extend(s.own.iter().cloned().map(Target::Own));
    out
}

/// A name for a link to `name` that `taken` doesn't already use: `photo.jpg`, then
/// `photo (2).jpg`, `photo (3).jpg`… Works on bytes, so any filename keeps its form.
pub fn link_name(name: &OsStr, taken: impl Fn(&OsStr) -> bool) -> OsString {
    if !taken(name) {
        return name.to_owned();
    }
    let path = Path::new(name);
    // A leading dot is part of the name, not an extension (".bashrc").
    let (stem, ext) = match (path.file_stem(), path.extension()) {
        (Some(stem), Some(ext)) => (stem.to_owned(), Some(ext.to_owned())),
        _ => (name.to_owned(), None),
    };
    for n in 2.. {
        let mut candidate = stem.clone();
        candidate.push(format!(" ({n})"));
        if let Some(ext) = &ext {
            candidate.push(".");
            candidate.push(ext);
        }
        if !taken(&candidate) {
            return candidate;
        }
    }
    unreachable!()
}

/// The XDG desktop folder (`user-dirs.dirs`' `XDG_DESKTOP_DIR`, else `~/Desktop`), if it is
/// a folder.
pub fn desktop_dir(home: &Path, user_dirs: Option<&str>) -> Option<PathBuf> {
    let configured = user_dirs.and_then(|text| {
        text.lines().find_map(|line| {
            let value = line.trim().strip_prefix("XDG_DESKTOP_DIR=")?;
            let value = value.trim().trim_matches('"');
            Some(match value.strip_prefix("$HOME") {
                Some(rest) => home.join(rest.trim_start_matches('/')),
                None => PathBuf::from(value),
            })
        })
    });
    // A desktop set to the home folder itself means "no desktop folder".
    let dir = configured.unwrap_or_else(|| home.join("Desktop"));
    (dir != home && dir.is_dir()).then_some(dir)
}

const KDECONNECT: &str = "org.kde.kdeconnect";
const DAEMON_PATH: &str = "/modules/kdeconnect";

fn device_path(id: &str) -> Option<String> {
    let path = format!("{DAEMON_PATH}/devices/{id}");
    zbus::zvariant::ObjectPath::try_from(path.as_str()).ok()?;
    Some(path)
}

/// KDE Connect devices that are paired, in reach, and have the share plugin; empty when
/// kdeconnectd isn't running.
pub fn kdeconnect_devices(conn: &Connection) -> Vec<Device> {
    let ids: Vec<String> = conn
        .call_method(
            Some(KDECONNECT),
            DAEMON_PATH,
            Some("org.kde.kdeconnect.daemon"),
            "devices",
            &(true, true),
        )
        .ok()
        .and_then(|reply| reply.body().deserialize().ok())
        .unwrap_or_default();
    let mut devices = Vec::new();
    for id in ids {
        let Some(path) = device_path(&id) else {
            continue;
        };
        let get = |name: &str| -> Option<String> {
            let reply = conn
                .call_method(
                    Some(KDECONNECT),
                    path.as_str(),
                    Some("org.freedesktop.DBus.Properties"),
                    "Get",
                    &("org.kde.kdeconnect.device", name),
                )
                .ok()?;
            let value: zbus::zvariant::OwnedValue = reply.body().deserialize().ok()?;
            String::try_from(value).ok()
        };
        let shares = conn
            .call_method(
                Some(KDECONNECT),
                path.as_str(),
                Some("org.kde.kdeconnect.device"),
                "hasPlugin",
                &("kdeconnect_share",),
            )
            .ok()
            .and_then(|reply| reply.body().deserialize::<bool>().ok())
            .unwrap_or(false);
        if !shares {
            continue;
        }
        devices.push(Device {
            name: get("name").unwrap_or_else(|| id.clone()),
            kind: get("type").unwrap_or_default(),
            id,
        });
    }
    devices.sort_by(|a, b| a.name.cmp(&b.name));
    devices
}

/// `file://` URLs for paths, percent-encoding any byte that needs it.
pub fn file_urls(paths: &[PathBuf]) -> Vec<String> {
    paths
        .iter()
        .filter_map(|p| url::Url::from_file_path(p).ok())
        .map(String::from)
        .collect()
}

/// Send files to a KDE Connect device; kdeconnectd transfers them and shows its own
/// notifications.
pub fn kdeconnect_send(conn: &Connection, id: &str, paths: &[PathBuf]) -> zbus::Result<()> {
    let path = device_path(id).ok_or_else(|| zbus::Error::Failure("Bad device id".into()))?;
    let urls = file_urls(paths);
    conn.call_method(
        Some(KDECONNECT),
        format!("{path}/share").as_str(),
        Some("org.kde.kdeconnect.device.share"),
        "shareUrls",
        &(urls,),
    )?;
    Ok(())
}

/// `xdg-email --attach FILE…`: it opens a message to finish and send in the email app.
pub fn email_command(paths: &[PathBuf]) -> Vec<OsString> {
    let mut argv = vec!["xdg-email".into()];
    for path in paths {
        argv.extend(["--attach".into(), path.into()]);
    }
    argv
}

/// `bluedevil-sendfile -f FILE…`: Plasma's wizard picks the device and sends.
pub fn bluetooth_command(paths: &[PathBuf]) -> Vec<OsString> {
    let mut argv: Vec<OsString> = vec!["bluedevil-sendfile".into()];
    for p in paths {
        argv.push("-f".into());
        argv.push(p.clone().into());
    }
    argv
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::ffi::OsStrExt;

    fn volume(label: &str, mount: Option<&str>, removable: bool) -> Volume {
        Volume {
            id: label.into(),
            label: label.into(),
            kind: VolumeKind::Local,
            mount_point: mount.map(PathBuf::from),
            fs_type: "exfat".into(),
            source: String::new(),
            usage: None,
            block: Some(format!("/blocks/{label}")),
            removable,
            can_unmount: true,
            can_eject: removable,
            locked: false,
            drive: None,
            image: false,
            media: crate::mounts::Media::Disk,
            read_only: false,
            uuid: None,
            pool: None,
        }
    }

    fn phone() -> Device {
        Device {
            id: "abc_123".into(),
            name: "Pixel".into(),
            kind: "phone".into(),
        }
    }

    #[test]
    fn targets_follow_the_situation() {
        let volumes = [
            volume("USB STICK", Some("/run/media/me/USB STICK"), true),
            volume("CARD", Some("/run/media/me/CARD"), true),
            volume("unmounted", None, true),
            volume("nvme", Some("/mnt/nvme"), false),
        ];
        let devices = [phone()];
        let base = Situation {
            volumes: &volumes,
            location: Path::new("/home/me/Pictures"),
            split: false,
            desktop: Some(Path::new("/home/me/Desktop")),
            devices: &devices,
            bluetooth: true,
            email: true,
            only_files: true,
        };
        let labels: Vec<String> = targets(&base).iter().map(Target::label).collect();
        assert_eq!(
            labels,
            [
                "CARD",
                "USB STICK",
                "Desktop (create link)",
                "Pixel",
                "Bluetooth device…",
                "Email…"
            ]
        );
        assert_eq!(
            targets(&base)[1],
            Target::Drive {
                label: "USB STICK".into(),
                mount: "/run/media/me/USB STICK".into()
            }
        );
        // Split: the other pane after the drives.
        let split = Situation {
            split: true,
            ..base
        };
        assert_eq!(targets(&split)[2], Target::OtherPane);
        // Folders can't go to devices, Bluetooth or an email.
        let folders = Situation {
            only_files: false,
            ..split
        };
        assert!(
            !targets(&folders)
                .iter()
                .any(|t| matches!(t, Target::Device(_) | Target::Bluetooth | Target::Email))
        );
        // Already on the stick, or already on the Desktop: those entries go.
        let on_stick = Situation {
            location: Path::new("/run/media/me/USB STICK/photos"),
            ..folders
        };
        let labels: Vec<String> = targets(&on_stick).iter().map(Target::label).collect();
        assert!(!labels.contains(&"USB STICK".to_owned()));
        let on_desktop = Situation {
            location: Path::new("/home/me/Desktop"),
            desktop: Some(Path::new("/home/me/Desktop")),
            ..on_stick
        };
        assert!(
            !targets(&on_desktop)
                .iter()
                .any(|t| matches!(t, Target::DesktopLink { .. }))
        );
        // No Bluetooth sender installed.
        let no_bt = Situation {
            bluetooth: false,
            email: false,
            only_files: true,
            ..on_desktop
        };
        assert!(!targets(&no_bt).contains(&Target::Bluetooth));
    }

    #[test]
    fn link_names_never_clash() {
        let taken = |names: &'static [&'static str]| {
            move |n: &OsStr| names.iter().any(|t| OsStr::new(t) == n)
        };
        assert_eq!(
            link_name(OsStr::new("photo.jpg"), taken(&[])),
            OsString::from("photo.jpg")
        );
        assert_eq!(
            link_name(
                OsStr::new("photo.jpg"),
                taken(&["photo.jpg", "photo (2).jpg"])
            ),
            OsString::from("photo (3).jpg")
        );
        assert_eq!(
            link_name(OsStr::new(".bashrc"), taken(&[".bashrc"])),
            OsString::from(".bashrc (2)")
        );
        assert_eq!(
            link_name(OsStr::new("Projects"), taken(&["Projects"])),
            OsString::from("Projects (2)")
        );
        // Not UTF-8: the bytes survive.
        let raw = OsStr::from_bytes(b"caf\xe9.txt");
        let out = link_name(raw, |n| n == raw);
        assert_eq!(out.as_bytes(), b"caf\xe9 (2).txt");
    }

    #[test]
    fn the_desktop_folder() {
        let home = tempfile::tempdir().unwrap();
        let h = home.path();
        std::fs::create_dir(h.join("Desktop")).unwrap();
        std::fs::create_dir(h.join("Schreibtisch")).unwrap();
        assert_eq!(desktop_dir(h, None), Some(h.join("Desktop")));
        let dirs = "# comment\nXDG_DESKTOP_DIR=\"$HOME/Schreibtisch\"\n";
        assert_eq!(desktop_dir(h, Some(dirs)), Some(h.join("Schreibtisch")));
        assert_eq!(desktop_dir(h, Some("XDG_DESKTOP_DIR=\"$HOME/\"\n")), None);
        assert_eq!(
            desktop_dir(h, Some("XDG_DESKTOP_DIR=\"$HOME/Gone\"\n")),
            None
        );
    }

    #[test]
    fn urls_and_commands_keep_bytes() {
        let paths = [
            PathBuf::from("/home/me/a b.txt"),
            PathBuf::from(OsStr::from_bytes(b"/home/me/caf\xe9.txt")),
        ];
        assert_eq!(
            file_urls(&paths),
            ["file:///home/me/a%20b.txt", "file:///home/me/caf%E9.txt"]
        );
        let argv = bluetooth_command(&paths);
        assert_eq!(argv[0], "bluedevil-sendfile");
        assert_eq!(argv[1], "-f");
        assert_eq!(argv[4].as_bytes(), b"/home/me/caf\xe9.txt");
        let argv = email_command(&paths);
        assert_eq!(argv[..3], ["xdg-email", "--attach", "/home/me/a b.txt"]);
        assert_eq!(argv[4].as_bytes(), b"/home/me/caf\xe9.txt");
        assert!(device_path("abc_123").is_some());
        assert!(device_path("../x").is_none());
    }
}
