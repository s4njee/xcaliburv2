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
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use xs_wire::algorithms::{ChecksumSuite, FileDigest};
use xs_wire::resume::ResumePrefix;
use xs_wire::{Decoder, Encoder, Frame, OutputEvent};

use crate::acls;
use crate::attributes;
use crate::delta;
use crate::ffi;
use crate::idmap;
use crate::protocol::{
    self, bad, decode_err, feature, frame_type, Attrs, EntryMeta, Options, T_BLK, T_CHR, T_DIR, T_FIFO, T_LNK, T_NONE, T_REG, T_SOCK,
};
use crate::resume;
use crate::scan;
use crate::xattr;

use crate::transfer::file::{
    destination_listing, make_dir, remove_any, set_dir_working_mode_with, write_error, DestDir, MetadataDiffers, Stat,
};
use crate::protocol::HardlinkKey;
use crate::rsync_options::Topic;
use crate::transfer::event::{
    atime_differs, crtime_differs, directory_event, entry_event, kind_letter, link_code, metadata_code, same_mtime, time_kept, transferred_code,
    wanted_perms, Kept,
};
use super::Receiving;
use crate::transfer::hardlink::{hardlink_member, HLinkMember, HardLinks};

pub(super) const CHANGE_DIR_FAILED: &str = "change_dir ";
/// Several files for one destination that is not a directory: rsync's selection error (3).
pub(super) const NOT_A_DIRECTORY: &str = "ERROR: destination must be a directory";
pub(super) const CANNOT_STAT: &str = "ERROR: cannot stat destination ";
pub(super) const NOT_A_NAME_FOR_ONE: &str = "ERROR: cannot overwrite non-directory with a directory";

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
    let xattrs = attrs.xattrs.values.iter().map(|(name, value)| {
        // The map stores the vectors themselves as well as their separate allocations.
        std::mem::size_of::<(Vec<u8>, Vec<u8>)>() * 2 + name.capacity() + value.capacity()
    }).sum::<usize>();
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
            let valid = parent.entries.get(dir.pidx as usize).is_some_and(|entry| {
                entry.kind == T_DIR && scan::join_rel(&parent.rel, &entry.name) == dir.rel
            });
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
        dir.pruned = dir.entries.iter().map(|entry| {
            entry.kind == T_DIR && !opts.filters.protected(&scan::join_rel(&dir.rel, &entry.name), true, opts.delete_excluded, false)
        }).collect();
    }
    for index in (0..dirs.len()).rev() {
        let dir = &dirs[index];
        if dir.parent_plus1 != 0 && dir.entries.iter().zip(&dir.pruned).any(|(entry, pruned)| {
            !pruned && entry.kind != T_NONE
        }) {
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
#[allow(clippy::too_many_arguments)]
fn save_child_rows(
    r: &Receiving,
    table: &mut DirTable,
    id: u32,
    rel: &[u8],
    dest: &Path,
    rename: Option<&[u8]>,
    entries: &[EntryMeta],
    rows: impl Fn(usize) -> (bool, bool, Option<Stat>, bool),
) -> io::Result<()> {
    for (index, entry) in entries.iter().enumerate() {
        if entry.kind != T_DIR {
            continue;
        }
        let (created, deferred, before, skipped) = rows(index);
        let path = dest.join(OsStr::from_bytes(rename.unwrap_or(&entry.name)));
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
    let charge = r.directory_budget.reserve(std::mem::size_of::<FinalDir>() * 2 + dir.path.capacity() + attrs_bytes(&dir.attrs))?;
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
    let mode = final_dir.attrs.mode & 0o7777;
    if opts.fake_super {
        crate::fake_super::keep(&final_dir.path, T_DIR, mode, &final_dir.attrs, 0, opts);
    } else if !final_dir.owner_ok {
        idmap::chown_path(&final_dir.path, opts, &final_dir.attrs, false);
    }
    // `attrs.mode` is the directory's final mode, with or without -p.
    if !opts.fake_super && (!final_dir.mode_ok || (!final_dir.owner_ok && mode & 0o6000 != 0)) {
        attributes::chmod(&final_dir.path, mode);
    }
    if opts.preserve_mtime(T_DIR) {
        let time_ok = final_dir.time_ok
            && (!final_dir.recheck_mtime
                || fs::metadata(&final_dir.path).is_ok_and(|metadata| {
                    same_mtime(opts, (metadata.mtime(), metadata.mtime_nsec()), &final_dir.attrs)
                }));
        if !time_ok {
            attributes::set_times(&final_dir.path, None, Some((final_dir.attrs.mtime, final_dir.attrs.mtime_ns as i64)), false);
        }
    }
    attributes::keep_crtime(&final_dir.path, T_DIR, &final_dir.attrs, opts);
    if opts.xattrs != 0 {
        let _ = xattr::apply(&final_dir.attrs.xattrs, &final_dir.path, T_DIR, &opts.filters, opts);
    }
    attributes::keep_acls(&final_dir.path, T_DIR, &final_dir.attrs, opts);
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
        // Its contents are deletions like any other, counted and held to --max-delete; the
        // directory itself only makes room.
        if super::delete::empty_directory(r, target, rel) {
            return Ok(true);
        }
        eprintln!("xs-rs: could not make way for new {what}: {}", String::from_utf8_lossy(rel));
        r.partial_failure.store(true, Ordering::Relaxed);
        return Ok(false);
    }
    if existing.is_dir() {
        let empty = || fs::read_dir(target).is_ok_and(|mut items| items.next().is_none());
        if if r.opts.dry_run { empty() } else { fs::remove_dir(target).is_ok() } {
            return Ok(true);
        }
        let text = format!("cannot delete non-empty directory: {}", r.shown(rel));
        if r.speaks() {
            r.tell(rel, true, text)?;
        } else {
            r.notice(text);
        }
        eprintln!("xs-rs: could not make way for new {what}: {}", String::from_utf8_lossy(rel));
        r.partial_failure.store(true, Ordering::Relaxed);
        return Ok(false);
    }
    if what == "directory" {
        r.deleted.fetch_add(1, Ordering::Relaxed);
    }
    if !r.opts.dry_run {
        // As rsync: this name is not replaced, the rest go on.
        // A link or a special file is put in place as a transferred file is, so even what looks
        // like a backup is kept.
        let taken = if matches!(what, "regular file" | "directory") {
            crate::transfer::file::remove_or_keep(r.opts, target)
        } else {
            match crate::transfer::file::backup(r.opts, target, false) {
                Ok(false) => remove_any(target),
                kept => kept.map(|_| ()),
            }
        };
        if let Err(error) = taken {
            // The destination's own name, which a single file given another differs from.
            let own = target.file_name().map(|name| name.as_bytes()).unwrap_or_default();
            let rel = if rel.rsplit(|&byte| byte == b'/').next() == Some(own) { rel } else { own };
            let name = String::from_utf8_lossy(rel);
            eprintln!("xs-rs: delete_file: unlink({name}) failed: {}", crate::errors::describe(&error));
            eprintln!("xs-rs: could not make way for new {what}: {name}");
            r.partial_failure.store(true, Ordering::Relaxed);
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
        T_CHR | T_BLK => !opts.devices || !opts.acts_as_root(),
        _ => false,
    }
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

/// The mtime check for an up-to-date file: to the nanosecond under -c, which compared
/// contents and should leave the times exact (`same_time_exact`), otherwise to the second.
fn same_time(opts: &Options, before: &Stat, entry: &EntryMeta) -> bool {
    if opts.checksum {
        before.mtime() == entry.attrs.mtime && before.mtime_nsec() == entry.attrs.mtime_ns as i64
    } else {
        time_kept(opts, before, &entry.attrs)
    }
}

/// Compare sizes and timestamps, or check the file digest with `-c`.
fn up_to_date(opts: &Options, digest: FileDigest, before: &Stat, entry: &EntryMeta, target: &Path) -> bool {
    if before.len() as i64 != entry.size {
        return false;
    }
    if opts.checksum {
        return scan::file_sum(target, digest).is_ok_and(|sum| sum == entry.sum);
    }
    // --size-only wins over -I, as in rsync.
    opts.size_only || !opts.ignore_times && time_kept(opts, before, &entry.attrs)
}

/// Without -p, the mode for a directory this run has just made at `path`, and the one it has:
/// a default ACL above it stands for the umask, and set-group-ID is inherited, unless its own
/// mode shut this process out: then rsync sets that once it is filled.
fn made_dir_mode(path: &Path, source_mode: u32) -> (u32, u32) {
    let above = path.parent().filter(|above| !above.as_os_str().is_empty()).unwrap_or(Path::new("."));
    let has = fs::symlink_metadata(path).map_or(0, |made| made.mode() & 0o7777);
    let mode = source_mode & acls::new_perms(above);
    let inherited = if mode & 0o700 == 0o700 || ffi::is_root() { has & 0o2000 } else { 0 };
    (mode | inherited, has)
}

/// The final attributes of a directory that no DIR frame will describe: a mount point under
/// -x, or any directory without -r. Its mode as fs.cpp's `final_mode`, as for the others.
fn leaf_final(opts: &Options, path: &Path, attrs: &Attrs, before: Option<&Stat>) -> FinalDir {
    let mode = match (before, opts.perms) {
        (_, true) => attrs.mode & 0o7777,
        (Some(metadata), false) => metadata.mode() & 0o7777,
        (None, false) => made_dir_mode(path, attrs.mode).0,
    };
    let mut attrs = attrs.clone();
    attrs.mode = mode;
    let (uid, gid) = idmap::targets(opts, &attrs);
    let (mode_ok, time_ok, owner_ok) = match before {
        Some(metadata) => (
            metadata.mode() & 0o7777 == mode,
            time_kept(opts, metadata, &attrs),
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
) -> io::Result<()> {
    let children = {
        let mut table = r.table.lock().unwrap();
        // Its subdirectories are skipped in turn; nothing in it is needed, so no state is kept.
        save_child_rows(r, &mut table, id, &rel, &dest, None, &entries, |_| (false, false, None, true))?;
        track_dir(r, id, parent_plus1, child_count, false, false, Vec::new())?;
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
        || (opts.preserve_mtime(T_DIR) && !time_kept(opts, before, attrs))
        || (opts.perms && before.mode() & 0o7777 != attrs.mode & 0o7777)
        || (opts.owner && before.uid() != attrs.uid)
        || (opts.group && before.gid() != attrs.gid)
}

/// Change ownership only when a target id differs from what the entry already
/// has, as `tweak_attrs` does; a matching lchown still dirties the inode.
fn chown_changed(path: &Path, opts: &Options, attrs: &Attrs, nofollow: bool, before: Option<&Stat>) {
    let id_differs = match before {
        Some(metadata) => {
            (opts.owner && metadata.uid() != attrs.uid) || (opts.group && metadata.gid() != attrs.gid)
        }
        None => true,
    };
    if !id_differs {
        return;
    }
    let (uid, gid) = idmap::targets(opts, attrs);
    let needed = match before {
        Some(metadata) => {
            uid.is_some_and(|id| metadata.uid() != id) || gid.is_some_and(|id| metadata.gid() != id)
        }
        None => uid.is_some() || gid.is_some(),
    };
    if needed {
        idmap::chown_path(path, opts, attrs, nofollow);
    }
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
    pub(super) delta_requested: HashSet<u32>,
    pub(super) bases: HashMap<u32, Arc<delta::DeltaBasis>>,
    /// Where a file the destination lacks takes blocks from: an alternate directory, or `-y`.
    pub(super) bases_at: HashMap<u32, PathBuf>,
    /// The stat of the file such a file's blocks come from, whose mode it keeps without `-p`.
    pub(super) modes_from: HashMap<u32, Stat>,
    /// What an alternate directory has in place of what this one lacks, for the output.
    pub(super) compared: HashMap<u32, Stat>,
    /// `acls::new_perms` of this directory.
    pub(super) new_perms: u32,
    /// The directory, open while files it needs are still to come.
    pub(super) out: Option<Arc<DestDir>>,
    _charge: DirectoryCharge,
}

impl RecvDir {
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
    if id as usize > protocol::MAX_DIR_ID || ((parent_plus1 == 0) != (id == 0)) || (opts.inbox_name.is_some() && id as usize != seen.len()) {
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
        attrs.size = i64::try_from(d.var().map_err(decode_err)?).map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "protocol error: negative directory size"))?;
        attr_source = crate::charset::from_wire(opts, protocol::path_field(&mut d, protocol::MAX_PATH_BYTES)?.to_vec());
    }
    if features & feature::XATTRS != 0 {
        attrs.xattrs = xattr::get_xattrs(&mut d, features, streams)?;
    }
    if features & acls::NATIVE_ACL != 0 {
        attrs.acls = acls::get_acls(&mut d, T_DIR, opts)?;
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
            entry.attrs.xattrs = xattr::get_xattrs(&mut d, features, streams)?;
        }
        if features & acls::NATIVE_ACL != 0 {
            entry.attrs.acls = acls::get_acls(&mut d, entry.kind, opts)?;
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
                return bad(format!(
                    "rejecting unrequested file-list name: {}",
                    String::from_utf8_lossy(&path)
                ));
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

fn apply_xattrs(opts: &Options, entry: &EntryMeta, target: &Path) {
    if let Err(error) = xattr::apply(&entry.attrs.xattrs, target, entry.kind, &opts.filters, opts) {
        attributes::failed("failed to set extended attributes on", target, &error);
    }
}

fn apply_acls(opts: &Options, entry: &EntryMeta, target: &Path) {
    if let Err(error) = acls::apply(&entry.attrs.acls, target, entry.kind, entry.attrs.mode, opts) {
        attributes::failed("failed to set ACLs on", target, &error);
    }
}

/// `--fake-super`: record what `entry` is, on the file just made or found for it.
fn keep_fake(opts: &Options, target: &Path, entry: &EntryMeta, before: Option<&Stat>) {
    let mode = match before {
        Some(before) => wanted_perms(opts, entry.kind, before, entry.attrs.mode).unwrap_or(before.mode() & 0o7777),
        None if opts.perms => entry.attrs.mode,
        None => entry.attrs.mode & 0o777 & !ffi::current_umask(),
    };
    crate::fake_super::keep(target, entry.kind, mode, &entry.attrs, entry.rdev, opts);
}

/// `--info=skip`: why `--ignore-existing`, `--existing` or `-u` leaves an entry alone.
fn tell_skipped(
    r: &Receiving,
    existing: Option<&Stat>,
    entry: &EntryMeta,
    path: &[u8],
    same: impl FnOnce() -> bool,
) -> io::Result<()> {
    if !r.opts.info.shows(Topic::Skip, 1) {
        return Ok(());
    }
    let shown = r.shown(path);
    let text = match existing {
        None => format!("not creating new file \"{shown}\""),
        Some(_) if !r.opts.ignore_existing => format!("{shown} is newer"),
        Some(before) if r.opts.info.shows(Topic::Skip, 2) => {
            let how = if before.kind() != entry.kind {
                "type change"
            } else if !same() {
                "file change"
            } else if matches!(
                metadata_code(&Options { output_unchanged: false, ..r.opts.clone() }, entry.kind, before, entry),
                Kept::Same
            ) {
                "uptodate"
            } else {
                "attr change"
            };
            format!("{shown} exists ({how})")
        }
        Some(_) => format!("{shown} exists"),
    };
    r.tell(path, false, text)
}

/// Give an existing entry the permission bits this transfer wants for it, if they differ.
/// Give an entry that is up to date its owner before anything else, as rsync does: that takes
/// set-id bits off, and the mode, and what is reported, go by what is there afterwards.
/// `None` when nothing changed that matters.
fn owner_first(opts: &Options, target: &Path, before: &Stat, entry: &EntryMeta) -> Option<Stat> {
    if opts.dry_run || opts.fake_super {
        return None;
    }
    chown_changed(target, opts, &entry.attrs, false, Some(before));
    if before.mode() & 0o6000 == 0 {
        return None;
    }
    let mut after = Stat::from(&fs::symlink_metadata(target).ok()?);
    // Without -p the mode it had is the one to keep.
    if after.mode() != before.mode() && wanted_perms(opts, entry.kind, before, entry.attrs.mode).is_none() {
        attributes::chmod(target, before.mode() & 0o7777);
    }
    after.set_differs(before.differs());
    Some(after)
}

fn set_perms(opts: &Options, target: &Path, kind: u8, before: &Stat, source_mode: u32) {
    if let Some(mode) = wanted_perms(opts, kind, before, source_mode) {
        if mode != before.mode() & 0o7777 {
            attributes::chmod(target, mode);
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
        let mut stat = Stat::of(&path, &found, opts);
        if stat.kind() != entry.kind {
            continue;
        }
        let contents = match entry.kind {
            T_REG => up_to_date(opts, digest, &stat, entry, &path),
            T_LNK => crate::fake_super::read_link(&path).is_ok_and(|link| link.as_os_str().as_bytes() == target),
            T_CHR | T_BLK => stat.rdev() == entry.rdev,
            T_FIFO | T_SOCK => true,
            _ => false,
        };
        let (uid, gid) = idmap::targets(opts, &entry.attrs);
        let level = if !contents {
            Match::Basis
        } else {
            note_metadata(opts, &mut stat, &path, entry.kind, &entry.attrs, None);
            let same = wanted_perms(opts, entry.kind, &stat, entry.attrs.mode).is_none_or(|mode| mode == stat.mode() & 0o7777)
                && (!opts.preserve_mtime(entry.kind) || time_kept(opts, &stat, &entry.attrs))
                && !(opts.times && crtime_differs(opts, entry.kind, &stat, &entry.attrs))
                && uid.is_none_or(|id| id == stat.uid())
                && gid.is_none_or(|id| id == stat.gid())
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

/// Use an alternate entry with the source's contents for `target`: with every attribute too,
/// it is hard-linked there (`--link-dest`), or stands in for it, so a different file there
/// goes (`--compare-dest`, as rsync's); otherwise, and with `--copy-dest`, it is copied there
/// and given the source's attributes. `None` when that failed and the file is to be sent after
/// all; otherwise whether `target` changed.
/// `-H`: a name whose data came from an alternate directory holds it for the names linked to
/// it. One that --compare-dest left out holds nothing.
fn register_alternate(
    r: &Receiving,
    key: Option<&HardlinkKey>,
    found: &Alternate,
    mut member: HLinkMember,
    would_change: Option<OutputEvent>,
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
    // rsync keeps no regular file here, but does keep one that becomes a link to another name.
    // Which name of a group is the first is not known yet, so all are kept.
    if opts.alt_dest == 1 && found.level == Match::Everything && existing.is_some_and(|m| !m.is_dir() && (linked || !m.is_file()))
    {
        let _ = crate::transfer::file::keep(opts, target);
    }
    match opts.alt_dest {
        1 if found.level == Match::Everything => {
            crate::transfer::hardlink::publish_hardlink(&found.path, target).ok().map(|()| true)
        }
        2 if found.level == Match::Everything => {
            Some(existing.filter(|m| !m.is_dir()).is_some_and(|m| {
                // As rsync, which keeps no backup of a file here.
                if m.is_file() {
                    remove_any(target).is_ok()
                } else {
                    crate::transfer::file::remove_or_keep(opts, target).is_ok()
                }
            }))
        }
        _ if entry.kind != T_REG => None,
        _ => {
            let mut attrs = entry.attrs.clone();
            attrs.mode = match existing.filter(|m| !m.is_file() && !m.is_dir() && !opts.perms) {
                // As rsync, the mode of whatever was there.
                Some(there) => there.mode() & 0o7777,
                None => {
                    let open = acls::new_perms(target.parent().unwrap_or(Path::new(".")));
                    crate::transfer::file::file_mode(opts, entry.attrs.mode, existing, open)
                }
            };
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
    is_dir: bool,
    link_key: Option<&HardlinkKey>,
) -> io::Result<()> {
    let opts = r.opts;
    if found.level == Match::Everything && !opts.output_unchanged && (entry.kind != T_REG || opts.alt_dest != 3 || opts.times) {
        return r.unchanged(event_path, is_dir);
    }
    if found.level == Match::Everything && !opts.output_attrs && opts.info.shows(Topic::Name, 2) {
        r.unchanged(event_path, is_dir)?;
    }
    let mut code = b"c..........".to_vec();
    // Its mode is reported apart from its ACL here.
    let mut stat = found.stat;
    stat.set_differs(MetadataDiffers { access_acl: false, ..stat.differs() });
    if found.level == Match::Everything {
        code[0] = match opts.alt_dest {
            1 if !is_dir => b'h',
            2 if !is_dir => b'.',
            _ => b'c',
        };
        code[2..].fill(b' ');
    } else if let Kept::Item(changes) = metadata_code(&Options { output_attrs: true, ..opts.clone() }, entry.kind, &stat, entry) {
        code[2..].copy_from_slice(&changes[2..]);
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
    code[1] = kind_letter(entry.kind);
    let mut event = entry_event(&code, event_path, entry);
    event.target = if entry.kind == T_LNK { entry.link.clone() } else { Vec::new() };
    r.emit_or_defer(link_key, event_path, event)
}

/// Directory entries by name.
type Named<'l> = Vec<(&'l Vec<u8>, &'l Stat)>;

fn sorted<'l>(files: impl Iterator<Item = (&'l Vec<u8>, &'l Stat)>) -> Named<'l> {
    let mut files: Vec<_> = files.collect();
    files.sort_by_key(|&(name, _)| name);
    files
}

/// rsync's `fuzzy_distance`: the edits between two names, each weighing 65536 and the bytes
/// it touches; past `limit` only that it is.
fn name_distance(a: &[u8], b: &[u8], limit: u32) -> u32 {
    const UNIT: u32 = 1 << 16;
    if a.len().abs_diff(b.len()) as u32 * UNIT > limit {
        return 0xffff * UNIT + 1;
    }
    if a.is_empty() || b.is_empty() {
        let rest = if a.is_empty() { b } else { a };
        return rest.len() as u32 * UNIT + rest.iter().map(|&byte| u32::from(byte)).sum::<u32>();
    }
    let mut row: Vec<u32> = (1..=b.len() as u32).map(|column| column * UNIT).collect();
    for (line, &x) in a.iter().enumerate() {
        let mut diagonal = line as u32 * UNIT;
        let mut above = diagonal + UNIT;
        for (cell, &y) in row.iter_mut().zip(b) {
            let left = *cell;
            let change = if x == y { 0 } else { UNIT + u32::from(x.abs_diff(y)) };
            above = (diagonal + change).min(left + UNIT + u32::from(x)).min(above + UNIT + u32::from(y));
            *cell = above;
            diagonal = left;
        }
    }
    row[b.len() - 1]
}

/// `-y`: the regular file, in the destination directory or with `-yy` an alternate one, to
/// take blocks from for a new one: one of the same size and time, or the nearest by name, its
/// suffix counting most (rsync's `find_fuzzy`).
fn fuzzy_basis(opts: &Options, places: &[(PathBuf, Named<'_>)], entry: &EntryMeta) -> Option<(PathBuf, Stat)> {
    let suffix = |name: &[u8]| -> Vec<u8> {
        // As rsync's find_filename_suffix: the last part after a dot, past `~`, `.bak`, `.old`,
        // `.orig` and a numeric one; none for a dot file.
        let mut end = name.len();
        let body = usize::from(name.first() == Some(&b'.'));
        while let Some(dot) = name[..end].iter().rposition(|&byte| byte == b'.').filter(|&dot| dot > body) {
            let part = &name[dot + 1..end];
            if part.is_empty() || matches!(part, b"bak" | b"old" | b"orig" | b"~1~") || part.iter().all(u8::is_ascii_digit) {
                end = dot;
                continue;
            }
            return name[dot..end].to_vec();
        }
        Vec::new()
    };
    let candidates = || {
        places
            .iter()
            .flat_map(|(dir, files)| files.iter().map(move |&(name, stat)| (dir, name, stat)))
            .filter(|(_, _, stat)| stat.is_file() && stat.len() > 0)
    };
    let chosen = |(dir, name, stat): (&PathBuf, &Vec<u8>, &Stat)| (dir.join(OsStr::from_bytes(name)), *stat);
    if let Some(found) = candidates().find(|(_, _, stat)| stat.len() as i64 == entry.size && time_kept(opts, stat, &entry.attrs))
    {
        return Some(chosen(found));
    }
    let wanted = suffix(&entry.name);
    let mut lowest = 25 << 16;
    let mut nearest = None;
    for found in candidates() {
        let far = name_distance(found.1, &entry.name, lowest)
            .saturating_add(name_distance(&suffix(found.1), &wanted, 0xffff_0000).saturating_mul(10));
        // The last of equals.
        if far <= lowest {
            lowest = far;
            nearest = Some(found);
        }
    }
    nearest.map(chosen)
}

/// The output's line for a directory. One made here that an alternate directory has too is
/// compared with that one, as rsync's is.
#[allow(clippy::too_many_arguments)]
fn report_directory(
    r: &Receiving,
    rel: &[u8],
    known_as: &[u8],
    source: &[u8],
    attrs: &Attrs,
    before: Option<&Stat>,
    created: bool,
) -> io::Result<()> {
    if created && r.opts.alt_dest != 0 {
        let alternate = r.opts.alternates().iter().find_map(|dir| {
            let path = dir.join(OsStr::from_bytes(known_as));
            let found = if known_as.is_empty() { fs::metadata(&path) } else { fs::symlink_metadata(&path) };
            found.ok().filter(|m| m.is_dir()).map(|m| Stat::of(&path, &m, r.opts))
        });
        if let Some(stat) = alternate {
            // Here rsync compares the times whatever -O says.
            let shown = Options { omit_dir_times: false, ..r.opts.clone() };
            return match directory_event(&shown, rel, source, attrs, Some(&stat), false) {
                Some(mut event) => {
                    event.code[0] = b'c';
                    r.emit(event)
                }
                None => r.unchanged(rel, true),
            };
        }
    }
    match directory_event(r.opts, rel, source, attrs, before, created) {
        Some(event) => r.emit(event),
        None => Ok(()),
    }
}

/// The destination, if it is there.
pub(super) fn look_at_destination(path: &Path) -> io::Result<Option<fs::Metadata>> {
    match fs::metadata(path) {
        Ok(found) => Ok(Some(found)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => {
            let text = format!("{CANNOT_STAT}\"{}\": {}", path.display(), crate::errors::describe(&error));
            Err(io::Error::new(error.kind(), text))
        }
    }
}

/// How many directories `--mkpath` is about to make for `path`.
fn missing_directories(path: &Path) -> usize {
    path.ancestors().filter(|part| !part.as_os_str().is_empty()).take_while(|part| fs::metadata(part).is_err()).count()
}

/// The directory a single entry's new name goes in: made with `--mkpath`, else it must be there.
fn ready_parent(r: &Receiving, parent: &Path) -> io::Result<()> {
    if r.opts.mkpath {
        let missing = missing_directories(parent);
        if !r.opts.dry_run {
            fs::create_dir_all(parent).map_err(|error| write_error(parent, error))?;
        }
        if missing > 0 && r.opts.announce_created {
            r.notice(made_path(missing, parent));
        }
        return Ok(());
    }
    let found =
        fs::metadata(parent).and_then(|entry| if entry.is_dir() { Ok(()) } else { Err(io::ErrorKind::NotADirectory.into()) });
    found.map_err(|error| {
        let text = format!("{CHANGE_DIR_FAILED}\"{}\" failed: {}", parent.display(), crate::errors::describe(&error));
        io::Error::new(error.kind(), text)
    })
}

fn made_path(count: usize, path: &Path) -> String {
    let shown = path.as_os_str().as_bytes();
    let end = shown.iter().rposition(|&byte| byte != b'/').map_or(1.min(shown.len()), |last| last + 1);
    let noun = if count == 1 { "directory" } else { "directories" };
    format!("created {count} {noun} for {}", String::from_utf8_lossy(&shown[..end]))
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
    let mut made_before = false;
    let (dir_path, rename_to, apply_attrs, before, created, metadata) = if parent_plus1 == 0 {
        if !rel.is_empty() || id != 0 {
            return bad("protocol error: nonempty root path");
        }
        // Every source was skipped, or could not be read: rsync does not touch the
        // destination, or ask what it is; except that a server makes one named with a slash.
        let trailing = dest_arg.as_os_str().as_bytes().ends_with(b"/");
        // With -m, though, what it left out counts: several entries make the destination.
        let made = dest_arg.is_dir() || (flags & protocol::DF_SINGLE != 0 && !trailing);
        let nothing = entries.is_empty() || (pruned_count == entries.len() && made);
        if nothing
            && flags & protocol::DF_ATTRS == 0
            && !(trailing && (opts.am_server || opts.local_run) && fs::metadata(dest_arg).is_err())
        {
            return skip_listing(r, id, parent_plus1, rel, dest_arg.to_path_buf(), entries, child_count, pruned_count);
        }
        let exists = look_at_destination(dest_arg)?;
        let is_dir = exists.as_ref().map(|m| m.is_dir()).unwrap_or(false);
        // A directory with nothing in it to send is one entry, whose name the destination may
        // be: rsync makes it as it makes any entry.
        let lone = entries.is_empty() && flags & protocol::DF_ATTRS != 0 && exists.is_none() && !trailing;
        if lone {
            let parent = dest_arg.parent().filter(|parent| !parent.as_os_str().is_empty()).unwrap_or(Path::new("."));
            ready_parent(r, parent)?;
            if let Some(beside) = &opts.beside {
                beside.renamed.store(true, Ordering::Relaxed);
            }
        }
        let single = flags & protocol::DF_SINGLE != 0;
        // Not made: by the rules of an entry, or because this only looks.
        if lone && opts.ignore_existing && fs::symlink_metadata(dest_arg).is_ok() {
            // A link that leads nowhere is there too.
            return skip_listing(r, id, parent_plus1, rel, dest_arg.to_path_buf(), entries, child_count, pruned_count);
        }
        let phantom = opts.existing && exists.is_none() && (lone || (opts.dry_run && !(single && !trailing)));
        if phantom {
            if opts.info.shows(Topic::Skip, 1) && flags & protocol::DF_ATTRS != 0 {
                let name = if lone { dest_arg.file_name().unwrap_or_default().as_bytes() } else { b"." };
                r.tell(b"", true, format!("not creating new directory \"{}\"", r.shown(name)))?;
            }
            if lone || !opts.recursive {
                return skip_listing(r, id, parent_plus1, rel, dest_arg.to_path_buf(), entries, child_count, pruned_count);
            }
        }
        if exists.is_some()
            && !is_dir
            && flags & protocol::DF_SINGLE != 0
            && entries.first().is_some_and(|entry| entry.kind == T_DIR)
        {
            return bad(NOT_A_NAME_FOR_ONE);
        }
        if flags & protocol::DF_SINGLE != 0 && !trailing && !is_dir {
            let parent = dest_arg.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
            let name = dest_arg.file_name().map(|n| n.as_bytes().to_vec()).unwrap_or_default();
            if name.is_empty() {
                return bad("protocol error: bad single-file destination");
            }
            ready_parent(r, parent)?;
            if let Some(beside) = &opts.beside {
                beside.renamed.store(true, Ordering::Relaxed);
            }
            (parent.to_path_buf(), Some(name), false, None, false, None)
        } else {
            let created = if let Some(metadata) = &exists {
                if !metadata.is_dir() {
                    return bad(format!("{NOT_A_DIRECTORY} when copying more than 1 file"));
                }
                false
            } else {
                let mkpath = opts.mkpath && !lone;
                let missing = if mkpath { missing_directories(dest_arg) } else { 0 };
                if !opts.dry_run {
                    if lone && fs::symlink_metadata(dest_arg).is_ok_and(|m| m.is_symlink()) {
                        // One that leads nowhere is replaced, as any entry's name would be.
                        fs::remove_file(dest_arg)?;
                    }
                    let made = if mkpath { fs::create_dir_all(dest_arg) } else { fs::create_dir(dest_arg) };
                    if let Err(error) = made {
                        if error.kind() != io::ErrorKind::AlreadyExists || !dest_arg.is_dir() {
                            return Err(write_error(dest_arg, error));
                        }
                    }
                }
                r.created_dirs.fetch_add(u64::from(!phantom) as _, Ordering::Relaxed);
                if phantom {
                    // Nothing to announce.
                } else if opts.announce_created && mkpath {
                    r.notice(made_path(missing, dest_arg));
                } else if opts.announce_created && !lone {
                    // As rsync: the destination as given, without trailing slashes.
                    let shown = dest_arg.as_os_str().as_bytes();
                    let end = shown.iter().rposition(|&byte| byte != b'/').map_or(1.min(shown.len()), |last| last + 1);
                    r.notice(format!("created directory {}", String::from_utf8_lossy(&shown[..end])));
                }
                true
            };
            let mut before = exists.as_ref().map(|m| Stat::of(dest_arg, m, opts));
            if let (Some(metadata), true, false) = (&before, flags & protocol::DF_ATTRS != 0, opts.dry_run) {
                working_changed = set_dir_working_mode_with(dest_arg, metadata);
            }
            if created && opts.mkpath && !lone && !opts.dry_run {
                // rsync makes the path first, and then finds the directory there.
                before = fs::metadata(dest_arg).ok().map(|m| Stat::from(&m));
                made_before = true;
            }
            (dest_arg.to_path_buf(), None, flags & protocol::DF_ATTRS != 0 && !phantom, before, created && !phantom, exists)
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
            return skip_listing(r, id, parent_plus1, rel, path, entries, child_count, pruned_count);
        }
        // --dest-index: the parent's listing may be the index's, from before this
        // directory's own contents last changed. Its identity decides whether its index holds.
        let (before, metadata) = match &r.index {
            Some(_) if !created => {
                let metadata = fs::symlink_metadata(&path).ok().filter(|m| m.is_dir());
                (metadata.as_ref().map(Stat::from), metadata)
            }
            _ => (before, None),
        };
        let mut created = created;
        let mut before = before;
        if deferred {
            // The parent left this directory to be made now, just before its own files are
            // asked for. Something else may have made it meanwhile.
            let made = match make_dir(&path, mode) {
                Err(error) if attributes::one_name(&error) => {
                    attributes::call_failed("recv_generator: mkdir", &path, &error);
                    crate::progress::eprint("*** Skipping any contents from this failed directory ***");
                    return skip_listing(r, id, parent_plus1, rel, path, entries, child_count, pruned_count);
                }
                made => made?,
            };
            if made {
                r.created_dirs.fetch_add(1, Ordering::Relaxed);
            } else {
                created = false;
                before = fs::symlink_metadata(&path).ok().map(|m| Stat::from(&m)).filter(|m| m.is_dir());
            }
        } else if let Some(metadata) = &before {
            if !opts.dry_run {
                working_changed = set_dir_working_mode_with(&path, metadata);
            }
        } else if opts.dry_run {
            // Not a directory at the destination yet: it would be made, empty.
            created = true;
        } else if !created {
            remove_any(&path)?;
            if make_dir(&path, mode)? {
                r.created_dirs.fetch_add(1, Ordering::Relaxed);
            }
        }
        if implied && created && !opts.dry_run {
            // Made with rsync's defaults, not the working mode a described one gets.
            attributes::chmod(&path, 0o777 & !ffi::current_umask());
        }
        (path, None, !implied, before, created, metadata)
    };
    let mut before = before;
    if let (0, Some(stat)) = (parent_plus1, before.as_mut()) {
        note_metadata(opts, stat, &dir_path, T_DIR, &attrs, None);
    }
    // Without -p, a new one that is opened up to be filled loses what it inherited.
    let shut = created && attrs.mode & 0o700 != 0o700 && !ffi::is_root();
    if (opts.perms || shut) && apply_attrs && !opts.dry_run && !opts.fake_super {
        // Set-group-ID decides the group of what is made in here: it is the source's from the
        // start, as rsync's is, and not what the directory above handed down.
        let wanted = if opts.perms { attrs.mode & 0o2000 } else { 0 };
        let has = before.as_ref().map(Stat::mode).or_else(|| fs::symlink_metadata(&dir_path).ok().map(|made| made.mode()));
        if let Some(has) = has.filter(|has| (has ^ wanted) & 0o2000 != 0) {
            attributes::chmod(&dir_path, has & 0o5777 | 0o700 | wanted);
            working_changed |= before.is_some();
        }
    }
    let mut dir_modified = created;
    // A directory made just now is empty: nothing to list (`if (!w.created)`, fs.cpp).
    let (listing, listed_key) = match (&r.index, created) {
        (_, true) => (Default::default(), None),
        (Some(index), false) if rename_to.is_none() => index.listing(&rel, &dir_path, metadata.as_ref()),
        _ => (destination_listing(&dir_path, opts), None),
    };
    if parent_plus1 == 0 && flags & protocol::DF_ATTRS != 0 {
        r.root_sent.store(true, Ordering::Relaxed);
    }
    if opts.del && opts.filters.is_local() && rename_to.is_none() {
        // Before this directory's own files, or those of the ones above, are written.
        super::delete::filters_first_in(r, &dir_path, &rel);
    }
    // --delete: what the destination has here and the source does not, unless this
    // directory is only partly listed or is a single file's.
    let note_deletions = || -> io::Result<bool> {
        if !opts.del || flags & protocol::DF_NODELETE != 0 || rename_to.is_some() || listing.is_empty() {
            return Ok(false);
        }
        let names: HashSet<&[u8]> =
            entries.iter().enumerate().filter(|(index, _)| !is_pruned(*index)).map(|(_, entry)| entry.name.as_slice()).collect();
        let filters = super::delete::filters_first_in(r, &dir_path, &rel);
        let listed = listing.iter().map(|(name, stat)| (name, stat.kind()));
        super::delete::note_extras(r, &dir_path, &rel, &names, listed, &filters)
    };
    // By rsync's --delete-before they are gone by now, and the directory's time is theirs.
    let early_deletions = opts.del && opts.delete_before;
    let mut extras = early_deletions && note_deletions()?;
    if extras {
        dir_modified = true;
        if !opts.dry_run && opts.max_delete != 0 {
            before.iter_mut().for_each(Stat::touched);
        }
    }
    // A root sent without attributes (`-R`, several sources) is the destination itself, not
    // something transferred: nothing to report, as rsync reports nothing.
    if rename_to.is_none() && apply_attrs {
        let source = if attr_source.is_empty() { dir_path.as_os_str().as_bytes() } else { &attr_source };
        // An alternate directory is asked for the name the entry has here.
        let beside = opts.beside.as_ref().is_some_and(|beside| beside.renamed.load(Ordering::Relaxed));
        let known_as =
            if parent_plus1 == 0 && beside { dir_path.file_name().map_or(&b""[..], |name| name.as_bytes()) } else { &rel };
        report_directory(r, &rel, known_as, source, &attrs, before.as_ref(), created && !made_before)?;
    }

    let mut need = Vec::new();
    // --remove-source-files: entries in place without data (up to date, made here).
    let mut placed = Vec::new();
    let mut existing_entries = Vec::with_capacity(entries.len());
    let mut dir_created = vec![false; entries.len()];
    let mut dir_deferred = vec![false; entries.len()];
    let mut skipped = vec![false; entries.len()];
    // Inodes whose attributes this pass changed: another name for one is looked at afresh,
    // so a hard link fixed through its first name is not reported again under the next.
    let mut touched = HashSet::new();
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
                        && xattr::differs(&entry.attrs.xattrs, &dir_path.join(OsStr::from_bytes(name)), entry.kind, &opts.filters, opts)
                })
            })
            .collect()
    };
    let mut recheck_mtime = false;
    // --link-dest and its kin: what an alternate directory has of a file this one lacks.
    let mut alternates: HashMap<u32, Alternate> = HashMap::new();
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
        let name = rename_to.clone().unwrap_or_else(|| entry.name.clone());
        let target = dir_path.join(OsStr::from_bytes(&name));
        // The destination's own name for it, which the messages about leaving it alone use.
        let shown_path = if rename_to.is_some() { name.clone() } else { scan::join_rel(&rel, &name) };
        let mut before = listing.get(&name).cloned();
        if before.as_ref().is_some_and(|m| touched.contains(&(m.dev(), m.ino()))) {
            before = fs::symlink_metadata(&target).ok().map(|m| Stat::from(&m));
        }
        // -K: a symlink to a directory stands for the directory the sender has, and what is
        // sent into it is written where it points.
        let implied = entry.kind == T_DIR && entry.rdev == protocol::IMPLIED_DIR;
        if (opts.keep_dirlinks || implied) && entry.kind == T_DIR && before.as_ref().is_some_and(|m| m.is_symlink()) {
            // Not where --delete, which rsync has done by now, takes away what it leads to.
            let doomed = opts.del && !opts.delete_after && !opts.delete_delay && flags & protocol::DF_NODELETE == 0 && {
                let to = fs::canonicalize(&target).ok().zip(fs::canonicalize(&dir_path).ok());
                let inside =
                    to.as_ref().and_then(|(to, dir)| to.strip_prefix(dir).ok()).and_then(|rest| rest.components().next());
                inside.is_some_and(|first| {
                    let name = first.as_os_str().as_bytes();
                    let rules = super::delete::filters_first_in(r, &dir_path, &rel);
                    !entries.iter().any(|entry| entry.name == name)
                        && !rules.protected(&scan::join_rel(&rel, name), true, opts.delete_excluded, false)
                })
            };
            if let Some(referent) = fs::metadata(&target).ok().filter(|m| m.is_dir() && !doomed) {
                before = Some(Stat::from(&referent));
            }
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
            if if existing.is_some() { opts.ignore_existing } else { opts.existing } {
                tell_skipped(r, existing, entry, &shown_path, || false)?;
                existing_entries.push(before);
                continue;
            }
            if opts.info.shows(Topic::Nonreg, 1) && r.speaks() {
                r.tell(&event_path, false, format!("skipping non-regular file \"{}\"", r.shown(&event_path)))?;
                existing_entries.push(before);
                continue;
            }
            let charge = r.directory_budget.reserve(std::mem::size_of::<Vec<u8>>() * 2 + event_path.capacity())?;
            r.skipped.lock().unwrap().push((event_path, charge));
            existing_entries.push(before);
            continue;
        }
        match entry.kind {
            T_DIR if entry.rdev == protocol::UNNAMED_DIR => {
                skipped[index] = true;
                existing_entries.push(before);
                continue;
            }
            T_DIR => {
                let keep = existing.map(|m| m.is_dir()).unwrap_or(false);
                // --existing makes no directory; --ignore-existing replaces nothing with one.
                if !keep && (if existing.is_some() { opts.ignore_existing } else { opts.existing }) {
                    if existing.is_some() {
                        tell_skipped(r, existing, entry, &shown_path, || false)?;
                    } else if opts.info.shows(Topic::Skip, 1) {
                        r.tell(&event_path, true, format!("not creating new directory \"{}\"", r.shown(&shown_path)))?;
                    }
                    skipped[index] = true;
                    existing_entries.push(before);
                    continue;
                }
                // No DIR frame follows for a mount point under -x, or any directory without -r:
                // its attributes are finished here.
                let leaf = entry.rdev == 1 || (!opts.recursive && !entry.selected);
                let made = if !keep {
                    dir_modified = true;
                    if let Some(m) = existing {
                        if !make_way(r, &target, m, "directory", &event_path)? {
                            skipped[index] = true;
                            existing_entries.push(before);
                            continue;
                        }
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
                            Err(error) if attributes::one_name(&error) => {
                                attributes::call_failed("recv_generator: mkdir", &target, &error);
                                skipped[index] = true;
                                existing_entries.push(before);
                                continue;
                            }
                            made => made?,
                        };
                        if made {
                            r.created_dirs.fetch_add(1, Ordering::Relaxed);
                        }
                        made
                    }
                } else {
                    // Opened up to work in, unless nothing is to go in it.
                    if let (Some(metadata), false) = (existing, opts.dry_run || leaf) {
                        set_dir_working_mode_with(&target, metadata);
                    }
                    false
                };
                dir_created[index] = made;
                if leaf && !implied {
                    report_directory(
                        r,
                        &event_path,
                        &shown_path,
                        &entry.output_source,
                        &entry.attrs,
                        existing.filter(|_| keep),
                        !keep,
                    )?;
                }
                if leaf && !opts.dry_run {
                    finals.push(charge_final(r, leaf_final(opts, &target, &entry.attrs, existing.filter(|_| keep)))?);
                }
            }
            T_REG => {
                let left_alone = if existing.is_some() { opts.ignore_existing } else { opts.existing };
                if !left_alone && opts.skips_file_size(entry.size) {
                    if opts.info.shows(Topic::Skip, 1) {
                        let why =
                            if opts.max_size > 0 && entry.size > opts.max_size { "over max-size" } else { "under min-size" };
                        r.tell(&event_path, false, format!("{} is {why}", r.shown(&event_path)))?;
                    }
                    existing_entries.push(before);
                    continue;
                }
                let skip = match existing {
                    None => opts.existing,
                    Some(m) => {
                        opts.ignore_existing
                            || (opts.update
                                && m.is_file()
                                && entry.attrs.mtime.saturating_sub(m.mtime()) < opts.modify_window)
                    }
                };
                if skip {
                    let same = || existing.filter(|m| m.is_file()).is_some_and(|m| up_to_date(opts, digest, m, entry, &target));
                    tell_skipped(r, existing, entry, &shown_path, same)?;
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
                let owned = existing.filter(|_| same).and_then(|m| owner_first(opts, &target, m, entry));
                let existing = owned.as_ref().or(existing);
                if same {
                    if !opts.dry_run {
                        crate::transfer::file::drop_partial(opts, &target);
                    }
                    if let (Some(metadata), false) = (existing, opts.dry_run) {
                        if opts.fake_super {
                            keep_fake(opts, &target, entry, Some(metadata));
                        } else {
                            set_perms(opts, &target, T_REG, metadata, entry.attrs.mode);
                        }
                        let mtime = (opts.times && !same_time(opts, metadata, entry))
                            .then_some((entry.attrs.mtime, entry.attrs.mtime_ns as i64));
                        let atime = atime_differs(opts, T_REG, metadata, &entry.attrs).then_some(entry.attrs.atime);
                        if mtime.is_some() || atime.is_some() {
                            attributes::set_times(&target, atime, mtime, false);
                        }
                        attributes::keep_crtime(&target, T_REG, &entry.attrs, opts);
                    }
                    if opts.xattrs != 0 && !opts.dry_run && existing.is_some_and(|m| m.differs().xattr) {
                        apply_xattrs(opts, entry, &target);
                    }
                    if opts.keeps_acls() && !opts.dry_run {
                        apply_acls(opts, entry, &target);
                    }
                    if let Some(key) = link_key.clone() {
                        r.hardlinks.lock().unwrap().register_ready(key, hardlink_member(entry, &event_path, &target, existing))?;
                    }
                    placed.push(index as u32);
                    if let Some(before) = existing {
                        match metadata_code(opts, T_REG, before, entry) {
                            Kept::Item(code) => {
                                touched.insert((before.dev(), before.ino()));
                                let event = entry_event(&code, &event_path, entry);
                                r.emit_or_defer(link_key.as_ref(), &event_path, event)?;
                            }
                            // Under -c its time is set to the nanosecond, which counts.
                            Kept::Same if !opts.times || same_time(opts, before, entry) => r.unchanged(&event_path, false)?,
                            Kept::Same if opts.info.shows(Topic::Name, 2) => r.tell(&event_path, false, r.shown(&event_path))?,
                            Kept::Same => {}
                            Kept::Changed => {
                                touched.insert((before.dev(), before.ino()));
                            }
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
                    let changes = existing
                        .filter(|m| link_key.is_some() && m.is_file())
                        .map(|m| entry_event(&transferred_code(opts, Some(m), entry), &event_path, entry));
                    let member = hardlink_member(entry, &event_path, &target, existing);
                    register_alternate(r, link_key.as_ref(), found, member, changes)?;
                    report_alternate(r, found, entry, &event_path, false, link_key.as_ref())?;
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
                    if let Some(m) = existing.filter(|m| !m.is_file() && !into_device) {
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
                    if opts.info.shows(Topic::Symsafe, 1) {
                        let text = format!("ignoring unsafe symlink \"{}\" -> \"{}\"", r.shown(&event_path), r.shown(value));
                        r.tell(&event_path, false, text)?;
                    }
                    existing_entries.push(before);
                    continue;
                }
                if existing.is_some_and(|_| opts.ignore_existing) {
                    let same = || fs::read_link(&target).is_ok_and(|link| link.as_os_str().as_bytes() == value);
                    tell_skipped(r, existing, entry, &shown_path, same)?;
                    existing_entries.push(before);
                    continue;
                }
                let same = existing
                    .filter(|m| {
                        m.is_symlink() && !(opts.fake_super && !crate::fake_super::REAL_LINKS && fs::read_link(&target).is_ok())
                    })
                    .and_then(|_| crate::fake_super::read_link(&target).ok())
                    .map(|p| p.as_os_str().as_bytes() == value)
                    .unwrap_or(false);
                if !same && existing.is_none() && opts.existing {
                    tell_skipped(r, existing, entry, &shown_path, || false)?;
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
                        register_alternate(
                            r,
                            link_key.as_ref(),
                            found,
                            hardlink_member(entry, &event_path, &target, existing),
                            None,
                        )?;
                        report_alternate(r, found, entry, &event_path, false, link_key.as_ref())?;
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
                        let made = if opts.fake_super {
                            crate::fake_super::make_link(&target, value)
                        } else {
                            std::os::unix::fs::symlink(OsStr::from_bytes(value), &target)
                        };
                        if let Err(error) = made {
                            if !attributes::one_name(&error) {
                                return Err(error);
                            }
                            attributes::call_failed("symlink", &target, &error);
                            existing_entries.push(before);
                            continue;
                        }
                    }
                    r.created_links.fetch_add(1, Ordering::Relaxed);
                    if let Some(found) = &found {
                        report_alternate(r, found, entry, &event_path, false, link_key.as_ref())?;
                    } else {
                        let code = link_code(opts, existing, entry);
                        let mut event = entry_event(&code, &event_path, entry);
                        event.target = entry.link.clone();
                        r.emit_or_defer(link_key.as_ref(), &event_path, event)?;
                    }
                } else if let Some(before) = existing {
                    match metadata_code(opts, T_LNK, before, entry) {
                        Kept::Item(code) => {
                            let mut event = entry_event(&code, &event_path, entry);
                            event.target = entry.link.clone();
                            r.emit_or_defer(link_key.as_ref(), &event_path, event)?;
                        }
                        Kept::Same => r.unchanged(&event_path, false)?,
                        Kept::Changed => {}
                    }
                }
                if opts.dry_run {
                    existing_entries.push(before);
                    continue;
                }
                if opts.preserve_mtime(T_LNK) {
                    let need = match (same, existing) {
                        (true, Some(metadata)) => !time_kept(opts, metadata, &entry.attrs),
                        _ => true,
                    };
                    if need {
                        attributes::set_times(&target, None, Some((entry.attrs.mtime, entry.attrs.mtime_ns as i64)), true);
                    }
                }
                attributes::keep_crtime(&target, T_LNK, &entry.attrs, opts);
                if opts.fake_super {
                    keep_fake(opts, &target, entry, existing.filter(|m| !m.is_dir()));
                } else {
                    if ffi::LINK_MODES && (opts.perms || !same) {
                        // As a file's: without -p it has the mode of what was there.
                        let before = existing.filter(|m| !m.is_dir() && !opts.perms).map(|m| m.mode() & 0o7777);
                        let mode = match (opts.perms, before) {
                            (true, _) => entry.attrs.mode & 0o7777,
                            (false, Some(own)) => own,
                            (false, None) => entry.attrs.mode & acls::new_perms(&dir_path),
                        };
                        attributes::chmod_link(&target, mode);
                    }
                    chown_changed(&target, opts, &entry.attrs, true, if same { existing } else { None });
                }
                if opts.xattrs != 0 {
                    apply_xattrs(opts, entry, &target);
                }
                placed.push(index as u32);
            }
            // A device gets here only as root with --devices (`skips_type`).
            T_FIFO | T_SOCK | T_CHR | T_BLK => {
                let device = matches!(entry.kind, T_CHR | T_BLK);
                let same = existing.is_some_and(|m| m.kind() == entry.kind && (!device || m.rdev() == entry.rdev));
                if if existing.is_some() { opts.ignore_existing } else { opts.existing } {
                    tell_skipped(r, existing, entry, &shown_path, || same)?;
                    existing_entries.push(before);
                    continue;
                }
                let found = (existing.is_none() && opts.alt_dest != 0)
                    .then(|| alternate(opts, digest, &rel, &name, entry, b""))
                    .flatten();
                if let Some(found) = found.as_ref().filter(|found| opts.alt_dest != 3 && found.level == Match::Everything) {
                    if let Some(changed) = use_alternate(opts, found, &target, existing, entry, link_key.is_some()) {
                        dir_modified |= changed;
                        register_alternate(
                            r,
                            link_key.as_ref(),
                            found,
                            hardlink_member(entry, &event_path, &target, existing),
                            None,
                        )?;
                        report_alternate(r, found, entry, &event_path, false, link_key.as_ref())?;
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
                let owned = existing.filter(|_| same).and_then(|m| owner_first(opts, &target, m, entry));
                let existing = owned.as_ref().or(existing);
                if !same {
                    dir_modified = true;
                    if !opts.dry_run {
                        // Without -p it has the mode of what it replaces.
                        let replaced = existing.filter(|m| !m.is_dir() && !opts.perms).map(|m| m.mode() & 0o7777);
                        let mode = replaced.unwrap_or(entry.attrs.mode);
                        let made = if opts.fake_super {
                            crate::fake_super::make(&target, b"")
                        } else if entry.kind == T_FIFO {
                            ffi::make_fifo(&target, mode)
                        } else {
                            ffi::make_node(&target, entry.kind, mode, entry.rdev)
                        };
                        if let (Some(mode), Ok(()), false) = (replaced, &made, opts.fake_super) {
                            attributes::chmod(&target, mode);
                        }
                        // As rsync: this name fails (a device needs real root), the rest go on.
                        if let Err(error) = made {
                            eprintln!("xs-rs: mknod \"{}\" failed: {}", target.display(), crate::errors::describe(&error));
                            r.partial_failure.store(true, Ordering::Relaxed);
                            existing_entries.push(before);
                            continue;
                        }
                    }
                    if let Some(found) = &found {
                        report_alternate(r, found, entry, &event_path, false, link_key.as_ref())?;
                    } else {
                        let code = if device { b"cD+++++++++" } else { b"cS+++++++++" };
                        let event = entry_event(code, &event_path, entry);
                        r.emit_or_defer(link_key.as_ref(), &event_path, event)?;
                    }
                } else if let Some(before) = existing {
                    match metadata_code(opts, entry.kind, before, entry) {
                        Kept::Item(code) => {
                            touched.insert((before.dev(), before.ino()));
                            let event = entry_event(&code, &event_path, entry);
                            r.emit_or_defer(link_key.as_ref(), &event_path, event)?;
                        }
                        Kept::Same => r.unchanged(&event_path, false)?,
                        Kept::Changed => {}
                    }
                }
                if opts.dry_run {
                    existing_entries.push(before);
                    continue;
                }
                if opts.fake_super {
                    keep_fake(opts, &target, entry, if same { existing } else { None });
                } else if let (true, Some(metadata)) = (same, existing) {
                    set_perms(opts, &target, entry.kind, metadata, entry.attrs.mode);
                }
                let (mtime_needed, atime_needed) = match (same, existing) {
                    (true, Some(metadata)) => {
                        (!time_kept(opts, metadata, &entry.attrs), atime_differs(opts, entry.kind, metadata, &entry.attrs))
                    }
                    _ => (true, opts.atimes > 0),
                };
                let mtime = (opts.times && mtime_needed).then_some((entry.attrs.mtime, entry.attrs.mtime_ns as i64));
                let atime = atime_needed.then_some(entry.attrs.atime);
                if mtime.is_some() || atime.is_some() {
                    attributes::set_times(&target, atime, mtime, false);
                }
                attributes::keep_crtime(&target, entry.kind, &entry.attrs, opts);
                if !opts.fake_super {
                    chown_changed(&target, opts, &entry.attrs, false, if same { existing } else { None });
                    if !same && opts.perms && entry.attrs.mode & (ffi::current_umask() | 0o7000) != 0 {
                        attributes::chmod(&target, entry.attrs.mode & 0o7777);
                    }
                }
                if opts.xattrs != 0 && (!same || existing.is_some_and(|m| m.differs().xattr)) {
                    apply_xattrs(opts, entry, &target);
                }
                if opts.keeps_acls() {
                    apply_acls(opts, entry, &target);
                }
                placed.push(index as u32);
            }
            // --delete-missing-args: a source argument that is not there.
            T_NONE if opts.missing_args == 2 => {
                if let Some(m) = existing {
                    let is_dir = m.is_dir();
                    let recursive = opts.del || opts.force;
                    let has_contents = is_dir && fs::read_dir(&target).is_ok_and(|mut items| items.next().is_some());
                    if has_contents && !recursive {
                        r.tell(&event_path, true, format!("cannot delete non-empty directory: {}", r.shown(&event_path)))?;
                    } else if super::delete::remove_tree(
                        r,
                        &super::delete::filters_first_in(r, &dir_path, &rel),
                        &target,
                        m.kind(),
                        &event_path,
                        // Said where the name stands, not with the directory's extras.
                        &scan::join_rel(&event_path, b"."),
                        false,
                        true,
                    ) {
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
    if !early_deletions && note_deletions()? {
        dir_modified = true;
        extras = true;
    }
    // --dest-index: a directory this pass wrote nothing in still has the listing it had.
    if let (Some(index), None, false) = (&r.index, &rename_to, opts.dry_run) {
        let untouched = !created
            && !dir_modified
            && !working_changed
            && need.is_empty()
            && entries.iter().zip(&existing_entries).all(|(entry, before)| super::index::untouched(opts, before.as_ref(), entry));
        let unchanged = listed_key.filter(|_| untouched).map(|key| (key, listing.clone()));
        index.visited(rel.clone(), dir_path.clone(), unchanged);
    }
    let apply_attrs = !opts.dry_run
        && apply_attrs
        && (opts.xattrs != 0
            || opts.fake_super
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
            (None, false) => made_dir_mode(&dir_path, attrs.mode).0,
        };
        let mut attrs = attrs.clone();
        attrs.mode = mode;
        let (uid, gid) = idmap::targets(opts, &attrs);
        let (mode_ok, time_ok, owner_ok) = match &before {
            Some(metadata) => (
                !working_changed && metadata.mode() & 0o7777 == mode,
                !dir_modified && time_kept(opts, metadata, &attrs),
                uid.is_none_or(|id| metadata.uid() == id) && gid.is_none_or(|id| metadata.gid() == id),
            ),
            // Made by make_dir with mode | 0700 under the umask; its times changed as it filled.
            // The root was made with the umask's mode alone.
            // One with set-group-ID above it, or a default ACL, has what those gave it.
            None => (
                parent_plus1 != 0
                    && mode & 0o7000 == 0
                    && (mode | 0o700) & !ffi::current_umask() == mode
                    && fs::symlink_metadata(&dir_path).is_ok_and(|made| made.mode() & 0o7777 == mode),
                false,
                uid.is_none() && gid.is_none(),
            ),
        };
        // -K: a directory kept as a symlink keeps the time its files left it, as rsync's does.
        let time_ok = time_ok || (opts.keep_dirlinks && parent_plus1 != 0 && fs::symlink_metadata(&dir_path).is_ok_and(|m| m.is_symlink()));
        finals.push(charge_final(r, FinalDir {
            path: dir_path.clone(),
            attrs: attrs.clone(),
            apply: true,
            mode_ok,
            time_ok,
            recheck_mtime,
            owner_ok,
        })?);
    }
    for &index in &need {
        let entry = &entries[index as usize];
        if entry.kind == T_REG {
            crate::progress::planned(u64::try_from(entry.size).unwrap_or(0));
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
            let event = entry_event(&code, &event_path, entry);
            r.emit_or_defer(HardLinks::key(entry, features).as_ref(), &event_path, event)?;
        }
        need.clear();
    }
    let resume_enabled = (opts.partial || opts.append != 0) && features & feature::RESUME != 0;
    let resume_digest = ChecksumSuite::from_features(features).resume_prefix;
    let delta_enabled = features & feature::DELTA != 0;
    let mut prefixes = HashMap::new();
    let mut delta_candidates = HashSet::new();
    let mut bases_at = HashMap::new();
    let mut modes_from = HashMap::new();
    let mut f = Encoder::new();
    f.var(id as u64);
    if features & feature::PRUNE_EMPTY != 0 {
        f.var(pruned_count as u64);
    }
    f.var(need.len() as u64);
    let mut previous = 0u32;
    let mut others = None;
    let mut rules_here = None;
    for &index in &need {
        // A file the destination lacks is updated from an alternate directory's, or with -y
        // from a similarly named one's.
        if (opts.alt_dest != 0 || opts.fuzzy > 0) && existing_entries[index as usize].as_ref().is_none_or(|m| !m.is_file()) {
            let entry = &entries[index as usize];
            let mut basis = alternates.get(&index).map(|found| (found.path.clone(), found.stat));
            if basis.is_none() && opts.fuzzy > 0 {
                let others = others.get_or_insert_with(|| {
                    let dirs = opts.alternates().iter().filter(|_| opts.fuzzy > 1);
                    dirs.map(|dir| dir.join(OsStr::from_bytes(&rel)))
                        .map(|dir| (destination_listing(&dir, opts), dir))
                        .collect::<Vec<_>>()
                });
                // rsync has deleted by now what the source does not have, unless that waits for
                // the end: here it is still good for its blocks, but not to give its mode.
                let gone = opts.del
                    && !opts.delete_after
                    && !opts.delete_delay
                    && rename_to.is_none()
                    // Its backup is beside it.
                    && !(opts.backup && opts.backup_dir.is_none())
                    && flags & protocol::DF_NODELETE == 0;
                let rules = gone.then(|| rules_here.get_or_insert_with(|| super::delete::filters_first_in(r, &dir_path, &rel)));
                let stays = |name: &Vec<u8>| {
                    !gone
                        || entries.iter().any(|entry| entry.name == *name)
                        || rules.as_ref().is_some_and(|rules| {
                            rules.protected(&scan::join_rel(&rel, name), listing[name].is_dir(), opts.delete_excluded, false)
                        })
                };
                let mut places = vec![(dir_path.clone(), sorted(listing.iter().filter(|(name, _)| stays(name))))];
                places.extend(others.iter().map(|(files, dir)| (dir.clone(), sorted(files.iter()))));
                // One that a directory, a link or a device takes the place of is gone when it is
                // looked for, and rsync then does without.
                let replaced = |path: &Path| {
                    entries.iter().any(|entry| entry.kind != T_REG && dir_path.join(OsStr::from_bytes(&entry.name)) == path)
                };
                basis = fuzzy_basis(opts, &places, entry).filter(|(path, _)| !replaced(path));
                if basis.is_none() && gone {
                    if let Some((path, _)) = fuzzy_basis(opts, &[(dir_path.clone(), sorted(listing.iter()))], entry) {
                        bases_at.insert(index, path);
                    }
                }
            }
            if let Some((path, stat)) = basis {
                bases_at.insert(index, path);
                modes_from.insert(index, stat);
            }
        }
        f.var((index - previous) as u64);
        previous = index;
        if resume_enabled {
            let entry = &entries[index as usize];
            // A kept partial file is resumed; a device written into is not.
            let prefix = if entry.size > protocol::SMALL_MAX as i64 && existing_entries[index as usize].as_ref().is_none_or(|m| m.is_file()) {
                let name = rename_to.as_deref().unwrap_or(&entry.name);
                let path = dir_path.join(OsStr::from_bytes(name));
                // --partial-dir: resume from what an earlier run kept there.
                let kept = crate::transfer::file::partial_path(opts, &path).filter(|kept| kept.is_file());
                resume::destination_prefix(kept.as_deref().unwrap_or(&path), entry.size, resume_digest)
            } else {
                ResumePrefix::default()
            };
            prefix.put(&mut f);
            if !prefix.is_empty() {
                prefixes.insert(index, prefix);
            }
        }
        if delta_enabled {
            let mut eligible = existing_entries[index as usize].as_ref().map(|m| m.is_file()).unwrap_or(false);
            eligible |= bases_at.contains_key(&index);
            f.byte(u8::from(eligible));
            if eligible {
                delta_candidates.insert(index);
            }
        }
    }
    // Known before its NEED goes out, since data for it may follow at once; then its
    // children may run.
    let need_set: HashSet<u32> = need.iter().copied().collect();
    let out = (!need_set.is_empty()).then(|| Arc::new(DestDir::open(&dir_path).when_done(files_done(r, id))));
    let files = out.is_some();
    let children = {
        let mut table = r.table.lock().unwrap();
        save_child_rows(r, &mut table, id, &rel, &dir_path, rename_to.as_deref(), &entries, |index| {
            let created = dir_created[index];
            let before = if created { None } else { existing_entries[index].filter(|m| m.is_dir()) };
            (created, dir_deferred[index], before, skipped[index])
        })?;
        // --delay-updates: its files are put in place at the end, so its finals wait for that.
        track_dir(
            r,
            id,
            parent_plus1,
            child_count,
            files,
            extras || links || (opts.delay_updates && (files || dir_modified)),
            finals,
        )?;
        table.mark_generated(id);
        // Kept only while files are still to come: DATA, delta requests and range writes
        // look it up, and the last of them lets it go (`release_finished`).
        if !need_set.is_empty() {
            charge.add(dir_path.capacity() + rename_to.as_ref().map_or(0, Vec::capacity))?;
            if table.dirs.len() <= id as usize {
                table.dirs.resize_with(id as usize + 1, || None);
            }
            r.held.fetch_add(1, Ordering::Relaxed);
            let new_perms = if opts.perms { 0o777 } else { acls::new_perms(&dir_path) };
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
                delta_requested: HashSet::new(),
                bases: HashMap::new(),
                bases_at,
                modes_from,
                new_perms,
                compared: alternates.into_iter().map(|(index, found)| (index, found.stat)).collect(),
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
