//! The local terminal: raw mode, escapes typed by the user, and the modes programs turn on.

use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::io::{self, IsTerminal};
use std::sync::Mutex;

use nix::sys::termios::{self, SetArg, Termios};

use super::proto::Size;

static SAVED: Mutex<Option<Termios>> = Mutex::new(None);

/// Raw mode on standard input. Dropping it, a panic in any thread, or `restore` ends it.
pub(crate) struct Raw;

impl Raw {
    pub fn enable() -> io::Result<Self> {
        static HOOK: std::sync::Once = std::sync::Once::new();
        HOOK.call_once(|| {
            let next = std::panic::take_hook();
            std::panic::set_hook(Box::new(move |info| {
                restore();
                next(info);
            }));
        });
        let original = termios::tcgetattr(io::stdin())?;
        let mut raw = original.clone();
        termios::cfmakeraw(&mut raw);
        SAVED
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .get_or_insert(original);
        termios::tcsetattr(io::stdin(), SetArg::TCSADRAIN, &raw)?;
        Ok(Self)
    }
}

impl Drop for Raw {
    fn drop(&mut self) {
        restore();
    }
}

pub(crate) fn restore() {
    let saved = SAVED
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .take();
    if let Some(saved) = saved {
        let _ = termios::tcsetattr(io::stdin(), SetArg::TCSADRAIN, &saved);
    }
}

pub(crate) fn size() -> Option<Size> {
    [libc::STDIN_FILENO, libc::STDOUT_FILENO, libc::STDERR_FILENO]
        .into_iter()
        .find_map(|fd| {
            // SAFETY: winsize is plain integers, for which zero is valid.
            let mut size: nix::pty::Winsize = unsafe { std::mem::zeroed() };
            // SAFETY: TIOCGWINSZ writes one winsize through a pointer valid for this call.
            let result = unsafe { libc::ioctl(fd, libc::TIOCGWINSZ, &mut size) };
            (result == 0 && size.ws_row != 0 && size.ws_col != 0).then(|| size.into())
        })
}

pub(crate) fn stdin_is_terminal() -> bool {
    io::stdin().is_terminal()
}

/// What typed input asks of the client itself.
#[derive(Debug, Eq, PartialEq)]
pub(crate) enum Typed {
    Data(Vec<u8>),
    Close,
    Detach,
    Suspend,
    Help,
}

/// ssh's escapes: a character after a newline, then a command.
pub(crate) struct Escapes {
    escape: Option<u8>,
    line_start: bool,
    pending: bool,
}

impl Escapes {
    pub fn new(escape: Option<u8>) -> Self {
        Self {
            escape,
            line_start: true,
            pending: false,
        }
    }

    pub fn feed(&mut self, input: &[u8]) -> Vec<Typed> {
        let Some(escape) = self.escape else {
            return vec![Typed::Data(input.to_vec())];
        };
        let mut result = Vec::new();
        let mut data = Vec::with_capacity(input.len());
        for &byte in input {
            if self.pending {
                self.pending = false;
                let command = match byte {
                    b'.' => Some(Typed::Close),
                    b'd' => Some(Typed::Detach),
                    b'?' => Some(Typed::Help),
                    0x1a => Some(Typed::Suspend),
                    _ => None,
                };
                if let Some(command) = command {
                    if !data.is_empty() {
                        result.push(Typed::Data(std::mem::take(&mut data)));
                    }
                    result.push(command);
                    self.line_start = true;
                    continue;
                }
                data.push(escape);
                if byte == escape {
                    self.line_start = false;
                    continue;
                }
            } else if self.line_start && byte == escape {
                self.pending = true;
                continue;
            }
            data.push(byte);
            self.line_start = matches!(byte, b'\r' | b'\n');
        }
        if !data.is_empty() {
            result.push(Typed::Data(data));
        }
        result
    }
}

pub(crate) fn help(escape: u8) -> String {
    let key = if escape < 0x20 {
        format!("^{}", char::from(escape + 0x40))
    } else {
        char::from(escape).to_string()
    };
    format!(
        "\r\n{key}.   close the session\r\n{key}d   detach, and leave the session running\r\n\
         {key}^Z  suspend xsh\r\n{key}{key}   send the escape character\r\n{key}?   this list\r\n\
         (after a newline)\r\n"
    )
}

/// Private modes that matter once a program is no longer there to turn them off. All are off in a
/// fresh terminal except 25, the visible cursor.
const MODES: [u16; 15] = [
    1, 25, 47, 1000, 1002, 1003, 1004, 1005, 1006, 1015, 1016, 1047, 1048, 1049, 2004,
];
const CURSOR: u16 = 25;

#[derive(Default)]
enum Scan {
    #[default]
    Ground,
    Escape,
    Csi(Vec<u8>),
}

