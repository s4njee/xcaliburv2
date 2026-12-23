//! A modifying Quartz tap scoped to an explicitly grabbed, focused xv window.

use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::ptr::{self, NonNull};

use anyhow::{Context, ensure};
use objc2::MainThreadMarker;
use objc2_app_kit::NSApplication;
use objc2_core_foundation::{
    CFMachPort, CFRetained, CFRunLoop, CFRunLoopSource, kCFRunLoopCommonModes,
};
use objc2_core_graphics::{
    CGEvent, CGEventField, CGEventFlags, CGEventTapLocation, CGEventTapOptions,
    CGEventTapPlacement, CGEventTapProxy, CGEventType,
};
use winit::keyboard::ModifiersState;

use super::*;

pub(crate) struct Grab {
    port: CFRetained<CFMachPort>,
    source: CFRetained<CFRunLoopSource>,
    run_loop: CFRetained<CFRunLoop>,
    state: Box<State>,
}

struct State {
    window: Arc<Window>,
    proxy: EventLoopProxy<Wake>,
    keys: RefCell<Vec<CapturedKey>>,
    failed: Cell<bool>,
}

pub(crate) struct CapturedKey {
    pub physical: u16,
    pub down: bool,
    pub modifiers: ModifiersState,
}

impl Grab {
    pub fn new(window: Arc<Window>, proxy: EventLoopProxy<Wake>) -> Result<Self> {
        ensure!(
            MainThreadMarker::new().is_some(),
            "keyboard capture requires the main thread"
        );
        let run_loop = CFRunLoop::current().context("the window has no run loop")?;
        let mut state = Box::new(State {
            window,
            proxy,
            keys: RefCell::default(),
            failed: Cell::new(false),
        });
        let mask = (1 << CGEventType::KeyDown.0)
            | (1 << CGEventType::KeyUp.0)
            | (1 << CGEventType::FlagsChanged.0);
        // The boxed state keeps its address until Drop removes the main-thread source.
        let port = unsafe {
            CGEvent::tap_create(
                CGEventTapLocation::SessionEventTap,
                CGEventTapPlacement::HeadInsertEventTap,
                CGEventTapOptions::Default,
                mask,
                Some(tap),
                ptr::from_mut(&mut *state).cast(),
            )
        }
        .context(
            "enable Accessibility for xv or its terminal in System Settings to capture shortcuts",
        )?;
        let source = CFMachPort::new_run_loop_source(None, Some(&port), 0)
            .context("opening the keyboard event tap")?;
        run_loop.add_source(Some(&source), unsafe { kCFRunLoopCommonModes });
        Ok(Self {
            port,
            source,
            run_loop,
            state,
        })
    }

    pub fn poll(&mut self) -> Result<Status> {
        Ok(
            if self.state.failed.get() || !CGEvent::tap_is_enabled(&self.port) {
                Status::Inactive
            } else {
                Status::Active
            },
        )
    }

    pub fn take_keys(&mut self) -> Vec<CapturedKey> {
        self.state.keys.take()
    }
}

impl Drop for Grab {
    fn drop(&mut self) {
        CGEvent::tap_enable(&self.port, false);
        self.run_loop
            .remove_source(Some(&self.source), unsafe { kCFRunLoopCommonModes });
        self.port.invalidate();
    }
}

unsafe extern "C-unwind" fn tap(
    _: CGEventTapProxy,
    kind: CGEventType,
    event: NonNull<CGEvent>,
    context: *mut c_void,
) -> *mut CGEvent {
    let state = unsafe { &*context.cast::<State>() };
    if matches!(
        kind,
        CGEventType::TapDisabledByTimeout | CGEventType::TapDisabledByUserInput
    ) {
        state.failed.set(true);
        let _ = state.proxy.send_event(Wake);
        return event.as_ptr();
    }
    let Some(main) = MainThreadMarker::new() else {
        return event.as_ptr();
    };
    if state.failed.get()
        || !NSApplication::sharedApplication(main).isActive()
        || !state.window.has_focus()
    {
        return event.as_ptr();
    }
    let event_ref = unsafe { event.as_ref() };
    let key =
        CGEvent::integer_value_field(Some(event_ref), CGEventField::KeyboardEventKeycode) as u16;
    let flags = CGEvent::flags(Some(event_ref));
    // Leave Force Quit available even while the remote desktop holds the keyboard.
    if key == 53 && flags.contains(CGEventFlags::MaskCommand | CGEventFlags::MaskAlternate) {
        return event.as_ptr();
    }
    let Some(physical) = xv_keymap::mac_to_evdev(key) else {
        return event.as_ptr();
    };
    let down = match kind {
        CGEventType::KeyDown => {
            if CGEvent::integer_value_field(Some(event_ref), CGEventField::KeyboardEventAutorepeat)
                != 0
            {
                return ptr::null_mut();
            }
            true
        }
        CGEventType::KeyUp => false,
        CGEventType::FlagsChanged => {
            let bit = match key {
                // The device-specific bits in the Quartz flags distinguish both sides even
                // when the aggregate modifier remains held by the other key.
                54 => 0x10,
                55 => 0x08,
                56 => 0x02,
                60 => 0x04,
                58 => 0x20,
                61 => 0x40,
                59 => 0x01,
                62 => 0x2000,
                _ => return event.as_ptr(),
            };
            flags.bits() & bit != 0
        }
        _ => return event.as_ptr(),
    };
    let mut modifiers = ModifiersState::empty();
    modifiers.set(
        ModifiersState::CONTROL,
        flags.contains(CGEventFlags::MaskControl),
    );
    modifiers.set(
        ModifiersState::ALT,
        flags.contains(CGEventFlags::MaskAlternate),
    );
    modifiers.set(
        ModifiersState::SHIFT,
        flags.contains(CGEventFlags::MaskShift),
    );
    modifiers.set(
        ModifiersState::SUPER,
        flags.contains(CGEventFlags::MaskCommand),
    );
    if let Ok(mut keys) = state.keys.try_borrow_mut()
        && keys.len() < 256
    {
        keys.push(CapturedKey {
            physical,
            down,
            modifiers,
        });
        let _ = state.proxy.send_event(Wake);
        ptr::null_mut()
    } else {
        state.failed.set(true);
        let _ = state.proxy.send_event(Wake);
        event.as_ptr()
    }
}
