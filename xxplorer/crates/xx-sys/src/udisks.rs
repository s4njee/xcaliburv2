//! udisks2 over D-Bus (plan §6.7): which drives and filesystems exist, which can be mounted,
//! unmounted, unlocked or ejected, and doing it. Mounting goes through udisks2 (and its polkit
//! rules) only; nothing here runs `mount` or touches block devices directly.
//!
//! The LUKS passphrase is passed straight to `Encrypted.Unlock` and never logged or stored.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use zbus::blocking::Connection;
use zbus::zvariant::{OwnedObjectPath, OwnedValue, Value};

use crate::mounts::{Media, MediaFacts, Volume, VolumeKind};

pub const BUS: &str = "org.freedesktop.UDisks2";
pub const ROOT: &str = "/org/freedesktop/UDisks2";
const BLOCK: &str = "org.freedesktop.UDisks2.Block";
const FILESYSTEM: &str = "org.freedesktop.UDisks2.Filesystem";
const ENCRYPTED: &str = "org.freedesktop.UDisks2.Encrypted";
const DRIVE: &str = "org.freedesktop.UDisks2.Drive";
const LOOP: &str = "org.freedesktop.UDisks2.Loop";
const PARTITION: &str = "org.freedesktop.UDisks2.Partition";

#[derive(Debug, Clone, Default, PartialEq)]
pub struct UBlock {
    pub path: String,
    pub device: PathBuf,
    pub label: String,
    pub hint_name: String,
    pub id_usage: String,
    pub id_type: String,
    /// `IdUUID`; a ZFS member's pool GUID.
    pub uuid: String,
    pub hint_ignore: bool,
    pub hint_system: bool,
    pub drive: Option<String>,
    pub crypto_backing: Option<String>,
    pub size: u64,
    /// `Some` when the block has a filesystem interface; the mount points (possibly none).
    pub mount_points: Option<Vec<PathBuf>>,
    /// `Some` for a LUKS container; inner `Some(path)` once unlocked.
    pub cleartext: Option<Option<String>>,
    /// A loop device: a disk image attached as a drive.
    pub loop_device: bool,
    /// The file behind a loop device.
    pub backing_file: PathBuf,
    /// Who attached it: 0 for the system's own (snap packages).
    pub loop_owner: u32,
    /// The block whose partition this is.
    pub partition_of: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct UDrive {
    pub path: String,
    pub removable: bool,
    pub media_removable: bool,
    pub ejectable: bool,
    pub can_power_off: bool,
    pub vendor: String,
    pub model: String,
    pub connection_bus: String,
    /// The medium in it: `thumb`, `flash_sd`, `optical_dvd`… (MAC-E3).
    pub media: String,
    pub optical: bool,
    /// A medium is in it (always, for a drive whose medium doesn't come out).
    pub media_available: bool,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Snapshot {
    pub blocks: Vec<UBlock>,
    pub drives: HashMap<String, UDrive>,
}

pub(crate) type Interfaces = HashMap<String, HashMap<String, OwnedValue>>;

pub(crate) fn prop<'a>(ifaces: &'a Interfaces, iface: &str, name: &str) -> Option<&'a OwnedValue> {
    ifaces.get(iface)?.get(name)
}

pub(crate) fn bool_prop(i: &Interfaces, iface: &str, name: &str) -> bool {
    prop(i, iface, name)
        .and_then(|v| bool::try_from(v).ok())
        .unwrap_or(false)
}

pub(crate) fn str_prop(i: &Interfaces, iface: &str, name: &str) -> String {
    prop(i, iface, name)
        .and_then(|v| v.try_clone().ok())
        .and_then(|v| String::try_from(v).ok())
        .unwrap_or_default()
}

pub(crate) fn path_prop(i: &Interfaces, iface: &str, name: &str) -> Option<String> {
    let p = prop(i, iface, name)?.try_clone().ok()?;
    let p = OwnedObjectPath::try_from(p).ok()?;
    (p.as_str() != "/").then(|| p.as_str().to_string())
}

/// udisks2 byte strings are NUL-terminated `ay`.
pub(crate) fn bytes_to_path(mut b: Vec<u8>) -> PathBuf {
    while b.last() == Some(&0) {
        b.pop();
    }
    PathBuf::from(crate::os_string(b))
}

