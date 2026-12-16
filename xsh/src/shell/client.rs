//! `xsh HOST`: the local terminal or pipes, and a session that is found again after the
//! connection is lost.

use std::cell::Cell;
use std::collections::{BTreeMap, VecDeque};
use std::ffi::OsString;
use std::fs::File;
use std::io::{self, IsTerminal, Read, Write};
use std::os::fd::AsFd;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::SeqCst};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};
use tokio::io::{AsyncWrite, AsyncWriteExt, split};
use tokio::signal::unix::{Signal, SignalKind, signal};
use tokio::sync::{Notify, mpsc, oneshot, watch};
use tokio::time::{Instant, sleep, sleep_until, timeout};
use x_link::{ConnectionInfo, Request, ServiceRefusal, fingerprint};

use super::args::{self, Invocation, Mode, TtyWish};
use super::proto::{self, Action, Attached, Exit, Frame, Info, Open, Resume, Size, Spare, Tty};
use super::stdio::{self, Quick, Slow};
use super::terminal::{self, Escapes, Modes, Raw, Typed};
use super::terminfo;
use crate::bulk::{self, BULK, Duplex, Lane, Line};
use crate::client_peer::{ClientPeer, Dialed};
use crate::flow::new_id;
use crate::forward::{self, Far, Report};
use crate::peers::now;
use crate::rest;
use crate::settings::{Paths, Settings};
use crate::shared::{self, Ask};

/// As ssh: xsh itself failed, rather than the command it ran.
const FAILED: i32 = 255;
/// How long to look for a lost peer. The far side keeps a terminal for a day by default and a
/// command for ten minutes.
const TTY_PATIENCE: Duration = Duration::from_secs(24 * 3600);
const COMMAND_PATIENCE: Duration = Duration::from_secs(600);
/// How long to look for a connection after a lane broke, before the user is told.
const RETURN: Duration = Duration::from_secs(5);
/// How long a reader may take for the output of a session that failed.
const LAST_OUTPUT: Duration = Duration::from_secs(1);
const ACK_DELAY: Duration = Duration::from_millis(100);
/// Keys typed where the far terminal hides them go on this clock, as with ssh.
const TICK: Duration = Duration::from_millis(20);
const BACKGROUND: &str = "XSH_IN_BACKGROUND";

pub(crate) fn main(words: Vec<OsString>) -> i32 {
    let began = Instant::now();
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
        runtime().map_err(Into::into).and_then(|runtime| {
            let result = runtime.block_on(run(&call, began));
            // The process ends now. Do not wait for threads that have nothing left to do.
            std::mem::forget(runtime);
            result
        })
    };
    terminal::restore();
    result.unwrap_or_else(|error| {
        if !call.quiet {
            eprintln!("xsh: {}: {error:#}", call.host);
        }
        FAILED
    })
}

/// One thread for everything: each hand-over between two waits for a processor on a busy machine.
fn runtime() -> io::Result<tokio::runtime::Runtime> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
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
    current: watch::Sender<Option<Far>>,
    /// The number of the connection for `-W`, unless the peer only knows the plain form.
    id: Option<String>,
    /// When the program began, until its first connection has reported that.
    began: Cell<Option<Instant>>,
}

/// Where the time went until a connection was there.
fn phases(started: Instant, began: Option<Instant>, info: &ConnectionInfo) -> String {
    let Some(dialed) = info.dialed else {
        return String::new();
    };
    let before = began.map_or_else(String::new, |began| {
        format!("{:.1?} before that, ", started - began)
    });
    // An address from hosts.toml that did not answer comes before the socket that was used.
    format!(
        " ({before}socket after {:.1?}, first packet after {:.1?})",
        dialed.bound - started.into_std(),
        dialed.first_packet - started.into_std(),
    )
}

enum Linked {
    /// A connection of this client's own.
    Dialed {
        dialed: Box<Dialed>,
        _forwards: forward::Held,
    },
    /// One stream of a connection that the local daemon keeps, and the bytes that went with the
    /// request for it.
    Shared(Option<Box<dyn Duplex>>, Vec<u8>),
}

impl Linked {
    async fn close(self) {
        if let Self::Dialed { dialed, .. } = self {
            let _ = timeout(Duration::from_secs(1), dialed.link.close()).await;
        }
    }

    fn own(&self) -> Option<&Dialed> {
        match self {
            Self::Dialed { dialed, .. } => Some(dialed),
            Self::Shared(..) => None,
        }
    }

    /// Completes when the connection is lost. A shared one says so in its stream.
    fn lost(&self) -> impl Future<Output = io::Error> + use<> {
        let connection = self.own().map(|dialed| dialed.connection.clone());
        async move {
            match connection {
                Some(connection) => connection.watch_active().await,
                None => std::future::pending().await,
            }
        }
    }

