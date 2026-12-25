//! Every drive on one screen, who uses one, and which files.
use super::{
    Frame, bytes,
    layout::inset,
    line, percent, rate, used_ratio,
    widgets::{History, panel},
};
use crate::{
    app::App,
    drive_view::{Row, rows},
    drives::{Drive, User, Users},
    model::truncate,
    theme::Theme,
};
use ratatui::{
    layout::Rect,
    style::Style,
    text::{Line, Span},
    widgets::Clear,
};
use unicode_width::UnicodeWidthStr;

pub(super) fn draw(frame: &mut Frame, target: Rect, app: &App) {
    frame.render_widget(Clear, target);
    let view = &app.drives;
    if view.open.is_none() {
        return draw_list(frame, target, app);
    }
    let (hint, title) = if view.files {
        (" up/down scroll / esc back ", "files")
    } else {
        (" up/down select / enter files / esc back ", "drive users")
    };
    let inner = frame_of(frame, target, app.theme, title, hint);
    let used = head(frame, inner, app);
    let rest = below(inner, used);
    match view.users(&app.snapshot) {
        Some(users) if view.files => draw_files(frame, rest, app, users),
        Some(users) => draw_users(frame, rest, app, users),
        None => {
            let text = if !view.unanswered() {
                "Looking for who uses it ..."
            } else if app.remote.is_some() {
                "Not available: the xtop on that machine cannot tell who uses a drive"
            } else {
                "Not available: only Linux tells xtop who uses a drive"
            };
            note(frame, rest, 0, text, app.theme);
        }
    }
}

fn frame_of(frame: &mut Frame, target: Rect, theme: Theme, title: &str, hint: &str) -> Rect {
    let block = panel(title.into(), theme.disk, true, theme)
        .title_bottom(Line::from(hint.to_owned()).style(theme.muted()));
    let inner = inset(block.inner(target), 1, 0);
    frame.render_widget(block, target);
    inner
}

fn below(area: Rect, rows: u16) -> Rect {
    let rows = rows.min(area.height);
    Rect::new(area.x, area.y + rows, area.width, area.height - rows)
}

fn note(frame: &mut Frame, area: Rect, y: u16, text: &str, theme: Theme) {
    let text = truncate(text, area.width as usize, theme.ascii);
    line(frame, area, y, Line::from(text).style(theme.muted()));
}

/// Text in a column: names to the left, numbers to the right.
fn left(text: &str, width: usize, theme: Theme) -> String {
    let text = truncate(text, width, theme.ascii);
    let gap = width.saturating_sub(text.width());
    text + &" ".repeat(gap)
}

fn right(text: &str, width: usize) -> String {
    format!("{text:>width$}")
}

/// Shorter than `rate`, for a column: `7.8M`.
fn short(value: Option<f64>) -> String {
    match value {
        Some(v) if v >= 1073741824.0 => format!("{:.1}G", v / 1073741824.0),
        Some(v) if v >= 1048576.0 => format!("{:.1}M", v / 1048576.0),
        Some(v) if v >= 1024.0 => format!("{:.0}K", v / 1024.0),
        Some(v) => format!("{v:.0}"),
        None => "--".into(),
    }
}

fn wait(value: Option<f64>) -> String {
    match value {
        Some(ms) if ms >= 1000.0 => format!("{:.1} s", ms / 1000.0),
        Some(ms) if ms >= 10.0 => format!("{ms:.0} ms"),
        Some(ms) => format!("{ms:.1} ms"),
        None => "--".into(),
    }
}

/// A drive's numbers, or a pool's: added up, and the busiest and slowest of its drives.
struct Numbers {
    busy: Option<f64>,
    read: Option<f64>,
    write: Option<f64>,
    requests: Option<f64>,
    wait_ms: Option<f64>,
    queue: Option<f64>,
    celsius: Option<f64>,
    history: Vec<Option<u64>>,
}

