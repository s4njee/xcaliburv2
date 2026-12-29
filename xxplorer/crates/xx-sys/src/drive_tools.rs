//! Drive tools (research.md "Drive tools"; Windows' Properties ▸ Tools): for a mounted local
//! volume, the health of the drives under it (udisks2 SMART for ATA and NVMe), its scrub status
//! and "Scrub now" for ZFS and Btrfs, and its TRIM state and "Trim now" for solid-state drives.
//!
//! Reading needs no privileges: udisks2 properties, `zpool status`, `zpool get`, `systemctl
//! is-enabled`. Starting a scrub or a trim runs through pkexec, so polkit asks for the
//! administrator password; every value reaches the shell as a positional parameter.

use std::collections::HashMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

use zbus::zvariant::{OwnedObjectPath, OwnedValue};

use crate::udisks::{BUS, Interfaces, ROOT, UDisks, bool_prop, prop, snapshot_from, str_prop};

const DRIVE: &str = "org.freedesktop.UDisks2.Drive";
const ATA: &str = "org.freedesktop.UDisks2.Drive.Ata";
const NVME: &str = "org.freedesktop.UDisks2.NVMe.Controller";

/// What a drive says about its own health.
#[derive(Debug, Clone, PartialEq)]
pub enum Verdict {
    Good,
    Warning(String),
    Failing(String),
    /// No SMART (most USB sticks and card readers), or no data yet.
    Unknown,
}

impl Verdict {
    pub fn label(&self) -> &'static str {
        match self {
            Verdict::Good => "Good",
            Verdict::Warning(_) => "Needs attention",
            Verdict::Failing(_) => "Failing",
            Verdict::Unknown => "Not reported",
        }
    }

    /// For sorting: failing drives first, then warnings, then the rest.
    pub fn severity(&self) -> u8 {
        match self {
            Verdict::Failing(_) => 3,
            Verdict::Warning(_) => 2,
            Verdict::Unknown => 1,
            Verdict::Good => 0,
        }
    }

    pub fn detail(&self) -> Option<&str> {
        match self {
            Verdict::Warning(why) | Verdict::Failing(why) => Some(why),
            _ => None,
        }
    }
}

/// One drive under a volume.
#[derive(Debug, Clone, PartialEq)]
pub struct Health {
    pub object: String,
    pub name: String,
    pub serial: String,
    /// `Some(false)` for SSDs and NVMe, `Some(true)` for spinning disks, `None` if unknown.
    pub rotational: Option<bool>,
    pub temperature_c: Option<f64>,
    pub power_on_hours: Option<u64>,
    /// NVMe "percent used": how much of the rated endurance is spent (can pass 100).
    pub worn_percent: Option<u8>,
    /// The last self-test's result in words, if one ran.
    pub selftest: Option<String>,
    pub verdict: Verdict,
}

/// The ATA SMART verdict from udisks2's summary properties.
pub fn ata_verdict(
    failing: bool,
    attributes_failing: i32,
    failed_in_past: i32,
    bad_sectors: i64,
    selftest: &str,
) -> Verdict {
    if failing {
        return Verdict::Failing("The drive predicts it will fail soon; back it up now".into());
    }
    if attributes_failing > 0 {
        return Verdict::Failing(format!(
            "{attributes_failing} SMART {} past the failure threshold; back it up now",
            if attributes_failing == 1 {
                "value is"
            } else {
                "values are"
            }
        ));
    }
    if bad_sectors > 0 {
        return Verdict::Warning(format!(
            "{bad_sectors} bad {} remapped; keep an eye on it and keep backups",
            if bad_sectors == 1 {
                "sector"
            } else {
                "sectors"
            }
        ));
    }
    if selftest_failed(selftest) {
        return Verdict::Warning("The last self-test failed".into());
    }
    if failed_in_past > 0 {
        return Verdict::Warning("A SMART value passed its failure threshold in the past".into());
    }
    Verdict::Good
}

/// The NVMe verdict from the critical-warning flags and the health log.
pub fn nvme_verdict(
    critical: &[String],
    worn_percent: Option<u8>,
    media_errors: u64,
    selftest: &str,
) -> Verdict {
    if !critical.is_empty() {
        let words: Vec<&str> = critical
            .iter()
            .map(|c| match c.as_str() {
                "spare" => "its spare capacity is nearly used up",
                "temperature" => "it is too hot",
                "degraded" => "its reliability is degraded",
                "readonly" => "it has gone read-only",
                "volatile_mem" => "its power-loss protection failed",
                "pmr_readonly" => "its persistent memory is read-only",
                _ => "it reports a critical warning",
            })
            .collect();
        return Verdict::Failing(format!("The drive says {}", words.join(" and ")));
    }
    if worn_percent.is_some_and(|w| w >= 100) {
        return Verdict::Warning("It is past its rated write endurance".into());
    }
    if media_errors > 0 {
        return Verdict::Warning(format!(
            "{media_errors} media {} recorded",
            if media_errors == 1 { "error" } else { "errors" }
        ));
    }
    if selftest_failed(selftest) {
        return Verdict::Warning("The last self-test failed".into());
    }
    if worn_percent.is_some_and(|w| w >= 90) {
        return Verdict::Warning("It is close to its rated write endurance".into());
    }
    Verdict::Good
}

