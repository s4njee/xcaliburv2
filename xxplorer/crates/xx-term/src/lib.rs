//! The shell behind the terminal panel (plan §6.11): a pty with the user's shell on it, the
//! screen as rows of styled text, keys as the bytes programs expect, and following the folder
//! shown. `alacritty_terminal` reads the pty and keeps the screen.

mod folder;
mod keys;
mod screen;

use std::borrow::Cow;
use std::io;
#[cfg(unix)]
use std::os::fd::{AsRawFd, OwnedFd};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use alacritty_terminal::event::{Event as TermEvent, EventListener, WindowSize};
use alacritty_terminal::event_loop::{EventLoop, EventLoopSender, Msg};
use alacritty_terminal::grid::{Dimensions, Scroll};
use alacritty_terminal::index::{Column, Line, Point, Side};
use alacritty_terminal::selection::{Selection, SelectionType};
use alacritty_terminal::sync::FairMutex;
use alacritty_terminal::term::{Config, Osc52, Term, TermMode};
use alacritty_terminal::tty;
use alacritty_terminal::vte::ansi::Rgb;

pub use folder::{Shell, of_process as folder_of};
pub use keys::{Key, Modifiers};
pub use screen::{Color, Cursor, CursorShape, Row, Run, Screen, Style};

/// What the panel hears from the terminal's own thread.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    /// There is something new to draw.
    Changed,
    /// The shell ended.
    Ended,
}

/// The size in cells, and a cell's in pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Size {
    pub columns: u16,
    pub rows: u16,
    pub cell: (u16, u16),
}

impl Size {
    fn window(self) -> WindowSize {
        WindowSize {
            num_lines: self.rows,
            num_cols: self.columns,
            cell_width: self.cell.0,
            cell_height: self.cell.1,
        }
    }
}

impl Dimensions for Size {
    fn total_lines(&self) -> usize {
        self.screen_lines()
    }
    fn screen_lines(&self) -> usize {
        self.rows.into()
    }
    fn columns(&self) -> usize {
        self.columns.into()
    }
}

/// The colours the panel draws with, for programs that ask: text, background and the first 16.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Colors {
    pub text: (u8, u8, u8),
    pub background: (u8, u8, u8),
    pub ansi: [(u8, u8, u8); 16],
}

/// What the terminal's thread and the panel both use.
struct Shared {
    tell: Box<dyn Fn(Event) + Send + Sync>,
    pty: OnceLock<EventLoopSender>,
    size: Mutex<Size>,
    colors: Mutex<Colors>,
}

impl Shared {
    fn send(&self, bytes: impl Into<Cow<'static, [u8]>>) {
        if let Some(pty) = self.pty.get() {
            let _ = pty.send(Msg::Input(bytes.into()));
        }
    }
}

#[derive(Clone)]
struct Listener(Arc<Shared>);

impl EventListener for Listener {
    fn send_event(&self, event: TermEvent) {
        let shared = &self.0;
        match event {
            TermEvent::Wakeup => (shared.tell)(Event::Changed),
            TermEvent::Exit => (shared.tell)(Event::Ended),
            TermEvent::PtyWrite(text) => shared.send(text.into_bytes()),
            TermEvent::TextAreaSizeRequest(answer) => {
                let size = *shared.size.lock().unwrap();
                shared.send(answer(size.window()).into_bytes());
            }
            TermEvent::ColorRequest(index, answer) => {
                let colors = *shared.colors.lock().unwrap();
                let (r, g, b) = match index {
                    0..16 => colors.ansi[index],
                    16..=255 => screen::indexed(index as u8),
                    257 => colors.background,
                    _ => colors.text,
                };
                shared.send(answer(Rgb { r, g, b }).into_bytes());
            }
            // The clipboard is the user's: programs neither read nor set it.
            _ => {}
        }
    }
}

pub struct Terminal {
    term: Arc<FairMutex<Term<Listener>>>,
    shared: Arc<Shared>,
    #[cfg(unix)]
    pty: OwnedFd,
    child: i32,
    /// Windows doesn't say which folder a shell is in. This is the last one it was sent to, for
    /// as long as no command of the user's can have changed that.
    #[cfg(windows)]
    at: Option<PathBuf>,
    shell: Shell,
    /// Something was typed since the last Enter, so the prompt's line isn't ours to use.
    typed: bool,
}

