//! Clones, and what a Mac file carries besides data, mode, times and extended attributes: its creation
//! date, access list (ACL) and flags (locked, hidden).
//!
//! A lock or a "deny delete" entry also stops xxplorer from renaming or removing the item, so
//! the top item of a copy gets those only after it is published. Until then the journal holds
//! them as a [`Seal`].

use std::ffi::{CString, OsStr, c_int, c_uint, c_void};
use std::fs::{File, Metadata};
use std::io;
use std::os::fd::{AsFd, AsRawFd};
use std::os::macos::fs::MetadataExt;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::ptr;

use rustix::fs::{CloneFlags, fclonefileat};
use rustix::io::Errno;

use crate::quirks;
use crate::tree::{Dir, Dropped, Seal, unsupported};

const LOCKS: u32 = libc::UF_IMMUTABLE | libc::UF_APPEND;
/// A cloud file whose data isn't on this Mac.
const DATALESS: u32 = 0x4000_0000;
/// Flags an owner can set. The system manages the others (compressed, tracked, dataless).
const KEPT: u32 = LOCKS | libc::UF_NODUMP | libc::UF_OPAQUE | libc::UF_HIDDEN;
/// Locks only root can set.
const ROOT_LOCKS: u32 = libc::SF_IMMUTABLE | libc::SF_APPEND;

/// Copy `source` as `name` without copying its data: on APFS both files share it until one
/// changes. `None` when that isn't possible here, and the data has to be copied.
///
/// The clone has the source's data, mode, dates, extended attributes and compression, and the
/// access list of its new folder. Its lock is removed, so that the rest can be applied.
pub(crate) fn clone(source: &File, target: &Dir, name: &OsStr) -> io::Result<Option<File>> {
    if quirks::has(quirks::NO_CLONE) || source.metadata()?.st_flags() & DATALESS != 0 {
        return Ok(None);
    }
    let flags = CloneFlags::NOFOLLOW | CloneFlags::NOOWNERCOPY;
    match fclonefileat(source, target, name, flags) {
        Ok(()) => {}
        // Reading may still be allowed where cloning isn't, so let the copy decide.
        Err(err) if unsupported(err) || matches!(err, Errno::XDEV | Errno::INVAL) => {
            return Ok(None);
        }
        Err(Errno::PERM | Errno::ACCESS) => return Ok(None),
        Err(err) => return Err(err.into()),
    }
    if quirks::take(quirks::CRASH_AFTER_CLONE) {
        return Err(quirks::crashed());
    }
    let clone = target.open_metadata(name)?;
    unlock(&clone)?;
    Ok(Some(clone))
}

/// The holes `SEEK_DATA` finds in this file really are empty. A compressed file, or a cloud
/// file that isn't downloaded, has no data of its own on disk and reports one big hole, though
/// it reads normally. Trusting that would copy it as zeros. Only APFS has sparse files.
pub(crate) fn reports_holes(file: &File) -> io::Result<bool> {
    if file.metadata()?.st_flags() & (libc::UF_COMPRESSED | DATALESS) != 0 {
        return Ok(false);
    }
    let mut info = std::mem::MaybeUninit::uninit();
    // SAFETY: the descriptor is open, and the structure is read only once it is filled.
    let info = unsafe {
        check(libc::fstatfs(file.as_raw_fd(), info.as_mut_ptr()))?;
        info.assume_init()
    };
    Ok(is_apfs(&info))
}

fn is_apfs(volume: &libc::statfs) -> bool {
    let name = volume.f_fstypename.iter().map(|c| *c as u8);
    name.take(5).eq(*b"apfs\0")
}

/// Both are on one APFS volume. Device numbers don't settle it, because the system and data
/// volumes of a Mac share one.
pub(crate) fn share_apfs(first: &Path, second: &Path) -> bool {
    matches!((volume(first), volume(second)), (Some(first), Some(second))
        if first.f_mntonname == second.f_mntonname && is_apfs(&first))
}

fn volume(path: &Path) -> Option<libc::statfs> {
    let path = CString::new(path.as_os_str().as_bytes()).ok()?;
    let mut info = std::mem::MaybeUninit::uninit();
    // SAFETY: the path is terminated, and the structure is read only once it is filled.
    unsafe { (libc::statfs(path.as_ptr(), info.as_mut_ptr()) == 0).then(|| info.assume_init()) }
}

