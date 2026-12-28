//! Tools as cancellable process groups (plan.md G4.1). A task's processes share one group, so a
//! cancel reaches `vspipe` and `ffmpeg` and anything they started: SIGTERM, then SIGKILL after
//! the grace period. stderr goes to the task's log; stdout is read line by line.

use std::fs::File;
use std::io::{self, BufRead, BufReader, Read};
use std::os::unix::process::ExitStatusExt;
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::thread;
use std::time::Duration;

use x_process::{Control, Outcome, ProcessGroup};
use xdis_core::FailureClass;

use crate::TaskError;

/// Cancels a task. Clones share one flag.
#[derive(Clone, Debug, Default)]
pub struct CancelToken {
    cancelled: Arc<AtomicBool>,
    paused: Arc<AtomicUsize>,
}

impl CancelToken {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
    }
    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }

    pub(crate) fn set_paused(&self, paused: bool) {
        self.paused.store(usize::from(paused), Ordering::SeqCst);
    }

    /// Ctrl-C and SIGTERM cancel from now on.
    pub fn register_signals(&self) -> io::Result<()> {
        use signal_hook::{consts::signal::*, flag};
        flag::register(SIGTERM, self.cancelled.clone())?;
        flag::register(SIGINT, self.cancelled.clone())?;
        flag::register_usize(SIGUSR1, self.paused.clone(), 1)?;
        flag::register_usize(SIGUSR2, self.paused.clone(), 0)?;
        Ok(())
    }
}

/// From SIGTERM to SIGKILL.
pub const GRACE: Duration = Duration::from_secs(10);
const POLL: Duration = Duration::from_millis(50);

fn spawn_failed(cmd: &Command, e: io::Error) -> TaskError {
    let class = if e.kind() == io::ErrorKind::NotFound {
        FailureClass::Capability
    } else {
        FailureClass::Transient
    };
    TaskError::Failed {
        class,
        message: format!("could not run {}: {e}", cmd.get_program().to_string_lossy()),
    }
}

pub(crate) fn io_failed(e: io::Error) -> TaskError {
    TaskError::Failed {
        class: FailureClass::Transient,
        message: e.to_string(),
    }
}

/// Waits for every child, stopping the group when `cancel` fires. Returns the statuses in order.
fn wait_all(
    children: &mut [Child],
    group: ProcessGroup,
    cancel: &CancelToken,
) -> Result<Vec<ExitStatus>, TaskError> {
    let outcome = group
        .wait(children, POLL, GRACE, || {
            if cancel.is_cancelled() {
                Control::Cancel
            } else if cancel.paused.load(Ordering::SeqCst) != 0 {
                Control::Pause
            } else {
                Control::Run
            }
        })
        .map_err(io_failed)?;
    match outcome {
        Outcome::Exited(statuses) if !cancel.is_cancelled() => Ok(statuses),
        _ => Err(TaskError::Cancelled),
    }
}

/// The last lines of a log, for an error message.
pub fn tail(log: &Path, lines: usize) -> String {
    tail_from(log, 0, lines)
}

/// The last lines of a log written after byte `from`: this attempt's.
fn tail_from(log: &Path, from: u64, lines: usize) -> String {
    let bytes = std::fs::read(log).unwrap_or_default();
    let text = String::from_utf8_lossy(bytes.get(from as usize..).unwrap_or_default()).into_owned();
    let all: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
    all[all.len().saturating_sub(lines)..].join("\n")
}

fn failed(what: &str, status: ExitStatus, log: &Path, from: u64) -> TaskError {
    let tail = tail_from(log, from, 12);
    // Killed by a signal we did not send (the OOM killer, a reboot) or out of disk: try again.
    let class = if status.signal().is_some() || tail.contains("No space left") {
        FailureClass::Transient
    } else {
        FailureClass::Deterministic
    };
    TaskError::Failed {
        class,
        message: format!("{what} exited {status}\n{tail}"),
    }
}

