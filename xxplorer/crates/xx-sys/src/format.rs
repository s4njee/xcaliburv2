//! Format a drive (research.md Part 1 "Format"; plan §11 2026-12-03): right-click a drive ▸
//! Format… picks a filesystem, a label, quick or full (zero-filled), optional LUKS, and either
//! the volume that was clicked or the whole drive with a new partition table.
//!
//! - Linux: FAT32, exFAT, NTFS, ext4, Btrfs and XFS through udisks2 (`Block.Format`,
//!   `PartitionTable.CreatePartitionAndFormat`; polkit lets the active session modify
//!   removable drives without a password), and ZFS as a one-disk pool through
//!   `pkexec zpool create` (udisks2 can't make ZFS; polkit asks for the admin password).
//! - macOS: APFS, exFAT and FAT32 through `diskutil` (only the arguments are built and tested
//!   here; running them is part of the macOS port, `docs/port-macos.md`).
//!
//! Data safety first, as the Disk Imager does (plan-imager.md §4): only removable drives are
//! offered (USB, SD, removable media; loop devices only in a test folder); a drive holding the
//! running system (`/`, `/boot`, `/home`, …, active swap) or part of an LVM, RAID or ZFS volume
//! is refused; and the drive's identity (serial, WWN, size, the volume's object) is checked
//! again in a fresh snapshot right before anything is erased. Everything that decides is plain
//! data in, tested here; the runners at the bottom only carry out a [`Step`] list.

use std::collections::HashMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

use zbus::zvariant::{OwnedObjectPath, Value};

use crate::udisks::{
    BUS, Interfaces, ROOT, UDisks, bool_prop, bytes_to_path, path_prop, prop, str_prop,
};

const MIB: u64 = 1 << 20;
const TIB: u64 = 1 << 40;

/// Where the app runs: which filesystems it offers and how it makes them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Platform {
    Linux,
    MacOs,
}

impl Platform {
    pub fn current() -> Self {
        if cfg!(target_os = "macos") {
            Platform::MacOs
        } else {
            Platform::Linux
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Filesystem {
    Fat32,
    Exfat,
    Ntfs,
    Ext4,
    Btrfs,
    Xfs,
    Zfs,
    Apfs,
    /// Mac OS Extended (Journaled), HFS+ (MAC-D5).
    Hfs,
}

impl Filesystem {
    /// Offered on Linux, in menu order: the portable ones first.
    pub const LINUX: [Filesystem; 7] = [
        Filesystem::Exfat,
        Filesystem::Fat32,
        Filesystem::Ntfs,
        Filesystem::Ext4,
        Filesystem::Btrfs,
        Filesystem::Xfs,
        Filesystem::Zfs,
    ];
    /// Offered on macOS.
    pub const MACOS: [Filesystem; 4] = [
        Filesystem::Apfs,
        Filesystem::Exfat,
        Filesystem::Fat32,
        Filesystem::Hfs,
    ];

    pub fn for_platform(platform: Platform) -> &'static [Filesystem] {
        match platform {
            Platform::Linux => &Self::LINUX,
            Platform::MacOs => &Self::MACOS,
        }
    }

    /// A stable token (menu ids, the e2e script).
    pub fn token(self) -> &'static str {
        match self {
            Filesystem::Fat32 => "fat32",
            Filesystem::Exfat => "exfat",
            Filesystem::Ntfs => "ntfs",
            Filesystem::Ext4 => "ext4",
            Filesystem::Btrfs => "btrfs",
            Filesystem::Xfs => "xfs",
            Filesystem::Zfs => "zfs",
            Filesystem::Apfs => "apfs",
            Filesystem::Hfs => "hfs",
        }
    }

    pub fn from_token(token: &str) -> Option<Self> {
        Self::LINUX
            .iter()
            .chain(&Self::MACOS)
            .copied()
            .find(|f| f.token() == token)
    }

    pub fn name(self) -> &'static str {
        match self {
            Filesystem::Fat32 => "FAT32",
            Filesystem::Exfat => "exFAT",
            Filesystem::Ntfs => "NTFS",
            Filesystem::Ext4 => "ext4",
            Filesystem::Btrfs => "Btrfs",
            Filesystem::Xfs => "XFS",
            Filesystem::Zfs => "ZFS",
            Filesystem::Apfs => "APFS",
            Filesystem::Hfs => "Mac OS Extended",
        }
    }

    /// Who can read it, in a few words, for the menu.
    pub fn blurb(self) -> &'static str {
        match self {
            Filesystem::Fat32 => "Works with almost anything; files up to 4 GB",
            Filesystem::Exfat => "Windows, macOS, Linux, cameras; large files",
            Filesystem::Ntfs => "Windows; Linux reads and writes it",
            Filesystem::Ext4 => "Linux",
            Filesystem::Btrfs => "Linux; checksums and snapshots",
            Filesystem::Xfs => "Linux; large files",
            Filesystem::Zfs => "A one-disk ZFS pool (OpenZFS)",
            Filesystem::Apfs => "macOS",
            Filesystem::Hfs => "Older Macs (before macOS 10.13)",
        }
    }

    /// udisks2's name for it (`Block.Format`'s type); `None` when udisks2 can't make it.
    pub fn udisks_type(self) -> Option<&'static str> {
        match self {
            Filesystem::Fat32 => Some("vfat"),
            Filesystem::Exfat => Some("exfat"),
            Filesystem::Ntfs => Some("ntfs"),
            Filesystem::Ext4 => Some("ext4"),
            Filesystem::Btrfs => Some("btrfs"),
            Filesystem::Xfs => Some("xfs"),
            Filesystem::Zfs | Filesystem::Apfs | Filesystem::Hfs => None,
        }
    }

    /// Extra `mkfs` arguments (udisks2 ≥ 2.10 `mkfs-args`): `mkfs.vfat` makes FAT16 on small
    /// drives unless told otherwise.
    pub fn mkfs_args(self) -> Vec<String> {
        match self {
            Filesystem::Fat32 => vec!["-F".into(), "32".into()],
            _ => Vec::new(),
        }
    }

    /// The program that makes it, for "needs …" when it isn't installed.
    pub fn tool(self) -> &'static str {
        match self {
            Filesystem::Fat32 => "mkfs.fat (dosfstools)",
            Filesystem::Exfat => "mkfs.exfat (exfatprogs)",
            Filesystem::Ntfs => "mkfs.ntfs (ntfs-3g)",
            Filesystem::Ext4 => "mkfs.ext4 (e2fsprogs)",
            Filesystem::Btrfs => "mkfs.btrfs (btrfs-progs)",
            Filesystem::Xfs => "mkfs.xfs (xfsprogs)",
            Filesystem::Zfs => "zpool (zfs-utils) and pkexec",
            Filesystem::Apfs | Filesystem::Hfs => "diskutil",
        }
    }

    /// Linux filesystems that keep Unix owners: the new root is handed to the user.
    fn unix_owners(self) -> bool {
        matches!(
            self,
            Filesystem::Ext4 | Filesystem::Btrfs | Filesystem::Xfs | Filesystem::Zfs
        )
    }

    /// Whether LUKS encryption can be added (udisks2 filesystems on Linux).
    pub fn can_encrypt(self) -> bool {
        self.udisks_type().is_some()
    }

    /// Whether a full format (zero-fill first) is offered; ZFS and APFS are always quick.
    pub fn can_zero(self) -> bool {
        self.udisks_type().is_some()
    }

    /// Whether the label is required (a ZFS pool needs a name; so does an APFS volume).
    pub fn needs_label(self) -> bool {
        matches!(self, Filesystem::Zfs | Filesystem::Apfs)
    }

    /// The smallest volume it can be made on.
    pub fn min_size(self) -> u64 {
        match self {
            Filesystem::Fat32 => 34 * MIB,
            Filesystem::Exfat | Filesystem::Ntfs | Filesystem::Ext4 => 2 * MIB,
            Filesystem::Btrfs => 115 * MIB,
            Filesystem::Xfs => 300 * MIB,
            Filesystem::Zfs => 64 * MIB,
            Filesystem::Apfs => 32 * MIB,
            Filesystem::Hfs => 8 * MIB,
        }
    }

    /// The largest volume, where there is a practical limit (FAT32 with 512-byte sectors).
    pub fn max_size(self) -> Option<u64> {
        match self {
            Filesystem::Fat32 => Some(2 * TIB),
            _ => None,
        }
    }

    /// The partition table a whole-drive format writes: MBR for the filesystems other systems
    /// read (TVs, cars, cameras want it), GPT otherwise and above 2 TiB.
    pub fn table_for(self, size: u64) -> TableKind {
        match self {
            Filesystem::Fat32 | Filesystem::Exfat | Filesystem::Ntfs if size < 2 * TIB => {
                TableKind::Mbr
            }
            _ => TableKind::Gpt,
        }
    }

    /// The partition type for a new partition holding this filesystem.
    fn partition_type(self, table: TableKind) -> &'static str {
        let windows = matches!(
            self,
            Filesystem::Fat32 | Filesystem::Exfat | Filesystem::Ntfs
        );
        match (table, self) {
            (TableKind::Mbr, Filesystem::Fat32) => "0x0c",
            (TableKind::Mbr, _) if windows => "0x07",
            (TableKind::Mbr, _) => "0x83",
            // Microsoft basic data, and Linux filesystem data.
            (TableKind::Gpt, _) if windows => "ebd0a0a2-b9e5-4433-87c0-68b6b72699c7",
            (TableKind::Gpt, _) => "0fc63daf-8483-4772-8e79-3d69d8477de4",
        }
    }

    /// The label rules for renaming an existing filesystem, by its mountinfo or blkid type
    /// (`vfat`, `ntfs3`, `ext3`, …) or as Windows writes it; `None` where udisks2 can't set a label (or it isn't a
    /// label: a ZFS pool's name).
    pub fn for_relabel(fs_type: &str) -> Option<Self> {
        Some(match fs_type {
            "vfat" | "msdos" | "FAT32" | "FAT" => Filesystem::Fat32,
            "exfat" | "exFAT" => Filesystem::Exfat,
            "ntfs" | "ntfs3" | "NTFS" => Filesystem::Ntfs,
            "ext2" | "ext3" | "ext4" => Filesystem::Ext4,
            "xfs" => Filesystem::Xfs,
            "btrfs" => Filesystem::Btrfs,
            "apfs" if cfg!(target_os = "macos") => Filesystem::Apfs,
            "hfs" if cfg!(target_os = "macos") => Filesystem::Hfs,
            _ => return None,
        })
    }

    /// Check a label and return it as it will be written (FAT32 labels are upper case).
    /// Empty is allowed except where [`Self::needs_label`].
    pub fn check_label(self, label: &str) -> Result<String, String> {
        let label = label.trim();
        if label.is_empty() {
            return if self.needs_label() {
                Err(match self {
                    Filesystem::Zfs => "A ZFS pool needs a name".into(),
                    _ => "The volume needs a name".into(),
                })
            } else {
                Ok(String::new())
            };
        }
        if label.chars().any(char::is_control) {
            return Err("The label can't contain control characters".into());
        }
        let utf16 = label.encode_utf16().count();
        let too_long =
            |max: usize, unit: &str| Err(format!("At most {max} {unit} for {}", self.name()));
        match self {
            Filesystem::Fat32 => {
                let upper = label.to_uppercase();
                if !upper.is_ascii() {
                    return Err("FAT32 labels are plain letters, digits and symbols (ASCII)".into());
                }
                if let Some(bad) = upper.chars().find(|c| "\"*+,./:;<=>?[\\]|".contains(*c)) {
                    return Err(format!("FAT32 labels can't contain {bad}"));
                }
                if upper.len() > 11 {
                    return too_long(11, "characters");
                }
                Ok(upper)
            }
            Filesystem::Exfat if utf16 > 15 => too_long(15, "characters"),
            Filesystem::Ntfs if utf16 > 128 => too_long(128, "characters"),
            Filesystem::Ext4 if label.len() > 16 => too_long(16, "bytes"),
            Filesystem::Xfs if label.len() > 12 => too_long(12, "bytes"),
            Filesystem::Btrfs if label.len() > 255 => too_long(255, "bytes"),
            Filesystem::Apfs if label.len() > 255 => too_long(255, "bytes"),
            Filesystem::Apfs if label.contains(':') => Err("APFS names can't contain :".into()),
            Filesystem::Hfs if utf16 > 255 => too_long(255, "characters"),
            Filesystem::Hfs if label.contains(':') => {
                Err("Mac OS Extended names can't contain :".into())
            }
            Filesystem::Zfs => check_pool_name(label).map(|()| label.to_owned()),
            _ => Ok(label.to_owned()),
        }
    }
}

