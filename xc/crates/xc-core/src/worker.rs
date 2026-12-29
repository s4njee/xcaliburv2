//! Jobs in a separate process (backlog API-9).
//!
//! A decoder that crashes, hangs or eats memory on a hostile archive must
//! not take the GUI with it. [`Worker`] runs each job in its own `xc worker`
//! process and returns the same [`JobHandle`] as [`Engine::start`]: the same
//! events, questions, cancellation and [`JobResult`]. A worker that dies
//! ends the job with `WorkerCrashed`; one that goes quiet for longer than
//! the caller allows is killed and ends it with `TimedOut`.
//!
//! The two processes speak newline-delimited JSON ([`ToWorker`],
//! [`FromWorker`]), described in `docs/worker.md`. [`serve`] is the worker's
//! side; the `xc worker` command runs it on standard input and output.
//!
//! # Example
//!
//! ```no_run
//! use std::time::Duration;
//! use xc_core::job::{Request, Test};
//! use xc_core::worker::{Limits, Worker};
//!
//! let worker = Worker::new("xc")
//!     .args(["worker"])
//!     .limits(Limits { memory_bytes: Some(2 << 30), cpu_seconds: Some(600) })
//!     .idle_timeout(Some(Duration::from_secs(30)));
//! let job = worker.start(Request::Test(Test { archive: "untrusted.zip".into() }))?;
//! while let Some(event) = job.events().recv() {
//!     // The same events, and questions, as a job in this process.
//!     let _ = event;
//! }
//! let result = job.wait();
//! println!("{:?}", result.status);
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

mod password;

pub use password::SealedPassword;
use password::{Handshake, Key};

use crate::error::Context;
use crate::job::{
    Control, Engine, Extract, JobControl, JobHandle, JobId, JobResult, NO_STDOUT, Request,
    SpecialPermissions, Status,
};
use crate::progress::{self, Event, Observer};
use crate::questions::{self, Answer, QuestionId, QuestionKind};
use crate::sandbox::{Created, Left, Plan};
use crate::{Error, ErrorKind, ErrorReport, Result};
use serde::{Deserialize, Serialize};
use std::ffi::OsString;
use std::io::{BufRead, BufReader, Read, Write};
#[cfg(unix)]
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

/// The protocol version. Both sides refuse to talk to another.
pub const PROTOCOL: u32 = 1;

/// The longest line either side accepts, in bytes.
pub const MAX_FRAME: usize = 16 << 20;

/// A message to the worker.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
#[non_exhaustive]
// A worker gets one request in its life, so its size does not matter.
#[allow(clippy::large_enum_variant)]
pub enum ToWorker {
    /// The first message: the client's protocol version.
    Hello {
        /// The client's protocol version, [`PROTOCOL`].
        protocol: u32,
    },
    /// The second: the one job this worker runs.
    Start {
        /// What to do.
        request: Request,
        /// See [`questions::Options::timeout`].
        #[serde(default)]
        question_timeout_ms: Option<u64>,
        /// Extract in a sandbox, where the system has one. See [`Worker::sandbox`].
        #[serde(default = "yes")]
        sandbox: bool,
    },
    /// Answer a question the job asked.
    Answer {
        /// The question's ID.
        question: QuestionId,
        /// The answer.
        answer: Answer,
    },
    /// Answer a password question over the negotiated secret channel.
    PasswordAnswer {
        /// The question the encrypted answer belongs to.
        question: QuestionId,
        /// The answer encrypted with this worker's session key.
        sealed: SealedPassword,
    },
    /// Cancel the job.
    Cancel,
    /// Let the job wait. A worker of an earlier version ignores it.
    Pause,
    /// Let a paused job go on.
    Resume,
}

/// A message from the worker.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
#[non_exhaustive]
pub enum FromWorker {
    /// The reply to `hello`: the worker's protocol and xc version.
    Hello {
        /// The worker's protocol version.
        protocol: u32,
        /// The worker's xc version.
        version: String,
    },
    /// The worker cannot go on, such as for another protocol version or a
    /// malformed message, and exits.
    Refused {
        /// Why.
        error: ErrorReport,
    },
    /// An event of the job.
    Event {
        /// The event.
        event: Event,
    },
    /// An answer the job did not take; the question stays open.
    AnswerRefused {
        /// The question.
        question: QuestionId,
        /// Why the job did not take the answer.
        error: ErrorReport,
    },
    /// The job's result. The last message.
    Result {
        /// The result.
        result: JobResult,
    },
}

