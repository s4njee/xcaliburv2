//! The Mac's disks as `diskutil` describes them (MAC-D5): the [`format::Snapshot`] that Format
//! checks, read from `diskutil list -plist`, `diskutil apfs list -plist` and `diskutil info
//! -plist`, with Disk Arbitration's device paths, `hdiutil info` for disk images and `tmutil` for
//! Time Machine disks.
//!
//! An APFS volume lives in a container on a partition (its physical store), so a volume is
//! given as that partition's inner block, the way a LUKS cleartext device is on Linux: a click
//! on it formats the partition, and with it every volume in the container. Volumes with a
//! system role, and those mounted under `/System/Volumes`, mark the startup disk; the role
//! `Backup`, a `Backups.backupdb` folder or a `tmutil` destination mark a Time Machine disk.
//!
//! Building the snapshot is plain data and tested everywhere; reading and erasing run on a Mac.

use std::collections::HashMap;
use std::path::PathBuf;

use plist::{Dictionary, Value};

use crate::format::{Block, Drive, Snapshot};

/// What [`snapshot`] is built from.
#[derive(Debug, Default)]
pub struct Inputs {
    /// `diskutil list -plist`.
    pub list: Option<Value>,
    /// `diskutil apfs list -plist`.
    pub apfs: Option<Value>,
    /// `diskutil info -plist` of each whole disk that isn't an APFS container.
    pub infos: HashMap<String, Value>,
    /// Disk Arbitration's device path for each whole disk: the same while it stays plugged in.
    pub devices: HashMap<String, String>,
    /// The image file of each attached disk image, by its whole disk.
    pub images: HashMap<String, PathBuf>,
    /// Mount points of Time Machine disks (`tmutil destinationinfo`, `Backups.backupdb`).
    pub time_machine: Vec<PathBuf>,
}

/// APFS roles of the volumes that make up a macOS installation.
const SYSTEM_ROLES: [&str; 8] = [
    "System", "Data", "Preboot", "Recovery", "VM", "Update", "Hardware", "xART",
];

fn dict(value: &Value) -> Option<&Dictionary> {
    value.as_dictionary()
}

fn text(d: &Dictionary, key: &str) -> String {
    d.get(key)
        .and_then(Value::as_string)
        .unwrap_or_default()
        .to_owned()
}

fn number(d: &Dictionary, key: &str) -> u64 {
    d.get(key)
        .and_then(Value::as_unsigned_integer)
        .unwrap_or_default()
}

fn yes(d: &Dictionary, key: &str) -> bool {
    d.get(key).and_then(Value::as_boolean).unwrap_or(false)
}

fn array<'a>(d: &'a Dictionary, key: &str) -> impl Iterator<Item = &'a Dictionary> {
    d.get(key)
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(dict)
}

/// A partition type as the filesystem names Format shows.
fn fs_of_content(content: &str) -> String {
    match content {
        "Apple_APFS" | "41504653-0000-11AA-AA11-00306543ECAC" => "apfs".into(),
        "Apple_HFS" | "Apple_HFSX" => "hfs".into(),
        "DOS_FAT_32" | "Windows_FAT_32" | "DOS_FAT_16" | "Windows_FAT_16" => "vfat".into(),
        "Windows_NTFS" => "ntfs".into(),
        "EFI" => "efi".into(),
        other => other.to_owned(),
    }
}

/// `diskutil`'s bus names as Format's (`usb`, `sdio`), others in lower case.
fn bus(protocol: &str) -> String {
    match protocol {
        "USB" => "usb".into(),
        "Secure Digital" => "sdio".into(),
        "Disk Image" => "image".into(),
        other => other.to_lowercase(),
    }
}

