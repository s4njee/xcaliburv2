//! What Properties says about a server's share (N12): its address without a password, the
//! protocol and its version where the system says, who it's connected as, what mounted it, and
//! its capacity.
//!
//! Only a share's own root has these, as in Finder's Get Info on a server. Everything but the
//! capacity comes from the mount table and the GVfs folder's name, so it never waits on the
//! server.

use std::path::Path;
#[cfg(target_os = "linux")]
use std::path::PathBuf;

/// What mounted a share.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Backend {
    /// The desktop's GVfs, through its FUSE bridge.
    Gvfs,
    /// The kernel's own client (`cifs`, `nfs`).
    Kernel,
    /// `sshfs`.
    Sshfs,
    /// xxplorer itself: its SFTP and `xs://` folders.
    Xxplorer,
    /// macOS.
    Mac,
}

impl Backend {
    pub fn text(self) -> &'static str {
        match self {
            Backend::Gvfs => "GVfs",
            Backend::Kernel => "Linux kernel",
            Backend::Sshfs => "sshfs",
            Backend::Xxplorer => "xxplorer",
            Backend::Mac => "macOS",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShareInfo {
    /// The address to connect to it again, never with a password.
    pub address: Option<String>,
    /// "SMB", "NFS", "SFTP", "xs", "AFP", "WebDAV".
    pub protocol: &'static str,
    /// "3.1.1", "4.2": only when the mount says.
    pub version: Option<String>,
    /// The user it's connected as; "Guest" for an SMB guest.
    pub user: Option<String>,
    pub backend: Backend,
}

impl ShareInfo {
    /// "SMB 3.1.1", or "SMB" when the version isn't known.
    pub fn protocol_text(&self) -> String {
        match &self.version {
            Some(version) => format!("{} {version}", self.protocol),
            None => self.protocol.to_owned(),
        }
    }
}

/// A share's size and what's free on it, in bytes, as the server reports them. Asks the
/// server, so call it off the UI thread.
pub fn space(path: &Path) -> Option<(u64, u64)> {
    #[cfg(windows)]
    return (xx_winapi::volumes::free_space(path).ok()).map(|(free, total)| (total, free));
    #[cfg(unix)]
    {
        let stat = rustix::fs::statvfs(path).ok()?;
        let block = stat.f_frsize.max(1);
        Some((stat.f_blocks * block, stat.f_bavail * block))
    }
}

/// The user an address names (`smb://bob@nas/media` is bob).
fn user_of(address: &str) -> Option<String> {
    let url = url::Url::parse(address).ok()?;
    let user = percent_encoding::percent_decode_str(url.username()).decode_utf8_lossy();
    (!user.is_empty()).then(|| user.into_owned())
}

/// One mount of `/proc/self/mountinfo` as N12 needs it: the super options are where `cifs` and
/// `nfs` keep the protocol version and the user.
#[cfg(target_os = "linux")]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MountLine {
    pub mount_point: PathBuf,
    pub fs_type: String,
    pub source: String,
    pub super_options: String,
}

#[cfg(target_os = "linux")]
pub fn parse_lines(text: &[u8]) -> Vec<MountLine> {
    use std::ffi::OsString;
    use std::os::unix::ffi::OsStringExt;

    let unescape = crate::mounts::unescape;
    let lossy = |f: &[u8]| String::from_utf8_lossy(&unescape(f)).into_owned();
    text.split(|&b| b == b'\n')
        .filter_map(|line| {
            let fields: Vec<&[u8]> = line.split(|&b| b == b' ').collect();
            let sep = fields.iter().position(|f| *f == b"-")?;
            (sep >= 6 && fields.len() >= sep + 4).then(|| MountLine {
                mount_point: PathBuf::from(OsString::from_vec(unescape(fields[4]))),
                fs_type: lossy(fields[sep + 1]),
                source: lossy(fields[sep + 2]),
                super_options: lossy(fields[sep + 3]),
            })
        })
        .collect()
}

/// An option's value in a comma-separated list (`vers=3.1.1`).
#[cfg(target_os = "linux")]
fn option<'a>(options: &'a str, key: &str) -> Option<&'a str> {
    options
        .split(',')
        .find_map(|kv| kv.strip_prefix(key)?.strip_prefix('='))
        .filter(|v| !v.is_empty())
}

