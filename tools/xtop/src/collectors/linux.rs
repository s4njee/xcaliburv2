//! Read-only Linux GPU adapters using DRM sysfs. No subprocesses or privileged helpers.
//!
//! amdgpu exposes utilization, VRAM, temperature, power and clocks directly. i915/xe
//! expose clocks and power, but utilization needs the perf PMU, which usually needs
//! elevated privileges, so it is reported as unavailable rather than guessed.
use crate::model::Gpu;
use std::{
    fs,
    path::{Path, PathBuf},
};

const DRM: &str = "/sys/class/drm";
const LOOK_AGAIN: std::time::Duration = std::time::Duration::from_secs(10);

/// A GPU reading plus a stable key (PCI slot) for history bookkeeping.
pub struct Reading {
    pub key: String,
    pub gpu: Gpu,
}

struct Device {
    key: String,
    name: String,
    driver: String,
    card: PathBuf,
    device: PathBuf,
    hwmon: Option<PathBuf>,
    pmu: Vec<super::intel_pmu::Engine>,
}

#[derive(Default)]
pub struct GpuProbe {
    devices: Vec<Device>,
    /// When to look for devices again: some come late, or go and come back.
    look: Option<std::time::Instant>,
    nvml: Option<super::nvml::Nvml>,
}

impl GpuProbe {
    pub fn sample(&mut self) -> Result<Vec<Reading>, String> {
        let gone = self.devices.iter().any(|device| !device.device.exists());
        let nothing = self.devices.is_empty() && self.nvml.is_none();
        if (gone || nothing) && self.look.is_none_or(|at| at.elapsed() >= LOOK_AGAIN) {
            self.look = Some(std::time::Instant::now());
            self.devices = discover(Path::new(DRM));
            self.nvml = super::nvml::Nvml::load();
        }
        let mut readings: Vec<Reading> = self
            .devices
            .iter_mut()
            .map(|device| {
                let mut reading = read(device);
                if reading.gpu.utilization.is_none() {
                    let utilization = device
                        .pmu
                        .iter_mut()
                        .filter_map(|p| p.sample())
                        .reduce(f64::max);
                    if let Some(v) = utilization {
                        reading.gpu.utilization = Some(v.round() as u64);
                        reading.gpu.status = "i915 perf PMU engine busy".into();
                    }
                }
                reading
            })
            .collect();
        if let Some(nvml) = &self.nvml {
            for reading in nvml.sample() {
                if let Some(i) = readings.iter().position(|r| r.key == reading.key) {
                    readings[i] = reading;
                } else {
                    readings.push(reading);
                }
            }
        }
        if readings.is_empty() {
            return Err("No DRM GPU or NVML device found".into());
        }
        // Discrete cards (largest VRAM) first: that is usually the interesting one.
        readings.sort_by_key(|r| std::cmp::Reverse(r.gpu.memory_total.unwrap_or(0)));
        Ok(readings)
    }
}

fn discover(root: &Path) -> Vec<Device> {
    let Ok(entries) = fs::read_dir(root) else {
        return Vec::new();
    };
    let mut cards: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .and_then(|n| n.strip_prefix("card"))
                .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
        })
        .collect();
    cards.sort();
    let ids = PciIds::load();
    let mut seen = std::collections::HashSet::new();
    cards
        .into_iter()
        .filter_map(|card| {
            let device = card.join("device");
            let real = fs::canonicalize(&device).ok()?;
            let key = real.file_name()?.to_string_lossy().into_owned();
            if !seen.insert(key.clone()) {
                return None;
            }
            let driver = fs::read_link(device.join("driver"))
                .ok()
                .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
                .unwrap_or_default();
            let vendor = read_hex(&device.join("vendor"));
            let product = read_hex(&device.join("device"));
            let hwmon = fs::read_dir(device.join("hwmon"))
                .ok()
                .and_then(|mut d| d.find_map(|e| e.ok().map(|e| e.path())));
            let name = read_trimmed(&device.join("product_name"))
                .filter(|n| !n.is_empty())
                .or_else(|| ids.name(vendor?, product?))
                .unwrap_or_else(|| {
                    format!(
                        "{} {}",
                        vendor.map_or("GPU", vendor_name),
                        card.file_name().unwrap_or_default().to_string_lossy()
                    )
                });
            let pmu = if matches!(driver.as_str(), "i915" | "xe") {
                super::intel_pmu::Engine::discover(&key)
            } else {
                Vec::new()
            };
            Some(Device {
                key,
                name: crate::model::safe_text(&name),
                driver,
                card,
                device,
                hwmon,
                pmu,
            })
        })
        .collect()
}

