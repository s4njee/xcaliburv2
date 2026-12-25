//! Build a report from xc's actual Test result. Until VER-1 supplies full
//! per-entry results, never synthesize successful rows for individual files.

use std::{
    collections::{HashMap, HashSet},
    fmt::Write as _,
    path::{Path, PathBuf},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use xc_core::{
    browse::EntryId,
    diagnostics::Warning,
    error::{ErrorKind, ErrorReport},
    job::{JobResult, Status},
    questions::Timestamp,
};

use crate::{browse::ArchiveSession, fmt, job_view::warning_text};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ResultKind {
    Summary,
    Error,
    Warning,
}

impl ResultKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Summary => "Summary",
            Self::Error => "Error",
            Self::Warning => "Warning",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Damage {
    Crc,
    Data,
}

impl Damage {
    pub fn label(self) -> &'static str {
        match self {
            Self::Crc => "CRC error",
            Self::Data => "Damaged",
        }
    }
}

#[derive(Debug)]
pub struct TestRow {
    pub kind: ResultKind,
    pub member: Option<PathBuf>,
    pub size: Option<u64>,
    pub detail: String,
}

impl TestRow {
    pub fn file(&self) -> String {
        self.member.as_ref().map_or_else(
            || "Archive".into(),
            |path| fmt::label(&path.to_string_lossy()),
        )
    }

    pub fn size_label(&self) -> String {
        self.size.map_or_else(|| fmt::UNKNOWN.into(), fmt::size)
    }
}

#[derive(Debug)]
pub struct TestReport {
    pub status: Status,
    pub checked: u64,
    pub total: u64,
    pub tested_at: String,
    pub duration: Duration,
    pub rows: Vec<TestRow>,
    damage: HashMap<EntryId, Damage>,
}

impl TestReport {
    pub fn build(
        session: &ArchiveSession,
        result: &JobResult,
        interrupted: Option<&Path>,
        at: SystemTime,
    ) -> Self {
        let mut details = Vec::new();
        for failure in &result.failed {
            // The error that ended the test names its member too, and is added below.
            if result
                .error
                .as_ref()
                .is_some_and(|error| error.member.as_ref() == Some(&failure.path))
                && result.status != Status::Cancelled
            {
                continue;
            }
            details.push((failure.reason.clone(), Some(failure.path.clone())));
        }
        if let Some(error) = &result.error
            && result.status != Status::Cancelled
        {
            let typed = error.member.as_ref().or(match &error.kind {
                ErrorKind::Corrupt { entry, .. } => entry.as_ref(),
                _ => None,
            });
            let at_entry = matches!(error.kind, ErrorKind::Corrupt { .. } | ErrorKind::Truncated);
            details.push((
                error.clone(),
                typed.cloned().or_else(|| {
                    at_entry
                        .then_some(interrupted)
                        .flatten()
                        .map(Path::to_owned)
                }),
            ));
        }
        let paths: HashSet<_> = details
            .iter()
            .filter_map(|(_, path)| path.clone())
            .collect();
        let by_path = session.test_members(&paths);
        let mut damage = HashMap::new();
        let mut rows = vec![TestRow {
            kind: ResultKind::Summary,
            member: None,
            size: None,
            detail: if result.status == Status::Succeeded {
                format!("All {} items OK", fmt::count(result.entries))
            } else {
                format!("{} checked", item_count(result.entries))
            },
        }];
        for (error, path) in details {
            let indexed = path
                .as_ref()
                .and_then(|path| by_path.get(path))
                .copied()
                .flatten();
            if let Some((entry, _)) = indexed
                && let Some(kind) = damage_from(&error)
            {
                damage.insert(entry, kind);
            }
            rows.push(TestRow {
                kind: ResultKind::Error,
                member: path,
                size: indexed.map(|(_, size)| size),
                detail: fmt::label(&error.message),
            });
        }
        rows.extend(result.warnings.iter().map(|warning| TestRow {
            kind: ResultKind::Warning,
            member: match warning {
                Warning::ArchiveContainsItself { path }
                | Warning::OtherFilesystem { path }
                | Warning::AttributeNotStored { path, .. }
                | Warning::SelinuxRead { path, .. }
                | Warning::SelinuxWrite { path, .. } => Some(path.clone()),
                _ => None,
            },
            size: None,
            detail: fmt::label(&warning_text(warning)),
        }));
        let tested_at = at
            .duration_since(UNIX_EPOCH)
            .ok()
            .and_then(|epoch| {
                fmt::date(Timestamp {
                    seconds: epoch.as_secs().try_into().ok()?,
                    nanoseconds: epoch.subsec_nanos(),
                })
            })
            .unwrap_or_else(|| fmt::UNKNOWN.into());
        Self {
            status: result.status,
            checked: result.entries,
            total: session.info.entries,
            tested_at,
            duration: result.duration,
            rows,
            damage,
        }
    }

    pub fn damage(&self, entry: EntryId) -> Option<Damage> {
        self.damage.get(&entry).copied()
    }

    pub fn errors(&self) -> usize {
        self.rows
            .iter()
            .filter(|row| row.kind == ResultKind::Error)
            .count()
    }

    pub fn headline(&self) -> String {
        if self.status == Status::Succeeded {
            return format!("All {} items OK", fmt::count(self.checked));
        }
        let state = match self.status {
            Status::Cancelled => "Test cancelled",
            Status::Failed => "Test failed",
            Status::Partial => "Test completed with errors",
            Status::Succeeded => unreachable!(),
        };
        format!(
            "{state} · {} of {} items checked",
            fmt::count(self.checked),
            fmt::count(self.total)
        )
    }

    pub fn visible_rows(&self, problems_only: bool) -> impl Iterator<Item = &TestRow> {
        self.rows
            .iter()
            .filter(move |row| !problems_only || row.kind != ResultKind::Summary)
    }

    pub fn plain_text(&self, archive: &Path, problems_only: bool) -> String {
        let mut out = format!(
            "{}\n{}\nTested {} in {}.\n\nResult\tFile\tSize\tDetail\n",
            fmt::label(&archive.to_string_lossy()),
            self.headline(),
            self.tested_at,
            self.duration_label()
        );
        for row in self.visible_rows(problems_only) {
            let _ = writeln!(
                &mut out,
                "{}\t{}\t{}\t{}",
                row.kind.label(),
                row.file(),
                row.size_label(),
                row.detail
            );
        }
        out
    }

    pub fn duration_label(&self) -> String {
        let secs = self.duration.as_secs_f64();
        if secs < 1.0 {
            format!("{} ms", self.duration.as_millis())
        } else {
            format!("{secs:.1} s")
        }
    }
}

pub fn item_count(count: u64) -> String {
    let noun = if count == 1 { "item" } else { "items" };
    format!("{} {noun}", fmt::count(count))
}

fn damage_from(report: &ErrorReport) -> Option<Damage> {
    match report.kind {
        ErrorKind::Corrupt { .. } if report.message.to_ascii_lowercase().contains("crc") => {
            Some(Damage::Crc)
        }
        ErrorKind::Corrupt { .. } | ErrorKind::Truncated => Some(Damage::Data),
        _ => None,
    }
}
