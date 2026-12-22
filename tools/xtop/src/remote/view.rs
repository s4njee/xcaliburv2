//! The overview: a panel for each machine with everything its sampler sends. What a panel is too
//! small for goes in order of how little it says; what it has room left for is the last minute.

use ratatui::{
    Frame,
    layout::{Constraint, Layout, Rect},
    style::Modifier,
    text::{Line, Span},
    widgets::{Block, Borders, Paragraph},
};
use unicode_width::UnicodeWidthStr;
use x_hosts::stats::{GpuStats, HostSample, HostStats};

use super::{Monitor, Peer, Summary, top::Top};
use crate::{
    config::GraphSymbol,
    model::{safe_text, truncate},
    theme::Theme,
    ui::{
        duration, rate, temperature_ratio,
        widgets::{History, meter},
    },
};

/// The panels' columns and rows. Taller panels beat wider ones until a panel gets too narrow.
pub(super) fn grid(area: Rect, machines: usize) -> (usize, usize) {
    let (width, height) = (usize::from(area.width), usize::from(area.height));
    let machines = machines.max(1);
    let rows_for = |columns: usize| {
        let most = (height.saturating_sub(2) / 9).max(1);
        machines.div_ceil(columns).clamp(1, most)
    };
    let mut columns = (width / 56).clamp(1, machines);
    while columns < machines
        && width / (columns + 1) >= 42
        && height.saturating_sub(2) / rows_for(columns) < 24
    {
        columns += 1;
    }
    (columns, rows_for(columns))
}

pub(super) fn draw(frame: &mut Frame<'_>, monitor: &Monitor, theme: Theme) {
    let area = frame.area();
    frame.render_widget(Block::default().style(theme.base()), area);
    let [header, body, footer] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Fill(1),
        Constraint::Length(1),
    ])
    .areas(area);
    if monitor.detail
        && let Some(peer) = monitor.peers.get(monitor.selected)
    {
        frame.render_widget(
            totals(std::slice::from_ref(peer), area.width, monitor, theme),
            header,
        );
        tile(frame, body, peer, true, monitor, theme);
        let help = if monitor.single {
            " No xtop there, so only its totals  |  t theme  q quit"
        } else {
            " No xtop there, so only its totals  |  t theme  esc back  q quit"
        };
        frame.render_widget(Paragraph::new(help).style(theme.muted()), footer);
        return;
    }

    let (columns, rows) = grid(area, monitor.peers.len());
    frame.render_widget(totals(&monitor.peers, area.width, monitor, theme), header);
    let mut peers = monitor.visible(area);
    for row in Layout::vertical(vec![Constraint::Fill(1); rows])
        .split(body)
        .iter()
    {
        let machines: Vec<usize> = peers.by_ref().take(columns).collect();
        // One that cannot be reached has little to say, and leaves its width to the others.
        let silent = |index: &usize| {
            let peer = &monitor.peers[*index];
            peer.sample.is_none() && peer.error.is_some()
        };
        let narrow = machines.iter().any(|index| !silent(index));
        let widths = (0..columns).map(|column| match machines.get(column) {
            Some(index) if narrow && silent(index) => {
                Constraint::Length(32.min(row.width / columns as u16))
            }
            _ => Constraint::Fill(1),
        });
        let cells = Layout::horizontal(widths).split(*row);
        for (cell, index) in cells.iter().zip(machines) {
            {
                let peer = &monitor.peers[index];
                tile(
                    frame,
                    *cell,
                    peer,
                    index == monitor.selected,
                    monitor,
                    theme,
                );
            }
        }
    }
    let pages = monitor.peers.len().div_ceil(columns * rows).max(1);
    let help = match &monitor.notice {
        Some(notice) => {
            Paragraph::new(format!(" {}", safe_text(notice))).style(theme.accent(theme.gpu))
        }
        None if pages > 1 => {
            let page = monitor.selected / (columns * rows) + 1;
            Paragraph::new(format!(
                " page {page} of {pages}  pgup/pgdn page  arrows select  enter open  t theme  q quit"
            ))
            .style(theme.muted())
        }
        None => Paragraph::new(" arrows select  enter open  t theme  q quit").style(theme.muted()),
    };
    frame.render_widget(help, footer);
}