/// Turn `GetManagedObjects` output into plain data.
pub fn snapshot_from(objects: HashMap<OwnedObjectPath, Interfaces>) -> Snapshot {
    let mut s = Snapshot::default();
    for (path, ifaces) in objects {
        let path = path.as_str().to_string();
        if ifaces.contains_key(DRIVE) {
            s.drives.insert(
                path.clone(),
                UDrive {
                    path: path.clone(),
                    removable: bool_prop(&ifaces, DRIVE, "Removable"),
                    media_removable: bool_prop(&ifaces, DRIVE, "MediaRemovable"),
                    ejectable: bool_prop(&ifaces, DRIVE, "Ejectable"),
                    can_power_off: bool_prop(&ifaces, DRIVE, "CanPowerOff"),
                    vendor: str_prop(&ifaces, DRIVE, "Vendor"),
                    model: str_prop(&ifaces, DRIVE, "Model"),
                    connection_bus: str_prop(&ifaces, DRIVE, "ConnectionBus"),
                    media: str_prop(&ifaces, DRIVE, "Media"),
                    optical: bool_prop(&ifaces, DRIVE, "Optical"),
                    media_available: bool_prop(&ifaces, DRIVE, "MediaAvailable"),
                },
            );
        }
        if !ifaces.contains_key(BLOCK) {
            continue;
        }
        let device = prop(&ifaces, BLOCK, "PreferredDevice")
            .or_else(|| prop(&ifaces, BLOCK, "Device"))
            .and_then(|v| v.try_clone().ok())
            .and_then(|v| Vec::<u8>::try_from(v).ok())
            .map(bytes_to_path)
            .unwrap_or_default();
        let mount_points = ifaces.get(FILESYSTEM).map(|fs| {
            fs.get("MountPoints")
                .and_then(|v| v.try_clone().ok())
                .and_then(|v| Vec::<Vec<u8>>::try_from(v).ok())
                .unwrap_or_default()
                .into_iter()
                .map(bytes_to_path)
                .collect()
        });
        let cleartext = ifaces
            .contains_key(ENCRYPTED)
            .then(|| path_prop(&ifaces, ENCRYPTED, "CleartextDevice"));
        s.blocks.push(UBlock {
            path,
            device,
            label: str_prop(&ifaces, BLOCK, "IdLabel"),
            hint_name: str_prop(&ifaces, BLOCK, "HintName"),
            id_usage: str_prop(&ifaces, BLOCK, "IdUsage"),
            id_type: str_prop(&ifaces, BLOCK, "IdType"),
            uuid: str_prop(&ifaces, BLOCK, "IdUUID"),
            hint_ignore: bool_prop(&ifaces, BLOCK, "HintIgnore"),
            hint_system: bool_prop(&ifaces, BLOCK, "HintSystem"),
            drive: path_prop(&ifaces, BLOCK, "Drive"),
            crypto_backing: path_prop(&ifaces, BLOCK, "CryptoBackingDevice"),
            size: prop(&ifaces, BLOCK, "Size")
                .and_then(|v| u64::try_from(v).ok())
                .unwrap_or(0),
            mount_points,
            cleartext,
            loop_device: ifaces.contains_key(LOOP),
            backing_file: prop(&ifaces, LOOP, "BackingFile")
                .and_then(|v| v.try_clone().ok())
                .and_then(|v| Vec::<u8>::try_from(v).ok())
                .map(bytes_to_path)
                .unwrap_or_default(),
            loop_owner: prop(&ifaces, LOOP, "SetupByUID")
                .and_then(|v| u32::try_from(v).ok())
                .unwrap_or(0),
            partition_of: path_prop(&ifaces, PARTITION, "Table"),
        });
    }
    s.blocks.sort_by(|a, b| a.path.cmp(&b.path));
    s
}

fn human(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["KB", "MB", "GB", "TB", "PB"];
    if bytes < 1000 {
        return format!("{bytes} B");
    }
    let mut v = bytes as f64 / 1000.;
    let mut u = 0;
    while v >= 1000. && u < UNITS.len() - 1 {
        v /= 1000.;
        u += 1;
    }
    format!("{v:.1} {}", UNITS[u])
}

impl UBlock {
    fn display_label(&self) -> String {
        if !self.label.is_empty() {
            self.label.clone()
        } else if !self.hint_name.is_empty() {
            self.hint_name.clone()
        } else {
            format!("{} Volume", human(self.size))
        }
    }
}

