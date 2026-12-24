//! Current-coordinate maximize hit testing and native Snap hover for a
//! client-drawn caption on the pinned GPUI Windows frame.

use std::{cell::Cell, io, num::NonZeroIsize};
use windows_sys::Win32::{
    Foundation::{GetLastError, HWND, LPARAM, LRESULT, POINT, SetLastError, WPARAM},
    Graphics::Gdi::ScreenToClient,
    System::Threading::GetCurrentThreadId,
    UI::{
        Shell::{DefSubclassProc, GetWindowSubclass, RemoveWindowSubclass, SetWindowSubclass},
        WindowsAndMessaging::{
            DefWindowProcW, GWL_STYLE, GetWindowLongPtrW, GetWindowThreadProcessId, HTBOTTOMRIGHT,
            HTCLIENT, HTLEFT, HTMAXBUTTON, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE,
            SWP_NOSIZE, SWP_NOZORDER, SetWindowLongPtrW, SetWindowPos, WM_MOUSEMOVE, WM_NCDESTROY,
            WM_NCHITTEST, WM_NCMOUSEHOVER, WM_NCMOUSELEAVE, WM_NCMOUSEMOVE, WS_CAPTION,
            WS_MAXIMIZEBOX,
        },
    },
};

const CAPTION_SUBCLASS: usize = 0x5858_0101;

#[derive(Clone, Copy)]
pub struct MaximizeArea {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl MaximizeArea {
    fn contains(self, p: POINT) -> bool {
        self.left <= p.x && p.x < self.right && self.top <= p.y && p.y < self.bottom
    }
}

#[derive(Default)]
struct SnapState {
    maximize: Cell<Option<MaximizeArea>>,
}

fn on_window_thread(hwnd: HWND) -> bool {
    // SAFETY: GetWindowThreadProcessId validates the handle and takes no output.
    unsafe { GetWindowThreadProcessId(hwnd, std::ptr::null_mut()) == GetCurrentThreadId() }
}

/// Keep the ordinary Win32 caption style and let Windows own hover on the
/// maximizer. GPUI still owns the other hit regions, clicks and layout.
pub fn enable_snap_hover(raw_hwnd: NonZeroIsize) -> io::Result<()> {
    let hwnd = raw_hwnd.get() as HWND;
    if !on_window_thread(hwnd) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Expected an app window on this UI thread",
        ));
    }
    // SAFETY: the window is live on this thread. GWL_STYLE is a value, not a
    // pointer. The subclass callback and its allocation stay live until NCDESTROY.
    unsafe {
        let style = GetWindowLongPtrW(hwnd, GWL_STYLE);
        if style & WS_MAXIMIZEBOX as isize == 0 {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "Window cannot be maximized",
            ));
        }
        if style & WS_CAPTION as isize != WS_CAPTION as isize {
            SetLastError(0);
            if SetWindowLongPtrW(hwnd, GWL_STYLE, style | WS_CAPTION as isize) == 0
                && GetLastError() != 0
            {
                return Err(io::Error::last_os_error());
            }
            if SetWindowPos(
                hwnd,
                std::ptr::null_mut(),
                0,
                0,
                0,
                0,
                SWP_FRAMECHANGED | SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER,
            ) == 0
            {
                return Err(io::Error::last_os_error());
            }
        }
        let mut existing = 0;
        if GetWindowSubclass(hwnd, Some(snap_hover), CAPTION_SUBCLASS, &mut existing) != 0 {
            return Ok(());
        }
        let state = Box::into_raw(Box::new(SnapState::default()));
        if SetWindowSubclass(hwnd, Some(snap_hover), CAPTION_SUBCLASS, state as usize) == 0 {
            drop(Box::from_raw(state));
            return Err(io::Error::other(
                "Could not install the native Snap hover bridge",
            ));
        }
    }
    Ok(())
}

/// Supply the actual rendered maximize bounds in client device pixels.
pub fn set_maximize_area(raw_hwnd: NonZeroIsize, area: MaximizeArea) {
    let hwnd = raw_hwnd.get() as HWND;
    if !on_window_thread(hwnd) {
        return;
    }
    // SAFETY: the callback and ID uniquely identify our state. Both publishing
    // and subclass dispatch happen on this window's thread.
    unsafe {
        let mut data = 0;
        if GetWindowSubclass(hwnd, Some(snap_hover), CAPTION_SUBCLASS, &mut data) != 0 {
            (*(data as *const SnapState)).maximize.set(Some(area));
        }
    }
}

fn screen_point(lparam: LPARAM) -> POINT {
    POINT {
        x: lparam as i16 as i32,
        y: (lparam >> 16) as i16 as i32,
    }
}

unsafe extern "system" fn snap_hover(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    id: usize,
    data: usize,
) -> LRESULT {
    // SAFETY: comctl32 supplied the live window and subclass state. Copy the
    // bounds before dispatch, since downstream handlers can enter a nested
    // queue. Release the allocation once, during subclass removal.
    unsafe {
        match msg {
            WM_NCHITTEST => {
                let maximize = (*(data as *const SnapState)).maximize.get();
                let mut p = screen_point(lparam);
                let current = maximize
                    .is_some_and(|area| ScreenToClient(hwnd, &mut p) != 0 && area.contains(p));
                let hit = DefSubclassProc(hwnd, msg, wparam, lparam);
                if maximize.is_none() || (HTLEFT as isize..=HTBOTTOMRIGHT as isize).contains(&hit) {
                    hit
                } else if current {
                    HTMAXBUTTON as isize
                } else if hit == HTMAXBUTTON as isize {
                    // GPUI's cached pointer can still be over the old area.
                    // Deliver the normal client move so the cache can catch up.
                    HTCLIENT as isize
                } else {
                    hit
                }
            }
            WM_NCMOUSEMOVE if wparam == HTMAXBUTTON as usize => {
                let mut p = screen_point(lparam);
                if ScreenToClient(hwnd, &mut p) != 0 {
                    // Refresh GPUI's client hover without invoking its own
                    // non-client mouse tracking over the system's maximizer.
                    let packed = u32::from(p.x as u16) | (u32::from(p.y as u16) << 16);
                    DefSubclassProc(hwnd, WM_MOUSEMOVE, 0, packed as isize);
                }
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
            WM_NCMOUSEHOVER if wparam == HTMAXBUTTON as usize => {
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
            WM_NCMOUSELEAVE => {
                DefSubclassProc(hwnd, msg, wparam, lparam);
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
            WM_NCDESTROY => {
                RemoveWindowSubclass(hwnd, Some(snap_hover), id);
                let state = Box::from_raw(data as *mut SnapState);
                let result = DefSubclassProc(hwnd, msg, wparam, lparam);
                drop(state);
                result
            }
            _ => DefSubclassProc(hwnd, msg, wparam, lparam),
        }
    }
}
