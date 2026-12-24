//! What xq needs from the system about its jobs' processes: how they start (CPUs, priorities), when
//! one started (to tell it from a later process with the same pid), signals to a whole group, what
//! a job used, and an end for the jobs of a daemon that died.
//!
//! The daemon keeps a small [`Guard`] process for that. On Linux a job also asks the kernel to be
//! told when the daemon goes (`PR_SET_PDEATHSIG`), which reaches it sooner, but does not end one
//! that is paused or that ignores SIGTERM.

use std::io;
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::process::{Command, ExitStatus};
use std::time::Duration;

use crate::spec::{Limits, Usage};

/// From <sys/resource.h>; the libc crate does not have it.
#[cfg(target_os = "macos")]
mod iopolicy {
    use libc::c_int;
    pub const IOPOL_TYPE_DISK: c_int = 0;
    pub const IOPOL_SCOPE_PROCESS: c_int = 0;
    pub const IOPOL_THROTTLE: c_int = 3;
    unsafe extern "C" {
        pub fn setiopolicy_np(iotype: c_int, scope: c_int, policy: c_int) -> c_int;
    }
}
#[cfg(target_os = "macos")]
use iopolicy::{IOPOL_SCOPE_PROCESS, IOPOL_THROTTLE, IOPOL_TYPE_DISK, setiopolicy_np};

/// Makes `command` start a session of its own, with these limits, in the cgroup `procs` belongs to.
/// Returns what this system cannot do.
pub(crate) fn prepare(
    command: &mut Command,
    limits: &Limits,
    cpus: &[usize],
    procs: Option<std::fs::File>,
) -> Vec<&'static str> {
    let mut unable = Vec::new();
    let nice = limits.nice;
    let io_class = limits.io_class();
    #[cfg(target_os = "linux")]
    let (cpu_set, policy) = {
        // SAFETY: a CPU set is plain bits, and zero is the empty one. CPU_SET checks the range.
        let mut set: libc::cpu_set_t = unsafe { std::mem::zeroed() };
        for &cpu in cpus {
            unsafe { libc::CPU_SET(cpu, &mut set) };
        }
        let policy = match limits.sched.as_deref() {
            Some("batch") => Some(libc::SCHED_BATCH),
            Some("idle") => Some(libc::SCHED_IDLE),
            _ => None,
        };
        ((!cpus.is_empty()).then_some(set), policy)
    };
    #[cfg(not(target_os = "linux"))]
    {
        if !cpus.is_empty() || limits.cores.is_some() {
            unable.push("pin it to CPUs");
        }
        if limits.sched.is_some() {
            unable.push("set --sched");
        }
        if io_class.is_some_and(|(class, _)| class != 3) {
            unable.push("set --ionice best-effort (only idle)");
        }
    }
    // SAFETY: only async-signal-safe calls between fork and exec; everything they use is ready.
    unsafe {
        command.pre_exec(move || {
            use std::os::fd::AsRawFd;
            let check = |rc: libc::c_int| {
                if rc == -1 {
                    Err(io::Error::last_os_error())
                } else {
                    Ok(())
                }
            };
            libc::setsid();
            // A daemon started in the background of a script, or by nohup, has these ignored, and
            // a shell cannot trap what it was started ignoring.
            for signal in [libc::SIGINT, libc::SIGQUIT, libc::SIGHUP] {
                libc::signal(signal, libc::SIG_DFL);
            }
            if let Some(procs) = &procs {
                check(libc::write(procs.as_raw_fd(), c"0".as_ptr().cast(), 1) as libc::c_int)?;
            }
            #[cfg(target_os = "linux")]
            {
                libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM, 0, 0, 0);
                if let Some(set) = &cpu_set {
                    let size = std::mem::size_of::<libc::cpu_set_t>();
                    check(libc::sched_setaffinity(0, size, set))?;
                }
                if let Some(policy) = policy {
                    let param: libc::sched_param = std::mem::zeroed();
                    check(libc::sched_setscheduler(0, policy, &param))?;
                }
                if let Some((class, level)) = io_class {
                    // ioprio_set(IOPRIO_WHO_PROCESS, this process, class and level).
                    let value = (class << 13) | level;
                    check(libc::syscall(libc::SYS_ioprio_set, 1, 0, value) as libc::c_int)?;
                }
            }
            #[cfg(target_os = "macos")]
            if io_class.is_some_and(|(class, _)| class == 3) {
                check(setiopolicy_np(
                    IOPOL_TYPE_DISK,
                    IOPOL_SCOPE_PROCESS,
                    IOPOL_THROTTLE,
                ))?;
            }
            if let Some(nice) = nice {
                check(libc::setpriority(libc::PRIO_PROCESS, 0, nice))?;
            }
            Ok(())
        });
    }
    unable.dedup();
    unable
}