/// All of them in a line.
fn totals(peers: &[Peer], width: u16, monitor: &Monitor, theme: Theme) -> Paragraph<'static> {
    let live: Vec<_> = peers
        .iter()
        .filter(|peer| peer.status(monitor.config.interval) == "Live")
        .filter_map(|peer| Some(&peer.sample.as_ref()?.1))
        .collect();
    let wall = live.iter().filter_map(|sample| sample.wall);
    let wall = wall.map(|wall| wall.watts).reduce(|sum, watts| sum + watts);
    let live: Vec<_> = live.iter().map(|sample| &sample.machine.host).collect();
    let dot = if theme.ascii { "  |  " } else { "  ·  " };
    let mut line = vec![
        Span::styled(" xtop", theme.value(theme.text)),
        Span::styled(dot, theme.muted()),
    ];
    let mut add = |text: String| {
        // What does not fit is left out whole.
        let used: usize = line.iter().map(Span::width).sum();
        if used + dot.width() + text.width() > usize::from(width) {
            return;
        }
        if line.len() > 2 {
            line.push(Span::styled(dot, theme.muted()));
        }
        line.push(Span::styled(text, theme.accent(theme.text)));
    };
    add(format!(
        "{} machine{}",
        peers.len(),
        if peers.len() == 1 { "" } else { "s" }
    ));
    if live.len() < peers.len() {
        add(format!("{} live", live.len()));
    }
    let threads: usize = live.iter().map(|host| host.cpus.len()).sum();
    if threads > 0 {
        let busy: u64 = live
            .iter()
            .flat_map(|host| &host.cpus)
            .map(|&busy| u64::from(busy))
            .sum();
        add(format!("cpu {}% of {threads}", busy / threads as u64));
        if let Some(watts) = wall {
            add(format!("wall {watts:.0} W"));
        }
        let sum = |value: fn(&HostStats) -> u64| live.iter().map(|host| value(host)).sum::<u64>();
        add(format!("mem {}", pair(sum(used), sum(|h| h.mem_total))));
        let (down, up) = arrows(theme);
        add(format!(
            "net {down}{} {up}{}",
            speed(sum(|h| h.net_rx)),
            speed(sum(|h| h.net_tx))
        ));
        add(format!(
            "disk r {} w {}",
            speed(sum(|h| h.disk_read)),
            speed(sum(|h| h.disk_write))
        ));
    }
    Paragraph::new(Line::from(line)).style(theme.base())
}

fn tile(
    frame: &mut Frame<'_>,
    area: Rect,
    peer: &Peer,
    focused: bool,
    monitor: &Monitor,
    theme: Theme,
) {
    let marker = if focused { theme.selection_marker } else { ' ' };
    let status = peer.status(monitor.config.interval);
    let path = match &peer.pin {
        Some(pin) if peer.stats && pin.reachable == Some(true) => pin.path.as_deref(),
        _ => None,
    };
    let path = path.map_or_else(String::new, |path| format!("  {}", safe_text(path)));
    let name = truncate(
        &peer.name,
        usize::from(area.width).saturating_sub(status.len() + path.width() + 9),
        theme.ascii,
    );
    let border = if focused {
        theme
            .accent(theme.focused_border)
            .add_modifier(Modifier::BOLD)
    } else {
        theme.accent(theme.border)
    };
    let block = Block::default()
        .title(format!(" {marker} {name}  {status}{path} "))
        .title_style(if focused {
            theme.value(theme.focused_border)
        } else {
            theme.value(theme.text)
        })
        .borders(Borders::ALL)
        .border_type(theme.border_type())
        .border_style(border);
    let inside = block.inner(area);
    frame.render_widget(block, area);
    let width = usize::from(inside.width);
    let mut lines = Vec::new();
    if let Some(error) = &peer.error {
        // ssh's reasons are longer than a panel is wide.
        let style = theme.accent(theme.usage(Some(1.0)));
        let rows = if peer.sample.is_some() { 1 } else { 4 };
        lines.extend(
            wrapped(&safe_text(error), width.saturating_sub(1), theme.ascii)
                .into_iter()
                .take(rows)
                .map(|text| Line::styled(format!(" {text}"), style)),
        );
    } else if peer.sample.is_none() {
        lines.push(Line::styled(" connecting", theme.muted()));
    }
    if let Some((_, sample)) = &peer.sample {
        // A line at least for the last minute, unless that costs a reading that matters more.
        let height = usize::from(inside.height).saturating_sub(lines.len());
        let height = height - usize::from(height > 7);
        lines.extend(readings(sample, width, height, theme));
    }
    let used = (lines.len() as u16).min(inside.height);
    frame.render_widget(Paragraph::new(lines).style(theme.base()), inside);
    if let Some((_, sample)) = &peer.sample {
        let rest = inside.height - used;
        let wanted = sample.top.len().div_ceil(list_columns(width)) as u16 + 2;
        let kinds = 3 + u16::from(sample.wall.is_some());
        let graphs = match rest {
            _ if sample.top.is_empty() => rest,
            0..4 => rest,
            4..7 => 1,
            _ if rest < 4 * kinds => kinds,
            // Half for each, and to the graphs what the list has no use for.
            _ => (rest / 2).max(rest.saturating_sub(wanted)),
        };
        let at = |y, height| Rect {
            y,
            height,
            ..inside
        };
        let mut top = inside.y + used;
        past(frame, at(top, graphs), peer, monitor, theme);
        top += graphs;
        if graphs >= 2 * kinds && graphs < rest {
            let title = vec![Span::styled("processes", theme.accent(theme.text))];
            frame.render_widget(divider(title, width, theme), at(top, 1));
            top += 1;
        }
        let list = at(top, inside.bottom() - top);
        frame.render_widget(
            Paragraph::new(busiest(&sample.top, width, list.height.into(), theme)),
            list,
        );
    }
}

