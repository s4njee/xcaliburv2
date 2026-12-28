//! SDL3's native gamepad mapping, loaded on demand for a play session.

use std::ffi::{c_int, c_void};
use std::ptr::NonNull;
use std::time::{Duration, Instant};

#[cfg(not(windows))]
use anyhow::Context;
use anyhow::{Result, ensure};
use libloading::Library;
use streetlight_client_core::{GamepadRumble, GamepadState, InputEvent, pad_buttons as button};

const INIT_GAMEPAD: u32 = 0x0000_2000;
const POLL: Duration = Duration::from_millis(4);
const SCAN: Duration = Duration::from_millis(250);

type Pad = *mut c_void;

macro_rules! sdl_functions {
    ($($field:ident : $ty:ty = $name:literal),* $(,)?) => {
        struct Api {
            $($field: $ty,)*
            _library: Library,
        }

        impl Api {
            fn load() -> Result<Self> {
                let library = load_sdl()?;
                // SAFETY: each signature matches its SDL3 header and the handles are used
                // only while the library is owned by Api.
                unsafe {
                    $(let $field = *library.get($name)?;)*
                    Ok(Self { $($field,)* _library: library })
                }
            }
        }
    };
}

sdl_functions! {
    init: unsafe extern "C" fn(u32) -> bool = b"SDL_InitSubSystem\0",
    quit: unsafe extern "C" fn(u32) = b"SDL_QuitSubSystem\0",
    events: unsafe extern "C" fn(bool) = b"SDL_SetGamepadEventsEnabled\0",
    joystick_events: unsafe extern "C" fn(bool) = b"SDL_SetJoystickEventsEnabled\0",
    update: unsafe extern "C" fn() = b"SDL_UpdateGamepads\0",
    list: unsafe extern "C" fn(*mut c_int) -> *mut u32 = b"SDL_GetGamepads\0",
    free: unsafe extern "C" fn(*mut c_void) = b"SDL_free\0",
    open_pad: unsafe extern "C" fn(u32) -> Pad = b"SDL_OpenGamepad\0",
    close_pad: unsafe extern "C" fn(Pad) = b"SDL_CloseGamepad\0",
    connected: unsafe extern "C" fn(Pad) -> bool = b"SDL_GamepadConnected\0",
    axis: unsafe extern "C" fn(Pad, c_int) -> i16 = b"SDL_GetGamepadAxis\0",
    button: unsafe extern "C" fn(Pad, c_int) -> bool = b"SDL_GetGamepadButton\0",
    rumble: unsafe extern "C" fn(Pad, u16, u16, u32) -> bool = b"SDL_RumbleGamepad\0",
}

#[cfg(windows)]
fn load_sdl() -> Result<Library> {
    use libloading::os::windows::{LOAD_LIBRARY_SEARCH_DEFAULT_DIRS, Library as WindowsLibrary};
    // Use the executable and system search directories, including an SDL3 DLL bundled with xv.
    let library =
        unsafe { WindowsLibrary::load_with_flags("SDL3.dll", LOAD_LIBRARY_SEARCH_DEFAULT_DIRS) }?;
    Ok(library.into())
}

#[cfg(not(windows))]
fn load_sdl() -> Result<Library> {
    #[cfg(target_os = "macos")]
    let names = [
        "/opt/homebrew/lib/libSDL3.0.dylib",
        "/usr/local/lib/libSDL3.0.dylib",
        "libSDL3.0.dylib",
    ];
    #[cfg(not(target_os = "macos"))]
    let names = ["libSDL3.so.0"];
    names
        .into_iter()
        // Load an SDL3 ABI library through the platform's usual loader.
        .find_map(|name| unsafe { Library::new(name).ok() })
        .context("SDL3 gamepad library is unavailable")
}

pub(crate) const SLOTS: usize = 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MenuPress {
    Up,
    Down,
    Left,
    Right,
    Menu,
    Accept,
    Back,
}

/// Rising edges from SDL's controller state for a launcher. SDL is released before viewing.
pub struct MenuController {
    pads: Gamepads,
    buttons: [u32; SLOTS],
    chord_since: [Option<Instant>; SLOTS],
    chord_fired: [bool; SLOTS],
}