/// Copies from `source` into `target` can be clones.
pub(crate) fn can_clone(source: &Path, target: &Path) -> bool {
    !quirks::has(quirks::NO_CLONE) && share_apfs(source, target)
}

/// The volume `item` is on stores extended attributes itself. On one that doesn't (exFAT, FAT,
/// NFS, some SMB servers) macOS keeps those of "name" in a file "._name" beside it, and moves and
/// deletes that along with it (**measured**). A volume that doesn't say is taken to store them.
pub(crate) fn stores_attributes(item: &impl AsFd) -> bool {
    if quirks::has(quirks::NO_XATTR) {
        return false;
    }
    #[repr(C, packed(4))]
    struct Reply {
        length: u32,
        capabilities: libc::vol_capabilities_attr_t,
    }
    // SAFETY: both structures are plain integers, for which zero is a value.
    let (mut volume, mut reply): (libc::statfs, Reply) = unsafe { std::mem::zeroed() };
    let mut wanted: libc::attrlist = unsafe { std::mem::zeroed() };
    wanted.bitmapcount = libc::ATTR_BIT_MAP_COUNT;
    wanted.volattr = libc::ATTR_VOL_INFO | libc::ATTR_VOL_CAPABILITIES;
    // SAFETY: every pointer is to a structure that outlives the calls, whose size is given, and
    // the system terminates the path.
    let answered = unsafe {
        libc::fstatfs(item.as_fd().as_raw_fd(), &raw mut volume) == 0
            && libc::getattrlist(
                volume.f_mntonname.as_ptr(),
                (&raw mut wanted).cast(),
                (&raw mut reply).cast(),
                size_of::<Reply>(),
                0,
            ) == 0
    };
    let capabilities = reply.capabilities;
    let (valid, has) = (capabilities.valid[1], capabilities.capabilities[1]);
    !answered
        || valid & libc::VOL_CAP_INT_EXTENDED_ATTR == 0
        || has & libc::VOL_CAP_INT_EXTENDED_ATTR != 0
}

pub(crate) mod rules;

/// `sys/acl.h`, which the `libc` crate doesn't cover.
mod sys {
    use std::ffi::{c_int, c_uint, c_void};

    pub const TYPE_EXTENDED: c_uint = 0x100;
    pub const FIRST_ENTRY: c_int = 0;
    pub const NEXT_ENTRY: c_int = -1;
    pub const ALLOW: c_uint = 1;
    pub const DENY: c_uint = 2;
    pub const INHERITED: c_uint = 1 << 4;
    pub const DELETE: u64 = 1 << 4;
    /// Renaming a folder into another parent needs this on the folder itself.
    pub const ADD_SUBDIRECTORY: u64 = 1 << 5;

    unsafe extern "C" {
        pub fn acl_free(object: *mut c_void) -> c_int;
        pub fn acl_init(count: c_int) -> *mut c_void;
        pub fn acl_get_fd_np(fd: c_int, kind: c_uint) -> *mut c_void;
        pub fn acl_set_fd_np(fd: c_int, acl: *mut c_void, kind: c_uint) -> c_int;
        pub fn acl_get_entry(acl: *mut c_void, which: c_int, entry: *mut *mut c_void) -> c_int;
        pub fn acl_create_entry(acl: *mut *mut c_void, entry: *mut *mut c_void) -> c_int;
        pub fn acl_copy_entry(to: *mut c_void, from: *mut c_void) -> c_int;
        pub fn acl_get_tag_type(entry: *mut c_void, tag: *mut c_uint) -> c_int;
        pub fn acl_set_tag_type(entry: *mut c_void, tag: c_uint) -> c_int;
        pub fn acl_set_qualifier(entry: *mut c_void, who: *const c_void) -> c_int;
        pub fn acl_set_flagset_np(object: *mut c_void, flags: *mut c_void) -> c_int;
        pub fn acl_add_flag_np(flags: *mut c_void, flag: c_uint) -> c_int;
        pub fn acl_get_qualifier(entry: *mut c_void) -> *mut c_void;
        pub fn acl_get_permset_mask_np(entry: *mut c_void, mask: *mut u64) -> c_int;
        pub fn acl_set_permset_mask_np(entry: *mut c_void, mask: u64) -> c_int;
        pub fn acl_get_flagset_np(object: *mut c_void, flags: *mut *mut c_void) -> c_int;
        pub fn acl_get_flag_np(flags: *mut c_void, flag: c_uint) -> c_int;
        pub fn acl_size(acl: *mut c_void) -> isize;
        pub fn acl_copy_ext(buffer: *mut c_void, acl: *mut c_void, size: isize) -> isize;
        pub fn acl_copy_int(buffer: *const c_void) -> *mut c_void;
    }
}

