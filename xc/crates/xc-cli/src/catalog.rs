//! `xc catalog` (MF6.3): the archives in a folder, from their manifests only. Reading those of 1,000
//! archives takes a fraction of a second, so no index is stored that could be out of date.

use crate::diagnostics::Result;
use crate::find::{archives, on_threads, shown};
use crate::listing::{date, safe};
use crate::progress::amount;
use crate::trust::Signer;
use console::measure_text_width;
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use xc_core::error::Context;
use xc_core::manifest::{self, Kind};
use xc_core::questions::Timestamp;
use xc_core::{Error, ErrorKind, Result as CoreResult};

#[derive(serde::Serialize)]
struct Row {
    archive: String,
    /// Whether the archive is here, and not only its manifest.
    present: bool,
    modified: Option<String>,
    size: Option<u64>,
    contents: Option<Contents>,
    signer: Option<Signer>,
    error: Option<Problem>,
}

#[derive(Default, serde::Serialize)]
struct Contents {
    files: u64,
    size: u64,
}

#[derive(serde::Serialize)]
struct Problem {
    code: &'static str,
    message: String,
    #[serde(skip)]
    of_signature: bool,
}

impl Problem {
    fn new(error: &Error, of_signature: bool) -> Self {
        Self {
            code: error.code(),
            message: error.to_string(),
            of_signature,
        }
    }
}

pub(crate) fn run(places: &[PathBuf], json: bool) -> Result<()> {
    let archives: Vec<_> = archives(places)?.into_iter().collect();
    let rows = on_threads(&archives, read)?;
    let rows = rows.into_iter().collect::<CoreResult<Vec<_>>>()?;
    let mut out = crate::stdout::stdout();
    if json {
        #[derive(serde::Serialize)]
        struct Output<'a> {
            schema_version: u32,
            archives: &'a [Row],
        }
        let output = Output {
            schema_version: 1,
            archives: &rows,
        };
        serde_json::to_writer(&mut out, &output).map_err(io::Error::from)?;
        writeln!(out)?;
        out.flush()?;
    } else {
        write_table(&mut out, &rows)?;
        out.flush()?;
        for row in &rows {
            if let Some(error) = &row.error
                && error.code != UNKNOWN_SIGNER
            {
                crate::progress::warning_line(format!(
                    "xc: warning: {}: {}",
                    safe(&row.archive),
                    safe(&error.message)
                ));
            }
        }
    }
    match rows.iter().filter(|row| signature(row) == BAD).count() {
        0 => {}
        1 => return Err(Error::corrupt("1 archive has a bad signature").into()),
        bad => return Err(Error::corrupt(format!("{bad} archives have a bad signature")).into()),
    }
    Ok(())
}

const UNKNOWN_SIGNER: &str = "unknown_signer";
const BAD: &str = "BAD SIGNATURE";

fn read(path: &Path) -> CoreResult<Row> {
    let lone = path
        .extension()
        .is_some_and(|extension| extension == "manifest");
    let metadata = fs::metadata(path).with_context(|| format!("reading {}", path.display()))?;
    let mut row = Row {
        archive: shown(path),
        present: !lone,
        modified: None,
        size: (!lone).then_some(metadata.len()),
        contents: None,
        signer: None,
        error: None,
    };
    if !lone {
        use std::os::unix::fs::MetadataExt;
        let time = Timestamp {
            seconds: metadata.mtime(),
            nanoseconds: 0,
        };
        row.modified = date(time, true);
    }
    let mut contents = Contents::default();
    let read = manifest::stored_members(path, |header, member| {
        row.size.get_or_insert(header.archive.bytes);
        match member.kind {
            Kind::File => {
                contents.files += 1;
                contents.size += member.size;
            }
            Kind::Hardlink => contents.files += 1,
            _ => {}
        }
        Ok(())
    });
    match read {
        Ok(Some(_)) => row.contents = Some(contents),
        Ok(None) => {}
        Err(error) if error.is_cancelled() => return Err(error),
        Err(error) => row.error = Some(Problem::new(&error, false)),
    }
    match signer(path, lone) {
        // A manifest of another size was passed over above, and its signature says nothing here.
        Ok(_)
            if !lone
                && row.contents.is_none()
                && row.error.is_none()
                && is_of_another(path, metadata.len())? =>
        {
            let error = Error::corrupt("the archive is not the one that its manifest describes");
            row.error = Some(Problem::new(&error, false));
        }
        Ok(signer) => row.signer = signer,
        Err(error) if error.is_cancelled() => return Err(error),
        Err(error) => {
            let of_signature = !matches!(error.kind(), ErrorKind::Io { .. });
            row.error = Some(Problem::new(&error, of_signature));
        }
    }
    Ok(row)
}