fn selftest_failed(status: &str) -> bool {
    status.starts_with("error")
        || status.starts_with("fatal")
        || status.ends_with("seg_fail")
        || status == "fatal_error"
}

/// udisks2's self-test status in words.
pub fn selftest_words(status: &str) -> Option<String> {
    Some(match status {
        "" => return None,
        "success" => "Passed".into(),
        "inprogress" => "Running".into(),
        s if s.starts_with("aborted") || s == "interrupted" || s == "ctrl_reset" => {
            "Interrupted".into()
        }
        s if selftest_failed(s) => format!("Failed ({})", s.replace('_', " ")),
        other => other.replace('_', " "),
    })
}

/// Where a scrub stands.
#[derive(Debug, Clone, PartialEq)]
pub enum Scrub {
    Never,
    Running {
        percent: Option<f32>,
        left: Option<String>,
    },
    Paused,
    Finished {
        date: Option<jiff::civil::Date>,
        errors: u64,
        repaired: String,
        took: String,
    },
    Canceled {
        date: Option<jiff::civil::Date>,
    },
    /// A resilver (rebuilding a replaced disk), in progress or done; zpool's own words.
    Resilver(String),
    /// Couldn't be read (Btrfs needs root for it); zpool's or btrfs's words.
    Unknown(String),
}

/// zpool and btrfs print dates as `Sun Feb  8 17:53:22 2026`.
pub fn parse_date(text: &str) -> Option<jiff::civil::Date> {
    let words: Vec<&str> = text.split_whitespace().collect();
    let [_, month, day, _, year, ..] = words[..] else {
        return None;
    };
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let month = MONTHS.iter().position(|m| *m == month)? as i8 + 1;
    jiff::civil::Date::new(year.parse().ok()?, month, day.parse().ok()?).ok()
}

/// The `scan:` part of `zpool status POOL` (it continues on tab-indented lines).
pub fn parse_zpool_scan(status: &str) -> Scrub {
    let mut lines = status.lines();
    let Some(first) = lines.find_map(|l| l.trim_start().strip_prefix("scan:")) else {
        return Scrub::Never; // OpenZFS prints no scan line for a pool never scrubbed
    };
    let first = first.trim();
    let more: Vec<&str> = lines
        .take_while(|l| l.starts_with('\t') && !l.trim().is_empty())
        .map(str::trim)
        .collect();
    let after = |text: &str, word: &str| {
        text.split_once(word)
            .map(|(_, rest)| rest.trim().to_owned())
    };
    if first.starts_with("none requested") {
        Scrub::Never
    } else if first.starts_with("resilver") {
        Scrub::Resilver(first.to_owned())
    } else if first.starts_with("scrub in progress") {
        let progress = more.iter().find(|l| l.contains("% done")).copied();
        let percent = progress.and_then(|l| {
            let before = l.split('%').next()?;
            before.rsplit([' ', ',']).next()?.parse().ok()
        });
        let left = progress
            .and_then(|l| l.split(", ").find(|p| p.ends_with("to go")))
            .map(|p| p.trim_end_matches("to go").trim().to_owned());
        Scrub::Running { percent, left }
    } else if first.starts_with("scrub paused") {
        Scrub::Paused
    } else if first.starts_with("scrub canceled") {
        Scrub::Canceled {
            date: after(first, " on ").and_then(|d| parse_date(&d)),
        }
    } else if let Some(rest) = first.strip_prefix("scrub repaired ") {
        // "0B in 17:36:53 with 0 errors on Sun Feb  8 17:53:22 2026"
        let repaired = rest
            .split_whitespace()
            .next()
            .unwrap_or_default()
            .to_owned();
        let took = after(rest, " in ")
            .and_then(|t| t.split_whitespace().next().map(str::to_owned))
            .unwrap_or_default();
        let errors = after(rest, " with ")
            .and_then(|t| t.split_whitespace().next()?.parse().ok())
            .unwrap_or(0);
        Scrub::Finished {
            date: after(rest, " on ").and_then(|d| parse_date(&d)),
            errors,
            repaired,
            took,
        }
    } else {
        Scrub::Unknown(first.to_owned())
    }
}

