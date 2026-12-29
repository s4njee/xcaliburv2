//! Mounted filesystems from `/proc/self/mountinfo` (plan §6.4, §6.7): what the sidebar lists
//! under Devices and Network without asking udisks2, including FUSE, gvfs and kio-fuse mounts
//! that udisks2 doesn't know about.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MountEntry {
    pub mount_point: PathBuf,
    pub fs_type: String,
    pub source: String,
    pub options: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum VolumeKind {
    /// `/`.
    Root,
    /// A local filesystem the user mounted or the desktop automounted.
    Local,
    /// NFS, SMB, sshfs, WebDAV, rclone, gvfs and kio-fuse shares.
    Network,
}

/// One sidebar entry. Mounted volumes come from mountinfo; udisks2 adds unmounted drives and
/// what can be done with them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Volume {
    /// Stable identity: the udisks2 object path when known, else the mount point.
    pub id: String,
    pub label: String,
    pub kind: VolumeKind,
    pub mount_point: Option<PathBuf>,
    pub fs_type: String,
    pub source: String,
    /// (available, total) bytes; local volumes only, refreshed in the background.
    pub usage: Option<(u64, u64)>,
    /// udisks2 block object (`/org/freedesktop/UDisks2/block_devices/…`), if any. On the Mac,
    /// the disk's name (`disk4s1`); on Windows, the letter (`E:`) of a drive that can be ejected.
    pub block: Option<String>,
    pub removable: bool,
    pub can_unmount: bool,
    pub can_eject: bool,
    /// An unlocked-able LUKS container (shown with a lock; mounting asks for the passphrase).
    pub locked: bool,
    /// The piece of hardware it is on, the same for every volume that Eject takes with it.
    pub drive: Option<String>,
    /// A ZFS pool on removable drives (`crate::zfs`): Eject exports it, opening an exported
    /// one imports it.
    pub pool: Option<crate::zfs::Pool>,
    /// A disk image (MAC-D2): it is ejected, not unplugged.
    pub image: bool,
    /// What kind of drive it is on (MAC-E3): its icon, and a word to tell two apart.
    pub media: Media,
    /// Mounted read-only (MAC-E9): NTFS on a Mac, a card with its lock switch on.
    pub read_only: bool,
    /// The filesystem's UUID, which stays the same each time the drive is plugged in: what
    /// "When Plugged In" (MAC-E8) remembers it by. None when the system doesn't say.
    pub uuid: Option<String>,
}

/// What kind of drive a volume is on (MAC-E3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Media {
    /// The computer's own disk, or one not known better.
    #[default]
    Disk,
    /// A drive on a cable that isn't a stick: an SSD or a hard disk.
    External,
    /// A USB stick: removable media on USB.
    Stick,
    /// An SD or other memory card, in a reader.
    Card,
    /// A CD, DVD or Blu-ray.
    Disc,
    /// An attached disk image (a loop device on Linux).
    Image,
    /// A Time Machine backup disk.
    Backup,
}

/// What the system says about a drive, for [`Media::guess`].
#[derive(Debug, Default)]
pub struct MediaFacts<'a> {
    /// `usb`, `sdio`, `USB`, `Secure Digital`, `PCI-Express`…
    pub bus: &'a str,
    /// udisks2's `Media` (`thumb`, `flash_sd`, `optical_dvd`) or the Mac's `DAMediaKind`
    /// (`IOCDMedia`, `IODVDMedia`, `IOBDMedia`).
    pub media: &'a str,
    pub model: &'a str,
    pub internal: bool,
    /// The medium comes out of the drive (a card from its reader, a stick's flash).
    pub removable_media: bool,
    pub optical: bool,
    pub image: bool,
    pub backup: bool,
}

impl Media {
    /// The kind from what the system says. Sticks and SSDs both sit on USB; a stick reports
    /// removable media, an SSD doesn't.
    pub fn guess(f: &MediaFacts<'_>) -> Self {
        let bus = f.bus.to_ascii_lowercase();
        let media = f.media.to_ascii_lowercase();
        let model = f.model.to_ascii_lowercase();
        if f.backup {
            Media::Backup
        } else if f.image {
            Media::Image
        } else if f.optical
            || media.starts_with("optical")
            || ["iocdmedia", "iodvdmedia", "iobdmedia"].contains(&media.as_str())
        {
            Media::Disc
        } else if bus == "sdio"
            || bus == "secure digital"
            || media.starts_with("flash_")
            || model.contains("card reader")
            || model.contains("sd card")
            || model
                .split(|c: char| !c.is_ascii_alphanumeric())
                .any(|word| ["sd", "sdxc", "sdhc", "microsd", "mmc"].contains(&word))
        {
            Media::Card
        } else if f.internal {
            Media::Disk
        } else if media == "thumb" || (bus == "usb" && f.removable_media) {
            Media::Stick
        } else {
            Media::External
        }
    }

    /// The kind in a few words.
    pub fn label(self) -> &'static str {
        match self {
            Media::Disk => "Disk",
            Media::External => "External drive",
            Media::Stick => "USB stick",
            Media::Card => "SD card",
            Media::Disc => "Disc",
            Media::Image => "Disk image",
            Media::Backup => "Time Machine disk",
        }
    }

    /// The sidebar's line icon.
    pub fn glyph(self) -> &'static str {
        match self {
            Media::Disk | Media::External => "drive",
            Media::Stick => "usb-stick",
            Media::Card => "sd-card",
            Media::Disc => "disc",
            Media::Image => "disk-image",
            Media::Backup => "history",
        }
    }
}

impl Volume {
    /// Its name without what the sidebar adds: the letter that Windows' drives have there.
    pub fn name(&self) -> &str {
        let letter = (self.block.as_deref()).filter(|_| cfg!(windows));
        letter
            .and_then(|letter| self.label.strip_suffix(&format!(" ({letter})")))
            .unwrap_or(&self.label)
    }

    fn mounted(kind: VolumeKind, label: String, m: &MountEntry) -> Self {
        Self {
            id: m.mount_point.to_string_lossy().into_owned(),
            label,
            kind,
            mount_point: Some(m.mount_point.clone()),
            fs_type: m.fs_type.clone(),
            source: m.source.clone(),
            usage: None,
            block: None,
            removable: false,
            can_unmount: false,
            can_eject: false,
            locked: false,
            drive: None,
            image: false,
            media: Media::Disk,
            read_only: m.options.split(',').any(|option| option == "ro"),
            uuid: None,
            pool: None,
        }
    }
}