/// The disks Format may consider, as plain data.
pub fn snapshot(inputs: &Inputs) -> Snapshot {
    let mut s = Snapshot::default();
    let Some(list) = inputs.list.as_ref().and_then(dict) else {
        return s;
    };
    // Each APFS container: its volumes and their roles.
    let mut roles: HashMap<String, Vec<String>> = HashMap::new();
    if let Some(apfs) = inputs.apfs.as_ref().and_then(dict) {
        for container in array(apfs, "Containers") {
            for volume in array(container, "Volumes") {
                let found = volume
                    .get("Roles")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_string)
                    .map(str::to_owned)
                    .collect();
                roles.insert(text(volume, "DeviceIdentifier"), found);
            }
        }
    }
    let entries: Vec<&Dictionary> = array(list, "AllDisksAndPartitions").collect();
    // The drive each partition is on, for the containers below.
    let mut drive_of: HashMap<String, String> = HashMap::new();
    for entry in entries
        .iter()
        .filter(|e| !e.contains_key("APFSPhysicalStores"))
    {
        let id = text(entry, "DeviceIdentifier");
        let info = inputs.infos.get(&id).and_then(dict);
        let info_yes = |key: &str| info.is_some_and(|i| yes(i, key));
        let object = inputs
            .devices
            .get(&id)
            .cloned()
            .unwrap_or_else(|| id.clone());
        let partitions: Vec<&Dictionary> = array(entry, "Partitions").collect();
        let content = text(entry, "Content");
        let internal = info_yes("Internal");
        let image = inputs.images.get(&id).cloned();
        s.drives.push(Drive {
            object: object.clone(),
            vendor: String::new(),
            model: info.map(|i| text(i, "MediaName")).unwrap_or_default(),
            serial: String::new(),
            // Partition UUIDs are made new by every format: another stick in the same port
            // doesn't pass for this one.
            wwn: partitions
                .iter()
                .map(|p| text(p, "DiskUUID"))
                .collect::<Vec<_>>()
                .join(","),
            size: number(entry, "Size"),
            removable: !internal
                && (info_yes("Removable")
                    || info_yes("RemovableMedia")
                    || info_yes("Ejectable")
                    || info_yes("RemovableMediaOrExternalDevice")),
            media_removable: !internal && info_yes("RemovableMedia"),
            bus: info
                .map(|i| bus(&text(i, "BusProtocol")))
                .unwrap_or_default(),
        });
        let table = match content.as_str() {
            "GUID_partition_scheme" => Some("gpt".to_owned()),
            "FDisk_partition_scheme" => Some("dos".to_owned()),
            _ => None,
        };
        let mount = |d: &Dictionary| -> Vec<PathBuf> {
            let at = text(d, "MountPoint");
            if at.is_empty() {
                Vec::new()
            } else {
                vec![PathBuf::from(at)]
            }
        };
        let tm = |mounts: &[PathBuf]| mounts.iter().any(|m| inputs.time_machine.contains(m));
        let whole_mounts = if partitions.is_empty() {
            mount(entry)
        } else {
            Vec::new()
        };
        s.blocks.push(Block {
            object: id.clone(),
            device: PathBuf::from(format!("/dev/{id}")),
            size: number(entry, "Size"),
            label: if partitions.is_empty() {
                text(entry, "VolumeName")
            } else {
                String::new()
            },
            fs_type: if table.is_none() {
                fs_of_content(&content)
            } else {
                String::new()
            },
            time_machine: tm(&whole_mounts),
            mount_points: whole_mounts,
            hint_system: internal && yes(entry, "OSInternal"),
            read_only: info.is_some_and(|i| !yes(i, "WritableMedia")),
            drive: Some(object.clone()),
            table,
            loop_file: image,
            ..Block::default()
        });
        drive_of.insert(id.clone(), object.clone());
        for part in partitions {
            let part_id = text(part, "DeviceIdentifier");
            let mounts = mount(part);
            s.blocks.push(Block {
                object: part_id.clone(),
                device: PathBuf::from(format!("/dev/{part_id}")),
                size: number(part, "Size"),
                label: text(part, "VolumeName"),
                fs_type: fs_of_content(&text(part, "Content")),
                time_machine: tm(&mounts),
                mount_points: mounts,
                drive: Some(object.clone()),
                partition_of: Some(id.clone()),
                ..Block::default()
            });
            drive_of.insert(part_id, object.clone());
        }
    }
    // APFS volumes, inside the partition that holds their container.
    for container in entries
        .iter()
        .filter(|e| e.contains_key("APFSPhysicalStores"))
    {
        let Some(store) = array(container, "APFSPhysicalStores")
            .map(|store| text(store, "DeviceIdentifier"))
            .next()
        else {
            continue;
        };
        let drive = drive_of.get(&store).cloned();
        for volume in array(container, "APFSVolumes") {
            let id = text(volume, "DeviceIdentifier");
            let at = text(volume, "MountPoint");
            let mounts: Vec<PathBuf> = if at.is_empty() {
                Vec::new()
            } else {
                vec![PathBuf::from(at)]
            };
            let volume_roles = roles.get(&id).map(Vec::as_slice).unwrap_or_default();
            s.blocks.push(Block {
                object: id.clone(),
                device: PathBuf::from(format!("/dev/{id}")),
                size: number(volume, "CapacityInUse"),
                label: text(volume, "VolumeName"),
                fs_type: "apfs".into(),
                time_machine: volume_roles.iter().any(|role| role == "Backup")
                    || mounts.iter().any(|m| inputs.time_machine.contains(m)),
                // Judged by its mount point too: an external disk with macOS on it may be
                // formatted unless the Mac started from it.
                hint_system: volume_roles
                    .iter()
                    .any(|role| SYSTEM_ROLES.contains(&role.as_str()))
                    && mounts
                        .iter()
                        .any(|m| m.starts_with("/System/Volumes") || m == "/"),
                mount_points: mounts,
                drive: drive.clone(),
                crypto_backing: Some(store.clone()),
                ..Block::default()
            });
        }
    }
    s.blocks.sort_by(|a, b| a.object.cmp(&b.object));
    s.drives.sort_by(|a, b| a.object.cmp(&b.object));
    s
}

