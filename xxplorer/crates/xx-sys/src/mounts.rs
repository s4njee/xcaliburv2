//! Mounted filesystems from `/proc/self/mountinfo` (plan §6.4, §6.7): what the sidebar lists
//! under Devices and Network without asking udisks2, including FUSE, gvfs and kio-fuse mounts
//! that udisks2 doesn't know about.

use std::ffi::OsString;
use std::os::unix::ffi::OsStringExt;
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
    /// udisks2 block object (`/org/freedesktop/UDisks2/block_devices/…`), if any.
    pub block: Option<String>,
    pub removable: bool,
    pub can_unmount: bool,
    pub can_eject: bool,
    /// An unlocked-able LUKS container (shown with a lock; mounting asks for the passphrase).
    pub locked: bool,
    /// A ZFS pool on removable drives (`crate::zfs`): Eject exports it, opening an exported
    /// one imports it.
    pub pool: Option<crate::zfs::Pool>,
}

impl Volume {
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
            pool: None,
        }
    }
}

/// mountinfo escapes space, tab, newline and backslash as `\ooo` octal.
fn unescape(field: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(field.len());
    let mut i = 0;
    while i < field.len() {
        if field[i] == b'\\'
            && field
                .get(i + 1..i + 4)
                .is_some_and(|d| d.iter().all(|c| (b'0'..=b'7').contains(c)))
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
        let mount_point = PathBuf::from(OsString::from_vec(unescape(fields[4])));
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

/// The address to reconnect a gvfs share by (`smb-share:server=nas,share=media` is
/// `smb://nas/media`); `None` for schemes Connect to Server doesn't handle.
pub fn gvfs_address(name: &str) -> Option<String> {
    let (scheme, rest) = name.split_once(':')?;
    let field = |key: &str| {
        rest.split(',')
            .filter_map(|kv| kv.split_once('='))
            .find(|(k, _)| *k == key)
            .map(|(_, v)| v.to_owned())
    };
    match scheme {
        "smb-share" => Some(format!("smb://{}/{}", field("server")?, field("share")?)),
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
            let host = field("host")?;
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
                .then(|| PathBuf::from(OsString::from_vec(unescape(target))))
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

/// Unmount an fstab `user`/`users` mount as this user, as `umount PATH` in a terminal would.
pub fn unmount_as_user(path: &Path) -> anyhow::Result<()> {
    let output = std::process::Command::new("umount")
        .arg("--")
        .arg(path)
        .env("LC_ALL", "C")
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(|e| anyhow::anyhow!("Couldn't run umount: {e}"))?;
    if output.status.success() {
        return Ok(());
    }
    let message = String::from_utf8_lossy(&output.stderr).trim().to_owned();
    if message.contains("busy") {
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
/// lists the entries of the gvfs FUSE directory (each is one share), if it's mounted.
/// `user_mounts` are the mount points fstab lets users unmount ([`user_unmountable`]).
pub fn volumes_from_mounts(
    entries: &[MountEntry],
    user: &str,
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
            let label = if m.fs_type == "fuse.xxplorer-sftp" {
                m.source.clone()
            } else {
                label
            };
            let mut v = Volume::mounted(VolumeKind::Network, label, m);
            // NFS and CIFS from fstab: Unmount only where the user may (N8). xxplorer's own
            // SFTP mounts are disconnected by xxplorer instead.
            v.can_unmount = m.fs_type != "fuse.xxplorer-sftp" && user_mounts.contains(p);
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

/// The current mounted volumes on this machine.
pub fn current_volumes() -> Vec<Volume> {
    let text = std::fs::read("/proc/self/mountinfo").unwrap_or_default();
    let entries = parse_mountinfo(&text);
    let user = std::env::var("USER").unwrap_or_default();
    let gvfs = entries
        .iter()
        .find(|m| m.fs_type == "fuse.gvfsd-fuse")
        .and_then(|m| std::fs::read_dir(&m.mount_point).ok())
        .map(|rd| rd.flatten().map(|e| e.file_name()).collect::<Vec<_>>())
        .unwrap_or_default();
    let fstab = std::fs::read("/etc/fstab").unwrap_or_default();
    volumes_from_mounts(&entries, &user, &gvfs, &user_unmountable(&fstab))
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

#[cfg(test)]
mod tests {
    use super::*;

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
    fn classifies_like_dolphin() {
        let e = parse_mountinfo(SAMPLE.as_bytes());
        let shares = [
            OsString::from("sftp:host=mars,user=me"),
            OsString::from("smb-share:server=nas,share=media"),
        ];
        let v = volumes_from_mounts(&e, "me", &shares, &[]);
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
        let v = volumes_from_mounts(&e, "me", &[], &user);
        let nas = v.iter().find(|v| v.label == "nas").unwrap();
        assert!(nas.can_unmount, "fstab says user");
        let v = volumes_from_mounts(&e, "me", &[], &[]);
        let nas = v.iter().find(|v| v.label == "nas").unwrap();
        assert!(!nas.can_unmount, "only root may unmount it");
        let shares = [OsString::from("smb-share:server=nas,share=media")];
        let v = volumes_from_mounts(&e, "me", &shares, &[]);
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
