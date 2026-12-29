//! The apps Windows offers for a type of file, their icons, and opening files with one of them.

use std::ffi::{OsStr, OsString};
use std::io;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, DIB_RGB_COLORS, DeleteObject, GetDC, GetDIBits, HBITMAP,
    ReleaseDC,
};
use windows::Win32::System::Com::{
    COINIT_APARTMENTTHREADED, CoInitializeEx, CoTaskMemFree, CoUninitialize,
};
use windows::Win32::UI::Shell::{
    ASSOC_FILTER_RECOMMENDED, ASSOCF, ASSOCF_INIT_IGNOREUNKNOWN, ASSOCSTR, ASSOCSTR_EXECUTABLE,
    ASSOCSTR_FRIENDLYAPPNAME, ASSOCSTR_SHELLEXTENSION, AssocQueryStringW, IAssocHandler,
    SHAssocEnumHandlers, SHDefExtractIconW, SHLoadIndirectString,
};
use windows::Win32::UI::WindowsAndMessaging::{DestroyIcon, GetIconInfo, HICON, ICONINFO};
use windows::core::{PCWSTR, PWSTR};

/// How long the thread that started an app keeps answering it: some are told of the file by
/// messages.
const LINGER: Duration = Duration::from_secs(5);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct App {
    /// What Windows calls it: the program's path, or a packaged app's own name.
    pub id: OsString,
    pub name: String,
    pub icon: Option<Icon>,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Icon {
    /// A picture of a packaged app.
    File(PathBuf),
    /// One of a program's icons.
    Inside(PathBuf, i32),
}

/// Straight RGBA, from the top.
#[derive(Debug)]
pub struct Picture {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
}

/// Stays on the thread that made it.
pub(crate) struct Apartment(std::marker::PhantomData<*const ()>);

impl Drop for Apartment {
    fn drop(&mut self) {
        // SAFETY: made only after this thread's COM was set up.
        unsafe { CoUninitialize() }
    }
}

pub(crate) fn failed(error: windows::core::Error) -> io::Error {
    let said = crate::shell_item::checked(error.code().0);
    (said.err()).unwrap_or_else(|| io::Error::other("The Windows Shell returned nothing"))
}

pub(crate) fn apartment() -> io::Result<Apartment> {
    // SAFETY: only called on threads made here.
    unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }
        .ok()
        .map_err(failed)?;
    Ok(Apartment(std::marker::PhantomData))
}

/// COM on this thread while the Shell is asked something. Without its own, the Shell uses the one
/// that threads without any share, and reads freed memory if that one ends during the call.
pub(crate) fn own_apartment() -> Option<Apartment> {
    // SAFETY: undone on this thread, by the guard. A thread that has COM of either kind keeps it.
    let set_up = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
    set_up
        .is_ok()
        .then_some(Apartment(std::marker::PhantomData))
}

pub(crate) fn wide(text: &OsStr) -> Vec<u16> {
    text.encode_wide().chain([0]).collect()
}

/// Text that the Shell allocated.
pub(crate) fn taken(text: windows::core::Result<PWSTR>) -> Option<OsString> {
    let text = text.ok().filter(|text| !text.is_null())?;
    // SAFETY: a NUL-terminated string from the Shell, freed once, here.
    unsafe {
        let copy = OsString::from_wide(text.as_wide());
        CoTaskMemFree(Some(text.0.cast()));
        Some(copy)
    }
}

/// `.txt` for a file; without an extension Windows has no apps for it.
fn extension(file: &Path) -> Option<OsString> {
    let mut dotted = OsString::from(".");
    dotted.push(file.extension()?);
    Some(dotted)
}

fn handlers(extension: &OsStr) -> windows::core::Result<Vec<IAssocHandler>> {
    let extension = wide(extension);
    let mut found = Vec::new();
    // SAFETY: the name is NUL-terminated and outlives the call.
    let list =
        unsafe { SHAssocEnumHandlers(PCWSTR(extension.as_ptr()), ASSOC_FILTER_RECOMMENDED)? };
    loop {
        let mut next = [None];
        // SAFETY: one slot is asked for, and one is there.
        unsafe { list.Next(&mut next, None)? };
        let [Some(handler)] = next else {
            return Ok(found);
        };
        found.push(handler);
    }
}

