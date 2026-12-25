#[cfg(target_os = "linux")]
mod drm;
#[cfg(target_os = "linux")]
mod intel_pmu;
#[cfg(target_os = "linux")]
pub mod linux;
#[cfg(target_os = "linux")]
mod linux_drives;
#[cfg(target_os = "linux")]
mod linux_system;
#[cfg(target_os = "linux")]
mod linux_users;
#[cfg(target_os = "macos")]
pub mod macos;
#[cfg(target_os = "macos")]
mod macos_clock;
#[cfg(target_os = "macos")]
mod macos_sensors;
#[cfg(target_os = "macos")]
mod macos_system;
mod mounts;
#[cfg(target_os = "linux")]
mod nvml;
mod resources;
pub mod wall;

use crate::{
    config::Config,
    drives::Order,
    history::{CounterRate, Series, autoscale},
    model::{Gpu, IoStats, MemoryStats, Process, ProcessId, Snapshot, safe_text},
};
use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Mutex, mpsc},
    task::Waker,
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
use sysinfo::{Networks, System, Users};
#[cfg(not(target_os = "macos"))]
use sysinfo::{ProcessRefreshKind, ProcessesToUpdate, UpdateKind};

pub trait Source: Send {
    fn sample(&mut self) -> Result<Snapshot, String>;
    fn set_interval(&mut self, _interval: Duration) {}
    /// Find out who uses this drive, until told otherwise.
    fn look_into(&mut self, _drive: Option<Order>) {}
}

type Latest = Arc<Mutex<Option<Result<Snapshot, String>>>>;

/// One replaceable snapshot, so a slow renderer never creates a queue of work.
pub struct Sampler {
    latest: Latest,
    stop: mpsc::Sender<SamplerCommand>,
    thread: Option<JoinHandle<()>>,
}

enum SamplerCommand {
    Stop,
    Interval(Duration),
    LookInto(Option<Order>),
}

impl Sampler {
    pub fn start(config: Config) -> std::io::Result<Self> {
        let interval = config.interval;
        Self::spawn(interval, move || LiveSource::new(config))
    }

    /// Wake the UI when a sample (or worker failure) is ready, without polling.
    pub fn start_notifying(config: Config, wake: Waker) -> std::io::Result<Self> {
        let interval = config.interval;
        Self::spawn_inner(interval, move || LiveSource::new(config), Some(wake))
    }

    pub fn spawn<S: Source + 'static>(
        interval: Duration,
        create: impl FnOnce() -> S + Send + 'static,
    ) -> std::io::Result<Self> {
        Self::spawn_inner(interval, create, None)
    }

    fn spawn_inner<S: Source + 'static>(
        interval: Duration,
        create: impl FnOnce() -> S + Send + 'static,
        wake: Option<Waker>,
    ) -> std::io::Result<Self> {
        let latest: Latest = Arc::new(Mutex::new(None));
        let output = latest.clone();
        let (stop, receiver) = mpsc::channel();
        let thread = thread::Builder::new()
            .name("xtop-sampler".into())
            .spawn(move || {
                crate::terminal::capture_worker_panics();
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    let mut source = create();
                    let mut interval = interval;
                    loop {
                        let began = Instant::now();
                        let sample = source.sample();
                        *output.lock().unwrap_or_else(|p| p.into_inner()) = Some(sample);
                        if let Some(wake) = &wake {
                            wake.wake_by_ref();
                        }
                        loop {
                            let wait = interval.saturating_sub(began.elapsed());
                            match receiver.recv_timeout(wait.max(Duration::from_millis(1))) {
                                Err(mpsc::RecvTimeoutError::Timeout) => break,
                                Ok(SamplerCommand::Interval(value)) => {
                                    interval = value;
                                    source.set_interval(value);
                                    break;
                                }
                                // Rates need the whole interval, so this takes no sample now.
                                Ok(SamplerCommand::LookInto(drive)) => source.look_into(drive),
                                Ok(SamplerCommand::Stop)
                                | Err(mpsc::RecvTimeoutError::Disconnected) => return,
                            }
                        }
                    }
                }));
                if result.is_err() {
                    *output.lock().unwrap_or_else(|p| p.into_inner()) =
                        Some(Err("sampler stopped after panic".into()));
                    if let Some(wake) = &wake {
                        wake.wake_by_ref();
                    }
                }
            })?;
        Ok(Self {
            latest,
            stop,
            thread: Some(thread),
        })
    }

    pub fn take(&self) -> Option<Result<Snapshot, String>> {
        self.latest.lock().unwrap_or_else(|p| p.into_inner()).take()
    }
    pub fn set_interval(&self, interval: Duration) -> Result<(), String> {
        self.stop
            .send(SamplerCommand::Interval(interval))
            .map_err(|_| "sampler stopped".into())
    }
    pub fn look_into(&self, drive: Option<Order>) -> Result<(), String> {
        self.stop
            .send(SamplerCommand::LookInto(drive))
            .map_err(|_| "sampler stopped".into())
    }
}

