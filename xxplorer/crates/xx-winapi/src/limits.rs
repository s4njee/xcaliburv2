//! Limits a process puts on itself before it opens somebody else's file.

use std::io;
use std::mem::{size_of, zeroed};
use std::ptr::null;

use windows_sys::Win32::Foundation::CloseHandle;
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_ACTIVE_PROCESS,
    JOB_OBJECT_LIMIT_DIE_ON_UNHANDLED_EXCEPTION, JOB_OBJECT_LIMIT_PRIORITY_CLASS,
    JOB_OBJECT_LIMIT_PROCESS_MEMORY, JOB_OBJECT_LIMIT_PROCESS_TIME,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
    SetInformationJobObject,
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
    // SAFETY: both arguments may be null; `limits` is the structure the class names and outlives
    // the call; the job's handle is ours and is closed once. A job lives while a process is in it.
    unsafe {
        let job = CreateJobObjectW(null(), null());
        if job.is_null() {
            return Err(io::Error::last_os_error());
        }
        let done = SetInformationJobObject(
            job,
            JobObjectExtendedLimitInformation,
            (&raw const limits).cast(),
            size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        ) != 0
            && AssignProcessToJobObject(job, GetCurrentProcess()) != 0;
        let result = if done {
            Ok(())
        } else {
            Err(io::Error::last_os_error())
        };
        CloseHandle(job);
        result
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
}
