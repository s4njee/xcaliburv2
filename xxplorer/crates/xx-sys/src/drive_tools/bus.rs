use std::collections::HashMap;

use zbus::zvariant::{OwnedObjectPath, OwnedValue};

use crate::udisks::{BUS, Interfaces, ROOT, UDisks, bool_prop, prop, snapshot_from, str_prop};

use super::*;

const DRIVE: &str = "org.freedesktop.UDisks2.Drive";
const ATA: &str = "org.freedesktop.UDisks2.Drive.Ata";
const NVME: &str = "org.freedesktop.UDisks2.NVMe.Controller";

fn health_of(object: &str, ifaces: &Interfaces, nvme_log: Option<&Log>) -> Health {
    let vendor = str_prop(ifaces, DRIVE, "Vendor");
    let model = str_prop(ifaces, DRIVE, "Model");
    let name = match (vendor.trim(), model.trim()) {
        ("", m) => m.to_owned(),
        (v, m) if m.starts_with(v) => m.to_owned(),
        (v, m) => format!("{v} {m}"),
    };
    let rotation = prop(ifaces, DRIVE, "RotationRate").and_then(|v| i32::try_from(v).ok());
    let num = |iface: &str, name: &str| -> Option<f64> {
        let v = prop(ifaces, iface, name)?;
        f64::try_from(v)
            .ok()
            .or_else(|| u64::try_from(v).ok().map(|n| n as f64))
            .or_else(|| u16::try_from(v).ok().map(f64::from))
            .or_else(|| i64::try_from(v).ok().map(|n| n as f64))
            .or_else(|| i32::try_from(v).ok().map(f64::from))
    };
    let kelvin = |k: Option<f64>| k.filter(|k| *k > 0.).map(|k| k - 273.15);
    let mut health = Health {
        object: object.to_owned(),
        name,
        serial: str_prop(ifaces, DRIVE, "Serial"),
        rotational: match rotation {
            Some(0) => Some(false),
            Some(r) if r > 0 => Some(true),
            _ => None,
        },
        temperature_c: None,
        power_on_hours: None,
        worn_percent: None,
        selftest: None,
        verdict: Verdict::Unknown,
    };
    let updated = |iface| num(iface, "SmartUpdated").is_some_and(|t| t > 0.);
    if ifaces.contains_key(ATA)
        && bool_prop(ifaces, ATA, "SmartSupported")
        && bool_prop(ifaces, ATA, "SmartEnabled")
        && updated(ATA)
    {
        let selftest = str_prop(ifaces, ATA, "SmartSelftestStatus");
        health.temperature_c = kelvin(num(ATA, "SmartTemperature"));
        health.power_on_hours = num(ATA, "SmartPowerOnSeconds").map(|s| (s / 3600.) as u64);
        health.selftest = selftest_words(&selftest);
        health.verdict = ata_verdict(
            bool_prop(ifaces, ATA, "SmartFailing"),
            num(ATA, "SmartNumAttributesFailing").unwrap_or(0.) as i32,
            num(ATA, "SmartNumAttributesFailedInThePast").unwrap_or(0.) as i32,
            num(ATA, "SmartNumBadSectors").unwrap_or(0.) as i64,
            &selftest,
        );
    } else if ifaces.contains_key(NVME) && updated(NVME) {
        let selftest = str_prop(ifaces, NVME, "SmartSelftestStatus");
        let critical: Vec<String> = prop(ifaces, NVME, "SmartCriticalWarning")
            .and_then(|v| v.try_clone().ok())
            .and_then(|v| Vec::<String>::try_from(v).ok())
            .unwrap_or_default();
        health.temperature_c = kelvin(num(NVME, "SmartTemperature"));
        health.power_on_hours = num(NVME, "SmartPowerOnHours").map(|h| h as u64);
        health.worn_percent = nvme_log.and_then(|l| l.byte("percent_used"));
        health.selftest = selftest_words(&selftest);
        health.verdict = nvme_verdict(
            &critical,
            health.worn_percent,
            nvme_log.and_then(|l| l.u64("media_errors")).unwrap_or(0),
            &selftest,
        );
    }
    health
}

/// NVMe `SmartGetAttributes` (the health log).
struct Log(HashMap<String, OwnedValue>);

impl Log {
    fn byte(&self, key: &str) -> Option<u8> {
        u8::try_from(self.0.get(key)?).ok()
    }
    fn u64(&self, key: &str) -> Option<u64> {
        u64::try_from(self.0.get(key)?).ok()
    }
}