fn read(device: &Device) -> Reading {
    let mut gpu = Gpu {
        name: device.name.clone(),
        ..Default::default()
    };
    // Reading most attributes resumes a runtime-suspended GPU, which costs
    // power on laptops. A suspended GPU is idle by definition.
    if read_trimmed(&device.device.join("power/runtime_status")).as_deref() == Some("suspended") {
        gpu.utilization = Some(0);
        gpu.status = format!("{} · runtime suspended", device.driver);
        return Reading {
            key: device.key.clone(),
            gpu,
        };
    }
    let hwmon = device.hwmon.as_deref();
    gpu.temperature_c = hwmon
        .and_then(|h| read_u64(&h.join("temp1_input")))
        .map(|v| v as f64 / 1000.0);
    gpu.power_w = hwmon
        .and_then(|h| {
            read_u64(&h.join("power1_average")).or_else(|| read_u64(&h.join("power1_input")))
        })
        .map(|v| v as f64 / 1_000_000.0);
    match device.driver.as_str() {
        "amdgpu" | "radeon" => {
            gpu.utilization =
                read_u64(&device.device.join("gpu_busy_percent")).filter(|v| *v <= 100);
            gpu.memory_used = read_u64(&device.device.join("mem_info_vram_used"));
            gpu.memory_total = read_u64(&device.device.join("mem_info_vram_total"));
            gpu.clock_mhz = hwmon
                .and_then(|h| read_u64(&h.join("freq1_input")))
                .map(|hz| hz / 1_000_000);
            gpu.status = if gpu.utilization.is_some() {
                format!("{} · gpu_busy_percent", device.driver)
            } else {
                format!("{}: gpu_busy_percent unavailable", device.driver)
            };
        }
        "i915" | "xe" => {
            gpu.clock_mhz = read_u64(&device.card.join("gt_act_freq_mhz"))
                .or_else(|| read_u64(&device.device.join("tile0/gt0/freq0/act_freq")));
            gpu.status = format!(
                "{}: no readable perf PMU or DRM client counters access",
                device.driver
            );
        }
        "nvidia" => gpu.status = "nvidia: NVML support not implemented yet".into(),
        "" => gpu.status = "no kernel driver bound".into(),
        other => gpu.status = format!("{other}: utilization not exposed"),
    }
    Reading {
        key: device.key.clone(),
        gpu,
    }
}

/// `num_threads` from `/proc/PID/stat` (field 20). The command name in field 2 may
/// contain spaces or parentheses, so parsing starts after its last `)`.
pub fn thread_count(pid: u32) -> Option<u32> {
    let stat = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    parse_thread_count(&stat)
}

fn parse_thread_count(stat: &str) -> Option<u32> {
    stat[stat.rfind(')')? + 1..]
        .split_whitespace()
        .nth(17)?
        .parse()
        .ok()
}

fn read_trimmed(path: &Path) -> Option<String> {
    fs::read_to_string(path).ok().map(|s| s.trim().to_owned())
}

fn read_u64(path: &Path) -> Option<u64> {
    read_trimmed(path)?.parse().ok()
}

fn read_hex(path: &Path) -> Option<u16> {
    u16::from_str_radix(read_trimmed(path)?.trim_start_matches("0x"), 16).ok()
}

fn vendor_name(vendor: u16) -> &'static str {
    match vendor {
        0x1002 => "AMD",
        0x10de => "NVIDIA",
        0x8086 => "Intel",
        0x106b => "Apple",
        _ => "GPU",
    }
}

/// Minimal reader for the system PCI ID database, read once at discovery.
struct PciIds(Option<String>);

impl PciIds {
    fn load() -> Self {
        Self(
            [
                "/usr/share/hwdata/pci.ids",
                "/usr/share/misc/pci.ids",
                "/usr/share/pci.ids",
            ]
            .iter()
            .find_map(|p| fs::read_to_string(p).ok()),
        )
    }

    fn name(&self, vendor: u16, device: u16) -> Option<String> {
        lookup(self.0.as_deref()?, vendor, device)
    }
}

/// Prefers the marketing name in brackets, e.g. `Navi 48 [Radeon RX 9070]` → `Radeon RX 9070`.
pub fn lookup(db: &str, vendor: u16, device: u16) -> Option<String> {
    let vendor_tag = format!("{vendor:04x}  ");
    let device_tag = format!("\t{device:04x}  ");
    let mut in_vendor = false;
    for line in db.lines() {
        if line.starts_with('#') || line.is_empty() {
            continue;
        }
        if !line.starts_with('\t') {
            if in_vendor {
                return None;
            }
            in_vendor = line.starts_with(&vendor_tag);
        } else if in_vendor && let Some(name) = line.strip_prefix(&device_tag) {
            let name = name.trim();
            let short = name
                .rfind('[')
                .and_then(|start| name[start + 1..].strip_suffix(']'))
                .filter(|s| !s.is_empty())
                .unwrap_or(name);
            let vendor = vendor_name(vendor);
            return Some(if short.contains(vendor) || vendor == "GPU" {
                short.to_owned()
            } else {
                format!("{vendor} {short}")
            });
        }
    }
    None
}