impl Terminal {
    /// Start `shell` in `folder`. `tell` is called from another thread.
    pub fn start(
        shell: Shell,
        folder: &Path,
        size: Size,
        tell: impl Fn(Event) + Send + Sync + 'static,
    ) -> io::Result<Self> {
        let shared = Arc::new(Shared {
            tell: Box::new(tell),
            pty: OnceLock::new(),
            size: Mutex::new(size),
            colors: Mutex::default(),
        });
        let options = tty::Options {
            shell: Some(tty::Shell::new(
                // Windows takes one command line, not a program and its arguments.
                if cfg!(windows) {
                    format!("\"{}\"", shell.program())
                } else {
                    shell.program().to_owned()
                },
                shell.arguments(),
            )),
            working_directory: Some(folder.to_owned()),
            env: folder::environment(),
            ..Default::default()
        };
        let pty = tty::new(&options, size.window(), 0)?;
        #[cfg(unix)]
        let child = pty.child().id() as i32;
        #[cfg(unix)]
        let master = pty.file().try_clone()?.into();
        #[cfg(windows)]
        let child = (pty.child_watcher().pid())
            .ok_or_else(|| io::Error::other("The shell's process has no number"))?
            .get() as i32;
        let config = Config {
            osc52: Osc52::Disabled,
            ..Default::default()
        };
        let listener = Listener(shared.clone());
        let term = Term::new(config, &size, listener.clone());
        let term = Arc::new(FairMutex::new(term));
        let events = EventLoop::new(term.clone(), listener, pty, true, false)?;
        let _ = shared.pty.set(events.channel());
        // Ends, and hangs up on the shell, when `Drop` says so or the shell is gone.
        events.spawn();
        Ok(Self {
            term,
            shared,
            #[cfg(unix)]
            pty: master,
            child,
            #[cfg(windows)]
            at: Some(folder.to_owned()),
            shell,
            typed: false,
        })
    }

    pub fn set_colors(&self, colors: Colors) {
        *self.shared.colors.lock().unwrap() = colors;
    }

    pub fn resize(&mut self, size: Size) {
        let mut have = self.shared.size.lock().unwrap();
        if *have == size || size.columns < 2 || size.rows == 0 {
            return;
        }
        *have = size;
        drop(have);
        if let Some(pty) = self.shared.pty.get() {
            let _ = pty.send(Msg::Resize(size.window()));
        }
        self.term.lock().resize(size);
    }

    pub fn screen(&self) -> Screen {
        screen::read(&self.term.lock())
    }

    /// Bytes from the user: the view goes back to the prompt, and a selection ends.
    fn input(&mut self, bytes: impl Into<Cow<'static, [u8]>>) {
        let mut term = self.term.lock();
        term.scroll_display(Scroll::Bottom);
        term.selection = None;
        drop(term);
        self.shared.send(bytes);
    }

    /// Text as typed.
    pub fn text(&mut self, text: &str) {
        if !text.is_empty() {
            self.typed = true;
            self.input(text.as_bytes().to_vec());
        }
    }

    /// A key that isn't text. False if the terminal has no use for it.
    pub fn key(&mut self, key: Key, modifiers: Modifiers) -> bool {
        let mode = *self.term.lock().mode();
        let Some(bytes) = keys::bytes(key, modifiers, mode.contains(TermMode::APP_CURSOR)) else {
            return false;
        };
        // Enter, Ctrl+C and Ctrl+D leave an empty line.
        self.typed = !matches!(bytes.as_slice(), b"\r" | b"\x03" | b"\x04");
        #[cfg(windows)]
        if bytes == b"\r" {
            self.at = None;
        }
        self.input(bytes);
        true
    }

    /// Text from elsewhere. It can't end the bracket that says it was pasted, or carry other
    /// control characters.
    pub fn paste(&mut self, text: &str) {
        let bracketed = self.term.lock().mode().contains(TermMode::BRACKETED_PASTE);
        let text = keys::pasted(text, bracketed);
        self.typed = true;
        #[cfg(windows)]
        if text.contains(['\r', '\n']) {
            self.at = None;
        }
        self.input(text.into_bytes());
    }

    /// Files dropped on it: their names, quoted, at the prompt.
    pub fn drop_files(&mut self, paths: &[PathBuf]) {
        let quoted: Option<Vec<_>> = paths.iter().map(|path| self.shell.quoted(path)).collect();
        if let Some(quoted) = quoted.filter(|all| !all.is_empty()) {
            self.paste(&(quoted.join(" ") + " "));
        }
    }

