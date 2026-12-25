//! Process actions are separate from drawing and sampling. No PID-only signal fallback.
use crate::model::ProcessId;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProcessAction {
    Quit,
    ForceQuit,
    Signal(i32),
    Renice(i32),
}
impl ProcessAction {
    pub fn signal(self) -> Result<i32, String> {
        match self {
            Self::Quit => Ok(libc::SIGTERM),
            Self::ForceQuit => Ok(libc::SIGKILL),
            Self::Signal(n) if valid_signal(n) => Ok(n),
            _ => Err("Invalid signal".into()),
        }
    }
    pub fn label(self) -> String {
        match self {
            Self::Quit => "Quit (SIGTERM)".into(),
            Self::ForceQuit => "Force Quit (SIGKILL)".into(),
            Self::Signal(signal) => {
                #[cfg(target_os = "linux")]
                if signal >= libc::SIGRTMIN() {
                    return format!("Send RTMIN+{} ({signal})", signal - libc::SIGRTMIN());
                }
                format!("Send {} ({signal})", signal_name(signal))
            }
            Self::Renice(nice) => format!("Set nice to {nice}"),
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct ActionRequest {
    pub id: ProcessId,
    pub uid: Option<u32>,
    pub action: ProcessAction,
}

pub fn current_uid() -> Option<u32> {
    #[cfg(unix)]
    {
        Some(unsafe { libc::getuid() })
    }
    #[cfg(not(unix))]
    {
        None
    }
}

pub fn execute(request: ActionRequest) -> Result<String, String> {
    if request.id.pid <= 1
        || request.id.pid == std::process::id()
        || request.id.pid > i32::MAX as u32
    {
        return Err("Cannot act on PID 0, PID 1, xtop itself, or an invalid PID".into());
    }
    if request.uid.is_none() || request.uid != current_uid() {
        return Err("Only processes owned by your user can be controlled".into());
    }
    #[cfg(target_os = "macos")]
    {
        use crate::collectors::macos;
        let before = macos::process(request.id.pid)
            .ok_or("Process exited or its identity cannot be read")?;
        if before.started != request.id.started {
            return Err("Process identity changed; no signal sent".into());
        }
        let token = identity_token(request.id.pid)?;
        if token[3] != request.uid.unwrap() {
            return Err("Process owner changed; no signal sent".into());
        }
        let after = macos::process(request.id.pid).ok_or("Process exited before confirmation")?;
        if after.started != request.id.started {
            return Err("Process identity changed; no signal sent".into());
        }
        if let ProcessAction::Renice(nice) = request.action {
            renice(request.id.pid, nice)?;
        } else {
            send_token(token, request.action)?;
        }
        if let ProcessAction::Renice(nice) = request.action {
            return Ok(format!("Nice set to {nice} for PID {}", request.id.pid));
        }
        Ok(format!(
            "{} sent to PID {}. Check the live list for the result.",
            request.action.label(),
            request.id.pid
        ))
    }
    #[cfg(target_os = "linux")]
    {
        linux_execute(request)
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        Err("Process actions unavailable on this OS".into())
    }
}

#[cfg(target_os = "macos")]
fn identity_token(pid: u32) -> Result<[u32; 8], String> {
    use std::mem::{MaybeUninit, size_of};
    let unique = crate::collectors::macos::unique_info(pid)
        .ok_or("Process version unavailable; no signal sent")?;
    let mut bsd = MaybeUninit::<libc::proc_bsdinfo>::uninit();
    let read = unsafe {
        libc::proc_pidinfo(
            pid as i32,
            libc::PROC_PIDTBSDINFO,
            0,
            bsd.as_mut_ptr().cast(),
            size_of::<libc::proc_bsdinfo>() as i32,
        )
    };
    if read != size_of::<libc::proc_bsdinfo>() as i32 {
        return Err("Process ownership unavailable; no signal sent".into());
    }
    // SAFETY: the exact-sized successful proc_pidinfo call initialized the buffer.
    let bsd = unsafe { bsd.assume_init() };
    if bsd.pbi_pid != pid {
        return Err("Process identity unavailable; no signal sent".into());
    }
    Ok([
        0,
        bsd.pbi_uid,
        bsd.pbi_gid,
        bsd.pbi_ruid,
        bsd.pbi_rgid,
        pid,
        0,
        unique.version as u32,
    ])
}

#[cfg(target_os = "macos")]
fn send_token(mut token: [u32; 8], action: ProcessAction) -> Result<(), String> {
    unsafe extern "C" {
        fn proc_signal_with_audittoken(token: *mut [u32; 8], signal: i32) -> i32;
    }
    let signal = action.signal()?;
    // The kernel validates the PID version while acquiring the target. A PID
    // recycled after the identity checks cannot receive the signal.
    let error = unsafe { proc_signal_with_audittoken(&mut token, signal) };
    if error == 0 {
        Ok(())
    } else {
        Err(format!(
            "No signal sent: {}",
            std::io::Error::from_raw_os_error(error)
        ))
    }
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;
    #[test]
    fn kernel_rejects_a_changed_pid_version_without_signaling_our_child() {
        struct Disposable(std::process::Child);
        impl Drop for Disposable {
            fn drop(&mut self) {
                let _ = self.0.kill();
                let _ = self.0.wait();
            }
        }
        let mut child = Disposable(
            std::process::Command::new("/bin/sleep")
                .arg("60")
                .spawn()
                .unwrap(),
        );
        let mut token = identity_token(child.0.id()).unwrap();
        token[7] = token[7].wrapping_add(1);
        assert!(send_token(token, ProcessAction::ForceQuit).is_err());
        assert!(child.0.try_wait().unwrap().is_none());
    }
}

pub fn signal_max() -> i32 {
    #[cfg(target_os = "linux")]
    {
        libc::SIGRTMAX()
    }
    #[cfg(not(target_os = "linux"))]
    {
        31
    }
}
fn valid_signal(n: i32) -> bool {
    #[cfg(target_os = "linux")]
    let reserved = n > 31 && n < libc::SIGRTMIN();
    #[cfg(not(target_os = "linux"))]
    let reserved = false;
    (1..=signal_max()).contains(&n) && !reserved
}
pub fn adjacent_signal(n: i32, backwards: bool) -> i32 {
    let mut n = n + if backwards { -1 } else { 1 };
    while n > 0 && n <= signal_max() && !valid_signal(n) {
        n += if backwards { -1 } else { 1 };
    }
    n
}

pub fn signal_name(signal: i32) -> &'static str {
    match signal {
        libc::SIGHUP => "HUP",
        libc::SIGINT => "INT",
        libc::SIGQUIT => "QUIT",
        libc::SIGILL => "ILL",
        libc::SIGTRAP => "TRAP",
        libc::SIGABRT => "ABRT",
        libc::SIGBUS => "BUS",
        libc::SIGFPE => "FPE",
        libc::SIGKILL => "KILL",
        libc::SIGUSR1 => "USR1",
        libc::SIGSEGV => "SEGV",
        libc::SIGUSR2 => "USR2",
        libc::SIGPIPE => "PIPE",
        libc::SIGALRM => "ALRM",
        libc::SIGTERM => "TERM",
        libc::SIGCHLD => "CHLD",
        libc::SIGCONT => "CONT",
        libc::SIGSTOP => "STOP",
        libc::SIGTSTP => "TSTP",
        libc::SIGTTIN => "TTIN",
        libc::SIGTTOU => "TTOU",
        libc::SIGURG => "URG",
        libc::SIGXCPU => "XCPU",
        libc::SIGXFSZ => "XFSZ",
        libc::SIGVTALRM => "VTALRM",
        libc::SIGPROF => "PROF",
        libc::SIGWINCH => "WINCH",
        libc::SIGIO => "IO",
        libc::SIGSYS => "SYS",
        _ => "signal",
    }
}

fn renice(pid: u32, nice: i32) -> Result<(), String> {
    if !(-20..=19).contains(&nice) {
        return Err("Nice must be between -20 and 19".into());
    }
    // Unlike pidfd signals, POSIX has no atomic identity-bound priority API.
    // execute revalidates ownership/identity immediately before this operation.
    if unsafe { libc::setpriority(libc::PRIO_PROCESS, pid, nice) } != 0 {
        return Err(format!(
            "Priority unchanged: {}",
            std::io::Error::last_os_error()
        ));
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn linux_execute(request: ActionRequest) -> Result<String, String> {
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
    // SAFETY: pidfd_open returns a new descriptor bound to one task. There is
    // deliberately no kill(pid) fallback on older kernels or denied pidfds.
    let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, request.id.pid, 0) };
    if fd < 0 {
        return Err(format!(
            "Cannot open process handle: {}",
            std::io::Error::last_os_error()
        ));
    }
    let fd = unsafe { OwnedFd::from_raw_fd(fd as i32) };
    let identity = crate::collectors::linux::process_identity(request.id.pid)
        .ok_or("Process exited or identity is unreadable")?;
    if request.id.started == 0 || identity.started != request.id.started {
        return Err("Process identity changed; no action taken".into());
    }
    if Some(identity.uid) != request.uid {
        return Err("Process owner changed; no action taken".into());
    }
    if let ProcessAction::Renice(nice) = request.action {
        renice(request.id.pid, nice)?;
    } else {
        let signal = request.action.signal()?;
        // The kernel sends to the handle's task even if its numeric PID is reused.
        if unsafe {
            libc::syscall(
                libc::SYS_pidfd_send_signal,
                fd.as_raw_fd(),
                signal,
                std::ptr::null::<libc::siginfo_t>(),
                0,
            )
        } != 0
        {
            return Err(format!(
                "No signal sent: {}",
                std::io::Error::last_os_error()
            ));
        }
    }
    Ok(format!(
        "{} requested for PID {}",
        request.action.label(),
        request.id.pid
    ))
}