/// `btrfs scrub status MOUNT`.
pub fn parse_btrfs_scrub(text: &str) -> Scrub {
    let field = |name: &str| {
        text.lines()
            .find_map(|l| l.trim().strip_prefix(name))
            .map(|v| v.trim_start_matches(':').trim().to_owned())
    };
    let Some(status) = field("Status") else {
        return if text.contains("no stats available") {
            Scrub::Never
        } else {
            Scrub::Unknown(text.lines().next().unwrap_or_default().trim().to_owned())
        };
    };
    let date = field("Scrub started").and_then(|d| parse_date(&d));
    match status.as_str() {
        "running" => {
            let percent = field("Bytes scrubbed").and_then(|b| {
                let inside = b.split_once('(')?.1.split('%').next()?;
                inside.trim().parse().ok()
            });
            Scrub::Running {
                percent,
                left: field("Time left"),
            }
        }
        "interrupted" | "aborted" => Scrub::Canceled { date },
        "finished" => {
            let summary = field("Error summary").unwrap_or_default();
            let errors = if summary.contains("no errors") {
                0
            } else {
                summary
                    .split_whitespace()
                    .filter_map(|w| w.rsplit('=').next()?.parse::<u64>().ok())
                    .sum()
            };
            Scrub::Finished {
                date,
                errors,
                repaired: String::new(),
                took: field("Duration").unwrap_or_default(),
            }
        }
        other => Scrub::Unknown(other.to_owned()),
    }
}

/// A scrub older than this is overdue (OpenZFS and Btrfs both suggest monthly).
pub const SCRUB_EVERY_DAYS: i32 = 35;

/// Days since the last finished scrub, if it is overdue.
pub fn scrub_overdue(scrub: &Scrub, today: jiff::civil::Date) -> Option<i32> {
    let Scrub::Finished {
        date: Some(date), ..
    } = scrub
    else {
        return None;
    };
    let days = (today - *date).get_days();
    (days > SCRUB_EVERY_DAYS).then_some(days)
}

/// What kind of volume the tools are for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Volume {
    Zfs { pool: String },
    Btrfs,
    Other { fs_type: String },
}

/// TRIM for a volume on solid-state drives.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Trim {
    /// ZFS `autotrim=on`.
    Automatic,
    /// systemd's weekly `fstrim.timer` is enabled.
    Weekly,
    /// Neither: free space is only trimmed when asked.
    Off,
}

/// Everything the Drive tab shows for one mount point.
#[derive(Debug, Clone, PartialEq)]
pub struct Tools {
    pub mount: PathBuf,
    pub volume: Volume,
    pub drives: Vec<Health>,
    /// ZFS and Btrfs only.
    pub scrub: Option<Scrub>,
    /// Only when every drive under the volume is solid-state.
    pub trim: Option<Trim>,
}

/// TRIM is offered only when every drive is known to be solid-state.
pub fn trim_applies(drives: &[Health]) -> bool {
    !drives.is_empty() && drives.iter().all(|d| d.rotational == Some(false))
}

/// The volume type and the device paths behind a mount, from its mountinfo entry and the
/// imported pools' disks (`zfs::imported_vdevs`, resolved paths).
pub fn devices_of(
    fs_type: &str,
    source: &str,
    vdevs: &[(String, PathBuf)],
) -> (Volume, Vec<PathBuf>) {
    match fs_type {
        "zfs" => {
            let pool = source.split('/').next().unwrap_or_default().to_owned();
            let disks = vdevs
                .iter()
                .filter(|(p, _)| *p == pool)
                .map(|(_, d)| d.clone())
                .collect();
            (Volume::Zfs { pool }, disks)
        }
        "btrfs" => (Volume::Btrfs, vec![PathBuf::from(source)]),
        other => (
            Volume::Other {
                fs_type: other.to_owned(),
            },
            vec![PathBuf::from(source)],
        ),
    }
}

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

