//! What people and programs see on stdout and stderr.

use crate::cli::Options;
use std::fmt::Write as _;
use std::io::{self, IsTerminal, Write};
use std::time::{Duration, Instant};
use xb_core::job::{Event, JobResult};
use xb_core::prune::Report;
use xb_core::retention::Decision;
use xb_core::snapshots::{Group, GroupBy, Summary};

const REFRESH: Duration = Duration::from_millis(200);

/// Names come from file systems and repositories, so they cannot be trusted
/// to leave the terminal alone.
pub fn clean(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        // Also the characters that change the direction of the text.
        if c.is_control() || matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}') {
            out.extend(c.escape_default());
        } else {
            out.push(c);
        }
    }
    out
}

pub fn size(bytes: u64) -> String {
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < 5 {
        value /= 1024.0;
        unit += 1;
    }
    match unit {
        0 => format!("{bytes} B"),
        _ => format!("{value:.1} {}iB", [' ', 'K', 'M', 'G', 'T', 'P'][unit]),
    }
}

pub fn json(value: &impl serde::Serialize) -> io::Result<()> {
    let mut out = io::stdout().lock();
    serde_json::to_writer(&mut out, value)?;
    writeln!(out)?;
    out.flush()
}

fn local(time: &Summary) -> String {
    time.instant()
        .to_zoned(jiff::tz::TimeZone::system())
        .strftime("%Y-%m-%d %H:%M:%S")
        .to_string()
}

fn names(snapshot: &Summary) -> Vec<String> {
    let paths = snapshot.paths.iter();
    paths.map(|path| clean(&path.0.to_string_lossy())).collect()
}

/// Columns as wide as their widest cell. The last one can be of any length.
fn table(rows: &[Vec<String>], out: &mut String) {
    let columns = rows.iter().map(Vec::len).max().unwrap_or(0);
    let widths: Vec<usize> = (0..columns)
        .map(|column| {
            let cells = rows.iter().filter_map(|row| row.get(column));
            cells.map(|cell| cell.chars().count()).max().unwrap_or(0)
        })
        .collect();
    for row in rows {
        let mut line = String::new();
        for (cell, width) in row.iter().zip(&widths) {
            let _ = write!(line, "{cell:width$}  ");
        }
        out.push_str(line.trim_end());
        out.push('\n');
    }
}

fn rows(snapshots: &[Summary], compact: bool) -> Vec<Vec<String>> {
    let titles: &[&str] = if compact {
        &["ID", "Time", "Host", "Tags"]
    } else {
        &["ID", "Time", "Host", "Tags", "Files", "Size", "Paths"]
    };
    let mut rows = vec![
        titles
            .iter()
            .map(|&title| title.to_owned())
            .collect::<Vec<_>>(),
    ];
    for snapshot in snapshots {
        let mut row = vec![
            snapshot.short_id().to_owned(),
            local(snapshot),
            clean(&snapshot.host),
            clean(&snapshot.tags.join(",")),
        ];
        if !compact {
            let mut paths = names(snapshot).into_iter();
            row.extend([
                snapshot.files.to_string(),
                size(snapshot.bytes),
                paths.next().unwrap_or_default(),
            ]);
            rows.push(row);
            // More paths go below the first.
            rows.extend(paths.map(|path| {
                let mut row = vec![String::new(); 6];
                row.push(path);
                row
            }));
            if !snapshot.description.is_empty() {
                let mut row = vec![String::new(); 6];
                row.push(format!("\"{}\"", clean(&snapshot.description)));
                rows.push(row);
            }
        } else {
            rows.push(row);
        }
    }
    rows
}

fn title(group: &Group) -> String {
    let mut parts = Vec::new();
    if let Some(host) = &group.host {
        parts.push(format!("host {}", clean(host)));
    }
    if let Some(paths) = &group.paths {
        let paths: Vec<_> = paths
            .iter()
            .map(|path| clean(&path.to_string_lossy()))
            .collect();
        parts.push(format!("paths {}", paths.join(", ")));
    }
    if let Some(tags) = &group.tags {
        parts.push(if tags.is_empty() {
            "no tags".into()
        } else {
            format!("tags {}", clean(&tags.join(",")))
        });
    }
    if parts.is_empty() {
        "all snapshots".into()
    } else {
        parts.join("; ")
    }
}

