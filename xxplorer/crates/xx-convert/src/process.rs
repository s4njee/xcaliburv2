use std::fs::File;
use std::io::{self, Read};
use std::os::fd::AsFd;
use std::os::unix::process::CommandExt;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::fs::{OFlags, fcntl_getfl, fcntl_setfl};
use xx_ops::JobControl;

const POLL: Timespec = Timespec {
    tv_sec: 0,
    tv_nsec: 30_000_000,
};
const TERM_GRACE: Duration = Duration::from_secs(3);
const MAX_LINE: usize = 8192;

struct Group(Child);

impl Group {
    fn signal(&self, signal: libc::c_int) {
        // SAFETY: the spawned child is the leader of a new process group.
        unsafe { libc::kill(-(self.0.id() as libc::pid_t), signal) };
    }
}

impl Drop for Group {
    fn drop(&mut self) {
        if !matches!(self.0.try_wait(), Ok(Some(_))) {
            self.signal(libc::SIGKILL);
            let _ = self.0.wait();
        }
    }
}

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
    command.process_group(0);
    // Not on a Mac: with a hook, `spawn` waits until the program has started, by reading a pipe
    // to its end. macOS can't open a pipe that other programs don't inherit in one step, so an
    // encoder started at that moment could hold it, and `spawn` hung until that encoder ended,
    // deaf to pause and cancel (**measured**). Without a hook there is no pipe.
    #[cfg(target_os = "linux")]
    // SAFETY: the child hook calls only async-signal-safe system functions.
    unsafe {
        let parent = libc::getpid();
        command.pre_exec(move || {
            if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL, 0, 0, 0) != 0 {
                return Err(io::Error::last_os_error());
            }
            if libc::getppid() != parent {
                return Err(io::Error::from_raw_os_error(libc::ESRCH));
            }
            if low_priority {
                libc::setpriority(libc::PRIO_PROCESS, 0, 10);
                libc::syscall(libc::SYS_ioprio_set, 1, 0, 3 << 13);
            }
            Ok(())
        });
    }
    let mut child = Group(
        command
            .stdin(input.map_or_else(Stdio::null, Stdio::from))
            .stdout(output.map_or_else(Stdio::piped, Stdio::from))
            .stderr(Stdio::piped())
            .spawn()
            .with_context(|| {
                format!(
                    "Could not start {}",
                    command.get_program().to_string_lossy()
                )
            })?,
    );
    #[cfg(not(target_os = "linux"))]
    if low_priority {
        // SAFETY: takes plain integers; the child isn't reaped yet, so the number is still its.
        unsafe { libc::setpriority(libc::PRIO_PROCESS, child.0.id(), 10) };
    }
    let mut stdout = child.0.stdout.take();
    let mut stderr = child.0.stderr.take().expect("piped stderr");
    if let Some(pipe) = &stdout {
        nonblocking(pipe)?;
    }
    nonblocking(&stderr)?;
    let mut tail = Vec::new();
    let mut line = Vec::new();
    let mut dropped = false;
    let mut progress = Instant::now();
    let mut start = progress;
    let mut stopped = None;
    let mut terminating = None;
    loop {
        // If the worker is already done, the drain after try_wait consumes
        // trailers it wrote just before exit (notably ffprobe stream rows).
        let status = child.0.try_wait()?;
        let stderr_open = drain(&mut stderr, |buf| {
            tail.extend_from_slice(buf);
            if tail.len() > MAX_LINE {
                tail.drain(..tail.len() - MAX_LINE);
            }
        })?;
        if let Some(pipe) = &mut stdout
            && !drain(pipe, |buf| {
                for &byte in buf {
                    if byte == b'\n' {
                        if !dropped && on_line(&String::from_utf8_lossy(&line)) {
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
            })?
        {
            stdout = None;
        }
        let now = Instant::now();
        if let Some((sent, reason)) = terminating {
            if status.is_some() || now.duration_since(sent) >= TERM_GRACE {
                child.signal(libc::SIGKILL);
                let _ = child.0.wait();
                if reason == "cancelled" {
                    return Err(
                        io::Error::new(io::ErrorKind::Interrupted, "Conversion cancelled").into(),
                    );
                }
                bail!(
                    "Conversion {reason}. {}",
                    String::from_utf8_lossy(&tail).trim()
                );
            }
        } else if control.is_cancelled() {
            child.signal(libc::SIGCONT);
            child.signal(libc::SIGTERM);
            terminating = Some((now, "cancelled"));
        } else if let Some(status) = status {
            return Ok(Capture {
                status,
                stderr: String::from_utf8_lossy(&tail).trim().to_owned(),
            });
        } else if control.is_paused() {
            if stopped.is_none() {
                child.signal(libc::SIGSTOP);
                stopped = Some(now);
            }
        } else {
            if let Some(since) = stopped.take() {
                child.signal(libc::SIGCONT);
                let elapsed = now.duration_since(since);
                start += elapsed;
                progress = (progress + elapsed).min(now);
            }
            let reason = match deadline {
                Deadline::Wall(limit) if now.duration_since(start) >= limit => Some("timed out"),
                Deadline::Stall(limit) if now.duration_since(progress) >= limit => {
                    Some("made no progress")
                }
                _ => None,
            };
            if let Some(reason) = reason {
                child.signal(libc::SIGTERM);
                terminating = Some((now, reason));
            }
        }
        // Don't throttle high-volume packet/PTS streams to one pipe buffer per
        // polling interval. A quiet or paused child still wakes for control.
        let pipes = [
            stdout.as_ref().map(|pipe| PollFd::new(pipe, PollFlags::IN)),
            stderr_open.then(|| PollFd::new(&stderr, PollFlags::IN)),
        ];
        let wait = match pipes {
            [Some(a), Some(b)] => poll(&mut [a, b], Some(&POLL)),
            [Some(a), None] | [None, Some(a)] => poll(&mut [a], Some(&POLL)),
            _ => poll(&mut [], Some(&POLL)),
        };
        if let Err(err) = wait
            && err != rustix::io::Errno::INTR
        {
            return Err(err.into());
        }
    }
}

fn nonblocking(fd: impl AsFd) -> io::Result<()> {
    fcntl_setfl(&fd, fcntl_getfl(&fd)? | OFlags::NONBLOCK).map_err(Into::into)
}

fn drain(reader: &mut impl Read, mut take: impl FnMut(&[u8])) -> io::Result<bool> {
    let mut buffer = [0; 8192];
    for _ in 0..16 {
        match reader.read(&mut buffer) {
            Ok(0) => return Ok(false),
            Ok(n) => take(&buffer[..n]),
            Err(err) if err.kind() == io::ErrorKind::WouldBlock => break,
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(err) => return Err(err),
        }
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Of programs started at the same moment, each stops when it alone is cancelled.
    #[test]
    fn programs_started_together_stop_one_by_one() {
        for _ in 0..30 {
            let controls: [JobControl; 8] = Default::default();
            let together = std::sync::Barrier::new(controls.len());
            std::thread::scope(|scope| {
                let programs = controls.each_ref().map(|control| {
                    scope.spawn(|| {
                        together.wait();
                        let limit = Deadline::Wall(Duration::from_secs(60));
                        let mut command = Command::new("sleep");
                        supervise(command.arg("8"), control, limit, true, |_| false)
                            .map(|_| ())
                            .unwrap_err();
                    })
                });
                std::thread::sleep(Duration::from_millis(100));
                for (control, program) in controls.iter().zip(programs) {
                    let cancelled = Instant::now();
                    control.cancel();
                    program.join().unwrap();
                    assert!(cancelled.elapsed() < Duration::from_secs(5));
                }
            });
        }
    }

    #[test]
    fn a_background_program_has_a_lower_priority() {
        let mut nice = String::new();
        let limit = Deadline::Wall(Duration::from_secs(30));
        let mut command = Command::new("sh");
        command.args(["-c", "sleep 0.3; ps -o nice= -p $$"]);
        supervise(&mut command, &JobControl::default(), limit, true, |line| {
            line.trim().clone_into(&mut nice);
            false
        })
        .unwrap();
        assert!(nice.parse::<i32>().unwrap() >= 10, "{nice}");
    }

    #[test]
    fn consumes_packet_rows_faster_than_the_control_poll_interval_and_keeps_the_trailer() {
        let mut rows = 0;
        let mut trailer = false;
        let capture = supervise(
            Command::new("sh").args(["-c", "awk 'BEGIN { for (i=0;i<160000;i++) print \"packet|stream_index=0|pts_time=9.000000|size=321\"; print \"stream|index=0\"; }'"]),
            &JobControl::default(),
            Deadline::Wall(Duration::from_secs(5)),
            false,
            |line| {
                if line == "stream|index=0" {
                    trailer = true;
                } else if line == "packet|stream_index=0|pts_time=9.000000|size=321" {
                    rows += 1;
                }
                false
            },
        )
        .unwrap();
        assert!(capture.status.success());
        assert_eq!(rows, 160000);
        assert!(trailer);
    }
}
