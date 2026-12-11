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

    pub(crate) fn maximum_bytes() -> u64 {
        // Match the ZIP backend’s AppleDouble read limit.
        let default = 10 << 20;
        crate::limits::active().map_or(default, |limits| default.min(limits.temporary_bytes))
    }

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
        crate::limits::check(len, maximum_bytes(), "AppleDouble metadata bytes")?;
        output.rewind()?;
        Ok(len)
    }

    /// Apply AppleDouble metadata to a file opened by the confined extractor.
    pub(crate) fn unpack(data: &[u8], destination: &File) -> Result<()> {
        crate::limits::check(
            data.len() as u64,
            maximum_bytes(),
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

#[cfg(target_os = "macos")]
const PAX_FLAGS: [(&[u8], u32); 2] = [(b"nodump", libc::UF_NODUMP), (b"hidden", libc::UF_HIDDEN)];

#[cfg(target_os = "macos")]
pub(crate) fn pax_flags(metadata: &std::fs::Metadata) -> Option<&'static [u8]> {
    use std::os::macos::fs::MetadataExt;

    match (
        metadata.st_flags() & libc::UF_NODUMP != 0,
        metadata.st_flags() & libc::UF_HIDDEN != 0,
    ) {
        (true, true) => Some(b"nodump,hidden"),
        (true, false) => Some(b"nodump"),
        (false, true) => Some(b"hidden"),
        (false, false) => None,
    }
}

#[cfg(target_os = "macos")]
pub(crate) fn parse_pax_flags(value: &[u8]) -> u32 {
    value
        .split(|&byte| byte == b',')
        .filter_map(|word| PAX_FLAGS.iter().find(|(name, _)| *name == word))
        .fold(0, |flags, (_, bit)| flags | bit)
}

#[cfg(target_os = "macos")]
pub(crate) fn restore_flags(file: &std::fs::File, flags: u32) -> crate::Result<()> {
    use std::os::fd::AsRawFd;
    use std::os::macos::fs::MetadataExt;

    let current = file.metadata()?.st_flags();
    let supported = libc::UF_NODUMP | libc::UF_HIDDEN;
    let next = (current & !supported) | (flags & supported);
    // SAFETY: file still owns the confined destination descriptor.
    if current != next && unsafe { libc::fchflags(file.as_raw_fd(), next) } != 0 {
        use crate::error::Context;
        return Err(std::io::Error::last_os_error()).context("restoring BSD file flags");
    }
    Ok(())
}