pub fn snapshots(
    found: Vec<Summary>,
    by: Option<GroupBy>,
    compact: bool,
    as_json: bool,
) -> io::Result<()> {
    if as_json {
        let Some(by) = by else {
            return json(&found);
        };
        let groups: Vec<_> = by
            .split(found)
            .into_iter()
            .map(|(group, snapshots)| serde_json::json!({"group": group, "snapshots": snapshots}))
            .collect();
        return json(&groups);
    }
    let mut text = String::new();
    let count = found.len();
    match by {
        _ if count == 0 => {}
        None => table(&rows(&found, compact), &mut text),
        Some(by) => {
            for (group, members) in by.split(found) {
                let _ = writeln!(text, "Snapshots of {}:", title(&group));
                table(&rows(&members, compact), &mut text);
                text.push('\n');
            }
        }
    }
    let noun = if count == 1 { "snapshot" } else { "snapshots" };
    let _ = writeln!(text, "{count} {noun}");
    io::stdout().lock().write_all(text.as_bytes())
}

/// What `forget` keeps and why, and what goes.
pub fn forget(plan: &[(Group, Vec<Decision>)], dry_run: bool, as_json: bool) -> io::Result<()> {
    let split = |decisions: &[Decision]| {
        decisions
            .iter()
            .cloned()
            .partition::<Vec<_>, _>(Decision::is_kept)
    };
    if as_json {
        let groups: Vec<_> = plan
            .iter()
            .map(|(group, decisions)| {
                let (kept, gone) = split(decisions);
                let kept: Vec<_> = kept
                    .iter()
                    .map(|kept| {
                        serde_json::json!({"snapshot": kept.snapshot, "reasons": kept.reasons})
                    })
                    .collect();
                let gone: Vec<_> = gone.iter().map(|gone| &gone.snapshot).collect();
                serde_json::json!({"group": group, "keep": kept, "remove": gone})
            })
            .collect();
        return json(&serde_json::json!({"dry_run": dry_run, "groups": groups}));
    }
    let mut text = String::new();
    let mut total = 0;
    for (group, decisions) in plan {
        let (kept, gone) = split(decisions);
        total += gone.len();
        let _ = writeln!(text, "Snapshots of {}:", title(group));
        for (word, decisions) in [("Keep", kept), ("Forget", gone)] {
            if decisions.is_empty() {
                continue;
            }
            let _ = writeln!(text, "{word} {}:", decisions.len());
            let mut titles = vec!["ID", "Time", "Host", "Tags", "Paths"];
            if word == "Keep" {
                titles.push("Reasons");
            }
            let mut lines = vec![titles.into_iter().map(str::to_owned).collect::<Vec<_>>()];
            for Decision { snapshot, reasons } in &decisions {
                let mut line = vec![
                    snapshot.short_id().to_owned(),
                    local(snapshot),
                    clean(&snapshot.host),
                    clean(&snapshot.tags.join(",")),
                    names(snapshot).join(", "),
                ];
                if !reasons.is_empty() {
                    line.push(clean(&reasons.join(", ")));
                }
                lines.push(line);
            }
            table(&lines, &mut text);
        }
        text.push('\n');
    }
    let noun = if total == 1 { "snapshot" } else { "snapshots" };
    let _ = match (total, dry_run) {
        (0, _) => writeln!(text, "There is nothing to forget"),
        (_, true) => writeln!(text, "{total} {noun} would be forgotten"),
        (_, false) => writeln!(text, "Forgot {total} {noun}. Prune frees the space"),
    };
    io::stdout().lock().write_all(text.as_bytes())
}

fn count(number: u64, noun: &str) -> String {
    let s = if number == 1 { "" } else { "s" };
    format!("{number} {noun}{s}")
}