/// A Mac drive's health from `diskutil info -plist` of its whole disk (MAC-D11): the SMART
/// verdict, and for NVMe the health log macOS passes on ("may vary, not guaranteed", so each
/// value is shown only when it is there). `None` when the Mac reads nothing at all (USB sticks,
/// disk images): the Drive tab is then hidden rather than shown empty.
pub fn mac_health(id: &str, info: &plist::Dictionary) -> Option<Health> {
    use plist::Value;
    let status = info
        .get("SMARTStatus")
        .and_then(Value::as_string)
        .unwrap_or_default();
    let keys = info
        .get("SMARTDeviceSpecificKeysMayVaryNotGuaranteed")
        .and_then(Value::as_dictionary);
    let num = |key: &str| {
        keys.and_then(|k| k.get(key))
            .and_then(Value::as_unsigned_integer)
    };
    let temperature_c = num("TEMPERATURE")
        .filter(|k| *k > 0)
        .map(|k| k as f64 - 273.15);
    let worn_percent = num("PERCENTAGE_USED").map(|w| w.min(255) as u8);
    let power_on_hours = num("POWER_ON_HOURS_0");
    let mut critical = Vec::new();
    if num("CRITICAL_WARNING").is_some_and(|w| w != 0) {
        critical.push("critical".to_owned());
    }
    if let (Some(spare), Some(threshold)) =
        (num("AVAILABLE_SPARE"), num("AVAILABLE_SPARE_THRESHOLD"))
        && spare < threshold
    {
        critical.push("spare".to_owned());
    }
    let verdict = match status {
        "Failing" => Verdict::Failing("macOS reports the drive is failing; back it up now".into()),
        "Verified" if keys.is_some() => nvme_verdict(
            &critical,
            worn_percent,
            num("MEDIA_ERRORS_0").unwrap_or(0),
            "",
        ),
        "Verified" => Verdict::Good,
        _ => Verdict::Unknown,
    };
    if verdict == Verdict::Unknown && temperature_c.is_none() && power_on_hours.is_none() {
        return None;
    }
    let solid = info.get("SolidState").and_then(Value::as_boolean);
    Some(Health {
        object: id.to_owned(),
        name: info
            .get("MediaName")
            .and_then(Value::as_string)
            .unwrap_or(id)
            .trim()
            .to_owned(),
        serial: String::new(),
        rotational: solid.map(|s| !s),
        temperature_c,
        power_on_hours,
        worn_percent,
        selftest: None,
        verdict,
    })
}

/// The Drive tab on a Mac (MAC-D11): the health of the drives under a mounted volume, an APFS
/// volume's through its container's physical stores. No scrub, and no trim: macOS trims its
/// own SSDs and offers no switch for others here.
#[cfg(target_os = "macos")]
pub fn mac_drive_tools(mount: &Path) -> Option<Tools> {
    use plist::Value;
    let info = |what: &str| -> Option<plist::Dictionary> {
        let out = std::process::Command::new("/usr/sbin/diskutil")
            .args(["info", "-plist", what])
            .stdin(std::process::Stdio::null())
            .output()
            .ok()?;
        if !out.status.success() {
            return None;
        }
        Value::from_reader(std::io::Cursor::new(out.stdout))
            .ok()?
            .into_dictionary()
    };
    let text = |d: &plist::Dictionary, key: &str| {
        d.get(key)
            .and_then(Value::as_string)
            .unwrap_or_default()
            .to_owned()
    };
    let volume = info(&mount.to_string_lossy())?;
    // Volumes are mounted where diskutil says; a folder inside one isn't a volume.
    if Path::new(&text(&volume, "MountPoint")) != mount {
        return None;
    }
    let stores: Vec<String> = match volume.get("APFSPhysicalStores").and_then(Value::as_array) {
        Some(stores) => stores
            .iter()
            .filter_map(Value::as_dictionary)
            .map(|s| text(s, "APFSPhysicalStore"))
            .collect(),
        None => vec![text(&volume, "DeviceIdentifier")],
    };
    let mut wholes: Vec<String> = Vec::new();
    for store in stores {
        if let Some(whole) = info(&store).map(|i| text(&i, "ParentWholeDisk"))
            && !whole.is_empty()
            && !wholes.contains(&whole)
        {
            wholes.push(whole);
        }
    }
    let drives: Vec<Health> = wholes
        .iter()
        .filter_map(|whole| mac_health(whole, &info(whole)?))
        .collect();
    if drives.is_empty() {
        return None;
    }
    Some(Tools {
        mount: mount.to_owned(),
        volume: Volume::Other {
            fs_type: text(&volume, "FilesystemType"),
        },
        drives,
        scrub: None,
        trim: None,
    })
}

/// The Drive tab on Windows (WIN-H07): the health of the disks under a drive letter. Windows trims
/// and checks its drives by itself, and "Check or Optimize…" opens its own tools for that.
#[cfg(windows)]
pub fn windows_drive_tools(drive: &Path) -> Option<Tools> {
    let drives: Vec<Health> = (xx_winapi::drive_health::disks(drive).ok()?.into_iter())
        .map(windows_health)
        .collect();
    // Most sticks and virtual disks have nothing to say.
    let says = |d: &Health| d.verdict != Verdict::Unknown || d.temperature_c.is_some();
    drives.iter().any(says).then(|| Tools {
        mount: drive.to_owned(),
        volume: Volume::Other {
            fs_type: String::new(),
        },
        drives,
        scrub: None,
        trim: None,
    })
}

