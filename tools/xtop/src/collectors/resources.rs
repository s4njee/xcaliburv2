//! Resource counters and histories shared by native platform adapters.
use crate::{
    history::{CounterRate, Series, autoscale},
    model::{IoStats, MemoryStats, Snapshot},
};
use std::{collections::HashMap, time::Duration};

#[derive(Default)]
pub(super) struct PlatformStats {
    // user, system, idle, iowait, steal. Guest time is already included in user.
    pub ticks: Option<Vec<[u64; 5]>>,
    pub has_iowait: bool,
    pub memory: MemoryStats,
    pub frequency: Option<u64>,
    /// The clock is what the maker says, not what was measured.
    pub nominal: bool,
    pub temperature: Option<f64>,
    pub sensor_status: String,
    pub battery: Option<(u64, String)>,
    pub disks: Vec<(String, String, u64, u64)>,
}

#[derive(Default)]
pub(super) struct IoState {
    read: CounterRate,
    write: CounterRate,
    reads: Series,
    writes: Series,
    previous: Option<(u64, u64)>,
    received: u64,
    transmitted: u64,
    read_scale: u64,
    write_scale: u64,
}
impl IoState {
    pub fn sample(
        &mut self,
        now: Duration,
        gap: Duration,
        read: u64,
        write: u64,
        label: String,
    ) -> IoStats {
        if let Some((r, w)) = self.previous {
            self.received = self.received.saturating_add(read.saturating_sub(r));
            self.transmitted = self.transmitted.saturating_add(write.saturating_sub(w));
        }
        self.previous = Some((read, write));
        let r = self.read.update(now, Some(read), gap);
        let w = self.write.update(now, Some(write), gap);
        self.reads.push(now, r.map(|v| v.round() as u64));
        self.writes.push(now, w.map(|v| v.round() as u64));
        let reads = self.reads.bins(now);
        let writes = self.writes.bins(now);
        self.read_scale = autoscale(self.read_scale, &reads);
        self.write_scale = autoscale(self.write_scale, &writes);
        IoStats {
            label,
            read: r,
            write: w,
            read_history: reads,
            write_history: writes,
            read_scale: self.read_scale,
            write_scale: self.write_scale,
            scale: self.read_scale.max(self.write_scale),
            received: Some(self.received),
            transmitted: Some(self.transmitted),
            status: if r.is_some() && w.is_some() {
                "measured"
            } else {
                "warming up / reset"
            }
            .into(),
            ..Default::default()
        }
    }
}

pub(super) struct Resources {
    previous: Option<Vec<[u64; 5]>>,
    cores: Vec<Series>,
    disks: HashMap<String, IoState>,
    mounts: super::mounts::Mounts,
    #[cfg(target_os = "linux")]
    drives: super::linux_drives::Drives,
    hostname: String,
}
impl Default for Resources {
    fn default() -> Self {
        Self {
            previous: None,
            cores: Vec::new(),
            disks: HashMap::new(),
            mounts: super::mounts::Mounts::start(),
            #[cfg(target_os = "linux")]
            drives: super::linux_drives::Drives::default(),
            hostname: sysinfo::System::host_name()
                .map(|s| crate::model::safe_text(&s))
                .unwrap_or_default(),
        }
    }
}
impl Resources {
    pub fn look_into(&mut self, order: Option<crate::drives::Order>) {
        #[cfg(target_os = "linux")]
        self.drives.look_into(order);
        #[cfg(not(target_os = "linux"))]
        let _ = order;
    }

