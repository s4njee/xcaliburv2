//! The access control lists of macOS, in the form that tar has for them: NFSv4 text in a
//! `SCHILY.acl.ace` record, as bsdtar writes it.
//!
//! An entry is `user:NAME:PERMISSIONS:FLAGS:allow:ID`. The lists of other systems also say what the mode
//! does, as `owner@`, `group@` and `everyone@`, and so does this one for them.

use crate::error::{Error, Result};
use crate::tarball::metadata::{NameKind, local_id};
use std::ffi::{CStr, CString, c_char, c_int, c_uint, c_void};
use std::fmt::Write;
use std::fs::File;
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::ptr;

/// How NFSv4 text, and that of macOS, name each permission. macOS has other names for those of folders.
const PERMISSIONS: [(char, &str, &str); 14] = [
    ('r', "read", "list"),
    ('w', "write", "add_file"),
    ('x', "execute", "search"),
    ('p', "append", "add_subdirectory"),
    ('d', "delete", ""),
    ('D', "delete_child", ""),
    ('a', "readattr", ""),
    ('A', "writeattr", ""),
    ('R', "readextattr", ""),
    ('W', "writeextattr", ""),
    ('c', "readsecurity", ""),
    ('C', "writesecurity", ""),
    ('o', "chown", ""),
    ('s', "synchronize", ""),
];
const FLAGS: [(char, &str, &str); 5] = [
    ('f', "file_inherit", ""),
    ('d', "directory_inherit", ""),
    ('i', "only_inherit", ""),
    ('n', "limit_inherit", ""),
    ('I', "inherited", ""),
];
/// The first line of a list, and all of an empty one.
const HEADER: &str = "!#acl 1\n";

const EXTENDED: c_uint = 0x100;

unsafe extern "C" {
    fn acl_get_fd_np(file: c_int, kind: c_uint) -> *mut c_void;
    fn acl_get_link_np(path: *const c_char, kind: c_uint) -> *mut c_void;
    fn acl_set_fd_np(file: c_int, acl: *mut c_void, kind: c_uint) -> c_int;
    fn acl_to_text(acl: *mut c_void, length: *mut libc::ssize_t) -> *mut c_char;
    fn acl_from_text(text: *const c_char) -> *mut c_void;
    fn acl_free(object: *mut c_void) -> c_int;
}

/// Something that the ACL functions allocated.
struct Owned(*mut c_void);

impl Owned {
    fn new(object: *mut c_void) -> io::Result<Self> {
        if object.is_null() {
            return Err(io::Error::last_os_error());
        }
        Ok(Self(object))
    }
}

impl Drop for Owned {
    fn drop(&mut self) {
        // SAFETY: it came from one of the functions above, and nothing else frees it.
        unsafe { acl_free(self.0) };
    }
}

/// The system's text for the list of `path`, or of `file` if it is open.
fn system_text(path: &Path, file: Option<&File>) -> io::Result<Option<String>> {
    // SAFETY: the descriptor is open, and the path ends in a zero.
    let acl = unsafe {
        match file {
            Some(file) => acl_get_fd_np(file.as_raw_fd(), EXTENDED),
            None => {
                let path = CString::new(path.as_os_str().as_bytes())?;
                acl_get_link_np(path.as_ptr(), EXTENDED)
            }
        }
    };
    let acl = match Owned::new(acl) {
        Ok(acl) => acl,
        Err(error)
            if matches!(
                error.raw_os_error(),
                Some(libc::ENOENT | libc::EOPNOTSUPP | libc::ENOTSUP)
            ) =>
        {
            return Ok(None);
        }
        Err(error) => return Err(error),
    };
    // SAFETY: the list is live, and the text ends in a zero and is freed after it is copied.
    let text = unsafe {
        let text = Owned::new(acl_to_text(acl.0, ptr::null_mut()).cast())?;
        CStr::from_ptr(text.0.cast()).to_string_lossy().into_owned()
    };
    Ok(Some(text))
}

/// The list of `path`, or of `file` if it is open, for a file with `mode`.
pub(crate) fn read(path: &Path, file: Option<&File>, mode: u32) -> io::Result<Option<Vec<u8>>> {
    let Some(text) = system_text(path, file)? else {
        return Ok(None);
    };
    let list = to_ace(&text, mode)
        .ok_or_else(|| io::Error::other("the system describes its ACL in an unknown way"))?;
    Ok(list.map(String::into_bytes))
}

