//! Shell Links, written to and read from in-memory COM streams, never at an unchecked pathname.
//! Reading one takes its word for where it leads: nothing is resolved, searched for or asked of
//! a server.

use std::{
    ffi::OsString,
    fs, io,
    io::Read as _,
    os::windows::ffi::{OsStrExt, OsStringExt},
    path::{Path, PathBuf},
    ptr,
};
use windows::{
    Win32::{
        Foundation::HGLOBAL,
        Storage::FileSystem::{FILE_ATTRIBUTE_DIRECTORY, WIN32_FIND_DATAW},
        System::Com::{
            CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
            CoUninitialize, IPersistStream, STREAM_SEEK_SET,
            StructuredStorage::CreateStreamOnHGlobal,
        },
        UI::Shell::{IShellLinkW, SLGP_RAWPATH, ShellLink},
    },
    core::{Interface, PCWSTR},
};

/// Larger ones aren't read.
pub const MAX_SHORTCUT: usize = 256 * 1024;

/// Where a shortcut leads, as it says itself.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Target {
    pub path: PathBuf,
    pub directory: bool,
}

/// Where each of these `.lnk` files leads. `None`: it can't be read, or leads to no path.
pub fn targets(files: &[PathBuf]) -> io::Result<Vec<Option<Target>>> {
    on_sta(|| {
        Ok(files
            .iter()
            .map(|file| target(file).ok().flatten())
            .collect())
    })
}

fn target(file: &Path) -> io::Result<Option<Target>> {
    let mut bytes = Vec::new();
    fs::File::open(file)?
        .take(MAX_SHORTCUT as u64 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > MAX_SHORTCUT {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let link = load(&bytes)?;
    let mut path = [0u16; 260];
    let mut found = WIN32_FIND_DATAW::default();
    // SAFETY: both are writable outputs of the sizes the call expects. This never resolves.
    unsafe { link.GetPath(&mut path, &mut found, 0) }.map_err(com)?;
    let len = path.iter().position(|&unit| unit == 0).unwrap_or(0);
    let path = PathBuf::from(OsString::from_wide(&path[..len]));
    Ok(path.is_absolute().then_some(Target {
        path,
        directory: found.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY.0 != 0,
    }))
}

fn load(bytes: &[u8]) -> io::Result<IShellLinkW> {
    let link = new_link()?;
    let persist: IPersistStream = link.cast().map_err(com)?;
    // SAFETY: a null HGLOBAL asks for a new stream that owns its storage. All are live on this
    // STA, and bytes is readable for its length.
    unsafe {
        let stream = CreateStreamOnHGlobal(HGLOBAL::default(), true).map_err(com)?;
        stream
            .Write(bytes.as_ptr().cast(), bytes.len() as u32, None)
            .ok()
            .map_err(com)?;
        stream.Seek(0, STREAM_SEEK_SET, None).map_err(com)?;
        persist.Load(&stream).map_err(com)?;
    }
    Ok(link)
}

/// Run on a thread of its own, set up for the Shell.
fn on_sta<T: Send>(work: impl FnOnce() -> io::Result<T> + Send) -> io::Result<T> {
    std::thread::scope(|scope| {
        scope
            .spawn(move || {
                // SAFETY: this is a new thread and the reserved argument to COM must be null.
                unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok() }.map_err(com)?;
                let _sta = Sta;
                work()
            })
            .join()
            .map_err(|_| io::Error::other("Windows shortcut worker panicked"))?
    })
}

fn new_link() -> io::Result<IShellLinkW> {
    // SAFETY: instantiate the built-in in-process Shell Link on our initialized STA,
    // with no outer aggregator. All interfaces are released before leaving the STA.
    unsafe { CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER) }.map_err(com)
}

/// A `.lnk` file that leads to `path`.
pub fn encode(path: &Path) -> io::Result<Vec<u8>> {
    let units = checked(path)?;
    on_sta(|| encode_sta(&new_link()?, units))
}

/// The `.lnk` file `bytes`, leading to `path` instead. Its other settings, such as its icon and the
/// keys that open it, stay.
pub fn repoint(bytes: &[u8], path: &Path) -> io::Result<Vec<u8>> {
    let units = checked(path)?;
    on_sta(|| encode_sta(&load(bytes)?, units))
}

fn checked(path: &Path) -> io::Result<Vec<u16>> {
    let units: Vec<_> = path.as_os_str().encode_wide().collect();
    if units.len() >= 260
        || units
            .iter()
            .any(|&unit| unit == 0 || unit == u16::from(b'%'))
    {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "The Windows Shell cannot safely represent this shortcut target",
        ));
    }
    Ok(units)
}

