//! Create a Shell Link in an in-memory COM stream, never at an unchecked pathname.

use std::{io, os::windows::ffi::OsStrExt, path::Path, ptr};
use windows::{
    Win32::{
        Foundation::HGLOBAL,
        System::Com::{
            CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
            CoUninitialize, IPersistStream, STREAM_SEEK_SET,
            StructuredStorage::CreateStreamOnHGlobal,
        },
        UI::Shell::{IShellLinkW, SLGP_RAWPATH, ShellLink},
    },
    core::{Interface, PCWSTR},
};

pub(crate) fn encode(path: &Path) -> io::Result<Vec<u8>> {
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
    std::thread::scope(|scope| {
        scope
            .spawn(move || encode_sta(units))
            .join()
            .map_err(|_| io::Error::other("Windows shortcut worker panicked"))?
    })
}

struct Sta;
impl Drop for Sta {
    fn drop(&mut self) {
        // SAFETY: only created after successful CoInitializeEx, on this same worker thread.
        unsafe { CoUninitialize() };
    }
}

fn encode_sta(mut target: Vec<u16>) -> io::Result<Vec<u8>> {
    // SAFETY: this is a new thread and the reserved argument to COM must be null.
    unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok() }.map_err(com)?;
    let _sta = Sta;
    target.push(0);
    // SAFETY: instantiate the built-in in-process Shell Link on our initialized STA,
    // with no outer aggregator. All interfaces are released before leaving the STA.
    let link: IShellLinkW =
        unsafe { CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER) }.map_err(com)?;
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
    const MAX_SHORTCUT: usize = 256 * 1024;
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
