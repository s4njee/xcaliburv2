//! Limits a process puts on itself before it opens somebody else's file.

use std::io;
use std::mem::{size_of, zeroed};
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::process::Child;
use std::ptr::null;

use windows_sys::Win32::Foundation::HANDLE;
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_ACTIVE_PROCESS,
    JOB_OBJECT_LIMIT_DIE_ON_UNHANDLED_EXCEPTION, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    JOB_OBJECT_LIMIT_PRIORITY_CLASS, JOB_OBJECT_LIMIT_PROCESS_MEMORY,
    JOB_OBJECT_LIMIT_PROCESS_TIME, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
    JobObjectExtendedLimitInformation, SetInformationJobObject,
};
use windows_sys::Win32::System::Threading::{BELOW_NORMAL_PRIORITY_CLASS, GetCurrentProcess};

/// Caps this process at `memory` bytes committed and `cpu_seconds` of processor time, lowers its
/// priority, and lets it start no other process. There is no way back.
pub fn confine(memory: usize, cpu_seconds: u32) -> io::Result<()> {
    // SAFETY: the structure is plain numbers, for which zero is valid.
    let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { zeroed() };
    limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_ACTIVE_PROCESS
        | JOB_OBJECT_LIMIT_DIE_ON_UNHANDLED_EXCEPTION
        | JOB_OBJECT_LIMIT_PRIORITY_CLASS
        | JOB_OBJECT_LIMIT_PROCESS_MEMORY
        | JOB_OBJECT_LIMIT_PROCESS_TIME;
    limits.BasicLimitInformation.ActiveProcessLimit = 1;
    limits.BasicLimitInformation.PriorityClass = BELOW_NORMAL_PRIORITY_CLASS;
    // In units of 100 ns.
    limits.BasicLimitInformation.PerProcessUserTimeLimit = i64::from(cpu_seconds) * 10_000_000;
    limits.ProcessMemoryLimit = memory;
    // SAFETY: the pseudo handle is this process itself. The job lives while a process is in it,
    // so its handle may go.
    unsafe { in_job(&limits, GetCurrentProcess()) }.map(drop)
}

/// A program we started that ends when this is dropped and when this process ends, however it
/// ends: Windows then closes the job's only handle.
#[derive(Debug)]
pub struct Bound {
    _job: OwnedHandle,
}

impl Bound {
    /// `child` may have limited itself with [`confine`] already, or do so later: the job is new
    /// and empty, so Windows nests the two.
    pub fn to_us(child: &Child) -> io::Result<Self> {
        // SAFETY: the structure is plain numbers, for which zero is valid.
        let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { zeroed() };
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        // SAFETY: the child's handle is open while it is borrowed.
        let job = unsafe { in_job(&limits, child.as_raw_handle()) }?;
        Ok(Self { _job: job })
    }
}

/// Puts `process` in a new job with these limits.
///
/// # Safety
///
/// `process` is an open handle with the right to do so.
unsafe fn in_job(
    limits: &JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
    process: HANDLE,
) -> io::Result<OwnedHandle> {
    // SAFETY: both arguments may be null, and then no other program inherits the handle; it is
    // ours alone. `limits` is the structure the class names and outlives the call.
    unsafe {
        let job = CreateJobObjectW(null(), null());
        if job.is_null() {
            return Err(io::Error::last_os_error());
        }
        let job = OwnedHandle::from_raw_handle(job);
        let done = SetInformationJobObject(
            job.as_raw_handle(),
            JobObjectExtendedLimitInformation,
            std::ptr::from_ref(limits).cast(),
            size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        ) != 0
            && AssignProcessToJobObject(job.as_raw_handle(), process) != 0;
        if done {
            Ok(job)
        } else {
            Err(io::Error::last_os_error())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    const CHILD: &str = "XX_WINAPI_LIMITS_CHILD";

    /// Runs in a process of its own, since the limits can't be taken off.
    #[test]
    fn a_confined_process_gets_no_more_memory_and_starts_nothing() {
        if std::env::var_os(CHILD).is_some() {
            confine(64 << 20, 20).unwrap();
            let mut small = Vec::<u8>::new();
            small.try_reserve_exact(8 << 20).unwrap();
            let mut large = Vec::<u8>::new();
            assert!(large.try_reserve_exact(128 << 20).is_err());
            assert!(Command::new("cmd").args(["/c", "exit"]).status().is_err());
            return;
        }
        let name = "limits::tests::a_confined_process_gets_no_more_memory_and_starts_nothing";
        let child = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", name, "--nocapture"])
            .env(CHILD, "1")
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&child.stderr);
        assert!(child.status.success(), "{said}");
        assert!(String::from_utf8_lossy(&child.stdout).contains("1 passed"));
    }

    const ROLE: &str = "XX_WINAPI_BOUND_ROLE";

    /// The test starts an "app", which starts a helper and is killed. The helper has the pipe the
    /// test reads, so the pipe ends only when the helper is gone too.
    #[test]
    fn a_bound_program_ends_with_the_one_that_started_it() {
        use std::io::{BufRead, BufReader, Read};
        use std::process::Stdio;
        use std::time::Duration;

        let me = |role: &str| {
            let name = "limits::tests::a_bound_program_ends_with_the_one_that_started_it";
            let mut command = Command::new(std::env::current_exe().unwrap());
            command
                .args(["--exact", name, "--nocapture"])
                .env(ROLE, role);
            command
        };
        match std::env::var(ROLE).as_deref() {
            Ok("helper") => {
                confine(64 << 20, 20).unwrap();
                eprintln!("helper is limited");
                std::thread::sleep(Duration::from_secs(120));
                return;
            }
            Ok(app) => {
                let mut helper = me("helper").stderr(Stdio::piped()).spawn().unwrap();
                let early = (app == "early").then(|| Bound::to_us(&helper).unwrap());
                let mut said = String::new();
                BufReader::new(helper.stderr.take().unwrap())
                    .read_line(&mut said)
                    .unwrap();
                assert!(said.contains("helper is limited"), "{said}");
                let _bound = early.unwrap_or_else(|| Bound::to_us(&helper).unwrap());
                println!("app is ready");
                std::thread::sleep(Duration::from_secs(120));
                helper.wait().unwrap();
                return;
            }
            Err(_) => {}
        }
        for app in ["early", "late"] {
            let mut child = me(app).stdout(Stdio::piped()).spawn().unwrap();
            let mut out = BufReader::new(child.stdout.take().unwrap());
            let mut line = String::new();
            while !line.contains("app is ready") {
                line.clear();
                assert!(out.read_line(&mut line).unwrap() > 0, "{app}: no app");
            }
            let (done, ended) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                let _ = out.read_to_end(&mut Vec::new());
                let _ = done.send(());
            });
            assert!(ended.recv_timeout(Duration::from_millis(300)).is_err());
            // As a crash would, without a chance to tidy up.
            child.kill().unwrap();
            child.wait().unwrap();
            ended
                .recv_timeout(Duration::from_secs(60))
                .unwrap_or_else(|_| panic!("{app}: the helper goes on"));
        }

        // Dropping it is enough.
        let mut helper = me("helper").stderr(Stdio::null()).spawn().unwrap();
        drop(Bound::to_us(&helper).unwrap());
        helper.wait().unwrap();
    }
}
