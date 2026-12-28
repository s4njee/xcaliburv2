//! Runs a tool with pause, cancel and a deadline. The tool and what it starts are in a job of
//! Windows', which ends with this process.

use std::fs::File;
use std::io::{self, Read};
use std::process::{Command, ExitStatus, Stdio};
use std::sync::mpsc::{self, RecvTimeoutError, SyncSender};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use xx_ops::JobControl;
use xx_winapi::limits::Bound;

const POLL: Duration = Duration::from_millis(30);
const MAX_LINE: usize = 8192;
/// A console program opens no window.
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const BELOW_NORMAL_PRIORITY_CLASS: u32 = 0x4000;

pub(crate) struct Capture {
    pub status: ExitStatus,
    pub stderr: String,
}

#[derive(Clone, Copy)]
pub(crate) enum Deadline {
    Wall(Duration),
    Stall(Duration),
}

pub(crate) fn supervise(
    command: &mut Command,
    control: &JobControl,
    deadline: Deadline,
    low_priority: bool,
    on_line: impl FnMut(&str) -> bool,
) -> Result<Capture> {
    supervise_io(
        command,
        control,
        deadline,
        low_priority,
        None,
        None,
        on_line,
    )
}

enum Said {
    Output(Vec<u8>),
    Error(Vec<u8>),
}

