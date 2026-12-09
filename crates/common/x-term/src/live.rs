//! Rows redrawn in place on a terminal: the live region under a tool's output.
//!
//! Each frame goes out in one write inside a synchronized update (`?2026`), so a terminal that
//! supports it never shows half a frame: the cursor returns to the region's first row, the
//! screen is erased from there down, and the rows are written again. The last row ends without
//! a newline, so the region never scrolls a blank line in. Text printed with
//! [`Live::print_above`] erases the region first; the next frame draws it again below.
//!
//! The cursor is hidden while the region is up. [`Live::finish`] and dropping a `Live` show it
//! again; a tool that exits from a signal handler calls [`restore_cursor`].

use std::io::{self, Write};
use std::sync::atomic::{AtomicBool, Ordering};

use crate::line::Line;
use crate::text::width;
use crate::theme::Theme;

static CURSOR_HIDDEN: AtomicBool = AtomicBool::new(false);

/// Shows the cursor again if a live region hid it: for exits that skip [`Live::finish`], such
/// as a signal handler's.
pub fn restore_cursor() {
    if CURSOR_HIDDEN.swap(false, Ordering::Relaxed) {
        let mut stderr = io::stderr().lock();
        let _ = stderr.write_all(b"\x1b[?25h\n");
        let _ = stderr.flush();
    }
}

/// Whether a live region has hidden the cursor. An atomic load, so a signal handler may ask
/// before it writes `\x1b[?25h` itself.
pub fn cursor_hidden() -> bool {
    CURSOR_HIDDEN.load(Ordering::Relaxed)
}

/// Columns and rows of the terminal on standard error, or 80 by 24.
pub fn terminal_size() -> (usize, usize) {
    terminal_size::terminal_size_of(io::stderr())
        .map(|(terminal_size::Width(w), terminal_size::Height(h))| (usize::from(w), usize::from(h)))
        .filter(|&(w, h)| w > 0 && h > 0)
        .unwrap_or((80, 24))
}

/// The live region.
pub struct Live<W: Write = io::Stderr> {
    out: W,
    theme: Theme,
    /// A fixed size, for tests; else the terminal's.
    size: Option<(usize, usize)>,
    /// The width of each row now on screen.
    drawn: Vec<usize>,
    cursor_hidden: bool,
}

impl Live<io::Stderr> {
    /// A region on standard error.
    pub fn stderr(theme: Theme) -> Live<io::Stderr> {
        Live::new(io::stderr(), theme, None)
    }
}

impl<W: Write> Live<W> {
    /// A region written to `out`, `size` columns and rows or the terminal's.
    pub fn new(out: W, theme: Theme, size: Option<(usize, usize)>) -> Live<W> {
        Live {
            out,
            theme,
            size,
            drawn: Vec::new(),
            cursor_hidden: false,
        }
    }

    pub fn theme(&self) -> &Theme {
        &self.theme
    }

    /// Columns and rows to draw in.
    pub fn size(&self) -> (usize, usize) {
        self.size.unwrap_or_else(terminal_size)
    }

    /// Columns a row may take: one less than the terminal's, so a full row never wraps.
    pub fn columns(&self) -> usize {
        self.size().0.saturating_sub(1).max(1)
    }

    /// Whether rows are on screen.
    pub fn is_drawn(&self) -> bool {
        !self.drawn.is_empty()
    }

    /// The escape codes that take the cursor back to the region's top and clear it.
    fn erase(&mut self, out: &mut String) {
        if self.drawn.is_empty() {
            return;
        }
        let (columns, rows) = self.size();
        let used: usize = self
            .drawn
            .iter()
            .map(|&w| w.div_ceil(columns.max(1)).max(1))
            .sum();
        let used = used.min(rows.saturating_sub(1).max(1));
        out.push('\r');
        if used > 1 {
            out.push_str(&format!("\x1b[{}A", used - 1));
        }
        out.push_str("\x1b[J");
        self.drawn.clear();
    }

    /// Draws `rows` in place of the last frame. Rows past the terminal's height, less one, are
    /// left out from the top, so the most important row goes last.
    pub fn draw(&mut self, rows: &[Line]) -> io::Result<()> {
        let mut out = String::from("\x1b[?2026h");
        if !self.cursor_hidden {
            out.push_str("\x1b[?25l");
            self.cursor_hidden = true;
            CURSOR_HIDDEN.store(true, Ordering::Relaxed);
        }
        self.erase(&mut out);
        let columns = self.columns();
        let room = self.size().1.saturating_sub(1).max(1);
        let rows = &rows[rows.len().saturating_sub(room)..];
        for (i, row) in rows.iter().enumerate() {
            let (text, used) = row.render(&self.theme, columns);
            out.push_str(&text);
            if i + 1 < rows.len() {
                out.push('\n');
            }
            self.drawn.push(used);
        }
        out.push_str("\x1b[?2026l");
        self.out.write_all(out.as_bytes())?;
        self.out.flush()
    }