impl MenuController {
    pub fn new() -> Result<Self> {
        Ok(Self {
            pads: Gamepads::new()?,
            buttons: [0; SLOTS],
            chord_since: [None; SLOTS],
            chord_fired: [false; SLOTS],
        })
    }

    pub fn poll(&mut self) -> Option<MenuPress> {
        menu_press(
            self.edges(Instant::now())
                .into_iter()
                .fold(0, |all, next| all | next),
        )
    }

    /// Poll the standalone desktop launcher. Each controller owns its own chord.
    pub fn poll_launcher(
        &mut self,
        shortcut: crate::MenuShortcut,
        now: Instant,
    ) -> (bool, Option<MenuPress>) {
        let (modifier, trigger, hold) = shortcut.chord();
        let mut pressed = 0;
        let mut menu = false;
        for (slot, edge) in self.edges(now).into_iter().enumerate() {
            let buttons = self.buttons[slot];
            if buttons & (modifier | trigger) == modifier | trigger {
                let since = self.chord_since[slot].get_or_insert(now);
                if now.duration_since(*since) >= hold && !self.chord_fired[slot] {
                    self.chord_fired[slot] = true;
                    menu = true;
                }
            } else {
                self.chord_since[slot] = None;
                self.chord_fired[slot] = false;
            }
            pressed |= if buttons & modifier != 0 {
                edge & !(modifier | trigger)
            } else {
                edge
            };
        }
        let action = if menu {
            Some(MenuPress::Menu)
        } else if pressed & button::LEFT != 0 {
            Some(MenuPress::Left)
        } else if pressed & button::RIGHT != 0 {
            Some(MenuPress::Right)
        } else {
            menu_press(pressed)
        };
        (self.pads.slots.iter().any(Option::is_some), action)
    }

    fn edges(&mut self, now: Instant) -> [u32; SLOTS] {
        let mut edges = [0; SLOTS];
        for event in self.pads.poll(now) {
            match event {
                InputEvent::Gamepad(state) => {
                    if let Some(old) = self.buttons.get_mut(usize::from(state.id)) {
                        edges[usize::from(state.id)] |= state.buttons & !*old;
                        *old = state.buttons;
                    }
                }
                InputEvent::GamepadDisconnected { id } => {
                    if let Some(old) = self.buttons.get_mut(usize::from(id)) {
                        *old = 0;
                    }
                }
                _ => {}
            }
        }
        edges
    }
}

pub(crate) fn menu_press(pressed: u32) -> Option<MenuPress> {
    [
        (button::B, MenuPress::Back),
        (button::A, MenuPress::Accept),
        (button::UP, MenuPress::Up),
        (button::DOWN, MenuPress::Down),
    ]
    .into_iter()
    .find_map(|(mask, action)| (pressed & mask != 0).then_some(action))
}

struct Slot {
    instance: u32,
    pad: NonNull<c_void>,
    last: Option<GamepadState>,
}

pub(crate) struct Gamepads {
    api: Api,
    slots: [Option<Slot>; SLOTS],
    deadline: Instant,
    next_scan: Instant,
}

impl Gamepads {
    pub(crate) fn new() -> Result<Self> {
        let api = Api::load()?;
        // SDL gamepad operations are owned by the viewer's event-loop thread.
        unsafe {
            ensure!(
                (api.init)(INIT_GAMEPAD),
                "SDL3 could not initialize the gamepad subsystem"
            );
            (api.events)(false);
            (api.joystick_events)(false);
        }
        let now = Instant::now();
        Ok(Self {
            api,
            slots: Default::default(),
            deadline: now,
            next_scan: now,
        })
    }

    pub(crate) fn deadline(&self) -> Instant {
        self.deadline
    }

