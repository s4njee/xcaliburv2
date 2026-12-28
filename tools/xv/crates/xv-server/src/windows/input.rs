use std::mem::size_of;

use streetlight_proto::control::{InputEvent, MouseButton};
use windows::Win32::Foundation::POINT;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::{
    GetCursorPos, GetSystemMetrics, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN,
    SM_YVIRTUALSCREEN,
};

use super::capture::{DpiContext, Region};
use super::window::Window;
use crate::held::Held;

/// Returns true when Windows rejected an attempted input injection.
pub(super) fn deliver(held: &mut Held, region: Region, event: InputEvent) -> bool {
    match send(&event, Some(region)) {
        Some(true) => held.record(&event),
        Some(false) => return true,
        None => {}
    }
    false
}

pub(super) fn targets_window(window: &Window, region: Option<Region>, event: &InputEvent) -> bool {
    let _dpi = DpiContext::enter();
    let point = match *event {
        InputEvent::MouseAbs { x, y } => {
            let Some(region) = region else { return false };
            let offset = |value: u16, span: usize| {
                ((i64::from(value) * (span.saturating_sub(1) as i64) + 32767) / 65535) as i32
            };
            POINT {
                x: region.x.saturating_add(offset(x, region.width)),
                y: region.y.saturating_add(offset(y, region.height)),
            }
        }
        InputEvent::MouseMove { .. }
        | InputEvent::MouseButton { .. }
        | InputEvent::Scroll { .. } => {
            let mut point = POINT::default();
            if unsafe { GetCursorPos(&mut point) }.is_err() {
                return false;
            }
            point
        }
        _ => return true,
    };
    window.contains_point(point)
}

pub(super) fn release(held: &mut Held) {
    for event in held.release_all() {
        if send(&event, None) == Some(false) {
            // A desktop or privilege change can reject the release. Keep it
            // pending for the next time the host can inject on the user desktop.
            match event {
                InputEvent::Key { code, .. } => held.record(&InputEvent::Key { code, down: true }),
                InputEvent::MouseButton { button, .. } => {
                    held.record(&InputEvent::MouseButton { button, down: true })
                }
                _ => {}
            }
        }
    }
}

fn send(event: &InputEvent, region: Option<Region>) -> Option<bool> {
    let input = match *event {
        InputEvent::Key { code, down } => INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: keyboard_input(code, down)?,
            },
        },
        InputEvent::MouseMove { dx, dy } => mouse(MOUSEEVENTF_MOVE, dx, dy, 0),
        InputEvent::MouseAbs { x, y } => {
            let region = region?;
            let _dpi = DpiContext::enter();
            // SendInput expects coordinates over the entire virtual desktop,
            // even when the viewer is watching one secondary display.
            let (left, top, width, height) = unsafe {
                (
                    GetSystemMetrics(SM_XVIRTUALSCREEN),
                    GetSystemMetrics(SM_YVIRTUALSCREEN),
                    GetSystemMetrics(SM_CXVIRTUALSCREEN),
                    GetSystemMetrics(SM_CYVIRTUALSCREEN),
                )
            };
            if width <= 0 || height <= 0 {
                return None;
            }
            mouse(
                MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK,
                absolute(x, region.x, region.width, left, width),
                absolute(y, region.y, region.height, top, height),
                0,
            )
        }
        InputEvent::MouseButton { button, down } => {
            let (press, release, data) = match button {
                MouseButton::Left => (MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, 0),
                MouseButton::Middle => (MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP, 0),
                MouseButton::Right => (MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP, 0),
                MouseButton::Back => (MOUSEEVENTF_XDOWN, MOUSEEVENTF_XUP, 1),
                MouseButton::Forward => (MOUSEEVENTF_XDOWN, MOUSEEVENTF_XUP, 2),
            };
            mouse(if down { press } else { release }, 0, 0, data)
        }
        InputEvent::Text(ref text) => {
            let events: Vec<INPUT> = text.chars().flat_map(character).collect();
            return (!events.is_empty()).then(|| inject(&events));
        }
        InputEvent::Scroll { dx, dy } => {
            let mut events = [INPUT::default(); 2];
            let mut n = 0;
            for (delta, kind) in [(dy, MOUSEEVENTF_WHEEL), (dx, MOUSEEVENTF_HWHEEL)] {
                if delta != 0 {
                    events[n] = mouse(kind, 0, 0, delta as u32);
                    n += 1;
                }
            }
            return (n > 0).then(|| inject(&events[..n]));
        }
        _ => return None,
    };
    Some(inject(&[input]))
}

