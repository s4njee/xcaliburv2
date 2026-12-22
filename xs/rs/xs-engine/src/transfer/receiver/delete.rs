//! `--delete`: what the destination has and the source does not. Each directory's
//! generator notes its extras as candidates; once every file is in place they are removed,
//! deepest path first, unless the sender reported an I/O error (rsync's "IO error
//! encountered -- skipping file deletion", unless `--ignore-errors`). The C++ engine does
//! the same (`delete_candidates`, `finalize_tree` and `remove_tree` in fs.cpp), for every
//! `--delete-WHEN`.

use std::fs;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;

use crate::filter::FilterList;
use crate::protocol::{T_BLK, T_CHR, T_DIR, T_FIFO, T_LNK, T_NONE, T_REG, T_SOCK};
use crate::rsync_options::Topic;
use crate::scan;
use crate::transfer::event::taken_event;

use super::Receiving;

/// rsync's `RERR_DEL_LIMIT`.
pub(super) const DELETE_LIMIT: i32 = 25;

/// An entry of the destination that the source does not have.
pub(super) struct Candidate {
    pub(super) path: PathBuf,
    pub(super) rel: Vec<u8>,
    pub(super) kind: u8,
    /// The rules of the directory it is in, as they were when it was noted.
    pub(super) rules: std::sync::Arc<FilterList>,
}

fn parent(rel: &[u8]) -> &[u8] {
    rel.iter().rposition(|&byte| byte == b'/').map_or(&b""[..], |slash| &rel[..slash])
}

/// Whether the rules keep `rel` from being deleted; `-vv` says which one decided.
/// `emptying`: its directory goes, and a perishable rule does not hold.
fn protected(r: &Receiving, rules: &FilterList, rel: &[u8], is_dir: bool, emptying: bool, place: &[u8]) -> bool {
    let kept = rules.protected(rel, is_dir, r.opts.delete_excluded, emptying);
    if r.opts.info.shows(Topic::DebugFilter, 1) {
        if let Some(pattern) = rules.protecting(rel, is_dir, r.opts.delete_excluded, emptying, kept) {
            let how = if kept { "protecting" } else { "risking" };
            let what = if is_dir { "directory" } else { "file" };
            let pattern = String::from_utf8_lossy(&pattern).into_owned();
            say(r, place, format!("[generator] {how} {what} {} because of pattern {pattern}", r.shown(rel)));
        }
    }
    kept
}

/// Note what in a directory's listing is not among `names` (the source's, sorted) and not
/// protected, for removal at the end. True when there is something to remove.
pub(super) fn note_extras<'l>(
    r: &Receiving,
    dir: &Path,
    rel: &[u8],
    names: &std::collections::HashSet<&[u8]>,
    listing: impl Iterator<Item = (&'l Vec<u8>, u8)>,
    filters: &FilterList,
) -> io::Result<bool> {
    let mut found = Vec::new();
    let rules = std::sync::Arc::new(filters.clone());
    for (name, kind) in listing {
        let entry = scan::join_rel(rel, name);
        let is_dir = kind == T_DIR;
        if names.contains(name.as_slice()) {
            if r.opts.info.shows(Topic::DebugFilter, 1) {
                // As rsync, which asks about the whole directory.
                protected(r, filters, &entry, is_dir, false, rel);
            }
            continue;
        }
        // --delete-after goes by the merge files the transfer brings: asked again in `run`.
        let later = r.opts.delete_after && r.opts.filters.is_local();
        if !later && protected(r, filters, &entry, is_dir, false, rel) {
            continue;
        }
        let path = dir.join(std::ffi::OsStr::from_bytes(name));
        let charge = r.directory_budget.reserve(std::mem::size_of::<Candidate>() * 2 + path.capacity() + entry.capacity())?;
        found.push((Candidate { path, rel: entry, kind, rules: rules.clone() }, charge));
    }
    // --delete-before asks what will really go, for the directory's time.
    let any = if r.opts.delete_before && !r.opts.dry_run {
        found.iter().any(|(extra, _)| extra.kind != T_DIR || goes_whole(r, &extra.rules, &extra.path, &extra.rel))
    } else {
        !found.is_empty()
    };
    r.deletions.lock().unwrap().extend(found);
    Ok(any)
}

