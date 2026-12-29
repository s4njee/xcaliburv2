//! A dedicated STA for the Shell's recycle-only transfer. No RemoveItem or
//! IFileOperation deletion fallback is available to the recycle command. The
//! separate Bin namespace module accepts only enumerated items for explicit purge.

use std::{
    cell::RefCell,
    ffi::OsString,
    io,
    os::windows::ffi::{OsStrExt, OsStringExt},
    path::{Component, Path, PathBuf, Prefix},
    sync::{
        Arc, Mutex, PoisonError,
        mpsc::{self, Sender},
    },
    time::Duration,
};
use windows::{
    Win32::{
        Foundation::PROPERTYKEY,
        System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoTaskMemFree, CoUninitialize},
        UI::Shell::{
            BHID_Transfer, COPYENGINE_E_ACCESS_DENIED_SRC, COPYENGINE_E_RECYCLE_BIN_NOT_FOUND,
            COPYENGINE_E_RECYCLE_FORCE_NUKE, COPYENGINE_E_RECYCLE_SIZE_TOO_BIG,
            COPYENGINE_E_SHARING_VIOLATION_DEST, COPYENGINE_E_SHARING_VIOLATION_SRC,
            COPYENGINE_E_USER_CANCELLED, COPYENGINE_S_USER_RETRY, FOLDERID_RecycleBinFolder,
            IShellItem, ITransferAdviseSink, ITransferAdviseSink_Impl, ITransferSource,
            KF_FLAG_DEFAULT, SHCreateItemFromParsingName, SHGetKnownFolderItem, SIGDN_FILESYSPATH,
        },
    },
    core::{HRESULT, PCWSTR, PWSTR, Ref, implement},
};
pub(crate) mod bin;

use crate::directory::trash::RecycleRefused;

use windows_sys::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, MSG, PM_REMOVE, PeekMessageW, TranslateMessage, WM_QUIT,
};

/// The Shell takes no longer path, and Explorer recycles none either.
pub(crate) const LONGEST: usize = 259;

/// Windows makes a drive's bin with the first item in it, and fails for the others that come at
/// the same moment. So they go one at a time.
static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

/// Plain values only cross the worker boundary. No COM pointer is stored in undo.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub(crate) struct Receipt(pub(crate) PathBuf);

pub(crate) fn recycle(
    folder: &Path,
    name: &std::ffi::OsStr,
    verify: impl FnOnce() -> io::Result<()>,
) -> io::Result<Receipt> {
    let (folder, source) = (folder.to_owned(), folder.join(name));
    on_warm_sta(verify, move |verify| {
        let parent = shell_item(&folder)?;
        let source = shell_item(&source)?;
        let bin = recycle_bin()?;
        // SAFETY: all these COM references are live and confined to this STA. The built-in
        // Transfer handler is bound to a checked filesystem parent, not to arbitrary content.
        let transfer: ITransferSource =
            unsafe { parent.BindToHandler(None, &BHID_Transfer) }.map_err(com)?;
        let _quiet = QuietTransfer::install(&transfer)?;
        let _turn = (ONE_AT_A_TIME.lock()).unwrap_or_else(PoisonError::into_inner);
        verify()?;
        // SAFETY: RecycleItem and RemoveItem are distinct methods. TSF_NORMAL has no
        // replacement or permanent-removal flag. Never invoke any other method on error.
        let recycled = unsafe { transfer.RecycleItem(&source, &bin, 0) }.map_err(recycle_error)?;
        Ok(Receipt(filesystem_path(&recycled)?))
    })
}

pub(crate) fn recover(
    receipt: &Receipt,
    folder: &Path,
    name: &std::ffi::OsStr,
    verify: impl FnOnce() -> io::Result<()>,
) -> io::Result<()> {
    let (receipt, folder) = (receipt.0.clone(), folder.to_owned());
    let name = name.to_owned();
    on_warm_sta(verify, move |verify| {
        let source = shell_item(&receipt)?;
        let destination = shell_item(&folder)?;
        let bin = recycle_bin()?;
        let name_units: Vec<_> = name.encode_wide().chain([0]).collect();
        // SAFETY: built-in Recycle Bin Shell folder, with all interfaces living on this STA.
        // MoveItem is directed only at an exclusively claimed, empty recovery stage.
        let transfer: ITransferSource =
            unsafe { bin.BindToHandler(None, &BHID_Transfer) }.map_err(com)?;
        let _quiet = QuietTransfer::install(&transfer)?;
        verify()?;
        // SAFETY: the checked name is a single component and the buffer is NUL terminated.
        let moved =
            unsafe { transfer.MoveItem(&source, &destination, PCWSTR(name_units.as_ptr()), 0) }
                .map_err(com)?;
        if filesystem_path(&moved)? != folder.join(name) {
            return Err(invalid(
                "The Windows Shell returned an unexpected restore location",
            ));
        }
        Ok(())
    })
}