#[derive(Serialize, Deserialize)]
struct Greeting<M> {
    #[serde(flatten)]
    message: M,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    password_public_key: Option<[u8; 32]>,
}

/// Read one line of at most [`MAX_FRAME`] bytes. None at the end of input.
fn read_frame<R: BufRead + ?Sized>(input: &mut R) -> Result<Option<String>> {
    let mut line = Vec::new();
    let read = Read::take(&mut *input, MAX_FRAME as u64 + 1)
        .read_until(b'\n', &mut line)
        .context("reading a protocol message")?;
    if read == 0 {
        return Ok(None);
    }
    if line.last() != Some(&b'\n') {
        return Err(Error::invalid_request(if line.len() > MAX_FRAME {
            "a protocol message is too long"
        } else {
            "a protocol message is truncated"
        }));
    }
    line.pop();
    String::from_utf8(line)
        .map(Some)
        .map_err(|_| Error::invalid_request("a protocol message is not UTF-8"))
}

fn parse<T: for<'de> Deserialize<'de>>(line: &str) -> Result<T> {
    serde_json::from_str(line)
        .map_err(|error| Error::invalid_request(format!("malformed protocol message: {error}")))
}

fn write_frame(output: &mut dyn Write, message: &impl Serialize) -> Result<()> {
    let mut line = serde_json::to_vec(message)
        .map_err(|error| Error::new(ErrorKind::Other, format!("encoding a message: {error}")))?;
    line.push(b'\n');
    output.write_all(&line)?;
    output.flush()?;
    Ok(())
}