/// Whether the manifest beside `path` is of an archive with another size than `size`.
fn is_of_another(path: &Path, size: u64) -> CoreResult<bool> {
    let Ok(file) = File::open(crate::backup::manifest_path(path)) else {
        return Ok(false);
    };
    let reader = manifest::Reader::new(io::BufReader::new(file))?;
    Ok(reader.header().archive.bytes != size)
}

/// Whose good signature the manifest has. None when it has no signature.
fn signer(path: &Path, lone: bool) -> CoreResult<Option<Signer>> {
    let manifest = if lone {
        path.to_owned()
    } else {
        crate::backup::manifest_path(path)
    };
    let opened = match File::open(&manifest) {
        Ok(file) => Some(file),
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => return Err(Error::io(error, "opening", &manifest)),
    };
    let mut archive = (!lone && opened.is_none())
        .then(|| File::open(path).map_err(|error| Error::io(error, "opening", path)))
        .transpose()?;
    let name = Path::new(manifest.file_stem().unwrap_or_default()).as_os_str();
    let found = crate::signing::authenticated_manifest(
        &manifest,
        opened,
        archive.as_mut(),
        Some(name),
        None,
    )?;
    Ok(found.signer)
}

/// What the table says about the signature.
fn signature(row: &Row) -> &str {
    match (&row.signer, &row.error) {
        (Some(signer), _) => signer.name().unwrap_or("-"),
        (None, Some(error)) if error.code == UNKNOWN_SIGNER => "unknown key",
        (None, Some(error)) if error.of_signature => BAD,
        _ => "-",
    }
}

fn write_table(out: &mut dyn Write, rows: &[Row]) -> io::Result<()> {
    if rows.is_empty() {
        return writeln!(out, "No archives.");
    }
    let dash = || "-".to_owned();
    let mut table =
        vec![["Written (UTC)", "Size", "Files", "Unpacked", "Signed by"].map(str::to_owned)];
    table.extend(rows.iter().map(|row| {
        let contents = row.contents.as_ref();
        [
            match (&row.modified, row.present) {
                (_, false) => "not here".to_owned(),
                (Some(time), _) => time[..16].replace('T', " "),
                (None, _) => dash(),
            },
            row.size.map_or_else(dash, amount),
            contents.map_or_else(dash, |contents| contents.files.to_string()),
            contents.map_or_else(dash, |contents| amount(contents.size)),
            safe(signature(row)),
        ]
    }));
    let widths: [usize; 5] = std::array::from_fn(|column| {
        (table.iter().map(|row| measure_text_width(&row[column])))
            .max()
            .unwrap_or(0)
    });
    let names =
        std::iter::once("Archive".to_owned()).chain(rows.iter().map(|row| safe(&row.archive)));
    for (row, name) in table.iter().zip(names) {
        for (column, (cell, width)) in row.iter().zip(widths).enumerate() {
            let space = " ".repeat(width - measure_text_width(cell));
            // Numbers end at the same place, and words start there.
            if (1..=3).contains(&column) {
                write!(out, "{space}{cell}  ")?;
            } else {
                write!(out, "{cell}{space}  ")?;
            }
        }
        writeln!(out, "{name}")?;
    }
    let size = rows
        .iter()
        .filter(|row| row.present)
        .filter_map(|row| row.size)
        .sum();
    let plural = if rows.len() == 1 { "" } else { "s" };
    writeln!(out, "\n{} archive{plural}, {}", rows.len(), amount(size))
}