/// The drive a block lives on, following a cleartext device back to its LUKS container.
pub(crate) fn drive_of<'a>(s: &'a Snapshot, b: &UBlock) -> Option<&'a UDrive> {
    let drive = b.drive.clone().or_else(|| {
        let backing = b.crypto_backing.as_ref()?;
        s.blocks.iter().find(|x| &x.path == backing)?.drive.clone()
    })?;
    s.drives.get(&drive)
}

/// The loop device under a block (itself, or what its partition or unlocked container is on)
/// when a user attached it: a disk image (V9). The system's own, as snap packages, are none.
pub(crate) fn image_of<'a>(s: &'a Snapshot, b: &'a UBlock) -> Option<&'a UBlock> {
    let mut at = b;
    // Partition, container and what is inside: no real stack is deeper.
    for _ in 0..4 {
        if at.loop_device {
            return (at.loop_owner != 0).then_some(at);
        }
        let below = at.crypto_backing.as_ref().or(at.partition_of.as_ref())?;
        at = s.blocks.iter().find(|x| &x.path == below)?;
    }
    None
}

/// A drive the user plugs in and takes away: removable, removable media, or on USB.
pub(crate) fn is_removable(d: &UDrive) -> bool {
    d.removable || d.media_removable || d.connection_bus == "usb"
}

/// A removable drive udisks2 can power off or eject.
pub(crate) fn can_eject(d: &UDrive) -> bool {
    (d.ejectable || d.can_power_off) && is_removable(d)
}

/// What kind of drive a block is on (MAC-E3).
/// S32: drives waiting for a medium (an empty card reader, a disc drive with no disc), for
/// Settings' "Empty drives". Each is a row with nothing to mount; opening it says so.
pub fn empty_drives(s: &Snapshot) -> Vec<Volume> {
    let mut drives: Vec<&UDrive> = (s.drives.values())
        .filter(|d| d.media_removable && !d.media_available)
        .collect();
    drives.sort_by(|a, b| a.path.cmp(&b.path));
    drives
        .into_iter()
        .map(|d| {
            let media = media_of(Some(d), &UBlock::default());
            let name = format!("{} {}", d.vendor.trim(), d.model.trim());
            let label = match name.trim() {
                "" if media == Media::Disc => "Disc drive".to_owned(),
                "" => "Card reader".to_owned(),
                name => name.to_owned(),
            };
            Volume {
                id: format!("{EMPTY}{}", d.path),
                label,
                kind: VolumeKind::Local,
                mount_point: None,
                fs_type: String::new(),
                source: String::new(),
                usage: None,
                block: None,
                removable: true,
                can_unmount: false,
                can_eject: false,
                locked: false,
                drive: Some(d.path.clone()),
                image: false,
                media,
                read_only: false,
                uuid: None,
                pool: None,
            }
        })
        .collect()
}

/// How an [`empty_drives`] row's id starts.
const EMPTY: &str = "empty:";

/// Whether `v` is a drive with nothing in it ([`empty_drives`]).
pub fn is_empty_drive(v: &Volume) -> bool {
    v.id.starts_with(EMPTY)
}

pub(crate) fn media_of(drive: Option<&UDrive>, b: &UBlock) -> Media {
    Media::guess(&MediaFacts {
        bus: drive.map_or("", |d| &d.connection_bus),
        media: drive.map_or("", |d| &d.media),
        model: drive.map_or("", |d| &d.model),
        internal: !drive.is_some_and(is_removable),
        removable_media: drive.is_some_and(|d| d.media_removable),
        optical: drive.is_some_and(|d| d.optical),
        image: b.loop_device,
        backup: false,
    })
}

