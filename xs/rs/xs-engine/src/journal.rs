//! `--journal`: ask the source's filesystem what changed since the last run, instead of
//! walking the whole tree (FEAT-F1 in xs/backlog.md; docs/zfs.md says how to use it).
//!
//! Only ZFS answers today. The sender takes a snapshot before it lists anything, and
//! `zfs diff` between the snapshot of the last clean run and the new one names what
//! changed. Only the directories those changes touch are listed in full; the others are
//! left alone at the destination. Anything that goes wrong falls back to a full listing.
//!
//! The trust model: the destination keeps a mark naming the snapshot it last matched, in
//! the `user.xs.journal` xattr of its root. Every run that writes to a destination
//! removes the marks on it and on its parents before it changes anything, and only a
//! journal run that ends with code 0 writes one back. A destination changed by anything
//! else (another tool, a failed or partial run) has no mark, and its next journal run
//! lists everything.

use std::collections::BTreeSet;
use std::ffi::{OsStr, OsString};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::Ordering;

use crate::protocol::{feature, Options};

/// The first line of every mark: a mark of another version is not this one's to read.
const MARK_VERSION: &str = "xs-journal 1";

/// Marks are a few hundred bytes; anything much larger is not ours.
pub const MARK_MAX: usize = 4096;

/// What every snapshot this feature takes is called after the dataset's `@`.
const SNAPSHOT_PREFIX: &str = "xs-";

/// The client's `-v` count: decisions are told at `-v`, problems always.
pub fn set_verbose(verbose: i64) {
    crate::context::with(|context| context.verbose.store(verbose, Ordering::Relaxed));
}

/// A decision worth telling at `-v`.
fn note(text: &str) {
    if crate::context::with(|context| context.verbose.load(Ordering::Relaxed)) > 0 {
        crate::output::info(&format!("journal: {text}"));
    }
}

/// Something the user should fix, said on stderr even without `-v`.
fn warn(text: &str) {
    crate::logfile::line(&format!("journal: {text}"));
    if crate::context::with(|context| context.verbose.load(Ordering::Relaxed)) >= 0 {
        eprintln!("xs: journal: {text}");
    }
}

/// `$XS_RS_ZFS`, for the tests' stand-in, or `zfs` from `$PATH`.
fn zfs_program() -> OsString {
    std::env::var_os("XS_RS_ZFS").filter(|value| !value.is_empty()).unwrap_or_else(|| OsString::from("zfs"))
}

/// Run `zfs` with `args` and return what it printed, or what went wrong in one line.
fn zfs<S: AsRef<OsStr>>(args: &[S]) -> Result<Vec<u8>, String> {
    let program = zfs_program();
    let output = Command::new(&program)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .map_err(|error| format!("cannot run {}: {}", program.to_string_lossy(), crate::errors::describe(&error)))?;
    if output.status.success() {
        return Ok(output.stdout);
    }
    let text = String::from_utf8_lossy(&output.stderr);
    let text = text.lines().map(str::trim).filter(|line| !line.is_empty()).collect::<Vec<_>>().join(" ");
    let shown: Vec<String> = args.iter().map(|arg| arg.as_ref().to_string_lossy().into_owned()).collect();
    if text.is_empty() {
        Err(format!("`zfs {}` failed ({})", shown.join(" "), output.status))
    } else {
        Err(format!("`zfs {}` failed: {text}", shown.join(" ")))
    }
}

/// The ZFS filesystem a source directory is on.
#[derive(Debug)]
struct Dataset {
    name: String,
    mountpoint: PathBuf,
}

