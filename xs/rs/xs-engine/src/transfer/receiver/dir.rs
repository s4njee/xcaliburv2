//! Directory listings on the receiver: decode a DIR frame, compare its entries
//! with the destination, create what needs no data and ask for the rest.
//!
//! In a dry run (`opts.dry_run`) the comparison and its events are the same, but nothing
//! is created, removed or changed: a directory that would be made counts as made, so its
//! entries compare against an empty listing, and needed files are reported and counted
//! instead of requested (`if (o.dry_run)` in `Receiver::gen`, `remote.cpp`).

use std::collections::{HashMap, HashSet};
use std::ffi::OsStr;
use std::fs;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use xs_wire::algorithms::{ChecksumSuite, FileDigest};
use xs_wire::resume::ResumePrefix;
use xs_wire::{Decoder, Encoder, Frame};

use crate::acls;
use crate::delta;
use crate::errors::{perms_set, times_set};
use crate::ffi;
use crate::idmap;
use crate::protocol::{
    self, bad, decode_err, feature, frame_type, Attrs, EntryMeta, Options, T_BLK, T_CHR, T_DIR, T_FIFO, T_LNK, T_NONE, T_REG,
    T_SOCK,
};
use crate::resume;
use crate::scan;
use crate::xattr;

use crate::transfer::event::{
    atime_differs, crtime_differs, directory_event, flags_differ, link_code, metadata_code, metadata_differs, taken_event,
    transferred_code, wanted_perms,
};
use crate::transfer::file::{
    chmod_link, destination_listing, flags_later, keep_acls, keep_crtime, make_dir, note_added, refused, remove_or_keep,
    set_dir_working_mode, set_dir_working_mode_with, write_error, DestDir, MetadataDiffers, Stat,
};
use crate::transfer::hardlink::{hardlink_member, HLinkMember, HardLinks};
use crate::transfer::restart;
use crate::trash::run::{is_trash, Had};

use super::index::Listing;
use super::similar;
use super::Receiving;

/// `trash::DIR`, as a listing has it.
const TRASH: &[u8] = crate::trash::DIR.as_bytes();

pub(super) const CHANGE_DIR_FAILED: &str = "change_dir ";
/// Several files for one destination that is not a directory: rsync's selection error (3).
pub(super) const NOT_A_DIRECTORY: &str = "ERROR: destination must be a directory";

const DIRECTORY_METADATA_LIMIT: usize = 256 << 20;

pub(in crate::transfer) struct DirectoryBudget {
    bytes: AtomicUsize,
    limit: usize,
}

impl Default for DirectoryBudget {
    fn default() -> Self {
        Self { bytes: AtomicUsize::new(0), limit: DIRECTORY_METADATA_LIMIT }
    }
}

impl DirectoryBudget {
    pub(in crate::transfer) fn reserve(self: &Arc<Self>, bytes: usize) -> io::Result<DirectoryCharge> {
        let mut charge = DirectoryCharge { budget: Arc::clone(self), bytes: 0 };
        charge.add(bytes)?;
        Ok(charge)
    }
}

pub(in crate::transfer) struct DirectoryCharge {
    budget: Arc<DirectoryBudget>,
    bytes: usize,
}

impl DirectoryCharge {
    fn add(&mut self, bytes: usize) -> io::Result<()> {
        let mut used = self.budget.bytes.load(Ordering::Relaxed);
        loop {
            if bytes > self.budget.limit - used {
                return bad("protocol error: directory metadata exceeds its transfer memory limit");
            }
            match self.budget.bytes.compare_exchange_weak(used, used + bytes, Ordering::Relaxed, Ordering::Relaxed) {
                Ok(_) => break,
                Err(current) => used = current,
            }
        }
        self.bytes += bytes;
        Ok(())
    }
}

impl Drop for DirectoryCharge {
    fn drop(&mut self) {
        self.budget.bytes.fetch_sub(self.bytes, Ordering::Relaxed);
    }
}

pub(in crate::transfer) fn attrs_bytes(attrs: &Attrs) -> usize {
    let xattrs = attrs
        .xattrs
        .values
        .iter()
        .map(|(name, value)| {
            // The map stores the vectors themselves as well as their separate allocations.
            std::mem::size_of::<(Vec<u8>, Vec<u8>)>() * 2 + name.capacity() + value.capacity()
        })
        .sum::<usize>();
    xattrs + attrs.acls.access.capacity() + attrs.acls.defaults.capacity()
}

/// A DIR frame as the reader decodes it, in wire order, so xattr values and id maps apply
/// as they arrived; a worker does the rest (`Receiver::gen`).
pub(in crate::transfer) struct ParsedDir {
    pub(in crate::transfer) id: u32,
    pub(in crate::transfer) parent_plus1: u32,
    pub(in crate::transfer) pidx: u32,
    pub(in crate::transfer) flags: u8,
    pub(in crate::transfer) rel: Vec<u8>,
    pub(in crate::transfer) attrs: Attrs,
    pub(in crate::transfer) attr_source: Vec<u8>,
    pub(in crate::transfer) entries: Vec<EntryMeta>,
    /// How many of its subdirectories' DIR frames the sender will send, when it says.
    pub(in crate::transfer) children: Option<u64>,
    /// Parallel to entries for a staged `-m` listing. NEED indices always use the original order.
    pub(super) pruned: Vec<bool>,
    pub(in crate::transfer) charge: DirectoryCharge,
}

/// A directory survives if it has a retained child or the receiver's rules protect it.
/// Each parent arrived before its children, so one reverse pass settles all ancestors.
pub(super) fn prune_dirs(r: &Receiving, dirs: &mut [ParsedDir]) -> io::Result<()> {
    let opts = r.opts;
    let _indexes = r.directory_budget.reserve(dirs.len() * 4 * std::mem::size_of::<(u32, usize)>())?;
    let mut by_id = HashMap::with_capacity(dirs.len());
    let mut children = HashSet::with_capacity(dirs.len());
    for (index, dir) in dirs.iter().enumerate() {
        if dir.parent_plus1 != 0 {
            let parent_id = dir.parent_plus1 - 1;
            let Some(&parent) = by_id.get(&parent_id) else { return bad("protocol error: DIR frame before its parent") };
            let parent: &ParsedDir = &dirs[parent];
            let valid = parent
                .entries
                .get(dir.pidx as usize)
                .is_some_and(|entry| entry.kind == T_DIR && scan::join_rel(&parent.rel, &entry.name) == dir.rel);
            if !valid || !children.insert((parent_id, dir.pidx)) {
                return bad("protocol error: bad parent in DIR frame");
            }
        } else if !dir.rel.is_empty() {
            return bad("protocol error: nonempty root path");
        }
        by_id.insert(dir.id, index);
    }
    for dir in dirs.iter_mut() {
        dir.charge.add(dir.entries.len())?;
        dir.pruned = dir
            .entries
            .iter()
            .map(|entry| {
                entry.kind == T_DIR
                    && !opts.filters.protected(&scan::join_rel(&dir.rel, &entry.name), true, opts.delete_excluded, false)
            })
            .collect();
    }
    for index in (0..dirs.len()).rev() {
        let dir = &dirs[index];
        if dir.parent_plus1 != 0
            && dir
                .entries
                .iter()
                .zip(&dir.pruned)
                .any(|(entry, pruned)| !pruned && entry.kind != T_NONE && !skips_type(opts, entry.kind))
        {
            let parent = by_id[&(dir.parent_plus1 - 1)];
            let child = dir.pidx as usize;
            dirs[parent].pruned[child] = false;
        }
    }
    let count = dirs.iter().flat_map(|dir| &dir.pruned).filter(|&&pruned| pruned).count();
    crate::progress::stats().dirs_seen.fetch_sub(count as u64, Ordering::Relaxed);
    Ok(())
}

/// Directories whose generator has run, and directories waiting for their parent's.
#[derive(Default)]
pub(super) struct DirTable {
    /// A generated directory's state, kept only while files it needs are still to come.
    /// Boxed, so a slot that is empty (most of them, in a large tree) costs a pointer.
    pub(super) dirs: Vec<Option<Box<RecvDir>>>,
    /// Which directories' generators have run, kept for the whole transfer.
    pub(super) generated: Vec<bool>,
    /// What a subdirectory's generator needs from its parent's listing, by (parent id,
    /// index), from the parent's generate until the subdirectory's own.
    pub(super) children: HashMap<(u32, u32), ChildRow>,
    pub(super) waiting: HashMap<u32, Vec<ParsedDir>>,
    /// Listings in parts: what the next part takes over, by the id of the part before it.
    parts: HashMap<u32, SplitDir>,
}

/// A directory listed in several DIR frames (`feature::DIR_PARTS`, OPT-M10). Each part is
/// compared, asks for its files and is freed on its own; this is what one part hands the
/// next. A part is generated only after the one before it, whose child it is, so each
/// finishes only once every later part has, and the directory's own final goes to the
/// first part's: it is applied after every part's files and subdirectories.
pub(super) struct SplitDir {
    /// The first part's id, which holds the directory's own final.
    first: u32,
    path: PathBuf,
    rel: Vec<u8>,
    /// Not made (--existing, --ignore-existing): every part is skipped.
    skipped: bool,
    created: bool,
    apply_attrs: bool,
    before: Option<Stat>,
    attrs: Attrs,
    /// The destination's entries no part has named yet: after the last part, those
    /// --delete looks at.
    listing: Listing,
    dir_modified: bool,
    working_changed: bool,
    recheck_mtime: bool,
    touched: HashSet<(u64, u64)>,
}

impl SplitDir {
    fn skipped(first: u32, path: PathBuf, rel: Vec<u8>) -> SplitDir {
        SplitDir {
            first,
            path,
            rel,
            skipped: true,
            created: false,
            apply_attrs: false,
            before: None,
            attrs: Attrs::default(),
            listing: Listing::default(),
            dir_modified: false,
            working_changed: false,
            recheck_mtime: false,
            touched: HashSet::new(),
        }
    }
}

impl DirTable {
    pub(super) fn generated(&self, id: u32) -> bool {
        self.generated.get(id as usize).copied().unwrap_or(false)
    }

    fn mark_generated(&mut self, id: u32) {
        if self.generated.len() <= id as usize {
            self.generated.resize(id as usize + 1, false);
        }
        self.generated[id as usize] = true;
    }
}

/// A subdirectory's row of its parent's listing, as its own generator needs it.
pub(super) struct ChildRow {
    path: PathBuf,
    rel: Vec<u8>,
    /// Made by this transfer (or, in a dry run, would be): nothing to list in it.
    created: bool,
    /// Made by this transfer, but its `mkdir` waits for its own generator.
    deferred: bool,
    /// What the destination had there, when it was a directory this transfer keeps.
    before: Option<Stat>,
    mode: u32,
    /// `--no-implied-dirs`: only passed through, so its attributes are its own.
    implied: bool,
    /// Not made (--existing, --ignore-existing): its listing is ignored.
    skipped: bool,
    _charge: DirectoryCharge,
}

/// Rows for every subdirectory in a listing, so its parent's state need not outlive it.
fn save_child_rows(
    r: &Receiving,
    table: &mut DirTable,
    id: u32,
    rel: &[u8],
    dest: &Path,
    entries: &[EntryMeta],
    rows: impl Fn(usize) -> (bool, bool, Option<Stat>, bool),
) -> io::Result<()> {
    for (index, entry) in entries.iter().enumerate() {
        if entry.kind != T_DIR {
            continue;
        }
        let (created, deferred, before, skipped) = rows(index);
        let path = dest.join(OsStr::from_bytes(&entry.name));
        let child_rel = scan::join_rel(rel, &entry.name);
        let charge = r.directory_budget.reserve(std::mem::size_of::<ChildRow>() * 2 + path.capacity() + child_rel.capacity())?;
        table.children.insert(
            (id, index as u32),
            ChildRow {
                path,
                rel: child_rel,
                created,
                deferred,
                before,
                mode: if entry.rdev == protocol::IMPLIED_DIR { 0o777 } else { entry.attrs.mode },
                implied: entry.rdev == protocol::IMPLIED_DIR,
                skipped,
                _charge: charge,
            },
        );
    }
    Ok(())
}

pub(super) struct FinalDir {
    pub(super) path: PathBuf,
    pub(super) attrs: Attrs,
    pub(super) apply: bool,
    /// What already matches and needs no syscall in the final pass (`mode_ok`, `time_ok`, fs.cpp).
    pub(super) mode_ok: bool,
    pub(super) time_ok: bool,
    /// An alias in this directory may be linked after directory generation.
    pub(super) recheck_mtime: bool,
    pub(super) owner_ok: bool,
}

fn charge_final(r: &Receiving, dir: FinalDir) -> io::Result<(FinalDir, DirectoryCharge)> {
    let charge =
        r.directory_budget.reserve(std::mem::size_of::<FinalDir>() * 2 + dir.path.capacity() + attrs_bytes(&dir.attrs))?;
    Ok((dir, charge))
}

/// Directories whose subtree is still being written, so their finals wait (R3). A directory
/// is finished once its own needed files are in place and every subdirectory the sender
/// listed has finished; a worker then applies its finals and tells its parent. What changes
/// a directory after every file is in place makes it, and so its ancestors, wait for the
/// end pass: --delete's extras and hard-link members. So does a sender that does not count
/// a directory's subdirectories.
#[derive(Default)]
pub(super) struct Finals {
    open: HashMap<u32, OpenDir>,
    /// Finished, with finals not yet applied.
    ready: Vec<OpenDir>,
}

struct OpenDir {
    parent: Option<u32>,
    /// Subdirectories' DIR frames to come, when the sender says.
    children: Option<u64>,
    started: u64,
    finished: u64,
    /// Files it needs are still being written.
    files: bool,
    /// Changed again at the end: --delete's extras or hard-link members.
    held: bool,
    /// Its own finals last, after those of subdirectories no DIR frame describes.
    finals: Vec<(FinalDir, DirectoryCharge)>,
    _charge: DirectoryCharge,
}