fn check(result: c_int) -> io::Result<()> {
    if result == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

/// The destination can't store this, or won't let us. The data is still good.
fn refused(err: &io::Error) -> bool {
    err.raw_os_error()
        .map(Errno::from_raw_os_error)
        .is_some_and(|err| {
            unsupported(err) || matches!(err, Errno::PERM | Errno::ACCESS | Errno::INVAL)
        })
}

/// Who an entry is about and what it says, without its inheritance flags.
type Rule = (c_uint, u64, [u8; 16]);

struct Acl(*mut c_void);

impl Drop for Acl {
    fn drop(&mut self) {
        // SAFETY: this owns the list, which came from an acl_* constructor.
        unsafe { sys::acl_free(self.0) };
    }
}

/// An entry borrowed from the [`Acl`] it was read from.
#[derive(Clone, Copy)]
struct Entry<'a>(*mut c_void, std::marker::PhantomData<&'a Acl>);

impl Acl {
    fn new() -> io::Result<Self> {
        // SAFETY: no arguments to get wrong. Null means an error.
        let acl = unsafe { sys::acl_init(0) };
        if acl.is_null() {
            return Err(io::Error::last_os_error());
        }
        Ok(Self(acl))
    }

    /// The item's list, empty when it has none or the filesystem keeps none.
    fn read(file: &File) -> io::Result<Self> {
        // SAFETY: the descriptor is open for the call.
        let acl = unsafe { sys::acl_get_fd_np(file.as_raw_fd(), sys::TYPE_EXTENDED) };
        if !acl.is_null() {
            return Ok(Self(acl));
        }
        let err = io::Error::last_os_error();
        match err.raw_os_error().map(Errno::from_raw_os_error) {
            Some(code) if unsupported(code) || matches!(code, Errno::NOENT | Errno::INVAL) => {
                Self::new()
            }
            _ => Err(err),
        }
    }

    fn write(&self, file: &File) -> io::Result<()> {
        if quirks::has(quirks::NO_ACL) {
            return Err(Errno::NOTSUP.into());
        }
        // SAFETY: both the descriptor and the list are live.
        check(unsafe { sys::acl_set_fd_np(file.as_raw_fd(), self.0, sys::TYPE_EXTENDED) })?;
        // Some shares accept a list and keep nothing.
        if Self::read(file)?.entries().len() != self.entries().len() {
            return Err(Errno::NOTSUP.into());
        }
        Ok(())
    }

