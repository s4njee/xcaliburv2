#![cfg(windows)]

use std::{env, fs, io, process::Command, ptr};
use windows_sys::{
    Win32::{
        Foundation::HWND,
        System::{
            DataExchange::{
                CloseClipboard, GetClipboardData, OpenClipboard, RegisterClipboardFormatW,
            },
            Memory::{GlobalLock, GlobalSize, GlobalUnlock},
            Ole::DROPEFFECT_COPY,
            StationsAndDesktops::{
                CreateDesktopW, CreateWindowStationW, GetProcessWindowStation,
                GetUserObjectInformationW, SetProcessWindowStation, SetThreadDesktop, UOI_NAME,
            },
            SystemServices::MAXIMUM_ALLOWED,
        },
        UI::WindowsAndMessaging::{CreateWindowExW, DestroyWindow},
    },
    core::w,
};
use xx_winapi::clipboard;

fn nonzero(value: i32) {
    assert_ne!(value, 0, "{}", io::Error::last_os_error());
}

fn isolated_owner() -> HWND {
    let name: Vec<u16> = format!("xxtract-clipboard-{}", std::process::id())
        .encode_utf16()
        .chain([0])
        .collect();
    // SAFETY: this runs only in the test subprocess. The station has a distinct name and
    // a private clipboard. Leave the station and desktop handles owned by the subprocess.
    unsafe {
        let original = GetProcessWindowStation();
        let station = CreateWindowStationW(name.as_ptr(), 0, MAXIMUM_ALLOWED, ptr::null());
        assert!(!station.is_null(), "{}", io::Error::last_os_error());
        assert_ne!(station, original);
        nonzero(SetProcessWindowStation(station));
        let mut actual = [0u16; 64];
        let mut used = 0;
        nonzero(GetUserObjectInformationW(
            GetProcessWindowStation(),
            UOI_NAME,
            actual.as_mut_ptr().cast(),
            size_of_val(&actual) as u32,
            &mut used,
        ));
        assert_eq!(actual.get(..name.len()), Some(name.as_slice()));
        let desktop = CreateDesktopW(
            w!("ClipboardTest"),
            ptr::null(),
            ptr::null(),
            0,
            MAXIMUM_ALLOWED,
            ptr::null(),
        );
        assert!(!desktop.is_null(), "{}", io::Error::last_os_error());
        nonzero(SetThreadDesktop(desktop));
        let window = CreateWindowExW(
            0,
            w!("STATIC"),
            w!(""),
            0,
            0,
            0,
            1,
            1,
            ptr::null_mut(),
            ptr::null_mut(),
            ptr::null_mut(),
            ptr::null(),
        );
        assert!(!window.is_null(), "{}", io::Error::last_os_error());
        window
    }
}

#[test]
#[ignore = "requires permission to create a private Windows window station"]
fn copies_files_and_preserves_a_newer_clipboard_write() {
    const CHILD: &str = "XXTRACT_ISOLATED_CLIPBOARD_TEST";
    if env::var_os(CHILD).is_none() {
        let result = Command::new(env::current_exe().unwrap())
            .args([
                "--exact",
                "copies_files_and_preserves_a_newer_clipboard_write",
                "--ignored",
                "--nocapture",
            ])
            .env(CHILD, "1")
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{}\n{}",
            String::from_utf8_lossy(&result.stdout),
            String::from_utf8_lossy(&result.stderr)
        );
        return;
    }
    let owner = isolated_owner();
    let fixture = tempfile::tempdir().unwrap();
    let file = fixture.path().join("日本語.txt");
    let folder = fixture.path().join("folder");
    fs::write(&file, b"fixture").unwrap();
    fs::create_dir(&folder).unwrap();
    let expected = clipboard::sequence();
    let paths = vec![file, folder];
    assert!(clipboard::put_file_copies_if_current(&paths, owner as isize, expected).unwrap());
    assert!(!clipboard::put_file_copies_if_current(&paths[1..], owner as isize, expected).unwrap());
    assert_eq!(clipboard::files().unwrap(), Some((paths, false)));

    // SAFETY: this is the private station verified above. The data stays locked while read
    // and is still owned by the clipboard. The window is on this thread.
    unsafe {
        nonzero(OpenClipboard(owner));
        let cida = RegisterClipboardFormatW(w!("Shell IDList Array"));
        assert_ne!(cida, 0);
        assert!(!GetClipboardData(cida).is_null());
        let effect = GetClipboardData(RegisterClipboardFormatW(w!("Preferred DropEffect")));
        assert!(!effect.is_null());
        assert!(GlobalSize(effect) >= size_of::<u32>());
        let bytes = GlobalLock(effect);
        assert!(!bytes.is_null());
        assert_eq!(bytes.cast::<u32>().read_unaligned(), DROPEFFECT_COPY);
        GlobalUnlock(effect);
        nonzero(CloseClipboard());
        nonzero(DestroyWindow(owner));
    }
}
