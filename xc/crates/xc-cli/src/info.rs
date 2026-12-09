//! `xc info`: facts about a whole archive (backlog BRW-5).

use crate::progress;
use crate::theme::{Role, Theme};
use serde::Serialize;
use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::io::IsTerminal;
use std::os::unix::ffi::OsStrExt;
use std::path::{Component, Path};
use xc_core::Result;
use xc_core::archive::Format;
use xc_core::browse::{ArchiveIndex, ArchiveInfo, EntryKind, OpenOptions};

const HIGH_EXPANSION: f64 = 100.0;

#[derive(Serialize, Default)]
struct Warning {
    count: u64,
    examples: Vec<String>,
}
impl Warning {
    fn add(&mut self, name: &str) {
        self.count += 1;
        if self.examples.len() < 5 {
            self.examples.push(name.to_owned());
        }
    }
}

#[derive(Serialize, Default)]
struct Safety {
    absolute_paths: Warning,
    parent_paths: Warning,
    outside_links: Warning,
    expansion_ratio: Option<f64>,
    high_expansion: bool,
}

#[derive(Serialize)]
struct Largest {
    name: String,
    size: u64,
}

#[derive(Serialize, Default)]
struct FileType {
    files: u64,
    bytes: u64,
}

#[derive(Serialize)]
struct Extraction {
    layout: &'static str,
    top_level: Option<String>,
    would_spill_without_wrapper: bool,
}

#[derive(Serialize)]
struct Report {
    #[serde(flatten)]
    archive: ArchiveInfo,
    safety: Safety,
    extraction: Extraction,
    largest_members: Vec<Largest>,
    size_by_file_type: BTreeMap<String, FileType>,
    tar_dialect: Option<String>,
    zip_creator_tool: Option<String>,
}

fn analyse(index: &ArchiveIndex) -> Result<Report> {
    let archive = index.info();
    let mut safety = Safety::default();
    if archive.archive_size > 0 {
        let expansion = archive.unpacked_size as f64 / archive.archive_size as f64;
        safety.expansion_ratio = Some(expansion);
        safety.high_expansion = expansion >= HIGH_EXPANSION;
    }
    let mut largest_members: Vec<Largest> = Vec::new();
    let mut size_by_file_type: BTreeMap<String, FileType> = BTreeMap::new();
    for entry in index.entries() {
        xc_core::check_interrupt()?;
        let name = if index.format() == Format::Zip {
            Path::new(&entry.name)
        } else {
            Path::new(OsStr::from_bytes(&entry.raw_name))
        };
        let absolute = name.is_absolute();
        let parent = name.components().any(|part| part == Component::ParentDir);
        if absolute {
            safety.absolute_paths.add(&entry.name);
        }
        if parent {
            safety.parent_paths.add(&entry.name);
        }
        if let Some(target) = entry.link_target.as_deref().map(Path::new) {
            let outside = match entry.kind {
                EntryKind::Symlink => xc_core::entry::check_symlink(name, target).is_err(),
                EntryKind::Hardlink => xc_core::entry::stripped(target, 0).is_err(),
                _ => false,
            };
            if outside {
                safety
                    .outside_links
                    .add(&format!("{} -> {}", entry.name, target.display()));
            }
        }
        if entry.kind == EntryKind::File {
            let ext = name
                .extension()
                .and_then(OsStr::to_str)
                .filter(|value| !value.is_empty())
                .map(|value| format!(".{}", value.to_lowercase()))
                .unwrap_or_else(|| "(no extension)".into());
            let category = size_by_file_type.entry(ext).or_default();
            category.files = category.files.saturating_add(1);
            category.bytes = category.bytes.saturating_add(entry.size);
            let at = largest_members.partition_point(|other| {
                other.size > entry.size || (other.size == entry.size && other.name <= entry.name)
            });
            if at < 5 {
                largest_members.insert(
                    at,
                    Largest {
                        name: entry.name,
                        size: entry.size,
                    },
                );
                largest_members.truncate(5);
            }
        }
    }
    let unsafe_paths = safety.absolute_paths.count > 0 || safety.parent_paths.count > 0;
    let (layout, top_level, would_spill_without_wrapper) = if unsafe_paths {
        ("unsafe_paths", None, false)
    } else {
        match crate::extract::layout(index, 0)? {
            crate::extract::Layout::Directory(name) => (
                "existing_top_level",
                Some(name.to_string_lossy().into_owned()),
                false,
            ),
            crate::extract::Layout::Wrap(reason) => {
                ("new_directory", None, reason.contains("several"))
            }
            crate::extract::Layout::Empty => ("empty", None, false),
        }
    };
    let tar_dialect = matches!(index.format(), Format::Tar(_))
        .then(|| archive.creator.clone())
        .flatten();
    Ok(Report {
        archive,
        safety,
        extraction: Extraction {
            layout,
            top_level,
            would_spill_without_wrapper,
        },
        largest_members,
        size_by_file_type,
        tar_dialect,
        zip_creator_tool: None,
    })
}

