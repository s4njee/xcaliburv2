//! Where an APFS disk's space goes beyond its files (MAC-D8), for Disk Usage to explain the
//! difference between what a scan counted and what the disk says is used: the container's
//! other volumes (VM, Preboot, Recovery, …), snapshots, and space macOS can free by itself
//! ("purgeable").
//!
//! Read from `diskutil info -plist`, `diskutil apfs list -plist` and `diskutil apfs
//! listSnapshots -plist`; purgeable space from Foundation's "available for important usage"
//! less the free space. Parsing and the wording are plain and tested everywhere.

use std::path::{Path, PathBuf};

use plist::{Dictionary, Value};

/// One volume of the container.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VolumeUse {
    pub name: String,
    pub device: String,
    pub roles: Vec<String>,
    pub used: u64,
    pub mount: Option<PathBuf>,
}

/// The container a scanned folder is on.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Space {
    /// Everything in use in the container: every volume, snapshots and metadata.
    pub container_used: u64,
    pub volumes: Vec<VolumeUse>,
    /// Snapshots other than the one the Mac starts from (`com.apple.os.update-…`).
    pub snapshots: Vec<String>,
    /// Space macOS frees by itself when it's needed (caches, iCloud copies, snapshots).
    pub purgeable: Option<u64>,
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

fn dicts<'a>(d: &'a Dictionary, key: &str) -> impl Iterator<Item = &'a Dictionary> {
    d.get(key)
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_dictionary)
}

/// The container of the volume `info` describes, from `diskutil apfs list`.
pub fn parse(info: &Value, apfs: &Value) -> Option<Space> {
    let info = info.as_dictionary()?;
    let reference = text(info, "APFSContainerReference");
    let size = number(info, "APFSContainerSize");
    if reference.is_empty() || size == 0 {
        return None;
    }
    let container = dicts(apfs.as_dictionary()?, "Containers")
        .find(|c| text(c, "ContainerReference") == reference)?;
    let volumes = dicts(container, "Volumes")
        .map(|v| VolumeUse {
            name: text(v, "Name"),
            device: text(v, "DeviceIdentifier"),
            roles: v
                .get("Roles")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(Value::as_string)
                .map(str::to_owned)
                .collect(),
            used: number(v, "CapacityInUse"),
            mount: None,
        })
        .collect();
    Some(Space {
        container_used: size.saturating_sub(number(info, "APFSContainerFree")),
        volumes,
        snapshots: Vec::new(),
        purgeable: None,
    })
}

/// Snapshot names from `diskutil apfs listSnapshots -plist`, the boot snapshot left out.
pub fn snapshots(list: &Value) -> Vec<String> {
    list.as_dictionary()
        .into_iter()
        .flat_map(|d| dicts(d, "Snapshots"))
        .map(|s| text(s, "SnapshotName"))
        .filter(|name| !name.is_empty() && !name.starts_with("com.apple.os.update-"))
        .collect()
}

/// What the scan of `root` didn't count, in words: "The disk uses 2.58 TB; 2.50 TB is in these
/// files. The rest: …". `size` formats a byte count.
pub fn explain(space: &Space, counted: u64, root: &Path, size: impl Fn(u64) -> String) -> String {
    let rest = space.container_used.saturating_sub(counted);
    let mut parts = Vec::new();
    // Volumes the scan didn't reach: not mounted, or mounted outside it.
    let mut outside = 0;
    for v in &space.volumes {
        let scanned = v.mount.as_deref().is_some_and(|m| m.starts_with(root));
        if !scanned && v.used > 0 {
            outside += v.used;
            let name = v.roles.first().cloned().unwrap_or_else(|| v.name.clone());
            parts.push(format!("{name} {}", size(v.used)));
        }
    }
    let mut out = format!(
        "The disk uses {}; {} is in these files.",
        size(space.container_used),
        size(counted)
    );
    if !parts.is_empty() {
        out.push_str(&format!(" Other volumes: {}.", parts.join(", ")));
    }
    let left = rest.saturating_sub(outside);
    if left > 0 {
        let snapshots = match space.snapshots.len() {
            0 => String::new(),
            1 => "1 snapshot, ".into(),
            n => format!("{n} snapshots, "),
        };
        out.push_str(&format!(
            " {} more is {snapshots}file system metadata and folders that couldn't be read.",
            size(left)
        ));
    }
    if let Some(purgeable) = space.purgeable.filter(|p| *p > 0) {
        out.push_str(&format!(
            " {} of it is purgeable: macOS frees it when space is needed.",
            size(purgeable)
        ));
    }
    out
}

#[cfg(target_os = "macos")]
fn read_plist(args: &[&str]) -> Option<Value> {
    let output = std::process::Command::new("/usr/sbin/diskutil")
        .args(args)
        .stdin(std::process::Stdio::null())
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    Value::from_reader(std::io::Cursor::new(output.stdout)).ok()
}