/// A line of a panel. The least important are the first to go.
struct Reading {
    rank: u8,
    line: Vec<Span<'static>>,
}

/// How much each CPU says.
#[derive(Clone, Copy, PartialEq)]
enum Cores {
    /// Number, meter, percent and clock.
    Clocked,
    /// Number, meter and percent.
    Numbered,
    /// Only a meter.
    Meter,
    /// One cell.
    Cell,
}

fn readings(sample: &Summary, width: usize, height: usize, theme: Theme) -> Vec<Line<'static>> {
    let host = &sample.machine.host;
    let (above, below) = sections(sample, width, theme);
    let all = above.iter().chain(&below);
    let matters = all.clone().filter(|reading| reading.rank <= 2).count();
    let everything = all.count();
    let cores = [Cores::Clocked, Cores::Numbered, Cores::Meter, Cores::Cell]
        .into_iter()
        .map(|kind| (kind, cores(host, kind, width, theme)))
        .find(|(kind, rows)| {
            // Clocks only if nothing else goes for them.
            let others = match kind {
                Cores::Clocked => everything,
                _ => matters,
            };
            rows.len() + others <= height && (*kind != Cores::Clocked || !host.cpu_mhz.is_empty())
        })
        .map(|(_, rows)| rows)
        .unwrap_or_default();
    // The most important that fit, in the order they are read.
    let split = above.len();
    let rows: Vec<Reading> = above.into_iter().chain(below).collect();
    let mut order: Vec<usize> = (0..rows.len()).collect();
    order.sort_by_key(|&row| rows[row].rank);
    let mut shown = vec![false; rows.len()];
    for &row in order.iter().take(height.saturating_sub(cores.len())) {
        shown[row] = true;
    }
    let mut lines = Vec::with_capacity(height);
    let mut cores = Some(cores);
    for (row, reading) in rows.into_iter().enumerate() {
        if row == split {
            lines.extend(cores.take().unwrap_or_default());
        }
        if shown[row] {
            lines.push(Line::from(reading.line));
        }
    }
    lines
}