pub(crate) fn supervise_io(
    command: &mut Command,
    control: &JobControl,
    deadline: Deadline,
    low_priority: bool,
    input: Option<File>,
    output: Option<File>,
    mut on_line: impl FnMut(&str) -> bool,
) -> Result<Capture> {
    control.check()?;
    command
        .stdin(input.map_or_else(Stdio::null, Stdio::from))
        .stdout(output.map_or_else(Stdio::piped, Stdio::from))
        .stderr(Stdio::piped());
    let mut flags = CREATE_NO_WINDOW;
    if low_priority {
        flags |= BELOW_NORMAL_PRIORITY_CLASS;
    }
    // `bound` goes first, whichever way this ends: then everything it started is gone.
    let (mut child, bound) = Bound::spawn(command, flags).with_context(|| {
        format!(
            "Could not start {}",
            command.get_program().to_string_lossy()
        )
    })?;
    // A tool that says much waits for us, as it does on a pipe.
    let (send, said) = mpsc::sync_channel(64);
    if let Some(pipe) = child.stdout.take() {
        listen(pipe, send.clone(), Said::Output)?;
    }
    listen(
        child.stderr.take().expect("piped stderr"),
        send,
        Said::Error,
    )?;

    let mut tail = Vec::new();
    let mut line = Vec::new();
    let mut dropped = false;
    let mut progress = Instant::now();
    let mut start = progress;
    let mut stopped = None;
    let mut status = None;
    loop {
        match said.recv_timeout(POLL) {
            Ok(Said::Error(text)) => {
                tail.extend_from_slice(&text);
                if tail.len() > MAX_LINE {
                    tail.drain(..tail.len() - MAX_LINE);
                }
            }
            Ok(Said::Output(text)) => {
                for byte in text {
                    if byte == b'\n' {
                        // C programs there end a line with both.
                        let end = line.len() - usize::from(line.last() == Some(&b'\r'));
                        if !dropped && on_line(&String::from_utf8_lossy(&line[..end])) {
                            progress = Instant::now();
                        }
                        line.clear();
                        dropped = false;
                    } else if line.len() < MAX_LINE {
                        line.push(byte);
                    } else {
                        dropped = true;
                    }
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
            // Both pipes ended: all is read.
            Err(RecvTimeoutError::Disconnected) => {
                if let Some(status) = status {
                    return Ok(Capture {
                        status,
                        stderr: String::from_utf8_lossy(&tail).trim().to_owned(),
                    });
                }
                thread::sleep(POLL);
            }
        }
        if control.is_cancelled() {
            end(&bound, &mut child)?;
            return Err(io::Error::new(io::ErrorKind::Interrupted, "Conversion cancelled").into());
        }
        if status.is_none() {
            status = child.try_wait()?;
            if status.is_some() {
                // What it left running would keep the pipes open.
                bound.end()?;
            }
        }
        let now = Instant::now();
        if status.is_some() {
            continue;
        }
        if control.is_paused() {
            if stopped.is_none() {
                stopped = Some((now, bound.suspend()?));
            }
            continue;
        }
        if let Some((since, threads)) = stopped.take() {
            drop(threads);
            let elapsed = now.duration_since(since);
            start += elapsed;
            progress = (progress + elapsed).min(now);
        }
        let reason = match deadline {
            Deadline::Wall(limit) if now.duration_since(start) >= limit => "timed out",
            Deadline::Stall(limit) if now.duration_since(progress) >= limit => "made no progress",
            _ => continue,
        };
        end(&bound, &mut child)?;
        bail!(
            "Conversion {reason}. {}",
            String::from_utf8_lossy(&tail).trim()
        );
    }
}

/// End it, and wait until its files are closed.
fn end(bound: &Bound, child: &mut std::process::Child) -> io::Result<()> {
    bound.end()?;
    child.wait().map(drop)
}

/// Windows has no pipes that can be read without waiting, so a thread waits. It ends with the
/// tool, or when nobody listens to it any more.
fn listen(
    mut pipe: impl Read + Send + 'static,
    send: SyncSender<Said>,
    said: fn(Vec<u8>) -> Said,
) -> io::Result<()> {
    thread::Builder::new()
        .name("conversion output".into())
        .spawn(move || {
            let mut buffer = [0; 8192];
            loop {
                match pipe.read(&mut buffer) {
                    Ok(0) => break,
                    Ok(length) => {
                        if send.send(said(buffer[..length].to_vec())).is_err() {
                            break;
                        }
                    }
                    Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                    Err(_) => break,
                }
            }
        })
        .map(drop)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cmd(line: &str) -> Command {
        let mut command = Command::new("cmd");
        command.args(["/d", "/c", line]);
        command
    }

    /// Each stops when it alone is cancelled, and so does what it started.
    #[test]
    fn programs_started_together_stop_one_by_one() {
        let controls: [JobControl; 8] = Default::default();
        thread::scope(|scope| {
            let programs = controls.each_ref().map(|control| {
                scope.spawn(|| {
                    let limit = Deadline::Wall(Duration::from_secs(60));
                    let mut ping = cmd("ping -n 40 127.0.0.1");
                    let error = supervise(&mut ping, control, limit, true, |_| false)
                        .err()
                        .unwrap();
                    assert!(error.to_string().contains("cancelled"), "{error:#}");
                })
            });
            thread::sleep(Duration::from_millis(500));
            for (control, program) in controls.iter().zip(programs) {
                let cancelled = Instant::now();
                control.cancel();
                program.join().unwrap();
                assert!(cancelled.elapsed() < Duration::from_secs(5));
            }
        });
    }

    #[test]
    fn all_that_it_says_is_read_in_order_and_errors_are_kept() {
        let mut lines = Vec::new();
        let limit = Deadline::Wall(Duration::from_secs(60));
        let mut command =
            cmd("(for /l %i in (1,1,20000) do @echo %i)& echo it failed 1>&2& exit 3");
        let capture = supervise(&mut command, &JobControl::default(), limit, false, |line| {
            lines.push(line.to_owned());
            true
        })
        .unwrap();
        assert_eq!(capture.status.code(), Some(3));
        assert_eq!(capture.stderr, "it failed");
        let wanted: Vec<_> = (1..=20000).map(|number| number.to_string()).collect();
        assert!(lines == wanted, "{} lines", lines.len());
    }

    #[test]
    fn a_paused_program_waits_and_its_time_stands_still() {
        let control = JobControl::default();
        thread::scope(|scope| {
            let run = scope.spawn(|| {
                let limit = Deadline::Wall(Duration::from_secs(6));
                supervise(
                    &mut cmd("ping -n 4 127.0.0.1"),
                    &control,
                    limit,
                    false,
                    |_| false,
                )
            });
            thread::sleep(Duration::from_millis(500));
            control.pause();
            // Longer than its limit.
            thread::sleep(Duration::from_secs(8));
            assert!(!run.is_finished());
            control.resume();
            assert!(run.join().unwrap().unwrap().status.success());
        });
    }

    #[test]
    fn one_that_takes_too_long_or_says_nothing_is_ended() {
        for (limit, reason) in [
            (Deadline::Wall(Duration::from_secs(1)), "timed out"),
            (Deadline::Stall(Duration::from_secs(1)), "made no progress"),
        ] {
            let started = Instant::now();
            let mut ping = cmd("ping -n 40 127.0.0.1");
            let error = supervise(&mut ping, &JobControl::default(), limit, true, |_| false)
                .err()
                .unwrap();
            assert!(error.to_string().contains(reason), "{error:#}");
            assert!(started.elapsed() < Duration::from_secs(10));
        }
    }
}