struct QuietTransfer<'a> {
    transfer: &'a ITransferSource,
    cookie: u32,
    _sink: ITransferAdviseSink,
}

impl<'a> QuietTransfer<'a> {
    fn install(transfer: &'a ITransferSource) -> io::Result<Self> {
        let sink: ITransferAdviseSink = NoUi::default().into();
        // SAFETY: both COM objects are on the worker STA and remain live for the
        // connection. The handler calls our non-interactive response methods.
        let cookie = unsafe { transfer.Advise(&sink) }.map_err(com)?;
        if cookie == 0 {
            return Err(invalid(
                "The Windows Shell did not install the headless transfer sink",
            ));
        }
        Ok(Self {
            transfer,
            cookie,
            _sink: sink,
        })
    }
}

impl Drop for QuietTransfer<'_> {
    fn drop(&mut self) {
        // SAFETY: this is the original live transfer and its own registered cookie.
        let _ = unsafe { self.transfer.Unadvise(self.cookie) };
    }
}

/// Nothing is asked. Windows refuses a folder holding a read-only item until it is told to try
/// again, as by Explorer's own question; the item goes to the bin still read-only. Everything
/// else that fails ends the transfer.
#[implement(ITransferAdviseSink)]
#[derive(Default)]
struct NoUi {
    /// The item last tried again, so that one Windows keeps refusing isn't tried forever.
    tried: RefCell<Option<PathBuf>>,
}

impl ITransferAdviseSink_Impl for NoUi_Impl {
    fn UpdateProgress(
        &self,
        _: u64,
        _: u64,
        _: i32,
        _: i32,
        _: i32,
        _: i32,
    ) -> windows::core::Result<()> {
        Ok(())
    }

    fn UpdateTransferState(&self, _: u32) -> windows::core::Result<()> {
        Ok(())
    }

    fn ConfirmOverwrite(
        &self,
        _: Ref<IShellItem>,
        _: Ref<IShellItem>,
        _: &PCWSTR,
    ) -> windows::core::Result<()> {
        COPYENGINE_E_USER_CANCELLED.ok()
    }

    fn ConfirmEncryptionLoss(&self, _: Ref<IShellItem>) -> windows::core::Result<()> {
        COPYENGINE_E_USER_CANCELLED.ok()
    }

    fn FileFailure(
        &self,
        item: Ref<IShellItem>,
        _: &PCWSTR,
        error: HRESULT,
        _: PWSTR,
        _: u32,
    ) -> windows::core::Result<()> {
        if error == COPYENGINE_E_ACCESS_DENIED_SRC
            && let Some(path) = item.as_ref().and_then(|item| filesystem_path(item).ok())
            && self.tried.borrow().as_ref() != Some(&path)
        {
            self.tried.replace(Some(path));
            return Err(COPYENGINE_S_USER_RETRY.into());
        }
        fail(error)
    }

    fn SubStreamFailure(
        &self,
        _: Ref<IShellItem>,
        _: &PCWSTR,
        error: HRESULT,
    ) -> windows::core::Result<()> {
        fail(error)
    }

    fn PropertyFailure(
        &self,
        _: Ref<IShellItem>,
        _: *const PROPERTYKEY,
        error: HRESULT,
    ) -> windows::core::Result<()> {
        fail(error)
    }
}

fn fail(error: HRESULT) -> windows::core::Result<()> {
    if error.is_err() {
        error.ok()
    } else {
        COPYENGINE_E_USER_CANCELLED.ok()
    }
}

fn recycle_bin() -> io::Result<IShellItem> {
    // SAFETY: reference to the built-in known-folder ID, current user, on an initialized STA.
    unsafe { SHGetKnownFolderItem(&FOLDERID_RecycleBinFolder, KF_FLAG_DEFAULT, None) }.map_err(com)
}