    /// Open the one stream that this link is for, with `first` sent right behind the request.
    async fn stream(
        &mut self,
        request: &Request,
        priority: i32,
        first: &[u8],
    ) -> Result<Box<dyn Duplex>> {
        match self {
            Self::Dialed { dialed, .. } => {
                let stream = dialed.connection.open_with(request, first).await?;
                stream.prioritize(priority);
                Ok(Box::new(stream))
            }
            Self::Shared(stream, sent) => {
                let mut stream = stream.take().context("the shared stream is used")?;
                if sent.is_empty() {
                    stream.write_all(first).await?;
                } else {
                    ensure!(
                        sent == first,
                        "the shared stream was asked for something else"
                    );
                }
                Ok(stream)
            }
        }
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

async fn run(call: &Invocation, began: Instant) -> Result<i32> {
    let paths = Paths::new()?;
    let peer = find(&paths, call)?;
    let quiet = call.quiet;
    let mut client = Client {
        call,
        peer,
        report: Arc::new(move |message| {
            if !quiet {
                // The terminal may be in raw mode.
                let _ = write!(io::stderr(), "xsh: {message}\r\n");
            }
        }),
        current: watch::Sender::new(None),
        id: Some(new_id()?),
        began: Cell::new(Some(began)),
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
    if let Mode::Connect(_) = &call.mode {
        return match client.connect_pipe().await {
            Err(error) if forward::too_old(&error) => {
                client.id = None;
                client.connect_pipe().await
            }
            result => result,
        };
    }
    match &call.mode {
        Mode::Sessions => {
            let list = Open {
                action: Action::List,
                user: call.user.clone(),
                env: BTreeMap::new(),
                tty: None,
            };
            let opening = opening(&list)?;
            let linked = client.link(&opening).await?;
            client.sessions(linked, &opening).await
        }
        Mode::Nothing => {
            let linked = client.link(&[]).await?;
            client.hold(linked).await
        }
        Mode::Run | Mode::Attach { .. } => {
            let plan = Plan::new(&client)?;
            let opening = opening(&plan.open(&client))?;
            let linked = client.link(&opening).await?;
            let session = Session::new(&client, plan, opening).await?;
            session.run(&client, linked).await
        }
        Mode::Connect(_) | Mode::Settings => unreachable!("handled before"),
    }
}

impl Client<'_> {
    fn forwards_matter(&self) -> bool {
        self.call.forwards_required || self.call.mode == Mode::Nothing
    }

    /// What this client wants of a connection, if that is one stream.
    ///
    /// Forwards have a connection of their own: they carry many streams, in both directions, and
    /// nobody waits for them to begin.
    fn request(&self) -> Option<(Request, i32)> {
        match &self.call.mode {
            _ if !self.call.forwards.is_empty() => None,
            Mode::Nothing | Mode::Settings => None,
            Mode::Connect(target) => Some((target.request(self.id.as_deref()), 0)),
            Mode::Run | Mode::Attach { .. } | Mode::Sessions => {
                let tty = self.call.wants_tty(terminal::stdin_is_terminal());
                Some((shell_request(), priority(tty)))
            }
        }
    }

    /// A stream of the connection that the local daemon keeps, if there is one. `first` goes with
    /// the request for it.
    async fn share(&self, first: &[u8]) -> Result<Option<Linked>> {
        let Some((request, priority)) = self.request().filter(|_| !self.call.alone) else {
            return Ok(None);
        };
        let started = Instant::now();
        let ask = Ask {
            host: self.peer.name.clone(),
            way: self.peer.way(),
            request,
            priority,
            first: 0,
        };
        let verbose = self.call.verbose;
        match shared::open(self.peer.paths, ask, first).await? {
            Ok((stream, about)) => {
                if verbose {
                    (self.report)(format!(
                        "{} {} over xsh, {}, RTT {:?}, {}{}, {} the local daemon in {:?}",
                        self.call.host,
                        fingerprint(self.peer.peer.key),
                        about.path,
                        Duration::from_micros(about.rtt_us.unwrap_or_default()),
                        about.key_exchange,
                        if about.cipher.is_empty() {
                            String::new()
                        } else {
                            format!(", {}", about.cipher)
                        },
                        if about.kept {
                            "connection kept by"
                        } else {
                            "connected by"
                        },
                        started.elapsed(),
                    ));
                }
                Ok(Some(Linked::Shared(Some(Box::new(stream)), first.to_vec())))
            }
            Err(reason) => {
                if verbose {
                    (self.report)(format!("connecting without a daemon: {reason}"));
                }
                Ok(None)
            }
        }
    }

    fn far(&self, own: Option<&Dialed>) -> Far {
        Far {
            line: Line::new(&self.peer, own),
            plain: self.id.is_none(),
            note: self.call.verbose.then(|| self.report.clone()),
        }
    }

    /// `-W`.
    async fn connect_pipe(&self) -> Result<i32> {
        let mut linked = self.link(&[]).await?;
        let Mode::Connect(target) = &self.call.mode else {
            unreachable!("only called for this mode");
        };
        let request = target.request(self.id.as_deref());
        let stream = linked.stream(&request, 0, &[]).await?;
        match &self.id {
            Some(id) => forward::pipe(&self.far(linked.own()), id, stream).await?,
            None => forward::plain_pipe(stream).await?,
        }
        linked.close().await;
        Ok(0)
    }

    /// A connection, or a stream of one. A stream of the local daemon's starts with `first`, the
    /// bytes that the next call of `Linked::stream` must give.
    async fn link(&self, first: &[u8]) -> Result<Linked> {
        match self.call.connect_timeout {
            Some(limit) => timeout(limit, self.connect(first))
                .await
                .context("timed out")?,
            None => self.connect(first).await,
        }
    }

    async fn connect(&self, first: &[u8]) -> Result<Linked> {
        if let Some(linked) = self.share(first).await? {
            return Ok(linked);
        }
        self.dial().await
    }

    async fn dial(&self) -> Result<Linked> {
        let started = Instant::now();
        let dialed = self.peer.dial(self.call.lan_only, false).await?;
        let info = dialed.connection.info();
        if self.call.verbose {
            (self.report)(format!(
                "{} {} over xsh, {}, RTT {:?}, {}, {}, connected in {:.1?}{}",
                self.call.host,
                fingerprint(info.peer),
                info.path,
                info.rtt.unwrap_or_default(),
                info.key_exchange,
                info.cipher,
                started.elapsed(),
                phases(started, self.began.take(), &info),
            ));
        }
        let mut far = self.far(Some(&dialed));
        let prepared = forward::prepare(
            &self.call.forwards,
            &dialed.connection,
            &mut far,
            &self.report,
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
        self.current.send_replace(Some(far));
        Ok(Linked::Dialed {
            dialed: Box::new(dialed),
            _forwards: forwards,
        })
    }

    /// A shell stream, with its first frame sent. `opening` makes it.
    async fn open(
        &self,
        linked: &mut Linked,
        opening: &[u8],
        tty: bool,
    ) -> Result<Box<dyn Duplex>> {
        let stream = linked
            .stream(&shell_request(), priority(tty), opening)
            .await
            .map_err(|error| match error.downcast::<ServiceRefusal>() {
                Ok(refusal) if refusal.0 == "unknown service" => {
                    anyhow::Error::new(refusal).context("its xshd is too old to open a shell")
                }
                Ok(refusal) => refusal.into(),
                Err(error) => error,
            })?;
        Ok(stream)
    }

    async fn sessions(&self, mut linked: Linked, opening: &[u8]) -> Result<i32> {
        let mut stream = self.open(&mut linked, opening, false).await?;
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
                error = linked.lost() => error,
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
                    result = self.link(&[]) => match result {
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

fn shell_request() -> Request {
    Request {
        service: proto::SERVICE.into(),
        version: proto::VERSION,
        args: Default::default(),
    }
}

/// The frame that opens a shell stream.
fn opening(open: &Open) -> Result<Vec<u8>> {
    Ok(proto::frame(proto::OPEN, &[&serde_json::to_vec(open)?])?)
}

fn priority(tty: bool) -> i32 {
    if tty { proto::TTY_PRIORITY } else { 0 }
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
/// Why writing failed. The other direction often knows better.
async fn cause(incoming: &mut mpsc::Receiver<Result<Option<Frame>>>, error: io::Error) -> String {
    let told = async {
        loop {
            match incoming.recv().await {
                Some(Ok(Some(_))) => {}
                Some(Err(told)) => return Some(told.to_string()),
                _ => return None,
            }
        }
    };
    let told = timeout(Duration::from_millis(500), told).await;
    told.ok().flatten().unwrap_or_else(|| error.to_string())
}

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
    /// How much the far side has passed on, which the window counts from.
    allowed: u64,
    ended: bool,
}

impl Input {
    fn end(&self) -> u64 {
        self.base + self.data.len() as u64
    }

    fn confirm(&mut self, offset: u64) {
        self.allowed = self.allowed.max(offset);
        let count = offset.saturating_sub(self.base) as usize;
        let count = count.min(self.data.len());
        self.data.drain(..count);
        self.base += count as u64;
    }
}

enum Out {
    /// A frame's body, from this position.
    Data(Vec<u8>, usize),
    /// Output that was lost on the way. Count it and go on.
    Skip(u64),
    /// Something xsh says, which is no part of the session's output.
    Say(Vec<u8>),
}

impl Out {
    fn data(&self) -> &[u8] {
        match self {
            Self::Data(body, from) => &body[*from..],
            Self::Skip(_) => &[],
            Self::Say(data) => data,
        }
    }

    /// Bytes of the session's output that this stands for.
    fn length(&self) -> u64 {
        match self {
            Self::Data(..) => self.data().len() as u64,
            Self::Skip(length) => *length,
            Self::Say(_) => 0,
        }
    }
}

/// Writes one output beside everything else, so that a slow reader of it never holds up the input.
struct Writer {
    queue: Option<mpsc::UnboundedSender<Out>>,
    written: Arc<AtomicU64>,
    failed: Arc<AtomicBool>,
    /// Closed once everything is written.
    done: oneshot::Receiver<()>,
    received: u64,
    acked: u64,
    closed: bool,
}

/// The other end of a [`Writer`]'s queue.
struct Output {
    file: File,
    work: mpsc::UnboundedReceiver<Out>,
    written: Arc<AtomicU64>,
    failed: Arc<AtomicBool>,
    progress: Arc<Notify>,
    modes: Option<Arc<Mutex<Modes>>>,
    spare: Spare,
    _finished: oneshot::Sender<()>,
}

impl Output {
    fn wrote(&self, item: Out, result: io::Result<()>) {
        if result.is_err() {
            self.failed.store(true, SeqCst);
        }
        if let (Some(modes), Out::Data(..)) = (&self.modes, &item) {
            modes.lock().unwrap().feed(item.data());
        }
        self.written.fetch_add(item.length(), SeqCst);
        self.progress.notify_one();
        if let Out::Data(body, _) = item {
            self.spare.give(body);
        }
    }

    /// On this thread, for as long as the file allows that.
    async fn run(mut self, quick: Quick) {
        while let Some(item) = self.work.recv().await {
            let mut done = 0;
            let result = if self.failed.load(SeqCst) {
                Ok(())
            } else {
                match quick.write(item.data(), &mut done).await {
                    Ok(result) => result,
                    Err(Slow) => {
                        std::thread::spawn(move || self.run_in_thread(Some((item, done))));
                        return;
                    }
                }
            };
            self.wrote(item, result);
        }
    }

    /// `first` was written up to there.
    fn run_in_thread(mut self, mut first: Option<(Out, usize)>) {
        while let Some((item, done)) = first
            .take()
            .or_else(|| Some((self.work.blocking_recv()?, 0)))
        {
            let result = if self.failed.load(SeqCst) {
                Ok(())
            } else {
                stdio::write_all(&mut self.file, &item.data()[done..])
            };
            self.wrote(item, result);
        }
    }
}

impl Writer {
    fn start(
        output: impl AsFd,
        progress: Arc<Notify>,
        modes: Option<Arc<Mutex<Modes>>>,
        spare: &Spare,
    ) -> io::Result<Self> {
        let (queue, work) = mpsc::unbounded_channel();
        let written = Arc::new(AtomicU64::new(0));
        let failed = Arc::new(AtomicBool::new(false));
        let (finished, done) = oneshot::channel::<()>();
        let file = File::from(output.as_fd().try_clone_to_owned()?);
        let output = Output {
            file,
            work,
            written: written.clone(),
            failed: failed.clone(),
            progress,
            modes,
            spare: spare.clone(),
            _finished: finished,
        };
        if output.file.is_terminal() {
            std::thread::spawn(move || output.run_in_thread(None));
        } else {
            let quick = Quick::new(&output.file)?;
            tokio::spawn(output.run(quick));
        }
        Ok(Self {
            queue: Some(queue),
            written,
            failed,
            done,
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
    async fn finish(&mut self) {
        self.queue = None;
        let _ = (&mut self.done).await;
    }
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
    /// The lane broke, which says nothing about the connection.
    LaneLost(String),
    /// The session goes on over this.
    Moved(Move),
}

enum Move {
    Lane(Box<Lane>),
    Own(Box<Linked>),
}

struct Session {
    id: String,
    action: Action,
    env: BTreeMap<String, String>,
    tty: Option<Tty>,
    view: bool,
    /// Whether the session is meant to outlast this client.
    kept: bool,
    /// The first frame of the next stream, which went with the request for it.
    opening: Option<Vec<u8>>,
    name: Option<String>,
    raw: Option<Raw>,
    escapes: Escapes,
    escape: Option<u8>,
    reader: Option<stdio::Input>,
    input: Input,
    /// How much of the input this connection has carried.
    sent: u64,
    end_sent: bool,
    outputs: [Writer; 2],
    /// For the frames of output.
    spare: Spare,
    /// Told when a large transfer is over.
    resting: Arc<Notify>,
    progress: Arc<Notify>,
    modes: Arc<Mutex<Modes>>,
    signals: Signals,
    retry: Retry,
    /// Whether the user was told that the connection is down.
    away: bool,
    /// Told once this connection has carried a lot.
    bulk: Arc<Notify>,
    /// Whether a signal was sent on. It may be under way, so the session stays on its connection.
    signalled: Arc<AtomicBool>,
    /// Bytes in both directions at which that is.
    limit: u64,
    /// The lane to use next.
    lane: Option<Box<Lane>>,
    /// How much to carry before looking for a lane. Doubled whenever one broke.
    patience: u64,
    /// Whether the peer, or the way to it, has no lanes.
    laneless: bool,
    /// Whether the pipes were made larger.
    grown: bool,
    /// Whether the far terminal hides what is typed, as at a password prompt.
    quiet: bool,
    /// While it runs, input goes out in frames of one size on each tick, with or without keys.
    clock: Option<Clock>,
}

struct Clock {
    next: Instant,
    /// The last frame, unless more keys come. Random, so that it does not tell when the last key was.
    until: Instant,
}

impl Clock {
    fn linger(now: Instant) -> Instant {
        use std::hash::{BuildHasher, RandomState};
        // Each one has new random keys.
        let random = RandomState::new().hash_one(now);
        now + Duration::from_millis(1000 + random % 1000)
    }
}

/// What a session asks for first. It is known before the connection, so that it can go with the
/// request for a stream.
struct Plan {
    id: String,
    action: Action,
    view: bool,
    env: BTreeMap<String, String>,
    tty: Option<Tty>,
    attaching: bool,
    terminal: bool,
}

impl Plan {
    fn new(client: &Client<'_>) -> Result<Self> {
        let call = client.call;
        let attaching = matches!(call.mode, Mode::Attach { .. }) || call.session.is_some();
        let terminal = terminal::stdin_is_terminal() && !call.background;
        if call.tty == TtyWish::Wanted && !terminal {
            (client.report)(
                "no terminal is used, because standard input is not one (-tt insists)".into(),
            );
        }
        let tty = call.wants_tty(terminal).then(|| {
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
        Ok(Self {
            id,
            action,
            view,
            env: environment(call),
            tty,
            attaching,
            terminal,
        })
    }

    fn open(&self, client: &Client<'_>) -> Open {
        open_for(
            client,
            self.action.clone(),
            self.env.clone(),
            self.tty.as_ref(),
        )
    }
}

/// The request to send. A terminal's size is taken when it is sent, as it may have changed.
fn open_for(
    client: &Client<'_>,
    action: Action,
    env: BTreeMap<String, String>,
    tty: Option<&Tty>,
) -> Open {
    Open {
        action,
        user: client.call.user.clone(),
        env,
        tty: tty.map(|tty| Tty {
            size: terminal::size().unwrap_or(tty.size),
            ..tty.clone()
        }),
    }
}

impl Session {
    /// `opening` is the first frame, which the link for it may have sent already.
    async fn new(client: &Client<'_>, plan: Plan, opening: Vec<u8>) -> Result<Self> {
        let call = client.call;
        let Plan {
            id,
            action,
            view,
            env,
            tty,
            attaching,
            terminal,
        } = plan;
        let progress = Arc::new(Notify::new());
        let modes = Arc::new(Mutex::new(Modes::default()));
        let spare = Spare::default();
        let resting = Arc::new(Notify::new());
        let told = resting.clone();
        tokio::spawn(rest::watch(move || told.notify_one()));
        let outputs = [
            Writer::start(
                io::stdout(),
                progress.clone(),
                tty.is_some().then(|| modes.clone()),
                &spare,
            )?,
            Writer::start(io::stderr(), progress.clone(), None, &spare)?,
        ];
        let escape = call.escape.filter(|_| tty.is_some() && terminal);
        Ok(Self {
            id,
            action,
            env,
            tty,
            view,
            kept: attaching,
            opening: Some(opening),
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
            spare,
            resting,
            progress,
            modes,
            signals: Signals::new()?,
            retry: Retry::default(),
            away: false,
            bulk: Arc::new(Notify::new()),
            signalled: Arc::new(AtomicBool::new(false)),
            limit: u64::MAX,
            lane: None,
            patience: BULK,
            laneless: false,
            grown: false,
            quiet: false,
            clock: None,
        })
    }

    /// Bytes of this session so far, in both directions.
    fn carried(&self) -> u64 {
        self.sent
            + self
                .outputs
                .iter()
                .map(|output| output.received)
                .sum::<u64>()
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

    /// Stay with the session over as many connections as it takes.
    async fn follow(&mut self, client: &Client<'_>, linked: &mut Linked) -> Result<Outcome> {
        loop {
            let reason = match self.connected(client, linked).await? {
                Outcome::Lost(reason) => reason,
                Outcome::Moved(Move::Lane(lane)) => {
                    self.lane = Some(lane);
                    continue;
                }
                Outcome::Moved(Move::Own(own)) => {
                    *linked = *own;
                    self.laneless = true;
                    continue;
                }
                Outcome::LaneLost(reason) => {
                    self.patience = self.patience.saturating_mul(2);
                    if client.call.verbose {
                        (client.report)(format!("lost the lane ({reason}), going back"));
                    }
                    match self.go_back(client, linked).await {
                        Ok(None) => continue,
                        Ok(Some(number)) => return Ok(Outcome::Asked(Asked::Signal(number))),
                        Err(error) => format!("{error:#}"),
                    }
                }
                outcome => return Ok(outcome),
            };
            client.current.send_replace(None);
            ensure!(!fatal(&reason), "{reason}");
            match self.reconnect(client, &reason).await? {
                Ok(again) => {
                    // The old endpoint has nobody to say goodbye to, so do not wait for it.
                    let old = std::mem::replace(linked, again);
                    tokio::spawn(old.close());
                }
                Err(asked) => return Ok(Outcome::Asked(asked)),
            }
        }
    }

    /// Returns once all output is written.
    async fn finish(&mut self) {
        for output in &mut self.outputs {
            output.finish().await;
        }
    }

    async fn run(mut self, client: &Client<'_>, mut linked: Linked) -> Result<i32> {
        let host = client.call.host.as_str();
        let outcome = match self.follow(client, &mut linked).await {
            Ok(outcome) => outcome,
            Err(error) => {
                // What came before that is shown before it.
                let _ = timeout(LAST_OUTPUT, self.finish()).await;
                return Err(error);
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
        self.finish().await;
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
            Outcome::Lost(_) | Outcome::LaneLost(_) | Outcome::Moved(_) => {
                unreachable!("the session goes on")
            }
        };
        linked.close().await;
        Ok(code)
    }

    /// Find a stream again after a lane broke. Returns a signal that came first.
    async fn go_back(&mut self, client: &Client<'_>, linked: &mut Linked) -> Result<Option<i32>> {
        if let Linked::Dialed { .. } = linked {
            return Ok(None);
        }
        let opening = self.opening(client)?;
        let again = {
            let again = timeout(RETURN, client.connect(&opening));
            tokio::pin!(again);
            loop {
                tokio::select! {
                    again = &mut again => break again,
                    received = self.signals.next() => if let Some(number) = received.number() {
                        return Ok(Some(number));
                    },
                }
            }
        };
        *linked = again.context("timed out")??;
        self.opening = Some(opening);
        Ok(None)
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
        let opening = self.opening(client)?;
        let dial = async {
            loop {
                retry.wait().await;
                match client.link(&opening).await {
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
        if result.is_ok() {
            self.opening = Some(opening);
        }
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
        !self.input.ended && self.input.end().saturating_sub(self.input.allowed) < self.window()
    }

    /// Take one chunk of standard input.
    fn typed(&mut self, chunk: Option<Vec<u8>>) -> Option<Asked> {
        let Some(chunk) = chunk.filter(|chunk| !chunk.is_empty()) else {
            self.input.ended = true;
            return None;
        };
        if self.escape.is_none() && !self.view {
            self.input.data.extend(&chunk);
            if let Some(reader) = &mut self.reader {
                reader.give_back(chunk);
            }
            return None;
        }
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

    /// The first frame of the next stream: a new session, or this one again.
    fn opening(&self, client: &Client<'_>) -> Result<Vec<u8>> {
        let (action, env) = match &self.name {
            Some(name) => (
                Action::Attach {
                    name: Some(name.clone()),
                    view: self.view,
                    resume: Some(Resume {
                        id: self.id.clone(),
                        output: [self.outputs[0].received, self.outputs[1].received],
                        acked: Some([self.outputs[0].acked, self.outputs[1].acked]),
                    }),
                },
                BTreeMap::new(),
            ),
            None => (self.action.clone(), self.env.clone()),
        };
        opening(&open_for(client, action, env, self.tty.as_ref()))
    }

    /// Use one connection until the session ends or the connection does.
    async fn connected(&mut self, client: &Client<'_>, linked: &mut Linked) -> Result<Outcome> {
        let resuming = self.name.is_some();
        let opening = match self.opening.take() {
            Some(opening) => opening,
            None => self.opening(client)?,
        };
        let lane = self.lane.take();
        let on_lane = lane.is_some();
        let lost = linked.lost();
        let tty = self.tty.is_some();
        let open = async {
            match lane {
                Some(mut lane) => {
                    lane.write_all(&opening).await?;
                    Ok(lane as Box<dyn Duplex>)
                }
                None => client.open(linked, &opening, tty).await,
            }
        };
        let stream = tokio::select! {
            error = lost => return Ok(Outcome::Lost(error.to_string())),
            stream = open => stream,
        };
        let stream = match stream {
            Ok(stream) => stream,
            // Nothing was started yet, or the session is known to exist.
            Err(error) if on_lane => return Ok(Outcome::LaneLost(format!("{error:#}"))),
            Err(error) if !error.is::<ServiceRefusal>() && resuming => {
                return Ok(Outcome::Lost(format!("{error:#}")));
            }
            Err(error) => return Err(error),
        };
        let (mut reader, mut writer) = split(stream);
        // What is written soon after it came is still in the processor's cache.
        let (frames, mut incoming) = mpsc::channel(1);
        let spare = self.spare.clone();
        let reading = tokio::spawn(async move {
            loop {
                let frame = proto::read_into(&mut reader, &spare).await;
                let last = !matches!(frame, Ok(Some(_)));
                if frames.send(frame).await.is_err() || last {
                    return;
                }
            }
        });
        let shared = linked.own().is_none();
        let line = Line::new(&client.peer, linked.own());
        let movable = self.tty.is_none() && !on_lane && (shared || !self.laneless);
        self.limit = if movable {
            self.carried().saturating_add(self.patience)
        } else {
            u64::MAX
        };
        self.bulk = Arc::new(Notify::new());
        let (bulk, signalled) = (self.bulk.clone(), self.signalled.clone());
        let moved = async {
            bulk.notified().await;
            let verbose = client.call.verbose;
            let found = match line.lane(shell_request()).await {
                Ok(lane) => {
                    if verbose {
                        (client.report)(format!("on to TCP {}, {}", lane.address, lane.cipher));
                    }
                    Some(Move::Lane(Box::new(lane)))
                }
                Err(error) => {
                    if verbose {
                        (client.report)(format!("no TCP lane: {error:#}"));
                    }
                    // Each byte over the local daemon's connection costs an extra copy.
                    let own = if shared {
                        client.dial().await.ok()
                    } else {
                        None
                    };
                    own.map(|own| Move::Own(Box::new(own)))
                }
            };
            match found {
                Some(found) if !signalled.load(SeqCst) => found,
                // This one still works.
                _ => std::future::pending().await,
            }
        };
        let result = tokio::select! {
            biased;
            result = self.exchange(client, resuming, &mut incoming, &mut writer) => match result {
                Ok(Outcome::Lost(reason)) if on_lane => Ok(Outcome::LaneLost(reason)),
                result => result,
            },
            error = linked.lost() => Ok(Outcome::Lost(error.to_string())),
            // What was under way is sent again, as after a lost connection.
            found = moved => Ok(Outcome::Moved(found)),
        };
        if let Ok(outcome) = &result
            && !matches!(
                outcome,
                Outcome::Lost(_) | Outcome::LaneLost(_) | Outcome::Moved(_)
            )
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
                if shared && !on_lane && matches!(outcome, Outcome::Exit(_)) {
                    // The local daemon has it, and takes it there.
                    return Ok(());
                }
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
        // A command that goes on gets its signals once this connection has it.
        let moving = resuming && self.tty.is_none() && !self.away;
        let first = loop {
            tokio::select! {
                frame = incoming.recv() => break frame,
                received = self.signals.next(), if !moving => if let Some(number) = received.number() {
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
        // A lane keeps what the kernel did not take at once, until it is written to or flushed.
        let mut unflushed = true;
        loop {
            let sent = self.sent;
            if let Err(error) = self.send_input(writer).await {
                return Ok(Outcome::Lost(cause(incoming, error).await));
            }
            if self.tty.is_none() && !self.grown && self.carried() >= BULK {
                self.grown = true;
                bulk::grow(&io::stdin());
                bulk::grow(&io::stdout());
            }
            if self.carried() >= self.limit {
                self.limit = u64::MAX;
                self.bulk.notify_one();
            }
            let room = self.room();
            let flushing = unflushed || self.sent != sent;
            unflushed = true;
            let ack = async {
                match ack_at {
                    Some(time) => sleep_until(time).await,
                    None => std::future::pending().await,
                }
            };
            let tick = async {
                match &self.clock {
                    Some(clock) => sleep_until(clock.next).await,
                    None => std::future::pending().await,
                }
            };
            let wrote = tokio::select! {
                frame = incoming.recv() => {
                    match frame {
                        Some(Ok(Some(frame))) => {
                            if let Some(outcome) = self.received(client, frame)? {
                                return Ok(outcome);
                            }
                            if self.tty.is_none() {
                                self.acknowledge(writer, self.window() / 8).await
                            } else {
                                Ok(())
                            }
                        }
                        Some(Err(error)) => return Ok(Outcome::Lost(error.to_string())),
                        _ => return Ok(Outcome::Lost("the connection closed".into())),
                    }
                }
                chunk = next_chunk(&mut self.reader), if room => {
                    if let Some(asked) = self.typed(chunk) {
                        // What was typed before the escape still counts.
                        self.clock = None;
                        let _ = self.send_input(writer).await;
                        return Ok(Outcome::Asked(asked));
                    }
                    if self.quiet && !self.view && self.sent < self.input.end() {
                        let now = Instant::now();
                        let until = Clock::linger(now);
                        match &mut self.clock {
                            Some(clock) => clock.until = until,
                            // The first key goes at once, as it would anyway.
                            None => self.clock = Some(Clock { next: now, until }),
                        }
                    }
                    Ok(())
                }
                () = tick => self.tick(writer).await,
                () = progress.notified() => {
                    ack_at.get_or_insert_with(|| Instant::now() + ACK_DELAY);
                    self.acknowledge(writer, self.window() / 8).await
                }
                result = writer.flush(), if flushing => {
                    unflushed = false;
                    result
                }
                () = self.resting.notified() => {
                    self.spare.clear();
                    self.input.data.shrink_to_fit();
                    rest::trim();
                    Ok(())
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
                        self.signalled.store(true, SeqCst);
                        proto::write(writer, proto::SIGNAL, &[received.name().as_bytes()]).await
                    }
                    (received, Some(_)) => {
                        let number = received.number().expect("only a resize has none");
                        return Ok(Outcome::Asked(Asked::Signal(number)));
                    }
                },
            };
            if let Err(error) = wrote {
                return Ok(Outcome::Lost(cause(incoming, error).await));
            }
        }
    }

    fn attached(&mut self, client: &Client<'_>, resuming: bool, attached: &Attached) -> Result<()> {
        self.id = attached.id.clone();
        if resuming {
            self.input.confirm(attached.input);
            self.retry = Retry::default();
            if std::mem::take(&mut self.away) {
                self.status(client, "reconnected");
            }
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
                self.reader = Some(stdio::Input::new(proto::data_limit(self.tty.is_some()))?);
            }
            in_background(client.call);
        }
        // Until this holder says otherwise. An older one never does, and would not know PADDED.
        self.quiet = false;
        self.clock = None;
        // An older holder does not say it.
        self.input.allowed = attached.written.unwrap_or(attached.input);
        self.sent = self.input.base;
        self.end_sent = false;
        Ok(())
    }

    /// Whether standard input is the terminal this session is shown on.
    fn escape_source(&self) -> bool {
        terminal::stdin_is_terminal() && !self.input.ended
    }

    async fn send_input(&mut self, writer: &mut (impl AsyncWrite + Unpin)) -> io::Result<()> {
        if self.view || self.clock.is_some() {
            return Ok(());
        }
        while self.sent < self.input.end() {
            let from = (self.sent - self.input.base) as usize;
            let count = proto::data_limit(self.tty.is_some()).min(self.input.data.len() - from);
            let [one, other] = proto::pieces(&self.input.data, from, count);
            let offset = self.sent.to_be_bytes();
            proto::write(writer, proto::INPUT, &[&offset, one, other]).await?;
            self.sent += count as u64;
        }
        if self.input.ended && !self.end_sent {
            proto::write(writer, proto::INPUT_END, &[&self.sent.to_be_bytes()]).await?;
            self.end_sent = true;
        }
        Ok(())
    }

    /// Send what was typed since the last tick in frames of one size, or one frame with nothing.
    async fn tick(&mut self, writer: &mut (impl AsyncWrite + Unpin)) -> io::Result<()> {
        loop {
            let from = (self.sent - self.input.base) as usize;
            let count = proto::PAD.min(self.input.data.len() - from);
            let [one, other] = proto::pieces(&self.input.data, from, count);
            let padding = [0; proto::PAD];
            let parts = [
                &self.sent.to_be_bytes()[..],
                &[count as u8],
                one,
                other,
                &padding[count..],
            ];
            proto::write(writer, proto::PADDED, &parts).await?;
            self.sent += count as u64;
            if self.sent >= self.input.end() {
                break;
            }
        }
        let now = Instant::now();
        let Some(clock) = &mut self.clock else {
            return Ok(());
        };
        if now >= clock.until {
            self.clock = None;
            return Ok(());
        }
        clock.next += TICK;
        if clock.next <= now {
            // A tick that came late is not made up for.
            clock.next = now + TICK;
        }
        Ok(())
    }

    fn received(&mut self, client: &Client<'_>, frame: Frame) -> Result<Option<Outcome>> {
        match frame.kind {
            proto::OUTPUT => {
                let (index, offset, data) = frame.output()?;
                let output = &mut self.outputs[index];
                ensure!(offset == output.received, "output is missing");
                output.received += data.len() as u64;
                output.send(Out::Data(frame.body, Frame::OUTPUT_DATA));
            }
            proto::LOST => {
                let (index, count, _) = frame.output()?;
                self.outputs[index].received += count;
                self.outputs[index].send(Out::Skip(count));
                self.status(client, &format!("{count} bytes of output were not kept"));
            }
            proto::INPUT_ACK => self.input.confirm(frame.input()?.0),
            proto::QUIET => self.quiet = self.tty.is_some() && frame.body.first() == Some(&1),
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
        // What this process holds is safe, so the far side can go on before it is written. Not far,
        // or a slow reader would fill the memory, and for a terminal Ctrl-C would come late.
        let ahead = if self.tty.is_none() {
            self.window() / 4
        } else {
            0
        };
        for (index, output) in self.outputs.iter_mut().enumerate() {
            let safe = output.received.min(output.written.load(SeqCst) + ahead);
            if safe.saturating_sub(output.acked) >= threshold {
                output.acked = safe;
                proto::write_output(writer, proto::ACK, index, safe, b"").await?;
            }
            if output.failed.load(SeqCst) && !output.closed {
                output.closed = true;
                proto::write_output(writer, proto::CLOSE_OUTPUT, index, 0, b"").await?;
            }
        }
        Ok(())
    }
}

async fn next_chunk(reader: &mut Option<stdio::Input>) -> Option<Vec<u8>> {
    match reader {
        Some(reader) => reader.next().await,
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