/// Enrich mounted volumes with udisks2 data and add the drives that can be mounted or
/// unlocked. System and ignored devices that aren't mounted stay hidden, as in Dolphin.
pub fn merge(mut volumes: Vec<Volume>, s: &Snapshot) -> Vec<Volume> {
    for b in &s.blocks {
        if b.hint_ignore {
            continue;
        }
        let drive = drive_of(s, b);
        let removable = drive.is_some_and(is_removable);
        // The partitions of an installer's ISO are parts of the filesystem that is all of it.
        if image_of(s, b).is_some_and(|i| i.path != b.path && i.mount_points.is_some()) {
            continue;
        }
        // An image is ejected like a drive, which takes every volume on it.
        let image = image_of(s, b);
        let can_eject = image.is_some() || drive.is_some_and(can_eject);
        let on = (drive.map(|d| &d.path)).or(image.map(|i| &i.path)).cloned();
        let media = media_of(drive, image.unwrap_or(b));
        let hidden = b.hint_system && !removable && image.is_none();
        let uuid = Some(b.uuid.clone()).filter(|uuid| !uuid.is_empty());
        match (&b.mount_points, &b.cleartext) {
            (Some(points), _) if !points.is_empty() => {
                for v in volumes.iter_mut() {
                    if v.mount_point.as_ref().is_some_and(|m| points.contains(m)) {
                        v.block = Some(b.path.clone());
                        v.removable = removable;
                        v.can_unmount = v.kind != VolumeKind::Root && (!hidden || v.can_unmount);
                        v.can_eject = can_eject;
                        v.drive.clone_from(&on);
                        v.image = image.is_some();
                        v.media = media;
                        v.uuid.clone_from(&uuid);
                        if !b.label.is_empty() && v.kind == VolumeKind::Local {
                            v.label = b.label.clone();
                        }
                    }
                }
            }
            (Some(_), _) if !hidden => volumes.push(Volume {
                id: b.path.clone(),
                label: b.display_label(),
                kind: VolumeKind::Local,
                mount_point: None,
                fs_type: b.id_type.clone(),
                source: b.device.to_string_lossy().into_owned(),
                usage: None,
                block: Some(b.path.clone()),
                removable,
                can_unmount: false,
                can_eject,
                locked: false,
                drive: on,
                image: image.is_some(),
                media,
                read_only: false,
                uuid: uuid.clone(),
                pool: None,
            }),
            (None, Some(None)) if !hidden => volumes.push(Volume {
                id: b.path.clone(),
                label: b.display_label(),
                kind: VolumeKind::Local,
                mount_point: None,
                fs_type: "crypto_LUKS".into(),
                source: b.device.to_string_lossy().into_owned(),
                usage: None,
                block: Some(b.path.clone()),
                removable,
                can_unmount: false,
                can_eject,
                locked: true,
                drive: on,
                image: image.is_some(),
                media,
                read_only: false,
                uuid: uuid.clone(),
                pool: None,
            }),
            _ => {}
        }
    }
    volumes
}

/// Calls into udisks2 on a connection (the system bus normally; a private one in tests).
pub struct UDisks {
    pub(crate) conn: Connection,
}

type Options<'a> = HashMap<&'a str, Value<'a>>;

impl UDisks {
    pub fn system() -> zbus::Result<Self> {
        Ok(Self {
            conn: Connection::system()?,
        })
    }

    pub fn with(conn: Connection) -> Self {
        Self { conn }
    }

    pub fn snapshot(&self) -> zbus::Result<Snapshot> {
        let reply = self.conn.call_method(
            Some(BUS),
            ROOT,
            Some("org.freedesktop.DBus.ObjectManager"),
            "GetManagedObjects",
            &(),
        )?;
        Ok(snapshot_from(reply.body().deserialize()?))
    }

    /// Mount a filesystem block; returns where udisks2 mounted it.
    pub fn mount(&self, block: &str) -> zbus::Result<PathBuf> {
        self.mount_with(block, Options::new())
    }

    /// The same, but fail sooner than ask for a password: nobody asked for this mount just now.
    pub fn mount_quietly(&self, block: &str) -> zbus::Result<PathBuf> {
        let quietly = Options::from([("auth.no_user_interaction", Value::from(true))]);
        self.mount_with(block, quietly)
    }

    fn mount_with(&self, block: &str, options: Options) -> zbus::Result<PathBuf> {
        let reply =
            self.conn
                .call_method(Some(BUS), block, Some(FILESYSTEM), "Mount", &(options,))?;
        Ok(PathBuf::from(reply.body().deserialize::<String>()?))
    }

    pub fn unmount(&self, block: &str) -> zbus::Result<()> {
        self.conn.call_method(
            Some(BUS),
            block,
            Some(FILESYSTEM),
            "Unmount",
            &(Options::new(),),
        )?;
        Ok(())
    }

    /// Lock an unlocked LUKS container.
    pub fn lock(&self, block: &str) -> zbus::Result<()> {
        self.conn.call_method(
            Some(BUS),
            block,
            Some(ENCRYPTED),
            "Lock",
            &(Options::new(),),
        )?;
        Ok(())
    }