/// mountinfo escapes space, tab, newline and backslash as `\ooo` octal.
pub(crate) fn unescape(field: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(field.len());
    let mut i = 0;
    while i < field.len() {
        if field[i] == b'\\'
            && field
                .get(i + 1..i + 4)
                .is_some_and(|d| d[0] <= b'3' && d.iter().all(|c| (b'0'..=b'7').contains(c)))
        {
            let d = &field[i + 1..i + 4];
            out.push((d[0] - b'0') * 64 + (d[1] - b'0') * 8 + (d[2] - b'0'));
            i += 4;
        } else {
            out.push(field[i]);
            i += 1;
        }
    }
    out
}

/// Parse `/proc/self/mountinfo`. Malformed lines are skipped.
pub fn parse_mountinfo(text: &[u8]) -> Vec<MountEntry> {
    let mut out = Vec::new();
    for line in text.split(|&b| b == b'\n') {
        let fields: Vec<&[u8]> = line.split(|&b| b == b' ').collect();
        // id parent major:minor root mount-point options [optional…] - fstype source super-options
        let Some(sep) = fields.iter().position(|f| *f == b"-") else {
            continue;
        };
        if sep < 6 || fields.len() < sep + 3 {
            continue;
        }
        let mount_point = PathBuf::from(crate::os_string(unescape(fields[4])));
        let lossy = |f: &[u8]| String::from_utf8_lossy(&unescape(f)).into_owned();
        out.push(MountEntry {
            mount_point,
            fs_type: lossy(fields[sep + 1]),
            source: lossy(fields[sep + 2]),
            options: lossy(fields[5]),
        });
    }
    out
}

const NETWORK_TYPES: &[&str] = &[
    "nfs",
    "nfs4",
    "cifs",
    "smb3",
    "smbfs",
    "sshfs",
    "fuse.sshfs",
    "fuse.xxplorer-sftp",
    "fuse.xxplorer-xs",
    "fuse.rclone",
    "davfs",
    "fuse.davfs2",
    "afs",
    "ceph",
    "9p",
    "fuse.kio-fuse",
];

/// Folders under which a mount is the user's (automounts and manual mounts).
fn user_mount_root(p: &Path, user: &str) -> bool {
    p.starts_with(Path::new("/run/media").join(user))
        || p.starts_with("/media")
        || p.starts_with("/mnt")
}

/// A label for a gvfs share directory such as `sftp:host=mars,user=me`.
pub fn gvfs_label(name: &str) -> String {
    let (scheme, rest) = name.split_once(':').unwrap_or(("", name));
    let mut host = None;
    let mut share = None;
    for kv in rest.split(',') {
        match kv.split_once('=') {
            Some(("host" | "server", v)) => host = Some(v.to_string()),
            Some(("share", v)) => share = Some(v.to_string()),
            _ => {}
        }
    }
    if scheme == "nfs"
        && let Some(h) = &host
    {
        // The export's last name: `prefix=%2Fsrv%2Fmedia` is "media on nas".
        let prefix = nfs_prefix(rest);
        let last = prefix.rsplit(|&b| b == b'/').find(|name| !name.is_empty());
        return match last {
            Some(name) => format!("{} on {h}", String::from_utf8_lossy(name)),
            None => format!("{h} (nfs)"),
        };
    }
    match (host, share) {
        (Some(h), Some(s)) => format!("{s} on {h}"),
        (Some(h), None) if !scheme.is_empty() => format!("{h} ({scheme})"),
        (Some(h), None) => h,
        _ => name.to_string(),
    }
}

#[cfg(target_os = "macos")]
pub fn current_volumes() -> Vec<Volume> {
    let mut out = Vec::new();
    for mount in xx_core::fs::system_mounts().unwrap_or_default() {
        let path = mount.path;
        let root = path == Path::new("/");
        // xxplorer's own SFTP mounts (MAC-N5) sit in its private temporary folder.
        let bridged = crate::network::bridged(&path);
        let bridged_mount = bridged.is_some();
        if !root
            && bridged.is_none()
            && (path.parent() != Some(Path::new("/Volumes")) || !mount.browsable)
        {
            continue;
        }
        let label = bridged.unwrap_or_else(|| {
            path.file_name().map_or_else(
                || "Startup Disk".into(),
                |name| name.to_string_lossy().into_owned(),
            )
        });
        let kind = if root {
            VolumeKind::Root
        } else if !mount.local {
            VolumeKind::Network
        } else {
            VolumeKind::Local
        };
        let entry = MountEntry {
            mount_point: path,
            fs_type: mount.kind,
            source: mount.source,
            options: if mount.read_only { "ro" } else { "rw" }.into(),
        };
        let mut volume = Volume::mounted(kind, label, &entry);
        // xxplorer disconnects its own SFTP mounts, as on Linux.
        volume.can_unmount = !root && !bridged_mount;
        out.push(volume);
    }
    out.sort_by_key(|volume| volume.kind != VolumeKind::Root);
    crate::drives::merge(out, &crate::drives::disks())
}

/// The GVfs share holding `path` and its name for people (share backlog N7): the folder under
/// the FUSE bridge (`…/gvfs/smb-share:server=nas,share=media`) and "media on nas". Lexical, so
/// it never waits on the server.
pub fn gvfs_share_root(path: &Path) -> Option<(PathBuf, String)> {
    let mut root = PathBuf::new();
    let mut after_gvfs = false;
    for component in path.components() {
        root.push(component);
        let std::path::Component::Normal(name) = component else {
            after_gvfs = false;
            continue;
        };
        let text = name.to_string_lossy();
        if after_gvfs && text.contains(':') {
            return Some((root, gvfs_label(&text)));
        }
        after_gvfs = name == "gvfs";
    }
    None
}

/// The address to reconnect a Mac share by, from its mount table entry: `smbfs`
/// `//user@server/share` is `smb://user@server/share` (a guest's or a password's part left out),
/// `nfs` `server:/export` is `nfs://server/export`. `None` for xxplorer's own loopback mounts and
/// anything else (MAC-N3).
pub fn share_address(fs_type: &str, source: &str) -> Option<String> {
    match fs_type {
        "smbfs" | "afpfs" => {
            let scheme = if fs_type == "smbfs" { "smb" } else { "afp" };
            let rest = source.strip_prefix("//")?;
            let (user, place) = match rest.split_once('@') {
                Some((user, place)) => (user.split(':').next().unwrap_or_default(), place),
                None => ("", rest),
            };
            let (host, share) = place.split_once('/')?;
            if host.is_empty() || share.is_empty() {
                return None;
            }
            Some(if user.is_empty() || user.eq_ignore_ascii_case("guest") {
                format!("{scheme}://{host}/{share}")
            } else {
                format!("{scheme}://{user}@{host}/{share}")
            })
        }
        // WebDAV names the folder by its address (MAC-N6); a password in it is dropped.
        "webdav" => {
            let mut url = url::Url::parse(source).ok()?;
            if !matches!(url.scheme(), "http" | "https") || url.host_str().is_none() {
                return None;
            }
            let _ = url.set_password(None);
            Some(url.to_string())
        }
        "nfs" => {
            let (host, export) = source.split_once(':')?;
            if host.is_empty() || host == "127.0.0.1" || !export.starts_with('/') {
                return None;
            }
            Some(format!("nfs://{host}{export}"))
        }
        _ => None,
    }
}

