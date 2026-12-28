//! Files that a program offers without having them on disk (WIN-D02): attachments in Outlook,
//! what is inside a zip folder, files copied in a remote desktop. They come as a list of names
//! (`FileGroupDescriptorW`) and the contents of each (`FileContents`).
//!
//! A [`Source`] stays on its thread, which needs OLE: see [`with_clipboard`].

use std::ffi::OsString;
use std::io::{self, Write};
use std::mem::{ManuallyDrop, size_of};
use std::os::windows::ffi::OsStringExt;
use std::time::{Duration, SystemTime};

use windows::Win32::Foundation::{HGLOBAL, S_OK};
use windows::Win32::System::Com::StructuredStorage::{
    CreateILockBytesOnHGlobal, GetHGlobalFromILockBytes, ILockBytes, IStorage,
    StgCreateDocfileOnILockBytes,
};
use windows::Win32::System::Com::{
    DVASPECT_CONTENT, FORMATETC, IDataObject, IStream, STATFLAG_NONAME, STATSTG, STGM_CREATE,
    STGM_READWRITE, STGM_SHARE_EXCLUSIVE, STGMEDIUM, STGMEDIUM_0, STREAM_SEEK_SET, TYMED_HGLOBAL,
    TYMED_ISTORAGE, TYMED_ISTREAM,
};
use windows::Win32::System::Ole::{
    OleGetClipboard, OleInitialize, OleUninitialize, ReleaseStgMedium,
};
use windows::Win32::UI::Shell::{CFSTR_FILECONTENTS, CFSTR_FILEDESCRIPTORW, CFSTR_ZONEIDENTIFIER};
use windows::core::PCWSTR;
use windows_sys::Win32::System::DataExchange::{
    IsClipboardFormatAvailable, RegisterClipboardFormatW,
};
use windows_sys::Win32::System::Memory::{
    GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock,
};

use crate::openers::failed;

/// The size of a `FILEDESCRIPTORW`, and where in it things are.
const DESCRIPTOR: usize = 592;
const ATTRIBUTES: usize = 36;
const WRITTEN: usize = 56;
const SIZE: usize = 64;
const NAME: usize = 72;
/// Which of its fields are filled in.
const HAS_ATTRIBUTES: u32 = 0x4;
const HAS_WRITTEN: u32 = 0x20;
const HAS_SIZE: u32 = 0x40;
const DIRECTORY: u32 = 0x10;
/// More than anyone copies, and a list a broken program could still make.
const MOST: usize = 1_000_000;

/// One file or folder as its program describes it. Nothing in it is checked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Item {
    /// With `\` between the folders it is in.
    pub name: OsString,
    pub folder: bool,
    pub size: Option<u64>,
    pub modified: Option<SystemTime>,
}

/// What a program offers.
pub struct Source {
    data: IDataObject,
    items: Vec<Item>,
}

/// Whether the clipboard has such files. Cheap: it asks no program for anything.
pub fn on_clipboard() -> bool {
    // SAFETY: the call takes a number and changes nothing.
    format(CFSTR_FILEDESCRIPTORW)
        .is_ok_and(|format| unsafe { IsClipboardFormatAvailable(format.into()) } != 0)
}

/// Run `then` with the files on the clipboard, on a thread of its own: their program may take
/// long to give them. None if there are none.
pub fn with_clipboard<T: Send>(
    then: impl FnOnce(&Source) -> io::Result<T> + Send,
) -> io::Result<Option<T>> {
    std::thread::scope(|scope| {
        let thread = scope.spawn(|| {
            let _ole = Ole::start()?;
            // SAFETY: OLE has started on this thread.
            let data = unsafe { OleGetClipboard() }.map_err(failed)?;
            Source::of(data)?.map(|source| then(&source)).transpose()
        });
        thread
            .join()
            .unwrap_or_else(|_| Err(io::Error::other("Reading the copied files crashed")))
    })
}

/// OLE on this thread, until dropped.
pub(crate) struct Ole;

impl Ole {
    pub(crate) fn start() -> io::Result<Self> {
        // SAFETY: undone by `drop`, on the same thread since this is never sent.
        unsafe { OleInitialize(None) }.map_err(failed)?;
        Ok(Self)
    }
}