pub fn run(archive: &Path, json: bool, display: &progress::Display, no_pager: bool) -> Result<u64> {
    let options = OpenOptions::new().progress(display.progress().clone());
    let info = analyse(&ArchiveIndex::open_with(archive, &options)?)?;
    let tty = std::io::stdout().is_terminal();
    if tty {
        display.clear_live_rows();
    }
    crate::pager::automatic(no_pager, |mut out| {
        if json {
            serde_json::to_writer_pretty(&mut out, &info).map_err(std::io::Error::from)?;
            writeln!(out)?;
        } else {
            let theme = crate::theme::detect(tty);
            out.write_all(paint(&render_report(&info), &theme).as_bytes())?;
        }
        Ok(())
    })?;
    Ok(info.archive.entries)
}

/// `report` with its labels muted.
fn paint(report: &str, theme: &Theme) -> String {
    report
        .lines()
        .map(|line| match line.split_once(": ") {
            Some((label, value)) if !line.starts_with(' ') => {
                let spaces = value.len() - value.trim_start().len();
                format!(
                    "{}{}{}\n",
                    theme.paint(Role::Muted, &format!("{label}:")),
                    " ".repeat(spaces + 1),
                    value.trim_start()
                )
            }
            _ => format!("{line}\n"),
        })
        .collect()
}

/// A byte count, exact and then in binary units.
fn bytes(n: u64) -> String {
    let exact = if n == 1 {
        "1 byte".to_owned()
    } else {
        format!("{n} bytes")
    };
    if n < 1024 {
        return exact;
    }
    let mut value = n as f64;
    let mut unit = "B";
    for next in ["KiB", "MiB", "GiB", "TiB", "PiB"] {
        if value < 1024.0 {
            break;
        }
        value /= 1024.0;
        unit = next;
    }
    format!("{exact} ({value:.1} {unit})")
}