/// The address to reconnect a gvfs share by (`smb-share:server=nas,share=media` is
/// `smb://nas/media`, with its port when GVfs names one); `None` for schemes Connect to Server
/// doesn't handle.
pub fn gvfs_address(name: &str) -> Option<String> {
    let (scheme, rest) = name.split_once(':')?;
    let field = |key: &str| {
        rest.split(',')
            .filter_map(|kv| kv.split_once('='))
            .find(|(k, _)| *k == key)
            .map(|(_, v)| v.to_owned())
    };
    // `server:port`, IPv6 in brackets; a port that isn't a number is left out.
    let place = |host: String| {
        let host = if host.contains(':') && !host.starts_with('[') {
            format!("[{host}]")
        } else {
            host
        };
        match field("port").filter(|port| port.parse::<u16>().is_ok()) {
            Some(port) => format!("{host}:{port}"),
            None => host,
        }
    };
    match scheme {
        "smb-share" => Some(format!(
            "smb://{}/{}",
            place(field("server")?),
            field("share")?
        )),
        "nfs" => {
            let host = field("host")?;
            let host = if host.contains(':') && !host.starts_with('[') {
                format!("[{host}]")
            } else {
                host
            };
            let server = crate::network::Server::parse(&format!("nfs://{host}/")).ok()?;
            Some(server.with_share(&nfs_prefix(rest)).uri().to_owned())
        }
        "sftp" => {
            let host = place(field("host")?);
            Some(match field("user") {
                Some(user) => format!("sftp://{user}@{host}/"),
                None => format!("sftp://{host}/"),
            })
        }
        _ => None,
    }
}

/// The export a GVfs NFS mount holds (its `prefix` field, percent-encoded; `/` without one).
fn nfs_prefix(fields: &str) -> Vec<u8> {
    fields
        .split(',')
        .find_map(|kv| kv.strip_prefix("prefix="))
        .map(|v| percent_encoding::percent_decode_str(v).collect())
        .unwrap_or_else(|| b"/".to_vec())
}

/// The mount points `/etc/fstab` lets any user unmount: entries with the `user` or `users`
/// option (share backlog N8). `umount` itself still decides; for `user`, only whoever mounted
/// it may.
pub fn user_unmountable(fstab: &[u8]) -> Vec<PathBuf> {
    fstab
        .split(|&b| b == b'\n')
        .filter_map(|line| {
            let line = line.trim_ascii();
            if line.is_empty() || line.starts_with(b"#") {
                return None;
            }
            let mut fields = line
                .split(|b| b.is_ascii_whitespace())
                .filter(|field| !field.is_empty());
            let (_source, target, _fs, options) = (
                fields.next()?,
                fields.next()?,
                fields.next()?,
                fields.next()?,
            );
            options
                .split(|&b| b == b',')
                .any(|option| option == b"user" || option == b"users")
                .then(|| PathBuf::from(crate::os_string(unescape(target))))
        })
        .collect()
}

/// `umount` refused because files on the mount are still open.
#[derive(Debug)]
pub struct Busy;

impl std::fmt::Display for Busy {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Files on it are still in use")
    }
}

impl std::error::Error for Busy {}

/// Disconnect a mapped share, `Z:\\`.
#[cfg(windows)]
pub fn unmount_as_user(path: &Path) -> anyhow::Result<()> {
    let letter = (path.to_str())
        .and_then(|path| path.strip_suffix(":\\"))
        .and_then(|letter| letter.parse().ok())
        .ok_or_else(|| anyhow::anyhow!("It has no drive letter"))?;
    // The window's own watch of the folder ends a moment after the window leaves it.
    let end = std::time::Instant::now() + std::time::Duration::from_secs(2);
    loop {
        match xx_winapi::shares::disconnect(letter) {
            Ok(()) => return Ok(()),
            // ERROR_BUSY, ERROR_OPEN_FILES, ERROR_DEVICE_IN_USE
            Err(error) if matches!(error.raw_os_error(), Some(170 | 2401 | 2404)) => {
                if std::time::Instant::now() >= end {
                    return Err(Busy.into());
                }
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
            Err(error) => return Err(error.into()),
        }
    }
}

/// Unmount an fstab `user`/`users` mount as this user, as `umount PATH` in a terminal would.
#[cfg(unix)]
pub fn unmount_as_user(path: &Path) -> anyhow::Result<()> {
    #[cfg(target_os = "linux")]
    let mut command = {
        let mut command = std::process::Command::new("umount");
        command.arg("--");
        command
    };
    #[cfg(target_os = "macos")]
    let mut command = {
        let mut command = std::process::Command::new("/usr/sbin/diskutil");
        command.arg("unmount");
        command
    };
    let output = command
        .arg(path)
        .env("LC_ALL", "C")
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(|e| anyhow::anyhow!("Couldn't run umount: {e}"))?;
    if output.status.success() {
        return Ok(());
    }
    let message = String::from_utf8_lossy(&output.stderr).trim().to_owned();
    if message.to_ascii_lowercase().contains("busy") {
        return Err(Busy.into());
    }
    let message = message
        .strip_prefix("umount: ")
        .unwrap_or(&message)
        .to_owned();
    anyhow::bail!(if message.is_empty() {
        format!("umount failed ({})", output.status)
    } else {
        message
    })
}

/// Mounted volumes the sidebar shows, in mount-table order with Root first. `gvfs_shares`
/// lists the entries of this session's gvfs FUSE directory (each is one share), mounted at
/// `gvfs_root`; other sessions' (another user's, or a test's) are left out.
/// `user_mounts` are the mount points fstab lets users unmount ([`user_unmountable`]).
pub fn volumes_from_mounts(
    entries: &[MountEntry],
    user: &str,
    gvfs_root: Option<&Path>,
    gvfs_shares: &[OsString],
    user_mounts: &[PathBuf],
) -> Vec<Volume> {
    let mut out: Vec<Volume> = Vec::new();
    let mut seen_sources = std::collections::HashSet::new();
    for m in entries {
        let p = &m.mount_point;
        let label = p
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "/".into());
        if p == Path::new("/") {
            out.insert(0, Volume::mounted(VolumeKind::Root, "Root".into(), m));
            continue;
        }
        if m.fs_type == "fuse.gvfsd-fuse" {
            if gvfs_root != Some(p.as_path()) {
                continue;
            }
            for share in gvfs_shares {
                let mut v =
                    Volume::mounted(VolumeKind::Network, gvfs_label(&share.to_string_lossy()), m);
                let path = p.join(share);
                v.id = path.to_string_lossy().into_owned();
                v.mount_point = Some(path);
                out.push(v);
            }
            continue;
        }
        if NETWORK_TYPES.contains(&m.fs_type.as_str()) {
            // xxplorer's own SFTP and xs mounts are named for their server.
            let own = m.fs_type.starts_with("fuse.xxplorer-");
            let label = if own { m.source.clone() } else { label };
            let mut v = Volume::mounted(VolumeKind::Network, label, m);
            // NFS and CIFS from fstab: Unmount only where the user may (N8), and the kernel
            // mounts of xxplorer's mount helper (N16). xxplorer's own FUSE mounts are
            // disconnected by xxplorer instead.
            v.can_unmount =
                !own && (user_mounts.contains(p) || crate::kernel_mount::is_helper_mount(p, user));
            out.push(v);
            continue;
        }
        if user_mount_root(p, user) && seen_sources.insert(m.source.clone()) {
            let mut v = Volume::mounted(VolumeKind::Local, label, m);
            // Mounted by the user (udisks or fstab "user"): offer unmount; udisks2 refines it.
            v.can_unmount = p.starts_with(Path::new("/run/media").join(user));
            out.push(v);
        }
    }
    out
}