/// `zpool create`'s rules for a pool name.
pub(crate) fn check_pool_name(name: &str) -> Result<(), String> {
    let mut chars = name.chars();
    if !chars.next().is_some_and(|c| c.is_ascii_alphabetic()) {
        return Err("A pool name starts with a letter".into());
    }
    if let Some(bad) = name
        .chars()
        .find(|c| !(c.is_ascii_alphanumeric() || "_-.:".contains(*c)))
    {
        return Err(format!("A pool name can't contain “{bad}”"));
    }
    let reserved = [
        "mirror", "raidz", "draid", "spare", "log", "cache", "special", "dedup",
    ];
    if reserved.iter().any(|r| name.starts_with(r)) {
        return Err(format!("“{name}” is a word zpool reserves"));
    }
    let b = name.as_bytes();
    if b[0] == b'c' && b.get(1).is_some_and(u8::is_ascii_digit) {
        return Err("A pool name can't look like a disk (c0…)".into());
    }
    if name.len() > 200 {
        return Err("At most 200 characters for a pool name".into());
    }
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TableKind {
    Mbr,
    Gpt,
}

impl TableKind {
    /// udisks2's name (`Block.Format`'s type).
    pub fn udisks_type(self) -> &'static str {
        match self {
            TableKind::Mbr => "dos",
            TableKind::Gpt => "gpt",
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            TableKind::Mbr => "MBR",
            TableKind::Gpt => "GPT",
        }
    }
}

// ---------------------------------------------------------------------------------------------
// What's attached

/// A udisks2 drive.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Drive {
    pub object: String,
    pub vendor: String,
    pub model: String,
    pub serial: String,
    pub wwn: String,
    pub size: u64,
    pub removable: bool,
    pub media_removable: bool,
    /// `usb`, `sdio`, `mmc`, `ata`, …
    pub bus: String,
}

/// A udisks2 block device.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Block {
    pub object: String,
    /// `/dev/sdq1`.
    pub device: PathBuf,
    /// Its `/dev/disk/by-id/…` name, which doesn't change between plugs.
    pub by_id: Option<PathBuf>,
    pub size: u64,
    pub label: String,
    /// `vfat`, `ext4`, `crypto_LUKS`, `zfs_member`, `iso9660`, …
    pub fs_type: String,
    pub mount_points: Vec<PathBuf>,
    pub swap_active: bool,
    pub hint_system: bool,
    pub read_only: bool,
    pub drive: Option<String>,
    /// For a partition: the whole disk's object.
    pub partition_of: Option<String>,
    /// For a disk with a partition table: `dos` or `gpt`.
    pub table: Option<String>,
    /// For a LUKS cleartext device: the encrypted block's object.
    pub crypto_backing: Option<String>,
    /// For a loop device: its backing file.
    pub loop_file: Option<PathBuf>,
    /// The imported ZFS pool this device belongs to (`zpool list -v`).
    pub pool: Option<String>,
    /// A Time Machine backup disk (MAC-D5).
    pub time_machine: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Snapshot {
    pub drives: Vec<Drive>,
    pub blocks: Vec<Block>,
}

/// Why a drive can't be formatted here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    /// Internal drives aren't offered; KDE Partition Manager is the tool for those.
    NotRemovable,
    /// It holds the running system: mounted at this path, swap, or flagged by udisks2.
    System(String),
    /// Part of an LVM, RAID or ZFS volume.
    Volume(String),
    /// Holds a ZFS pool that is imported (in use); it must be exported first.
    ImportedPool(String),
    ReadOnly,
    NoMedia,
    /// A loop device outside the test folder.
    Loop,
    /// The device isn't known to udisks2.
    Unknown,
    /// It holds Time Machine backups (MAC-D5).
    TimeMachine,
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Refusal::NotRemovable => write!(f, "it isn't a removable drive"),
            Refusal::System(why) => write!(f, "it holds the running system ({why})"),
            Refusal::Volume(kind) => write!(f, "it is part of a {kind} volume"),
            Refusal::ImportedPool(pool) => write!(
                f,
                "it holds the ZFS pool “{pool}”, which is in use; eject it from the \
                 sidebar first (zpool export {pool})"
            ),
            Refusal::ReadOnly => write!(f, "it is read-only"),
            Refusal::NoMedia => write!(f, "there is no medium in it"),
            Refusal::Loop if cfg!(target_os = "macos") => write!(f, "it is a disk image"),
            Refusal::Loop => write!(f, "it is a loop device"),
            Refusal::Unknown if cfg!(target_os = "macos") => write!(f, "macOS doesn't list it"),
            Refusal::Unknown => write!(f, "udisks2 doesn't know it"),
            Refusal::TimeMachine => write!(
                f,
                "it holds Time Machine backups; remove it in System Settings › General › \
                 Time Machine first"
            ),
        }
    }
}

/// Mount points that mean "the running system lives here".
const SYSTEM_MOUNTS: &[&str] = &["/", "/boot", "/boot/efi", "/efi", "/home", "/usr", "/var"];
/// Members of a bigger volume: formatting would break it. A ZFS member is judged by its pool
/// instead: one in an imported pool is refused, one of an exported pool on a removable drive
/// (a ZFS stick made here, say) may be formatted.
const VOLUME_MEMBERS: &[(&str, &str)] = &[
    ("LVM2_member", "LVM"),
    ("linux_raid_member", "RAID"),
    ("bcache", "bcache"),
];