#[cfg(windows)]
fn windows_health(disk: xx_winapi::drive_health::Disk) -> Health {
    use xx_winapi::drive_health::Verdict as Says;
    let log = disk.nvme;
    let from_log = log.map(|log| {
        // The bits of the NVMe specification, in udisks2's words.
        let names = [
            "spare",
            "temperature",
            "degraded",
            "readonly",
            "volatile_mem",
            "pmr_readonly",
        ];
        let critical: Vec<String> = (names.iter().enumerate())
            .filter(|(bit, _)| log.critical & (1 << bit) != 0)
            .map(|(_, name)| (*name).to_owned())
            .collect();
        nvme_verdict(&critical, Some(log.worn_percent), log.media_errors, "")
    });
    let verdict = match (disk.verdict, from_log) {
        // The drive says more than Windows does.
        (_, Some(verdict)) if verdict != Verdict::Good => verdict,
        (Says::Unhealthy, _) => {
            Verdict::Failing("Windows reports the drive is failing; back it up now".into())
        }
        (Says::Warning, _) => Verdict::Warning(
            "Windows reports a problem with the drive; keep an eye on it and keep backups".into(),
        ),
        (_, Some(verdict)) => verdict,
        (Says::Healthy, None) => Verdict::Good,
        (Says::Unknown, None) => Verdict::Unknown,
    };
    Health {
        object: disk.number.to_string(),
        name: disk.name,
        serial: disk.serial,
        rotational: disk.rotational,
        temperature_c: disk.celsius.map(f64::from),
        // Virtual drives say 0.
        power_on_hours: log.map(|log| log.power_on_hours).filter(|&hours| hours > 0),
        worn_percent: log.map(|log| log.worn_percent),
        selftest: None,
        verdict,
    }
}

/// `pkexec /bin/sh -c SCRIPT sh VALUE`: the value is a positional parameter, never script text.
fn sh(script: &str, value: OsString) -> Vec<OsString> {
    vec![
        "/bin/sh".into(),
        "-c".into(),
        script.into(),
        "sh".into(),
        value,
    ]
}

/// The pkexec arguments to start a scrub.
pub fn scrub_args(tools: &Tools) -> Result<Vec<OsString>, String> {
    match &tools.volume {
        Volume::Zfs { pool } => {
            crate::format::check_pool_name(pool)?;
            Ok(sh("zpool scrub \"$1\"", pool.into()))
        }
        Volume::Btrfs => Ok(sh("btrfs scrub start \"$1\"", tools.mount.clone().into())),
        Volume::Other { .. } => Err("Only ZFS and Btrfs volumes can be scrubbed".into()),
    }
}

/// The pkexec arguments to trim free space now.
pub fn trim_args(tools: &Tools) -> Result<Vec<OsString>, String> {
    if tools.trim.is_none() {
        return Err("TRIM is only for solid-state drives".into());
    }
    match &tools.volume {
        Volume::Zfs { pool } => {
            crate::format::check_pool_name(pool)?;
            Ok(sh("zpool trim \"$1\"", pool.into()))
        }
        _ => Ok(sh("fstrim -v \"$1\"", tools.mount.clone().into())),
    }
}

/// Run a pkexec command; returns its output, or a message saying why it didn't happen.
pub fn run(args: &[OsString], what: &str) -> Result<String, String> {
    let out = std::process::Command::new("pkexec")
        .args(args)
        .output()
        .map_err(|e| format!("Couldn't run pkexec: {e}"))?;
    let stdout = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    let stderr = String::from_utf8_lossy(&out.stderr);
    tracing::info!(what, code = ?out.status.code(), stderr = %stderr.trim(), "pkexec");
    match out.status.code() {
        Some(0) => Ok(stdout),
        Some(126) | Some(127) => Err("not authorised; nothing was changed".into()),
        _ => Err(match stderr.lines().last().map(str::trim) {
            Some(why) if !why.is_empty() => format!("{what} failed: {why}"),
            _ => format!("{what} failed"),
        }),
    }
}

#[cfg(test)]
mod tests {

