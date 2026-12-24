//! Key code tables shared by the viewer and the server.
//!
//! Streetlight's wire protocol carries Linux evdev key codes, so the server's own keyboard layout
//! decides which character a key produces. The viewer maps its platform's physical key codes to
//! evdev (XV-901); each server backend maps evdev back to its platform's codes (XV-603, XV-702).

/// evdev codes, from linux/input-event-codes.h.
pub mod evdev {
    pub const KEY_ESC: u16 = 1;
    pub const KEY_LEFTCTRL: u16 = 29;
    pub const KEY_LEFTSHIFT: u16 = 42;
    pub const KEY_RIGHTSHIFT: u16 = 54;
    pub const KEY_LEFTALT: u16 = 56;
    pub const KEY_RIGHTCTRL: u16 = 97;
    pub const KEY_RIGHTALT: u16 = 100;
    pub const KEY_PAUSE: u16 = 119;
    pub const KEY_LEFTMETA: u16 = 125;
    pub const KEY_RIGHTMETA: u16 = 126;
    /// The largest code the table produces.
    pub const MAX: u16 = 248;
}

/// macOS virtual key code → evdev, from Streetlight's macOS client (`DesktopKeys.evdev`).
pub static MAC: &[(u16, u16)] = &[
    (0, 30),
    (1, 31),
    (2, 32),
    (3, 33),
    (4, 35),
    (5, 34),
    (6, 44),
    (7, 45),
    (8, 46),
    (9, 47),
    (10, 86),
    (11, 48),
    (12, 16),
    (13, 17),
    (14, 18),
    (15, 19),
    (16, 21),
    (17, 20),
    (18, 2),
    (19, 3),
    (20, 4),
    (21, 5),
    (22, 7),
    (23, 6),
    (24, 13),
    (25, 10),
    (26, 8),
    (27, 12),
    (28, 9),
    (29, 11),
    (30, 27),
    (31, 24),
    (32, 22),
    (33, 26),
    (34, 23),
    (35, 25),
    (36, 28),
    (37, 38),
    (38, 36),
    (39, 40),
    (40, 37),
    (41, 39),
    (42, 43),
    (43, 51),
    (44, 53),
    (45, 49),
    (46, 50),
    (47, 52),
    (48, 15),
    (49, 57),
    (50, 41),
    (51, 14),
    (53, 1),
    (54, 126),
    (55, 125),
    (56, 42),
    (57, 58),
    (58, 56),
    (59, 29),
    (60, 54),
    (61, 100),
    (62, 97),
    (64, 183),
    (65, 83),
    (67, 55),
    (69, 78),
    (71, 69),
    (75, 98),
    (76, 96),
    (78, 74),
    (79, 184),
    (80, 185),
    (81, 117),
    (82, 82),
    (83, 79),
    (84, 80),
    (85, 81),
    (86, 75),
    (87, 76),
    (88, 77),
    (89, 71),
    (90, 186),
    (91, 72),
    (92, 73),
    (96, 63),
    (97, 64),
    (98, 65),
    (99, 61),
    (100, 66),
    (101, 67),
    (103, 87),
    (105, 99),
    (107, 70),
    (109, 68),
    (111, 88),
    (113, 119),
    (114, 110),
    (115, 102),
    (116, 104),
    (117, 111),
    (118, 62),
    (119, 107),
    (120, 60),
    (121, 109),
    (122, 59),
    (123, 105),
    (124, 106),
    (125, 108),
    (126, 103),
];

/// The key, and whether Shift is held, that types `c` on a US keyboard.
pub fn us_key(c: char) -> Option<(u16, bool)> {
    // Each row's first key, then what its keys type without and with Shift.
    const ROWS: [(u16, &str, &str); 5] = [
        (2, "1234567890-=", "!@#$%^&*()_+"),
        (16, "qwertyuiop[]", "QWERTYUIOP{}"),
        (30, "asdfghjkl;'`", "ASDFGHJKL:\"~"),
        (43, "\\zxcvbnm,./", "|ZXCVBNM<>?"),
        (57, " ", " "),
    ];
    match c {
        '\n' => return Some((28, false)),
        '\t' => return Some((15, false)),
        _ => {}
    }
    ROWS.iter().find_map(|(first, plain, shifted)| {
        [(plain, false), (shifted, true)]
            .into_iter()
            .find_map(|(row, shift)| Some((first + row.find(c)? as u16, shift)))
    })
}

