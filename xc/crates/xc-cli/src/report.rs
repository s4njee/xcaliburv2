//! `--json` and `--jsonl`: what a command did, on stdout (SCR-2, `docs/json.md`).
//!
//! `--json` writes one document when the command ends, also when it fails. `--jsonl` writes a line for
//! each entry and warning as it comes, and the document as the last line, without the warnings.
//! Every document has a schema in `docs/`, and a change that it does not allow needs a new
//! [`VERSION`].

use crate::diagnostics::{Diagnostic, ErrorReport};
use crate::progress::Kind;
use serde::Serialize;
use std::collections::HashMap;
use std::io::{self, Write};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Instant;
use xc_core::job::{Damage, ExtractSummary};
use xc_core::progress::{EntryOutcome, Event, Meter, Observer, Progress};

/// The version of every JSON document that xc writes.
pub const VERSION: u32 = 1;

/// The forms of a report.
#[derive(clap::Args, Clone, Copy, Default)]
#[group(id = "report", multiple = false)]
pub struct Options {
    /// Write what was done as one JSON document on stdout. See docs/json.md.
    #[arg(long)]
    json: bool,
    /// Write a JSON line for each entry and warning, and one for the whole at the end.
    #[arg(long)]
    jsonl: bool,
}

impl Options {
    pub fn given(self) -> bool {
        self.json || self.jsonl
    }
}

/// A document with its version in front.
#[derive(Serialize)]
pub struct Versioned<T> {
    schema_version: u32,
    #[serde(flatten)]
    document: T,
}

pub fn versioned<T>(document: T) -> Versioned<T> {
    Versioned {
        schema_version: VERSION,
        document,
    }
}

/// A path as text, and as bytes when the text can't say it.
#[derive(Serialize)]
struct Name {
    path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    raw_path: Option<Vec<u8>>,
}

impl From<&Path> for Name {
    fn from(path: &Path) -> Self {
        Self {
            path: path.to_string_lossy().into_owned(),
            raw_path: path
                .to_str()
                .is_none()
                .then(|| path.as_os_str().as_bytes().to_owned()),
        }
    }
}

#[derive(Serialize)]
struct Item {
    #[serde(rename = "type", skip_serializing_if = "Option::is_none")]
    kind: Option<&'static str>,
    #[serde(flatten)]
    name: Name,
    /// `done`, `failed` or `skipped`, and in a dry run what would be done.
    outcome: &'static str,
    size: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    destination: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    reason: Option<String>,
}

#[derive(Serialize)]
struct Warning {
    #[serde(rename = "type", skip_serializing_if = "Option::is_none")]
    line: Option<&'static str>,
    kind: String,
    message: String,
}

/// What an extraction did to the files at the destination.
#[derive(Clone, Copy, Serialize)]
struct Changes {
    written: u64,
    unchanged: u64,
    skipped: u64,
    renamed: u64,
    backed_up: u64,
    /// By `--sync`.
    removed: u64,
}

#[derive(Serialize)]
struct Document<'a> {
    schema_version: u32,
    #[serde(rename = "type", skip_serializing_if = "Option::is_none")]
    kind: Option<&'static str>,
    command: &'a str,
    success: bool,
    exit_code: i32,
    dry_run: bool,
    archive: &'a str,
    /// Where an extraction went, or the archive that a conversion wrote.
    output: Option<&'a str>,
    entries: u64,
    input_bytes: u64,
    output_bytes: u64,
    elapsed_ms: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    changes: Option<Changes>,
    #[serde(skip_serializing_if = "Option::is_none")]
    plan: Option<&'a [Item]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    damaged: Option<&'a [DamagedMember]>,
    warning_count: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    warnings: Option<&'a [Warning]>,
    error: Option<&'a ErrorReport>,
}

/// A member that a test found damaged.
#[derive(Serialize)]
struct DamagedMember {
    #[serde(flatten)]
    name: Name,
    code: &'static str,
    message: String,
}

