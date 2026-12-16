//! Measurements shared by host samplers and worker protocols.

use serde::{Deserialize, Serialize};

/// Host and graphics-card measurements from the same sample interval.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HostSample {
    pub host: HostStats,
    #[serde(default)]
    pub gpus: Vec<GpuStats>,
}

/// One sample of a worker's machine. Rates and CPU use are averages since the previous sample.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct HostStats {
    /// Busy percent of each logical CPU, 0-100, by CPU number.
    pub cpus: Vec<u8>,
    /// The CPUs the worker and its encoders may run on (its affinity).
    #[serde(default)]
    pub allowed: Vec<u16>,
    /// The average clock of the CPUs, in MHz.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mhz: Option<u32>,
    /// The CPU package temperature.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub temp_c: Option<f32>,
    /// The 1, 5 and 15 minute load averages.
    pub load: [f64; 3],
    pub mem_total: u64,
    pub mem_available: u64,
    pub swap_total: u64,
    pub swap_free: u64,
    /// Bytes per second over the network interfaces, loopback and virtual ones left out.
    pub net_rx: u64,
    pub net_tx: u64,
    /// Bytes per second read from and written to the disks.
    pub disk_read: u64,
    pub disk_write: u64,
    pub uptime_secs: u64,
    /// Temperatures by sensor: the CPU, its dies, the GPU, NVMe drives, memory, NICs, hard disks.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub temps: Vec<Temp>,
    /// The clock of each logical CPU, in MHz, by CPU number.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cpu_mhz: Vec<u16>,
    /// Pressure stall: the percent of the last 10 s in which some task waited for CPU, memory or
    /// I/O.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub psi: Option<[f32; 3]>,
    /// Runnable tasks, and all tasks.
    #[serde(default)]
    pub procs_running: u32,
    #[serde(default)]
    pub procs_total: u32,
    /// Page cache and buffers, and the ZFS ARC, in bytes.
    #[serde(default)]
    pub mem_cached: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub zfs_arc: Option<u64>,
    /// The busiest network interface now.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub top_net: Option<NetLink>,
    /// The busiest disk now, and how many disks there are.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub top_disk: Option<DiskBusy>,
    #[serde(default)]
    pub disks: u32,
    /// Physical cores the worker may run on, and the machine's.
    #[serde(default)]
    pub cores: u32,
    #[serde(default)]
    pub cores_total: u32,
    /// The CPU package's power draw, in watts (RAPL), where it is readable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpu_watts: Option<f32>,
}

/// A temperature sensor: `cpu`, `ccd1`, `gpu`, `nvme0`, `dimm`, `enp20s0`, `hdd`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Temp {
    pub label: String,
    pub celsius: f32,
    /// Sensors this one stands for, when it is the hottest of several (memory, hard disks).
    #[serde(default = "one", skip_serializing_if = "is_one")]
    pub count: u32,
}

fn one() -> u32 {
    1
}

fn is_one(n: &u32) -> bool {
    *n == 1
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct NetLink {
    pub name: String,
    /// The link speed in Mb/s, when the interface reports one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mbps: Option<u32>,
    pub rx: u64,
    pub tx: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct DiskBusy {
    pub name: String,
    /// Percent of the time the disk had I/O in flight.
    pub busy: u8,
}

/// Data exposed by a graphics card driver through sysfs.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GpuStats {
    pub device: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub load_percent: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub temp_c: Option<f32>,
    /// The card's power draw.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub watts: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub memory_used: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub memory_total: Option<u64>,
}