/// The mounted dataset whose mountpoint is the longest prefix of `source` (already
/// canonical), and the mounted datasets below `source`, whose files its journal does not see.
fn find_dataset(source: &Path) -> Result<(Dataset, Vec<String>), String> {
    let listing = zfs(&["list", "-H", "-p", "-o", "name,mountpoint,mounted", "-t", "filesystem"])?;
    let mut best: Option<Dataset> = None;
    let mut inside = Vec::new();
    for line in listing.split(|&b| b == b'\n') {
        let fields: Vec<&[u8]> = line.split(|&b| b == b'\t').collect();
        if fields.len() < 3 || fields[2] != b"yes" || !fields[1].starts_with(b"/") {
            continue;
        }
        let name = String::from_utf8_lossy(fields[0]).into_owned();
        let mountpoint = PathBuf::from(OsStr::from_bytes(fields[1]));
        if mountpoint != source && mountpoint.starts_with(source) {
            inside.push(name);
            continue;
        }
        if !source.starts_with(&mountpoint) {
            continue;
        }
        if best.as_ref().is_none_or(|best| mountpoint.as_os_str().len() > best.mountpoint.as_os_str().len()) {
            best = Some(Dataset { name, mountpoint });
        }
    }
    let Some(dataset) = best else {
        return Err(format!("{} is not on a mounted ZFS dataset", source.display()));
    };
    // The longest prefix is only a guess: a directory mounted over the dataset's (another
    // filesystem, a bind mount) is not in its journal. The source must be on its device.
    let same = match (std::fs::metadata(&dataset.mountpoint), std::fs::metadata(source)) {
        (Ok(mount), Ok(source)) => mount.dev() == source.dev(),
        _ => false,
    };
    if !same {
        return Err(format!("{} is not on ZFS dataset {} (another filesystem is mounted there)", source.display(), dataset.name));
    }
    Ok((dataset, inside))
}

/// A dataset's or a snapshot's GUID, which a snapshot destroyed and taken again under the
/// same name does not keep.
fn guid(name: &str) -> Result<u64, String> {
    let text = zfs(&["get", "-H", "-p", "-o", "value", "guid", name])?;
    String::from_utf8_lossy(&text).trim().parse().map_err(|_| format!("zfs reported no GUID for {name}"))
}

/// What a destination keeps: the snapshot its contents last matched, by name and GUID, and
/// a fingerprint of the source and options that run used.
#[derive(Debug, PartialEq, Eq)]
pub struct Mark {
    pub snapshot: String,
    pub guid: u64,
    pub fingerprint: String,
}

impl Mark {
    pub fn encode(&self) -> Vec<u8> {
        format!("{MARK_VERSION}\nsnapshot={}\nguid={}\nfingerprint={}\n", self.snapshot, self.guid, self.fingerprint).into_bytes()
    }

    pub fn parse(bytes: &[u8]) -> Option<Mark> {
        let text = std::str::from_utf8(bytes).ok()?;
        let mut lines = text.lines();
        if lines.next()? != MARK_VERSION {
            return None;
        }
        let (mut snapshot, mut guid, mut fingerprint) = (None, None, None);
        for line in lines {
            let (key, value) = line.split_once('=')?;
            match key {
                "snapshot" => snapshot = Some(value.to_string()),
                "guid" => guid = Some(value.parse().ok()?),
                "fingerprint" => fingerprint = Some(value.to_string()),
                _ => {}
            }
        }
        Some(Mark { snapshot: snapshot?, guid: guid?, fingerprint: fingerprint? })
    }
}

/// The source and the options that decide what the destination holds: a mark made with
/// any of them different does not describe this run's destination.
fn fingerprint(dataset_guid: u64, subpath: &[u8], opts: &Options) -> String {
    let mut text = format!("{dataset_guid}\0").into_bytes();
    text.extend_from_slice(subpath);
    text.extend_from_slice(
        format!(
            "\0{:?}",
            (
                (opts.recursive, opts.links, opts.copy_links, opts.perms, opts.times, opts.group, opts.owner),
                (opts.devices, opts.specials, opts.copy_devices, opts.hard_links, opts.xattrs, opts.acls),
                (
                    &opts.chmod_rules,
                    opts.executability,
                    opts.numeric_ids,
                    &opts.ownership.user,
                    &opts.ownership.group,
                    &opts.ownership.user_map,
                    &opts.ownership.group_map,
                    opts.super_user,
                    opts.fake_super
                ),
                (opts.filters.to_strings(), opts.cvs_exclude, opts.del, opts.delete_excluded, opts.one_fs),
                (opts.update, opts.existing, opts.ignore_existing, opts.size_only, opts.modify_window),
            )
        )
        .as_bytes(),
    );
    format!("{:016x}", crate::ffi::xxh3_64(&text))
}