    pub(crate) fn poll(&mut self, now: Instant) -> Vec<InputEvent> {
        let mut changed = Vec::new();
        if now < self.deadline {
            return changed;
        }
        // SAFETY: SDL is initialized for the life of Self. Every occupied slot owns an open pad.
        unsafe {
            (self.api.update)();
            for slot in &mut self.slots {
                if slot
                    .as_ref()
                    .is_some_and(|pad| !(self.api.connected)(pad.pad.as_ptr()))
                {
                    let disconnected = slot.take().unwrap();
                    (self.api.close_pad)(disconnected.pad.as_ptr());
                    if let Some(last) = disconnected.last {
                        changed.push(InputEvent::GamepadDisconnected { id: last.id });
                    }
                }
            }
        }
        if now >= self.next_scan {
            if self.slots.iter().any(Option::is_none) {
                self.discover();
            }
            self.next_scan = now + SCAN;
        }
        self.deadline = if self.slots.iter().any(Option::is_some) {
            now + POLL
        } else {
            self.next_scan
        };
        for (id, slot) in self.slots.iter_mut().enumerate() {
            if let Some(slot) = slot {
                let state = self.api.snapshot(slot.pad, id as u8);
                if slot.last != Some(state) {
                    slot.last = Some(state);
                    changed.push(InputEvent::Gamepad(state));
                }
            }
        }
        changed
    }

    fn discover(&mut self) {
        // SAFETY: SDL provides an allocation containing count joystick IDs, freed below.
        unsafe {
            let mut count = 0;
            let Some(ids) = NonNull::new((self.api.list)(&mut count)) else {
                return;
            };
            for &id in std::slice::from_raw_parts(ids.as_ptr(), count.max(0) as usize) {
                self.add(id);
            }
            (self.api.free)(ids.as_ptr().cast());
        }
    }

    fn add(&mut self, instance: u32) {
        if self
            .slots
            .iter()
            .flatten()
            .any(|slot| slot.instance == instance)
        {
            return;
        }
        if let Some(empty) = self.slots.iter_mut().find(|slot| slot.is_none()) {
            // SAFETY: SDL owns the instance ID; take ownership of a non-null opened handle.
            if let Some(pad) = NonNull::new(unsafe { (self.api.open_pad)(instance) }) {
                *empty = Some(Slot {
                    instance,
                    pad,
                    last: None,
                });
            }
        }
    }

    pub(crate) fn suspend(&mut self) -> impl Iterator<Item = InputEvent> + '_ {
        let rumble = self.api.rumble;
        self.slots.iter_mut().flatten().filter_map(move |slot| {
            let prior = slot.last.take()?;
            // SAFETY: the slot still owns this pad.
            unsafe { rumble(slot.pad.as_ptr(), 0, 0, 0) };
            Some(InputEvent::GamepadDisconnected { id: prior.id })
        })
    }

    pub(crate) fn rumble(&self, message: GamepadRumble) {
        if let Some(Some(slot)) = self.slots.get(usize::from(message.id)) {
            // SAFETY: the slot still owns this pad.
            unsafe {
                (self.api.rumble)(
                    slot.pad.as_ptr(),
                    message.low,
                    message.high,
                    u32::from(message.duration_ms.min(5000)),
                )
            };
        }
    }

    pub(crate) fn forward(
        &self,
        client: &streetlight_client_core::Client,
        menu: &mut crate::menu::SessionMenu,
        enabled: bool,
        shortcut: crate::menu::MenuShortcut,
    ) {
        for event in menu.forward(enabled, shortcut) {
            if let InputEvent::GamepadDisconnected { id } = event
                && let Some(slot) = &self.slots[usize::from(id)]
            {
                // SAFETY: the slot still owns this pad.
                unsafe { (self.api.rumble)(slot.pad.as_ptr(), 0, 0, 0) };
            }
            client.send_input(event);
        }
        for message in client.take_gamepad_rumble() {
            if enabled && !menu.open {
                self.rumble(message);
            }
        }
    }
}

