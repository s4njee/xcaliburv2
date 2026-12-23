//! What a receiving xs remembers about a destination between runs, and the rule that
//! keeps it honest: the record is taken away at the start of every run that writes to the
//! destination, or to any directory above or below it, and written back only by a run that
//! ends cleanly.
//!
//! Two kinds of record:
//! - `--journal`'s mark (journal.rs), the `user.xs.journal` xattr on the destination's
//!   root. It is also listed here, so a run into a directory *above* that destination can
//!   find it and take it away.
//! - `--dest-index`'s index of the destination (transfer/receiver/index.rs), a file here.
//!
//! Records live in `$XDG_CACHE_HOME/xs-rs/dest/` (`~/.cache/xs-rs/dest/`) of the user the
//! receiver runs as, one file per destination, named by a hash of its canonical path. Each
//! starts with the destination's path, so a run can find the ones around its own.

use std::ffi::OsStr;
use std::fs;
use std::io::{self, Read, Write};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use xs_wire::{Decoder, Encoder};

use crate::protocol::Options;

const MARK_MAGIC: &[u8] = b"xs mark 1";
const INDEX_MAGIC: &[u8] = b"xs index 1";

/// Where this user's records are, if there is a home for them.
fn dir() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("XDG_CACHE_HOME").filter(|dir| Path::new(dir).is_absolute()) {
        return Some(PathBuf::from(dir).join("xs-rs/dest"));
    }
    let home = std::env::var_os("HOME").filter(|home| !home.is_empty())?;
    Some(PathBuf::from(home).join(".cache/xs-rs/dest"))
}

fn file_for(dest: &Path, suffix: &str) -> Option<PathBuf> {
    let hash = crate::ffi::xxh3_64(dest.as_os_str().as_bytes());
    Some(dir()?.join(format!("{hash:016x}.{suffix}")))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Mark,
    Index,
}

/// A record found on disk: its file, its kind and the destination it is about.
struct Record {
    file: PathBuf,
    kind: Kind,
    dest: PathBuf,
}

/// The header of a record file: its kind and destination. Only the start is read: an index
/// can be large.
fn header(file: &Path) -> Option<(Kind, PathBuf)> {
    let mut start = vec![0u8; 8192];
    let mut handle = fs::File::open(file).ok()?;
    let mut len = 0;
    while len < start.len() {
        match handle.read(&mut start[len..]) {
            Ok(0) => break,
            Ok(read) => len += read,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(_) => return None,
        }
    }
    let mut d = Decoder::new(&start[..len]);
    let kind = match d.str().ok()? {
        MARK_MAGIC => Kind::Mark,
        INDEX_MAGIC => Kind::Index,
        _ => return None,
    };
    Some((kind, PathBuf::from(OsStr::from_bytes(d.str().ok()?))))
}

/// The records about `dest`, about directories inside it, and about directories it is in:
/// everything a write to `dest` can make untrue.
fn around(dest: &Path) -> Vec<Record> {
    let Some(dir) = dir() else { return Vec::new() };
    let Ok(items) = fs::read_dir(&dir) else { return Vec::new() };
    let mut found = Vec::new();
    for item in items.flatten() {
        let file = item.path();
        if file.extension().is_some_and(|ext| ext.as_bytes().starts_with(b"tmp")) {
            continue;
        }
        let Some((kind, path)) = header(&file) else { continue };
        if path.starts_with(dest) || dest.starts_with(&path) {
            found.push(Record { file, kind, dest: path });
        }
    }
    found
}

/// The receiver's start, before it writes anything.
#[derive(Default)]
pub struct Begin {
    /// The destination's journal mark, for a journal run to compare.
    pub mark: Option<Vec<u8>>,
    /// The destination's index, when the run asked for it (`want_index`).
    pub index: Option<Vec<u8>>,
    /// The destination, canonical, when it exists already.
    pub canonical: Option<PathBuf>,
    /// What to tell the user.
    pub notes: Vec<String>,
}

