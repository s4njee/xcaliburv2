use std::ffi::OsString;
use std::io::{self, IsTerminal, PipeReader, Read};
use std::os::fd::AsRawFd;
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use anyhow::{Context, Result, ensure};
use signal_hook::{
    SigId,
    consts::signal::{SIGHUP, SIGINT, SIGQUIT, SIGTERM},
    flag, low_level,
};

use crate::clock::{Clock, TICK};

pub struct Signals {
    signal: Arc<AtomicUsize>,
    ids: Vec<SigId>,
}

impl Signals {
    pub fn new() -> io::Result<Self> {
        let mut signals = Self {
            signal: Arc::default(),
            ids: Vec::new(),
        };
        for signal in [SIGHUP, SIGINT, SIGQUIT, SIGTERM] {
            signals.ids.push(flag::register_usize(
                signal,
                Arc::clone(&signals.signal),
                signal as usize,
            )?);
        }
        Ok(signals)
    }

    pub fn received(&self) -> Option<i32> {
        let signal = self.signal.load(Ordering::Relaxed);
        (signal != 0).then_some(signal as i32)
    }
}

impl Drop for Signals {
    fn drop(&mut self) {
        for id in self.ids.drain(..) {
            low_level::unregister(id);
        }
    }
}

pub struct Outcome {
    pub code: i32,
    pub duration: Duration,
    pub output: Option<Vec<u8>>,
}

struct Stop {
    end: Duration,
    signal: i32,
    code: Option<i32>,
}

pub struct Running {
    child: Child,
    started: Duration,
    limit: Option<Duration>,
    status: Option<ExitStatus>,
    stop: Option<Stop>,
    output: Option<Capture>,
    foreground: Option<Foreground>,
}

pub fn command(argv: &[OsString]) -> Command {
    let mut command = Command::new(&argv[0]);
    command.args(&argv[1..]);
    command
}

impl Running {
    pub fn spawn(
        mut command: Command,
        clock: Clock,
        limit: Option<Duration>,
        input: bool,
        capture: bool,
    ) -> Result<Self> {
        let started = clock.now()?;
        let foreground = input.then(Foreground::acquire).flatten();
        if foreground.is_some() {
            // SAFETY: the closure uses only async-signal-safe libc operations in the child.
            unsafe {
                command.pre_exec(|| {
                    // The group is set by CommandExt before pre_exec runs.
                    set_foreground(libc::getpgrp())
                });
            }
        }
        command.process_group(0);
        if !input {
            command.stdin(Stdio::null());
        }
        let output = capture.then(|| Capture::start(&mut command)).transpose()?;
        let child = command
            .spawn()
            .with_context(|| format!("run {:?}", command.get_program()))?;
        Ok(Self {
            child,
            started,
            limit,
            status: None,
            stop: None,
            output,
            foreground,
        })
    }

    pub fn started(&self) -> Duration {
        self.started
    }

    pub fn stop(&mut self, signal: i32, now: Duration, grace: Duration, code: Option<i32>) {
        if self.stop.is_none() {
            self.signal_group(signal);
            self.stop = Some(Stop {
                end: now.saturating_add(grace),
                signal,
                code,
            });
        }
    }

    fn signal_group(&self, signal: i32) -> bool {
        // SAFETY: a negative PID addresses the process group created for this child.
        unsafe { libc::kill(-(self.child.id() as i32), signal) == 0 }
    }

    pub fn poll(&mut self, now: Duration, grace: Duration) -> Result<Option<Outcome>> {
        if let Some(output) = &mut self.output {
            output.check()?;
        }
        if let Some(tty) = &self.foreground
            && self.status.is_none()
            && self.stop.is_none()
        {
            tty.handle_stop(self.child.id() as i32)?;
        }
        if self.status.is_none() {
            self.status = self.child.try_wait()?;
        }
        if self.status.is_none()
            && self
                .limit
                .is_some_and(|limit| now.saturating_sub(self.started) >= limit)
        {
            self.stop(SIGTERM, now, grace, Some(124));
        }
        if let Some(stop) = &self.stop {
            if now >= stop.end {
                self.signal_group(libc::SIGKILL);
            } else if self.status.is_none() || self.signal_group(0) {
                // The leader may have exited while other members are still handling the signal.
                return Ok(None);
            }
        }
        let Some(status) = self.status else {
            return Ok(None);
        };
        self.foreground.take();
        let code = self.stop.as_ref().map_or_else(
            || {
                status.code().unwrap_or_else(|| match status.signal() {
                    Some(SIGINT | SIGQUIT | SIGHUP | SIGTERM) => 20,
                    signal => 128 + signal.unwrap_or(0),
                })
            },
            |stop| stop.code.unwrap_or(128 + stop.signal),
        );
        self.stop = None;
        let output = self.output.take().map(Capture::finish).transpose()?;
        Ok(Some(Outcome {
            code,
            duration: now.saturating_sub(self.started),
            output,
        }))
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        if self.status.is_none() || self.stop.is_some() {
            self.signal_group(libc::SIGKILL);
            let _ = self.child.wait();
        }
    }
}

struct Capture {
    reader: Option<JoinHandle<Result<Vec<u8>>>>,
    finish: Arc<AtomicBool>,
    data: Vec<u8>,
}