impl Api {
    fn snapshot(&self, pad: NonNull<c_void>, id: u8) -> GamepadState {
        // SAFETY: the owning Gamepads slot is open for the duration of this call.
        unsafe {
            let pad = pad.as_ptr();
            let axis = |id| (self.axis)(pad, id);
            let mut buttons = 0;
            for (id, bit) in [
                button::A,
                button::B,
                button::X,
                button::Y,
                button::BACK,
                button::GUIDE,
                button::START,
                button::LS,
                button::RS,
                button::LB,
                button::RB,
                button::UP,
                button::DOWN,
                button::LEFT,
                button::RIGHT,
            ]
            .into_iter()
            .enumerate()
            {
                if (self.button)(pad, id as c_int) {
                    buttons |= bit;
                }
            }
            let trigger =
                |value: i16| (u32::from(value.max(0) as u16) * 255 / i16::MAX as u32) as u8;
            // Streetlight uses positive Y toward the top, the reverse of SDL's stick axes.
            GamepadState {
                id,
                buttons,
                lx: axis(0),
                ly: axis(1).saturating_neg(),
                rx: axis(2),
                ry: axis(3).saturating_neg(),
                lt: trigger(axis(4)),
                rt: trigger(axis(5)),
            }
        }
    }
}

impl Drop for Gamepads {
    fn drop(&mut self) {
        // SAFETY: close every remaining pad before the owning SDL subsystem and library.
        unsafe {
            for slot in self.slots.iter_mut().filter_map(Option::take) {
                (self.api.close_pad)(slot.pad.as_ptr());
            }
            (self.api.quit)(INIT_GAMEPAD);
        }
    }
}

#[cfg(all(test, target_pointer_width = "64"))]
mod tests {
    use super::*;
    use std::ffi::{c_char, c_void};
    use std::sync::atomic::{AtomicU32, Ordering};

    static MOTORS: AtomicU32 = AtomicU32::new(0);
    unsafe extern "C" fn record_rumble(_: *mut c_void, low: u16, high: u16) -> bool {
        MOTORS.store((u32::from(low) << 16) | u32::from(high), Ordering::Relaxed);
        true
    }

    // SDL_VirtualJoystickDesc. This fixture lives within one test process and does
    // not create system input devices.
    #[derive(Default)]
    #[repr(C)]
    struct VirtualDevice {
        version: u32,
        kind: u16,
        padding: u16,
        vendor: u16,
        product: u16,
        axes: u16,
        buttons: u16,
        balls: u16,
        hats: u16,
        touchpads: u16,
        sensors: u16,
        padding2: [u16; 2],
        button_mask: u32,
        axis_mask: u32,
        name: *const c_char,
        properties_and_callbacks: [*const c_void; 11],
    }

