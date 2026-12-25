//! `xtop --sample`: the sampler another xtop starts on this machine, over ssh or xsh. It writes
//! samples to stdout until its stdin ends, so it cannot outlive the xtop that watches.

use std::{
    io::{self, BufRead, Write},
    sync::mpsc::{self, RecvTimeoutError},
    thread,
    time::{Duration, Instant},
};

use x_hosts::stats::{DiskBusy, GpuStats, HostSample, HostStats, NetLink};

#[cfg(target_os = "linux")]
use super::top::Processes;
use super::{
    Summary,
    top::{Top, busiest},
    wire::Encoder,
};
#[cfg(target_os = "linux")]
use crate::collectors::wall::WallMeter;
use crate::{
    actions::current_uid,
    collectors::{LiveSource, Source},
    config::{Config, SampleKind, parse_interval},
    drives::Order,
    model::{IoStats, Snapshot},
};

pub fn run(config: Config, kind: SampleKind) -> io::Result<()> {
    let mut interval = config.interval;
    let (send, orders) = mpsc::channel();
    thread::spawn(move || {
        for line in io::stdin().lock().lines().map_while(Result::ok) {
            if let Some(order) = Wish::read(&line)
                && send.send(order).is_err()
            {
                return;
            }
        }
    });
    let mut sampler = Sampler::new(config, kind);
    loop {
        let began = Instant::now();
        let mut line = sampler.line()?;
        line.push(b'\n');
        let mut out = io::stdout().lock();
        match out.write_all(&line).and_then(|()| out.flush()) {
            // Nobody reads any more.
            Err(error) if error.kind() == io::ErrorKind::BrokenPipe => return Ok(()),
            result => result?,
        }
        drop(out);
        loop {
            match orders.recv_timeout(interval.saturating_sub(began.elapsed())) {
                Ok(Wish::Interval(changed)) => {
                    interval = changed;
                    sampler.set_interval(changed);
                }
                Ok(Wish::Drive(drive)) => sampler.look_into(drive),
                Err(RecvTimeoutError::Timeout) => break,
                Err(RecvTimeoutError::Disconnected) => return Ok(()),
            }
        }
    }
}

/// What the reader's keys change. Any other line is left for a later version to mean something by.
#[derive(Debug, PartialEq)]
enum Wish {
    /// `interval SECONDS`
    Interval(Duration),
    /// `drive ORDER` to learn who uses it, and `drive` alone to stop.
    Drive(Option<Order>),
}

impl Wish {
    fn read(line: &str) -> Option<Self> {
        let (what, value) = line.split_once(' ').unwrap_or((line, ""));
        match what {
            "interval" => parse_interval(value).ok().map(Self::Interval),
            "drive" if value.is_empty() => Some(Self::Drive(None)),
            "drive" => value.parse().ok().map(|order| Self::Drive(Some(order))),
            _ => None,
        }
    }
}

/// What the busiest drive holds, for the panels of the overview: `tank sdq` and not only `sdq`.
#[cfg(target_os = "linux")]
#[derive(Default)]
struct Titles(Option<(Instant, x_block::Map)>);

#[cfg(target_os = "linux")]
impl Titles {
    fn name(&mut self, disk: &mut DiskBusy) {
        if (self.0.as_ref()).is_none_or(|(at, _)| at.elapsed() > Duration::from_secs(10)) {
            self.0 = x_block::Map::read(std::path::Path::new("/"))
                .ok()
                .map(|map| (Instant::now(), map));
        }
        let Some((_, map)) = &self.0 else { return };
        let Some(at) = map.device(&disk.name) else {
            return;
        };
        let title = match map.group(at) {
            Some(pool) => Some(map.nodes()[pool].name.clone()),
            None => map.holds(at).into_iter().next(),
        };
        if let Some(title) = title {
            disk.name = format!("{title} {}", disk.name);
        }
    }
}

enum Sampler {
    Full(Box<LiveSource>, Encoder),
    #[cfg(target_os = "linux")]
    Host(
        Box<x_hosts::telemetry::HostSampler>,
        Processes,
        WallMeter,
        Titles,
    ),
    #[cfg(not(target_os = "linux"))]
    Host(Box<LiveSource>),
}

impl Sampler {
    fn new(config: Config, kind: SampleKind) -> Self {
        match kind {
            SampleKind::Full => Self::Full(
                Box::new(LiveSource::new(config)),
                Encoder::new(current_uid()),
            ),
            #[cfg(target_os = "linux")]
            SampleKind::Host => {
                // The same sampler as the xdis agents' and `xsh stats`.
                let mut sampler = x_hosts::telemetry::HostSampler::new("/");
                // Rates are since the sample before, so take one to count from.
                sampler.sample();
                let wall = WallMeter::start();
                let mut processes = Processes::default();
                processes.sample();
                thread::sleep(Duration::from_millis(250));
                Self::Host(Box::new(sampler), processes, wall, Titles::default())
            }
            #[cfg(not(target_os = "linux"))]
            SampleKind::Host => {
                let mut source = LiveSource::new(config);
                let _ = source.sample();
                thread::sleep(Duration::from_millis(250));
                Self::Host(Box::new(source))
            }
        }
    }