fn plural(n: u64, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// The report, one `Label: value` line per fact.
pub fn render(info: &ArchiveInfo) -> String {
    let mut lines: Vec<(&str, String)> = vec![(
        "Archive",
        crate::listing::safe(&info.path.to_string_lossy()),
    )];
    let solid = match info.solid {
        Some(true) => ", solid",
        Some(false) => "",
        None => ", solid or not: unknown",
    };
    let seekable = info
        .frames
        .map(|frames| format!(", seekable ({})", plural(frames, "frame", "frames")))
        .unwrap_or_default();
    lines.push(("Format", format!("{}{solid}{seekable}", info.format_name)));
    lines.push((
        "Entries",
        format!(
            "{} ({}, {})",
            info.entries,
            plural(info.files, "file", "files"),
            plural(info.directories, "directory", "directories")
        ),
    ));
    lines.push(("Unpacked", bytes(info.unpacked_size)));
    if let Some(packed) = info.packed_size {
        lines.push(("Packed", bytes(packed)));
    }
    let ratio = info
        .ratio
        .map(|ratio| format!(", {:.1}% of unpacked", ratio * 100.0))
        .unwrap_or_default();
    lines.push((
        "Archive size",
        format!("{}{ratio}", bytes(info.archive_size)),
    ));
    let encrypted = match (info.encrypted_headers, info.encrypted_entries) {
        (false, 0) => "no".to_owned(),
        (true, 0) => "the list of entries".to_owned(),
        (headers, n) => format!(
            "{}{}",
            plural(n, "entry", "entries"),
            if headers {
                " and the list of entries"
            } else {
                ""
            }
        ),
    };
    lines.push(("Encrypted", encrypted));
    if info.multi_volume {
        lines.push(("Volumes", "one volume of several".to_owned()));
    }
    if info.prefix > 0 {
        lines.push((
            "Prefix",
            format!("{} before the archive", bytes(info.prefix)),
        ));
    }
    if let Some(creator) = &info.creator {
        lines.push((
            if matches!(info.format, Format::Tar(_)) {
                "Tar dialect"
            } else {
                "Created by"
            },
            creator.clone(),
        ));
    }
    if let Some(comment) = &info.comment {
        // Keep the report one line per fact: indent a comment's later lines.
        let comment = comment
            .chars()
            .map(|c| if c.is_control() && c != '\n' { ' ' } else { c })
            .collect::<String>()
            .replace('\n', "\n              ");
        lines.push(("Comment", comment));
    }
    let mut out = String::new();
    for (label, value) in lines {
        out.push_str(&format!("{:<14}{value}\n", format!("{label}:")));
    }
    out
}

fn render_report(report: &Report) -> String {
    use std::fmt::Write;
    let safe = crate::listing::safe;
    let mut out = render(&report.archive);
    if report.archive.format == Format::Zip {
        let _ = writeln!(
            out,
            "ZIP tool:     {}",
            report.zip_creator_tool.as_deref().unwrap_or("not recorded")
        );
    }
    if let Some(size) = report.archive.largest_frame_size {
        let _ = writeln!(out, "Frame size:   {} maximum decoded", bytes(size));
    }
    if let Some(ratio) = report.safety.expansion_ratio {
        let _ = writeln!(out, "Expansion:    {ratio:.1}× archive size");
    }
    let destination = match report.extraction.layout {
        "existing_top_level" => format!(
            "keeps the top-level folder {}/",
            safe(report.extraction.top_level.as_deref().unwrap_or_default())
        ),
        "unsafe_paths" => "automatic extraction may refuse unsafe paths".into(),
        "empty" => "empty archive, uses a new directory".into(),
        _ if report.extraction.would_spill_without_wrapper => {
            "uses a new directory to keep top-level entries together".into()
        }
        _ => "uses a new directory".into(),
    };
    let _ = writeln!(out, "Extraction:   {destination}");
    for (label, warning) in [
        ("absolute paths", &report.safety.absolute_paths),
        ("parent paths (..)", &report.safety.parent_paths),
        (
            "links outside the destination",
            &report.safety.outside_links,
        ),
    ] {
        if warning.count > 0 {
            let _ = writeln!(out, "Warning:      {} {label}", warning.count);
            for name in &warning.examples {
                let _ = writeln!(out, "                {}", safe(name));
            }
        }
    }
    if report.safety.high_expansion {
        let _ = writeln!(
            out,
            "Warning:      high expansion ratio (at least {HIGH_EXPANSION:.0}×)"
        );
    }
    if !report.largest_members.is_empty() {
        let _ = writeln!(out, "Largest members:");
        for member in &report.largest_members {
            let _ = writeln!(out, "  {}  {}", bytes(member.size), safe(&member.name));
        }
        let mut types: Vec<_> = report.size_by_file_type.iter().collect();
        types.sort_by_key(|(name, kind)| (std::cmp::Reverse(kind.bytes), *name));
        let _ = writeln!(out, "Size by file type:");
        for (name, kind) in types {
            let _ = writeln!(
                out,
                "  {}  {} ({})",
                safe(name),
                bytes(kind.bytes),
                plural(kind.files, "file", "files")
            );
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_read_exactly_then_in_units() {
        assert_eq!(bytes(1), "1 byte");
        assert_eq!(bytes(1023), "1023 bytes");
        assert_eq!(bytes(1536), "1536 bytes (1.5 KiB)");
        assert_eq!(bytes(10 << 30), "10737418240 bytes (10.0 GiB)");
    }
}
