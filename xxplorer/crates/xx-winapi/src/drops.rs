//! Drops of what isn't a file on disk (WIN-D02): attachments from Outlook, pictures and links from
//! a browser.
//!
//! GPUI takes only files on disk. [`accept`] puts a target in front of a window's own that shows it
//! a stand-in path for such files, and a link as its text. Where the stand-in is dropped and
//! wanted, the files are asked for.
//!
//! The target also keeps the keys that are held, which GPUI doesn't hand on ([`held`]), and shows
//! at the pointer what they do.

use std::cell::{Cell, RefCell};
use std::ffi::OsStr;
use std::io;
use std::path::{Path, PathBuf};

use windows::Win32::Foundation::{E_NOTIMPL, HWND, POINTL, S_OK};
use windows::Win32::System::Com::{
    FORMATETC, IAdviseSink, IDataObject, IDataObject_Impl, IEnumFORMATETC, IEnumSTATDATA,
    STGMEDIUM, TYMED_HGLOBAL,
};
use windows::Win32::System::Ole::{
    CF_HDROP, DROPEFFECT, DROPEFFECT_COPY, DROPEFFECT_LINK, DROPEFFECT_MOVE, DROPEFFECT_NONE,
    IDropTarget, IDropTarget_Impl, RegisterDragDrop, RevokeDragDrop,
};
use windows::Win32::System::SystemServices::{
    MK_CONTROL, MK_RBUTTON, MK_SHIFT, MODIFIERKEYS_FLAGS,
};
use windows::Win32::UI::Shell::{
    CFSTR_FILEDESCRIPTORW, CFSTR_INETURLW, IDataObjectAsyncCapability,
};
use windows::Win32::UI::WindowsAndMessaging::GetPropW;
use windows::core::{AgileReference, BOOL, HRESULT, Interface, Ref, Result, implement, w};

use crate::clipboard::drop_list;
use crate::openers::failed;
use crate::virtual_files::{Medium, Ole, Source, block, format, request};

/// Gets the files, or why there are none. It may be called on another thread.
pub type Take = Box<dyn FnOnce(io::Result<&Source>) + Send>;

/// Who the files are for.
#[derive(Clone, Copy)]
pub struct Receiver {
    /// A path for the files of a new drag, which nothing has.
    pub stand_in: fn() -> PathBuf,
    /// Asked after a drop: None if nobody wanted that path.
    pub wanted: fn(&Path) -> Option<Take>,
}

/// What a drop does by the keys and the button that are held, as in Explorer (WIN-D03), and by
/// what the program that the drag comes from allows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Held {
    /// No key: whoever takes the drop decides.
    Nothing,
    Copy,
    Move,
    Link,
    /// The right button: the user chooses from a menu.
    Menu,
}

/// `MK_ALT` of the Windows headers, which the crate doesn't have.
const MK_ALT: MODIFIERKEYS_FLAGS = MODIFIERKEYS_FLAGS(0x20);

thread_local! {
    static HELD: Cell<Option<Held>> = const { Cell::new(None) };
}

/// While a drop on one of this thread's windows is handled, what it does.
pub fn held() -> Option<Held> {
    HELD.get()
}

fn meaning(keys: MODIFIERKEYS_FLAGS, right: bool, allowed: DROPEFFECT) -> Held {
    let down = |key: MODIFIERKEYS_FLAGS| keys.0 & key.0 != 0;
    let allows = |effect: DROPEFFECT| allowed.0 & effect.0 != 0;
    let (control, shift) = (down(MK_CONTROL), down(MK_SHIFT));
    if right && allows(DROPEFFECT_MOVE) {
        Held::Menu
    } else if (down(MK_ALT) || control && shift) && allows(DROPEFFECT_LINK) {
        Held::Link
    } else if shift && !control && allows(DROPEFFECT_MOVE) {
        Held::Move
    } else if control || shift {
        Held::Copy
    } else {
        Held::Nothing
    }
}