impl Finals {
    /// Take `id` out if it has finished, for its finals to be applied.
    fn finish(&mut self, id: u32) {
        let done = self.open.get(&id).is_some_and(|dir| !dir.files && !dir.held && dir.children == Some(dir.finished));
        if done {
            self.ready.extend(self.open.remove(&id));
        }
    }

    /// The last part of a listing in parts gives the directory's own final to its first
    /// part, which cannot have finished before it: back if it has (a broken sender).
    fn add_final(&mut self, first: u32, dir: (FinalDir, DirectoryCharge)) -> Option<(FinalDir, DirectoryCharge)> {
        match self.open.get_mut(&first) {
            Some(open) => {
                open.finals.push(dir);
                None
            }
            None => Some(dir),
        }
    }

    /// A subdirectory's DIR frame is being generated: one more than its parent counted
    /// would let the parent's finals go before that subdirectory is made.
    fn child_started(&mut self, parent: u32) -> io::Result<()> {
        match self.open.get_mut(&parent) {
            Some(dir) if dir.children.is_none_or(|count| dir.started < count) => {
                dir.started += 1;
                Ok(())
            }
            _ => bad("protocol error: directory child count exceeded"),
        }
    }
}

/// Track a generated directory until its subtree is finished. Called before its
/// subdirectories can be generated; `files` says whether files it needs are to come, in
/// which case its `DestDir` runs [`files_done`] once they are in place.
#[allow(clippy::too_many_arguments)]
fn track_dir(
    r: &Receiving,
    id: u32,
    parent_plus1: u32,
    children: Option<u64>,
    files: bool,
    held: bool,
    finals: Vec<(FinalDir, DirectoryCharge)>,
) -> io::Result<()> {
    let charge = r.directory_budget.reserve(std::mem::size_of::<OpenDir>() * 2)?;
    let parent = parent_plus1.checked_sub(1);
    let dir = OpenDir { parent, children, started: 0, finished: 0, files, held, finals, _charge: charge };
    let mut table = r.finals.lock().unwrap();
    table.open.insert(id, dir);
    table.finish(id);
    Ok(())
}

/// What a directory's `DestDir` runs when its last file is in place.
fn files_done(r: &Receiving, id: u32) -> impl FnOnce() + Send + Sync + 'static {
    let finals = Arc::clone(&r.finals);
    move || {
        let mut table = finals.lock().unwrap();
        if let Some(dir) = table.open.get_mut(&id) {
            dir.files = false;
        }
        table.finish(id);
    }
}

/// Apply the finals of every finished directory, then count it done for its parent.
/// No lock is held while they are applied: a parent's finals, and its mode above all,
/// come only after its subdirectories' are applied.
pub(super) fn settle_finals(r: &Receiving) {
    loop {
        let Some(dir) = r.finals.lock().unwrap().ready.pop() else {
            return;
        };
        for (final_dir, _charge) in &dir.finals {
            apply_final(r.opts, final_dir);
        }
        if let Some(parent) = dir.parent {
            let mut table = r.finals.lock().unwrap();
            if let Some(parent_dir) = table.open.get_mut(&parent) {
                parent_dir.finished += 1;
            }
            table.finish(parent);
        }
    }
}

/// Every final not applied yet, for the end pass.
pub(super) fn remaining_finals(r: &Receiving) -> Vec<(FinalDir, DirectoryCharge)> {
    let mut table = r.finals.lock().unwrap();
    let Finals { open, ready } = &mut *table;
    ready.drain(..).chain(open.drain().map(|(_, dir)| dir)).flat_map(|dir| dir.finals).collect()
}

/// Set a directory's mode, times, owner, xattrs and ACLs: only what differs, so a directory
/// already right costs no syscall, as in fs.cpp's final pass.
pub(super) fn apply_final(opts: &Options, final_dir: &FinalDir) {
    if !final_dir.apply {
        return;
    }
    let owned = opts.fake_super || final_dir.owner_ok || idmap::chown_path(&final_dir.path, opts, &final_dir.attrs, false);
    let mut mode = final_dir.attrs.mode & if owned { 0o7777 } else { 0o1777 };
    let keep = opts.fake_super && !(final_dir.mode_ok && final_dir.owner_ok);
    if keep {
        let (uid, gid) = idmap::targets(opts, &final_dir.attrs);
        mode = crate::fake_super::keep(&final_dir.path, uid, gid, mode);
    }
    // `attrs.mode` is the directory's final mode, with or without -p.
    if keep || !final_dir.mode_ok || (!opts.fake_super && !final_dir.owner_ok && mode & 0o6000 != 0) {
        perms_set(&final_dir.path, fs::set_permissions(&final_dir.path, fs::Permissions::from_mode(mode)));
    }
    if opts.preserve_mtime(T_DIR) {
        let time_ok = final_dir.time_ok
            && (!final_dir.recheck_mtime
                || fs::metadata(&final_dir.path).is_ok_and(|metadata| {
                    metadata.mtime() == final_dir.attrs.mtime && metadata.mtime_nsec() == final_dir.attrs.mtime_ns as i64
                }));
        if !time_ok {
            let set = ffi::set_mtime(&final_dir.path, final_dir.attrs.mtime, final_dir.attrs.mtime_ns as i64, false);
            times_set(&final_dir.path, set);
        }
    }
    keep_crtime(&final_dir.path, &final_dir.path, T_DIR, &final_dir.attrs, opts);
    if opts.xattrs != 0 {
        let _ = xattr::apply(&final_dir.attrs.xattrs, &final_dir.path, T_DIR, &opts.filters, opts);
    }
    keep_acls(&final_dir.path, &final_dir.path, T_DIR, &final_dir.attrs, opts);
    if opts.fileflags {
        let before = fs::symlink_metadata(&final_dir.path).ok().map(|now| Stat::from(&now));
        flags_later(opts, &final_dir.path, T_DIR, &final_dir.attrs, 0, before.as_ref(), true);
    }
}

/// Clear `target`, which holds `existing`, for a new entry of another type (`what`, as
/// the C++ message names it); nothing is removed in a dry run. As `make_way` in fs.cpp,
/// without --force or --delete a directory in the way is replaced only when empty: a
/// non-empty one is left alone, reported, and the entry skipped with a partial-transfer
/// error (false). With either, it goes with everything in it that no rule protects. Deletions are counted as C++ counts them (DONE's
/// deleted count, and `delete N`): a non-directory in the way of a directory is one;
/// a non-directory overwritten by a file, symlink or special, and an empty directory,
/// are none.
fn make_way(r: &Receiving, target: &Path, existing: &Stat, what: &str, rel: &[u8]) -> io::Result<bool> {
    if existing.is_dir() && (r.opts.force || r.opts.del) {
        if super::delete::clear_folder(r, target, rel) {
            return Ok(true);
        }
        r.file_failed(target, None, &format!("could not make way for new {what}: {}", String::from_utf8_lossy(rel)));
        return Ok(false);
    }
    if existing.is_dir() {
        let gone = if r.opts.dry_run {
            fs::read_dir(target).is_ok_and(|mut entries| entries.next().is_none())
        } else {
            super::delete::remove_folder(r.opts, target, Some(had(existing))).is_ok()
        };
        if gone {
            return Ok(true);
        }
        r.file_failed(target, None, &format!("could not make way for new {what}: {}", String::from_utf8_lossy(rel)));
        return Ok(false);
    }
    if what == "directory" {
        r.deleted.fetch_add(1, Ordering::Relaxed);
    }
    if !r.opts.dry_run {
        // As rsync: this name is not replaced, the rest go on.
        if let Err(error) = crate::transfer::file::remove_or_keep(r.opts, target) {
            // The destination's own name, which a single file given another differs from.
            let own = target.file_name().map(|name| name.as_bytes()).unwrap_or_default();
            let rel = if rel.rsplit(|&byte| byte == b'/').next() == Some(own) { rel } else { own };
            let name = String::from_utf8_lossy(rel);
            r.file_failed(
                target,
                Some(&error),
                &format!("delete_file: unlink({name}) failed: {}", crate::errors::describe(&error)),
            );
            r.file_failed(target, None, &format!("could not make way for new {what}: {name}"));
            return Ok(false);
        }
    }
    Ok(true)
}

/// Whether two mtimes agree to the second, or within `--modify-window` (`same_secs`).
/// rsync's generator: a link only with `-l`, a FIFO or socket only with `--specials`, and
/// a device only with `--devices` and as root.
fn skips_type(opts: &Options, kind: u8) -> bool {
    match kind {
        T_LNK => !opts.links && !opts.copy_links,
        T_FIFO | T_SOCK => !opts.specials,
        T_CHR | T_BLK => !opts.devices || !(opts.as_root() || opts.fake_super),
        _ => false,
    }
}

/// Make sure this user can write in a folder. `--fake-super` may keep a mode for it that is not
/// its own.
fn working_mode(opts: &Options, path: &Path, stat: &Stat) -> bool {
    if opts.fake_super {
        set_dir_working_mode(path)
    } else {
        set_dir_working_mode_with(path, stat)
    }
}

/// The device number at `path`, or the one `--fake-super` keeps for it.
fn device_at(opts: &Options, path: &Path) -> Option<u64> {
    if let Some(kept) = crate::fake_super::read(opts, path, true) {
        return Some(kept.rdev);
    }
    fs::symlink_metadata(path).ok().map(|m| ffi::device_number(std::os::unix::fs::MetadataExt::rdev(&m)))
}

/// What `--munge-links` puts before a received symlink's target, as rsync does, so that it
/// leads nowhere while `/rsyncd-munged` does not exist; a sender with the option takes it off.
pub(crate) const MUNGE_PREFIX: &[u8] = b"/rsyncd-munged/";

/// Match rsync's lexical check and the native xs receiver in `destination.cpp`.
/// `parent` is the entry's parent relative to the transfer root.
pub(crate) fn unsafe_link(target: &[u8], parent: &[u8]) -> bool {
    if target.is_empty() || target.starts_with(b"/") || target.contains(&0) {
        return true;
    }
    // rsync 3.4 and later: a `..` anywhere but at the start may leave through a link on the way.
    let mut rest = target;
    while let Some(up) = rest.strip_prefix(b"../") {
        rest = up;
        while let Some(more) = rest.strip_prefix(b"/") {
            rest = more;
        }
    }
    if rest.windows(4).any(|part| part == b"/../") || rest.ends_with(b"/..") {
        return true;
    }
    let mut depth = parent.split(|&b| b == b'/').filter(|component| !component.is_empty()).count();
    for component in target.split(|&b| b == b'/') {
        match component {
            b"" | b"." => {}
            b".." if depth == 0 => return true,
            b".." => depth -= 1,
            _ => depth += 1,
        }
    }
    false
}

pub(crate) fn same_secs(opts: &Options, a: i64, b: i64) -> bool {
    if opts.modify_window == 0 {
        a == b
    } else {
        a.abs_diff(b) <= u64::try_from(opts.modify_window).unwrap_or(0)
    }
}

/// Whether two mtimes are one to this transfer: to the second, within `--modify-window`, or
/// with a negative one to the nanosecond.
pub(crate) fn same_mtime(opts: &Options, before: &Stat, attrs: &Attrs) -> bool {
    same_secs(opts, before.mtime(), attrs.mtime) && (opts.modify_window >= 0 || before.mtime_nsec() == attrs.mtime_ns as i64)
}

/// `-u`: whether what the destination has is newer. Within `--modify-window` it is no older.
fn newer(opts: &Options, before: &Stat, attrs: &Attrs) -> bool {
    if opts.modify_window > 0 {
        return attrs.mtime.saturating_sub(before.mtime()) < opts.modify_window;
    }
    (before.mtime(), before.mtime_nsec()) > (attrs.mtime, attrs.mtime_ns as i64)
}

/// The mtime check for an up-to-date file: to the nanosecond under -c, which compared
/// contents and should leave the times exact (`same_time_exact`), otherwise to the second.
fn same_time(opts: &Options, before: &Stat, entry: &EntryMeta) -> bool {
    if opts.checksum && opts.modify_window == 0 {
        before.mtime() == entry.attrs.mtime && before.mtime_nsec() == entry.attrs.mtime_ns as i64
    } else {
        same_mtime(opts, before, &entry.attrs)
    }
}

/// Compare sizes and timestamps, or check the file digest with `-c`.
fn up_to_date(opts: &Options, digest: FileDigest, before: &Stat, entry: &EntryMeta, target: &Path) -> bool {
    if before.len() as i64 != entry.size {
        return false;
    }
    if opts.checksum {
        return scan::file_sum(target, digest).is_ok_and(|sum| entry.sum.as_deref() == Some(&sum));
    }
    // As rsync, --size-only is asked first.
    opts.size_only || (!opts.ignore_times && same_mtime(opts, before, &entry.attrs))
}

/// The final attributes of a directory that no DIR frame will describe: a mount point under
/// -x, or any directory without -r. Its mode as fs.cpp's `final_mode`, as for the others.
fn leaf_final(opts: &Options, path: &Path, attrs: &Attrs, before: Option<&Stat>) -> FinalDir {
    let mode = match (before, opts.perms) {
        (_, true) => attrs.mode & 0o7777,
        (Some(metadata), false) => metadata.mode() & 0o7777,
        (None, false) => attrs.mode & 0o777 & !ffi::current_umask(),
    };
    let mut attrs = attrs.clone();
    attrs.mode = mode;
    let (uid, gid) = idmap::targets(opts, &attrs);
    let (mode_ok, time_ok, owner_ok) = match before {
        Some(metadata) => (
            metadata.mode() & 0o7777 == mode,
            metadata.mtime() == attrs.mtime && metadata.mtime_nsec() == attrs.mtime_ns as i64,
            uid.is_none_or(|id| metadata.uid() == id) && gid.is_none_or(|id| metadata.gid() == id),
        ),
        // Made just now, by make_dir with a working mode.
        None => (false, false, uid.is_none() && gid.is_none()),
    };
    FinalDir { path: path.to_path_buf(), attrs, apply: true, mode_ok, time_ok, recheck_mtime: false, owner_ok }
}