    /// Set a filesystem's label (udisks2 runs fatlabel, e2label, xfs_io, … as the type needs).
    /// polkit allows it without a password on removable drives; an internal one may ask.
    pub fn set_label(&self, block: &str, label: &str) -> zbus::Result<()> {
        self.conn.call_method(
            Some(BUS),
            block,
            Some(FILESYSTEM),
            "SetLabel",
            &(label, Options::new()),
        )?;
        Ok(())
    }

    /// Rename's whole job: set the label, and where the tool refuses a mounted filesystem
    /// (exfatlabel, ntfslabel), unmount, set it and mount again. Returns the new mount point
    /// when it remounted (it follows the label).
    pub fn relabel(
        &self,
        block: &str,
        label: &str,
        mounted: bool,
    ) -> zbus::Result<Option<PathBuf>> {
        match self.set_label(block, label) {
            Ok(()) => Ok(None),
            Err(e) if mounted && refused_while_mounted(&e) => {
                self.unmount(block)?;
                let set = self.set_label(block, label);
                let at = self.mount(block);
                set?;
                Ok(Some(at?))
            }
            Err(e) => Err(e),
        }
    }

    /// Unlock a LUKS container and mount what's inside. The passphrase goes only to udisks2.
    pub fn unlock_and_mount(&self, block: &str, passphrase: &str) -> zbus::Result<PathBuf> {
        let reply = self.conn.call_method(
            Some(BUS),
            block,
            Some(ENCRYPTED),
            "Unlock",
            &(passphrase, Options::new()),
        )?;
        let cleartext: OwnedObjectPath = reply.body().deserialize()?;
        self.mount(cleartext.as_str())
    }

    /// Unmount every filesystem on the drive (locking LUKS containers it holds), then power it
    /// off, or eject the medium for drives that can't power off.
    pub fn eject(&self, block: &str) -> zbus::Result<()> {
        let s = self.snapshot()?;
        let Some(b) = s.blocks.iter().find(|b| b.path == block) else {
            return Err(zbus::Error::Failure("No such device".into()));
        };
        if let Some(image) = image_of(&s, b) {
            return self.detach(&s, &image.path);
        }
        let Some(drive) = drive_of(&s, b).cloned() else {
            return Err(zbus::Error::Failure("Not a removable drive".into()));
        };
        let on_drive = |x: &UBlock| drive_of(&s, x).is_some_and(|d| d.path == drive.path);
        for x in s.blocks.iter().filter(|x| on_drive(x)) {
            if x.mount_points.as_ref().is_some_and(|m| !m.is_empty()) {
                self.unmount(&x.path)?;
            }
        }
        for x in s.blocks.iter().filter(|x| on_drive(x)) {
            if let Some(Some(_)) = x.cleartext {
                self.lock(&x.path)?;
            }
        }
        let method = if drive.can_power_off {
            "PowerOff"
        } else {
            "Eject"
        };
        self.conn.call_method(
            Some(BUS),
            drive.path.as_str(),
            Some(DRIVE),
            method,
            &(Options::new(),),
        )?;
        Ok(())
    }
}

/// What attaching an image gave.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Attached {
    /// Where its filesystems are mounted.
    pub folders: Vec<PathBuf>,
    /// It holds an encrypted volume, still locked.
    pub locked: bool,
}

/// How long the kernel and udev may take to list what is on an image.
const SETTLE: Duration = Duration::from_secs(5);
/// Between two looks at it.
const LOOK: Duration = Duration::from_millis(150);

impl UDisks {
    /// Attach a disk image read-only and mount what is on it (V9). udisks2 lets whoever is at
    /// the computer do that without a password. An image that is attached already is not
    /// attached twice, and one with nothing to open is let go again.
    pub fn attach_image(&self, image: &Path) -> zbus::Result<Attached> {
        let failed = |e: std::io::Error| zbus::Error::Failure(e.to_string());
        let image = image.canonicalize().map_err(failed)?;
        let s = self.snapshot()?;
        let there = (s.blocks.iter()).find(|b| b.loop_owner != 0 && b.backing_file == image);
        let (device, new) = match there {
            Some(b) => (b.path.clone(), false),
            None => (self.loop_setup(&image).map_err(failed)??, true),
        };
        let result = self.mount_image(&device);
        let empty = (result.as_ref()).map_or(true, |a| a.folders.is_empty() && !a.locked);
        if new && empty {
            let _ = self.snapshot().and_then(|s| self.detach(&s, &device));
        }
        match result {
            Ok(_) if empty => Err(zbus::Error::Failure(
                "It has nothing on it that this computer can open".into(),
            )),
            other => other,
        }
    }