fn shell_item(path: &Path) -> io::Result<IShellItem> {
    let wide = shell_units(path)?;
    // SAFETY: the path is a terminated local DOS path on the worker STA. An exact
    // filesystem path round-trip is required before an item can be used for mutation.
    let item = unsafe { SHCreateItemFromParsingName(PCWSTR(wide.as_ptr()), None) }.map_err(com)?;
    if filesystem_path(&item)? != path {
        return Err(invalid(
            "The Windows Shell changed the spelling of the selected path",
        ));
    }
    Ok(item)
}

fn filesystem_path(item: &IShellItem) -> io::Result<PathBuf> {
    // SAFETY: the Shell allocates a terminated string with the COM allocator. Copy its raw
    // UTF-16 units before freeing it with the same allocator, on the worker thread.
    let path = unsafe {
        let raw = item.GetDisplayName(SIGDN_FILESYSPATH).map_err(com)?;
        if raw.is_null() {
            return Err(invalid("The Windows Shell returned no filesystem path"));
        }
        let path = PathBuf::from(OsString::from_wide(raw.as_wide()));
        CoTaskMemFree(Some(raw.0.cast()));
        path
    };
    shell_units(&path)?;
    Ok(path)
}

/// Adapt a path from our own checked Win32 handle to the Shell's DOS form.
pub(crate) fn drive_path(path: &Path) -> io::Result<PathBuf> {
    let mut wide: Vec<_> = path.as_os_str().encode_wide().collect();
    const VERBATIM: [u16; 4] = [92, 92, 63, 92];
    if wide.starts_with(&VERBATIM) {
        wide.drain(..VERBATIM.len());
    }
    let path = PathBuf::from(OsString::from_wide(&wide));
    shell_units(&path)?;
    Ok(path)
}

fn shell_units(path: &Path) -> io::Result<Vec<u16>> {
    if !path.is_absolute()
        || !matches!(path.components().next(), Some(Component::Prefix(prefix))
            if matches!(prefix.kind(), Prefix::Disk(_)))
    {
        return Err(invalid(
            "Recycle requires an ordinary local Windows drive path",
        ));
    }
    let mut wide: Vec<_> = path.as_os_str().encode_wide().collect();
    if wide.contains(&0) {
        return Err(invalid(
            "The Windows Shell cannot safely represent this recycle path",
        ));
    }
    if wide.len() > LONGEST {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            RecycleRefused::PathTooLong,
        ));
    }
    wide.push(0);
    Ok(wide)
}

fn invalid(error: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::Unsupported, error)
}

fn recycle_error(error: windows::core::Error) -> io::Error {
    let reason = match error.code() {
        COPYENGINE_E_RECYCLE_SIZE_TOO_BIG => RecycleRefused::TooLarge,
        COPYENGINE_E_RECYCLE_FORCE_NUKE => RecycleRefused::Disabled,
        COPYENGINE_E_RECYCLE_BIN_NOT_FOUND => RecycleRefused::BinUnavailable,
        _ => return com(error),
    };
    io::Error::new(io::ErrorKind::Unsupported, reason)
}

fn com(error: windows::core::Error) -> io::Error {
    let hresult = error.code().0 as u32;
    if matches!(
        error.code(),
        COPYENGINE_E_SHARING_VIOLATION_SRC | COPYENGINE_E_SHARING_VIOLATION_DEST
    ) {
        io::Error::from_raw_os_error(windows_sys::Win32::Foundation::ERROR_SHARING_VIOLATION as i32)
    } else if hresult >> 16 == 0x8007 {
        io::Error::from_raw_os_error((hresult & 0xffff) as i32)
    } else {
        io::Error::other(format!("Windows Shell: {error}"))
    }
}

type Task = Box<dyn FnOnce() + Send>;

/// How long a thread for the Shell waits for more to do. The next of many items comes much sooner.
const IDLE: Duration = Duration::from_millis(250);

thread_local! {
    /// The Shell's thread for what this one does.
    static WARM: RefCell<Option<Warm>> = const { RefCell::new(None) };
}

struct Warm {
    tasks: Sender<Task>,
    /// Held to send a task, and by the thread to stop, so that no task is lost between the two.
    open: Arc<Mutex<bool>>,
}

impl Warm {
    /// Gives the task back if the thread has stopped.
    fn send(&self, task: Task) -> Result<(), Task> {
        let open = self.open.lock().unwrap_or_else(PoisonError::into_inner);
        if !*open {
            return Err(task);
        }
        self.tasks.send(task).map_err(|mpsc::SendError(task)| task)
    }
}