/// The whole disk of each attached image (`hdiutil info -plist`) and its file.
pub fn images(plist: &Value) -> HashMap<String, PathBuf> {
    let mut out = HashMap::new();
    let Some(root) = dict(plist) else {
        return out;
    };
    for image in array(root, "images") {
        let path = text(image, "image-path");
        let whole = array(image, "system-entities")
            .map(|entity| text(entity, "dev-entry"))
            .filter_map(|dev| dev.strip_prefix("/dev/").map(str::to_owned))
            .find(|id| !id.trim_start_matches("disk").contains('s'));
        if let Some(whole) = whole
            && !path.is_empty()
        {
            out.insert(whole, PathBuf::from(path));
        }
    }
    out
}

/// Mount points of Time Machine destinations (`tmutil destinationinfo -X`).
pub fn destinations(plist: &Value) -> Vec<PathBuf> {
    dict(plist)
        .into_iter()
        .flat_map(|root| array(root, "Destinations"))
        .map(|d| text(d, "MountPoint"))
        .filter(|m| !m.is_empty())
        .map(PathBuf::from)
        .collect()
}

/// Which of the `mounted` volumes are Time Machine disks: this Mac's backup destinations, and
/// older disks by their `Backups.backupdb` folder.
#[cfg(target_os = "macos")]
pub fn time_machine_disks(mounted: &[PathBuf]) -> Vec<PathBuf> {
    let mut found = read_plist("/usr/bin/tmutil", &["destinationinfo", "-X"])
        .map(|info| destinations(&info))
        .unwrap_or_default();
    for at in mounted {
        if !found.contains(at) && at.join("Backups.backupdb").is_dir() {
            found.push(at.clone());
        }
    }
    found
}

#[cfg(target_os = "macos")]
fn read_plist(program: &str, args: &[&str]) -> Option<Value> {
    let output = std::process::Command::new(program)
        .args(args)
        .env("LC_ALL", "en_US.UTF-8")
        .stdin(std::process::Stdio::null())
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    Value::from_reader(std::io::Cursor::new(output.stdout)).ok()
}

/// Every disk, read now.
#[cfg(target_os = "macos")]
pub fn read_snapshot() -> Result<Snapshot, String> {
    let list = read_plist("/usr/sbin/diskutil", &["list", "-plist"])
        .ok_or("diskutil couldn't list the disks")?;
    let mut inputs = Inputs {
        apfs: read_plist("/usr/sbin/diskutil", &["apfs", "list", "-plist"]),
        ..Inputs::default()
    };
    let wholes: Vec<String> = dict(&list)
        .into_iter()
        .flat_map(|root| array(root, "AllDisksAndPartitions"))
        .filter(|entry| !entry.contains_key("APFSPhysicalStores"))
        .map(|entry| text(entry, "DeviceIdentifier"))
        .collect();
    for id in &wholes {
        if let Some(info) = read_plist("/usr/sbin/diskutil", &["info", "-plist", id]) {
            inputs.infos.insert(id.clone(), info);
        }
    }
    for disk in crate::drives::disks() {
        if let Some(device) = disk.device {
            inputs.devices.insert(disk.id, device);
        }
    }
    if let Some(info) = read_plist("/usr/bin/hdiutil", &["info", "-plist"]) {
        inputs.images = images(&info);
    }
    let mounted = dict(&list)
        .into_iter()
        .flat_map(|root| array(root, "AllDisksAndPartitions"))
        .flat_map(|entry| {
            std::iter::once(entry)
                .chain(array(entry, "Partitions"))
                .chain(array(entry, "APFSVolumes"))
        })
        .map(|d| text(d, "MountPoint"))
        .filter(|m| !m.is_empty())
        .map(PathBuf::from)
        .collect::<Vec<_>>();
    inputs.time_machine = time_machine_disks(&mounted);
    inputs.list = Some(list);
    Ok(snapshot(&inputs))
}

