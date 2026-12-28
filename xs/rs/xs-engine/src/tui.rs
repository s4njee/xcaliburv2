//! `--tui` (FEAT-F20): the whole terminal shows the copy, and keys hold it, change its rate and
//! its workers (`live`), and go back to the usual display.
//!
//! What would have been printed meanwhile is shown at the bottom and printed when the view closes,
//! so nothing is lost. However the program ends, [`close`] gives the terminal back as it was: it
//! runs at every exit, and the signal thread calls it too.

use std::collections::VecDeque;
use std::fs::File;
use std::io::{self, IsTerminal, Read, Write};
use std::os::fd::AsRawFd;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Mutex, Once};

use x_term::{Ink, Line, Role, Theme};

use crate::live::{self, Doing, Live};
use crate::output::{fmt_num, fmt_size};

/// Text kept for when the view closes; past it, lines are only counted.
const KEEP: usize = 4 << 20;
/// Seconds of speed remembered: wider than any terminal shows.
const HISTORY: usize = 600;

/// The terminal while the view has it.
struct Terminal {
    tty: File,
    before: libc::termios,
    /// What was to be printed: whether on standard error, and the text.
    kept: Vec<(bool, Vec<u8>)>,
    kept_bytes: usize,
    left_out: u64,
}

static TERMINAL: Mutex<Option<Terminal>> = Mutex::new(None);
static OPEN: AtomicBool = AtomicBool::new(false);

/// Give the terminal back and print what was kept. It does nothing without an open view.
pub(crate) fn close() {
    if !OPEN.load(Relaxed) {
        return;
    }
    // The signal thread must not wait for a thread that is stuck writing to the terminal.
    let mut taken = None;
    for _ in 0..100 {
        if let Ok(mut terminal) = TERMINAL.try_lock() {
            taken = terminal.take();
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(4));
    }
    let Some(terminal) = taken else { return };
    OPEN.store(false, Relaxed);
    let mut stderr = io::stderr().lock();
    let _ = stderr.write_all(b"\x1b[?25h\x1b[?1049l");
    let _ = stderr.flush();
    // SAFETY: `tty` is open and `before` is what tcgetattr gave for it.
    unsafe { libc::tcsetattr(terminal.tty.as_raw_fd(), libc::TCSAFLUSH, &terminal.before) };
    for (to_stderr, text) in &terminal.kept {
        let _ = if *to_stderr { stderr.write_all(text) } else { io::stdout().write_all(text) };
    }
    let _ = io::stdout().flush();
    if terminal.left_out > 0 {
        let _ = writeln!(stderr, "xs: {} more lines are left out here; --log-file=FILE keeps them", fmt_num(terminal.left_out));
    }
    let _ = stderr.flush();
}

extern "C" fn close_at_exit() {
    close();
}

/// Print `text` once the view closes, and show it in the view: whether there is a view to do so.
pub(crate) fn keep(to_stderr: bool, text: &[u8]) -> bool {
    if !OPEN.load(Relaxed) {
        return false;
    }
    let mut terminal = TERMINAL.lock().unwrap_or_else(|poison| poison.into_inner());
    let Some(terminal) = terminal.as_mut() else { return false };
    if terminal.kept_bytes + text.len() > KEEP {
        terminal.left_out += text.split(|&byte| byte == b'\n').filter(|line| !line.is_empty()).count() as u64;
    } else {
        terminal.kept_bytes += text.len();
        match terminal.kept.last_mut() {
            Some((same, kept)) if *same == to_stderr => kept.extend_from_slice(text),
            _ => terminal.kept.push((to_stderr, text.to_vec())),
        }
    }
    true
}

/// Why `--tui` can't have the terminal, if it can't.
pub(crate) fn unusable() -> Option<&'static str> {
    let term = std::env::var("TERM").unwrap_or_default();
    if !io::stderr().is_terminal() || term.is_empty() || term == "dumb" {
        return Some("--tui needs a terminal on standard error");
    }
    None
}

/// What the view needs of the copy for one frame.
pub(crate) struct Frame {
    pub columns: usize,
    pub rows: usize,
    pub elapsed: String,
    pub fraction: f64,
    pub files: (u64, u64),
    pub bytes: (u64, u64),
    pub seen: u64,
    pub scanning: bool,
    pub deleting: Option<u64>,
    /// Bytes and files a second, and bytes on the wire.
    pub speed: f64,
    pub files_speed: f64,
    pub wire_speed: f64,
    pub eta: Option<String>,
    pub errors: Option<String>,
    /// The files in flight, each as a line for a width.
    pub flight: Vec<Line>,
    pub small: u64,
}

