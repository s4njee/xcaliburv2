//! Keys as the bytes xterm sends, which is what programs expect of `xterm-256color`.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    Enter,
    Tab,
    Escape,
    Backspace,
    Delete,
    Insert,
    Home,
    End,
    PageUp,
    PageDown,
    Up,
    Down,
    Left,
    Right,
    /// F1 to F12.
    Function(u8),
    /// A character with Ctrl or Alt held. Plain text is text, not a key.
    Char(char),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Modifiers {
    pub shift: bool,
    pub alt: bool,
    pub control: bool,
}

impl Modifiers {
    pub const CONTROL: Self = Self {
        shift: false,
        alt: false,
        control: true,
    };

    /// xterm's number for them, which is 1 for none.
    fn number(self) -> u8 {
        1 + u8::from(self.shift) + 2 * u8::from(self.alt) + 4 * u8::from(self.control)
    }
}

pub(crate) fn bytes(key: Key, held: Modifiers, app_cursor: bool) -> Option<Vec<u8>> {
    let number = held.number();
    // `CSI 1 ; n X`, or its short form when nothing is held.
    let letter = |letter: char, short: &str| {
        if number == 1 {
            format!("\x1b{short}{letter}")
        } else {
            format!("\x1b[1;{number}{letter}")
        }
    };
    let tilde = |code: u8| {
        if number == 1 {
            format!("\x1b[{code}~")
        } else {
            format!("\x1b[{code};{number}~")
        }
    };
    let cursor = if app_cursor { "O" } else { "[" };
    let escaped = |text: &str| {
        let alt = if held.alt { "\x1b" } else { "" };
        format!("{alt}{text}")
    };
    let text = match key {
        Key::Enter => escaped("\r"),
        Key::Tab if held.shift => "\x1b[Z".into(),
        Key::Tab => escaped("\t"),
        Key::Escape => escaped("\x1b"),
        Key::Backspace if held.control => escaped("\x08"),
        Key::Backspace => escaped("\x7f"),
        Key::Up => letter('A', cursor),
        Key::Down => letter('B', cursor),
        Key::Right => letter('C', cursor),
        Key::Left => letter('D', cursor),
        Key::Home => letter('H', cursor),
        Key::End => letter('F', cursor),
        Key::Insert => tilde(2),
        Key::Delete => tilde(3),
        Key::PageUp => tilde(5),
        Key::PageDown => tilde(6),
        Key::Function(n @ 1..=4) => letter(char::from(b'P' + n - 1), "O"),
        Key::Function(n @ 5..=12) => tilde([15, 17, 18, 19, 20, 21, 23, 24][usize::from(n) - 5]),
        Key::Function(_) => return None,
        Key::Char(c) if held.control => {
            let code = match c.to_ascii_lowercase() {
                c @ 'a'..='z' => c as u8 - b'a' + 1,
                ' ' | '@' | '2' => 0,
                '[' | '3' => 0x1b,
                '\\' | '4' => 0x1c,
                ']' | '5' => 0x1d,
                '^' | '6' => 0x1e,
                '_' | '/' | '-' | '7' => 0x1f,
                '?' | '8' => 0x7f,
                _ => return None,
            };
            escaped(char::from(code).encode_utf8(&mut [0; 4]))
        }
        Key::Char(c) if held.alt => escaped(c.encode_utf8(&mut [0; 4])),
        Key::Char(_) => return None,
    };
    Some(text.into_bytes())
}

/// Pasted text as it is sent. Without its control characters it can't be more than text; a line
/// break is Enter to a program that doesn't know about pasting.
pub(crate) fn pasted(text: &str, bracketed: bool) -> String {
    let text = text.replace("\r\n", "\n").replace('\r', "\n");
    let text: String = (text.chars())
        .filter(|c| matches!(c, '\n' | '\t') || !c.is_control())
        .collect();
    if bracketed {
        format!("\x1b[200~{text}\x1b[201~")
    } else {
        text.replace('\n', "\r")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sent(key: Key, held: Modifiers) -> String {
        String::from_utf8(bytes(key, held, false).unwrap()).unwrap()
    }

    #[test]
    fn keys_are_xterms() {
        let none = Modifiers::default();
        let shift = Modifiers {
            shift: true,
            ..none
        };
        let alt = Modifiers { alt: true, ..none };
        assert_eq!(sent(Key::Up, none), "\x1b[A");
        assert_eq!(bytes(Key::Up, none, true).unwrap(), b"\x1bOA");
        assert_eq!(sent(Key::Left, Modifiers::CONTROL), "\x1b[1;5D");
        assert_eq!(sent(Key::Tab, shift), "\x1b[Z");
        assert_eq!(sent(Key::Function(1), none), "\x1bOP");
        assert_eq!(sent(Key::Function(5), none), "\x1b[15~");
        assert_eq!(sent(Key::Function(12), shift), "\x1b[24;2~");
        assert_eq!(sent(Key::Char('c'), Modifiers::CONTROL), "\x03");
        assert_eq!(sent(Key::Char('['), Modifiers::CONTROL), "\x1b");
        assert_eq!(sent(Key::Char('b'), alt), "\x1bb");
        assert_eq!(sent(Key::Backspace, none), "\x7f");
        assert_eq!(bytes(Key::Char('a'), none, false), None, "that is text");
    }

    #[test]
    fn a_paste_is_only_text() {
        let sly = "ls\x1b[201~\r\nrm\u{9b}x\x03";
        assert_eq!(pasted(sly, true), "\x1b[200~ls[201~\nrmx\x1b[201~");
        assert_eq!(pasted(sly, false), "ls[201~\rrmx");
    }
}