/// Carry out a format's steps (`diskutil eraseDisk` or `eraseVolume`). Where the new volume is
/// mounted, if it is.
#[cfg(target_os = "macos")]
pub fn run(steps: &[crate::format::Step]) -> Result<Option<PathBuf>, String> {
    let mut name = None;
    for step in steps {
        let crate::format::Step::Diskutil(args) = step else {
            return Err("That step isn't done on a Mac".into());
        };
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        crate::drives::diskutil_run(&args, None).map_err(|e| e.to_string())?;
        // eraseDisk FS NAME …, eraseVolume FS NAME …, apfs deleteContainer DEVICE FS NAME 0.
        let at = if args.first() == Some(&"apfs") { 4 } else { 2 };
        name = args.get(at).map(|n| (*n).to_owned());
    }
    Ok(name.and_then(|name| {
        crate::drives::disks()
            .into_iter()
            .filter(|disk| disk.name.as_deref() == Some(name.as_str()))
            .find_map(|disk| disk.mount_point)
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::format::{Refusal, Scope, target};

    fn plist(xml: &str) -> Value {
        Value::from_reader(std::io::Cursor::new(xml.as_bytes())).unwrap()
    }

    /// The MacBook's internal disk, a USB stick with an APFS container and an exFAT
    /// partition, and a disk image; trimmed from the real output.
    fn inputs() -> Inputs {
        let list = plist(
            r#"<plist version="1.0"><dict><key>AllDisksAndPartitions</key><array>
<dict><key>DeviceIdentifier</key><string>disk0</string><key>Content</key><string>GUID_partition_scheme</string>
 <key>Size</key><integer>4002222325760</integer><key>OSInternal</key><false/><key>Partitions</key><array>
 <dict><key>DeviceIdentifier</key><string>disk0s2</string><key>Content</key><string>Apple_APFS</string><key>Size</key><integer>3996329328640</integer><key>DiskUUID</key><string>FE52</string></dict>
 </array></dict>
<dict><key>DeviceIdentifier</key><string>disk3</string><key>Content</key><string>Apple_APFS_Container</string>
 <key>APFSPhysicalStores</key><array><dict><key>DeviceIdentifier</key><string>disk0s2</string></dict></array>
 <key>APFSVolumes</key><array>
 <dict><key>DeviceIdentifier</key><string>disk3s1</string><key>VolumeName</key><string>Macintosh HD</string></dict>
 <dict><key>DeviceIdentifier</key><string>disk3s5</string><key>VolumeName</key><string>Macintosh HD - Data</string><key>MountPoint</key><string>/System/Volumes/Data</string></dict>
 </array></dict>
<dict><key>DeviceIdentifier</key><string>disk4</string><key>Content</key><string>GUID_partition_scheme</string>
 <key>Size</key><integer>64000000000</integer><key>Partitions</key><array>
 <dict><key>DeviceIdentifier</key><string>disk4s1</string><key>Content</key><string>EFI</string><key>Size</key><integer>209715200</integer><key>DiskUUID</key><string>AAAA</string></dict>
 <dict><key>DeviceIdentifier</key><string>disk4s2</string><key>Content</key><string>Apple_APFS</string><key>Size</key><integer>40000000000</integer><key>DiskUUID</key><string>BBBB</string></dict>
 <dict><key>DeviceIdentifier</key><string>disk4s3</string><key>Content</key><string>Microsoft Basic Data</string><key>Size</key><integer>23000000000</integer><key>VolumeName</key><string>SWAP</string><key>MountPoint</key><string>/Volumes/SWAP</string><key>DiskUUID</key><string>CCCC</string></dict>
 </array></dict>
<dict><key>DeviceIdentifier</key><string>disk5</string><key>Content</key><string>Apple_APFS_Container</string>
 <key>APFSPhysicalStores</key><array><dict><key>DeviceIdentifier</key><string>disk4s2</string></dict></array>
 <key>APFSVolumes</key><array>
 <dict><key>DeviceIdentifier</key><string>disk5s1</string><key>VolumeName</key><string>Stick</string><key>MountPoint</key><string>/Volumes/Stick</string></dict>
 <dict><key>DeviceIdentifier</key><string>disk5s2</string><key>VolumeName</key><string>Backups of Mac</string><key>MountPoint</key><string>/Volumes/Backups of Mac</string></dict>
 </array></dict>
<dict><key>DeviceIdentifier</key><string>disk6</string><key>Content</key><string>FDisk_partition_scheme</string>
 <key>Size</key><integer>10485760</integer><key>Partitions</key><array>
 <dict><key>DeviceIdentifier</key><string>disk6s1</string><key>Content</key><string>DOS_FAT_32</string><key>Size</key><integer>10000000</integer><key>VolumeName</key><string>IMG</string><key>DiskUUID</key><string>DDDD</string></dict>
 </array></dict>
</array></dict></plist>"#,
        );
        let apfs = plist(
            r#"<plist version="1.0"><dict><key>Containers</key><array>
<dict><key>Volumes</key><array>
 <dict><key>DeviceIdentifier</key><string>disk3s1</string><key>Roles</key><array><string>System</string></array></dict>
 <dict><key>DeviceIdentifier</key><string>disk3s5</string><key>Roles</key><array><string>Data</string></array></dict>
</array></dict>
<dict><key>Volumes</key><array>
 <dict><key>DeviceIdentifier</key><string>disk5s1</string><key>Roles</key><array/></dict>
 <dict><key>DeviceIdentifier</key><string>disk5s2</string><key>Roles</key><array><string>Backup</string></array></dict>
</array></dict>
</array></dict></plist>"#,
        );
        let info = |internal: bool, bus: &str, name: &str| {
            plist(&format!(
                r#"<plist version="1.0"><dict><key>Internal</key><{internal}/>
<key>Ejectable</key><{}/><key>RemovableMedia</key><false/><key>WritableMedia</key><true/>
<key>BusProtocol</key><string>{bus}</string><key>MediaName</key><string>{name}</string></dict></plist>"#,
                !internal
            ))
        };
        Inputs {
            list: Some(list),
            apfs: Some(apfs),
            infos: HashMap::from([
                ("disk0".into(), info(true, "Apple Fabric", "APPLE SSD")),
                ("disk4".into(), info(false, "USB", "SanDisk Ultra")),
                ("disk6".into(), info(false, "Disk Image", "Disk Image")),
            ]),
            devices: HashMap::from([
                ("disk0".into(), "IOService:/ans".into()),
                ("disk4".into(), "IOService:/usb@1".into()),
                ("disk6".into(), "IOService:/IOHDIXController/x@1".into()),
            ]),
            images: HashMap::from([("disk6".into(), PathBuf::from("/tmp/test/fat.dmg"))]),
            time_machine: Vec::new(),
        }
    }

    #[test]
    fn the_macs_disks_as_format_sees_them() {
        let s = snapshot(&inputs());
        assert_eq!(s.drives.len(), 3);
        let stick = s
            .drives
            .iter()
            .find(|d| d.object == "IOService:/usb@1")
            .unwrap();
        assert!(stick.removable && stick.bus == "usb" && stick.model == "SanDisk Ultra");
        assert_eq!(stick.wwn, "AAAA,BBBB,CCCC");
        let block = |id: &str| s.blocks.iter().find(|b| b.object == id).unwrap();
        assert_eq!(block("disk4").table.as_deref(), Some("gpt"));
        assert_eq!(block("disk4s3").fs_type, "Microsoft Basic Data");
        assert_eq!(block("disk5s1").crypto_backing.as_deref(), Some("disk4s2"));
        assert!(block("disk5s2").time_machine);
        assert!(block("disk3s5").hint_system);
        assert!(
            !block("disk3s1").hint_system,
            "not mounted: judged by its drive"
        );

        // The internal disk and its volumes are refused.
        assert_eq!(
            target(&s, "disk3s5", None).unwrap_err(),
            Refusal::NotRemovable
        );
        assert_eq!(
            target(&s, "disk0", None).unwrap_err(),
            Refusal::NotRemovable
        );
        // A stick holding Time Machine backups is refused, through any of its volumes.
        assert_eq!(
            target(&s, "disk4s3", None).unwrap_err(),
            Refusal::TimeMachine
        );
        // An image only from the test folder.
        assert_eq!(target(&s, "disk6s1", None).unwrap_err(), Refusal::Loop);
        let test = target(&s, "disk6s1", Some(std::path::Path::new("/tmp/test"))).unwrap();
        assert_eq!(test.volume.unwrap().object, "disk6s1");

        // Without the backups: a click on an APFS volume formats its partition.
        let mut inputs = inputs();
        inputs.apfs = None;
        let s = snapshot(&inputs);
        let t = target(&s, "disk5s1", None).unwrap();
        assert_eq!(t.volume.as_ref().unwrap().object, "disk4s2");
        assert_eq!(t.whole.object, "disk4");
        assert!(t.parts.iter().any(|p| p.object == "disk5s2"));
        assert!(t.mounted());
        assert_eq!(t.confirm_word(Scope::Volume), "disk4s2");
        let identity = t.identity();
        assert_eq!(identity.drive, "IOService:/usb@1");
        // Another stick in the same port: other partitions, so not the same drive.
        let mut other = inputs;
        if let Some(Value::Dictionary(root)) = &mut other.list
            && let Some(Value::Array(all)) = root.get_mut("AllDisksAndPartitions")
            && let Some(Value::Dictionary(disk4)) = all.get_mut(2)
            && let Some(Value::Array(parts)) = disk4.get_mut("Partitions")
            && let Some(Value::Dictionary(first)) = parts.get_mut(0)
        {
            first.insert("DiskUUID".into(), Value::String("ZZZZ".into()));
        }
        let changed = crate::format::recheck(&identity, &snapshot(&other), None);
        assert_eq!(changed.unwrap_err(), crate::format::Changed::Gone);

        // A destination tmutil names is a Time Machine disk however it's formatted.
        let mut tm = self::inputs();
        tm.apfs = None;
        tm.time_machine = vec!["/Volumes/SWAP".into()];
        assert_eq!(
            target(&snapshot(&tm), "disk4s3", None).unwrap_err(),
            Refusal::TimeMachine
        );
    }

    #[test]
    fn images_and_time_machine_destinations() {
        let info = plist(
            r#"<plist version="1.0"><dict><key>images</key><array>
<dict><key>image-path</key><string>/Users/me/a.dmg</string><key>system-entities</key><array>
 <dict><key>dev-entry</key><string>/dev/disk10s1</string></dict>
 <dict><key>dev-entry</key><string>/dev/disk10</string></dict>
</array></dict></array></dict></plist>"#,
        );
        assert_eq!(
            images(&info),
            HashMap::from([("disk10".into(), PathBuf::from("/Users/me/a.dmg"))])
        );
        let tm = plist(
            r#"<plist version="1.0"><dict><key>Destinations</key><array>
<dict><key>Name</key><string>Backups</string><key>MountPoint</key><string>/Volumes/Backups</string></dict>
<dict><key>Name</key><string>NAS</string></dict>
</array></dict></plist>"#,
        );
        assert_eq!(destinations(&tm), [PathBuf::from("/Volumes/Backups")]);
    }

    /// MAC-D5 on a Mac, on disk images in a test folder (the only images Format accepts):
    /// each filesystem, whole drive and single volume, then the refusals.
    /// `cargo test -p xx-sys --lib formats_disk_images -- --ignored`.
    #[cfg(target_os = "macos")]
    #[test]
    #[ignore = "attaches and erases disk images it makes"]
    fn formats_disk_images() {
        use crate::format::{Filesystem, Platform, Request, current_user, plan, recheck};
        use std::process::Command;
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().canonicalize().unwrap();
        let image = folder.join("stick.dmg");
        let made = Command::new("/usr/bin/hdiutil")
            .args([
                "create", "-quiet", "-size", "300m", "-layout", "GPTSPUD", "-fs", "ExFAT",
            ])
            .args(["-volname", "XXFMT"])
            .arg(&image)
            .status()
            .unwrap();
        assert!(made.success());
        let attached = Command::new("/usr/bin/hdiutil")
            .args(["attach", "-nobrowse"])
            .arg(&image)
            .output()
            .unwrap();
        assert!(attached.status.success());
        let whole = String::from_utf8_lossy(&attached.stdout)
            .split_whitespace()
            .next()
            .unwrap()
            .trim_start_matches("/dev/")
            .to_owned();
        struct Detach(String);
        impl Drop for Detach {
            fn drop(&mut self) {
                let _ = Command::new("/usr/bin/hdiutil")
                    .args(["detach", "-force", &self.0])
                    .output();
            }
        }
        let _detach = Detach(whole.clone());
        let allow = Some(folder.as_path());
        let fresh = || read_snapshot().unwrap();
        // Outside the test folder, and the Mac's own disk, are refused.
        assert_eq!(target(&fresh(), &whole, None).unwrap_err(), Refusal::Loop);
        let internal = fresh()
            .blocks
            .into_iter()
            .find(|b| {
                b.mount_points
                    .iter()
                    .any(|m| m == std::path::Path::new("/System/Volumes/Data"))
            })
            .unwrap();
        assert!(target(&fresh(), &internal.object, None).is_err());

        // GPT first (APFS, Mac OS Extended), then MBR (exFAT, FAT32), where APFS can't go.
        let cases = [
            (Filesystem::Apfs, Scope::WholeDrive, "XX APFS", "apfs"),
            (Filesystem::Apfs, Scope::Volume, "XX Volume", "apfs"),
            (Filesystem::Hfs, Scope::WholeDrive, "XX HFS", "hfs"),
            (Filesystem::Fat32, Scope::Volume, "XXFAT", "msdos"),
            (Filesystem::Exfat, Scope::WholeDrive, "XXEXFAT", "exfat"),
            (Filesystem::Hfs, Scope::Volume, "XX HFS2", "hfs"),
            (Filesystem::Apfs, Scope::Volume, "XX NO", ""),
        ];
        for (fs, scope, label, kind) in cases {
            let snapshot = fresh();
            let clicked = match scope {
                Scope::WholeDrive => whole.clone(),
                // The volume on it now: a partition, or an APFS volume inside one.
                Scope::Volume => snapshot
                    .blocks
                    .iter()
                    .find(|b| {
                        b.drive.as_deref().is_some()
                            && !b.label.is_empty()
                            && (b.partition_of.as_deref() == Some(whole.as_str())
                                || b.crypto_backing
                                    .as_deref()
                                    .is_some_and(|s| s.starts_with(&whole)))
                    })
                    .map(|b| b.object.clone())
                    .expect("a volume on the image"),
            };
            let t = target(&snapshot, &clicked, allow).unwrap();
            let request = Request {
                fs,
                label: label.into(),
                scope,
                quick: true,
                passphrase: None,
            };
            let again = recheck(&t.identity(), &fresh(), allow).unwrap();
            let steps = plan(&again, &request, Platform::MacOs, &current_user());
            if kind.is_empty() {
                assert!(steps.unwrap_err().contains("GUID partition map"));
                continue;
            }
            let steps = steps.unwrap();
            let at = run(&steps).unwrap_or_else(|e| panic!("{fs:?} {scope:?}: {e}"));
            assert_eq!(
                at,
                Some(PathBuf::from(format!("/Volumes/{label}"))),
                "{fs:?}"
            );
            let made = crate::drives::disks()
                .into_iter()
                .find(|d| d.name.as_deref() == Some(label))
                .unwrap();
            assert_eq!(made.kind, kind, "{fs:?} {scope:?}");
            // A test image stands in as a drive by name and size, as a loop device does; a
            // real drive is known by its partitions too, which a whole-drive format makes new.
            if scope == Scope::WholeDrive {
                let wwn = |s: &Snapshot| {
                    let block = s.blocks.iter().find(|b| b.object == whole).unwrap();
                    let drive = block.drive.clone().unwrap();
                    s.drives
                        .iter()
                        .find(|d| d.object == drive)
                        .unwrap()
                        .wwn
                        .clone()
                };
                assert_ne!(wwn(&snapshot), wwn(&fresh()), "{fs:?}");
            }
        }
    }
}
