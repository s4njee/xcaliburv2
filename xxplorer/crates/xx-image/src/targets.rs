//! Which drives an image may be written to (plan-imager.md §4.1), and the identity that is
//! checked again right before the drive is opened (§4.2). Plain data in, so every refusal is
//! tested; `xx-sys` fills [`Snapshot`] from udisks2.

use std::path::{Path, PathBuf};

/// A udisks2 drive.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Drive {
    /// Its udisks2 object path.
    pub object: String,
    pub vendor: String,
    pub model: String,
    pub serial: String,
    pub wwn: String,
    pub size: u64,
    pub removable: bool,
    pub media_removable: bool,
    /// `usb`, `sdio`, `mmc`, `ata`, ...
    pub bus: String,
}

/// A udisks2 block device.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Block {
    pub object: String,
    /// `/dev/sdq`, `/dev/sdq1`.
    pub device: PathBuf,
    /// The kernel's device number (`st_rdev`).
    pub number: u64,
    /// Its drive's object path, if it has one.
    pub drive: Option<String>,
    /// For a partition: the whole-disk block's object path.
    pub partition_of: Option<String>,
    /// For an unlocked LUKS cleartext device: the encrypted block's object path.
    pub crypto_backing: Option<String>,
    pub size: u64,
    pub label: String,
    /// `vfat`, `ext4`, `swap`, `crypto_LUKS`, `LVM2_member`, ...
    pub fs_type: String,
    pub mount_points: Vec<PathBuf>,
    pub swap_active: bool,
    pub hint_system: bool,
    /// A loop device, with its backing file (on a Mac: an attached disk image's file).
    pub loop_file: Option<PathBuf>,
    /// It holds Time Machine backups (MAC-D6).
    pub time_machine: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Snapshot {
    pub drives: Vec<Drive>,
    pub blocks: Vec<Block>,
}

/// A partition on a target, as the confirmation lists it (§4.3).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Part {
    pub device: PathBuf,
    pub label: String,
    pub fs_type: String,
    pub size: u64,
    pub mounted: bool,
    /// Where it is mounted, for what the confirmation says is on it.
    pub mount_point: Option<PathBuf>,
}

/// What exactly is being written to; checked again before opening (§4.2).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Identity {
    pub drive: String,
    pub serial: String,
    pub wwn: String,
    pub size: u64,
}

/// A drive that may take the image.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    pub drive: Drive,
    /// The whole-disk block: what gets opened.
    pub block: Block,
    pub parts: Vec<Part>,
}

impl Target {
    pub fn identity(&self) -> Identity {
        Identity {
            drive: self.drive.object.clone(),
            serial: self.drive.serial.clone(),
            wwn: self.drive.wwn.clone(),
            size: self.block.size,
        }
    }

    /// "Kingston DataTraveler 3.0", or the device when the drive has no name.
    pub fn name(&self) -> String {
        let name = format!("{} {}", self.drive.vendor.trim(), self.drive.model.trim());
        let name = name.trim();
        if name.is_empty() {
            self.block.device.display().to_string()
        } else {
            name.to_owned()
        }
    }

    pub fn mounted(&self) -> bool {
        self.parts.iter().any(|p| p.mounted)
    }
}

/// Why a drive isn't offered (`xximg --list-targets` prints these).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Refusal {
    NotRemovable,
    /// It holds the running system: mounted at this path, or swap, or flagged by udisks2.
    System(String),
    /// Part of an LVM, RAID or ZFS volume (`fs_type`).
    Volume(String),
    /// The image is on this drive.
    HoldsImage,
    NoMedia,
    TooSmall {
        need: u64,
        have: u64,
    },
    /// A loop device outside the allowed test folder.
    Loop,
    /// It holds Time Machine backups (MAC-D6).
    TimeMachine,
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Refusal::NotRemovable => write!(f, "not a removable drive"),
            Refusal::System(why) => write!(f, "holds the running system ({why})"),
            Refusal::Volume(kind) => write!(f, "part of a {kind} volume"),
            Refusal::HoldsImage => write!(f, "the image is on this drive"),
            Refusal::NoMedia => write!(f, "no media"),
            Refusal::TooSmall { need, have } => {
                write!(f, "too small ({have} bytes; the image needs {need})")
            }
            Refusal::Loop if cfg!(not(target_os = "linux")) => write!(f, "a disk image"),
            Refusal::Loop => write!(f, "a loop device"),
            Refusal::TimeMachine => write!(f, "it holds Time Machine backups"),
        }
    }
}