/// Serve one job on `input` and `output`: the worker's side of the
/// protocol. Returns when the job's result is sent. A protocol error is
/// reported to the client as [`FromWorker::Refused`] and returned.
///
/// # Example
///
/// ```no_run
/// // The whole of a worker program of one's own. `xc worker` is one.
/// fn main() -> xc_core::Result<()> {
///     let input = std::io::BufReader::new(std::io::stdin());
///     xc_core::worker::serve(input, std::io::stdout())
/// }
/// ```
pub fn serve(
    mut input: impl BufRead + Send + 'static,
    output: impl Write + Send + 'static,
) -> Result<()> {
    let output: Arc<Mutex<Box<dyn Write + Send>>> = Arc::new(Mutex::new(Box::new(output)));
    let replies = Arc::clone(&output);
    let send = move |message: &FromWorker| -> Result<()> {
        let mut output = replies.lock().unwrap_or_else(|p| p.into_inner());
        write_frame(&mut *output, message)
    };
    let refuse = |error: Error| -> Error {
        let _ = send(&FromWorker::Refused {
            error: ErrorReport::from(&error),
        });
        error
    };
    let expect = |input: &mut dyn BufRead, what: &str| -> Result<ToWorker> {
        let line = read_frame(input)?
            .ok_or_else(|| Error::invalid_request(format!("the client closed before {what}")))?;
        parse(&line)
    };
    let greeting = (|| {
        let line = read_frame(&mut input)?
            .ok_or_else(|| Error::invalid_request("the client closed before hello"))?;
        parse::<Greeting<ToWorker>>(&line)
    })()
    .map_err(refuse)?;
    match greeting.message {
        ToWorker::Hello { protocol: PROTOCOL } => {}
        ToWorker::Hello { protocol } => {
            return Err(refuse(Error::invalid_request(format!(
                "protocol {protocol} is not supported; this worker speaks {PROTOCOL}"
            ))));
        }
        _ => {
            return Err(refuse(Error::invalid_request(
                "the first message must be hello",
            )));
        }
    }
    let (password_public_key, password_key) = if let Some(peer) = greeting.password_public_key {
        crate::locked::no_core_dumps();
        let local = Handshake::new().map_err(refuse)?;
        let public = local.public;
        (Some(public), Some(local.agree(peer).map_err(refuse)?))
    } else {
        (None, None)
    };
    {
        let mut output = output.lock().unwrap_or_else(|p| p.into_inner());
        write_frame(
            &mut *output,
            &Greeting {
                message: FromWorker::Hello {
                    protocol: PROTOCOL,
                    version: env!("CARGO_PKG_VERSION").into(),
                },
                password_public_key,
            },
        )?;
    }
    let ToWorker::Start {
        request,
        question_timeout_ms,
        sandbox,
    } = expect(&mut input, "start").map_err(refuse)?
    else {
        return Err(refuse(Error::invalid_request(
            "the second message must be start",
        )));
    };
    let options = questions::Options {
        timeout: question_timeout_ms.map(Duration::from_millis),
    };
    // Before the job's threads start, which get the same limits.
    let confined = match sandbox.then(|| confine(&request)).transpose() {
        Ok(created) => created.flatten(),
        Err(error) => {
            return send(&FromWorker::Result {
                result: JobResult::failure(&error),
            });
        }
    };
    let handle = match Engine::new().start_checked(request, options, None, password_key.is_some()) {
        Ok(handle) => handle,
        Err(error) => {
            return send(&FromWorker::Result {
                result: JobResult::failure(&error),
            });
        }
    };

    // Answers and cancellation arrive while the job runs. The client going
    // away cancels the job.
    let control = handle.control();
    let replies = send.clone();
    thread::Builder::new()
        .name("xc-worker-input".into())
        .spawn(move || {
            let mut input = input;
            loop {
                let message = match read_frame(&mut input) {
                    Ok(Some(line)) => parse::<ToWorker>(&line),
                    Ok(None) | Err(_) => {
                        control.cancel();
                        return;
                    }
                };
                let (question, answer) = match message {
                    Ok(ToWorker::Answer { question, answer }) => (question, Ok(answer)),
                    Ok(ToWorker::PasswordAnswer { question, sealed }) => (
                        question,
                        password_key
                            .as_ref()
                            .ok_or_else(|| {
                                Error::invalid_request("no worker password key was negotiated")
                            })
                            .and_then(|key| key.open(question, sealed))
                            .map(|password| Answer::Password { password }),
                    ),
                    Ok(ToWorker::Cancel) => {
                        control.cancel();
                        continue;
                    }
                    Ok(ToWorker::Pause) => {
                        control.pause();
                        continue;
                    }
                    Ok(ToWorker::Resume) => {
                        control.resume();
                        continue;
                    }
                    // Ignore what does not belong here; a client that
                    // sends nonsense can still cancel.
                    Ok(_) | Err(_) => continue,
                };
                if let Err(error) = answer.and_then(|answer| control.answer(question, answer)) {
                    let _ = replies(&FromWorker::AnswerRefused {
                        question,
                        error: ErrorReport::from(&error),
                    });
                }
            }
        })
        .context("starting the worker's input thread")?;

    while let Some(event) = handle.events().recv() {
        if let Err(error) = send(&FromWorker::Event { event }) {
            handle.cancel();
            let _ = handle.wait();
            return Err(error);
        }
    }
    let result = handle.wait();
    if let Some(created) = confined
        && result.status == Status::Succeeded
    {
        created.keep();
    }
    send(&FromWorker::Result { result })
}

fn yes() -> bool {
    true
}

/// Leave this process only what an extraction needs. The folders made for it, if it is one.
fn confine(request: &Request) -> Result<Option<Created>> {
    let undo = |extract: &Extract| {
        if extract.keep_going {
            Left::Ignore
        } else {
            Left::Undo
        }
    };
    let (extract, left) = match request {
        Request::Extract(extract) => (extract, undo(extract)),
        Request::Salvage(request) => (&request.extract, Left::Ignore),
        Request::ExtractSelected(request) => (&request.extract, undo(&request.extract)),
        _ => return Ok(None),
    };
    // The job itself reports what is wrong with an archive or a destination.
    if request.validate().is_err() || !extract.archive.exists() {
        return Ok(None);
    }
    let Ok((mut plan, created)) = Plan::extraction(&extract.archive, &extract.destination, left)
    else {
        return Ok(None);
    };
    if let Request::ExtractSelected(request) = request {
        plan.set_id = request.special_permissions == SpecialPermissions::Ask;
    }
    plan.confine()?;
    Ok(Some(created))
}