    #[test]
    #[ignore = "requires SDL3 installed"]
    fn four_virtual_pads_keep_their_slots_when_one_leaves_and_after_a_resume() {
        let mut gamepads = Gamepads::new().unwrap();
        let library = &gamepads.api._library;
        // SAFETY: these signatures match SDL3. The descriptor is the 64-bit SDL3 layout.
        let (attach, detach, joystick, set_button, set_axis) = unsafe {
            (
                *library
                    .get::<unsafe extern "C" fn(*const VirtualDevice) -> u32>(
                        b"SDL_AttachVirtualJoystick\0",
                    )
                    .unwrap(),
                *library
                    .get::<unsafe extern "C" fn(u32) -> bool>(b"SDL_DetachVirtualJoystick\0")
                    .unwrap(),
                *library
                    .get::<unsafe extern "C" fn(Pad) -> Pad>(b"SDL_GetGamepadJoystick\0")
                    .unwrap(),
                *library
                    .get::<unsafe extern "C" fn(Pad, c_int, bool) -> bool>(
                        b"SDL_SetJoystickVirtualButton\0",
                    )
                    .unwrap(),
                *library
                    .get::<unsafe extern "C" fn(Pad, c_int, i16) -> bool>(
                        b"SDL_SetJoystickVirtualAxis\0",
                    )
                    .unwrap(),
            )
        };
        assert_eq!(std::mem::size_of::<VirtualDevice>(), 136);
        let mut desc = VirtualDevice {
            version: 136,
            kind: 1,
            axes: 6,
            buttons: 15,
            axis_mask: 0x3f,
            button_mask: 0x7fff,
            name: c"xv fixture pad".as_ptr(),
            ..Default::default()
        };
        // Rumble callback in SDL_VirtualJoystickDesc following userdata, Update and SetPlayerIndex.
        desc.properties_and_callbacks[5] = record_rumble as *const c_void;
        let attach_fixture = || {
            // SAFETY: desc remains valid during the call and its callbacks are null.
            let id = unsafe { attach(&desc) };
            assert_ne!(id, 0);
            id
        };
        let mut ids = std::array::from_fn::<_, SLOTS, _>(|_| attach_fixture());
        for id in ids {
            gamepads.add(id);
        }
        // Ignore real hardware in this test.
        gamepads.next_scan = Instant::now() + Duration::from_secs(60);
        let pad = gamepads.slots[2].as_ref().unwrap().pad;
        unsafe {
            let stick = joystick(pad.as_ptr());
            assert!(!stick.is_null());
            assert!(set_button(stick, 0, true));
            assert!(set_axis(stick, 1, 12_000));
        }
        let states = |events: Vec<InputEvent>| {
            events
                .into_iter()
                .map(|event| match event {
                    InputEvent::Gamepad(state) => state,
                    other => panic!("unexpected pad event {other:?}"),
                })
                .collect::<Vec<_>>()
        };
        let first = states(gamepads.poll(gamepads.deadline()));
        assert_eq!(
            first.iter().map(|pad| pad.id).collect::<Vec<_>>(),
            [0, 1, 2, 3]
        );
        assert_eq!(first[2].buttons, button::A);
        assert_eq!(first[2].ly, -12_000);
        gamepads.rumble(GamepadRumble {
            epoch: 1,
            serial: 1,
            id: 2,
            low: 1000,
            high: 2000,
            duration_ms: 250,
        });
        assert_eq!(MOTORS.load(Ordering::Relaxed), (1000 << 16) | 2000);

        assert_eq!(gamepads.suspend().count(), 4);
        assert_eq!(MOTORS.load(Ordering::Relaxed), 0);
        assert_eq!(states(gamepads.poll(gamepads.deadline())), first);

        // Detach only player 2, then assign their empty slot to the replacement.
        assert!(unsafe { detach(ids[1]) });
        assert!(matches!(
            &gamepads.poll(gamepads.deadline())[..],
            [InputEvent::GamepadDisconnected { id: 1 }]
        ));
        ids[1] = attach_fixture();
        gamepads.add(ids[1]);
        let replacement = states(gamepads.poll(gamepads.deadline()));
        assert_eq!(replacement.len(), 1);
        assert_eq!(replacement[0].id, 1);
        // The launcher reads the same SDL mapping, with its configured chord and D-pad.
        let mut launcher = MenuController {
            pads: gamepads,
            buttons: [0; SLOTS],
            chord_since: [None; SLOTS],
            chord_fired: [false; SLOTS],
        };
        let shortcut =
            crate::MenuShortcut::new(Some(&["lb".into(), "rb".into()]), Some(25)).unwrap();
        let first = launcher.pads.deadline();
        let stick = unsafe { joystick(pad.as_ptr()) };
        assert!(unsafe { set_button(stick, 0, false) });
        assert!(unsafe { set_button(stick, 13, true) });
        assert_eq!(
            launcher.poll_launcher(shortcut, first),
            (true, Some(MenuPress::Left))
        );
        assert!(unsafe { set_button(stick, 13, false) });
        assert!(unsafe { set_button(stick, 9, true) });
        assert!(unsafe { set_button(stick, 10, true) });
        let chord = launcher.pads.deadline();
        assert_eq!(launcher.poll_launcher(shortcut, chord), (true, None));
        let after_hold = chord + Duration::from_millis(25);
        assert_eq!(
            launcher.poll_launcher(shortcut, after_hold),
            (true, Some(MenuPress::Menu))
        );
        assert_eq!(
            launcher.poll_launcher(shortcut, after_hold + POLL),
            (true, None)
        );
        assert!(unsafe { set_button(stick, 9, false) });
        assert!(unsafe { set_button(stick, 10, false) });
        assert!(unsafe { set_button(stick, 1, true) });
        assert_eq!(
            launcher.poll_launcher(shortcut, launcher.pads.deadline()),
            (true, Some(MenuPress::Back))
        );

        for id in ids {
            assert!(unsafe { detach(id) });
        }
    }
}