struct Sta;
impl Drop for Sta {
    fn drop(&mut self) {
        // SAFETY: only created after successful CoInitializeEx, on this same worker thread.
        unsafe { CoUninitialize() };
    }
}

fn encode_sta(link: &IShellLinkW, mut target: Vec<u16>) -> io::Result<Vec<u8>> {
    target.push(0);
    // SAFETY: target is an initialized, NUL-terminated UTF-16 string for the whole call.
    unsafe { link.SetPath(PCWSTR(target.as_ptr())) }.map_err(com)?;
    let mut actual = [0u16; 260];
    // SAFETY: actual is a writable output buffer, with no optional find-data output.
    // GetPath asks only for the raw stored spelling. Never call Resolve.
    unsafe { link.GetPath(&mut actual, ptr::null_mut(), SLGP_RAWPATH.0 as u32) }.map_err(com)?;
    if target.len() > actual.len() || actual[..target.len()] != target {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "The Windows Shell did not preserve the shortcut target",
        ));
    }
    let persist: IPersistStream = link.cast().map_err(com)?;
    // SAFETY: null HGLOBAL asks the API to allocate a new stream and own its storage.
    let stream = unsafe { CreateStreamOnHGlobal(HGLOBAL::default(), true) }.map_err(com)?;
    // SAFETY: both interfaces are live on this STA. Save touches only the memory stream.
    unsafe {
        persist.Save(&stream, false).map_err(com)?;
        stream.Seek(0, STREAM_SEEK_SET, None).map_err(com)?;
    }
    let mut bytes = vec![0; MAX_SHORTCUT + 1];
    let mut read = 0;
    // SAFETY: the stream remains live and all outputs are writable for their stated sizes.
    unsafe {
        stream
            .Read(
                bytes.as_mut_ptr().cast(),
                bytes.len() as u32,
                Some(&mut read),
            )
            .ok()
    }
    .map_err(com)?;
    if read < 76 || read as usize > MAX_SHORTCUT || bytes[..4] != [76, 0, 0, 0] {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Invalid Windows Shell Link stream",
        ));
    }
    bytes.truncate(read as usize);
    Ok(bytes)
}

fn com(error: windows::core::Error) -> io::Error {
    let code = error.code().0 as u32;
    if code >> 16 == 0x8007 {
        io::Error::from_raw_os_error((code & 0xffff) as i32)
    } else {
        io::Error::other(error.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_shortcut_says_where_it_leads_without_looking() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        // The Shell spells names like `RUNNER~1` out, so start from the full ones.
        let folder = fs::canonicalize(temp.path())?;
        let folder = Path::new(folder.to_str().unwrap().trim_start_matches(r"\\?\"));
        let there = folder.join("Été 雪.txt");
        fs::write(&there, b"x")?;
        let gone = PathBuf::from(r"\\no-such-server.invalid\share\file.txt");
        let links = ["there", "folder", "gone", "broken", "missing"]
            .map(|name| folder.join(name).with_extension("lnk"));
        fs::write(&links[0], encode(&there)?)?;
        fs::write(&links[1], encode(folder)?)?;
        fs::write(&links[2], encode(&gone)?)?;
        fs::write(&links[3], b"not a shortcut")?;
        let found = targets(&links)?;
        let file = |path: &Path| {
            Some(Target {
                path: path.to_owned(),
                directory: false,
            })
        };
        assert_eq!(found[0], file(&there));
        assert_eq!(found[1].as_ref().unwrap().path, folder);
        assert!(found[1].as_ref().unwrap().directory);
        assert_eq!(found[2], file(&gone));
        assert_eq!(found[3..], [None, None]);

        // Another target, and back to a file. The rest of a shortcut stays.
        let mut old = fs::read(&links[1])?;
        // Windows keeps the mark of a folder if the new target can't be found, so that isn't asked.
        for (to, directory) in [
            (&there, Some(false)),
            (&folder.to_owned(), Some(true)),
            (&gone, None),
        ] {
            old = repoint(&old, to)?;
            fs::write(&links[1], &old)?;
            let found = targets(&links[1..2])?.remove(0).unwrap();
            assert_eq!(&found.path, to);
            assert!(directory.is_none_or(|directory| found.directory == directory));
        }
        assert!(repoint(b"not a shortcut", &there).is_err());
        Ok(())
    }
}
