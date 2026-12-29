//! WIN-X02: measure the desktop app in physical pixels as it moves between displays.

use std::collections::BTreeSet;
use std::fs;
use std::ptr::null;

use windows_sys::Win32::Foundation::{HWND, LPARAM, POINT, RECT};
use windows_sys::Win32::Graphics::Gdi::{
    ClientToScreen, EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITOR_DEFAULTTONULL,
    MONITORINFO, MonitorFromWindow, ScreenToClient,
};
use windows_sys::Win32::UI::HiDpi::{
    AreDpiAwarenessContextsEqual, DPI_AWARENESS_CONTEXT,
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForWindow, GetWindowDpiAwarenessContext,
    SetThreadDpiAwarenessContext,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetClientRect, GetWindowRect, HWND_TOPMOST, PostMessageW, SWP_NOACTIVATE, SWP_NOSIZE,
    SetWindowPos, WM_LBUTTONDOWN, WM_LBUTTONUP,
};
use windows_sys::core::BOOL;

use super::{App, Windows, picture_bounds, screen_reader::ScreenReader, until, windows_of};

pub(super) struct PhysicalPixels(DPI_AWARENESS_CONTEXT);

impl PhysicalPixels {
    pub(super) fn enter() -> Self {
        // SAFETY: only this thread's coordinates are changed to match UI Automation's.
        let previous =
            unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
        assert!(
            !previous.is_null(),
            "could not set the test thread's DPI context"
        );
        Self(previous)
    }
}

impl Drop for PhysicalPixels {
    fn drop(&mut self) {
        // SAFETY: the saved context came from this thread.
        unsafe { SetThreadDpiAwarenessContext(self.0) };
    }
}

fn displays() -> Vec<HMONITOR> {
    unsafe extern "system" fn collect(
        monitor: HMONITOR,
        _: HDC,
        _: *mut RECT,
        destination: LPARAM,
    ) -> BOOL {
        // SAFETY: enumeration is synchronous and destination is the vector below.
        unsafe { &mut *(destination as *mut Vec<HMONITOR>) }.push(monitor);
        1
    }
    let mut found: Vec<HMONITOR> = Vec::new();
    // SAFETY: the callback and its writable vector live until enumeration returns.
    assert_ne!(
        unsafe {
            EnumDisplayMonitors(
                std::ptr::null_mut(),
                null(),
                Some(collect),
                &raw mut found as LPARAM,
            )
        },
        0
    );
    assert!(!found.is_empty());
    found
}

fn display_of(window: HWND) -> HMONITOR {
    // SAFETY: the fixture window is owned by the running test app.
    unsafe { MonitorFromWindow(window, MONITOR_DEFAULTTONULL) }
}

fn move_to(window: HWND, monitor: HMONITOR, first: bool) -> u32 {
    let mut info = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    // SAFETY: the enumerated monitor and correctly sized writable structure are valid.
    assert_ne!(unsafe { GetMonitorInfoW(monitor, &mut info) }, 0);
    let work = info.rcWork;
    let (width, height, flags) = if first {
        // SAFETY: the fixture window belongs to the running test app.
        let dpi = i32::try_from(unsafe { GetDpiForWindow(window) }).unwrap();
        assert!(dpi > 0);
        let width = (work.right - work.left - 32).min(760 * dpi / 96);
        let height = (work.bottom - work.top - 32).min(450 * dpi / 96);
        (width, height, SWP_NOACTIVATE)
    } else {
        // Leave resizing to the app's native DPI-change route after the move.
        let mut current = RECT::default();
        // SAFETY: the fixture window rectangle is written to this local value.
        assert_ne!(unsafe { GetWindowRect(window, &mut current) }, 0);
        (
            current.right - current.left,
            current.bottom - current.top,
            SWP_NOACTIVATE | SWP_NOSIZE,
        )
    };
    let x = work.left + (work.right - work.left - width) / 2;
    let y = work.top + (work.bottom - work.top - height) / 2;
    // SAFETY: move only the fixture window.
    assert_ne!(
        unsafe { SetWindowPos(window, HWND_TOPMOST, x, y, width, height, flags) },
        0
    );
    until("the fixture window is on the target display", 10, || {
        // SAFETY: this only reads the fixture window's current DPI.
        let dpi = unsafe { GetDpiForWindow(window) };
        (display_of(window) == monitor && dpi > 0).then_some(dpi)
    })
}

