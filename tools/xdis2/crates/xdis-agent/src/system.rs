//! What an agent asks its system: the identity of a process and of this boot, free memory, and
//! the machine's name. Encoding machines run Linux. macOS answers the same questions through its
//! own tools, slower, so that the fleet can be developed and tested on a Mac.

use std::io;

#[cfg(target_os = "linux")]
mod imp {
    use std::fs;
    use std::os::unix::fs::MetadataExt;

    use super::*;

    pub fn started(pid: i32) -> io::Result<u64> {
        let stat = fs::read_to_string(format!("/proc/{pid}/stat"))?;
        let fields = stat
            .rsplit_once(')')
            .ok_or_else(|| io::Error::other("bad process stat"))?
            .1;
        let mut fields = fields.split_whitespace();
        if matches!(fields.next(), None | Some("Z" | "X")) {
            return Err(exited());
        }
        fields
            .nth(18)
            .and_then(|ticks| ticks.parse().ok())
            .ok_or_else(|| io::Error::other("bad process start time"))
    }

    pub fn boot() -> io::Result<(String, u64)> {
        let id = fs::read_to_string("/proc/sys/kernel/random/boot_id")?;
        Ok((
            id.trim().to_owned(),
            fs::metadata("/proc/self/ns/pid")?.ino(),
        ))
    }

    pub fn arguments(pid: i32) -> Option<Vec<u8>> {
        fs::read(format!("/proc/{pid}/cmdline")).ok()
    }

    pub fn set_yields(session: i32, yields: bool) -> io::Result<()> {
        let nice = if yields { LOWEST } else { 0 };
        for _ in 0..50 {
            let mut changed = false;
            for (pid, threads) in x_hosts::cpus::session_threads(session) {
                // Desktop kernels share the processor between sessions first, and only then by
                // priority. This is the session's own, which may also be raised again.
                let _ = fs::write(format!("/proc/{pid}/autogroup"), nice.to_string());
                for thread in threads {
                    changed |= renice(thread, nice);
                }
            }
            if !changed {
                break;
            }
        }
        Ok(())
    }

    pub fn yields(session: i32) -> bool {
        x_hosts::cpus::session_threads(session)
            .into_iter()
            .any(|(pid, _)| priority(pid) == Some(LOWEST))
    }

    pub fn mem_available_mib() -> Option<u64> {
        let text = fs::read_to_string("/proc/meminfo").ok()?;
        let line = text.lines().find(|l| l.starts_with("MemAvailable:"))?;
        Some(line.split_whitespace().nth(1)?.parse::<u64>().ok()? / 1024)
    }

    pub fn host_name() -> Option<String> {
        fs::read_to_string("/proc/sys/kernel/hostname").ok()
    }
}

#[cfg(not(target_os = "linux"))]
mod imp {
    use std::process::Command;

    use super::*;

    fn output(program: &str, args: &[&str]) -> Option<String> {
        let output = Command::new(program)
            .args(args)
            .env("LC_ALL", "C")
            .output()
            .ok()?;
        output
            .status
            .success()
            .then(|| String::from_utf8_lossy(&output.stdout).into_owned())
    }

    /// `ps` has the start to the second only. Folding its text into a number is enough, since
    /// it is only ever compared with another reading.
    pub fn started(pid: i32) -> io::Result<u64> {
        let line = output("/bin/ps", &["-o", "stat=,lstart=", "-p", &pid.to_string()])
            .ok_or_else(exited)?;
        let (state, start) = line.trim().split_once(' ').ok_or_else(exited)?;
        if state.starts_with('Z') {
            return Err(exited());
        }
        Ok(xxhash_rust::xxh3::xxh3_64(start.trim().as_bytes()))
    }

    pub fn boot() -> io::Result<(String, u64)> {
        let id = output("/usr/sbin/sysctl", &["-n", "kern.bootsessionuuid"])
            .ok_or_else(|| io::Error::other("could not read the boot's identity"))?;
        Ok((id.trim().to_owned(), 0))
    }