/// Take every record a write to `dest` makes untrue: the journal marks on it, on each
/// directory above it and on any registered destination inside it, and the indexes of all
/// of those. Return the destination's own mark and, with `want_index`, its own index. A dry
/// run only reads them; a listing touches nothing.
pub fn begin(dest: &Path, opts: &Options, want_index: bool) -> Begin {
    let mut begin = Begin::default();
    if opts.list_only || opts.receiver_namespace.is_some() {
        return begin;
    }
    // The destination's nearest existing directory: a new destination has no records, but
    // the directories it is created in may.
    let mut at = dest.to_path_buf();
    let mut is_dest = true;
    let canonical = loop {
        match fs::canonicalize(&at) {
            Ok(path) => break Some(path),
            Err(_) => {
                is_dest = false;
                if !at.pop() || at.as_os_str().is_empty() {
                    break fs::canonicalize(".").ok();
                }
            }
        }
    };
    let Some(canonical) = canonical else { return begin };
    let is_dest = is_dest && canonical.is_dir();
    if is_dest {
        begin.canonical = Some(canonical.clone());
    }
    let records = around(&canonical);
    if opts.dry_run {
        if is_dest {
            begin.mark = crate::xattr::peek_journal_mark(&canonical);
            if want_index {
                begin.index = records
                    .iter()
                    .find(|record| record.kind == Kind::Index && record.dest == canonical)
                    .and_then(|record| read_body(&record.file, INDEX_MAGIC));
            }
        }
        return begin;
    }
    let take = |dir: &Path, begin: &mut Begin| match crate::xattr::take_journal_mark(dir) {
        Ok(found) if is_dest && dir == canonical => begin.mark = found,
        Ok(_) => {}
        // A mark this run cannot remove would outlive what it describes.
        Err(error) => begin.notes.push(format!(
            "cannot remove the journal mark on {}: {}; its next --journal run may miss this run's changes, \
             so run that one once without --journal",
            dir.display(),
            crate::errors::describe(&error)
        )),
    };
    // Only directories carry a mark: the destination can be a file or a device.
    for dir in canonical.ancestors().filter(|dir| dir.is_dir()) {
        take(dir, &mut begin);
    }
    for record in records {
        match record.kind {
            Kind::Mark => {
                if record.dest.starts_with(&canonical) && record.dest != canonical && record.dest.is_dir() {
                    take(&record.dest, &mut begin);
                }
            }
            Kind::Index if want_index && is_dest && record.dest == canonical => {
                begin.index = read_body(&record.file, INDEX_MAGIC);
            }
            Kind::Index => {}
        }
        let _ = fs::remove_file(&record.file);
    }
    begin
}

/// A record file's contents after its header, or `None` when it is not one of `magic`.
fn read_body(file: &Path, magic: &[u8]) -> Option<Vec<u8>> {
    let bytes = fs::read(file).ok()?;
    let mut d = Decoder::new(&bytes);
    if d.str().ok()? != magic {
        return None;
    }
    d.str().ok()?;
    Some(d.rest().to_vec())
}

/// Write a record, whole or not at all.
fn write(dest: &Path, suffix: &str, magic: &[u8], body: &[u8]) -> io::Result<()> {
    let file =
        file_for(dest, suffix).ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no home directory to keep it in"))?;
    let parent = file.parent().unwrap_or(Path::new("."));
    fs::create_dir_all(parent)?;
    let temp = parent.join(format!("{}.tmp{}", file.file_name().unwrap_or_default().to_string_lossy(), std::process::id()));
    let mut header = Encoder::new();
    header.str(magic).str(dest.as_os_str().as_bytes());
    let result = (|| {
        let mut out = fs::File::create(&temp)?;
        out.write_all(&header.bytes)?;
        out.write_all(body)?;
        out.sync_all()?;
        fs::rename(&temp, &file)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

/// After a journal run that ended with code 0: keep `mark` on the destination, and note
/// here that it has one.
pub fn store_mark(dest: &Path, mark: &[u8]) -> Result<(), String> {
    let path = fs::canonicalize(dest).map_err(|error| crate::errors::describe(&error))?;
    crate::xattr::put_journal_mark(&path, mark).map_err(|error| {
        format!(
            "cannot keep the journal mark on {}: {}; the next --journal run lists everything",
            path.display(),
            crate::errors::describe(&error)
        )
    })?;
    // Without this record, a later run into a directory above the destination could not
    // find the mark to take it away; the mark is not worth keeping then.
    if let Err(error) = write(&path, "mark", MARK_MAGIC, b"") {
        let _ = crate::xattr::take_journal_mark(&path);
        return Err(format!(
            "cannot record the journal mark of {} under {}: {}; the next --journal run lists everything",
            path.display(),
            dir().map(|dir| dir.display().to_string()).unwrap_or_else(|| "~/.cache".into()),
            crate::errors::describe(&error)
        ));
    }
    Ok(())
}

/// After a `--dest-index` run that ended with code 0: keep the destination's index.
pub fn store_index(dest: &Path, body: &[u8]) -> Result<(), String> {
    write(dest, "index", INDEX_MAGIC, body).map_err(|error| {
        format!(
            "cannot keep the index of {} under {}: {}; the next --dest-index run lists everything",
            dest.display(),
            dir().map(|dir| dir.display().to_string()).unwrap_or_else(|| "~/.cache".into()),
            crate::errors::describe(&error)
        )
    })
}