/// Like [`on_sta`], but the next task soon after goes to the same thread: a new one has to get to
/// know the Shell's folders again, which takes longer than recycling a file. `verify` runs on the
/// calling thread, when `task` asks for it.
fn on_warm_sta<T: Send + 'static>(
    verify: impl FnOnce() -> io::Result<()>,
    task: impl FnOnce(&dyn Fn() -> io::Result<()>) -> io::Result<T> + Send + 'static,
) -> io::Result<T> {
    let (ask, asked) = mpsc::channel::<()>();
    let (answer, answered) = mpsc::channel();
    let (done, result) = mpsc::channel();
    let stopped = || io::Error::other("Windows Recycle Bin worker stopped");
    let task: Task = Box::new(move || {
        let result = task(&|| {
            ask.send(()).map_err(|_| stopped())?;
            answered.recv().map_err(|_| stopped())?
        });
        // The caller stops waiting for a question, and takes this.
        drop(ask);
        let _ = done.send(result);
    });
    WARM.with_borrow_mut(|warm| {
        let task = match warm {
            Some(warm) => match warm.send(task) {
                Ok(()) => return Ok(()),
                // It had nothing to do for a while.
                Err(task) => task,
            },
            None => task,
        };
        let new = warm_sta()?;
        new.send(task).map_err(|_| stopped())?;
        *warm = Some(new);
        Ok::<_, io::Error>(())
    })?;
    if asked.recv().is_ok() {
        let _ = answer.send(verify());
    }
    result
        .recv()
        .map_err(|_| io::Error::other("Windows Recycle Bin worker panicked"))?
}

fn warm_sta() -> io::Result<Warm> {
    let (sender, tasks) = mpsc::channel::<Task>();
    let open = Arc::new(Mutex::new(true));
    let its = open.clone();
    let (ready, started) = mpsc::channel();
    std::thread::Builder::new()
        .name("xxplorer-recycle-sta".into())
        .spawn(move || {
            // SAFETY: fresh thread. No reserved pointer is passed.
            let com = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok() };
            let failed = com.is_err();
            let _ = ready.send(com.map_err(self::com));
            if failed {
                return;
            }
            let _apartment = Sta;
            // As in `on_sta`.
            let _ = pump();
            loop {
                let task = tasks.recv_timeout(IDLE).or_else(|_| {
                    let mut open = its.lock().unwrap_or_else(PoisonError::into_inner);
                    let last = tasks.try_recv();
                    *open = last.is_ok();
                    last
                });
                let Ok(task) = task else { break };
                task();
                let _ = pump();
            }
        })?;
    started
        .recv()
        .map_err(|_| io::Error::other("Windows Recycle Bin worker stopped"))??;
    Ok(Warm {
        tasks: sender,
        open,
    })
}

fn on_sta<T: Send>(task: impl FnOnce() -> io::Result<T> + Send) -> io::Result<T> {
    std::thread::scope(|scope| {
        std::thread::Builder::new()
            .name("xxplorer-recycle-sta".into())
            .spawn_scoped(scope, || {
                // SAFETY: fresh thread. No reserved pointer is passed.
                unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok() }.map_err(com)?;
                let _apartment = Sta;
                // Establish the worker's message queue before binding any Shell object.
                // Synchronous COM dispatches incoming RPC on an STA as needed during its
                // calls. Drain queued window messages at both ends of this one-command worker.
                pump()?;
                let result = task();
                let _ = pump();
                result
            })?
            .join()
            .map_err(|_| io::Error::other("Windows Recycle Bin worker panicked"))?
    })
}

struct Sta;

impl Drop for Sta {
    fn drop(&mut self) {
        // SAFETY: this guard exists only after successful initialization on this thread.
        unsafe { CoUninitialize() };
    }
}

pub(crate) fn pump() -> io::Result<()> {
    let mut message = MSG::default();
    // SAFETY: the writable MSG and this STA's message queue stay live through dispatch.
    unsafe {
        while PeekMessageW(&mut message, std::ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
            if message.message == WM_QUIT {
                return Err(io::Error::new(
                    io::ErrorKind::Interrupted,
                    "Windows recycle worker was closed",
                ));
            }
            TranslateMessage(&message);
            DispatchMessageW(&message);
        }
    }
    Ok(())
}
