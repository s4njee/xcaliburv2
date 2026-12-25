//! The process that owns one session: its terminal or pipes, its program, and the output that a
//! client has not confirmed yet. It listens on a private Unix socket, which only the daemon uses.

use std::collections::{BTreeMap, VecDeque};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::fd::{AsFd, AsRawFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::process::{ExitStatus, Stdio};
use std::sync::{Arc, Mutex};
use std::task::{Context as TaskContext, Poll, ready};
use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};
use nix::sys::signal::{Signal, killpg};
use nix::unistd::{Pid, User, getuid};
use serde::{Deserialize, Serialize};
use serde_json::json;
use tokio::io::unix::AsyncFd;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadBuf};
use tokio::net::unix::WriteHalf;
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::{mpsc, watch};
use tokio::time::{Instant, sleep, sleep_until, timeout};

use super::handover;
use super::proto::{self, Attach, Attached, Exit, Frame, Info, Run, Size, Spare, Tty};
use super::terminal::Modes;
use super::terminfo;
use crate::audit;
use crate::bulk;
use crate::peers::now;
use crate::rest;
use x_link::LaneWriter;

/// How long a command without a terminal waits for its client, and how long the result of a
/// finished one is kept.
const COMMAND_KEEP: Duration = Duration::from_secs(600);
const FIRST_CLIENT: Duration = Duration::from_secs(20);
/// Screen text shown again to a client that attaches afresh, so that it sees the prompt.
const CONTEXT: u64 = 8 << 10;
const MAX_SESSIONS: u32 = 256;
/// How often the daemon hears what a lane carried.
const REPORT: Duration = Duration::from_secs(1);
/// How long to try to tell a client that its connection ends.
const GOODBYE: Duration = Duration::from_secs(1);

/// What the daemon writes to a new holder's standard input.
#[derive(Serialize, Deserialize)]
pub(crate) struct Spec {
    pub id: String,
    /// A name of the user's choice, or a number if absent.
    pub name: Option<String>,
    pub directory: PathBuf,
    pub audit: PathBuf,
    pub run: Run,
    pub env: BTreeMap<String, String>,
    pub tty: Option<Tty>,
    pub keep_secs: u64,
    pub buffer: usize,
    pub peer: String,
    pub fingerprint: String,
}

/// The holder's one line of answer.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Started {
    Ready(String),
    /// Another holder has the name.
    Busy,
    Failed(String),
}

pub(crate) fn socket(directory: &Path, name: &str) -> PathBuf {
    directory.join(format!("{name}.sock"))
}

/// What a spare holder says first, on a line of its own.
pub(crate) const WAITING: &str = "waiting";

pub(crate) fn main(spare: bool) -> Result<()> {
    if spare {
        println!("{WAITING}");
    }
    let mut spec = Vec::new();
    io::stdin().read_to_end(&mut spec)?;
    if spare && spec.is_empty() {
        // The daemon ended, or nobody needed this one.
        return Ok(());
    }
    let spec: Spec = serde_json::from_slice(&spec).context("invalid session description")?;
    // Leave the daemon's session, so that nothing sent to its terminal arrives here.
    let _ = nix::unistd::setsid();
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(hold(spec))
}

fn answer(started: &Started) -> Result<()> {
    let mut output = io::stdout().lock();
    serde_json::to_writer(&mut output, started)?;
    writeln!(output)?;
    output.flush()?;
    // The daemon may go away. Nothing here may depend on its pipes or terminal.
    let null = OpenOptions::new()
        .read(true)
        .write(true)
        .open("/dev/null")?;
    nix::unistd::dup2_stdin(&null)?;
    nix::unistd::dup2_stdout(&null)?;
    if !audit::journal() {
        nix::unistd::dup2_stderr(&null)?;
    }
    Ok(())
}

/// A session name, held by a lock for as long as this process lives.
struct Claim {
    name: String,
    socket: PathBuf,
    lock_path: PathBuf,
    _lock: File,
    listener: UnixListener,
}

impl Claim {
    fn take(spec: &Spec) -> Result<Option<Self>> {
        if let Some(name) = &spec.name {
            ensure!(proto::valid_name(name), "invalid session name {name:?}");
            return Self::named(&spec.directory, name);
        }
        if spec.tty.is_none() {
            let name = format!("command-{}", spec.id.get(..8).context("short session id")?);
            return Self::named(&spec.directory, &name);
        }
        for number in 1..=MAX_SESSIONS {
            if let Some(claim) = Self::named(&spec.directory, &number.to_string())? {
                return Ok(Some(claim));
            }
        }
        bail!("too many sessions are open");
    }

    fn named(directory: &Path, name: &str) -> Result<Option<Self>> {
        let lock_path = directory.join(format!("{name}.lock"));
        let lock = loop {
            let lock = OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(false)
                .mode(0o600)
                .custom_flags(libc::O_NOFOLLOW)
                .open(&lock_path)?;
            match lock.try_lock() {
                Ok(()) => {}
                Err(fs::TryLockError::WouldBlock) => return Ok(None),
                Err(fs::TryLockError::Error(error)) => return Err(error.into()),
            }
            // A finished holder removes its lock file. Make sure this is not that one.
            let inode = lock.metadata()?.ino();
            if fs::metadata(&lock_path).is_ok_and(|current| current.ino() == inode) {
                break lock;
            }
        };
        let socket = socket(directory, name);
        match fs::remove_file(&socket) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error.into()),
            _ => {}
        }
        let listener = UnixListener::bind(&socket)
            .with_context(|| format!("listen on {}", socket.display()))?;
        fs::set_permissions(&socket, fs::Permissions::from_mode(0o600))?;
        Ok(Some(Self {
            name: name.to_owned(),
            socket,
            lock_path,
            _lock: lock,
            listener,
        }))
    }
}