    /// Draws rows already rendered as text (each one row, colour codes allowed).
    pub fn draw_text(&mut self, rows: &[String]) -> io::Result<()> {
        let mut out = String::from("\x1b[?2026h");
        if !self.cursor_hidden {
            out.push_str("\x1b[?25l");
            self.cursor_hidden = true;
            CURSOR_HIDDEN.store(true, Ordering::Relaxed);
        }
        self.erase(&mut out);
        for (i, row) in rows.iter().enumerate() {
            out.push_str(row);
            if i + 1 < rows.len() {
                out.push('\n');
            }
            self.drawn.push(width(row));
        }
        out.push_str("\x1b[?2026l");
        self.out.write_all(out.as_bytes())?;
        self.out.flush()
    }

    /// Erases the region, so that other output can follow; the next frame draws it again.
    pub fn clear(&mut self) -> io::Result<()> {
        let mut out = String::new();
        self.erase(&mut out);
        if out.is_empty() {
            return Ok(());
        }
        self.out.write_all(out.as_bytes())?;
        self.out.flush()
    }

    /// Writes `text` (whole lines) above the region.
    pub fn print_above(&mut self, text: &str) -> io::Result<()> {
        let mut out = String::new();
        self.erase(&mut out);
        out.push_str(text);
        if !text.is_empty() && !text.ends_with('\n') {
            out.push('\n');
        }
        self.out.write_all(out.as_bytes())?;
        self.out.flush()
    }

    /// Erases the region, shows the cursor and writes `summary` (whole lines) in its place.
    pub fn finish(&mut self, summary: &str) -> io::Result<()> {
        let mut out = String::new();
        self.erase(&mut out);
        if self.cursor_hidden {
            out.push_str("\x1b[?25h");
            self.cursor_hidden = false;
            CURSOR_HIDDEN.store(false, Ordering::Relaxed);
        }
        out.push_str(summary);
        if !summary.is_empty() && !summary.ends_with('\n') {
            out.push('\n');
        }
        self.out.write_all(out.as_bytes())?;
        self.out.flush()
    }

    /// The writer, for tests.
    pub fn get_ref(&self) -> &W {
        &self.out
    }
}

impl<W: Write> Drop for Live<W> {
    fn drop(&mut self) {
        if self.cursor_hidden || self.is_drawn() {
            let _ = self.finish("");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::Role;

    fn line(text: &str) -> Line {
        let mut line = Line::new();
        line.plain(text);
        line
    }

    #[test]
    fn frames_replace_each_other_in_one_synchronized_write() {
        let mut live = Live::new(Vec::new(), Theme::plain(true), Some((20, 10)));
        live.draw(&[line("one"), line("two")]).unwrap();
        live.draw(&[line("three")]).unwrap();
        live.print_above("log line").unwrap();
        live.draw(&[line("abcdefghijklmnopqrstuvwxyz")]).unwrap();
        live.finish("done").unwrap();
        let out = String::from_utf8(live.get_ref().clone()).unwrap();
        assert_eq!(
            out,
            concat!(
                "\x1b[?2026h\x1b[?25lone\ntwo\x1b[?2026l",
                "\x1b[?2026h\r\x1b[1A\x1b[Jthree\x1b[?2026l",
                "\r\x1b[Jlog line\n",
                "\x1b[?2026habcdefghijklmnopqrs\x1b[?2026l",
                "\r\x1b[J\x1b[?25hdone\n",
            )
        );
    }

    #[test]
    fn rows_past_the_screen_drop_from_the_top_and_wrapped_rows_count() {
        let mut live = Live::new(Vec::new(), Theme::plain(true), Some((10, 3)));
        live.draw(&[line("a"), line("b"), line("c"), line("d")])
            .unwrap();
        live.draw_text(&["x".repeat(25)]).unwrap();
        live.clear().unwrap();
        let out = String::from_utf8(live.get_ref().clone()).unwrap();
        assert!(
            out.starts_with("\x1b[?2026h\x1b[?25lc\nd\x1b[?2026l\x1b[?2026h\r\x1b[1A\x1b[J"),
            "{out:?}"
        );
        // 25 columns on a 10-column screen take 3 rows, but the region never climbs past 2.
        assert!(out.ends_with("\x1b[?2026l\r\x1b[1A\x1b[J"), "{out:?}");
        let mut bar = Line::new();
        bar.bar(&Theme::plain(true), 0.5, 4)
            .push(Role::Size, " 1 B");
        assert_eq!(bar.text(), "━━── 1 B");
    }
}