/// What a `zfs diff` asks the sender to list: directories in full (`complete`), and trees
/// to walk whole (`walk`), each relative to the source.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Changes {
    pub complete: BTreeSet<Vec<u8>>,
    pub walk: BTreeSet<Vec<u8>>,
    /// Regular files changed in place: one with other hard links means those changed too,
    /// and `zfs diff` names only one of them.
    pub files: Vec<Vec<u8>>,
    /// How many lines the diff had, for `-v`.
    pub lines: usize,
}

/// `zfs diff` escapes every byte that is not printable, a space or a backslash as `\` and
/// four octal digits (`stream_bytes` in libzfs_diff.c).
fn unescape(field: &[u8]) -> Result<Vec<u8>, String> {
    let mut out = Vec::with_capacity(field.len());
    let mut at = 0;
    while at < field.len() {
        if field[at] == b'\\' {
            let digits = field.get(at + 1..at + 5).ok_or("a truncated escape in zfs diff output")?;
            let text = std::str::from_utf8(digits).map_err(|_| "a bad escape in zfs diff output")?;
            let value = u16::from_str_radix(text, 8).map_err(|_| "a bad escape in zfs diff output")?;
            out.push(u8::try_from(value).map_err(|_| "a bad escape in zfs diff output")?);
            at += 5;
        } else {
            out.push(field[at]);
            at += 1;
        }
    }
    while out.len() > 1 && out.ends_with(b"/") {
        out.pop();
    }
    Ok(out)
}

/// `path` relative to `root`, or `None` when it is outside.
fn relative<'a>(path: &'a [u8], root: &[u8]) -> Option<&'a [u8]> {
    if root == b"/" {
        return path.strip_prefix(b"/");
    }
    let rest = path.strip_prefix(root)?;
    if rest.is_empty() {
        Some(rest)
    } else {
        rest.strip_prefix(b"/")
    }
}

fn parent(rel: &[u8]) -> &[u8] {
    match rel.iter().rposition(|&b| b == b'/') {
        Some(at) => &rel[..at],
        None => b"",
    }
}

fn base_name(rel: &[u8]) -> &[u8] {
    match rel.iter().rposition(|&b| b == b'/') {
        Some(at) => &rel[at + 1..],
        None => rel,
    }
}

/// Read `zfs diff -F -H` output for a source at `root` (canonical). `merge_names` are the
/// per-directory filter files in use: a change to one changes what its whole tree lists.
/// An `Err` is why this diff cannot be trusted, and the run lists everything.
pub fn parse_diff(output: &[u8], root: &[u8], merge_names: &[Vec<u8>]) -> Result<Changes, String> {
    let mut changes = Changes::default();
    for line in output.split(|&b| b == b'\n') {
        if line.is_empty() {
            continue;
        }
        changes.lines += 1;
        let fields: Vec<&[u8]> = line.split(|&b| b == b'\t').collect();
        if fields.len() < 3 || fields[0].len() != 1 || fields[1].len() != 1 {
            return Err(format!("unexpected zfs diff output: {}", String::from_utf8_lossy(line)));
        }
        let (change, kind) = (fields[0][0], fields[1][0]);
        let is_dir = kind == b'/';
        let path = unescape(fields[2])?;
        let renamed_to = if change == b'R' {
            Some(unescape(fields.get(3).ok_or("zfs diff reported a rename without its new name")?)?)
        } else {
            // A fourth field on any other line is a link count change, "(+1)": another
            // name for the same file changed, and `zfs diff` does not say which.
            if fields.len() > 3 {
                return Err(format!(
                    "{} gained or lost a hard link, and zfs diff does not name the others",
                    String::from_utf8_lossy(&path)
                ));
            }
            None
        };
        let touch = |rel: &[u8], added: bool, changes: &mut Changes| -> Result<(), String> {
            if rel.is_empty() {
                if !added && !is_dir {
                    return Err("the source directory itself was replaced".into());
                }
                changes.complete.insert(Vec::new());
                return Ok(());
            }
            changes.complete.insert(parent(rel).to_vec());
            if is_dir && added {
                changes.walk.insert(rel.to_vec());
            }
            if merge_names.iter().any(|name| name.as_slice() == base_name(rel)) {
                changes.walk.insert(parent(rel).to_vec());
            }
            Ok(())
        };
        match change {
            b'-' | b'+' => {
                if let Some(rel) = relative(&path, root) {
                    if rel.is_empty() {
                        return Err("the source directory itself was removed or added".into());
                    }
                    touch(rel, change == b'+', &mut changes)?;
                }
            }
            b'M' => {
                if let Some(rel) = relative(&path, root) {
                    touch(rel, false, &mut changes)?;
                    if is_dir {
                        changes.complete.insert(rel.to_vec());
                    } else if kind == b'F' {
                        changes.files.push(rel.to_vec());
                    }
                }
            }
            b'R' => {
                let to = renamed_to.unwrap_or_default();
                if let Some(rel) = relative(&path, root) {
                    if rel.is_empty() {
                        return Err("the source directory itself was renamed".into());
                    }
                    touch(rel, false, &mut changes)?;
                }
                if let Some(rel) = relative(&to, root) {
                    if rel.is_empty() {
                        return Err("another directory was renamed over the source".into());
                    }
                    touch(rel, true, &mut changes)?;
                }
            }
            _ => return Err(format!("unexpected zfs diff change type: {}", String::from_utf8_lossy(line))),
        }
    }
    if changes.walk.contains(&Vec::new()) {
        return Err("the changes reach the whole source".into());
    }
    Ok(changes)
}