/// Resource limits for a worker process, where the operating system
/// supports them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Limits {
    /// The most address space the worker may use (`RLIMIT_AS`).
    pub memory_bytes: Option<u64>,
    /// The most CPU time the worker may use (`RLIMIT_CPU`); past it the
    /// kernel stops the worker, and the job ends with `WorkerCrashed`.
    pub cpu_seconds: Option<u64>,
}

/// Runs jobs in worker processes: `program` with `args`, normally
/// `xc worker`.
///
/// # Example
///
/// ```no_run
/// # fn example(request: xc_core::job::Request) -> xc_core::Result<()> {
/// use std::time::Duration;
/// use xc_core::ErrorKind;
/// use xc_core::questions::Options;
/// use xc_core::worker::Worker;
///
/// // Without a sandbox, for an archive on a drive that the sandbox doesn't know.
/// let worker = Worker::new("xc").sandbox(false);
/// let options = Options { timeout: Some(Duration::from_secs(60)) };
/// let result = worker.start_with(request, options)?.wait();
/// if let Some(ErrorKind::WorkerCrashed { signal, .. }) = result.error.map(|error| error.kind) {
///     println!("the archive brought the worker down: {signal:?}");
/// }
/// # Ok(())
/// # }
/// ```
#[derive(Debug)]
pub struct Worker {
    program: PathBuf,
    args: Vec<OsString>,
    limits: Limits,
    idle_timeout: Option<Duration>,
    sandbox: bool,
    next_id: AtomicU64,
}

/// How long a cancelled worker has to stop before it is killed.
const CANCEL_GRACE: Duration = Duration::from_secs(2);

impl Worker {
    /// Workers run `program worker`; `program` is the `xc` executable.
    pub fn new(program: impl Into<PathBuf>) -> Self {
        Self {
            program: program.into(),
            args: vec!["worker".into()],
            limits: Limits::default(),
            idle_timeout: None,
            sandbox: true,
            next_id: AtomicU64::new(0),
        }
    }

    /// Run `program` with `args` instead of `worker`.
    pub fn args(mut self, args: impl IntoIterator<Item = impl Into<OsString>>) -> Self {
        self.args = args.into_iter().map(Into::into).collect();
        self
    }

    /// Apply `limits` to each worker process.
    pub fn limits(mut self, limits: Limits) -> Self {
        self.limits = limits;
        self
    }

    /// Kill a worker that sends nothing for this long while no question is
    /// waiting, and end its job with `TimedOut`. Choose it longer than the
    /// quietest phase of a job: an external helper such as `rar` reports
    /// nothing while it works.
    pub fn idle_timeout(mut self, timeout: Option<Duration>) -> Self {
        self.idle_timeout = timeout;
        self
    }

    /// Whether an extraction can reach only its archive, its destination and temporary files, where
    /// the system allows that (Linux 5.19 and later, and macOS). This is on by default.
    pub fn sandbox(mut self, sandbox: bool) -> Self {
        self.sandbox = sandbox;
        self
    }

    /// Start `request` in a new worker process, like [`Engine::start`].
    pub fn start(&self, request: Request) -> Result<JobHandle> {
        self.start_with(request, questions::Options::default())
    }

    /// Start `request` in a new worker process. Like [`Engine::start`], an
    /// invalid request fails here and starts nothing.
    pub fn start_with(&self, request: Request, options: questions::Options) -> Result<JobHandle> {
        self.start_request(request, options, true)
    }

