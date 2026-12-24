use serde::{Deserialize, Serialize};
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ProcessId {
    pub pid: u32,
    pub started: u64,
}

#[derive(Clone, Debug, Default)]
pub struct Process {
    pub id: ProcessId,
    pub name: String,
    pub owner: String,
    pub uid: Option<u32>,
    pub parent: Option<u32>,
    pub status: String,
    pub command: Option<String>,
    pub cpu: Option<f64>,
    pub rss_mib: Option<u64>,
    pub threads: Option<u32>,
    pub disk_mib: Option<f64>,
    pub path: Option<String>,
    pub elapsed: Option<u64>,
    pub nice: Option<i32>,
    pub gpu: Option<f64>,
    pub gpu_memory: Option<u64>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Gpu {
    pub device_key: String,
    pub name: String,
    pub utilization: Option<u64>,
    pub history: Vec<Option<u64>>,
    pub status: String,
    /// Dedicated (or driver-reported) video memory, in bytes.
    pub memory_used: Option<u64>,
    pub memory_total: Option<u64>,
    pub temperature_c: Option<f64>,
    pub power_w: Option<f64>,
    pub clock_mhz: Option<u64>,
    pub encoder: Option<u64>,
    pub decoder: Option<u64>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct MemoryStats {
    pub total: Option<u64>,
    pub used: Option<u64>,
    pub swap: Option<u64>,
    pub wired: Option<u64>,
    pub compressed: Option<u64>,
    pub pressure: Option<String>,
    pub available: Option<u64>,
    pub cached: Option<u64>,
    pub buffers: Option<u64>,
    pub free: Option<u64>,
    pub app: Option<u64>,
    pub swap_total: Option<u64>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct IoStats {
    pub label: String,
    pub read: Option<f64>,
    pub write: Option<f64>,
    pub status: String,
    pub scale: u64,
    pub read_history: Vec<Option<u64>>,
    pub write_history: Vec<Option<u64>>,
    pub read_scale: u64,
    pub write_scale: u64,
    pub received: Option<u64>,
    pub transmitted: Option<u64>,
    pub address: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct SystemStats {
    pub frequency_mhz: Option<u64>,
    pub frequency_nominal: bool,
    pub temperature_c: Option<f64>,
    pub sensor_status: String,
    pub load: [f64; 3],
    pub uptime: u64,
    pub hostname: String,
    pub battery: Option<(u64, String)>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Mount {
    pub name: String,
    pub device: String,
    pub total: u64,
    pub free: u64,
    pub read_only: bool,
}

/// What the whole machine draws, measured at its plug.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Wall {
    pub watts: f64,
    pub today_wh: Option<f64>,
    pub month_wh: Option<f64>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Snapshot {
    pub cpu: Vec<Option<u64>>,
    pub cpu_total: Option<f64>,
    pub cpu_user: Option<f64>,
    pub cpu_system: Option<f64>,
    pub cpu_idle: Option<f64>,
    pub cpu_iowait: Option<f64>,
    pub core_histories: Vec<Vec<Option<u64>>>,
    pub system: SystemStats,
    pub mounts: Vec<Mount>,
    pub disks: Vec<IoStats>,
    pub drives: Vec<crate::drives::Drive>,
    /// Who uses the drive that is looked into (`drives::Order`).
    pub drive_users: Option<crate::drives::Users>,
    pub interfaces: Vec<IoStats>,
    /// The GPU shown in the panel; `gpus` holds every detected device.
    pub gpu: Gpu,
    pub gpus: Vec<Gpu>,
    pub memory: Vec<Option<u64>>,
    pub memory_stats: MemoryStats,
    pub disk: Vec<Option<u64>>,
    pub disk_stats: IoStats,
    pub network: Vec<Option<u64>>,
    pub network_stats: IoStats,
    pub cores: Vec<u64>,
    pub wall: Option<Wall>,
    /// Sent apart, and only what changed (`remote::wire`).
    #[serde(skip)]
    pub processes: Vec<Process>,
    /// By this machine's clock, also for another machine's snapshot.
    #[serde(skip)]
    pub captured: Option<std::time::SystemTime>,
    /// The same moment by the sampler's own clock, which only goes forward.
    #[serde(skip)]
    pub at: std::time::Duration,
    #[serde(skip)]
    pub fixture: bool,
    pub status: String,
    pub collection_ms: u128,
    /// How long each part of the collection took, in microseconds.
    pub stages: Vec<(String, u64)>,
    /// Why the list of file systems is old, if it is.
    pub mount_status: Option<String>,
}

impl Snapshot {
    pub fn age(&self) -> Option<std::time::Duration> {
        self.captured.and_then(|at| at.elapsed().ok())
    }

    pub fn fixture() -> Self {
        let entries = [
            (
                "cargo",
                4281,
                "sanjee",
                Some(178.3),
                Some(864),
                Some(19),
                Some(4.7),
            ),
            (
                "WindowServer",
                312,
                "_windowserver",
                Some(39.1),
                Some(421),
                Some(24),
                Some(0.2),
            ),
            (
                "Safari Web Content",
                7712,
                "sanjee",
                Some(18.4),
                Some(1260),
                Some(16),
                Some(0.6),
            ),
            (
                "Zed",
                2931,
                "sanjee",
                Some(12.8),
                Some(642),
                Some(38),
                Some(1.8),
            ),
            (
                "kernel_task",
                0,
                "root",
                Some(8.6),
                Some(284),
                Some(220),
                None,
            ),
            (
                "Safari",
                7680,
                "sanjee",
                Some(7.2),
                Some(382),
                Some(23),
                Some(0.3),
            ),
            (
                "mds_stores",
                541,
                "root",
                Some(6.5),
                Some(193),
                Some(12),
                Some(8.9),
            ),
            (
                "Terminal",
                1892,
                "sanjee",
                Some(4.1),
                Some(108),
                Some(9),
                Some(0.1),
            ),
            (
                "Finder",
                691,
                "sanjee",
                Some(2.8),
                Some(184),
                Some(7),
                Some(0.4),
            ),
            (
                "coreaudiod",
                442,
                "_coreaudiod",
                Some(1.9),
                Some(36),
                Some(10),
                Some(0.0),
            ),
            (
                "photolibraryd",
                1138,
                "sanjee",
                Some(1.2),
                Some(242),
                Some(14),
                Some(0.7),
            ),
            (
                "xtop",
                9042,
                "sanjee",
                Some(0.7),
                Some(78),
                Some(8),
                Some(0.0),
            ),
            (
                "Dock",
                685,
                "sanjee",
                Some(0.4),
                Some(67),
                Some(5),
                Some(0.0),
            ),
            (
                "bluetoothd",
                364,
                "root",
                Some(0.3),
                Some(22),
                Some(6),
                Some(0.0),
            ),
            (
                "sharingd",
                801,
                "sanjee",
                Some(0.2),
                Some(31),
                Some(5),
                Some(0.0),
            ),
            (
                "解析サービス — very long Unicode process name",
                8801,
                "sanjee",
                Some(0.2),
                Some(43),
                Some(4),
                Some(0.0),
            ),
            (
                "launchd",
                1,
                "root",
                Some(0.1),
                Some(14),
                Some(4),
                Some(0.0),
            ),
            (
                "distnoted",
                609,
                "sanjee",
                Some(0.1),
                Some(12),
                Some(4),
                Some(0.0),
            ),
            (
                "cfprefsd",
                621,
                "sanjee",
                Some(0.1),
                Some(17),
                Some(3),
                Some(0.0),
            ),
            (
                "runningboardd",
                401,
                "root",
                Some(0.0),
                Some(27),
                Some(6),
                Some(0.0),
            ),
            (
                "notifyd",
                339,
                "root",
                Some(0.0),
                Some(8),
                Some(2),
                Some(0.0),
            ),
            ("logd", 324, "root", Some(0.0), Some(38), Some(4), Some(0.0)),
            (
                "opendirectoryd",
                381,
                "root",
                Some(0.0),
                Some(22),
                Some(5),
                Some(0.0),
            ),
            (
                "powerd",
                403,
                "root",
                Some(0.0),
                Some(14),
                Some(3),
                Some(0.0),
            ),
            (
                "trustd",
                484,
                "_trustd",
                Some(0.0),
                Some(28),
                Some(3),
                Some(0.0),
            ),
            (
                "securityd",
                360,
                "root",
                Some(0.0),
                Some(19),
                Some(4),
                Some(0.0),
            ),
            ("sandboxed-helper", 9321, "other", None, None, None, None),
            ("unavailable-service", 9344, "root", None, None, None, None),
        ];
        let processes = entries
            .into_iter()
            .enumerate()
            .map(
                |(i, (name, pid, owner, cpu, rss_mib, threads, disk_mib))| Process {
                    id: ProcessId {
                        pid,
                        started: 1_700_000_000 + i as u64,
                    },
                    name: name.into(),
                    owner: owner.into(),
                    uid: Some(if owner == "root" {
                        0
                    } else if owner == "sanjee" {
                        501
                    } else {
                        u32::MAX
                    }),
                    parent: if pid == 1 || pid == 0 {
                        None
                    } else if pid == 7712 {
                        Some(7680)
                    } else if pid == 4281 {
                        Some(9042)
                    } else {
                        Some(1)
                    },
                    status: "Running".into(),
                    command: Some(name.into()),
                    cpu,
                    rss_mib,
                    threads,
                    disk_mib,
                    path: (pid > 600)
                        .then(|| format!("/Applications/{name}.app/Contents/MacOS/{name}")),
                    elapsed: Some(3600),
                    ..Default::default()
                },
            )
            .collect();
        let mut gpu_history = series(60, 7, 100);
        gpu_history[59] = 67;
        let mut fixture = Self {
            cpu: vec![
                12, 14, 13, 11, 15, 13, 16, 12, 14, 13, 15, 16, 15, 18, 17, 19, 22, 28, 26, 32, 37,
                34, 41, 49, 45, 53, 50, 59, 64, 58, 72, 68, 61, 55, 63, 70, 66, 77, 71, 65, 58, 62,
                55, 49, 53, 59, 51, 46, 54, 50, 44, 48, 53, 46, 40, 43, 49, 45, 44, 43,
            ]
            .into_iter()
            .map(Some)
            .collect(),
            cpu_total: Some(42.6),
            cpu_user: Some(36.5),
            cpu_system: Some(6.1),
            cpu_idle: Some(57.4),
            gpu: Gpu {
                name: "Apple GPU".into(),
                utilization: Some(67),
                history: gpu_history.into_iter().map(Some).collect(),
                status: "fixture".into(),
                ..Default::default()
            },
            memory: series(60, 9, 18)
                .into_iter()
                .map(|v| Some(v + 43))
                .collect(),
            memory_stats: MemoryStats {
                total: Some(32 * 1024 * 1024 * 1024),
                used: Some((18.4 * 1024.0 * 1024.0 * 1024.0) as u64),
                swap: Some(512 * 1024 * 1024),
                swap_total: Some(8 * 1024 * 1024 * 1024),
                wired: Some((3.1 * 1024.0 * 1024.0 * 1024.0) as u64),
                compressed: Some((1.6 * 1024.0 * 1024.0 * 1024.0) as u64),
                pressure: Some("NORMAL".into()),
                ..Default::default()
            },
            disk: series(60, 2, 32)
                .into_iter()
                .map(|v| Some(v * 1024 * 1024))
                .collect(),
            disk_stats: IoStats {
                label: "process I/O".into(),
                read: Some(24.8 * 1048576.0),
                write: Some(8.2 * 1048576.0),
                status: "fixture".into(),
                scale: 32 * 1048576,
                ..Default::default()
            },
            network: series(60, 12, 60)
                .into_iter()
                .map(|v| Some(v * 1048576 / 10))
                .collect(),
            network_stats: IoStats {
                label: "en0".into(),
                read: Some(3.4 * 1048576.0),
                write: Some(148.0 * 1024.0),
                status: "fixture".into(),
                scale: 6 * 1048576,
                ..Default::default()
            },
            cores: vec![81, 68, 53, 44, 36, 28, 18, 13],
            processes,
            fixture: true,
            status: "fixture".into(),
            ..Self::default()
        };
        fixture.core_histories = fixture
            .cores
            .iter()
            .map(|&v| series(60, v, 100).into_iter().map(Some).collect())
            .collect();
        fixture.memory_stats.app = Some(12 << 30);
        fixture.memory_stats.cached = Some(2 << 30);
        for (stats, seed) in [
            (&mut fixture.disk_stats, 2),
            (&mut fixture.network_stats, 12),
        ] {
            stats.read_history = series(60, seed, 32)
                .into_iter()
                .map(|v| Some(v * 1048576))
                .collect();
            stats.write_history = series(60, seed + 3, 8)
                .into_iter()
                .map(|v| Some(v * 1048576))
                .collect();
            if let Some(last) = stats.read_history.last_mut() {
                *last = stats.read.map(|v| v.round() as u64);
            }
            if let Some(last) = stats.write_history.last_mut() {
                *last = stats.write.map(|v| v.round() as u64);
            }
            stats.read_scale = 40 * 1048576;
            stats.write_scale = 10 * 1048576;
            stats.received = Some(2 << 30);
            stats.transmitted = Some(100 << 20);
            stats.address = Some("192.0.2.10".into());
        }
        fixture.disk_stats.label = "all physical disks".into();
        fixture.disks = vec![fixture.disk_stats.clone()];
        fixture.disks[0].label = "disk0".into();
        fixture.mounts = vec![Mount {
            name: "/".into(),
            device: "disk0".into(),
            total: 1 << 40,
            free: 1 << 39,
            read_only: false,
        }];
        fixture.interfaces = vec![fixture.network_stats.clone()];
        (fixture.drives, fixture.drive_users) = crate::drives::fixture();
        fixture
    }
}

pub(crate) fn series(length: usize, seed: u64, max: u64) -> Vec<u64> {
    (0..length)
        .map(|i| {
            let wave = ((i as f64 + seed as f64) * 0.27).sin().abs();
            let bump = if (i as u64 + seed) % 17 < 3 { 0.3 } else { 0.0 };
            ((0.15 + wave * 0.55 + bump) * max as f64).min(max as f64) as u64
        })
        .collect()
}

/// Strip terminal escape sequences and controls before applying display-width limits.
pub fn safe_text(input: &str) -> String {
    let mut output = String::new();
    let mut chars = input.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\u{1b}' {
            match chars.next() {
                Some('[') => {
                    for next in chars.by_ref() {
                        if ('@'..='~').contains(&next) {
                            break;
                        }
                    }
                }
                Some(']') => {
                    while let Some(next) = chars.next() {
                        if next == '\u{7}' || (next == '\u{1b}' && chars.next() == Some('\\')) {
                            break;
                        }
                    }
                }
                _ => {}
            }
        } else if ch.is_control() {
            output.push(' ');
        } else {
            output.push(ch);
        }
    }
    output
}

pub fn truncate(input: &str, width: usize, ascii: bool) -> String {
    let input = safe_text(input);
    if input.width() <= width {
        return input;
    }
    if width == 0 {
        return String::new();
    }
    let suffix = if ascii { "~" } else { "…" };
    let available = width.saturating_sub(suffix.width());
    let mut output = String::new();
    for grapheme in input.graphemes(true) {
        if output.width() + grapheme.width() > available {
            break;
        }
        output.push_str(grapheme);
    }
    output.push_str(suffix);
    output
}

pub fn memory(value: Option<u64>, ascii: bool) -> String {
    match value {
        Some(mib) if mib >= 1024 => format!("{:.2} GiB", mib as f64 / 1024.0),
        Some(mib) => format!("{mib} MiB"),
        None => if ascii { "--" } else { "—" }.into(),
    }
}
