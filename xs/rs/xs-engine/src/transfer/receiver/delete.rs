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

use xs_wire::output::file_type;

use crate::filter::FilterList;
use crate::scan;
use crate::transfer::event::taken_event;

use super::Receiving;

/// rsync's `RERR_DEL_LIMIT`.
pub(super) const DELETE_LIMIT: i32 = 25;

/// An entry of the destination that the source does not have.
pub(super) struct Candidate {
    pub(super) path: PathBuf,
    pub(super) rel: Vec<u8>,
    pub(super) is_dir: bool,
}

/// Note what in a directory's listing is not among `names` (the source's, sorted) and not
/// protected, for removal at the end. True when there is something to remove.
pub(super) fn note_extras<'l>(
    r: &Receiving,
    dir: &Path,
    rel: &[u8],
    names: &std::collections::HashSet<&[u8]>,
    listing: impl Iterator<Item = (&'l Vec<u8>, bool)>,
    filters: &FilterList,
) -> io::Result<bool> {
    let mut found = Vec::new();
    for (name, is_dir) in listing {
        if names.contains(name.as_slice()) {
            continue;
        }
        let rel = scan::join_rel(rel, name);
        if filters.protected(&rel, is_dir, r.opts.delete_excluded, false) {
            continue;
        }
        let path = dir.join(std::ffi::OsStr::from_bytes(name));
        let charge = r.directory_budget.reserve(std::mem::size_of::<Candidate>() * 2 + path.capacity() + rel.capacity())?;
        found.push((Candidate { path, rel, is_dir }, charge));
    }
    let any = !found.is_empty();
    r.deletions.lock().unwrap().extend(found);
    Ok(any)
}

/// Remove the noted extras, deepest first; called once every file is in place.
pub(super) fn run(r: &Receiving, sender_failed: bool) {
    let mut candidates = std::mem::take(&mut *r.deletions.lock().unwrap());
    if candidates.is_empty() {
        return;
    }
    if sender_failed && !r.opts.ignore_errors {
        crate::progress::eprint("xs-rs: IO error encountered -- skipping file deletion");
        return;
    }
    // rsync processes a directory's extras from the end of its sorted list.
    candidates.sort_by(|(a, _), (b, _)| b.path.cmp(&a.path));
    crate::progress::stats().deleting.store(true, Ordering::Relaxed);
    for (candidate, _charge) in candidates {
        let _ = remove_tree(r, &candidate.path, candidate.is_dir, &candidate.rel, true, true);
        if r.delete_limited.load(Ordering::Relaxed) {
            break;
        }
    }
    crate::progress::stats().deleting.store(false, Ordering::Relaxed);
}

/// Whether one more deletion is allowed under `--max-delete` (only `limited` ones count).
fn permit(r: &Receiving, limited: bool) -> bool {
    let limit = r.opts.max_delete;
    if !limited || limit < 0 || r.delete_count.load(Ordering::Relaxed) < limit as u64 {
        return true;
    }
    if !r.delete_limited.swap(true, Ordering::Relaxed) {
        crate::progress::eprint(&format!("xs-rs: Deletions stopped due to --max-delete limit ({limit})"));
    }
    false
}

/// Remove `path` and, for a directory, everything in it that no rule protects; `report`
/// emits `*deleting` for each entry removed. False when something stayed. A dry run removes
/// nothing but reports and counts what it would.
pub(super) fn remove_tree(r: &Receiving, path: &Path, is_dir: bool, rel: &[u8], limited: bool, report: bool) -> bool {
    if !permit(r, limited) {
        return false;
    }
    let opts = r.opts;
    if is_dir {
        let filters = opts.filters.in_directory(path, true);
        let mut children = match list(path) {
            Err(error) if error.kind() == io::ErrorKind::PermissionDenied => {
                let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o700));
                list(path)
            }
            other => other,
        };
        if let Err(error) = &children {
            if !(opts.dry_run && error.kind() == io::ErrorKind::NotFound) {
                crate::progress::eprint(&format!("xs-rs: delete_file: opendir \"{}\" failed: {}", path.display(), crate::errors::describe(error)));
                r.partial_failure.store(true, Ordering::Relaxed);
                return false;
            }
            children = Ok(Vec::new());
        }
        let mut ok = true;
        for (name, child_is_dir) in children.unwrap().into_iter().rev() {
            let child_rel = scan::join_rel(rel, &name);
            if filters.protected(&child_rel, child_is_dir, opts.delete_excluded, true) {
                if ok {
                    crate::progress::eprint(&format!("xs-rs: cannot delete non-empty directory: {}", String::from_utf8_lossy(rel)));
                }
                ok = false;
                continue;
            }
            if !remove_tree(r, &path.join(std::ffi::OsStr::from_bytes(&name)), child_is_dir, &child_rel, limited, report) {
                ok = false;
            }
        }
        if !ok || !permit(r, limited) {
            return false;
        }
        if !opts.dry_run {
            if let Err(error) = fs::remove_dir(path) {
                // -b without a directory leaves its backups in it: rsync says so, and goes on.
                if opts.backup && error.raw_os_error() == Some(libc::ENOTEMPTY) {
                    crate::progress::eprint(&format!("xs-rs: cannot delete non-empty directory: {}", String::from_utf8_lossy(rel)));
                    return false;
                }
                crate::progress::eprint(&format!("xs-rs: delete_file: rmdir \"{}\" failed: {}", path.display(), crate::errors::describe(&error)));
                r.partial_failure.store(true, Ordering::Relaxed);
                return false;
            }
        }
    } else if !opts.dry_run {
        if let Err(error) = crate::transfer::file::remove_or_keep(opts, path) {
            if error.kind() != io::ErrorKind::NotFound {
                crate::progress::eprint(&format!("xs-rs: delete_file: unlink \"{}\" failed: {}", path.display(), crate::errors::describe(&error)));
                r.partial_failure.store(true, Ordering::Relaxed);
                return false;
            }
        }
    }
    if report {
        let kind = if is_dir { file_type::DIR } else { file_type::NONE };
        let _ = r.emit(taken_event(b"*deleting  ", rel, b"", kind, 0, 0));
    }
    r.deleted.fetch_add(1, Ordering::Relaxed);
    crate::progress::stats().deleted.fetch_add(1, Ordering::Relaxed);
    if limited && opts.max_delete >= 0 {
        r.delete_count.fetch_add(1, Ordering::Relaxed);
    }
    true
}

/// A directory's entries, by name, each with whether it is a directory (not followed).
fn list(path: &Path) -> io::Result<Vec<(Vec<u8>, bool)>> {
    let mut entries: Vec<(Vec<u8>, bool)> = fs::read_dir(path)?
        .flatten()
        .map(|item| (item.file_name().as_bytes().to_vec(), item.file_type().is_ok_and(|kind| kind.is_dir())))
        .collect();
    entries.sort();
    Ok(entries)
}
