//! Keys for the Mac's end-to-end checks (MAC-T3), only in builds with the `test-socket` feature.
//! They are real AppKit events handed to our own window, in the order AppKit would, so they need
//! no Accessibility permission, never reach another app, and work while the window is behind
//! others. Main thread. Key codes are those of a US keyboard.

use objc2::rc::Retained;
use objc2::runtime::{AnyClass, AnyObject, Bool, Imp, Sel};
use objc2::{MainThreadMarker, class, msg_send, sel};
use objc2_app_kit::{
    NSApplication, NSEvent, NSEventModifierFlags, NSEventType, NSPasteboard, NSWindow,
};
use objc2_foundation::{NSPoint, NSString};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};

/// A window to press keys in.
pub struct Target(Retained<NSWindow>);

impl Target {
    pub fn of(window: &impl HasWindowHandle) -> Result<Self, String> {
        let Ok(RawWindowHandle::AppKit(handle)) = window.window_handle().map(|w| w.as_raw()) else {
            return Err("the window is gone".into());
        };
        // SAFETY: the handle is of a window that is open, and its view is an NSView.
        let window: Option<Retained<NSWindow>> =
            unsafe { msg_send![handle.ns_view.as_ptr().cast::<AnyObject>(), window] };
        window.map(Self).ok_or_else(|| "the window is gone".into())
    }
}

/// Press and release `key`, written as in the keymap ("cmd-shift-n", "enter", "a").
pub fn press(Target(window): &Target, key: &str) -> Result<(), String> {
    let (flags, code, plain, typed) = parse(key).ok_or_else(|| format!("no key {key:?}"))?;
    let main = MainThreadMarker::new().ok_or("not on the main thread")?;
    let event = |kind| {
        NSEvent::keyEventWithType_location_modifierFlags_timestamp_windowNumber_context_characters_charactersIgnoringModifiers_isARepeat_keyCode(
            kind, NSPoint::ZERO, flags, 0., window.windowNumber(), None,
            &NSString::from_str(&typed), &NSString::from_str(&plain), false, code,
        )
        .ok_or("AppKit made no event")
    };
    let down = event(NSEventType::KeyDown)?;
    // As NSApplication does: a shortcut goes to the window, then the menu bar, then as a key.
    if flags.intersects(NSEventModifierFlags::Command | NSEventModifierFlags::Control) {
        // SAFETY: both take an NSEvent and answer a BOOL; a message to no menu answers NO.
        let handled = unsafe {
            let window: Bool = msg_send![&**window, performKeyEquivalent: &*down];
            window.as_bool() || {
                let menu: Option<Retained<AnyObject>> =
                    msg_send![&*NSApplication::sharedApplication(main), mainMenu];
                menu.is_some_and(|menu| {
                    let handled: Bool = msg_send![&*menu, performKeyEquivalent: &*down];
                    handled.as_bool()
                })
            }
        };
        if handled {
            return Ok(());
        }
    }
    window.sendEvent(&down);
    let up = event(NSEventType::KeyUp)?;
    window.sendEvent(&up);
    Ok(())
}