    #[cfg(windows)]
    fn loop_setup(&self, _image: &Path) -> std::io::Result<zbus::Result<String>> {
        Err(std::io::ErrorKind::Unsupported.into())
    }

    #[cfg(unix)]
    fn loop_setup(&self, image: &Path) -> std::io::Result<zbus::Result<String>> {
        let file =
            zbus::zvariant::OwnedFd::from(std::os::fd::OwnedFd::from(std::fs::File::open(image)?));
        let mut options = Options::new();
        options.insert("read-only", Value::from(true));
        let manager = format!("{ROOT}/Manager");
        let reply = self.conn.call_method(
            Some(BUS),
            manager.as_str(),
            Some("org.freedesktop.UDisks2.Manager"),
            "LoopSetup",
            &(file, options),
        );
        Ok(reply.and_then(|reply| {
            let device: OwnedObjectPath = reply.body().deserialize()?;
            Ok(device.to_string())
        }))
    }

    /// Mount everything on the image attached as `device`.
    fn mount_image(&self, device: &str) -> zbus::Result<Attached> {
        let end = Instant::now() + SETTLE;
        let mut before = Vec::new();
        let volumes = loop {
            let s = self.snapshot()?;
            // An installer's ISO is a filesystem and has partitions as well: the filesystem is
            // the whole of it.
            let whole = s.blocks.iter().find(|b| b.path == device);
            let found: Vec<UBlock> = match whole {
                Some(b) if b.mount_points.is_some() || b.cleartext.is_some() => vec![b.clone()],
                _ => (s.blocks.iter())
                    .filter(|b| b.partition_of.as_deref() == Some(device) && !b.hint_ignore)
                    .cloned()
                    .collect(),
            };
            // Partitions arrive one by one, and are read after that.
            let done = !found.is_empty()
                && found == before
                && found
                    .iter()
                    .any(|b| b.mount_points.is_some() || b.cleartext.is_some());
            if done || Instant::now() >= end {
                break found;
            }
            before = found;
            std::thread::sleep(LOOK);
        };
        let mut attached = Attached::default();
        let mut refused = None;
        for b in volumes {
            attached.locked |= b.cleartext == Some(None);
            let Some(points) = b.mount_points else {
                continue;
            };
            if let Some(at) = points.first() {
                attached.folders.push(at.clone());
                continue;
            }
            match self.mount(&b.path) {
                Ok(at) => attached.folders.push(at),
                // The desktop may have been quicker.
                Err(e) => match self.mounted_at(&b.path) {
                    Some(at) => attached.folders.push(at),
                    None => refused = refused.or(Some(e)),
                },
            }
        }
        match refused {
            Some(e) if attached == Attached::default() => Err(e),
            _ => Ok(attached),
        }
    }

    fn mounted_at(&self, block: &str) -> Option<PathBuf> {
        let blocks = self.snapshot().ok()?.blocks;
        let block = blocks.into_iter().find(|b| b.path == block)?;
        block.mount_points?.into_iter().next()
    }

    /// Unmount and lock everything on the image attached as `device`, and let go of it.
    fn detach(&self, s: &Snapshot, device: &str) -> zbus::Result<()> {
        let on = |b: &&UBlock| image_of(s, b).is_some_and(|image| image.path == device);
        for b in s.blocks.iter().filter(on) {
            if b.mount_points.as_ref().is_some_and(|m| !m.is_empty()) {
                self.unmount(&b.path)?;
            }
        }
        for b in s.blocks.iter().filter(on) {
            if let Some(Some(_)) = b.cleartext {
                self.lock(&b.path)?;
            }
        }
        let gone =
            self.conn
                .call_method(Some(BUS), device, Some(LOOP), "Delete", &(Options::new(),));
        match gone {
            Ok(_) => Ok(()),
            // Attached by another program, to go with its last mount.
            Err(_)
                if !(self.snapshot()?.blocks.iter())
                    .any(|b| b.path == device && !b.backing_file.as_os_str().is_empty()) =>
            {
                Ok(())
            }
            Err(e) => Err(e),
        }
    }
}

