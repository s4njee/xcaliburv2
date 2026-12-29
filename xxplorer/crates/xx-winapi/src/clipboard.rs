//! Files on the clipboard as Explorer puts them there: a list of paths (`CF_HDROP`), whether
//! they were cut (`Preferred DropEffect`), and the Shell's own list of them (`Shell IDList Array`).

use std::ffi::{OsStr, OsString};
use std::io;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::PathBuf;
use std::ptr::null_mut;
use std::time::Duration;

use windows_sys::Win32::Foundation::{GlobalFree, HGLOBAL, HWND, POINT};
use windows_sys::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, GetClipboardSequenceNumber, OpenClipboard,
    RegisterClipboardFormatW, SetClipboardData,
};
use windows_sys::Win32::System::Memory::{
    GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock,
};
use windows_sys::Win32::System::Ole::{
    CF_DIB, CF_HDROP, CF_UNICODETEXT, DROPEFFECT_COPY, DROPEFFECT_LINK, DROPEFFECT_MOVE,
};
use windows_sys::Win32::UI::Shell::{DROPFILES, DragQueryFileW};

/// The clipboard, open on this thread until dropped.
struct Open;

impl Open {
    fn new() -> io::Result<Self> {
        Self::for_window(null_mut())
    }

    fn for_window(owner: HWND) -> io::Result<Self> {
        // Another program may have it for a moment.
        for _ in 0..20 {
            // SAFETY: the Shell validates an optional clipboard-owner window handle.
            if unsafe { OpenClipboard(owner) } != 0 {
                return Ok(Self);
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        Err(io::Error::last_os_error())
    }

    fn put(&self, format: u32, bytes: &[u8]) -> io::Result<()> {
        // SAFETY: the memory is ours until the clipboard takes it, locked while it is written, and
        // as long as what is copied to it.
        unsafe {
            let memory: HGLOBAL = GlobalAlloc(GMEM_MOVEABLE, bytes.len().max(1));
            if memory.is_null() {
                return Err(io::Error::last_os_error());
            }
            let to = GlobalLock(memory);
            if to.is_null() {
                let error = io::Error::last_os_error();
                GlobalFree(memory);
                return Err(error);
            }
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), to.cast(), bytes.len());
            GlobalUnlock(memory);
            if SetClipboardData(format, memory).is_null() {
                let error = io::Error::last_os_error();
                GlobalFree(memory);
                return Err(error);
            }
        }
        Ok(())
    }

    /// What is there in `format`, as it is. None if it isn't there.
    fn bytes(&self, format: u32) -> io::Result<Option<Vec<u8>>> {
        // SAFETY: the clipboard stays open, so its memory stays valid; it is locked while it is
        // read, and never read past its size.
        unsafe {
            let memory = GetClipboardData(format);
            if memory.is_null() {
                return Ok(None);
            }
            let start = GlobalLock(memory);
            if start.is_null() {
                return Err(io::Error::last_os_error());
            }
            let bytes = std::slice::from_raw_parts(start.cast::<u8>(), GlobalSize(memory)).to_vec();
            GlobalUnlock(memory);
            Ok(Some(bytes))
        }
    }

    fn empty(&self) -> io::Result<()> {
        // SAFETY: the clipboard is open on this thread.
        if unsafe { EmptyClipboard() } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
}

impl Drop for Open {
    fn drop(&mut self) {
        // SAFETY: opened on this thread; the type can't leave it unnoticed as it is never returned.
        unsafe { CloseClipboard() };
    }
}

const EFFECT: &str = "Preferred DropEffect";
const ID_LISTS: &str = "Shell IDList Array";

fn registered(name: &str) -> io::Result<u32> {
    let name: Vec<u16> = name.encode_utf16().chain([0]).collect();
    // SAFETY: the name is NUL-terminated.
    match unsafe { RegisterClipboardFormatW(name.as_ptr()) } {
        0 => Err(io::Error::last_os_error()),
        format => Ok(format),
    }
}

/// A list of files as `CF_HDROP` has it. No name may be empty or have a NUL.
pub(crate) fn drop_list<'a>(names: impl IntoIterator<Item = &'a OsStr>) -> Vec<u8> {
    let header = DROPFILES {
        pFiles: size_of::<DROPFILES>() as u32,
        pt: POINT { x: 0, y: 0 },
        fNC: 0,
        fWide: 1,
    };
    let mut bytes = Vec::new();
    bytes.extend(header.pFiles.to_ne_bytes());
    bytes.extend(header.pt.x.to_ne_bytes());
    bytes.extend(header.pt.y.to_ne_bytes());
    bytes.extend(header.fNC.to_ne_bytes());
    bytes.extend(header.fWide.to_ne_bytes());
    debug_assert_eq!(bytes.len(), size_of::<DROPFILES>());
    for name in names {
        bytes.extend(name.encode_wide().chain([0]).flat_map(u16::to_ne_bytes));
    }
    bytes.extend([0, 0]);
    bytes
}

