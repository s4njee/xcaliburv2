//! `xc diff` (USE-2, MF6.1, VER-5): what changed between two archives, or an archive and a folder.

use crate::diagnostics::{self, Result};
use crate::listing::safe;
use crate::progress::{self, Job, Kind as JobKind, Mode};
use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use xc_core::browse::{ArchiveIndex, EntryKind};
use xc_core::manifest::{self, Changed, Comparison, Difference, Kind, Source};
use xc_core::{Error, Result as CoreResult};

/// Larger files are only named, like those that are not text.
const MOST_TEXT: u64 = 4 << 20;

#[derive(clap::Args)]
pub(crate) struct Options {
    /// Show which lines of text files changed.
    #[arg(long, conflicts_with = "json")]
    content: bool,
    /// Read both archives, even where a manifest says what is in them.
    #[arg(long)]
    read: bool,
    /// Write one JSON document on stdout.
    #[arg(long)]
    json: bool,
}

/// The two are not the same, which is no failure but is the exit status.
#[derive(Debug)]
pub(crate) struct Different;

impl std::fmt::Display for Different {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the two differ")
    }
}

impl std::error::Error for Different {}

pub(crate) fn run(old: &Path, new: &Path, options: &Options, mode: Mode) -> Result<()> {
    if [old, new].contains(&Path::new("-")) {
        return Err(Error::invalid_request("xc diff needs two named archives").into());
    }
    if options.content && [old, new].iter().any(|path| is_manifest(path)) {
        return Err(Error::invalid_request(
            "--content needs the archives; a manifest does not hold the contents",
        )
        .into());
    }
    let display = progress::terminal(
        if options.json && !matches!(mode, Mode::Json) {
            Mode::Never
        } else {
            mode
        },
        Job {
            doing: "Comparing",
            done: "Compared",
            target: crate::input_name(old),
            context: Some(("with", crate::input_name(new))),
            kind: JobKind::Inspection,
        },
    );
    let found = manifest::compare(old, new, options.read, display.progress())
        .map_err(|error| diagnostics::archive_error(old, error))?;
    display.clear_live_rows();
    let mut out = crate::stdout::stdout();
    if options.json {
        #[derive(serde::Serialize)]
        struct Output<'a> {
            schema_version: u32,
            old: String,
            new: String,
            is_same: bool,
            #[serde(flatten)]
            found: &'a Comparison,
        }
        let output = Output {
            schema_version: 1,
            old: manifest::encode_path(old.as_os_str()),
            new: manifest::encode_path(new.as_os_str()),
            is_same: found.is_same(),
            found: &found,
        };
        serde_json::to_writer(&mut out, &output).map_err(io::Error::from)?;
        writeln!(out)?;
    } else {
        write_report(&mut out, &found)?;
        if options.content {
            Texts::open(old, new)?.write(&mut out, &found.changed)?;
        }
    }
    out.flush()?;
    let compared = found.same as usize
        + found.added.len()
        + found.removed.len()
        + found.renamed.len()
        + found.changed.len();
    display.finish(Some(compared as u64));
    if found.is_same() {
        return Ok(());
    }
    Err(io::Error::other(Different).into())
}

fn is_manifest(path: &Path) -> bool {
    path.extension().is_some_and(|e| e == "manifest")
}

fn write_report(out: &mut dyn Write, found: &Comparison) -> io::Result<()> {
    for path in &found.removed {
        writeln!(out, "removed  {}", safe(path))?;
    }
    for path in &found.added {
        writeln!(out, "added    {}", safe(path))?;
    }
    for renamed in &found.renamed {
        writeln!(
            out,
            "renamed  {} → {}",
            safe(&renamed.from),
            safe(&renamed.to)
        )?;
    }
    for changed in &found.changed {
        let what: Vec<_> = changed.differences.iter().map(describe).collect();
        writeln!(out, "changed  {}: {}", safe(&changed.path), what.join(", "))?;
    }
    if found.is_same() {
        write!(out, "No differences in {} members", found.same)?;
    } else {
        let counts = [
            (found.removed.len(), "removed"),
            (found.added.len(), "added"),
            (found.renamed.len(), "renamed"),
            (found.changed.len(), "changed"),
        ];
        let counts: Vec<_> = (counts.iter())
            .filter(|(count, _)| *count > 0)
            .map(|(count, what)| format!("{count} {what}"))
            .collect();
        write!(out, "{}, {} the same", counts.join(", "), found.same)?;
    }
    // A manifest is believed, so say when one was.
    let from = match found.sources {
        (Source::Scanned, Source::Scanned | Source::Folder) => "",
        (Source::Scanned, _) => " (the second by its manifest)",
        (_, Source::Scanned | Source::Folder) => " (the first by its manifest)",
        _ => " (by their manifests)",
    };
    writeln!(out, "{from}.")
}

