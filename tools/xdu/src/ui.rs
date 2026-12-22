//! Drawing the browser.

use std::time::{SystemTime, UNIX_EPOCH};

use ratatui::Frame;
use ratatui::layout::{Constraint, Flex, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::symbols;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Clear, Padding, Paragraph, Wrap};
use x_term::color::{Depth, Rgb, nearest_256, nearest_basic};
use x_term::{Role, Theme, fmt, text};
use xx_du::{Kind, SizeMode, flags};

use crate::app::{App, Dialog};
use crate::map::Map;
use crate::view::{Row, Sort};

const KEYS: &[(&str, &str)] = &[
    ("↑ ↓  j k", "move; PgUp, PgDn, Home and End jump"),
    ("↵ →  l", "open the folder"),
    ("←  h", "back to the folder above"),
    ("t", "treemap, or the list"),
    (
        "s n C M",
        "sort by size, name, items, newest; again reverses",
    ),
    ("a", "space on disk, or file lengths"),
    ("e", "hide or show hidden items"),
    ("i", "about the selected item"),
    ("!", "what could not be read"),
    ("r", "scan this folder again"),
    ("d", "move to the Trash"),
    ("u", "put back what d moved"),
    ("D", "delete for good, after a question"),
    ("q", "leave"),
];

/// The lines for the list on a terminal this high: all but the title, the status and the keys.
pub fn list_height(height: u16) -> u16 {
    height.saturating_sub(3)
}

/// What a folder's flags mean, if it was not simply read.
pub fn note(flag: u16) -> Option<&'static str> {
    Some(match flag {
        f if f & flags::OTHER_FS != 0 => "another filesystem, not scanned (open it and press r)",
        f if f & flags::KERNEL_FS != 0 => "a kernel filesystem: it uses no space",
        f if f & flags::EXCLUDED != 0 => "excluded from the scan",
        f if f & flags::STALLED != 0 => "its disk did not answer, so it was skipped",
        f if f & flags::READ_ERROR != 0 => "could not be read (! says why)",
        f if f & flags::CHANGED != 0 => "replaced while the scan ran; press r",
        f if f & flags::INCOMPLETE != 0 => "not scanned completely",
        _ => return None,
    })
}

/// ncdu's marks before a row.
fn mark(row: &Row, scanning: bool) -> &'static str {
    match row.flags {
        f if f & (flags::READ_ERROR | flags::STALLED | flags::INCOMPLETE | flags::CHANGED) != 0 => {
            "!"
        }
        f if f & flags::EXCLUDED != 0 => "<",
        f if f & flags::OTHER_FS != 0 => ">",
        f if f & flags::KERNEL_FS != 0 => "^",
        f if f & flags::HARDLINK != 0 => "H",
        _ if matches!(row.kind, Kind::Symlink | Kind::Other) => "@",
        _ if row.is_dir && row.items == 0 && !scanning => "e",
        _ => " ",
    }
}

pub fn date(time: SystemTime) -> String {
    let seconds = time
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs() as i64);
    jiff::Timestamp::from_second(seconds).map_or_else(
        |_| "unknown".into(),
        |time| {
            time.to_zoned(jiff::tz::TimeZone::system())
                .strftime("%Y-%m-%d %H:%M")
                .to_string()
        },
    )
}

fn separator(theme: &Theme) -> &'static str {
    theme.glyph(" · ", " | ")
}

fn color(theme: &Theme, rgb: Rgb) -> Color {
    match theme.depth {
        Depth::None => Color::Reset,
        Depth::TrueColor => Color::Rgb(rgb.0, rgb.1, rgb.2),
        Depth::Ansi256 => Color::Indexed(nearest_256(rgb)),
        // An SGR code: 30 to 37, 90 to 97, or 39 for the terminal's own.
        Depth::Basic => match nearest_basic(rgb) {
            code @ 30..=37 => Color::Indexed(code - 30),
            code @ 90..=97 => Color::Indexed(code - 82),
            _ => Color::Reset,
        },
    }
}

fn style(theme: &Theme, role: Role) -> Style {
    let mut style = Style::new();
    if role.is_bold() {
        style = style.add_modifier(Modifier::BOLD);
    }
    match role {
        Role::Strong => style,
        _ => style.fg(color(theme, theme.color(role))),
    }
}

pub fn draw(frame: &mut Frame, app: &App) {
    let [title, body, status, keys] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Fill(1),
        Constraint::Length(1),
        Constraint::Length(1),
    ])
    .areas(frame.area());
    draw_title(frame, app, title);
    match &app.page.map {
        Some(map) if app.treemap => draw_map(frame, app, map, body),
        _ => draw_list(frame, app, body),
    }
    draw_status(frame, app, status);
    draw_keys(frame, app, keys);
    if let Some(dialog) = &app.dialog {
        draw_dialog(frame, app, dialog, body);
    }
}