pub struct ProcessStat {
    pub started: u64,
    pub nice: i32,
    pub threads: u32,
}
pub fn process_stat(pid: u32) -> Option<ProcessStat> {
    let stat = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let fields: Vec<_> = stat[stat.rfind(')')? + 1..].split_whitespace().collect();
    Some(ProcessStat {
        started: fields.get(19)?.parse().ok()?,
        nice: fields.get(16)?.parse().ok()?,
        threads: fields.get(17)?.parse().ok()?,
    })
}
pub struct ProcessIdentity {
    pub started: u64,
    pub uid: u32,
    pub nice: i32,
}
/// Read fresh real ownership for actions; ordinary collection reuses sysinfo's
/// ownership metadata and parses start identity/nice/thread count in one read.
pub fn process_identity(pid: u32) -> Option<ProcessIdentity> {
    let stat = process_stat(pid)?;
    let status = fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
    let uid = status
        .lines()
        .find_map(|l| l.strip_prefix("Uid:"))?
        .split_whitespace()
        .next()?
        .parse()
        .ok()?;
    Some(ProcessIdentity {
        started: stat.started,
        nice: stat.nice,
        uid,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const DB: &str = "# comment\n1002  Advanced Micro Devices, Inc. [AMD/ATI]\n\t164e  Raphael\n\t7550  Navi 48 [Radeon RX 9070/9070 XT/9070 GRE]\n\t\t1002 0001  Sub\n10de  NVIDIA Corporation\n\t2684  AD102 [GeForce RTX 4090]\n";

    #[test]
    fn stat_thread_count_survives_odd_command_names() {
        let stat = "1234 (a) b (c)) S 1 1234 1234 0 -1 4194560 100 0 0 0 5 3 0 0 20 0 7 0 100 0 0";
        assert_eq!(parse_thread_count(stat), Some(7));
        assert_eq!(thread_count(std::process::id()).map(|n| n >= 1), Some(true));
    }

    #[test]
    fn pci_ids_prefer_marketing_names() {
        assert_eq!(
            lookup(DB, 0x1002, 0x7550).as_deref(),
            Some("AMD Radeon RX 9070/9070 XT/9070 GRE")
        );
        assert_eq!(lookup(DB, 0x1002, 0x164e).as_deref(), Some("AMD Raphael"));
        assert_eq!(
            lookup(DB, 0x10de, 0x2684).as_deref(),
            Some("NVIDIA GeForce RTX 4090")
        );
        assert_eq!(lookup(DB, 0x10de, 0x7550), None);
    }

    #[test]
    fn fake_amdgpu_sysfs_tree_is_read() {
        let root = std::env::temp_dir().join(format!("xtop-drm-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let pci = root.join("pci/0000:03:00.0");
        let hwmon = pci.join("hwmon/hwmon3");
        fs::create_dir_all(&hwmon).unwrap();
        fs::create_dir_all(root.join("drivers/amdgpu")).unwrap();
        fs::create_dir_all(root.join("drm/card1")).unwrap();
        std::os::unix::fs::symlink(&pci, root.join("drm/card1/device")).unwrap();
        std::os::unix::fs::symlink(root.join("drivers/amdgpu"), pci.join("driver")).unwrap();
        // A connector directory must not be mistaken for a card.
        fs::create_dir_all(root.join("drm/card1-DP-1")).unwrap();
        for (file, value) in [
            ("vendor", "0x1002"),
            ("device", "0x7550"),
            ("product_name", "Test Radeon"),
            ("gpu_busy_percent", "42"),
            ("mem_info_vram_used", "1073741824"),
            ("mem_info_vram_total", "17179869184"),
        ] {
            fs::write(pci.join(file), value).unwrap();
        }
        for (file, value) in [
            ("temp1_input", "58000"),
            ("power1_average", "35000000"),
            ("freq1_input", "1429000000"),
        ] {
            fs::write(hwmon.join(file), value).unwrap();
        }
        let devices = discover(&root.join("drm"));
        assert_eq!(devices.len(), 1);
        let reading = read(&devices[0]);
        let _ = fs::remove_dir_all(&root);
        assert_eq!(reading.key, "0000:03:00.0");
        assert_eq!(reading.gpu.name, "Test Radeon");
        assert_eq!(reading.gpu.utilization, Some(42));
        assert_eq!(reading.gpu.memory_used, Some(1 << 30));
        assert_eq!(reading.gpu.memory_total, Some(16 << 30));
        assert_eq!(reading.gpu.temperature_c, Some(58.0));
        assert_eq!(reading.gpu.power_w, Some(35.0));
        assert_eq!(reading.gpu.clock_mhz, Some(1429));
    }
}