impl Drop for Ole {
    fn drop(&mut self) {
        // SAFETY: pairs with the start.
        unsafe { OleUninitialize() };
    }
}

pub(crate) fn format(name: PCWSTR) -> io::Result<u16> {
    // SAFETY: the name is a constant that ends with a NUL.
    match unsafe { RegisterClipboardFormatW(name.0) } {
        0 => Err(io::Error::last_os_error()),
        // Registered formats are from 0xC000 to 0xFFFF.
        format => Ok(format as u16),
    }
}

pub(crate) fn request(format: u16, index: i32, kinds: i32) -> FORMATETC {
    FORMATETC {
        cfFormat: format,
        ptd: std::ptr::null_mut(),
        dwAspect: DVASPECT_CONTENT.0,
        lindex: index,
        tymed: kinds as u32,
    }
}

/// What a program gave, freed when dropped.
pub(crate) struct Medium(STGMEDIUM);

impl Medium {
    pub(crate) fn get(data: &IDataObject, wanted: &FORMATETC) -> windows::core::Result<Self> {
        // SAFETY: the request is complete and outlives the call.
        unsafe { data.GetData(wanted) }.map(Self)
    }

    #[cfg(test)]
    pub(crate) fn memory(&self) -> Option<HGLOBAL> {
        // SAFETY: the kind is checked first.
        (self.0.tymed == TYMED_HGLOBAL.0 as u32).then_some(unsafe { self.0.u.hGlobal })
    }

    /// Look at it, if it came as a block of memory.
    pub(crate) fn with_bytes<T>(&self, look: impl FnOnce(&[u8]) -> T) -> io::Result<T> {
        if self.0.tymed != TYMED_HGLOBAL.0 as u32 {
            return Err(broken());
        }
        // SAFETY: the kind was just checked.
        with_memory(unsafe { self.0.u.hGlobal }, look)
    }
}

impl Drop for Medium {
    fn drop(&mut self) {
        // SAFETY: it came from GetData and is released once.
        unsafe { ReleaseStgMedium(&mut self.0) };
    }
}

/// Look at a block of memory.
fn with_memory<T>(memory: HGLOBAL, look: impl FnOnce(&[u8]) -> T) -> io::Result<T> {
    // SAFETY: the memory is a valid handle for as long as the caller has what it is in, is locked
    // while it is read, and isn't read past its size.
    unsafe {
        let start = GlobalLock(memory.0);
        if start.is_null() {
            return Err(io::Error::last_os_error());
        }
        let seen = look(std::slice::from_raw_parts(
            start.cast::<u8>(),
            GlobalSize(memory.0),
        ));
        GlobalUnlock(memory.0);
        Ok(seen)
    }
}

/// `bytes` as a program gives them.
pub(crate) fn block(bytes: &[u8]) -> STGMEDIUM {
    // SAFETY: the memory is new, as long as what is copied to it, and locked meanwhile.
    unsafe {
        let memory = GlobalAlloc(GMEM_MOVEABLE, bytes.len().max(1));
        let to = GlobalLock(memory);
        assert!(!to.is_null());
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), to.cast(), bytes.len());
        GlobalUnlock(memory);
        STGMEDIUM {
            tymed: TYMED_HGLOBAL.0 as u32,
            u: STGMEDIUM_0 {
                hGlobal: HGLOBAL(memory),
            },
            pUnkForRelease: ManuallyDrop::new(None),
        }
    }
}

impl Source {
    /// The files `data` offers. None if it offers none.
    pub(crate) fn of(data: IDataObject) -> io::Result<Option<Self>> {
        let wanted = request(format(CFSTR_FILEDESCRIPTORW)?, -1, TYMED_HGLOBAL.0);
        // SAFETY: the request is complete and outlives the call.
        if unsafe { data.QueryGetData(&wanted) } != S_OK {
            return Ok(None);
        }
        let medium = Medium::get(&data, &wanted).map_err(failed)?;
        let items = medium.with_bytes(describe)??;
        Ok((!items.is_empty()).then_some(Self { data, items }))
    }