/// Mount points that mean "the running system lives here".
const SYSTEM_MOUNTS: &[&str] = &["/", "/boot", "/boot/efi", "/efi", "/home", "/usr", "/var"];
/// Partitions that are pieces of a bigger volume: writing would break it.
const VOLUME_MEMBERS: &[(&str, &str)] = &[
    ("LVM2_member", "LVM"),
    ("linux_raid_member", "RAID"),
    ("zfs_member", "ZFS"),
    ("bcache", "bcache"),
    ("storage_spaces", "Storage Spaces"),
    ("dynamic_disk", "dynamic disk"),
];

fn removable_bus(bus: &str) -> bool {
    matches!(bus, "usb" | "sdio" | "mmc")
}

/// Sort the snapshot's whole disks into targets and refusals (§4.1). `image_drive` is the
/// drive the image file lives on; `image_size` its decompressed size when known; `allow_loop`
/// the one folder whose loop devices count (tests only, `XXPLORER_IMAGER_ALLOW_LOOP`).
pub fn sort(
    snapshot: &Snapshot,
    image_drive: Option<&str>,
    image_size: Option<u64>,
    allow_loop: Option<&Path>,
) -> (Vec<Target>, Vec<(PathBuf, Refusal)>) {
    let mut targets = Vec::new();
    let mut refused = Vec::new();
    for whole in snapshot.blocks.iter().filter(|b| b.partition_of.is_none()) {
        if whole.crypto_backing.is_some() {
            continue; // a cleartext device, judged with the drive it sits on
        }
        // Blocks on this disk: itself, its partitions, and LUKS cleartext on either.
        let mut on_disk: Vec<&Block> = vec![whole];
        on_disk.extend(
            snapshot
                .blocks
                .iter()
                .filter(|b| b.partition_of.as_deref() == Some(whole.object.as_str())),
        );
        let cleartext: Vec<&Block> = snapshot
            .blocks
            .iter()
            .filter(|b| {
                b.crypto_backing
                    .as_deref()
                    .is_some_and(|backing| on_disk.iter().any(|d| d.object == backing))
            })
            .collect();
        let all: Vec<&Block> = on_disk.iter().copied().chain(cleartext).collect();

        let verdict = (|| -> Result<Target, Refusal> {
            let drive = match (&whole.loop_file, &whole.drive) {
                (Some(file), _) => match allow_loop {
                    Some(folder) if file.starts_with(folder) => Drive {
                        object: whole.object.clone(),
                        model: "Test loop device".into(),
                        size: whole.size,
                        removable: true,
                        bus: "loop".into(),
                        ..Default::default()
                    },
                    _ => return Err(Refusal::Loop),
                },
                (None, Some(object)) => snapshot
                    .drives
                    .iter()
                    .find(|d| &d.object == object)
                    .cloned()
                    .ok_or(Refusal::NotRemovable)?,
                // No drive object: dm, md and the like.
                (None, None) => return Err(Refusal::NotRemovable),
            };
            let removable = drive.bus == "loop"
                || drive.removable
                || drive.media_removable
                || removable_bus(&drive.bus);
            if !removable {
                return Err(Refusal::NotRemovable);
            }
            for block in &all {
                if block.hint_system && block.loop_file.is_none() {
                    return Err(Refusal::System("a system disk".into()));
                }
                if block.swap_active || block.fs_type == "swap" && !block.mount_points.is_empty() {
                    return Err(Refusal::System("swap".into()));
                }
                if block.time_machine {
                    return Err(Refusal::TimeMachine);
                }
                // A Mac's startup disk keeps its other volumes under /System/Volumes.
                if let Some(at) = block.mount_points.iter().find(|m| {
                    SYSTEM_MOUNTS.iter().any(|s| Path::new(s) == m.as_path())
                        || m.starts_with("/System/Volumes")
                }) {
                    return Err(Refusal::System(format!("mounted at {}", at.display())));
                }
                if let Some((_, kind)) = VOLUME_MEMBERS.iter().find(|(t, _)| *t == block.fs_type) {
                    return Err(Refusal::Volume((*kind).to_owned()));
                }
            }
            if image_drive.is_some_and(|d| d == drive.object) {
                return Err(Refusal::HoldsImage);
            }
            if whole.size == 0 {
                return Err(Refusal::NoMedia);
            }
            if let Some(need) = image_size
                && need > whole.size
            {
                return Err(Refusal::TooSmall {
                    need,
                    have: whole.size,
                });
            }
            let parts = all
                .iter()
                .filter(|b| b.object != whole.object)
                .map(|b| Part {
                    device: b.device.clone(),
                    label: b.label.clone(),
                    fs_type: b.fs_type.clone(),
                    size: b.size,
                    mounted: !b.mount_points.is_empty(),
                    mount_point: b.mount_points.first().cloned(),
                })
                .collect();
            Ok(Target {
                drive,
                block: whole.clone(),
                parts,
            })
        })();
        match verdict {
            Ok(target) => targets.push(target),
            Err(why) => refused.push((whole.device.clone(), why)),
        }
    }
    targets.sort_by(|a, b| a.block.device.cmp(&b.block.device));
    (targets, refused)
}

