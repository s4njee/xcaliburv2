//! Limits a process puts on itself before it opens somebody else's file, and on the programs it
//! starts.

use std::io;
use std::mem::{size_of, zeroed};
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::os::windows::process::CommandExt;
use std::process::{Child, Command};
use std::ptr::{null, null_mut};

use windows_sys::Win32::Foundation::{HANDLE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, TH32CS_SNAPTHREAD, THREADENTRY32, Thread32First, Thread32Next,
};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_ACTIVE_PROCESS,
    JOB_OBJECT_LIMIT_DIE_ON_UNHANDLED_EXCEPTION, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    JOB_OBJECT_LIMIT_PRIORITY_CLASS, JOB_OBJECT_LIMIT_PROCESS_MEMORY,
    JOB_OBJECT_LIMIT_PROCESS_TIME, JOBOBJECT_BASIC_PROCESS_ID_LIST,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectBasicProcessIdList,
    JobObjectExtendedLimitInformation, QueryInformationJobObject, SetInformationJobObject,
    TerminateJobObject,
};
use windows_sys::Win32::System::Threading::{
    BELOW_NORMAL_PRIORITY_CLASS, CREATE_SUSPENDED, GetCurrentProcess, GetProcessIdOfThread,
    OpenThread, ResumeThread, SuspendThread, THREAD_QUERY_LIMITED_INFORMATION,
    THREAD_SUSPEND_RESUME,
};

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
    job: OwnedHandle,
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
        Ok(Self { job })
    }

    /// Start a program that is bound to us before it runs, and so is whatever it starts.
    /// `flags` are Windows' process creation flags.
    pub fn spawn(command: &mut Command, flags: u32) -> io::Result<(Child, Self)> {
        let mut child = command.creation_flags(flags | CREATE_SUSPENDED).spawn()?;
        let bound = Self::to_us(&child).and_then(|bound| {
            let mut started = false;
            for thread in threads_of(&[child.id()])? {
                // SAFETY: an open handle with the right to do so.
                started |= unsafe { ResumeThread(thread.1.as_raw_handle()) } != u32::MAX;
            }
            if started {
                Ok(bound)
            } else {
                Err(io::Error::other("Windows didn't let the program start"))
            }
        });
        match bound {
            Ok(bound) => Ok((child, bound)),
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                Err(error)
            }
        }
    }

    /// End it at once, with everything it started.
    pub fn end(&self) -> io::Result<()> {
        // SAFETY: the job's handle is open.
        if unsafe { TerminateJobObject(self.job.as_raw_handle(), 1) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    /// Stop it, with everything it started, until the result is dropped.
    pub fn suspend(&self) -> io::Result<Suspended> {
        let mut stopped = Suspended(Vec::new());
        // One that isn't stopped yet may start another thread or program meanwhile.
        for _ in 0..20 {
            let mut more = false;
            for (id, thread) in threads_of(&self.programs()?)? {
                if stopped.0.iter().any(|(known, _)| *known == id) {
                    continue;
                }
                // SAFETY: an open handle with the right to do so.
                if unsafe { SuspendThread(thread.as_raw_handle()) } != u32::MAX {
                    stopped.0.push((id, thread));
                    more = true;
                }
            }
            if !more {
                break;
            }
        }
        Ok(stopped)
    }

    /// The numbers of the programs in the job.
    fn programs(&self) -> io::Result<Vec<u32>> {
        const MOST: usize = 1024;
        // Two counts of 32 bits, then a number per program.
        let mut list = vec![0usize; MOST + 1];
        // SAFETY: the buffer is as long as it says, and aligned for the structure.
        let done = unsafe {
            QueryInformationJobObject(
                self.job.as_raw_handle(),
                JobObjectBasicProcessIdList,
                list.as_mut_ptr().cast(),
                size_of_val(list.as_slice()) as u32,
                null_mut(),
            )
        };
        if done == 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: Windows filled in the structure at the start of the buffer.
        let count = unsafe {
            (*list.as_ptr().cast::<JOBOBJECT_BASIC_PROCESS_ID_LIST>()).NumberOfProcessIdsInList
        } as usize;
        let first = std::mem::offset_of!(JOBOBJECT_BASIC_PROCESS_ID_LIST, ProcessIdList)
            / size_of::<usize>();
        Ok((list.iter().skip(first).take(count.min(MOST)))
            .map(|id| *id as u32)
            .collect())
    }
}

/// Threads that [`Bound::suspend`] stopped. They go on when this is dropped.
#[derive(Debug)]
pub struct Suspended(Vec<(u32, OwnedHandle)>);

impl Drop for Suspended {
    fn drop(&mut self) {
        for (_, thread) in &self.0 {
            // SAFETY: an open handle with the right to do so.
            unsafe { ResumeThread(thread.as_raw_handle()) };
        }
    }
}

/// The threads of these programs, by number.
fn threads_of(programs: &[u32]) -> io::Result<Vec<(u32, OwnedHandle)>> {
    // SAFETY: takes plain numbers; the handle is ours alone.
    let list = unsafe {
        let list = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0);
        if list == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        OwnedHandle::from_raw_handle(list)
    };
    // SAFETY: the structure is plain numbers, for which zero is valid.
    let mut entry: THREADENTRY32 = unsafe { zeroed() };
    entry.dwSize = size_of::<THREADENTRY32>() as u32;
    let mut found = Vec::new();
    // SAFETY: an open list, and a structure that says how long it is.
    let mut more = unsafe { Thread32First(list.as_raw_handle(), &mut entry) } != 0;
    while more {
        if programs.contains(&entry.th32OwnerProcessID) {
            // SAFETY: takes plain numbers; the handle is ours alone. Another program's thread may
            // have the number by now, so Windows is asked whose it is.
            unsafe {
                let thread = OpenThread(
                    THREAD_SUSPEND_RESUME | THREAD_QUERY_LIMITED_INFORMATION,
                    0,
                    entry.th32ThreadID,
                );
                if !thread.is_null() {
                    let thread = OwnedHandle::from_raw_handle(thread);
                    if programs.contains(&GetProcessIdOfThread(thread.as_raw_handle())) {
                        found.push((entry.th32ThreadID, thread));
                    }
                }
            }
        }
        // SAFETY: as above.
        more = unsafe { Thread32Next(list.as_raw_handle(), &mut entry) } != 0;
    }
    Ok(found)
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

    #[test]
    fn a_bound_program_stops_goes_on_and_ends() {
        use std::io::{BufRead, BufReader};
        use std::process::Stdio;
        use std::sync::mpsc;
        use std::time::Duration;

        // cmd starts ping, so there are two programs.
        let mut command = Command::new("cmd");
        command
            .args(["/c", "ping -n 60 127.0.0.1"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped());
        let (mut child, bound) = Bound::spawn(&mut command, 0).unwrap();
        let output = BufReader::new(child.stdout.take().unwrap());
        let (send, lines) = mpsc::channel();
        std::thread::spawn(move || {
            for line in output.lines().map_while(Result::ok) {
                if line.contains("127.0.0.1") && send.send(()).is_err() {
                    break;
                }
            }
        });
        let next = |seconds| lines.recv_timeout(Duration::from_secs(seconds));
        for _ in 0..3 {
            next(20).expect("it runs");
        }
        let programs = bound.programs().unwrap();
        assert!(programs.len() >= 2 && programs.contains(&child.id()));
        let stopped = bound.suspend().unwrap();
        std::thread::sleep(Duration::from_millis(400));
        while lines.try_recv().is_ok() {}
        next(3).expect_err("it is stopped");
        drop(stopped);
        next(20).expect("it goes on");
        let _stopped = bound.suspend().unwrap();
        bound.end().unwrap();
        child.wait().unwrap();
        // Its pipe ends when ping has gone too.
        while next(20).is_ok() {}
        assert_eq!(next(20), Err(mpsc::RecvTimeoutError::Disconnected));
        assert!(bound.programs().unwrap().is_empty());
    }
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