/// A partition (or unpartitioned volume) on the drive, as the dialog lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Part {
    pub device: PathBuf,
    pub label: String,
    pub fs_type: String,
    pub size: u64,
    pub mounted: bool,
}

/// What is checked again right before erasing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Identity {
    pub drive: String,
    pub serial: String,
    pub wwn: String,
    pub size: u64,
    pub volume: Option<String>,
}

/// A drive that may be formatted, and the volume that was clicked on it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    pub drive: Drive,
    /// The whole-disk block.
    pub whole: Block,
    /// The volume that was clicked (a partition, or an unpartitioned disk's filesystem);
    /// `None` when only the whole drive can be formatted.
    pub volume: Option<Block>,
    /// Every block on the drive except the whole disk, LUKS cleartext included.
    pub parts: Vec<Block>,
}

impl Target {
    pub fn identity(&self) -> Identity {
        Identity {
            drive: self.drive.object.clone(),
            serial: self.drive.serial.clone(),
            wwn: self.drive.wwn.clone(),
            size: self.whole.size,
            volume: self.volume.as_ref().map(|v| v.object.clone()),
        }
    }

    /// "Kingston DataTraveler 3.0", or the device when the drive has no name.
    pub fn name(&self) -> String {
        let name = format!("{} {}", self.drive.vendor.trim(), self.drive.model.trim());
        let name = name.trim();
        if name.is_empty() {
            self.whole.device.display().to_string()
        } else {
            name.to_owned()
        }
    }

    /// The word typed to confirm: the device's name (`sdq`, `sdq1`).
    pub fn confirm_word(&self, scope: Scope) -> String {
        let block = match (scope, &self.volume) {
            (Scope::Volume, Some(v)) => v,
            _ => &self.whole,
        };
        block
            .device
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default()
    }

    /// The size the new filesystem gets.
    pub fn size_for(&self, scope: Scope) -> u64 {
        match (scope, &self.volume) {
            (Scope::Volume, Some(v)) => v.size,
            // A new table and 1 MiB alignment take a little.
            _ => self.whole.size.saturating_sub(2 * MIB),
        }
    }

    /// The scope the dialog starts on: the clicked volume when there is one.
    pub fn default_scope(&self) -> Scope {
        if self.volume.is_some() {
            Scope::Volume
        } else {
            Scope::WholeDrive
        }
    }

    pub fn mounted(&self) -> bool {
        self.parts
            .iter()
            .chain([&self.whole])
            .any(|b| !b.mount_points.is_empty())
    }
}

fn removable_bus(bus: &str) -> bool {
    matches!(bus, "usb" | "sdio" | "mmc")
}

/// The drive holding `block` (a partition, a whole disk or a LUKS cleartext device), if it
/// may be formatted. `allow_loop`: the one folder whose loop devices count (tests only).
pub fn target(
    snapshot: &Snapshot,
    block: &str,
    allow_loop: Option<&Path>,
) -> Result<Target, Refusal> {
    let find = |object: &str| snapshot.blocks.iter().find(|b| b.object == object);
    let mut clicked = find(block).ok_or(Refusal::Unknown)?;
    if let Some(backing) = &clicked.crypto_backing {
        clicked = find(backing).ok_or(Refusal::Unknown)?;
    }
    let whole = match &clicked.partition_of {
        Some(disk) => find(disk).ok_or(Refusal::Unknown)?,
        None => clicked,
    };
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
        // No drive: dm, md, zram and the like.
        (None, None) => return Err(Refusal::NotRemovable),
    };
    let removable = drive.bus == "loop"
        || drive.removable
        || drive.media_removable
        || removable_bus(&drive.bus);
    if !removable {
        return Err(Refusal::NotRemovable);
    }
    for b in &all {
        // udisks2 flags every device-mapper device as "system", unlocked LUKS volumes on a
        // stick included; those are judged by the drive they sit on.
        if b.hint_system && b.loop_file.is_none() && b.crypto_backing.is_none() {
            return Err(Refusal::System("a system disk".into()));
        }
        if b.swap_active {
            return Err(Refusal::System("swap".into()));
        }
        if b.time_machine {
            return Err(Refusal::TimeMachine);
        }
        // The Mac's startup disk keeps its other volumes under /System/Volumes.
        if let Some(at) = b.mount_points.iter().find(|m| {
            SYSTEM_MOUNTS.iter().any(|s| Path::new(s) == m.as_path())
                || m.starts_with("/System/Volumes")
        }) {
            return Err(Refusal::System(format!("mounted at {}", at.display())));
        }
        if let Some((_, kind)) = VOLUME_MEMBERS.iter().find(|(t, _)| *t == b.fs_type) {
            return Err(Refusal::Volume((*kind).to_owned()));
        }
        if let Some(pool) = &b.pool {
            return Err(Refusal::ImportedPool(pool.clone()));
        }
    }
    if whole.read_only {
        return Err(Refusal::ReadOnly);
    }
    if whole.size == 0 {
        return Err(Refusal::NoMedia);
    }
    // A disk with a partition table (or a blank one) is only formatted whole.
    let volume = (clicked.object != whole.object
        || (whole.table.is_none() && !whole.fs_type.is_empty()))
    .then(|| clicked.clone());
    let parts = all
        .iter()
        .filter(|b| b.object != whole.object)
        .map(|b| (*b).clone())
        .collect();
    Ok(Target {
        drive,
        whole: whole.clone(),
        volume,
        parts,
    })
}

/// Why a target can't be formatted after all.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Changed {
    /// The drive is gone (pulled, or another one took its place).
    Gone,
    /// It no longer qualifies.
    Refused(Refusal),
}

impl std::fmt::Display for Changed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Changed::Gone => write!(f, "the drive was removed or replaced"),
            Changed::Refused(why) => write!(f, "{why}"),
        }
    }
}

/// Right before erasing: the same drive and volume by every identity field, still eligible.
pub fn recheck(
    identity: &Identity,
    snapshot: &Snapshot,
    allow_loop: Option<&Path>,
) -> Result<Target, Changed> {
    let block = identity.volume.as_deref().unwrap_or(&identity.drive);
    // A loop "drive" is its own block; a real drive is found through its whole disk.
    let block = snapshot
        .blocks
        .iter()
        .find(|b| b.object == block)
        .or_else(|| {
            snapshot.blocks.iter().find(|b| {
                b.partition_of.is_none() && b.drive.as_deref() == Some(identity.drive.as_str())
            })
        })
        .ok_or(Changed::Gone)?;
    let target = target(snapshot, &block.object, allow_loop).map_err(Changed::Refused)?;
    let now = target.identity();
    let same = now.drive == identity.drive
        && now.serial == identity.serial
        && now.wwn == identity.wwn
        && now.size == identity.size
        && (identity.volume.is_none() || now.volume == identity.volume);
    if same { Ok(target) } else { Err(Changed::Gone) }
}

// ---------------------------------------------------------------------------------------------
// What to do

/// Format the clicked volume, or the whole drive with a new partition table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    Volume,
    WholeDrive,
}

/// The dialog's choices.
#[derive(Clone, PartialEq, Eq)]
pub struct Request {
    pub fs: Filesystem,
    pub label: String,
    pub scope: Scope,
    /// Skip zero-filling (always quick for ZFS and APFS).
    pub quick: bool,
    /// LUKS2 passphrase; passed only to udisks2.
    pub passphrase: Option<String>,
}

impl std::fmt::Debug for Request {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Request")
            .field("fs", &self.fs)
            .field("label", &self.label)
            .field("scope", &self.scope)
            .field("quick", &self.quick)
            .field("encrypted", &self.passphrase.is_some())
            .finish()
    }
}

/// udisks2 `Block.Format` options.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct FormatOptions {
    pub label: String,
    pub take_ownership: bool,
    pub erase_zero: bool,
    pub passphrase: Option<String>,
    pub mkfs_args: Vec<String>,
}

impl std::fmt::Debug for FormatOptions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FormatOptions")
            .field("label", &self.label)
            .field("take_ownership", &self.take_ownership)
            .field("erase_zero", &self.erase_zero)
            .field("encrypted", &self.passphrase.is_some())
            .field("mkfs_args", &self.mkfs_args)
            .finish()
    }
}

/// One step of a format, in order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Step {
    Unmount(String),
    /// Lock an unlocked LUKS container (its cleartext is unmounted first).
    Lock(String),
    /// A new, empty partition table on the whole disk (zero-filled first when `erase`).
    NewTable {
        block: String,
        table: TableKind,
        erase: bool,
    },
    /// One partition filling the new table, formatted.
    CreatePartition {
        table_block: String,
        part_type: &'static str,
        name: String,
        fs: &'static str,
        options: FormatOptions,
    },
    /// Format a block in place.
    Format {
        block: String,
        fs: &'static str,
        options: FormatOptions,
    },
    /// `pkexec` with these arguments (`zpool create` and handing the pool to the user).
    Pkexec(Vec<OsString>),
    /// `diskutil` with these arguments (macOS).
    Diskutil(Vec<String>),
    /// Mount what was just made (udisks2 filesystems).
    Mount,
}