/// The drive a file is on (§4.1 rule 4), as [`sort`] takes it: the deepest mount point above
/// `path`, followed through partitions and unlocked volumes to its drive.
pub fn holding(snapshot: &Snapshot, path: &Path) -> Option<String> {
    let mut block = snapshot
        .blocks
        .iter()
        .flat_map(|b| b.mount_points.iter().map(move |m| (m, b)))
        .filter(|(mount, _)| path.starts_with(mount))
        .max_by_key(|(mount, _)| mount.components().count())?
        .1;
    // As deep as a volume in a container in a partition; a loop in bad data ends too.
    for _ in 0..8 {
        let Some(up) = block
            .partition_of
            .as_ref()
            .or(block.crypto_backing.as_ref())
        else {
            break;
        };
        block = snapshot.blocks.iter().find(|b| &b.object == up)?;
    }
    // A loop device is its own drive.
    match &block.loop_file {
        Some(_) => Some(block.object.clone()),
        None => block.drive.clone(),
    }
}

/// Why a target can't be opened after all.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Changed {
    /// The drive is gone (pulled, or another stick took its place).
    Gone,
    /// It no longer qualifies (now mounted at `/`, or the like).
    Refused(Refusal),
}

/// Right before opening (§4.2, §4.4): the same drive, by every identity field, and still
/// eligible in this fresh snapshot.
pub fn recheck(
    identity: &Identity,
    snapshot: &Snapshot,
    image_drive: Option<&str>,
    image_size: Option<u64>,
    allow_loop: Option<&Path>,
) -> Result<Target, Changed> {
    let (targets, refused) = sort(snapshot, image_drive, image_size, allow_loop);
    if let Some(target) = targets.into_iter().find(|t| t.identity() == *identity) {
        return Ok(target);
    }
    // Still there but no longer eligible?
    let same_drive = snapshot.blocks.iter().find(|b| {
        b.partition_of.is_none()
            && (b.drive.as_deref() == Some(identity.drive.as_str()) || b.object == identity.drive)
    });
    match same_drive.and_then(|b| refused.into_iter().find(|(d, _)| *d == b.device)) {
        Some((_, why)) => Err(Changed::Refused(why)),
        None => Err(Changed::Gone),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GB: u64 = 1_000_000_000;

    fn drive(name: &str, bus: &str, removable: bool) -> Drive {
        Drive {
            object: format!("/drives/{name}"),
            vendor: "Kingston".into(),
            model: name.into(),
            serial: format!("{name}-serial"),
            wwn: String::new(),
            size: 32 * GB,
            removable,
            media_removable: false,
            bus: bus.into(),
        }
    }

    fn disk(name: &str, drive: &str, size: u64) -> Block {
        Block {
            object: format!("/blocks/{name}"),
            device: format!("/dev/{name}").into(),
            drive: Some(format!("/drives/{drive}")),
            size,
            ..Default::default()
        }
    }

    fn part(name: &str, of: &str, fs: &str, label: &str, mounts: &[&str]) -> Block {
        Block {
            object: format!("/blocks/{name}"),
            device: format!("/dev/{name}").into(),
            partition_of: Some(format!("/blocks/{of}")),
            fs_type: fs.into(),
            label: label.into(),
            size: GB,
            mount_points: mounts.iter().map(PathBuf::from).collect(),
            ..Default::default()
        }
    }

    /// An NVMe system disk, a SATA data disk, and a USB stick with two partitions.
    fn machine() -> Snapshot {
        Snapshot {
            drives: vec![
                drive("nvme", "", false),
                drive("hgst", "ata", false),
                drive("stick", "usb", true),
            ],
            blocks: vec![
                disk("nvme0n1", "nvme", 2000 * GB),
                part("nvme0n1p1", "nvme0n1", "vfat", "EFI", &["/boot/efi"]),
                part("nvme0n1p2", "nvme0n1", "btrfs", "", &["/", "/home"]),
                disk("sda", "hgst", 6000 * GB),
                part("sda1", "sda", "zfs_member", "raid6", &[]),
                disk("sdq", "stick", 32 * GB),
                part("sdq1", "sdq", "exfat", "Ventoy", &[]),
                part("sdq2", "sdq", "vfat", "VTOYEFI", &[]),
            ],
        }
    }

    #[test]
    fn only_the_usb_stick_is_offered() {
        let (targets, refused) = sort(&machine(), None, Some(GB), None);
        assert_eq!(targets.len(), 1);
        let stick = &targets[0];
        assert_eq!(stick.block.device, PathBuf::from("/dev/sdq"));
        assert_eq!(stick.name(), "Kingston stick");
        assert_eq!(
            stick
                .parts
                .iter()
                .map(|p| p.label.as_str())
                .collect::<Vec<_>>(),
            ["Ventoy", "VTOYEFI"]
        );
        assert!(!stick.mounted());
        assert_eq!(
            refused,
            [
                (PathBuf::from("/dev/nvme0n1"), Refusal::NotRemovable),
                (PathBuf::from("/dev/sda"), Refusal::NotRemovable),
            ]
        );
    }

    #[test]
    fn every_rule_refuses_on_its_own() {
        let check = |snap: Snapshot, image_drive: Option<&str>, size: Option<u64>| {
            let (targets, refused) = sort(&snap, image_drive, size, None);
            assert!(targets.is_empty(), "{targets:?}");
            refused
                .into_iter()
                .find(|(d, _)| d == Path::new("/dev/sdq"))
                .map(|(_, why)| why)
                .expect("sdq refused")
        };
        let stick_only = |extra: Vec<Block>| Snapshot {
            drives: vec![drive("stick", "usb", true)],
            blocks: [vec![disk("sdq", "stick", 32 * GB)], extra].concat(),
        };
        // A USB disk holding /boot (a system installed on a stick).
        assert_eq!(
            check(
                stick_only(vec![part("sdq1", "sdq", "ext4", "", &["/boot"])]),
                None,
                None
            ),
            Refusal::System("mounted at /boot".into())
        );
        // udisks2's HintSystem.
        let mut hinted = stick_only(vec![]);
        hinted.blocks[0].hint_system = true;
        assert_eq!(
            check(hinted, None, None),
            Refusal::System("a system disk".into())
        );
        // Active swap on it.
        let mut swap = part("sdq1", "sdq", "swap", "", &[]);
        swap.swap_active = true;
        assert_eq!(
            check(stick_only(vec![swap]), None, None),
            Refusal::System("swap".into())
        );
        // LUKS on the stick, unlocked and mounted as /home: the cleartext counts.
        let luks = part("sdq1", "sdq", "crypto_LUKS", "", &[]);
        let clear = Block {
            object: "/blocks/dm0".into(),
            device: "/dev/dm-0".into(),
            crypto_backing: Some("/blocks/sdq1".into()),
            fs_type: "ext4".into(),
            mount_points: vec!["/home".into()],
            ..Default::default()
        };
        assert_eq!(
            check(stick_only(vec![luks, clear]), None, None),
            Refusal::System("mounted at /home".into())
        );
        // A member of an LVM volume group.
        assert_eq!(
            check(
                stick_only(vec![part("sdq1", "sdq", "LVM2_member", "", &[])]),
                None,
                None
            ),
            Refusal::Volume("LVM".into())
        );
        // The image itself is on the stick.
        assert_eq!(
            check(stick_only(vec![]), Some("/drives/stick"), None),
            Refusal::HoldsImage
        );
        // Too small, and no media.
        assert_eq!(
            check(stick_only(vec![]), None, Some(64 * GB)),
            Refusal::TooSmall {
                need: 64 * GB,
                have: 32 * GB
            }
        );
        let mut empty = stick_only(vec![]);
        empty.blocks[0].size = 0;
        assert_eq!(check(empty, None, None), Refusal::NoMedia);
    }

    #[test]
    fn sd_cards_by_bus_and_loops_only_in_the_test_folder() {
        let snap = Snapshot {
            drives: vec![drive("reader", "mmc", false)],
            blocks: vec![
                disk("mmcblk0", "reader", 16 * GB),
                Block {
                    object: "/blocks/loop0".into(),
                    device: "/dev/loop0".into(),
                    size: 2 * GB,
                    loop_file: Some("/run/user/1000/xx-test/disk.img".into()),
                    ..Default::default()
                },
                Block {
                    object: "/blocks/loop1".into(),
                    device: "/dev/loop1".into(),
                    size: 2 * GB,
                    loop_file: Some("/var/lib/snapd/core.snap".into()),
                    ..Default::default()
                },
            ],
        };
        let (targets, refused) = sort(&snap, None, None, None);
        assert_eq!(targets.len(), 1, "the SD card, by its mmc bus");
        assert_eq!(refused.len(), 2, "both loops without the test folder");
        let (targets, refused) = sort(&snap, None, None, Some(Path::new("/run/user/1000/xx-test")));
        assert_eq!(targets.len(), 2);
        assert_eq!(refused, [(PathBuf::from("/dev/loop1"), Refusal::Loop)]);
    }

    #[test]
    fn identity_is_checked_again_before_opening() {
        let snap = machine();
        let (targets, _) = sort(&snap, None, None, None);
        let id = targets[0].identity();
        assert!(recheck(&id, &snap, None, None, None).is_ok());
        // Pulled.
        let mut pulled = snap.clone();
        pulled.blocks.retain(|b| !b.object.contains("sdq"));
        pulled.drives.retain(|d| d.model != "stick");
        assert_eq!(recheck(&id, &pulled, None, None, None), Err(Changed::Gone));
        // Swapped for another stick at the same /dev/sdq.
        let mut swapped = snap.clone();
        swapped.drives[2].serial = "another".into();
        assert_eq!(recheck(&id, &swapped, None, None, None), Err(Changed::Gone));
        // Same stick, now mounted at /home.
        let mut mounted = snap;
        mounted.blocks[6].mount_points = vec!["/home".into()];
        assert_eq!(
            recheck(&id, &mounted, None, None, None),
            Err(Changed::Refused(Refusal::System("mounted at /home".into())))
        );
    }

    #[test]
    fn the_drive_an_image_is_on() {
        let mut system = disk("nvme0n1", "nvme", 500 * GB);
        system.mount_points = vec!["/".into()];
        let stick = disk("sda", "stick", 32 * GB);
        let mut part = disk("sda1", "stick", 32 * GB);
        part.partition_of = Some(stick.object.clone());
        let mut open = disk("dm-0", "", 32 * GB);
        open.drive = None;
        open.crypto_backing = Some(part.object.clone());
        open.mount_points = vec!["/media/stick".into()];
        let snapshot = Snapshot {
            drives: vec![drive("nvme", "nvme", false), drive("stick", "usb", true)],
            blocks: vec![system, stick, part, open],
        };
        let on = |path: &str| holding(&snapshot, Path::new(path));
        assert_eq!(on("/media/stick/a.iso").as_deref(), Some("/drives/stick"));
        assert_eq!(on("/media/sticky/a.iso").as_deref(), Some("/drives/nvme"));
        // So the image's own stick is refused.
        let (targets, refused) = sort(&snapshot, on("/media/stick/a.iso").as_deref(), None, None);
        assert!(targets.is_empty());
        assert!(refused.iter().any(|(_, why)| *why == Refusal::HoldsImage));
    }
}