/// Waits for child `pid` to end; how it did, and what it and the children it waited for used.
pub(crate) fn wait(pid: i32) -> io::Result<(ExitStatus, Usage)> {
    // SAFETY: wait4 fills `status` and `used`, which are plain data.
    unsafe {
        let mut status = 0;
        let mut used: libc::rusage = std::mem::zeroed();
        while libc::wait4(pid, &mut status, 0, &mut used) == -1 {
            let error = io::Error::last_os_error();
            if error.kind() != io::ErrorKind::Interrupted {
                return Err(error);
            }
        }
        let ms = |t: libc::timeval| t.tv_sec as u64 * 1000 + t.tv_usec as u64 / 1000;
        // Linux counts in KiB, macOS in bytes. Only Linux counts blocks of its disks.
        let linux = cfg!(target_os = "linux");
        let blocks = |n: libc::c_long| linux.then_some(n as u64 * 512);
        let usage = Usage {
            cpu_ms: ms(used.ru_utime) + ms(used.ru_stime),
            mem_peak: used.ru_maxrss as u64 * if linux { 1024 } else { 1 },
            read: blocks(used.ru_inblock),
            written: blocks(used.ru_oublock),
        };
        Ok((ExitStatus::from_raw(status), usage))
    }
}

/// The CPU time (ms) and memory (bytes) of the processes now in group `pgid`: for jobs without a
/// cgroup.
#[cfg(target_os = "linux")]
pub(crate) fn group_use(pgid: i32) -> (u64, u64) {
    // SAFETY: plain system calls.
    let (tick, page) = unsafe {
        (
            libc::sysconf(libc::_SC_CLK_TCK),
            libc::sysconf(libc::_SC_PAGESIZE),
        )
    };
    let (mut cpu, mut memory) = (0, 0);
    for entry in std::fs::read_dir("/proc").into_iter().flatten().flatten() {
        if !entry.file_name().as_encoded_bytes()[0].is_ascii_digit() {
            continue;
        }
        let Ok(stat) = std::fs::read_to_string(entry.path().join("stat")) else {
            continue;
        };
        // After the name: state ppid pgrp … utime (12th) stime … rss (22nd).
        let rest = stat.rsplit_once(") ").map_or("", |(_, rest)| rest);
        let words: Vec<&str> = rest.split(' ').collect();
        let number = |i: usize| {
            words
                .get(i)
                .and_then(|w| w.parse::<u64>().ok())
                .unwrap_or(0)
        };
        if number(2) == pgid as u64 {
            cpu += (number(11) + number(12)) * 1000 / tick.max(1) as u64;
            memory += number(21) * page.max(0) as u64;
        }
    }
    (cpu, memory)
}