/// Whether nothing in this extra directory is protected, so that it can go.
fn goes_whole(r: &Receiving, rules: &FilterList, path: &Path, rel: &[u8]) -> bool {
    let rules = rules.in_directory(path, rel, true);
    list(path).is_ok_and(|children| {
        children.iter().all(|(name, kind)| {
            let (path, rel) = (path.join(std::ffi::OsStr::from_bytes(name)), scan::join_rel(rel, name));
            !rules.protected(&rel, *kind == T_DIR, r.opts.delete_excluded, true)
                && (*kind != T_DIR || goes_whole(r, &rules, &path, &rel))
        })
    })
}

/// Remove the noted extras, called once every file is in place: directory by directory as
/// rsync's generator reaches them, and in each from the end of its list.
pub(super) fn run(r: &Receiving, sender_failed: bool) {
    let mut candidates = std::mem::take(&mut *r.deletions.lock().unwrap());
    if sender_failed && !r.opts.ignore_errors {
        r.notice("IO error encountered -- skipping file deletion".into());
        return;
    }
    candidates.sort_by(|(a, _), (b, _)| {
        crate::order::compare(parent(&a.rel), true, parent(&b.rel), true)
            .then_with(|| crate::order::compare(&b.rel, b.kind == T_DIR, &a.rel, a.kind == T_DIR))
    });
    crate::progress::stats().deleting.store(true, Ordering::Relaxed);
    if r.opts.delete_after && r.opts.filters.is_local() {
        // Asked of every one before any goes: a merge file may be among them.
        let mut filters: Option<(Vec<u8>, std::sync::Arc<FilterList>)> = None;
        candidates.retain_mut(|(candidate, _)| {
            let dir = parent(&candidate.rel).to_vec();
            if filters.as_ref().is_none_or(|(of, _)| *of != dir) {
                let path = candidate.path.parent().unwrap_or(Path::new("."));
                let rules = std::sync::Arc::new(filters_in(r, path, &dir));
                filters = Some((dir.clone(), rules));
            }
            let (_, rules) = filters.as_ref().expect("just set");
            candidate.rules = rules.clone();
            !protected(r, rules, &candidate.rel, candidate.kind == T_DIR, false, &dir)
        });
    }
    for (candidate, _charge) in candidates {
        let _ = remove_tree(r, &candidate.rules, &candidate.path, candidate.kind, &candidate.rel, &candidate.rel, true, true);
    }
    crate::progress::stats().deleting.store(false, Ordering::Relaxed);
}

/// `--max-delete` left some: say how many, once, at the end.
pub(super) fn report_limit(r: &Receiving) {
    let skipped = r.delete_skipped.load(Ordering::Relaxed);
    if skipped > 0 {
        crate::progress::eprint(&format!("Deletions stopped due to --max-delete limit ({skipped} skipped)"));
    }
}

/// One of rsync's lines about deleting, in its place among them; without `-v` or `--info`, at
/// once.
fn say(r: &Receiving, dir: &[u8], text: String) {
    if r.speaks() {
        let _ = r.emit(crate::output::among_deletions(dir, text.into_bytes()));
    } else {
        r.notice(text);
    }
}