/// `nfs://host/export` for a host and an export path, as Connect to Server takes it.
#[cfg(target_os = "linux")]
fn nfs_address(host: &str, export: &[u8]) -> Option<String> {
    let host = if host.contains(':') && !host.starts_with('[') {
        format!("[{host}]")
    } else {
        host.to_owned()
    };
    let server = crate::network::Server::parse(&format!("nfs://{host}/")).ok()?;
    Some(server.with_share(export).uri().to_owned())
}

/// What a GVfs share folder's name (`smb-share:server=nas,share=media,user=bob`) says.
#[cfg(target_os = "linux")]
fn from_gvfs(name: &str) -> Option<ShareInfo> {
    let (scheme, rest) = name.split_once(':')?;
    let protocol = match scheme {
        "smb-share" => "SMB",
        "nfs" => "NFS",
        "sftp" => "SFTP",
        "afp-volume" => "AFP",
        "dav" | "davs" => "WebDAV",
        "ftp" | "ftps" => "FTP",
        _ => return None,
    };
    let user = option(rest, "user").map(|user| {
        percent_encoding::percent_decode_str(user)
            .decode_utf8_lossy()
            .into_owned()
    });
    Some(ShareInfo {
        address: crate::mounts::gvfs_address(name),
        protocol,
        version: None,
        user,
        backend: Backend::Gvfs,
    })
}

/// What's known about the share whose root is `path`, from the mount table `lines`. `own` gives
/// the address of one of xxplorer's own mounts. `None` for anything that isn't a share's root.
#[cfg(target_os = "linux")]
pub fn of(
    path: &Path,
    lines: &[MountLine],
    own: &dyn Fn(&Path) -> Option<String>,
) -> Option<ShareInfo> {
    if let Some((root, _)) = crate::mounts::gvfs_share_root(path) {
        let name = root.file_name()?.to_string_lossy();
        return (root == path).then(|| from_gvfs(&name)).flatten();
    }
    // The last mount on a path is the one in use.
    let line = lines.iter().rev().find(|l| l.mount_point == path)?;
    let options = line.super_options.as_str();
    match line.fs_type.as_str() {
        "cifs" | "smb3" => {
            let place = line.source.strip_prefix("//")?.replace('\\', "/");
            let (host, share) = place.split_once('/')?;
            let user = option(options, "username")
                .or_else(|| option(options, "user"))
                .map(str::to_owned)
                .or_else(|| (option(options, "sec") == Some("none")).then(|| "Guest".into()));
            Some(ShareInfo {
                address: Some(format!("smb://{host}/{}", share.trim_end_matches('/'))),
                protocol: "SMB",
                version: option(options, "vers").map(str::to_owned),
                user,
                backend: Backend::Kernel,
            })
        }
        "nfs" | "nfs4" => {
            let (host, export) = match line.source.strip_prefix('[') {
                Some(rest) => {
                    let (host, export) = rest.split_once("]:")?;
                    (host, export)
                }
                None => line.source.split_once(':')?,
            };
            Some(ShareInfo {
                address: nfs_address(host, export.as_bytes()),
                protocol: "NFS",
                version: option(options, "vers")
                    .or_else(|| option(options, "nfsvers"))
                    .map(str::to_owned),
                user: None,
                backend: Backend::Kernel,
            })
        }
        "fuse.sshfs" => {
            let (at, folder) = line.source.split_once(':')?;
            let folder = if folder.starts_with('/') {
                folder.to_owned()
            } else {
                format!("/{folder}")
            };
            let address = format!("sftp://{at}{folder}");
            Some(ShareInfo {
                user: user_of(&address),
                address: Some(address),
                protocol: "SFTP",
                version: None,
                backend: Backend::Sshfs,
            })
        }
        "fuse.xxplorer-sftp" | "fuse.xxplorer-xs" => {
            let address = own(path);
            Some(ShareInfo {
                user: address.as_deref().and_then(user_of),
                address,
                protocol: if line.fs_type.ends_with("-xs") {
                    "xs"
                } else {
                    "SFTP"
                },
                version: None,
                backend: Backend::Xxplorer,
            })
        }
        _ => None,
    }
}

