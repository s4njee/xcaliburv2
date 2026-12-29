//! Short texts that are kept beside a file's or folder's contents, in a named NTFS stream: its
//! tags, comment and rating.

use std::ffi::OsString;
use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::AsRawHandle;
use std::path::{Component, Path};

use windows_sys::Win32::Foundation::{
    ERROR_FILE_NOT_FOUND, ERROR_INVALID_NAME, ERROR_PATH_NOT_FOUND,
};
use windows_sys::Win32::Storage::FileSystem::{
    DELETE, FILE_BASIC_INFO, FILE_DISPOSITION_INFO, FILE_FLAG_BACKUP_SEMANTICS,
    FILE_FLAG_OPEN_NO_RECALL, FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ,
    FILE_SHARE_WRITE, FILE_WRITE_ATTRIBUTES, FileBasicInfo, FileDispositionInfo,
    SetFileInformationByHandle,
};
use windows_sys::Win32::System::SystemServices::FILE_NAMED_STREAMS;

use crate::file_identity::MetadataHandle;

/// Linux takes no more in one attribute either.
const MOST: u64 = 64 * 1024;

/// The stream `name` of `path`, following links. An oversized stream is an error.
/// What is only online is not downloaded for it.
pub fn read(path: &Path, name: &str) -> io::Result<Option<Vec<u8>>> {
    let opened = OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
        .custom_flags(FILE_FLAG_OPEN_NO_RECALL)
        .open(stream(path, name)?);
    let file = match opened {
        Ok(file) => file,
        Err(error) if is_missing(&error) => return Ok(None),
        Err(error) => return Err(error),
    };
    let mut text = Vec::new();
    file.take(MOST + 1).read_to_end(&mut text)?;
    if text.len() as u64 > MOST {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "The Windows stream is too long",
        ));
    }
    Ok(Some(text))
}

/// Replace the stream; nothing removes it. The date of the last change stays, since the contents
/// do.
pub fn write(path: &Path, name: &str, text: &[u8]) -> io::Result<()> {
    let stream = stream(path, name)?;
    if text.len() as u64 > MOST {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "it is too long",
        ));
    }
    // Without sharing its deletion, the item stays while this is open. Opening a stream would
    // make a new file otherwise.
    let item = MetadataHandle(
        OpenOptions::new()
            .access_mode(FILE_READ_ATTRIBUTES)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_NO_RECALL)
            .open(whole(path))?,
    );
    if item.volume_info()?.1 & FILE_NAMED_STREAMS == 0 {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "this disk can't keep it",
        ));
    }
    if text.is_empty() {
        return clear_stream(&item, &stream);
    }
    let mut file = OpenOptions::new()
        .access_mode(
            FILE_READ_ATTRIBUTES
                | FILE_WRITE_ATTRIBUTES
                | windows_sys::Win32::Foundation::GENERIC_WRITE,
        )
        .share_mode(FILE_SHARE_READ)
        .create(true)
        .truncate(false)
        .write(true)
        .custom_flags(FILE_FLAG_OPEN_NO_RECALL)
        .open(stream)?;
    same_item(&item, &file)?;
    // Nothing done through this handle sets the date.
    set_last_write(&file, -1)?;
    file.write_all(text)?;
    file.set_len(text.len() as u64)
}

fn same_item(item: &MetadataHandle, stream: &File) -> io::Result<()> {
    let expected = item.stamp()?;
    let live = MetadataHandle(stream.try_clone()?).stamp()?;
    if expected.volume_guid.is_none()
        || !expected.reliability.is_tracked()
        || !live.reliability.is_tracked()
        || expected.file_id != live.file_id
        || expected.volume_guid != live.volume_guid
    {
        return Err(io::Error::other(
            "The Windows stream is on a different or unverified item",
        ));
    }
    Ok(())
}

fn clear_stream(item: &MetadataHandle, path: &std::ffi::OsStr) -> io::Result<()> {
    let opened = OpenOptions::new()
        .access_mode(DELETE | FILE_READ_ATTRIBUTES | FILE_WRITE_ATTRIBUTES)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
        .custom_flags(FILE_FLAG_OPEN_NO_RECALL)
        .open(path);
    let stream = match opened {
        Ok(stream) => stream,
        Err(error) if is_missing(&error) => return Ok(()),
        Err(error) => return Err(error),
    };
    same_item(item, &stream)?;
    set_last_write(&stream, -1)?;
    let disposition = FILE_DISPOSITION_INFO { DeleteFile: true };
    // SAFETY: the verified named stream handle has DELETE access and the input layout matches.
    let done = unsafe {
        SetFileInformationByHandle(
            stream.as_raw_handle(),
            FileDispositionInfo,
            (&raw const disposition).cast(),
            size_of::<FILE_DISPOSITION_INFO>() as u32,
        )
    };
    if done == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

fn set_last_write(file: &File, time: i64) -> io::Result<()> {
    let basic = FILE_BASIC_INFO {
        LastWriteTime: time,
        ..Default::default()
    };
    // SAFETY: a live handle that may write attributes, and an input of the size that is said.
    let done = unsafe {
        SetFileInformationByHandle(
            file.as_raw_handle(),
            FileBasicInfo,
            (&raw const basic).cast(),
            size_of::<FILE_BASIC_INFO>() as u32,
        )
    };
    if done == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

fn whole(path: &Path) -> OsString {
    OsString::from_wide(&crate::names::verbatim(path))
}

fn stream(path: &Path, name: &str) -> io::Result<OsString> {
    // `C:name` and `a:name` would be something else altogether.
    if !path.is_absolute() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Expected an absolute path",
        ));
    }
    if name.is_empty()
        || !name.bytes().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'_' | b'-'))
        || path.components().any(|part| {
            matches!(part, Component::Normal(leaf) if leaf.encode_wide().any(|c| c == 0 || c == u16::from(b':')))
        })
    {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "Invalid Windows stream name"));
    }
    let mut stream = whole(path);
    stream.push(":");
    stream.push(name);
    Ok(stream)
}