fn pruned(report: &Report) -> String {
    let (delete, pack) = if report.dry_run {
        ("Would delete", "Would pack again")
    } else {
        ("Deleted", "Packed again")
    };
    let mut text = String::new();
    if report.repacked_parts > 0 {
        let _ = writeln!(
            text,
            "{pack} {}, {}. New IDs for {}",
            count(report.repacked_parts, "part"),
            size(report.repacked_bytes),
            count(report.rewritten_snapshots, "snapshot"),
        );
    }
    let _ = writeln!(
        text,
        "{delete} {} and {}, {}",
        count(report.deleted_snapshots, "snapshot"),
        count(report.deleted_parts, "part"),
        size(report.deleted_bytes)
    );
    if let Some(until) = &report.waiting_until {
        let until = until.parse().map_or_else(
            |_| until.clone(),
            |time: jiff::Timestamp| {
                let time = time.to_zoned(jiff::tz::TimeZone::system());
                time.strftime("%Y-%m-%d %H:%M").to_string()
            },
        );
        let _ = writeln!(
            text,
            "{} more, {}, can go when prune runs after {until}",
            count(report.waiting_parts, "part"),
            size(report.waiting_bytes)
        );
    }
    let _ = writeln!(
        text,
        "{} in {}, {}",
        count(report.snapshots, "snapshot"),
        count(report.parts, "part"),
        size(report.bytes)
    );
    text
}

/// The events of a job, as JSON or for people.
pub struct Events<'a> {
    options: &'a Options,
    /// A line on the terminal that is written over again and again.
    live: bool,
    shown: bool,
    last: Instant,
    entries: u64,
    bytes: u64,
    saved: u64,
    pruned: bool,
}

impl<'a> Events<'a> {
    pub fn new(options: &'a Options) -> Self {
        Self {
            options,
            live: !options.json && !options.quiet && io::stderr().is_terminal(),
            shown: false,
            last: Instant::now(),
            entries: 0,
            bytes: 0,
            saved: 0,
            pruned: false,
        }
    }

    fn clear(&mut self) {
        if std::mem::take(&mut self.shown) {
            eprint!("\r\x1b[K");
        }
    }

    fn progress(&mut self) {
        if self.live && self.last.elapsed() >= REFRESH {
            eprint!("\r\x1b[K{} entries, {}", self.entries, size(self.bytes));
            self.shown = true;
            self.last = Instant::now();
        }
    }

    pub fn write(&mut self, event: &Event) -> io::Result<()> {
        if self.options.json {
            return json(event);
        }
        let quiet = self.options.quiet;
        let verbose = self.options.verbose;
        match event {
            Event::Warning(warning) => {
                self.clear();
                eprintln!("warning: {}", clean(&warning.message));
            }
            Event::Question(_) => self.clear(),
            Event::Bytes { input, .. } => {
                self.bytes = *input;
                self.progress();
            }
            Event::EntryFinished { entries_done, .. } => {
                self.entries = *entries_done;
                self.progress();
            }
            Event::Dedup { bytes_saved, .. } => self.saved = *bytes_saved,
            _ if quiet => {}
            Event::Phase(phase) if verbose > 0 => {
                self.clear();
                writeln!(io::stdout(), "{phase:?}")?;
            }
            Event::EntryStarted { path, .. } if verbose > 1 => {
                self.clear();
                writeln!(io::stdout(), "Processing {:?}", path.0)?;
            }
            Event::Pruned(report) => {
                self.clear();
                self.pruned = true;
                io::stdout().write_all(pruned(report).as_bytes())?;
            }
            Event::Finished(_) if self.pruned => {}
            Event::Finished(summary) => {
                self.clear();
                let noun = if summary.entries == 1 {
                    "entry"
                } else {
                    "entries"
                };
                writeln!(
                    io::stdout(),
                    "{} {noun} processed, {} in, {} out",
                    summary.entries,
                    size(summary.input),
                    size(summary.output)
                )?;
            }
            _ => {}
        }
        Ok(())
    }

    pub fn end(&mut self, result: &JobResult) -> io::Result<()> {
        self.clear();
        if self.options.json || self.options.quiet {
            return Ok(());
        }
        if self.saved > 0 {
            let saved = size(self.saved);
            writeln!(io::stdout(), "{saved} were in the repository already")?;
        }
        if let Some(snapshot) = &result.snapshot {
            writeln!(io::stdout(), "Saved snapshot {snapshot}")?;
        }
        if result.failed_entries > 0 {
            eprintln!("{} entries failed", result.failed_entries);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_and_names_are_fit_to_print() {
        assert_eq!(size(1023), "1023 B");
        assert_eq!(size(1536), "1.5 KiB");
        assert_eq!(size(u64::MAX), "16384.0 PiB");
        assert_eq!(clean("a\x1b[2Jb\nü\u{202e}"), "a\\u{1b}[2Jb\\nü\\u{202e}");
    }
}
