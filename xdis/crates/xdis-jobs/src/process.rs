//! Running tools as cancellable child processes. Each child leads its own process group, so a
//! cancel kills it together with anything it started (plan.md E2.4, E7).

use std::ffi::OsStr;
use std::io::{self, BufRead, BufReader, Read};
use std::process::{Command, ExitStatus, Stdio};
use std::thread;
use std::time::Duration;

use x_process::{Control, Outcome, ProcessGroup};

use crate::CancelToken;

/// How often a waiting call looks at its cancel token.
const POLL: Duration = Duration::from_millis(25);

#[derive(Debug)]
pub struct Output {
    pub status: ExitStatus,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

impl Output {
    /// stdout followed by stderr, as text.
    pub fn combined(&self) -> String {
        let mut all = self.stdout.clone();
        all.extend_from_slice(&self.stderr);
        String::from_utf8_lossy(&all).into_owned()
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ToolError {
    #[error("could not run {program}: {source}")]
    Spawn { program: String, source: io::Error },
    /// The message matches czbtoavif's: `<program> exited <status>` and then stderr, or stdout if
    /// stderr is empty.
    #[error("{0}")]
    Failed(String),
    #[error("cancelled")]
    Cancelled,
}

/// Runs `cmd` to completion with stdin closed and its output captured. A non-zero exit is an
/// error. When `cancel` fires, the child's whole process group is killed and `Cancelled` returned.
pub fn run(cmd: &mut Command, cancel: &CancelToken) -> Result<Output, ToolError> {
    run_io(cmd, cancel, Stdio::null(), Stdio::piped())
}

/// Runs a cancellable tool, optionally streaming its input and output via open files.
/// Diagnostics on stderr are still captured and the child's status is checked.
pub fn run_io(
    cmd: &mut Command,
    cancel: &CancelToken,
    stdin: Stdio,
    stdout: Stdio,
) -> Result<Output, ToolError> {
    checked(cmd, cancel, stdin, stdout, None)
}

type Observer = Box<dyn FnMut(&[u8]) -> bool + Send>;

/// Observe stderr as it arrives. Lines the observer consumes are not included
/// in captured diagnostics. The observer runs on the pipe's reader thread.
pub fn run_observed(
    cmd: &mut Command,
    cancel: &CancelToken,
    stdout: Stdio,
    observe: impl FnMut(&[u8]) -> bool + Send + 'static,
) -> Result<Output, ToolError> {
    checked(cmd, cancel, Stdio::null(), stdout, Some(Box::new(observe)))
}

fn checked(
    cmd: &mut Command,
    cancel: &CancelToken,
    stdin: Stdio,
    stdout: Stdio,
    observe: Option<Observer>,
) -> Result<Output, ToolError> {
    let program = program_name(cmd.get_program());
    let output = run_with_io(cmd, cancel, stdin, stdout, observe)?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let stdout = String::from_utf8_lossy(&output.stdout);
        let message = if stderr.trim().is_empty() {
            stdout.trim()
        } else {
            stderr.trim()
        };
        return Err(ToolError::Failed(format!(
            "{program} exited {}\n{message}",
            output.status
        )));
    }
    Ok(output)
}

/// Like [`run`], but returns the output whatever the exit status.
pub fn run_unchecked(cmd: &mut Command, cancel: &CancelToken) -> Result<Output, ToolError> {
    run_with_io(cmd, cancel, Stdio::null(), Stdio::piped(), None)
}

fn run_with_io(
    cmd: &mut Command,
    cancel: &CancelToken,
    stdin: Stdio,
    stdout: Stdio,
    observe: Option<Observer>,
) -> Result<Output, ToolError> {
    if cancel.is_cancelled() {
        return Err(ToolError::Cancelled);
    }
    let program = program_name(cmd.get_program());
    cmd.stdin(stdin).stdout(stdout).stderr(Stdio::piped());
    let (group, mut child) =
        ProcessGroup::spawn(cmd).map_err(|source| ToolError::Spawn { program, source })?;
    let stdout = drain(child.stdout.take());
    let stderr = match (child.stderr.take(), observe) {
        (Some(pipe), Some(mut observe)) => thread::spawn(move || {
            let mut pipe = BufReader::new(pipe);
            let mut line = Vec::new();
            let mut diagnostic = Vec::new();
            while pipe.read_until(b'\n', &mut line).is_ok_and(|n| n != 0) {
                if !observe(&line) {
                    diagnostic.extend_from_slice(&line);
                }
                line.clear();
            }
            diagnostic
        }),
        (pipe, _) => drain(pipe),
    };
    let outcome = group
        .wait(std::slice::from_mut(&mut child), POLL, Duration::ZERO, || {
            if cancel.is_cancelled() {
                Control::Cancel
            } else {
                Control::Run
            }
        })
        .map_err(|e| ToolError::Failed(format!("wait for child: {e}")))?;
    let stdout = stdout.join().unwrap_or_default();
    let stderr = stderr.join().unwrap_or_default();
    let Outcome::Exited(statuses) = outcome else {
        return Err(ToolError::Cancelled);
    };
    Ok(Output {
        status: statuses[0],
        stdout,
        stderr,
    })
}

fn drain(pipe: Option<impl Read + Send + 'static>) -> thread::JoinHandle<Vec<u8>> {
    thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(mut pipe) = pipe {
            let _ = pipe.read_to_end(&mut buf);
        }
        buf
    })
}