/// S32: the mounted filesystems on this machine's disks that the sidebar leaves out (`/boot`,
/// `/home`, `/var/log`…), for Settings' "System mounts". Not `/`, not what `listed` already
/// has, and nothing virtual (`/proc`, `/run`, squashfs snaps). Named by their path, as the
/// last part alone ("log") says little.
pub fn system_mounts(entries: &[MountEntry], listed: &[Volume]) -> Vec<Volume> {
    let mut out: Vec<Volume> = Vec::new();
    for m in entries {
        let p = m.mount_point.as_path();
        let on_disk = m.source.starts_with("/dev/")
            || matches!(m.fs_type.as_str(), "zfs" | "btrfs" | "bcachefs");
        let virtual_place = ["/proc", "/sys", "/dev", "/run", "/snap", "/tmp"]
            .iter()
            .any(|root| p.starts_with(root));
        let known = |v: &Volume| v.mount_point.as_deref() == Some(p);
        if !on_disk
            || p == Path::new("/")
            || virtual_place
            || m.fs_type == "squashfs"
            || NETWORK_TYPES.contains(&m.fs_type.as_str())
            || listed.iter().any(known)
            || out.iter().any(known)
        {
            continue;
        }
        let mut v = Volume::mounted(VolumeKind::Local, p.display().to_string(), m);
        v.can_unmount = false;
        out.push(v);
    }
    out
}

/// [`system_mounts`] on this machine, beside `listed`.
#[cfg(target_os = "linux")]
pub fn current_system_mounts(listed: &[Volume]) -> Vec<Volume> {
    let text = std::fs::read("/proc/self/mountinfo").unwrap_or_default();
    system_mounts(&parse_mountinfo(&text), listed)
}

/// Whether `v` is a ZFS dataset inside another listed one: `tank/movies` at `/mnt/raid6/movies`
/// when `tank` is at `/mnt/raid6`. A dataset mounted somewhere else isn't, because its parent's
/// folder doesn't lead to it.
pub fn is_nested_dataset(v: &Volume, all: &[Volume]) -> bool {
    let Some(at) = v.mount_point.as_deref().filter(|_| v.fs_type == "zfs") else {
        return false;
    };
    all.iter().any(|parent| {
        parent.fs_type == "zfs"
            && v.source
                .strip_prefix(&parent.source)
                .is_some_and(|rest| rest.starts_with('/'))
            && parent
                .mount_point
                .as_deref()
                .is_some_and(|mount| at != mount && at.starts_with(mount))
    })
}

/// The current mounted volumes on this machine.
#[cfg(target_os = "linux")]
pub fn current_volumes() -> Vec<Volume> {
    let text = std::fs::read("/proc/self/mountinfo").unwrap_or_default();
    let entries = parse_mountinfo(&text);
    let user = std::env::var("USER").unwrap_or_default();
    // This session's GVfs bridge: the mount table also shows other users' and other
    // sessions', whose shares aren't this user's (and can't be read).
    let gvfs_root = std::env::var_os("XDG_RUNTIME_DIR")
        .map(|runtime| PathBuf::from(runtime).join("gvfs"))
        .filter(|root| {
            entries
                .iter()
                .any(|m| m.fs_type == "fuse.gvfsd-fuse" && m.mount_point == *root)
        });
    let gvfs = gvfs_root
        .as_deref()
        .and_then(|root| std::fs::read_dir(root).ok())
        .map(|rd| rd.flatten().map(|e| e.file_name()).collect::<Vec<_>>())
        .unwrap_or_default();
    let fstab = std::fs::read("/etc/fstab").unwrap_or_default();
    volumes_from_mounts(
        &entries,
        &user,
        gvfs_root.as_deref(),
        &gvfs,
        &user_unmountable(&fstab),
    )
}

/// The GVfs share holding `path` when it lies under `gvfs_root` (the GVfs FUSE bridge,
/// `$XDG_RUNTIME_DIR/gvfs`), worked out from the path alone: a share mounted a moment ago
/// doesn't change the mount table, so the volume list can lag behind it.
pub fn gvfs_share_at(gvfs_root: &Path, path: &Path) -> Option<Volume> {
    let name = path.strip_prefix(gvfs_root).ok()?.components().next()?;
    let std::path::Component::Normal(name) = name else {
        return None;
    };
    let entry = MountEntry {
        mount_point: gvfs_root.to_owned(),
        fs_type: "fuse.gvfsd-fuse".into(),
        source: "gvfsd-fuse".into(),
        options: String::new(),
    };
    let mut v = Volume::mounted(
        VolumeKind::Network,
        gvfs_label(&name.to_string_lossy()),
        &entry,
    );
    let share = gvfs_root.join(name);
    v.id = share.to_string_lossy().into_owned();
    v.mount_point = Some(share);
    Some(v)
}

/// Whether `v` is a GVfs share (its folder is under the GVfs FUSE bridge), which Disconnect
/// unmounts through GIO.
pub fn is_gvfs_share(v: &Volume) -> bool {
    v.kind == VolumeKind::Network && v.fs_type == "fuse.gvfsd-fuse"
}