impl Numbers {
    fn of(drives: &[&Drive]) -> Self {
        let sum = |get: fn(&Drive) -> Option<f64>| {
            drives.iter().filter_map(|d| get(d)).reduce(|a, b| a + b)
        };
        let most =
            |get: fn(&Drive) -> Option<f64>| drives.iter().filter_map(|d| get(d)).reduce(f64::max);
        let length = drives.iter().map(|d| d.history.len()).max().unwrap_or(0);
        Self {
            busy: most(|d| d.busy),
            read: sum(|d| d.read),
            write: sum(|d| d.write),
            requests: sum(|d| d.requests),
            wait_ms: most(|d| d.wait_ms),
            queue: sum(|d| d.queue),
            celsius: most(|d| d.temperature_c),
            history: (0..length)
                .map(|i| drives.iter().filter_map(|d| *d.history.get(i)?).max())
                .collect(),
        }
    }
}

/// A hard drive that makes requests wait this long is slow, whatever it is busy with.
fn wait_level(ms: Option<f64>) -> Option<f64> {
    ms.map(|ms| ms / 100.0)
}

fn draw_list(frame: &mut Frame, target: Rect, app: &App) {
    let theme = app.theme;
    let inner = frame_of(
        frame,
        target,
        theme,
        "drives / busiest first",
        " up/down select / enter who uses it / space fold / z close ",
    );
    if inner.height == 0 {
        return;
    }
    let width = inner.width as usize;
    let rows = rows(&app.snapshot.drives, &app.drives.folded);
    let at = app.drives.index(&rows);
    // The columns that fit, the most telling ones first.
    let known = app.snapshot.drives.iter().any(|drive| drive.busy.is_some());
    let name_width = 13;
    let graph = match width {
        ..64 => 0,
        64..96 => 10,
        _ => 30.min(width - 78),
    };
    let mut columns = vec![(6, "busy"), (7, "read"), (7, "write")];
    if width >= 46 {
        columns.push((8, "wait"));
    }
    if width >= 96 {
        columns.extend([(7, "req/s"), (6, "queue")]);
    }
    if width >= 72 {
        columns.push((5, "temp"));
    }
    if !known {
        columns.retain(|(_, name)| matches!(*name, "read" | "write"));
    }
    let taken = 2
        + name_width
        + columns.iter().map(|(w, _)| w).sum::<usize>()
        + graph
        + usize::from(graph > 0);
    let rest = width.saturating_sub(taken + 1);
    let mut heading = left("  drive", 2 + name_width, theme);
    for (width, name) in &columns {
        heading += &right(name, *width);
    }
    if graph > 0 {
        heading += &format!(" {}", left("minute", graph, theme));
    }
    heading += &format!(" {}", left("holds", rest, theme));
    note(frame, inner, 0, &heading, theme);

    // File systems below, if the drives leave room.
    let mounts = &app.snapshot.mounts;
    let space = inner.height as usize - 1;
    let shown = rows.len().min(space);
    let first = (at + 1).saturating_sub(shown);
    for (y, (index, row)) in rows.iter().enumerate().skip(first).take(shown).enumerate() {
        let y = y as u16 + 1;
        let chosen = index == at;
        let base = if chosen {
            theme.selection()
        } else {
            theme.base()
        };
        let colored = |ratio: Option<f64>| {
            base.fg(if chosen {
                theme.selected_usage(ratio)
            } else {
                theme.usage(ratio)
            })
        };
        let numbers = Numbers::of(row.members());
        let marker = if chosen { theme.selection_marker } else { ' ' };
        let (name, holds) = match row {
            Row::Pool {
                name,
                members,
                folded,
            } => {
                let sign = match (*folded, theme.ascii) {
                    (true, true) => "+",
                    (false, true) => "-",
                    (true, false) => "▸",
                    (false, false) => "▾",
                };
                (
                    format!("{sign} {name}"),
                    format!("{} drives", members.len()),
                )
            }
            Row::Drive { drive, member } => {
                let holds = if *member || drive.holds.is_empty() {
                    drive.model.clone()
                } else {
                    drive.holds.join(", ")
                };
                let indent = if *member { "  " } else { "" };
                (format!("{indent}{}", drive.name), holds)
            }
        };
        let mut spans = vec![Span::styled(
            format!("{marker} {}", left(&name, name_width, theme)),
            base,
        )];
        let mut before = 2 + name_width;
        for (width, column) in &columns {
            let (text, style) = match *column {
                "busy" => (
                    numbers
                        .busy
                        .map_or_else(|| "--".into(), |v| format!("{v:.0}%")),
                    colored(numbers.busy.map(|v| v / 100.0)),
                ),
                "read" => (short(numbers.read), base),
                "write" => (short(numbers.write), base),
                "wait" => (wait(numbers.wait_ms), colored(wait_level(numbers.wait_ms))),
                "req/s" => (
                    numbers
                        .requests
                        .map_or_else(|| "--".into(), |v| format!("{v:.0}")),
                    base,
                ),
                "queue" => (
                    numbers
                        .queue
                        .map_or_else(|| "--".into(), |v| format!("{v:.1}")),
                    base,
                ),
                _ => (
                    numbers
                        .celsius
                        .map_or_else(|| "--".into(), |v| format!("{v:.0}C")),
                    base,
                ),
            };
            spans.push(Span::styled(right(&text, *width), style));
            before += width;
        }
        if graph > 0 {
            spans.push(Span::styled(" ".repeat(graph + 1), base));
        }
        spans.push(Span::styled(
            format!(" {}", left(&holds, rest, theme)),
            base,
        ));
        line(frame, inner, y, Line::from(spans));
        if graph > 0 {
            let most = numbers.history.iter().flatten().copied().max().unwrap_or(1);
            let max = if known { 100 } else { most.max(1) };
            frame.render_widget(
                History {
                    values: &numbers.history,
                    max,
                    color_max: max as f64,
                    theme,
                    symbol: app.config.view.graphs[3],
                },
                Rect::new(
                    inner.x + before as u16 + 1,
                    inner.y + y,
                    (graph as u16).min(inner.width.saturating_sub(before as u16 + 1)),
                    1,
                ),
            );
        }
    }
    let left_over = space - shown;
    if left_over >= 3 && !mounts.is_empty() {
        let start = shown as u16 + 2;
        note(frame, inner, start, "  file systems", theme);
        for (i, mount) in mounts
            .iter()
            .skip(app.drives.scroll)
            .take(left_over - 2)
            .enumerate()
        {
            let used = used_ratio(
                Some(mount.total.saturating_sub(mount.free)),
                Some(mount.total),
            );
            let full = used.map_or_else(|| "--".into(), |ratio| format!("{:.0}%", ratio * 100.0));
            let spans = vec![
                Span::styled(format!("  {}", left(&mount.name, 28, theme)), theme.base()),
                Span::styled(right(&full, 5), theme.accent(theme.usage(used))),
                Span::styled(
                    format!(
                        " used, {:>12} free  {}",
                        bytes(Some(mount.free), theme.ascii),
                        truncate(&mount.device, width.saturating_sub(62), theme.ascii)
                    ),
                    theme.muted(),
                ),
            ];
            line(frame, inner, start + 1 + i as u16, Line::from(spans));
        }
        if let Some(status) = &app.snapshot.mount_status {
            note(frame, inner, inner.height - 1, status, theme);
        }
    }
}

