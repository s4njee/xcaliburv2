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
use std::sync::Arc;

use xs_wire::output::file_type;

use crate::filter::FilterList;
use crate::protocol::Options;
use crate::scan;
use crate::transfer::event::taken_event;
use crate::trash::run::Had;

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
        // --delete-after goes by the merge files the transfer brings: asked in `run`.
        let later = r.opts.delete_after && r.opts.filters.is_local();
        if !later && filters.protected(&rel, is_dir, r.opts.delete_excluded, false) {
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
        crate::progress::eprint("xs: IO error encountered -- skipping file deletion");
        return;
    }
    if r.opts.delete_after && r.opts.filters.is_local() {
        r.rules.lock().unwrap().clear();
        // Asked of every one before any goes: a merge file may be among them.
        candidates.retain(|(candidate, _)| {
            let above = candidate.rel.iter().rposition(|&byte| byte == b'/').map_or(&b""[..], |at| &candidate.rel[..at]);
            let folder = candidate.path.parent().unwrap_or(Path::new("."));
            !r.rules_in(folder, above).protected(&candidate.rel, candidate.is_dir, r.opts.delete_excluded, false)
        });
    }
    if let Some(share) = r.opts.max_delete_share {
        if !within_share(r, &candidates, share) {
            r.delete_limited.store(true, Ordering::Relaxed);
            return;
        }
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

/// `--max-delete=N%` (UX-U6): whether what `--delete` would remove is at most that share of
/// the destination; if not, says why, naming an empty source as the likely cause. The
/// destination is every directory listed plus what is inside the directories to go.
fn within_share<C>(r: &Receiving, candidates: &[(Candidate, C)], share: u32) -> bool {
    let mut doomed = 0u64;
    let mut total = r.listed_entries.load(Ordering::Relaxed);
    for (candidate, _) in candidates {
        let (removed, inside) = measure(r, &candidate.path, candidate.is_dir, &candidate.rel);
        doomed += removed;
        total += inside;
    }
    if total == 0 || u128::from(doomed) * 10_000 <= u128::from(share) * u128::from(total) {
        return true;
    }
    let limit = crate::cli::share_text(share);
    let actual = crate::cli::share_over(doomed, total, share);
    let what = if r.opts.dry_run { "would refuse" } else { "refusing" };
    let text = if r.source_has_files.load(Ordering::Relaxed) {
        format!("xs: {what} to delete {doomed} of {total} entries in the destination ({actual}), more than --max-delete={limit}")
    } else {
        format!(
            "xs: the source has no files (is it mounted?); {what} to delete {doomed} of {total} entries in the destination ({actual}), more than --max-delete={limit}"
        )
    };
    crate::progress::eprint(&text);
    false
}

impl Receiving<'_> {
    /// The rules inside the directory `rel`, at `path`: its own merge files' and those of every
    /// directory above it. As in rsync, they are read when the transfer reaches the directory,
    /// before it replaces those files.
    pub(super) fn rules_in(&self, path: &Path, rel: &[u8]) -> Arc<FilterList> {
        if let Some(found) = self.rules.lock().unwrap().get(rel) {
            return found.clone();
        }
        let inside = |filters: &FilterList| {
            if filters.is_local() {
                filters.in_directory(path, rel, true)
            } else {
                filters.clone()
            }
        };
        let own = Arc::new(match (rel, path.parent()) {
            (b"" | b".", _) if !self.root_sent.load(Ordering::Relaxed) => self.opts.filters.at(path),
            (b"" | b".", _) | (_, None) => inside(&self.opts.filters),
            (_, Some(parent)) => {
                let above = rel.iter().rposition(|&byte| byte == b'/').map_or(&b""[..], |at| &rel[..at]);
                inside(&self.rules_in(parent, above))
            }
        });
        if own.is_local() {
            self.rules.lock().unwrap().entry(rel.to_vec()).or_insert(own).clone()
        } else {
            own
        }
    }
}

/// What removing `path` would remove, by `remove_tree`'s rules, and how many entries are
/// inside it (it not counted), for `within_share`.
fn measure(r: &Receiving, path: &Path, is_dir: bool, rel: &[u8]) -> (u64, u64) {
    if !is_dir {
        return (1, 0);
    }
    let filters = r.rules_in(path, rel);
    let Ok(children) = list(path) else {
        return (1, 0);
    };
    let (mut removed, mut inside, mut whole) = (0, 0, true);
    for (name, child_is_dir) in children {
        let child_rel = scan::join_rel(rel, &name);
        let child = path.join(std::ffi::OsStr::from_bytes(&name));
        let (child_removed, child_inside) = measure(r, &child, child_is_dir, &child_rel);
        inside += 1 + child_inside;
        if filters.protected(&child_rel, child_is_dir, r.opts.delete_excluded, true) {
            whole = false;
        } else {
            removed += child_removed;
            whole &= child_removed == 1 + child_inside;
        }
    }
    (removed + u64::from(whole), inside)
}

