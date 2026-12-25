//! Optional AppleDouble metadata for native macOS ZIP jobs.

use std::cell::Cell;

thread_local! {
    static ENABLED: Cell<bool> = const { Cell::new(false) };
}

pub(crate) fn enabled() -> bool {
    ENABLED.get()
}

pub(crate) fn scope<T>(enabled: bool, run: impl FnOnce() -> T) -> T {
    struct Reset(bool);
    impl Drop for Reset {
        fn drop(&mut self) {
            ENABLED.set(self.0);
        }
    }
    let _reset = Reset(ENABLED.replace(enabled));
    run()
}

#[cfg(all(target_os = "macos", feature = "libarchive"))]
mod native {
    use crate::{Error, Result};
    use std::ffi::OsString;
    use std::fs::File;
    use std::io::{self, Seek, Write};
    use std::os::fd::AsRawFd;
    use std::path::{Path, PathBuf};

    /// The ZIP backend's own AppleDouble read limit.
    pub(crate) const MAXIMUM_BYTES: u64 = 10 << 20;

    /// The ZIP member name used by macOS Archive Utility for this metadata.
    pub(crate) fn sidecar_name(member: &Path) -> Option<PathBuf> {
        let leaf = member.file_name()?;
        let mut name = OsString::from("._");
        name.push(leaf);
        let mut path = PathBuf::from("__MACOSX");
        if let Some(parent) = member.parent() {
            path.push(parent);
        }
        path.push(name);
        Some(path)
    }

    pub(crate) fn is_sidecar(member: &Path) -> bool {
        member.starts_with("__MACOSX")
            && member
                .file_name()
                .is_some_and(|name| name.as_encoded_bytes().starts_with(b"._"))
    }

    /// Serialize the ACL and extended metadata of an open source file.
    pub(crate) fn pack(source: &File, output: &mut File) -> Result<u64> {
        crate::check_interrupt()?;
        let flags = libc::COPYFILE_ACL | libc::COPYFILE_XATTR;
        output.set_len(0)?;
        output.rewind()?;
        copy(source, output, flags | libc::COPYFILE_PACK)?;
        crate::check_interrupt()?;
        let len = output.metadata()?.len();
        crate::limits::check(len, MAXIMUM_BYTES, "AppleDouble metadata bytes")?;
        output.rewind()?;
        Ok(len)
    }

    /// Apply AppleDouble metadata to a file opened by the confined extractor.
    pub(crate) fn unpack(data: &[u8], destination: &File) -> Result<()> {
        crate::limits::check(
            data.len() as u64,
            MAXIMUM_BYTES,
            "AppleDouble metadata bytes",
        )?;
        if !data.starts_with(&[0, 5, 0x16, 7]) {
            return Err(Error::corrupt("invalid AppleDouble metadata"));
        }
        let mut input = tempfile::tempfile()?;
        input.write_all(data)?;
        input.rewind()?;
        copy(
            &input,
            destination,
            libc::COPYFILE_UNPACK | libc::COPYFILE_ACL | libc::COPYFILE_XATTR,
        )?;
        Ok(())
    }

    fn copy(source: &File, target: &File, flags: libc::copyfile_flags_t) -> io::Result<i32> {
        // SAFETY: both file descriptors stay open, and a null state requests
        // copyfile's default state for the duration of the call.
        let result = unsafe {
            libc::fcopyfile(
                source.as_raw_fd(),
                target.as_raw_fd(),
                std::ptr::null_mut(),
                flags,
            )
        };
        if result < 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(result)
        }
    }
}

#[cfg(all(target_os = "macos", feature = "libarchive"))]
pub(crate) use native::*;

/// The names that bsdtar has for file flags, in its order.
#[cfg(target_os = "macos")]
const PAX_FLAGS: [(&[u8], u32); 8] = [
    (b"sappnd", libc::SF_APPEND),
    (b"schg", libc::SF_IMMUTABLE),
    (b"arch", libc::SF_ARCHIVED),
    (b"uappnd", libc::UF_APPEND),
    (b"uchg", libc::UF_IMMUTABLE),
    (b"nodump", libc::UF_NODUMP),
    (b"opaque", libc::UF_OPAQUE),
    (b"hidden", libc::UF_HIDDEN),
];

/// The flags that anyone can set and that don't get in the way.
#[cfg(target_os = "macos")]
const EVERYDAY_FLAGS: u32 = libc::UF_NODUMP | libc::UF_HIDDEN;
#[cfg(target_os = "macos")]
const ADMIN_FLAGS: u32 = libc::SF_APPEND | libc::SF_IMMUTABLE | libc::SF_ARCHIVED;
/// The flags that stop later changes, or that only root can set. They come last.
#[cfg(target_os = "macos")]
const LAST_FLAGS: u32 = ADMIN_FLAGS | libc::UF_APPEND | libc::UF_IMMUTABLE;