    pub fn items(&self) -> &[Item] {
        &self.items
    }

    /// Where the files are from, if the program says so: 3 is the Internet.
    pub fn zone(&self) -> Option<u32> {
        let wanted = request(format(CFSTR_ZONEIDENTIFIER).ok()?, -1, TYMED_HGLOBAL.0);
        let medium = Medium::get(&self.data, &wanted).ok()?;
        medium.with_bytes(|bytes| number(bytes, 0)).ok().flatten()
    }

    /// Write the contents of the item at `index` to `out`. `go_on` can stop it between two parts.
    pub fn write(
        &self,
        index: usize,
        out: &mut impl Write,
        mut go_on: impl FnMut() -> io::Result<()>,
    ) -> io::Result<u64> {
        let item = self.items.get(index).ok_or(io::ErrorKind::InvalidInput)?;
        let kinds = TYMED_ISTREAM.0 | TYMED_HGLOBAL.0 | TYMED_ISTORAGE.0;
        let wanted = request(format(CFSTR_FILECONTENTS)?, index as i32, kinds);
        let medium = Medium::get(&self.data, &wanted).map_err(failed)?;
        let kind = medium.0.tymed as i32;
        // SAFETY: each arm takes the member that `tymed` says is there.
        let written = unsafe {
            if kind == TYMED_ISTREAM.0 {
                let stream = medium.0.u.pstm.as_ref().ok_or_else(broken)?;
                write_stream(stream, out, &mut go_on)?
            } else if kind == TYMED_HGLOBAL.0 {
                with_memory(medium.0.u.hGlobal, |bytes| {
                    // The block may be longer than what is in it.
                    let size = item.size.unwrap_or(bytes.len() as u64);
                    let bytes = &bytes[..bytes.len().min(size.try_into().unwrap_or(usize::MAX))];
                    out.write_all(bytes).map(|()| bytes.len() as u64)
                })??
            } else if kind == TYMED_ISTORAGE.0 {
                write_storage(medium.0.u.pstg.as_ref().ok_or_else(broken)?, out)?
            } else {
                return Err(broken());
            }
        };
        // Outlook gives the size of a message only roughly.
        if kind != TYMED_ISTORAGE.0 && item.size.is_some_and(|size| written < size) {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "The program it is copied from gave only a part of it",
            ));
        }
        Ok(written)
    }
}

fn broken() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "The program they are copied from describes its files wrongly",
    )
}

fn write_stream(
    stream: &IStream,
    out: &mut impl Write,
    go_on: &mut impl FnMut() -> io::Result<()>,
) -> io::Result<u64> {
    let mut part = vec![0_u8; 256 * 1024];
    let mut written = 0;
    // SAFETY: the buffer is as long as is said, and both it and the count outlive the calls.
    unsafe {
        // Some programs leave it at its end. Those that can't go back are at the start.
        let _ = stream.Seek(0, STREAM_SEEK_SET, None);
        loop {
            go_on()?;
            let mut got = 0;
            stream
                .Read(part.as_mut_ptr().cast(), part.len() as u32, Some(&mut got))
                .ok()
                .map_err(failed)?;
            if got == 0 {
                return Ok(written);
            }
            out.write_all(part.get(..got as usize).ok_or_else(broken)?)?;
            written += u64::from(got);
        }
    }
}

/// A file with a structure of its own, such as an Outlook message (`.msg`).
fn write_storage(storage: &IStorage, out: &mut impl Write) -> io::Result<u64> {
    // SAFETY: every object lives until the end, and the memory belongs to `bytes`.
    unsafe {
        let made = || -> windows::core::Result<(ILockBytes, HGLOBAL, u64)> {
            let bytes = CreateILockBytesOnHGlobal(None, true)?;
            let mode = STGM_CREATE | STGM_READWRITE | STGM_SHARE_EXCLUSIVE;
            let copy = StgCreateDocfileOnILockBytes(&bytes, mode, 0)?;
            storage.CopyTo(None, None, &copy)?;
            copy.Commit(0)?;
            let mut about = STATSTG::default();
            bytes.Stat(&mut about, STATFLAG_NONAME.0 as u32)?;
            let memory = GetHGlobalFromILockBytes(&bytes)?;
            Ok((bytes, memory, about.cbSize))
        };
        let (_bytes, memory, size) = made().map_err(failed)?;
        with_memory(memory, |bytes| {
            let bytes = bytes.get(..size as usize).ok_or_else(broken)?;
            out.write_all(bytes).map(|()| size)
        })?
    }
}