/// Take such drops on `window` too, which has a target already. Call it on the window's thread.
pub fn accept(window: isize, receiver: Receiver) -> io::Result<()> {
    let window = HWND(window as *mut _);
    // SAFETY: OLE keeps the target of a window of this process in this property for as long as it
    // is registered, and it is cloned before that ends. A failed second registration puts the
    // first one back.
    unsafe {
        let own = GetPropW(window, w!("OleDropTargetInterface")).0;
        let inner = IDropTarget::from_raw_borrowed(&own)
            .cloned()
            .ok_or(io::ErrorKind::NotFound)?;
        RevokeDragDrop(window).map_err(failed)?;
        let target: IDropTarget = Target {
            inner: inner.clone(),
            receiver,
            stand_in: RefCell::default(),
            right: Cell::new(false),
        }
        .into();
        RegisterDragDrop(window, &target)
            .inspect_err(|_| {
                let _ = RegisterDragDrop(window, &inner);
            })
            .map_err(failed)
    }
}

#[implement(IDropTarget)]
struct Target {
    inner: IDropTarget,
    receiver: Receiver,
    /// What the window was shown for the files of the drag that is over it.
    stand_in: RefCell<Option<PathBuf>>,
    /// Whether it is dragged with the right button, which is up again when it is dropped.
    right: Cell<bool>,
}

impl Target {
    /// Show what the keys do, where the window takes the drag at all.
    ///
    /// # Safety
    /// `effect` is null or lives through the call.
    unsafe fn show(&self, keys: MODIFIERKEYS_FLAGS, allowed: DROPEFFECT, effect: *mut DROPEFFECT) {
        let shown = match meaning(keys, self.right.get(), allowed) {
            Held::Move => DROPEFFECT_MOVE,
            Held::Link => DROPEFFECT_LINK,
            Held::Nothing | Held::Copy | Held::Menu => return,
        };
        // SAFETY: as the caller says.
        if let Some(effect) = unsafe { effect.as_mut() }
            && *effect != DROPEFFECT_NONE
        {
            *effect = shown;
        }
    }
}

/// What a drag has instead of files on disk.
enum Offer {
    Files,
    Link(String),
}

fn offer(data: &IDataObject) -> Option<Offer> {
    let on_disk = request(CF_HDROP.0, -1, TYMED_HGLOBAL.0);
    let described = request(format(CFSTR_FILEDESCRIPTORW).ok()?, -1, TYMED_HGLOBAL.0);
    // SAFETY: the requests are complete and outlive the calls.
    let has = |wanted| unsafe { data.QueryGetData(wanted) } == S_OK;
    if has(&on_disk) {
        return None;
    }
    let files = has(&described);
    // Browsers offer a link as a small .url file too, and a picture with its address.
    if let Some(link) = link(data)
        && (!files || is_shortcut(data))
    {
        return Some(Offer::Link(link));
    }
    files.then_some(Offer::Files)
}

fn is_shortcut(data: &IDataObject) -> bool {
    let Ok(Some(source)) = Source::of(data.clone()) else {
        return false;
    };
    let [item] = source.items() else {
        return false;
    };
    let extension = Path::new(&item.name).extension();
    extension.is_some_and(|extension| extension.eq_ignore_ascii_case("url"))
}

fn link(data: &IDataObject) -> Option<String> {
    let wanted = request(format(CFSTR_INETURLW).ok()?, -1, TYMED_HGLOBAL.0);
    let medium = Medium::get(data, &wanted).ok()?;
    let text = medium.with_bytes(|bytes| {
        let units = bytes
            .as_chunks()
            .0
            .iter()
            .map(|&unit| u16::from_le_bytes(unit));
        String::from_utf16(&units.take_while(|&unit| unit != 0).collect::<Vec<_>>())
    });
    let text = text.ok()?.ok()?;
    let is_web = ["http://", "https://"].iter().any(|scheme| {
        (text.get(..scheme.len())).is_some_and(|start| start.eq_ignore_ascii_case(scheme))
    });
    is_web.then_some(text)
}

#[allow(non_snake_case)]
impl IDropTarget_Impl for Target_Impl {
    fn DragEnter(
        &self,
        data: Ref<IDataObject>,
        keys: MODIFIERKEYS_FLAGS,
        at: &POINTL,
        effect: *mut DROPEFFECT,
    ) -> Result<()> {
        let data = data.ok()?;
        self.stand_in.take();
        self.right.set(keys.0 & MK_RBUTTON.0 != 0);
        // SAFETY: COM passes an effect that lives through the call.
        let allowed = unsafe { effect.as_ref() }.map_or(DROPEFFECT_NONE, |allowed| *allowed);
        let copies = allowed.0 & DROPEFFECT_COPY.0 != 0;
        let shown = match copies.then(|| offer(data)).flatten() {
            None => None,
            Some(Offer::Link(link)) => Some(drop_list([OsStr::new(&link)])),
            Some(Offer::Files) => {
                let path = (self.receiver.stand_in)();
                let list = drop_list([path.as_os_str()]);
                self.stand_in.replace(Some(path));
                Some(list)
            }
        };
        let data = match shown {
            Some(list) => Shown {
                list,
                data: data.clone(),
            }
            .into(),
            None => data.clone(),
        };
        // SAFETY: these are the arguments COM passed, and an object that lives through the call.
        unsafe {
            self.inner.DragEnter(&data, keys, *at, effect)?;
            self.show(keys, allowed, effect);
        }
        Ok(())
    }