impl Capture {
    fn start(command: &mut Command) -> Result<Self> {
        let (reader, writer) = io::pipe()?;
        command.stdout(writer.try_clone()?).stderr(writer);
        let finish = Arc::new(AtomicBool::new(false));
        let finish_reading = finish.clone();
        let reader = thread::Builder::new()
            .name("xt-output".into())
            .spawn(move || capture_output(reader, &finish_reading))?;
        Ok(Self {
            reader: Some(reader),
            finish,
            data: Vec::new(),
        })
    }

    fn check(&mut self) -> Result<()> {
        if self.reader.as_ref().is_some_and(JoinHandle::is_finished) {
            self.collect()?;
        }
        Ok(())
    }

    fn collect(&mut self) -> Result<()> {
        if let Some(reader) = self.reader.take() {
            self.data = reader
                .join()
                .map_err(|_| anyhow::anyhow!("watch output reader panicked"))??;
        }
        Ok(())
    }

    fn finish(mut self) -> Result<Vec<u8>> {
        self.finish.store(true, Ordering::Relaxed);
        self.collect()?;
        Ok(std::mem::take(&mut self.data))
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        self.finish.store(true, Ordering::Relaxed);
    }
}

fn capture_output(mut reader: PipeReader, finish: &AtomicBool) -> Result<Vec<u8>> {
    const MAX: usize = 16 * 1024 * 1024;
    let mut data = Vec::new();
    let mut buffer = [0; 8192];
    let mut fd = libc::pollfd {
        fd: reader.as_raw_fd(),
        events: libc::POLLIN,
        revents: 0,
    };
    loop {
        // After the command exits, drain queued output without waiting for inherited writers.
        let finished = finish.load(Ordering::Relaxed);
        let wait = if finished { 0 } else { TICK.as_millis() as i32 };
        // SAFETY: fd references a live pipe and one initialized, writable poll entry.
        match unsafe { libc::poll(&mut fd, 1, wait) } {
            0 if finished => return Ok(data),
            0 => continue,
            -1 => {
                let error = io::Error::last_os_error();
                if error.kind() == io::ErrorKind::Interrupted {
                    continue;
                }
                return Err(error.into());
            }
            _ => {}
        }
        let count = match reader.read(&mut buffer) {
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            result => result?,
        };
        if count == 0 {
            return Ok(data);
        }
        ensure!(data.len() + count <= MAX, "watch output exceeded 16 MiB");
        data.extend_from_slice(&buffer[..count]);
    }
}

pub fn wait(mut job: Running, clock: Clock, grace: Duration, signals: &Signals) -> Result<Outcome> {
    loop {
        let now = clock.now()?;
        if let Some(signal) = signals.received() {
            job.stop(signal, now, grace, Some(20));
        }
        if let Some(result) = job.poll(now, grace)? {
            return Ok(result);
        }
        let interval = job.limit.map_or(TICK, |limit| {
            limit
                .saturating_sub(now.saturating_sub(job.started))
                .min(TICK)
        });
        std::thread::sleep(if job.stop.is_some() { TICK } else { interval });
    }
}

struct Foreground(libc::pid_t);

impl Foreground {
    fn acquire() -> Option<Self> {
        if io::stdin().is_terminal() {
            // SAFETY: these calls query process and terminal metadata.
            let group = unsafe { libc::getpgrp() };
            if unsafe { libc::tcgetpgrp(libc::STDIN_FILENO) } == group {
                return Some(Self(group));
            }
        }
        None
    }

    fn handle_stop(&self, child: libc::pid_t) -> io::Result<()> {
        // SAFETY: a zeroed siginfo_t is valid storage for waitid.
        let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
        // SAFETY: only query/consume stopped notifications, leaving final reaping to Child.
        let result = unsafe {
            libc::waitid(
                libc::P_PID,
                child as libc::id_t,
                &mut info,
                libc::WSTOPPED | libc::WNOHANG,
            )
        };
        if result < 0 {
            let error = io::Error::last_os_error();
            if error.kind() != io::ErrorKind::Interrupted
                && error.raw_os_error() != Some(libc::ECHILD)
            {
                return Err(error);
            }
        } else if info.si_signo != 0 {
            set_foreground(self.0)?;
            // SAFETY: SIGTSTP returns when the shell continues xt. SIGCONT wakes its child group.
            unsafe { libc::raise(libc::SIGTSTP) };
            // A shell may resume xt in the background. Keep ownership there with the shell.
            if unsafe { libc::tcgetpgrp(libc::STDIN_FILENO) } == self.0 {
                set_foreground(child)?;
            }
            unsafe { libc::kill(-child, libc::SIGCONT) };
        }
        Ok(())
    }
}

impl Drop for Foreground {
    fn drop(&mut self) {
        let _ = set_foreground(self.0);
    }
}

fn set_foreground(group: libc::pid_t) -> io::Result<()> {
    // SAFETY: only the calling thread's signal mask is changed during tcsetpgrp.
    unsafe {
        let mut mask = std::mem::zeroed();
        let mut previous = std::mem::zeroed();
        libc::sigemptyset(&mut mask);
        libc::sigaddset(&mut mask, libc::SIGTTOU);
        let error = libc::pthread_sigmask(libc::SIG_BLOCK, &mask, &mut previous);
        if error != 0 {
            return Err(io::Error::from_raw_os_error(error));
        }
        let result = libc::tcsetpgrp(libc::STDIN_FILENO, group);
        let error = (result == -1).then(io::Error::last_os_error);
        libc::pthread_sigmask(libc::SIG_SETMASK, &previous, std::ptr::null_mut());
        error.map_or(Ok(()), Err)
    }
}
