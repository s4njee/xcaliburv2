//! Progress on the taskbar buttons of a program's windows.

use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Mutex, OnceLock};

use windows::Win32::Foundation::{HWND, LPARAM};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
    CoUninitialize,
};
use windows::Win32::UI::Shell::{
    ITaskbarList3, TBPF_INDETERMINATE, TBPF_NOPROGRESS, TBPF_NORMAL, TaskbarList,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GW_OWNER, GetWindow, GetWindowThreadProcessId, IsWindowVisible,
};
use windows::core::{BOOL, Result};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Progress {
    None,
    /// Something is going on.
    Unknown,
    /// From 0 to 1.
    Part(f64),
}

/// Show it on this program's windows, those open now. Returns at once: a thread of its own talks
/// to Explorer, which may be slow or gone.
pub fn show(progress: Progress) {
    static THREAD: OnceLock<Mutex<Sender<Progress>>> = OnceLock::new();
    let sender = THREAD.get_or_init(|| {
        let (sender, wanted) = channel();
        let _ = std::thread::Builder::new()
            .name("xx-taskbar".into())
            .spawn(move || follow(&wanted));
        Mutex::new(sender)
    });
    if let Ok(sender) = sender.lock() {
        let _ = sender.send(progress);
    }
}

fn follow(wanted: &Receiver<Progress>) {
    while let Ok(first) = wanted.recv() {
        // Only the newest counts.
        let progress = wanted.try_iter().last().unwrap_or(first);
        // Without a taskbar there is nothing to show it on.
        let _ = show_on(std::process::id(), progress);
    }
}

/// Show it on the windows of `process`. The thread must not be using COM otherwise.
pub fn show_on(process: u32, progress: Progress) -> Result<()> {
    // SAFETY: this initializes COM for the calls below and ends it after the last object is gone.
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
        let result = set(process, progress);
        CoUninitialize();
        result
    }
}

fn set(process: u32, progress: Progress) -> Result<()> {
    // SAFETY: COM is ready, and a window that has closed meanwhile is refused.
    unsafe {
        let list: ITaskbarList3 = CoCreateInstance(&TaskbarList, None, CLSCTX_INPROC_SERVER)?;
        list.HrInit()?;
        for window in windows_of(process)? {
            let _ = match progress {
                Progress::None => list.SetProgressState(window, TBPF_NOPROGRESS),
                Progress::Unknown => list.SetProgressState(window, TBPF_INDETERMINATE),
                Progress::Part(part) => list.SetProgressState(window, TBPF_NORMAL).and_then(|()| {
                    list.SetProgressValue(window, (part.clamp(0., 1.) * 100.) as u64, 100)
                }),
            };
        }
    }
    Ok(())
}

/// Those with a button of their own: visible, and not another window's.
fn windows_of(process: u32) -> Result<Vec<HWND>> {
    unsafe extern "system" fn add(window: HWND, found: LPARAM) -> BOOL {
        // SAFETY: `found` is the list below, which outlives EnumWindows.
        unsafe { (*(found.0 as *mut Vec<HWND>)).push(window) };
        true.into()
    }
    let mut all: Vec<HWND> = Vec::new();
    // SAFETY: `add` gets the list while it is alive. The others only ask about a window.
    unsafe {
        EnumWindows(Some(add), LPARAM(&raw mut all as isize))?;
        all.retain(|&window| {
            let mut owner = 0;
            GetWindowThreadProcessId(window, Some(&mut owner));
            owner == process
                && IsWindowVisible(window).as_bool()
                && GetWindow(window, GW_OWNER).is_err()
        });
    }
    Ok(all)
}