/// The resolved device and drive object of every udisks2 block.
fn block_devices(s: &crate::udisks::Snapshot) -> Vec<(PathBuf, String)> {
    s.blocks
        .iter()
        .filter_map(|b| {
            let drive = crate::udisks::drive_of(s, b)?;
            let dev = std::fs::canonicalize(&b.device).unwrap_or_else(|_| b.device.clone());
            Some((dev, drive.path.clone()))
        })
        .collect()
}

fn command(program: &str, args: &[&str]) -> Option<String> {
    let out = std::process::Command::new(program)
        .args(args)
        .output()
        .ok()?;
    Some(
        String::from_utf8_lossy(if out.status.success() {
            &out.stdout
        } else {
            &out.stderr
        })
        .into_owned(),
    )
}

impl UDisks {
    /// The drive tools for a mount point, or `None` when it isn't a local volume on drives
    /// udisks2 knows (a network share, tmpfs, a FUSE mount).
    pub fn drive_tools(&self, mount: &Path) -> Option<Tools> {
        let text = std::fs::read("/proc/self/mountinfo").ok()?;
        let entry = crate::mounts::parse_mountinfo(&text)
            .into_iter()
            .rfind(|m| m.mount_point == mount)?;
        let vdevs = if entry.fs_type == "zfs" {
            crate::zfs::imported_vdevs()
        } else {
            Vec::new()
        };
        let (volume, devices) = devices_of(&entry.fs_type, &entry.source, &vdevs);
        let devices: Vec<PathBuf> = devices
            .iter()
            .filter_map(|d| std::fs::canonicalize(d).ok())
            .collect();
        if devices.is_empty() {
            return None;
        }
        let reply = self
            .conn
            .call_method(
                Some(BUS),
                ROOT,
                Some("org.freedesktop.DBus.ObjectManager"),
                "GetManagedObjects",
                &(),
            )
            .ok()?;
        let objects: HashMap<OwnedObjectPath, Interfaces> = reply.body().deserialize().ok()?;
        let mut drive_objects: Vec<String> = Vec::new();
        let mut healths = Vec::new();
        {
            // Map devices to drives first (the snapshot consumes the objects).
            let drives: HashMap<String, Interfaces> = objects
                .iter()
                .filter(|(_, i)| i.contains_key(DRIVE))
                .map(|(p, i)| {
                    let copy: Interfaces = i
                        .iter()
                        .map(|(name, props)| {
                            let props = props
                                .iter()
                                .filter_map(|(k, v)| Some((k.clone(), v.try_clone().ok()?)))
                                .collect();
                            (name.clone(), props)
                        })
                        .collect();
                    (p.as_str().to_owned(), copy)
                })
                .collect();
            let snapshot = snapshot_from(objects);
            for (dev, drive) in block_devices(&snapshot) {
                if devices.contains(&dev) && !drive_objects.contains(&drive) {
                    drive_objects.push(drive);
                }
            }
            for object in &drive_objects {
                let Some(ifaces) = drives.get(object) else {
                    continue;
                };
                let log = ifaces
                    .contains_key(NVME)
                    .then(|| self.nvme_log(object))
                    .flatten();
                healths.push(health_of(object, ifaces, log.as_ref()));
            }
        }
        if healths.is_empty() {
            return None;
        }
        // Drives that need attention first, then by name and serial.
        healths.sort_by(|a, b| {
            (b.verdict.severity(), &a.name, &a.serial).cmp(&(
                a.verdict.severity(),
                &b.name,
                &b.serial,
            ))
        });
        let scrub = match &volume {
            Volume::Zfs { pool } => {
                command("zpool", &["status", pool]).map(|t| parse_zpool_scan(&t))
            }
            Volume::Btrfs => command("btrfs", &["scrub", "status", &mount.to_string_lossy()])
                .map(|t| parse_btrfs_scrub(&t)),
            Volume::Other { .. } => None,
        };
        let trim = trim_applies(&healths).then(|| match &volume {
            Volume::Zfs { pool } => {
                match command("zpool", &["get", "-H", "-o", "value", "autotrim", pool]) {
                    Some(v) if v.trim() == "on" => Trim::Automatic,
                    _ => Trim::Off,
                }
            }
            _ => match command("systemctl", &["is-enabled", "fstrim.timer"]) {
                Some(v) if v.trim() == "enabled" => Trim::Weekly,
                _ => Trim::Off,
            },
        });
        Some(Tools {
            mount: mount.to_owned(),
            volume,
            drives: healths,
            scrub,
            trim,
        })
    }

    fn nvme_log(&self, object: &str) -> Option<Log> {
        let options: HashMap<&str, zbus::zvariant::Value> = HashMap::new();
        let reply = self
            .conn
            .call_method(
                Some(BUS),
                object,
                Some(NVME),
                "SmartGetAttributes",
                &(options,),
            )
            .ok()?;
        Some(Log(reply.body().deserialize().ok()?))
    }
}