impl Drop for Claim {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.socket);
        let _ = fs::remove_file(&self.lock_path);
    }
}

/// The master side of a pseudo-terminal.
#[derive(Clone)]
struct Pty(Arc<AsyncFd<OwnedFd>>);

impl AsyncRead for Pty {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut TaskContext<'_>,
        buffer: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        loop {
            let mut guard = ready!(self.0.poll_read_ready(cx))?;
            let output = buffer.initialize_unfilled();
            match guard.try_io(|fd| Ok(nix::unistd::read(fd.get_ref(), output)?)) {
                Ok(Ok(count)) => {
                    buffer.advance(count);
                    return Poll::Ready(Ok(()));
                }
                // Linux reports the end this way, once no process has the terminal open.
                Ok(Err(error)) if error.raw_os_error() == Some(libc::EIO) => {
                    return Poll::Ready(Ok(()));
                }
                Ok(Err(error)) => return Poll::Ready(Err(error)),
                Err(_) => {}
            }
        }
    }
}

impl AsyncWrite for Pty {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut TaskContext<'_>,
        bytes: &[u8],
    ) -> Poll<io::Result<usize>> {
        loop {
            let mut guard = ready!(self.0.poll_write_ready(cx))?;
            if let Ok(result) = guard.try_io(|fd| Ok(nix::unistd::write(fd.get_ref(), bytes)?)) {
                return Poll::Ready(result);
            }
        }
    }

    fn poll_flush(self: Pin<&mut Self>, _: &mut TaskContext<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }

    fn poll_shutdown(self: Pin<&mut Self>, _: &mut TaskContext<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }
}

impl AsFd for Pty {
    fn as_fd(&self) -> std::os::fd::BorrowedFd<'_> {
        self.0.get_ref().as_fd()
    }
}

impl Pty {
    fn resize(&self, size: Size) {
        let size = nix::pty::Winsize::from(size);
        // SAFETY: TIOCSWINSZ reads one winsize through a pointer valid for this call.
        unsafe { libc::ioctl(self.0.get_ref().as_raw_fd(), libc::TIOCSWINSZ, &size) };
    }

    fn foreground(&self) -> Option<Pid> {
        // 0 once the shell is gone. A signal to that group would end this process instead.
        nix::unistd::tcgetpgrp(self.0.get_ref().as_fd())
            .ok()
            .filter(|group| group.as_raw() > 0)
    }

    /// Whether the program hides what is typed, as at a password prompt: no echo, but whole lines.
    /// Editors and pagers turn echo off as well, but read each key.
    fn hides_typing(&self) -> bool {
        use nix::sys::termios::{LocalFlags, tcgetattr};
        // The master's modes are the terminal's.
        tcgetattr(self.0.get_ref().as_fd()).is_ok_and(|modes| {
            let local = modes.local_flags;
            local.contains(LocalFlags::ICANON) && !local.contains(LocalFlags::ECHO)
        })
    }
}

/// Output kept until the client confirms it, and for a terminal somewhat longer.
#[derive(Default)]
struct Output {
    start: u64,
    data: VecDeque<u8>,
    acked: u64,
    ended: bool,
    closed: bool,
}

impl Output {
    fn end(&self) -> u64 {
        self.start + self.data.len() as u64
    }

    fn slice(&self, from: u64, limit: usize) -> Vec<u8> {
        self.pieces(from, limit).concat()
    }

    fn pieces(&self, from: u64, limit: usize) -> [&[u8]; 2] {
        let from = (from - self.start) as usize;
        proto::pieces(&self.data, from, limit.min(self.data.len() - from))
    }

    fn trim(&mut self, keep_from: u64) {
        let excess = keep_from.saturating_sub(self.start) as usize;
        let excess = excess.min(self.data.len());
        self.data.drain(..excess);
        self.start += excess as u64;
    }
}

struct State {
    output: [Output; 2],
    input_received: u64,
    input_written: u64,
    input_ended: bool,
    modes: Modes,
    /// Whether the terminal hides what is typed.
    quiet: bool,
    size: Option<Size>,
    /// The client that types, if one is connected.
    primary: Option<u64>,
    clients: usize,
    next_client: u64,
    attaches: u64,
    attached: Option<u64>,
    idle_since: Instant,
    peer: String,
    exit: Option<Exit>,
    /// All output of a finished program was read.
    drained: bool,
    closing: Option<&'static str>,
}

struct Session {
    id: String,
    name: String,
    command: String,
    started: u64,
    buffer: usize,
    pid: Pid,
    pty: Option<Pty>,
    state: Mutex<State>,
    changed: watch::Sender<()>,
    input: mpsc::UnboundedSender<Option<Fresh>>,
    /// For the frames of input.
    spare: Spare,
}

/// Input that was not received before: a frame's body, from this position.
struct Fresh {
    body: Vec<u8>,
    from: usize,
}

enum Left {
    Closed,
    Away,
}

/// How a client's service ended.
struct Client {
    me: u64,
    view: bool,
    left: Left,
}

/// Where frames for a client go.
enum Sink<'a> {
    /// To the daemon, which passes them on.
    Daemon(WriteHalf<'a>, Vec<u8>),
    /// To the client itself.
    Lane(LaneWriter),
}