/// What is read above the CPUs and below them.
fn sections(sample: &Summary, width: usize, theme: Theme) -> (Vec<Reading>, Vec<Reading>) {
    let HostSample { host, gpus } = &sample.machine;
    let label = |name: &str| Span::styled(format!(" {name:<6}"), theme.muted());
    let note = |text: String| Span::styled(text, theme.muted());
    let plain = |text: String| Span::styled(text, theme.accent(theme.text));
    let gauge = |name: &str, ratio: Option<f64>, bar: usize| {
        let mut line = vec![label(name)];
        line.extend(meter(ratio.unwrap_or(0.0), bar, theme).spans);
        line.push(match ratio {
            Some(ratio) => Span::styled(
                format!(" {:>3.0}%", ratio * 100.0),
                theme.value(theme.usage(Some(ratio))),
            ),
            None => note("   --".into()),
        });
        line
    };
    // Adds what still fits.
    let add = |line: &mut Vec<Span<'static>>, span: Span<'static>| {
        let used: usize = line.iter().map(Span::width).sum();
        let fits = used + span.width() <= width;
        if fits {
            line.push(span);
        }
        fits
    };
    let degrees = if theme.ascii { "C" } else { "°C" };
    let heat = |celsius: f32| {
        Span::styled(
            format!("{celsius:.0}{degrees}"),
            theme.accent(theme.usage(Some(temperature_ratio(celsius.into())))),
        )
    };
    let mut above = Vec::new();
    let mut below = Vec::new();

    let [one, five, fifteen] = host.load;
    let load = format!("  load {one:.1} {five:.1} {fifteen:.1}");
    let bar = width.saturating_sub(12 + load.len()).clamp(4, 24);
    let mut cpu = gauge("cpu", busy(host).map(|busy| busy as f64 / 100.0), bar);
    if !add(&mut cpu, note(load)) {
        add(&mut cpu, note(format!("  load {one:.1}")));
    }
    above.push(Reading { rank: 0, line: cpu });

    // Every sensor, on as many lines as that takes.
    let package = host
        .temp_c
        .filter(|_| host.temps.iter().all(|sensor| sensor.label != "cpu"))
        .map(|celsius| ("cpu", celsius));
    let sensors = host.temps.iter().map(|s| (s.label.as_str(), s.celsius));
    let mut temperatures = vec![label("temp")];
    let mut rank = 1;
    for (name, celsius) in package.into_iter().chain(sensors) {
        let spans = [note(format!("{} ", safe_text(name))), heat(celsius)];
        let size: usize = spans.iter().map(Span::width).sum();
        let used: usize = temperatures.iter().map(Span::width).sum();
        if used + size > width && temperatures.len() > 1 {
            let line = std::mem::replace(&mut temperatures, vec![label("")]);
            above.push(Reading { rank, line });
            rank = 5;
        }
        temperatures.extend(spans);
        temperatures.push(Span::raw("  "));
    }
    if temperatures.len() > 1 {
        let line = temperatures;
        above.push(Reading { rank, line });
    }

    // The card with the most memory first. One built into the processor is idle beside it.
    let mut cards: Vec<&GpuStats> = gpus.iter().collect();
    cards.sort_by_key(|gpu| std::cmp::Reverse(gpu.memory_total));
    for (index, gpu) in cards.into_iter().enumerate() {
        let load = gpu.load_percent.map(|load| f64::from(load) / 100.0);
        let name = if index == 0 {
            "gpu".into()
        } else {
            format!("gpu{}", index + 1)
        };
        let mut line = gauge(&name, load, 8);
        if let Some(celsius) = gpu.temp_c {
            line.extend([Span::raw("  "), heat(celsius)]);
        }
        if let Some(watts) = gpu.watts {
            add(&mut line, note(format!("  {watts:.0} W")));
        }
        if let Some((used, total)) = gpu.memory_used.zip(gpu.memory_total) {
            add(&mut line, note(format!("  {}", pair(used, total))));
        }
        let rank = if index == 0 { 1 } else { 6 };
        below.push(Reading { rank, line });
    }

    if let Some(wall) = sample.wall {
        let mut line = vec![
            label("wall"),
            Span::styled(format!("{:.0} W", wall.watts), theme.value(theme.text)),
        ];
        for (name, energy) in [("today", wall.today_wh), ("month", wall.month_wh)] {
            if let Some(energy) = energy {
                let energy = energy / 1000.0;
                add(&mut line, note(format!("  {name} {energy:.1} kWh")));
            }
        }
        below.push(Reading { rank: 3, line });
    }

    if let Some(watts) = host.cpu_watts {
        let line = vec![label("power"), plain(format!("cpu {watts:.0} W"))];
        below.push(Reading { rank: 3, line });
    }

    let ratio = (host.mem_total > 0).then(|| used(host) as f64 / host.mem_total as f64);
    let mut memory = gauge("mem", ratio, 8);
    add(
        &mut memory,
        note(format!("  {}", pair(used(host), host.mem_total))),
    );
    if host.mem_cached > 0 {
        add(
            &mut memory,
            note(format!("  cache {}", size(host.mem_cached))),
        );
    }
    below.push(Reading {
        rank: 0,
        line: memory,
    });

    let swapped = host.swap_total.saturating_sub(host.swap_free);
    if host.swap_total > 0 || host.zfs_arc.is_some() {
        let mut line = vec![label("swap"), plain(pair(swapped, host.swap_total))];
        if let Some(arc) = host.zfs_arc {
            add(&mut line, note(format!("  ARC {}", size(arc))));
        }
        below.push(Reading { rank: 3, line });
    }

    let (down, up) = arrows(theme);
    let mut line = vec![
        label("net"),
        Span::styled(
            format!("{down}{} {up}{}", speed(host.net_rx), speed(host.net_tx)),
            theme.accent(theme.network),
        ),
    ];
    if let Some(link) = &host.top_net {
        let speed = link.mbps.map_or_else(String::new, |mbps| match mbps {
            1000.. => format!(" {}G", f64::from(mbps) / 1000.0),
            _ => format!(" {mbps}M"),
        });
        add(
            &mut line,
            note(format!("  {}{speed}", safe_text(&link.name))),
        );
    }
    below.push(Reading { rank: 1, line });

    let mut line = vec![
        label("disk"),
        Span::styled(
            format!("r {} w {}", speed(host.disk_read), speed(host.disk_write)),
            theme.accent(theme.disk),
        ),
    ];
    if let Some(disk) = &host.top_disk {
        let name = note(format!("  {} {}%", safe_text(&disk.name), disk.busy));
        if add(&mut line, name) && host.disks > 1 {
            add(&mut line, note(format!(" of {}", host.disks)));
        }
    }
    below.push(Reading { rank: 2, line });

    // The share of the last ten seconds in which something had to wait.
    if let Some([cpu, memory, io]) = host.psi {
        let mut line = vec![label("wait")];
        for (name, percent) in [("cpu", cpu), ("mem", memory), ("io", io)] {
            let color = theme.usage(Some(f64::from(percent) / 100.0));
            line.extend([
                note(format!("{name} ")),
                Span::styled(format!("{percent:.0}%  "), theme.accent(color)),
            ]);
        }
        below.push(Reading { rank: 4, line });
    }

    if !host.cpus.is_empty() {
        let threads = host.cpus.len();
        let mut line = vec![
            label("cores"),
            plain(match host.cores_total {
                0 => format!("{threads} threads"),
                cores => format!("{cores}, {threads} threads"),
            }),
        ];
        if let Some(mhz) = host.mhz {
            add(&mut line, note(format!("  {mhz} MHz")));
        }
        below.push(Reading { rank: 5, line });
    }

    let mut line = vec![label("up"), plain(duration(host.uptime_secs))];
    if host.procs_total > 0 {
        let running = host.procs_running;
        let text = match running {
            0 => format!("  {} tasks", host.procs_total),
            _ => format!("  {running} of {} tasks running", host.procs_total),
        };
        add(&mut line, note(text));
    }
    below.push(Reading { rank: 6, line });
    (above, below)
}