/// Whether a label tool refused because the filesystem is mounted.
pub fn refused_while_mounted(err: &zbus::Error) -> bool {
    match err {
        zbus::Error::MethodError(_, Some(msg), _) => {
            msg.contains("Device or resource busy") || msg.contains("is mounted")
        }
        _ => false,
    }
}

/// Whether an error is udisks2's "target is busy".
pub fn is_busy(err: &zbus::Error) -> bool {
    match err {
        zbus::Error::MethodError(name, msg, _) => {
            name.as_str().ends_with(".DeviceBusy")
                || msg.as_deref().is_some_and(|m| m.contains("target is busy"))
        }
        _ => false,
    }
}

/// Processes with a working directory or open file under `mount_point`, as far as /proc
/// permissions allow: (pid, command name).
pub fn busy_processes(mount_point: &Path) -> Vec<(u32, String)> {
    busy_processes_in(Path::new("/proc"), mount_point)
}

pub fn busy_processes_in(proc_root: &Path, mount_point: &Path) -> Vec<(u32, String)> {
    let mut out = Vec::new();
    let Ok(rd) = std::fs::read_dir(proc_root) else {
        return out;
    };
    for e in rd.flatten() {
        let Some(pid) = e.file_name().to_str().and_then(|s| s.parse::<u32>().ok()) else {
            continue;
        };
        let dir = e.path();
        let under =
            |link: PathBuf| std::fs::read_link(link).is_ok_and(|t| t.starts_with(mount_point));
        let mut hit = under(dir.join("cwd"));
        if !hit && let Ok(fds) = std::fs::read_dir(dir.join("fd")) {
            hit = fds.flatten().any(|fd| under(fd.path()));
        }
        if hit {
            let name = std::fs::read_to_string(dir.join("comm"))
                .map(|s| s.trim().to_string())
                .unwrap_or_default();
            out.push((pid, name));
        }
    }
    out.sort();
    out
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::mounts::{parse_mountinfo, volumes_from_mounts};

    /// S32: an empty card reader and an empty disc drive are rows that say what they are; a
    /// drive with its medium in, or one whose medium doesn't come out, isn't.
    #[test]
    fn empty_drives_are_those_waiting_for_a_medium() {
        let mut s = Snapshot::default();
        for (path, model, optical, removable_media, available) in [
            ("/drives/reader", "SD/MMC Card Reader", false, true, false),
            ("/drives/dvd", "", true, true, false),
            ("/drives/full", "SD/MMC Card Reader", false, true, true),
            ("/drives/ssd", "Samsung SSD", false, false, false),
        ] {
            s.drives.insert(
                path.into(),
                UDrive {
                    path: path.into(),
                    model: model.into(),
                    optical,
                    media_removable: removable_media,
                    media_available: available,
                    connection_bus: "usb".into(),
                    ..Default::default()
                },
            );
        }
        let empty = empty_drives(&s);
        let rows: Vec<(&str, &str, Media)> = (empty.iter())
            .map(|v| (v.id.as_str(), v.label.as_str(), v.media))
            .collect();
        assert_eq!(
            rows,
            [
                ("empty:/drives/dvd", "Disc drive", Media::Disc),
                ("empty:/drives/reader", "SD/MMC Card Reader", Media::Card),
            ]
        );
        assert!(empty.iter().all(|v| is_empty_drive(v)
            && v.mount_point.is_none()
            && v.block.is_none()
            && !v.can_eject));
    }

    fn snap() -> Snapshot {
        let drive = |path: &str, removable: bool, bus: &str| UDrive {
            path: path.into(),
            removable,
            can_power_off: removable,
            connection_bus: bus.into(),
            ..Default::default()
        };
        let mut drives = HashMap::new();
        drives.insert("/d/usb".into(), drive("/d/usb", true, "usb"));
        drives.insert("/d/nvme".into(), drive("/d/nvme", false, ""));
        let block = |path: &str, drive: &str| UBlock {
            path: path.into(),
            drive: Some(drive.into()),
            id_usage: "filesystem".into(),
            size: 16_000_000_000,
            ..Default::default()
        };
        Snapshot {
            drives,
            blocks: vec![
                // Mounted stick.
                UBlock {
                    label: "STICK".into(),
                    mount_points: Some(vec!["/run/media/me/STICK".into()]),
                    ..block("/b/sdb1", "/d/usb")
                },
                // Unmounted partition on the same stick.
                UBlock {
                    mount_points: Some(vec![]),
                    ..block("/b/sdb2", "/d/usb")
                },
                // Internal system partitions: root (mounted) and an unmounted one (hidden).
                UBlock {
                    hint_system: true,
                    mount_points: Some(vec!["/".into()]),
                    ..block("/b/nvme0n1p2", "/d/nvme")
                },
                UBlock {
                    hint_system: true,
                    mount_points: Some(vec![]),
                    ..block("/b/nvme0n1p3", "/d/nvme")
                },
                // A locked LUKS container on the stick.
                UBlock {
                    label: "secret".into(),
                    id_usage: "crypto".into(),
                    cleartext: Some(None),
                    ..block("/b/sdb3", "/d/usb")
                },
                // Ignored (e.g. a recovery partition).
                UBlock {
                    hint_ignore: true,
                    mount_points: Some(vec![]),
                    ..block("/b/sdb4", "/d/usb")
                },
            ],
        }
    }

    #[test]
    fn merge_adds_mountable_and_locked_and_enriches_mounted() {
        let mounts = parse_mountinfo(
            b"1 0 0:1 / / rw - btrfs /dev/nvme0n1p2 rw\n\
              2 1 8:17 / /run/media/me/STICK rw - vfat /dev/sdb1 rw\n",
        );
        let v = merge(volumes_from_mounts(&mounts, "me", None, &[], &[]), &snap());
        let summary: Vec<(String, bool, bool, bool, bool)> = v
            .iter()
            .map(|v| {
                (
                    v.label.clone(),
                    v.mount_point.is_some(),
                    v.can_unmount,
                    v.can_eject,
                    v.locked,
                )
            })
            .collect();
        assert_eq!(
            summary,
            [
                ("Root".into(), true, false, false, false),
                ("STICK".into(), true, true, true, false),
                ("16.0 GB Volume".into(), false, false, true, false),
                ("secret".into(), false, false, true, true),
            ]
        );
        assert_eq!(v[1].block.as_deref(), Some("/b/sdb1"));
    }

    #[test]
    fn busy_scan_finds_cwd_and_open_files() {
        let d = tempfile::tempdir().unwrap();
        let proc_root = d.path().join("proc");
        let mount = d.path().join("mnt");
        std::fs::create_dir_all(&mount).unwrap();
        let mk = |pid: &str, comm: &str, cwd: &Path, fds: &[&Path]| {
            let p = proc_root.join(pid);
            std::fs::create_dir_all(p.join("fd")).unwrap();
            std::fs::write(p.join("comm"), format!("{comm}\n")).unwrap();
            std::os::unix::fs::symlink(cwd, p.join("cwd")).unwrap();
            for (i, f) in fds.iter().enumerate() {
                std::os::unix::fs::symlink(f, p.join("fd").join(i.to_string())).unwrap();
            }
        };
        mk("10", "bash", &mount, &[]);
        mk("20", "vlc", Path::new("/home"), &[&mount.join("film.mkv")]);
        mk("30", "idle", Path::new("/"), &[Path::new("/dev/null")]);
        std::fs::create_dir_all(proc_root.join("self")).unwrap();
        assert_eq!(
            busy_processes_in(&proc_root, &mount),
            [(10, "bash".to_string()), (20, "vlc".to_string())]
        );
    }

    #[test]
    fn label_tools_refusing_a_mounted_filesystem_are_recognised() {
        let err = |msg: &str| {
            zbus::Error::MethodError(
                zbus::names::OwnedErrorName::try_from("org.freedesktop.UDisks2.Error.Failed")
                    .unwrap(),
                Some(msg.into()),
                zbus::message::Message::method_call("/", "x")
                    .unwrap()
                    .build(&())
                    .unwrap(),
            )
        };
        assert!(refused_while_mounted(&err(
            "Process reported exit code 1: exfatprogs version : 1.4.4\n\
             open failed : /dev/sdr1, Device or resource busy"
        )));
        assert!(refused_while_mounted(&err(
            "ntfslabel: /dev/sdb1 is mounted"
        )));
        assert!(!refused_while_mounted(&err(
            "Not authorized to perform operation"
        )));
    }

    #[test]
    fn busy_errors_are_recognised() {
        let err = zbus::Error::Failure("x".into());
        assert!(!is_busy(&err));
    }
}