/// There is no such stream, or no such item. FAT takes the name itself for a mistake.
fn is_missing(error: &io::Error) -> bool {
    matches!(
        error.raw_os_error().map(|code| code as u32),
        Some(ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND | ERROR_INVALID_NAME)
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn a_text_is_kept_beside_the_contents() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let file = temp.path().join("dots. ");
        fs::write(whole(&file), b"contents")?;
        let folder = temp.path().join("folder");
        fs::create_dir(&folder)?;
        for path in [&file, &folder, temp.path()] {
            assert_eq!(read(path, "xdg.tags")?, None);
            write(path, "xdg.tags", b"")?;
            let before = fs::metadata(whole(path))?.modified()?;
            std::thread::sleep(std::time::Duration::from_millis(30));
            write(path, "xdg.tags", b"Invoice,2026")?;
            assert_eq!(read(path, "xdg.tags")?.unwrap(), b"Invoice,2026");
            write(path, "xdg.tags", b"Tax")?;
            assert_eq!(read(path, "xdg.tags")?.unwrap(), b"Tax");
            assert_eq!(read(path, "xdg.comment")?, None);
            assert_eq!(fs::metadata(whole(path))?.modified()?, before, "{path:?}");
            write(path, "xdg.tags", b"")?;
            assert_eq!(read(path, "xdg.tags")?, None);
            assert_eq!(fs::metadata(whole(path))?.modified()?, before, "{path:?}");
        }
        assert_eq!(fs::read(whole(&file))?, b"contents");
        Ok(())
    }

    #[test]
    fn nothing_is_made_for_it() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let none = temp.path().join("none");
        assert_eq!(read(&none, "xdg.tags")?, None);
        assert!(write(&none, "xdg.tags", b"Tax").is_err());
        assert!(write(&none, "xdg.tags", b"").is_err());
        assert!(!none.exists());
        assert!(write(temp.path(), "xdg.tags", &vec![b'x'; 65_537]).is_err());
        assert!(write(Path::new("a"), "xdg.tags", b"Tax").is_err());

        let locked = temp.path().join("read only");
        fs::write(&locked, b"x")?;
        let mut rights = fs::metadata(&locked)?.permissions();
        rights.set_readonly(true);
        fs::set_permissions(&locked, rights.clone())?;
        let error = write(&locked, "xdg.tags", b"Tax").unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
        #[expect(
            clippy::permissions_set_readonly_false,
            reason = "to clean up on Windows"
        )]
        rights.set_readonly(false);
        fs::set_permissions(&locked, rights)
    }

    #[test]
    fn a_stream_name_cannot_address_the_main_data_stream() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let file = temp.path().join("item");
        fs::write(&file, b"contents")?;
        for name in ["", ":$DATA", "xdg.tags:$DATA", "other\\file", "xdg.tags\0"] {
            assert_eq!(
                write(&file, name, b"other").unwrap_err().kind(),
                io::ErrorKind::InvalidInput
            );
            assert_eq!(
                write(&file, name, b"").unwrap_err().kind(),
                io::ErrorKind::InvalidInput
            );
        }
        let mut named = file.as_os_str().to_owned();
        named.push(":xdg.tags");
        assert_eq!(
            write(Path::new(&named), "xdg.tags", b"other")
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidInput
        );
        assert_eq!(fs::read(&file)?, b"contents");
        Ok(())
    }

    #[test]
    fn a_file_in_use_can_still_be_tagged() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let file = temp.path().join("open");
        let mut open = File::create(&file)?;
        open.write_all(b"half")?;
        write(&file, "xdg.tags", b"Tax")?;
        open.write_all(b" and half")?;
        drop(open);
        assert_eq!(read(&file, "xdg.tags")?.unwrap(), b"Tax");
        assert_eq!(fs::read(&file)?, b"half and half");
        Ok(())
    }
}