fn number(bytes: &[u8], at: usize) -> Option<u32> {
    let bytes = bytes.get(at..at + size_of::<u32>())?;
    Some(u32::from_le_bytes(bytes.try_into().ok()?))
}

/// Read a `FILEGROUPDESCRIPTORW`. Public for `xxplorer/fuzz`.
pub fn describe(bytes: &[u8]) -> io::Result<Vec<Item>> {
    let count = number(bytes, 0).ok_or_else(broken)? as usize;
    let list = &bytes[size_of::<u32>()..];
    if count > MOST || list.len() / DESCRIPTOR < count {
        return Err(broken());
    }
    let (list, _) = list.as_chunks::<DESCRIPTOR>();
    let items = list.iter().take(count).map(|item| {
        let field = |at| number(item, at).unwrap_or_default();
        let flags = field(0);
        let wide: Vec<u16> = (item[NAME..].as_chunks().0.iter())
            .map(|&unit| u16::from_le_bytes(unit))
            .take_while(|&unit| unit != 0)
            .collect();
        let long = |high, low| u64::from(field(high)) << 32 | u64::from(field(low));
        Item {
            name: OsString::from_wide(&wide),
            folder: flags & HAS_ATTRIBUTES != 0 && field(ATTRIBUTES) & DIRECTORY != 0,
            size: (flags & HAS_SIZE != 0).then(|| long(SIZE, SIZE + 4)),
            modified: (flags & HAS_WRITTEN != 0)
                .then(|| time(long(WRITTEN + 4, WRITTEN)))
                .flatten(),
        }
    });
    Ok(items.collect())
}

/// A `FILETIME`: tenths of a microsecond since 1601.
fn time(ticks: u64) -> Option<SystemTime> {
    const TO_1970: u64 = 116_444_736_000_000_000;
    let since = ticks.checked_sub(TO_1970)?;
    SystemTime::UNIX_EPOCH.checked_add(Duration::from_nanos(since.checked_mul(100)?))
}

