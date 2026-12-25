//! What lies on what: folders on file systems, on volumes, on partitions, on drives.
use crate::{Number, number};
use std::{
    collections::{BTreeSet, HashMap},
    ffi::OsString,
    fs, io,
    path::{Component, Path, PathBuf},
};

/// Everything storage on a machine consists of. Each [`Node`] knows what it lies on, down to the
/// drives.
#[derive(Clone, Debug, Default)]
pub struct Map {
    nodes: Vec<Node>,
    /// Which nodes lie on each.
    above: Vec<Vec<usize>>,
    /// Where the file systems are, the one mounted last at the end.
    mounts: Vec<usize>,
    root: PathBuf,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Node {
    /// `sda1`, a volume's own name such as `vg-home`, a pool's name, or where it is mounted.
    pub name: String,
    pub kind: Kind,
    /// The block device's number.
    pub number: Option<Number>,
    /// The kernel's name of the block device, such as `dm-3`.
    pub device: Option<String>,
    /// In bytes, if it has one.
    pub size: Option<u64>,
    /// The nodes it lies on.
    pub on: Vec<usize>,
    /// The folder that is mounted, if it is only a part of the file system (a bind mount).
    pub part: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Kind {
    Drive(Drive),
    Partition,
    /// LUKS or another encrypted volume.
    Encrypted,
    /// An LVM volume.
    Volume,
    /// Several ways to one drive.
    Multipath,
    /// Another device-mapper device.
    Mapped,
    /// An md array, with its level, such as `raid5`.
    Array(String),
    /// A file as a drive.
    Loop(PathBuf),
    /// Compressed memory as a drive.
    Zram,
    /// A ZFS pool, or btrfs on one or more devices.
    Pool(&'static str),
    /// A file system on drives, or in a pool, and its type.
    Mount(String),
    /// A file system of another machine, or one that a program provides. It can hang, so do not
    /// touch it to find out more.
    Remote(String),
    /// A file system in memory, or the kernel's own.
    Virtual(String),
    Swap,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Drive {
    /// The name that stays the same after a restart, of `/dev/disk/by-id` if it is there. `sdq`
    /// may be `sdr` tomorrow.
    pub id: String,
    pub model: String,
    pub serial: String,
    pub bus: Bus,
    /// A hard drive. None if the kernel doesn't say.
    pub rotates: Option<bool>,
    pub removable: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Bus {
    Nvme,
    Sata,
    Sas,
    Usb,
    Mmc,
    Virtual,
    #[default]
    Unknown,
}

impl Bus {
    pub fn name(self) -> &'static str {
        match self {
            Self::Nvme => "NVMe",
            Self::Sata => "SATA",
            Self::Sas => "SAS",
            Self::Usb => "USB",
            Self::Mmc => "MMC",
            Self::Virtual => "virtual",
            Self::Unknown => "",
        }
    }
}

impl Map {
    /// Read the machine whose file system starts at `root`: `/`, or a recorded one.
    pub fn read(root: &Path) -> io::Result<Self> {
        let mut map = Self {
            root: root.to_owned(),
            ..Self::default()
        };
        let mut udev = Vec::new();
        map.devices(&mut udev)?;
        let mounts = mounts(root);
        map.pools(&udev, &mounts);
        map.add_mounts(mounts);
        map.files();
        map.above = vec![Vec::new(); map.nodes.len()];
        for (index, node) in map.nodes.iter().enumerate() {
            for &below in &node.on {
                map.above[below].push(index);
            }
        }
        Ok(map)
    }

    pub fn nodes(&self) -> &[Node] {
        &self.nodes
    }

    /// The drives themselves: adding up what they do counts nothing twice.
    pub fn drives(&self) -> impl Iterator<Item = (usize, &Drive)> {
        self.nodes
            .iter()
            .enumerate()
            .filter_map(|(index, node)| match &node.kind {
                Kind::Drive(drive) => Some((index, drive)),
                _ => None,
            })
    }

    pub fn by_number(&self, number: Number) -> Option<usize> {
        self.nodes
            .iter()
            .position(|node| node.number == Some(number))
    }

    /// The drives a node lies on, or itself if it is one.
    pub fn drives_under(&self, node: usize) -> Vec<usize> {
        self.reach(node, |at| &self.nodes[at].on)
            .into_iter()
            .filter(|&at| matches!(self.nodes[at].kind, Kind::Drive(_)))
            .collect()
    }

    /// Everything that lies on a node: partitions, volumes, pools, file systems.
    pub fn all_on(&self, node: usize) -> Vec<usize> {
        let mut found = self.reach(node, |at| &self.above[at]);
        found.retain(|&at| at != node);
        found
    }

    fn reach<'a>(&'a self, from: usize, next: impl Fn(usize) -> &'a Vec<usize>) -> Vec<usize> {
        let (mut seen, mut waiting) = (BTreeSet::new(), vec![from]);
        while let Some(at) = waiting.pop() {
            if seen.insert(at) {
                waiting.extend(next(at));
            }
        }
        seen.into_iter().collect()
    }

    /// The file system a path is on. Follows symbolic links, but asks nothing of a file system
    /// that could hang.
    pub fn locate(&self, path: &Path) -> Option<usize> {
        let mut real = PathBuf::from("/");
        let mut waiting: Vec<OsString> = Vec::new();
        let push = |waiting: &mut Vec<OsString>, path: &Path| {
            waiting.extend(path.components().rev().filter_map(|part| match part {
                Component::Normal(name) => Some(name.to_owned()),
                Component::ParentDir => Some("..".into()),
                _ => None,
            }));
        };
        push(&mut waiting, path);
        let mut links = 0;
        while let Some(part) = waiting.pop() {
            if part == ".." {
                real.pop();
                continue;
            }
            real.push(&part);
            let at = self.mounted_at(&real)?;
            if matches!(self.nodes[at].kind, Kind::Remote(_)) {
                return Some(at);
            }
            if let Ok(target) = fs::read_link(self.inside(&real)) {
                links += 1;
                if links > 40 {
                    return None;
                }
                real.pop();
                if target.is_absolute() {
                    real = PathBuf::from("/");
                }
                push(&mut waiting, &target);
            }
        }
        self.mounted_at(&real)
    }

    /// The file system over a path without links: the deepest, and of those at the same place the
    /// last.
    fn mounted_at(&self, path: &Path) -> Option<usize> {
        self.mounts
            .iter()
            .copied()
            .filter(|&at| path.starts_with(&self.nodes[at].name))
            .max_by_key(|&at| Path::new(&self.nodes[at].name).components().count())
    }

    fn inside(&self, path: &Path) -> PathBuf {
        self.root.join(path.strip_prefix("/").unwrap_or(path))
    }

    /// The block devices and what each is built on.
    fn devices(&mut self, udev: &mut Vec<HashMap<String, String>>) -> io::Result<()> {
        let block = self.root.join("sys/block");
        let mut names: Vec<_> = fs::read_dir(&block)?
            .flatten()
            .filter_map(|entry| entry.file_name().into_string().ok())
            .collect();
        names.sort_unstable();
        let ids = stable_names(&self.root);
        let mut slaves = Vec::new();
        for name in names {
            let folder = block.join(&name);
            let sectors: u64 = text(&folder, "size").parse().unwrap_or(0);
            // Loop devices without a file, card readers without a card.
            if sectors == 0 {
                continue;
            }
            let Some(at) = number(&text(&folder, "dev")) else {
                continue;
            };
            let info = udev_data(&self.root, at);
            let mut own = name.clone();
            let kind = if folder.join("dm").is_dir() {
                own = text(&folder, "dm/name");
                let uuid = text(&folder, "dm/uuid");
                match uuid.split('-').next().unwrap_or("") {
                    "CRYPT" => Kind::Encrypted,
                    "LVM" => Kind::Volume,
                    "mpath" => Kind::Multipath,
                    part if part.starts_with("part") => Kind::Partition,
                    _ => Kind::Mapped,
                }
            } else if folder.join("md").is_dir() {
                Kind::Array(text(&folder, "md/level"))
            } else if name.starts_with("loop") {
                Kind::Loop(PathBuf::from(text(&folder, "loop/backing_file")))
            } else if name.starts_with("zram") || name.starts_with("ram") {
                Kind::Zram
            } else if folder.join("device").exists() {
                // Optical drives.
                if text(&folder, "device/type") == "5" {
                    continue;
                }
                Kind::Drive(drive(&folder, &name, &info, ids.get(&name)))
            } else {
                Kind::Mapped
            };
            let mut below = Vec::new();
            for slave in fs::read_dir(folder.join("slaves"))
                .into_iter()
                .flatten()
                .flatten()
            {
                below.extend(slave.file_name().into_string());
            }
            let whole = self.nodes.len();
            slaves.push((whole, below));
            udev.push(info);
            self.nodes.push(Node {
                name: own,
                kind,
                number: Some(at),
                device: Some(name.clone()),
                size: Some(sectors.saturating_mul(512)),
                on: Vec::new(),
                part: None,
            });
            let mut parts: Vec<(u32, Node)> = fs::read_dir(&folder)
                .into_iter()
                .flatten()
                .flatten()
                .filter_map(|entry| {
                    let folder = entry.path();
                    let order = text(&folder, "partition").parse().ok()?;
                    let name = entry.file_name().into_string().ok()?;
                    let sectors: u64 = text(&folder, "size").parse().ok()?;
                    let node = Node {
                        name: name.clone(),
                        kind: Kind::Partition,
                        number: Some(number(&text(&folder, "dev"))?),
                        device: Some(name),
                        size: Some(sectors.saturating_mul(512)),
                        on: vec![whole],
                        part: None,
                    };
                    Some((order, node))
                })
                .collect();
            parts.sort_by_key(|(order, _)| *order);
            for (_, part) in parts {
                udev.push(udev_data(&self.root, part.number.unwrap_or_default()));
                self.nodes.push(part);
            }
        }
        for (node, below) in slaves {
            self.nodes[node].on = below.iter().filter_map(|name| self.device(name)).collect();
        }
        Ok(())
    }

    /// `sda1`, by the kernel's name.
    pub fn device(&self, name: &str) -> Option<usize> {
        self.nodes
            .iter()
            .position(|node| node.device.as_deref() == Some(name))
    }

    /// A mount's source: `/dev/sda1`, `/dev/mapper/home`, `/dev/disk/by-uuid/…`.
    fn source(&self, path: &str) -> Option<usize> {
        let name = path.strip_prefix("/dev/")?;
        self.device(name)
            .or_else(|| {
                let name = name.strip_prefix("mapper/")?;
                self.nodes
                    .iter()
                    .position(|node| node.device.is_some() && node.name == name)
            })
            .or_else(|| {
                let target = fs::read_link(self.inside(Path::new(path))).ok()?;
                self.device(target.file_name()?.to_str()?)
            })
    }

    /// ZFS pools in use, by the label udev found on their members, and btrfs by its own list.
    fn pools(&mut self, udev: &[HashMap<String, String>], mounts: &[Mounted]) {
        let mut pools: BTreeSet<String> = fs::read_dir(self.root.join("proc/spl/kstat/zfs"))
            .into_iter()
            .flatten()
            .flatten()
            .filter(|entry| entry.path().is_dir())
            .filter_map(|entry| entry.file_name().into_string().ok())
            .collect();
        for mount in mounts.iter().filter(|mount| mount.fs == "zfs") {
            pools.insert(pool_of(&mount.source).to_owned());
        }
        for pool in pools {
            let on = (0..udev.len())
                .filter(|&at| {
                    let get = |key: &str| udev[at].get(key).map(String::as_str);
                    get("ID_FS_TYPE") == Some("zfs_member") && get("ID_FS_LABEL") == Some(&pool)
                })
                .collect::<Vec<_>>();
            // udev finds the label on a whole drive too, not only on its partition.
            let whole: BTreeSet<_> = on
                .iter()
                .flat_map(|&at| self.nodes[at].on.clone())
                .collect();
            let on = on.into_iter().filter(|at| !whole.contains(at)).collect();
            self.nodes.push(Node {
                name: pool,
                kind: Kind::Pool("zfs"),
                number: None,
                device: None,
                size: None,
                on,
                part: None,
            });
        }
        for entry in fs::read_dir(self.root.join("sys/fs/btrfs"))
            .into_iter()
            .flatten()
            .flatten()
        {
            let Ok(devices) = fs::read_dir(entry.path().join("devices")) else {
                continue; // `features`
            };
            let mut on: Vec<_> = devices
                .flatten()
                .filter_map(|device| self.device(device.file_name().to_str()?))
                .collect();
            on.sort_unstable();
            let label = text(&entry.path(), "label");
            let name = if label.is_empty() {
                entry.file_name().to_string_lossy().into_owned()
            } else {
                label
            };
            self.nodes.push(Node {
                name,
                kind: Kind::Pool("btrfs"),
                number: None,
                device: None,
                size: None,
                on,
                part: None,
            });
        }
    }

    fn add_mounts(&mut self, mounts: Vec<Mounted>) {
        for mount in mounts {
            let (kind, on) = self.what_is(&mount);
            self.mounts.push(self.nodes.len());
            self.nodes.push(Node {
                name: mount.at,
                kind,
                number: None,
                device: None,
                size: None,
                on,
                part: (mount.folder != "/" && mount.fs != "btrfs" && mount.fs != "zfs")
                    .then_some(mount.folder),
            });
        }
    }

    /// A mount's kind, and the nodes it lies on.
    fn what_is(&self, mount: &Mounted) -> (Kind, Vec<usize>) {
        let fs = mount.fs.clone();
        let mut on = Vec::new();
        if fs == "zfs" {
            let pool = pool_of(&mount.source);
            on.extend(
                self.nodes
                    .iter()
                    .position(|node| node.kind == Kind::Pool("zfs") && node.name == pool),
            );
            return (Kind::Mount(fs), on);
        }
        on.extend(self.by_number(mount.number));
        if remote(&fs) {
            // ntfs-3g and the like are programs too, but on a drive of this machine.
            return (Kind::Remote(fs), on);
        }
        if on.is_empty() {
            // Several devices are written `/dev/a:/dev/b` (bcachefs).
            on.extend(mount.source.split(':').filter_map(|part| self.source(part)));
        }
        if fs == "btrfs"
            && let Some(pool) = self.nodes.iter().position(|node| {
                node.kind == Kind::Pool("btrfs") && on.iter().any(|at| node.on.contains(at))
            })
        {
            on = vec![pool];
        }
        if on.is_empty() && fs != "overlay" {
            (Kind::Virtual(fs), on)
        } else {
            (Kind::Mount(fs), on)
        }
    }

    /// The nodes each mount of a `mountinfo` lies on, by the mount's id. A process in a container
    /// has mounts of its own, in `/proc/PID/mountinfo`, and names them in `/proc/PID/fdinfo`.
    pub fn mounted(&self, mountinfo: &str) -> HashMap<u32, Vec<usize>> {
        parse_mounts(mountinfo)
            .map(|mount| (mount.id, self.what_is(&mount).1))
            .collect()
    }

    /// The pool or array a drive is a member of, with others.
    pub fn group(&self, drive: usize) -> Option<usize> {
        self.all_on(drive).into_iter().find(|&at| {
            matches!(self.nodes[at].kind, Kind::Pool(_) | Kind::Array(_))
                && self.drives_under(at).len() > 1
        })
    }

    /// What a person would say is on it: a pool's name, or where its file systems are mounted.
    pub fn holds(&self, node: usize) -> Vec<String> {
        let on = self.all_on(node);
        let named = |test: &dyn Fn(&Node) -> bool| -> Vec<String> {
            let mut names: Vec<_> = on
                .iter()
                .map(|&at| &self.nodes[at])
                .filter(|node| test(node))
                .map(|node| node.name.clone())
                .collect();
            names.sort_by_key(|name| (name.len(), name.clone()));
            names.dedup();
            names
        };
        // A ZFS pool often has dozens of file systems.
        let mut holds = named(&|node| node.kind == Kind::Pool("zfs"));
        let mounted = |node: &Node| match &node.kind {
            Kind::Mount(fs) => fs != "zfs",
            Kind::Remote(_) => true,
            _ => false,
        };
        let mut mounts = named(&|node| mounted(node) && node.part.is_none());
        if mounts.is_empty() {
            mounts = named(&mounted);
        }
        holds.append(&mut mounts);
        if !named(&|node| node.kind == Kind::Swap).is_empty() {
            holds.push("swap".into());
        }
        holds
    }

    /// Swap, and the devices that are files: they lie on a file system in their turn.
    fn files(&mut self) {
        for at in 0..self.nodes.len() {
            if let Kind::Loop(file) = &self.nodes[at].kind
                && let Some(mount) = self.locate(&file.clone())
            {
                self.nodes[at].on = vec![mount];
            }
        }
        for line in text(&self.root, "proc/swaps").lines().skip(1) {
            let Some(name) = line.split_ascii_whitespace().next().map(unescape) else {
                continue;
            };
            let on = self
                .source(&name)
                .or_else(|| self.locate(Path::new(&name)))
                .into_iter()
                .collect();
            self.nodes.push(Node {
                name,
                kind: Kind::Swap,
                number: None,
                device: None,
                size: None,
                on,
                part: None,
            });
        }
    }
}

fn pool_of(source: &str) -> &str {
    source.split(['/', '@']).next().unwrap_or(source)
}

fn remote(fs: &str) -> bool {
    fs.starts_with("fuse") && fs != "fusectl"
        || fs.starts_with("nfs") && fs != "nfsd"
        || matches!(
            fs,
            "cifs"
                | "smb3"
                | "smbfs"
                | "9p"
                | "ceph"
                | "afs"
                | "lustre"
                | "glusterfs"
                | "beegfs"
                | "gfs2"
                | "ocfs2"
                | "virtiofs"
                | "autofs"
                | "coda"
                | "orangefs"
        )
}

struct Mounted {
    id: u32,
    number: Number,
    /// The folder of the file system that is mounted there.
    folder: String,
    at: String,
    fs: String,
    source: String,
}

fn mounts(root: &Path) -> Vec<Mounted> {
    parse_mounts(&text(root, "proc/self/mountinfo")).collect()
}

fn parse_mounts(text: &str) -> impl Iterator<Item = Mounted> + '_ {
    text.lines().filter_map(|line| {
        let (place, what) = line.split_once(" - ")?;
        let mut place = place.split(' ');
        let id = place.next()?.parse().ok()?;
        let number = number(place.nth(1)?)?;
        let folder = unescape(place.next()?);
        let at = unescape(place.next()?);
        let mut what = what.split(' ');
        Some(Mounted {
            id,
            number,
            folder,
            at,
            fs: what.next()?.to_owned(),
            source: unescape(what.next()?),
        })
    })
}

/// The kernel writes a space in a path as `\040`.
fn unescape(text: &str) -> String {
    let mut out = Vec::with_capacity(text.len());
    let mut rest = text.as_bytes();
    while let Some((&first, tail)) = rest.split_first() {
        let code = tail
            .get(..3)
            .filter(|_| first == b'\\')
            .and_then(|octal| u8::from_str_radix(std::str::from_utf8(octal).ok()?, 8).ok());
        out.push(code.unwrap_or(first));
        rest = if code.is_some() { &tail[3..] } else { tail };
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn drive(folder: &Path, name: &str, udev: &HashMap<String, String>, id: Option<&String>) -> Drive {
    let get = |key: &str| udev.get(key).cloned().unwrap_or_default();
    // sysfs cuts a SATA drive's model after 16 letters.
    let mut model = get("ID_MODEL").replace('_', " ").trim().to_owned();
    if model.is_empty() {
        model = text(folder, "device/model");
    }
    let mut serial = get("ID_SERIAL_SHORT");
    if serial.is_empty() {
        serial = text(folder, "device/serial");
    }
    let id = id.cloned().unwrap_or_else(|| {
        // No udev, as in a container.
        let own = [model.as_str(), serial.as_str()]
            .join("_")
            .replace(' ', "_");
        if serial.is_empty() {
            name.to_owned()
        } else {
            own
        }
    });
    Drive {
        id,
        model,
        serial,
        bus: bus(folder, name, &get("ID_BUS")),
        rotates: match text(folder, "queue/rotational").as_str() {
            "0" => Some(false),
            "1" => Some(true),
            _ => None,
        },
        removable: text(folder, "removable") == "1",
    }
}

fn bus(folder: &Path, name: &str, udev: &str) -> Bus {
    // A USB enclosure says `ata` for the drive in it, so where it hangs comes first.
    let path = fs::canonicalize(folder).unwrap_or_default();
    let path = path.to_string_lossy();
    if name.starts_with("nvme") {
        Bus::Nvme
    } else if name.starts_with("mmcblk") {
        Bus::Mmc
    } else if path.contains("/usb") {
        Bus::Usb
    } else if path.contains("/virtio") || path.contains("/vbd-") || name.starts_with("vd") {
        Bus::Virtual
    } else if path.contains("/ata") || udev == "ata" {
        Bus::Sata
    } else if path.contains("/end_device-") {
        Bus::Sas
    } else {
        Bus::Unknown
    }
}

/// The best name in `/dev/disk/by-id` of each device: one that says what it is before a number.
fn stable_names(root: &Path) -> HashMap<String, String> {
    let rank = |id: &str| match id.split(['-', '.']).next().unwrap_or("") {
        "wwn" => 3,
        "nvme" if id.starts_with("nvme-eui.") || id.starts_with("nvme-nvme.") => 3,
        "scsi" => 2,
        "ata" | "nvme" | "usb" | "mmc" | "virtio" => 1,
        _ => 4,
    };
    let mut best: HashMap<String, String> = HashMap::new();
    for entry in fs::read_dir(root.join("dev/disk/by-id"))
        .into_iter()
        .flatten()
        .flatten()
    {
        let (Ok(id), Ok(target)) = (entry.file_name().into_string(), fs::read_link(entry.path()))
        else {
            continue;
        };
        let Some(device) = target.file_name().and_then(|name| name.to_str()) else {
            continue;
        };
        // An NVMe drive has a second name with its namespace, `…_1`: the shorter one is older.
        let order = |id: &str| (rank(id), id.len(), id.to_owned());
        match best.get_mut(device) {
            Some(known) if order(known) <= order(&id) => {}
            Some(known) => *known = id,
            None => {
                best.insert(device.to_owned(), id);
            }
        }
    }
    best
}

/// What udev knows about a device: `E:KEY=VALUE` lines that everyone can read.
fn udev_data(root: &Path, (major, minor): Number) -> HashMap<String, String> {
    text(root, &format!("run/udev/data/b{major}:{minor}"))
        .lines()
        .filter_map(|line| {
            let (key, value) = line.strip_prefix("E:")?.split_once('=')?;
            Some((key.to_owned(), value.to_owned()))
        })
        .collect()
}

/// A drive's temperature in °C, by the kernel's name of it: NVMe drives, and others with the
/// `drivetemp` module. This asks the drive, unlike the rest of this crate: do not ask one that
/// sleeps.
pub fn temperature(root: &Path, device: &str) -> Option<f64> {
    let folder = root.join("sys/block").join(device).join("device");
    // `device/hwmon/hwmon3` for some drivers, `device/hwmon3` for others.
    [folder.join("hwmon"), folder]
        .iter()
        .filter_map(|folder| fs::read_dir(folder).ok())
        .flat_map(|entries| entries.flatten())
        .filter(|entry| entry.file_name().to_string_lossy().starts_with("hwmon"))
        .find_map(|entry| text(&entry.path(), "temp1_input").parse::<f64>().ok())
        .map(|thousandths| thousandths / 1000.0)
}

fn text(folder: &Path, file: &str) -> String {
    fs::read(folder.join(file))
        .map(|bytes| String::from_utf8_lossy(&bytes).trim().to_owned())
        .unwrap_or_default()
}
