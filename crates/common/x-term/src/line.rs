//! A row of the display as coloured runs, measured and cut by its text alone.

use std::time::Duration;

use crate::text::width;
use crate::theme::{Role, Theme};

/// How a run of text is drawn.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Ink {
    /// The terminal's own colour.
    Plain,
    /// Faint (SGR 2): less than [`Role::Muted`], for asides.
    Dim,
    /// A role's colour.
    Role(Role),
    /// A role's colour, bold.
    Bold(Role),
    /// A step from one role's colour to another's: 0 is `from`, 1 is `to`. The pulse uses it.
    Blend(Role, Role, f32),
}

impl From<Role> for Ink {
    fn from(role: Role) -> Ink {
        Ink::Role(role)
    }
}

impl Ink {
    /// The SGR parameters for this ink in `theme` (`None` for none).
    pub fn sgr(self, theme: &Theme) -> Option<String> {
        if !theme.colored() {
            return None;
        }
        match self {
            Ink::Plain => None,
            Ink::Dim => Some("2".into()),
            Ink::Role(role) => theme.sgr(role, false),
            Ink::Bold(role) => theme.sgr(role, true),
            Ink::Blend(from, to, amount) => {
                theme.sgr_rgb(theme.color(from).blend(theme.color(to), amount), false)
            }
        }
    }
}

/// A row as coloured runs.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Line(pub Vec<(Ink, String)>);

impl Line {
    pub fn new() -> Line {
        Line::default()
    }

    /// Appends `text` in `ink`, joining it to the last run when the ink is the same.
    pub fn push(&mut self, ink: impl Into<Ink>, text: impl Into<String>) -> &mut Line {
        let (ink, text) = (ink.into(), text.into());
        if text.is_empty() {
            return self;
        }
        match self.0.last_mut() {
            Some((last, run)) if *last == ink => run.push_str(&text),
            _ => self.0.push((ink, text)),
        }
        self
    }

    /// Appends text in the terminal's colour.
    pub fn plain(&mut self, text: impl Into<String>) -> &mut Line {
        self.push(Ink::Plain, text)
    }

    /// Appends the runs of `other`.
    pub fn extend(&mut self, other: Line) -> &mut Line {
        for (ink, text) in other.0 {
            self.push(ink, text);
        }
        self
    }

    /// Columns the row takes.
    pub fn width(&self) -> usize {
        self.0.iter().map(|(_, text)| width(text)).sum()
    }

    /// The row's text without colour.
    pub fn text(&self) -> String {
        self.0.iter().map(|(_, text)| text.as_str()).collect()
    }

    /// The row in `theme`, cut to `columns`, and the columns it takes.
    pub fn render(&self, theme: &Theme, columns: usize) -> (String, usize) {
        let mut out = String::new();
        let mut used = 0;
        for (ink, text) in &self.0 {
            let room = columns.saturating_sub(used);
            let text = if width(text) > room {
                crate::text::clip(text, room)
            } else {
                text.clone()
            };
            if text.is_empty() {
                break;
            }
            used += width(&text);
            match ink.sgr(theme) {
                Some(sgr) => out.push_str(&format!("\x1b[{sgr}m{text}\x1b[0m")),
                None => out.push_str(&text),
            }
            if used >= columns {
                break;
            }
        }
        (out, used)
    }

    /// Appends a bar `columns` wide, `fraction` filled: [`Role::Bar`] while below 1,
    /// [`Role::Done`] once full, on the grey track ([`Theme::bar`]).
    pub fn bar(&mut self, theme: &Theme, fraction: f64, columns: usize) -> &mut Line {
        let fill = if fraction >= 1.0 {
            Role::Done
        } else {
            Role::Bar
        };
        self.bar_in(theme, fraction, columns, fill)
    }

    /// [`Line::bar`] with the filled part in `fill`.
    pub fn bar_in(
        &mut self,
        theme: &Theme,
        fraction: f64,
        columns: usize,
        fill: Role,
    ) -> &mut Line {
        let (done, track) = theme.bar_parts(fraction, columns);
        self.push(fill, done);
        self.push(Role::Track, track)
    }