fn draw_title(frame: &mut Frame, app: &App, area: Rect) {
    let theme = &app.settings.theme;
    let page = &app.page;
    let what = match app.view.mode {
        SizeMode::Allocated => "on disk",
        SizeMode::Apparent => "in length",
    };
    let totals = format!(
        "{} {what}{}{} ",
        fmt::size(page.size),
        separator(theme),
        fmt::counted(page.items, "item", "items")
    );
    let room = usize::from(area.width).saturating_sub(text::width(&totals) + 7);
    let path = theme.fit_left(&format!("{}{}", app.settings.host, page.path), room);
    let gap = usize::from(area.width).saturating_sub(text::width(&path) + text::width(&totals) + 5);
    let line = Line::from(vec![
        Span::styled(" xdu ", style(theme, Role::Accent)),
        Span::styled(path, Style::new().add_modifier(Modifier::BOLD)),
        Span::raw(" ".repeat(gap)),
        Span::styled(totals, style(theme, Role::Size)),
    ]);
    frame.render_widget(line, area);
}

fn draw_list(frame: &mut Frame, app: &App, area: Rect) {
    let theme = &app.settings.theme;
    let page = &app.page;
    if page.rows.is_empty() {
        let text = match note(page.flags) {
            Some(note) => note.to_owned(),
            None if app.scanning() => "Nothing found here yet".into(),
            None if page.left_out > 0 => "Only hidden items here; e shows them".into(),
            None => "Empty".into(),
        };
        let line = Line::styled(format!("   {text}"), style(theme, Role::Muted));
        frame.render_widget(line, area);
        return;
    }
    // The columns that fit, the least useful dropped first.
    let width = usize::from(area.width);
    let bar = if width >= 72 { 16 } else { 0 };
    let items = width >= 56;
    let percent = width >= 40;
    let newest = app.view.sort == Sort::Modified && width >= 64;
    let mut lines = Vec::with_capacity(page.rows.len());
    for (i, row) in page.rows.iter().enumerate() {
        let selected = page.top + i == page.cursor;
        let share = |of: u64| {
            if of == 0 {
                0.0
            } else {
                row.size as f64 / of as f64
            }
        };
        let mut spans = vec![
            Span::styled(
                format!(" {} ", mark(row, app.scanning())),
                style(theme, Role::Warning),
            ),
            Span::styled(
                format!("{:>10} ", fmt::size(row.size)),
                style(theme, Role::Size),
            ),
        ];
        if percent {
            let text = format!("{:>5.1}% ", share(page.size) * 100.0);
            spans.push(Span::styled(text, style(theme, Role::Percent)));
        }
        if bar > 0 {
            let (full, rest) = theme.bar_parts(share(page.largest), bar);
            spans.push(Span::styled(full, style(theme, Role::Bar)));
            spans.push(Span::styled(rest, style(theme, Role::Track)));
        }
        if newest {
            let text = row.modified.map_or_else(String::new, date);
            spans.push(Span::styled(
                format!(" {text:>16}"),
                style(theme, Role::Time),
            ));
        } else if items {
            let text = if row.is_dir {
                fmt::count(row.items)
            } else {
                String::new()
            };
            spans.push(Span::styled(
                format!(" {text:>11}"),
                style(theme, Role::Muted),
            ));
        }
        let name = if row.is_dir {
            Span::styled(
                format!("  {}/", row.name),
                Style::new().add_modifier(Modifier::BOLD),
            )
        } else {
            Span::raw(format!("  {}", row.name))
        };
        spans.push(name);
        let mut line = Line::from(spans);
        if selected {
            // One colour: reversed, each column's own would be a block of its own.
            for span in &mut line.spans {
                span.style.fg = None;
            }
            line = line.style(Style::new().add_modifier(Modifier::REVERSED));
            let used = line.width();
            line.push_span(" ".repeat(width.saturating_sub(used)));
        }
        lines.push(line);
    }
    frame.render_widget(Paragraph::new(lines), area);
}