impl Sink<'_> {
    /// Take one frame, to be sent by `flush`.
    fn push(&mut self, kind: u8, parts: &[&[u8]]) -> io::Result<()> {
        let length: usize = parts.iter().map(|part| part.len()).sum();
        rest::moved(length);
        let mut header = [kind, 0, 0, 0, 0];
        header[1..].copy_from_slice(&(length as u32).to_be_bytes());
        match self {
            Self::Daemon(_, waiting) => {
                waiting.extend_from_slice(&header);
                for part in parts {
                    waiting.extend_from_slice(part);
                }
                Ok(())
            }
            Self::Lane(writer) => writer.push(&[&[&header[..]], parts].concat()),
        }
    }

    async fn flush(&mut self) -> io::Result<()> {
        match self {
            Self::Daemon(writer, waiting) => {
                let result = writer.write_all(waiting).await;
                waiting.clear();
                result
            }
            Self::Lane(writer) => writer.flush().await,
        }
    }

    async fn finish(self) -> io::Result<()> {
        match self {
            Self::Daemon(mut writer, waiting) => {
                writer.write_all(&waiting).await?;
                writer.shutdown().await
            }
            Self::Lane(writer) => writer.finish().await,
        }
    }
}

enum Step {
    Bye,
    InputAck(u64),
    Quiet(bool),
    Lost(usize, u64),
    /// A frame of output waits to be sent.
    Data,
    Exit(Exit),
    Wait,
}

impl Session {
    fn update<T>(&self, change: impl FnOnce(&mut State) -> T) -> T {
        let result = change(&mut self.state.lock().unwrap());
        self.changed.send_replace(());
        result
    }

    async fn until(&self, done: impl Fn(&State) -> bool) {
        let mut changed = self.changed.subscribe();
        while !done(&self.state.lock().unwrap()) {
            if changed.changed().await.is_err() {
                std::future::pending::<()>().await;
            }
        }
    }

    fn window(&self) -> u64 {
        if self.pty.is_some() {
            proto::TTY_WINDOW
        } else {
            proto::PIPE_WINDOW
        }
    }

    /// Move one output stream of the program into the buffer. With no client, a terminal's output
    /// is read and the oldest dropped, and a pipe is left to fill.
    async fn pump(&self, index: usize, mut reader: impl AsyncRead + AsFd + Unpin) {
        let tty = self.pty.is_some();
        let mut buffer = vec![0; proto::data_limit(tty)];
        let mut growth = bulk::Growth::default();
        loop {
            let read = async {
                self.until(|state| {
                    let output = &state.output[index];
                    (tty && state.primary.is_none()) || output.end() - output.acked < self.window()
                })
                .await;
                reader.read(&mut buffer).await
            };
            let count = tokio::select! {
                biased;
                () = self.until(|state| state.output[index].closed) => break,
                count = read => count.unwrap_or(0),
            };
            if count == 0 {
                break;
            }
            growth.count(count, &reader);
            let quiet = self.pty.as_ref().is_some_and(Pty::hides_typing);
            self.update(|state| {
                if tty {
                    state.modes.feed(&buffer[..count]);
                    state.quiet = quiet;
                }
                state.output[index].data.extend(&buffer[..count]);
                self.trim(state, index);
            });
        }
        drop(reader);
        self.update(|state| state.output[index].ended = true);
    }

    fn trim(&self, state: &mut State, index: usize) {
        let connected = state.primary.is_some();
        let output = &mut state.output[index];
        let keep_from = if self.pty.is_some() {
            let replay = output.end().saturating_sub(self.buffer as u64);
            if connected {
                replay.min(output.acked)
            } else {
                replay
            }
        } else {
            output.acked
        };
        output.trim(keep_from);
    }

    async fn write_input(
        &self,
        mut writer: Option<impl AsyncWrite + AsFd + Unpin>,
        mut queue: mpsc::UnboundedReceiver<Option<Fresh>>,
    ) {
        let mut growth = bulk::Growth::default();
        while let Some(input) = queue.recv().await {
            let Some(Fresh { body, from }) = input else {
                if let Some(terminal) = writer.as_mut().filter(|_| self.pty.is_some()) {
                    // The end of input as a terminal gives it.
                    let _ = terminal.write_all(b"\x04").await;
                } else {
                    writer = None;
                }
                continue;
            };
            let data = &body[from..];
            if let Some(open) = &writer {
                growth.count(data.len(), open);
            }
            if let Some(open) = &mut writer
                && open.write_all(data).await.is_err()
            {
                // The program closed its input. Keep accepting it, as a closed pipe's writer
                // only learns of that when it looks.
                writer = None;
            }
            self.update(|state| state.input_written += data.len() as u64);
            self.spare.give(body);
        }
    }

    fn signal(&self, signal: Signal) {
        let state = self.state.lock().unwrap();
        if state.exit.is_none() {
            let _ = killpg(self.pid, signal);
        }
    }

    fn info(&self) -> Info {
        let state = self.state.lock().unwrap();
        Info {
            id: self.id.clone(),
            name: self.name.clone(),
            tty: self.pty.is_some(),
            peer: state.peer.clone(),
            started: self.started,
            attached: state.primary.map(|_| now()).or(state.attached),
            clients: state.clients,
            command: self.foreground().unwrap_or_else(|| self.command.clone()),
            exit: state.exit.clone(),
            lanes: true,
        }
    }

    /// The command line now running in the terminal.
    fn foreground(&self) -> Option<String> {
        let group = self.pty.as_ref()?.foreground()?;
        let line = fs::read(format!("/proc/{group}/cmdline")).ok()?;
        let words: Vec<_> = line
            .split(|&byte| byte == 0)
            .filter(|word| !word.is_empty())
            .map(String::from_utf8_lossy)
            .collect();
        (!words.is_empty()).then(|| words.join(" "))
    }

