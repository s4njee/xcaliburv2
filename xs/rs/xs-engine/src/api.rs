//! The engine as a library (plan.md XS-LIB): one [`Transfer`] is what one `xs` command line
//! does, run in the caller's process. xdis pushes and pulls this way.
//!
//! ```no_run
//! use xs_engine::{Cancel, Transfer};
//!
//! let report = Transfer::new("staging/", "worker:/scratch/in/")
//!     .archive()
//!     .rsh("ssh -F /home/me/.cache/xdis/ssh/worker.conf")
//!     .rsync_path("~/.local/bin/xs")
//!     .files(["7/tasks/3/page-001.png"])
//!     .run(&Cancel::new(), |message| eprintln!("{}", message.text));
//! assert!(report.success(), "{}", report.describe());
//! ```
//!
//! A run has a context of its own (`context`): its counters, exit code, messages and remote
//! shell are its own, so a caller can run several at once on its own threads. The far end is
//! still a remote shell and the `xs --server` installed there, over the same version 4
//! protocol as the `xs` program uses.
//!
//! What a run does not do, being a library: draw progress, ask on a terminal, fall back to
//! rsync, install itself, watch, or serve. A local copy (no `host:` on either side) runs the
//! `xs` program as its peer, named with [`Transfer::program`].

use std::ffi::OsString;
use std::os::unix::ffi::OsStrExt;
use std::path::PathBuf;
use std::sync::atomic::Ordering::Relaxed;
use std::sync::{Arc, Mutex, Weak};

use crate::context::{self, Context};
use crate::TransportInfo;

/// Which of the program's streams a message would have gone to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stream {
    /// Itemized changes (`-i`), `-v` lines and the summary.
    Stdout,
    /// Diagnostics: per-file errors, the far end's and ssh's messages.
    Stderr,
}

/// One line the run would have printed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Message {
    pub stream: Stream,
    /// The line, without its newline: `xs: file has vanished: "a/b"`.
    pub text: String,
    /// rsync's exit code this failure leads to, when the line reports one (23: partial).
    pub code: Option<i32>,
}

/// Stops the runs it was given to, at once or later; [`Cancel::cancel`] is for another thread.
/// A run started with a cancelled token does nothing and reports itself cancelled.
#[derive(Clone, Default)]
pub struct Cancel(Arc<Mutex<CancelState>>);

#[derive(Default)]
struct CancelState {
    cancelled: bool,
    runs: Vec<Weak<Context>>,
}

/// Logical bytes completed and requested by the receiver across active transfers.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TransferProgress {
    pub bytes: u64,
    pub total_bytes: u64,
}

impl Cancel {
    pub fn new() -> Cancel {
        Cancel::default()
    }

    /// Stops every run using this token: each one's remote shell gets SIGTERM, so its reads and
    /// writes fail and it returns, reporting itself cancelled.
    pub fn cancel(&self) {
        let runs = {
            let mut state = self.0.lock().unwrap();
            state.cancelled = true;
            std::mem::take(&mut state.runs)
        };
        for run in runs.iter().filter_map(Weak::upgrade) {
            run.cancel();
        }
    }

    /// Stops the runs of now as [`Cancel::cancel`] does, and leaves the token usable: the caller
    /// starts them again, for example with another `--bwlimit`.
    pub fn stop_runs(&self) {
        let runs = std::mem::take(&mut self.0.lock().unwrap().runs);
        for run in runs.iter().filter_map(Weak::upgrade) {
            run.cancel();
        }
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.lock().unwrap().cancelled
    }

    /// Sample live transfers without waiting for a busy cancellation lock. Before a transfer
    /// has a plan, or after its run ends, there may be no progress to report.
    pub fn progress(&self) -> Option<TransferProgress> {
        let state = self.0.try_lock().ok()?;
        let mut progress = TransferProgress::default();
        for active in state.runs.iter().filter_map(Weak::upgrade) {
            let stats = &active.stats;
            let total = stats.planned_bytes.load(Relaxed);
            let done =
                if stats.acknowledged.load(Relaxed) { stats.acked_bytes.load(Relaxed) } else { stats.done_bytes.load(Relaxed) };
            progress.total_bytes = progress.total_bytes.saturating_add(total);
            progress.bytes = progress.bytes.saturating_add(done.min(total));
        }
        (progress.total_bytes > 0).then_some(progress)
    }

