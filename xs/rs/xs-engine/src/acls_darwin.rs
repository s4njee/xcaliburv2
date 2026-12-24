//! A Mac's ACLs: ordered allow and deny entries for users and groups, held as the system's own
//! external form (`acl_copy_ext`) and sent as records, as `src/acls.cpp` does.

use std::ffi::CString;
use std::io;
use std::os::raw::{c_char, c_int, c_void};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

use super::{AclRecord, MAX_BYTES, UNDEFINED};

type Acl = *mut c_void;
type Entry = *mut c_void;
type Flagset = *mut c_void;

const EXTENDED: c_int = 0x100;
const FIRST_ENTRY: c_int = 0;
const NEXT_ENTRY: c_int = -1;
const ALLOW: c_int = 1;
const DENY: c_int = 2;
const ID_TYPE_UID: c_int = 0;
const ID_TYPE_GID: c_int = 1;
/// `ACL_FLAG_DEFER_INHERIT` and `ACL_FLAG_NO_INHERIT`, of an ACL as a whole.
pub(super) const LIST_FLAGS: u32 = 0x20001;
/// Inherited, and the four kinds of inheritance.
pub(super) const ENTRY_FLAGS: u32 = 0x1f0;
pub(super) const PERMISSIONS: u32 = 0x103ffe;

extern "C" {
    fn acl_get_link_np(path: *const c_char, kind: c_int) -> Acl;
    fn acl_set_link_np(path: *const c_char, kind: c_int, acl: Acl) -> c_int;
    fn acl_init(count: c_int) -> Acl;
    fn acl_free(object: *mut c_void) -> c_int;
    fn acl_valid(acl: Acl) -> c_int;
    fn acl_size(acl: Acl) -> isize;
    fn acl_copy_ext(buffer: *mut c_void, acl: Acl, size: isize) -> isize;
    fn acl_copy_int(buffer: *const c_void) -> Acl;
    fn acl_get_entry(acl: Acl, which: c_int, entry: *mut Entry) -> c_int;
    fn acl_create_entry(acl: *mut Acl, entry: *mut Entry) -> c_int;
    fn acl_get_tag_type(entry: Entry, tag: *mut c_int) -> c_int;
    fn acl_set_tag_type(entry: Entry, tag: c_int) -> c_int;
    fn acl_get_qualifier(entry: Entry) -> *mut c_void;
    fn acl_set_qualifier(entry: Entry, qualifier: *const c_void) -> c_int;
    fn acl_get_permset_mask_np(entry: Entry, mask: *mut u64) -> c_int;
    fn acl_set_permset_mask_np(entry: Entry, mask: u64) -> c_int;
    fn acl_get_flagset_np(object: *mut c_void, flags: *mut Flagset) -> c_int;
    fn acl_set_flagset_np(object: *mut c_void, flags: Flagset) -> c_int;
    fn acl_get_flag_np(flags: Flagset, flag: c_int) -> c_int;
    fn acl_add_flag_np(flags: Flagset, flag: c_int) -> c_int;
    fn acl_clear_flags_np(flags: Flagset) -> c_int;
    fn mbr_uuid_to_id(uuid: *const u8, id: *mut u32, kind: *mut c_int) -> c_int;
    fn mbr_uid_to_uuid(uid: u32, uuid: *mut u8) -> c_int;
    fn mbr_gid_to_uuid(gid: u32, uuid: *mut u8) -> c_int;
}

/// An ACL, or a qualifier, that `acl_free` releases.
struct Held(*mut c_void);

impl Drop for Held {
    fn drop(&mut self) {
        // SAFETY: made by one of the calls above, and freed once.
        unsafe { acl_free(self.0) };
    }
}

fn held(object: *mut c_void) -> io::Result<Held> {
    if object.is_null() {
        Err(io::Error::last_os_error())
    } else {
        Ok(Held(object))
    }
}

fn checked(result: c_int) -> io::Result<()> {
    if result == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

fn c_path(path: &Path) -> io::Result<CString> {
    CString::new(path.as_os_str().as_bytes()).map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "NUL in path"))
}

fn external(acl: &Held) -> io::Result<Vec<u8>> {
    // SAFETY: the ACL is live, and the buffer as large as is said.
    unsafe {
        let size = acl_size(acl.0);
        if size < 0 {
            return Err(io::Error::last_os_error());
        }
        if size as usize > MAX_BYTES {
            return Err(io::Error::other("ACL is too large"));
        }
        let mut data = vec![0u8; size as usize];
        let copied = acl_copy_ext(data.as_mut_ptr().cast(), acl.0, size);
        if copied < 0 {
            return Err(io::Error::last_os_error());
        }
        data.truncate(copied as usize);
        Ok(data)
    }
}

/// What `path` itself has; empty when it has no ACL.
pub(super) fn read(path: &Path) -> io::Result<Vec<u8>> {
    let path = c_path(path)?;
    // SAFETY: a NUL-terminated path.
    let acl = match held(unsafe { acl_get_link_np(path.as_ptr(), EXTENDED) }) {
        Ok(acl) => acl,
        // No ACL there (nothing else: the path was just listed), or none on this file system.
        Err(error) if matches!(error.raw_os_error(), Some(libc::ENOENT | libc::ENOTSUP)) => return Ok(Vec::new()),
        Err(error) => return Err(error),
    };
    let mut entry = std::ptr::null_mut();
    // SAFETY: the ACL is live. One without entries says no more than none.
    if unsafe { acl_get_entry(acl.0, FIRST_ENTRY, &mut entry) } != 0 && flags_of(acl.0, LIST_FLAGS)? == 0 {
        return Ok(Vec::new());
    }
    external(&acl)
}

