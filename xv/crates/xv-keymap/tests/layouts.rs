//! Send the viewer's physical key codes through the server's layout, as evdev input does.
#![cfg(all(target_os = "linux", feature = "winit"))]

use std::ffi::OsStr;

use winit::keyboard::KeyCode as Key;
use xkbcommon::xkb::{self, KeyDirection, Keycode, Keysym, compose};
use xv_keymap::{evdev_to_mac, evdev_to_windows_scancode, winit_to_evdev};

fn evdev_key(key: Key) -> Keycode {
    // XKB's evdev keycodes start eight above the kernel's input codes.
    Keycode::new(u32::from(winit_to_evdev(key).expect("viewer must map the key")) + 8)
}

struct Layout {
    state: xkb::State,
    compose: compose::State,
}

impl Layout {
    fn new(layout: &str, variant: &str, options: &str) -> Self {
        let context = xkb::Context::new(xkb::CONTEXT_NO_ENVIRONMENT_NAMES);
        let keymap = xkb::Keymap::new_from_names(
            &context,
            "evdev",
            "pc105",
            layout,
            variant,
            Some(options.into()),
            xkb::KEYMAP_COMPILE_NO_FLAGS,
        )
        .expect("installed XKB layout");
        let compose = compose::Table::new_from_locale(
            &context,
            OsStr::new("en_US.UTF-8"),
            compose::COMPILE_NO_FLAGS,
        )
        .expect("installed Compose table");
        Self {
            state: xkb::State::new(&keymap),
            compose: compose::State::new(&compose, compose::STATE_NO_FLAGS),
        }
    }

    fn key(&mut self, key: Key) -> (Keysym, String) {
        let code = evdev_key(key);
        let symbol = self.state.key_get_one_sym(code);
        let text = self.state.key_get_utf8(code);
        self.state.update_key(code, KeyDirection::Down);
        self.state.update_key(code, KeyDirection::Up);
        (symbol, text)
    }

    fn chord(&mut self, modifier: Key, key: Key) -> String {
        self.state
            .update_key(evdev_key(modifier), KeyDirection::Down);
        let (_, text) = self.key(key);
        self.state.update_key(evdev_key(modifier), KeyDirection::Up);
        text
    }

    fn composed(&mut self, keys: &[Key]) -> String {
        self.compose.reset();
        for (index, &key) in keys.iter().enumerate() {
            let (symbol, _) = self.key(key);
            assert_eq!(self.compose.feed(symbol), compose::FeedResult::Accepted);
            let status = if index + 1 == keys.len() {
                compose::Status::Composed
            } else {
                compose::Status::Composing
            };
            assert_eq!(self.compose.status(), status, "{key:?}");
        }
        self.compose.utf8().unwrap()
    }
}

#[test]
fn us_international_composes_dead_acute() {
    let mut layout = Layout::new("us", "intl", "");
    assert_eq!(layout.composed(&[Key::Quote, Key::KeyE]), "é");
}

#[test]
fn german_preserves_qwertz_altgr_and_dead_keys() {
    let mut layout = Layout::new("de", "", "");
    assert_eq!(layout.key(Key::KeyY).1, "z");
    assert_eq!(layout.key(Key::KeyZ).1, "y");
    assert_eq!(layout.chord(Key::AltRight, Key::KeyQ), "@");
    assert_eq!(layout.composed(&[Key::Equal, Key::KeyE]), "é");
}

#[test]
fn french_preserves_azerty_altgr_and_dead_keys() {
    let mut layout = Layout::new("fr", "", "");
    assert_eq!(layout.key(Key::KeyA).1, "q");
    assert_eq!(layout.key(Key::KeyQ).1, "a");
    assert_eq!(layout.key(Key::Digit2).1, "é");
    assert_eq!(layout.chord(Key::AltRight, Key::Digit0), "@");
    assert_eq!(layout.composed(&[Key::BracketLeft, Key::KeyE]), "ê");
}

#[test]
fn movement_positions_have_the_same_server_codes_on_qwerty_and_azerty() {
    let mut qwerty = Layout::new("us", "", "");
    let mut azerty = Layout::new("fr", "", "");
    for (key, english, french, evdev, windows, mac) in [
        (Key::KeyW, "w", "z", 17, 0x11, 13),
        (Key::KeyA, "a", "q", 30, 0x1e, 0),
        (Key::KeyS, "s", "s", 31, 0x1f, 1),
        (Key::KeyD, "d", "d", 32, 0x20, 2),
    ] {
        assert_eq!(qwerty.key(key).1, english);
        assert_eq!(azerty.key(key).1, french);
        assert_eq!(winit_to_evdev(key), Some(evdev));
        assert_eq!(evdev_to_windows_scancode(evdev), Some(windows));
        assert_eq!(evdev_to_mac(evdev), Some(mac));
    }
}

#[test]
fn british_preserves_iso_and_shifted_punctuation() {
    let mut layout = Layout::new("gb", "", "");
    assert_eq!(layout.key(Key::Backslash).1, "#");
    assert_eq!(layout.key(Key::IntlBackslash).1, "\\");
    assert_eq!(layout.chord(Key::ShiftLeft, Key::Digit3), "£");
}

#[test]
fn the_menu_key_can_drive_the_servers_compose_sequence() {
    let mut layout = Layout::new("us", "", "compose:menu");
    assert_eq!(
        layout.composed(&[Key::ContextMenu, Key::KeyO, Key::KeyE]),
        "œ"
    );
}
