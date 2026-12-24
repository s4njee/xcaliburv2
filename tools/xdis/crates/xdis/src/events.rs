//! `--progress=json`: the suite's NDJSON events on stderr (plan.md §5.2, `docs/events.md`), for
//! `xdis run` and `xd`.
//!
//! A run is one job: `start`, a `progress` event a second from the display's snapshot, an `item`
//! for each unit (archive or file) as it settles, a `warning` for each line a command or the
//! coordinator prints, a `question` when one waits for an answer on stdin, an `error` if the run
//! fails, and `done` with the exit code and the run's totals.

use std::io::Write;
use std::sync::{Mutex, OnceLock};

use x_term::event::{Events, Kind, Value};

/// When `--progress` asks for nothing else: what the display picks for the terminal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, clap::ValueEnum)]
pub enum Progress {
    /// Full screen on a terminal, summary lines otherwise.
    #[default]
    Auto,
    /// Summary lines even when stderr is not a terminal.
    Always,
    /// No status display.
    Never,
    /// The suite's NDJSON events on stderr, in place of the display.
    Json,
}

impl std::str::FromStr for Progress {
    type Err = String;
    fn from_str(s: &str) -> Result<Progress, String> {
        <Progress as clap::ValueEnum>::from_str(s, false)
            .map_err(|_| format!("--progress: {s:?} is not auto, always, never or json"))
    }
}

static CHOICE: OnceLock<Progress> = OnceLock::new();
static EVENTS: OnceLock<Mutex<Events>> = OnceLock::new();
/// The run's totals, for `done`.
static TOTALS: Mutex<Vec<(&'static str, Value)>> = Mutex::new(Vec::new());

/// What `--progress` asked for; the display reads it.
pub fn choose(progress: Progress) {
    let _ = CHOICE.set(progress);
}

pub fn chosen() -> Progress {
    CHOICE.get().copied().unwrap_or_default()
}

/// Start the events, if `--progress=json`: the `start` event, naming the tool and the command.
pub fn start(tool: &str, command: &str, fields: &[(&str, Value)]) {
    if chosen() != Progress::Json {
        return;
    }
    let mut events = Events::stderr(tool, env!("CARGO_PKG_VERSION"));
    let mut all: Vec<(&str, Value)> = vec![("command", command.into())];
    all.extend(fields.iter().cloned());
    let _ = events.start(&all);
    let _ = EVENTS.set(Mutex::new(events));
}

/// Whether this run writes events.
pub fn on() -> bool {
    EVENTS.get().is_some()
}

pub fn emit(kind: Kind, fields: &[(&str, Value)]) {
    if let Some(events) = EVENTS.get() {
        let _ = events.lock().unwrap_or_else(|e| e.into_inner()).emit(kind, fields);
    }
}

/// A line for the person at the terminal; with `--progress=json`, nothing, or the `warning` event
/// it is when `warn`.
pub fn say(line: impl std::fmt::Display, warn: bool) {
    if !on() {
        eprintln!("{line}");
    } else if warn {
        warnings(&line.to_string(), &[]);
    }
}

/// Each line of `text` as a `warning` event.
pub fn warnings(text: &str, fields: &[(&str, Value)]) {
    if let Some(events) = EVENTS.get() {
        let mut events = events.lock().unwrap_or_else(|e| e.into_inner());
        for line in text.lines().filter(|line| !line.trim().is_empty()) {
            let _ = events.warning(line, fields);
        }
    }
}

/// The error that ended the run.
pub fn error(code: &str, message: &str) {
    if let Some(events) = EVENTS.get() {
        let _ = events.lock().unwrap_or_else(|e| e.into_inner()).error(code, message, &[]);
    }
}

/// Ctrl-C ended the process: the message, or with `--progress=json` its `error` and `done`
/// events.
pub fn interrupted(message: &str) {
    if on() {
        error("interrupted", message);
        totals(vec![("ended", "aborted".into())]);
        done(crate::cli::exit::INTERRUPTED);
    } else {
        eprintln!("{message}");
    }
}

/// Keep `fields` for the `done` event: the run's id and, once it ends, its totals.
pub fn totals(fields: Vec<(&'static str, Value)>) {
    TOTALS.lock().unwrap_or_else(|e| e.into_inner()).extend(fields);
}

/// The last event, with the exit code and the run's totals.
pub fn done(exit_code: u8) {
    if let Some(events) = EVENTS.get() {
        let mut events = events.lock().unwrap_or_else(|e| e.into_inner());
        let mut all: Vec<(&str, Value)> = vec![("success", (exit_code == 0).into())];
        all.extend(TOTALS.lock().unwrap_or_else(|e| e.into_inner()).iter().cloned());
        let _ = events.done(i32::from(exit_code), &all);
        let _ = std::io::stderr().flush();
    }
}

/// How a run ended: `finished`, `drained` or `aborted`.
fn ended(summary: &crate::comics::Summary) -> &'static str {
    match (summary.aborted, summary.interrupted) {
        (true, _) => "aborted",
        (false, true) => "drained",
        (false, false) => "finished",
    }
}

/// The totals `done` carries, from a run's summary.
pub fn summary_fields(summary: &crate::comics::Summary) -> Vec<(&'static str, Value)> {
    vec![
        ("units", summary.units.into()),
        ("committed", summary.committed.into()),
        ("skipped", summary.skipped_total().into()),
        ("failed", summary.failed.into()),
        ("failed_before", summary.failed_before.into()),
        ("already_settled", summary.already_settled.into()),
        ("interrupted", summary.interrupted.into()),
        ("ended", ended(summary).into()),
        ("units_left", summary.left.into()),
        ("bytes_before", summary.bytes_before.into()),
        ("bytes_after", summary.bytes_after.into()),
    ]
}
