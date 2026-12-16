//! `--progress=json`: the suite's NDJSON events on stderr (plan.md §5.2, `docs/events.md`).
//!
//! One run is one job: `start` when the run begins, then for each operation's display a
//! `progress` event naming it, `progress` again as bytes and entries move (at most four a second,
//! and at every phase change), an `item` for each entry that finishes, a `warning` for each
//! warning (all of them, where the terminal shows a few examples), an `error` if the run fails,
//! and `done` with the exit code and the final counters.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use x_term::event::{Events, Kind, Value};
use xc_core::progress::{EntryOutcome, Event, Meter, Observer, Summary};

use crate::progress::Job;

/// The least time between two `progress` events that only move counters.
const INTERVAL: Duration = Duration::from_millis(250);

struct Run {
    events: Events,
    /// The last operation's final counters.
    summary: Option<Summary>,
}

static RUN: OnceLock<Mutex<Run>> = OnceLock::new();

/// Start the run's events: the `start` event, with the subcommand.
pub fn start(command: Option<&str>) {
    let mut events = Events::stderr("xc", env!("CARGO_PKG_VERSION"));
    let fields: Vec<(&str, Value)> = command.map(|c| ("command", c.into())).into_iter().collect();
    let _ = events.start(&fields);
    let _ = RUN.set(Mutex::new(Run {
        events,
        summary: None,
    }));
}

/// Whether this run writes events.
pub fn on() -> bool {
    RUN.get().is_some()
}

fn with<T>(f: impl FnOnce(&mut Run) -> T) -> Option<T> {
    RUN.get()
        .map(|run| f(&mut run.lock().unwrap_or_else(|poisoned| poisoned.into_inner())))
}

fn emit(kind: Kind, fields: &[(&str, Value)]) {
    with(|run| run.events.emit(kind, fields));
}

/// A warning, with its kind (`unreadable`, `vanished`…).
pub fn warning(kind: &str, message: &str) {
    with(|run| run.events.warning(message, &[("kind", kind.into())]));
}

/// The error that ended the run, with optional recovery and signer information.
pub fn error(code: &str, message: &str, hint: Option<&str>, fingerprint: Option<&str>) {
    let fields: Vec<(&str, Value)> = hint
        .map(|hint| ("hint", hint.into()))
        .into_iter()
        .chain(fingerprint.map(|fingerprint| ("fingerprint", fingerprint.into())))
        .collect();
    with(|run| run.events.error(code, message, &fields));
}

/// The last event: the exit code, and the last operation's counters.
pub fn done(exit_code: i32) {
    with(|run| {
        let mut fields: Vec<(&str, Value)> = vec![("success", (exit_code == 0).into())];
        if let Some(summary) = run.summary {
            fields.extend([
                ("input_bytes", summary.input.into()),
                ("output_bytes", summary.output.into()),
                ("entries", summary.entries.into()),
            ]);
        }
        run.events.done(exit_code, &fields)
    });
}

/// Turns one operation's engine events into the run's events.
pub struct Observe {
    operation: String,
    target: String,
    context: Option<(&'static str, String)>,
    state: Mutex<State>,
}

struct State {
    meter: Meter,
    sent: Instant,
    /// Entries started and not yet finished: their paths and sizes.
    entries: HashMap<u64, (PathBuf, Option<u64>)>,
}

impl Observe {
    pub fn new(job: &Job) -> Observe {
        let now = Instant::now();
        let observe = Observe {
            operation: job.doing.to_lowercase(),
            target: job.target.clone(),
            context: job.context.clone(),
            state: Mutex::new(State {
                meter: Meter::new(now),
                sent: now,
                entries: HashMap::new(),
            }),
        };
        observe.progress(&observe.state.lock().unwrap());
        observe
    }

    fn progress(&self, state: &State) {
        let m = &state.meter;
        let mut fields: Vec<(&str, Value)> = vec![
            ("operation", self.operation.as_str().into()),
            ("target", self.target.as_str().into()),
        ];
        if let Some((word, path)) = &self.context {
            fields.push(("context", format!("{word} {path}").into()));
        }
        fields.extend([
            ("phase", phase(m.phase).into()),
            ("input_bytes", m.input.into()),
            ("output_bytes", m.output.into()),
            ("bytes_total", m.expected.into()),
            ("entries", m.entries_done.into()),
            ("entries_total", m.expected_entries.into()),
            ("rate", m.rate.into()),
        ]);
        if let Some((files, bytes)) = m.scanned {
            fields.extend([
                ("scanned_files", files.into()),
                ("scanned_bytes", bytes.into()),
            ]);
        }
        emit(Kind::Progress, &fields);
    }
}

/// A phase's name, as the engine serializes it (`compressing`…).
fn phase(phase: xc_core::progress::Phase) -> String {
    serde_json::to_value(phase)
        .ok()
        .and_then(|value| value.as_str().map(str::to_owned))
        .unwrap_or_else(|| format!("{phase:?}").to_lowercase())
}

impl Observer for Observe {
    fn event(&self, event: Event) {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let now = Instant::now();
        state.meter.apply(&event, now);
        match event {
            Event::EntryStarted { id, path, size } => {
                state.entries.insert(id, (path, size));
            }
            Event::EntryFinished { id, outcome, .. } => {
                let (path, size) = state.entries.remove(&id).unwrap_or_default();
                let outcome = match outcome {
                    EntryOutcome::Done => "done",
                    EntryOutcome::Failed => "failed",
                    EntryOutcome::Skipped => "skipped",
                    _ => "other",
                };
                emit(
                    Kind::Item,
                    &[
                        ("path", crate::listing::safe(&path.to_string_lossy()).into()),
                        ("outcome", outcome.into()),
                        ("size", size.into()),
                    ],
                );
            }
            Event::Phase(_) | Event::Totals { .. } => {
                state.sent = now;
                self.progress(&state);
                return;
            }
            Event::Question(question) => {
                let detail =
                    serde_json::to_string(&question.kind).unwrap_or_else(|_| "null".into());
                emit(
                    Kind::Question,
                    &[
                        ("id", question.id.0.into()),
                        ("question", Value::Raw(detail)),
                    ],
                );
            }
            Event::Finished(summary) => {
                with(|run| run.summary = Some(summary));
                self.progress(&state);
                return;
            }
            _ => {}
        }
        if now.duration_since(state.sent) >= INTERVAL {
            state.sent = now;
            self.progress(&state);
        }
    }
}

/// Whether the command line asks for events: `--progress=json` or `--progress json`, before or
/// after the subcommand.
pub fn asked(args: &[String]) -> bool {
    args.iter().any(|arg| arg == "--progress=json")
        || args
            .windows(2)
            .any(|pair| pair[0] == "--progress" && pair[1] == "json")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_flag_is_found_in_either_spelling() {
        let args = |list: &[&str]| list.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert!(asked(&args(&[
            "xc",
            "create",
            "--progress=json",
            "a.tar",
            "b"
        ])));
        assert!(asked(&args(&["xc", "--progress", "json", "x", "a.tar"])));
        assert!(!asked(&args(&["xc", "create", "--progress=plain", "json"])));
    }
}