    fn entries(&self) -> Vec<Entry<'_>> {
        let mut entries = Vec::new();
        let mut which = sys::FIRST_ENTRY;
        loop {
            let mut entry = ptr::null_mut();
            // SAFETY: the list is live and `entry` is writable. A failure marks the end.
            if unsafe { sys::acl_get_entry(self.0, which, &mut entry) } != 0 {
                return entries;
            }
            entries.push(Entry(entry, std::marker::PhantomData));
            which = sys::NEXT_ENTRY;
        }
    }

    /// Append a copy of `entry` with `mask` as its permissions.
    fn push(&mut self, entry: Entry<'_>, mask: u64) -> io::Result<()> {
        let mut added = ptr::null_mut();
        // SAFETY: the list may move when it grows, so it is passed by pointer. No entry of
        // this list is borrowed while `&mut self` is held.
        unsafe {
            check(sys::acl_create_entry(&mut self.0, &mut added))?;
            check(sys::acl_copy_entry(added, entry.0))?;
            check(sys::acl_set_permset_mask_np(added, mask))
        }
    }

    fn to_bytes(&self) -> io::Result<Vec<u8>> {
        // SAFETY: the list is live and the buffer has the size the list asked for.
        unsafe {
            let size = sys::acl_size(self.0);
            let mut bytes = vec![0; usize::try_from(size).map_err(io::Error::other)?];
            let written = sys::acl_copy_ext(bytes.as_mut_ptr().cast(), self.0, size);
            bytes.truncate(usize::try_from(written).map_err(|_| io::Error::last_os_error())?);
            Ok(bytes)
        }
    }

    /// Read back [`to_bytes`](Self::to_bytes). The bytes come from our own journal, but a
    /// damaged one must not be read past its end.
    fn from_bytes(bytes: &[u8]) -> io::Result<Self> {
        const HEADER: usize = 44; // magic, owner, group, entry count, flags
        const ENTRY: usize = 24; // qualifier, flags, rights
        let damaged = || io::Error::new(io::ErrorKind::InvalidData, "Damaged access list");
        let count = bytes.get(36..40).ok_or_else(damaged)?;
        let count = u32::from_be_bytes(count.try_into().map_err(|_| damaged())?) as usize;
        if count > 128 || bytes.len() < HEADER + count * ENTRY {
            return Err(damaged());
        }
        // SAFETY: the buffer holds every entry its header announces.
        let acl = unsafe { sys::acl_copy_int(bytes.as_ptr().cast()) };
        if acl.is_null() {
            return Err(damaged());
        }
        Ok(Self(acl))
    }
}

impl Entry<'_> {
    fn inherited(self) -> bool {
        let mut flags = ptr::null_mut();
        // SAFETY: the entry is borrowed from a live list.
        unsafe {
            sys::acl_get_flagset_np(self.0, &mut flags) == 0
                && sys::acl_get_flag_np(flags, sys::INHERITED) == 1
        }
    }

    fn rule(self) -> io::Result<Rule> {
        let (mut tag, mut mask, mut who) = (0, 0, [0; 16]);
        // SAFETY: the entry is borrowed from a live list. The qualifier of an extended entry
        // is a 16-byte GUID that the caller frees.
        unsafe {
            check(sys::acl_get_tag_type(self.0, &mut tag))?;
            check(sys::acl_get_permset_mask_np(self.0, &mut mask))?;
            let qualifier = sys::acl_get_qualifier(self.0);
            if qualifier.is_null() {
                return Err(io::Error::last_os_error());
            }
            ptr::copy_nonoverlapping(qualifier.cast::<u8>(), who.as_mut_ptr(), who.len());
            sys::acl_free(qualifier);
        }
        Ok((tag, mask, who))
    }
}

/// Rules the top item of a copy inherited from outside it. They belong to the old location,
/// so nothing inside the copy keeps them either.
#[derive(Default)]
pub(crate) struct Outside(Vec<Rule>);

impl Outside {
    pub fn of(source: &File) -> io::Result<Self> {
        Acl::read(source)?
            .entries()
            .into_iter()
            .filter(|entry| entry.inherited())
            .map(Entry::rule)
            .collect::<io::Result<_>>()
            .map(Self)
    }
}

/// The list a copy should have: the source's own rules and those it got from a folder inside
/// the copy, then what the new location hands down. `None` when the source adds nothing.
fn merged(source: &Acl, target: &Acl, outside: &Outside) -> io::Result<Option<Acl>> {
    let mut result = Acl::new()?;
    let mut rules = Vec::new();
    for inherited in [false, true] {
        for entry in source.entries() {
            let rule = entry.rule()?;
            if entry.inherited() == inherited && !(inherited && outside.0.contains(&rule)) {
                result.push(entry, rule.1)?;
                rules.push(rule);
            }
        }
    }
    if rules.is_empty() {
        return Ok(None);
    }
    for entry in target.entries() {
        let rule = entry.rule()?;
        if entry.inherited() && !rules.contains(&rule) {
            result.push(entry, rule.1)?;
        }
    }
    Ok(Some(result))
}