    fn start_request(
        &self,
        request: Request,
        options: questions::Options,
        ask_password: bool,
    ) -> Result<JobHandle> {
        request.validate()?;
        if request.writes_stdout() {
            return Err(Error::invalid_request(NO_STDOUT));
        }
        let mut command = Command::new(&self.program);
        command
            .args(&self.args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        // Keep a terminal's interrupt for the caller to decide on.
        #[cfg(unix)]
        command.process_group(0);
        let limits = self.limits;
        // SAFETY: the closure runs in the child between fork and exec and
        // only calls setrlimit, which is async-signal-safe.
        #[cfg(unix)]
        unsafe {
            command.pre_exec(move || {
                let set = |resource, soft: u64, hard: u64| {
                    let limit = libc::rlimit {
                        rlim_cur: soft as libc::rlim_t,
                        rlim_max: hard as libc::rlim_t,
                    };
                    if libc::setrlimit(resource, &limit) != 0 {
                        return Err(std::io::Error::last_os_error());
                    }
                    Ok(())
                };
                if let Some(bytes) = limits.memory_bytes {
                    set(libc::RLIMIT_AS, bytes, bytes)?;
                }
                if let Some(seconds) = limits.cpu_seconds {
                    // SIGXCPU at the soft limit says why; SIGKILL a second
                    // later at the hard one, if that did not stop it.
                    set(libc::RLIMIT_CPU, seconds, seconds.saturating_add(1))?;
                }
                Ok(())
            });
        }
        #[cfg(windows)]
        if limits.memory_bytes.is_some() || limits.cpu_seconds.is_some() {
            return Err(Error::invalid_request(
                "worker resource limits are unavailable on Windows",
            ));
        }
        let mut child = command
            .spawn()
            .with_context(|| format!("starting the worker {}", self.program.display()))
            .map_err(|error| {
                error.with_kind(ErrorKind::HelperMissing {
                    helper: "xc worker",
                })
            })?;
        let stdin = child.stdin.take().expect("piped");
        let stdout = child.stdout.take().expect("piped");
        let remote = Arc::new(Remote {
            stdin: Mutex::new(Some(stdin)),
            waiting: Mutex::new(None),
            password_key: Mutex::new(None),
            closed: AtomicBool::new(false),
            cancelled: Mutex::new(None),
            pause: Mutex::default(),
        });
        let id = JobId(self.next_id.fetch_add(1, Ordering::Relaxed) + 1);
        let (sender, events) = progress::channel();
        let session = Session {
            remote: remote.clone(),
            child: Arc::new(Mutex::new(child)),
            stdout: Some(stdout),
            observer: Arc::new(sender),
            idle_timeout: self.idle_timeout,
            ask_password,
        };
        let start = ToWorker::Start {
            request,
            question_timeout_ms: options
                .timeout
                .map(|timeout| timeout.as_millis().try_into().unwrap_or(u64::MAX)),
            sandbox: self.sandbox,
        };
        let thread = thread::Builder::new()
            .name(format!("xc-worker-{}", id.0))
            .spawn(move || session.run(start))
            .context("starting a worker thread")?;
        Ok(JobHandle::new(
            id,
            events,
            JobControl::new(RemoteControl(remote)),
            thread,
        ))
    }

    /// Start `request` and wait for its result, like [`Engine::run`].
    pub fn run(&self, request: Request) -> JobResult {
        let started = if request.asks_questions() {
            Err(Error::invalid_request(crate::job::NO_ANSWERS))
        } else {
            self.start_request(request, questions::Options::default(), false)
        };
        match started {
            Ok(job) => job.wait(),
            Err(error) => JobResult::failure(&error),
        }
    }
}

/// The client's side of one worker: what the job's handle reaches.
struct Remote {
    stdin: Mutex<Option<ChildStdin>>,
    /// The question the worker is waiting on, as the client saw it.
    waiting: Mutex<Option<(QuestionId, QuestionKind)>>,
    password_key: Mutex<Option<Key>>,
    /// Nobody can answer questions any more.
    closed: AtomicBool,
    /// When the caller cancelled.
    cancelled: Mutex<Option<Instant>>,
    pause: Mutex<Pause>,
}

#[derive(Default)]
struct Pause {
    /// The worker is to wait, so its silence means nothing.
    paused: bool,
    /// The worker has its job, and listens.
    started: bool,
}

impl Remote {
    /// Tell the worker about a change, once it listens. The lock keeps the messages in order.
    fn pause(&self, change: impl FnOnce(&mut Pause)) {
        let mut pause = self.pause.lock().unwrap_or_else(|p| p.into_inner());
        let before = pause.paused && pause.started;
        change(&mut pause);
        if pause.started && pause.paused != before {
            // A worker that already ended needs no message.
            let _ = self.send(if pause.paused {
                &ToWorker::Pause
            } else {
                &ToWorker::Resume
            });
        }
    }

    fn is_paused(&self) -> bool {
        self.pause.lock().unwrap_or_else(|p| p.into_inner()).paused
    }

