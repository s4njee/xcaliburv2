//! What xq needs from the system about its jobs' processes: when one started (to tell it from a
//! later process with the same pid), signals to a whole group, and an end for the jobs of a
//! daemon that died.
//!
//! On Linux a job asks the kernel to be told when the daemon goes (`PR_SET_PDEATHSIG`). macOS has
//! nothing like it, so there the daemon keeps a small [`Guard`] process.

use std::time::Duration;

/// When process `pid` started, in units only this function's results share: `/proc/PID/stat`'s
/// field 22 on Linux, microseconds since 1970 on macOS. `None` when there is no such process.
#[cfg(not(target_os = "macos"))]
pub(crate) fn started(pid: i32) -> Option<i64> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    // The command name, in parentheses, may hold spaces: count from after it.
    let rest = &stat[stat.rfind(')')? + 2..];
    rest.split(' ').nth(19)?.parse().ok()
}

#[cfg(target_os = "macos")]
pub(crate) fn started(pid: i32) -> Option<i64> {
    // SAFETY: proc_pidinfo writes at most `size` bytes into `info`, which is plain data.
    unsafe {
        let mut info: libc::proc_bsdinfo = std::mem::zeroed();
        let size = std::mem::size_of::<libc::proc_bsdinfo>() as libc::c_int;
        let n = libc::proc_pidinfo(pid, libc::PROC_PIDTBSDINFO, 0, (&raw mut info).cast(), size);
        (n == size).then(|| info.pbi_start_tvsec as i64 * 1_000_000 + info.pbi_start_tvusec as i64)
    }
}

/// Signals the process group `pid` leads, or `pid` alone when it leads none.
pub(crate) fn signal_group(pid: i32, signal: i32) {
    // SAFETY: plain system calls; the job leads its own process group.
    unsafe {
        if libc::kill(-pid, signal) != 0 {
            libc::kill(pid, signal);
        }
    }
}

/// Stops the daemon's jobs if the daemon dies.
///
/// A process of its own that reads a pipe only the daemon writes to. The daemon says which jobs
/// run; when the pipe closes the daemon is gone, however it went, and the guard stops what is
/// left: SIGTERM, then SIGKILL after the grace period.
pub(crate) struct Guard {
    #[cfg(target_os = "macos")]
    pipe: std::sync::Mutex<std::io::PipeWriter>,
}

#[cfg(not(target_os = "macos"))]
impl Guard {
    pub fn new(_grace: Duration) -> std::io::Result<Guard> {
        Ok(Guard {})
    }

    pub fn watch(&self, _pid: i32) {}

    pub fn forget(&self, _pid: i32) {}
}

#[cfg(target_os = "macos")]
impl Guard {
    /// Call it while the process still has one thread: it forks.
    pub fn new(grace: Duration) -> std::io::Result<Guard> {
        let (reader, writer) = std::io::pipe()?;
        // SAFETY: the caller has one thread, so the child may use the standard library.
        match unsafe { libc::fork() } {
            -1 => Err(std::io::Error::last_os_error()),
            0 => {
                drop(writer);
                guard(reader, grace);
                std::process::exit(0);
            }
            _ => Ok(Guard {
                pipe: std::sync::Mutex::new(writer),
            }),
        }
    }

    pub fn watch(&self, pid: i32) {
        if let Some(start) = started(pid) {
            self.say(&format!("+{pid} {start}\n"));
        }
    }

    pub fn forget(&self, pid: i32) {
        self.say(&format!("-{pid}\n"));
    }

    fn say(&self, line: &str) {
        use std::io::Write;
        let mut pipe = self.pipe.lock().unwrap_or_else(|p| p.into_inner());
        if let Err(e) = pipe.write_all(line.as_bytes()) {
            eprintln!("xq: the guard process is gone ({e}): jobs outlive a daemon that crashes");
        }
    }
}

#[cfg(target_os = "macos")]
fn guard(reader: std::io::PipeReader, grace: Duration) {
    use std::io::BufRead;
    // SAFETY: plain system calls. Out of the daemon's session, so that what stops it (Ctrl-C,
    // launchd) leaves the guard to do its work; away from its output, so that nobody waits for it.
    unsafe {
        libc::setsid();
        let null = libc::open(c"/dev/null".as_ptr(), libc::O_RDWR);
        for fd in 0..3 {
            libc::dup2(null, fd);
        }
    }
    let mut jobs = std::collections::HashMap::new();
    for line in std::io::BufReader::new(reader)
        .lines()
        .map_while(Result::ok)
    {
        if let Some(pid) = line.strip_prefix('-').and_then(|p| p.parse::<i32>().ok()) {
            jobs.remove(&pid);
        } else if let Some((pid, start)) = line
            .strip_prefix('+')
            .and_then(|l| l.split_once(' '))
            .and_then(|(p, s)| Some((p.parse::<i32>().ok()?, s.parse::<i64>().ok()?)))
        {
            jobs.insert(pid, start);
        }
    }
    let signal = |signal: i32| {
        for (pid, start) in &jobs {
            if started(*pid) == Some(*start) {
                signal_group(*pid, signal);
            }
        }
    };
    signal(libc::SIGTERM);
    // A stopped job handles SIGTERM only once it runs again.
    signal(libc::SIGCONT);
    let until = std::time::Instant::now() + grace;
    while std::time::Instant::now() < until {
        if !jobs
            .iter()
            .any(|(pid, start)| started(*pid) == Some(*start))
        {
            return;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    signal(libc::SIGKILL);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_start_time_tells_a_process_from_a_later_one_with_its_pid() {
        let me = std::process::id() as i32;
        let start = started(me).expect("this process has a start time");
        assert_eq!(started(me), Some(start));
        std::thread::sleep(Duration::from_millis(20));
        let mut child = std::process::Command::new("sleep")
            .arg("5")
            .spawn()
            .unwrap();
        assert!(started(child.id() as i32).unwrap() > start);
        child.kill().unwrap();
        child.wait().unwrap();
        assert_eq!(started(child.id() as i32), None);
    }
}