/// What a key asks for.
#[derive(Debug, PartialEq, Eq)]
enum Key {
    Pause,
    Slower,
    Faster,
    Unlimited,
    FewerWorkers,
    MoreWorkers,
    Leave,
}

pub(crate) struct Screen {
    title: String,
    /// The average speed of each second so far, the last one last.
    history: VecDeque<f64>,
    second: (u64, u64),
    messages: VecDeque<String>,
    /// The answer to a key, until the time given (nanoseconds).
    note: Option<(String, u64)>,
}

impl Screen {
    /// Take the terminal over. `None` where it can't be: a program in the background may not.
    pub fn open(title: String) -> Option<Screen> {
        let tty = File::open("/dev/tty").ok()?;
        let fd = tty.as_raw_fd();
        // SAFETY: plain calls on an open terminal; `before` is written before it is read.
        let before = unsafe {
            if libc::tcgetpgrp(fd) != libc::getpgrp() {
                return None;
            }
            let mut before = std::mem::zeroed();
            if libc::tcgetattr(fd, &mut before) != 0 {
                return None;
            }
            before
        };
        let mut keys = before;
        // Ctrl-C still stops the copy. Ctrl-Z would leave this screen behind; there is a key to hold.
        keys.c_lflag &= !(libc::ICANON | libc::ECHO);
        keys.c_cc[libc::VSUSP] = 0;
        #[cfg(target_os = "macos")]
        {
            keys.c_cc[libc::VSUSP] = 0xff;
            keys.c_cc[libc::VDSUSP] = 0xff;
        }
        // A read gives what was typed, at once, even if that is nothing.
        keys.c_cc[libc::VMIN] = 0;
        keys.c_cc[libc::VTIME] = 0;
        static AT_EXIT: Once = Once::new();
        // SAFETY: `close_at_exit` is a plain function without arguments.
        AT_EXIT.call_once(|| unsafe {
            libc::atexit(close_at_exit);
        });
        let mut terminal = TERMINAL.lock().unwrap_or_else(|poison| poison.into_inner());
        // SAFETY: `keys` is a copy of what tcgetattr gave.
        if unsafe { libc::tcsetattr(fd, libc::TCSAFLUSH, &keys) } != 0 {
            return None;
        }
        *terminal = Some(Terminal { tty, before, kept: Vec::new(), kept_bytes: 0, left_out: 0 });
        OPEN.store(true, Relaxed);
        let mut stderr = io::stderr().lock();
        let _ = stderr.write_all(b"\x1b[?1049h\x1b[?25l");
        let _ = stderr.flush();
        Some(Screen { title, history: VecDeque::new(), second: (0, 0), messages: VecDeque::new(), note: None })
    }

    /// Lines for the bottom of the view.
    pub fn say(&mut self, text: &[u8]) {
        for line in text.split(|&byte| byte == b'\n').filter(|line| !line.is_empty()) {
            self.messages.push_back(crate::progress::display_name(line, true));
            if self.messages.len() > 100 {
                self.messages.pop_front();
            }
        }
    }

    /// The copy has done `bytes` by `now` (nanoseconds).
    pub fn sample(&mut self, bytes: u64, now: u64) {
        let (then, before) = self.second;
        let passed = now.saturating_sub(then);
        if passed >= 1_000_000_000 {
            self.history.push_back(bytes.saturating_sub(before) as f64 * 1e9 / passed as f64);
            if self.history.len() > HISTORY {
                self.history.pop_front();
            }
            self.second = (now, bytes);
        }
    }

