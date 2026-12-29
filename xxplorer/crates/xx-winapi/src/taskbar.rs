//! Progress on the taskbar buttons of a program's windows.

use std::collections::HashMap;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Mutex, OnceLock};

use windows::Win32::Foundation::{HWND, LPARAM};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
    CoUninitialize,
};
use windows::Win32::UI::Shell::{
    ITaskbarList3, TBPF_INDETERMINATE, TBPF_NOPROGRESS, TBPF_NORMAL, TBPF_PAUSED, TaskbarList,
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
    /// Waiting for a response, with the completed fraction when known.
    Paused(Option<f64>),
}

#[derive(Clone, Copy, Eq, Hash, PartialEq)]
enum Target {
    Process(u32),
    Window(isize),
}

/// Show it on this program's windows, those open now. Returns at once: a thread of its own talks
/// to Explorer, which may be slow or gone.
pub fn show(progress: Progress) {
    send(Target::Process(std::process::id()), progress);
}

/// Update one taskbar button belonging to this process. `window` is the native HWND.
pub fn show_for_window(window: isize, progress: Progress) {
    send(Target::Window(window), progress);
}

fn send(target: Target, progress: Progress) {
    static THREAD: OnceLock<Mutex<Sender<(Target, Progress)>>> = OnceLock::new();
    let sender = THREAD.get_or_init(|| {
        let (sender, wanted) = channel();
        let _ = std::thread::Builder::new()
            .name("xx-taskbar".into())
            .spawn(move || follow(&wanted));
        Mutex::new(sender)
    });
    if let Ok(sender) = sender.lock() {
        let _ = sender.send((target, progress));
    }
}

fn follow(wanted: &Receiver<(Target, Progress)>) {
    while let Ok(first) = wanted.recv() {
        // Keep the latest state for each window so a busy window does not hide another's update.
        let updates: HashMap<_, _> = std::iter::once(first).chain(wanted.try_iter()).collect();
        let _ = update_taskbar(updates);
    }
}

/// Show it on the windows of `process`. The thread must not be using COM otherwise.
pub fn show_on(process: u32, progress: Progress) -> Result<()> {
    update_taskbar([(Target::Process(process), progress)])
}

fn update_taskbar(updates: impl IntoIterator<Item = (Target, Progress)>) -> Result<()> {
    // SAFETY: this initializes COM for the calls below and ends it after the last object is gone.
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
        let result = set(updates);
        CoUninitialize();
        result
    }
}

fn set(updates: impl IntoIterator<Item = (Target, Progress)>) -> Result<()> {
    // SAFETY: COM is ready. Only send updates to handles still owned by the target process.
    unsafe {
        let list: ITaskbarList3 = CoCreateInstance(&TaskbarList, None, CLSCTX_INPROC_SERVER)?;
        list.HrInit()?;
        for (target, progress) in updates {
            match target {
                Target::Process(process) => {
                    for window in windows_of(process)? {
                        let _ = set_window(&list, window, progress);
                    }
                }
                Target::Window(window) => {
                    let window = HWND(window as *mut _);
                    let mut process = 0;
                    GetWindowThreadProcessId(window, Some(&mut process));
                    if process == std::process::id() {
                        let _ = set_window(&list, window, progress);
                    }
                }
            }
        }
    }
    Ok(())
}

fn set_window(list: &ITaskbarList3, window: HWND, progress: Progress) -> Result<()> {
    // SAFETY: The caller checked the native window and initialized COM on this thread.
    unsafe {
        let (state, part) = match progress {
            Progress::None => (TBPF_NOPROGRESS, None),
            Progress::Unknown => (TBPF_INDETERMINATE, None),
            Progress::Part(part) => (TBPF_NORMAL, Some(part)),
            Progress::Paused(part) => {
                if part.is_none() {
                    // Use the Shell's generic paused bar when the completion fraction is unknown.
                    list.SetProgressState(window, TBPF_INDETERMINATE)?;
                }
                (TBPF_PAUSED, part)
            }
        };
        list.SetProgressState(window, state)?;
        if let Some(part) = part {
            list.SetProgressValue(window, (part.clamp(0., 1.) * 100.).round() as u64, 100)?;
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