/// Block until the mount table changes or `timeout` passes (mountinfo signals changes with
/// POLLPRI). Returns whether it changed.
#[cfg(target_os = "linux")]
pub fn wait_for_change(timeout: std::time::Duration) -> bool {
    use rustix::event::{PollFd, PollFlags, Timespec, poll};
    let Ok(file) = std::fs::File::open("/proc/self/mountinfo") else {
        std::thread::sleep(timeout);
        return false;
    };
    let mut fds = [PollFd::new(&file, PollFlags::PRI)];
    let ts = Timespec {
        tv_sec: timeout.as_secs() as i64,
        tv_nsec: timeout.subsec_nanos() as i64,
    };
    matches!(poll(&mut fds, Some(&ts)), Ok(n) if n > 0)
}

#[cfg(target_os = "macos")]
pub use crate::drives::wait_for_change;

/// The drives with a letter.
#[cfg(windows)]
pub fn current_volumes() -> Vec<Volume> {
    use xx_winapi::eject::{Bus, foreign_drives, hardware};
    use xx_winapi::volumes::{Closed, DriveKind, drive_letters};
    let system = std::env::var("SystemDrive").unwrap_or_else(|_| "C:".into());
    let drives = drive_letters();
    let locked = (drives.iter())
        .filter(|drive| drive.closed == Some(Closed::Locked))
        .fold(0, |mask, drive| mask | letter_bit(drive.letter));
    LOCKED.store(locked, std::sync::atomic::Ordering::Relaxed);
    (drives.into_iter())
        .filter_map(|drive| {
            let remote = drive.kind == DriveKind::Remote;
            let rclone = drive
                .volume
                .as_ref()
                .is_some_and(|volume| volume.filesystem.eq_ignore_ascii_case("FUSE-rclone"));
            let winfsp = drive.winfsp || rclone;
            let network = remote || winfsp;
            // An empty card reader or disc drive has nothing to open.
            if !network && drive.volume.is_none() && drive.closed.is_none() {
                return None;
            }
            let root = format!("{}:\\", drive.letter);
            let info = drive.volume;
            let entry = MountEntry {
                mount_point: root.clone().into(),
                fs_type: match &info {
                    _ if rclone => "fuse.rclone".into(),
                    Some(volume) => volume.filesystem.clone(),
                    None if winfsp => "WinFsp".into(),
                    None => String::new(),
                },
                source: root.clone(),
                options: String::new(),
            };
            let is_system = system.starts_with(drive.letter);
            let kind = match drive.kind {
                _ if network => VolumeKind::Network,
                _ if is_system => VolumeKind::Root,
                _ => VolumeKind::Local,
            };
            // Another computer isn't asked, and the disk that Windows runs from stays.
            let hardware = (!network && !is_system)
                .then(|| hardware(drive.letter).ok())
                .flatten();
            let bus = hardware.as_ref().map(|hardware| hardware.bus);
            let media = match (drive.kind, bus) {
                (DriveKind::Optical, _) => Media::Disc,
                (_, Some(Bus::Card)) => Media::Card,
                (DriveKind::Removable, _) => Media::Stick,
                (_, Some(Bus::Usb)) => Media::External,
                _ => Media::Disk,
            };
            // As Explorer names one without a name of its own.
            let name = (info.as_ref())
                .map(|v| v.label.as_str())
                .filter(|label| !label.is_empty())
                .unwrap_or(match drive.kind {
                    _ if winfsp => "WinFsp Drive",
                    DriveKind::Remote => "Network Drive",
                    DriveKind::Removable => "USB Drive",
                    DriveKind::Optical => "Disc",
                    _ => "Local Disk",
                });
            let mut volume = Volume::mounted(kind, format!("{name} ({}:)", drive.letter), &entry);
            volume.removable = matches!(
                media,
                Media::Stick | Media::Card | Media::External | Media::Disc
            );
            volume.can_unmount = remote && !winfsp;
            volume.image = bus == Some(Bus::Image);
            volume.can_eject = hardware.is_some() && (volume.removable || volume.image);
            // As Linux and the Mac list a drive that isn't mounted.
            volume.locked = drive.closed == Some(Closed::Locked);
            if drive.closed.is_some() {
                volume.mount_point = None;
            }
            if volume.can_eject || volume.locked {
                volume.block = Some(format!("{}:", drive.letter));
                volume.drive = hardware.map(|hardware| hardware.id);
            }
            volume.media = media;
            volume.read_only = info.as_ref().is_some_and(|v| v.read_only);
            volume.uuid = info.and_then(|v| v.name).or_else(|| {
                (drive.closed == Some(Closed::Unknown) && volume.can_eject)
                    .then(|| xx_winapi::volumes::volume_name_for_letter(drive.letter).ok())
                    .flatten()
            });
            Some(volume)
        })
        .chain(foreign_drives().into_iter().map(foreign_volume))
        .collect()
}

/// A drive without a letter is listed so it can be explained and, on USB, ejected (WIN-H08).
#[cfg(windows)]
fn foreign_volume(drive: xx_winapi::eject::ForeignDrive) -> Volume {
    use xx_winapi::eject::{Bus, Foreign};

    let (label, fs_type) = match drive.format {
        Foreign::Zfs => ("ZFS partition", "zfs"),
        Foreign::Linux => ("Linux drive", "linux"),
        Foreign::Luks => ("Encrypted Linux drive", "crypto_LUKS"),
        Foreign::Lvm => ("Linux volume group", "LVM2_member"),
        Foreign::Apfs => ("Mac drive", "apfs"),
        Foreign::Hfs => ("Mac drive", "hfs"),
    };
    let entry = MountEntry {
        mount_point: PathBuf::new(),
        fs_type: fs_type.into(),
        source: String::new(),
        options: String::new(),
    };
    let mut volume = Volume::mounted(VolumeKind::Local, label.into(), &entry);
    volume.mount_point = None;
    volume.id = format!("foreign:{}", drive.id);
    volume.block = drive
        .usb
        .as_ref()
        .map(|id| format!("{}{id}", crate::drives::NO_LETTER));
    volume.can_eject = drive.usb.is_some();
    volume.drive = drive.usb;
    volume.image = drive.bus == Bus::Image;
    volume.removable = !volume.image;
    volume.read_only = true;
    volume.media = match drive.bus {
        Bus::Card => Media::Card,
        Bus::Usb => Media::External,
        Bus::Image => Media::Image,
        Bus::Other => Media::Disk,
    };
    volume
}

#[cfg(windows)]
pub fn current_system_mounts(_listed: &[Volume]) -> Vec<Volume> {
    Vec::new()
}

#[cfg(windows)]
pub use xx_winapi::volumes::{is_remote, root_of};

/// Set by a change made here that no drive letter tells of.
#[cfg(windows)]
pub(crate) static CHANGED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// The letters of the drives that were locked when they were last listed, a bit each. Unlocking
/// one changes no letter.
#[cfg(windows)]
static LOCKED: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

#[cfg(windows)]
fn letter_bit(letter: char) -> u32 {
    1 << (letter as u32 - 'A' as u32)
}