/// The container a folder is on, read now; `None` off APFS.
#[cfg(target_os = "macos")]
pub fn read(path: &Path) -> Option<Space> {
    let info = read_plist(&["info", "-plist", &path.to_string_lossy()])?;
    let apfs = read_plist(&["apfs", "list", "-plist"])?;
    let mut space = parse(&info, &apfs)?;
    let mounts: Vec<(String, PathBuf)> = crate::drives::disks()
        .into_iter()
        .filter_map(|d| Some((d.id, d.mount_point?)))
        .collect();
    for volume in &mut space.volumes {
        volume.mount = mounts
            .iter()
            .find(|(id, _)| *id == volume.device)
            .map(|(_, at)| at.clone());
        if volume.mount.is_some()
            && let Some(list) = read_plist(&["apfs", "listSnapshots", "-plist", &volume.device])
        {
            space.snapshots.extend(snapshots(&list));
        }
    }
    space.purgeable = purgeable(path);
    Some(space)
}

/// Foundation's "available for important usage" less the plain free space.
#[cfg(target_os = "macos")]
fn purgeable(path: &Path) -> Option<u64> {
    use objc2_foundation::{
        NSNumber, NSString, NSURL, NSURLVolumeAvailableCapacityForImportantUsageKey,
    };
    let url = NSURL::fileURLWithPath(&NSString::from_str(&path.to_string_lossy()));
    // SAFETY: a static key of the documented type; the value is an NSNumber when present.
    let key = unsafe { NSURLVolumeAvailableCapacityForImportantUsageKey };
    let mut value = None;
    // SAFETY: `value` is a valid out pointer for the call's duration.
    unsafe { url.getResourceValue_forKey_error(&mut value, key) }.ok()?;
    let important = value?.downcast::<NSNumber>().ok()?.longLongValue();
    let free = xx_core::fs::free_space(path).ok()?.0;
    u64::try_from(important).ok()?.checked_sub(free)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plist(xml: &str) -> Value {
        Value::from_reader(std::io::Cursor::new(xml.as_bytes())).unwrap()
    }

    #[test]
    fn the_rest_of_the_disk_in_words() {
        let info = plist(
            r#"<plist version="1.0"><dict><key>APFSContainerReference</key><string>disk3</string>
<key>APFSContainerSize</key><integer>4000</integer><key>APFSContainerFree</key><integer>1400</integer>
</dict></plist>"#,
        );
        let apfs = plist(
            r#"<plist version="1.0"><dict><key>Containers</key><array>
<dict><key>ContainerReference</key><string>disk1</string><key>Volumes</key><array/></dict>
<dict><key>ContainerReference</key><string>disk3</string><key>Volumes</key><array>
 <dict><key>Name</key><string>Macintosh HD</string><key>DeviceIdentifier</key><string>disk3s1</string><key>Roles</key><array><string>System</string></array><key>CapacityInUse</key><integer>16</integer></dict>
 <dict><key>Name</key><string>Macintosh HD - Data</string><key>DeviceIdentifier</key><string>disk3s5</string><key>Roles</key><array><string>Data</string></array><key>CapacityInUse</key><integer>2500</integer></dict>
 <dict><key>Name</key><string>VM</string><key>DeviceIdentifier</key><string>disk3s6</string><key>Roles</key><array><string>VM</string></array><key>CapacityInUse</key><integer>20</integer></dict>
 <dict><key>Name</key><string>Recovery</string><key>DeviceIdentifier</key><string>disk3s3</string><key>Roles</key><array><string>Recovery</string></array><key>CapacityInUse</key><integer>4</integer></dict>
</array></dict></array></dict></plist>"#,
        );
        let mut space = parse(&info, &apfs).unwrap();
        assert_eq!(space.container_used, 2600);
        assert_eq!(space.volumes.len(), 4);
        for (device, at) in [
            ("disk3s1", "/"),
            ("disk3s5", "/System/Volumes/Data"),
            ("disk3s6", "/System/Volumes/VM"),
        ] {
            space
                .volumes
                .iter_mut()
                .find(|v| v.device == device)
                .unwrap()
                .mount = Some(at.into());
        }
        space.snapshots = snapshots(&plist(
            r#"<plist version="1.0"><dict><key>Snapshots</key><array>
<dict><key>SnapshotName</key><string>com.apple.os.update-6058</string></dict>
<dict><key>SnapshotName</key><string>com.apple.TimeMachine.2026-12-15-101500.local</string></dict>
</array></dict></plist>"#,
        ));
        assert_eq!(space.snapshots.len(), 1);
        space.purgeable = Some(30);
        let size = |n: u64| format!("{n} B");
        // From `/`: every mounted volume was scanned; Recovery wasn't.
        assert_eq!(
            explain(&space, 2500, Path::new("/"), size),
            "The disk uses 2600 B; 2500 B is in these files. Other volumes: Recovery 4 B. 96 B \
             more is 1 snapshot, file system metadata and folders that couldn't be read. 30 B \
             of it is purgeable: macOS frees it when space is needed."
        );
        // From the data volume: the system and VM volumes are elsewhere.
        space.snapshots.clear();
        space.purgeable = None;
        assert_eq!(
            explain(&space, 2490, Path::new("/System/Volumes/Data"), size),
            "The disk uses 2600 B; 2490 B is in these files. Other volumes: System 16 B, VM \
             20 B, Recovery 4 B. 70 B more is file system metadata and folders that couldn't \
             be read."
        );
    }
}