    fn attach(&self, request: &Attach) -> Result<(u64, Attached)> {
        let tty = self.pty.is_some();
        self.update(|state| {
            let mut position = [state.output[0].end(), state.output[1].end()];
            if let Some(resume) = &request.resume {
                ensure!(resume.id == self.id, "the session ended");
                for (position, resumed) in position.iter_mut().zip(resume.output) {
                    *position = resumed.min(*position);
                }
            } else {
                ensure!(tty, "this session has no terminal to attach to");
                if !state.modes.full_screen() {
                    position[0] = fresh_start(&state.output[0]);
                }
            }
            let me = state.next_client;
            state.next_client += 1;
            let existing = state.attaches > 0;
            if !request.view {
                state.primary = Some(me);
                state.peer = request.peer.clone();
                state.attaches += 1;
                let acked = request.resume.as_ref().and_then(|resume| resume.acked);
                for (index, output) in state.output.iter_mut().enumerate() {
                    let acked = acked.map_or(u64::MAX, |acked| acked[index]);
                    // A client that sees this terminal afresh may start before that.
                    output.acked = acked.max(output.acked).min(position[index]);
                }
            }
            state.clients += 1;
            let full_screen = state.modes.full_screen();
            let gap = (0..2).any(|index| position[index] < state.output[index].start);
            if let (Some(pty), Some(size), false) = (&self.pty, request.size, request.view) {
                let redraw = existing && (gap || (request.resume.is_none() && full_screen));
                if redraw && size.rows > 2 {
                    // Programs redraw everything only if the size really changed.
                    pty.resize(Size {
                        rows: size.rows - 1,
                        ..size
                    });
                    let pty = pty.clone();
                    tokio::spawn(async move {
                        sleep(Duration::from_millis(80)).await;
                        pty.resize(size);
                    });
                } else {
                    pty.resize(size);
                }
                state.size = Some(size);
            }
            Ok((
                me,
                Attached {
                    id: self.id.clone(),
                    name: self.name.clone(),
                    tty,
                    existing,
                    input: state.input_received,
                    written: Some(state.input_written),
                    output: position,
                    modes: if request.resume.is_none() {
                        state.modes.enter()
                    } else {
                        String::new()
                    },
                    notice: None,
                },
            ))
        })
    }