/// `acl` without the denials that would stop the item being renamed into place, or `None` if
/// it has none of those.
fn publishable(acl: &Acl) -> io::Result<Option<Acl>> {
    const BLOCKS: u64 = sys::DELETE | sys::ADD_SUBDIRECTORY;
    let mut result = Acl::new()?;
    let mut changed = false;
    for entry in acl.entries() {
        let (tag, mask, _) = entry.rule()?;
        let blocks = tag == sys::DENY && mask & BLOCKS != 0;
        changed |= blocks;
        let mask = if blocks { mask & !BLOCKS } else { mask };
        if mask != 0 {
            result.push(entry, mask)?;
        }
    }
    Ok(changed.then_some(result))
}

/// Give `target` the creation date, access list and flags of `source`. For the top item
/// (`top`) the parts that would block publishing are returned instead of applied.
pub(crate) fn copy(
    source: &File,
    target: &File,
    meta: &Metadata,
    top: bool,
    outside: &Outside,
    dropped: &mut Dropped,
) -> io::Result<Option<Seal>> {
    match set_created(target, meta) {
        // A link's own dates are cosmetic, like its other times.
        Ok(false) if !meta.is_symlink() => dropped.created = true,
        Ok(_) => {}
        Err(err) if refused(&err) => dropped.created |= !meta.is_symlink(),
        Err(err) => return Err(err),
    }

    let mut seal = Seal::default();
    let applied = merged(&Acl::read(source)?, &Acl::read(target)?, outside).and_then(|acl| {
        let Some(acl) = acl else {
            return Ok(());
        };
        if top && let Some(open) = publishable(&acl)? {
            seal.acl = Some(acl.to_bytes()?);
            open.write(target)
        } else {
            acl.write(target)
        }
    });
    match applied {
        Ok(()) => {}
        Err(err) if refused(&err) => {
            dropped.acl = true;
            seal.acl = None;
        }
        Err(err) => return Err(err),
    }

    let flags = meta.st_flags();
    dropped.flags |= flags & ROOT_LOCKS != 0;
    let mut now = flags & KEPT;
    if top {
        seal.flags = now & LOCKS;
        now &= !LOCKS;
    }
    dropped.flags |= !add_flags(target, now)?;
    Ok((seal != Seal::default()).then_some(seal))
}

/// Finish a published item. Safe to repeat: a resumed job can't know how far it got.
pub(crate) fn apply(target: &File, seal: &Seal, dropped: &mut Dropped) -> io::Result<()> {
    if target.metadata()?.st_flags() & LOCKS == 0
        && let Some(bytes) = &seal.acl
        && Acl::read(target)?.to_bytes()? != *bytes
    {
        match Acl::from_bytes(bytes)?.write(target) {
            Ok(()) => {}
            Err(err) if refused(&err) => dropped.acl = true,
            Err(err) => return Err(err),
        }
    }
    if quirks::take(quirks::CRASH_DURING_SEAL) {
        return Err(quirks::crashed());
    }
    dropped.flags |= !add_flags(target, seal.flags)?;
    Ok(())
}

/// The locks on an item that its owner can remove.
pub(crate) fn locks(meta: &Metadata) -> u32 {
    meta.st_flags() & LOCKS
}

/// A folder with any lock keeps its contents as they are.
pub(crate) fn blocks_changes(meta: &Metadata) -> bool {
    meta.st_flags() & (LOCKS | ROOT_LOCKS) != 0
}

pub(crate) fn lock(file: &File, flags: u32) -> io::Result<bool> {
    add_flags(file, flags & LOCKS)
}

/// Why the system wouldn't let us rename or remove `name`, to follow its name in a message.
pub(crate) fn obstacle(parent: &Dir, name: &OsStr) -> io::Result<Option<&'static str>> {
    const SF_RESTRICTED: u32 = 0x0008_0000;
    const SF_NOUNLINK: u32 = 0x0010_0000;
    let flags = parent.entry_metadata(name)?.st_flags();
    Ok(if flags & ROOT_LOCKS != 0 {
        Some("was locked by an administrator")
    } else if flags & (SF_RESTRICTED | SF_NOUNLINK) != 0 {
        Some("is protected by macOS")
    } else if !can_move(parent, name)? {
        Some("has an access rule that forbids this")
    } else {
        None
    })
}