    fn DragOver(
        &self,
        keys: MODIFIERKEYS_FLAGS,
        at: &POINTL,
        effect: *mut DROPEFFECT,
    ) -> Result<()> {
        // SAFETY: these are the arguments COM passed.
        unsafe {
            let allowed = effect.as_ref().map_or(DROPEFFECT_NONE, |allowed| *allowed);
            self.inner.DragOver(keys, *at, effect)?;
            self.show(keys, allowed, effect);
        }
        Ok(())
    }

    fn DragLeave(&self) -> Result<()> {
        self.stand_in.take();
        // SAFETY: a plain call.
        unsafe { self.inner.DragLeave() }
    }

    fn Drop(
        &self,
        data: Ref<IDataObject>,
        keys: MODIFIERKEYS_FLAGS,
        at: &POINTL,
        effect: *mut DROPEFFECT,
    ) -> Result<()> {
        let data = data.ok()?;
        let stand_in = self.stand_in.take();
        // SAFETY: COM passes an effect that lives through the call.
        let allowed = unsafe { effect.as_ref() }.map_or(DROPEFFECT_NONE, |allowed| *allowed);
        HELD.set(Some(meaning(keys, self.right.get(), allowed)));
        // The window says that it copied, whatever was held. Told of a move, the program would
        // delete the files, which are moved by a job of ours.
        // SAFETY: these are the arguments COM passed.
        let done = unsafe { self.inner.Drop(data, keys, *at, effect) };
        HELD.set(None);
        if let Some(take) = stand_in.and_then(|path| (self.receiver.wanted)(&path)) {
            receive(data, take);
        }
        done
    }
}

/// Programs that can give their files after the drop do so while the window goes on. The others
/// give them now or never.
fn receive(data: &IDataObject, take: Take) {
    // SAFETY: plain calls on an object that lives through them.
    let later = data
        .cast::<IDataObjectAsyncCapability>()
        .ok()
        .filter(|later| unsafe { later.GetAsyncMode() }.is_ok_and(BOOL::as_bool))
        .and_then(|later| {
            let sent = (
                AgileReference::new(data).ok()?,
                AgileReference::new(&later).ok()?,
            );
            // Nothing that can fail comes after it, except a thread that can't start.
            unsafe { later.StartOperation(None) }.ok()?;
            Some(sent)
        });
    let Some((data, later)) = later else {
        give(data.clone(), take);
        return;
    };
    std::thread::spawn(move || {
        let _ole = match Ole::start() {
            Ok(ole) => ole,
            Err(error) => return take(Err(error)),
        };
        match data.resolve() {
            Ok(data) => give(data, take),
            Err(error) => take(Err(failed(error))),
        }
        if let Ok(later) = later.resolve() {
            // SAFETY: a plain call. It lets the program free what it held.
            let _ = unsafe { later.EndOperation(S_OK, None, DROPEFFECT_COPY.0) };
        }
    });
}

fn give(data: IDataObject, take: Take) {
    match Source::of(data) {
        Ok(Some(source)) => take(Ok(&source)),
        Ok(None) => take(Err(io::ErrorKind::NotFound.into())),
        Err(error) => take(Err(error)),
    }
}

/// The dragged object with a list of files added, which GPUI reads. All else is the program's,
/// such as the picture under the pointer.
#[implement(IDataObject)]
struct Shown {
    list: Vec<u8>,
    data: IDataObject,
}

impl Shown {
    fn is_list(wanted: *const FORMATETC) -> bool {
        // SAFETY: COM passes a request that lives through the call.
        unsafe { wanted.as_ref() }.is_some_and(|wanted| {
            wanted.cfFormat == CF_HDROP.0 && wanted.tymed & TYMED_HGLOBAL.0 as u32 != 0
        })
    }
}