/// A name for this run's snapshot: the dataset, `xs-`, a key for this destination and
/// the source's options, and the time in UTC.
fn snapshot_name(dataset: &str, destkey: &str, attempt: u32) -> String {
    let seconds = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let (year, month, day) = civil_from_days((seconds / 86400) as i64);
    let rest = seconds % 86400;
    let mut name = format!(
        "{dataset}@{SNAPSHOT_PREFIX}{destkey}-{year:04}{month:02}{day:02}-{:02}{:02}{:02}",
        rest / 3600,
        rest / 60 % 60,
        rest % 60
    );
    if attempt > 0 {
        name.push_str(&format!("-{}", attempt + 1));
    }
    name
}

/// Days since 1970-01-01 to a proleptic Gregorian date (Howard Hinnant's `civil_from_days`).
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let year = yoe + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

fn take_snapshot(dataset: &str, destkey: &str) -> Result<String, String> {
    let mut last = String::new();
    for attempt in 0..5 {
        let name = snapshot_name(dataset, destkey, attempt);
        match zfs(&["snapshot", name.as_str()]) {
            Ok(_) => return Ok(name),
            Err(text) if text.contains("exists") => last = text,
            Err(text) => return Err(text),
        }
    }
    Err(last)
}

fn destroy(snapshot: &str) {
    // Never anything but a snapshot this feature named.
    if !snapshot.split_once('@').is_some_and(|(_, name)| name.starts_with(SNAPSHOT_PREFIX)) {
        return;
    }
    match zfs(&["destroy", snapshot]) {
        Ok(_) => note(&format!("destroyed snapshot {snapshot}")),
        Err(text) => warn(&format!("could not destroy snapshot {snapshot}: {text}")),
    }
}

/// The snapshots of `dataset` this destination's runs took (`xs-DESTKEY-…`).
fn own_snapshots(dataset: &str, destkey: &str) -> Vec<String> {
    let Ok(listing) = zfs(&["list", "-H", "-p", "-o", "name", "-t", "snapshot", "-d", "1", dataset]) else {
        return Vec::new();
    };
    let prefix = format!("{dataset}@{SNAPSHOT_PREFIX}{destkey}-");
    String::from_utf8_lossy(&listing).lines().filter(|name| name.starts_with(&prefix)).map(str::to_string).collect()
}

fn user_name() -> String {
    std::env::var("USER").ok().filter(|name| !name.is_empty()).unwrap_or_else(|| "USER".into())
}

/// One journal run on the sending side, from the receiver's mark to the new one.
#[derive(Debug)]
pub struct Run {
    /// This run's snapshot; none on a dry run.
    snapshot: Option<String>,
    changes: Option<Changes>,
    begin: Option<Vec<u8>>,
    /// Destroying the snapshots before this run's, while the transfer goes on.
    cleanup: Option<std::thread::JoinHandle<()>>,
}