/// NFSv4 text for the system's, or `None` inside when it has no entries.
fn to_ace(text: &str, mode: u32) -> Option<Option<String>> {
    let mut entries = Vec::new();
    for line in text.lines().skip(1) {
        let mut fields = line.split(':');
        let kind = fields.next()?;
        let (uuid, name, id) = (fields.next()?, fields.next()?, fields.next()?);
        let mut flags = fields.next()?.split(',');
        let effect = flags.next()?;
        // Without an account here, only this says who it is.
        let name = if name.is_empty() { uuid } else { name };
        let mut entry = format!("{kind}:{name}:");
        entry.push_str(&letters(&PERMISSIONS, fields.next()?.split(','))?);
        entry.push(':');
        entry.push_str(&letters(&FLAGS, flags)?);
        write!(entry, ":{effect}").ok()?;
        if !id.is_empty() {
            write!(entry, ":{id}").ok()?;
        }
        entries.push(entry);
    }
    if entries.is_empty() {
        return Some(None);
    }
    entries.extend(of_mode(mode));
    Some(Some(entries.join(",")))
}

fn letters<'a>(
    table: &[(char, &str, &str)],
    words: impl Iterator<Item = &'a str>,
) -> Option<String> {
    let words: Vec<&str> = words.filter(|word| !word.is_empty()).collect();
    let matches = |entry: &(char, &str, &str), word: &str| word == entry.1 || word == entry.2;
    let known = |word: &&str| table.iter().any(|entry| matches(entry, word));
    words.iter().all(known).then(|| {
        table
            .iter()
            .filter(|entry| words.iter().any(|word| matches(entry, word)))
            .map(|entry| entry.0)
            .collect()
    })
}

/// What `mode` allows, as entries.
fn of_mode(mode: u32) -> Vec<String> {
    let bits = |shift: u32| mode >> shift & 7;
    let (owner, group, other) = (bits(6), bits(3), bits(0));
    let letters = |bits: u32| {
        [(4, "r"), (2, "w"), (1, "x"), (2, "p")]
            .into_iter()
            .filter(|(bit, _)| bits & bit != 0)
            .map(|(_, letter)| letter)
            .collect::<String>()
    };
    let mut entries = Vec::new();
    // The first entry that matches counts, so what others may but these may not comes first.
    for (who, denied) in [
        ("owner@", (group | other) & !owner),
        ("group@", other & !group),
    ] {
        if denied != 0 {
            entries.push(format!("{who}:{}::deny", letters(denied)));
        }
    }
    for (who, allowed, always) in [
        ("owner@", owner, "aARWcCos"),
        ("group@", group, "aRcs"),
        ("everyone@", other, "aRcs"),
    ] {
        entries.push(format!("{who}:{}{always}::allow", letters(allowed)));
    }
    entries
}