    /// The startup disk's health, read from diskutil; a folder inside it has no Drive tab.
    #[cfg(target_os = "macos")]
    #[test]
    #[ignore = "reads this Mac's drives"]
    fn this_macs_startup_drive() {
        let tools = mac_drive_tools(Path::new("/")).unwrap();
        eprintln!("{tools:#?}");
        assert_eq!(tools.drives.len(), 1);
        assert_eq!(tools.drives[0].object, "disk0");
        assert_ne!(tools.drives[0].verdict, Verdict::Unknown);
        assert_eq!(mac_drive_tools(Path::new("/Users")), None);
    }

    #[test]
    fn a_macs_drive_health() {
        let info = |xml: &str| {
            plist::Value::from_reader(std::io::Cursor::new(xml.as_bytes()))
                .unwrap()
                .into_dictionary()
                .unwrap()
        };
        // The MacBook's internal SSD, trimmed from `diskutil info -plist disk0`.
        let ssd = info(
            r#"<plist version="1.0"><dict><key>MediaName</key><string>APPLE SSD AP4096R</string>
<key>SolidState</key><true/><key>SMARTStatus</key><string>Verified</string>
<key>SMARTDeviceSpecificKeysMayVaryNotGuaranteed</key><dict>
<key>TEMPERATURE</key><integer>309</integer><key>PERCENTAGE_USED</key><integer>6</integer>
<key>POWER_ON_HOURS_0</key><integer>10146</integer><key>MEDIA_ERRORS_0</key><integer>0</integer>
<key>AVAILABLE_SPARE</key><integer>100</integer><key>AVAILABLE_SPARE_THRESHOLD</key><integer>99</integer>
</dict></dict></plist>"#,
        );
        let h = mac_health("disk0", &ssd).unwrap();
        assert_eq!(h.name, "APPLE SSD AP4096R");
        assert_eq!(h.verdict, Verdict::Good);
        assert_eq!(h.rotational, Some(false));
        assert_eq!(h.worn_percent, Some(6));
        assert_eq!(h.power_on_hours, Some(10146));
        assert!((h.temperature_c.unwrap() - 35.85).abs() < 0.01);

        // Spare below its threshold: the drive says it is failing.
        let low = info(
            r#"<plist version="1.0"><dict><key>SMARTStatus</key><string>Verified</string>
<key>SMARTDeviceSpecificKeysMayVaryNotGuaranteed</key><dict>
<key>AVAILABLE_SPARE</key><integer>5</integer><key>AVAILABLE_SPARE_THRESHOLD</key><integer>10</integer>
</dict></dict></plist>"#,
        );
        assert!(matches!(
            mac_health("disk4", &low).unwrap().verdict,
            Verdict::Failing(_)
        ));
        // macOS's own verdict.
        let failing = info(
            r#"<plist version="1.0"><dict><key>SMARTStatus</key><string>Failing</string></dict></plist>"#,
        );
        assert!(matches!(
            mac_health("disk5", &failing).unwrap().verdict,
            Verdict::Failing(_)
        ));
        // A USB stick tells nothing: no Drive tab.
        let stick = info(
            r#"<plist version="1.0"><dict><key>SMARTStatus</key><string>Not Supported</string></dict></plist>"#,
        );
        assert_eq!(mac_health("disk6", &stick), None);
    }
    use super::*;
    use jiff::civil::date;

    #[test]
    fn ata_verdicts() {
        assert_eq!(ata_verdict(false, 0, 0, 0, "success"), Verdict::Good);
        assert!(matches!(
            ata_verdict(true, 0, 0, 0, "success"),
            Verdict::Failing(_)
        ));
        assert_eq!(
            ata_verdict(false, 1, 0, 0, ""),
            Verdict::Failing("1 SMART value is past the failure threshold; back it up now".into())
        );
        // tank's K1K4L1AD today.
        assert_eq!(
            ata_verdict(false, 0, 0, 2, "success"),
            Verdict::Warning("2 bad sectors remapped; keep an eye on it and keep backups".into())
        );
        assert_eq!(
            ata_verdict(false, 0, 0, 0, "error_read"),
            Verdict::Warning("The last self-test failed".into())
        );
        assert!(matches!(
            ata_verdict(false, 0, 1, 0, "success"),
            Verdict::Warning(_)
        ));
    }

    #[test]
    fn nvme_verdicts() {
        assert_eq!(nvme_verdict(&[], Some(8), 0, "success"), Verdict::Good);
        assert_eq!(
            nvme_verdict(&["spare".into(), "temperature".into()], Some(8), 0, ""),
            Verdict::Failing(
                "The drive says its spare capacity is nearly used up and it is too hot".into()
            )
        );
        assert!(matches!(
            nvme_verdict(&[], Some(100), 0, ""),
            Verdict::Warning(_)
        ));
        assert!(matches!(
            nvme_verdict(&[], Some(93), 0, ""),
            Verdict::Warning(_)
        ));
        assert!(matches!(
            nvme_verdict(&[], Some(8), 3, ""),
            Verdict::Warning(_)
        ));
    }