/// The share holding `path` (its root, below it or at it) in the mount table `lines`, and its
/// root: for Disk Usage, which keys a share's scan by its address (N19).
#[cfg(target_os = "linux")]
pub fn containing_in(
    path: &Path,
    lines: &[MountLine],
    own: &dyn Fn(&Path) -> Option<String>,
) -> Option<(PathBuf, ShareInfo)> {
    if let Some((root, _)) = crate::mounts::gvfs_share_root(path) {
        return of(&root, lines, own).map(|info| (root, info));
    }
    // The deepest mount holding it; the last of several on one path, as that's the one seen.
    let line = lines
        .iter()
        .filter(|l| path.starts_with(&l.mount_point))
        .max_by_key(|l| l.mount_point.as_os_str().len())?;
    of(&line.mount_point, lines, own).map(|info| (line.mount_point.clone(), info))
}

/// [`containing_in`] with this machine's mount table.
#[cfg(target_os = "linux")]
pub fn containing(
    path: &Path,
    own: &dyn Fn(&Path) -> Option<String>,
) -> Option<(PathBuf, ShareInfo)> {
    let lines = if crate::mounts::gvfs_share_root(path).is_some() {
        Vec::new()
    } else {
        parse_lines(&std::fs::read("/proc/self/mountinfo").ok()?)
    };
    containing_in(path, &lines, own)
}

/// The share holding `path`, and its root, on a Mac.
#[cfg(target_os = "macos")]
pub fn containing(
    path: &Path,
    own: &dyn Fn(&Path) -> Option<String>,
) -> Option<(std::path::PathBuf, ShareInfo)> {
    let root = xx_core::fs::system_mounts()
        .ok()?
        .into_iter()
        .map(|m| m.path)
        .filter(|root| path.starts_with(root))
        .max_by_key(|root| root.as_os_str().len())?;
    lookup(&root, own).map(|info| (root, info))
}

/// The address of the folder `path` on the share `(root, info)` holds it: the share's address
/// and the path inside it (`smb://nas/media/Films`). Disk Usage keeps a share's scan by it
/// (N19). `None` when the share's address isn't known.
pub fn folder_address(path: &Path, root: &Path, info: &ShareInfo) -> Option<String> {
    let address = info.address.as_deref()?.trim_end_matches('/');
    let inside = path.strip_prefix(root).ok()?;
    let mut out = address.to_owned();
    for part in inside.components() {
        out.push('/');
        out.push_str(&part.as_os_str().to_string_lossy());
    }
    Some(out)
}

/// Windows' own paths to shares say what they are. Only xxplorer's own SFTP folders, which are
/// drives, need looking up.
#[cfg(windows)]
pub fn containing(
    path: &Path,
    own: &dyn Fn(&Path) -> Option<String>,
) -> Option<(std::path::PathBuf, ShareInfo)> {
    let root = xx_winapi::volumes::root_of(path).ok()?;
    let info = lookup(&root, own)?;
    Some((root, info))
}

#[cfg(windows)]
pub fn lookup(path: &Path, own: &dyn Fn(&Path) -> Option<String>) -> Option<ShareInfo> {
    let address = own(path)?;
    Some(ShareInfo {
        user: user_of(&address),
        address: Some(address),
        protocol: "SFTP",
        version: None,
        backend: Backend::Xxplorer,
    })
}

/// [`of`] with this machine's mount table.
#[cfg(target_os = "linux")]
pub fn lookup(path: &Path, own: &dyn Fn(&Path) -> Option<String>) -> Option<ShareInfo> {
    // A GVfs folder needs no table.
    let lines = if crate::mounts::gvfs_share_root(path).is_some() {
        Vec::new()
    } else {
        parse_lines(&std::fs::read("/proc/self/mountinfo").ok()?)
    };
    of(path, &lines, own)
}

