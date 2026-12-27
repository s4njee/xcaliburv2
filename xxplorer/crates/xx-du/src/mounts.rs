//! Which devices count as "the same filesystem" for a one-filesystem scan (plan-ncdu.md §3.3).
//!
//! A plain `st_dev` comparison is wrong on ZFS and btrfs: every ZFS dataset and every btrfs
//! subvolume has its own device number, so `/mnt/raid6` (a pool whose media folders are
//! datasets) would stop at each one (spike D0). Here, datasets of one pool and subvolumes of one
//! btrfs device are one filesystem, decided from `/proc/self/mountinfo`.

use std::collections::HashMap;

/// What a device is mounted as.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MountFs {
    pub fstype: String,
    pub source: String,
    pub mount_point: Vec<u8>,
}

/// The mounts in effect, by device number.
#[derive(Clone, Debug, Default)]
pub struct MountTable {
    by_dev: HashMap<u64, MountFs>,
}

/// Kernel pseudo-filesystems: never scanned (their sizes are not disk usage).
const KERNEL_FS: &[&str] = &[
    "proc",
    "sysfs",
    "devtmpfs",
    "devfs",
    "devpts",
    "cgroup",
    "cgroup2",
    "debugfs",
    "tracefs",
    "securityfs",
    "pstore",
    "bpf",
    "configfs",
    "efivarfs",
    "mqueue",
    "hugetlbfs",
    "binfmt_misc",
    "autofs",
    "fusectl",
    "rpc_pipefs",
    "nsfs",
    "selinuxfs",
];