/// What is known of the open drive or pool itself. Returns the lines it takes.
fn head(frame: &mut Frame, inner: Rect, app: &App) -> u16 {
    let theme = app.theme;
    let Some((key, _)) = &app.drives.open else {
        return 0;
    };
    let rows = rows(&app.snapshot.drives, &Default::default());
    let Some(row) = rows.iter().find(|row| row.key() == *key) else {
        note(frame, inner, 0, "This drive is gone", theme);
        return 2;
    };
    let (title, about) = match row {
        Row::Pool { name, members, .. } => {
            let names: Vec<_> = members.iter().map(|d| d.name.as_str()).collect();
            (
                name.to_string(),
                format!("{} drives: {}", members.len(), names.join(" ")),
            )
        }
        Row::Drive { drive, .. } => {
            let kind = match drive.rotates {
                // A virtual machine's drive says it rotates, whatever it lies on.
                _ if drive.bus == "virtual" => "drive",
                Some(true) => "hard drive",
                Some(false) => "SSD",
                None => "",
            };
            let size = drive.size.map(|size| match size as f64 / 1e12 {
                tb if tb >= 1.0 => format!("{tb:.1} TB"),
                tb => format!("{:.0} GB", tb * 1000.0),
            });
            let parts = [
                &drive.model,
                &drive.bus,
                &size.unwrap_or_default(),
                &kind.to_owned(),
            ]
            .into_iter()
            .filter(|part| !part.is_empty())
            .cloned()
            .collect::<Vec<_>>();
            let holds = drive.holds.join(", ");
            let holds = if holds.is_empty() {
                holds
            } else {
                format!(", holds {holds}")
            };
            (drive.name.clone(), parts.join(" ") + &holds)
        }
    };
    let title_width = title.width();
    line(
        frame,
        inner,
        0,
        Line::from(vec![
            Span::styled(
                truncate(&title, inner.width as usize, theme.ascii),
                theme.value(theme.disk),
            ),
            Span::styled(
                format!(
                    "  {}",
                    truncate(
                        &about,
                        (inner.width as usize).saturating_sub(title_width + 2),
                        theme.ascii
                    )
                ),
                theme.muted(),
            ),
        ]),
    );
    let numbers = Numbers::of(row.members());
    let level = |ratio| theme.accent(theme.usage(ratio));
    line(
        frame,
        inner,
        1,
        Line::from(vec![
            Span::styled("busy ", theme.muted()),
            Span::styled(
                percent(numbers.busy),
                level(numbers.busy.map(|v| v / 100.0)),
            ),
            Span::styled("  read ", theme.muted()),
            Span::styled(rate(numbers.read), theme.base()),
            Span::styled("  write ", theme.muted()),
            Span::styled(rate(numbers.write), theme.base()),
            Span::styled("  wait ", theme.muted()),
            Span::styled(wait(numbers.wait_ms), level(wait_level(numbers.wait_ms))),
        ]),
    );
    3
}