/// Every CPU, down the columns.
fn cores(host: &HostStats, kind: Cores, width: usize, theme: Theme) -> Vec<Line<'static>> {
    let count = host.cpus.len();
    if count == 0 {
        return Vec::new();
    }
    let color = |busy: u8| theme.accent(theme.usage(Some(f64::from(busy) / 100.0)));
    if kind == Cores::Cell {
        let columns = width.saturating_sub(2).max(1);
        return (host.cpus.chunks(columns))
            .map(|row| {
                let cells = row.iter().map(|&busy| {
                    let busy = busy.min(100);
                    let symbol = if theme.ascii {
                        char::from(b'0' + busy / 11)
                    } else {
                        ['▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'][usize::from(busy) * 7 / 100]
                    };
                    Span::styled(symbol.to_string(), color(busy))
                });
                Line::from_iter([Span::raw(" ")].into_iter().chain(cells))
            })
            .collect();
    }
    let digits = (count - 1).to_string().len().max(2);
    let cell = match kind {
        Cores::Clocked => digits + 15,
        Cores::Numbered => digits + 10,
        _ => 4,
    };
    let columns = (width.saturating_sub(1) / cell).clamp(1, count);
    let rows = count.div_ceil(columns);
    // A column that stays empty gives its width to the others.
    let columns = count.div_ceil(rows);
    let gap = match kind {
        Cores::Meter => 0,
        _ => (width.saturating_sub(1) / columns)
            .saturating_sub(cell)
            .min(4),
    };
    (0..rows)
        .map(|row| {
            let mut line = vec![Span::raw(" ")];
            for id in (row..count).step_by(rows) {
                let busy = host.cpus[id].min(100);
                if kind != Cores::Meter {
                    line.push(Span::styled(format!("{id:0digits$} "), theme.muted()));
                }
                line.extend(meter(f64::from(busy) / 100.0, 3, theme).spans);
                if kind == Cores::Meter {
                    line.push(Span::raw(" "));
                    continue;
                }
                line.push(Span::styled(format!(" {busy:>3}%"), color(busy)));
                if kind == Cores::Clocked {
                    let clock = match host.cpu_mhz.get(id) {
                        Some(&mhz) if mhz > 0 => format!("{:.1}G", f64::from(mhz) / 1000.0),
                        _ => "--".into(),
                    };
                    line.push(Span::styled(format!(" {clock:>4}"), theme.muted()));
                }
                line.push(Span::raw(" ".repeat(gap + 1)));
            }
            Line::from(line)
        })
        .collect()
}

fn list_columns(width: usize) -> usize {
    (width.saturating_sub(1) / 38).clamp(1, 4)
}