/// Whether the access list lets us move `name` out of `parent`. A denial can be about someone
/// else, so the system decides. The Locked flag is separate: see [`crate::locked`].
pub(crate) fn can_move(parent: &Dir, name: &OsStr) -> io::Result<bool> {
    const DELETE_OK: c_int = 1 << 12; // sys/unistd.h
    let file = parent.open_metadata(name)?;
    if file.metadata()?.st_flags() & ROOT_LOCKS != 0 {
        return Ok(false);
    }
    if !has_denials(&file)? {
        return Ok(true);
    }
    let name = CString::new(name.as_bytes())?;
    // SAFETY: the descriptor is open and the name is terminated.
    let result = unsafe {
        libc::faccessat(
            parent.as_fd().as_raw_fd(),
            name.as_ptr(),
            DELETE_OK,
            libc::AT_SYMLINK_NOFOLLOW,
        )
    };
    Ok(result == 0
        || !matches!(
            io::Error::last_os_error().raw_os_error(),
            Some(libc::EACCES | libc::EPERM)
        ))
}

/// Whether a lock or a denial could stop the item being renamed, changed or removed.
pub(crate) fn is_sealed(file: &File) -> io::Result<bool> {
    Ok(file.metadata()?.st_flags() & LOCKS != 0 || has_denials(file)?)
}

pub(crate) fn has_denials(file: &File) -> io::Result<bool> {
    for entry in Acl::read(file)?.entries() {
        if entry.rule()?.0 == sys::DENY {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Unlock an item this job owns, so it can be moved or removed.
pub(crate) fn unseal(file: &File) -> io::Result<()> {
    unlock(file)?;
    if has_denials(file)? {
        let mut allowed = Acl::new()?;
        for entry in Acl::read(file)?.entries() {
            let (tag, mask, _) = entry.rule()?;
            if tag != sys::DENY {
                allowed.push(entry, mask)?;
            }
        }
        allowed.write(file)?;
    }
    Ok(())
}

pub(crate) fn unlock(file: &File) -> io::Result<()> {
    let flags = file.metadata()?.st_flags();
    if flags & LOCKS != 0 {
        set_flags(file, flags & !LOCKS)?;
    }
    Ok(())
}

fn set_flags(file: &File, flags: c_uint) -> io::Result<()> {
    // SAFETY: the descriptor is open for the call.
    check(unsafe { libc::fchflags(file.as_raw_fd(), flags) })
}

/// `Ok(false)` when the destination doesn't keep them.
fn add_flags(file: &File, wanted: u32) -> io::Result<bool> {
    let present = file.metadata()?.st_flags();
    if present & wanted == wanted {
        return Ok(true);
    }
    if quirks::has(quirks::NO_FLAGS) {
        return Ok(false);
    }
    match set_flags(file, present | wanted) {
        Ok(()) => Ok(file.metadata()?.st_flags() & wanted == wanted),
        Err(err) if refused(&err) => Ok(false),
        Err(err) => Err(err),
    }
}

/// `Ok(false)` when the destination keeps another date. FAT rounds to two seconds.
fn set_created(target: &File, meta: &Metadata) -> io::Result<bool> {
    let (seconds, nanos) = (meta.st_birthtime(), meta.st_birthtime_nsec());
    if matches!(seconds, 0 | -1) {
        // The source filesystem has no creation date.
        return Ok(true);
    }
    if quirks::has(quirks::NO_CREATED) {
        return Ok(false);
    }
    let mut list = libc::attrlist {
        bitmapcount: libc::ATTR_BIT_MAP_COUNT,
        reserved: 0,
        commonattr: libc::ATTR_CMN_CRTIME,
        volattr: 0,
        dirattr: 0,
        fileattr: 0,
        forkattr: 0,
    };
    let mut created = libc::timespec {
        tv_sec: seconds,
        tv_nsec: nanos,
    };
    // SAFETY: the list asks for one timespec, which is what the buffer holds.
    check(unsafe {
        libc::fsetattrlist(
            target.as_raw_fd(),
            ptr::from_mut(&mut list).cast(),
            ptr::from_mut(&mut created).cast(),
            size_of::<libc::timespec>(),
            0,
        )
    })?;
    Ok(target.metadata()?.st_birthtime().abs_diff(seconds) <= 2)
}

#[cfg(test)]
pub(crate) mod tests;