/// Put files on the clipboard as such a program does, for tests here and in other crates.
#[cfg(any(test, feature = "test-clipboard"))]
pub mod testing {
    use super::*;
    use std::path::Path;
    use windows::Win32::Foundation::{
        DV_E_FORMATETC, DV_E_LINDEX, E_INVALIDARG, E_NOTIMPL, OLE_E_ADVISENOTSUPPORTED,
    };
    use windows::Win32::System::Com::{
        IAdviseSink, IDataObject_Impl, IEnumFORMATETC, IEnumSTATDATA,
    };
    use windows::Win32::System::Ole::{DROPEFFECT_COPY, IDropSource, OleSetClipboard};
    use windows::Win32::System::SystemServices::SS_NOTIFY;
    use windows::Win32::UI::Shell::{SHCreateMemStream, SHCreateStdEnumFmtEtc, SHDoDragDrop};
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DestroyWindow, DispatchMessageW as DispatchMessage, GetMessageW,
        WINDOW_STYLE, WM_LBUTTONDOWN, WS_EX_TOPMOST, WS_POPUP, WS_VISIBLE,
    };
    use windows::core::{BOOL, HRESULT, Ref, implement, w};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        DispatchMessageW, MSG, PM_REMOVE, PeekMessageW,
    };

    /// `items` with their contents; a folder has none. They stay offered while `then` runs.
    pub fn offer<T: Send>(
        items: &[(&str, Option<&[u8]>)],
        zone: Option<u32>,
        then: impl FnOnce() -> T + Send,
    ) -> io::Result<T> {
        let _ole = Ole::start()?;
        held(&Offered(formats(items, zone)?).into(), then)
    }

    /// Let `items`, and text in other formats, be dragged out of a small window at `x` and `y`,
    /// once. It is there when `ready` runs. Returns whether a program took them.
    pub fn drag_out_of(
        items: &[(&str, Option<&[u8]>)],
        texts: &[(PCWSTR, &str)],
        (x, y): (i32, i32),
        ready: impl FnOnce(),
    ) -> io::Result<bool> {
        let _ole = Ole::start()?;
        let data = offered(items, texts)?;
        // Without this style the pointer goes through it.
        let style = WS_POPUP | WS_VISIBLE | WINDOW_STYLE(SS_NOTIFY.0);
        // SAFETY: the window lives and ends on this thread, and the messages are this loop's own.
        unsafe {
            let window = CreateWindowExW(
                WS_EX_TOPMOST,
                w!("STATIC"),
                w!("Drag this"),
                style,
                x,
                y,
                80,
                80,
                None,
                None,
                None,
                None,
            )
            .map_err(failed)?;
            ready();
            let mut message = Default::default();
            while GetMessageW(&mut message, None, 0, 0).0 > 0 {
                if message.message == WM_LBUTTONDOWN {
                    break;
                }
                DispatchMessage(&message);
            }
            let done = SHDoDragDrop(Some(window), &data, None::<&IDropSource>, DROPEFFECT_COPY);
            DestroyWindow(window).map_err(failed)?;
            Ok(done.map_err(failed)?.0 != 0)
        }
    }

    /// `items`, and text in other formats.
    pub(crate) fn offered(
        items: &[(&str, Option<&[u8]>)],
        texts: &[(PCWSTR, &str)],
    ) -> io::Result<IDataObject> {
        let mut formats = formats(items, None)?;
        for (name, text) in texts {
            let wide = text.encode_utf16().chain([0]);
            formats.push((
                format(*name)?,
                -1,
                wide.flat_map(u16::to_le_bytes).collect(),
            ));
        }
        Ok(Offered(formats).into())
    }

    type Formats = Vec<(u16, i32, Vec<u8>)>;

    fn formats(items: &[(&str, Option<&[u8]>)], zone: Option<u32>) -> io::Result<Formats> {
        let mut list = (items.len() as u32).to_le_bytes().to_vec();
        for (name, contents) in items {
            let mut item = [0; DESCRIPTOR];
            let mut put = |at: usize, value: u32| {
                item[at..at + 4].copy_from_slice(&value.to_le_bytes());
            };
            put(0, HAS_ATTRIBUTES | HAS_SIZE);
            put(
                ATTRIBUTES,
                if contents.is_none() { DIRECTORY } else { 0x80 },
            );
            put(SIZE + 4, contents.map_or(0, <[u8]>::len) as u32);
            for (unit, to) in name.encode_utf16().zip(item[NAME..].as_chunks_mut().0) {
                *to = unit.to_le_bytes();
            }
            list.extend(item);
        }
        let mut offered = vec![(format(CFSTR_FILEDESCRIPTORW)?, -1, list)];
        for (index, (_, contents)) in items.iter().enumerate() {
            if let Some(contents) = contents {
                let kind = format(CFSTR_FILECONTENTS)?;
                offered.push((kind, index as i32, contents.to_vec()));
            }
        }
        if let Some(zone) = zone {
            let kind = format(CFSTR_ZONEIDENTIFIER)?;
            offered.push((kind, -1, zone.to_le_bytes().to_vec()));
        }
        Ok(offered)
    }

    /// Each format, with the number of the file it is for, and its bytes. What is long is given as
    /// a stream.
    #[implement(IDataObject)]
    struct Offered(Formats);

    impl Offered {
        fn find(&self, wanted: *const FORMATETC) -> Result<&[u8], HRESULT> {
            // SAFETY: COM passes a request that lives through the call.
            let wanted = unsafe { wanted.as_ref() }.ok_or(E_INVALIDARG)?;
            let mut of_format = (self.0.iter())
                .filter(|(format, ..)| *format == wanted.cfFormat)
                .peekable();
            of_format.peek().ok_or(DV_E_FORMATETC)?;
            of_format
                .find(|(_, index, _)| *index == wanted.lindex)
                .map(|(.., bytes)| &bytes[..])
                .ok_or(DV_E_LINDEX)
        }
    }

    #[allow(non_snake_case)]
    impl IDataObject_Impl for Offered_Impl {
        fn GetData(&self, wanted: *const FORMATETC) -> windows::core::Result<STGMEDIUM> {
            let bytes = self.find(wanted)?;
            if bytes.len() < 100_000 {
                return Ok(block(bytes));
            }
            // SAFETY: the stream copies the bytes.
            let stream = unsafe { SHCreateMemStream(Some(bytes)) };
            Ok(STGMEDIUM {
                tymed: TYMED_ISTREAM.0 as u32,
                u: STGMEDIUM_0 {
                    pstm: ManuallyDrop::new(stream),
                },
                pUnkForRelease: ManuallyDrop::new(None),
            })
        }

        fn GetDataHere(&self, _: *const FORMATETC, _: *mut STGMEDIUM) -> windows::core::Result<()> {
            Err(E_NOTIMPL.into())
        }

        fn QueryGetData(&self, wanted: *const FORMATETC) -> HRESULT {
            self.find(wanted).err().unwrap_or(S_OK)
        }

        fn GetCanonicalFormatEtc(&self, _: *const FORMATETC, _: *mut FORMATETC) -> HRESULT {
            E_NOTIMPL
        }

        fn SetData(
            &self,
            _: *const FORMATETC,
            _: *const STGMEDIUM,
            _: BOOL,
        ) -> windows::core::Result<()> {
            Err(E_NOTIMPL.into())
        }

        fn EnumFormatEtc(&self, _: u32) -> windows::core::Result<IEnumFORMATETC> {
            let mut formats: Vec<FORMATETC> = Vec::new();
            for (format, ..) in &self.0 {
                if formats.iter().all(|known| known.cfFormat != *format) {
                    let kinds = TYMED_HGLOBAL.0 | TYMED_ISTREAM.0;
                    formats.push(request(*format, -1, kinds));
                }
            }
            // SAFETY: the list is copied.
            unsafe { SHCreateStdEnumFmtEtc(&formats) }
        }

        fn DAdvise(
            &self,
            _: *const FORMATETC,
            _: u32,
            _: Ref<IAdviseSink>,
        ) -> windows::core::Result<u32> {
            Err(OLE_E_ADVISENOTSUPPORTED.into())
        }

        fn DUnadvise(&self, _: u32) -> windows::core::Result<()> {
            Err(OLE_E_ADVISENOTSUPPORTED.into())
        }

        fn EnumDAdvise(&self) -> windows::core::Result<IEnumSTATDATA> {
            Err(OLE_E_ADVISENOTSUPPORTED.into())
        }
    }

    /// `paths` as Explorer offers them, which may be inside a zip folder.
    pub fn offer_from_shell<T: Send>(
        paths: &[impl AsRef<Path>],
        then: impl FnOnce() -> T + Send,
    ) -> io::Result<T> {
        let _ole = Ole::start()?;
        let data = crate::drag_out::data(paths).map_err(failed)?;
        held(&data, then)
    }

    /// Runs `then` with `data` on the clipboard. It asks from another thread, so this one has to
    /// answer meanwhile.
    fn held<T: Send>(data: &IDataObject, then: impl FnOnce() -> T + Send) -> io::Result<T> {
        // SAFETY: OLE has started on this thread, and the clipboard is emptied before `data` goes.
        // The message is this loop's own.
        unsafe {
            OleSetClipboard(data).map_err(failed)?;
            let result = std::thread::scope(|scope| {
                let thread = scope.spawn(then);
                let mut message = MSG::default();
                while !thread.is_finished() {
                    while PeekMessageW(&mut message, std::ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
                        DispatchMessageW(&message);
                    }
                    std::thread::sleep(Duration::from_millis(1));
                }
                thread.join()
            });
            OleSetClipboard(None::<&IDataObject>).map_err(failed)?;
            result.map_err(|_| io::Error::other("The test failed"))
        }
    }
}