fn draw_users(frame: &mut Frame, area: Rect, app: &App, users: &Users) {
    let theme = app.theme;
    let width = area.width as usize;
    // Groups and their processes, as lines, with the process each line stands for.
    let mut lines: Vec<(Line, Option<&User>)> = Vec::new();
    let known = |measured: bool| if measured { "measured" } else { "likely" };
    let first = users
        .groups
        .iter()
        .flat_map(|group| &group.processes)
        .next();
    let chosen = (users.groups.iter())
        .flat_map(|group| &group.processes)
        .find(|user| Some(user.id) == app.drives.user)
        .or(first)
        .map(|user| user.id);
    for group in &users.groups {
        let numbers = if group.measured() && width < 70 {
            format!("r {} w {}", short(group.read), short(group.write))
        } else if group.measured() {
            format!(
                "read {:>11}  write {:>11}",
                rate(group.read),
                rate(group.write)
            )
        } else {
            String::new()
        };
        let name = width.saturating_sub(10 + numbers.width() + 1);
        lines.push((
            Line::from(vec![
                Span::styled(left(known(group.measured()), 10, theme), theme.muted()),
                Span::styled(left(&group.name, name, theme), theme.value(theme.disk)),
                Span::styled(format!(" {numbers}"), theme.base()),
            ]),
            None,
        ));
        for user in &group.processes {
            let style: Style = if Some(user.id) == chosen {
                theme.selection()
            } else {
                theme.base()
            };
            let marker = if Some(user.id) == chosen {
                theme.selection_marker
            } else {
                ' '
            };
            let files = if user.files == 1 { "file" } else { "files" };
            let numbers = format!(
                "{:>7}  {:>4} {files:<5}  {:>11} on all drives",
                user.id.pid,
                user.files,
                rate(Some(user.io))
            );
            let numbers = if width < 70 {
                format!("{:>7} {:>11}", user.id.pid, rate(Some(user.io)))
            } else {
                numbers
            };
            let name = width.saturating_sub(12 + numbers.width());
            lines.push((
                Line::from(format!(
                    "{marker} {}{}{numbers}",
                    left(known(false), 10, theme),
                    left(&user.name, name, theme)
                ))
                .style(style),
                Some(user),
            ));
        }
    }
    let mut notes = users.notes.clone();
    if users.groups.is_empty() {
        lines.push((
            Line::from("Nobody that xtop can see uses it now").style(theme.muted()),
            None,
        ));
    } else {
        notes.insert(0, "measured: counted by the kernel on this drive. likely: has files open there, and reads or writes somewhere.".into());
        notes.push("The drive's own rate differs while writes wait in memory".into());
    }
    let space = (area.height as usize)
        .saturating_sub(notes.len() + 1)
        .max(1);
    let at = lines
        .iter()
        .position(|(_, user)| user.is_some_and(|user| Some(user.id) == chosen))
        .unwrap_or(0);
    let start = (at + 1).saturating_sub(space);
    for (y, (text, _)) in lines.into_iter().skip(start).take(space).enumerate() {
        line(frame, area, y as u16, text);
    }
    for (i, text) in notes.iter().enumerate() {
        let y = area.height.saturating_sub((notes.len() - i) as u16);
        if y as usize >= space {
            note(frame, area, y, text, theme);
        }
    }
}