impl Run {
    /// Decide how this run lists the source: `None` lists everything as without
    /// `--journal`, having said why; otherwise `changes()` says what to list, if anything
    /// short of everything, and `begin()` is the mark to send the receiver.
    pub fn start(opts: &Options, features: u64, sources: &[OsString], mark: Option<&[u8]>) -> Option<Run> {
        if features & feature::JOURNAL == 0 {
            warn("the receiving side does not keep journal marks (it needs xs with --journal support); listing everything");
            return None;
        }
        if opts.copy_links {
            warn("-L follows symlinks to places zfs diff does not report under the source; listing everything");
            return None;
        }
        let source = match sources.first().map(std::fs::canonicalize) {
            Some(Ok(source)) => source,
            Some(Err(error)) => {
                warn(&format!("cannot resolve the source: {}; listing everything", crate::errors::describe(&error)));
                return None;
            }
            None => return None,
        };
        let (dataset, inside) = match find_dataset(&source) {
            Ok(found) => found,
            Err(text) => {
                warn(&format!("{text}; listing everything"));
                return None;
            }
        };
        if !inside.is_empty() && opts.one_fs == 0 {
            warn(&format!(
                "other ZFS datasets are mounted inside the source ({}), and {}'s journal does not see their files; \
                 add -x to leave them out, or give each dataset its own run; listing everything",
                inside.join(", "),
                dataset.name
            ));
            return None;
        }
        let dataset_guid = match guid(&dataset.name) {
            Ok(guid) => guid,
            Err(text) => {
                warn(&format!("{text}; listing everything"));
                return None;
            }
        };
        let subpath = source.strip_prefix(&dataset.mountpoint).unwrap_or(Path::new("")).as_os_str().as_bytes().to_vec();
        let fingerprint = fingerprint(dataset_guid, &subpath, opts);
        let mut key = opts.journal_dest.clone();
        key.push(0);
        key.extend_from_slice(fingerprint.as_bytes());
        let destkey = format!("{:08x}", crate::ffi::xxh3_64(&key) as u32);
        let base = Self::base(mark, &dataset.name, &fingerprint);
        if opts.dry_run {
            // Compared with the live dataset, and nothing taken, kept or destroyed.
            let changes = base.as_ref().and_then(|base| Self::diff(base, &dataset.name, &source, opts));
            if changes.is_some() {
                note(&format!("listing what changed since {}", base.as_deref().unwrap_or_default()));
            }
            return Some(Run { snapshot: None, changes, begin: None, cleanup: None });
        }
        let snapshot = match take_snapshot(&dataset.name, &destkey) {
            Ok(snapshot) => snapshot,
            Err(text) => {
                warn(&format!(
                    "cannot take a snapshot of {}: {text}\n\
                     xs: journal: let this user take them with: zfs allow -u {} snapshot,destroy,mount,diff {}\n\
                     xs: journal: listing everything, and leaving no journal mark",
                    dataset.name,
                    user_name(),
                    dataset.name
                ));
                return None;
            }
        };
        let snapshot_guid = match guid(&snapshot) {
            Ok(guid) => guid,
            Err(text) => {
                warn(&format!("{text}; listing everything, and leaving no journal mark"));
                destroy(&snapshot);
                return None;
            }
        };
        note(&format!("took snapshot {snapshot}"));
        let changes = base.as_ref().and_then(|base| Self::diff(base, &snapshot, &source, opts));
        let begin = Mark { snapshot: snapshot.clone(), guid: snapshot_guid, fingerprint }.encode();
        // Once diffed, the last run's snapshot is of no use whatever this run's outcome:
        // the receiver has already removed the mark that named it. Destroying a snapshot
        // waits for the pool to sync, seconds on a busy pool of disks, so it goes on while
        // the transfer does, with any this destination's earlier runs left behind.
        let cleanup = {
            let (dataset, keep) = (dataset.name.clone(), snapshot.clone());
            std::thread::spawn(crate::context::wrap(move || {
                if let Some(base) = &base {
                    destroy(base);
                }
                for stale in own_snapshots(&dataset, &destkey) {
                    if stale != keep && Some(&stale) != base.as_ref() {
                        destroy(&stale);
                    }
                }
            }))
        };
        Some(Run { snapshot: Some(snapshot), changes, begin: Some(begin), cleanup: Some(cleanup) })
    }