/// evdev → macOS virtual key code, for the macOS server (XV-603).
pub fn evdev_to_mac(code: u16) -> Option<u16> {
    MAC.iter()
        .filter(|(_, e)| *e == code)
        .map(|(m, _)| *m)
        .min()
}

/// macOS virtual key code → evdev.
pub fn mac_to_evdev(key: u16) -> Option<u16> {
    MAC.iter().find(|(m, _)| *m == key).map(|(_, e)| *e)
}

/// Windows Scan Code Set 1. The high byte is 0xE0 for extended keys.
/// Pause has an E1 sequence and is handled by the Windows injector.
pub fn evdev_to_windows_scancode(key: u16) -> Option<u16> {
    Some(match key {
        1..=83 | 86..=88 => key,
        89 => 0x73,                    // International Ro
        92 => 0x79,                    // Convert
        94 => 0x7b,                    // NonConvert
        96 => 0xe01c,                  // Numpad Enter
        97 => 0xe01d,                  // Right Ctrl
        98 => 0xe035,                  // Numpad Divide
        99 => 0xe037,                  // Print Screen
        100 => 0xe038,                 // Right Alt
        102 => 0xe047,                 // Home
        103 => 0xe048,                 // Up
        104 => 0xe049,                 // Page Up
        105 => 0xe04b,                 // Left
        106 => 0xe04d,                 // Right
        107 => 0xe04f,                 // End
        108 => 0xe050,                 // Down
        109 => 0xe051,                 // Page Down
        110 => 0xe052,                 // Insert
        111 => 0xe053,                 // Delete
        113 => 0xe020,                 // Mute
        114 => 0xe02e,                 // Volume down
        115 => 0xe030,                 // Volume up
        117 => 0x59,                   // Numpad Equals
        125 => 0xe05b,                 // Left Windows
        126 => 0xe05c,                 // Right Windows
        127 => 0xe05d,                 // Context menu
        158 => 0xe06a,                 // Browser back
        159 => 0xe069,                 // Browser forward
        163 => 0xe019,                 // Media next
        164 => 0xe022,                 // Media play/pause
        165 => 0xe010,                 // Media previous
        166 => 0xe024,                 // Media stop
        183..=193 => key - 183 + 0x64, // F13–F23
        194 => 0x76,                   // F24
        _ => return None,
    })
}

#[cfg(test)]
#[test]
fn windows_extended_keys_stay_distinct_from_keypad_and_left_modifiers() {
    for (key, scan) in [
        (28, 0x1c),   // Enter
        (96, 0xe01c), // Keypad Enter
        (29, 0x1d),   // Left Ctrl
        (97, 0xe01d), // Right Ctrl
        (100, 0xe038),
        (71, 0x47),    // Keypad 7
        (102, 0xe047), // Home
        (125, 0xe05b),
        (126, 0xe05c),
    ] {
        assert_eq!(evdev_to_windows_scancode(key), Some(scan));
    }
    assert_eq!(evdev_to_windows_scancode(0), None);
    assert_eq!(evdev_to_windows_scancode(evdev::KEY_PAUSE), None); // E1 Pause is handled separately.
}

/// winit's physical key → evdev, or `None` for keys evdev has no code for.
#[cfg(feature = "winit")]
pub fn winit_to_evdev(key: winit::keyboard::KeyCode) -> Option<u16> {
    WINIT.iter().find(|(k, _)| *k == key).map(|(_, c)| *c)
}

/// Every mapped key, for tests and for `xv doctor`.
#[cfg(feature = "winit")]
pub fn winit_table() -> &'static [(winit::keyboard::KeyCode, u16)] {
    WINIT
}

