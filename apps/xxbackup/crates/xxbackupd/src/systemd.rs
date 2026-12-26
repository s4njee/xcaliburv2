//! What systemd and logind want to know: that the daemon is up, alive or
//! ending, and that the computer must not sleep during a job.

use crate::log::{Level, log};
use std::env;
use std::ffi::OsStr;
use std::io::{self, BufRead, BufReader};
use std::os::unix::net::UnixDatagram;
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::Duration;

/// `sd_notify`. Without systemd it does nothing.
pub struct Notify(Option<UnixDatagram>);

impl Notify {
    pub fn from_environment() -> Self {
        let socket = env::var_os("NOTIFY_SOCKET").and_then(|name| {
            connect(&name)
                .inspect_err(|error| log(Level::Warning, format!("cannot reach systemd: {error}")))
                .ok()
        });
        Self(socket)
    }

    pub fn send(&self, state: &str) {
        if let Some(socket) = &self.0 {
            // systemd misses the watchdog soon enough if this keeps failing.
            let _ = socket.send(state.as_bytes());
        }
    }
}

fn connect(name: &OsStr) -> io::Result<UnixDatagram> {
    let socket = UnixDatagram::unbound()?;
    #[cfg(target_os = "linux")]
    {
        use std::os::linux::net::SocketAddrExt;
        use std::os::unix::ffi::OsStrExt;
        use std::os::unix::net::SocketAddr;
        if let Some(name) = name.as_bytes().strip_prefix(b"@") {
            socket.connect_addr(&SocketAddr::from_abstract_name(name)?)?;
            return Ok(socket);
        }
    }
    socket.connect(name)?;
    Ok(socket)
}

/// How often systemd wants to hear from this process.
pub fn watchdog() -> Option<Duration> {
    let number = |name| env::var(name).ok()?.parse::<u64>().ok();
    if number("WATCHDOG_PID").is_some_and(|pid| pid != u64::from(std::process::id())) {
        return None;
    }
    number("WATCHDOG_USEC")
        .filter(|&micros| micros > 0)
        .map(Duration::from_micros)
}

/// Keeps the computer awake as long as it lives.
pub struct Awake(Option<Child>);

impl Awake {
    /// A computer that cannot be kept awake is no reason not to back it up.
    pub fn new() -> Self {
        let mut command = if cfg!(target_os = "macos") {
            let mut command = Command::new("caffeinate");
            command.arg("-i");
            command
        } else {
            let mut command = Command::new("systemd-inhibit");
            command.args([
                "--what=sleep",
                "--who=xxbackup",
                "--why=A backup job is running",
                "--mode=block",
            ]);
            command
        };
        // `cat` ends with this process, however that ends, and the lock with it.
        let warn = |reason: &dyn std::fmt::Display| {
            log(
                Level::Warning,
                format!("the computer may sleep during jobs: {reason}"),
            );
        };
        let mut child = command
            .arg("cat")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .inspect_err(|error| warn(error))
            .ok();
        // What it says, such as that it may not do this, is a line of the log like all others.
        if let Some(errors) = child.as_mut().and_then(|child| child.stderr.take()) {
            thread::spawn(move || {
                for line in BufReader::new(errors).split(b'\n').map_while(Result::ok) {
                    warn(&String::from_utf8_lossy(&line));
                }
            });
        }
        Self(child)
    }
}

impl Drop for Awake {
    fn drop(&mut self) {
        if let Some(child) = &mut self.0 {
            drop(child.stdin.take());
            let _ = child.wait();
        }
    }
}