/// The listing of a directory that was not made: nothing in it is compared, made or
/// requested, and its subdirectories' listings are skipped in turn.
#[allow(clippy::too_many_arguments)]
fn skip_listing(
    r: &Receiving,
    id: u32,
    parent_plus1: u32,
    rel: Vec<u8>,
    dest: PathBuf,
    entries: Vec<EntryMeta>,
    child_count: Option<u64>,
    pruned: usize,
    rest: Option<SplitDir>,
) -> io::Result<()> {
    let children = {
        let mut table = r.table.lock().unwrap();
        // Its subdirectories are skipped in turn; nothing in it is needed, so no state is kept.
        save_child_rows(r, &mut table, id, &rel, &dest, &entries, |_| (false, false, None, true))?;
        // The next part of its listing is skipped too, and counted as a child.
        let child_count = child_count.map(|count| count + u64::from(rest.is_some()));
        track_dir(r, id, parent_plus1, child_count, false, false, Vec::new())?;
        if let Some(rest) = rest {
            table.parts.insert(id, rest);
        }
        table.mark_generated(id);
        table.waiting.remove(&id).unwrap_or_default()
    };
    let mut f = Encoder::new();
    f.var(id as u64);
    if r.features & feature::PRUNE_EMPTY != 0 {
        f.var(pruned as u64);
    }
    f.var(0);
    r.tx.send(frame_type::NEED, f.bytes)?;
    for child in children {
        r.queue_dir(child);
    }
    settle_finals(r);
    Ok(())
}

/// A directory's metadata only needs writing back when one of the attributes
/// the transfer preserves differs. An unchanged directory costs no syscalls.
fn dir_attrs_differ(opts: &Options, before: &Stat, attrs: &Attrs) -> bool {
    crtime_differs(opts, T_DIR, before, attrs)
        || flags_differ(opts, T_DIR, before, attrs)
        || (opts.preserve_mtime(T_DIR) && !same_mtime(opts, before, attrs))
        || (opts.perms && before.mode() & 0o7777 != attrs.mode & 0o7777)
        || (opts.sets_owner() && before.uid() != attrs.uid)
        || (opts.sets_group() && before.gid() != attrs.gid)
}

/// Change ownership only when a target id differs from what the entry already
/// has, as `tweak_attrs` does; a matching lchown still dirties the inode. `None` when nothing
/// was to change, otherwise whether it did.
fn chown_changed(path: &Path, opts: &Options, attrs: &Attrs, nofollow: bool, before: Option<&Stat>) -> Option<bool> {
    let id_differs = match before {
        Some(metadata) => {
            (opts.sets_owner() && metadata.uid() != attrs.uid) || (opts.sets_group() && metadata.gid() != attrs.gid)
        }
        None => true,
    };
    if !id_differs {
        return None;
    }
    let (uid, gid) = idmap::targets(opts, attrs);
    let needed = match before {
        Some(metadata) => uid.is_some_and(|id| metadata.uid() != id) || gid.is_some_and(|id| metadata.gid() != id),
        None => uid.is_some() || gid.is_some(),
    };
    needed.then(|| idmap::chown_path(path, opts, attrs, nofollow))
}

pub(super) struct RecvDir {
    pub(super) rel: Vec<u8>,
    pub(super) dest: PathBuf,
    pub(super) entries: Vec<EntryMeta>,
    pub(super) rename_to: Option<Vec<u8>>,
    pub(super) need: HashSet<u32>,
    pub(super) existing: Vec<Option<Stat>>,
    pub(super) prefixes: HashMap<u32, ResumePrefix>,
    pub(super) delta_candidates: HashSet<u32>,
    /// `--fuzzy`: the names here that new files are compared with.
    pub(super) similar: HashMap<u32, std::ffi::OsString>,
    /// `--link-dest` and its like: what an alternate directory has of files still to come.
    pub(super) alternates: HashMap<u32, (PathBuf, Stat)>,
    pub(super) delta_requested: HashSet<u32>,
    pub(super) bases: HashMap<u32, Arc<delta::DeltaBasis>>,
    /// The directory, open while files it needs are still to come.
    pub(super) out: Option<Arc<DestDir>>,
    _charge: DirectoryCharge,
}

impl RecvDir {
    /// Whether there was no file of this entry's name here.
    pub(super) fn lacks(&self, idx: u32) -> bool {
        self.existing.get(idx as usize).and_then(Option::as_ref).is_none_or(|m| !m.is_file())
    }

    /// What a sent file is compared with for the output, and has its mode from without `-p`:
    /// the file that was here, else an alternate directory's.
    pub(super) fn compared<'a>(&'a self, idx: u32, before: Option<&'a Stat>) -> Option<&'a Stat> {
        before.filter(|m| m.is_file()).or(self.alternates.get(&idx).map(|(_, stat)| stat)).or(before)
    }

    /// A needed entry has arrived (or failed): once none is left, let the directory go.
    pub(super) fn received(&mut self, idx: u32) {
        self.need.remove(&idx);
        if self.need.is_empty() {
            self.out = None;
        }
    }
}

/// Drop a directory's state once every file it needed has arrived or failed: nothing
/// looks it up after that, and a large tree would otherwise hold every listing to the end.
pub(super) fn release_finished(dirs: &mut [Option<Box<RecvDir>>], id: u32, held: &AtomicUsize) {
    if let Some(slot) = dirs.get_mut(id as usize) {
        if slot.as_ref().is_some_and(|dir| dir.need.is_empty()) {
            *slot = None;
            held.fetch_sub(1, Ordering::Relaxed);
        }
    }
}

/// Decode a DIR frame on the reader: its xattr values and id maps apply in wire order.
/// `requests`, from [`file_requests`], checks a `--files-from` pull's names.
#[allow(clippy::too_many_arguments)]
pub(in crate::transfer) fn parse_dir(
    opts: &Options,
    features: u64,
    frame: &Frame,
    streams: &mut xattr::Incoming,
    ids: &idmap::Receiver,
    seen: &mut Vec<bool>,
    budget: &Arc<DirectoryBudget>,
    requests: Option<&scan::FileRequests>,
) -> io::Result<ParsedDir> {
    let mut header = Decoder::new(&frame.payload);
    let id =
        u32::try_from(header.var().map_err(decode_err)?).map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "bad DIR id"))?;
    let parent_plus1 = u32::try_from(header.var().map_err(decode_err)?)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "bad DIR parent"))?;
    let pidx = u32::try_from(header.var().map_err(decode_err)?)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "bad DIR index"))?;
    let flags = header.byte().map_err(decode_err)?;
    // Inbox uses one sender worker, so its directory IDs arrive in order without gaps.
    if id as usize > protocol::MAX_DIR_ID
        || ((parent_plus1 == 0) != (id == 0))
        || (opts.inbox_name.is_some() && id as usize != seen.len())
    {
        return bad("protocol error: bad DIR header");
    }
    if seen.len() <= id as usize {
        seen.resize(id as usize + 1, false);
    }
    if seen[id as usize] {
        return bad("protocol error: duplicate directory");
    }
    if parent_plus1 != 0 && !seen.get(parent_plus1 as usize - 1).copied().unwrap_or(false) {
        return bad("protocol error: DIR frame before its parent");
    }
    seen[id as usize] = true;
    // Parts only where both ends have them, and never under -m, which prunes whole listings.
    if flags & (protocol::DF_MORE | protocol::DF_PART) != 0
        && (features & feature::DIR_PARTS == 0
            || features & feature::PRUNE_EMPTY != 0
            || flags & protocol::DF_SINGLE != 0
            || (flags & protocol::DF_PART != 0 && parent_plus1 == 0))
    {
        return bad("protocol error: unexpected directory part");
    }
    let input = header.rest();
    let compressed = flags & protocol::DF_ZSTD != 0;
    let mut scratch = frame.payload.capacity();
    if compressed {
        let raw = Decoder::new(input).var().map_err(decode_err)?;
        if raw > protocol::MAX_DIR_BODY as u64 {
            return bad("protocol error: oversized decompressed frame body");
        }
        scratch += raw as usize;
    }
    let _scratch = budget.reserve(scratch)?;
    let body = protocol::unpack_body(input, compressed, features, protocol::MAX_DIR_BODY)?;
    let mut d = Decoder::new(&body);
    let rel = crate::charset::from_wire(opts, protocol::path_field(&mut d, protocol::MAX_PATH_BYTES)?.to_vec());
    let mut attrs = protocol::get_dir_attrs(&mut d, features)?;
    let mut attr_source = Vec::new();
    if features & feature::DIR_OUTPUT != 0 {
        attrs.size = i64::try_from(d.var().map_err(decode_err)?)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "protocol error: negative directory size"))?;
        attr_source = crate::charset::from_wire(opts, protocol::path_field(&mut d, protocol::MAX_PATH_BYTES)?.to_vec());
    }
    if features & feature::XATTRS != 0 {
        attrs.xattrs = xattr::get_xattrs(&mut d, features, streams)?.into();
    }
    if features & acls::NATIVE_ACL != 0 {
        attrs.acls = acls::get_acls(&mut d, T_DIR, opts)?.into();
    }
    let children = if features & feature::DIR_CHILDREN != 0 { d.var().map_err(decode_err)? } else { 0 };
    let count = usize::try_from(d.var().map_err(decode_err)?)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "protocol error: bad DIR entry count"))?;
    // Name length, name, kind, mode and both mtime fields take at least six bytes per entry.
    if count > protocol::MAX_DIR_ENTRIES || count > d.remaining_len() / 6 || children > count as u64 {
        return bad("protocol error: bad DIR entry count");
    }
    // Charge entry slots and the comparison/NEED bookkeeping before allocating the listing.
    let per_entry = std::mem::size_of::<EntryMeta>() + std::mem::size_of::<Option<Stat>>() + 64;
    let mut charge = budget.reserve(std::mem::size_of::<RecvDir>() + count * per_entry)?;
    let mut entries = Vec::new();
    entries.try_reserve_exact(count).map_err(|error| io::Error::new(io::ErrorKind::OutOfMemory, error))?;
    charge.add(rel.capacity() + attr_source.capacity() + attrs_bytes(&attrs))?;
    let mut heap_bytes = 0;
    let mut names = HashSet::new();
    for _ in 0..count {
        let mut entry = protocol::get_entry(&mut d, opts, features)?;
        if opts.inbox_name.is_some() {
            if !matches!(entry.kind, T_DIR | T_REG) || !names.insert(entry.name.clone()) {
                return bad("inbox accepts only unique regular file and directory entries");
            }
            entry.attrs.mode = if entry.kind == T_DIR { 0o700 } else { 0o600 };
        }
        if features & feature::XATTRS != 0 {
            entry.attrs.xattrs = xattr::get_xattrs(&mut d, features, streams)?.into();
        }
        if features & acls::NATIVE_ACL != 0 {
            entry.attrs.acls = acls::get_acls(&mut d, entry.kind, opts)?.into();
        }
        heap_bytes += entry.name.capacity() + entry.link.capacity() + entry.output_source.capacity() + attrs_bytes(&entry.attrs);
        if heap_bytes >= 256 << 10 {
            charge.add(heap_bytes)?;
            heap_bytes = 0;
        }
        entries.push(entry);
    }
    charge.add(heap_bytes)?;
    if !d.is_empty() {
        return bad("protocol error: trailing DIR payload");
    }
    if let Some(name) = &opts.inbox_name {
        attrs.mode = 0o700;
        if id == 0 && (entries.len() != 1 || entries[0].name != *name) {
            return bad("inbox root did not match the offered name");
        }
    }
    if let Some(requests) = requests {
        for entry in &entries {
            let path = scan::join_rel(&rel, &entry.name);
            if !requests.permits(&path, entry.kind == T_DIR) {
                return bad(format!("rejecting unrequested file-list name: {}", String::from_utf8_lossy(&path)));
            }
        }
    }
    ids.apply(&mut attrs, opts);
    // --chmod on a receiving side. A subdirectory's mode is in its parent's listing and in
    // its own frame; both are changed, which is safe as a directory's X never depends on
    // the mode it is applied to, so the rules give the same result applied twice.
    if id != 0 || flags & protocol::DF_ATTRS != 0 {
        crate::perms::apply_attrs(&opts.chmod_rules, &mut attrs, T_DIR);
    }
    for entry in &mut entries {
        ids.apply(&mut entry.attrs, opts);
        crate::perms::apply_attrs(&opts.chmod_rules, &mut entry.attrs, entry.kind);
        crate::progress::seen_entry(entry);
    }
    if id == 0 && flags & protocol::DF_ATTRS != 0 {
        crate::progress::seen(protocol::T_DIR, 0);
    }
    let children = (features & feature::DIR_CHILDREN != 0).then_some(children);
    Ok(ParsedDir { id, parent_plus1, pidx, flags, rel, attrs, attr_source, entries, children, pruned: Vec::new(), charge })
}

/// What a receiving client accepts from a `--files-from` list, built once for the whole
/// read: one DIR frame per directory, and the list can hold hundreds of thousands of names.
pub(in crate::transfer) fn file_requests(opts: &Options) -> Option<scan::FileRequests> {
    (opts.files_from_set && !opts.am_server).then(|| scan::FileRequests::new(opts))
}

#[cfg(test)]
mod limit_tests {
    use super::*;