#[cfg(feature = "winit")]
static WINIT: &[(winit::keyboard::KeyCode, u16)] = {
    use winit::keyboard::KeyCode as K;
    &[
        (K::Escape, 1),
        (K::Digit1, 2),
        (K::Digit2, 3),
        (K::Digit3, 4),
        (K::Digit4, 5),
        (K::Digit5, 6),
        (K::Digit6, 7),
        (K::Digit7, 8),
        (K::Digit8, 9),
        (K::Digit9, 10),
        (K::Digit0, 11),
        (K::Minus, 12),
        (K::Equal, 13),
        (K::Backspace, 14),
        (K::Tab, 15),
        (K::KeyQ, 16),
        (K::KeyW, 17),
        (K::KeyE, 18),
        (K::KeyR, 19),
        (K::KeyT, 20),
        (K::KeyY, 21),
        (K::KeyU, 22),
        (K::KeyI, 23),
        (K::KeyO, 24),
        (K::KeyP, 25),
        (K::BracketLeft, 26),
        (K::BracketRight, 27),
        (K::Enter, 28),
        (K::ControlLeft, 29),
        (K::KeyA, 30),
        (K::KeyS, 31),
        (K::KeyD, 32),
        (K::KeyF, 33),
        (K::KeyG, 34),
        (K::KeyH, 35),
        (K::KeyJ, 36),
        (K::KeyK, 37),
        (K::KeyL, 38),
        (K::Semicolon, 39),
        (K::Quote, 40),
        (K::Backquote, 41),
        (K::ShiftLeft, 42),
        (K::Backslash, 43),
        (K::KeyZ, 44),
        (K::KeyX, 45),
        (K::KeyC, 46),
        (K::KeyV, 47),
        (K::KeyB, 48),
        (K::KeyN, 49),
        (K::KeyM, 50),
        (K::Comma, 51),
        (K::Period, 52),
        (K::Slash, 53),
        (K::ShiftRight, 54),
        (K::NumpadMultiply, 55),
        (K::AltLeft, 56),
        (K::Space, 57),
        (K::CapsLock, 58),
        (K::F1, 59),
        (K::F2, 60),
        (K::F3, 61),
        (K::F4, 62),
        (K::F5, 63),
        (K::F6, 64),
        (K::F7, 65),
        (K::F8, 66),
        (K::F9, 67),
        (K::F10, 68),
        (K::NumLock, 69),
        (K::ScrollLock, 70),
        (K::Numpad7, 71),
        (K::Numpad8, 72),
        (K::Numpad9, 73),
        (K::NumpadSubtract, 74),
        (K::Numpad4, 75),
        (K::Numpad5, 76),
        (K::Numpad6, 77),
        (K::NumpadAdd, 78),
        (K::Numpad1, 79),
        (K::Numpad2, 80),
        (K::Numpad3, 81),
        (K::Numpad0, 82),
        (K::NumpadDecimal, 83),
        (K::Lang5, 85),
        (K::IntlBackslash, 86),
        (K::F11, 87),
        (K::F12, 88),
        (K::IntlRo, 89),
        (K::Lang3, 90),
        (K::Lang4, 91),
        (K::Convert, 92),
        (K::KanaMode, 93),
        (K::NonConvert, 94),
        (K::NumpadEnter, 96),
        (K::ControlRight, 97),
        (K::NumpadDivide, 98),
        (K::PrintScreen, 99),
        (K::AltRight, 100),
        (K::Home, 102),
        (K::ArrowUp, 103),
        (K::PageUp, 104),
        (K::ArrowLeft, 105),
        (K::ArrowRight, 106),
        (K::End, 107),
        (K::ArrowDown, 108),
        (K::PageDown, 109),
        (K::Insert, 110),
        (K::Delete, 111),
        (K::AudioVolumeMute, 113),
        (K::AudioVolumeDown, 114),
        (K::AudioVolumeUp, 115),
        (K::Power, 116),
        (K::NumpadEqual, 117),
        (K::Pause, 119),
        (K::NumpadComma, 121),
        (K::Lang1, 122),
        (K::Lang2, 123),
        (K::IntlYen, 124),
        (K::SuperLeft, 125),
        (K::SuperRight, 126),
        (K::ContextMenu, 127),
        (K::MediaStop, 128),
        (K::LaunchApp2, 140),
        (K::Sleep, 142),
        (K::WakeUp, 143),
        (K::LaunchMail, 155),
        (K::BrowserFavorites, 156),
        (K::BrowserBack, 158),
        (K::BrowserForward, 159),
        (K::Eject, 161),
        (K::MediaTrackNext, 163),
        (K::MediaPlayPause, 164),
        (K::MediaTrackPrevious, 165),
        (K::BrowserHome, 172),
        (K::BrowserRefresh, 173),
        (K::NumpadParenLeft, 179),
        (K::NumpadParenRight, 180),
        (K::F13, 183),
        (K::F14, 184),
        (K::F15, 185),
        (K::F16, 186),
        (K::F17, 187),
        (K::F18, 188),
        (K::F19, 189),
        (K::F20, 190),
        (K::F21, 191),
        (K::F22, 192),
        (K::F23, 193),
        (K::F24, 194),
        (K::BrowserSearch, 217),
        (K::MediaSelect, 226),
    ]
};