fn icon(handler: &IAssocHandler) -> Option<Icon> {
    let (mut place, mut index) = (PWSTR::null(), 0);
    // SAFETY: both are writable, and `taken` frees the text.
    let asked = unsafe { handler.GetIconLocation(&mut place, &mut index) };
    let place = taken(asked.map(|()| place))?;
    if !place.as_encoded_bytes().starts_with(b"@") {
        return Some(Icon::Inside(place.into(), index));
    }
    let mut file = [0; 1024];
    // SAFETY: the name is NUL-terminated, and the buffer's length goes with it.
    unsafe { SHLoadIndirectString(PCWSTR(wide(&place).as_ptr()), &mut file, None) }.ok()?;
    let end = file.iter().position(|&unit| unit == 0)?;
    Some(Icon::File(OsString::from_wide(&file[..end]).into()))
}

/// The apps Windows recommends for files like `file`, by its name alone.
pub fn for_file(file: &Path) -> Vec<App> {
    let Some(extension) = extension(file) else {
        return Vec::new();
    };
    let list = std::thread::spawn(move || -> io::Result<Vec<App>> {
        let _apartment = apartment()?;
        Ok((handlers(&extension).map_err(failed)?.iter())
            .filter_map(|handler| {
                // SAFETY: a live handler, and `taken` frees what it returns.
                let (id, name) = unsafe { (handler.GetName(), handler.GetUIName()) };
                Some(App {
                    id: taken(id)?,
                    name: taken(name)?.to_string_lossy().into_owned(),
                    icon: icon(handler),
                })
            })
            .collect())
    });
    list.join().ok().and_then(Result::ok).unwrap_or_default()
}

/// The program inside the Shell that does `interface` for files with this one's extension.
pub(crate) fn shell_extension(file: &Path, interface: &str) -> Option<OsString> {
    let extension = wide(&extension(file)?);
    ask(
        ASSOCF(0),
        ASSOCSTR_SHELLEXTENSION,
        &extension,
        &wide(interface.as_ref()),
    )
}

fn registered(what: ASSOCSTR, extension: &[u16]) -> Option<OsString> {
    ask(ASSOCF_INIT_IGNOREUNKNOWN, what, extension, &[0])
}

fn ask(flags: ASSOCF, what: ASSOCSTR, extension: &[u16], extra: &[u16]) -> Option<OsString> {
    let _apartment = own_apartment();
    let mut text = [0; 1024];
    let mut length = text.len() as u32;
    let extra = match extra {
        [0] => PCWSTR::null(),
        extra => PCWSTR(extra.as_ptr()),
    };
    // SAFETY: the names are NUL-terminated, and `length` is the buffer's.
    unsafe {
        AssocQueryStringW(
            flags,
            what,
            PCWSTR(extension.as_ptr()),
            extra,
            Some(PWSTR(text.as_mut_ptr())),
            &mut length,
        )
    }
    .ok()
    .ok()?;
    let end = text.iter().position(|&unit| unit == 0)?;
    Some(OsString::from_wide(&text[..end])).filter(|text| !text.is_empty())
}

/// The friendly name of the default app, even if it isn't in the recommended handlers.
pub fn default_name(file: &Path) -> Option<String> {
    let extension = wide(&extension(file)?);
    registered(ASSOCSTR_FRIENDLYAPPNAME, &extension).map(|name| name.to_string_lossy().into_owned())
}

/// The one of `apps` that a double click opens `file` with.
pub fn default(file: &Path, apps: &[App]) -> Option<App> {
    let extension = wide(&extension(file)?);
    let program = registered(ASSOCSTR_EXECUTABLE, &extension);
    let name = registered(ASSOCSTR_FRIENDLYAPPNAME, &extension);
    let is = |id: &OsStr| (program.as_deref()).is_some_and(|p| p.eq_ignore_ascii_case(id));
    (apps.iter())
        .find(|app| is(&app.id))
        .or_else(|| {
            let name = name.as_deref()?.to_str()?;
            apps.iter().find(|app| app.name == name)
        })
        .cloned()
}