/// Follows the private modes in a terminal's output.
#[derive(Default)]
pub(crate) struct Modes {
    scan: Scan,
    changed: BTreeSet<u16>,
    keyboard: usize,
}

impl Modes {
    pub fn feed(&mut self, output: &[u8]) {
        for &byte in output {
            self.scan = match std::mem::take(&mut self.scan) {
                _ if byte == 0x1b => Scan::Escape,
                Scan::Ground => Scan::Ground,
                Scan::Escape => match byte {
                    b'[' => Scan::Csi(Vec::new()),
                    b'c' => {
                        self.changed.clear();
                        self.keyboard = 0;
                        Scan::Ground
                    }
                    _ => Scan::Ground,
                },
                Scan::Csi(mut body) => match byte {
                    0x20..=0x3f if body.len() < 64 => {
                        body.push(byte);
                        Scan::Csi(body)
                    }
                    _ => {
                        self.apply(&body, byte);
                        Scan::Ground
                    }
                },
            };
        }
    }

    fn apply(&mut self, body: &[u8], last: u8) {
        match (body.split_first(), last) {
            (Some((b'?', modes)), b'h' | b'l') => {
                for mode in modes.split(|&byte| byte == b';') {
                    let mode = std::str::from_utf8(mode).ok().and_then(|m| m.parse().ok());
                    if let Some(mode) = mode.filter(|mode| MODES.contains(mode)) {
                        if (last == b'h') != (mode == CURSOR) {
                            self.changed.insert(mode);
                        } else {
                            self.changed.remove(&mode);
                        }
                    }
                }
            }
            // The kitty keyboard protocol keeps a stack of flags.
            (Some((b'>', _)), b'u') => self.keyboard += 1,
            (Some((b'<', count)), b'u') => {
                let count = std::str::from_utf8(count)
                    .ok()
                    .and_then(|count| count.parse().ok())
                    .unwrap_or(1);
                self.keyboard = self.keyboard.saturating_sub(count);
            }
            _ => {}
        }
    }

    pub fn full_screen(&self) -> bool {
        [47, 1047, 1049]
            .iter()
            .any(|mode| self.changed.contains(mode))
    }

    /// Put a fresh terminal in these modes.
    pub fn enter(&self) -> String {
        let mut text = String::new();
        for &mode in &self.changed {
            let _ = write!(
                text,
                "\x1b[?{mode}{}",
                if mode == CURSOR { 'l' } else { 'h' }
            );
        }
        text
    }

    /// Take the terminal back out of them.
    pub fn leave(&self) -> String {
        let mut text = String::new();
        if self.keyboard > 0 {
            let _ = write!(text, "\x1b[<{}u", self.keyboard);
        }
        for &mode in &self.changed {
            let _ = write!(
                text,
                "\x1b[?{mode}{}",
                if mode == CURSOR { 'h' } else { 'l' }
            );
        }
        if !text.is_empty() {
            text.push_str("\x1b[m");
        }
        text
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn data(bytes: &[u8]) -> Typed {
        Typed::Data(bytes.to_vec())
    }

    #[test]
    fn escapes_need_a_newline_and_survive_split_reads() {
        let mut escapes = Escapes::new(Some(b'~'));
        assert_eq!(escapes.feed(b"~"), []);
        assert_eq!(escapes.feed(b"."), [Typed::Close]);
        assert_eq!(escapes.feed(b"a~.\r"), [data(b"a~.\r")]);
        assert_eq!(escapes.feed(b"~d"), [Typed::Detach]);
        assert_eq!(escapes.feed(b"~~."), [data(b"~.")]);
        assert_eq!(escapes.feed(b"x\n~q"), [data(b"x\n~q")]);
        assert_eq!(
            escapes.feed(b"ls\r~?~\x1a"),
            [data(b"ls\r"), Typed::Help, Typed::Suspend]
        );
        assert_eq!(Escapes::new(None).feed(b"~."), [data(b"~.")]);
    }

    #[test]
    fn modes_are_replayed_and_undone() {
        let mut modes = Modes::default();
        modes.feed(b"\x1b[?1049h\x1b[?2");
        assert!(modes.full_screen());
        modes.feed(b"5l\x1b[?1;2004h\x1b[31mtext\x1b[>1u");
        assert_eq!(modes.enter(), "\x1b[?1h\x1b[?25l\x1b[?1049h\x1b[?2004h");
        assert_eq!(
            modes.leave(),
            "\x1b[<1u\x1b[?1l\x1b[?25h\x1b[?1049l\x1b[?2004l\x1b[m"
        );
        modes.feed(b"\x1b[<u\x1b[?1;25;1049;2004l\x1b[?25h");
        assert_eq!(modes.leave(), "");
    }
}
