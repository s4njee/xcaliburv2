//! What is on the screen, as rows of text in one style each, for the panel to draw.

use alacritty_terminal::event::EventListener;
use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::term::cell::{Cell, Flags};
use alacritty_terminal::term::color::Colors;
use alacritty_terminal::term::{Term, TermMode, point_to_viewport};
use alacritty_terminal::vte::ansi::{Color as Ansi, CursorShape as Shape, NamedColor};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Color {
    #[default]
    Text,
    Background,
    /// One of the 16 a theme picks.
    Theme(u8),
    Rgb(u8, u8, u8),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Style {
    pub text: Color,
    pub background: Color,
    pub bold: bool,
    pub italic: bool,
    pub dim: bool,
    pub underline: bool,
    pub strikeout: bool,
    pub selected: bool,
}

impl Default for Style {
    fn default() -> Self {
        Self {
            text: Color::Text,
            background: Color::Background,
            bold: false,
            italic: false,
            dim: false,
            underline: false,
            strikeout: false,
            selected: false,
        }
    }
}

/// Text in one style, `cells` wide. Wide characters are runs of their own, as are characters
/// with marks on them, so that each is drawn from its own cell.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Run {
    pub column: usize,
    pub cells: usize,
    pub text: String,
    pub style: Style,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Row {
    pub runs: Vec<Run>,
}

impl Row {
    pub fn text(&self) -> String {
        self.runs.iter().map(|run| run.text.as_str()).collect()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CursorShape {
    Block,
    Underline,
    Beam,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cursor {
    pub column: usize,
    pub row: usize,
    /// 2 on a wide character.
    pub cells: usize,
    pub shape: CursorShape,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Screen {
    pub columns: usize,
    pub rows: Vec<Row>,
    /// None while a program hides it or it is out of view.
    pub cursor: Option<Cursor>,
    /// A program handles the mouse itself.
    pub mouse: bool,
}

pub(crate) fn read<T: EventListener>(term: &Term<T>) -> Screen {
    let content = term.renderable_content();
    let mut rows = vec![Row::default(); term.screen_lines()];
    for cell in content.display_iter {
        let Some(at) = point_to_viewport(content.display_offset, cell.point) else {
            continue;
        };
        let skip = Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER;
        if at.line >= rows.len() || cell.flags.intersects(skip) {
            continue;
        }
        let selected = (content.selection).is_some_and(|range| range.contains(cell.point));
        let style = style(cell.cell, content.colors, selected);
        let wide = cell.flags.contains(Flags::WIDE_CHAR);
        let marks = cell.zerowidth().unwrap_or_default();
        let shown = if cell.flags.contains(Flags::HIDDEN) || cell.c.is_control() {
            ' '
        } else {
            cell.c
        };
        let alone = wide || !marks.is_empty() || !shown.is_ascii();
        let runs = &mut rows[at.line].runs;
        let column = at.column.0;
        match runs.last_mut() {
            Some(run)
                if !alone
                    && run.style == style
                    && run.text.is_ascii()
                    && run.column + run.cells == column =>
            {
                run.text.push(shown);
                run.cells += 1;
            }
            _ => runs.push(Run {
                column,
                cells: 1 + usize::from(wide),
                text: std::iter::once(shown)
                    .chain(marks.iter().copied())
                    .collect(),
                style,
            }),
        }
    }
    let cursor = point_to_viewport(content.display_offset, content.cursor.point)
        .filter(|at| at.line < rows.len())
        .and_then(|at| {
            let shape = match content.cursor.shape {
                Shape::Hidden => return None,
                Shape::Underline => CursorShape::Underline,
                Shape::Beam => CursorShape::Beam,
                Shape::Block | Shape::HollowBlock => CursorShape::Block,
            };
            let cell = &term.grid()[content.cursor.point];
            Some(Cursor {
                column: at.column.0,
                row: at.line,
                cells: 1 + usize::from(cell.flags.contains(Flags::WIDE_CHAR)),
                shape,
            })
        });
    Screen {
        columns: term.columns(),
        rows,
        cursor,
        mouse: content.mode.intersects(TermMode::MOUSE_MODE),
    }
}

fn style(cell: &Cell, colors: &Colors, selected: bool) -> Style {
    let flags = cell.flags;
    let bold = flags.contains(Flags::BOLD);
    let mut text = color(cell.fg, colors);
    // Bold text in one of the first eight colours is drawn in its bright one, as xterm does.
    if let (true, Color::Theme(n @ 0..8)) = (bold, text) {
        text = Color::Theme(n + 8);
    }
    let mut background = color(cell.bg, colors);
    if flags.contains(Flags::INVERSE) {
        std::mem::swap(&mut text, &mut background);
    }
    Style {
        text,
        background,
        bold,
        italic: flags.contains(Flags::ITALIC),
        dim: flags.contains(Flags::DIM),
        underline: flags.intersects(Flags::ALL_UNDERLINES),
        strikeout: flags.contains(Flags::STRIKEOUT),
        selected,
    }
}

fn color(color: Ansi, colors: &Colors) -> Color {
    let index = match color {
        Ansi::Spec(rgb) => return Color::Rgb(rgb.r, rgb.g, rgb.b),
        Ansi::Indexed(index) => usize::from(index),
        Ansi::Named(name) => name as usize,
    };
    // A program may have set it.
    if let Some(rgb) = colors[index] {
        return Color::Rgb(rgb.r, rgb.g, rgb.b);
    }
    const DIM: usize = NamedColor::DimBlack as usize;
    match index {
        0..16 => Color::Theme(index as u8),
        16..256 => {
            let (r, g, b) = indexed(index as u8);
            Color::Rgb(r, g, b)
        }
        _ if index == NamedColor::Background as usize => Color::Background,
        _ if (DIM..DIM + 8).contains(&index) => Color::Theme((index - DIM) as u8),
        _ => Color::Text,
    }
}

/// xterm's colour cube and greys, 16 to 255.
pub(crate) fn indexed(index: u8) -> (u8, u8, u8) {
    if index >= 232 {
        let grey = 8 + 10 * (index - 232);
        return (grey, grey, grey);
    }
    let index = index.saturating_sub(16);
    let level = |n: u8| if n == 0 { 0 } else { 55 + 40 * n };
    (level(index / 36), level(index / 6 % 6), level(index % 6))
}

#[cfg(test)]
mod tests {
    use super::*;
    use alacritty_terminal::event::VoidListener;
    use alacritty_terminal::term::Config;
    use alacritty_terminal::term::test::TermSize;
    use alacritty_terminal::vte::ansi::Processor;

    fn after(bytes: &str) -> Screen {
        let mut term = Term::new(Config::default(), &TermSize::new(20, 3), VoidListener);
        let mut parser: Processor = Processor::new();
        parser.advance(&mut term, bytes.as_bytes());
        read(&term)
    }

    #[test]
    fn rows_are_runs_of_one_style() {
        let screen = after("ab\x1b[1;31mcd\x1b[0;7me\x1b[0m\x1b[38;5;196mf\r\n\u{65e5}x");
        let runs = &screen.rows[0].runs;
        let texts: Vec<_> = runs.iter().map(|run| run.text.trim_end()).collect();
        assert_eq!(texts, ["ab", "cd", "e", "f", ""]);
        assert_eq!(runs[1].style.text, Color::Theme(9));
        assert!(runs[1].style.bold);
        assert_eq!(runs[2].style.background, Color::Text);
        assert_eq!(runs[2].style.text, Color::Background);
        assert_eq!(runs[3].style.text, Color::Rgb(255, 0, 0));
        // A wide character takes two cells, and what is after it starts past them.
        let runs = &screen.rows[1].runs;
        assert_eq!((runs[0].cells, runs[1].column), (2, 2));
        let cursor = screen.cursor.unwrap();
        assert_eq!((cursor.column, cursor.row), (3, 1));
        assert!(after("\x1b[?25l").cursor.is_none());
    }

    #[test]
    fn the_256_colours_are_xterms() {
        assert_eq!(indexed(16), (0, 0, 0));
        assert_eq!(indexed(231), (255, 255, 255));
        assert_eq!(indexed(232), (8, 8, 8));
        assert_eq!(indexed(255), (238, 238, 238));
    }
}