    async fn client(&self, mut stream: UnixStream) -> Result<()> {
        let (first, lane) = timeout(Duration::from_secs(5), handover::first(&mut stream)).await??;
        if first.kind == proto::INFO {
            proto::write_json(&mut stream, proto::SESSIONS, &[self.info()]).await?;
            return Ok(());
        }
        if first.kind == proto::REVOKE {
            let peer = first.text();
            self.update(|state| {
                if state.peer == peer {
                    state.closing = Some("login grant revoked");
                }
            });
            return Ok(());
        }
        if first.kind == proto::LANE {
            let (request, reader, writer) = handover::take(first, lane)?;
            let (received, sent) = (reader.count(), writer.count());
            let report = async |daemon: &mut WriteHalf<'_>| {
                let counts = [received.take(), sent.take()];
                if counts != [0; 2] {
                    proto::write_json(daemon, proto::TRAFFIC, &counts).await?;
                }
                Ok::<_, io::Error>(())
            };
            let (mut daemon, mut to_daemon) = stream.split();
            let beside = async {
                let reports = async {
                    loop {
                        sleep(REPORT).await;
                        report(&mut to_daemon).await?;
                    }
                };
                // The daemon answers for this client, so the lane ends with its connection.
                tokio::select! {
                    _ = daemon.read_u8() => {}
                    Err::<(), io::Error>(_) = reports => {}
                }
            };
            let left = self
                .serve(&request, reader, Sink::Lane(writer), beside)
                .await;
            // Before the session can end, and this process with it.
            let _ = report(&mut to_daemon).await;
            if let Some(left) = left? {
                self.leave(left);
            }
            return Ok(());
        }
        ensure!(first.kind == proto::ATTACH, "unexpected first frame");
        if self.pty.is_none() {
            bulk::widen(&stream);
        }
        let (reader, writer) = stream.split();
        let sink = Sink::Daemon(writer, Vec::new());
        let left = self
            .serve(&first.json()?, reader, sink, std::future::pending())
            .await?;
        if let Some(left) = left {
            self.leave(left);
        }
        Ok(())
    }

    /// Serve a client until it leaves, or until `gone` says that it did.
    async fn serve(
        &self,
        request: &Attach,
        mut reader: impl AsyncRead + Unpin,
        mut sink: Sink<'_>,
        gone: impl Future<Output = ()>,
    ) -> Result<Option<Client>> {
        let (me, attached) = match self.attach(request) {
            Ok(attached) => attached,
            Err(error) => {
                sink.push(proto::ERROR, &[error.to_string().as_bytes()])?;
                sink.finish().await?;
                return Ok(None);
            }
        };
        let sending = async {
            sink.push(proto::ATTACHED, &[&serde_json::to_vec(&attached)?])?;
            sink.flush().await?;
            self.send(me, request.view, &attached, &mut sink).await
        };
        let left = tokio::select! {
            result = sending => {
                if result.is_ok() {
                    // Nothing else will be sent.
                    let _ = timeout(GOODBYE, sink.finish()).await;
                }
                Ok(Left::Away)
            }
            left = self.receive(me, request.view, &mut reader) => left,
            () = gone => Ok(Left::Away),
        };
        Ok(Some(Client {
            me,
            view: request.view,
            left: left.unwrap_or(Left::Away),
        }))
    }

    fn leave(&self, client: Client) {
        let Client { me, view, left } = client;
        self.update(|state| {
            state.clients -= 1;
            if view {
                return;
            }
            let mine = state.primary == Some(me);
            if mine {
                state.primary = None;
                state.idle_since = Instant::now();
                state.attached = Some(now());
            }
            if mine && matches!(left, Left::Closed) {
                state.closing = Some("closed by the client");
            }
        });
    }

    async fn send(
        &self,
        me: u64,
        view: bool,
        attached: &Attached,
        sink: &mut Sink<'_>,
    ) -> Result<()> {
        let mut changed = self.changed.subscribe();
        let mut position = attached.output;
        // The client knows this one.
        let mut acked = attached.written.unwrap_or_default();
        // A client starts out thinking that its keys are shown.
        let mut quiet = false;
        loop {
            changed.borrow_and_update();
            match self.step(me, view, acked, &mut quiet, &mut position, sink)? {
                Step::Bye => {
                    sink.push(proto::BYE, &[b"taken over by another client"])?;
                    return Ok(sink.flush().await?);
                }
                Step::InputAck(offset) => {
                    acked = offset;
                    sink.push(proto::INPUT_ACK, &[&offset.to_be_bytes()])?;
                }
                Step::Quiet(now) => sink.push(proto::QUIET, &[&[u8::from(now)]])?,
                Step::Lost(index, count) => {
                    sink.push(proto::LOST, &[&[index as u8], &count.to_be_bytes()])?;
                }
                Step::Data => {}
                Step::Exit(exit) => {
                    sink.push(proto::EXIT, &[&serde_json::to_vec(&exit)?])?;
                    sink.flush().await?;
                    return std::future::pending().await;
                }
                Step::Wait => changed.changed().await?,
            }
            sink.flush().await?;
        }
    }

    /// What to send next. Output goes straight from the buffer into `sink`.
    fn step(
        &self,
        me: u64,
        view: bool,
        acked: u64,
        quiet: &mut bool,
        position: &mut [u64; 2],
        sink: &mut Sink<'_>,
    ) -> Result<Step> {
        let state = self.state.lock().unwrap();
        if !view && state.primary != Some(me) {
            return Ok(Step::Bye);
        }
        // Before the prompt that comes with it.
        if !view && state.quiet != *quiet {
            *quiet = state.quiet;
            return Ok(Step::Quiet(state.quiet));
        }
        if !view && state.input_written - acked.min(state.input_written) >= self.window() / 8 {
            return Ok(Step::InputAck(state.input_written));
        }
        // Standard error first: it is the one that explains the other.
        for index in [1, 0] {
            let output = &state.output[index];
            let from = position[index];
            if from < output.start {
                position[index] = output.start;
                return Ok(Step::Lost(index, output.start - from));
            }
            if from < output.end() {
                let [one, other] = output.pieces(from, proto::data_limit(self.pty.is_some()));
                position[index] += (one.len() + other.len()) as u64;
                let parts = [&[index as u8][..], &from.to_be_bytes(), one, other];
                sink.push(proto::OUTPUT, &parts)?;
                return Ok(Step::Data);
            }
        }
        Ok(match &state.exit {
            Some(exit) if state.drained => Step::Exit(exit.clone()),
            _ => Step::Wait,
        })
    }

    /// Take a frame of input. Some of it may have come before.
    fn input(&self, me: u64, frame: Frame) -> Result<()> {
        let (offset, data) = frame.input()?;
        let (header, length) = (frame.body.len() - data.len(), data.len());
        let mut body = Some(frame.body);
        self.update(|state| {
            let repeated = state
                .input_received
                .checked_sub(offset)
                .context("input is missing")?;
            let queued = state.input_received - state.input_written;
            ensure!(queued <= proto::MOST_QUEUED, "too much input in flight");
            if state.primary == Some(me)
                && !state.input_ended
                && repeated < length as u64
                && let Some(body) = body.take()
            {
                state.input_received += length as u64 - repeated;
                let from = header + repeated as usize;
                let _ = self.input.send(Some(Fresh { body, from }));
            }
            Ok(())
        })?;
        if let Some(pty) = &self.pty {
            // A program may hide typing without a word, and the next key says so.
            let quiet = pty.hides_typing();
            if self.state.lock().unwrap().quiet != quiet {
                self.update(|state| state.quiet = quiet);
            }
        }
        Ok(())
    }

    async fn receive(
        &self,
        me: u64,
        view: bool,
        reader: &mut (impl AsyncRead + Unpin),
    ) -> Result<Left> {
        loop {
            let Some(frame) = proto::read_into(reader, &self.spare).await? else {
                return Ok(Left::Away);
            };
            match frame.kind {
                proto::CLOSE => return Ok(Left::Closed),
                proto::DETACH => return Ok(Left::Away),
                _ if view => {}
                proto::INPUT => self.input(me, frame)?,
                proto::PADDED => {
                    let (offset, data) = frame.padded()?;
                    if !data.is_empty() {
                        let body = [&offset.to_be_bytes()[..], data].concat();
                        let kind = proto::INPUT;
                        self.input(me, Frame { kind, body })?;
                    }
                }
                proto::INPUT_END => self.update(|state| {
                    if state.primary == Some(me) && !state.input_ended {
                        state.input_ended = true;
                        let _ = self.input.send(None);
                    }
                }),
                proto::RESIZE => {
                    let size: Size = frame.json()?;
                    if let Some(pty) = &self.pty {
                        pty.resize(size);
                    }
                }
                proto::SIGNAL => {
                    let signal = frame.text();
                    if let Ok(signal) = signal.parse() {
                        self.signal(signal);
                    }
                }
                proto::ACK => {
                    let (index, offset, _) = frame.output()?;
                    self.update(|state| {
                        let output = &mut state.output[index];
                        output.acked = output.acked.max(offset.min(output.end()));
                        self.trim(state, index);
                    });
                }
                proto::CLOSE_OUTPUT => {
                    let (index, _, _) = frame.output()?;
                    self.update(|state| {
                        let output = &mut state.output[index];
                        output.closed = true;
                        output.acked = output.end();
                    });
                }
                _ => {}
            }
        }
    }

    /// Wait for the end of the session, and say why it ended.
    async fn finished(&self, keep: Duration) -> &'static str {
        let mut changed = self.changed.subscribe();
        let started = Instant::now();
        loop {
            let deadline = {
                let state = self.state.lock().unwrap();
                if let Some(reason) = state.closing {
                    return reason;
                }
                let keep = if self.pty.is_some() && state.attaches > 0 {
                    keep
                } else {
                    keep.min(COMMAND_KEEP)
                };
                state
                    .primary
                    .is_none()
                    .then(|| (state.idle_since + keep).max(started + FIRST_CLIENT))
            };
            let expired = async {
                match deadline {
                    Some(deadline) => sleep_until(deadline).await,
                    None => std::future::pending().await,
                }
            };
            tokio::select! {
                _ = changed.changed() => {}
                () = expired => return "no client came back",
            }
        }
    }
}