    fn send(&self, message: &impl Serialize) -> Result<()> {
        let mut stdin = self.stdin.lock().unwrap_or_else(|p| p.into_inner());
        let Some(stdin) = stdin.as_mut() else {
            return Err(Error::new(ErrorKind::Other, "the worker has ended"));
        };
        write_frame(stdin, message)
    }

    fn cancel(&self) {
        self.cancelled
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get_or_insert_with(Instant::now);
        // A worker that already ended needs no message.
        let _ = self.send(&ToWorker::Cancel);
    }

    fn question_waiting(&self) -> bool {
        self.waiting
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .is_some()
    }
}

struct RemoteControl(Arc<Remote>);

impl Control for RemoteControl {
    fn cancel(&self) {
        self.0.cancel();
    }

    fn pause(&self, paused: bool) {
        self.0.pause(|pause| pause.paused = paused);
    }

    fn answer(&self, id: QuestionId, answer: Answer) -> Result<()> {
        let mut waiting = self.0.waiting.lock().unwrap_or_else(|p| p.into_inner());
        match &*waiting {
            Some((waiting_id, kind)) if *waiting_id == id => questions::fits(kind, &answer)?,
            _ => {
                return Err(Error::invalid_request(format!(
                    "question {} is not waiting for an answer",
                    id.0
                )));
            }
        }
        let message = match answer {
            Answer::Password { password } => {
                let key = self
                    .0
                    .password_key
                    .lock()
                    .unwrap_or_else(|p| p.into_inner());
                let key = key.as_ref().ok_or_else(|| {
                    Error::invalid_request("no worker password key was negotiated")
                })?;
                ToWorker::PasswordAnswer {
                    question: id,
                    sealed: key.seal(id, password)?,
                }
            }
            answer => ToWorker::Answer {
                question: id,
                answer,
            },
        };
        self.0.send(&message)?;
        *waiting = None;
        Ok(())
    }

    fn close(&self) {
        self.0.closed.store(true, Ordering::SeqCst);
        self.pause(false);
        if self.0.question_waiting() {
            self.0.cancel();
        }
    }
}

/// The thread that talks to one worker.
struct Session {
    remote: Arc<Remote>,
    child: Arc<Mutex<Child>>,
    stdout: Option<std::process::ChildStdout>,
    observer: Arc<dyn Observer>,
    idle_timeout: Option<Duration>,
    ask_password: bool,
}

impl Session {
    fn run(mut self, start: ToWorker) -> JobResult {
        let stdout = self.stdout.take().expect("the worker's output");
        let last_heard = Arc::new(Mutex::new(Instant::now()));
        let done = Arc::new(AtomicBool::new(false));
        let timed_out = Arc::new(AtomicBool::new(false));
        let watchdog = {
            let (child, remote, last_heard, done, timed_out) = (
                self.child.clone(),
                self.remote.clone(),
                last_heard.clone(),
                done.clone(),
                timed_out.clone(),
            );
            let idle_timeout = self.idle_timeout;
            thread::Builder::new()
                .name("xc-worker-watchdog".into())
                .spawn(move || {
                    while !done.load(Ordering::SeqCst) {
                        thread::sleep(Duration::from_millis(50));
                        if remote.is_paused() {
                            *last_heard.lock().unwrap_or_else(|p| p.into_inner()) = Instant::now();
                        }
                        let quiet = last_heard
                            .lock()
                            .unwrap_or_else(|p| p.into_inner())
                            .elapsed();
                        let idle = idle_timeout
                            .is_some_and(|limit| quiet > limit && !remote.question_waiting());
                        let stubborn = remote
                            .cancelled
                            .lock()
                            .unwrap_or_else(|p| p.into_inner())
                            .is_some_and(|at| at.elapsed() > CANCEL_GRACE);
                        if idle || stubborn {
                            timed_out.store(idle, Ordering::SeqCst);
                            let _ = child.lock().unwrap_or_else(|p| p.into_inner()).kill();
                            return;
                        }
                    }
                })
                .ok()
        };
        let result = self.converse(stdout, start, &last_heard);
        self.remote
            .password_key
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .take();
        done.store(true, Ordering::SeqCst);
        // Stop the worker if it is still there, and collect it.
        *self.remote.stdin.lock().unwrap_or_else(|p| p.into_inner()) = None;
        let status = {
            let mut child = self.child.lock().unwrap_or_else(|p| p.into_inner());
            if result.is_err() {
                let _ = child.kill();
            }
            child.wait()
        };
        if let Some(watchdog) = watchdog {
            let _ = watchdog.join();
        }
        let error = match result {
            Ok(Some(result)) => return result,
            Ok(None) | Err(_) if timed_out.load(Ordering::SeqCst) => Error::new(
                ErrorKind::TimedOut,
                "the worker sent nothing for too long and was stopped",
            ),
            Ok(None) | Err(_)
                if self
                    .remote
                    .cancelled
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .is_some() =>
            {
                Error::new(ErrorKind::Cancelled, "cancelled")
            }
            Ok(None) => match status {
                Ok(status) => Error::new(
                    ErrorKind::WorkerCrashed {
                        exit_code: status.code(),
                        signal: {
                            #[cfg(unix)]
                            {
                                status.signal()
                            }
                            #[cfg(windows)]
                            {
                                None
                            }
                        },
                    },
                    format!("the worker stopped without a result ({status})"),
                ),
                Err(error) => Error::from(error),
            },
            Err(error) => error,
        };
        JobResult::failure(&error)
    }