/// Runs `cmd`, calling `line` with each line of its stdout as it comes. stderr goes to `log`.
pub fn run(
    cmd: &mut Command,
    log: &Path,
    cancel: &CancelToken,
    line: impl FnMut(&str) + Send,
) -> Result<(), TaskError> {
    run_read(cmd, log, cancel, |out| stream_lines(out, line))
}

/// Runs `cmd`, giving its stdout to `read`, which reads it to the end. stderr goes to `log`.
pub fn run_read<R: Send>(
    cmd: &mut Command,
    log: &Path,
    cancel: &CancelToken,
    read: impl FnOnce(std::process::ChildStdout) -> R + Send,
) -> Result<R, TaskError> {
    if cancel.is_cancelled() {
        return Err(TaskError::Cancelled);
    }
    let file = open_log(log)?;
    let from = file.metadata().map_or(0, |m| m.len());
    let what = cmd.get_program().to_string_lossy().into_owned();
    cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(file);
    let (group, mut child) = ProcessGroup::spawn(cmd).map_err(|e| spawn_failed(cmd, e))?;
    let out = child.stdout.take().expect("stdout is piped");
    let (statuses, read) = thread::scope(|scope| {
        let reader = scope.spawn(move || read(out));
        let statuses = wait_all(std::slice::from_mut(&mut child), group, cancel);
        (statuses, reader.join())
    });
    let status = statuses?[0];
    if !status.success() {
        return Err(failed(&what, status, log, from));
    }
    read.map_err(|_| TaskError::Failed {
        class: FailureClass::Transient,
        message: format!("reading the output of {what} failed"),
    })
}

/// Runs `source | sink` in one process group, calling `line` with each line of the sink's stdout
/// as it comes (FFmpeg's `-progress pipe:1`).
pub fn run_pipe(
    source: &mut Command,
    sink: &mut Command,
    log: &Path,
    cancel: &CancelToken,
    line: impl FnMut(&str) + Send,
) -> Result<(), TaskError> {
    if cancel.is_cancelled() {
        return Err(TaskError::Cancelled);
    }
    let file = open_log(log)?;
    let from = file.metadata().map_or(0, |m| m.len());
    source
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(file.try_clone().map_err(io_failed)?);
    let (group, mut first) = ProcessGroup::spawn(source).map_err(|e| spawn_failed(source, e))?;
    let pipe = first.stdout.take().expect("stdout is piped");
    sink.stdin(Stdio::from(pipe))
        .stdout(Stdio::piped())
        .stderr(file);
    let second = group.spawn_member(sink);
    // `sink` keeps this process's copy of the pipe's reading end. While that is open, a source
    // whose sink ended early (a full disk) waits for a reader for ever, and never gets SIGPIPE.
    sink.stdin(Stdio::null());
    let mut second = match second {
        Ok(c) => c,
        Err(e) => {
            group.abort();
            let _ = first.wait();
            return Err(spawn_failed(sink, e));
        }
    };
    let out = second.stdout.take().expect("stdout is piped");
    let mut children = [first, second];
    let result = thread::scope(|scope| {
        let reader = scope.spawn(move || stream_lines(out, line));
        let statuses = wait_all(&mut children, group, cancel);
        let _ = reader.join();
        statuses
    })?;
    let what = [source, sink].map(|c| c.get_program().to_string_lossy().into_owned());
    // The sink's failure says more: a source that dies of SIGPIPE only follows it.
    for (i, status) in [(1, result[1]), (0, result[0])] {
        if !status.success() {
            return Err(failed(&what[i], status, log, from));
        }
    }
    Ok(())
}

fn open_log(log: &Path) -> Result<File, TaskError> {
    if let Some(dir) = log.parent() {
        std::fs::create_dir_all(dir).map_err(io_failed)?;
    }
    std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(log)
        .map_err(io_failed)
}