/// Open `files` with the app `id` of [`for_file`]'s list for the first.
pub fn open(id: &OsStr, files: &[PathBuf]) -> io::Result<()> {
    let files = (files.iter())
        .map(|file| crate::shell_item::ordinary(file))
        .collect::<io::Result<Vec<_>>>()?;
    let id = id.to_owned();
    let (answer, answered) = mpsc::channel();
    std::thread::spawn(move || {
        let started = (|| {
            let apartment = apartment()?;
            let gone = || io::Error::new(io::ErrorKind::NotFound, "Windows has no such app now");
            let extension = (files.first())
                .and_then(|file| extension(file))
                .ok_or_else(gone)?;
            let handler = (handlers(&extension).map_err(failed)?.into_iter())
                // SAFETY: a live handler, and `taken` frees what it returns.
                .find(|handler| taken(unsafe { handler.GetName() }).as_ref() == Some(&id))
                .ok_or_else(gone)?;
            let data = crate::drag_out::data(&files).map_err(failed)?;
            // SAFETY: both live until the call returns.
            unsafe { handler.Invoke(&data) }.map_err(failed)?;
            Ok((apartment, data))
        })();
        let (result, held) = match started {
            Ok(held) => (Ok(()), Some(held)),
            Err(error) => (Err(error), None),
        };
        let _ = answer.send(result);
        if let Some((_apartment, _data)) = held {
            let until = Instant::now() + LINGER;
            while Instant::now() < until && crate::shell_recycle::pump().is_ok() {
                std::thread::sleep(Duration::from_millis(20));
            }
        }
    });
    answered
        .recv()
        .map_err(|_| io::Error::other("Windows Shell worker panicked"))?
}

struct Drawn(HICON);

impl Drop for Drawn {
    fn drop(&mut self) {
        // SAFETY: SHDefExtractIconW made it for us.
        let _ = unsafe { DestroyIcon(self.0) };
    }
}

struct Bitmap(HBITMAP);

impl Drop for Bitmap {
    fn drop(&mut self) {
        // SAFETY: GetIconInfo made a copy for us.
        let _ = unsafe { DeleteObject(self.0.into()) };
    }
}

/// 32 bits a pixel, blue first, from the top.
fn pixels(bitmap: &Bitmap, size: u32) -> Option<Vec<u8>> {
    let mut info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: size as i32,
            biHeight: -(size as i32),
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut pixels = vec![0; size as usize * size as usize * 4];
    // SAFETY: the buffer holds `size` rows as `info` describes them, and the screen's context is
    // given back.
    let rows = unsafe {
        let screen = GetDC(None);
        let rows = GetDIBits(
            screen,
            bitmap.0,
            0,
            size,
            Some(pixels.as_mut_ptr().cast()),
            &mut info,
            DIB_RGB_COLORS,
        );
        ReleaseDC(None, screen);
        rows
    };
    (rows == size as i32).then_some(pixels)
}