    /// The receiver's mark, if it names a snapshot of this dataset that is still there
    /// and was made with this run's source and options.
    fn base(mark: Option<&[u8]>, dataset: &str, fingerprint: &str) -> Option<String> {
        let Some(mark) = mark.filter(|mark| !mark.is_empty()) else {
            note("the destination has no journal mark (a first run, or the last one did not finish cleanly); listing everything");
            return None;
        };
        let Some(mark) = Mark::parse(mark) else {
            note("the destination's journal mark is not one this version reads; listing everything");
            return None;
        };
        if mark.fingerprint != fingerprint || !mark.snapshot.starts_with(&format!("{dataset}@")) {
            note("the destination's journal mark is from another source or other options; listing everything");
            return None;
        }
        match guid(&mark.snapshot) {
            Ok(guid) if guid == mark.guid => Some(mark.snapshot),
            Ok(_) => {
                note(&format!("snapshot {} was replaced since the last run; listing everything", mark.snapshot));
                None
            }
            Err(_) => {
                note(&format!("snapshot {} is gone; listing everything", mark.snapshot));
                None
            }
        }
    }

    /// What changed between `base` and `to`, or `None` (said why) to list everything.
    fn diff(base: &str, to: &str, source: &Path, opts: &Options) -> Option<Changes> {
        let output = match zfs(&["diff", "-F", "-H", base, to]) {
            Ok(output) => output,
            Err(text) => {
                warn(&format!("{text}; listing everything"));
                return None;
            }
        };
        let mut merges = opts.filters.merge_names();
        if opts.cvs_exclude {
            merges.push(b".cvsignore".to_vec());
        }
        let changes = match parse_diff(&output, source.as_os_str().as_bytes(), &merges) {
            Ok(changes) => changes,
            Err(reason) => {
                note(&format!("{reason}; listing everything"));
                return None;
            }
        };
        for rel in &changes.files {
            let path = source.join(OsStr::from_bytes(rel));
            if std::fs::symlink_metadata(&path).is_ok_and(|meta| meta.is_file() && meta.nlink() > 1) {
                note(&format!(
                    "{} changed and has other hard links, which zfs diff does not name; listing everything",
                    path.display()
                ));
                return None;
            }
        }
        note(&format!(
            "{} change{} since {base}: listing {} director{} in full and walking {} new tree{}",
            changes.lines,
            if changes.lines == 1 { "" } else { "s" },
            changes.complete.len(),
            if changes.complete.len() == 1 { "y" } else { "ies" },
            changes.walk.len(),
            if changes.walk.len() == 1 { "" } else { "s" },
        ));
        Some(changes)
    }

    pub fn changes(&self) -> Option<&Changes> {
        self.changes.as_ref()
    }

    pub fn begin(&self) -> Option<&[u8]> {
        self.begin.as_deref()
    }

    /// After the receiver's DONE: on 0 the new snapshot is the destination's mark;
    /// otherwise the destination has no mark, and the snapshot is not worth keeping.
    pub fn finish(self, code: i32) {
        if let Some(cleanup) = self.cleanup {
            let _ = cleanup.join();
        }
        let Some(snapshot) = self.snapshot else {
            return;
        };
        if code == 0 {
            note(&format!("the destination now matches {snapshot}"));
        } else {
            destroy(&snapshot);
            note("the run did not finish cleanly: the next one lists everything");
        }
    }
}