// SAFETY, for every call here: the arguments are passed on as COM gave them.
#[allow(non_snake_case)]
impl IDataObject_Impl for Shown_Impl {
    fn GetData(&self, wanted: *const FORMATETC) -> Result<STGMEDIUM> {
        if Shown::is_list(wanted) {
            return Ok(block(&self.list));
        }
        unsafe { self.data.GetData(wanted) }
    }

    fn GetDataHere(&self, wanted: *const FORMATETC, to: *mut STGMEDIUM) -> Result<()> {
        unsafe { self.data.GetDataHere(wanted, to) }
    }

    fn QueryGetData(&self, wanted: *const FORMATETC) -> HRESULT {
        if Shown::is_list(wanted) {
            return S_OK;
        }
        unsafe { self.data.QueryGetData(wanted) }
    }

    fn GetCanonicalFormatEtc(&self, _: *const FORMATETC, _: *mut FORMATETC) -> HRESULT {
        E_NOTIMPL
    }

    fn SetData(
        &self,
        format: *const FORMATETC,
        medium: *const STGMEDIUM,
        release: BOOL,
    ) -> Result<()> {
        unsafe { self.data.SetData(format, medium, release.as_bool()) }
    }

    fn EnumFormatEtc(&self, direction: u32) -> Result<IEnumFORMATETC> {
        unsafe { self.data.EnumFormatEtc(direction) }
    }

    fn DAdvise(&self, _: *const FORMATETC, _: u32, _: Ref<IAdviseSink>) -> Result<u32> {
        Err(E_NOTIMPL.into())
    }

    fn DUnadvise(&self, _: u32) -> Result<()> {
        Err(E_NOTIMPL.into())
    }