    /// Exchange messages until the worker's result. None when the worker
    /// stopped first.
    fn converse(
        &self,
        stdout: std::process::ChildStdout,
        start: ToWorker,
        last_heard: &Mutex<Instant>,
    ) -> Result<Option<JobResult>> {
        let mut input = BufReader::new(stdout);
        let mut handshake = self.ask_password.then(Handshake::new).transpose()?;
        let hello = Greeting {
            message: ToWorker::Hello { protocol: PROTOCOL },
            password_public_key: handshake.as_ref().map(|key| key.public),
        };
        // A worker that dies at once only shows as a broken pipe here.
        if self.remote.send(&hello).is_err() {
            return Ok(None);
        }
        let mut greeted = false;
        loop {
            let Some(line) = read_frame(&mut input)? else {
                return Ok(None);
            };
            *last_heard.lock().unwrap_or_else(|p| p.into_inner()) = Instant::now();
            let greeting = parse::<Greeting<FromWorker>>(&line)?;
            match greeting.message {
                FromWorker::Hello { protocol, version } if !greeted => {
                    if protocol != PROTOCOL {
                        return Err(Error::new(
                            ErrorKind::HelperFailed {
                                helper: "xc worker",
                            },
                            format!(
                                "the worker (xc {version}) speaks protocol {protocol}; \
                                 this client speaks {PROTOCOL}"
                            ),
                        ));
                    }
                    if let Some(peer) = greeting.password_public_key {
                        let key = handshake
                            .take()
                            .ok_or_else(|| {
                                Error::invalid_request(
                                    "the worker sent an unsolicited password key",
                                )
                            })?
                            .agree(peer)?;
                        *self
                            .remote
                            .password_key
                            .lock()
                            .unwrap_or_else(|p| p.into_inner()) = Some(key);
                    } else {
                        handshake.take();
                    }
                    greeted = true;
                    if self.remote.send(&start).is_err() {
                        return Ok(None);
                    }
                    self.remote.pause(|pause| pause.started = true);
                }
                FromWorker::Refused { error } => return Err(error.to_error()),
                message if !greeted => {
                    return Err(Error::new(
                        ErrorKind::HelperFailed {
                            helper: "xc worker",
                        },
                        format!("the worker did not say hello: {message:?}"),
                    ));
                }
                FromWorker::Event { event } => {
                    if let Event::Question(question) = &event {
                        *self
                            .remote
                            .waiting
                            .lock()
                            .unwrap_or_else(|p| p.into_inner()) =
                            Some((question.id, question.kind.clone()));
                        if self.remote.closed.load(Ordering::SeqCst) {
                            self.remote.cancel();
                        }
                    }
                    self.observer.event(event);
                }
                FromWorker::AnswerRefused { .. } => {}
                FromWorker::Result { result } => return Ok(Some(result)),
                FromWorker::Hello { .. } => {}
            }
        }
    }
}