    /// Takes `run` on, unless the token is already cancelled.
    fn add(&self, run: &Arc<Context>) -> bool {
        let mut state = self.0.lock().unwrap();
        if state.cancelled {
            return false;
        }
        state.runs.retain(|weak| weak.strong_count() > 0);
        state.runs.push(Arc::downgrade(run));
        true
    }
}

/// How a run ended.
#[derive(Clone, Debug, Default)]
pub struct Report {
    /// What `xs` would have exited with: 0, or rsync's codes (23 partial, 24 vanished, 12
    /// protocol stream, ...).
    pub exit_code: i32,
    /// [`Cancel::cancel`] stopped it.
    pub cancelled: bool,
    /// Regular files and bytes this end sent or received.
    pub files: u64,
    pub bytes: u64,
    /// Bytes on the wire, both ways.
    pub wire_sent: u64,
    pub wire_received: u64,
    /// The diagnostics (stderr) it printed, oldest first; at most [`Report::KEPT`], the latest.
    pub errors: Vec<Message>,
    /// The negotiated transport, when it was observed by the local engine.
    pub transport: Option<TransportInfo>,
}

impl Report {
    pub const KEPT: usize = 50;

    pub fn success(&self) -> bool {
        self.exit_code == 0 && !self.cancelled
    }

    /// One line for a log: `xs exited 23: file has vanished: "a"`.
    pub fn describe(&self) -> String {
        let mut text = if self.cancelled { "cancelled".to_string() } else { format!("xs exited {}", self.exit_code) };
        if let Some(last) = self.errors.iter().rev().find(|m| m.code.is_some()).or(self.errors.last()) {
            text.push_str(": ");
            text.push_str(last.text.strip_prefix("xs: ").unwrap_or(&last.text));
        }
        text
    }
}

/// One transfer: `xs [options] SRC... DEST`.
#[derive(Clone, Debug, Default)]
pub struct Transfer {
    args: Vec<OsString>,
    paths: Vec<OsString>,
    files: Option<Vec<u8>>,
    program: Option<PathBuf>,
}

impl Transfer {
    /// From `src` to `dest`. Either may be `host:path`; a trailing `/` on `src` copies what is in
    /// it, as with rsync.
    pub fn new(src: impl Into<OsString>, dest: impl Into<OsString>) -> Transfer {
        Transfer { paths: vec![src.into(), dest.into()], ..Transfer::default() }
    }

    /// Any `xs` option, as on its command line: `--delete`, `-j8`, `--bwlimit=10M`.
    pub fn arg(mut self, arg: impl Into<OsString>) -> Transfer {
        self.args.push(arg.into());
        self
    }

    /// `-a`.
    pub fn archive(self) -> Transfer {
        self.arg("-a")
    }

    /// `-e`: the remote shell, such as `ssh -F /path/to/config`.
    pub fn rsh(self, command: impl Into<OsString>) -> Transfer {
        let mut arg = OsString::from("--rsh=");
        arg.push(command.into());
        self.arg(arg)
    }

    /// `--rsync-path`: the far end's `xs` (a remote shell expands a leading `~/`).
    pub fn rsync_path(self, program: impl Into<OsString>) -> Transfer {
        let mut arg = OsString::from("--rsync-path=");
        arg.push(program.into());
        self.arg(arg)
    }

    /// `-jN`: workers, and with N > 1 one large file split across N streams.
    pub fn jobs(self, n: u32) -> Transfer {
        self.arg(format!("-j{n}"))
    }

    /// `--files-from`: copy only these, relative to the source (`-0` separated, in memory).
    pub fn files<I, P>(mut self, files: I) -> Transfer
    where
        I: IntoIterator<Item = P>,
        P: Into<PathBuf>,
    {
        let mut list = Vec::new();
        for file in files {
            list.extend_from_slice(file.into().as_os_str().as_bytes());
            list.push(0);
        }
        self.files = Some(list);
        self
    }

    /// The `xs` program a local copy runs as its peer (`xs --server --local-peer`).
    pub fn program(mut self, program: impl Into<PathBuf>) -> Transfer {
        self.program = Some(program.into());
        self
    }

    /// Runs the transfer on this thread, giving each line it prints to `on_message` (on any of
    /// its threads) as it goes.
    pub fn run(&self, cancel: &Cancel, on_message: impl Fn(&Message) + Send + Sync + 'static) -> Report {
        self.run_inner(cancel, on_message, None)
    }