/// A line across the panel with a title in it.
fn divider(title: Vec<Span<'static>>, width: usize, theme: Theme) -> Line<'static> {
    let rule = if theme.ascii { "-" } else { "─" };
    let style = theme.accent(theme.border);
    let used: usize = title.iter().map(Span::width).sum();
    let mut line = vec![Span::styled(format!("{} ", rule.repeat(2)), style)];
    line.extend(title);
    let rest = width.saturating_sub(used + 4);
    line.push(Span::styled(format!(" {}", rule.repeat(rest)), style));
    Line::from(line)
}

/// The busiest processes, in as many columns as fit.
fn busiest(top: &[Top], width: usize, height: usize, theme: Theme) -> Vec<Line<'static>> {
    if height < 2 {
        return Vec::new();
    }
    let columns = list_columns(width);
    let cell = width.saturating_sub(1) / columns;
    let name = cell.saturating_sub(26).max(4);
    let rows = height - 1;
    let title = format!(
        "{:>7} {:>7} {:>8}  {:<name$}",
        "pid", "cpu", "memory", "process"
    );
    let mut lines = vec![Line::styled(
        format!(" {}", title.repeat(columns)),
        theme.muted(),
    )];
    lines.extend((0..rows.min(top.len())).map(|row| {
        let mut line = vec![Span::raw(" ")];
        for process in top.iter().skip(row).step_by(rows).take(columns) {
            let text = truncate(&process.name, name, theme.ascii);
            let pad = name - text.width();
            line.extend([
                Span::styled(format!("{:>7} ", process.pid), theme.muted()),
                Span::styled(
                    format!("{:>6.1}%", process.cpu),
                    theme.accent(theme.usage(Some(f64::from(process.cpu) / 100.0))),
                ),
                Span::styled(format!(" {:>8}  ", brief(process.rss)), theme.muted()),
                Span::styled(text, theme.accent(theme.text)),
                Span::raw(" ".repeat(pad)),
            ]);
        }
        Line::from(line)
    }));
    lines
}

/// What a graph counts.
#[derive(Clone, Copy)]
enum Unit {
    Percent,
    Speed,
    Watts,
}

/// The last minute in what is left of the panel: the CPUs, and with more room the network and
/// the disks.
fn past(frame: &mut Frame<'_>, area: Rect, peer: &Peer, monitor: &Monitor, theme: Theme) {
    if area.height == 0 || area.width < 12 {
        return;
    }
    let now = monitor.started.elapsed();
    let mut graphs = vec![
        ("cpu", theme.cpu, &peer.busy, Unit::Percent),
        ("net", theme.network, &peer.network, Unit::Speed),
        ("disk", theme.disk, &peer.disk, Unit::Speed),
    ];
    if (peer.sample.as_ref()).is_some_and(|(_, sample)| sample.wall.is_some()) {
        graphs.insert(1, ("wall", theme.gpu, &peer.wall, Unit::Watts));
    }
    let count = match area.height {
        0..3 => 1,
        height => height.min(graphs.len() as u16),
    };
    // With two rows or more for each, one of them is a divider.
    let divided = area.height >= 2 * count && count > 1;
    let mut top = area.y;
    for (index, (name, color, series, unit)) in graphs.into_iter().enumerate().take(count.into()) {
        let index = index as u16;
        let height = area.height / count + u16::from(index < area.height % count);
        let values = filled(series.bins(now));
        let peak = values.iter().flatten().copied().max().unwrap_or(0);
        let amount = |value: u64| match unit {
            Unit::Percent => format!("{value}%"),
            Unit::Speed => speed(value),
            Unit::Watts => format!("{value} W"),
        };
        let graph_area = if divided {
            let mut title = vec![Span::styled(name, theme.accent(theme.text))];
            if let Some(now) = values.last().copied().flatten() {
                title.push(Span::styled(
                    format!("  {}", amount(now)),
                    theme.accent(color),
                ));
            }
            title.push(Span::styled(
                format!("  peak {}", amount(peak)),
                theme.muted(),
            ));
            let line = divider(title, area.width.into(), theme);
            frame.render_widget(line, Rect::new(area.x, top, area.width, 1));
            Rect::new(area.x + 1, top + 1, area.width - 2, height - 1)
        } else {
            let label = Rect::new(area.x, top, 7, height);
            let name = if count == 1 { "past" } else { name };
            frame.render_widget(Line::styled(format!(" {name}"), theme.muted()), label);
            Rect::new(area.x + 7, top, area.width - 8, height)
        };
        let (max, color_max) = match unit {
            Unit::Percent => (100, 100),
            Unit::Speed => (peak.max(1024), peak.max(1024)),
            // From nothing to the next hundred, coloured as if a kilowatt were a lot.
            Unit::Watts => (peak.max(1).next_multiple_of(100), 1000),
        };
        let graph = History {
            values: &values,
            max,
            color_max: color_max as f64,
            theme,
            // A line would be lost in so few rows.
            symbol: match monitor.config.view.graphs[0] {
                symbol if graph_area.height >= 2 || symbol == GraphSymbol::Tty => symbol,
                _ => GraphSymbol::Block,
            },
        };
        frame.render_widget(graph, graph_area);
        top += height;
    }
}