/// The pkexec script for ZFS; every value comes in as a positional parameter, so nothing the
/// user typed is ever parsed by the shell.
const ZPOOL_SCRIPT: &str = "set -e; zpool create -f -o ashift=12 -o cachefile=none \
     -O compression=lz4 -O xattr=sa -O acltype=posixacl -m \"$3\" \"$1\" \"$2\"; chown \"$4\" \"$3\"";

/// Who the new filesystem belongs to and where a ZFS pool mounts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct User {
    pub name: String,
    pub uid: u32,
    pub gid: u32,
}

/// The steps that carry out `request` on `target`.
pub fn plan(
    target: &Target,
    request: &Request,
    platform: Platform,
    user: &User,
) -> Result<Vec<Step>, String> {
    let fs = request.fs;
    if !Filesystem::for_platform(platform).contains(&fs) {
        return Err(format!("{} can't be made here", fs.name()));
    }
    let label = fs.check_label(&request.label)?;
    let scope = match (request.scope, &target.volume) {
        (Scope::Volume, None) => return Err("Only the whole drive can be formatted".into()),
        (scope, _) => scope,
    };
    let size = target.size_for(scope);
    if size < fs.min_size() {
        return Err(format!(
            "{} needs at least {} MiB",
            fs.name(),
            fs.min_size().div_ceil(MIB)
        ));
    }
    if let Some(max) = fs.max_size()
        && size > max
    {
        return Err(format!(
            "{} can't be larger than 2 TiB; use exFAT",
            fs.name()
        ));
    }
    if request.passphrase.is_some() && !fs.can_encrypt() {
        return Err(format!("{} can't be encrypted here", fs.name()));
    }
    if request.passphrase.as_deref() == Some("") {
        return Err("The passphrase is empty".into());
    }

    if platform == Platform::MacOs {
        // An APFS container needs a GUID partition map (measured: diskutil "Couldn't modify
        // partition map" on an MBR partition).
        if fs == Filesystem::Apfs
            && scope == Scope::Volume
            && target.whole.table.as_deref() == Some("dos")
        {
            return Err(
                "APFS needs a GUID partition map, which this drive doesn't have; format the \
                 whole drive instead"
                    .into(),
            );
        }
        let device = match (scope, &target.volume) {
            (Scope::Volume, Some(v)) => &v.device,
            _ => &target.whole.device,
        };
        // A partition holding an APFS container is erased by deleting the container (measured:
        // eraseVolume says "use diskutil apfs deleteContainer"), which can make the new one.
        if let (Scope::Volume, Some(v)) = (scope, &target.volume)
            && target
                .parts
                .iter()
                .any(|p| p.fs_type == "apfs" && p.crypto_backing.as_deref() == Some(&v.object))
        {
            let name = if label.is_empty() { "Untitled" } else { &label };
            return Ok(vec![Step::Diskutil(vec![
                "apfs".into(),
                "deleteContainer".into(),
                device.to_string_lossy().into_owned(),
                personality(fs).into(),
                name.into(),
                "0".into(),
            ])]);
        }
        return Ok(vec![Step::Diskutil(diskutil_args(
            fs,
            &label,
            &device.to_string_lossy(),
            scope,
        ))]);
    }

    // Everything mounted on the drive comes down first (a whole-drive format), or what is in
    // the volume (a volume format); unlocked LUKS containers are locked.
    let mut steps = Vec::new();
    let touched: Vec<&Block> = match (scope, &target.volume) {
        (Scope::Volume, Some(v)) => target
            .parts
            .iter()
            .filter(|b| b.object == v.object || b.crypto_backing.as_deref() == Some(&v.object))
            .chain([v])
            .collect(),
        _ => target.parts.iter().chain([&target.whole]).collect(),
    };
    for b in &touched {
        if !b.mount_points.is_empty() && !steps.contains(&Step::Unmount(b.object.clone())) {
            steps.push(Step::Unmount(b.object.clone()));
        }
    }
    for b in &touched {
        if b.fs_type == "crypto_LUKS"
            && target
                .parts
                .iter()
                .any(|c| c.crypto_backing.as_deref() == Some(b.object.as_str()))
        {
            steps.push(Step::Lock(b.object.clone()));
        }
    }

    if fs == Filesystem::Zfs {
        let block = match (scope, &target.volume) {
            (Scope::Volume, Some(v)) => v,
            _ => &target.whole,
        };
        let device = block.by_id.clone().unwrap_or_else(|| block.device.clone());
        let mount = PathBuf::from("/run/media").join(&user.name).join(&label);
        steps.push(Step::Pkexec(vec![
            "/bin/sh".into(),
            "-c".into(),
            ZPOOL_SCRIPT.into(),
            "sh".into(),
            label.into(),
            device.into_os_string(),
            mount.into_os_string(),
            format!("{}:{}", user.uid, user.gid).into(),
        ]));
        return Ok(steps);
    }

    let udisks_fs = fs.udisks_type().ok_or("not a udisks2 filesystem")?;
    let options = FormatOptions {
        label: label.clone(),
        take_ownership: fs.unix_owners(),
        erase_zero: false,
        passphrase: request.passphrase.clone(),
        mkfs_args: fs.mkfs_args(),
    };
    match (scope, &target.volume) {
        (Scope::Volume, Some(v)) => steps.push(Step::Format {
            block: v.object.clone(),
            fs: udisks_fs,
            options: FormatOptions {
                erase_zero: !request.quick,
                ..options
            },
        }),
        _ => {
            let table = fs.table_for(target.whole.size);
            steps.push(Step::NewTable {
                block: target.whole.object.clone(),
                table,
                erase: !request.quick,
            });
            steps.push(Step::CreatePartition {
                table_block: target.whole.object.clone(),
                part_type: fs.partition_type(table),
                name: if table == TableKind::Gpt {
                    label.clone()
                } else {
                    String::new()
                },
                fs: udisks_fs,
                options,
            });
        }
    }
    steps.push(Step::Mount);
    Ok(steps)
}

/// `diskutil` arguments (macOS): erase a whole disk with a new table, or one volume.
/// `diskutil`'s name for a filesystem.
fn personality(fs: Filesystem) -> &'static str {
    match fs {
        Filesystem::Apfs => "APFS",
        Filesystem::Exfat => "ExFAT",
        Filesystem::Fat32 => "FAT32",
        Filesystem::Hfs => "JHFS+",
        // Not offered on macOS; diskutil would refuse.
        other => other.name(),
    }
}

pub fn diskutil_args(fs: Filesystem, name: &str, device: &str, scope: Scope) -> Vec<String> {
    let personality = personality(fs);
    // diskutil wants a name; an empty one becomes "Untitled", as Finder does.
    let name = if name.is_empty() { "Untitled" } else { name };
    match scope {
        Scope::WholeDrive => {
            let scheme = if matches!(fs, Filesystem::Apfs | Filesystem::Hfs) {
                "GPT"
            } else {
                "MBR"
            };
            vec![
                "eraseDisk".into(),
                personality.into(),
                name.into(),
                scheme.into(),
                device.into(),
            ]
        }
        Scope::Volume => vec![
            "eraseVolume".into(),
            personality.into(),
            name.into(),
            device.into(),
        ],
    }
}

/// A few lines saying what will happen, for the confirmation.
pub fn describe(target: &Target, request: &Request) -> Vec<String> {
    let size = target.size_for(request.scope);
    let mut lines = Vec::new();
    match (request.scope, &target.volume) {
        (Scope::Volume, Some(v)) => {
            let label = if v.label.is_empty() {
                String::new()
            } else {
                format!(" “{}”", v.label)
            };
            lines.push(format!(
                "Everything on {}{label} ({}) will be erased.",
                v.device.display(),
                human(v.size)
            ));
        }
        _ => {
            lines.push(format!(
                "Everything on {} ({}, {}) will be erased, every partition on it included.",
                target.name(),
                target.whole.device.display(),
                human(target.whole.size)
            ));
            if request.fs != Filesystem::Zfs {
                lines.push(format!(
                    "It gets a new {} partition table with one {} partition.",
                    request.fs.table_for(target.whole.size).name(),
                    request.fs.name()
                ));
            }
        }
    }
    if request.fs == Filesystem::Zfs {
        lines.push(format!(
            "A ZFS pool “{}” is made on it ({}); your administrator password is asked for. \
             Eject it from the sidebar before unplugging the drive (that exports the pool).",
            request.label.trim(),
            human(size)
        ));
    }
    if !request.quick && request.fs.can_zero() {
        lines.push("Every byte is overwritten with zeros first; this takes a while.".into());
    }
    if request.passphrase.is_some() {
        lines.push("The new filesystem is encrypted (LUKS2).".into());
    }
    lines
}