    /// Do what the keys pressed since the last call ask for: whether to leave the view.
    pub fn keys(&mut self, live: &Live, speed: f64, now: u64) -> bool {
        let mut typed = [0; 64];
        let count = {
            let mut terminal = TERMINAL.lock().unwrap_or_else(|poison| poison.into_inner());
            match terminal.as_mut() {
                Some(terminal) => terminal.tty.read(&mut typed).unwrap_or(0),
                None => return true,
            }
        };
        for key in keys(&typed[..count]) {
            let said = match key {
                Key::Leave => return true,
                Key::Pause => {
                    let paused = !live.paused();
                    live.pause(paused).map(|()| if paused { "paused" } else { "going on" }.to_string())
                }
                Key::Slower => live.set_rate(live::slower(live.rate(), speed)).map(limit),
                Key::Faster => live.set_rate(live::faster(live.rate())).map(limit),
                Key::Unlimited => live.set_rate(0).map(limit),
                Key::FewerWorkers | Key::MoreWorkers => {
                    let (all, allowed) = live.workers();
                    let wanted = if key == Key::FewerWorkers { allowed.saturating_sub(1) } else { allowed + 1 };
                    live.allow(if wanted >= all { usize::MAX } else { wanted });
                    let (all, allowed) = live.workers();
                    Ok(format!("{allowed} of {all} workers"))
                }
            };
            let said = said.unwrap_or_else(|why| format!("not possible here: {why}"));
            self.note = Some((said, now + 3_000_000_000));
        }
        false
    }

    pub fn draw(&self, frame: &Frame, live: &Live, theme: &Theme, now: u64) {
        let lines = self.lines(frame, live, theme, now);
        let mut out = String::from("\x1b[?2026h\x1b[H");
        for (i, line) in lines.iter().enumerate() {
            if i > 0 {
                out.push_str("\r\n");
            }
            out.push_str(&line.render(theme, frame.columns.saturating_sub(1).max(1)).0);
            out.push_str("\x1b[K");
        }
        out.push_str("\x1b[J\x1b[?2026l");
        // Held, so that nothing is drawn once the terminal has been given back.
        let terminal = TERMINAL.lock().unwrap_or_else(|poison| poison.into_inner());
        if terminal.is_some() {
            let mut stderr = io::stderr().lock();
            let _ = stderr.write_all(out.as_bytes());
            let _ = stderr.flush();
        }
    }