struct Report {
    lines: bool,
    command: &'static str,
    archive: String,
    output: Option<String>,
    started: Instant,
    dry_run: bool,
    meter: Meter,
    counted: Option<u64>,
    changes: Option<Changes>,
    /// The bytes an extraction wrote, which its progress does not count.
    written: Option<u64>,
    plan: Vec<Item>,
    damaged: Vec<DamagedMember>,
    warnings: Vec<Warning>,
    warning_count: u64,
    error: Option<ErrorReport>,
    /// Why a line could not be written.
    unwritten: Option<io::Error>,
    ended: bool,
}

static REPORT: OnceLock<Mutex<Report>> = OnceLock::new();
/// `--error-format=json`.
static JSON_ERRORS: AtomicBool = AtomicBool::new(false);

pub fn on() -> bool {
    REPORT.get().is_some()
}

pub fn json_errors() -> bool {
    JSON_ERRORS.load(Ordering::Relaxed)
}

pub fn use_json_errors() {
    JSON_ERRORS.store(true, Ordering::Relaxed);
}

/// Whether a command line that could not be read asks for `--error-format=json`.
pub fn asked_for_json_errors() -> bool {
    let args: Vec<_> = std::env::args_os().collect();
    args.iter().any(|arg| arg == "--error-format=json")
        || args
            .windows(2)
            .any(|pair| pair[0] == "--error-format" && pair[1] == "json")
}

fn with(f: impl FnOnce(&mut Report)) {
    if let Some(report) = REPORT.get() {
        f(&mut report
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()));
    }
}

/// Start the report of `command`, if one was asked for.
pub fn start(options: Options, command: &'static str, archive: &Path, output: Option<&Path>) {
    if !options.given() {
        return;
    }
    let now = Instant::now();
    let _ = REPORT.set(Mutex::new(Report {
        lines: options.jsonl,
        command,
        archive: if command == "create" {
            crate::target(archive)
        } else {
            crate::input_name(archive)
        },
        output: output.map(|path| path.to_string_lossy().into_owned()),
        started: now,
        dry_run: false,
        meter: Meter::new(now),
        counted: None,
        changes: None,
        written: None,
        plan: Vec::new(),
        damaged: Vec::new(),
        warnings: Vec::new(),
        warning_count: 0,
        error: None,
        unwritten: None,
        ended: false,
    }));
}

fn write_line(value: &impl Serialize) -> io::Result<()> {
    let mut line = serde_json::to_vec(value)?;
    line.push(b'\n');
    let mut out = io::stdout().lock();
    out.write_all(&line)?;
    out.flush()
}

impl Report {
    fn line(&mut self, value: &impl Serialize) {
        if self.unwritten.is_none() {
            self.unwritten = write_line(value).err();
        }
    }

    fn item(&mut self, mut item: Item) {
        if self.lines {
            item.kind = Some("entry");
            self.line(&item);
        } else if self.dry_run {
            self.plan.push(item);
        }
    }
}

/// Where an extraction goes, once it is known.
pub fn output(path: &Path) {
    with(|report| report.output = Some(path.to_string_lossy().into_owned()));
}

/// Nothing is written: the entries say what would be done.
pub fn dry_run() {
    with(|report| report.dry_run = true);
}

/// An entry of a dry run.
pub fn planned(
    path: &Path,
    outcome: &'static str,
    size: Option<u64>,
    destination: Option<&Path>,
    reason: Option<String>,
) {
    with(|report| {
        report.counted = Some(report.counted.unwrap_or(0) + 1);
        report.item(Item {
            kind: None,
            name: path.into(),
            outcome,
            size,
            destination: destination.map(|path| path.to_string_lossy().into_owned()),
            reason,
        });
    });
}

/// Something that `--sync` removed.
pub fn removed(path: &Path) {
    with(|report| {
        if let Some(changes) = &mut report.changes {
            changes.removed += 1;
        }
        report.item(Item {
            kind: None,
            name: path.into(),
            outcome: "removed",
            size: None,
            destination: None,
            reason: None,
        });
    });
}

pub fn warning(kind: &str, message: &str) {
    with(|report| {
        report.warning_count += 1;
        let mut warning = Warning {
            line: None,
            kind: kind.to_owned(),
            message: message.to_owned(),
        };
        if report.lines {
            warning.line = Some("warning");
            report.line(&warning);
        } else {
            report.warnings.push(warning);
        }
    });
}