fn human(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["kB", "MB", "GB", "TB", "PB"];
    let mut value = bytes as f64;
    let mut unit = "B";
    for u in UNITS {
        if value < 1000. {
            break;
        }
        value /= 1000.;
        unit = u;
    }
    if unit == "B" {
        format!("{bytes} B")
    } else {
        format!("{value:.1} {unit}")
    }
}

// ---------------------------------------------------------------------------------------------
// Reading udisks2 and carrying out the steps (Linux)

const BLOCK: &str = "org.freedesktop.UDisks2.Block";
const FILESYSTEM: &str = "org.freedesktop.UDisks2.Filesystem";
const ENCRYPTED: &str = "org.freedesktop.UDisks2.Encrypted";
const DRIVE: &str = "org.freedesktop.UDisks2.Drive";
const PARTITION: &str = "org.freedesktop.UDisks2.Partition";
const PARTITION_TABLE: &str = "org.freedesktop.UDisks2.PartitionTable";
const SWAPSPACE: &str = "org.freedesktop.UDisks2.Swapspace";
const LOOP: &str = "org.freedesktop.UDisks2.Loop";
const MANAGER: &str = "org.freedesktop.UDisks2.Manager";

fn u64_prop(i: &Interfaces, iface: &str, name: &str) -> u64 {
    prop(i, iface, name)
        .and_then(|v| u64::try_from(v).ok())
        .unwrap_or(0)
}

fn bytes_prop(i: &Interfaces, iface: &str, name: &str) -> Option<PathBuf> {
    let v = prop(i, iface, name)?.try_clone().ok()?;
    let b = Vec::<u8>::try_from(v).ok()?;
    let path = bytes_to_path(b);
    (!path.as_os_str().is_empty()).then_some(path)
}

/// Turn `GetManagedObjects` output into a [`Snapshot`].
pub fn snapshot_from(objects: HashMap<OwnedObjectPath, Interfaces>) -> Snapshot {
    let mut s = Snapshot::default();
    for (path, i) in objects {
        let object = path.as_str().to_owned();
        if i.contains_key(DRIVE) {
            s.drives.push(Drive {
                object: object.clone(),
                vendor: str_prop(&i, DRIVE, "Vendor"),
                model: str_prop(&i, DRIVE, "Model"),
                serial: str_prop(&i, DRIVE, "Serial"),
                wwn: str_prop(&i, DRIVE, "WWN"),
                size: u64_prop(&i, DRIVE, "Size"),
                removable: bool_prop(&i, DRIVE, "Removable"),
                media_removable: bool_prop(&i, DRIVE, "MediaRemovable"),
                bus: str_prop(&i, DRIVE, "ConnectionBus"),
            });
        }
        if !i.contains_key(BLOCK) {
            continue;
        }
        let symlinks: Vec<PathBuf> = prop(&i, BLOCK, "Symlinks")
            .and_then(|v| v.try_clone().ok())
            .and_then(|v| Vec::<Vec<u8>>::try_from(v).ok())
            .unwrap_or_default()
            .into_iter()
            .map(bytes_to_path)
            .collect();
        let by_id = symlinks
            .iter()
            .filter(|l| l.starts_with("/dev/disk/by-id/"))
            .min_by_key(|l| {
                // A bus-and-serial name over a WWN one.
                let name = l.file_name().map(|n| n.to_string_lossy().into_owned());
                name.is_none_or(|n| n.starts_with("wwn-") || n.starts_with("nvme-eui"))
            })
            .cloned();
        let mount_points = i
            .get(FILESYSTEM)
            .and_then(|fs| fs.get("MountPoints"))
            .and_then(|v| v.try_clone().ok())
            .and_then(|v| Vec::<Vec<u8>>::try_from(v).ok())
            .unwrap_or_default()
            .into_iter()
            .map(bytes_to_path)
            .collect();
        s.blocks.push(Block {
            object,
            device: bytes_prop(&i, BLOCK, "Device").unwrap_or_default(),
            by_id,
            size: u64_prop(&i, BLOCK, "Size"),
            label: str_prop(&i, BLOCK, "IdLabel"),
            fs_type: str_prop(&i, BLOCK, "IdType"),
            mount_points,
            swap_active: bool_prop(&i, SWAPSPACE, "Active"),
            hint_system: bool_prop(&i, BLOCK, "HintSystem"),
            read_only: bool_prop(&i, BLOCK, "ReadOnly"),
            drive: path_prop(&i, BLOCK, "Drive"),
            partition_of: path_prop(&i, PARTITION, "Table"),
            table: i
                .contains_key(PARTITION_TABLE)
                .then(|| str_prop(&i, PARTITION_TABLE, "Type")),
            crypto_backing: path_prop(&i, BLOCK, "CryptoBackingDevice"),
            loop_file: bytes_prop(&i, LOOP, "BackingFile"),
            pool: None,
            time_machine: false,
        });
    }
    s.blocks.sort_by(|a, b| a.object.cmp(&b.object));
    s.drives.sort_by(|a, b| a.object.cmp(&b.object));
    s
}

/// The loop-device folder tests may format in (`XXPLORER_FORMAT_ALLOW_LOOP`); never set in
/// normal use.
pub fn allowed_loop_folder() -> Option<PathBuf> {
    std::env::var_os("XXPLORER_FORMAT_ALLOW_LOOP").map(PathBuf::from)
}

/// The user running the app.
pub fn current_user() -> User {
    #[cfg(unix)]
    let (uid, gid) = (
        rustix::process::getuid().as_raw(),
        rustix::process::getgid().as_raw(),
    );
    // Windows has no such numbers, and nothing is formatted there yet.
    #[cfg(windows)]
    let (uid, gid) = (0, 0);
    let name = std::env::var("USER")
        .ok()
        .filter(|n| !n.is_empty() && !n.contains('/'))
        .unwrap_or_else(|| uid.to_string());
    User { name, uid, gid }
}

/// Whether `prog` is on `PATH`.
fn installed(prog: &str) -> bool {
    std::env::var_os("PATH").is_some_and(|paths| {
        std::env::split_paths(&paths).any(|dir| {
            let p = dir.join(prog);
            p.is_file()
        })
    })
}

/// Mark the blocks that belong to an imported ZFS pool (by their resolved device path).
fn mark_pools(snapshot: &mut Snapshot) {
    let resolved = crate::zfs::imported_vdevs();
    for b in &mut snapshot.blocks {
        let dev = std::fs::canonicalize(&b.device).unwrap_or_else(|_| b.device.clone());
        b.pool = resolved
            .iter()
            .find(|(_, p)| *p == dev)
            .map(|(pool, _)| pool.clone());
    }
}