    /// While a total is unknown: a pulse that runs along the track, a cosine fade 20 cells long
    /// moving 15 cells a second (rich's). Without colour, the plain track.
    pub fn pulse(&mut self, theme: &Theme, columns: usize, elapsed: Duration) -> &mut Line {
        const SIZE: usize = 20;
        let track = theme.glyph("━", "-");
        if !theme.colored() || !theme.unicode {
            return self.push(Role::Track, theme.glyph("─", "-").repeat(columns));
        }
        let offset = (elapsed.as_secs_f64() * 15.0) as usize % SIZE;
        for i in 0..columns {
            let position = ((i + SIZE - offset) % SIZE) as f32 / SIZE as f32;
            let amount = 0.5 - (position * std::f32::consts::TAU).cos() / 2.0;
            // Quantized, so neighbouring cells share a run and the frame stays small.
            self.push(
                Ink::Blend(Role::Track, Role::Bar, (amount * 8.0).round() / 8.0),
                track,
            );
        }
        self
    }
}

/// Fields joined by `separator`, dropping from the end those that do not fit in `columns`.
/// Returns the row and how many fields it kept.
pub fn fields(fields: &[(Ink, String)], separator: &str, columns: usize) -> (Line, usize) {
    let mut line = Line::new();
    let mut kept = 0;
    for (i, (ink, text)) in fields.iter().enumerate() {
        let gap = if i == 0 { 0 } else { width(separator) };
        if line.width() + gap + width(text) > columns {
            break;
        }
        if i > 0 {
            let ink = if separator.trim().is_empty() {
                Ink::Plain
            } else {
                Ink::Role(Role::Muted)
            };
            line.push(ink, separator);
        }
        line.push(*ink, text.as_str());
        kept += 1;
    }
    (line, kept)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::color::Depth;
    use crate::theme::Palette;

    #[test]
    fn runs_join_and_render_cut_to_the_columns() {
        let theme = Theme::plain(true);
        let mut line = Line::new();
        line.plain("ab").plain("cd").push(Role::Size, "12 B");
        assert_eq!(line.0.len(), 2);
        assert_eq!(line.width(), 8);
        assert_eq!(line.render(&theme, 6), ("abcd12".to_owned(), 6));
        let colored = Theme::new(Depth::Ansi256, true, Palette::Dark);
        let (text, used) = line.render(&colored, 80);
        assert_eq!(used, 8);
        assert!(text.ends_with("\x1b[38;5;78m12 B\x1b[0m"), "{text:?}");
    }

    #[test]
    fn bars_turn_green_when_full_and_pulse_while_unknown() {
        let theme = Theme::new(Depth::TrueColor, true, Palette::Dark);
        let mut line = Line::new();
        line.bar(&theme, 0.5, 4);
        assert_eq!(
            line.0,
            vec![
                (Ink::Role(Role::Bar), "━━".into()),
                (Ink::Role(Role::Track), "──".into())
            ]
        );
        let mut full = Line::new();
        full.bar(&theme, 1.0, 3);
        assert_eq!(full.0, vec![(Ink::Role(Role::Done), "━━━".into())]);
        let mut pulse = Line::new();
        pulse.pulse(&theme, 20, Duration::ZERO);
        assert_eq!(pulse.width(), 20);
        assert!(pulse.0.len() > 2);
        let mut plain = Line::new();
        plain.pulse(&Theme::plain(true), 5, Duration::ZERO);
        assert_eq!(plain.text(), "─────");
    }

    #[test]
    fn fields_drop_from_the_end() {
        let items = [
            (Ink::Plain, "50%".to_owned()),
            (Ink::Role(Role::Size), "1.0/2.0 MiB".into()),
            (Ink::Role(Role::Rate), "3.0 MiB/s".into()),
        ];
        let (line, kept) = fields(&items, " · ", 18);
        assert_eq!((line.text(), kept), ("50% · 1.0/2.0 MiB".into(), 2));
        let (line, kept) = fields(&items, " · ", 80);
        assert_eq!(
            (line.text(), kept),
            ("50% · 1.0/2.0 MiB · 3.0 MiB/s".into(), 3)
        );
    }
}
