use std::fs::File;
use std::io::{self, BufRead, BufReader, Read, Seek};
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::process::{Child, Command, Stdio};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
    mpsc::SyncSender,
};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, ensure};
use signal_hook::consts::{SIGHUP, SIGINT, SIGQUIT, SIGTERM};

use crate::output::{Event, Stream};

pub const INTERRUPTED: i32 = 20;
pub const CONTROL_TIMEOUT: Duration = Duration::from_secs(20);
const TICK: Duration = Duration::from_millis(25);
const GRACE: Duration = Duration::from_millis(500);
const MAX_LINE: u64 = 32 * 1024;
const MAX_CAPTURE: u64 = 1024 * 1024;

#[derive(Default)]
pub struct Control {
    stopped: AtomicBool,
    pub transfers: xs_engine::Cancel,
}

impl Control {
    pub fn stopped(&self) -> bool {
        self.stopped.load(Ordering::Relaxed)
    }

    pub fn stop(&self) {
        self.stopped.store(true, Ordering::Relaxed);
        self.transfers.cancel();
    }
}

pub struct Signals {
    handle: signal_hook::iterator::Handle,
    watcher: Option<JoinHandle<()>>,
}

impl Signals {
    pub fn start(control: Arc<Control>) -> io::Result<Self> {
        let mut signals = signal_hook::iterator::Signals::new([SIGINT, SIGTERM, SIGHUP, SIGQUIT])?;
        let handle = signals.handle();
        let watcher = thread::spawn(move || {
            if signals.forever().next().is_some() {
                control.stop();
            }
        });
        Ok(Self {
            handle,
            watcher: Some(watcher),
        })
    }
}

impl Drop for Signals {
    fn drop(&mut self) {
        self.handle.close();
        if let Some(watcher) = self.watcher.take() {
            let _ = watcher.join();
        }
    }
}

pub struct Capture {
    pub code: i32,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

pub fn capture(command: &mut Command, control: &Control, timeout: Duration) -> Result<Capture> {
    let mut out = tempfile::tempfile()?;
    let mut err = tempfile::tempfile()?;
    command
        .stdin(Stdio::null())
        .stdout(out.try_clone()?)
        .stderr(err.try_clone()?);
    let mut child = spawn(command)?;
    let code = wait(&mut child, control, Some(timeout))?;
    Ok(Capture {
        code,
        stdout: read_capture(&mut out)?,
        stderr: read_capture(&mut err)?,
    })
}

fn read_capture(file: &mut File) -> Result<Vec<u8>> {
    file.rewind()?;
    let mut bytes = Vec::new();
    file.take(MAX_CAPTURE + 1).read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() as u64 <= MAX_CAPTURE,
        "control command output exceeded 1 MiB"
    );
    Ok(bytes)
}

pub fn execute(
    command: &mut Command,
    control: &Control,
    stream: bool,
    ssh: bool,
    host: usize,
    send: &SyncSender<Event>,
) -> Result<(i32, Option<File>)> {
    // The SSH supervisor watches EOF; the command it starts still gets /dev/null.
    command.stdin(if ssh { Stdio::piped() } else { Stdio::null() });
    if stream {
        command.stdout(Stdio::piped()).stderr(Stdio::piped());
        let mut child = spawn(command)?;
        let stdout = child.stdout.take().expect("piped stdout");
        let stderr = child.stderr.take().expect("piped stderr");
        let code = thread::scope(|scope| {
            let stdout = scope.spawn(|| relay(stdout, host, Stream::Stdout, send));
            let stderr = scope.spawn(|| relay(stderr, host, Stream::Stderr, send));
            let code = wait(&mut child, control, None);
            stdout.join().expect("stdout reader")?;
            stderr.join().expect("stderr reader")?;
            code
        })?;
        Ok((code, None))
    } else {
        let mut spool = tempfile::tempfile()?;
        command
            .stdout(spool.try_clone()?)
            .stderr(spool.try_clone()?);
        let mut child = spawn(command)?;
        let code = wait(&mut child, control, None)?;
        spool.rewind()?;
        Ok((code, Some(spool)))
    }
}

fn relay(read: impl Read, host: usize, stream: Stream, send: &SyncSender<Event>) -> io::Result<()> {
    let mut read = BufReader::new(read);
    loop {
        let mut bytes = Vec::new();
        if read.by_ref().take(MAX_LINE).read_until(b'\n', &mut bytes)? == 0 {
            return Ok(());
        }
        if send
            .send(Event::Output {
                host,
                stream,
                bytes,
            })
            .is_err()
        {
            return Ok(());
        }
    }
}

fn spawn(command: &mut Command) -> Result<Child> {
    command
        .process_group(0)
        .spawn()
        .with_context(|| format!("start {:?}", command.get_program()))
}

fn wait(child: &mut Child, control: &Control, timeout: Option<Duration>) -> Result<i32> {
    let start = Instant::now();
    let mut stopping: Option<(Instant, i32)> = None;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                if let Some((_, code)) = stopping {
                    signal_group(child, libc::SIGKILL);
                    return Ok(code);
                }
                return Ok(status
                    .code()
                    .unwrap_or_else(|| 128 + status.signal().unwrap_or(0)));
            }
            Ok(None) => {}
            Err(error) => {
                signal_group(child, libc::SIGKILL);
                let _ = child.wait();
                return Err(error).context("wait for child");
            }
        }
        if let Some((since, _)) = stopping {
            if since.elapsed() >= GRACE {
                signal_group(child, libc::SIGKILL);
            }
        } else if control.stopped() || timeout.is_some_and(|limit| start.elapsed() >= limit) {
            let code = if control.stopped() { INTERRUPTED } else { 124 };
            stopping = Some((Instant::now(), code));
            // Let the SSH supervisor signal the remote job before killing the client.
            if child.stdin.take().is_none() {
                signal_group(child, libc::SIGTERM);
            }
        }
        thread::sleep(TICK);
    }
}

fn signal_group(child: &Child, signal: i32) {
    // SAFETY: a negative pid selects the process group created by spawn.
    unsafe { libc::kill(-(child.id() as i32), signal) };
}