/// Where a client that has seen none of this terminal starts: at the output nobody saw, or a
/// little before it at the start of a line.
fn fresh_start(output: &Output) -> u64 {
    let unseen = output.acked.clamp(output.start, output.end());
    let from = unseen.saturating_sub(CONTEXT).max(output.start);
    if from == output.start {
        return from;
    }
    let text = output.slice(from, (unseen - from) as usize);
    text.iter()
        .position(|&byte| byte == b'\n')
        .map_or(unseen, |newline| from + newline as u64 + 1)
}

fn exit_of(status: ExitStatus) -> Exit {
    match status.signal() {
        Some(number) => Exit::Signal {
            number,
            name: Signal::try_from(number)
                .map_or_else(|_| format!("signal {number}"), |signal| signal.to_string()),
        },
        None => Exit::Code(status.code().unwrap_or(255)),
    }
}

struct Account {
    name: String,
    home: PathBuf,
    shell: PathBuf,
}

pub(crate) fn user_name() -> Result<String> {
    Ok(User::from_uid(getuid())?
        .context("this account is not in the password database")?
        .name)
}

fn account() -> Result<Account> {
    let user = User::from_uid(getuid())?.context("this account is not in the password database")?;
    let shell = if user.shell.as_os_str().is_empty() {
        PathBuf::from("/bin/sh")
    } else {
        user.shell
    };
    Ok(Account {
        name: user.name,
        home: std::env::var_os("HOME")
            .map(PathBuf::from)
            .filter(|home| home.is_absolute())
            .unwrap_or(user.dir),
        shell,
    })
}

fn sftp_server() -> Result<PathBuf> {
    [
        "/usr/lib/ssh/sftp-server",
        "/usr/lib/openssh/sftp-server",
        "/usr/libexec/openssh/sftp-server",
        "/usr/libexec/sftp-server",
        "/usr/lib/sftp-server",
    ]
    .map(PathBuf::from)
    .into_iter()
    .find(|path| path.is_file())
    .context("this host has no sftp-server")
}

/// The program to run, and how to describe it.
fn program(run: &Run, account: &Account) -> Result<(std::process::Command, String)> {
    let mut command;
    let text;
    match run {
        Run::Login => {
            let name = account.shell.file_name().context("invalid login shell")?;
            let mut first = std::ffi::OsString::from("-");
            first.push(name);
            command = std::process::Command::new(&account.shell);
            text = first.to_string_lossy().into_owned();
            command.arg0(first);
        }
        Run::Shell(line) => {
            command = std::process::Command::new(&account.shell);
            command.arg("-c").arg(std::ffi::OsStr::from_bytes(line));
            text = String::from_utf8_lossy(line).into_owned();
        }
        Run::Argv(words) => {
            let (first, rest) = words.split_first().context("no program to run")?;
            command = std::process::Command::new(std::ffi::OsStr::from_bytes(first));
            command.args(rest.iter().map(|word| std::ffi::OsStr::from_bytes(word)));
            let words: Vec<_> = words
                .iter()
                .map(|word| String::from_utf8_lossy(word))
                .collect();
            text = words.join(" ");
        }
        Run::Subsystem(name) => {
            ensure!(name == "sftp", "unknown subsystem {name:?}");
            command = std::process::Command::new(sftp_server()?);
            text = format!("subsystem {name}");
        }
    }
    Ok((command, text))
}

struct Launched {
    child: tokio::process::Child,
    pty: Option<Pty>,
    command: String,
    account: Account,
    notice: Option<String>,
}

