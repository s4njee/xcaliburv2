use std::ffi::OsStr;
use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use nix::errno::Errno;
use nix::sys::signal::{Signal, kill};
use nix::unistd::Pid;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use xdis_core::FailureClass;
use xdis_pipeline::{Layout, files};
use xdis_wire::{Lease, LeaseState, Limits};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Process {
    pub pid: i32,
    started: u64,
}

fn start_ticks(pid: i32) -> io::Result<u64> {
    let stat = fs::read_to_string(format!("/proc/{pid}/stat"))?;
    let fields = stat
        .rsplit_once(')')
        .ok_or_else(|| io::Error::other("bad process stat"))?
        .1;
    let mut fields = fields.split_whitespace();
    if matches!(fields.next(), None | Some("Z" | "X")) {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "process has exited",
        ));
    }
    fields
        .nth(18)
        .and_then(|ticks| ticks.parse().ok())
        .ok_or_else(|| io::Error::other("bad process start time"))
}

impl Process {
    pub fn get(pid: i32) -> io::Result<Self> {
        if pid <= 1 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid worker pid",
            ));
        }
        Ok(Self {
            pid,
            started: start_ticks(pid)?,
        })
    }

    pub fn live(self) -> bool {
        Self::get(self.pid).is_ok_and(|now| now == self)
    }

    pub fn signal(self, signal: Signal) -> io::Result<()> {
        if self.live() {
            match kill(Pid::from_raw(self.pid), signal) {
                Ok(()) | Err(Errno::ESRCH) => {}
                Err(error) => return Err(error.into()),
            }
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct HostInstance {
    boot_id: String,
    pid_namespace: u64,
    init_started: Option<u64>,
}

impl HostInstance {
    fn current() -> io::Result<Self> {
        let boot_id = fs::read_to_string("/proc/sys/kernel/random/boot_id")?;
        Ok(Self {
            boot_id: boot_id.trim().to_owned(),
            pid_namespace: fs::metadata("/proc/self/ns/pid")?.ino(),
            // A WSL distro can restart while other distros keep the kernel up. PID 1's
            // start time distinguishes successive instances even if namespace IDs are reused.
            init_started: start_ticks(1).ok(),
        })
    }

    fn differs_from(&self, current: &Self) -> bool {
        self.boot_id != current.boot_id
            || self.pid_namespace != current.pid_namespace
            || self
                .init_started
                .zip(current.init_started)
                .is_some_and(|(a, b)| a != b)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Record {
    pub lease: Lease,
    pub process: Process,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instance: Option<HostInstance>,
    pub state: LeaseState,
    pub cancel: bool,
    #[serde(default)]
    pub ready: bool,
    #[serde(default)]
    pub paused: bool,
    pub started_ms: u64,
    pub memory_mib: u64,
}

pub(super) fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

pub(super) struct Registry {
    directory: PathBuf,
    pub instance: HostInstance,
}

impl Registry {
    pub fn open(layout: &Layout) -> io::Result<Self> {
        let path = layout.root.join("agent");
        DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&path)?;
        let metadata = fs::symlink_metadata(&path)?;
        if !metadata.is_dir() || metadata.permissions().mode() & 0o077 != 0 {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!("{} must be a private directory", path.display()),
            ));
        }
        Ok(Self {
            directory: path.canonicalize()?,
            instance: HostInstance::current()?,
        })
    }

    pub fn task_folder(&self, lease: Lease) -> PathBuf {
        self.job_folder(lease.job)
            .join(format!("{}.{}", lease.task, lease.epoch))
    }

    pub fn job_folder(&self, job: i64) -> PathBuf {
        self.directory.join("jobs").join(job.to_string())
    }

    pub fn limits(&self) -> io::Result<Limits> {
        read_or_default(&self.directory.join("limits.json"))
    }

    pub fn set_limits(&self, limits: &Limits) -> io::Result<()> {
        let _lock = self.lock()?;
        write_json(&self.directory.join("limits.json"), limits)
    }

    fn lock(&self) -> io::Result<File> {
        let lock = OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .mode(0o600)
            .open(self.directory.join("tasks.lock"))?;
        lock.lock()?;
        Ok(lock)
    }

    /// Serialize concurrent reconnects and worker commits through the same lock. If a detached
    /// worker disappeared without a report, record the failure before returning its inventory.
    pub fn update<T>(&self, f: impl FnOnce(&mut Vec<Record>) -> io::Result<T>) -> io::Result<T> {
        let _lock = self.lock()?;
        let path = self.directory.join("tasks.json");
        let previous: Vec<Record> = read_or_default(&path)?;
        let mut records = previous.clone();
        for record in records
            .iter_mut()
            .filter(|record| record.state == LeaseState::Running)
        {
            if record
                .instance
                .as_ref()
                .is_some_and(|instance| instance.differs_from(&self.instance))
            {
                // Guest restart releases this lease without consuming a retry. Completed
                // records and their manifests remain available to a reconnecting coordinator.
                record.state = LeaseState::Cancelled;
            } else if record.process.live()
                && (record.instance.is_some() || self.owns_legacy_worker(record))
            {
                record.instance.get_or_insert_with(|| self.instance.clone());
            } else {
                record.state = if record.cancel {
                    LeaseState::Cancelled
                } else {
                    LeaseState::Failed {
                        class: FailureClass::Transient,
                        message: "the detached worker exited without a result".into(),
                    }
                };
            }
        }
        let result = f(&mut records)?;
        if records != previous {
            write_json(&path, &records)?;
        }
        Ok(result)
    }

    /// Old registries have only a PID and its start ticks. Require the original worker
    /// invocation before carrying a running lease forward into this boot and namespace.
    fn owns_legacy_worker(&self, record: &Record) -> bool {
        let Ok(args) = fs::read(format!("/proc/{}/cmdline", record.process.pid)) else {
            return false;
        };
        let args: Vec<_> = args
            .strip_suffix(b"\0")
            .unwrap_or(&args)
            .split(|byte| *byte == 0)
            .collect();
        let lease =
            [record.lease.job, record.lease.task, record.lease.epoch].map(|n| n.to_string());
        args.ends_with(&lease.each_ref().map(|arg| arg.as_bytes()))
            && args.windows(3).any(|args| {
                args[0] == b"agent-worker"
                    && args[1] == b"--scratch"
                    && Path::new(OsStr::from_bytes(args[2]))
                        .join("xdis2/agent")
                        .canonicalize()
                        .is_ok_and(|directory| directory == self.directory)
            })
    }
}

pub(super) fn write_json(path: &Path, data: &impl Serialize) -> io::Result<()> {
    let bytes = serde_json::to_vec(data).map_err(io::Error::other)?;
    files::write_atomic(path, &bytes)?;
    File::open(
        path.parent()
            .ok_or_else(|| io::Error::other("state has no parent directory"))?,
    )?
    .sync_all()
}

pub(super) fn read_json<T: DeserializeOwned>(path: &Path) -> io::Result<T> {
    serde_json::from_slice(&fs::read(path)?)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
}

fn read_or_default<T: DeserializeOwned + Default>(path: &Path) -> io::Result<T> {
    match read_json(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(T::default()),
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use xdis_wire::Manifest;

    #[test]
    fn a_new_guest_instance_only_releases_running_leases_from_the_old_one() {
        let scratch = tempfile::tempdir().unwrap();
        let mut registry = Registry::open(&Layout::new(scratch.path())).unwrap();
        registry.instance.init_started = Some(18);
        let process = Process::get(std::process::id() as i32).unwrap();
        let manifest = Manifest {
            path: scratch.path().join("verified.mkv"),
            size: 3,
            xxh3: "abc".into(),
        };
        let mut old_boot = registry.instance.clone();
        old_boot.boot_id.push_str("-old");
        let mut old_distro = registry.instance.clone();
        old_distro.pid_namespace ^= 1;
        let mut reused_namespace = registry.instance.clone();
        reused_namespace.init_started = Some(9);
        let record = |task, instance, state| Record {
            lease: Lease {
                job: 1,
                task,
                epoch: 2,
            },
            process,
            instance,
            state,
            cancel: false,
            ready: true,
            paused: false,
            started_ms: now_ms(),
            memory_mib: 3500,
        };
        let task_file = registry.directory.join("tasks.json");
        write_json(
            &task_file,
            &vec![
                record(1, Some(old_boot.clone()), LeaseState::Running),
                record(2, Some(old_distro), LeaseState::Running),
                record(
                    3,
                    Some(old_boot),
                    LeaseState::Done {
                        manifest: Some(manifest.clone()),
                    },
                ),
                record(4, Some(registry.instance.clone()), LeaseState::Running),
                record(5, None, LeaseState::Running),
                record(6, Some(reused_namespace), LeaseState::Running),
            ],
        )
        .unwrap();

        assert!(process.live());
        registry.update(|_| Ok(())).unwrap();
        let records: Vec<Record> = read_json(&task_file).unwrap();
        assert_eq!(records[0].state, LeaseState::Cancelled);
        assert_eq!(records[1].state, LeaseState::Cancelled);
        assert_eq!(
            records[2].state,
            LeaseState::Done {
                manifest: Some(manifest)
            }
        );
        assert_eq!(records[3].state, LeaseState::Running);
        assert!(matches!(records[4].state, LeaseState::Failed { .. }));
        assert_eq!(records[5].state, LeaseState::Cancelled);
        assert!(records.iter().all(|record| record.lease.epoch == 2));
    }
}