/// The destination as snapshot names should know it: canonical when it is local and
/// already there, as given otherwise.
pub fn destination_key(host: &[u8], path: &[u8]) -> Vec<u8> {
    if host.is_empty() {
        // A destination made by its first run must have the same key on its second: its
        // nearest existing directory canonical, and the rest as given.
        let mut existing = PathBuf::from(OsStr::from_bytes(path));
        let mut rest = Vec::new();
        loop {
            if let Ok(mut canonical) = std::fs::canonicalize(&existing) {
                canonical.extend(rest.iter().rev());
                return canonical.into_os_string().into_vec();
            }
            let Some(name) = existing.file_name().map(OsStr::to_os_string) else { break };
            rest.push(name);
            if !existing.pop() || existing.as_os_str().is_empty() {
                existing = PathBuf::from(".");
            }
        }
    }
    let mut key = host.to_vec();
    key.push(b':');
    key.extend_from_slice(path);
    key
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rels(items: &[&str]) -> BTreeSet<Vec<u8>> {
        items.iter().map(|item| item.as_bytes().to_vec()).collect()
    }

    #[test]
    fn a_mark_round_trips_and_refuses_another_version() {
        let mark = Mark { snapshot: "tank/roms@xs-0011aabb-20261208-101500".into(), guid: 42, fingerprint: "00ff".into() };
        assert_eq!(Mark::parse(&mark.encode()), Some(mark));
        assert_eq!(Mark::parse(b"xs-journal 2\nsnapshot=a@b\nguid=1\nfingerprint=f\n"), None);
        assert_eq!(Mark::parse(b"xs-journal 1\nsnapshot=a@b\n"), None);
    }

    #[test]
    fn changes_list_the_parents_and_walk_new_trees() {
        let diff = b"M\t/\t/tank/src\n\
                     +\tF\t/tank/src/a/new.txt\n\
                     M\tF\t/tank/src/b/c/changed.bin\n\
                     -\tF\t/tank/src/d/gone\n\
                     +\t/\t/tank/src/e/fresh\n\
                     +\tF\t/tank/src/e/fresh/inner\n\
                     R\t/\t/tank/src/f/old\t/tank/src/g/moved\n\
                     M\t/\t/tank/src/h\n\
                     M\tF\t/tank/elsewhere/x\n";
        let changes = parse_diff(diff, b"/tank/src", &[]).unwrap();
        assert_eq!(changes.complete, rels(&["", "a", "b/c", "d", "e", "e/fresh", "f", "g", "h"]));
        assert_eq!(changes.walk, rels(&["e/fresh", "g/moved"]));
        assert_eq!(changes.files, vec![b"b/c/changed.bin".to_vec()]);
        assert_eq!(changes.lines, 9);
    }

    #[test]
    fn escapes_renames_across_the_edge_and_trailing_slashes() {
        let diff = b"+\tF\t/tank/src/sp\\0040ace\\0134x\n\
                     R\tF\t/tank/out/a\t/tank/src/in/b\n\
                     R\tF\t/tank/src/away/c\t/tank/out/c\n\
                     M\t/\t/tank/src/dir/\n";
        let changes = parse_diff(diff, b"/tank/src", &[]).unwrap();
        assert_eq!(changes.complete, rels(&["", "in", "away", "dir"]));
        assert!(changes.walk.is_empty());
        let root = parse_diff(b"+\tF\t/etc/x\n", b"/", &[]).unwrap();
        assert_eq!(root.complete, rels(&["etc"]));
    }

    #[test]
    fn hard_links_the_root_and_filter_files_are_not_trusted_or_walked() {
        assert!(parse_diff(b"M\tF\t/tank/src/a\t(+1)\n", b"/tank/src", &[]).is_err());
        assert!(parse_diff(b"-\t/\t/tank/src\n", b"/tank/src", &[]).is_err());
        assert!(parse_diff(b"R\t/\t/tank/src\t/tank/other\n", b"/tank/src", &[]).is_err());
        assert!(parse_diff(b"M\tF\t/tank/src/.rsync-filter\n", b"/tank/src", &[b".rsync-filter".to_vec()]).is_err());
        let changes = parse_diff(b"M\tF\t/tank/src/a/.rsync-filter\n", b"/tank/src", &[b".rsync-filter".to_vec()]).unwrap();
        assert_eq!(changes.walk, rels(&["a"]));
        assert!(parse_diff(b"garbage\n", b"/tank/src", &[]).is_err());
    }

    #[test]
    fn snapshot_names_carry_the_date_in_utc() {
        assert_eq!(civil_from_days(0), (1970, 1, 1));
        assert_eq!(civil_from_days(20_795), (2026, 12, 8));
        assert_eq!(civil_from_days(11_016), (2000, 2, 29));
        let name = snapshot_name("tank/roms", "0011aabb", 1);
        assert!(name.starts_with("tank/roms@xs-0011aabb-20"), "{name}");
        assert!(name.ends_with("-2"), "{name}");
    }
}