fn draw_files(frame: &mut Frame, area: Rect, app: &App, users: &Users) {
    let theme = app.theme;
    let width = area.width as usize;
    let user = app.drives.user;
    let name = (app.snapshot.processes.iter())
        .find(|process| Some(process.id) == user)
        .map_or_else(
            || "the process ended".to_owned(),
            |process| {
                process
                    .command
                    .clone()
                    .unwrap_or_else(|| process.name.clone())
            },
        );
    let pid = user.map_or(0, |id| id.pid);
    let title = truncate(&format!("PID {pid}  {name}"), width, theme.ascii);
    line(
        frame,
        area,
        0,
        Line::from(title).style(theme.value(theme.cpu)),
    );
    if users.process != user && !app.snapshot.fixture {
        note(frame, area, 2, "Looking at its files ...", theme);
        return;
    }
    let place = if width < 60 { 0 } else { 12 };
    let path = width.saturating_sub(16 + place);
    let position = if place > 0 { "position" } else { "" };
    let heading = format!(
        "{}{position:>place$}{:>16}",
        left("file", path, theme),
        "moves"
    );
    note(frame, area, 2, &heading, theme);
    if users.files.is_empty() {
        note(
            frame,
            area,
            3,
            "It has no files open on this drive now",
            theme,
        );
    }
    for (y, file) in (users.files.iter().skip(app.drives.scroll))
        .take(area.height.saturating_sub(3) as usize)
        .enumerate()
    {
        // The end of a path says more than its beginning.
        let mut name = file.path.clone();
        if name.width() > path && path > 1 {
            let mut start = name.len();
            for (at, letter) in name.char_indices().rev() {
                if name[at..].width() + 1 >= path || letter.is_control() {
                    break;
                }
                start = at;
            }
            name = format!("{}{}", if theme.ascii { "~" } else { "…" }, &name[start..]);
        }
        let speed = match file.speed {
            Some(speed) if speed > 0.0 => rate(Some(speed)),
            Some(_) => "still".into(),
            None => "--".into(),
        };
        let position = rate(Some(file.position as f64));
        let position = if place > 0 {
            position.trim_end_matches("/s")
        } else {
            ""
        };
        let text = format!("{}{position:>place$}{speed:>16}", left(&name, path, theme));
        line(
            frame,
            area,
            y as u16 + 3,
            Line::from(text).style(theme.base()),
        );
    }
}