fn describe(difference: &Difference) -> String {
    match difference {
        Difference::Kind { old, new } => format!("{} → {}", kind(*old), kind(*new)),
        Difference::Contents { old_size, new_size } if old_size == new_size => "contents".into(),
        Difference::Contents { old_size, new_size } => {
            format!("contents, {old_size} → {new_size} bytes")
        }
        Difference::Target { old, new } => format!("target {} → {}", safe(old), safe(new)),
        Difference::Mode { old, new } => format!("mode {old:04o} → {new:04o}"),
        Difference::Uid { old, new } => format!("owner {old} → {new}"),
        Difference::Gid { old, new } => format!("group {old} → {new}"),
        Difference::Modified { old, new } if new > old => "newer".into(),
        Difference::Modified { old, new } if new < old => "older".into(),
        // Less than a second apart.
        Difference::Modified { .. } => "time".into(),
        _ => "another difference".into(),
    }
}

fn kind(kind: Kind) -> &'static str {
    match kind {
        Kind::File => "file",
        Kind::Directory => "folder",
        Kind::Symlink => "symbolic link",
        Kind::Hardlink => "hard link",
        Kind::Fifo => "named pipe",
        Kind::CharacterDevice | Kind::BlockDevice => "device",
        Kind::Other => "something else",
    }
}

/// Where the text of a file can be read again.
enum Texts {
    Archives(Box<(ArchiveIndex, ArchiveIndex)>),
    Folder(Box<ArchiveIndex>, PathBuf),
}

impl Texts {
    fn open(old: &Path, new: &Path) -> Result<Self> {
        let open = |path: &Path| {
            ArchiveIndex::open(path).map_err(|error| diagnostics::archive_error(path, error))
        };
        let left = open(old)?;
        Ok(if new.is_dir() {
            Self::Folder(Box::new(left), new.to_owned())
        } else {
            Self::Archives(Box::new((left, open(new)?)))
        })
    }

    fn write(&self, out: &mut dyn Write, changed: &[Changed]) -> Result<()> {
        for changed in changed {
            xc_core::check_interrupt()?;
            let largest = changed.differences.iter().find_map(|what| match what {
                Difference::Contents { old_size, new_size } => Some(old_size.max(new_size)),
                _ => None,
            });
            let Some(largest) = largest else { continue };
            let name = safe(&changed.path);
            if *largest > MOST_TEXT {
                writeln!(out, "\n{name}: larger than 4 MiB, not shown")?;
                continue;
            }
            let path = manifest::decode_path(&changed.path)?;
            let (left, right) = match self {
                Self::Archives(both) => (member(&both.0, &path)?, member(&both.1, &path)?),
                Self::Folder(index, folder) => {
                    let mut bytes = Vec::new();
                    fs::File::open(folder.join(&path))?
                        .take(MOST_TEXT)
                        .read_to_end(&mut bytes)?;
                    (member(index, &path)?, bytes)
                }
            };
            let text = |bytes: &[u8]| {
                (!bytes.contains(&0))
                    .then(|| std::str::from_utf8(bytes).ok().map(str::to_owned))
                    .flatten()
            };
            let (Some(left), Some(right)) = (text(&left), text(&right)) else {
                writeln!(out, "\n{name}: not text")?;
                continue;
            };
            writeln!(out)?;
            let lines = similar::TextDiff::from_lines(&left, &right);
            let unified = lines.unified_diff().header(&name, &name).to_string();
            // What is in an archive must not steer the terminal.
            for line in unified.lines() {
                writeln!(out, "{}", safe(line))?;
            }
        }
        Ok(())
    }
}

/// The contents of the last member at `path`, or of the file that it is a hard link to.
fn member(index: &ArchiveIndex, path: &Path) -> CoreResult<Vec<u8>> {
    let plain = |path: &Path| -> PathBuf {
        path.components()
            .filter(|part| !matches!(part, std::path::Component::CurDir))
            .collect()
    };
    let entry = (index.entries())
        .filter(|entry| matches!(entry.kind, EntryKind::File | EntryKind::Hardlink))
        .filter(|entry| plain(&index.path_on_disk(entry)) == path)
        .last()
        .ok_or_else(|| Error::source_changed("the archive changed while it was compared"))?;
    let mut bytes = Vec::new();
    index
        .read(entry.id)?
        .take(MOST_TEXT)
        .read_to_end(&mut bytes)?;
    Ok(bytes)
}