/// The names of the flags of a file, all that can be restored or those for every day.
#[cfg(target_os = "macos")]
pub(crate) fn pax_flags(metadata: &std::fs::Metadata, all: bool) -> Option<Vec<u8>> {
    use std::os::macos::fs::MetadataExt;

    let flags = metadata.st_flags() & if all { u32::MAX } else { EVERYDAY_FLAGS };
    let names: Vec<&[u8]> = PAX_FLAGS
        .iter()
        .filter(|(_, bit)| flags & bit != 0)
        .map(|(name, _)| *name)
        .collect();
    (!names.is_empty()).then(|| names.join(&b","[..]))
}

/// The flags to restore at once, and those that come last. The second are zero unless `all`.
#[cfg(target_os = "macos")]
pub(crate) fn parse_pax_flags(value: &[u8], all: bool) -> (u32, u32) {
    let flags = value
        .split(|&byte| byte == b',')
        .filter_map(|word| PAX_FLAGS.iter().find(|(name, _)| *name == word))
        .fold(0, |flags, (_, bit)| flags | bit);
    if all {
        (flags & !LAST_FLAGS, flags & LAST_FLAGS)
    } else {
        (flags & EVERYDAY_FLAGS, 0)
    }
}

#[cfg(target_os = "macos")]
fn change_flags(file: &std::fs::File, remove: u32, add: u32) -> std::io::Result<()> {
    use std::os::fd::AsRawFd;
    use std::os::macos::fs::MetadataExt;

    let current = file.metadata()?.st_flags();
    let next = (current & !remove) | add;
    // SAFETY: file still owns the confined destination descriptor.
    if current != next && unsafe { libc::fchflags(file.as_raw_fd(), next) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(target_os = "macos")]
pub(crate) fn restore_flags(file: &std::fs::File, flags: u32) -> crate::Result<()> {
    use crate::error::Context;
    change_flags(file, EVERYDAY_FLAGS, flags).context("restoring BSD file flags")
}

/// What a file or folder gets when everything else about it is done.
#[cfg(target_os = "macos")]
#[derive(Clone, Default)]
pub(crate) struct Last {
    /// Its ACL, which can deny the owner what restoring needs.
    pub acl: Option<Vec<u8>>,
    /// Flags against changes.
    pub flags: u32,
}

#[cfg(target_os = "macos")]
impl Last {
    pub fn is_empty(&self) -> bool {
        self.acl.is_none() && self.flags == 0
    }

    /// False if the system didn't take all of it.
    pub fn apply(&self, file: &std::fs::File, mode: u32) -> bool {
        let acl = self
            .acl
            .as_deref()
            .is_none_or(|acl| crate::macos_acl::restore(file, acl, mode).unwrap_or(false));
        // Only root can set some of them.
        let flags = change_flags(file, 0, self.flags).is_ok();
        if !flags {
            let _ = change_flags(file, 0, self.flags & !ADMIN_FLAGS);
        }
        acl && flags
    }
}

/// Say when the open file, or `name` in the open folder, was made. A link isn't followed.
#[cfg(target_os = "macos")]
pub(crate) fn set_created(
    file: std::os::fd::BorrowedFd<'_>,
    name: Option<&std::ffi::CStr>,
    time: filetime::FileTime,
) -> std::io::Result<()> {
    use std::os::fd::AsRawFd;

    let mut time = libc::timespec {
        tv_sec: time.unix_seconds() as _,
        tv_nsec: time.nanoseconds() as _,
    };
    // SAFETY: zeros are valid for all of it. The buffer has the one attribute that the list names, and
    // both live for the call.
    let result = unsafe {
        let mut attributes: libc::attrlist = std::mem::zeroed();
        attributes.bitmapcount = libc::ATTR_BIT_MAP_COUNT;
        attributes.commonattr = libc::ATTR_CMN_CRTIME;
        let list = (&raw mut attributes).cast();
        let buffer = (&raw mut time).cast();
        let size = size_of::<libc::timespec>();
        match name {
            None => libc::fsetattrlist(file.as_raw_fd(), list, buffer, size, 0),
            Some(name) => libc::setattrlistat(
                file.as_raw_fd(),
                name.as_ptr(),
                list,
                buffer,
                size,
                libc::FSOPT_NOFOLLOW,
            ),
        }
    };
    if result != 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}