fn launch(spec: &Spec, name: &str) -> Result<Launched> {
    let account = account()?;
    let (mut command, text) = program(&spec.run, &account)?;
    command.env_clear();
    for key in ["PATH", "XDG_RUNTIME_DIR", "DBUS_SESSION_BUS_ADDRESS", "TZ"] {
        if let Some(value) = std::env::var_os(key) {
            command.env(key, value);
        }
    }
    if std::env::var_os("PATH").is_none() {
        command.env("PATH", "/usr/local/sbin:/usr/local/bin:/usr/bin:/bin");
    }
    command
        .envs(&spec.env)
        .env("HOME", &account.home)
        .env("USER", &account.name)
        .env("LOGNAME", &account.name)
        .env("SHELL", &account.shell)
        .env("XSH_PEER", &spec.peer)
        .env("XSH_SESSION", name);
    let notice = match fs::read_dir(&account.home) {
        Ok(_) => {
            command.current_dir(&account.home);
            None
        }
        Err(error) => {
            command.current_dir("/");
            Some(format!("cannot enter {}: {error}", account.home.display()))
        }
    };
    let mut master = None;
    if let Some(tty) = &spec.tty {
        command.env(
            "TERM",
            terminfo::install(&account.home, &tty.term, &tty.terminfo),
        );
        let pair = nix::pty::openpty(&nix::pty::Winsize::from(tty.size), None)
            .context("open a terminal")?;
        for fd in [&pair.master, &pair.slave] {
            nix::fcntl::fcntl(
                fd,
                nix::fcntl::FcntlArg::F_SETFD(nix::fcntl::FdFlag::FD_CLOEXEC),
            )?;
        }
        #[cfg(target_os = "linux")]
        {
            use nix::sys::termios::{InputFlags, SetArg, tcgetattr, tcsetattr};
            let mut modes = tcgetattr(&pair.slave)?;
            modes.input_flags.insert(InputFlags::IUTF8);
            tcsetattr(&pair.slave, SetArg::TCSANOW, &modes)?;
        }
        command
            .stdin(Stdio::from(pair.slave.try_clone()?))
            .stdout(Stdio::from(pair.slave.try_clone()?))
            .stderr(Stdio::from(pair.slave));
        nix::fcntl::fcntl(
            &pair.master,
            nix::fcntl::FcntlArg::F_SETFL(nix::fcntl::OFlag::O_NONBLOCK),
        )?;
        // SAFETY: the OwnedFd keeps this one descriptor open until the AsyncFd drops it.
        let registered = unsafe { AsyncFd::register(pair.master) }?;
        master = Some(Pty(Arc::new(registered)));
    } else {
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
    }
    let tty = master.is_some();
    // SAFETY: the closure only makes the async-signal-safe calls setsid and ioctl.
    unsafe {
        command.pre_exec(move || {
            nix::unistd::setsid()?;
            if tty && libc::ioctl(0, libc::TIOCSCTTY as _, 0) < 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let what = command.get_program().to_string_lossy().into_owned();
    let child = tokio::process::Command::from(command)
        .spawn()
        .with_context(|| format!("cannot run {what}"))?;
    Ok(Launched {
        child,
        pty: master,
        command: text,
        account,
        notice,
    })
}

async fn hold(spec: Spec) -> Result<()> {
    let claim = match Claim::take(&spec) {
        Ok(Some(claim)) => claim,
        Ok(None) => return answer(&Started::Busy),
        Err(error) => return answer(&Started::Failed(format!("{error:#}"))),
    };
    let mut launched = match launch(&spec, &claim.name) {
        Ok(launched) => launched,
        Err(error) => {
            drop(claim);
            return answer(&Started::Failed(format!("{error:#}")));
        }
    };
    let _ = std::env::set_current_dir("/");
    let log = audit::Log::at(spec.audit.clone());
    let argv: Vec<_> = match &spec.run {
        Run::Argv(words) => words
            .iter()
            .map(|word| String::from_utf8_lossy(word).into_owned())
            .collect(),
        _ => vec![launched.command.clone()],
    };
    let record = json!({
        "kind": match &spec.run {
            Run::Login => "login",
            Run::Shell(_) | Run::Argv(_) => "command",
            Run::Subsystem(_) => "subsystem",
        },
        "peer": spec.peer,
        "fingerprint": spec.fingerprint,
        "user": launched.account.name,
        "session": claim.name,
        "id": spec.id,
        "tty": spec.tty.is_some(),
        "argv": argv,
    });
    log.append("start", &record);
    let pid = launched.child.id().context("the program has no process")?;
    let (input, queue) = mpsc::unbounded_channel();
    let session = Arc::new(Session {
        id: spec.id.clone(),
        name: claim.name.clone(),
        command: launched.command.clone(),
        started: now(),
        buffer: spec.buffer,
        pid: Pid::from_raw(pid as i32),
        pty: launched.pty.clone(),
        state: Mutex::new(State {
            output: Default::default(),
            input_received: 0,
            input_written: 0,
            input_ended: false,
            quiet: false,
            modes: Modes::default(),
            size: spec.tty.as_ref().map(|tty| tty.size),
            primary: None,
            clients: 0,
            next_client: 0,
            attaches: 0,
            attached: None,
            idle_since: Instant::now(),
            peer: spec.peer.clone(),
            exit: None,
            drained: false,
            closing: None,
        }),
        changed: watch::Sender::new(()),
        input,
        spare: Spare::default(),
    });
    if let Some(notice) = &launched.notice {
        let notice = format!("xsh: {notice}\r\n");
        let index = usize::from(session.pty.is_none());
        session.update(|state| state.output[index].data.extend(notice.as_bytes()));
    }
    if let Some(pty) = launched.pty.take() {
        session.update(|state| state.output[1].ended = true);
        let (reader, writer) = (pty.clone(), Some(pty));
        let pump = session.clone();
        tokio::spawn(async move { pump.pump(0, reader).await });
        let writing = session.clone();
        tokio::spawn(async move { writing.write_input(writer, queue).await });
    } else {
        let stdout = launched.child.stdout.take().expect("piped stdout");
        let stderr = launched.child.stderr.take().expect("piped stderr");
        let stdin = launched.child.stdin.take();
        let pump = session.clone();
        tokio::spawn(async move { pump.pump(0, stdout).await });
        let pump = session.clone();
        tokio::spawn(async move { pump.pump(1, stderr).await });
        let writing = session.clone();
        tokio::spawn(async move { writing.write_input(stdin, queue).await });
    }
    let resting = session.clone();
    tokio::spawn(rest::watch(move || {
        resting.spare.clear();
        let mut state = resting.state.lock().unwrap();
        for output in &mut state.output {
            output.data.shrink_to_fit();
        }
    }));
    let waiting = session.clone();
    let mut child = launched.child;
    tokio::spawn(async move {
        let exit = match child.wait().await {
            Ok(status) => exit_of(status),
            Err(_) => Exit::Code(255),
        };
        waiting.update(|state| state.exit = Some(exit));
        waiting.drain().await;
    });
    // Only now is there something to attach to.
    answer(&Started::Ready(claim.name.clone()))?;

    let mut terminate = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
    let accept = async {
        loop {
            match claim.listener.accept().await {
                Ok((stream, _)) if stream.peer_cred().is_ok_and(|peer| peer.uid() == uid()) => {
                    let session = session.clone();
                    tokio::spawn(async move {
                        let _ = session.client(stream).await;
                    });
                }
                Ok(_) => {}
                Err(_) => sleep(Duration::from_millis(100)).await,
            }
        }
    };
    let mut record = record;
    let finish = |record: &mut serde_json::Value| -> Result<()> {
        let exit = session.state.lock().unwrap().exit.clone();
        record["exit"] = serde_json::to_value(exit)?;
        record["seconds"] = now().saturating_sub(session.started).into();
        log.append("end", record);
        Ok(())
    };
    let keep = Duration::from_secs(spec.keep_secs);
    let finished = session.finished(keep);
    tokio::pin!(accept, finished);
    let mut recorded = false;
    let reason = loop {
        tokio::select! {
            () = &mut accept => unreachable!("the session socket never stops"),
            reason = &mut finished => break reason,
            _ = terminate.recv() => break "stopped by the system",
            // Its client may be gone, and then the session waits long for one that wants the result.
            // The program has ended all the same.
            () = session.until(|state| state.drained), if !recorded => {
                finish(&mut record)?;
                recorded = true;
            }
        }
    };
    if recorded {
        return Ok(());
    }
    if session.state.lock().unwrap().exit.is_none() {
        // As when a terminal's line drops. A stopped program must run to notice.
        session.signal(Signal::SIGHUP);
        session.signal(Signal::SIGCONT);
        if let Some(group) = session.pty.as_ref().and_then(Pty::foreground) {
            let _ = killpg(group, Signal::SIGHUP);
            let _ = killpg(group, Signal::SIGCONT);
        }
        let _ = timeout(
            Duration::from_secs(3),
            session.until(|state| state.exit.is_some()),
        )
        .await;
        record["reason"] = reason.into();
    }
    finish(&mut record)
}

impl Session {
    /// Read what a finished program left behind. Background processes may keep a terminal open
    /// for ever, so it counts as read once it has been quiet. Pipes end when all writers are gone,
    /// as with ssh.
    async fn drain(&self) {
        let ended = self.until(|state| state.output.iter().all(|output| output.ended));
        if self.pty.is_some() {
            let quiet = async {
                let mut last = u64::MAX;
                loop {
                    let (end, waiting) = {
                        let state = self.state.lock().unwrap();
                        let output = &state.output[0];
                        let behind = output.end() - output.acked >= self.window();
                        (output.end(), state.primary.is_some() && behind)
                    };
                    if end == last && !waiting {
                        break;
                    }
                    last = end;
                    sleep(Duration::from_millis(100)).await;
                }
            };
            tokio::select! {
                () = ended => {}
                () = quiet => {}
            }
        } else {
            ended.await;
        }
        self.update(|state| state.drained = true);
    }
}

fn uid() -> u32 {
    getuid().as_raw()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_password_prompt_hides_typing_and_an_editor_does_not() {
        use nix::sys::termios::{LocalFlags, SetArg, tcgetattr, tcsetattr};
        let pair = nix::pty::openpty(None, None).unwrap();
        // SAFETY: the test owns this descriptor, and nothing else closes it while registered.
        let pty = Pty(Arc::new(unsafe { AsyncFd::register(pair.master) }.unwrap()));
        let set = |change: &dyn Fn(&mut LocalFlags)| {
            let mut modes = tcgetattr(&pair.slave).unwrap();
            change(&mut modes.local_flags);
            tcsetattr(&pair.slave, SetArg::TCSANOW, &modes).unwrap();
        };
        set(&|flags| flags.insert(LocalFlags::ECHO | LocalFlags::ICANON));
        assert!(!pty.hides_typing(), "a shell's line");
        set(&|flags| flags.remove(LocalFlags::ECHO));
        assert!(pty.hides_typing(), "a password prompt");
        set(&|flags| flags.remove(LocalFlags::ICANON));
        assert!(!pty.hides_typing(), "an editor reads each key");
    }

    #[tokio::test]
    async fn a_terminal_without_a_shell_has_no_foreground_group() {
        let pair = nix::pty::openpty(None, None).unwrap();
        // SAFETY: the test owns this descriptor, and nothing else closes it while registered.
        let pty = Pty(Arc::new(unsafe { AsyncFd::register(pair.master) }.unwrap()));
        assert_eq!(pty.foreground(), None);
    }

    #[test]
    fn output_keeps_offsets_while_it_is_trimmed() {
        let mut output = Output::default();
        output.data.extend(b"one\ntwo\nthree");
        assert_eq!((output.end(), output.slice(4, 3)), (13, b"two".to_vec()));
        output.trim(5);
        assert_eq!(output.slice(5, 100), b"wo\nthree");
        output.trim(2);
        assert_eq!(output.start, 5);
        output.trim(99);
        assert_eq!((output.start, output.end()), (13, 13));
    }

    #[test]
    fn a_fresh_client_starts_at_a_line() {
        let mut output = Output::default();
        output.data.extend(b"prompt> ");
        output.acked = 8;
        assert_eq!(fresh_start(&output), 0);
        output
            .data
            .extend([b"x".repeat(100), b"\n".to_vec()].concat().repeat(200));
        output.acked = output.end();
        let start = fresh_start(&output);
        assert!(output.end() - start <= CONTEXT);
        assert_eq!(output.slice(start - 1, 1), b"\n");
        // Output that nobody has seen is never skipped.
        output.acked = 109;
        assert_eq!(fresh_start(&output), 0);
    }
}
