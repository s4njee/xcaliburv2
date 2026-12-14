//! `xsh HOST`: the local terminal or pipes, and a session that is found again after the
//! connection is lost.

use std::collections::{BTreeMap, VecDeque};
use std::ffi::OsString;
use std::fs::File;
use std::io::{self, Read, Write};
use std::os::fd::AsFd;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::SeqCst};
use std::sync::{Arc, Mutex, mpsc as blocking};
use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};
use tokio::io::{AsyncWrite, AsyncWriteExt, split};
use tokio::signal::unix::{Signal, SignalKind, signal};
use tokio::sync::{Notify, mpsc, watch};
use tokio::time::{Instant, sleep, sleep_until, timeout};
use x_link::{Connection, Request, ServiceRefusal, Stream, fingerprint};

use super::args::{self, Invocation, Mode, TtyWish};
use super::proto::{self, Action, Attached, Exit, Frame, Info, Open, Resume, Run, Size, Tty};
use super::terminal::{self, Escapes, Modes, Raw, Typed};
use super::terminfo;
use crate::client_peer::{ClientPeer, Dialed};
use crate::forward;
use crate::peers::now;
use crate::settings::{Paths, Settings};

/// As ssh: xsh itself failed, rather than the command it ran.
const FAILED: i32 = 255;
/// How long to look for a lost peer. The far side keeps a terminal for a day by default and a
/// command for ten minutes.
const TTY_PATIENCE: Duration = Duration::from_secs(24 * 3600);
const COMMAND_PATIENCE: Duration = Duration::from_secs(600);
const ACK_DELAY: Duration = Duration::from_millis(100);
const BACKGROUND: &str = "XSH_IN_BACKGROUND";

type Report = Arc<dyn Fn(String) + Send + Sync>;

pub(crate) fn main(words: Vec<OsString>) -> i32 {
    let call = match args::parse(words.iter().cloned()) {
        Ok(call) => call,
        Err(error) => {
            eprintln!("xsh: {error:#}");
            return FAILED;
        }
    };
    if !call.quiet {
        for warning in &call.warnings {
            eprintln!("xsh: {warning}");
        }
    }
    if call.verbose {
        for option in &call.ignored {
            eprintln!("xsh: ignored {option}");
        }
    }
    let result = if call.mode == Mode::Settings {
        println!("host {}\nhostname {0}", call.host);
        println!("loglevel {}", if call.quiet { "QUIET" } else { "INFO" });
        Ok(0)
    } else if call.background && std::env::var_os(BACKGROUND).is_none() {
        background(&words)
    } else {
        crate::runtime()
            .map_err(Into::into)
            .and_then(|runtime| runtime.block_on(run(&call)))
    };
    terminal::restore();
    result.unwrap_or_else(|error| {
        if !call.quiet {
            eprintln!("xsh: {}: {error:#}", call.host);
        }
        FAILED
    })
}

/// Start again in a session of its own, and return once that has connected.
fn background(words: &[OsString]) -> Result<i32> {
    use std::os::unix::process::CommandExt;
    let (mut ready, report) = io::pipe()?;
    let mut command = Command::new(std::env::current_exe()?);
    command.args(words).env(BACKGROUND, "1").stdin(report);
    // SAFETY: setsid is async-signal-safe and is all that the closure calls.
    unsafe {
        command.pre_exec(|| {
            nix::unistd::setsid()?;
            Ok(())
        });
    }
    let mut child = command.spawn()?;
    drop(command);
    if ready.read(&mut [0])? == 1 {
        return Ok(0);
    }
    Ok(child.wait()?.code().unwrap_or(FAILED))
}

/// Tell the waiting parent, through what is standard input here only for that.
fn in_background(call: &Invocation) {
    if !call.background {
        return;
    }
    let ready = || -> io::Result<()> {
        File::from(io::stdin().as_fd().try_clone_to_owned()?).write_all(b"\0")?;
        let null = File::open("/dev/null")?;
        nix::unistd::dup2_stdin(&null)?;
        Ok(())
    };
    let _ = ready();
}

struct Client<'a> {
    call: &'a Invocation,
    peer: ClientPeer<'a>,
    report: Report,
    /// For the local listeners, which stay when the connection does not.
    current: watch::Sender<Option<Connection>>,
}

struct Linked {
    dialed: Dialed,
    _forwards: forward::Held,
}

impl Linked {
    async fn close(self) {
        let _ = timeout(Duration::from_secs(1), self.dialed.link.close()).await;
    }
}

