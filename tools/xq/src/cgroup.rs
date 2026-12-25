//! A cgroup of its own for each job (QC-3): memory, CPU, I/O and process limits, an account of
//! what the job used, and a kill that nothing it started escapes.
//!
//! systemd owns the cgroup tree and hands parts of it out ("delegation"). `xq.service` asks for its
//! own part (`Delegate=yes`). A daemon that a client started asks systemd for a scope with one, and
//! moves into it. Without systemd, and on macOS, there are no cgroups: `process.rs` then does what
//! it can.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use crate::spec::{Limits, Usage};

const ROOT: &str = "/sys/fs/cgroup";

/// The daemon's part of the tree.
pub(crate) struct Tree {
    base: PathBuf,
}

impl Tree {
    /// The daemon's delegated part, asking systemd for one if it has none.
    pub fn open() -> Option<Tree> {
        if !cfg!(target_os = "linux") {
            return None;
        }
        if !own_unit(&current()?) {
            ask_for_scope()?;
        }
        Tree::prepare(&current()?).ok()
    }

    /// Makes `base` ready for jobs. A cgroup that gives its controllers to children may hold no
    /// process itself: the daemon moves into a child.
    fn prepare(base: &Path) -> io::Result<Tree> {
        let daemon = base.join("daemon");
        make(&daemon)?;
        fs::write(daemon.join("cgroup.procs"), "0")?;
        for controller in ["memory", "cpu", "io", "pids"] {
            // A controller systemd did not hand down is one whose limits do not work here.
            let _ = fs::write(
                base.join("cgroup.subtree_control"),
                format!("+{controller}"),
            );
        }
        Ok(Tree { base: base.into() })
    }

    /// A fresh cgroup for a job, limited; and the limits that could not be set.
    pub fn job(&self, name: &str, limits: &Limits) -> io::Result<(Group, Vec<String>)> {
        let group = Group {
            path: self.base.join(name),
        };
        make(&group.path)?;
        let mut unset = Vec::new();
        let mut set = |option: &str, file: &str, value: String| {
            if group.write(file, &value).is_err() {
                unset.push(option.to_string());
            }
        };
        if let Some(bytes) = limits.mem_bytes() {
            // It does not swap its way past the limit. No memory.high below it: a job that cannot
            // give memory back would crawl there for hours instead of ending.
            set("--mem", "memory.max", bytes.to_string());
            let _ = group.write("memory.swap.max", "0");
        }
        if let Some(percent) = limits.cpu_percent() {
            set(
                "--cpu",
                "cpu.max",
                format!("{} 100000", percent as u64 * 1000),
            );
        }
        if let Some(weight) = limits.io_weight {
            set("--io-weight", "io.weight", format!("default {weight}"));
        }
        if let Some(n) = limits.pids_max {
            set("--pids-max", "pids.max", n.to_string());
        }
        Ok((group, unset))
    }

    /// Removes the cgroups of ended jobs whose last process has gone since.
    pub fn sweep(&self, live: impl Fn(&str) -> bool) {
        for entry in fs::read_dir(&self.base).into_iter().flatten().flatten() {
            let name = entry.file_name();
            if name
                .to_str()
                .is_some_and(|n| n.starts_with("job-") && !live(n))
            {
                // Only an empty one goes.
                let _ = fs::remove_dir(entry.path());
            }
        }
    }
}

/// One job's cgroup.
#[derive(Debug, Clone)]
pub(crate) struct Group {
    path: PathBuf,
}

impl Group {
    fn write(&self, file: &str, value: &str) -> io::Result<()> {
        fs::write(self.path.join(file), value)
    }

    fn read(&self, file: &str) -> Option<String> {
        fs::read_to_string(self.path.join(file)).ok()
    }

    /// Where a new process writes `0` to join.
    pub fn procs(&self) -> io::Result<fs::File> {
        fs::OpenOptions::new()
            .write(true)
            .open(self.path.join("cgroup.procs"))
    }

    /// Every process in it, whatever group or session it moved to.
    pub fn pids(&self) -> Vec<i32> {
        let text = self.read("cgroup.procs").unwrap_or_default();
        text.lines().filter_map(|l| l.parse().ok()).collect()
    }

    pub fn signal(&self, signal: i32) {
        if signal == libc::SIGKILL && self.write("cgroup.kill", "1").is_ok() {
            return;
        }
        for pid in self.pids() {
            // SAFETY: a plain system call, on a process of this job.
            unsafe { libc::kill(pid, signal) };
        }
    }