    /// The whole view, at most `frame.rows` lines: on a low terminal the graph, then the files in
    /// flight, then the messages make way.
    fn lines(&self, frame: &Frame, live: &Live, theme: &Theme, now: u64) -> Vec<Line> {
        let inner = frame.columns.saturating_sub(3).max(1);
        let mut top = Vec::new();
        let mut line = Line::new();
        line.push(Ink::Bold(Role::Accent), " xs  ");
        let room = inner.saturating_sub(7 + frame.elapsed.len());
        line.plain(x_term::text::pad(&theme.fit_left(&self.title, room), room));
        line.push(Ink::Role(Role::Time), format!("  {}", frame.elapsed));
        top.push(line);
        top.push(Line::new());

        let mut line = Line::new();
        line.plain(" ");
        let right = match (&frame.eta, frame.scanning) {
            (_, true) => "  scanning".to_string(),
            (Some(eta), _) => format!("  {eta} left"),
            _ => String::new(),
        };
        line.bar(theme, frame.fraction, inner.saturating_sub(5 + right.len()).max(1));
        line.push(Ink::Role(Role::Accent), format!(" {:>3}%", (frame.fraction.clamp(0.0, 1.0) * 100.0) as u32));
        line.push(Ink::Role(Role::Time), right);
        top.push(line);

        let field = |line: &mut Line, name: &str| {
            line.push(Ink::Dim, format!(" {name:<9}"));
        };
        let mut line = Line::new();
        field(&mut line, "Copied");
        line.push(Ink::Role(Role::Size), format!("{} of {}", fmt_size(frame.bytes.0), fmt_size(frame.bytes.1)));
        line.plain(format!(
            "   {} of {} files   {} checked",
            fmt_num(frame.files.0),
            fmt_num(frame.files.1),
            fmt_num(frame.seen)
        ));
        if let Some(deleted) = frame.deleting {
            line.plain(format!("   deleting: {}", fmt_num(deleted)));
        }
        top.push(line);
        let mut line = Line::new();
        field(&mut line, "Speed");
        line.push(
            Ink::Role(Role::Rate),
            format!("{}/s   {} files/s", fmt_size(frame.speed as u64), fmt_num(frame.files_speed as u64)),
        );
        line.push(Ink::Dim, format!("   {}/s on the wire", fmt_size(frame.wire_speed as u64)));
        top.push(line);
        let mut line = Line::new();
        field(&mut line, "Limit");
        line.plain(limit(live.rate()));
        if live.paused() {
            line.push(Ink::Bold(Role::Warning), "   PAUSED");
        }
        if let Some((note, _)) = self.note.as_ref().filter(|(_, until)| *until > now) {
            line.push(Ink::Role(Role::Accent), format!("   {note}"));
        }
        top.push(line);
        let mut line = Line::new();
        field(&mut line, "Workers");
        let (all, allowed) = live.workers();
        line.plain(format!("{allowed} of {all}  "));
        for doing in live.doing() {
            let (ink, letter) = match doing {
                Doing::Waiting => (Ink::Dim, theme.glyph("·", ".")),
                Doing::Listing => (Ink::Role(Role::Accent), "L"),
                Doing::Reading => (Ink::Role(Role::Rate), "R"),
                Doing::Writing => (Ink::Role(Role::Rate), "W"),
                Doing::Held => (Ink::Dim, "-"),
            };
            line.push(ink, format!(" {letter}"));
        }
        top.push(line);

        let mut keys = Line::new();
        keys.push(Ink::Dim, " space pause   - + rate   0 no limit   [ ] workers   q usual display   ctrl-c stop");
        let mut bottom = Vec::new();
        if let Some(errors) = &frame.errors {
            let mut line = Line::new();
            line.push(Ink::Bold(Role::Error), format!(" {errors}"));
            bottom.push(line);
        }
        bottom.push(keys);

        // What is left between the two, for the messages, the files and the graph, in that order.
        let mut room = frame.rows.saturating_sub(top.len() + bottom.len());
        let titled = |title: &str, lines: Vec<Line>| {
            let mut heading = Line::new();
            heading.push(Ink::Dim, format!(" {title}"));
            [vec![Line::new(), heading], lines].concat()
        };
        let mut messages = Vec::new();
        if !self.messages.is_empty() && room >= 3 {
            let count = self.messages.len().min((room / 3).max(1)).min(room - 2);
            let lines =
                self.messages.iter().skip(self.messages.len() - count).map(|text| Line::new().plain(format!(" {text}")).clone());
            messages = titled("Messages", lines.collect());
            room -= messages.len();
        }
        let most = self.history.iter().rev().take(inner).copied().fold(0.0, f64::max);
        let graph = room >= 3 && self.history.len() >= 2 && most > 0.0;
        // Many files on their way leave the graph its room where there is enough for both.
        let kept = if graph && room >= 14 { 6 } else { 0 };
        let mut flight = Vec::new();
        if room >= 3 {
            let mut lines: Vec<Line> = frame.flight.iter().take(room - 2 - kept).cloned().collect();
            if frame.small > 0 && lines.len() < room - 2 - kept {
                lines.push(Line::new().plain(format!("  small files  {}", fmt_num(frame.small))).clone());
            }
            if !lines.is_empty() {
                flight = titled("Files on their way", lines);
                room -= flight.len();
            }
        }
        if room >= 3 && graph {
            let height = (room - 2).min(4);
            top.extend(titled(
                &format!("Speed, each second; the most here is {}/s", fmt_size(most as u64)),
                self.graph(inner, height, most, theme),
            ));
            room -= height + 2;
        }
        top.extend(flight);
        top.extend((0..room).map(|_| Line::new()));
        top.extend(messages);
        top.extend(bottom);
        top.truncate(frame.rows.max(1));
        top
    }

    /// The last `width` seconds as columns, `height` rows high.
    fn graph(&self, width: usize, height: usize, most: f64, theme: &Theme) -> Vec<Line> {
        const PARTS: [&str; 9] = [" ", "▁", "▂", "▃", "▄", "▅", "▆", "▇", "█"];
        const ASCII: [&str; 9] = [" ", " ", ".", ".", ":", ":", "|", "|", "#"];
        let parts = if theme.unicode { PARTS } else { ASCII };
        let shown: Vec<f64> = self.history.iter().skip(self.history.len().saturating_sub(width)).copied().collect();
        (0..height)
            .rev()
            .map(|row| {
                let text: String = shown
                    .iter()
                    .map(|&speed| {
                        let eighths = if most > 0.0 { (speed / most * (height * 8) as f64).ceil() as usize } else { 0 };
                        parts[eighths.saturating_sub(row * 8).min(8)]
                    })
                    .collect();
                let mut line = Line::new();
                line.plain(" ").push(Ink::Role(Role::Rate), text);
                line
            })
            .collect()
    }
}