    #[cfg(windows)]
    #[test]
    fn what_windows_and_the_drive_say_are_put_together() {
        use xx_winapi::drive_health::{Disk, NvmeLog, Verdict as Says};
        let log = |critical| NvmeLog {
            critical,
            celsius: Some(38),
            worn_percent: 8,
            power_on_hours: 9000,
            media_errors: 0,
        };
        let verdict = |verdict, nvme| {
            windows_health(Disk {
                number: 0,
                name: "Disk".into(),
                serial: String::new(),
                rotational: None,
                verdict,
                celsius: None,
                nvme,
            })
            .verdict
        };
        assert_eq!(verdict(Says::Healthy, None), Verdict::Good);
        assert_eq!(verdict(Says::Unknown, None), Verdict::Unknown);
        assert_eq!(verdict(Says::Unknown, Some(log(0))), Verdict::Good);
        assert_eq!(
            verdict(Says::Healthy, Some(log(0b1001))),
            Verdict::Failing(
                "The drive says its spare capacity is nearly used up and it has gone read-only"
                    .into()
            )
        );
        for nvme in [None, Some(log(0))] {
            assert!(matches!(
                verdict(Says::Unhealthy, nvme),
                Verdict::Failing(_)
            ));
            assert!(matches!(verdict(Says::Warning, nvme), Verdict::Warning(_)));
        }
    }

    #[test]
    fn selftest_statuses_in_words() {
        assert_eq!(selftest_words("success").as_deref(), Some("Passed"));
        assert_eq!(selftest_words("inprogress").as_deref(), Some("Running"));
        assert_eq!(
            selftest_words("aborted_no_media").as_deref(),
            Some("Interrupted")
        );
        assert_eq!(
            selftest_words("error_read").as_deref(),
            Some("Failed (error read)")
        );
        assert_eq!(selftest_words(""), None);
    }

    #[test]
    fn zpool_scan_lines() {
        // tank today.
        let tank = "  pool: tank\n state: ONLINE\n  scan: scrub repaired 0B in 17:36:53 with 0 \
                    errors on Sun Feb  8 17:53:22 2026\nconfig:\n";
        assert_eq!(
            parse_zpool_scan(tank),
            Scrub::Finished {
                date: Some(date(2026, 2, 8)),
                errors: 0,
                repaired: "0B".into(),
                took: "17:36:53".into()
            }
        );
        // zpcachyos today: never scrubbed, so no scan line at all.
        assert_eq!(
            parse_zpool_scan("  pool: zpcachyos\n state: ONLINE\nconfig:\n"),
            Scrub::Never
        );
        let running = "  scan: scrub in progress since Sun Jul 25 16:07:49 2021\n\
                       \t375G / 1.69T scanned at 2.33G/s, 52.4G / 1.69T issued at 333M/s\n\
                       \t0B repaired, 3.03% done, 01:23:23 to go\nconfig:\n";
        assert_eq!(
            parse_zpool_scan(running),
            Scrub::Running {
                percent: Some(3.03),
                left: Some("01:23:23".into())
            }
        );
        assert_eq!(
            parse_zpool_scan("  scan: scrub canceled on Mon Jul 26 10:01:03 2021\n"),
            Scrub::Canceled {
                date: Some(date(2021, 7, 26))
            }
        );
        assert_eq!(
            parse_zpool_scan("  scan: scrub paused since Mon Jul 26 10:01:03 2021\n"),
            Scrub::Paused
        );
        assert!(matches!(
            parse_zpool_scan(
                "  scan: resilvered 1.2G in 00:01:02 with 0 errors on Mon Jul 26 2021\n"
            ),
            Scrub::Resilver(_)
        ));
        assert!(matches!(
            parse_zpool_scan(
                "  scan: scrub repaired 12K in 01:00:00 with 3 errors on Mon Jul 26 10:01:03 2021\n"
            ),
            Scrub::Finished { errors: 3, .. }
        ));
    }