    fn EnumDAdvise(&self) -> Result<IEnumSTATDATA> {
        Err(E_NOTIMPL.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsString;
    use std::sync::Mutex;
    use std::time::{Duration, Instant};

    use windows::Win32::UI::Shell::{DragQueryFileW, HDROP};
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DestroyWindow, DispatchMessageW, HWND_MESSAGE, MSG, PM_REMOVE,
        PeekMessageW, WINDOW_EX_STYLE, WINDOW_STYLE,
    };

    use crate::virtual_files::testing::offered;

    /// What a window of GPUI does: it reads the files as they come in, and drops those.
    #[implement(IDropTarget)]
    struct Window;

    static SHOWN: Mutex<Vec<String>> = Mutex::new(Vec::new());
    static DROPPED_WITH: Mutex<Option<Held>> = Mutex::new(None);
    static DROPPED: Mutex<Vec<String>> = Mutex::new(Vec::new());
    static GOT: Mutex<Vec<(OsString, Vec<u8>)>> = Mutex::new(Vec::new());
    static WANTED: Mutex<bool> = Mutex::new(true);
    /// The tests share all of these.
    static ONE: Mutex<()> = Mutex::new(());

    #[allow(non_snake_case)]
    impl IDropTarget_Impl for Window_Impl {
        fn DragEnter(
            &self,
            data: Ref<IDataObject>,
            _: MODIFIERKEYS_FLAGS,
            _: &POINTL,
            _: *mut DROPEFFECT,
        ) -> Result<()> {
            let data = data.ok()?;
            let wanted = request(CF_HDROP.0, -1, TYMED_HGLOBAL.0);
            SHOWN.lock().unwrap().clear();
            if unsafe { data.QueryGetData(&wanted) } != S_OK {
                return Ok(());
            }
            let medium = Medium::get(data, &wanted)?;
            let list = HDROP(medium.memory().unwrap().0);
            let count = unsafe { DragQueryFileW(list, u32::MAX, None) };
            for index in 0..count {
                let mut name = vec![0; 1000];
                let length = unsafe { DragQueryFileW(list, index, Some(&mut name)) } as usize;
                let name = String::from_utf16(&name[..length]).unwrap();
                SHOWN.lock().unwrap().push(name);
            }
            Ok(())
        }

        fn DragOver(
            &self,
            _: MODIFIERKEYS_FLAGS,
            _: &POINTL,
            effect: *mut DROPEFFECT,
        ) -> Result<()> {
            unsafe { *effect = DROPEFFECT_COPY };
            Ok(())
        }

        fn DragLeave(&self) -> Result<()> {
            SHOWN.lock().unwrap().clear();
            Ok(())
        }

        fn Drop(
            &self,
            _: Ref<IDataObject>,
            _: MODIFIERKEYS_FLAGS,
            _: &POINTL,
            effect: *mut DROPEFFECT,
        ) -> Result<()> {
            unsafe { *effect = DROPEFFECT_COPY };
            *DROPPED_WITH.lock().unwrap() = held();
            *DROPPED.lock().unwrap() = std::mem::take(&mut *SHOWN.lock().unwrap());
            Ok(())
        }
    }

    const STAND_IN: &str = "C:\\nowhere\\offered";

    fn wanted(path: &Path) -> Option<Take> {
        assert_eq!(path, Path::new(STAND_IN));
        WANTED.lock().unwrap().then(|| -> Take {
            Box::new(|source| {
                let source = source.unwrap();
                for (index, item) in source.items().iter().enumerate() {
                    let mut bytes = Vec::new();
                    if !item.folder {
                        source.write(index, &mut bytes, || Ok(())).unwrap();
                    }
                    GOT.lock().unwrap().push((item.name.clone(), bytes));
                }
            })
        })
    }

    /// Runs `test` with what drags over and drops on a window, as OLE does.
    fn with_window(test: impl FnOnce(&dyn Fn(&IDataObject, bool))) {
        with_target(|target| {
            test(&|data, drop| {
                let (keys, at) = (MODIFIERKEYS_FLAGS(1), POINTL::default());
                let mut effect = DROPEFFECT_COPY;
                // SAFETY: the effect lives through the calls.
                unsafe {
                    target.DragEnter(data, keys, at, &mut effect).unwrap();
                    target.DragOver(keys, at, &mut effect).unwrap();
                    if drop {
                        target.Drop(data, keys, at, &mut effect).unwrap();
                    } else {
                        target.DragLeave().unwrap();
                    }
                }
            });
        });
    }

    fn with_target(test: impl FnOnce(&IDropTarget)) {
        let _one = ONE.lock().unwrap();
        let _ole = Ole::start().unwrap();
        // SAFETY: the window and its targets live and end on this thread.
        unsafe {
            let window = CreateWindowExW(
                WINDOW_EX_STYLE::default(),
                w!("STATIC"),
                None,
                WINDOW_STYLE::default(),
                0,
                0,
                0,
                0,
                Some(HWND_MESSAGE),
                None,
                None,
                None,
            )
            .unwrap();
            let receiver = Receiver {
                stand_in: || STAND_IN.into(),
                wanted,
            };
            assert!(accept(window.0 as isize, receiver).is_err());
            let own: IDropTarget = Window.into();
            RegisterDragDrop(window, &own).unwrap();
            accept(window.0 as isize, receiver).unwrap();
            let raw = GetPropW(window, w!("OleDropTargetInterface")).0;
            let target = IDropTarget::from_raw_borrowed(&raw).unwrap().clone();
            assert_ne!(target, own);
            test(&target);
            drop(target);
            RevokeDragDrop(window).unwrap();
            DestroyWindow(window).unwrap();
        }
        SHOWN.lock().unwrap().clear();
        DROPPED.lock().unwrap().clear();
        GOT.lock().unwrap().clear();
    }

    fn dropped() -> Vec<String> {
        std::mem::take(&mut *DROPPED.lock().unwrap())
    }

    #[test]
    fn files_that_are_not_on_disk_are_asked_for_where_they_are_wanted() {
        with_window(|drag| {
            let mail = offered(
                &[
                    ("a.txt", Some(b"one")),
                    ("In", None),
                    ("In\\b", Some(b"two")),
                ],
                &[],
            );
            let mail = mail.unwrap();
            drag(&mail, true);
            assert_eq!(dropped(), [STAND_IN]);
            let got = std::mem::take(&mut *GOT.lock().unwrap());
            let expected: [(&str, &[u8]); 3] = [("a.txt", b"one"), ("In", b""), ("In\\b", b"two")];
            assert!(
                got.iter()
                    .map(|(name, bytes)| (name.to_str().unwrap(), &bytes[..]))
                    .eq(expected)
            );
            // Moved on, or dropped where nobody takes files.
            drag(&mail, false);
            *WANTED.lock().unwrap() = false;
            drag(&mail, true);
            *WANTED.lock().unwrap() = true;
            assert!(GOT.lock().unwrap().is_empty());
        });
    }

    #[test]
    fn the_keys_say_what_a_drop_does() {
        const LEFT: MODIFIERKEYS_FLAGS = MODIFIERKEYS_FLAGS(1);
        const ALL: DROPEFFECT =
            DROPEFFECT(DROPEFFECT_COPY.0 | DROPEFFECT_MOVE.0 | DROPEFFECT_LINK.0);
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a.txt");
        std::fs::write(&file, "").unwrap();
        with_target(|target| {
            let data = crate::drag_out::data(&[&file]).unwrap();
            for (button, keys, allowed, shown, does) in [
                (LEFT, 0, ALL, DROPEFFECT_COPY, Held::Nothing),
                (LEFT, MK_CONTROL.0, ALL, DROPEFFECT_COPY, Held::Copy),
                (LEFT, MK_SHIFT.0, ALL, DROPEFFECT_MOVE, Held::Move),
                (LEFT, MK_ALT.0, ALL, DROPEFFECT_LINK, Held::Link),
                (
                    LEFT,
                    MK_CONTROL.0 | MK_SHIFT.0,
                    ALL,
                    DROPEFFECT_LINK,
                    Held::Link,
                ),
                (MK_RBUTTON, 0, ALL, DROPEFFECT_COPY, Held::Menu),
                // A program that wants to keep its files.
                (
                    LEFT,
                    MK_SHIFT.0,
                    DROPEFFECT_COPY,
                    DROPEFFECT_COPY,
                    Held::Copy,
                ),
                (
                    LEFT,
                    MK_ALT.0,
                    DROPEFFECT_COPY,
                    DROPEFFECT_COPY,
                    Held::Nothing,
                ),
                (
                    MK_RBUTTON,
                    0,
                    DROPEFFECT_COPY,
                    DROPEFFECT_COPY,
                    Held::Nothing,
                ),
            ] {
                let (keys, at) = (MODIFIERKEYS_FLAGS(keys), POINTL::default());
                let mut effect = allowed;
                // SAFETY: the effect lives through the calls.
                unsafe {
                    target.DragEnter(&data, button, at, &mut effect).unwrap();
                    effect = allowed;
                    target.DragOver(button | keys, at, &mut effect).unwrap();
                    assert_eq!(effect, shown, "{does:?}");
                    effect = allowed;
                    target.Drop(&data, keys, at, &mut effect).unwrap();
                }
                // Never a move, after which the program would delete them itself.
                assert_eq!(effect, DROPEFFECT_COPY);
                assert_eq!(DROPPED_WITH.lock().unwrap().take(), Some(does));
                assert_eq!(held(), None);
            }
        });
    }

    #[test]
    fn links_come_as_their_text_and_pictures_as_files() {
        let address = "https://example.org/\u{fc}.png";
        let shown = |name| {
            let mut text = Vec::new();
            with_window(|drag| {
                let web = offered(&[(name, Some(b"x"))], &[(CFSTR_INETURLW, address)]);
                drag(&web.unwrap(), true);
                text = dropped();
            });
            text
        };
        assert_eq!(shown("Example.url"), [address]);
        assert_eq!(shown("\u{fc}.png"), [STAND_IN]);
    }

    #[test]
    fn files_on_disk_and_in_a_zip_come_from_the_shell() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let zip = crate::shell_recycle::drive_path(&root)
            .unwrap()
            .join("archive.zip");
        std::fs::write(&zip, include_bytes!("../../xx-sys/tests/data/two.zip")).unwrap();
        with_window(|drag| {
            drag(&crate::drag_out::data(&[&zip]).unwrap(), true);
            assert_eq!(dropped(), [zip.to_str().unwrap()]);
            assert!(GOT.lock().unwrap().is_empty());

            drag(
                &crate::drag_out::data(&[zip.join("hello.txt")]).unwrap(),
                true,
            );
            assert_eq!(dropped(), [STAND_IN]);
            // It may come later, from another thread that needs this one's answers.
            let since = Instant::now();
            while GOT.lock().unwrap().is_empty() {
                assert!(since.elapsed() < Duration::from_secs(20));
                let mut message = MSG::default();
                // SAFETY: the message is this loop's own.
                unsafe {
                    while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
                        DispatchMessageW(&message);
                    }
                }
                std::thread::sleep(Duration::from_millis(1));
            }
            assert_eq!(
                *GOT.lock().unwrap(),
                [("hello.txt".into(), b"hello\n".to_vec())]
            );
        });
    }
}