/// Whether one more deletion is allowed under `--max-delete` (only `limited` ones count).
fn permit(r: &Receiving, limited: bool) -> bool {
    let limit = r.opts.max_delete;
    if !limited || limit < 0 || r.delete_count.load(Ordering::Relaxed) < limit as u64 {
        return true;
    }
    if !r.delete_limited.swap(true, Ordering::Relaxed) {
        crate::progress::eprint(&format!("xs: Deletions stopped due to --max-delete limit ({limit})"));
    }
    false
}

/// What a folder that is to go is now, for `--trash`.
fn had_before(opts: &Options, path: &Path) -> Option<Had> {
    opts.trash.as_ref().filter(|_| !opts.dry_run).and_then(|_| path.symlink_metadata().ok()).map(|meta| Had::from(&meta))
}

/// Empty and remove a folder that is in the way of something else (`--force`, `--delete`). What
/// is in it counts for `--max-delete` and is reported, and the folder itself is not, as rsync's.
pub(super) fn clear_folder(r: &Receiving, path: &Path, rel: &[u8]) -> bool {
    let had = had_before(r.opts, path);
    remove_contents(r, path, rel, true, true) && (r.opts.dry_run || remove_folder(r.opts, path, had).is_ok())
}

/// Remove everything in a folder that no rule protects. False when something stayed.
fn remove_contents(r: &Receiving, path: &Path, rel: &[u8], limited: bool, report: bool) -> bool {
    let opts = r.opts;
    let filters = r.rules_in(path, rel);
    // As rsync, a folder this user may not empty is opened up first.
    let mut opened = None;
    if !opts.dry_run {
        let mode = path.symlink_metadata().map_or(0o700, |meta| meta.permissions().mode() & 0o7777);
        if mode & 0o200 == 0 && fs::set_permissions(path, fs::Permissions::from_mode(mode | 0o200)).is_ok() {
            opened = Some(mode);
        }
    }
    let mut children = match list(path) {
        Err(error) if !opts.dry_run && error.kind() == io::ErrorKind::PermissionDenied => {
            let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o700));
            list(path)
        }
        other => other,
    };
    if let Err(error) = &children {
        if !(opts.dry_run && error.kind() == io::ErrorKind::NotFound) {
            r.file_failed(
                path,
                Some(error),
                &format!("delete_file: opendir \"{}\" failed: {}", path.display(), crate::errors::describe(error)),
            );
            return false;
        }
        children = Ok(Vec::new());
    }
    let mut ok = true;
    for (name, child_is_dir) in children.unwrap().into_iter().rev() {
        let child_rel = scan::join_rel(rel, &name);
        if filters.protected(&child_rel, child_is_dir, opts.delete_excluded, true) {
            if ok {
                crate::progress::eprint(&format!("xs: cannot delete non-empty directory: {}", String::from_utf8_lossy(rel)));
            }
            ok = false;
            continue;
        }
        let child = path.join(std::ffi::OsStr::from_bytes(&name));
        if !remove_tree(r, &child, child_is_dir, &child_rel, limited, report) {
            ok = false;
        }
    }
    // It stays, so it stays as it was.
    if let Some(mode) = opened.filter(|_| !ok) {
        let _ = fs::set_permissions(path, fs::Permissions::from_mode(mode));
    }
    ok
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
        // As it is before what is in it goes, for --trash.
        let had = had_before(opts, path);
        if !remove_contents(r, path, rel, limited, report) || !permit(r, limited) {
            return false;
        }
        if !opts.dry_run {
            if let Err(error) = remove_folder(opts, path, had) {
                // -b without a directory leaves its backups in it: rsync says so, and goes on.
                if opts.backup && error.raw_os_error() == Some(libc::ENOTEMPTY) {
                    crate::progress::eprint(&format!("xs: cannot delete non-empty directory: {}", String::from_utf8_lossy(rel)));
                    return false;
                }
                r.file_failed(
                    path,
                    Some(&error),
                    &format!("delete_file: rmdir \"{}\" failed: {}", path.display(), crate::errors::describe(&error)),
                );
                return false;
            }
        }
    } else if !opts.dry_run {
        if let Err(error) = crate::transfer::file::remove_or_keep(opts, path) {
            if error.kind() != io::ErrorKind::NotFound {
                r.file_failed(
                    path,
                    Some(&error),
                    &format!("delete_file: unlink \"{}\" failed: {}", path.display(), crate::errors::describe(&error)),
                );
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

/// Remove an empty folder, which had the attributes `had`; `--trash` notes it.
pub(super) fn remove_folder(opts: &Options, path: &Path, had: Option<Had>) -> io::Result<()> {
    if let (Some(trash), Some(had)) = (&opts.trash, had) {
        trash.removed_folder(path, had)?;
    }
    fs::remove_dir(path)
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