    /// Scroll the view by `rows`, up when positive; or tell a full-screen program.
    pub fn wheel(&mut self, rows: i32, column: usize, row: usize) {
        let mut term = self.term.lock();
        let mode = *term.mode();
        let steps = rows.unsigned_abs().min(50) as usize;
        if mode.intersects(TermMode::MOUSE_MODE) && mode.contains(TermMode::SGR_MOUSE) {
            drop(term);
            let button = if rows > 0 { 64 } else { 65 };
            let step = format!("\x1b[<{button};{};{}M", column + 1, row + 1);
            self.shared.send(step.repeat(steps).into_bytes());
        } else if mode.contains(TermMode::ALT_SCREEN | TermMode::ALTERNATE_SCROLL) {
            drop(term);
            let key = if rows > 0 { Key::Up } else { Key::Down };
            let app = mode.contains(TermMode::APP_CURSOR);
            let step = keys::bytes(key, Modifiers::default(), app).unwrap_or_default();
            self.shared.send(step.repeat(steps));
        } else {
            term.scroll_display(Scroll::Delta(rows));
        }
    }

    /// Scroll the view by a page.
    pub fn page(&mut self, up: bool) {
        let mut term = self.term.lock();
        term.scroll_display(if up { Scroll::PageUp } else { Scroll::PageDown });
    }

    fn at(term: &Term<Listener>, column: usize, row: usize) -> Point {
        let row = row.min(term.screen_lines() - 1) as i32;
        Point::new(
            Line(row - term.grid().display_offset() as i32),
            Column(column.min(term.columns() - 1)),
        )
    }

    /// Start selecting at a cell: `clicks` 2 takes words, 3 lines. `right`: the cell's right half.
    pub fn select(&mut self, column: usize, row: usize, right: bool, clicks: usize) {
        let mut term = self.term.lock();
        let kind = match clicks {
            0 | 1 => SelectionType::Simple,
            2 => SelectionType::Semantic,
            _ => SelectionType::Lines,
        };
        let at = Self::at(&term, column, row);
        term.selection = Some(Selection::new(kind, at, side(right)));
    }

    pub fn select_to(&mut self, column: usize, row: usize, right: bool) {
        let mut term = self.term.lock();
        let at = Self::at(&term, column, row);
        if let Some(selection) = &mut term.selection {
            selection.update(at, side(right));
        }
    }

    pub fn selected(&self) -> Option<String> {
        let text = self.term.lock().selection_to_string();
        text.filter(|text| !text.is_empty())
    }

    /// Whether the shell waits for a command, instead of running one.
    #[cfg(unix)]
    pub fn is_idle(&self) -> bool {
        // SAFETY: the descriptor is ours and open.
        unsafe { libc::tcgetpgrp(self.pty.as_raw_fd()) == self.child }
    }

    /// Whether the shell runs no program. Windows doesn't say when it is busy with a command of
    /// its own, such as PowerShell's `Start-Sleep`; what is typed then waits.
    #[cfg(windows)]
    pub fn is_idle(&self) -> bool {
        xx_winapi::processes::has_children(self.child as u32).is_ok_and(|busy| !busy)
    }

    /// The shell's process.
    pub fn process(&self) -> i32 {
        self.child
    }

    /// The folder the shell is in, if the system says.
    pub fn folder(&self) -> Option<PathBuf> {
        #[cfg(windows)]
        return self.at.clone();
        #[cfg(unix)]
        folder::of_process(self.child)
    }

    /// Take the shell to `folder`, unless a command runs, something is typed or the shell isn't
    /// one whose quoting is known. False if it stays where it is.
    pub fn go_to(&mut self, folder: &Path) -> bool {
        if self.folder().is_some_and(|have| have == folder) {
            return true;
        }
        if self.typed || !self.is_idle() {
            return false;
        }
        let Some(command) = self.shell.change_folder(folder) else {
            return false;
        };
        self.input(command.into_bytes());
        #[cfg(windows)]
        {
            self.at = Some(folder.to_owned());
        }
        true
    }
}

impl Drop for Terminal {
    fn drop(&mut self) {
        if let Some(pty) = self.shared.pty.get() {
            let _ = pty.send(Msg::Shutdown);
        }
    }
}