fn program_name(program: &OsStr) -> String {
    program.to_string_lossy().into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;
    use std::time::Instant;

    fn sh(script: &str) -> Command {
        let mut c = Command::new("sh");
        c.args(["-c", script]);
        c
    }

    #[test]
    fn captures_output_and_status() {
        let out = run(&mut sh("echo out; echo err >&2"), &CancelToken::new()).unwrap();
        assert_eq!(out.stdout, b"out\n");
        assert_eq!(out.combined(), "out\nerr\n");
        match run(&mut sh("echo bad >&2; exit 3"), &CancelToken::new()) {
            Err(ToolError::Failed(m)) => {
                assert!(m.starts_with("sh exited exit status: 3\n"), "{m}");
                assert!(m.ends_with("bad"), "{m}");
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn missing_program_is_a_spawn_error() {
        let err = run(&mut Command::new("/nonexistent/xdis-tool"), &CancelToken::new()).unwrap_err();
        assert!(
            matches!(err, ToolError::Spawn { ref source, .. } if source.kind() == io::ErrorKind::NotFound)
        );
    }

    #[test]
    fn stderr_observer_consumes_progress_but_preserves_failures() {
        let (tx, rx) = mpsc::channel();
        let err = run_observed(
            &mut sh("printf 'frame=12\\n' >&2; printf 'decoder error\\n' >&2; exit 3"),
            &CancelToken::new(),
            Stdio::null(),
            move |line| {
                if line.starts_with(b"frame=") {
                    tx.send(line.to_vec()).unwrap();
                    true
                } else {
                    false
                }
            },
        )
        .unwrap_err();
        assert_eq!(rx.recv().unwrap(), b"frame=12\n");
        assert!(err.to_string().ends_with("decoder error"));
        assert!(!err.to_string().contains("frame="));
    }

    #[test]
    fn cancel_kills_the_whole_group() {
        let dir = tempfile::tempdir().unwrap();
        let marker = dir.path().join("grandchild-survived");
        let cancel = CancelToken::new();
        let c2 = cancel.clone();
        let t = thread::spawn(move || {
            thread::sleep(Duration::from_millis(200));
            c2.cancel();
        });
        let started = Instant::now();
        // The grandchild would write the marker after 1 s if it were not killed with its group.
        let script = format!("(sleep 1; touch '{}') & sleep 30", marker.display());
        let err = run(&mut sh(&script), &cancel).unwrap_err();
        t.join().unwrap();
        assert!(matches!(err, ToolError::Cancelled));
        assert!(started.elapsed() < Duration::from_secs(5));
        thread::sleep(Duration::from_millis(1500));
        assert!(!marker.exists(), "the grandchild outlived the cancel");
    }
}
