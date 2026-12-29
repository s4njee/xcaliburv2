//! Local server lifecycle and the persistent pause deadline.

use std::io;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};

use crate::config::{Paths, write_private};
use xv_ctl::{Reply, Request};

pub fn start(paths: &Paths, fake_capture: bool, port: Option<u16>) -> Result<()> {
    let dir = paths.ensure(&paths.server_dir())?;
    match xv_ctl::call(&dir, &Request::Status) {
        Ok(Reply::Status(_)) => return Ok(()),
        Err(xv_ctl::CallError::NotRunning) => {}
        Err(error) => return Err(error.into()),
        Ok(_) => bail!("unexpected reply from xv server"),
    }
    let output = tempfile::tempfile()?;
    let mut command = Command::new(std::env::current_exe()?);
    command
        .arg("--config-dir")
        .arg(std::path::absolute(&paths.root)?)
        .arg("server")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::from(output.try_clone()?));
    if fake_capture {
        command.args([
            "--fake-capture",
            "--no-advertise",
            "--no-audio",
            "--no-clipboard",
        ]);
    }
    if let Some(port) = port {
        command.args(["--port", &port.to_string()]);
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000 | 0x0000_0200); // no console, new process group
    }
    let mut child = command.spawn().context("start xv server")?;
    let start = Instant::now();
    loop {
        if matches!(xv_ctl::call(&dir, &Request::Status), Ok(Reply::Status(state)) if state.pid == child.id())
        {
            println!("Sharing started.");
            return Ok(());
        }
        if let Some(status) = child.try_wait()? {
            use std::io::{Read, Seek};
            let mut output = output;
            output.rewind()?;
            let mut details = String::new();
            output.take(4096).read_to_string(&mut details)?;
            bail!("xv server exited with {status}: {}", details.trim());
        }
        if start.elapsed() >= Duration::from_secs(15) {
            let _ = child.kill();
            let _ = child.wait();
            bail!("xv server did not become ready within 15 seconds");
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

pub(crate) struct Pause {
    path: std::path::PathBuf,
    pub until: Option<u64>,
}

impl Pause {
    pub fn load(server_dir: &std::path::Path) -> io::Result<Self> {
        let path = server_dir.join("sharing-paused-until");
        let until = match std::fs::read_to_string(&path) {
            Ok(text) => Some(text.trim().parse::<u64>().map_err(io::Error::other)?),
            Err(error) if error.kind() == io::ErrorKind::NotFound => None,
            Err(error) => return Err(error),
        };
        Ok(Self { path, until })
    }

    pub fn pause(&mut self, seconds: u64) -> io::Result<()> {
        if !(1..=24 * 3600).contains(&seconds) {
            return Err(io::Error::other(
                "pause length must be between 1 second and 24 hours",
            ));
        }
        let until = now().saturating_add(seconds);
        write_private(&self.path, format!("{until}\n").as_bytes())?;
        self.until = Some(until);
        Ok(())
    }

    pub fn resume(&mut self) -> io::Result<()> {
        match std::fs::remove_file(&self.path) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
        self.until = None;
        Ok(())
    }
}

pub(crate) fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

pub fn events(paths: &Paths, json: bool) -> Result<()> {
    use std::io::Write;
    let mut out = io::stdout().lock();
    match xv_ctl::events(&paths.server_dir(), |status| {
        if json {
            serde_json::to_writer(&mut out, &status)?;
            writeln!(&mut out)?;
        } else if status.paused_until.is_some() {
            writeln!(&mut out, "{}: sharing paused", status.name)?;
        } else if let Some(pending) = status.pending {
            writeln!(
                &mut out,
                "{} wants to pair",
                pending.client_name.escape_debug()
            )?;
        } else if let Some(viewer) = status.viewer {
            writeln!(&mut out, "{} is connected", viewer.escape_debug())?;
        } else {
            writeln!(&mut out, "{}: nobody connected", status.name.escape_debug())?;
        }
        out.flush()
    }) {
        Ok(()) => Ok(()),
        Err(xv_ctl::CallError::Io(error)) if error.kind() == io::ErrorKind::BrokenPipe => Ok(()),
        Err(error) => Err(error.into()),
    }
}

#[derive(Default)]
pub(crate) struct Events {
    state: std::sync::Mutex<Changes>,
}

#[derive(Default)]
struct Changes {
    last: Option<xv_ctl::ServerStatus>,
    next: u64,
    listeners: Vec<(u64, std::sync::mpsc::SyncSender<xv_ctl::ServerStatus>)>,
}

impl Events {
    pub fn subscribe(
        &self,
        output: &mut dyn io::Write,
        snapshot: impl FnOnce() -> xv_ctl::ServerStatus,
    ) -> io::Result<()> {
        let (send, receive) = std::sync::mpsc::sync_channel(16);
        let id = {
            let mut state = self.state.lock().unwrap();
            if state.listeners.len() >= 32 {
                return xv_ctl::write_reply(
                    output,
                    &Reply::Error {
                        message: "too many server event subscribers".into(),
                    },
                );
            }
            let initial = snapshot();
            if state.listeners.is_empty() {
                state.last = Some(initial.clone());
            }
            let _ = send.try_send(initial);
            state.next += 1;
            let id = state.next;
            state.listeners.push((id, send));
            id
        };
        let outcome = loop {
            let reply = match receive.recv_timeout(Duration::from_secs(5)) {
                Ok(status) => Reply::Status(status),
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => Reply::KeepAlive,
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break Ok(()),
            };
            if let Err(error) = xv_ctl::write_reply(output, &reply) {
                break Err(error);
            }
        };
        self.state
            .lock()
            .unwrap()
            .listeners
            .retain(|(key, _)| *key != id);
        outcome
    }

    pub fn publish(&self, snapshot: impl FnOnce() -> xv_ctl::ServerStatus) {
        let mut state = self.state.lock().unwrap();
        if state.listeners.is_empty() {
            return;
        }
        let next = snapshot();
        if state
            .last
            .as_ref()
            .is_some_and(|last| equivalent(last, &next))
        {
            return;
        }
        state
            .listeners
            .retain(|(_, listener)| listener.try_send(next.clone()).is_ok());
        state.last = Some(next);
    }
}

fn equivalent(last: &xv_ctl::ServerStatus, next: &xv_ctl::ServerStatus) -> bool {
    let mut stable = next.clone();
    stable.input_ms_ago = last.input_ms_ago;
    if let Some(pending) = &mut stable.pending
        && let Some(previous) = &last.pending
    {
        pending.waiting_secs = previous.waiting_secs;
    }
    last == &stable
}