/// Replace what `path` itself has; nothing in `value` takes its ACL away.
pub(super) fn write(path: &Path, value: &[u8]) -> io::Result<()> {
    let path = c_path(path)?;
    // SAFETY: `value` came from `external`, whole.
    let acl = held(unsafe {
        if value.is_empty() {
            acl_init(1)
        } else {
            acl_copy_int(value.as_ptr().cast())
        }
    })?;
    // SAFETY: both are live.
    checked(unsafe { acl_set_link_np(path.as_ptr(), EXTENDED, acl.0) })
}

fn flags_of(object: *mut c_void, allowed: u32) -> io::Result<u32> {
    let mut flags = std::ptr::null_mut();
    // SAFETY: `object` is a live ACL or entry, which its flag set belongs to.
    checked(unsafe { acl_get_flagset_np(object, &mut flags) })?;
    let mut result = 0;
    for bit in (0..32).map(|shift| 1u32 << shift).filter(|bit| allowed & bit != 0) {
        match unsafe { acl_get_flag_np(flags, bit as c_int) } {
            0 => {}
            1 => result |= bit,
            _ => return Err(io::Error::last_os_error()),
        }
    }
    Ok(result)
}

fn set_flags(object: *mut c_void, mask: u32) -> io::Result<()> {
    let mut flags = std::ptr::null_mut();
    // SAFETY: as in `flags_of`.
    unsafe {
        checked(acl_get_flagset_np(object, &mut flags))?;
        checked(acl_clear_flags_np(flags))?;
        for bit in (0..32).map(|shift| 1u32 << shift).filter(|bit| mask & bit != 0) {
            checked(acl_add_flag_np(flags, bit as c_int))?;
        }
        checked(acl_set_flagset_np(object, flags))
    }
}

/// An ACL as records: its own flags, and its entries in order. Tags: 1 and 2 allow and deny a
/// user, 3 and 4 a group, 5 and 6 a UUID that is neither here, which the name then holds.
pub(super) fn records(value: &[u8], name_of: impl Fn(bool, u32) -> Vec<u8>) -> io::Result<(u32, Vec<AclRecord>)> {
    let mut result = Vec::new();
    if value.is_empty() {
        return Ok((0, result));
    }
    // SAFETY: `value` came from `external`; entries belong to the live ACL.
    let acl = held(unsafe { acl_copy_int(value.as_ptr().cast()) })?;
    let mut which = FIRST_ENTRY;
    loop {
        let mut entry = std::ptr::null_mut();
        if unsafe { acl_get_entry(acl.0, which, &mut entry) } != 0 {
            let error = io::Error::last_os_error();
            if error.raw_os_error() == Some(libc::EINVAL) {
                break;
            }
            return Err(error);
        }
        which = NEXT_ENTRY;
        let (mut tag, mut permissions, mut id, mut kind) = (0, 0u64, 0u32, 0);
        let error;
        let mut uuid = [0u8; 16];
        // SAFETY: as above; a qualifier is a UUID of 16 bytes.
        unsafe {
            checked(acl_get_tag_type(entry, &mut tag))?;
            checked(acl_get_permset_mask_np(entry, &mut permissions))?;
            let qualifier = held(acl_get_qualifier(entry))?;
            std::ptr::copy_nonoverlapping(qualifier.0.cast::<u8>(), uuid.as_mut_ptr(), uuid.len());
            error = mbr_uuid_to_id(uuid.as_ptr(), &mut id, &mut kind);
        }
        let denies = u32::from(tag == DENY);
        let (tag, id, name) = match (error, kind) {
            (libc::ENOENT, _) => (5 + denies, UNDEFINED, uuid.to_vec()),
            (0, ID_TYPE_UID) => (1 + denies, id, name_of(false, id)),
            (0, ID_TYPE_GID) => (3 + denies, id, name_of(true, id)),
            (0, _) => return Err(io::Error::from_raw_os_error(libc::EINVAL)),
            (error, _) => return Err(io::Error::from_raw_os_error(error)),
        };
        result.push(AclRecord { tag, permissions: permissions as u32, flags: flags_of(entry, ENTRY_FLAGS)?, id, name });
    }
    Ok((flags_of(acl.0, LIST_FLAGS)?, result))
}

/// The ACL that `records` describe, in the form [`read`] gives.
pub(super) fn value(flags: u32, records: &[AclRecord]) -> io::Result<Vec<u8>> {
    if records.is_empty() && flags == 0 {
        return Ok(Vec::new());
    }
    // SAFETY: the entries belong to the live ACL, which `acl_create_entry` may move.
    unsafe {
        let mut acl = held(acl_init(records.len().max(1) as c_int))?;
        for record in records {
            let mut entry = std::ptr::null_mut();
            checked(acl_create_entry(&mut acl.0, &mut entry))?;
            let mut uuid = [0u8; 16];
            let error = match record.tag {
                1 | 2 => mbr_uid_to_uuid(record.id, uuid.as_mut_ptr()),
                3 | 4 => mbr_gid_to_uuid(record.id, uuid.as_mut_ptr()),
                _ => {
                    uuid.copy_from_slice(&record.name);
                    0
                }
            };
            if error != 0 {
                return Err(io::Error::from_raw_os_error(error));
            }
            checked(acl_set_tag_type(entry, if record.tag & 1 != 0 { ALLOW } else { DENY }))?;
            checked(acl_set_qualifier(entry, uuid.as_ptr().cast()))?;
            checked(acl_set_permset_mask_np(entry, u64::from(record.permissions)))?;
            set_flags(entry, record.flags)?;
        }
        set_flags(acl.0, flags)?;
        checked(acl_valid(acl.0))?;
        external(&acl)
    }
}
