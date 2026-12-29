//! UI-neutral projection of the engine's event stream and final result.

use std::{
    collections::VecDeque,
    path::Path,
    sync::{Arc, mpsc::Sender},
    time::Instant,
};
use xc_core::{
    diagnostics::Warning,
    job::{EntryReport, JobResult, Status},
    progress::{EntryOutcome, Event, Meter},
    questions::Question,
};

use crate::jobs::JobUpdate;

pub(crate) const LOG_CAPACITY: usize = 10_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LogTag {
    Ok,
    Error,
    Warn,
    Skip,
    Info,
    Volume,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LogLine {
    pub tag: LogTag,
    pub text: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ProgressCounts {
    pub bytes_done: u64,
    pub bytes_total: Option<u64>,
    pub entries_done: u64,
    pub entries_total: Option<u64>,
}

impl ProgressCounts {
    pub fn percent(self) -> Option<u32> {
        let fraction = |done: u64, total: Option<u64>| {
            total
                .filter(|&total| total > 0)
                .map(|total| (100 * u128::from(done) / u128::from(total)).min(100) as u32)
        };
        fraction(self.bytes_done, self.bytes_total)
            .or_else(|| fraction(self.entries_done, self.entries_total))
    }
}

pub struct JobView {
    pub meter: Meter,
    pub entries_total: Option<u64>,
    pub completed_member_bytes: u64,
    failed_entries: usize,
    pub pending_question: Option<Question>,
    queued_questions: VecDeque<Question>,
    pub result: Option<Arc<JobResult>>,
    test_interrupted_member: Option<std::path::PathBuf>,
    events_dropped: bool,
    log: VecDeque<LogLine>,
    log_output: Option<Sender<LogLine>>,
    warnings: Vec<Warning>,
}

impl JobView {
    pub fn new(now: Instant) -> Self {
        Self {
            meter: Meter::new(now),
            entries_total: None,
            completed_member_bytes: 0,
            failed_entries: 0,
            pending_question: None,
            queued_questions: VecDeque::new(),
            result: None,
            test_interrupted_member: None,
            events_dropped: false,
            log: VecDeque::new(),
            log_output: None,
            warnings: Vec::new(),
        }
    }

    pub fn apply(&mut self, updates: impl IntoIterator<Item = JobUpdate>, now: Instant) {
        for update in updates {
            match update {
                JobUpdate::Event(event) => self.event(event, now),
                JobUpdate::Answered(id)
                    if self.pending_question.as_ref().is_some_and(|q| q.id == id) =>
                {
                    self.pending_question = self.queued_questions.pop_front();
                }
                JobUpdate::Answered(id) => self.queued_questions.retain(|q| q.id != id),
                JobUpdate::EventsDropped(count) => {
                    self.events_dropped = true;
                    self.push(
                        LogTag::Warn,
                        format!("The engine dropped {count} entry or byte events. This log may be incomplete."),
                    );
                }
                JobUpdate::Finished(result) => self.finish(result),
            }
        }
        self.meter.sample(now);
    }

    pub fn current_entry(&self) -> Option<&Path> {
        self.result.is_none().then_some(())?;
        self.meter
            .entry
            .as_ref()
            .filter(|entry| !entry.done)
            .map(|entry| entry.path.as_path())
    }

    pub fn status(&self) -> Option<Status> {
        self.result.as_ref().map(|result| result.status)
    }

    /// The entry xc was reading when a continuous Test event stream broke.
    /// When events were lost we cannot safely attribute a terminal error to it.
    pub fn test_interrupted_member(&self) -> Option<&Path> {
        self.test_interrupted_member.as_deref()
    }

    pub fn counts(&self, estimate: Option<(u64, u64)>) -> ProgressCounts {
        ProgressCounts {
            bytes_done: self.meter.input.max(self.completed_member_bytes),
            // Some archive listings, notably ZIP through the pinned
            // backend, don't know the unpacked sizes and report zero.
            bytes_total: self
                .meter
                .expected
                .filter(|&total| total > 0)
                .or_else(|| estimate.map(|(_, bytes)| bytes).filter(|&total| total > 0)),
            entries_done: self.meter.entries_done,
            entries_total: self
                .entries_total
                .or_else(|| estimate.map(|(entries, _)| entries)),
        }
    }

    pub fn warnings(&self) -> &[Warning] {
        &self.warnings
    }

    pub fn failed(&self) -> &[EntryReport] {
        self.result.as_ref().map_or(&[], |result| &result.failed)
    }

    pub fn problems(&self) -> usize {
        self.result
            .as_ref()
            .map_or(self.failed_entries, |result| result.failed.len())
    }

    pub fn log(&self) -> &VecDeque<LogLine> {
        &self.log
    }

    pub fn record_log(&mut self, output: Sender<LogLine>) {
        self.log_output = Some(output);
    }

    fn push(&mut self, tag: LogTag, text: String) {
        if self.log.len() == LOG_CAPACITY {
            self.log.pop_front();
        }
        let line = LogLine {
            tag,
            text: crate::fmt::label(&text),
        };
        if let Some(output) = &self.log_output
            && output.send(line.clone()).is_err()
        {
            self.log_output = None;
        }
        self.log.push_back(line);
    }

    fn event(&mut self, event: Event, now: Instant) {
        match &event {
            Event::Totals { entries, .. } => self.entries_total = *entries,
            Event::Phase(phase) => self.push(LogTag::Info, phase.label().into()),
            Event::EntryFinished { id, outcome, .. } => {
                if *outcome == EntryOutcome::Failed {
                    self.failed_entries = self.failed_entries.saturating_add(1);
                }
                if *outcome == EntryOutcome::Done
                    && let Some(size) = self
                        .meter
                        .entry
                        .as_ref()
                        .filter(|entry| entry.id == *id)
                        .and_then(|entry| entry.expected)
                {
                    self.completed_member_bytes = self.completed_member_bytes.saturating_add(size);
                }
                let name = self
                    .meter
                    .entry
                    .as_ref()
                    .filter(|entry| entry.id == *id)
                    .map_or_else(|| format!("Entry {id}"), |entry| display_path(&entry.path));
                let tag = match outcome {
                    EntryOutcome::Done => LogTag::Ok,
                    EntryOutcome::Failed => LogTag::Error,
                    EntryOutcome::Skipped => LogTag::Skip,
                    _ => LogTag::Info,
                };
                self.push(tag, name);
            }
            Event::Warning(warning) => {
                self.push(LogTag::Warn, warning_text(warning));
                self.warnings.push(warning.clone());
            }
            Event::Question(question) if self.pending_question.is_none() => {
                self.pending_question = Some(question.clone());
            }
            Event::Question(question)
                if !self
                    .pending_question
                    .as_ref()
                    .is_some_and(|q| q.id == question.id)
                    && !self.queued_questions.iter().any(|q| q.id == question.id) =>
            {
                self.queued_questions.push_back(question.clone());
            }
            _ => {}
        }
        self.meter.apply(&event, now);
    }

    fn finish(&mut self, result: Box<JobResult>) {
        if !self.events_dropped
            && self.meter.phase == xc_core::progress::Phase::Reading
            && result.status == Status::Failed
        {
            self.test_interrupted_member = self.current_entry().map(Path::to_owned);
        }
        let label = match result.status {
            Status::Succeeded => (LogTag::Ok, "Complete"),
            Status::Partial => (LogTag::Warn, "Completed with errors"),
            Status::Cancelled => (LogTag::Info, "Cancelled"),
            Status::Failed => (LogTag::Error, "Failed"),
        };
        if let Some(error) = &result.error {
            self.push(label.0, error.to_string());
        }
        for report in &result.failed {
            self.push(
                LogTag::Error,
                format!("{}: {}", display_path(&report.path), report.reason),
            );
        }
        self.push(label.0, label.1.into());
        self.log_output = None;
        self.pending_question = None;
        self.queued_questions.clear();
        self.meter.entry = None;
        self.result = Some(Arc::new(*result));
    }
}

// Convert bytes only for display. Escape control characters so a name occupies one log line.
fn display_path(path: &Path) -> String {
    let name = path.to_string_lossy();
    if !name.chars().any(char::is_control) {
        return name.into_owned();
    }
    let mut escaped = String::with_capacity(name.len());
    for ch in name.chars() {
        if ch.is_control() {
            escaped.extend(ch.escape_default());
        } else {
            escaped.push(ch);
        }
    }
    escaped
}

/// Describe an engine warning for job logs and result summaries.
pub fn warning_text(warning: &Warning) -> String {
    match warning {
        Warning::ArchiveContainsItself { path } => {
            format!("Skipped the output archive: {}", display_path(path))
        }
        Warning::OtherFilesystem { path } => {
            format!("Skipped a different filesystem: {}", display_path(path))
        }
        Warning::AttributeNotStored { path, name, reason } if name == "Zone.Identifier" => {
            format!(
                "Could not preserve Mark of the Web on {}. {reason}",
                display_path(path)
            )
        }
        Warning::AttributeNotStored { path, name, reason } => {
            format!("Left {name} out of {}: {reason}", display_path(path))
        }
        Warning::SelinuxRead { path, reason, .. } => format!(
            "Could not read SELinux context for {}: {reason}",
            display_path(path)
        ),
        Warning::SelinuxWrite { path, reason, .. } => format!(
            "Could not restore SELinux context for {}: {reason}",
            display_path(path)
        ),
        _ => "The archive engine reported a warning".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use xc_core::progress::Phase;

    #[test]
    fn logs_are_bounded_and_paths_are_single_line() {
        let now = Instant::now();
        let mut view = JobView::new(now);
        view.apply([JobUpdate::Event(Event::Phase(Phase::Extracting))], now);
        view.apply(
            (0..LOG_CAPACITY).map(|_| JobUpdate::Event(Event::Phase(Phase::Scanning))),
            now,
        );
        assert_eq!(view.log().len(), LOG_CAPACITY);
        assert_eq!(view.log().front().unwrap().text, "Scanning");
        assert_eq!(display_path(Path::new("line\nbreak")), r"line\nbreak");
    }

    #[test]
    fn dropped_engine_events_are_reported_in_both_logs() {
        let now = Instant::now();
        let mut view = JobView::new(now);
        let (send, receive) = std::sync::mpsc::channel();
        view.record_log(send);
        view.apply([JobUpdate::EventsDropped(9)], now);
        let warning = receive.try_recv().unwrap();
        assert_eq!(warning.tag, LogTag::Warn);
        assert!(warning.text.contains("dropped 9"));
        assert_eq!(view.log().back(), Some(&warning));
    }

    #[test]
    fn queued_questions_keep_their_order_and_ignore_repeats() {
        use xc_core::questions::{QuestionId, QuestionKind};
        let now = Instant::now();
        let mut view = JobView::new(now);
        let question = |id| Question {
            id: QuestionId(id),
            kind: QuestionKind::Password {
                archive: "fixture.zip".into(),
                member: None,
                attempt: 1,
                headers_encrypted: true,
            },
        };
        view.apply(
            [1, 2, 2, 1, 3].map(|id| JobUpdate::Event(Event::Question(question(id)))),
            now,
        );
        assert_eq!(view.pending_question, Some(question(1)));
        view.apply([JobUpdate::Answered(QuestionId(1))], now);
        assert_eq!(view.pending_question, Some(question(2)));
        view.apply([JobUpdate::Answered(QuestionId(2))], now);
        assert_eq!(view.pending_question, Some(question(3)));
        view.apply([JobUpdate::Answered(QuestionId(3))], now);
        assert!(view.pending_question.is_none());
    }

    #[test]
    fn unavailable_byte_estimate_uses_entry_counts_without_a_false_zero() {
        let mut view = JobView::new(Instant::now());
        view.meter.input = 2_000;
        view.meter.entries_done = 2;
        let counts = view.counts(Some((3, 0)));
        assert_eq!(counts.bytes_done, 2_000);
        assert_eq!(counts.bytes_total, None);
        assert_eq!(counts.percent(), Some(66));
        assert_eq!(view.counts(None).percent(), None);
        assert_eq!(view.counts(Some((3, 4_000))).percent(), Some(50));
    }
}