fn keyboard_input(code: u16, down: bool) -> Option<KEYBDINPUT> {
    let release = if down {
        KEYBD_EVENT_FLAGS(0)
    } else {
        KEYEVENTF_KEYUP
    };
    // Set 1 encodes Pause with an E1 sequence. SendInput's extended flag only encodes E0.
    if code == xv_keymap::evdev::KEY_PAUSE {
        return Some(KEYBDINPUT {
            wVk: VK_PAUSE,
            dwFlags: release,
            ..Default::default()
        });
    }
    let scan = xv_keymap::evdev_to_windows_scancode(code)?;
    let extended = if scan & 0xff00 == 0xe000 {
        KEYEVENTF_EXTENDEDKEY
    } else {
        KEYBD_EVENT_FLAGS(0)
    };
    Some(KEYBDINPUT {
        wScan: scan & 0xff,
        dwFlags: KEYEVENTF_SCANCODE | release | extended,
        ..Default::default()
    })
}

/// A character whatever the keyboard layout, pressed and released.
fn character(character: char) -> Vec<INPUT> {
    let key = |ki| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 { ki },
    };
    let named = match character {
        '\n' => Some(VK_RETURN),
        '\t' => Some(VK_TAB),
        '\u{8}' => Some(VK_BACK),
        _ => None,
    };
    let mut events = Vec::new();
    let mut units = [0; 2];
    for &unit in character.encode_utf16(&mut units).iter() {
        for release in [KEYBD_EVENT_FLAGS(0), KEYEVENTF_KEYUP] {
            events.push(key(match named {
                Some(code) => KEYBDINPUT {
                    wVk: code,
                    dwFlags: release,
                    ..Default::default()
                },
                None => KEYBDINPUT {
                    wScan: unit,
                    dwFlags: KEYEVENTF_UNICODE | release,
                    ..Default::default()
                },
            }));
        }
    }
    events
}

fn absolute(value: u16, origin: i32, span: usize, virtual_origin: i32, virtual_span: i32) -> i32 {
    let pixel = i64::from(origin) - i64::from(virtual_origin)
        + (i64::from(value) * (span.saturating_sub(1) as i64) + 32767) / 65535;
    let span = i64::from(virtual_span);
    // Use the center of the selected pixel in Win32's 16-bit coordinate grid.
    ((pixel * 65536 + 32768) / span).clamp(0, 65535) as i32
}

fn mouse(flags: MOUSE_EVENT_FLAGS, dx: i32, dy: i32, data: u32) -> INPUT {
    INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx,
                dy,
                mouseData: data,
                dwFlags: flags,
                ..Default::default()
            },
        },
    }
}

fn inject(events: &[INPUT]) -> bool {
    // SendInput checks the interactive desktop and Windows integrity level.
    unsafe { SendInput(events, size_of::<INPUT>() as i32) as usize == events.len() }
}

#[cfg(test)]
#[test]
fn movement_and_extended_keys_build_scan_code_press_and_release_records() {
    for (evdev, scan, flags) in [
        (17, 0x11, KEYEVENTF_SCANCODE), // W position (Z on French AZERTY)
        (30, 0x1e, KEYEVENTF_SCANCODE), // A position (Q on French AZERTY)
        (31, 0x1f, KEYEVENTF_SCANCODE), // S
        (32, 0x20, KEYEVENTF_SCANCODE), // D
        (103, 0x48, KEYEVENTF_SCANCODE | KEYEVENTF_EXTENDEDKEY), // Up
        (72, 0x48, KEYEVENTF_SCANCODE), // Numpad 8
        (97, 0x1d, KEYEVENTF_SCANCODE | KEYEVENTF_EXTENDEDKEY), // Right Ctrl
    ] {
        let press = keyboard_input(evdev, true).unwrap();
        let release = keyboard_input(evdev, false).unwrap();
        assert_eq!((press.wVk.0, press.wScan, press.dwFlags), (0, scan, flags));
        assert_eq!(
            (release.wVk.0, release.wScan, release.dwFlags),
            (0, scan, flags | KEYEVENTF_KEYUP)
        );
    }
    let pause = keyboard_input(xv_keymap::evdev::KEY_PAUSE, false).unwrap();
    assert_eq!((pause.wVk, pause.dwFlags), (VK_PAUSE, KEYEVENTF_KEYUP));
    assert!(keyboard_input(0, true).is_none());
}