/// One entry, a directory already emptied. `top` is the extra it is, or is inside. False
/// when it stayed.
fn remove_one(r: &Receiving, path: &Path, kind: u8, rel: &[u8], top: &[u8], limited: bool, report: bool) -> bool {
    let opts = r.opts;
    if limited && opts.max_delete >= 0 && r.delete_count.load(Ordering::Relaxed) >= opts.max_delete as u64 {
        r.delete_limited.store(true, Ordering::Relaxed);
        r.delete_skipped.fetch_add(1, Ordering::Relaxed);
        return false;
    }
    let is_dir = kind == T_DIR;
    if !opts.dry_run {
        let removed = if is_dir { fs::remove_dir(path) } else { crate::transfer::file::remove_or_keep(opts, path) };
        match removed {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            // What a rule protects, or -b kept there: rsync says so, and goes on.
            Err(error) if is_dir && error.raw_os_error() == Some(libc::ENOTEMPTY) => {
                say(r, parent(top), format!("cannot delete non-empty directory: {}", r.shown(rel)));
                return false;
            }
            Err(error) => {
                let call = if is_dir { "rmdir" } else { "unlink" };
                let reason = crate::errors::describe(&error);
                crate::progress::eprint(&format!("xs-rs: delete_file: {call} \"{}\" failed: {reason}", path.display()));
                r.partial_failure.store(true, Ordering::Relaxed);
                return false;
            }
        }
        for (about, text) in crate::output::take_notes() {
            // -b's word on this one; what it kept of the files sent is said after the items.
            if about == rel {
                let _ = r.emit(crate::output::among_deletions(parent(top), text));
            } else {
                let _ = r.emit(crate::output::message(crate::output::Phase::End, &about, false, text));
            }
        }
    }
    if report {
        let _ = r.emit(taken_event(b"*deleting  ", rel, top, kind, 0, 0));
    }
    r.deleted.fetch_add(1, Ordering::Relaxed);
    crate::progress::stats().deleted.fetch_add(1, Ordering::Relaxed);
    if limited && opts.max_delete >= 0 {
        r.delete_count.fetch_add(1, Ordering::Relaxed);
    }
    true
}

/// The rules in the destination directory `path`, `rel` in the transfer: with the merge files
/// it and the directories above it hold, as they are now.
pub(super) fn filters_in(r: &Receiving, path: &Path, rel: &[u8]) -> FilterList {
    let rules = &r.opts.filters;
    if !rules.is_local() {
        return rules.clone();
    }
    if rel.is_empty() {
        // The destination's own file counts when the directory itself is in the transfer.
        return if r.root_sent.load(Ordering::Relaxed) { rules.in_directory(path, rel, true) } else { rules.at(path) };
    }
    let above = path.parent().filter(|above| !above.as_os_str().is_empty()).unwrap_or(Path::new("."));
    filters_in(r, above, parent(rel)).in_directory(path, rel, true)
}

/// [`filters_in`] as it was when this run first came to the directory, before it wrote any
/// file there: rsync, too, reads a directory's merge file as it enters it.
pub(super) fn filters_first_in(r: &Receiving, path: &Path, rel: &[u8]) -> std::sync::Arc<FilterList> {
    if let Some(known) = r.first_rules.lock().unwrap().get(rel) {
        return known.clone();
    }
    let rules = &r.opts.filters;
    let found = if rel.is_empty() || !rules.is_local() {
        filters_in(r, path, rel)
    } else {
        let above = path.parent().filter(|above| !above.as_os_str().is_empty()).unwrap_or(Path::new("."));
        filters_first_in(r, above, parent(rel)).in_directory(path, rel, true)
    };
    let found = std::sync::Arc::new(found);
    if rules.is_local() {
        r.first_rules.lock().unwrap().insert(rel.to_vec(), found.clone());
    }
    found
}