/// The paired peer for a name: itself, or what ssh's configuration says the name means.
fn find<'a>(paths: &'a Paths, call: &Invocation) -> Result<ClientPeer<'a>> {
    if let Some(peer) = ClientPeer::find(paths, &call.host, call.lan_only)? {
        return Ok(peer);
    }
    let unknown = || format!("{:?} is not paired", call.host);
    let output = Command::new("ssh")
        .args(["-G", "--", &call.host])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()
        .filter(|output| output.status.success())
        .with_context(unknown)?;
    let text = String::from_utf8_lossy(&output.stdout).into_owned();
    let address = text
        .lines()
        .find_map(|line| line.strip_prefix("hostname "))
        .filter(|address| *address != call.host)
        .with_context(unknown)?;
    let settings = Settings::load(&paths.config)?;
    let hosts = x_hosts::Hosts::load()?.unwrap_or_default();
    let name = settings
        .peers
        .iter()
        .find(|(name, peer)| {
            *name == address
                || hosts
                    .get(name)
                    .is_some_and(|host| host.address.as_deref() == Some(address))
                || peer
                    .addresses
                    .iter()
                    .any(|known| forward::same_host(address, known))
        })
        .map(|(name, _)| name.clone())
        .with_context(|| {
            format!(
                "{:?} is {address} in ssh's configuration, which is no paired peer",
                call.host
            )
        })?;
    ClientPeer::load(paths, &name, call.lan_only)
}

async fn run(call: &Invocation) -> Result<i32> {
    let paths = Paths::new()?;
    let peer = find(&paths, call)?;
    let quiet = call.quiet;
    let client = Client {
        call,
        peer,
        report: Arc::new(move |message| {
            if !quiet {
                // The terminal may be in raw mode.
                let _ = write!(io::stderr(), "xsh: {message}\r\n");
            }
        }),
        current: watch::Sender::new(None),
    };
    let _listeners =
        match forward::listen(&call.forwards, &client.current.subscribe(), &client.report).await {
            Ok(listeners) => Some(listeners),
            Err(error) if client.forwards_matter() => return Err(error),
            Err(error) => {
                (client.report)(format!("{error:#}"));
                None
            }
        };
    let linked = client.link().await?;
    match &call.mode {
        Mode::Sessions => client.sessions(linked).await,
        Mode::Connect(target) => {
            forward::pipe(&linked.dialed.connection, target).await?;
            linked.close().await;
            Ok(0)
        }
        Mode::Nothing => client.hold(linked).await,
        Mode::Run | Mode::Attach { .. } => Session::new(&client).await?.run(&client, linked).await,
        Mode::Settings => unreachable!("handled without a connection"),
    }
}

impl Client<'_> {
    fn forwards_matter(&self) -> bool {
        self.call.forwards_required || self.call.mode == Mode::Nothing
    }

    async fn link(&self) -> Result<Linked> {
        let started = Instant::now();
        let dial = self.peer.dial(self.call.lan_only, false);
        let dialed = match self.call.connect_timeout {
            Some(limit) => timeout(limit, dial).await.context("timed out")??,
            None => dial.await?,
        };
        let info = dialed.connection.info();
        if self.call.verbose {
            (self.report)(format!(
                "{} {} over xsh, {}, RTT {:?}, {}, connected in {:?}",
                self.call.host,
                fingerprint(info.peer),
                info.path,
                info.rtt.unwrap_or_default(),
                info.key_exchange,
                started.elapsed(),
            ));
        }
        let prepared = forward::prepare(
            &self.call.forwards,
            &dialed.connection,
            &self.report,
            self.call.verbose,
        )
        .await;
        let forwards = match prepared {
            Ok((held, failures)) => {
                ensure!(
                    failures.is_empty() || !self.forwards_matter(),
                    "{}",
                    failures.join("; ")
                );
                for failure in failures {
                    (self.report)(failure);
                }
                held
            }
            Err(error) if self.forwards_matter() => return Err(error),
            Err(error) => {
                (self.report)(format!("no forwarding: {error:#}"));
                forward::Held::default()
            }
        };
        self.current.send_replace(Some(dialed.connection.clone()));
        Ok(Linked {
            dialed,
            _forwards: forwards,
        })
    }

    async fn open(&self, linked: &Linked, open: &Open) -> Result<Stream> {
        let mut stream = linked
            .dialed
            .connection
            .open(&Request {
                service: proto::SERVICE.into(),
                version: proto::VERSION,
                args: Default::default(),
            })
            .await
            .map_err(|error| match error.downcast::<ServiceRefusal>() {
                Ok(refusal) if refusal.0 == "unknown service" => {
                    anyhow::Error::new(refusal).context("its xshd is too old to open a shell")
                }
                Ok(refusal) => refusal.into(),
                Err(error) => error,
            })?;
        if open.tty.is_some() {
            stream.prioritize(proto::TTY_PRIORITY);
        }
        proto::write_json(&mut stream, proto::OPEN, open).await?;
        Ok(stream)
    }

    async fn sessions(&self, linked: Linked) -> Result<i32> {
        let open = Open {
            action: Action::List,
            user: self.call.user.clone(),
            env: BTreeMap::new(),
            tty: None,
        };
        let mut stream = self.open(&linked, &open).await?;
        let frame = proto::expect(&mut stream).await?;
        ensure!(frame.kind == proto::SESSIONS, "{}", frame.text());
        let sessions: Vec<Info> = frame.json()?;
        linked.close().await;
        let mut output = io::stdout().lock();
        if self.call.json {
            serde_json::to_writer(&mut output, &sessions)?;
            writeln!(output)?;
            return Ok(0);
        }
        for session in sessions {
            let attached = match (session.clients, session.attached) {
                (0, Some(time)) => format!("attached {}", ago(time)),
                (0, None) => "never attached".into(),
                (count, _) => format!("{count} attached"),
            };
            let state = session
                .exit
                .map_or_else(String::new, |exit| format!("  ({exit})"));
            writeln!(
                output,
                "{}  started {} from {}  {attached}  {}{state}",
                session.name,
                ago(session.started),
                session.peer,
                session.command.escape_debug(),
            )?;
        }
        Ok(0)
    }

    /// Forwards with no session, until a signal.
    async fn hold(&self, mut linked: Linked) -> Result<i32> {
        in_background(self.call);
        let mut signals = Signals::new()?;
        loop {
            let error = tokio::select! {
                error = linked.dialed.connection.watch_active() => error,
                received = signals.next() => {
                    if let Some(number) = received.number() {
                        linked.close().await;
                        return Ok(128 + number);
                    }
                    continue;
                }
            };
            self.current.send_replace(None);
            if fatal(&error.to_string()) {
                return Err(error.into());
            }
            (self.report)(format!("lost the connection ({error}), reconnecting"));
            let mut retry = Retry::default();
            linked = loop {
                tokio::select! {
                    result = self.link() => match result {
                        Ok(linked) => break linked,
                        Err(error) if ended(&error) => return Err(error),
                        Err(_) => {}
                    },
                    received = signals.next() => if let Some(number) = received.number() {
                        return Ok(128 + number);
                    }
                }
                retry.wait().await;
            };
            (self.report)("reconnected".into());
        }
    }
}