/// Icon `index` in `file`, `size` pixels square.
pub fn draw(file: &Path, index: i32, size: u32) -> Option<Picture> {
    if !(1..=256).contains(&size) {
        return None;
    }
    let _apartment = own_apartment();
    let file = wide(file.as_os_str());
    let mut icon = HICON::default();
    // SAFETY: the name is NUL-terminated, `icon` is writable, and `Drawn` frees it.
    let drawn =
        unsafe { SHDefExtractIconW(PCWSTR(file.as_ptr()), index, 0, Some(&mut icon), None, size) };
    if drawn.is_err() || icon.is_invalid() {
        return None;
    }
    let icon = Drawn(icon);
    let mut parts = ICONINFO::default();
    // SAFETY: a live icon and a writable structure, whose bitmaps are freed below.
    unsafe { GetIconInfo(icon.0, &mut parts) }.ok()?;
    let mask = Bitmap(parts.hbmMask);
    let color = Bitmap(parts.hbmColor);
    // Black and white icons have no colours of their own; no app has one today.
    if color.0.is_invalid() {
        return None;
    }
    let mut picture = pixels(&color, size)?;
    // Old icons say what is see-through in the mask alone.
    if picture.as_chunks::<4>().0.iter().all(|pixel| pixel[3] == 0) {
        let mask = pixels(&mask, size)?;
        for (pixel, mask) in
            (picture.as_chunks_mut::<4>().0.iter_mut()).zip(mask.as_chunks::<4>().0)
        {
            pixel[3] = if mask[0] == 0 { 255 } else { 0 };
        }
    }
    for pixel in picture.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
    }
    Some(Picture {
        width: size,
        height: size,
        pixels: picture,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_has_apps_for_text() {
        let file = Path::new(r"C:\none\notes.txt");
        let apps = for_file(file);
        let default = default(file, &apps);
        println!("apps for .txt: {apps:#?}\ndefault: {default:#?}");
        assert!(!apps.is_empty());
        assert!(apps.iter().all(|app| !app.name.is_empty()));
        assert!(default.is_some());
        assert!(for_file(Path::new("README")).is_empty());
    }

    /// This crashed now and then: threads without COM share one, which ends with the last thread
    /// that set it up.
    #[test]
    fn threads_without_com_can_ask_while_others_end_theirs() {
        use windows::Win32::System::Com::COINIT_MULTITHREADED;
        let file = Path::new(r"C:\none\notes.txt");
        let end = Instant::now() + Duration::from_secs(5);
        std::thread::scope(|scope| {
            for _ in 0..2 {
                scope.spawn(|| {
                    while Instant::now() < end {
                        // SAFETY: undone on the same thread, at once.
                        unsafe {
                            CoInitializeEx(None, COINIT_MULTITHREADED).ok().unwrap();
                            CoUninitialize();
                        }
                        std::thread::sleep(Duration::from_micros(200));
                    }
                });
            }
            for _ in 0..4 {
                scope.spawn(|| {
                    while Instant::now() < end {
                        // Each on a new thread, as the first question on one does the most.
                        let asked = std::thread::spawn(|| {
                            (
                                registered(ASSOCSTR_EXECUTABLE, &wide(".txt".as_ref())),
                                crate::shell_new::association(".txt".as_ref()).friendly_name,
                            )
                        });
                        let (program, name) = asked.join().unwrap();
                        assert!(program.is_some() && name.is_some(), "{program:?} {name:?}");
                    }
                });
            }
        });
        assert!(default(file, &for_file(file)).is_some());
    }

    #[test]
    fn a_program_has_an_icon_with_see_through_parts() {
        let windows = PathBuf::from(std::env::var_os("windir").unwrap());
        for size in [16, 32, 64] {
            let picture = draw(&windows.join("regedit.exe"), 0, size).unwrap();
            assert_eq!((picture.width, picture.height), (size, size));
            assert_eq!(picture.pixels.len(), (size * size * 4) as usize);
            let clear = (picture.pixels.as_chunks::<4>().0.iter()).filter(|p| p[3] == 0);
            assert!((1..(size * size) as usize).contains(&clear.count()));
        }
        assert!(draw(&windows.join("none.exe"), 0, 32).is_none());
    }

    /// A program registered for a made-up extension gets every file, whatever their names.
    #[test]
    fn files_open_with_the_app_picked() {
        use windows_sys::Win32::System::Registry::{
            HKEY_CURRENT_USER, REG_SZ, RegDeleteTreeW, RegSetKeyValueW,
        };
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let root = crate::shell_recycle::drive_path(&root).unwrap();
        let log = root.join("log.txt");
        let class = "xxplorer.test.opener";
        let extension = ".xxplorertest";
        let set = |key: &str, name: &str, value: &str| {
            let key = wide(OsStr::new(&format!(r"Software\Classes\{key}")));
            let (name, value) = (wide(OsStr::new(name)), wide(OsStr::new(value)));
            // SAFETY: NUL-terminated names, and the value's length in bytes.
            let status = unsafe {
                RegSetKeyValueW(
                    HKEY_CURRENT_USER,
                    key.as_ptr(),
                    name.as_ptr(),
                    REG_SZ,
                    value.as_ptr().cast(),
                    size_of_val(&value[..]) as u32,
                )
            };
            assert_eq!(status, 0);
        };
        struct Clean([String; 2]);
        impl Drop for Clean {
            fn drop(&mut self) {
                for key in &self.0 {
                    let key = wide(OsStr::new(&format!(r"Software\Classes\{key}")));
                    // SAFETY: a NUL-terminated name of a key this test made.
                    unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, key.as_ptr()) };
                }
            }
        }
        let _clean = Clean([class.into(), extension.into()]);
        let script = root.join("opener.cmd");
        std::fs::write(
            &script,
            format!("@echo off\r\necho %~nx1>> \"{}\"\r\n", log.display()),
        )
        .unwrap();
        set(extension, "", class);
        set(&format!(r"{extension}\OpenWithProgids"), class, "");
        set(
            &format!(r"{class}\shell\open\command"),
            "",
            &format!("\"{}\" \"%1\"", script.display()),
        );
        let files: Vec<PathBuf> = ["one two.xxplorertest", "d\u{e9}j\u{e0}.xxplorertest"]
            .map(|name| root.join(name))
            .into();
        for file in &files {
            std::fs::write(file, b"").unwrap();
        }
        let apps = for_file(&files[0]);
        println!("apps for a made-up type: {apps:#?}");
        let app = default(&files[0], &apps).unwrap();
        open(&app.id, &files).unwrap();
        let start = Instant::now();
        let lines =
            || std::fs::read(&log).map_or(0, |text| text.iter().filter(|&&b| b == b'\n').count());
        while lines() < 2 {
            assert!(start.elapsed().as_secs() < 30, "only {} came", lines());
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(open(OsStr::new("no such app"), &[root.join("a.xxplorertest")]).is_err());
        // Let the last one end, so its folder can be deleted.
        std::thread::sleep(Duration::from_millis(500));
    }
}
