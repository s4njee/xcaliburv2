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
    Dev(u64),
}

impl MountTable {
    /// The current process's mounts; empty if `/proc` can't be read (then only device numbers
    /// decide).
    pub fn current() -> Self {
        std::fs::read("/proc/self/mountinfo")
            .map(|t| Self::parse(&t))
            .unwrap_or_default()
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
            let dev = rustix::fs::makedev(major, minor);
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
        rustix::fs::makedev(0, minor)
    }

    #[test]
    fn datasets_of_one_pool_are_one_filesystem() {
        let t = MountTable::parse(INFO);
        assert!(t.same_fs(dev(50), dev(51)), "tank and tank/movies");
        assert!(!t.same_fs(dev(50), dev(32)), "tank and zpcachyos");
        assert!(t.same_fs(dev(32), dev(40)), "zpcachyos datasets");
        assert!(
            !t.same_fs(dev(32), rustix::fs::makedev(259, 3)),
            "zfs and ext4"
        );
        assert!(t.same_fs(dev(60), dev(61)), "btrfs subvolumes of /dev/sda1");
        assert!(t.same_fs(dev(60), dev(99)), "an unmounted btrfs subvolume");
        assert!(!t.same_fs(dev(32), dev(99)), "an unknown device under zfs");
        assert!(t.is_kernel_fs(dev(22)));
        assert!(!t.is_kernel_fs(dev(32)));
        assert_eq!(t.get(dev(60)).unwrap().mount_point, b"/mnt/my data");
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