#[derive(PartialEq, Eq)]
enum Key<'a> {
    Pool(&'a str),
    Btrfs(&'a str),
    /// An APFS container (`disk3` of `/dev/disk3s5`): a Mac's system and data volumes are
    /// one disk, reached through firmlinks (MAC-D8).
    Container(&'a str),
    Dev(u64),
}

/// The APFS container of a volume's device: `disk3` for `/dev/disk3s1s1`.
fn container(source: &str) -> Option<&str> {
    let disk = source.strip_prefix("/dev/")?;
    let digits = disk.strip_prefix("disk")?;
    let end = digits.find(|c: char| !c.is_ascii_digit())?;
    (end > 0).then(|| &disk[..4 + end])
}

fn device_id(major: u32, minor: u32) -> u64 {
    let device = rustix::fs::makedev(major, minor);
    #[cfg(target_os = "linux")]
    return device;
    #[cfg(target_os = "macos")]
    u64::from(device as u32)
}

impl MountTable {
    /// The current process's mounts; empty if `/proc` can't be read (then only device numbers
    /// decide).
    #[cfg(target_os = "linux")]
    pub fn current() -> Self {
        std::fs::read("/proc/self/mountinfo")
            .map(|t| Self::parse(&t))
            .unwrap_or_default()
    }

    #[cfg(target_os = "macos")]
    pub fn current() -> Self {
        use std::os::unix::ffi::OsStringExt;
        use std::os::unix::fs::MetadataExt;

        let mut by_dev = HashMap::new();
        for mount in xx_core::fs::system_mounts().unwrap_or_default() {
            // Never stat a potentially stalled network mount just to classify local volumes.
            if mount.local
                && let Ok(metadata) = std::fs::metadata(&mount.path)
            {
                by_dev.insert(
                    metadata.dev(),
                    MountFs {
                        fstype: mount.kind,
                        source: mount.source,
                        mount_point: mount.path.into_os_string().into_vec(),
                    },
                );
            }
        }
        Self { by_dev }
    }

    pub fn parse(text: &[u8]) -> Self {
        let mut by_dev = HashMap::new();
        for line in text.split(|&b| b == b'\n') {
            let fields: Vec<&[u8]> = line.split(|&b| b == b' ').collect();
            let Some(sep) = fields.iter().position(|f| *f == b"-") else {
                continue;
            };
            if fields.len() < sep + 3 || sep < 6 {
                continue;
            }
            let Some((major, minor)) = std::str::from_utf8(fields[2])
                .ok()
                .and_then(|mm| mm.split_once(':'))
                .and_then(|(a, b)| Some((a.parse::<u32>().ok()?, b.parse::<u32>().ok()?)))
            else {
                continue;
            };
            let dev = device_id(major, minor);
            by_dev.insert(
                dev,
                MountFs {
                    fstype: String::from_utf8_lossy(fields[sep + 1]).into_owned(),
                    source: String::from_utf8_lossy(&unescape(fields[sep + 2])).into_owned(),
                    mount_point: unescape(fields[4]),
                },
            );
        }
        Self { by_dev }
    }

    pub fn get(&self, dev: u64) -> Option<&MountFs> {
        self.by_dev.get(&dev)
    }

    fn key(&self, dev: u64) -> Key<'_> {
        match self.by_dev.get(&dev) {
            Some(m) if m.fstype == "zfs" => Key::Pool(m.source.split('/').next().unwrap_or("")),
            Some(m) if m.fstype == "btrfs" => Key::Btrfs(&m.source),
            Some(m) if m.fstype == "apfs" => match container(&m.source) {
                Some(c) => Key::Container(c),
                None => Key::Dev(dev),
            },
            _ => Key::Dev(dev),
        }
    }

    /// Whether `dev` is the same filesystem as `root_dev` for a one-filesystem scan.
    pub fn same_fs(&self, root_dev: u64, dev: u64) -> bool {
        if dev == root_dev {
            return true;
        }
        // A btrfs subvolume that isn't mounted on its own has no mountinfo line of its own.
        if !self.by_dev.contains_key(&dev)
            && self
                .by_dev
                .get(&root_dev)
                .is_some_and(|m| m.fstype == "btrfs")
        {
            return true;
        }
        self.key(root_dev) == self.key(dev)
    }

    /// The top folder of the filesystem `path` is on: its parents are climbed while they are
    /// the same filesystem, so a ZFS dataset leads to its pool's top and a btrfs subvolume to
    /// its device's (they share their free space). `dev_of` gives a folder's device number.
    pub fn top_of(
        &self,
        path: &std::path::Path,
        dev_of: impl Fn(&std::path::Path) -> Option<u64>,
    ) -> std::path::PathBuf {
        let Some(dev) = dev_of(path) else {
            return path.to_path_buf();
        };
        let mut top = path;
        while let Some(parent) = top.parent() {
            match dev_of(parent) {
                Some(d) if self.same_fs(dev, d) => top = parent,
                _ => break,
            }
        }
        top.to_path_buf()
    }

    /// [`Self::top_of`] on the running system.
    pub fn top_of_path(&self, path: &std::path::Path) -> std::path::PathBuf {
        use std::os::unix::fs::MetadataExt;
        self.top_of(path, |p| std::fs::metadata(p).ok().map(|m| m.dev()))
    }

    /// Whether `dev` is a kernel pseudo-filesystem.
    pub fn is_kernel_fs(&self, dev: u64) -> bool {
        self.by_dev
            .get(&dev)
            .is_some_and(|m| KERNEL_FS.contains(&m.fstype.as_str()))
    }
}

/// mountinfo escapes space, tab, newline and backslash as `\ooo`.
fn unescape(f: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(f.len());
    let mut i = 0;
    while i < f.len() {
        if f[i] == b'\\'
            && i + 3 < f.len()
            && f[i + 1] <= b'3'
            && f[i + 1..i + 4].iter().all(|b| (b'0'..=b'7').contains(b))
        {
            out.push((f[i + 1] - b'0') * 64 + (f[i + 2] - b'0') * 8 + (f[i + 3] - b'0'));
            i += 4;
        } else {
            out.push(f[i]);
            i += 1;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escapes_that_are_no_byte_stay_as_they_are() {
        assert_eq!(unescape(br"a\040b\377"), b"a b\xff");
        assert_eq!(unescape(br"\415"), br"\415");
    }

    const INFO: &[u8] = b"\
25 1 0:32 / / rw,noatime shared:1 - zfs zpcachyos/ROOT/cos/root rw,xattr
30 25 0:40 / /home rw,noatime shared:5 - zfs zpcachyos/ROOT/cos/home rw,xattr
40 25 0:50 / /mnt/raid6 rw,noatime shared:9 - zfs tank rw,xattr
41 40 0:51 / /mnt/raid6/movies rw,noatime shared:10 - zfs tank/movies rw,xattr
50 25 259:3 / /mnt/nvme rw,relatime shared:20 - ext4 /dev/nvme1n1p2 rw
60 25 0:22 / /proc rw,nosuid shared:2 - proc proc rw
70 25 0:60 /@data /mnt/my\\040data rw shared:30 - btrfs /dev/sda1 rw,subvol=/@data
71 25 0:61 /@snap /mnt/snap rw shared:31 - btrfs /dev/sda1 rw,subvol=/@snap
";

    fn dev(minor: u32) -> u64 {
        super::device_id(0, minor)
    }

    #[test]
    fn datasets_of_one_pool_are_one_filesystem() {
        let t = MountTable::parse(INFO);
        assert!(t.same_fs(dev(50), dev(51)), "tank and tank/movies");
        assert!(!t.same_fs(dev(50), dev(32)), "tank and zpcachyos");
        assert!(t.same_fs(dev(32), dev(40)), "zpcachyos datasets");
        assert!(
            !t.same_fs(dev(32), super::device_id(259, 3)),
            "zfs and ext4"
        );
        assert!(t.same_fs(dev(60), dev(61)), "btrfs subvolumes of /dev/sda1");
        assert!(t.same_fs(dev(60), dev(99)), "an unmounted btrfs subvolume");
        assert!(!t.same_fs(dev(32), dev(99)), "an unknown device under zfs");
        assert!(t.is_kernel_fs(dev(22)));
        assert!(!t.is_kernel_fs(dev(32)));
        assert_eq!(t.get(dev(60)).unwrap().mount_point, b"/mnt/my data");
    }

    /// DU-LINKS: the disk a folder is on, for Disk Usage from the low-space notice.
    #[test]
    fn a_folder_leads_to_the_top_of_its_filesystem() {
        let t = MountTable::parse(INFO);
        let devs: &[(&str, u64)] = &[
            ("/", dev(32)),
            ("/home", dev(40)),
            ("/home/me", dev(40)),
            ("/mnt", dev(32)),
            ("/mnt/raid6", dev(50)),
            ("/mnt/raid6/movies", dev(51)),
            ("/mnt/raid6/movies/old", dev(51)),
            ("/mnt/nvme", super::device_id(259, 3)),
            ("/mnt/nvme/games", super::device_id(259, 3)),
        ];
        let dev_of = |p: &std::path::Path| {
            devs.iter()
                .find(|(q, _)| std::path::Path::new(q) == p)
                .map(|(_, d)| *d)
        };
        let top = |p: &str| t.top_of(std::path::Path::new(p), dev_of);
        assert_eq!(
            top("/mnt/raid6/movies/old"),
            std::path::Path::new("/mnt/raid6"),
            "the pool's top"
        );
        assert_eq!(top("/mnt/nvme/games"), std::path::Path::new("/mnt/nvme"));
        assert_eq!(
            top("/home/me"),
            std::path::Path::new("/"),
            "one pool with /"
        );
        assert_eq!(
            top("/nowhere"),
            std::path::Path::new("/nowhere"),
            "unknown: itself"
        );
    }

    #[test]
    fn the_running_system_has_a_top() {
        let dir = std::env::temp_dir();
        let top = MountTable::current().top_of_path(&dir);
        assert!(
            dir.starts_with(&top),
            "{} is under {}",
            dir.display(),
            top.display()
        );
    }

    /// A Mac's volumes of one APFS container are one disk (MAC-D8): the sealed system snapshot,
    /// the data volume behind the firmlinks, and VM; another container or an image is not.
    #[test]
    fn volumes_of_one_apfs_container_are_one_filesystem() {
        let fs = |source: &str, at: &str| MountFs {
            fstype: if source.contains("disk9") {
                "hfs"
            } else {
                "apfs"
            }
            .into(),
            source: source.into(),
            mount_point: at.as_bytes().to_vec(),
        };
        let t = MountTable {
            by_dev: HashMap::from([
                (1, fs("/dev/disk3s1s1", "/")),
                (2, fs("/dev/disk3s5", "/System/Volumes/Data")),
                (3, fs("/dev/disk3s6", "/System/Volumes/VM")),
                (4, fs("/dev/disk1s2", "/System/Volumes/xarts")),
                (5, fs("/dev/disk12s1", "/Volumes/Image")),
                (6, fs("/dev/disk9s1", "/Volumes/Old")),
            ]),
        };
        assert!(t.same_fs(1, 2) && t.same_fs(1, 3));
        assert!(!t.same_fs(1, 4) && !t.same_fs(1, 5) && !t.same_fs(1, 6));
        assert_eq!(container("/dev/disk3s1s1"), Some("disk3"));
        assert_eq!(container("/dev/disk12"), None);
        assert_eq!(container("map auto_home"), None);
    }

    #[test]
    fn the_running_system_parses() {
        let t = MountTable::current();
        let root = std::fs::metadata("/").map(|m| {
            use std::os::unix::fs::MetadataExt;
            m.dev()
        });
        if let Ok(root) = root {
            assert!(t.get(root).is_some(), "/ is in mountinfo");
        }
    }
}