fn stream_lines(out: impl Read, mut line: impl FnMut(&str)) {
    let mut reader = BufReader::new(out);
    let mut buf = String::new();
    while reader.read_line(&mut buf).is_ok_and(|n| n > 0) {
        line(buf.trim_end());
        buf.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    fn sh(script: &str) -> Command {
        let mut c = Command::new("sh");
        c.args(["-c", script]);
        c
    }

    #[test]
    fn pipes_and_streams_lines() {
        let d = tempfile::tempdir().unwrap();
        let log = d.path().join("t.log");
        let mut seen = Vec::new();
        run_pipe(
            &mut sh("printf 'a\\nb\\nc\\n'"),
            &mut sh("wc -l; echo oops >&2"),
            &log,
            &CancelToken::new(),
            |l| seen.push(l.trim().to_string()),
        )
        .unwrap();
        assert_eq!(seen, ["3"]);
        assert_eq!(tail(&log, 5), "oops");
    }

    #[test]
    fn a_failure_carries_its_log_and_class() {
        let d = tempfile::tempdir().unwrap();
        let log = d.path().join("t.log");
        let err = run(
            &mut sh("echo broken frame >&2; exit 3"),
            &log,
            &CancelToken::new(),
            |_| {},
        )
        .unwrap_err();
        match err {
            TaskError::Failed { class, message } => {
                assert_eq!(class, FailureClass::Deterministic);
                assert!(message.contains("broken frame"), "{message}");
            }
            e => panic!("{e:?}"),
        }
        let err = run(
            &mut Command::new("/nonexistent/tool"),
            &log,
            &CancelToken::new(),
            |_| {},
        )
        .unwrap_err();
        assert!(matches!(
            err,
            TaskError::Failed {
                class: FailureClass::Capability,
                ..
            }
        ));
    }

    #[test]
    fn a_source_ends_with_a_sink_that_failed_early() {
        let d = tempfile::tempdir().unwrap();
        let cancel = CancelToken::new();
        let (done, waiting) = std::sync::mpsc::channel::<()>();
        let c2 = cancel.clone();
        // Ends a source that hangs, so that the test fails instead of hanging too.
        let t = thread::spawn(move || {
            if waiting.recv_timeout(Duration::from_secs(20)).is_err() {
                c2.cancel();
            }
        });
        let err = run_pipe(
            // Far more than a pipe holds.
            &mut sh("exec cat /dev/zero"),
            &mut sh("head -c 10 >/dev/null; echo 'No space left on device' >&2; exit 228"),
            &d.path().join("t.log"),
            &cancel,
            |_| {},
        )
        .unwrap_err();
        let _ = done.send(());
        t.join().unwrap();
        match err {
            TaskError::Failed { class, message } => {
                assert_eq!(class, FailureClass::Transient);
                assert!(message.contains("228"), "{message}");
            }
            e => panic!("the source outlived its sink: {e:?}"),
        }
    }

    #[test]
    fn cancel_stops_the_whole_group() {
        let d = tempfile::tempdir().unwrap();
        let marker = d.path().join("survived");
        let cancel = CancelToken::new();
        let c2 = cancel.clone();
        let t = thread::spawn(move || {
            thread::sleep(Duration::from_millis(200));
            c2.cancel();
        });
        let started = Instant::now();
        let script = format!("(sleep 1; touch '{}') & sleep 30", marker.display());
        let err = run_pipe(
            &mut sh(&script),
            &mut sh("cat"),
            &d.path().join("l"),
            &cancel,
            |_| {},
        )
        .unwrap_err();
        t.join().unwrap();
        assert!(matches!(err, TaskError::Cancelled));
        assert!(started.elapsed() < Duration::from_secs(5));
        thread::sleep(Duration::from_millis(1300));
        assert!(!marker.exists(), "a grandchild outlived the cancel");
    }
}
