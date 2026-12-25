//! Commands that a backup runs. None outlives its time or a cancelled job.

use crate::job::{Error, Result};
use std::io::Read;
use std::os::unix::process::CommandExt;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::thread;
use std::time::{Duration, Instant};

/// How long a command has to end after it was asked to.
const PATIENCE: Duration = Duration::from_secs(5);
const POLL: Duration = Duration::from_millis(20);

/// Ends the command with all that it has started, if it still runs.
struct Guard(Child);

impl Drop for Guard {
    fn drop(&mut self) {
        if !matches!(self.0.try_wait(), Ok(None)) {
            return;
        }
        let group = i32::try_from(self.0.id())
            .ok()
            .and_then(rustix::process::Pid::from_raw);
        let signal = |signal| {
            if let Some(group) = group {
                let _ = rustix::process::kill_process_group(group, signal);
            }
        };
        signal(rustix::process::Signal::TERM);
        let asked = Instant::now();
        while asked.elapsed() < PATIENCE {
            if !matches!(self.0.try_wait(), Ok(None)) {
                return;
            }
            thread::sleep(POLL);
        }
        signal(rustix::process::Signal::KILL);
        let _ = self.0.wait();
    }
}

/// Run a command to its end. `name` is for messages.
pub(crate) fn run(
    command: &mut Command,
    name: &str,
    timeout: Duration,
    cancelled: &dyn Fn() -> Result<()>,
) -> Result<ExitStatus> {
    let started = Instant::now();
    let child = command
        .stdin(Stdio::null())
        .process_group(0)
        .spawn()
        .map_err(|error| Error::invalid_request(format!("cannot run {name}: {error}")))?;
    let mut child = Guard(child);
    loop {
        if let Some(status) = child.0.try_wait()? {
            return Ok(status);
        }
        cancelled()?;
        if started.elapsed() >= timeout {
            return Err(Error::invalid_request(format!(
                "{name} took longer than {} s",
                timeout.as_secs_f64()
            )));
        }
        thread::sleep(POLL);
    }
}

/// Run a command that has to succeed, and get what it prints.
pub(crate) fn output(
    command: &mut Command,
    name: &str,
    timeout: Duration,
    cancelled: &dyn Fn() -> Result<()>,
) -> Result<String> {
    // Files, because nobody has to empty them while the command runs.
    let (mut out, mut err) = (tempfile::tempfile()?, tempfile::tempfile()?);
    command.stdout(out.try_clone()?).stderr(err.try_clone()?);
    let status = run(command, name, timeout, cancelled)?;
    let mut text = String::new();
    let from = if status.success() { &mut out } else { &mut err };
    std::io::Seek::rewind(from)?;
    let mut bytes = Vec::new();
    from.take(64 << 10).read_to_end(&mut bytes)?;
    text.push_str(&String::from_utf8_lossy(&bytes));
    if status.success() {
        return Ok(text);
    }
    Err(Error::invalid_request(format!(
        "{name} failed ({status}): {}",
        text.trim()
    )))
}