fn side(right: bool) -> Side {
    if right { Side::Right } else { Side::Left }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    const SIZE: Size = Size {
        columns: 80,
        rows: 10,
        cell: (8, 16),
    };

    fn start(folder: &Path) -> (Terminal, std::sync::mpsc::Receiver<Event>) {
        let (tx, rx) = std::sync::mpsc::channel();
        let shell = Shell::new("/bin/sh".into());
        let tell = move |event| {
            let _ = tx.send(event);
        };
        (Terminal::start(shell, folder, SIZE, tell).unwrap(), rx)
    }

    fn until(what: &str, mut done: impl FnMut() -> bool) {
        let end = Instant::now() + Duration::from_secs(20);
        while !done() {
            assert!(Instant::now() < end, "waited for {what}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn shown(terminal: &Terminal) -> String {
        let rows = terminal.screen().rows;
        rows.iter().map(|row| row.text() + "\n").collect()
    }

    fn enter(terminal: &mut Terminal, text: &str) {
        terminal.text(text);
        assert!(terminal.key(Key::Enter, Modifiers::default()));
    }

    #[test]
    fn runs_a_shell_that_follows_the_folder_only_when_it_waits() {
        let dir = tempfile::tempdir().unwrap();
        let dir = dir.path().canonicalize().unwrap();
        let odd = dir.join("it's; $(touch no) \u{e9}");
        std::fs::create_dir(&odd).unwrap();
        let (mut terminal, _events) = start(&dir);
        until("the shell", || terminal.is_idle());
        assert_eq!(terminal.folder().unwrap(), dir);

        enter(&mut terminal, "echo $((40 + 2))$TERM");
        until("the answer", || {
            shown(&terminal).contains("42xterm-256color")
        });
        assert!(terminal.go_to(&odd));
        until("the folder", || terminal.folder().unwrap() == odd);
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);

        // Something typed, then a command running.
        terminal.text("echo half");
        assert!(!terminal.go_to(&dir));
        let row = |terminal: &Terminal| terminal.screen().cursor.unwrap().row;
        let before = row(&terminal);
        terminal.key(Key::Char('c'), Modifiers::CONTROL);
        // dash drops what is typed before its new prompt.
        until("a new prompt", || {
            row(&terminal) > before && terminal.screen().cursor.unwrap().column > 0
        });
        enter(&mut terminal, "sh -c 'echo $((40+3)); exec sleep 60'");
        until("the command", || {
            !terminal.is_idle() && shown(&terminal).lines().any(|l| l.trim_end() == "43")
        });
        assert!(!terminal.go_to(&dir));
        assert_eq!(terminal.folder().unwrap(), odd);
        terminal.key(Key::Char('c'), Modifiers::CONTROL);
        until("the end of it", || terminal.is_idle());
        assert!(terminal.go_to(&dir));
        until("the first folder", || terminal.folder().unwrap() == dir);
    }

    #[test]
    fn tells_when_the_shell_ends_and_ends_it_when_dropped() {
        let dir = tempfile::tempdir().unwrap();
        let (mut terminal, events) = start(dir.path());
        until("the shell", || terminal.is_idle());
        enter(&mut terminal, "exit");
        until("its end", || events.try_iter().any(|e| e == Event::Ended));

        let (terminal, _events) = start(dir.path());
        until("the shell", || terminal.is_idle());
        let child = terminal.child;
        drop(terminal);
        // SAFETY: signal 0 only asks whether the process is there.
        until("the shell to go", || unsafe { libc::kill(child, 0) } != 0);
    }

    #[test]
    fn selects_scrolls_and_resizes() {
        let dir = tempfile::tempdir().unwrap();
        let (mut terminal, _events) = start(dir.path());
        until("the shell", || terminal.is_idle());
        enter(
            &mut terminal,
            "i=1; while [ $i -le 30 ]; do echo line-$i; i=$((i+1)); done",
        );
        until("the lines", || shown(&terminal).contains("line-30"));
        let row = |terminal: &Terminal, text: &str| {
            let rows = terminal.screen().rows;
            rows.iter().position(|row| row.text().trim_end() == text)
        };
        let at = row(&terminal, "line-30").unwrap();
        terminal.select(0, at, false, 3);
        assert_eq!(terminal.selected().unwrap().trim_end(), "line-30");
        terminal.select(0, at, false, 1);
        terminal.select_to(3, at, true);
        assert_eq!(terminal.selected().unwrap(), "line");
        assert!(terminal.screen().rows[at].runs[0].style.selected);

        terminal.wheel(12, 0, 0);
        assert!(!shown(&terminal).contains("line-30"));
        assert!(terminal.screen().cursor.is_none(), "it is below the view");
        terminal.resize(Size {
            columns: 40,
            rows: 6,
            cell: (8, 16),
        });
        assert_eq!(terminal.screen().rows.len(), 6);
        enter(&mut terminal, "stty size");
        until("the new size", || shown(&terminal).contains("6 40"));
    }
}