/// On a Mac, from the system's mount list: `smbfs`, `nfs`, `afpfs` and `webdav` mounts, and
/// xxplorer's own SFTP folders (loopback NFS).
#[cfg(target_os = "macos")]
pub fn lookup(path: &Path, own: &dyn Fn(&Path) -> Option<String>) -> Option<ShareInfo> {
    let mount = xx_core::fs::system_mounts()
        .ok()?
        .into_iter()
        .find(|m| m.path == path)?;
    if let Some(address) = own(path) {
        return Some(ShareInfo {
            user: user_of(&address),
            address: Some(address),
            protocol: "SFTP",
            version: None,
            backend: Backend::Xxplorer,
        });
    }
    let protocol = match mount.kind.as_str() {
        "smbfs" => "SMB",
        "nfs" => "NFS",
        "afpfs" => "AFP",
        "webdav" => "WebDAV",
        _ => return None,
    };
    let address = crate::mounts::share_address(&mount.kind, &mount.source);
    Some(ShareInfo {
        user: address.as_deref().and_then(user_of),
        address,
        protocol,
        version: None,
        backend: Backend::Mac,
    })
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    const TABLE: &[u8] = b"\
24 1 0:21 / / rw,relatime shared:1 - btrfs /dev/nvme0n1p2 rw,ssd
90 24 0:50 / /mnt/media rw,relatime shared:40 - cifs //nas/media rw,vers=3.1.1,cache=strict,username=bob,uid=1000
91 24 0:51 / /mnt/guest rw,relatime shared:41 - cifs //nas/public/films rw,vers=3.0,sec=none
92 24 0:52 / /mnt/raid\\040six rw,relatime shared:42 - nfs4 freya:/mnt/raid6 rw,vers=4.2,rsize=1048576,sec=sys
93 24 0:53 / /mnt/old rw,relatime shared:43 - nfs [fe80::1]:/srv/caf\xc3\xa9 rw,vers=3,proto=tcp6
94 24 0:54 / /home/me/mars rw,nosuid shared:44 - fuse.sshfs me@mars:/srv rw,user_id=1000
95 24 0:55 / /run/user/1000/xxplorer/xs/host-ab rw,nosuid shared:45 - fuse.xxplorer-xs loopback/share rw
96 24 0:56 / /run/user/1000/xxplorer/sftp/host-cd rw,nosuid shared:46 - fuse.xxplorer-sftp mars rw
";

    fn own(path: &Path) -> Option<String> {
        path.ends_with("host-cd")
            .then(|| "sftp://me@mars/home/me".to_owned())
    }

    fn info(path: &str) -> Option<ShareInfo> {
        of(Path::new(path), &parse_lines(TABLE), &own)
    }

    #[test]
    fn kernel_shares_tell_their_version_and_user() {
        let smb = info("/mnt/media").unwrap();
        assert_eq!(smb.address.as_deref(), Some("smb://nas/media"));
        assert_eq!(smb.protocol_text(), "SMB 3.1.1");
        assert_eq!(smb.user.as_deref(), Some("bob"));
        assert_eq!(smb.backend, Backend::Kernel);

        let guest = info("/mnt/guest").unwrap();
        assert_eq!(guest.address.as_deref(), Some("smb://nas/public/films"));
        assert_eq!(guest.user.as_deref(), Some("Guest"));

        let nfs = info("/mnt/raid six").unwrap();
        assert_eq!(nfs.address.as_deref(), Some("nfs://freya/mnt/raid6"));
        assert_eq!(nfs.protocol_text(), "NFS 4.2");
        assert_eq!(nfs.user, None);

        let old = info("/mnt/old").unwrap();
        assert_eq!(
            old.address.as_deref(),
            Some("nfs://[fe80::1]/srv/caf%C3%A9")
        );
        assert_eq!(old.protocol_text(), "NFS 3");
    }

    #[test]
    fn gvfs_shares_come_from_the_folder_name() {
        let smb = info("/run/user/1000/gvfs/smb-share:server=nas,share=media,user=bob").unwrap();
        assert_eq!(smb.address.as_deref(), Some("smb://nas/media"));
        assert_eq!(smb.protocol_text(), "SMB");
        assert_eq!(smb.user.as_deref(), Some("bob"));
        assert_eq!(smb.backend, Backend::Gvfs);
        let nfs = info("/run/user/1000/gvfs/nfs:host=freya,prefix=%2Fmnt%2Fraid6").unwrap();
        assert_eq!(nfs.address.as_deref(), Some("nfs://freya/mnt/raid6"));
        // A phone isn't a server's share.
        assert_eq!(info("/run/user/1000/gvfs/mtp:host=Pixel"), None);
    }

    #[test]
    fn sshfs_and_xxplorers_own_mounts() {
        let sshfs = info("/home/me/mars").unwrap();
        assert_eq!(sshfs.address.as_deref(), Some("sftp://me@mars/srv"));
        assert_eq!(sshfs.user.as_deref(), Some("me"));
        assert_eq!(sshfs.backend, Backend::Sshfs);

        let own = info("/run/user/1000/xxplorer/sftp/host-cd").unwrap();
        assert_eq!(own.address.as_deref(), Some("sftp://me@mars/home/me"));
        assert_eq!((own.protocol, own.user.as_deref()), ("SFTP", Some("me")));
        assert_eq!(own.backend, Backend::Xxplorer);
        let xs = info("/run/user/1000/xxplorer/xs/host-ab").unwrap();
        assert_eq!((xs.protocol, xs.address), ("xs", None));
    }

    #[test]
    fn only_a_shares_root_has_details() {
        assert_eq!(info("/mnt/media/Films"), None);
        assert_eq!(
            info("/run/user/1000/gvfs/smb-share:server=nas,share=media/Films"),
            None
        );
        assert_eq!(info("/"), None);
        assert_eq!(info("/home/me"), None);
    }

    #[test]
    fn no_password_reaches_the_address() {
        let table =
            b"1 0 0:1 / /mnt/x rw - cifs //nas/s rw,vers=3.1.1,username=bob,password=hunter2\n";
        let shown = format!("{:?}", of(Path::new("/mnt/x"), &parse_lines(table), &own));
        assert!(!shown.contains("hunter2"), "{shown}");
    }

    #[test]
    fn a_folder_inside_a_share_finds_it_and_its_address() {
        let lines = parse_lines(TABLE);
        let (root, info) = containing_in(Path::new("/mnt/media/Films/2026"), &lines, &own).unwrap();
        assert_eq!(root, Path::new("/mnt/media"));
        assert_eq!(
            folder_address(Path::new("/mnt/media/Films/2026"), &root, &info).as_deref(),
            Some("smb://nas/media/Films/2026")
        );
        assert_eq!(
            folder_address(&root, &root, &info).as_deref(),
            Some("smb://nas/media")
        );
        let gvfs = Path::new("/run/user/1000/gvfs/smb-share:server=nas,share=media/Films");
        let (root, info) = containing_in(gvfs, &lines, &own).unwrap();
        assert_eq!(
            folder_address(gvfs, &root, &info).as_deref(),
            Some("smb://nas/media/Films")
        );
        let own_sftp = Path::new("/run/user/1000/xxplorer/sftp/host-cd/src");
        let (root, info) = containing_in(own_sftp, &lines, &own).unwrap();
        assert_eq!(
            folder_address(own_sftp, &root, &info).as_deref(),
            Some("sftp://me@mars/home/me/src")
        );
        // A local folder isn't on a share.
        assert_eq!(containing_in(Path::new("/home/me"), &lines, &own), None);
    }

    #[test]
    fn capacity_of_a_plain_folder() {
        let (size, free) = space(Path::new("/")).unwrap();
        assert!(size > 0 && free <= size);
    }
}