pub fn extracted(summary: &ExtractSummary) {
    with(|report| {
        report.counted = Some(summary.entries);
        report.written = Some(summary.bytes);
        report.changes = Some(Changes {
            written: summary.entries,
            unchanged: summary.unchanged as u64,
            skipped: summary.skipped as u64,
            renamed: summary.renamed as u64,
            backed_up: summary.backed_up as u64,
            removed: 0,
        });
    });
}

/// What `add`, `mv` and `rm` did.
pub fn edited(written: usize, renamed: usize, removed: usize) {
    with(|report| {
        report.counted = Some((written + renamed + removed) as u64);
        report.changes = Some(Changes {
            written: written as u64,
            unchanged: 0,
            skipped: 0,
            renamed: renamed as u64,
            backed_up: 0,
            removed: removed as u64,
        });
    });
}

/// How many entries were stored, tested or converted.
pub fn counted(entries: u64) {
    with(|report| report.counted = Some(entries));
}

pub fn damaged(damage: &Damage) {
    with(|report| {
        report
            .damaged
            .extend(damage.members.iter().map(|member| DamagedMember {
                name: member.path.as_path().into(),
                code: member.reason.kind.code(),
                message: member.reason.message.clone(),
            }));
    });
}

pub fn error(error: &Diagnostic) {
    with(|report| report.error = Some(error.report_of()));
}

/// Write the document. Returns an error when stdout did not take all of the report.
pub fn finish(exit_code: i32) -> io::Result<()> {
    let mut result = Ok(());
    with(|report| {
        if std::mem::replace(&mut report.ended, true) {
            return;
        }
        let undone = report.error.as_ref().is_some_and(|error| error.undone);
        // What a job that failed counted at its start is not what it did.
        let counted = report
            .counted
            .filter(|_| exit_code == 0 || report.changes.is_some());
        let document = Document {
            schema_version: VERSION,
            kind: report.lines.then_some("summary"),
            command: report.command,
            success: exit_code == 0,
            exit_code,
            dry_run: report.dry_run,
            archive: &report.archive,
            output: report.output.as_deref(),
            entries: match counted {
                _ if undone => 0,
                Some(counted) => counted,
                None => report.meter.entries_done,
            },
            input_bytes: report.meter.input,
            output_bytes: match report.written {
                _ if undone => 0,
                Some(bytes) => bytes,
                None => report.meter.output,
            },
            elapsed_ms: report.started.elapsed().as_millis() as u64,
            changes: report.changes,
            plan: (report.dry_run && !report.lines).then_some(&report.plan),
            damaged: (report.command == "test").then_some(&report.damaged),
            warning_count: report.warning_count,
            warnings: (!report.lines).then_some(&report.warnings),
            error: report.error.as_ref(),
        };
        // After a line that was lost, the end would look like the end of a whole report.
        result = match &report.unwritten {
            None => write_line(&document),
            Some(error) => Err(error.kind().into()),
        };
    });
    result
}

/// `progress`, also seen by the report.
pub fn observe(progress: &Progress, kind: Kind) -> Progress {
    with(|report| report.meter = Meter::new(Instant::now()));
    progress.also(Arc::new(Observe {
        // Planning reads the entries once before the work.
        items: kind != Kind::Inspection,
        started: Mutex::default(),
    }))
}

struct Observe {
    items: bool,
    started: Mutex<HashMap<u64, (PathBuf, Option<u64>)>>,
}

impl Observer for Observe {
    fn event(&self, event: Event) {
        let mut started = self
            .started
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        with(|report| {
            report.meter.apply(&event, Instant::now());
            match event {
                Event::EntryStarted { id, path, size } if self.items && report.lines => {
                    started.insert(id, (path, size));
                }
                Event::EntryFinished { id, outcome, .. } => {
                    let Some((path, size)) = started.remove(&id) else {
                        return;
                    };
                    report.item(Item {
                        kind: None,
                        name: path.as_path().into(),
                        outcome: match outcome {
                            EntryOutcome::Done => "done",
                            EntryOutcome::Failed => "failed",
                            EntryOutcome::Skipped => "skipped",
                            _ => "other",
                        },
                        size,
                        destination: None,
                        reason: None,
                    });
                }
                _ => {}
            }
        });
    }
}