/// Names of the ZFS pools imported now (a new pool can't take one).
pub fn zfs_pools() -> Vec<String> {
    std::process::Command::new("zpool")
        .args(["list", "-H", "-o", "name"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| {
            String::from_utf8_lossy(&o.stdout)
                .lines()
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

type Options<'a> = HashMap<&'a str, Value<'a>>;

/// How many times a busy unmount is retried, half a second apart.
const UNMOUNT_TRIES: u32 = 10;

fn format_options(o: &FormatOptions) -> Options<'_> {
    let mut opts = Options::new();
    if !o.label.is_empty() {
        opts.insert("label", Value::from(o.label.as_str()));
    }
    if o.take_ownership {
        opts.insert("take-ownership", Value::from(true));
    }
    if o.erase_zero {
        opts.insert("erase", Value::from("zero"));
    }
    if let Some(pass) = &o.passphrase {
        opts.insert("encrypt.passphrase", Value::from(pass.as_str()));
        opts.insert("encrypt.type", Value::from("luks2"));
    }
    if !o.mkfs_args.is_empty() {
        opts.insert("mkfs-args", Value::from(o.mkfs_args.clone()));
    }
    opts.insert("update-partition-type", Value::from(true));
    opts.insert(NO_PROMPT, Value::from(true));
    opts
}

/// udisks2 never asks for a password here: removable drives need none for the active session,
/// and a prompt would mean something unexpected (an error says so instead). `tear-down`
/// (dropping fstab/crypttab entries) isn't used: it asks for the admin password even when
/// there is nothing to drop, and the steps unmount and lock first anyway.
const NO_PROMPT: &str = "auth.no_user_interaction";

fn no_prompt() -> Options<'static> {
    Options::from([(NO_PROMPT, Value::from(true))])
}

/// A failed step, said plainly.
#[derive(Debug)]
pub struct Failed(pub String);

impl std::fmt::Display for Failed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Failed {}

fn failed(what: &str, e: zbus::Error) -> Failed {
    if let zbus::Error::MethodError(name, _, _) = &e
        && name.as_str().ends_with(".NotAuthorized")
    {
        return Failed(format!(
            "{what}: this drive needs administrator rights, which Format doesn't ask for"
        ));
    }
    let msg = match &e {
        zbus::Error::MethodError(_, Some(detail), _) => detail.clone(),
        other => other.to_string(),
    };
    Failed(format!("{what}: {msg}"))
}

impl UDisks {
    /// The drives and blocks, for [`target`].
    pub fn format_snapshot(&self) -> Result<Snapshot, Failed> {
        let reply = self
            .conn
            .call_method(
                Some(BUS),
                ROOT,
                Some("org.freedesktop.DBus.ObjectManager"),
                "GetManagedObjects",
                &(),
            )
            .map_err(|e| failed("Couldn't read the drives", e))?;
        let objects = reply
            .body()
            .deserialize()
            .map_err(|e| failed("Couldn't read the drives", e))?;
        let mut snapshot = snapshot_from(objects);
        mark_pools(&mut snapshot);
        Ok(snapshot)
    }

    /// Whether `fs` can be made on this machine; else what is missing.
    pub fn can_format(&self, fs: Filesystem) -> Result<(), String> {
        let needs = || Err(format!("needs {}", fs.tool()));
        match fs.udisks_type() {
            Some(t) => {
                let reply = self.conn.call_method(
                    Some(BUS),
                    "/org/freedesktop/UDisks2/Manager",
                    Some(MANAGER),
                    "CanFormat",
                    &(t,),
                );
                match reply.and_then(|r| r.body().deserialize::<((bool, String),)>()) {
                    Ok(((true, _),)) => Ok(()),
                    Ok(((false, _),)) => needs(),
                    Err(_) => needs(),
                }
            }
            None if fs == Filesystem::Zfs => {
                if installed("zpool") && installed("pkexec") {
                    Ok(())
                } else {
                    needs()
                }
            }
            None => Err("not on Linux".into()),
        }
    }

    /// Carry out `steps`; returns where the new filesystem was mounted, if it was.
    pub fn run_format(&self, steps: &[Step]) -> Result<Option<PathBuf>, Failed> {
        let mut made: Option<String> = None;
        let mut mounted = None;
        for step in steps {
            // Options print without the passphrase (FormatOptions' Debug leaves it out).
            tracing::info!(?step, "format: step");
            match step {
                Step::Unmount(block) => {
                    // The desktop often reads a filesystem for a moment right after it is
                    // mounted (indexers, the device notifier): "busy" is retried briefly.
                    let mut tries = 0;
                    loop {
                        let r = self.conn.call_method(
                            Some(BUS),
                            block.as_str(),
                            Some(FILESYSTEM),
                            "Unmount",
                            &(no_prompt(),),
                        );
                        match r {
                            Ok(_) => break,
                            Err(e) if crate::udisks::is_busy(&e) && tries < UNMOUNT_TRIES => {
                                tries += 1;
                                std::thread::sleep(std::time::Duration::from_millis(500));
                            }
                            Err(e) => return Err(failed("Couldn't unmount it", e)),
                        }
                    }
                }
                Step::Lock(block) => {
                    self.conn
                        .call_method(
                            Some(BUS),
                            block.as_str(),
                            Some(ENCRYPTED),
                            "Lock",
                            &(no_prompt(),),
                        )
                        .map_err(|e| failed("Couldn't lock the encrypted volume", e))?;
                }
                Step::NewTable {
                    block,
                    table,
                    erase,
                } => {
                    let mut opts = no_prompt();
                    if *erase {
                        opts.insert("erase", Value::from("zero"));
                    }
                    self.conn
                        .call_method(
                            Some(BUS),
                            block.as_str(),
                            Some(BLOCK),
                            "Format",
                            &(table.udisks_type(), opts),
                        )
                        .map_err(|e| failed("Couldn't write a new partition table", e))?;
                }
                Step::CreatePartition {
                    table_block,
                    part_type,
                    name,
                    fs,
                    options,
                } => {
                    let reply = self
                        .conn
                        .call_method(
                            Some(BUS),
                            table_block.as_str(),
                            Some(PARTITION_TABLE),
                            "CreatePartitionAndFormat",
                            &(
                                0u64,
                                0u64,
                                *part_type,
                                name.as_str(),
                                no_prompt(),
                                *fs,
                                format_options(options),
                            ),
                        )
                        .map_err(|e| failed("Couldn't make the partition", e))?;
                    let created: OwnedObjectPath = reply
                        .body()
                        .deserialize()
                        .map_err(|e| failed("Couldn't make the partition", e))?;
                    made = Some(created.as_str().to_owned());
                }
                Step::Format { block, fs, options } => {
                    self.conn
                        .call_method(
                            Some(BUS),
                            block.as_str(),
                            Some(BLOCK),
                            "Format",
                            &(*fs, format_options(options)),
                        )
                        .map_err(|e| failed("Couldn't format it", e))?;
                    made = Some(block.clone());
                }
                Step::Pkexec(args) => {
                    let out = std::process::Command::new("pkexec")
                        .args(args)
                        .output()
                        .map_err(|e| Failed(format!("Couldn't run pkexec: {e}")))?;
                    match out.status.code() {
                        Some(0) => {}
                        Some(126) | Some(127) => {
                            return Err(Failed("Not authorised; nothing was changed".into()));
                        }
                        _ => {
                            let err = String::from_utf8_lossy(&out.stderr);
                            return Err(Failed(format!("zpool create failed: {}", err.trim())));
                        }
                    }
                }
                Step::Diskutil(args) => run_diskutil(args)?,
                Step::Mount => mounted = self.mount_made(made.as_deref()),
            }
        }
        Ok(mounted)
    }

    /// Mount the filesystem just made (or the one inside the LUKS container just made).
    fn mount_made(&self, made: Option<&str>) -> Option<PathBuf> {
        let made = made?;
        let snapshot = self.format_snapshot().ok()?;
        let block = snapshot
            .blocks
            .iter()
            .find(|b| b.crypto_backing.as_deref() == Some(made))
            .map(|b| b.object.clone())
            .unwrap_or_else(|| made.to_owned());
        self.mount(&block).ok()
    }
}

/// `diskutil` (macOS). Compiled everywhere so it is type-checked; only macOS plans use it.
fn run_diskutil(args: &[String]) -> Result<(), Failed> {
    let out = std::process::Command::new("diskutil")
        .args(args)
        .output()
        .map_err(|e| Failed(format!("Couldn't run diskutil: {e}")))?;
    if out.status.success() {
        Ok(())
    } else {
        Err(Failed(format!(
            "diskutil failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GB: u64 = 1_000_000_000;

    fn user() -> User {
        User {
            name: "ada".into(),
            uid: 1000,
            gid: 1000,
        }
    }

    fn drive(name: &str, bus: &str, removable: bool) -> Drive {
        Drive {
            object: format!("/drives/{name}"),
            vendor: "Acme".into(),
            model: name.into(),
            serial: format!("SN-{name}"),
            size: 32 * GB,
            removable,
            bus: bus.into(),
            ..Default::default()
        }
    }

    fn disk(name: &str, drive: &str, table: Option<&str>) -> Block {
        Block {
            object: format!("/blocks/{name}"),
            device: PathBuf::from(format!("/dev/{name}")),
            by_id: Some(PathBuf::from(format!("/dev/disk/by-id/usb-{name}"))),
            size: 32 * GB,
            drive: Some(format!("/drives/{drive}")),
            table: table.map(str::to_owned),
            ..Default::default()
        }
    }

    fn part(name: &str, of: &str, fs: &str, label: &str, mounts: &[&str]) -> Block {
        Block {
            object: format!("/blocks/{name}"),
            device: PathBuf::from(format!("/dev/{name}")),
            by_id: Some(PathBuf::from(format!("/dev/disk/by-id/usb-{name}"))),
            size: 16 * GB,
            label: label.into(),
            fs_type: fs.into(),
            mount_points: mounts.iter().map(PathBuf::from).collect(),
            partition_of: Some(format!("/blocks/{of}")),
            ..Default::default()
        }
    }

    /// An NVMe system disk, a ZFS pool disk, a blank stick, a stick with two partitions (one
    /// mounted), and a stick holding an unlocked LUKS volume.
    fn machine() -> Snapshot {
        let mut nvme = drive("nvme", "", false);
        nvme.size = 2000 * GB;
        let mut cleartext = Block {
            object: "/blocks/dm-0".into(),
            device: "/dev/dm-0".into(),
            fs_type: "ext4".into(),
            crypto_backing: Some("/blocks/sdt1".into()),
            mount_points: vec!["/run/media/ada/secret".into()],
            // As udisks2 reports every dm device.
            hint_system: true,
            ..Default::default()
        };
        cleartext.size = 16 * GB;
        Snapshot {
            drives: vec![
                nvme,
                drive("tank0", "sas", false),
                drive("blank", "usb", true),
                drive("mac", "usb", true),
                drive("luks", "usb", true),
            ],
            blocks: vec![
                disk("nvme0n1", "nvme", Some("gpt")),
                part("nvme0n1p1", "nvme0n1", "vfat", "", &["/boot"]),
                part("nvme0n1p2", "nvme0n1", "zfs_member", "zpcachyos", &[]),
                disk("sda", "tank0", Some("gpt")),
                part("sda1", "sda", "zfs_member", "tank", &[]),
                disk("sdq", "blank", None),
                disk("sdr", "mac", Some("gpt")),
                part("sdr1", "sdr", "vfat", "EFI", &[]),
                part(
                    "sdr2",
                    "sdr",
                    "hfsplus",
                    "Install macOS",
                    &["/run/media/ada/Install"],
                ),
                disk("sdt", "luks", Some("dos")),
                part("sdt1", "sdt", "crypto_LUKS", "", &[]),
                cleartext,
            ],
        }
    }

    #[test]
    fn only_removable_drives_not_in_use_by_the_system() {
        let s = machine();
        let t = |b: &str| target(&s, &format!("/blocks/{b}"), None);
        assert_eq!(t("nvme0n1p2").unwrap_err(), Refusal::NotRemovable);
        assert_eq!(t("sda1").unwrap_err(), Refusal::NotRemovable);
        assert_eq!(t("nope").unwrap_err(), Refusal::Unknown);

        // A blank stick: whole drive only.
        let blank = t("sdq").unwrap();
        assert_eq!(blank.volume, None);
        assert_eq!(blank.default_scope(), Scope::WholeDrive);
        assert_eq!(blank.confirm_word(Scope::WholeDrive), "sdq");
        assert_eq!(blank.name(), "Acme blank");

        // A partition: the volume by default, the whole drive on request.
        let mac = t("sdr2").unwrap();
        assert_eq!(mac.volume.as_ref().unwrap().object, "/blocks/sdr2");
        assert_eq!(mac.parts.len(), 2);
        assert!(mac.mounted());
        assert_eq!(mac.confirm_word(Scope::Volume), "sdr2");
        assert_eq!(mac.confirm_word(Scope::WholeDrive), "sdr");
        // The disk itself (it has a table): whole drive only.
        assert_eq!(t("sdr").unwrap().volume, None);

        // The LUKS cleartext leads to its container.
        let luks = t("dm-0").unwrap();
        assert_eq!(luks.volume.as_ref().unwrap().object, "/blocks/sdt1");
        assert_eq!(luks.parts.len(), 2, "the container and its cleartext");
    }

    #[test]
    fn every_rule_refuses_on_its_own() {
        let check = |edit: &dyn Fn(&mut Snapshot)| {
            let mut s = machine();
            edit(&mut s);
            target(&s, "/blocks/sdr2", None).unwrap_err()
        };
        let set = |name: &'static str, f: fn(&mut Block)| {
            move |s: &mut Snapshot| {
                let b = s
                    .blocks
                    .iter_mut()
                    .find(|b| b.object == format!("/blocks/{name}"))
                    .unwrap();
                f(b)
            }
        };
        assert_eq!(
            check(&set("sdr1", |b| b.mount_points = vec!["/boot".into()])),
            Refusal::System("mounted at /boot".into())
        );
        assert_eq!(
            check(&set("sdr1", |b| b.mount_points = vec!["/".into()])),
            Refusal::System("mounted at /".into())
        );
        assert_eq!(
            check(&set("sdr1", |b| b.swap_active = true)),
            Refusal::System("swap".into())
        );
        assert_eq!(
            check(&set("sdr", |b| b.hint_system = true)),
            Refusal::System("a system disk".into())
        );
        assert_eq!(
            check(&set("sdr1", |b| b.fs_type = "LVM2_member".into())),
            Refusal::Volume("LVM".into())
        );
        assert_eq!(
            check(&set("sdr1", |b| {
                b.fs_type = "zfs_member".into();
                b.pool = Some("usb".into());
            })),
            Refusal::ImportedPool("usb".into())
        );
        assert_eq!(
            check(&set("sdr", |b| b.read_only = true)),
            Refusal::ReadOnly
        );
        assert_eq!(check(&set("sdr", |b| b.size = 0)), Refusal::NoMedia);
        assert_eq!(
            check(&|s: &mut Snapshot| {
                let d = s.drives.iter_mut().find(|d| d.model == "mac").unwrap();
                d.bus = "ata".into();
                d.removable = false;
            }),
            Refusal::NotRemovable
        );
        // A ZFS stick whose pool is exported may be formatted again.
        let mut s = machine();
        s.blocks
            .iter_mut()
            .find(|b| b.object == "/blocks/sdr1")
            .unwrap()
            .fs_type = "zfs_member".into();
        assert!(target(&s, "/blocks/sdr2", None).is_ok());
        // An SD card reader on the mmc bus counts even when not flagged removable.
        let mut s = machine();
        let d = s.drives.iter_mut().find(|d| d.model == "mac").unwrap();
        d.bus = "mmc".into();
        d.removable = false;
        assert!(target(&s, "/blocks/sdr2", None).is_ok());
    }

    #[test]
    fn loop_devices_only_in_the_test_folder() {
        let mut s = machine();
        s.blocks.push(Block {
            object: "/blocks/loop3".into(),
            device: "/dev/loop3".into(),
            size: GB,
            loop_file: Some("/tmp/xx-format/stick.img".into()),
            ..Default::default()
        });
        assert_eq!(
            target(&s, "/blocks/loop3", None).unwrap_err(),
            Refusal::Loop
        );
        assert_eq!(
            target(&s, "/blocks/loop3", Some(Path::new("/home"))).unwrap_err(),
            Refusal::Loop
        );
        let t = target(&s, "/blocks/loop3", Some(Path::new("/tmp/xx-format"))).unwrap();
        assert_eq!(t.drive.bus, "loop");
    }

    #[test]
    fn identity_is_checked_again_before_erasing() {
        let s = machine();
        let t = target(&s, "/blocks/sdr2", None).unwrap();
        let id = t.identity();
        assert_eq!(recheck(&id, &s, None).unwrap(), t);

        // Another stick in its place: same /dev name, different serial.
        let mut swapped = s.clone();
        swapped
            .drives
            .iter_mut()
            .find(|d| d.model == "mac")
            .unwrap()
            .serial = "SN-other".into();
        assert_eq!(recheck(&id, &swapped, None), Err(Changed::Gone));
        // Pulled.
        let mut pulled = s.clone();
        pulled
            .blocks
            .retain(|b| !b.object.starts_with("/blocks/sdr"));
        assert_eq!(recheck(&id, &pulled, None), Err(Changed::Gone));
        // Now mounted at /home.
        let mut home = s.clone();
        home.blocks
            .iter_mut()
            .find(|b| b.object == "/blocks/sdr1")
            .unwrap()
            .mount_points = vec!["/home".into()];
        assert_eq!(
            recheck(&id, &home, None),
            Err(Changed::Refused(Refusal::System("mounted at /home".into())))
        );
        // A whole-drive identity survives the volume being reformatted away.
        let whole = target(&s, "/blocks/sdq", None).unwrap();
        assert!(recheck(&whole.identity(), &s, None).is_ok());
    }

    #[test]
    fn relabel_rules_follow_the_mounted_type() {
        use Filesystem::*;
        for (ty, fs) in [
            ("vfat", Fat32),
            ("exfat", Exfat),
            ("ntfs3", Ntfs),
            ("ext3", Ext4),
            ("xfs", Xfs),
            ("btrfs", Btrfs),
        ] {
            assert_eq!(Filesystem::for_relabel(ty), Some(fs), "{ty}");
        }
        for ty in ["zfs", "fuseblk", "crypto_LUKS", "iso9660", ""] {
            assert_eq!(Filesystem::for_relabel(ty), None, "{ty}");
        }
        let fat = Filesystem::for_relabel("vfat").unwrap();
        assert_eq!(fat.check_label("my stick").unwrap(), "MY STICK");
        assert!(fat.check_label("much too long a label").is_err());
    }

    #[test]
    fn labels_follow_each_filesystem() {
        use Filesystem::*;
        assert_eq!(Fat32.check_label("stick").unwrap(), "STICK");
        assert!(Fat32.check_label("twelve chars").is_err());
        assert!(Fat32.check_label("a.b").is_err());
        assert!(Fat32.check_label("café").is_err());
        assert_eq!(
            Exfat.check_label("Fifteen chars!!").unwrap(),
            "Fifteen chars!!"
        );
        assert!(Exfat.check_label("Sixteen chars!!!").is_err());
        assert!(Ext4.check_label("seventeen-bytes!!").is_err());
        assert_eq!(Ext4.check_label("  backup  ").unwrap(), "backup");
        assert!(Xfs.check_label("thirteen-byte").is_err());
        assert_eq!(Xfs.check_label("twelve-bytes").unwrap(), "twelve-bytes");
        assert!(Btrfs.check_label(&"x".repeat(256)).is_err());
        assert!(Ntfs.check_label("tab\there").is_err());
        assert_eq!(Ntfs.check_label("").unwrap(), "");
        // ZFS pool names.
        assert!(Zfs.check_label("").is_err());
        assert_eq!(Zfs.check_label("usbpool").unwrap(), "usbpool");
        assert!(Zfs.check_label("1pool").is_err());
        assert!(Zfs.check_label("my pool").is_err());
        assert!(Zfs.check_label("mirror1").is_err());
        assert!(Zfs.check_label("c0d1").is_err());
        assert!(Zfs.check_label("pool;rm").is_err());
        assert!(Apfs.check_label("a:b").is_err());
        assert!(Apfs.check_label("").is_err());
        for fs in Filesystem::LINUX.iter().chain(&Filesystem::MACOS) {
            assert_eq!(Filesystem::from_token(fs.token()), Some(*fs));
        }
    }

    fn request(fs: Filesystem, label: &str, scope: Scope) -> Request {
        Request {
            fs,
            label: label.into(),
            scope,
            quick: true,
            passphrase: None,
        }
    }

    #[test]
    fn a_volume_is_unmounted_then_formatted_in_place_and_mounted() {
        let s = machine();
        let t = target(&s, "/blocks/sdr2", None).unwrap();
        let steps = plan(
            &t,
            &request(Filesystem::Fat32, "stick", Scope::Volume),
            Platform::Linux,
            &user(),
        )
        .unwrap();
        assert_eq!(
            steps,
            vec![
                Step::Unmount("/blocks/sdr2".into()),
                Step::Format {
                    block: "/blocks/sdr2".into(),
                    fs: "vfat",
                    options: FormatOptions {
                        label: "STICK".into(),
                        mkfs_args: vec!["-F".into(), "32".into()],
                        ..Default::default()
                    },
                },
                Step::Mount,
            ]
        );
        // A full format zero-fills; ext4 is handed to the user.
        let mut full = request(Filesystem::Ext4, "data", Scope::Volume);
        full.quick = false;
        let steps = plan(&t, &full, Platform::Linux, &user()).unwrap();
        let Step::Format { options, .. } = &steps[1] else {
            panic!("{steps:?}")
        };
        assert!(options.erase_zero && options.take_ownership);
    }

    #[test]
    fn the_whole_drive_gets_a_new_table_and_one_partition() {
        let s = machine();
        let t = target(&s, "/blocks/sdr2", None).unwrap();
        let steps = plan(
            &t,
            &request(Filesystem::Exfat, "Photos", Scope::WholeDrive),
            Platform::Linux,
            &user(),
        )
        .unwrap();
        assert_eq!(
            steps,
            vec![
                Step::Unmount("/blocks/sdr2".into()),
                Step::NewTable {
                    block: "/blocks/sdr".into(),
                    table: TableKind::Mbr,
                    erase: false,
                },
                Step::CreatePartition {
                    table_block: "/blocks/sdr".into(),
                    part_type: "0x07",
                    name: String::new(),
                    fs: "exfat",
                    options: FormatOptions {
                        label: "Photos".into(),
                        ..Default::default()
                    },
                },
                Step::Mount,
            ]
        );
        // Linux filesystems get GPT and a partition name; LUKS goes with the format.
        let mut xfs = request(Filesystem::Xfs, "media", Scope::WholeDrive);
        xfs.passphrase = Some("hunter2 hunter2".into());
        let steps = plan(&t, &xfs, Platform::Linux, &user()).unwrap();
        let Step::CreatePartition {
            part_type,
            name,
            options,
            ..
        } = &steps[2]
        else {
            panic!("{steps:?}")
        };
        assert_eq!(*part_type, "0fc63daf-8483-4772-8e79-3d69d8477de4");
        assert_eq!(name, "media");
        assert_eq!(options.passphrase.as_deref(), Some("hunter2 hunter2"));
        assert!(
            !format!("{steps:?}").contains("hunter2"),
            "the passphrase never shows in logs"
        );
        // An unlocked LUKS volume is unmounted, then locked.
        let luks = target(&s, "/blocks/dm-0", None).unwrap();
        let steps = plan(
            &luks,
            &request(Filesystem::Ext4, "", Scope::Volume),
            Platform::Linux,
            &user(),
        )
        .unwrap();
        assert_eq!(
            steps[..2],
            [
                Step::Unmount("/blocks/dm-0".into()),
                Step::Lock("/blocks/sdt1".into())
            ]
        );
    }

    // Its paths are not Windows'.
    #[cfg(unix)]
    #[test]
    fn zfs_is_one_pkexec_with_the_name_and_device_as_arguments() {
        let s = machine();
        let t = target(&s, "/blocks/sdq", None).unwrap();
        let steps = plan(
            &t,
            &request(Filesystem::Zfs, "usbpool", Scope::WholeDrive),
            Platform::Linux,
            &user(),
        )
        .unwrap();
        let [Step::Pkexec(args)] = &steps[..] else {
            panic!("{steps:?}")
        };
        let args: Vec<&str> = args.iter().map(|a| a.to_str().unwrap()).collect();
        assert_eq!(args[..3], ["/bin/sh", "-c", ZPOOL_SCRIPT]);
        assert_eq!(
            args[3..],
            [
                "sh",
                "usbpool",
                "/dev/disk/by-id/usb-sdq",
                "/run/media/ada/usbpool",
                "1000:1000"
            ]
        );
        assert!(
            !ZPOOL_SCRIPT.contains("usbpool"),
            "values never enter the script"
        );
        // No LUKS or zero-fill for ZFS; a name is needed.
        let mut enc = request(Filesystem::Zfs, "usbpool", Scope::WholeDrive);
        enc.passphrase = Some("x".into());
        assert!(plan(&t, &enc, Platform::Linux, &user()).is_err());
        assert!(
            plan(
                &t,
                &request(Filesystem::Zfs, "", Scope::WholeDrive),
                Platform::Linux,
                &user()
            )
            .is_err()
        );
    }

    #[test]
    fn sizes_and_platforms_are_checked() {
        let mut s = machine();
        for b in &mut s.blocks {
            if b.object == "/blocks/sdq" {
                b.size = 200 * MIB;
            }
        }
        let small = target(&s, "/blocks/sdq", None).unwrap();
        let err = plan(
            &small,
            &request(Filesystem::Xfs, "", Scope::WholeDrive),
            Platform::Linux,
            &user(),
        )
        .unwrap_err();
        assert_eq!(err, "XFS needs at least 300 MiB");
        assert!(
            plan(
                &small,
                &request(Filesystem::Btrfs, "", Scope::WholeDrive),
                Platform::Linux,
                &user()
            )
            .is_ok()
        );
        assert!(
            plan(
                &small,
                &request(Filesystem::Ext4, "", Scope::Volume),
                Platform::Linux,
                &user()
            )
            .is_err(),
            "a blank drive has no volume"
        );
        assert!(
            plan(
                &small,
                &request(Filesystem::Apfs, "Mac", Scope::WholeDrive),
                Platform::Linux,
                &user()
            )
            .is_err(),
            "APFS is macOS only"
        );
        assert_eq!(Filesystem::Fat32.table_for(3 * TIB), TableKind::Gpt);
        assert_eq!(Filesystem::Ext4.table_for(GB), TableKind::Gpt);
    }

    #[test]
    fn macos_uses_diskutil() {
        let mut s = machine();
        for b in &mut s.blocks {
            b.device = PathBuf::from(b.device.to_string_lossy().replace("/dev/sd", "/dev/disk"));
        }
        let t = target(&s, "/blocks/sdr2", None).unwrap();
        let steps = plan(
            &t,
            &request(Filesystem::Apfs, "Backup", Scope::WholeDrive),
            Platform::MacOs,
            &user(),
        )
        .unwrap();
        assert_eq!(
            steps,
            vec![Step::Diskutil(
                ["eraseDisk", "APFS", "Backup", "GPT", "/dev/diskr"]
                    .map(String::from)
                    .to_vec()
            )]
        );
        assert_eq!(
            diskutil_args(Filesystem::Fat32, "STICK", "/dev/disk4s1", Scope::Volume),
            ["eraseVolume", "FAT32", "STICK", "/dev/disk4s1"]
        );
        assert_eq!(
            diskutil_args(Filesystem::Exfat, "", "/dev/disk4", Scope::WholeDrive),
            ["eraseDisk", "ExFAT", "Untitled", "MBR", "/dev/disk4"]
        );
        assert!(
            plan(
                &t,
                &request(Filesystem::Ext4, "x", Scope::Volume),
                Platform::MacOs,
                &user()
            )
            .is_err()
        );
        assert_eq!(
            Filesystem::for_platform(Platform::MacOs)[0],
            Filesystem::Apfs
        );
    }

    #[test]
    fn the_confirmation_says_what_goes() {
        let s = machine();
        let t = target(&s, "/blocks/sdr2", None).unwrap();
        let mut r = request(Filesystem::Exfat, "x", Scope::WholeDrive);
        r.quick = false;
        let lines = describe(&t, &r);
        assert!(lines[0].contains("Acme mac") && lines[0].contains("every partition"));
        assert!(lines[1].contains("MBR") && lines[1].contains("exFAT"));
        assert!(lines[2].contains("zeros"));
        let lines = describe(&t, &request(Filesystem::Zfs, "usb", Scope::Volume));
        assert!(lines[0].contains("/dev/sdr2") && lines[0].contains("Install macOS"));
        assert!(lines[1].contains("Eject it"));
    }
}