#[cfg(target_os = "macos")]
pub(crate) fn group_use(pgid: i32) -> (u64, u64) {
    const PROC_PGRP_ONLY: u32 = 2;
    #[repr(C)]
    #[derive(Default)]
    struct Timebase {
        numer: u32,
        denom: u32,
    }
    unsafe extern "C" {
        fn mach_timebase_info(info: *mut Timebase) -> libc::c_int;
    }
    let mut pids = [0i32; 4096];
    let (mut cpu, mut memory) = (0u64, 0);
    // SAFETY: each call writes at most the size it is given into plain data.
    unsafe {
        let mut base = Timebase::default();
        mach_timebase_info(&mut base);
        let size = std::mem::size_of_val(&pids) as libc::c_int;
        let n = libc::proc_listpids(PROC_PGRP_ONLY, pgid as u32, pids.as_mut_ptr().cast(), size);
        let count = (n.max(0) as usize / std::mem::size_of::<i32>()).min(pids.len());
        for &pid in pids[..count].iter().filter(|pid| **pid > 0) {
            let mut info: libc::rusage_info_v2 = std::mem::zeroed();
            if libc::proc_pid_rusage(pid, libc::RUSAGE_INFO_V2, (&raw mut info).cast()) == 0 {
                cpu += info.ri_user_time + info.ri_system_time;
                memory += info.ri_phys_footprint;
            }
        }
        let ns = cpu as u128 * base.numer as u128 / base.denom.max(1) as u128;
        ((ns / 1_000_000) as u64, memory)
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
pub(crate) fn group_use(_pgid: i32) -> (u64, u64) {
    (0, 0)
}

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

/// Readies this process to start others from several threads; call it while it has one.
///
/// macOS sets up its notification library at its first use (watching files is one), and each forked
/// child uses it too. A child forked in the middle of the setup is killed before its program runs.
pub(crate) fn ready_to_fork() {
    #[cfg(target_os = "macos")]
    {
        unsafe extern "C" {
            fn notify_is_valid_token(token: libc::c_int) -> bool;
        }
        // SAFETY: it only looks a token up, after the setup that this is for.
        unsafe { notify_is_valid_token(0) };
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
    pipe: std::sync::Mutex<std::io::PipeWriter>,
}

impl Guard {
    /// Call it while the process still has one thread: it forks.
    pub fn new(grace: Duration) -> std::io::Result<Guard> {
        let (reader, writer) = std::io::pipe()?;
        let daemon = std::process::id();
        // SAFETY: the caller has one thread, so the child may use the standard library.
        match unsafe { libc::fork() } {
            -1 => Err(std::io::Error::last_os_error()),
            0 => {
                drop(writer);
                guard(reader, grace, daemon);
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

fn guard(reader: std::io::PipeReader, grace: Duration, daemon: u32) {
    use std::io::BufRead;
    // SAFETY: plain system calls. Out of the daemon's session, so that what stops it (Ctrl-C,
    // launchd) leaves the guard to do its work; away from its output, so that nobody waits for it.
    unsafe {
        libc::setsid();
        let null = libc::open(c"/dev/null".as_ptr(), libc::O_RDWR);
        for fd in 0..3 {
            libc::dup2(null, fd);
        }
        // The socket systemd passed is the daemon's: a guard that holds it on would keep clients
        // waiting on one that nobody answers.
        let passed = std::env::var("LISTEN_PID")
            .ok()
            .and_then(|p| p.parse().ok());
        if passed == Some(daemon) {
            libc::close(3);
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
    fn a_group_and_a_child_are_measured() {
        let mut command = Command::new("/bin/sh");
        // Half a second of work, then a wait.
        command.args([
            "-c",
            "i=0; while [ $i -lt 200000 ]; do i=$((i+1)); done; sleep 30",
        ]);
        let limits = Limits {
            nice: Some(5),
            ionice: Some("idle".into()),
            ..Limits::default()
        };
        assert!(prepare(&mut command, &limits, &[], None).is_empty());
        // `wait` below reaps it.
        #[allow(clippy::zombie_processes)]
        let child = command.spawn().unwrap();
        let pid = child.id() as i32;
        let deadline = std::time::Instant::now() + Duration::from_secs(20);
        while group_use(pid).0 < 20 {
            assert!(std::time::Instant::now() < deadline, "{:?}", group_use(pid));
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(group_use(pid).1 > 100_000);
        // SAFETY: a plain system call.
        assert_eq!(
            unsafe { libc::getpriority(libc::PRIO_PROCESS, pid as _) },
            5
        );
        signal_group(pid, libc::SIGKILL);
        let (status, usage) = wait(pid).unwrap();
        assert_eq!(status.signal(), Some(libc::SIGKILL));
        assert!(usage.cpu_ms >= 10 && usage.mem_peak > 100_000, "{usage:?}");
    }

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