impl Drop for Sampler {
    fn drop(&mut self) {
        let _ = self.stop.send(SamplerCommand::Stop);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

#[derive(Default)]
struct ProcessState {
    cpu: CounterRate,
    read: CounterRate,
    write: CounterRate,
}

/// Platform-neutral per-process observation; counters are cumulative.
struct RawProcess {
    id: ProcessId,
    parent: Option<u32>,
    uid: Option<u32>,
    name: String,
    status: String,
    command: Option<String>,
    path: Option<String>,
    threads: Option<u32>,
    counters: Option<Counters>,
    elapsed: Option<u64>,
    nice: Option<i32>,
}

struct Counters {
    cpu_ns: u64,
    resident: u64,
    read: u64,
    write: u64,
}

/// Metadata that never changes for a process identity, so it is read once.
#[cfg(target_os = "macos")]
struct StaticInfo {
    name: String,
    path: Option<String>,
    command: Option<String>,
}

/// Time that only goes forward and counts the time asleep, so that waking up looks like the gap it
/// is and not like a burst.
fn clock() -> Option<Duration> {
    #[cfg(target_os = "macos")]
    {
        macos::continuous_time()
    }
    #[cfg(target_os = "linux")]
    {
        let mut now = std::mem::MaybeUninit::<libc::timespec>::uninit();
        // SAFETY: clock_gettime fills the structure when it returns 0.
        let read = unsafe { libc::clock_gettime(libc::CLOCK_BOOTTIME, now.as_mut_ptr()) } == 0;
        let now = read.then(|| unsafe { now.assume_init() })?;
        Some(Duration::new(now.tv_sec as u64, now.tv_nsec as u32))
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        static START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
        Some(START.get_or_init(Instant::now).elapsed())
    }
}

/// How long each part of a sample takes.
struct Stages {
    since: Instant,
    done: Vec<(String, u64)>,
}

impl Stages {
    fn start() -> Self {
        Self {
            since: Instant::now(),
            done: Vec::new(),
        }
    }

    fn end(&mut self, name: &str) {
        let micros = self.since.elapsed().as_micros() as u64;
        self.done.push((name.into(), micros));
        self.since = Instant::now();
    }
}

pub struct LiveSource {
    config: Config,
    system: System,
    networks: Networks,
    users: Users,
    user_names: HashMap<u32, String>,
    users_refreshed: bool,
    origin: Option<Duration>,
    previous: Option<Duration>,
    processes: HashMap<ProcessId, ProcessState>,
    #[cfg(target_os = "macos")]
    static_info: HashMap<ProcessId, StaticInfo>,
    #[cfg(target_os = "macos")]
    pid_buffer: Vec<i32>,
    #[cfg(target_os = "macos")]
    args_buffer: Vec<u8>,
    #[cfg(target_os = "macos")]
    gpu_probe: macos::GpuProbe,
    #[cfg(target_os = "linux")]
    gpu_probe: linux::GpuProbe,
    wall: wall::WallMeter,
    cpu: Series,
    gpu: HashMap<String, Series>,
    memory: Series,
    interface: Option<String>,
    disk_read_scale: u64,
    disk_write_scale: u64,
    resources: resources::Resources,
    #[cfg(target_os = "linux")]
    drm: drm::Probe,
    interfaces: HashMap<String, resources::IoState>,
}

impl LiveSource {
    pub fn new(config: Config) -> Self {
        let users = Users::new_with_refreshed_list();
        let user_names = users
            .list()
            .iter()
            .map(|user| (**user.id(), safe_text(user.name())))
            .collect();
        Self {
            interface: config.interface.clone(),
            config,
            system: System::new(),
            networks: Networks::new(),
            users,
            user_names,
            users_refreshed: false,
            origin: clock(),
            previous: None,
            processes: HashMap::new(),
            #[cfg(target_os = "macos")]
            static_info: HashMap::new(),
            #[cfg(target_os = "macos")]
            pid_buffer: Vec::new(),
            #[cfg(target_os = "macos")]
            args_buffer: Vec::new(),
            #[cfg(target_os = "macos")]
            gpu_probe: macos::GpuProbe::default(),
            #[cfg(target_os = "linux")]
            gpu_probe: linux::GpuProbe::default(),
            wall: wall::WallMeter::start(),
            cpu: Series::default(),
            gpu: HashMap::new(),
            memory: Series::default(),
            disk_read_scale: 1024,
            disk_write_scale: 1024,
            resources: resources::Resources::default(),
            #[cfg(target_os = "linux")]
            drm: drm::Probe::default(),
            interfaces: HashMap::new(),
        }
    }

    fn owner(&mut self, uid: Option<u32>) -> String {
        let Some(uid) = uid else {
            return "unavailable".into();
        };
        if !self.user_names.contains_key(&uid) && !self.users_refreshed {
            // New accounts are rare; refresh the list once rather than per miss.
            self.users.refresh();
            self.users_refreshed = true;
            self.user_names.extend(
                self.users
                    .list()
                    .iter()
                    .map(|user| (**user.id(), safe_text(user.name()))),
            );
        }
        self.user_names
            .get(&uid)
            .cloned()
            .unwrap_or_else(|| format!("uid {uid}"))
    }

    /// macOS: native libproc enumeration. sysinfo's process refresh re-reads
    /// `KERN_PROCARGS2` into a fresh `ARG_MAX` (1 MiB) buffer for every process
    /// on every sample, which dominated collection time on busy Macs.
    #[cfg(target_os = "macos")]
    fn collect_processes(&mut self) -> Vec<RawProcess> {
        let mut pids = std::mem::take(&mut self.pid_buffer);
        macos::list_pids(&mut pids);
        let mut result = Vec::with_capacity(pids.len());
        let mut live = HashSet::with_capacity(pids.len());
        for &pid in &pids {
            let pid = pid as u32;
            let Some(bsd) = macos::bsd_info(pid) else {
                continue; // exited between listing and query
            };
            let counters = macos::process(pid);
            let id = ProcessId {
                pid,
                started: counters.as_ref().map_or(bsd.started, |c| c.started),
            };
            live.insert(id);
            let args_buffer = &mut self.args_buffer;
            let info = self.static_info.entry(id).or_insert_with(|| {
                let path = macos::path(pid);
                let command = macos::arguments(pid, args_buffer)
                    .filter(|args| !args.is_empty())
                    .map(|args| safe_text(&args.join(" ")));
                let name = path
                    .as_deref()
                    .and_then(|p| p.rsplit('/').next())
                    .filter(|n| !n.is_empty())
                    .map_or_else(|| safe_text(&bsd.name), safe_text);
                StaticInfo {
                    name,
                    path: path.map(|p| safe_text(&p)),
                    command,
                }
            });
            result.push(RawProcess {
                id,
                parent: bsd.parent,
                uid: Some(bsd.uid),
                name: info.name.clone(),
                status: bsd.status.into(),
                command: info.command.clone(),
                path: info.path.clone(),
                threads: macos::threads(pid),
                elapsed: bsd.elapsed,
                nice: bsd.nice,
                counters: counters.map(|c| Counters {
                    cpu_ns: c.cpu_ns,
                    resident: c.resident,
                    read: c.read,
                    write: c.write,
                }),
            });
        }
        self.static_info.retain(|id, _| live.contains(id));
        // The argument buffer is ARG_MAX-sized and only needed for new processes:
        // share it within a sample, release it between samples.
        self.args_buffer = Vec::new();
        self.pid_buffer = pids;
        result
    }

    #[cfg(not(target_os = "macos"))]
    fn collect_processes(&mut self) -> Vec<RawProcess> {
        // `nothing()` still enables tasks, which lists every Linux thread as a
        // process and multiplies shared counters; threads are counted separately.
        let refresh = ProcessRefreshKind::nothing()
            .without_tasks()
            .with_user(UpdateKind::OnlyIfNotSet)
            .with_cmd(UpdateKind::OnlyIfNotSet)
            .with_exe(UpdateKind::OnlyIfNotSet)
            .with_cpu()
            .with_memory()
            .with_disk_usage();
        self.system
            .refresh_processes_specifics(ProcessesToUpdate::All, true, refresh);
        self.system
            .processes()
            .iter()
            .filter(|(_, process)| process.thread_kind() != Some(sysinfo::ThreadKind::Userland))
            .map(|(pid, process)| {
                let identity = linux::process_stat(pid.as_u32());
                RawProcess {
                    id: ProcessId {
                        pid: pid.as_u32(),
                        started: identity.as_ref().map_or(0, |i| i.started),
                    },
                    parent: process.parent().map(|pid| pid.as_u32()),
                    uid: process.user_id().map(|id| **id),
                    name: safe_text(&process.name().to_string_lossy()),
                    status: process.status().to_string(),
                    command: (!process.cmd().is_empty()).then(|| {
                        safe_text(
                            &process
                                .cmd()
                                .iter()
                                .map(|s| s.to_string_lossy())
                                .collect::<Vec<_>>()
                                .join(" "),
                        )
                    }),
                    path: process.exe().map(|v| safe_text(&v.to_string_lossy())),
                    threads: identity.as_ref().map(|i| i.threads),
                    counters: Some(Counters {
                        cpu_ns: process.accumulated_cpu_time().saturating_mul(1_000_000),
                        resident: process.memory(),
                        read: process.disk_usage().total_read_bytes,
                        write: process.disk_usage().total_written_bytes,
                    }),
                    elapsed: Some(process.run_time()),
                    nice: identity.as_ref().map(|i| i.nice),
                }
            })
            .collect()
    }

    /// Every detected GPU, primary first; histories are kept per device.
    fn collect_gpus(
        &mut self,
        now: Duration,
        fdinfo: &HashMap<String, (f64, Option<u64>, Option<u64>)>,
    ) -> (Vec<Gpu>, Option<String>) {
        #[cfg(target_os = "macos")]
        let readings: Result<Vec<(String, Gpu)>, String> = self
            .gpu_probe
            .sample()
            .map(|gpu| vec![("iokit".to_string(), gpu)]);
        #[cfg(target_os = "linux")]
        let readings: Result<Vec<(String, Gpu)>, String> = self
            .gpu_probe
            .sample()
            .map(|r| r.into_iter().map(|r| (r.key, r.gpu)).collect());
        #[cfg(not(any(target_os = "macos", target_os = "linux")))]
        let readings: Result<Vec<(String, Gpu)>, String> =
            Err("GPU collection is not implemented for this OS".into());
        match readings {
            Ok(readings) => {
                let keys: HashSet<&String> = readings.iter().map(|(k, _)| k).collect();
                self.gpu.retain(|k, _| keys.contains(k));
                let gpus = readings
                    .into_iter()
                    .map(|(key, mut gpu)| {
                        gpu.device_key = key.clone();
                        if let Some((usage, enc, dec)) = fdinfo.get(&key) {
                            if gpu.utilization.is_none() {
                                gpu.utilization = Some(usage.round() as u64);
                                gpu.status = "DRM fdinfo / readable clients (lower bound)".into();
                            }
                            gpu.encoder = gpu.encoder.or(*enc);
                            gpu.decoder = gpu.decoder.or(*dec);
                        }
                        let series = self.gpu.entry(key).or_default();
                        series.push(now, gpu.utilization);
                        gpu.history = series.bins(now);
                        gpu
                    })
                    .collect();
                (gpus, None)
            }
            Err(error) => {
                self.gpu.retain(|k, _| k.is_empty());
                let series = self.gpu.entry(String::new()).or_default();
                series.push(now, None);
                (Vec::new(), Some(error))
            }
        }
    }
}

impl Source for LiveSource {
    fn set_interval(&mut self, interval: Duration) {
        self.config.interval = interval;
    }
    fn look_into(&mut self, drive: Option<Order>) {
        self.resources.look_into(drive);
    }
    fn sample(&mut self) -> Result<Snapshot, String> {
        let began = Instant::now();
        if !sysinfo::IS_SUPPORTED_SYSTEM {
            return Err("unsupported operating system".into());
        }
        let mut stages = Stages::start();
        self.system.refresh_memory();
        self.system.refresh_cpu_usage();
        stages.end("CPU and memory");
        let raw = self.collect_processes();
        stages.end("processes");
        self.networks.refresh(true);
        stages.end("network");
        let now = clock()
            .zip(self.origin)
            .and_then(|(now, origin)| now.checked_sub(origin))
            .ok_or("monotonic clock unavailable")?;
        let max_gap = self.config.interval * 3;
        let warmed = self.previous.is_some_and(|at| {
            now.saturating_sub(at) <= max_gap
                && now.saturating_sub(at) >= sysinfo::MINIMUM_CPU_UPDATE_INTERVAL
        });
        self.previous = Some(now);
        let cpu_total = warmed.then(|| self.system.global_cpu_usage() as f64);
        self.cpu.push(now, cpu_total.map(|v| v.round() as u64));
        // Without an answer the memory panel says so, and the others go on.
        let total = Some(self.system.total_memory()).filter(|total| *total > 0);
        let used = total.map(|_| self.system.used_memory());
        self.memory.push(
            now,
            used.zip(total)
                .map(|(used, total)| (used as f64 / total as f64 * 100.0).round() as u64),
        );

        let mut processes = Vec::with_capacity(raw.len());
        let mut identities = HashSet::with_capacity(raw.len());
        for raw in raw {
            let id = raw.id;
            identities.insert(id);
            let owner = self.owner(raw.uid);
            let state = self.processes.entry(id).or_default();
            let counters = raw.counters.as_ref();
            let cpu = state
                .cpu
                .update(now, counters.map(|v| v.cpu_ns), max_gap)
                .map(|v| v / 1_000_000_000.0 * 100.0);
            let read = state.read.update(now, counters.map(|v| v.read), max_gap);
            let write = state.write.update(now, counters.map(|v| v.write), max_gap);
            let rss_mib = counters.map(|v| v.resident / 1048576);
            processes.push(Process {
                id,
                name: raw.name,
                owner,
                uid: raw.uid,
                parent: raw.parent,
                status: raw.status,
                command: raw.command,
                cpu,
                rss_mib,
                threads: raw.threads,
                disk_mib: read.zip(write).map(|(r, w)| (r + w) / 1048576.0),
                path: raw.path,
                elapsed: raw.elapsed,
                nice: raw.nice,
                ..Default::default()
            });
        }
        self.processes.retain(|id, _| identities.contains(id));
        if self
            .interface
            .as_ref()
            .is_none_or(|name| !self.networks.contains_key(name))
            && self.config.interface.is_none()
        {
            self.interface = self
                .networks
                .iter()
                .filter(|(name, _)| !matches!(name.as_str(), "lo" | "lo0"))
                .max_by_key(|(_, net)| net.total_received().saturating_add(net.total_transmitted()))
                .map(|(name, _)| name.clone());
        }
        stages.end("process rates");
        #[cfg(target_os = "linux")]
        let device_gpu = self.drm.sample(&mut processes, now, max_gap);
        #[cfg(not(target_os = "linux"))]
        let device_gpu = HashMap::new();
        let (gpus, gpu_error) = self.collect_gpus(now, &device_gpu);
        stages.end("GPU");
        let gpu = gpus.first().cloned().unwrap_or_else(|| Gpu {
            name: "GPU".into(),
            status: gpu_error.unwrap_or_else(|| "no GPU detected".into()),
            history: self
                .gpu
                .get("")
                .map_or_else(|| vec![None; 60], |s| s.bins(now)),
            ..Default::default()
        });
        let mut snapshot = Snapshot {
            cpu: self.cpu.bins(now),
            cpu_total,
            cpu_idle: cpu_total.map(|v| (100.0 - v).max(0.0)),
            cores: self
                .system
                .cpus()
                .iter()
                .map(|cpu| cpu.cpu_usage().round() as u64)
                .collect(),
            gpu,
            gpus,
            memory: self.memory.bins(now),
            memory_stats: MemoryStats {
                total,
                available: total.map(|_| self.system.available_memory()),
                used,
                swap: total.map(|_| self.system.used_swap()),
                swap_total: total.map(|_| self.system.total_swap()),
                ..Default::default()
            },
            disk: vec![None; 60],
            disk_stats: IoStats::default(),
            network: vec![None; 60],
            network_stats: IoStats {
                label: self
                    .interface
                    .clone()
                    .unwrap_or_else(|| "unavailable".into()),
                status: "interface unavailable".into(),
                ..Default::default()
            },
            wall: self.wall.latest(),
            processes,
            captured: Some(std::time::SystemTime::now()),
            at: now,
            status: if warmed { "live" } else { "warming up / reset" }.into(),
            collection_ms: began.elapsed().as_millis(),
            ..Default::default()
        };
        self.resources
            .apply(&mut snapshot, now, self.config.interval, warmed);
        stages.end("sensors and drives");
        self.interfaces.retain(|key, _| {
            self.networks
                .iter()
                .any(|(name, net)| format!("{name}:{}", net.mac_address()) == *key)
        });
        snapshot.interfaces = self
            .networks
            .iter()
            .map(|(name, net)| {
                let key = format!("{name}:{}", net.mac_address());
                let mut stats = self.interfaces.entry(key).or_default().sample(
                    now,
                    max_gap,
                    net.total_received(),
                    net.total_transmitted(),
                    safe_text(name),
                );
                stats.address = net
                    .ip_networks()
                    .iter()
                    .map(|ip| ip.addr.to_string())
                    .next();
                stats
            })
            .collect();
        snapshot.interfaces.sort_by(|a, b| a.label.cmp(&b.label));
        if let Some(stats) = snapshot
            .interfaces
            .iter()
            .find(|s| Some(&s.label) == self.interface.as_ref())
        {
            snapshot.network_stats = stats.clone();
        }
        snapshot.network = snapshot
            .network_stats
            .read_history
            .iter()
            .zip(&snapshot.network_stats.write_history)
            .map(|(a, b)| a.zip(*b).map(|(a, b)| a.saturating_add(b)))
            .collect();
        if !snapshot.disks.is_empty() {
            let sum = |direction: bool| {
                let values: Vec<_> = snapshot
                    .disks
                    .iter()
                    .filter_map(|d| if direction { d.read } else { d.write })
                    .collect();
                (!values.is_empty()).then(|| values.iter().sum::<f64>())
            };
            let history = |direction: bool| {
                (0..60)
                    .map(|i| {
                        let values: Vec<_> = snapshot
                            .disks
                            .iter()
                            .filter_map(|d| {
                                if direction {
                                    &d.read_history
                                } else {
                                    &d.write_history
                                }
                                .get(i)
                                .copied()
                                .flatten()
                            })
                            .collect();
                        (!values.is_empty())
                            .then(|| values.iter().copied().fold(0u64, u64::saturating_add))
                    })
                    .collect::<Vec<_>>()
            };
            let read_history = history(true);
            let write_history = history(false);
            let read_scale = autoscale(self.disk_read_scale, &read_history);
            let write_scale = autoscale(self.disk_write_scale, &write_history);
            self.disk_read_scale = read_scale;
            self.disk_write_scale = write_scale;
            snapshot.disk_stats = IoStats {
                label: "all physical disks".into(),
                read: sum(true),
                write: sum(false),
                read_history,
                write_history,
                read_scale,
                write_scale,
                scale: read_scale.max(write_scale),
                status: format!(
                    "{}/{} physical devices measured",
                    snapshot
                        .disks
                        .iter()
                        .filter(|d| d.read.is_some() && d.write.is_some())
                        .count(),
                    snapshot.disks.len()
                ),
                ..Default::default()
            };
        } else {
            snapshot.disk_stats = IoStats {
                label: "physical disks unavailable".into(),
                status: "no readable physical device counters".into(),
                ..Default::default()
            };
        }
        snapshot.disk = snapshot
            .disk_stats
            .read_history
            .iter()
            .zip(&snapshot.disk_stats.write_history)
            .map(|(a, b)| a.zip(*b).map(|(a, b)| a.saturating_add(b)))
            .collect();
        stages.end("graphs");
        snapshot.stages = stages.done;
        snapshot.collection_ms = began.elapsed().as_millis();
        Ok(snapshot)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        sync::atomic::{AtomicUsize, Ordering},
        task::Wake,
    };

    struct WakeCount(AtomicUsize);
    impl Wake for WakeCount {
        fn wake(self: Arc<Self>) {
            self.wake_by_ref();
        }
        fn wake_by_ref(self: &Arc<Self>) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }
    struct Probe(bool);
    impl Source for Probe {
        fn sample(&mut self) -> Result<Snapshot, String> {
            if self.0 {
                panic!("wake probe");
            }
            Err("transient error".into())
        }
    }
    #[test]
    fn sampler_notifies_on_sample_errors_and_worker_panics() {
        for panic in [false, true] {
            let count = Arc::new(WakeCount(AtomicUsize::new(0)));
            let sampler = Sampler::spawn_inner(
                Duration::from_secs(5),
                move || Probe(panic),
                Some(Waker::from(count.clone())),
            )
            .unwrap();
            let began = Instant::now();
            while count.0.load(Ordering::SeqCst) == 0 {
                assert!(began.elapsed() < Duration::from_secs(2));
                thread::sleep(Duration::from_millis(5));
            }
            assert!(sampler.take().unwrap().is_err());
        }
    }
}