/// The system's text for `list`, which came with `mode`, and whether it says all that `list` does.
fn from_ace(list: &[u8], mode: u32) -> Result<(String, bool)> {
    let invalid = || Error::corrupt("invalid access control list");
    let list = std::str::from_utf8(list).map_err(|_| invalid())?;
    let of_mode = of_mode(mode);
    let mut complete = true;
    let mut text = HEADER.to_owned();
    for entry in list.split([',', '\n']).map(str::trim) {
        if entry.is_empty() || of_mode.iter().any(|known| known == entry) {
            continue;
        }
        let mut fields = entry.split(':');
        let kind = match fields.next() {
            Some("user") => NameKind::User,
            Some("group") => NameKind::Group,
            Some("owner@" | "group@" | "everyone@") => {
                complete = false;
                continue;
            }
            _ => return Err(invalid()),
        };
        let mut next = || fields.next().ok_or_else(invalid);
        let (name, permissions, flags, effect) = (next()?, next()?, next()?, next()?);
        let id = fields.next().and_then(|id| id.parse().ok());
        let Some(uuid) = account(kind, name, id) else {
            complete = false;
            continue;
        };
        if !matches!(effect, "allow" | "deny") {
            // The system can't log what someone does.
            complete = false;
            continue;
        }
        let mut words = |table: &[(char, &'static str, &str)], letters: &str| {
            let mut words = Vec::new();
            for letter in letters.chars().filter(|&letter| letter != '-') {
                match table.iter().find(|entry| entry.0 == letter) {
                    Some(entry) => words.push(entry.1),
                    None => complete = false,
                }
            }
            words
        };
        let permissions = words(&PERMISSIONS, permissions).join(",");
        let mut effects = vec![effect];
        effects.extend(words(&FLAGS, flags));
        let kind = match kind {
            NameKind::User => "user",
            NameKind::Group => "group",
        };
        let effects = effects.join(",");
        writeln!(text, "{kind}:{uuid}:::{effects}:{permissions}").expect("a string takes all");
    }
    Ok((text, complete))
}

/// The UUID of an account: by its name if it is here, then by its number.
fn account(kind: NameKind, name: &str, id: Option<u32>) -> Option<String> {
    let is_uuid = name.len() == 36
        && name.bytes().enumerate().all(|(at, byte)| match at {
            8 | 13 | 18 | 23 => byte == b'-',
            _ => byte.is_ascii_hexdigit(),
        });
    if is_uuid {
        return Some(name.to_owned());
    }
    let id = local_id(name.as_bytes(), kind)
        .or(id)
        .or_else(|| name.parse().ok())?;
    let mut uuid = [0u8; 16];
    unsafe extern "C" {
        fn mbr_uid_to_uuid(id: libc::uid_t, uuid: *mut u8) -> c_int;
        fn mbr_gid_to_uuid(id: libc::gid_t, uuid: *mut u8) -> c_int;
    }
    // SAFETY: both write 16 bytes. They make up a UUID for a number without an account.
    let failed = unsafe {
        match kind {
            NameKind::User => mbr_uid_to_uuid(id, uuid.as_mut_ptr()),
            NameKind::Group => mbr_gid_to_uuid(id, uuid.as_mut_ptr()),
        }
    };
    (failed == 0).then(|| {
        let mut text = String::new();
        for (at, byte) in uuid.iter().enumerate() {
            if matches!(at, 4 | 6 | 8 | 10) {
                text.push('-');
            }
            write!(text, "{byte:02X}").expect("a string takes all");
        }
        text
    })
}

fn set(file: &File, text: &str) -> io::Result<()> {
    let text = CString::new(text)?;
    // SAFETY: the text ends in a zero, the descriptor is open and the list is live.
    unsafe {
        let acl = Owned::new(acl_from_text(text.as_ptr()))?;
        if acl_set_fd_np(file.as_raw_fd(), acl.0, EXTENDED) != 0 {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(())
}

/// Give `file` the list that a file with `mode` came with. False if a part of it means nothing here.
pub(crate) fn restore(file: &File, list: &[u8], mode: u32) -> Result<bool> {
    let (text, complete) = from_ace(list, mode)?;
    if text != HEADER {
        set(file, &text)?;
    }
    Ok(complete)
}

/// Take away what `file` got from the folder it was made in.
pub(crate) fn clear(file: &File) -> io::Result<()> {
    if system_text(Path::new(""), Some(file))?.is_some() {
        set(file, HEADER)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const UNKNOWN: &str = "01234567-89AB-CDEF-0123-456789ABCDEF";

    #[test]
    fn the_text_is_what_bsdtar_writes_and_comes_back() {
        let system = format!(
            "{HEADER}group:ABCDEFAB-CDEF-ABCD-EFAB-CDEF0000000C:everyone:12:deny:write,delete\n\
             user:{UNKNOWN}:::allow,file_inherit,inherited:read,add_subdirectory\n"
        );
        let text = to_ace(&system, 0o644).unwrap().unwrap();
        assert_eq!(
            text,
            format!(
                "group:everyone:wd::deny:12,user:{UNKNOWN}:rp:fI:allow,\
                 owner@:rwpaARWcCos::allow,group@:raRcs::allow,everyone@:raRcs::allow"
            )
        );
        let expected = format!(
            "{HEADER}group:ABCDEFAB-CDEF-ABCD-EFAB-CDEF0000000C:::deny:write,delete\n\
             user:{UNKNOWN}:::allow,file_inherit,inherited:read,append\n"
        );
        assert_eq!(
            from_ace(text.as_bytes(), 0o644).unwrap(),
            (expected.clone(), true)
        );
        // With another mode, the entries of the mode say something of their own.
        assert_eq!(from_ace(text.as_bytes(), 0o600).unwrap(), (expected, false));
        assert_eq!(to_ace(HEADER, 0o644), Some(None));
        assert_eq!(to_ace("!#acl 1\nuser:::", 0o644), None);
        assert_eq!(of_mode(0o604)[0], "group@:r::deny");
    }

    #[test]
    fn damaged_lists_are_errors_and_unknown_accounts_are_left_out() {
        for bad in ["user", "user:a:r:f", "nobody:a:r::allow", "\u{fffd}"] {
            assert!(from_ace(bad.as_bytes(), 0).is_err(), "{bad}");
        }
        assert!(from_ace(b"\xff", 0).is_err());
        let (text, complete) = from_ace(b"user:no such account:r::allow", 0).unwrap();
        assert_eq!((&text[..], complete), (HEADER, false));
        let (text, complete) = from_ace(b"user:no such account:r::allow:54321", 0).unwrap();
        assert!(complete && text.contains("FFFFEEEE-DDDD-CCCC-BBBB-AAAA0000D431"));
        assert!(!from_ace(b"group:everyone:r:S:audit:12", 0).unwrap().1);
    }
}