    #[test]
    fn dir_count_is_checked_against_the_entries_present() {
        fn directory(count: u64, entries: &[u8]) -> Frame {
            let mut encoded = Encoder::new();
            encoded.var(0).var(0).var(0).byte(0).str(b"");
            protocol::put_dir_attrs(&mut encoded, &Attrs::default(), 0);
            encoded.var(count).raw(entries);
            Frame::new(frame_type::DIR, encoded.into_bytes())
        }
        let options = Options::default();
        let mut streams = xattr::Incoming::new();
        let ids = idmap::Receiver::default();
        let budget = Arc::default();
        let empty = parse_dir(&options, 0, &directory(0, &[]), &mut streams, &ids, &mut Vec::new(), &budget, None).unwrap();
        assert!(empty.entries.is_empty());
        let entry = [1, b'a', T_DIR, 0, 0, 0, 0];
        let one = parse_dir(&options, 0, &directory(1, &entry), &mut streams, &ids, &mut Vec::new(), &budget, None).unwrap();
        assert_eq!(one.entries[0].name, b"a");
        let result = parse_dir(&options, 0, &directory(1, &[]), &mut streams, &ids, &mut Vec::new(), &budget, None);
        assert_eq!(result.err().unwrap().to_string(), "protocol error: bad DIR entry count");
    }

    #[test]
    fn a_listing_comes_in_parts_only_where_both_ends_have_them() {
        fn directory(id: u64, parent_plus1: u64, flags: u8) -> Frame {
            let mut encoded = Encoder::new();
            encoded.var(id).var(parent_plus1).var(0).byte(flags).str(b"");
            protocol::put_dir_attrs(&mut encoded, &Attrs::default(), 0);
            encoded.var(0);
            Frame::new(frame_type::DIR, encoded.into_bytes())
        }
        let options = Options::default();
        let mut streams = xattr::Incoming::new();
        let ids = idmap::Receiver::default();
        let budget = Arc::default();
        let mut parse = |features: u64, frame: &Frame, seen: &mut Vec<bool>| {
            parse_dir(&options, features, frame, &mut streams, &ids, seen, &budget, None).map(|dir| dir.flags)
        };
        let (more, part) = (protocol::DF_MORE, protocol::DF_PART);
        let refused = "protocol error: unexpected directory part";
        assert_eq!(parse(0, &directory(0, 0, more), &mut Vec::new()).unwrap_err().to_string(), refused);
        let pruning = feature::DIR_PARTS | feature::PRUNE_EMPTY;
        assert_eq!(parse(pruning, &directory(0, 0, more), &mut Vec::new()).unwrap_err().to_string(), refused);
        assert_eq!(parse(feature::DIR_PARTS, &directory(0, 0, part), &mut Vec::new()).unwrap_err().to_string(), refused);
        let mut seen = Vec::new();
        assert_eq!(parse(feature::DIR_PARTS, &directory(0, 0, more), &mut seen).unwrap(), more);
        assert_eq!(parse(feature::DIR_PARTS, &directory(1, 1, part), &mut seen).unwrap(), part);
    }