    pub fn out_of_memory(&self) -> bool {
        self.read("memory.events")
            .and_then(|text| field(&text, "oom_kill"))
            .is_some_and(|n| n > 0)
    }

    /// What the job used so far: its processes, and all they started.
    pub fn usage(&self) -> Option<Usage> {
        let cpu = field(&self.read("cpu.stat")?, "usage_usec")?;
        let io = self.read("io.stat");
        let bytes = |key: &str| io.as_deref().map(|text| sum(text, key));
        Some(Usage {
            cpu_ms: cpu / 1000,
            mem_peak: self
                .read("memory.peak")
                .and_then(|t| t.trim().parse().ok())
                .unwrap_or(0),
            read: bytes("rbytes="),
            written: bytes("wbytes="),
        })
    }

    /// Memory in use now.
    pub fn memory(&self) -> Option<u64> {
        self.read("memory.current")?.trim().parse().ok()
    }

    pub fn remove(&self) {
        let _ = fs::remove_dir(&self.path);
    }
}

/// `NAME VALUE` lines.
fn field(text: &str, name: &str) -> Option<u64> {
    text.lines().find_map(|line| {
        let (key, value) = line.split_once(' ')?;
        (key == name).then(|| value.trim().parse().ok())?
    })
}

/// The `KEY=N` words of every line, together (`io.stat` has a line for each disk).
fn sum(text: &str, key: &str) -> u64 {
    text.split_whitespace()
        .filter_map(|word| word.strip_prefix(key)?.parse::<u64>().ok())
        .sum()
}

fn make(path: &Path) -> io::Result<()> {
    match fs::create_dir(path) {
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => Ok(()),
        other => other,
    }
}

/// The cgroup (version 2) this process is in.
fn current() -> Option<PathBuf> {
    let text = fs::read_to_string("/proc/self/cgroup").ok()?;
    let path = text.lines().find_map(|line| line.strip_prefix("0::"))?;
    let full = Path::new(ROOT).join(path.trim_start_matches('/'));
    full.join("cgroup.procs").exists().then_some(full)
}

/// Whether `path` is a unit of xq's own, which systemd delegated to it.
fn own_unit(path: &Path) -> bool {
    path.file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name == "xq.service" || scope_name(name))
}

fn scope_name(name: &str) -> bool {
    name.strip_prefix("xq-daemon-")
        .is_some_and(|rest| rest.ends_with(".scope"))
}

/// Has the user's systemd put this process in a scope of its own, with delegation.
fn ask_for_scope() -> Option<()> {
    let pid = std::process::id().to_string();
    let unit = format!("xq-daemon-{pid}.scope");
    let status = Command::new("busctl")
        .args(["--user", "--timeout=3", "--quiet", "call"])
        .args(["org.freedesktop.systemd1", "/org/freedesktop/systemd1"])
        .args(["org.freedesktop.systemd1.Manager", "StartTransientUnit"])
        .args(["ssa(sv)a(sa(sv))", &unit, "fail", "4"])
        .args(["Description", "s", "xq job queue"])
        .args(["PIDs", "au", "1", &pid])
        .args(["Delegate", "b", "true"])
        .args(["CollectMode", "s", "inactive-or-failed"])
        .arg("0")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .ok()?;
    if !status.success() {
        return None;
    }
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline {
        if own_unit(&current()?) {
            return Some(());
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_kernels_files_are_read() {
        assert_eq!(field("low 0\noom 2\noom_kill 1\n", "oom_kill"), Some(1));
        assert_eq!(field("usage_usec 1500\nuser_usec 3\n", "user"), None);
        let io = "8:0 rbytes=100 wbytes=5 rios=2\n259:0 rbytes=20 wbytes=7 rios=1\n";
        assert_eq!((sum(io, "rbytes="), sum(io, "wbytes=")), (120, 12));
    }

    #[test]
    fn only_units_of_its_own_are_used() {
        assert!(own_unit(Path::new("/sys/fs/cgroup/a/xq.service")));
        assert!(own_unit(Path::new("/a/xq-daemon-12.scope")));
        assert!(!own_unit(Path::new("/a/app-konsole-12.scope")));
        assert!(!own_unit(Path::new("/a/session-3.scope")));
    }
}