/// Replace what is on the clipboard with files, for Explorer to paste too.
pub fn put_files(paths: &[PathBuf], cut: bool) -> io::Result<()> {
    put_file_list(paths, cut, null_mut(), None).map(drop)
}

/// A change counter for the clipboard, without reading its contents.
pub fn sequence() -> u32 {
    // SAFETY: reads a system counter and uses no arguments.
    unsafe { GetClipboardSequenceNumber() }
}

/// Offer local files as copies if the clipboard still has the observed sequence.
/// `owner` is the window from which the user requested the copy.
pub fn put_file_copies_if_current(
    paths: &[PathBuf],
    owner: isize,
    expected: u32,
) -> io::Result<bool> {
    if owner == 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Clipboard copy needs a window",
        ));
    }
    let paths = paths
        .iter()
        .map(|path| crate::shell_item::ordinary(path))
        .collect::<io::Result<Vec<_>>>()?;
    put_file_list(&paths, false, owner as HWND, Some(expected))
}

fn put_file_list(
    paths: &[PathBuf],
    cut: bool,
    owner: HWND,
    expected: Option<u32>,
) -> io::Result<bool> {
    for path in paths {
        let has_nul = path.as_os_str().encode_wide().any(|unit| unit == 0);
        if has_nul || !path.is_absolute() {
            return Err(io::ErrorKind::InvalidInput.into());
        }
    }
    let bytes = drop_list(paths.iter().map(|path| path.as_os_str()));
    let effect = if cut {
        DROPEFFECT_MOVE
    } else if expected.is_some() {
        DROPEFFECT_COPY
    } else {
        DROPEFFECT_COPY | DROPEFFECT_LINK
    };
    let format = registered(EFFECT)?;
    // Before the clipboard is open: other programs wait for it.
    let lists = crate::id_list::of(paths).zip(registered(ID_LISTS).ok());
    let clipboard = Open::for_window(owner)?;
    if expected.is_some_and(|expected| sequence() != expected) {
        return Ok(false);
    }
    clipboard.empty()?;
    let done = clipboard
        .put(CF_HDROP.into(), &bytes)
        .and_then(|()| clipboard.put(format, &effect.to_ne_bytes()));
    if done.is_err() {
        // Files that were cut must not look copied.
        let _ = clipboard.empty();
    } else if let Some((lists, format)) = lists {
        // The paths are there: without this too, only some programs miss the files.
        let _ = clipboard.put(format, &lists);
    }
    done.map(|()| true)
}

/// Replace what is on the clipboard with a picture, as Paint does, for tests.
#[cfg(feature = "test-clipboard")]
pub fn put_bitmap(bitmap: &[u8]) -> io::Result<()> {
    let clipboard = Open::new()?;
    clipboard.empty()?;
    clipboard.put(CF_DIB.into(), bitmap)
}

pub fn put_text(text: &str) -> io::Result<()> {
    let bytes: Vec<u8> = (text.encode_utf16().chain([0]))
        .flat_map(u16::to_ne_bytes)
        .collect();
    let clipboard = Open::new()?;
    clipboard.empty()?;
    clipboard.put(CF_UNICODETEXT.into(), &bytes)
}

/// The files on the clipboard, and whether they were cut. None if it holds no files.
pub fn files() -> io::Result<Option<(Vec<PathBuf>, bool)>> {
    let format = registered(EFFECT)?;
    let _clipboard = Open::new()?;
    // SAFETY: the clipboard stays open until the end, so its memory stays valid. It is only read:
    // `DragQueryFileW` takes the list as it is, and is asked for each length first.
    unsafe {
        let list = GetClipboardData(CF_HDROP.into());
        if list.is_null() {
            return Ok(None);
        }
        let count = DragQueryFileW(list, u32::MAX, null_mut(), 0);
        let mut paths = Vec::new();
        for index in 0..count {
            let length = DragQueryFileW(list, index, null_mut(), 0);
            let mut wide = vec![0; length as usize + 1];
            let got = DragQueryFileW(list, index, wide.as_mut_ptr(), wide.len() as u32);
            if got == 0 || got != length {
                return Err(io::Error::other("The list of copied files can't be read"));
            }
            wide.truncate(got as usize);
            paths.push(PathBuf::from(OsString::from_wide(&wide)));
        }
        let effect = GetClipboardData(format);
        let mut cut = false;
        if !effect.is_null() && GlobalSize(effect) >= size_of::<u32>() {
            let bytes = GlobalLock(effect);
            if !bytes.is_null() {
                let effect_bits = bytes.cast::<u32>().read_unaligned();
                cut = effect_bits & DROPEFFECT_MOVE != 0 && effect_bits & DROPEFFECT_COPY == 0;
                GlobalUnlock(effect);
            }
        }
        Ok((!paths.is_empty()).then_some((paths, cut)))
    }
}