fn draw_map(frame: &mut Frame, app: &App, map: &Map, area: Rect) {
    let theme = &app.settings.theme;
    let rgb = |[r, g, b]: [u8; 3]| Rgb(r, g, b);
    // The 16 basic colours are too few, and each terminal picks its own.
    let colored = matches!(theme.depth, Depth::Ansi256 | Depth::TrueColor);
    let shades = match theme.unicode {
        true => [" ", "░", "▒", "▓", "█"],
        false => [" ", ".", ":", "*", "#"],
    };
    let buffer = frame.buffer_mut();
    let (width, height) = (map.width.min(area.width), map.height.min(area.height));
    for y in 0..height {
        for x in 0..width {
            let (upper, lower) = map.cell(x, y);
            let cell = &mut buffer[(area.x + x, area.y + y)];
            if colored {
                // Without the half block, a cell is one colour.
                let (symbol, lower) = match theme.unicode {
                    true => ("▀", lower),
                    false => (" ", upper),
                };
                cell.set_symbol(symbol)
                    .set_fg(color(theme, rgb(upper)))
                    .set_bg(color(theme, rgb(lower)));
            } else {
                let light = (rgb(upper).luminance() + rgb(lower).luminance()) / 2.0;
                let shade = (light.sqrt() * 5.0) as usize;
                cell.set_symbol(shades[shade.min(4)]);
            }
        }
    }
    for label in &map.labels {
        if label.y >= height || label.x >= width {
            continue;
        }
        let room = usize::from(label.width.min(width - label.x));
        let name = text::truncate(&label.text, room, theme.ellipsis());
        // One text colour for the whole name, from the middle of where it goes.
        let middle = label.x + (text::width(&name) / 2) as u16;
        let behind = rgb(map.cell(middle.min(width - 1), label.y).1);
        let front = if behind.luminance() > 0.25 {
            [0; 3]
        } else {
            [0xff; 3]
        };
        let mut at = label.x;
        for c in name.chars() {
            let wide = text::char_width(c) as u16;
            if wide == 0 || at + wide > width {
                continue;
            }
            let back = map.cell(at, label.y).1;
            let mut style = Style::new();
            if colored {
                style = style
                    .fg(color(theme, rgb(front)))
                    .bg(color(theme, rgb(back)));
            }
            if label.selected {
                style = style.add_modifier(Modifier::BOLD | Modifier::REVERSED);
            }
            buffer[(area.x + at, area.y + label.y)]
                .set_char(c)
                .set_style(style);
            at += wide;
        }
    }
}

fn draw_status(frame: &mut Frame, app: &App, area: Rect) {
    let theme = &app.settings.theme;
    let page = &app.page;
    let width = usize::from(area.width);
    let mut line = Line::default();
    if let Some((role, text)) = &app.notice {
        line.push_span(Span::styled(format!(" {text}"), style(theme, *role)));
    } else if let Some(elapsed) = app.elapsed() {
        let frame = (elapsed.as_millis() / 100) as usize;
        let figures = format!(
            " {} Scanning  {}  {}  {}  ",
            theme.spinner(frame),
            fmt::counted(app.scanned.items, "item", "items"),
            fmt::size(app.scanned.bytes),
            fmt::clock(elapsed)
        );
        let room = width.saturating_sub(text::width(&figures) + 1);
        let current = crate::view::printable(app.scanned.current.as_bytes());
        line.push_span(Span::styled(figures, style(theme, Role::Accent)));
        line.push_span(Span::styled(
            theme.fit_left(&current, room),
            style(theme, Role::Muted),
        ));
    } else if let Some(job) = &app.job {
        line.push_span(Span::styled(
            format!(" {}", job.label),
            style(theme, Role::Accent),
        ));
    } else {
        let mut parts = Vec::new();
        if app.treemap
            && let Some(row) = page.selected()
        {
            let slash = if row.is_dir { "/" } else { "" };
            parts.push(format!("{}{slash}  {}", row.name, fmt::size(row.size)));
        }
        if page.count > 0 {
            let sorted = match app.view.sort {
                Sort::Size => "size",
                Sort::Name => "name",
                Sort::Items => "items",
                Sort::Modified => "newest",
            };
            let order = if app.view.reverse { ", reversed" } else { "" };
            parts.push(format!(
                "{} of {} by {sorted}{order}",
                fmt::count(page.cursor as u64 + 1),
                fmt::count(page.count as u64)
            ));
        }
        if page.left_out > 0 {
            parts.push(format!("{} hidden", fmt::count(page.left_out as u64)));
        }
        line.push_span(Span::styled(
            format!(" {}", parts.join(separator(theme))),
            style(theme, Role::Muted),
        ));
        if page.errors > 0 {
            line.push_span(Span::styled(
                format!(
                    "  {} (!)",
                    fmt::counted(page.errors, "could not be read", "could not be read")
                ),
                style(theme, Role::Warning),
            ));
        }
    }
    frame.render_widget(line, area);
}