fn ago(time: u64) -> String {
    let seconds = now().saturating_sub(time);
    match seconds {
        0..60 => format!("{seconds}s ago"),
        60..3600 => format!("{}m ago", seconds / 60),
        3600..172_800 => format!("{}h ago", seconds / 3600),
        _ => format!("{}d ago", seconds / 86400),
    }
}

/// Whether the far side ended the connection for good.
fn fatal(reason: &str) -> bool {
    // The last is how a daemon answers a key it does not know.
    [
        "peer authorization changed",
        "peer is not paired",
        "refused (code 1)",
    ]
    .iter()
    .any(|known| reason.contains(known))
}

fn ended(error: &anyhow::Error) -> bool {
    error.is::<ServiceRefusal>() || fatal(&format!("{error:#}"))
}

struct Retry(Duration);

impl Default for Retry {
    fn default() -> Self {
        Self(Duration::from_millis(250))
    }
}

impl Retry {
    async fn wait(&mut self) {
        sleep(self.0).await;
        self.0 = (self.0 * 2).min(Duration::from_secs(5));
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Received {
    Interrupt,
    Terminate,
    Hangup,
    Resize,
}

impl Received {
    fn number(self) -> Option<i32> {
        match self {
            Self::Interrupt => Some(libc::SIGINT),
            Self::Terminate => Some(libc::SIGTERM),
            Self::Hangup => Some(libc::SIGHUP),
            Self::Resize => None,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Interrupt => "SIGINT",
            Self::Terminate => "SIGTERM",
            Self::Hangup => "SIGHUP",
            Self::Resize => "SIGWINCH",
        }
    }
}

struct Signals {
    interrupt: Signal,
    terminate: Signal,
    hangup: Signal,
    resize: Signal,
}

impl Signals {
    fn new() -> io::Result<Self> {
        Ok(Self {
            interrupt: signal(SignalKind::interrupt())?,
            terminate: signal(SignalKind::terminate())?,
            hangup: signal(SignalKind::hangup())?,
            resize: signal(SignalKind::window_change())?,
        })
    }

    async fn next(&mut self) -> Received {
        tokio::select! {
            _ = self.interrupt.recv() => Received::Interrupt,
            _ = self.terminate.recv() => Received::Terminate,
            _ = self.hangup.recv() => Received::Hangup,
            _ = self.resize.recv() => Received::Resize,
        }
    }
}

/// Input the far side has not confirmed, to send again after a reconnect.
#[derive(Default)]
struct Input {
    base: u64,
    data: VecDeque<u8>,
    ended: bool,
}

impl Input {
    fn end(&self) -> u64 {
        self.base + self.data.len() as u64
    }

    fn confirm(&mut self, offset: u64) {
        let count = offset.saturating_sub(self.base) as usize;
        let count = count.min(self.data.len());
        self.data.drain(..count);
        self.base += count as u64;
    }
}

enum Out {
    Data(Vec<u8>),
    /// Output that was lost on the way. Count it and go on.
    Skip(u64),
    /// Something xsh says, which is no part of the session's output.
    Say(Vec<u8>),
}

/// A thread that writes one output, so that a slow reader of it never holds up the input.
struct Writer {
    queue: Option<blocking::Sender<Out>>,
    written: Arc<AtomicU64>,
    failed: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
    received: u64,
    acked: u64,
    closed: bool,
}

impl Writer {
    fn start(
        output: impl AsFd,
        progress: Arc<Notify>,
        modes: Option<Arc<Mutex<Modes>>>,
    ) -> io::Result<Self> {
        let mut output = File::from(output.as_fd().try_clone_to_owned()?);
        let (queue, work) = blocking::channel();
        let written = Arc::new(AtomicU64::new(0));
        let failed = Arc::new(AtomicBool::new(false));
        let (count, broken) = (written.clone(), failed.clone());
        let thread = std::thread::spawn(move || {
            crate::turns::shorten();
            for item in work {
                let (data, length) = match &item {
                    Out::Data(data) => (data.as_slice(), data.len() as u64),
                    Out::Skip(length) => (&[][..], *length),
                    Out::Say(data) => (data.as_slice(), 0),
                };
                if !broken.load(SeqCst) && write_all(&mut output, data).is_err() {
                    broken.store(true, SeqCst);
                }
                if let (Some(modes), Out::Data(data)) = (&modes, &item) {
                    modes.lock().unwrap().feed(data);
                }
                count.fetch_add(length, SeqCst);
                progress.notify_one();
            }
            progress.notify_one();
        });
        Ok(Self {
            queue: Some(queue),
            written,
            failed,
            thread: Some(thread),
            received: 0,
            acked: 0,
            closed: false,
        })
    }

    fn send(&self, item: Out) {
        if let Some(queue) = &self.queue {
            let _ = queue.send(item);
        }
    }

    fn start_at(&mut self, offset: u64) {
        // Nothing is queued yet when a session is attached to for the first time.
        self.written.store(offset, SeqCst);
        self.received = offset;
        self.acked = offset;
    }

    /// Everything is written once this returns.
    async fn finish(&mut self, progress: &Notify) {
        self.queue = None;
        if let Some(thread) = self.thread.take() {
            while !thread.is_finished() {
                let _ = timeout(Duration::from_millis(20), progress.notified()).await;
            }
        }
    }
}

/// Standard output may be shared with a program that made it non-blocking.
fn write_all(output: &mut File, mut data: &[u8]) -> io::Result<()> {
    while !data.is_empty() {
        match output.write(data) {
            Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
            Ok(count) => data = &data[count..],
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                wait_for(output, nix::poll::PollFlags::POLLOUT)?;
            }
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

fn wait_for(file: &File, events: nix::poll::PollFlags) -> io::Result<()> {
    let mut files = [nix::poll::PollFd::new(file.as_fd(), events)];
    nix::poll::poll(&mut files, nix::poll::PollTimeout::NONE)?;
    Ok(())
}

/// Read standard input in a thread. An empty chunk is its end.
fn read_input() -> io::Result<mpsc::Receiver<Vec<u8>>> {
    let mut input = File::from(io::stdin().as_fd().try_clone_to_owned()?);
    let (sender, receiver) = mpsc::channel(4);
    std::thread::spawn(move || {
        crate::turns::shorten();
        let mut buffer = vec![0; proto::MAX_DATA];
        loop {
            let count = match input.read(&mut buffer) {
                Ok(count) => count,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                    if wait_for(&input, nix::poll::PollFlags::POLLIN).is_err() {
                        return;
                    }
                    continue;
                }
                Err(_) => 0,
            };
            if sender.blocking_send(buffer[..count].to_vec()).is_err() || count == 0 {
                return;
            }
        }
    });
    Ok(receiver)
}

/// What the user or the system asked of the client itself.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Asked {
    Close,
    Detach,
    Signal(i32),
}

enum Outcome {
    Exit(Exit),
    Asked(Asked),
    /// The session goes on with another client.
    Bye(String),
    Lost(String),
}

struct Session {
    id: String,
    action: Action,
    env: BTreeMap<String, String>,
    tty: Option<Tty>,
    view: bool,
    /// Whether the session is meant to outlast this client.
    kept: bool,
    name: Option<String>,
    raw: Option<Raw>,
    escapes: Escapes,
    escape: Option<u8>,
    reader: Option<mpsc::Receiver<Vec<u8>>>,
    input: Input,
    /// How much of the input this connection has carried.
    sent: u64,
    end_sent: bool,
    outputs: [Writer; 2],
    progress: Arc<Notify>,
    modes: Arc<Mutex<Modes>>,
    signals: Signals,
    retry: Retry,
    /// Whether the user was told that the connection is down.
    away: bool,
}

impl Session {
    async fn new(client: &Client<'_>) -> Result<Self> {
        let call = client.call;
        let attaching = matches!(call.mode, Mode::Attach { .. }) || call.session.is_some();
        let terminal = terminal::stdin_is_terminal() && !call.background;
        let wants_tty = match call.tty {
            TtyWish::Never => false,
            TtyWish::Forced => true,
            TtyWish::Wanted if !terminal => {
                (client.report)(
                    "no terminal is used, because standard input is not one (-tt insists)".into(),
                );
                false
            }
            TtyWish::Wanted => true,
            TtyWish::Auto => attaching || (terminal && matches!(call.run, Run::Login)),
        };
        let tty = wants_tty.then(|| {
            let term = std::env::var("TERM")
                .ok()
                .filter(|term| !term.is_empty())
                .unwrap_or_else(|| "dumb".into());
            Tty {
                terminfo: terminfo::local(&term),
                term,
                size: terminal::size().unwrap_or(Size {
                    rows: 24,
                    cols: 80,
                    width: 0,
                    height: 0,
                }),
            }
        });
        let mut id = [0u8; 16];
        File::open("/dev/urandom")?.read_exact(&mut id)?;
        let id: String = id.iter().map(|byte| format!("{byte:02x}")).collect();
        let (action, view) = match &call.mode {
            Mode::Attach { name, view } => (
                Action::Attach {
                    name: name.clone(),
                    view: *view,
                    resume: None,
                },
                *view,
            ),
            _ => (
                Action::Start {
                    id: id.clone(),
                    name: call.session.clone(),
                    run: call.run.clone(),
                },
                false,
            ),
        };
        let progress = Arc::new(Notify::new());
        let modes = Arc::new(Mutex::new(Modes::default()));
        let outputs = [
            Writer::start(
                io::stdout(),
                progress.clone(),
                tty.is_some().then(|| modes.clone()),
            )?,
            Writer::start(io::stderr(), progress.clone(), None)?,
        ];
        let escape = call.escape.filter(|_| tty.is_some() && terminal);
        Ok(Self {
            id,
            action,
            env: environment(call),
            tty,
            view,
            kept: attaching,
            name: None,
            raw: None,
            escapes: Escapes::new(escape),
            escape,
            reader: None,
            input: Input {
                ended: call.no_input,
                ..Default::default()
            },
            sent: 0,
            end_sent: false,
            outputs,
            progress,
            modes,
            signals: Signals::new()?,
            retry: Retry::default(),
            away: false,
        })
    }

    fn window(&self) -> u64 {
        if self.tty.is_some() {
            proto::TTY_WINDOW
        } else {
            proto::PIPE_WINDOW
        }
    }

    fn say(&self, text: &str) {
        self.outputs[0].send(Out::Say(text.as_bytes().to_vec()));
    }

    /// Show the connection's state: at the top of a full-screen program, or else on a line.
    fn status(&self, client: &Client<'_>, text: &str) {
        if client.call.quiet {
            return;
        }
        if self.raw.is_none() {
            (client.report)(text.to_owned());
        } else if self.modes.lock().unwrap().full_screen() {
            self.say(&format!(
                "\x1b7\x1b[1;1H\x1b[7m xsh: {text} \x1b[m\x1b[K\x1b8"
            ));
        } else {
            self.say(&format!("\r\n\x1b[7m xsh: {text} \x1b[m\r\n"));
        }
    }

    async fn run(mut self, client: &Client<'_>, mut linked: Linked) -> Result<i32> {
        let host = client.call.host.as_str();
        let outcome = loop {
            let outcome = self.connected(client, &linked).await?;
            let Outcome::Lost(reason) = outcome else {
                break outcome;
            };
            client.current.send_replace(None);
            ensure!(!fatal(&reason), "{reason}");
            match self.reconnect(client, &reason).await? {
                Ok(again) => {
                    // The old endpoint has nobody to say goodbye to, so do not wait for it.
                    let old = std::mem::replace(&mut linked, again);
                    tokio::spawn(old.close());
                }
                Err(asked) => break Outcome::Asked(asked),
            }
        };
        let reset = {
            let modes = self.modes.lock().unwrap();
            modes.leave()
        };
        if self.raw.is_some() && !matches!(outcome, Outcome::Exit(_)) {
            self.say(&reset);
            self.say("\r\n");
        }
        for output in &mut self.outputs {
            output.finish(&self.progress).await;
        }
        self.raw = None;
        let quiet = client.call.quiet;
        let code = match outcome {
            Outcome::Exit(Exit::Code(code)) => code,
            Outcome::Exit(Exit::Signal { number, name }) => {
                // These two ended it as intended: by the user, or by the reader of a pipe.
                if !quiet && ![libc::SIGINT, libc::SIGPIPE].contains(&number) {
                    eprintln!("xsh: {host}: the command was killed by {name}");
                }
                128 + number
            }
            Outcome::Bye(reason) => {
                if !quiet {
                    eprintln!("xsh: {host}: {reason}");
                }
                0
            }
            Outcome::Asked(Asked::Detach) => {
                if !quiet && !self.view {
                    let name = self.name.as_deref().unwrap_or_default();
                    eprintln!("xsh: detached. Return with: xsh {host} --attach {name}");
                }
                0
            }
            Outcome::Asked(Asked::Close) => {
                if !quiet {
                    eprintln!("xsh: {host}: closed");
                }
                FAILED
            }
            Outcome::Asked(Asked::Signal(number)) => 128 + number,
            Outcome::Lost(_) => unreachable!("a lost connection is retried"),
        };
        linked.close().await;
        Ok(code)
    }

    /// Dial until the peer answers, the user gives up, or the far side will have.
    async fn reconnect(
        &mut self,
        client: &Client<'_>,
        reason: &str,
    ) -> Result<std::result::Result<Linked, Asked>> {
        let give_up = if self.escape.is_some() {
            ", ~. gives up"
        } else {
            ""
        };
        if !std::mem::replace(&mut self.away, true) {
            self.status(
                client,
                &format!(
                    "lost the connection to {} ({reason}), reconnecting{give_up}",
                    client.call.host
                ),
            );
        }
        let patience = if self.tty.is_some() {
            TTY_PATIENCE
        } else {
            COMMAND_PATIENCE
        };
        let deadline = Instant::now() + patience;
        let mut retry = std::mem::take(&mut self.retry);
        let dial = async {
            loop {
                retry.wait().await;
                match client.link().await {
                    Ok(linked) => return Ok(linked),
                    Err(error) if ended(&error) => return Err(error),
                    Err(error) if Instant::now() >= deadline => return Err(error),
                    Err(_) => {}
                }
            }
        };
        let result = tokio::select! {
            linked = dial => Ok(linked?),
            asked = self.offline() => Err(asked),
        };
        self.retry = retry;
        Ok(result)
    }

    /// Without a connection, typed input is kept and only requests to xsh itself are followed.
    async fn offline(&mut self) -> Asked {
        loop {
            let room = self.room();
            tokio::select! {
                received = self.signals.next() => if let Some(number) = received.number() {
                    return Asked::Signal(number);
                },
                chunk = next_chunk(&mut self.reader), if room => {
                    if let Some(asked) = self.typed(chunk) {
                        return asked;
                    }
                }
            }
        }
    }

    fn room(&self) -> bool {
        !self.input.ended && (self.input.data.len() as u64) < self.window()
    }

    /// Take one chunk of standard input.
    fn typed(&mut self, chunk: Option<Vec<u8>>) -> Option<Asked> {
        let Some(chunk) = chunk.filter(|chunk| !chunk.is_empty()) else {
            self.input.ended = true;
            return None;
        };
        for typed in self.escapes.feed(&chunk) {
            match typed {
                Typed::Data(data) if self.view => {
                    // A viewer types to nobody. Ctrl-C leaves.
                    if data.contains(&3) {
                        return Some(Asked::Detach);
                    }
                }
                Typed::Data(data) => self.input.data.extend(data),
                Typed::Close if self.view => return Some(Asked::Detach),
                Typed::Close => return Some(Asked::Close),
                Typed::Detach => return Some(Asked::Detach),
                Typed::Help => self.say(&terminal::help(self.escape.unwrap_or(b'~'))),
                Typed::Suspend => {
                    self.raw = None;
                    let _ = nix::sys::signal::raise(nix::sys::signal::Signal::SIGTSTP);
                    self.raw = Raw::enable().ok();
                }
            }
        }
        None
    }

    fn request(&self, client: &Client<'_>) -> Open {
        let (action, env) = match &self.name {
            Some(name) => (
                Action::Attach {
                    name: Some(name.clone()),
                    view: self.view,
                    resume: Some(Resume {
                        id: self.id.clone(),
                        output: [self.outputs[0].received, self.outputs[1].received],
                    }),
                },
                BTreeMap::new(),
            ),
            None => (self.action.clone(), self.env.clone()),
        };
        Open {
            action,
            user: client.call.user.clone(),
            env,
            tty: self.tty.as_ref().map(|tty| Tty {
                size: terminal::size().unwrap_or(tty.size),
                ..tty.clone()
            }),
        }
    }

    /// Use one connection until the session ends or the connection does.
    async fn connected(&mut self, client: &Client<'_>, linked: &Linked) -> Result<Outcome> {
        let connection = &linked.dialed.connection;
        let resuming = self.name.is_some();
        let request = self.request(client);
        let stream = tokio::select! {
            error = connection.watch_active() => return Ok(Outcome::Lost(error.to_string())),
            stream = client.open(linked, &request) => stream,
        };
        let stream = match stream {
            Ok(stream) => stream,
            // Nothing was started yet, or the session is known to exist.
            Err(error) if !error.is::<ServiceRefusal>() && resuming => {
                return Ok(Outcome::Lost(format!("{error:#}")));
            }
            Err(error) => return Err(error),
        };
        let (mut reader, mut writer) = split(stream);
        let (frames, mut incoming) = mpsc::channel(16);
        let reading = tokio::spawn(async move {
            loop {
                let frame = proto::read(&mut reader).await;
                let last = !matches!(frame, Ok(Some(_)));
                if frames.send(frame).await.is_err() || last {
                    return;
                }
            }
        });
        let result = tokio::select! {
            biased;
            result = self.exchange(client, resuming, &mut incoming, &mut writer) => result,
            error = connection.watch_active() => Ok(Outcome::Lost(error.to_string())),
        };
        if let Ok(outcome) = &result
            && !matches!(outcome, Outcome::Lost(_))
        {
            let kind = match outcome {
                Outcome::Exit(_) | Outcome::Asked(Asked::Close) => proto::CLOSE,
                // A closed terminal window ends a plain login as it does with ssh.
                Outcome::Asked(Asked::Signal(libc::SIGHUP)) if !self.kept => proto::CLOSE,
                _ => proto::DETACH,
            };
            let goodbye = async {
                proto::write(&mut writer, kind, &[]).await?;
                writer.shutdown().await?;
                // The far side closes once it has read that.
                while let Some(Ok(Some(_))) = incoming.recv().await {}
                Ok::<_, io::Error>(())
            };
            let _ = timeout(Duration::from_secs(2), goodbye).await;
        }
        reading.abort();
        result
    }

    async fn exchange(
        &mut self,
        client: &Client<'_>,
        resuming: bool,
        incoming: &mut mpsc::Receiver<Result<Option<Frame>>>,
        writer: &mut (impl AsyncWrite + Unpin),
    ) -> Result<Outcome> {
        let first = loop {
            tokio::select! {
                frame = incoming.recv() => break frame,
                received = self.signals.next() => if let Some(number) = received.number() {
                    return Ok(Outcome::Asked(Asked::Signal(number)));
                },
            }
        };
        let frame = match first {
            Some(Ok(Some(frame))) => frame,
            _ => return Ok(Outcome::Lost("the connection closed".into())),
        };
        match frame.kind {
            proto::ATTACHED => self.attached(client, resuming, &frame.json()?)?,
            proto::ERROR => bail!(frame.text()),
            _ => bail!("unexpected answer from the far side"),
        }
        if resuming && self.modes.lock().unwrap().full_screen() {
            // The status covered the first line. Only a new size makes every program draw again.
            if let Some(size) = terminal::size().filter(|size| size.rows > 2) {
                let smaller = Size {
                    rows: size.rows - 1,
                    ..size
                };
                proto::write_json(writer, proto::RESIZE, &smaller).await?;
                sleep(Duration::from_millis(80)).await;
                proto::write_json(writer, proto::RESIZE, &size).await?;
            }
        }
        let progress = self.progress.clone();
        let mut ack_at = None::<Instant>;
        loop {
            if let Err(error) = self.send_input(writer).await {
                return Ok(Outcome::Lost(error.to_string()));
            }
            let room = self.room();
            let ack = async {
                match ack_at {
                    Some(time) => sleep_until(time).await,
                    None => std::future::pending().await,
                }
            };
            let wrote = tokio::select! {
                frame = incoming.recv() => {
                    match frame {
                        Some(Ok(Some(frame))) => {
                            if let Some(outcome) = self.received(client, &frame)? {
                                return Ok(outcome);
                            }
                        }
                        Some(Err(error)) => return Ok(Outcome::Lost(error.to_string())),
                        _ => return Ok(Outcome::Lost("the connection closed".into())),
                    }
                    Ok(())
                }
                chunk = next_chunk(&mut self.reader), if room => {
                    if let Some(asked) = self.typed(chunk) {
                        // What was typed before the escape still counts.
                        let _ = self.send_input(writer).await;
                        return Ok(Outcome::Asked(asked));
                    }
                    Ok(())
                }
                () = progress.notified() => {
                    ack_at.get_or_insert_with(|| Instant::now() + ACK_DELAY);
                    self.acknowledge(writer, self.window() / 8).await
                }
                () = ack => {
                    ack_at = None;
                    self.acknowledge(writer, 1).await
                }
                received = self.signals.next() => match (received, &self.tty) {
                    (Received::Resize, Some(_)) => match terminal::size() {
                        Some(size) if !self.view => {
                            proto::write_json(writer, proto::RESIZE, &size).await
                        }
                        _ => Ok(()),
                    },
                    (Received::Resize, None) => Ok(()),
                    (received, None) => {
                        proto::write(writer, proto::SIGNAL, &[received.name().as_bytes()]).await
                    }
                    (received, Some(_)) => {
                        let number = received.number().expect("only a resize has none");
                        return Ok(Outcome::Asked(Asked::Signal(number)));
                    }
                },
            };
            if let Err(error) = wrote {
                return Ok(Outcome::Lost(error.to_string()));
            }
        }
    }

    fn attached(&mut self, client: &Client<'_>, resuming: bool, attached: &Attached) -> Result<()> {
        self.id = attached.id.clone();
        if resuming {
            self.input.confirm(attached.input);
            self.retry = Retry::default();
            self.away = false;
            self.status(client, "reconnected");
        } else {
            self.name = Some(attached.name.clone());
            for (output, offset) in self.outputs.iter_mut().zip(attached.output) {
                output.start_at(offset);
            }
            self.input.base = attached.input;
            if client.call.verbose {
                (client.report)(format!(
                    "{} session {}",
                    if attached.existing {
                        "attached to"
                    } else {
                        "started"
                    },
                    attached.name
                ));
            }
            if attached.tty && self.tty.is_some() && self.escape_source() {
                self.raw = Some(Raw::enable().context("set the terminal to raw mode")?);
                self.modes.lock().unwrap().feed(attached.modes.as_bytes());
                self.say(&attached.modes);
            }
            if !self.input.ended {
                self.reader = Some(read_input()?);
            }
            in_background(client.call);
        }
        self.sent = self.input.base;
        self.end_sent = false;
        Ok(())
    }

    /// Whether standard input is the terminal this session is shown on.
    fn escape_source(&self) -> bool {
        terminal::stdin_is_terminal() && !self.input.ended
    }

    async fn send_input(&mut self, writer: &mut (impl AsyncWrite + Unpin)) -> io::Result<()> {
        if self.view {
            return Ok(());
        }
        while self.sent < self.input.end() {
            let from = (self.sent - self.input.base) as usize;
            let count = proto::MAX_DATA.min(self.input.data.len() - from);
            let data: Vec<u8> = self.input.data.range(from..from + count).copied().collect();
            proto::write(writer, proto::INPUT, &[&self.sent.to_be_bytes(), &data]).await?;
            self.sent += count as u64;
        }
        if self.input.ended && !self.end_sent {
            proto::write(writer, proto::INPUT_END, &[&self.sent.to_be_bytes()]).await?;
            self.end_sent = true;
        }
        Ok(())
    }

    fn received(&mut self, client: &Client<'_>, frame: &Frame) -> Result<Option<Outcome>> {
        match frame.kind {
            proto::OUTPUT => {
                let (index, offset, data) = frame.output()?;
                let output = &mut self.outputs[index];
                ensure!(offset == output.received, "output is missing");
                output.received += data.len() as u64;
                output.send(Out::Data(data.to_vec()));
            }
            proto::LOST => {
                let (index, count, _) = frame.output()?;
                self.outputs[index].received += count;
                self.outputs[index].send(Out::Skip(count));
                self.status(client, &format!("{count} bytes of output were not kept"));
            }
            proto::INPUT_ACK => self.input.confirm(frame.input()?.0),
            proto::EXIT => return Ok(Some(Outcome::Exit(frame.json()?))),
            proto::BYE => return Ok(Some(Outcome::Bye(frame.text()))),
            proto::ERROR => bail!(frame.text()),
            _ => {}
        }
        Ok(None)
    }

    async fn acknowledge(
        &mut self,
        writer: &mut (impl AsyncWrite + Unpin),
        threshold: u64,
    ) -> io::Result<()> {
        if self.view {
            return Ok(());
        }
        for (index, output) in self.outputs.iter_mut().enumerate() {
            let written = output.written.load(SeqCst);
            if written - output.acked >= threshold {
                output.acked = written;
                proto::write_output(writer, proto::ACK, index, written, b"").await?;
            }
            if output.failed.load(SeqCst) && !output.closed {
                output.closed = true;
                proto::write_output(writer, proto::CLOSE_OUTPUT, index, 0, b"").await?;
            }
        }
        Ok(())
    }
}

async fn next_chunk(reader: &mut Option<mpsc::Receiver<Vec<u8>>>) -> Option<Vec<u8>> {
    match reader {
        Some(reader) => reader.recv().await,
        None => std::future::pending().await,
    }
}

/// The variables the far side accepts, as they are here.
fn environment(call: &Invocation) -> BTreeMap<String, String> {
    let wanted = |name: &str| {
        (proto::env_allowed(name) && name != "GIT_PROTOCOL")
            || call.send_env.iter().any(|sent| sent == name)
    };
    std::env::vars_os()
        .filter_map(|(name, value)| Some((name.into_string().ok()?, value.into_string().ok()?)))
        .filter(|(name, _)| wanted(name))
        .chain(call.set_env.iter().cloned())
        .filter(|(name, _)| proto::env_allowed(name))
        .collect()
}