/// Samples come a little more than a second apart, so now and then a second has none. Up to three
/// of those show what came before; more is a gap.
fn filled(mut values: Vec<Option<u64>>) -> Vec<Option<u64>> {
    let mut before = (None, 0);
    for value in &mut values {
        before = match *value {
            Some(_) => (*value, 0),
            None if before.1 < 3 => (before.0, before.1 + 1),
            None => (None, 0),
        };
        *value = before.0;
    }
    values
}

/// `text` in lines of at most `width` columns, broken at spaces where it can be.
fn wrapped(text: &str, width: usize, ascii: bool) -> Vec<String> {
    let mut lines = vec![String::new()];
    for word in text.split_whitespace() {
        let word = truncate(word, width, ascii);
        let line = lines.last_mut().expect("never empty");
        if line.is_empty() {
            *line = word;
        } else if line.width() + 1 + word.width() <= width {
            line.push(' ');
            line.push_str(&word);
        } else {
            lines.push(word);
        }
    }
    lines
}

/// Use of all its CPUs, in percent.
pub(super) fn busy(host: &HostStats) -> Option<u64> {
    let sum: u64 = host.cpus.iter().map(|&value| u64::from(value)).sum();
    let count = host.cpus.len() as u64;
    (count > 0).then(|| (sum + count / 2) / count)
}

fn used(host: &HostStats) -> u64 {
    host.mem_total.saturating_sub(host.mem_available)
}

fn arrows(theme: Theme) -> (&'static str, &'static str) {
    if theme.ascii {
        ("in ", "out ")
    } else {
        ("↓", "↑")
    }
}

fn speed(bytes_per_second: u64) -> String {
    rate(Some(bytes_per_second as f64))
}

const UNITS: [&str; 6] = ["B", "KiB", "MiB", "GiB", "TiB", "PiB"];

fn unit(bytes: u64) -> usize {
    (bytes.max(1).ilog2() as usize / 10).min(UNITS.len() - 1)
}

/// `35.8 / 61.9 GiB`
fn pair(part: u64, whole: u64) -> String {
    let unit = unit(whole);
    let amount = part as f64 / (1u64 << (unit * 10)) as f64;
    format!("{amount:.1} / {}", size(whole))
}

fn size(bytes: u64) -> String {
    let unit = unit(bytes);
    let amount = bytes as f64 / (1u64 << (unit * 10)) as f64;
    match unit {
        0 => format!("{bytes} B"),
        _ => format!("{amount:.1} {}", UNITS[unit]),
    }
}