fn draw_keys(frame: &mut Frame, app: &App, area: Rect) {
    let theme = &app.settings.theme;
    let mut keys = vec![
        ("↵", "open"),
        ("←", "back"),
        ("t", if app.treemap { "list" } else { "map" }),
        ("i", "info"),
    ];
    if app.settings.read_only.is_none() && !app.scanning() {
        keys.extend([("d", "trash"), ("D", "delete")]);
    }
    keys.extend([("?", "help"), ("q", "quit")]);
    let mut line = Line::raw(" ");
    for (key, what) in keys {
        line.push_span(Span::styled(
            ascii(theme, key),
            Style::new().add_modifier(Modifier::BOLD),
        ));
        line.push_span(Span::styled(
            format!(" {what}   "),
            style(theme, Role::Muted),
        ));
    }
    frame.render_widget(line, area);
}

/// The names of the arrow keys, where the terminal cannot show arrows.
fn ascii(theme: &Theme, keys: &str) -> String {
    if theme.unicode {
        return keys.to_owned();
    }
    keys.replace("↑ ↓", "Up Down")
        .replace('↵', "Enter")
        .replace('→', "Right")
        .replace('←', "Left")
}

fn draw_dialog(frame: &mut Frame, app: &App, dialog: &Dialog, body: Rect) {
    let theme = &app.settings.theme;
    let pair = |width: usize, name: &str, text: &str| {
        Line::from(vec![
            Span::styled(text::pad(name, width), style(theme, Role::Muted)),
            Span::raw(text.to_owned()),
        ])
    };
    let mut border = Role::Muted;
    let (title, lines) = match dialog {
        Dialog::Help => {
            let mut lines: Vec<Line> = KEYS
                .iter()
                .map(|(keys, what)| pair(14, &ascii(theme, keys), what))
                .collect();
            lines.push(Line::raw(""));
            for (mark, what) in [
                ("!", "could not be read"),
                ("<", "excluded"),
                (">", "another filesystem"),
                ("^", "kernel filesystem"),
                ("H", "has more names (hard links)"),
                ("@", "link, socket or device"),
                ("e", "empty folder"),
            ] {
                lines.push(pair(14, mark, what));
            }
            (" Keys ", lines)
        }
        Dialog::Info(fields) => (
            " About this item ",
            fields
                .iter()
                .map(|(name, text)| pair(10, name, text))
                .collect(),
        ),
        Dialog::Problems { lines, top } => (
            " Could not be read ",
            lines[*top..].iter().map(|l| Line::raw(l.clone())).collect(),
        ),
        Dialog::Delete { lines, .. } => {
            border = Role::Error;
            let mut all: Vec<Line> = lines.iter().map(|l| Line::raw(l.clone())).collect();
            all.push(Line::raw(""));
            all.push(Line::styled(
                "This cannot be undone. y deletes it; any other key keeps it.",
                Style::new().add_modifier(Modifier::BOLD),
            ));
            (" Delete for good? y/n ", all)
        }
    };
    let most = body.width.saturating_sub(2);
    let width = lines
        .iter()
        .map(|line| line.width() as u16 + 4)
        .max()
        .unwrap_or(0)
        .clamp(title.len() as u16 + 4, most.max(title.len() as u16 + 4));
    // Long lines wrap, so the question and the path are always whole.
    let inner = usize::from(width.saturating_sub(4)).max(1);
    let height: usize = lines
        .iter()
        // Breaking between words can take a line more than the width alone says.
        .map(|line| match line.width() {
            w if w <= inner => 1,
            w => w.div_ceil(inner) + 1,
        })
        .sum();
    let height = (height as u16).saturating_add(2).min(body.height);
    let [area] = Layout::horizontal([Constraint::Length(width)])
        .flex(Flex::Center)
        .areas(body);
    let [area] = Layout::vertical([Constraint::Length(height)])
        .flex(Flex::Center)
        .areas(area);
    frame.render_widget(Clear, area);
    let border_set = match theme.unicode {
        true => symbols::border::PLAIN,
        false => symbols::border::Set {
            top_left: "+",
            top_right: "+",
            bottom_left: "+",
            bottom_right: "+",
            vertical_left: "|",
            vertical_right: "|",
            horizontal_top: "-",
            horizontal_bottom: "-",
        },
    };
    let block = Block::bordered()
        .border_set(border_set)
        .title(title)
        .border_style(style(theme, border))
        .padding(Padding::horizontal(1));
    frame.render_widget(
        Paragraph::new(lines)
            .wrap(Wrap { trim: false })
            .block(block),
        area,
    );
}
