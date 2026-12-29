//! The windowed viewer's reserved Ctrl+Alt+Shift letter keys.

use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shortcut {
    Menu,
    Bar,
    Quit,
    Fullscreen,
    ViewOnly,
    Connection,
    TypeClipboard,
    Clipboard,
    SendFiles,
    SaveReplay,
    Mode,
    Mute,
    Microphone,
    Scaling,
    AudioDevice,
    CaptureKeys,
    CapturePointer,
}

pub const SHORTCUTS: [(Shortcut, &str, &str, u8); 17] = [
    (Shortcut::Menu, "menu", "Session menu", b'O'),
    (Shortcut::Bar, "bar", "Fullscreen bar", b'B'),
    (Shortcut::Quit, "quit", "Disconnect", b'Q'),
    (Shortcut::Fullscreen, "fullscreen", "Fullscreen", b'F'),
    (Shortcut::ViewOnly, "view_only", "View only", b'V'),
    (
        Shortcut::Connection,
        "connection",
        "Connection details",
        b'S',
    ),
    (
        Shortcut::TypeClipboard,
        "type_clipboard",
        "Type the clipboard",
        b'T',
    ),
    (Shortcut::Clipboard, "clipboard", "Clipboard sharing", b'C'),
    (Shortcut::SendFiles, "send_files", "Send files", b'D'),
    (Shortcut::SaveReplay, "save_replay", "Save replay", b'I'),
    (Shortcut::Mode, "mode", "Work or Play", b'P'),
    (Shortcut::Mute, "mute", "Mute sound", b'M'),
    (Shortcut::Microphone, "microphone", "Microphone", b'K'),
    (Shortcut::Scaling, "scaling", "Picture size", b'Z'),
    (Shortcut::AudioDevice, "audio_device", "Sound output", b'U'),
    (
        Shortcut::CaptureKeys,
        "capture_keys",
        "Capture keyboard",
        b'G',
    ),
    (
        Shortcut::CapturePointer,
        "capture_pointer",
        "Capture pointer",
        b'R',
    ),
];

#[derive(Debug, Clone)]
pub struct Shortcuts([u8; SHORTCUTS.len()]);

impl Default for Shortcuts {
    fn default() -> Self {
        Self(SHORTCUTS.map(|(_, _, _, key)| key))
    }
}

impl Shortcuts {
    pub fn parse(overrides: &BTreeMap<String, String>) -> Result<Self, String> {
        let mut shortcuts = Self::default();
        let mut used = [None; 26];
        for name in overrides.keys() {
            if !SHORTCUTS.iter().any(|(_, key, _, _)| key == name) {
                return Err(format!("unknown session shortcut {name:?}"));
            }
        }
        for (index, (_, name, label, original)) in SHORTCUTS.iter().enumerate() {
            let key = match overrides.get(*name).map(String::as_bytes) {
                Some(&[key]) if key.is_ascii_alphabetic() => key.to_ascii_uppercase(),
                Some(_) => return Err(format!("{label} needs one letter from A to Z")),
                None => *original,
            };
            if let Some(previous) = used[usize::from(key - b'A')].replace(*label) {
                return Err(format!(
                    "{} is already assigned to {previous} and {label}",
                    char::from(key)
                ));
            }
            shortcuts.0[index] = key;
        }
        Ok(shortcuts)
    }

    pub fn key(&self, action: Shortcut) -> &'static str {
        const LETTERS: [&str; 26] = [
            "A", "B", "C", "D", "E", "F", "G", "H", "I", "J", "K", "L", "M", "N", "O", "P", "Q",
            "R", "S", "T", "U", "V", "W", "X", "Y", "Z",
        ];
        LETTERS[usize::from(self.0[action as usize] - b'A')]
    }

    pub fn action(&self, key: u8) -> Option<Shortcut> {
        self.0
            .iter()
            .position(|candidate| *candidate == key)
            .map(|index| SHORTCUTS[index].0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remapping_frees_the_old_letter_and_rejects_reserved_or_duplicate_keys() {
        let changed = Shortcuts::parse(&BTreeMap::from([("menu".into(), "x".into())])).unwrap();
        assert_eq!(changed.action(b'X'), Some(Shortcut::Menu));
        assert_eq!(changed.action(b'O'), None);
        for invalid in ["q", "1", "F1"] {
            assert!(Shortcuts::parse(&BTreeMap::from([("menu".into(), invalid.into())])).is_err());
        }
    }
}