fn limit(rate: u64) -> String {
    if rate == 0 {
        "no limit".into()
    } else {
        format!("{}/s", fmt_size(rate))
    }
}

/// The keys in what was typed. Others, and what an unknown escape sequence is made of, mean nothing.
fn keys(typed: &[u8]) -> Vec<Key> {
    let mut found = Vec::new();
    let mut at = 0;
    while at < typed.len() {
        let rest = &typed[at..];
        if let [0x1b, b'[' | b'O', ..] = rest {
            let end = rest[2..].iter().position(|byte| (0x40..=0x7e).contains(byte)).map_or(rest.len(), |i| i + 3);
            match rest[2..end] {
                [b'A'] => found.push(Key::Faster),
                [b'B'] => found.push(Key::Slower),
                _ => {}
            }
            at += end;
            continue;
        }
        found.extend(match rest[0] {
            b' ' | b'p' => Some(Key::Pause),
            b'-' => Some(Key::Slower),
            b'+' | b'=' => Some(Key::Faster),
            b'0' => Some(Key::Unlimited),
            b'[' => Some(Key::FewerWorkers),
            b']' => Some(Key::MoreWorkers),
            b'q' => Some(Key::Leave),
            _ => None,
        });
        at += 1;
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    fn screen() -> Screen {
        Screen {
            title: "photos/ → nas:photos/".into(),
            history: VecDeque::new(),
            second: (0, 0),
            messages: VecDeque::new(),
            note: None,
        }
    }

    fn frame(columns: usize, rows: usize) -> Frame {
        Frame {
            columns,
            rows,
            elapsed: "1:23".into(),
            fraction: 0.5,
            files: (10, 20),
            bytes: (1 << 20, 2 << 20),
            seen: 30,
            scanning: false,
            deleting: None,
            speed: 1e6,
            files_speed: 7.0,
            wire_speed: 5e5,
            eta: Some("0:10".into()),
            errors: None,
            flight: (0..40).map(|i| Line::new().plain(format!("  file {i}")).clone()).collect(),
            small: 5,
        }
    }

    #[test]
    fn keys_are_read_and_unknown_ones_are_not() {
        assert_eq!(
            keys(b" -+0[]q"),
            [Key::Pause, Key::Slower, Key::Faster, Key::Unlimited, Key::FewerWorkers, Key::MoreWorkers, Key::Leave]
        );
        assert_eq!(keys(b"\x1b[A\x1bOB\x1b[15~\x1b[1;5Cxyz"), [Key::Faster, Key::Slower]);
        assert_eq!(keys(b"\x1b["), []);
        assert_eq!(keys(b"\x1b"), []);
    }

    #[test]
    fn the_view_fits_every_terminal() {
        let mut screen = screen();
        let live = Live::new();
        live.set_workers(64);
        for second in 0..700u64 {
            screen.sample(second * 1000, second * 1_000_000_001);
        }
        assert_eq!(screen.history.len(), HISTORY);
        for n in 0..120 {
            screen.say(format!("xs: line {n}\n").as_bytes());
        }
        for theme in [Theme::plain(true), Theme::plain(false)] {
            for rows in 1..60 {
                for columns in [1, 2, 10, 40, 80, 300] {
                    let lines = screen.lines(&frame(columns, rows), &live, &theme, 0);
                    assert!(lines.len() <= rows, "{} lines in {rows} rows", lines.len());
                    for line in &lines {
                        let (_, used) = line.render(&theme, columns.saturating_sub(1).max(1));
                        assert!(used <= columns, "{used} columns of {columns}");
                    }
                }
            }
        }
        let text: Vec<String> = screen.lines(&frame(100, 40), &live, &Theme::plain(true), 0).iter().map(Line::text).collect();
        assert_eq!(text.len(), 40);
        let text = text.join("\n");
        for part in [
            "photos/ → nas:photos/",
            "1:23",
            " 50%",
            "0:10 left",
            "10 of 20 files",
            "no limit",
            "64 of 64",
            "file 0",
            "line 119",
            "space pause",
            "█",
        ] {
            assert!(text.contains(part), "{part} in\n{text}");
        }
    }

    #[test]
    fn controls_in_a_message_do_not_reach_the_terminal() {
        let mut screen = screen();
        screen.say(b"a \x1b[2J name\n");
        assert!(!screen.messages[0].contains('\x1b'));
    }
}