    /// Runs a transfer and calls `on_connection` after a remote HELLO when handshake details are available.
    pub fn run_with_connection(
        &self,
        cancel: &Cancel,
        on_message: impl Fn(&Message) + Send + Sync + 'static,
        on_connection: impl Fn(&TransportInfo) + Send + Sync + 'static,
    ) -> Report {
        self.run_inner(cancel, on_message, Some(Arc::new(on_connection)))
    }

    fn run_inner(
        &self,
        cancel: &Cancel,
        on_message: impl Fn(&Message) + Send + Sync + 'static,
        connection_sink: Option<context::ConnectionSink>,
    ) -> Report {
        let kept: Arc<Mutex<Vec<Message>>> = Arc::default();
        let sink: context::Sink = {
            let kept = kept.clone();
            Arc::new(move |message: Message| {
                on_message(&message);
                if message.stream == Stream::Stderr {
                    let mut kept = kept.lock().unwrap();
                    if kept.len() == Report::KEPT {
                        kept.remove(0);
                    }
                    kept.push(message);
                }
            })
        };
        let mut run = Context::new(Some(sink), true);
        run.program = self.program.clone();
        run.connection_sink = connection_sink;
        let run = Arc::new(run);
        if !cancel.add(&run) {
            return Report { exit_code: crate::signals::EXIT_SIGNAL, cancelled: true, ..Report::default() };
        }
        let (exit_code, transport) = {
            let _entered = context::enter(run.clone());
            let code = self.run_here();
            // ssh's last words, and its log's FIFO gone.
            crate::transport::finish();
            (code, crate::transport::info())
        };
        let stats = &run.stats;
        let errors = std::mem::take(&mut *kept.lock().unwrap());
        Report {
            exit_code,
            cancelled: run.cancelled.load(Relaxed),
            files: stats.done_files.load(Relaxed),
            bytes: stats.done_bytes.load(Relaxed),
            wire_sent: stats.wire_sent.load(Relaxed),
            wire_received: stats.wire_recv.load(Relaxed),
            errors,
            transport,
        }
    }

    /// The run, in its context: `xs`'s `main` for a client, less what a library leaves out.
    fn run_here(&self) -> i32 {
        let mut args = self.args.clone();
        if self.files.is_some() {
            args.push("--from0".into());
            args.push("--files-from=<memory>".into());
        }
        args.push("--".into());
        args.extend(self.paths.iter().cloned());
        let mut cli = match crate::cli::parse(args) {
            Ok(cli) => cli,
            Err(message) => {
                eprintln!("xs: {message}");
                return 1;
            }
        };
        // --stop-at ends the whole program.
        if cli.server
            || cli.help
            || cli.version
            || cli.install.is_some()
            || cli.watch
            || cli.stop_at.is_some()
            || cli.tui
            || cli.metrics.is_some()
        {
            eprintln!("xs: --server, --help, --version, --install, --watch, --stop-at, --stop-after, --tui and --metrics are for the xs program");
            return 1;
        }
        if let Some(content) = &self.files {
            cli.files_from = None;
            cli.files_from_content = Some(content.clone());
        }
        cli.fallback = Some(false);
        cli.progress = Some(false);
        // A caller that wants what a stopped run leaves asks for it (`--partial-dir`).
        cli.options.keep_large = false;
        match crate::run_client(&mut cli) {
            Ok(code) => code,
            Err(error) => {
                eprintln!("xs: {error}");
                if error.kind() == std::io::ErrorKind::InvalidData {
                    2
                } else {
                    12
                }
            }
        }
    }
}

#[cfg(test)]
mod progress_tests {
    use super::*;

    #[test]
    fn samples_only_live_transfers_and_prefers_receiver_acknowledgements() {
        let cancel = Cancel::new();
        assert_eq!(cancel.progress(), None);
        let active = Arc::new(Context::new(None, true));
        assert!(cancel.add(&active));
        active.stats.planned_bytes.store(100, Relaxed);
        active.stats.done_bytes.store(75, Relaxed);
        active.stats.acked_bytes.store(50, Relaxed);
        assert_eq!(cancel.progress(), Some(TransferProgress { bytes: 75, total_bytes: 100 }));
        active.stats.acknowledged.store(true, Relaxed);
        assert_eq!(cancel.progress(), Some(TransferProgress { bytes: 50, total_bytes: 100 }));
        drop(active);
        assert_eq!(cancel.progress(), None);
    }
}
