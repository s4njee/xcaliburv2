//! One run's state (plan.md XS-LIB). The xs program runs one transfer per process, and kept
//! its exit code, counters, progress display, output settings, log file, data streams and ssh
//! log as process-wide statics. A library caller such as xdis runs several transfers at once in
//! one process, so each run has a [`Context`] of its own instead.
//!
//! A thread finds its run's context in a thread-local, set by [`enter`]. A thread the engine
//! starts takes its parent's ([`wrap`]). A thread with none set uses the process's own context:
//! the xs program, which never sets one, behaves as it always has.
//!
//! What stays process-wide is what really is: the signal handling of the xs program, the
//! buffer pool, the open-file budget and the temporary files to remove on a signal.

use std::cell::RefCell;
use std::fs::File;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicI64, AtomicU8, Ordering};
use std::sync::{Arc, LazyLock, Mutex};

use crate::api::Message;

/// Where a run's messages go.
pub(crate) type Sink = Arc<dyn Fn(Message) + Send + Sync>;
pub(crate) type ConnectionSink = Arc<dyn Fn(&crate::TransportInfo) + Send + Sync>;

pub(crate) struct Context {
    /// The worst per-file error code so far (`errors`).
    pub code: AtomicI32,
    /// The receiver's destination, and whether an attribute could not be set in it (`errors`).
    pub destination: Mutex<std::path::PathBuf>,
    pub attributes_failed: AtomicBool,
    /// The destination's removable disk has everything this run wrote.
    pub synced: AtomicBool,
    /// The destination's disk keeps no modes, so none that fails is an error.
    pub modes_unkept: AtomicBool,
    /// `-h` level and `-q` (`output`).
    pub human: AtomicU8,
    pub quiet: AtomicBool,
    /// The directories made in `--backup-dir`, what each mirrors, and that one's mode then.
    pub backup_dirs: Mutex<Vec<(std::path::PathBuf, std::path::PathBuf, u32, i64)>>,
    /// The flags `--fileflags` gives once all else is done.
    pub flags_later: Mutex<Vec<crate::transfer::FlagsLater>>,
    /// `--stderr=all` (`progress`).
    pub all_to_stderr: AtomicBool,
    /// `--log-file` (`logfile`).
    pub log: Mutex<Option<File>>,
    /// `-v` count, for the journal's notes (`journal`).
    pub verbose: AtomicI64,
    /// The receiver's `--sparse` (`sparse`).
    pub sparse: AtomicBool,
    /// The sender's `--open-noatime` setting.
    pub open_noatime: AtomicBool,
    /// `XS_DATA_STREAMS` pipes (`DataStreams` in lib.rs).
    pub data_streams: Mutex<Option<crate::DataStreams>>,
    /// ssh's log: what it negotiated (`transport`).
    pub ssh: crate::transport::State,
    /// The transfer's counters (`progress`).
    pub stats: crate::progress::Stats,
    /// The progress display (`progress`).
    pub progress: crate::progress::State,
    /// What the run can be told while it copies (`live`).
    pub live: crate::live::Live,
    /// Messages: `None` for the process's stdout and stderr.
    pub sink: Option<Sink>,
    /// A server running over a single authenticated stream sends diagnostics as xs frames.
    pub peer_diagnostics: Option<Mutex<Option<Sink>>>,
    /// A server whose client asked for error records sends them here (`errors`, XDO-02).
    pub records: crate::errors::RecordSlot,
    pub connection_sink: Option<ConnectionSink>,
    /// A library run: its remote shells get a process group of their own, so that a terminal's
    /// Ctrl-C reaches the caller, which decides, and not the transfer's ssh.
    pub library: bool,
    /// The processes this run started (its remote shell, its local peer): [`cancel`] stops them.
    pub children: Mutex<Vec<u32>>,
    pub cancelled: AtomicBool,
    /// A library run's `xs` program, for a local copy's peer (`api::Transfer::program`).
    pub program: Option<std::path::PathBuf>,
}

impl Context {
    pub(crate) fn new(sink: Option<Sink>, library: bool) -> Context {
        Context {
            code: AtomicI32::new(0),
            destination: Mutex::default(),
            attributes_failed: AtomicBool::new(false),
            synced: AtomicBool::new(false),
            modes_unkept: AtomicBool::new(false),
            human: AtomicU8::new(0),
            quiet: AtomicBool::new(false),
            backup_dirs: Mutex::new(Vec::new()),
            flags_later: Mutex::new(Vec::new()),
            all_to_stderr: AtomicBool::new(false),
            log: Mutex::new(None),
            verbose: AtomicI64::new(0),
            sparse: AtomicBool::new(false),
            open_noatime: AtomicBool::new(false),
            data_streams: Mutex::new(None),
            ssh: crate::transport::State::new(),
            stats: crate::progress::Stats::new(),
            progress: crate::progress::State::new(),
            live: crate::live::Live::new(),
            sink,
            peer_diagnostics: None,
            records: Default::default(),
            connection_sink: None,
            library,
            children: Mutex::new(Vec::new()),
            cancelled: AtomicBool::new(false),
            program: None,
        }
    }