    #[test]
    fn btrfs_scrub_status() {
        let done = "UUID:             1234\nScrub started:    Sun Nov  9 10:00:00 2026\n\
                    Status:           finished\nDuration:         0:12:34\n\
                    Total to scrub:   100.00GiB\nRate:             135.00MiB/s\n\
                    Error summary:    no errors found\n";
        assert_eq!(
            parse_btrfs_scrub(done),
            Scrub::Finished {
                date: Some(date(2026, 11, 9)),
                errors: 0,
                repaired: String::new(),
                took: "0:12:34".into()
            }
        );
        let bad = done.replace("no errors found", "csum=3 read=1\n  Corrected: 4");
        assert!(matches!(
            parse_btrfs_scrub(&bad),
            Scrub::Finished { errors: 4, .. }
        ));
        let running = "UUID:             1234\nScrub started:    Sun Nov  9 10:00:00 2026\n\
                       Status:           running\nTime left:        0:05:00\n\
                       Bytes scrubbed:   50.00GiB  (50.00%)\n";
        assert_eq!(
            parse_btrfs_scrub(running),
            Scrub::Running {
                percent: Some(50.),
                left: Some("0:05:00".into())
            }
        );
        assert_eq!(
            parse_btrfs_scrub("UUID: 1\n\tno stats available\n"),
            Scrub::Never
        );
        assert!(matches!(
            parse_btrfs_scrub(
                "ERROR: getting dev info for scrub failed: Operation not permitted\n"
            ),
            Scrub::Unknown(_)
        ));
    }

    #[test]
    fn overdue_scrubs() {
        let done = |d| Scrub::Finished {
            date: Some(d),
            errors: 0,
            repaired: "0B".into(),
            took: String::new(),
        };
        let today = date(2026, 12, 3);
        assert_eq!(scrub_overdue(&done(date(2026, 2, 8)), today), Some(298));
        assert_eq!(scrub_overdue(&done(date(2026, 11, 20)), today), None);
        assert_eq!(scrub_overdue(&Scrub::Never, today), None);
    }

    #[test]
    fn volumes_map_to_their_devices() {
        let vdevs = vec![
            ("tank".to_owned(), PathBuf::from("/dev/sda1")),
            ("tank".to_owned(), PathBuf::from("/dev/sdb1")),
            ("zpcachyos".to_owned(), PathBuf::from("/dev/nvme0n1p2")),
        ];
        assert_eq!(
            devices_of("zfs", "tank/ebooks", &vdevs),
            (
                Volume::Zfs {
                    pool: "tank".into()
                },
                vec![PathBuf::from("/dev/sda1"), PathBuf::from("/dev/sdb1")]
            )
        );
        assert_eq!(
            devices_of("ext4", "/dev/nvme1n1p2", &vdevs).1,
            [PathBuf::from("/dev/nvme1n1p2")]
        );
        assert_eq!(devices_of("btrfs", "/dev/sdc1", &vdevs).0, Volume::Btrfs);
    }

    fn tools(volume: Volume, trim: Option<Trim>) -> Tools {
        Tools {
            mount: PathBuf::from("/mnt/my data"),
            volume,
            drives: Vec::new(),
            scrub: None,
            trim,
        }
    }

    #[test]
    fn actions_pass_values_as_parameters() {
        let zfs = tools(
            Volume::Zfs {
                pool: "tank".into(),
            },
            Some(Trim::Off),
        );
        assert_eq!(
            scrub_args(&zfs).unwrap(),
            ["/bin/sh", "-c", "zpool scrub \"$1\"", "sh", "tank"].map(OsString::from)
        );
        assert_eq!(trim_args(&zfs).unwrap()[2], "zpool trim \"$1\"");
        let ext4 = tools(
            Volume::Other {
                fs_type: "ext4".into(),
            },
            Some(Trim::Weekly),
        );
        assert_eq!(trim_args(&ext4).unwrap()[4], "/mnt/my data");
        assert!(scrub_args(&ext4).is_err());
        let btrfs = tools(Volume::Btrfs, None);
        assert_eq!(scrub_args(&btrfs).unwrap()[4], "/mnt/my data");
        assert!(trim_args(&btrfs).is_err(), "spinning disks get no TRIM");
        let bad = tools(Volume::Zfs { pool: "-f".into() }, Some(Trim::Off));
        assert!(scrub_args(&bad).is_err() && trim_args(&bad).is_err());
    }

    #[test]
    fn trim_needs_every_drive_solid_state() {
        let drive = |rotational| Health {
            object: String::new(),
            name: String::new(),
            serial: String::new(),
            rotational,
            temperature_c: None,
            power_on_hours: None,
            worn_percent: None,
            selftest: None,
            verdict: Verdict::Unknown,
        };
        assert!(trim_applies(&[drive(Some(false)), drive(Some(false))]));
        assert!(!trim_applies(&[drive(Some(false)), drive(Some(true))]));
        assert!(
            !trim_applies(&[drive(None)]),
            "a USB stick may not support it"
        );
        assert!(!trim_applies(&[]));
    }
}