/// Wait until a disk or drive letter comes or goes, a drive is unlocked, or `timeout` passes.
/// Returns whether that happened.
#[cfg(windows)]
pub fn wait_for_change(timeout: std::time::Duration) -> bool {
    use std::time::{Duration, Instant};
    let now = || (xx_winapi::volumes::letters(), xx_winapi::eject::disks());
    let (before, end) = (now(), Instant::now() + timeout);
    loop {
        let left = end.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return false;
        }
        std::thread::sleep(left.min(Duration::from_millis(700)));
        let changed = CHANGED.swap(false, std::sync::atomic::Ordering::Relaxed);
        let locked = LOCKED.load(std::sync::atomic::Ordering::Relaxed);
        let unlocked = || {
            ('A'..='Z')
                .filter(|&letter| locked & letter_bit(letter) != 0)
                .any(|letter| !xx_winapi::volumes::is_locked(letter))
        };
        if changed || now() != before || unlocked() {
            return true;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escapes_that_are_no_byte_stay_as_they_are() {
        assert_eq!(unescape(br"a\040b\377"), b"a b\xff");
        assert_eq!(unescape(br"\415\08\04"), br"\415\08\04");
    }

    /// S32: what "System mounts" adds on a machine like the owner's, and what it never does.
    #[test]
    fn system_mounts_are_the_disk_mounts_left_out() {
        let entry = |at: &str, fs: &str, source: &str| MountEntry {
            mount_point: at.into(),
            fs_type: fs.into(),
            source: source.into(),
            options: "rw".into(),
        };
        let entries = [
            entry("/", "zfs", "zpcachyos/ROOT/cos/root"),
            entry("/boot", "vfat", "/dev/nvme0n1p1"),
            entry("/home", "zfs", "zpcachyos/ROOT/cos/home"),
            entry("/mnt/raid6", "zfs", "tank"),
            entry("/var/log", "zfs", "zpcachyos/ROOT/cos/varlog"),
            entry("/proc", "proc", "proc"),
            entry("/run/user/1000", "tmpfs", "tmpfs"),
            entry("/snap/core/1", "squashfs", "/dev/loop3"),
            entry("/tmp", "tmpfs", "tmpfs"),
            entry("/srv/share", "nfs4", "nas:/share"),
            entry("/home", "zfs", "zpcachyos/ROOT/cos/home"),
        ];
        let listed = volumes_from_mounts(&entries, "me", None, &[], &[]);
        let system = system_mounts(&entries, &listed);
        let labels: Vec<&str> = system.iter().map(|v| v.label.as_str()).collect();
        assert_eq!(labels, ["/boot", "/home", "/var/log"]);
        assert!(
            system
                .iter()
                .all(|v| v.kind == VolumeKind::Local && !v.can_unmount)
        );
    }

    #[test]
    fn a_drive_is_known_by_what_the_system_says_of_it() {
        let guess = |f: MediaFacts<'_>| Media::guess(&f);
        // Linux, from udisks2.
        let usb = |media, removable_media| MediaFacts {
            bus: "usb",
            media,
            removable_media,
            ..MediaFacts::default()
        };
        assert_eq!(guess(usb("thumb", true)), Media::Stick);
        assert_eq!(guess(usb("", true)), Media::Stick);
        assert_eq!(guess(usb("", false)), Media::External);
        assert_eq!(guess(usb("flash_sd", true)), Media::Card);
        assert_eq!(guess(usb("optical_dvd", true)), Media::Disc);
        let reader = MediaFacts {
            model: "SD/MMC Card Reader",
            ..usb("", true)
        };
        assert_eq!(guess(reader), Media::Card);
        let sdio = MediaFacts {
            bus: "sdio",
            internal: true,
            ..MediaFacts::default()
        };
        assert_eq!(guess(sdio), Media::Card);
        let nvme = MediaFacts {
            internal: true,
            ..MediaFacts::default()
        };
        assert_eq!(guess(nvme), Media::Disk);
        // The Mac, from Disk Arbitration: the SD slot is internal, its cards come out.
        let slot = MediaFacts {
            bus: "Secure Digital",
            removable_media: true,
            ..MediaFacts::default()
        };
        assert_eq!(guess(slot), Media::Card);
        let mac_usb = |removable_media| MediaFacts {
            bus: "USB",
            media: "IOMedia",
            removable_media,
            ..MediaFacts::default()
        };
        assert_eq!(guess(mac_usb(true)), Media::Stick);
        assert_eq!(guess(mac_usb(false)), Media::External);
        let dvd = MediaFacts {
            media: "IODVDMedia",
            ..mac_usb(true)
        };
        assert_eq!(guess(dvd), Media::Disc);
        let thunderbolt = MediaFacts {
            bus: "PCI-Express",
            ..MediaFacts::default()
        };
        assert_eq!(guess(thunderbolt), Media::External);
        // An image or a backup disk, whatever else it says.
        let image = MediaFacts {
            image: true,
            ..mac_usb(true)
        };
        assert_eq!(guess(image), Media::Image);
        let backup = MediaFacts {
            backup: true,
            image: true,
            ..MediaFacts::default()
        };
        assert_eq!(guess(backup), Media::Backup);
        // "sd" only as a word: a "SanDisk Extreme" SSD is not a card.
        let sandisk = MediaFacts {
            model: "SanDisk Extreme 55AE",
            ..usb("", false)
        };
        assert_eq!(guess(sandisk), Media::External);
    }

    const SAMPLE: &str = "\
28 35 0:26 / /proc rw,nosuid shared:5 - proc proc rw
35 2 0:32 / / rw,noatime shared:1 - btrfs /dev/nvme0n1p2 rw,subvol=/@
40 35 0:33 / /home rw shared:20 - btrfs /dev/nvme0n1p2 rw,subvol=/@home
50 35 8:17 / /run/media/me/My\\040Stick rw,nosuid shared:30 - vfat /dev/sdb1 rw
51 35 8:33 / /mnt/raid6 rw shared:31 - xfs /dev/md0 rw
52 35 8:33 / /mnt/raid6-again rw shared:31 - xfs /dev/md0 rw
60 31 0:50 / /run/user/1000/gvfs rw,nosuid shared:40 - fuse.gvfsd-fuse gvfsd-fuse rw
61 35 0:51 / /mnt/nas rw shared:41 - nfs4 nas:/export rw
62 35 0:52 / /run/user/1000/doc rw shared:42 - fuse.portal portal rw
63 35 0:53 / /boot rw shared:43 - vfat /dev/nvme0n1p1 rw
bad line
";

    #[test]
    fn a_read_only_mount_is_marked() {
        let entry = |options: &str| MountEntry {
            mount_point: "/run/media/me/CARD".into(),
            fs_type: "vfat".into(),
            source: "/dev/sdc1".into(),
            options: options.into(),
        };
        let volume = |options| Volume::mounted(VolumeKind::Local, "CARD".into(), &entry(options));
        assert!(volume("ro,nosuid,nodev,relatime").read_only);
        assert!(!volume("rw,nosuid,nodev,errors=remount-ro").read_only);
    }

    #[test]
    fn mac_shares_reconnect_by_their_mount_source() {
        assert_eq!(
            share_address("smbfs", "//sanjee@FREYA._smb._tcp.local/tmp").as_deref(),
            Some("smb://sanjee@FREYA._smb._tcp.local/tmp")
        );
        assert_eq!(
            share_address("smbfs", "//GUEST:@freya/tmp").as_deref(),
            Some("smb://freya/tmp")
        );
        assert_eq!(
            share_address("smbfs", "//me:secret@nas/media").as_deref(),
            Some("smb://me@nas/media"),
            "a password never travels in an address"
        );
        assert_eq!(
            share_address("smbfs", "//nas/media").as_deref(),
            Some("smb://nas/media")
        );
        assert_eq!(share_address("smbfs", "//nas"), None);
        assert_eq!(
            share_address("nfs", "freya:/mnt/raid6/tv").as_deref(),
            Some("nfs://freya/mnt/raid6/tv")
        );
        assert_eq!(
            share_address("nfs", "127.0.0.1:/0123456789abcdef0123456789abcdef"),
            None,
            "xxplorer's own SFTP bridge"
        );
        assert_eq!(
            share_address("afpfs", "//sam@timecapsule.local/Data").as_deref(),
            Some("afp://sam@timecapsule.local/Data")
        );
        assert_eq!(
            share_address("webdav", "https://me:secret@dav.example/remote.php/files/").as_deref(),
            Some("https://me@dav.example/remote.php/files/")
        );
        assert_eq!(share_address("webdav", "/dev/whatever"), None);
        assert_eq!(share_address("apfs", "/dev/disk3s1"), None);
    }

    #[test]
    fn parses_and_unescapes() {
        let e = parse_mountinfo(SAMPLE.as_bytes());
        assert_eq!(e.len(), 10);
        assert_eq!(e[3].mount_point, PathBuf::from("/run/media/me/My Stick"));
        assert_eq!(e[3].fs_type, "vfat");
        assert_eq!(e[3].source, "/dev/sdb1");
        assert_eq!(unescape(b"a\\134b\\011c"), b"a\\b\tc");
        assert_eq!(unescape(b"trailing\\04"), b"trailing\\04");
    }

    #[test]
    fn datasets_inside_a_listed_one_are_nested() {
        let text = "\
35 2 0:32 / / rw shared:1 - zfs zp/ROOT/cos/root rw
36 35 0:33 / /home rw shared:2 - zfs zp/ROOT/cos/home rw
40 35 0:50 / /mnt/raid6 rw shared:9 - zfs tank rw
41 40 0:51 / /mnt/raid6/movies rw shared:10 - zfs tank/movies rw
42 41 0:52 / /mnt/raid6/movies/old rw shared:11 - zfs tank/movies/old rw
43 35 0:53 / /mnt/elsewhere rw shared:12 - zfs tank/elsewhere rw
44 40 0:54 / /mnt/raid6/other rw shared:13 - zfs tanker/other rw
45 40 8:17 / /mnt/raid6/stick rw shared:14 - ext4 /dev/sdb1 rw
46 35 0:55 / /mnt/alone rw shared:15 - zfs bare/alone rw
";
        let all = volumes_from_mounts(&parse_mountinfo(text.as_bytes()), "me", None, &[], &[]);
        let shown: Vec<&str> = all
            .iter()
            .filter(|v| !is_nested_dataset(v, &all))
            .map(|v| v.label.as_str())
            .collect();
        // Another pool, another filesystem and a dataset out of its parent's reach stay.
        assert_eq!(
            shown,
            ["Root", "raid6", "elsewhere", "other", "stick", "alone"]
        );
    }

    #[test]
    fn classifies_like_dolphin() {
        let e = parse_mountinfo(SAMPLE.as_bytes());
        let shares = [
            OsString::from("sftp:host=mars,user=me"),
            OsString::from("smb-share:server=nas,share=media"),
        ];
        let v = volumes_from_mounts(
            &e,
            "me",
            Some(Path::new("/run/user/1000/gvfs")),
            &shares,
            &[],
        );
        let labels: Vec<(&str, VolumeKind)> =
            v.iter().map(|v| (v.label.as_str(), v.kind)).collect();
        assert_eq!(
            labels,
            [
                ("Root", VolumeKind::Root),
                ("My Stick", VolumeKind::Local),
                ("raid6", VolumeKind::Local),
                ("mars (sftp)", VolumeKind::Network),
                ("media on nas", VolumeKind::Network),
                ("nas", VolumeKind::Network),
            ]
        );
        assert!(v[1].can_unmount, "automounted under /run/media/$USER");
        assert!(!v[2].can_unmount);
        assert_eq!(
            v[3].mount_point.as_deref(),
            Some(Path::new("/run/user/1000/gvfs/sftp:host=mars,user=me"))
        );
    }

    /// N15: another session's GVfs bridge in the mount table (another user, or a test's
    /// private one) doesn't list this session's shares again, or its own.
    #[test]
    fn only_this_sessions_gvfs_shares_are_listed() {
        let text = format!(
            "{SAMPLE}61 31 0:51 / /tmp/test/runtime/gvfs rw,nosuid shared:41 - fuse.gvfsd-fuse gvfsd-fuse rw\n"
        );
        let e = parse_mountinfo(text.as_bytes());
        let shares = [OsString::from("smb-share:server=nas,share=media")];
        let at = |root: Option<&Path>| -> Vec<PathBuf> {
            volumes_from_mounts(&e, "me", root, &shares, &[])
                .into_iter()
                .filter(is_gvfs_share)
                .filter_map(|v| v.mount_point)
                .collect()
        };
        let test = Path::new("/tmp/test/runtime/gvfs");
        assert_eq!(
            at(Some(test)),
            [test.join("smb-share:server=nas,share=media")]
        );
        let own = Path::new("/run/user/1000/gvfs");
        assert_eq!(
            at(Some(own)),
            [own.join("smb-share:server=nas,share=media")]
        );
        assert!(at(None).is_empty(), "no bridge of this session's");
    }

    #[test]
    fn the_mount_helpers_shares_can_be_disconnected() {
        let line = |id: u32, at: &str, fs: &str, source: &str| {
            format!("{id} 1 0:{id} / {at} rw,nosuid,nodev - {fs} {source} rw\n")
        };
        let table = [
            line(
                40,
                "/run/media/me/net/media\\040on\\040nas",
                "cifs",
                "//nas/media",
            ),
            line(
                41,
                "/run/media/me/net/temp\\040on\\040freya",
                "nfs4",
                "freya:/temp",
            ),
            line(42, "/mnt/other", "cifs", "//nas/other"),
            line(43, "/run/media/you/net/x\\040on\\040nas", "cifs", "//nas/x"),
        ]
        .concat();
        let v = volumes_from_mounts(&parse_mountinfo(table.as_bytes()), "me", None, &[], &[]);
        let unmountable = |at: &str| {
            v.iter()
                .find(|v| v.mount_point.as_deref() == Some(Path::new(at)))
                .map(|v| (v.kind, v.can_unmount))
        };
        let network = Some((VolumeKind::Network, true));
        assert_eq!(unmountable("/run/media/me/net/media on nas"), network);
        assert_eq!(unmountable("/run/media/me/net/temp on freya"), network);
        assert_eq!(
            unmountable("/mnt/other"),
            Some((VolumeKind::Network, false))
        );
        assert_eq!(
            unmountable("/run/media/you/net/x on nas"),
            Some((VolumeKind::Network, false))
        );
    }

    #[test]
    fn fstab_user_mounts_can_be_unmounted() {
        let fstab = b"\
# <file system> <dir> <type> <options> <dump> <pass>
UUID=1234 / btrfs rw 0 0
nas:/export /mnt/nas nfs4 rw,noauto,user 0 0
//nas/media /mnt/My\\040Media cifs users,noauto,credentials=/etc/creds 0 0
freya:/temp /mnt/freya nfs4 rw,_netdev 0 0
nas:/other /mnt/other nfs4 rw,username=x 0 0
";
        let user = user_unmountable(fstab);
        assert_eq!(
            user,
            [PathBuf::from("/mnt/nas"), PathBuf::from("/mnt/My Media")]
        );
        let e = parse_mountinfo(SAMPLE.as_bytes());
        let v = volumes_from_mounts(&e, "me", None, &[], &user);
        let nas = v.iter().find(|v| v.label == "nas").unwrap();
        assert!(nas.can_unmount, "fstab says user");
        let v = volumes_from_mounts(&e, "me", None, &[], &[]);
        let nas = v.iter().find(|v| v.label == "nas").unwrap();
        assert!(!nas.can_unmount, "only root may unmount it");
        let shares = [OsString::from("smb-share:server=nas,share=media")];
        let v = volumes_from_mounts(
            &e,
            "me",
            Some(Path::new("/run/user/1000/gvfs")),
            &shares,
            &[],
        );
        assert!(is_gvfs_share(
            v.iter().find(|v| v.label == "media on nas").unwrap()
        ));
        assert!(!is_gvfs_share(nas));
    }

    #[test]
    fn a_gvfs_share_is_found_from_its_path() {
        let root = Path::new("/run/user/1000/gvfs");
        let v = gvfs_share_at(
            root,
            Path::new("/run/user/1000/gvfs/smb-share:server=nas,share=media/Films"),
        )
        .unwrap();
        assert_eq!(v.label, "media on nas");
        assert_eq!(
            v.mount_point.as_deref(),
            Some(Path::new(
                "/run/user/1000/gvfs/smb-share:server=nas,share=media"
            ))
        );
        assert!(is_gvfs_share(&v));
        assert!(gvfs_share_at(root, Path::new("/home/me")).is_none());
        assert!(gvfs_share_at(root, root).is_none());
    }

    #[test]
    fn gvfs_addresses() {
        assert_eq!(
            gvfs_address("smb-share:server=nas,share=media").as_deref(),
            Some("smb://nas/media")
        );
        assert_eq!(
            gvfs_address("sftp:host=mars,user=me").as_deref(),
            Some("sftp://me@mars/")
        );
        // A port GVfs names is kept (N14: Connect As… reached port 445 without it).
        assert_eq!(
            gvfs_address("smb-share:port=4455,server=127.0.0.1,share=private,user=me").as_deref(),
            Some("smb://127.0.0.1:4455/private")
        );
        assert_eq!(
            gvfs_address("smb-share:port=x,server=fe80::1,share=s").as_deref(),
            Some("smb://[fe80::1]/s")
        );
        assert_eq!(
            gvfs_address("sftp:host=mars,port=2222").as_deref(),
            Some("sftp://mars:2222/")
        );
        assert_eq!(gvfs_address("dav:host=x"), None);
        assert_eq!(
            gvfs_address("nfs:host=nas,prefix=%2Fsrv%2Fmedia").as_deref(),
            Some("nfs://nas/srv/media")
        );
        assert_eq!(
            gvfs_address("nfs:host=127.0.0.1").as_deref(),
            Some("nfs://127.0.0.1/")
        );
        assert_eq!(
            gvfs_address("nfs:host=fe80::1,prefix=%2Fcaf%C3%A9").as_deref(),
            Some("nfs://[fe80::1]/caf%C3%A9")
        );
    }

    #[test]
    fn gvfs_share_roots_are_named_for_people() {
        let run = Path::new("/run/user/1000/gvfs");
        let (root, label) =
            gvfs_share_root(&run.join("smb-share:server=nas,share=media/Films/2026")).unwrap();
        assert_eq!(root, run.join("smb-share:server=nas,share=media"));
        assert_eq!(label, "media on nas");
        // The same share name on another server stays apart.
        let (_, other) = gvfs_share_root(&run.join("smb-share:server=mars,share=media")).unwrap();
        assert_eq!(other, "media on mars");
        let (root, label) =
            gvfs_share_root(&run.join("nfs:host=nas,prefix=%2Fsrv%2Fmedia")).unwrap();
        assert_eq!(root, run.join("nfs:host=nas,prefix=%2Fsrv%2Fmedia"));
        assert_eq!(label, "media on nas");
        assert_eq!(gvfs_share_root(run), None);
        assert_eq!(gvfs_share_root(Path::new("/home/me/notes:x")), None);
    }

    #[test]
    fn gvfs_labels() {
        assert_eq!(gvfs_label("sftp:host=mars,user=me"), "mars (sftp)");
        assert_eq!(
            gvfs_label("smb-share:server=nas,share=media"),
            "media on nas"
        );
        assert_eq!(gvfs_label("weird"), "weird");
        assert_eq!(
            gvfs_label("nfs:host=nas,prefix=%2Fsrv%2Fmedia"),
            "media on nas"
        );
        assert_eq!(gvfs_label("nfs:host=nas"), "nas (nfs)");
    }

    #[test]
    fn this_machine_has_a_root() {
        let v = current_volumes();
        assert_eq!(v.first().map(|v| v.kind), Some(VolumeKind::Root));
    }
}