    /// Sends this run's message: to its sink, or to the process's stdout or stderr.
    pub(crate) fn say(&self, message: Message) -> bool {
        if let Some(sink) = self.peer_diagnostics.as_ref().and_then(|slot| slot.lock().unwrap().clone()) {
            sink(message);
            return true;
        }
        match &self.sink {
            Some(sink) => {
                sink(message);
                true
            }
            None => false,
        }
    }

    /// Remembers a process this run started, so that [`cancel`] can stop it.
    pub(crate) fn started(&self, pid: u32) {
        self.children.lock().unwrap().push(pid);
        if self.cancelled.load(Ordering::SeqCst) {
            kill(pid);
        }
    }

    pub(crate) fn reaped(&self, pid: u32) {
        self.children.lock().unwrap().retain(|&child| child != pid);
    }

    /// Stops the run: its remote shell and local peer get SIGTERM, so that its reads and writes
    /// fail and it returns.
    pub(crate) fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
        for pid in self.children.lock().unwrap().iter() {
            kill(*pid);
        }
    }
}

fn kill(pid: u32) {
    unsafe extern "C" {
        fn kill(pid: i32, signal: i32) -> i32;
    }
    const SIGTERM: i32 = 15;
    // SAFETY: a plain system call on a process this run started. Each child is in a group of
    // its own (library runs), so the group goes too: ssh and what it started.
    unsafe {
        if kill(-(pid as i32), SIGTERM) != 0 {
            kill(pid as i32, SIGTERM);
        }
    }
}

static PROCESS: LazyLock<Arc<Context>> = LazyLock::new(|| Arc::new(Context::new(None, false)));

/// Set once a library run has started: from then on, a thread of the engine without a context
/// is a bug (a thread started without [`wrap`]), which debug builds catch.
static LIBRARY: AtomicBool = AtomicBool::new(false);

thread_local! {
    static CURRENT: RefCell<Option<Arc<Context>>> = const { RefCell::new(None) };
}

/// This thread's run.
pub(crate) fn current() -> Arc<Context> {
    CURRENT.with(|current| current.borrow().clone()).unwrap_or_else(|| {
        debug_assert!(!LIBRARY.load(Ordering::Relaxed), "an xs-engine thread without its run's context");
        PROCESS.clone()
    })
}

/// Runs `f` with this thread's run, without counting a reference to it.
pub(crate) fn with<R>(f: impl FnOnce(&Context) -> R) -> R {
    CURRENT.with(|current| match current.borrow().as_ref() {
        Some(context) => f(context),
        None => {
            debug_assert!(!LIBRARY.load(Ordering::Relaxed), "an xs-engine thread without its run's context");
            f(&PROCESS)
        }
    })
}

/// While the guard lives, this thread works for `context`'s run.
pub(crate) fn enter(context: Arc<Context>) -> Entered {
    if context.library {
        LIBRARY.store(true, Ordering::Relaxed);
    }
    let previous = CURRENT.with(|current| current.replace(Some(context)));
    Entered { previous }
}

pub(crate) struct Entered {
    previous: Option<Arc<Context>>,
}

impl Drop for Entered {
    fn drop(&mut self) {
        let previous = self.previous.take();
        CURRENT.with(|current| *current.borrow_mut() = previous);
    }
}

/// `f`, to run on a new thread for this thread's run.
pub(crate) fn wrap<F, R>(f: F) -> impl FnOnce() -> R + Send
where
    F: FnOnce() -> R + Send,
{
    let context = CURRENT.with(|current| current.borrow().clone());
    move || {
        let _entered = context.map(enter);
        f()
    }
}

/// `std::thread::spawn`, for this thread's run.
pub(crate) fn spawn<F, T>(f: F) -> std::thread::JoinHandle<T>
where
    F: FnOnce() -> T + Send + 'static,
    T: Send + 'static,
{
    std::thread::spawn(wrap(f))
}

/// A named thread, for this thread's run.
pub(crate) fn spawn_named<F, T>(name: &str, f: F) -> std::io::Result<std::thread::JoinHandle<T>>
where
    F: FnOnce() -> T + Send + 'static,
    T: Send + 'static,
{
    std::thread::Builder::new().name(name.into()).spawn(wrap(f))
}

/// `scope.spawn`, for this thread's run.
pub(crate) fn spawn_scoped<'scope, 'env, F, T>(
    scope: &'scope std::thread::Scope<'scope, 'env>,
    f: F,
) -> std::thread::ScopedJoinHandle<'scope, T>
where
    F: FnOnce() -> T + Send + 'scope,
    T: Send + 'scope,
{
    scope.spawn(wrap(f))
}