    #[test]
    fn two_live_directories_share_the_limit_and_release_it_on_drop() {
        let budget = Arc::new(DirectoryBudget { bytes: AtomicUsize::new(0), limit: 32 });
        let first = budget.reserve(16).unwrap();
        let mut second = budget.reserve(8).unwrap();
        assert_eq!(second.add(9).unwrap_err().kind(), io::ErrorKind::InvalidData);
        second.add(8).unwrap();
        assert!(budget.reserve(1).is_err());
        drop(first);
        assert!(budget.reserve(16).is_ok());
        drop(second);
        assert_eq!(budget.bytes.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn a_directory_finishes_after_its_files_and_every_child_it_counted() {
        let budget = Arc::<DirectoryBudget>::default();
        let open = |parent, children, files, held| OpenDir {
            parent,
            children,
            started: 0,
            finished: 0,
            files,
            held,
            finals: Vec::new(),
            _charge: budget.reserve(0).unwrap(),
        };
        let mut table = Finals::default();
        table.open.insert(0, open(None, Some(2), true, false));
        table.child_started(0).unwrap();
        table.child_started(0).unwrap();
        // A third child would be made after the parent's finals.
        assert_eq!(table.child_started(0).unwrap_err().to_string(), "protocol error: directory child count exceeded");
        table.open.get_mut(&0).unwrap().finished = 2;
        table.finish(0);
        assert!(table.ready.is_empty(), "its own files are still being written");
        table.open.get_mut(&0).unwrap().files = false;
        table.finish(0);
        assert_eq!(table.ready.len(), 1);
        assert!(table.child_started(0).is_err(), "a finished directory takes no more children");

        // Without a count from the sender, or with --delete's extras, it waits for the end.
        table.open.insert(1, open(None, None, false, false));
        table.open.insert(2, open(None, Some(0), false, true));
        table.finish(1);
        table.finish(2);
        assert_eq!(table.ready.len(), 1);
        table.child_started(1).unwrap();
    }
}

/// What `--trash` records of an entry whose attributes change.
fn had(stat: &Stat) -> Had {
    Had { mode: stat.mode() & 0o7777, uid: stat.uid(), gid: stat.gid(), mtime: stat.mtime(), nanos: stat.mtime_nsec() }
}

/// `--trash`: the attributes of `path`, which stays, are about to change.
fn note_changed(opts: &Options, path: &Path, before: &Stat) -> io::Result<()> {
    opts.trash.as_ref().map_or(Ok(()), |trash| trash.changed(path, had(before)))
}

/// Compare `-A`/`-X` metadata with an existing entry of the same type before anything is
/// written, for the `a` and `x` columns (`compare_xattrs` in fs.cpp).
/// `xattr` is the comparison made before the directory's pass began, when there was one.
fn note_metadata(opts: &Options, before: &mut Stat, target: &Path, kind: u8, attrs: &Attrs, xattr: Option<bool>) {
    if (!opts.acls && opts.xattrs == 0) || before.kind() != kind {
        return;
    }
    let (acl, access_acl) = acls::differs(&attrs.acls, target, kind, opts);
    let xattr = xattr.unwrap_or_else(|| opts.xattrs != 0 && xattr::differs(&attrs.xattrs, target, kind, &opts.filters, opts));
    before.set_differs(MetadataDiffers { acl, access_acl, xattr });
}

/// Give an existing entry the owner, group and then permission bits this transfer wants for it,
/// where they differ. A changed owner clears the set-id bits, so they are set again; one that
/// could not be changed gets none, which would run the file as someone else.
fn set_owner_and_perms(opts: &Options, target: &Path, kind: u8, before: &Stat, attrs: &Attrs) {
    if opts.fake_super {
        let (uid, gid) = idmap::targets(opts, attrs);
        let mode = wanted_perms(opts, kind, before, attrs.mode).unwrap_or(before.mode() & 0o7777);
        if mode != before.mode() & 0o7777 || uid.is_some_and(|id| id != before.uid()) || gid.is_some_and(|id| id != before.gid())
        {
            let mode = crate::fake_super::keep(target, uid, gid, mode);
            perms_set(target, fs::set_permissions(target, fs::Permissions::from_mode(mode)));
        }
        return;
    }
    let owner = chown_changed(target, opts, attrs, false, Some(before));
    if let Some(mode) = wanted_perms(opts, kind, before, attrs.mode) {
        let set_id = mode & 0o6000 != 0;
        if (mode != before.mode() & 0o7777 && !(set_id && owner == Some(false))) || (set_id && owner == Some(true)) {
            perms_set(target, fs::set_permissions(target, fs::Permissions::from_mode(mode)));
        }
    }
}

/// How well an alternate directory's entry stands in for the source's.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Match {
    /// The same name and type: something to compare with, and to take blocks from.
    Basis,
    /// The same contents, or link target, or device.
    Contents,
    /// And every attribute this transfer keeps.
    Everything,
}

struct Alternate {
    path: PathBuf,
    stat: Stat,
    level: Match,
}

impl Alternate {
    /// Whether the destination has this very inode already.
    fn is(&self, existing: Option<&Stat>) -> bool {
        existing.is_some_and(|m| (m.dev(), m.ino()) == (self.stat.dev(), self.stat.ino()))
    }
}

/// `--link-dest`, `--compare-dest` and `--copy-dest`: the best of the alternate directories'
/// entries at `rel`/name, the first of equals, as rsync's `try_dests_reg` and
/// `try_dests_non` look before a transfer. `target` is a symlink's.
fn alternate(opts: &Options, digest: FileDigest, rel: &[u8], name: &[u8], entry: &EntryMeta, target: &[u8]) -> Option<Alternate> {
    let mut best: Option<Alternate> = None;
    for dir in opts.alternates() {
        let path = dir.join(OsStr::from_bytes(rel)).join(OsStr::from_bytes(name));
        let Ok(found) = fs::symlink_metadata(&path) else { continue };
        let mut stat = Stat::of(opts, &path, &found);
        if stat.kind() != entry.kind {
            continue;
        }
        let contents = match entry.kind {
            T_REG => up_to_date(opts, digest, &stat, entry, &path),
            T_LNK => fs::read_link(&path).is_ok_and(|link| link.as_os_str().as_bytes() == target),
            T_CHR | T_BLK => device_at(opts, &path) == Some(entry.rdev),
            T_FIFO | T_SOCK => true,
            _ => false,
        };
        let (uid, gid) = idmap::targets(opts, &entry.attrs);
        let level = if !contents {
            Match::Basis
        } else {
            note_metadata(opts, &mut stat, &path, entry.kind, &entry.attrs, None);
            let same = wanted_perms(opts, entry.kind, &stat, entry.attrs.mode).is_none_or(|mode| mode == stat.mode() & 0o7777)
                && (!opts.preserve_mtime(entry.kind) || same_time(opts, &stat, entry))
                && !(opts.times && crtime_differs(opts, entry.kind, &stat, &entry.attrs))
                && uid.is_none_or(|id| id == stat.uid())
                && gid.is_none_or(|id| id == stat.gid())
                && !flags_differ(opts, entry.kind, &stat, &entry.attrs)
                && !(stat.differs().acl || stat.differs().xattr);
            if same {
                Match::Everything
            } else {
                Match::Contents
            }
        };
        if best.as_ref().is_none_or(|best| level > best.level) {
            best = Some(Alternate { path, stat, level });
        }
        if level == Match::Everything {
            break;
        }
    }
    best
}

/// `-H`: a name whose data came from an alternate directory holds it for the names linked to
/// it. One that --compare-dest left out holds nothing.
fn register_alternate(
    r: &Receiving,
    key: Option<&protocol::HardlinkKey>,
    found: &Alternate,
    mut member: HLinkMember,
    would_change: Option<xs_wire::OutputEvent>,
) -> io::Result<()> {
    let Some(key) = key else { return Ok(()) };
    let everything = found.level == Match::Everything;
    if everything && r.opts.alt_dest == 2 {
        return r.hardlinks.lock().unwrap().register_omitted(key.clone(), member);
    }
    if let Some(event) = would_change {
        member.would_change(event);
    }
    let inode = (everything && r.opts.alt_dest == 1 && !member.existed).then(|| (found.stat.dev(), found.stat.ino()));
    member.found_in_alternate(inode, r.opts.alt_dest != 1);
    r.hardlinks.lock().unwrap().register_ready(key.clone(), member)
}

/// Use an alternate entry with the source's contents for `target`: with every attribute too,
/// it is hard-linked there (`--link-dest`), or stands in for it, so a different file there
/// goes (`--compare-dest`, as rsync's); otherwise, and with `--copy-dest`, it is copied there
/// and given the source's attributes. `None` when that failed and the file is to be sent after
/// all; otherwise whether `target` changed.
fn use_alternate(
    opts: &Options,
    found: &Alternate,
    target: &Path,
    existing: Option<&Stat>,
    entry: &EntryMeta,
    linked: bool,
) -> Option<bool> {
    if opts.dry_run {
        return Some(false);
    }
    match opts.alt_dest {
        1 if found.level == Match::Everything => {
            // rsync keeps no regular file here, but does keep one that becomes a link to
            // another name. Which name of a group is the first is not known yet, so all are.
            let kept = opts.backup && existing.is_some_and(|m| !m.is_dir() && (linked || !m.is_file()));
            if kept && remove_or_keep(opts, target).is_err() {
                return None;
            }
            crate::transfer::hardlink::publish_hardlink(&found.path, target, opts).ok().map(|()| true)
        }
        // With -b what goes is kept, which rsync does not do for a file.
        2 if found.level == Match::Everything => {
            Some(existing.filter(|m| !m.is_dir()).is_some_and(|_| remove_or_keep(opts, target).is_ok()))
        }
        _ if entry.kind != T_REG => None,
        _ => {
            let mut attrs = entry.attrs.clone();
            attrs.mode = crate::transfer::file::file_mode(opts, entry.attrs.mode, existing);
            crate::transfer::file::copy_from(&found.path, target, &attrs, opts).ok().map(|()| true)
        }
    }
}

/// How the output shows an entry taken from an alternate directory: `h` for one linked
/// there, `c` for one made here from it, `.` for one it only stands in for, then what of its
/// attributes had to change.
fn report_alternate(
    r: &Receiving,
    found: &Alternate,
    entry: &EntryMeta,
    event_path: &[u8],
    link_key: Option<&protocol::HardlinkKey>,
) -> io::Result<()> {
    let opts = r.opts;
    if found.level == Match::Everything && !opts.output_unchanged && (entry.kind != T_REG || opts.alt_dest != 3 || opts.times) {
        return Ok(());
    }
    let mut code = b"c..........".to_vec();
    // Its mode is reported apart from its ACL here.
    let mut stat = found.stat;
    stat.set_differs(MetadataDiffers { access_acl: false, ..stat.differs() });
    if found.level == Match::Everything {
        code[0] = match opts.alt_dest {
            1 => b'h',
            2 => b'.',
            _ => b'c',
        };
        code[2..].fill(b' ');
    } else if let Some(changes) = metadata_code(&Options { output_attrs: true, ..opts.clone() }, entry.kind, &stat, entry) {
        // Wider with --fileflags.
        code.splice(2.., changes[2..].iter().copied());
    }
    let made = found.level != Match::Everything;
    if made && entry.kind != T_REG {
        code[2..].iter_mut().filter(|column| **column == b' ').for_each(|column| *column = b'.');
        code[2] = b'c';
    }
    if !opts.preserve_mtime(entry.kind) && (made && entry.kind != T_FIFO || entry.kind == T_REG && opts.alt_dest == 3) {
        code[2..].iter_mut().filter(|column| **column == b' ').for_each(|column| *column = b'.');
        code[4] = if opts.times { b't' } else { b'T' };
    }
    code[1] = crate::transfer::hardlink::kind_letter(entry.kind);
    let mut event = taken_event(&code, event_path, &entry.output_source, entry.kind, entry.size, 0);
    event.target = if entry.kind == T_LNK { entry.link.clone() } else { Vec::new() };
    r.emit_or_defer(link_key, event_path, event)
}

/// The output's line for a directory. One made here that an alternate directory has too is
/// compared with that one, as rsync's is.
fn report_directory(
    r: &Receiving,
    rel: &[u8],
    source: &[u8],
    attrs: &Attrs,
    before: Option<&Stat>,
    created: bool,
) -> io::Result<()> {
    let opts = r.opts;
    if created && opts.alt_dest != 0 {
        let alternate = opts.alternates().iter().find_map(|dir| {
            let path = dir.join(OsStr::from_bytes(rel));
            let found = if rel.is_empty() { fs::metadata(&path) } else { fs::symlink_metadata(&path) };
            found.ok().filter(|m| m.is_dir()).map(|m| Stat::of(opts, &path, &m))
        });
        if let Some(stat) = alternate {
            // Here rsync compares the times whatever -O says.
            let shown = Options { omit_dir_times: false, ..opts.clone() };
            return match directory_event(&shown, rel, source, attrs, Some(&stat), false) {
                Some(mut event) => {
                    event.code[0] = b'c';
                    r.emit(event)
                }
                None => Ok(()),
            };
        }
    }
    directory_event(opts, rel, source, attrs, before, created).map_or(Ok(()), |event| r.emit(event))
}

/// Whether the destination's parents are made without `--mkpath`.
fn makes_parents(opts: &Options) -> bool {
    if opts.am_server {
        opts.extended & xs_wire::consts::extended::MAKE_PARENTS != 0
    } else {
        opts.make_parents
    }
}

/// rsync's line for `--mkpath`, where folders are missing up to and including `folder`.
fn announce_path(r: &Receiving, folder: &Path) -> bool {
    if !(r.opts.mkpath && r.opts.announce_created) {
        return false;
    }
    let count = folder.ancestors().take_while(|dir| !dir.as_os_str().is_empty() && !dir.exists()).count();
    if count > 0 {
        let word = if count == 1 { "directory" } else { "directories" };
        r.notice(format!("created {count} {word} for {}", shown(folder)));
    }
    count > 0
}

/// A folder as it was given, without the slashes at its end, as rsync names it.
fn shown(folder: &Path) -> String {
    let name = folder.as_os_str().as_bytes();
    let end = name.iter().rposition(|&byte| byte != b'/').map_or(1.min(name.len()), |last| last + 1);
    String::from_utf8_lossy(&name[..end]).into_owned()
}

/// Make `dir` and what leads to it, and unless `--mkpath` asked for that, say where it began:
/// a mistyped path is then seen, and is easy to remove.
fn make_parents(r: &Receiving, dir: &Path) -> io::Result<()> {
    let missing = dir.ancestors().take_while(|dir| !dir.as_os_str().is_empty() && !dir.exists()).last();
    let Some(first) = missing else {
        return if dir.is_dir() { Ok(()) } else { Err(io::Error::from_raw_os_error(libc::ENOTDIR)) };
    };
    if !r.opts.dry_run {
        fs::create_dir_all(dir)?;
    }
    if !r.opts.mkpath {
        let made = if r.opts.dry_run { "would create" } else { "created" };
        r.notice(format!("{made} the missing folder {}", first.display()));
    }
    Ok(())
}

/// `Receiver::gen` for one directory, on a worker: find or make it, compare its listing
/// with the destination's, create what needs no data, and ask for the rest with a NEED.
/// Its parent's generator has run.
pub(super) fn generate(r: &Receiving, dir: ParsedDir) -> io::Result<()> {
    let (opts, features, dest_arg) = (r.opts, r.features, r.dest);
    let digest = ChecksumSuite::from_features(features).whole_file;
    let ParsedDir { id, parent_plus1, pidx, flags, rel, attrs, attr_source, entries, children: child_count, pruned, mut charge } =
        dir;
    let is_pruned = |index: usize| pruned.get(index).copied().unwrap_or(false);
    let pruned_count = pruned.iter().filter(|&&pruned| pruned).count();
    let mut working_changed = false;
    // A listing in parts: this one is followed by another, or goes on from the one before.
    let more = flags & protocol::DF_MORE != 0;
    let mut split: Option<SplitDir> = None;
    let (dir_path, rename_to, apply_attrs, before, created, metadata) =
        if flags & protocol::DF_PART != 0 {
            let part = {
                let mut table = r.table.lock().unwrap();
                if !table.generated(parent_plus1 - 1) {
                    return bad("protocol error: DIR frame before its parent");
                }
                r.finals.lock().unwrap().child_started(parent_plus1 - 1)?;
                let missing =
                    || io::Error::new(io::ErrorKind::InvalidData, "protocol error: directory part without the part before it");
                table.parts.remove(&(parent_plus1 - 1)).ok_or_else(missing)?
            };
            if part.rel != rel {
                return bad("protocol error: inconsistent directory path");
            }
            if part.skipped {
                let rest = more.then(|| SplitDir::skipped(part.first, part.path.clone(), part.rel.clone()));
                return skip_listing(r, id, parent_plus1, rel, part.path, entries, child_count, pruned_count, rest);
            }
            working_changed = part.working_changed;
            let setup = (part.path.clone(), None, part.apply_attrs, part.before, part.created, None);
            split = Some(part);
            setup
        } else if parent_plus1 == 0 {
            if !rel.is_empty() || id != 0 {
                return bad("protocol error: nonempty root path");
            }
            let trailing = dest_arg.as_os_str().as_bytes().ends_with(b"/");
            // Every source was skipped, or could not be read: as rsync, the destination is not
            // made or touched, except that a server makes one named with a slash. With -m what
            // was left out counts: several entries make the destination.
            let made = dest_arg.is_dir() || (flags & protocol::DF_SINGLE != 0 && !trailing);
            let nothing = !more && (entries.is_empty() || (pruned_count == entries.len() && made));
            if nothing && flags & protocol::DF_ATTRS == 0 && !(trailing && opts.am_server && fs::metadata(dest_arg).is_err()) {
                return skip_listing(r, id, parent_plus1, rel, dest_arg.to_path_buf(), entries, child_count, pruned_count, None);
            }
            let exists = fs::metadata(dest_arg).ok();
            if opts.existing && exists.is_none() && entries.is_empty() && !more && !trailing {
                // A folder with nothing in it to send is one entry, and new.
                return skip_listing(r, id, parent_plus1, rel, dest_arg.to_path_buf(), entries, child_count, pruned_count, None);
            }
            let is_dir = exists.as_ref().map(|m| m.is_dir()).unwrap_or(false);
            if flags & protocol::DF_SINGLE != 0 && !trailing && !is_dir {
                let parent = dest_arg.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
                let name = dest_arg.file_name().map(|n| n.as_bytes().to_vec()).unwrap_or_default();
                if name.is_empty() {
                    return bad("protocol error: bad single-file destination");
                }
                if let Some(beside) = &opts.beside {
                    beside.renamed.store(true, Ordering::Relaxed);
                }
                if opts.mkpath || makes_parents(opts) {
                    announce_path(r, parent);
                    make_parents(r, parent).map_err(|error| write_error(parent, error))?;
                } else {
                    let found = fs::metadata(parent).and_then(|entry| {
                        if entry.is_dir() {
                            Ok(())
                        } else {
                            Err(io::ErrorKind::NotADirectory.into())
                        }
                    });
                    found.map_err(|error| {
                        io::Error::new(
                            error.kind(),
                            format!("{CHANGE_DIR_FAILED}\"{}\" failed: {}", parent.display(), crate::errors::describe(&error),),
                        )
                    })?;
                }
                if let Some(trash) = &opts.trash {
                    trash.in_folder(parent);
                }
                (parent.to_path_buf(), Some(name), false, None, false, None)
            } else {
                let created = if let Some(metadata) = &exists {
                    if !metadata.is_dir() {
                        return bad(format!("{NOT_A_DIRECTORY} when copying more than 1 file"));
                    }
                    false
                } else {
                    let announced = announce_path(r, dest_arg);
                    if opts.mkpath || makes_parents(opts) {
                        let parent = dest_arg.parent().filter(|parent| !parent.as_os_str().is_empty());
                        parent.map_or(Ok(()), |parent| make_parents(r, parent)).map_err(|error| write_error(dest_arg, error))?;
                    }
                    if !opts.dry_run {
                        let made = fs::create_dir(dest_arg);
                        if let Err(error) = made {
                            if error.kind() != io::ErrorKind::AlreadyExists || !dest_arg.is_dir() {
                                return Err(write_error(dest_arg, error));
                            }
                        } else if flags & protocol::DF_ATTRS != 0 && opts.perms && !opts.fake_super {
                            // A private source's copy is private from the start.
                            let _ = fs::set_permissions(dest_arg, fs::Permissions::from_mode(attrs.mode & 0o777 | 0o700));
                        }
                    }
                    r.created_dirs.fetch_add(1, Ordering::Relaxed);
                    // rsync says it twice in a dry run.
                    if opts.announce_created && (!announced || opts.dry_run) {
                        r.notice(format!("created directory {}", shown(dest_arg)));
                    }
                    true
                };
                let before = exists.as_ref().map(|metadata| Stat::of(opts, dest_arg, metadata));
                if let Some(before) = before.as_ref().filter(|_| flags & protocol::DF_ATTRS != 0 && opts.perms && !opts.dry_run) {
                    // It gets the source's mode in the end, as rsync gives it at once.
                    working_changed = working_mode(opts, dest_arg, before);
                }
                (dest_arg.to_path_buf(), None, flags & protocol::DF_ATTRS != 0, before, created, exists)
            }
        } else {
            let ChildRow { path, rel: expected, created, deferred, before, mode, implied, skipped, .. } = {
                let mut table = r.table.lock().unwrap();
                if !table.generated(parent_plus1 - 1) {
                    return bad("protocol error: DIR frame before its parent");
                }
                r.finals.lock().unwrap().child_started(parent_plus1 - 1)?;
                // The parent's destination listing already carried this entry's metadata; it is
                // not stat'ed again just to decide whether it needs work.
                table
                    .children
                    .remove(&(parent_plus1 - 1, pidx))
                    .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "protocol error: bad parent in DIR frame"))?
            };
            if expected != rel {
                return bad("protocol error: inconsistent directory path");
            }
            if skipped {
                let rest = more.then(|| SplitDir::skipped(id, path.clone(), rel.clone()));
                return skip_listing(r, id, parent_plus1, rel, path, entries, child_count, pruned_count, rest);
            }
            // --dest-index: the parent's listing may be the index's, from before this
            // directory's own contents last changed. Its identity decides whether its index holds.
            let (before, metadata) = match &r.index {
                Some(_) if !created => {
                    let metadata = fs::symlink_metadata(&path).ok().filter(|m| m.is_dir());
                    (metadata.as_ref().map(|metadata| Stat::of(opts, &path, metadata)), metadata)
                }
                _ => (before, None),
            };
            let mut created = created;
            let mut before = before;
            if deferred {
                // The parent left this directory to be made now, just before its own files are
                // asked for. Something else may have made it meanwhile.
                let made = match make_dir(&path, mode) {
                    Err(error) if refused(&error) => {
                        // As rsync: it and what is in it are left out, and the rest goes on.
                        r.write_refused(&path, error);
                        let rest = more.then(|| SplitDir::skipped(id, path.clone(), rel.clone()));
                        return skip_listing(r, id, parent_plus1, rel, path, entries, child_count, pruned_count, rest);
                    }
                    made => made.map_err(|error| write_error(&path, error))?,
                };
                if made {
                    note_added(opts, &path, true)?;
                    r.created_dirs.fetch_add(1, Ordering::Relaxed);
                } else {
                    created = false;
                    before = fs::symlink_metadata(&path).ok().map(|m| Stat::of(opts, &path, &m)).filter(|m| m.is_dir());
                }
            } else if let Some(metadata) = &before {
                if !opts.dry_run {
                    working_changed = working_mode(opts, &path, metadata);
                }
            } else if opts.dry_run {
                // Not a directory at the destination yet: it would be made, empty.
                created = true;
            } else if !created {
                remove_or_keep(opts, &path)?;
                let made = match make_dir(&path, mode) {
                    Err(error) if refused(&error) => {
                        // As rsync: it and what is in it are left out, and the rest goes on.
                        r.write_refused(&path, error);
                        let rest = more.then(|| SplitDir::skipped(id, path.clone(), rel.clone()));
                        return skip_listing(r, id, parent_plus1, rel, path, entries, child_count, pruned_count, rest);
                    }
                    made => made.map_err(|error| write_error(&path, error))?,
                };
                if made {
                    note_added(opts, &path, true)?;
                    r.created_dirs.fetch_add(1, Ordering::Relaxed);
                }
            }
            if implied && created && !opts.dry_run {
                // Made with rsync's defaults, not the working mode a described one gets.
                let _ = fs::set_permissions(&path, fs::Permissions::from_mode(0o777 & !crate::ffi::current_umask()));
            }
            (path, None, !implied, before, created, metadata)
        };
    // A later part's frame repeats the directory's attributes; the first part's are used.
    let attrs = match &split {
        Some(part) => part.attrs.clone(),
        None => attrs,
    };
    let mut before = before;
    if let (0, Some(stat)) = (parent_plus1, before.as_mut()) {
        note_metadata(opts, stat, &dir_path, T_DIR, &attrs, None);
    }
    let mut dir_modified = split.as_ref().map_or(created, |part| part.dir_modified);
    // A root sent without attributes (`-R`, several sources) is the destination itself, not
    // something transferred: nothing to report, as rsync reports nothing.
    if rename_to.is_none() && apply_attrs && split.is_none() {
        let source = if attr_source.is_empty() { dir_path.as_os_str().as_bytes() } else { &attr_source };
        report_directory(r, &rel, source, &attrs, before.as_ref(), created)?;
    }

    // A directory made just now is empty: nothing to list (`if (!w.created)`, fs.cpp).
    // Listed in parts, the first part's listing goes on to each later one, less the
    // names compared so far.
    let in_parts = more || split.is_some();
    if parent_plus1 == 0 && flags & protocol::DF_ATTRS != 0 {
        r.root_sent.store(true, Ordering::Relaxed);
    }
    if opts.del && opts.filters.is_local() {
        r.rules_in(&dir_path, &rel);
    }
    let (mut listing, listed_key) = match (&r.index, created) {
        _ if split.is_some() => (split.as_mut().map(|part| std::mem::take(&mut part.listing)).unwrap_or_default(), None),
        (_, true) => (Default::default(), None),
        (Some(index), false) if rename_to.is_none() => index.listing(&rel, &dir_path, metadata.as_ref()),
        _ => (destination_listing(&dir_path), None),
    };
    // A trash folder is no part of the destination, with or without --trash: it is neither
    // compared, counted nor deleted, and the source's own does not take its place.
    let top = parent_plus1 == 0 && rename_to.is_none();
    if listing.get(TRASH).is_some_and(|stat| stat.is_dir()) && (top || !entries.iter().any(|entry| is_trash(&entry.name))) {
        listing.remove(TRASH);
    }
    // --partial: what a killed run left here is kept first, before --delete takes it.
    if (opts.partial || opts.keeps_large()) && !opts.dry_run && !created && split.is_none() {
        let notes =
            listing.range(restart::PREFIX.to_vec()..).map(|(name, _)| name).take_while(|name| name.starts_with(restart::PREFIX));
        if restart::recover(opts, &dir_path, notes) {
            listing = destination_listing(&dir_path);
            dir_modified = true;
        }
    }
    // xs mirror: a destination with entries, none of them named as any of the source's at the
    // top, is a wrong path or a wrong direction. Refused before anything is written. (A top
    // level listed in parts is not checked: its first part has only some of the names.)
    if opts.refuse_unrelated
        && opts.del
        && parent_plus1 == 0
        && rename_to.is_none()
        && !in_parts
        && listing.keys().any(|name| name.as_slice() != protocol::KEEP_LARGE_DIR)
        && !entries.is_empty()
        && !entries.iter().any(|entry| listing.contains_key(&entry.name))
    {
        return Err(io::Error::other(crate::transfer::unrelated_destination(&dest_arg.display().to_string())));
    }
    // --max-delete=N%: the destination's size, from each directory's whole listing (a later
    // part's is what the parts before it left).
    if opts.del && opts.max_delete_share.is_some() && split.is_none() {
        r.listed_entries.fetch_add(listing.len() as u64, Ordering::Relaxed);
        if entries.iter().any(|entry| entry.kind != T_DIR) {
            r.source_has_files.store(true, Ordering::Relaxed);
        }
    }
    let mut need = Vec::new();
    // --link-dest and its like: what an alternate directory has of a file this one lacks.
    let mut alternates: HashMap<u32, Alternate> = HashMap::new();
    // --remove-source-files: entries in place without data (up to date, made here).
    let mut placed = Vec::new();
    let mut existing_entries = Vec::with_capacity(entries.len());
    let mut dir_created = vec![false; entries.len()];
    let mut dir_deferred = vec![false; entries.len()];
    let mut skipped = vec![false; entries.len()];
    // Inodes whose attributes this pass changed: another name for one is looked at afresh,
    // so a hard link fixed through its first name is not reported again under the next.
    let mut touched = split.as_mut().map(|part| std::mem::take(&mut part.touched)).unwrap_or_default();
    // xattrs are compared for the whole directory before any are written, as rsync does:
    // a later name for an inode updated through an earlier one still reports `x` (and is
    // not written again), while its mode and times are looked at afresh.
    let xattr_differs: Vec<bool> = if opts.xattrs == 0 {
        Vec::new()
    } else {
        entries
            .iter()
            .map(|entry| {
                let name = rename_to.as_ref().unwrap_or(&entry.name);
                listing.get(name).is_some_and(|m| {
                    m.kind() == entry.kind
                        && xattr::differs(
                            &entry.attrs.xattrs,
                            &dir_path.join(OsStr::from_bytes(name)),
                            entry.kind,
                            &opts.filters,
                            opts,
                        )
                })
            })
            .collect()
    };
    // Making the trash folder changes the time of the folder it is in.
    let mut recheck_mtime = split.as_ref().is_some_and(|part| part.recheck_mtime) || (top && opts.trash.is_some());
    // Hard-link members: their other names may be linked in at the end.
    let mut links = false;
    // Finals of subdirectories no DIR frame describes, then this directory's own.
    let mut finals = Vec::new();
    for (index, entry) in entries.iter().enumerate() {
        if is_pruned(index) {
            skipped[index] = true;
            existing_entries.push(None);
            continue;
        }
        // --iconv: a name this side has no way to write, which is said already.
        if matches!(entry.kind, T_DIR | T_NONE) && entry.rdev == protocol::UNWRITABLE {
            r.partial_failure.store(true, Ordering::Relaxed);
            skipped[index] = true;
            existing_entries.push(None);
            continue;
        }
        if top && entry.kind == T_DIR && is_trash(&entry.name) {
            if split.is_none() {
                r.notice(format!("leaving out the source's trash folder, {}", crate::trash::DIR));
            }
            skipped[index] = true;
            existing_entries.push(None);
            continue;
        }
        let name = rename_to.clone().unwrap_or_else(|| entry.name.clone());
        let target = dir_path.join(OsStr::from_bytes(&name));
        let mut before = if in_parts { listing.remove(&name) } else { listing.get(&name).cloned() };
        if before.as_ref().is_some_and(|m| touched.contains(&(m.dev(), m.ino()))) {
            before = fs::symlink_metadata(&target).ok().map(|m| Stat::of(opts, &target, &m));
        }
        // -K: a symlink to a directory stands for the directory the sender has, and what is
        // sent into it is written where it points.
        let implied = entry.kind == T_DIR && entry.rdev == protocol::IMPLIED_DIR;
        if (opts.keep_dirlinks || implied) && entry.kind == T_DIR && before.as_ref().is_some_and(|m| m.is_symlink()) {
            if let Some(referent) = fs::metadata(&target).ok().filter(|m| m.is_dir()) {
                before = Some(Stat::of(opts, &target, &referent));
            }
        }
        if opts.fake_super {
            before = before.map(|stat| stat.seen(opts, &target));
        }
        if let Some(stat) = before.as_mut() {
            note_metadata(opts, stat, &target, entry.kind, &entry.attrs, xattr_differs.get(index).copied());
        }
        let existing = before.as_ref();
        let event_path = scan::join_rel(&rel, &entry.name);
        let link_key = HardLinks::key(entry, features);
        recheck_mtime |= opts.preserve_mtime(T_DIR) && link_key.is_some();
        links |= link_key.is_some();
        if (opts.xattrs != 0 || opts.acls) && (!entry.attrs.xattrs.complete || !entry.attrs.acls.complete) {
            r.partial_failure.store(true, Ordering::Relaxed);
            existing_entries.push(before);
            continue;
        }
        // What this side's options leave out is reported, not made, and its name still
        // keeps --delete from the destination's.
        if skips_type(opts, entry.kind) {
            let charge = r.directory_budget.reserve(std::mem::size_of::<Vec<u8>>() * 2 + event_path.capacity())?;
            r.skipped.lock().unwrap().push((event_path, charge));
            existing_entries.push(before);
            continue;
        }
        let refused_name = opts
            .plain_disk
            .and_then(|plain| plain.refuses(&name, if entry.kind == T_REG { entry.size.max(0) as u64 } else { 0 }));
        if let Some(why) = refused_name {
            r.file_failed(&target, None, &format!("cannot copy to \"{}\": {why}", target.display()));
            skipped[index] = true;
            existing_entries.push(before);
            continue;
        }
        match entry.kind {
            T_DIR => {
                let keep = existing.map(|m| m.is_dir()).unwrap_or(false);
                // --existing makes no directory; --ignore-existing replaces nothing with one.
                if !keep && (if existing.is_some() { opts.ignore_existing } else { opts.existing }) {
                    skipped[index] = true;
                    existing_entries.push(before);
                    continue;
                }
                // No DIR frame follows for a mount point under -x, or any directory without -r:
                // its attributes are finished here.
                let leaf = entry.rdev == 1 || (!opts.recursive && !entry.selected);
                let mut opened = false;
                let made = if !keep {
                    dir_modified = true;
                    if let Some(m) = existing {
                        make_way(r, &target, m, "directory", &event_path)?;
                    }
                    if opts.dry_run {
                        r.created_dirs.fetch_add(1, Ordering::Relaxed);
                        true
                    } else if !leaf {
                        // Its own DIR frame always follows (an unreadable source directory is
                        // sent empty), so it is made then, next to its files. Made here, a whole
                        // listing's subdirectories would be written out empty long before their
                        // files arrive, and each directory block written twice: on a card,
                        // about 40% more writes for a tree of small directories.
                        dir_deferred[index] = true;
                        true
                    } else {
                        let made = match make_dir(&target, entry.attrs.mode) {
                            Err(error) if refused(&error) => {
                                r.write_refused(&target, error);
                                skipped[index] = true;
                                existing_entries.push(before);
                                continue;
                            }
                            made => made.map_err(|error| write_error(&target, error))?,
                        };
                        if made {
                            note_added(opts, &target, true)?;
                            r.created_dirs.fetch_add(1, Ordering::Relaxed);
                        }
                        made
                    }
                } else {
                    if r.moving.is_some() {
                        placed.push(index as u32);
                    }
                    // A subdirectory whose own DIR frame follows is opened up to work in by
                    // its own pass, which checks its index first: opened here, its change
                    // time would move, and it would never match the index.
                    if let (Some(metadata), false, true) = (existing, opts.dry_run, leaf) {
                        opened = set_dir_working_mode_with(&target, metadata);
                    }
                    false
                };
                dir_created[index] = made;
                if leaf && !implied {
                    let before = existing.filter(|_| keep);
                    report_directory(r, &event_path, &entry.output_source, &entry.attrs, before, !keep)?;
                }
                if leaf && !opts.dry_run {
                    let mut own = leaf_final(opts, &target, &entry.attrs, existing.filter(|_| keep));
                    own.mode_ok &= !opened;
                    finals.push(charge_final(r, own)?);
                }
            }
            T_REG => {
                if opts.skips_file(entry.size, entry.attrs.mtime) {
                    existing_entries.push(before);
                    continue;
                }
                let skip = match existing {
                    None => opts.existing,
                    Some(m) => opts.ignore_existing || (opts.update && m.is_file() && newer(opts, m, &entry.attrs)),
                };
                if skip {
                    existing_entries.push(before);
                    continue;
                }
                let mut same = existing.filter(|m| m.is_file()).is_some_and(|m| up_to_date(opts, digest, m, entry, &target));
                // As rsync, --copy-dest is for a file that is not there at all.
                let looked_for = opts.alt_dest != 3 || !existing.is_some_and(|m| m.is_file());
                if opts.alt_dest != 0 && looked_for {
                    // Over a file that is there, only one that is right in every way counts.
                    let usable = |found: &Alternate| found.level == Match::Everything || !existing.is_some_and(|m| m.is_file());
                    if let Some(found) = alternate(opts, digest, &rel, &name, entry, b"").filter(usable) {
                        // --link-dest and --compare-dest prefer an exact match there even to a
                        // file that is right already, unless it is that very file.
                        if same && found.level == Match::Everything && !found.is(existing) {
                            same = false;
                        }
                        alternates.insert(index as u32, found);
                    }
                }
                // A directory in the way of what an alternate directory has goes first.
                let cleared = match existing
                    .filter(|m| m.is_dir() && alternates.get(&(index as u32)).is_some_and(|found| found.level >= Match::Contents))
                {
                    Some(m) if !make_way(r, &target, m, "regular file", &event_path)? => {
                        existing_entries.push(before);
                        continue;
                    }
                    found => found.is_some(),
                };
                flags_later(opts, &target, T_REG, &entry.attrs, entry.size, existing, same);
                if same {
                    if opts.partial_dir.is_some() && !opts.dry_run {
                        crate::transfer::file::drop_partial(opts, &target);
                    }
                    if let (Some(metadata), false) = (existing, opts.dry_run) {
                        if opts.trash.is_some() && metadata_differs(opts, T_REG, metadata, entry) {
                            note_changed(opts, &target, metadata)?;
                        }
                        set_owner_and_perms(opts, &target, T_REG, metadata, &entry.attrs);
                        let mtime = (opts.times && !same_time(opts, metadata, entry))
                            .then_some((entry.attrs.mtime, entry.attrs.mtime_ns as i64));
                        let atime = atime_differs(opts, T_REG, metadata, &entry.attrs).then_some(entry.attrs.atime);
                        if mtime.is_some() || atime.is_some() {
                            times_set(&target, ffi::set_times(&target, atime, mtime, false));
                        }
                        keep_crtime(&target, &target, T_REG, &entry.attrs, opts);
                    }
                    if opts.xattrs != 0 && !opts.dry_run && existing.is_some_and(|m| m.differs().xattr) {
                        xattr::apply(&entry.attrs.xattrs, &target, T_REG, &opts.filters, opts)?;
                    }
                    if !opts.dry_run {
                        keep_acls(&target, &target, T_REG, &entry.attrs, opts);
                    }
                    if let Some(key) = link_key.clone() {
                        r.hardlinks
                            .lock()
                            .unwrap()
                            .register_ready(key, hardlink_member(entry, &event_path, &target, existing))?;
                    }
                    if r.moving.as_ref().is_none_or(|moving| moving.sync(r, &target)) {
                        placed.push(index as u32);
                    }
                    if let Some(before) = existing {
                        if let Some(code) = metadata_code(opts, T_REG, before, entry) {
                            touched.insert((before.dev(), before.ino()));
                            let event = taken_event(&code, &event_path, &entry.output_source, T_REG, entry.size, 0);
                            r.emit_or_defer(link_key.as_ref(), &event_path, event)?;
                        }
                    }
                } else if let Some((found, changed)) = alternates
                    .get(&(index as u32))
                    .filter(|found| found.level >= Match::Contents)
                    .filter(|_| !existing.is_some_and(|m| m.is_dir()) || cleared)
                    .and_then(|found| {
                        use_alternate(opts, found, &target, existing, entry, link_key.is_some()).map(|changed| (found, changed))
                    })
                {
                    dir_modified |= changed || cleared;
                    let changes = existing.filter(|m| link_key.is_some() && m.is_file()).map(|m| {
                        let code = transferred_code(opts, Some(m), entry);
                        taken_event(&code, &event_path, &entry.output_source, T_REG, entry.size, 0)
                    });
                    let member = hardlink_member(entry, &event_path, &target, existing);
                    register_alternate(r, link_key.as_ref(), found, member, changes)?;
                    report_alternate(r, found, entry, &event_path, link_key.as_ref())?;
                    existing_entries.push(if changed && opts.alt_dest == 2 { None } else { before });
                    placed.push(index as u32);
                    continue;
                } else if opts.append != 0
                    && existing.is_some_and(|m| m.is_file() && m.len() >= u64::try_from(entry.size).unwrap_or(0))
                {
                    // --append leaves a destination file as long as the source, or longer, alone.
                    existing_entries.push(before);
                    continue;
                } else {
                    dir_modified = true;
                    // --write-devices writes into a device where the file goes, not over it.
                    let into_device = opts.write_devices && existing.is_some_and(|m| matches!(m.kind(), T_CHR | T_BLK));
                    if let Some(m) = existing.filter(|m| !m.is_file() && !into_device && !cleared) {
                        if !make_way(r, &target, m, "regular file", &event_path)? {
                            existing_entries.push(before);
                            continue;
                        }
                    }
                    let follow = match link_key.clone() {
                        Some(key) => {
                            let mut member = hardlink_member(entry, &event_path, &target, existing);
                            member.removal = Some((id, index as u32));
                            // A dry run follows nothing: each new name counts as a transfer.
                            r.hardlinks.lock().unwrap().register_transfer(key, member, existing.is_none() && !opts.dry_run)?
                        }
                        None => false,
                    };
                    if !follow {
                        need.push(index as u32);
                    }
                }
            }
            T_LNK => {
                // --munge-links: the link this side makes, and the value --safe-links judges.
                let munged;
                let value: &[u8] = if opts.munge_links {
                    munged = [MUNGE_PREFIX, &entry.link[..]].concat();
                    &munged
                } else {
                    &entry.link
                };
                // Leave the name in `entries` so the delete pass keeps its destination counterpart.
                if opts.safe_links && unsafe_link(value, &rel) {
                    existing_entries.push(before);
                    continue;
                }
                if existing.is_some_and(|_| opts.ignore_existing) {
                    existing_entries.push(before);
                    continue;
                }
                let same = existing
                    .and_then(|m| if m.is_symlink() { fs::read_link(&target).ok() } else { None })
                    .map(|p| p.as_os_str().as_bytes() == value)
                    .unwrap_or(false);
                if !same && existing.is_none() && opts.existing {
                    existing_entries.push(before);
                    continue;
                }
                // --link-dest links a matching symlink and --compare-dest leaves it out, as
                // rsync's do; --copy-dest makes it as usual.
                let found = (existing.is_none() && opts.alt_dest != 0)
                    .then(|| alternate(opts, digest, &rel, &name, entry, value))
                    .flatten();
                if let Some(found) = found.as_ref().filter(|found| opts.alt_dest != 3 && found.level == Match::Everything) {
                    if let Some(changed) = use_alternate(opts, found, &target, existing, entry, link_key.is_some()) {
                        dir_modified |= changed;
                        let member = hardlink_member(entry, &event_path, &target, existing);
                        register_alternate(r, link_key.as_ref(), found, member, None)?;
                        report_alternate(r, found, entry, &event_path, link_key.as_ref())?;
                        // Not `placed`: as rsync, --remove-source-files keeps what only an
                        // alternate directory has.
                        existing_entries.push(if changed && opts.alt_dest == 2 { None } else { before });
                        continue;
                    }
                }
                if let (false, Some(m)) = (same, existing) {
                    if !make_way(r, &target, m, "symlink", &event_path)? {
                        existing_entries.push(before);
                        continue;
                    }
                }
                if let Some(key) = link_key.clone() {
                    r.hardlinks.lock().unwrap().register_ready(key, hardlink_member(entry, &event_path, &target, existing))?;
                }
                if !same {
                    dir_modified = true;
                    if !opts.dry_run {
                        note_added(opts, &target, false)?;
                        if let Err(error) = std::os::unix::fs::symlink(OsStr::from_bytes(value), &target) {
                            if !refused(&error) {
                                return Err(write_error(&target, error));
                            }
                            if opts.plain_disk.is_some() {
                                r.unkept.fetch_add(1, Ordering::Relaxed);
                            } else {
                                r.write_refused(&target, error);
                            }
                            existing_entries.push(before);
                            continue;
                        }
                    }
                    r.created_links.fetch_add(1, Ordering::Relaxed);
                    if let Some(found) = &found {
                        report_alternate(r, found, entry, &event_path, link_key.as_ref())?;
                    } else {
                        let code = link_code(opts, existing, entry);
                        let mut event = taken_event(&code, &event_path, &entry.output_source, T_LNK, entry.size, 0);
                        event.target = entry.link.clone();
                        r.emit_or_defer(link_key.as_ref(), &event_path, event)?;
                    }
                } else if let Some(before) = existing {
                    if let Some(code) = metadata_code(opts, T_LNK, before, entry) {
                        let mut event = taken_event(&code, &event_path, &entry.output_source, T_LNK, entry.size, 0);
                        event.target = entry.link.clone();
                        r.emit_or_defer(link_key.as_ref(), &event_path, event)?;
                    }
                }
                if opts.dry_run {
                    if same && r.moving.is_some() {
                        placed.push(index as u32);
                    }
                    existing_entries.push(before);
                    continue;
                }
                if opts.preserve_mtime(T_LNK) {
                    let need = match (same, existing) {
                        (true, Some(metadata)) => !same_mtime(opts, metadata, &entry.attrs),
                        _ => true,
                    };
                    if need {
                        times_set(&target, ffi::set_mtime(&target, entry.attrs.mtime, entry.attrs.mtime_ns as i64, true));
                    }
                }
                keep_crtime(&target, &target, T_LNK, &entry.attrs, opts);
                if ffi::LINK_MODES && !opts.fake_super && (opts.perms || !same) {
                    // As a file's: without -p it has the mode of what was there.
                    let before = existing.filter(|m| !m.is_dir() && !opts.perms).map(|m| m.mode() & 0o7777);
                    let mode = match (opts.perms, before) {
                        (true, _) => entry.attrs.mode & 0o7777,
                        (false, Some(own)) => own,
                        (false, None) => entry.attrs.mode & 0o777 & !ffi::current_umask(),
                    };
                    chmod_link(&target, mode);
                }
                chown_changed(&target, opts, &entry.attrs, true, if same { existing } else { None });
                if opts.xattrs != 0 {
                    xattr::apply(&entry.attrs.xattrs, &target, T_LNK, &opts.filters, opts)?;
                }
                placed.push(index as u32);
            }
            // A device gets here only as root with --devices (`skips_type`).
            T_FIFO | T_SOCK | T_CHR | T_BLK => {
                let device = matches!(entry.kind, T_CHR | T_BLK);
                let same =
                    existing.is_some_and(|m| m.kind() == entry.kind) && (!device || device_at(opts, &target) == Some(entry.rdev));
                if if existing.is_some() { opts.ignore_existing } else { opts.existing } {
                    existing_entries.push(before);
                    continue;
                }
                let found = (existing.is_none() && opts.alt_dest != 0)
                    .then(|| alternate(opts, digest, &rel, &name, entry, b""))
                    .flatten();
                if let Some(found) = found.as_ref().filter(|found| opts.alt_dest != 3 && found.level == Match::Everything) {
                    if let Some(changed) = use_alternate(opts, found, &target, existing, entry, link_key.is_some()) {
                        dir_modified |= changed;
                        let member = hardlink_member(entry, &event_path, &target, existing);
                        register_alternate(r, link_key.as_ref(), found, member, None)?;
                        report_alternate(r, found, entry, &event_path, link_key.as_ref())?;
                        // Not `placed`: as rsync, --remove-source-files keeps what only an
                        // alternate directory has.
                        existing_entries.push(if changed && opts.alt_dest == 2 { None } else { before });
                        continue;
                    }
                }
                if let (false, Some(m)) = (same, existing) {
                    if !make_way(r, &target, m, if device { "device file" } else { "special file" }, &event_path)? {
                        existing_entries.push(before);
                        continue;
                    }
                }
                if let Some(key) = link_key.clone() {
                    r.hardlinks.lock().unwrap().register_ready(key, hardlink_member(entry, &event_path, &target, existing))?;
                }
                if !same {
                    dir_modified = true;
                    if !opts.dry_run {
                        note_added(opts, &target, false)?;
                        let made = if opts.fake_super {
                            crate::fake_super::make_node(&target, entry, idmap::targets(opts, &entry.attrs))
                        } else if entry.kind == T_FIFO {
                            ffi::make_fifo(&target, entry.attrs.mode)
                        } else {
                            ffi::make_node(&target, entry.kind, entry.attrs.mode, entry.rdev)
                        };
                        // As rsync: this name fails (a device needs real root), the rest go on.
                        if let Err(error) = made {
                            if opts.plain_disk.is_some() && refused(&error) {
                                r.unkept.fetch_add(1, Ordering::Relaxed);
                                existing_entries.push(before);
                                continue;
                            }
                            r.file_failed(
                                &target,
                                Some(&error),
                                &format!("mknod \"{}\" failed: {}", target.display(), crate::errors::describe(&error)),
                            );
                            existing_entries.push(before);
                            continue;
                        }
                    }
                    if let Some(found) = &found {
                        report_alternate(r, found, entry, &event_path, link_key.as_ref())?;
                    } else {
                        let code = if device { b"cD+++++++++" } else { b"cS+++++++++" };
                        let event = taken_event(code, &event_path, &entry.output_source, entry.kind, entry.size, 0);
                        r.emit_or_defer(link_key.as_ref(), &event_path, event)?;
                    }
                } else if let Some(before) = existing {
                    if let Some(code) = metadata_code(opts, entry.kind, before, entry) {
                        touched.insert((before.dev(), before.ino()));
                        let event = taken_event(&code, &event_path, &entry.output_source, entry.kind, entry.size, 0);
                        r.emit_or_defer(link_key.as_ref(), &event_path, event)?;
                    }
                }
                if opts.dry_run {
                    if same && r.moving.is_some() {
                        placed.push(index as u32);
                    }
                    existing_entries.push(before);
                    continue;
                }
                if let (true, Some(metadata)) = (same, existing) {
                    if opts.trash.is_some() && metadata_differs(opts, entry.kind, metadata, entry) {
                        note_changed(opts, &target, metadata)?;
                    }
                    set_owner_and_perms(opts, &target, entry.kind, metadata, &entry.attrs);
                }
                let (mtime_needed, atime_needed) = match (same, existing) {
                    (true, Some(metadata)) => {
                        (metadata.mtime() != entry.attrs.mtime, atime_differs(opts, entry.kind, metadata, &entry.attrs))
                    }
                    _ => (true, opts.atimes > 0),
                };
                let mtime = (opts.times && mtime_needed).then_some((entry.attrs.mtime, entry.attrs.mtime_ns as i64));
                let atime = atime_needed.then_some(entry.attrs.atime);
                if mtime.is_some() || atime.is_some() {
                    times_set(&target, ffi::set_times(&target, atime, mtime, false));
                }
                keep_crtime(&target, &target, entry.kind, &entry.attrs, opts);
                flags_later(opts, &target, entry.kind, &entry.attrs, 0, existing.filter(|_| same), same);
                if !same {
                    chown_changed(&target, opts, &entry.attrs, false, None);
                    // The umask took from what it was made with.
                    if opts.perms && !opts.fake_super {
                        let _ = fs::set_permissions(&target, fs::Permissions::from_mode(entry.attrs.mode & 0o7777));
                    }
                }
                if opts.xattrs != 0 && (!same || existing.is_some_and(|m| m.differs().xattr)) {
                    xattr::apply(&entry.attrs.xattrs, &target, entry.kind, &opts.filters, opts)?;
                }
                keep_acls(&target, &target, entry.kind, &entry.attrs, opts);
                placed.push(index as u32);
            }
            // --delete-missing-args: a source argument that is not there.
            T_NONE if opts.missing_args == 2 => {
                if let Some(m) = existing {
                    let is_dir = m.is_dir();
                    let holds = is_dir && fs::read_dir(&target).is_ok_and(|mut items| items.next().is_some());
                    if holds && !(opts.del || opts.force) {
                        let shown = String::from_utf8_lossy(&event_path);
                        crate::progress::eprint(&format!("xs: cannot delete non-empty directory: {shown}"));
                    } else if super::delete::remove_tree(r, &target, is_dir, &event_path, true, true) {
                        dir_modified = true;
                    }
                }
                existing_entries.push(None);
                continue;
            }
            _ => {}
        }
        existing_entries.push(before);
    }
    if let Some(moving) = &r.moving {
        // One file that is given another name may well stay in its folder.
        let renamed = rename_to.as_ref().is_some_and(|name| entries.iter().any(|entry| entry.name != *name));
        if !created && split.is_none() && !renamed && !rel.contains(&b'/') {
            moving.mark(r, &dir_path);
        }
        let held: HashSet<u32> = placed.iter().copied().collect();
        for (index, entry) in entries.iter().enumerate() {
            let left_out =
                is_pruned(index) || skipped[index] || (entry.kind == T_REG && opts.skips_file(entry.size, entry.attrs.mtime));
            if !left_out && !held.contains(&(index as u32)) {
                moving.missing(r, &dir_path.join(OsStr::from_bytes(rename_to.as_ref().unwrap_or(&entry.name))));
            }
        }
        if !created && !moving.sync(r, &dir_path) {
            placed.clear();
        }
    }
    // What was kept of large files goes, once it is of no use: they are in place or no longer
    // large, or with --delete the source has none of that name.
    if opts.keeps_large()
        && !opts.dry_run
        && rename_to.is_none()
        && listing.get(protocol::KEEP_LARGE_DIR).is_some_and(|stat| stat.is_dir())
    {
        let needed: HashSet<u32> = need.iter().copied().collect();
        let useful: HashMap<&[u8], bool> = (0u32..)
            .zip(&entries)
            .map(|(index, entry)| (entry.name.as_slice(), needed.contains(&index) && opts.keeps(entry.size)))
            .collect();
        let whole = opts.del && flags & protocol::DF_NODELETE == 0 && !in_parts;
        dir_modified |= restart::tidy(&dir_path, |name| useful.get(name).copied().unwrap_or(!whole));
    }
    // --delete: what the destination has here and the source does not, unless this
    // directory is only partly listed or is a single file's.
    let mut extras = false;
    if opts.del && flags & protocol::DF_NODELETE == 0 && rename_to.is_none() && !more && !listing.is_empty() {
        let names: HashSet<&[u8]> =
            entries.iter().enumerate().filter(|(index, _)| !is_pruned(*index)).map(|(_, entry)| entry.name.as_slice()).collect();
        let filters = r.rules_in(&dir_path, &rel);
        let listed = listing.iter().map(|(name, stat)| (name, stat.is_dir()));
        if super::delete::note_extras(r, &dir_path, &rel, &names, listed, &filters)? {
            dir_modified = true;
            extras = true;
        }
    }
    // --dest-index: a directory this pass wrote nothing in still has the listing it had.
    // Opened up to work in, its mode is put back at the end, which moves its change time
    // but none of its names. One listed in parts is listed again for the index, after its
    // last part.
    if let (Some(index), None, false, false) = (&r.index, &rename_to, opts.dry_run, more) {
        let untouched = !in_parts
            && !created
            && !dir_modified
            && need.is_empty()
            && entries.iter().zip(&existing_entries).all(|(entry, before)| super::index::untouched(opts, before.as_ref(), entry));
        let unchanged = listed_key.filter(|_| untouched).map(|key| (key, listing.clone()));
        index.visited(rel.clone(), dir_path.clone(), unchanged, working_changed);
    }
    if let (Some(stat), false, false) = (&before, opts.dry_run, more) {
        if opts.trash.is_some() && (dir_modified || (apply_attrs && dir_attrs_differ(opts, stat, &attrs))) {
            note_changed(opts, &dir_path, stat)?;
        }
    }
    // Whether the directory's attributes are its own to set, for each later part.
    let apply_attrs_wanted = apply_attrs;
    let apply_attrs = !opts.dry_run
        && apply_attrs
        && !more
        && (opts.xattrs != 0
            || opts.acls
            || dir_modified
            || working_changed
            || recheck_mtime
            || match &before {
                Some(metadata) => dir_attrs_differ(opts, metadata, &attrs),
                None => true,
            });
    if apply_attrs {
        // fs.cpp's `final_mode`: the source's with -p. Without it, an existing directory keeps
        // its own mode (put back if it was opened up to work in), and a new one gets the
        // source's permission bits less the umask, with no set-id or sticky bits.
        let mode = match (&before, opts.perms) {
            (_, true) => attrs.mode & 0o7777,
            (Some(metadata), false) => metadata.mode() & 0o7777,
            (None, false) => attrs.mode & 0o777 & !ffi::current_umask(),
        };
        let mut attrs = attrs.clone();
        attrs.mode = mode;
        let (uid, gid) = idmap::targets(opts, &attrs);
        let (mode_ok, time_ok, owner_ok) = match &before {
            Some(metadata) => (
                !working_changed && metadata.mode() & 0o7777 == mode,
                !dir_modified && metadata.mtime() == attrs.mtime && metadata.mtime_nsec() == attrs.mtime_ns as i64,
                uid.is_none_or(|id| metadata.uid() == id) && gid.is_none_or(|id| metadata.gid() == id),
            ),
            // The destination itself was made with no regard to its mode.
            None if parent_plus1 == 0 => (false, false, uid.is_none() && gid.is_none()),
            // Made by make_dir with mode | 0700 under the umask; its times changed as it filled.
            // On Linux a folder that has the set-group-ID bit, or a default ACL, passes it on.
            None => {
                let passed_on = || {
                    opts.perms
                        && !cfg!(target_os = "macos")
                        && !fs::metadata(&dir_path).is_ok_and(|now| now.mode() & 0o7777 == mode)
                };
                let as_made = mode & 0o7000 == 0 && (mode | 0o700) & !ffi::current_umask() == mode;
                (as_made && !passed_on(), false, uid.is_none() && gid.is_none())
            }
        };
        // -K: a directory kept as a symlink keeps the time its files left it, as rsync's does.
        let time_ok = time_ok || (opts.keep_dirlinks && fs::symlink_metadata(&dir_path).is_ok_and(|m| m.is_symlink()));
        let own = charge_final(
            r,
            FinalDir { path: dir_path.clone(), attrs: attrs.clone(), apply: true, mode_ok, time_ok, recheck_mtime, owner_ok },
        )?;
        match &split {
            Some(part) => finals.extend(r.finals.lock().unwrap().add_final(part.first, own)),
            None => finals.push(own),
        }
    }
    // What the next part takes over.
    let rest = more.then(|| SplitDir {
        first: split.as_ref().map_or(id, |part| part.first),
        path: dir_path.clone(),
        rel: rel.clone(),
        skipped: false,
        created,
        apply_attrs: apply_attrs_wanted,
        before,
        attrs: attrs.clone(),
        listing,
        dir_modified,
        working_changed,
        recheck_mtime,
        touched,
    });
    for &index in &need {
        let entry = &entries[index as usize];
        if entry.kind == T_REG {
            crate::progress::planned(u64::try_from(entry.size).unwrap_or(0));
            r.takes_room(entry.size, existing_entries[index as usize].as_ref());
        }
    }
    if opts.dry_run {
        // Report and count what would be sent; the NEED then asks for nothing.
        for &index in &need {
            let entry = &entries[index as usize];
            let event_path = scan::join_rel(&rel, &entry.name);
            let existing = existing_entries[index as usize].as_ref();
            let compared = existing.filter(|m| m.is_file()).or(alternates.get(&index).map(|found| &found.stat)).or(existing);
            let code = transferred_code(opts, compared, entry);
            r.progress_bytes.fetch_add(u64::try_from(entry.size).unwrap_or(0), Ordering::Relaxed);
            r.created_files.fetch_add(1, Ordering::Relaxed);
            crate::progress::stats().done_bytes.fetch_add(u64::try_from(entry.size).unwrap_or(0), Ordering::Relaxed);
            crate::progress::stats().done_files.fetch_add(1, Ordering::Relaxed);
            let event = taken_event(&code, &event_path, &entry.output_source, T_REG, entry.size, 0);
            r.emit_or_defer(HardLinks::key(entry, features).as_ref(), &event_path, event)?;
        }
        need.clear();
    }
    let resume_enabled = opts.resumes() && features & feature::RESUME != 0;
    let resume_digest = ChecksumSuite::from_features(features).resume_prefix;
    let delta_enabled = features & feature::DELTA != 0;
    let mut prefixes = HashMap::new();
    let mut delta_candidates = HashSet::new();
    let mut similar = HashMap::new();
    if (opts.fuzzy || opts.detect_renames) && opts.append == 0 && delta_enabled && !opts.dry_run {
        let new = || {
            let new = need
                .iter()
                .filter(|&&index| existing_entries[index as usize].is_none())
                .map(|&index| (index, &entries[index as usize]));
            new.map(|(index, entry)| (index, &entry.name[..], entry.size, entry.attrs.mtime))
        };
        if opts.fuzzy {
            similar = similar::find(&dir_path, new());
        }
        if opts.detect_renames {
            // The same size and time says more than a name that is like it.
            similar.extend(similar::find_moved(&r.moved, r.dest, &rel, new()));
        }
    }
    let mut f = Encoder::new();
    f.var(id as u64);
    if features & feature::PRUNE_EMPTY != 0 {
        f.var(pruned_count as u64);
    }
    f.var(need.len() as u64);
    let mut previous = 0u32;
    for &index in &need {
        f.var((index - previous) as u64);
        previous = index;
        if resume_enabled {
            let entry = &entries[index as usize];
            // A kept partial file is resumed; a device written into is not.
            let prefix = if entry.size > protocol::SMALL_MAX as i64
                && existing_entries[index as usize].as_ref().is_none_or(|m| m.is_file())
            {
                let name = rename_to.as_deref().unwrap_or(&entry.name);
                let path = dir_path.join(OsStr::from_bytes(name));
                // --partial-dir: resume from what an earlier run kept there.
                let kept =
                    crate::transfer::file::partial_path(opts, &path).filter(|kept| opts.keeps(entry.size) && kept.is_file());
                match kept {
                    // An older version here is a better start: only what differs is sent.
                    _ if opts.keeps_large() && delta_enabled && existing_entries[index as usize].is_some() => {
                        ResumePrefix::default()
                    }
                    Some(kept) => resume::destination_prefix(&kept, entry.size, resume_digest),
                    None if opts.keeps_large() => ResumePrefix::default(),
                    None => resume::destination_prefix(&path, entry.size, resume_digest),
                }
            } else {
                ResumePrefix::default()
            };
            prefix.put(&mut f, resume_digest);
            if !prefix.is_empty() {
                prefixes.insert(index, prefix);
            }
        }
        if delta_enabled {
            let eligible = existing_entries[index as usize].as_ref().map(|m| m.is_file()).unwrap_or(false)
                || (similar.contains_key(&index) || opts.append == 0 && alternates.contains_key(&index))
                    && !prefixes.contains_key(&index);
            f.byte(u8::from(eligible));
            if eligible {
                delta_candidates.insert(index);
            }
        }
    }
    // Known before its NEED goes out, since data for it may follow at once; then its
    // children may run.
    let need_set: HashSet<u32> = need.iter().copied().collect();
    let alternates: HashMap<u32, (PathBuf, Stat)> = alternates
        .into_iter()
        .filter(|(index, _)| need_set.contains(index))
        .map(|(index, found)| (index, (found.path, found.stat)))
        .collect();
    let out = (!need_set.is_empty()).then(|| Arc::new(DestDir::open(&dir_path).when_done(files_done(r, id))));
    let files = out.is_some();
    let children = {
        let mut table = r.table.lock().unwrap();
        save_child_rows(r, &mut table, id, &rel, &dir_path, &entries, |index| {
            let created = dir_created[index];
            let before = if created { None } else { existing_entries[index].filter(|m| m.is_dir()) };
            (created, dir_deferred[index], before, skipped[index])
        })?;
        // --delay-updates: its files are put in place at the end, so its finals wait for that.
        // The next part of its listing counts as one more child.
        let child_count = child_count.map(|count| count + u64::from(rest.is_some()));
        track_dir(
            r,
            id,
            parent_plus1,
            child_count,
            files,
            extras || links || (opts.delay_updates && (files || dir_modified)),
            finals,
        )?;
        if let Some(rest) = rest {
            table.parts.insert(id, rest);
        }
        table.mark_generated(id);
        // Kept only while files are still to come: DATA, delta requests and range writes
        // look it up, and the last of them lets it go (`release_finished`).
        if !need_set.is_empty() {
            charge.add(dir_path.capacity() + rename_to.as_ref().map_or(0, Vec::capacity))?;
            if table.dirs.len() <= id as usize {
                table.dirs.resize_with(id as usize + 1, || None);
            }
            r.held.fetch_add(1, Ordering::Relaxed);
            table.dirs[id as usize] = Some(Box::new(RecvDir {
                out,
                rel,
                dest: dir_path,
                entries,
                rename_to,
                need: need_set,
                existing: existing_entries,
                prefixes,
                delta_candidates,
                similar,
                alternates,
                delta_requested: HashSet::new(),
                bases: HashMap::new(),
                _charge: charge,
            }));
        }
        table.waiting.remove(&id).unwrap_or_default()
    };
    r.tx.send(frame_type::NEED, f.bytes)?;
    // After the NEED, which the sender keeps the listing past.
    r.confirm(&placed.iter().map(|&index| (id, index)).collect::<Vec<_>>())?;
    for child in children {
        r.queue_dir(child);
    }
    settle_finals(r);
    Ok(())
}