fn brief(bytes: u64) -> String {
    let unit = unit(bytes);
    let amount = bytes as f64 / (1u64 << (unit * 10)) as f64;
    match amount {
        100.0.. => format!("{amount:.0} {}", UNITS[unit]),
        _ => format!("{amount:.1} {}", UNITS[unit]),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;
    use x_hosts::stats::{DiskBusy, NetLink, Temp};

    fn sample() -> Summary {
        let sensor = |label: &str, celsius| Temp {
            label: label.into(),
            celsius,
            count: 1,
        };
        let card = |memory| GpuStats {
            device: "card".into(),
            load_percent: Some(5),
            temp_c: Some(41.0),
            watts: Some(21.0),
            memory_used: Some(memory / 2),
            memory_total: Some(memory),
        };
        let machine = HostSample {
            host: HostStats {
                cpus: (0..32).map(|i| i * 3).collect(),
                cpu_mhz: vec![4995; 32],
                mhz: Some(4995),
                temp_c: Some(96.0),
                load: [75.0, 74.3, 64.5],
                mem_total: 64 << 30,
                mem_available: 16 << 30,
                swap_total: 8 << 30,
                swap_free: 6 << 30,
                net_rx: 3 << 20,
                disk_write: 5 << 20,
                uptime_secs: 90_000,
                temps: vec![
                    sensor("cpu", 96.0),
                    sensor("ccd1", 98.0),
                    sensor("gpu", 41.0),
                    sensor("nvme0", 55.0),
                    sensor("dimm", 49.0),
                ],
                psi: Some([49.0, 0.0, 6.4]),
                procs_running: 70,
                procs_total: 7304,
                mem_cached: 8 << 30,
                zfs_arc: Some(9 << 30),
                top_net: Some(NetLink {
                    name: "eth0".into(),
                    mbps: Some(10_000),
                    rx: 1,
                    tx: 1,
                }),
                top_disk: Some(DiskBusy {
                    name: "sdq".into(),
                    busy: 99,
                }),
                disks: 19,
                cores: 16,
                cores_total: 16,
                cpu_watts: Some(140.0),
                ..Default::default()
            },
            gpus: vec![card(512 << 20), card(16 << 30)],
        };
        Summary {
            machine,
            top: Vec::new(),
            wall: Some(crate::model::Wall {
                watts: 505.4,
                today_wh: Some(4061.7),
                month_wh: Some(92_779.5),
            }),
        }
    }

    fn text(width: usize, height: usize) -> Vec<String> {
        let theme = Theme::new(&Config::default());
        let lines = readings(&sample(), width, height, theme);
        let lines: Vec<String> = lines.iter().map(ToString::to_string).collect();
        assert!(lines.len() <= height, "{width}x{height}: {lines:#?}");
        for line in &lines {
            assert!(
                line.trim_end().width() <= width,
                "{width}x{height}: {line:?}"
            );
        }
        lines
    }

    #[test]
    fn a_large_panel_shows_all_there_is() {
        let all = text(90, 40).join("\n");
        for part in [
            "load 75.0 74.3 64.5",
            "cpu 96°C",
            "dimm 49°C",
            "31 ",
            " 93%",
            "5.0G",
            "8.0 / 16.0 GiB",
            "gpu2",
            "cpu 140 W",
            "wall  505 W  today 4.1 kWh  month 92.8 kWh",
            "48.0 / 64.0 GiB  cache 8.0 GiB",
            "2.0 / 8.0 GiB  ARC 9.0 GiB",
            "eth0 10G",
            "sdq 99% of 19",
            "wait  cpu 49%  mem 0%  io 6%",
            "16, 32 threads  4995 MHz",
            "70 of 7304 tasks running",
        ] {
            assert!(all.contains(part), "{part:?} in\n{all}");
        }
    }

    #[test]
    fn a_small_panel_keeps_what_matters() {
        // 32 numbered CPUs in five columns are seven lines.
        let screen = text(61, 17).join("\n");
        for part in ["31 ", "temp", "gpu", "mem", "net", "disk", "wait", "swap"] {
            assert!(screen.contains(part), "{part:?} in\n{screen}");
        }
        let tight = text(61, 7);
        assert_eq!(tight.len(), 7);
        let tight = tight.join("\n");
        for part in [" cpu ", "temp", " gpu ", " mem ", " net ", " disk "] {
            assert!(tight.contains(part), "{part:?} in\n{tight}");
        }
        // Whatever the size, nothing overflows it.
        for width in 10..120 {
            for height in 0..30 {
                if width >= 42 {
                    text(width, height);
                } else {
                    let theme = Theme::new(&Config::default());
                    assert!(readings(&sample(), width, height, theme).len() <= height);
                }
            }
        }
    }

    #[test]
    fn processes_fill_columns_and_never_overflow() {
        let theme = Theme::new(&Config::default());
        let top: Vec<Top> = (0..40)
            .map(|i| Top {
                pid: 4_000_000 + i,
                name: format!("解析-process-{i}-with-a-long-name"),
                cpu: 3200.0 - i as f32,
                rss: 1000 << 20,
            })
            .collect();
        let lines = busiest(&top, 80, 6, theme);
        let lines: Vec<String> = lines.iter().map(ToString::to_string).collect();
        assert_eq!(lines.len(), 6);
        assert!(lines[1].contains("4000000") && lines[1].contains("4000005"));
        for width in 34..200 {
            for line in busiest(&top, width, 12, theme) {
                assert!(line.width() <= width, "{width}: {line}");
            }
        }
        assert!(busiest(&top, 80, 1, theme).is_empty());
    }

    #[test]
    fn short_gaps_are_filled() {
        let gaps = vec![None, Some(5), None, None, None, None, Some(1)];
        let expected = [None, Some(5), Some(5), Some(5), Some(5), None, Some(1)];
        assert_eq!(filled(gaps), expected);
    }

    #[test]
    fn panels_share_the_screen() {
        let area = |width, height| Rect::new(0, 0, width, height);
        assert_eq!(grid(area(193, 50), 3), (3, 1));
        assert_eq!(grid(area(130, 36), 3), (3, 1));
        assert_eq!(grid(area(130, 60), 3), (2, 2));
        assert_eq!(grid(area(80, 24), 3), (1, 2));
        assert_eq!(grid(area(80, 24), 1), (1, 1));
        assert_eq!(grid(area(10, 3), 5), (1, 1));
    }
}