    pub fn apply(
        &mut self,
        snapshot: &mut Snapshot,
        now: Duration,
        interval: Duration,
        warmed: bool,
    ) {
        #[cfg(target_os = "linux")]
        let mut raw = super::linux_system::sample();
        #[cfg(target_os = "linux")]
        {
            (raw.disks, snapshot.drives) = self.drives.sample(now, interval * 3);
            snapshot.drive_users =
                self.drives
                    .users(now, &snapshot.processes, crate::actions::current_uid());
        }
        #[cfg(target_os = "macos")]
        let raw = super::macos_system::sample();
        #[cfg(not(any(target_os = "linux", target_os = "macos")))]
        let raw = PlatformStats::default();
        snapshot.system.frequency_mhz = raw.frequency;
        snapshot.system.frequency_nominal = raw.nominal;
        snapshot.system.temperature_c = raw.temperature;
        snapshot.system.sensor_status = raw.sensor_status;
        snapshot.system.battery = raw.battery;
        let load = sysinfo::System::load_average();
        snapshot.system.load = [load.one, load.five, load.fifteen];
        snapshot.system.uptime = sysinfo::System::uptime();
        snapshot.system.hostname = self.hostname.clone();
        let base = &mut snapshot.memory_stats;
        base.available = raw.memory.available.or(base.available);
        base.cached = raw.memory.cached;
        base.buffers = raw.memory.buffers;
        base.free = raw.memory.free;
        base.wired = raw.memory.wired;
        base.compressed = raw.memory.compressed;
        base.app = raw.memory.app;
        base.pressure = raw.memory.pressure;
        if let Some(ticks) = &raw.ticks {
            self.cores
                .resize_with(ticks.len().saturating_sub(1), Series::default);
            if let Some(old) = &self.previous
                && old.len() == ticks.len()
                && warmed
            {
                for (index, (new, old)) in ticks.iter().zip(old).enumerate() {
                    let split = split(*old, *new);
                    if index == 0 {
                        snapshot.cpu_user = split.map(|s| s[0]);
                        snapshot.cpu_system = split.map(|s| s[1]);
                        snapshot.cpu_idle = split.map(|s| s[2]);
                        snapshot.cpu_iowait = raw.has_iowait.then(|| split.map(|s| s[3])).flatten();
                    } else {
                        let usage =
                            split.map(|s| (100.0 - s[2] - s[3]).clamp(0.0, 100.0).round() as u64);
                        self.cores[index - 1].push(now, usage);
                    }
                }
            } else {
                for core in &mut self.cores {
                    core.push(now, None);
                }
            }
        } else {
            for core in &mut self.cores {
                core.push(now, None);
            }
        }
        self.previous = raw.ticks;
        snapshot.core_histories = self.cores.iter().map(|s| s.bins(now)).collect();
        let keys: std::collections::HashSet<_> = raw.disks.iter().map(|d| d.0.as_str()).collect();
        self.disks.retain(|k, _| keys.contains(k.as_str()));
        snapshot.disks = raw
            .disks
            .into_iter()
            .map(|(key, name, read, write)| {
                self.disks
                    .entry(key)
                    .or_default()
                    .sample(now, interval * 3, read, write, name)
            })
            .collect();
        snapshot.disks.sort_by(|a, b| a.label.cmp(&b.label));
        // Elsewhere the system says only how much each drive reads and writes.
        #[cfg(not(target_os = "linux"))]
        {
            snapshot.drives = snapshot.disks.iter().map(bytes_only).collect();
        }
        (snapshot.mounts, snapshot.mount_status) = self.mounts.latest();
    }
}

#[cfg(not(target_os = "linux"))]
fn bytes_only(disk: &IoStats) -> crate::drives::Drive {
    crate::drives::Drive {
        id: disk.label.clone(),
        name: disk.label.clone(),
        read: disk.read,
        write: disk.write,
        history: (disk.read_history.iter().zip(&disk.write_history))
            .map(|(read, write)| Some((*read)?.saturating_add((*write)?) / 1024))
            .collect(),
        ..Default::default()
    }
}

fn split(old: [u64; 5], new: [u64; 5]) -> Option<[f64; 5]> {
    let mut delta = [0; 5];
    for i in 0..5 {
        delta[i] = new[i].checked_sub(old[i])?;
    }
    let total = delta.iter().try_fold(0u64, |sum, v| sum.checked_add(*v))?;
    (total > 0).then(|| delta.map(|v| v as f64 / total as f64 * 100.0))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn splits_exclude_duplicate_guest_time_and_reset_on_decreases() {
        assert_eq!(
            split([0; 5], [20, 10, 60, 5, 5]),
            Some([20.0, 10.0, 60.0, 5.0, 5.0])
        );
        assert!(split([1; 5], [0; 5]).is_none());
        assert!(split([1; 5], [1; 5]).is_none());
    }
    #[test]
    fn directional_io_warms_up_resets_and_counts_session_bytes() {
        let mut s = IoState::default();
        let gap = Duration::from_secs(3);
        assert!(
            s.sample(Duration::ZERO, gap, 100, 200, "a".into())
                .read
                .is_none()
        );
        let next = s.sample(Duration::from_secs(1), gap, 1100, 700, "a".into());
        assert_eq!(next.read, Some(1000.0));
        assert_eq!(next.write, Some(500.0));
        assert_eq!(next.received, Some(1000));
        assert!(
            s.sample(Duration::from_secs(2), gap, 0, 0, "a".into())
                .read
                .is_none()
        );
    }
}