/// Everything in a directory that no rule protects, last entry first. False when something
/// stayed. `rules` are those of the directory it is in.
fn remove_contents(r: &Receiving, rules: &FilterList, path: &Path, rel: &[u8], top: &[u8], limited: bool, report: bool) -> bool {
    let opts = r.opts;
    let filters = rules.in_directory(path, rel, true);
    // As rsync, a directory this user may not empty is opened up first.
    let mut opened = None;
    if !opts.dry_run {
        if let Ok(metadata) = fs::symlink_metadata(path) {
            let mode = metadata.permissions().mode() & 0o7777;
            if mode & 0o200 == 0 && fs::set_permissions(path, fs::Permissions::from_mode(mode | 0o200)).is_ok() {
                opened = Some(mode);
            }
        }
    }
    let mut children = list(path);
    if let Err(error) = &children {
        // One that has gone is deleted: a dry run's, or an emptied --partial-dir.
        if error.kind() != io::ErrorKind::NotFound {
            crate::progress::eprint(&format!(
                "xs-rs: delete_file: opendir \"{}\" failed: {}",
                path.display(),
                crate::errors::describe(error)
            ));
            r.partial_failure.store(true, Ordering::Relaxed);
            say(r, parent(top), format!("cannot delete non-empty directory: {}", r.shown(rel)));
            return false;
        }
        children = Ok(Vec::new());
    }
    let mut ok = true;
    for (name, kind) in children.unwrap().into_iter().rev() {
        let child_rel = scan::join_rel(rel, &name);
        let is_dir = kind == T_DIR;
        if protected(r, &filters, &child_rel, is_dir, true, parent(top)) {
            ok = false;
            continue;
        }
        let child = path.join(std::ffi::OsStr::from_bytes(&name));
        if is_dir && !remove_contents(r, &filters, &child, &child_rel, top, limited, report) {
            ok = false;
            if opts.dry_run {
                continue;
            }
        }
        ok &= remove_one(r, &child, kind, &child_rel, top, limited, report);
    }
    if !ok {
        say(r, parent(top), format!("cannot delete non-empty directory: {}", r.shown(rel)));
        // It stays, so it stays as it was.
        if let Some(mode) = opened {
            let _ = fs::set_permissions(path, fs::Permissions::from_mode(mode));
        }
    }
    ok
}

/// Empty and remove a directory that is in the way of something else (--force, --delete).
pub(super) fn empty_directory(r: &Receiving, path: &Path, rel: &[u8]) -> bool {
    let above = path.parent().filter(|above| !above.as_os_str().is_empty()).unwrap_or(Path::new("."));
    // rsync has the rules of the directories above at hand only while it deletes as it goes, and
    // a server that deletes nothing else was not sent any.
    let opts = r.opts;
    let rules = if opts.del && !opts.delete_before && !opts.delete_after {
        filters_first_in(r, above, parent(rel))
    } else if !opts.del && opts.am_server && !opts.local_run {
        Default::default()
    } else {
        std::sync::Arc::new(opts.filters.at(above))
    };
    if !remove_contents(r, &rules, path, rel, rel, true, true) {
        return false;
    }
    let gone = r.opts.dry_run || fs::remove_dir(path).is_ok();
    if !gone {
        // Backups stay in it, say.
        say(r, parent(rel), format!("cannot delete non-empty directory: {}", r.shown(rel)));
    }
    gone
}

/// Remove `path` and, for a directory, everything in it that no rule protects; `report`
/// emits `*deleting` for each entry removed. False when something stayed. A dry run removes
/// nothing but reports and counts what it would. `top` is the extra this is part of.
#[allow(clippy::too_many_arguments)]
pub(super) fn remove_tree(
    r: &Receiving,
    rules: &FilterList,
    path: &Path,
    kind: u8,
    rel: &[u8],
    top: &[u8],
    limited: bool,
    report: bool,
) -> bool {
    (kind != T_DIR || remove_contents(r, rules, path, rel, top, limited, report))
        && remove_one(r, path, kind, rel, top, limited, report)
}

/// A directory's entries, in rsync's order, each with its type (a symlink is not followed).
fn list(path: &Path) -> io::Result<Vec<(Vec<u8>, u8)>> {
    use std::os::unix::fs::FileTypeExt;
    let mut entries: Vec<(Vec<u8>, u8)> = fs::read_dir(path)?
        .flatten()
        .map(|item| {
            let kind = item.file_type().map_or(T_NONE, |kind| {
                if kind.is_dir() {
                    T_DIR
                } else if kind.is_file() {
                    T_REG
                } else if kind.is_symlink() {
                    T_LNK
                } else if kind.is_fifo() {
                    T_FIFO
                } else if kind.is_socket() {
                    T_SOCK
                } else if kind.is_char_device() {
                    T_CHR
                } else {
                    T_BLK
                }
            });
            (item.file_name().as_bytes().to_vec(), kind)
        })
        .collect();
    entries.sort_by(|a, b| crate::order::compare(&a.0, a.1 == T_DIR, &b.0, b.1 == T_DIR));
    Ok(entries)
}