    fn set_interval(&mut self, interval: Duration) {
        match self {
            Self::Full(source, _) => source.set_interval(interval),
            #[cfg(target_os = "linux")]
            Self::Host(..) => {}
            #[cfg(not(target_os = "linux"))]
            Self::Host(source) => source.set_interval(interval),
        }
    }

    fn look_into(&mut self, drive: Option<Order>) {
        if let Self::Full(source, _) = self {
            source.look_into(drive);
        }
    }

    fn line(&mut self) -> io::Result<Vec<u8>> {
        match self {
            Self::Full(source, encoder) => {
                let snapshot = source.sample().map_err(io::Error::other)?;
                Ok(encoder.encode(snapshot)?)
            }
            #[cfg(target_os = "linux")]
            Self::Host(sampler, processes, wall, titles) => {
                let mut host = sampler
                    .sample()
                    .ok_or_else(|| io::Error::other("/proc/stat cannot be read"))?;
                if let Some(disk) = &mut host.top_disk {
                    titles.name(disk);
                }
                let gpus = sampler.gpus();
                Ok(serde_json::to_vec(&Summary {
                    machine: HostSample { host, gpus },
                    top: processes.sample(),
                    wall: wall.latest(),
                })?)
            }
            #[cfg(not(target_os = "linux"))]
            Self::Host(source) => {
                let snapshot = source.sample().map_err(io::Error::other)?;
                Ok(serde_json::to_vec(&summary(&snapshot))?)
            }
        }
    }
}

/// What the overview shows of a machine without `/proc`, from xtop's own readings.
#[cfg_attr(target_os = "linux", allow(dead_code))]
fn summary(snapshot: &Snapshot) -> Summary {
    let memory = &snapshot.memory_stats;
    let system = &snapshot.system;
    let rate = |value: Option<f64>| value.unwrap_or(0.0) as u64;
    let used = memory.used.unwrap_or(0);
    let total = memory.total.unwrap_or(0);
    let swap_total = memory.swap_total.unwrap_or(0);
    let network = &snapshot.network_stats;
    let disk: &IoStats = &snapshot.disk_stats;
    let processes = snapshot.processes.iter().map(|process| Top {
        pid: process.id.pid,
        name: process.name.clone(),
        cpu: process.cpu.unwrap_or(0.0) as f32,
        rss: process.rss_mib.unwrap_or(0) << 20,
    });
    let top = busiest(processes.collect());
    let machine = HostSample {
        host: HostStats {
            cpus: snapshot.cores.iter().map(|&v| v.min(100) as u8).collect(),
            mhz: system.frequency_mhz.map(|mhz| mhz as u32),
            temp_c: system.temperature_c.map(|celsius| celsius as f32),
            load: system.load,
            mem_total: total,
            mem_available: total.saturating_sub(used),
            swap_total,
            swap_free: swap_total.saturating_sub(memory.swap.unwrap_or(0)),
            net_rx: rate(network.read),
            net_tx: rate(network.write),
            disk_read: rate(disk.read),
            disk_write: rate(disk.write),
            uptime_secs: system.uptime,
            procs_total: snapshot.processes.len() as u32,
            mem_cached: memory.cached.unwrap_or(0),
            top_net: Some(NetLink {
                name: network.label.clone(),
                mbps: None,
                rx: rate(network.read),
                tx: rate(network.write),
            }),
            top_disk: None::<DiskBusy>,
            disks: snapshot.disks.len() as u32,
            ..Default::default()
        },
        gpus: snapshot
            .gpus
            .iter()
            .map(|gpu| GpuStats {
                device: gpu.name.clone(),
                load_percent: gpu.utilization.map(|v| v.min(100) as u8),
                temp_c: gpu.temperature_c.map(|celsius| celsius as f32),
                watts: gpu.power_w.map(|watts| watts as f32),
                memory_used: gpu.memory_used,
                memory_total: gpu.memory_total,
            })
            .collect(),
    };
    Summary {
        machine,
        top,
        wall: snapshot.wall,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_wishes_are_left_alone() {
        let half = Wish::Interval(Duration::from_millis(500));
        assert_eq!(Wish::read("interval 0.5"), Some(half));
        assert_eq!(Wish::read("drive "), Some(Wish::Drive(None)));
        let order = Order {
            target: "pool:my tank".into(),
            process: None,
        };
        let line = format!("drive {order}");
        assert_eq!(Wish::read(&line), Some(Wish::Drive(Some(order))));
        for line in ["interval x", "drive x", "colour red", ""] {
            assert_eq!(Wish::read(line), None, "{line}");
        }
    }

    #[test]
    fn xtops_own_readings_make_a_summary() {
        let mut snapshot = Snapshot::fixture();
        snapshot.gpus = vec![snapshot.gpu.clone()];
        let Summary { machine, top, .. } = summary(&snapshot);
        let HostSample { host, gpus } = machine;
        assert_eq!((top[0].pid, top[0].rss), (4281, 864 << 20));
        assert_eq!(host.cpus[..2], [81, 68]);
        assert_eq!(host.mem_total, 32 << 30);
        assert_eq!(host.mem_total - host.mem_available, 19756849561);
        assert_eq!(host.swap_total - host.swap_free, 512 << 20);
        assert_eq!(host.net_tx, 148 * 1024);
        assert_eq!(gpus[0].load_percent, Some(67));
    }
}