/// The text on the clipboard. None if it holds none.
pub fn text() -> io::Result<Option<String>> {
    let _clipboard = Open::new()?;
    // SAFETY: the clipboard stays open until the end, so its memory stays valid; it is locked
    // while it is read, and never read past its size.
    unsafe {
        let memory = GetClipboardData(CF_UNICODETEXT.into());
        if memory.is_null() {
            return Ok(None);
        }
        let units = GlobalLock(memory);
        if units.is_null() {
            return Err(io::Error::last_os_error());
        }
        let units = std::slice::from_raw_parts(units.cast::<u16>(), GlobalSize(memory) / 2);
        let end = units.iter().position(|&unit| unit == 0);
        let text = String::from_utf16_lossy(&units[..end.unwrap_or(units.len())]);
        GlobalUnlock(memory);
        Ok(Some(text))
    }
}

/// The picture on the clipboard. None if it holds none.
pub fn picture() -> io::Result<Option<Picture>> {
    let name: Vec<u16> = "PNG\0".encode_utf16().collect();
    // SAFETY: the name is NUL-terminated.
    let png = unsafe { RegisterClipboardFormatW(name.as_ptr()) };
    let clipboard = Open::new()?;
    // As browsers and most programs offer it, with what is see-through.
    if png != 0
        && let Some(bytes) = clipboard.bytes(png)?
        && bytes.starts_with(b"\x89PNG")
    {
        return Ok(Some(Picture::Png(bytes)));
    }
    Ok(clipboard.bytes(CF_DIB.into())?.map(Picture::Bitmap))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Picture {
    Png(Vec<u8>),
    /// A bitmap file without its first 14 bytes.
    Bitmap(Vec<u8>),
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One test: the clipboard is the whole session's.
    #[test]
    fn files_and_text_go_there_and_back() {
        let paths = [
            PathBuf::from(r"C:\one.txt"),
            PathBuf::from("C:\\d\u{e9}j\u{e0} vu \u{1f600}"),
        ];
        for cut in [true, false] {
            put_files(&paths, cut).unwrap();
            assert_eq!(files().unwrap(), Some((paths.to_vec(), cut)));
        }
        assert!(put_files(&[PathBuf::from("relative")], false).is_err());
        assert!(files().unwrap().is_some(), "a refusal changes nothing");
        let lists = || Open::new().unwrap().bytes(registered(ID_LISTS).unwrap());
        assert_eq!(lists().unwrap(), None, "files that aren't there");

        let dir = tempfile::tempdir().unwrap();
        // As people spell it: no short names, which the Shell would spell out.
        let root = std::fs::canonicalize(dir.path()).unwrap();
        let root = PathBuf::from(root.to_str().unwrap().trim_start_matches(r"\\?\"));
        let (one, two) = (root.join("one.txt"), root.join("d\u{e9}j\u{e0} vu"));
        let inner = two.join("inner.txt");
        std::fs::create_dir(&two).unwrap();
        std::fs::write(&one, "1").unwrap();
        std::fs::write(&inner, "2").unwrap();
        for (real, together) in [(vec![one.clone(), two], true), (vec![one, inner], false)] {
            put_files(&real, true).unwrap();
            assert_eq!(files().unwrap(), Some((real.clone(), true)));
            let bytes = lists().unwrap().unwrap();
            let found = crate::id_list::tests::paths(&bytes);
            assert_eq!(found, (real, together), "{bytes:?}");
        }

        put_text("a line").unwrap();
        assert_eq!(files().unwrap(), None);
        assert_eq!(text().unwrap().as_deref(), Some("a line"));
        put_files(&paths, false).unwrap();
        assert_eq!(text().unwrap(), None);
    }
}