#[cfg(test)]
mod mac_tests {
    use super::*;

    #[test]
    fn mac_round_trips() {
        for (mac, ev) in MAC {
            assert_eq!(mac_to_evdev(*mac), Some(*ev));
            assert_eq!(mac_to_evdev(evdev_to_mac(*ev).unwrap()), Some(*ev));
        }
        assert_eq!(evdev_to_mac(30), Some(0)); // A
        assert_eq!(evdev_to_mac(evdev::KEY_LEFTMETA), Some(55)); // Command
    }

    /// Every key the winit table sends that a Mac keyboard has reaches the Mac server.
    #[cfg(feature = "winit")]
    #[test]
    fn common_keys_reach_a_mac() {
        use winit::keyboard::KeyCode as K;
        for key in [
            K::KeyA,
            K::Digit1,
            K::Enter,
            K::Space,
            K::Backspace,
            K::Tab,
            K::Escape,
            K::ShiftLeft,
            K::ControlLeft,
            K::AltLeft,
            K::SuperLeft,
            K::ArrowUp,
            K::F1,
            K::F12,
            K::Delete,
            K::Home,
        ] {
            assert!(
                evdev_to_mac(winit_to_evdev(key).unwrap()).is_some(),
                "{key:?}"
            );
        }
    }

    #[cfg(feature = "winit")]
    #[test]
    fn international_positions_reach_the_matching_mac_virtual_keys() {
        use winit::keyboard::KeyCode as K;

        let positions = [
            (K::AltRight, 61),
            (K::KeyA, 0),
            (K::KeyQ, 12),
            (K::KeyY, 16),
            (K::KeyZ, 6),
            (K::Quote, 39),
            (K::Equal, 24),
            (K::BracketLeft, 33),
            (K::Backslash, 42),
            (K::IntlBackslash, 10),
            (K::Backquote, 50),
        ];
        for (physical, mac) in positions {
            let wire = winit_to_evdev(physical).unwrap();
            assert_eq!(evdev_to_mac(wire), Some(mac), "{physical:?}");
        }
    }
}

#[cfg(all(test, feature = "winit"))]
mod tests {
    use super::*;
    use winit::keyboard::KeyCode as K;

    #[test]
    fn codes_are_unique_and_in_range() {
        let mut seen = std::collections::BTreeSet::new();
        for (key, code) in winit_table() {
            assert!((1..=evdev::MAX).contains(code), "{key:?}");
            assert!(seen.insert(*code), "{key:?} reuses {code}");
        }
    }

    #[test]
    fn a_us_keyboard_types_all_of_ascii() {
        for c in (' '..='~').chain(['\n', '\t']) {
            assert!(us_key(c).is_some(), "{c:?}");
        }
        assert_eq!(us_key('z'), Some((44, false)));
        assert_eq!(us_key('"'), Some((40, true)));
        assert_eq!(us_key('é'), None);
    }

    #[test]
    fn spot_checks() {
        assert_eq!(winit_to_evdev(K::KeyA), Some(30));
        assert_eq!(winit_to_evdev(K::ControlLeft), Some(evdev::KEY_LEFTCTRL));
        assert_eq!(winit_to_evdev(K::SuperLeft), Some(evdev::KEY_LEFTMETA));
        assert_eq!(winit_to_evdev(K::Fn), None);
    }
}
