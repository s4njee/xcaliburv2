use std::ffi::OsString;
use std::os::windows::ffi::OsStringExt;
use std::os::windows::io::{FromRawHandle, OwnedHandle};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use windows::Win32::Foundation::{FILETIME, HWND, LPARAM, POINT, RECT};
use windows::Win32::Graphics::Dwm::{
    DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute,
};
use windows::Win32::System::Threading::{
    GetProcessTimes, OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
    QueryFullProcessImageNameW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GA_ROOT, GWL_EXSTYLE, GetAncestor, GetClassNameW, GetForegroundWindow,
    GetWindowLongPtrW, GetWindowTextW, GetWindowThreadProcessId, IsIconic, IsWindowVisible,
    WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WindowFromPoint,
};
use windows::core::{BOOL, PWSTR};

use super::capture::{DpiContext, Region};

#[derive(Clone)]
pub(super) struct Window {
    handle: usize,
    pid: u32,
    created: u64,
    pub title: String,
    pub image: PathBuf,
}

impl Window {
    pub fn list() -> Result<Vec<Self>> {
        unsafe extern "system" fn push(window: HWND, data: LPARAM) -> BOOL {
            // EnumWindows invokes this synchronously while the stack vector lives.
            let handles = unsafe { &mut *(data.0 as *mut Vec<HWND>) };
            handles.push(window);
            true.into()
        }
        let mut handles = Vec::new();
        unsafe {
            EnumWindows(
                Some(push),
                LPARAM((&mut handles as *mut Vec<HWND>) as isize),
            )
        }?;
        Ok(handles.into_iter().filter_map(Self::read).collect())
    }

    pub fn select(query: &str) -> Result<Self> {
        let windows = Self::list()?;
        let ids: Vec<_> = windows
            .iter()
            .map(|window| format!("0x{:x}", window.handle))
            .collect();
        crate::window::select(
            ids.iter()
                .zip(&windows)
                .map(|(id, window)| (id.as_str(), window.title.as_str(), window.clone())),
            query,
        )
    }

    fn read(hwnd: HWND) -> Option<Self> {
        if !visible_app(hwnd) {
            return None;
        }
        let (pid, created, image) = owner(hwnd)?;
        let filename = image.file_name()?.to_string_lossy().to_ascii_lowercase();
        if matches!(
            filename.as_str(),
            "shellexperiencehost.exe"
                | "shellhost.exe"
                | "startmenuexperiencehost.exe"
                | "searchhost.exe"
                | "searchapp.exe"
                | "textinputhost.exe"
                | "lockapp.exe"
                | "logonui.exe"
                | "dwm.exe"
        ) {
            return None;
        }
        let mut title = [0u16; 512];
        let len = unsafe { GetWindowTextW(hwnd, &mut title) };
        if len <= 0 {
            return None;
        }
        Some(Self {
            handle: hwnd.0 as usize,
            pid,
            created,
            title: String::from_utf16_lossy(&title[..len as usize]),
            image,
        })
    }

    pub fn hwnd(&self) -> HWND {
        HWND(self.handle as *mut _)
    }

    pub fn validate(&self) -> Result<()> {
        let hwnd = self.hwnd();
        let (_, created, _) = owner(hwnd)
            .filter(|(pid, _, _)| *pid == self.pid && visible_app(hwnd))
            .context("the shared window closed or is no longer shareable")?;
        anyhow::ensure!(
            created == self.created,
            "the shared window's process changed"
        );
        Ok(())
    }

    pub fn foreground(&self) -> bool {
        unsafe { GetForegroundWindow() == self.hwnd() }
    }

    pub fn contains_point(&self, point: POINT) -> bool {
        unsafe { GetAncestor(WindowFromPoint(point), GA_ROOT) == self.hwnd() }
    }

    pub fn region(&self) -> Result<Region> {
        let _dpi = DpiContext::enter();
        let hwnd = self.hwnd();
        let mut rect = RECT::default();
        unsafe {
            DwmGetWindowAttribute(
                hwnd,
                DWMWA_EXTENDED_FRAME_BOUNDS,
                (&mut rect as *mut RECT).cast(),
                size_of::<RECT>() as u32,
            )
        }?;
        let width = usize::try_from(i64::from(rect.right) - i64::from(rect.left))?;
        let height = usize::try_from(i64::from(rect.bottom) - i64::from(rect.top))?;
        anyhow::ensure!(
            width >= 32 && height >= 32,
            "the shared window has no usable bounds"
        );
        Ok(Region {
            x: rect.left,
            y: rect.top,
            width,
            height,
        })
    }
}

fn visible_app(hwnd: HWND) -> bool {
    let mut cloaked = 0u32;
    let mut class = [0u16; 256];
    let len = unsafe { GetClassNameW(hwnd, &mut class) };
    if len <= 0
        || matches!(
            String::from_utf16_lossy(&class[..len as usize]).as_str(),
            "Shell_TrayWnd"
                | "Shell_SecondaryTrayWnd"
                | "NotifyIconOverflowWindow"
                | "TopLevelWindowForOverflowXamlIsland"
                | "Progman"
                | "WorkerW"
                | "ToastWnd"
        )
    {
        return false;
    }
    unsafe {
        IsWindowVisible(hwnd).as_bool()
            && !IsIconic(hwnd).as_bool()
            && (GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32
                & (WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE).0)
                == 0
            && DwmGetWindowAttribute(hwnd, DWMWA_CLOAKED, (&mut cloaked as *mut u32).cast(), 4)
                .is_ok()
            && cloaked == 0
    }
}

fn owner(window: HWND) -> Option<(u32, u64, PathBuf)> {
    let mut pid = 0;
    unsafe { GetWindowThreadProcessId(window, Some(&mut pid)) };
    let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }.ok()?;
    // Keep the same process open while collecting its start time and image path.
    let _process = unsafe { OwnedHandle::from_raw_handle(handle.0) };
    let (mut created, mut exited, mut kernel, mut user) = (
        FILETIME::default(),
        FILETIME::default(),
        FILETIME::default(),
        FILETIME::default(),
    );
    unsafe { GetProcessTimes(handle, &mut created, &mut exited, &mut kernel, &mut user) }.ok()?;
    let mut path = vec![0u16; 32_768];
    let mut len = path.len() as u32;
    unsafe {
        QueryFullProcessImageNameW(
            handle,
            PROCESS_NAME_WIN32,
            PWSTR(path.as_mut_ptr()),
            &mut len,
        )
    }
    .ok()?;
    let path = PathBuf::from(OsString::from_wide(&path[..len as usize]));
    let created = (u64::from(created.dwHighDateTime) << 32) | u64::from(created.dwLowDateTime);
    Some((pid, created, path))
}

pub(super) fn installed_in(image: &Path, directory: &Path) -> bool {
    let mut components = image.components();
    directory.components().all(|dir| {
        components.next().is_some_and(|component| {
            component
                .as_os_str()
                .to_string_lossy()
                .eq_ignore_ascii_case(&dir.as_os_str().to_string_lossy())
        })
    }) && components.next().is_some()
}
