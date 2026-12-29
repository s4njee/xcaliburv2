//! Windows' own Format dialog and drive tools, on a disk made for the test (WIN-H06, WIN-H07).
#![cfg(windows)]

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use std::{fs, thread};

use windows_sys::Win32::Foundation::{HWND, LPARAM, TRUE};
use windows_sys::Win32::System::Threading::GetCurrentProcessId;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetClassNameW, GetWindowTextW, GetWindowThreadProcessId, IDCANCEL, IDOK,
    IsWindowVisible, PostMessageW, WM_CLOSE, WM_COMMAND,
};
use windows_sys::core::BOOL;
use xx_winapi::drive_dialogs::{Formatted, format, has_tools, tools};

/// The dialogs of this process, the topmost first, with their titles.
fn dialogs() -> Vec<(HWND, String)> {
    unsafe extern "system" fn add(window: HWND, list: LPARAM) -> BOOL {
        let (mut process, mut class, mut title) = (0, [0u16; 64], [0u16; 256]);
        // SAFETY: a window that Windows just named, buffers of the lengths that are said, and the
        // list that `dialogs` passed.
        unsafe {
            GetWindowThreadProcessId(window, &mut process);
            let class_len = GetClassNameW(window, class.as_mut_ptr(), 64) as usize;
            let len = GetWindowTextW(window, title.as_mut_ptr(), 256) as usize;
            if process == GetCurrentProcessId()
                && IsWindowVisible(window) != 0
                && String::from_utf16_lossy(&class[..class_len]) == "#32770"
            {
                let title = String::from_utf16_lossy(&title[..len]);
                (*(list as *mut Vec<(HWND, String)>)).push((window, title));
            }
        }
        TRUE
    }
    let mut list = Vec::new();
    // SAFETY: the list lives for the whole call.
    unsafe { EnumWindows(Some(add), (&raw mut list) as LPARAM) };
    list
}

/// Wait until there are `count` dialogs, and give the topmost.
fn topmost(count: usize) -> HWND {
    let start = Instant::now();
    loop {
        let now = dialogs();
        if now.len() == count {
            println!("{:?}", now[0].1);
            thread::sleep(Duration::from_millis(500));
            return now[0].0;
        }
        assert!(start.elapsed() < Duration::from_secs(60), "{now:?}");
        thread::sleep(Duration::from_millis(50));
    }
}

fn press(dialog: HWND, button: i32) {
    // SAFETY: sends a button's number.
    unsafe { PostMessageW(dialog, WM_COMMAND, button as usize, 0) };
}

fn test_disk() -> PathBuf {
    let disks = std::env::var("XXPLORER_TEST_FORMAT").expect("a disk made for this test");
    assert!(!disks.to_ascii_uppercase().starts_with('C'), "{disks}");
    disks.into()
}

#[test]
#[ignore = "shows dialogs, and erases a disk made for it"]
fn windows_formats_a_drive_and_shows_its_tools() {
    let disk = test_disk();
    let file = disk.join("old.txt");
    fs::write(&file, "x").unwrap();

    let drive = disk.clone();
    let dialog = thread::spawn(move || format(&drive));
    press(topmost(1), IDCANCEL);
    assert_eq!(dialog.join().unwrap().unwrap(), Formatted::Cancelled);
    assert!(file.exists());

    let drive = disk.clone();
    let dialog = thread::spawn(move || format(&drive));
    let first = topmost(1);
    press(first, IDOK);
    // "This will erase all data", and then "Format complete".
    press(topmost(2), IDOK);
    let start = Instant::now();
    while file.exists() {
        assert!(start.elapsed() < Duration::from_secs(60));
        thread::sleep(Duration::from_millis(100));
    }
    thread::sleep(Duration::from_secs(3));
    press(topmost(2), IDOK);
    assert_eq!(topmost(1), first);
    press(first, IDCANCEL);
    assert_eq!(dialog.join().unwrap().unwrap(), Formatted::Done);
    assert_eq!(fs::read_dir(&disk).unwrap().count(), 0);

    assert!(has_tools(&disk) && !has_tools(Path::new(r"\\server\share\")));
    tools(&disk).unwrap();
    let sheet = topmost(1);
    // SAFETY: asks the window to close.
    unsafe { PostMessageW(sheet, WM_CLOSE, 0, 0) };
    topmost_gone();
}

fn topmost_gone() {
    let start = Instant::now();
    while !dialogs().is_empty() {
        assert!(start.elapsed() < Duration::from_secs(20));
        thread::sleep(Duration::from_millis(50));
    }
}