    pub fn arguments(_: i32) -> Option<Vec<u8>> {
        None
    }

    /// A worker and what it started, by their parents.
    fn processes(worker: i32) -> Vec<i32> {
        let table: Vec<(i32, i32)> = output("/bin/ps", &["-axo", "pid=,ppid="])
            .unwrap_or_default()
            .lines()
            .filter_map(|line| {
                let mut ids = line.split_whitespace().map(|id| id.parse().ok());
                Some((ids.next()??, ids.next()??))
            })
            .collect();
        let mut found = vec![worker];
        let mut next = 0;
        while let Some(&parent) = found.get(next) {
            found.extend(table.iter().filter(|p| p.1 == parent).map(|p| p.0));
            next += 1;
        }
        found
    }

    pub fn set_yields(session: i32, yields: bool) -> io::Result<()> {
        for pid in processes(session) {
            renice(pid, if yields { LOWEST } else { 0 });
        }
        Ok(())
    }

    pub fn yields(session: i32) -> bool {
        processes(session)
            .into_iter()
            .any(|pid| priority(pid) == Some(LOWEST))
    }

    pub fn mem_available_mib() -> Option<u64> {
        let text = output("/usr/bin/vm_stat", &[])?;
        let page: u64 = text
            .split_once("page size of ")?
            .1
            .split(' ')
            .next()?
            .parse()
            .ok()?;
        let pages: u64 = text
            .lines()
            .filter_map(|line| line.split_once(':'))
            .filter(|(name, _)| {
                [
                    "Pages free",
                    "Pages inactive",
                    "Pages speculative",
                    "Pages purgeable",
                ]
                .contains(name)
            })
            .filter_map(|(_, count)| count.trim().trim_end_matches('.').parse::<u64>().ok())
            .sum();
        Some(pages * page / (1024 * 1024))
    }

    pub fn host_name() -> Option<String> {
        output("/bin/hostname", &["-s"])
    }
}

/// The nice value of a task that lets every other program go first.
const LOWEST: i32 = 19;

fn priority(id: i32) -> Option<i32> {
    rustix::process::getpriority_process(rustix::process::Pid::from_raw(id)).ok()
}

/// Whether the priority was changed. Raising it again needs a privilege, so that may fail.
fn renice(id: i32, nice: i32) -> bool {
    let task = rustix::process::Pid::from_raw(id);
    task.is_some()
        && priority(id).is_some_and(|now| now != nice)
        && rustix::process::setpriority_process(task, nice).is_ok()
}

fn exited() -> io::Error {
    io::Error::new(io::ErrorKind::NotFound, "process has exited")
}

/// When a process started, for telling it from a later one with the same number. An error for
/// one that has exited.
pub(crate) fn started(pid: i32) -> io::Result<u64> {
    imp::started(pid)
}

/// The identity of this boot, and of the process namespace.
pub(crate) fn boot() -> io::Result<(String, u64)> {
    imp::boot()
}

/// A process's arguments, each ended by a zero byte.
pub(crate) fn arguments(pid: i32) -> Option<Vec<u8>> {
    imp::arguments(pid)
}

/// Gives the tasks of a worker's session the lowest priority, or takes it back where the system
/// allows that.
pub(crate) fn set_yields(session: i32, yields: bool) -> io::Result<()> {
    imp::set_yields(session, yields)
}

/// Whether anything in the session still has the lowest priority.
pub(crate) fn yields(session: i32) -> bool {
    imp::yields(session)
}

/// Free memory as the kernel counts it (`MemAvailable`), in MiB.
pub fn mem_available_mib() -> Option<u64> {
    imp::mem_available_mib()
}

/// This machine's name.
pub fn host_name() -> Option<String> {
    imp::host_name()
        .map(|name| name.trim().to_owned())
        .filter(|name| !name.is_empty())
}