/// (flags, key code, characters without modifiers, characters)
fn parse(key: &str) -> Option<(NSEventModifierFlags, u16, String, String)> {
    let mut flags = NSEventModifierFlags::empty();
    let mut rest = key;
    // A lone "-" is a key as well.
    while let Some((modifier, after)) = rest.split_once('-').filter(|(_, after)| !after.is_empty())
    {
        flags |= match modifier {
            "cmd" => NSEventModifierFlags::Command,
            "shift" => NSEventModifierFlags::Shift,
            "alt" => NSEventModifierFlags::Option,
            "ctrl" => NSEventModifierFlags::Control,
            _ => return None,
        };
        rest = after;
    }
    let named = |code, character: char| Some((code, character.to_string()));
    let (code, plain) = match rest {
        "enter" => named(36, '\r'),
        "tab" => named(48, '\t'),
        "space" => named(49, ' '),
        "backspace" => named(51, '\u{7f}'),
        "escape" => named(53, '\u{1b}'),
        "left" => named(123, '\u{f702}'),
        "right" => named(124, '\u{f703}'),
        "down" => named(125, '\u{f701}'),
        "up" => named(126, '\u{f700}'),
        "home" => named(115, '\u{f729}'),
        "end" => named(119, '\u{f72b}'),
        "pageup" => named(116, '\u{f72c}'),
        "pagedown" => named(121, '\u{f72d}'),
        "f3" => named(99, '\u{f706}'),
        "f4" => named(118, '\u{f707}'),
        "f10" => named(109, '\u{f70d}'),
        _ => {
            const ROWS: [(&str, &str, &[u16]); 4] = [
                (
                    "`1234567890-=",
                    "~!@#$%^&*()_+",
                    &[50, 18, 19, 20, 21, 23, 22, 26, 28, 25, 29, 27, 24],
                ),
                (
                    "qwertyuiop[]\\",
                    "QWERTYUIOP{}|",
                    &[12, 13, 14, 15, 17, 16, 32, 34, 31, 35, 33, 30, 42],
                ),
                (
                    "asdfghjkl;'",
                    "ASDFGHJKL:\"",
                    &[0, 1, 2, 3, 5, 4, 38, 40, 37, 41, 39],
                ),
                (
                    "zxcvbnm,./",
                    "ZXCVBNM<>?",
                    &[6, 7, 8, 9, 11, 45, 46, 43, 47, 44],
                ),
            ];
            let mut characters = rest.chars();
            let character = characters.next().filter(|_| characters.next().is_none())?;
            ROWS.iter().find_map(|(plain, shifted, codes)| {
                if let Some(at) = shifted.find(character) {
                    flags |= NSEventModifierFlags::Shift;
                    return Some((codes[at], character.to_string()));
                }
                plain
                    .find(character)
                    .map(|at| (codes[at], character.to_string()))
            })
        }
    }?;
    let typed = if flags.contains(NSEventModifierFlags::Shift) {
        plain.to_uppercase()
    } else {
        plain.clone()
    };
    Some((flags, code, plain, typed))
}

/// Give this process a clipboard of its own, so a check neither reads nor replaces what the
/// person at this Mac has copied. Before anything asks for the clipboard.
pub fn private_clipboard() {
    unsafe extern "C-unwind" fn own(_: &AnyClass, _: Sel) -> *mut NSPasteboard {
        let name = NSString::from_str(&format!("dev.xxplorer.test.{}", std::process::id()));
        // The system keeps one pasteboard for each name.
        Retained::autorelease_return(NSPasteboard::pasteboardWithName(&name))
    }
    let method = class!(NSPasteboard)
        .class_method(sel!(generalPasteboard))
        .expect("NSPasteboard has a general pasteboard");
    // SAFETY: the new function has the signature of the one it replaces.
    unsafe {
        method.set_implementation(std::mem::transmute::<
            unsafe extern "C-unwind" fn(&AnyClass, Sel) -> *mut NSPasteboard,
            Imp,
        >(own));
    }
}

/// Forget that clipboard.
pub fn release_clipboard() {
    // SAFETY: a plain message; this process's own pasteboard is not used after it quits.
    unsafe {
        let () = msg_send![&*NSPasteboard::generalPasteboard(), releaseGlobally];
    }
}

/// What this process has used so far.
pub struct Usage {
    pub cpu_seconds: f64,
    /// As Activity Monitor's Memory column counts it.
    pub memory_bytes: u64,
    /// Times something woke it, which is what costs a battery.
    pub wakeups: u64,
}

#[allow(deprecated)] // libc points to another crate for Mach's ticks.
pub fn usage() -> Usage {
    // SAFETY: an all-zero struct of numbers, then the call fills the version asked for.
    let info = unsafe {
        let mut info: libc::rusage_info_v4 = std::mem::zeroed();
        libc::proc_pid_rusage(
            libc::getpid(),
            libc::RUSAGE_INFO_V4,
            (&raw mut info).cast::<libc::rusage_info_t>(),
        );
        info
    };
    // Processor time is in Mach's ticks.
    let mut ticks = libc::mach_timebase_info { numer: 1, denom: 1 };
    // SAFETY: it fills the struct it is given.
    unsafe {
        libc::mach_timebase_info(&mut ticks);
    }
    let nanoseconds = (info.ri_user_time + info.ri_system_time) as f64 * f64::from(ticks.numer)
        / f64::from(ticks.denom);
    Usage {
        cpu_seconds: nanoseconds / 1e9,
        memory_bytes: info.ri_phys_footprint,
        wakeups: info.ri_interrupt_wkups,
    }
}
