//! A message before there is a window to show one in.

use windows_sys::Win32::UI::WindowsAndMessaging::{
    MB_ICONERROR, MB_OK, MB_SETFOREGROUND, MB_TOPMOST, MessageBoxW,
};

fn wide(text: &str) -> Vec<u16> {
    // A zero ends the text for Windows.
    (text.encode_utf16().filter(|&unit| unit != 0))
        .chain([0])
        .collect()
}

/// Say why the app can't start, over other windows, and wait until it is read.
pub fn error(title: &str, text: &str) {
    let (title, text) = (wide(title), wide(text));
    // SAFETY: both texts end in a zero and outlive the call; no window owns the message.
    unsafe {
        MessageBoxW(
            std::ptr::null_mut(),
            text.as_ptr(),
            title.as_ptr(),
            MB_OK | MB_ICONERROR | MB_SETFOREGROUND | MB_TOPMOST,
        )
    };
}