fn click_row(window: HWND, (x, y): (i32, i32)) {
    let mut position = POINT { x, y };
    let mut client = RECT::default();
    // SAFETY: each call receives a writable structure and the fixture window.
    unsafe {
        assert_ne!(ScreenToClient(window, &mut position), 0);
        assert_ne!(GetClientRect(window, &mut client), 0);
    }
    assert!((0..client.right).contains(&position.x) && (0..client.bottom).contains(&position.y));
    let packed = LPARAM::from(i16::try_from(position.x).unwrap())
        | (LPARAM::from(i16::try_from(position.y).unwrap()) << 16);
    for message in [WM_LBUTTONDOWN, WM_LBUTTONUP] {
        // SAFETY: the click is posted to the fixture window with its own client coordinates.
        assert_ne!(unsafe { PostMessageW(window, message, 0, packed) }, 0);
    }
}

#[test]
#[ignore = "opens and moves a Windows desktop window"]
fn file_rows_and_hit_targets_follow_the_display_dpi() {
    const ROWS: [&str; 2] = ["a-dpi-row.txt", "b-dpi-row.txt"];
    let _dpi = PhysicalPixels::enter();
    let mut monitors = displays();
    let fixture = tempfile::tempdir().unwrap();
    let folder = xx_core::paths::canonicalize(fixture.path()).unwrap();
    let title = folder.file_name().unwrap().to_string_lossy();
    for name in ROWS {
        fs::write(folder.join(name), "DPI fixture").unwrap();
    }
    let windows = Windows::new();
    let app = App(windows
        .command(&[&folder])
        .env("XXPLORER_MULTI_INSTANCE", "1")
        .spawn()
        .unwrap());
    let window = until("the DPI fixture window", 40, || {
        windows_of(app.0.id())
            .into_iter()
            .find_map(|(window, name)| name.starts_with(title.as_ref()).then_some(window))
    });
    // SAFETY: check the actual fixture window's context, independent of the tester's context.
    assert_ne!(
        unsafe {
            AreDpiAwarenessContextsEqual(
                GetWindowDpiAwarenessContext(window),
                DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
            )
        },
        0,
        "the app is not per-monitor DPI aware"
    );
    let original = display_of(window);
    // Measure the original display first and again after visiting any other displays.
    monitors.sort_by_key(|&monitor| monitor != original);
    if monitors.len() > 1 {
        monitors.push(monitors[0]);
    }
    let reader = ScreenReader::new();
    let mut observed = BTreeSet::new();
    let mut baseline: Option<(u32, i32)> = None;
    for (index, monitor) in monitors.into_iter().enumerate() {
        let dpi = move_to(window, monitor, index == 0);
        let (height, name, at) = until("the fixture rows fit the display's DPI", 15, || {
            let nodes = reader.read(window);
            let row = |name: &str| {
                nodes
                    .iter()
                    .find(|node| node.kind == "option" && node.name == name)
            };
            let first = row(ROWS[0])?;
            let second = row(ROWS[1])?;
            let height = second.at.1 - first.at.1;
            let matches = baseline.is_none_or(|(old_dpi, old_height)| {
                let expected = f64::from(old_height) * f64::from(dpi) / f64::from(old_dpi);
                (f64::from(height) - expected).abs() <= 3.0
            });
            let (name, target) = if first.selected {
                (ROWS[1], second)
            } else {
                (ROWS[0], first)
            };
            (height > 0 && matches && !target.selected).then_some((height, name, target.at))
        });
        baseline.get_or_insert((dpi, height));
        observed.insert(dpi);
        println!("display {index}: {dpi} DPI, {height} physical pixels between file rows");

        click_row(window, at);
        until(
            "the file row under the measured point is selected",
            10,
            || {
                reader
                    .read(window)
                    .iter()
                    .any(|node| node.kind == "option" && node.name == name && node.selected)
                    .then_some(())
            },
        );
        let mut client = RECT::default();
        let mut origin = POINT::default();
        // SAFETY: both writable structures are for this fixture window's client area.
        unsafe {
            assert_ne!(GetClientRect(window, &mut client), 0);
            assert_ne!(ClientToScreen(window, &mut origin), 0);
        }
        let bounds = RECT {
            left: origin.x + client.left,
            top: origin.y + client.top,
            right: origin.x + client.right,
            bottom: origin.y + client.bottom,
        };
        picture_bounds(&format!("display-dpi-{dpi}-{index}"), Some(bounds));
    }
    if std::env::var_os("XXPLORER_TEST_MIXED_DPI").is_some() {
        assert!(
            observed.len() >= 2,
            "the test needs monitors at two different DPIs"
        );
    }
    if observed.len() == 1 {
        println!("only one DPI was available; no mixed-DPI transition was exercised");
    }
}
