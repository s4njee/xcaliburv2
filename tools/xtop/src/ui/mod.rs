mod drives;
pub mod layout;
pub mod widgets;

use crate::{
    app::{App, ClickAction, Focus, Overlay, Sort},
    config::NetworkScale,
    model::{memory, safe_text, truncate},
    theme::Theme,
};
use layout::{Areas, Mode, inset, popup};
use ratatui::{
    Frame,
    layout::{Alignment, Constraint, Rect},
    style::Style,
    text::{Line, Span},
    widgets::{Block, Cell, Clear, Paragraph, Row, Table, Wrap},
};
use widgets::{History, meter, panel};

pub fn draw(frame: &mut Frame, app: &mut App) {
    let area = frame.area();
    app.viewport = area;
    let theme = app.theme;
    frame.render_widget(Block::default().style(theme.base()), area);
    app.table_rows = Rect::default();
    app.hit_regions.clear();
    if area.width == 0 || area.height == 0 {
        return;
    }
    let areas = Areas::with_boxes(area, app.config.layout, app.config.view.boxes);
    draw_header(frame, areas.header, app);
    if areas.mode == Mode::Tiny {
        let lines = vec![
            Line::from("Terminal too small"),
            Line::from("Resize to at least 40 x 12"),
            Line::from("q / Ctrl+C to quit"),
        ];
        let body = Rect::new(
            area.x,
            area.y + area.height.min(2),
            area.width,
            area.height.saturating_sub(3),
        );
        frame.render_widget(
            Paragraph::new(lines)
                .style(theme.muted())
                .alignment(Alignment::Center),
            body,
        );
        return;
    }
    draw_cpu(frame, areas.cpu, app, areas.mode);
    if areas.mode != Mode::Process {
        draw_gpu(frame, areas.gpu, app);
        draw_memory(frame, areas.memory, app);
        draw_disk(frame, areas.disk, app);
        draw_network(frame, areas.network, app);
    }
    draw_processes(frame, areas.processes, app);
    draw_footer(frame, areas.footer, app);
    if let Some(overlay) = app.overlay {
        match overlay {
            Overlay::Help => draw_help(frame, area, app),
            Overlay::Detail => draw_detail(frame, area, app),
            Overlay::Settings => draw_settings(frame, area, app),
            Overlay::Action => draw_action(frame, area, app),
            Overlay::Preset => {
                let target = popup(area, 60, 7);
                frame.render_widget(Clear, target);
                let block = panel(
                    "save named layout / Enter save / Esc cancel".into(),
                    theme.cpu,
                    true,
                    theme,
                );
                let inner = inset(block.inner(target), 1, 0);
                frame.render_widget(block, target);
                line(
                    frame,
                    inner,
                    1,
                    Line::from(truncate(
                        &app.preset_name,
                        inner.width as usize,
                        theme.ascii,
                    ))
                    .style(theme.base()),
                );
            }
        }
    } else if app.expanded && app.focus != Focus::Processes {
        if app.shows_drives() {
            // All of the screen but its first and last line.
            drives::draw(frame, inset(area, 0, 1), app);
            return;
        }
        let target = popup(area, 80, 28);
        frame.render_widget(Clear, target);
        match app.focus {
            Focus::Cpu => draw_cpu(frame, target, app, Mode::Compact),
            Focus::Gpu => draw_gpu(frame, target, app),
            Focus::Memory => draw_memory(frame, target, app),
            Focus::Disk => draw_disk(frame, target, app),
            Focus::Network => draw_network(frame, target, app),
            Focus::Processes => {}
        }
    }
}

fn line(frame: &mut Frame, area: Rect, y: u16, value: Line<'_>) {
    if y < area.height && area.width > 0 {
        frame.render_widget(
            Paragraph::new(value),
            Rect::new(area.x, area.y + y, area.width, 1),
        );
    }
}

fn draw_header(frame: &mut Frame, area: Rect, app: &mut App) {
    let theme = app.theme;
    let badge = if app.paused {
        "PROCS PAUSED "
    } else if app.snapshot.fixture {
        if area.width >= 60 {
            "FIXTURE DATA "
        } else {
            "FIXTURES "
        }
    } else if app.snapshot.status.starts_with("sampler error") {
        "ERROR "
    } else if app.snapshot.captured.is_none() {
        "STARTING "
    } else if app
        .snapshot
        .age()
        .is_some_and(|age| age > app.config.interval * 3)
    {
        "STALE "
    } else {
        "LIVE "
    };
    let badge_width = badge.len().min(area.width as usize) as u16;
    let left_width = area.width.saturating_sub(badge_width) as usize;
    let left = if area.width >= 40 {
        // Keep the active palette visible before optional shortcuts on narrow screens.
        let mut label = format!(" xtop  t:{}", app.config.themes.name());
        if !app.snapshot.fixture {
            label.push_str(&format!(
                "  {:.1}s  {} {}",
                app.config.interval.as_secs_f64(),
                app.snapshot.system.hostname,
                clock()
            ));
        }
        let hints = if app.nested && left_width >= label.len() + 29 {
            "   ? help  esc back  q quit"
        } else if left_width >= label.len() + 40 {
            "   / filter  ? help  enter inspect  q quit"
        } else if left_width >= label.len() + 26 {
            "   / filter  ? help  q quit"
        } else if left_width >= label.len() + 8 {
            "  q quit"
        } else {
            ""
        };
        format!("{label}{hints}")
    } else {
        " xtop   q quit".to_owned()
    };
    let mut left = left;
    if area.width >= 150 {
        left = format!(" xtop t:{} ", app.config.themes.name());
        for (i, key) in [
            (0, "1 cpu"),
            (2, "2 mem"),
            (3, "3 disk"),
            (4, "4 net"),
            (1, "5 gpu"),
        ] {
            let x = area.x + left.len() as u16;
            let text = format!("[{key}] ");
            app.hit_regions.push((
                Rect::new(x, area.y, text.len() as u16, 1),
                ClickAction::Box(i),
            ));
            left.push_str(&text);
        }
        for (back, text) in [(true, "[-]"), (false, "[+]")] {
            let x = area.x + left.len() as u16;
            app.hit_regions.push((
                Rect::new(x, area.y, text.len() as u16, 1),
                ClickAction::Interval(back),
            ));
            left.push_str(text);
        }
        left.push_str(&format!(
            " {:.1}s {} {}",
            app.config.interval.as_secs_f64(),
            app.snapshot.system.hostname,
            if app.snapshot.fixture {
                "12:34:56".into()
            } else {
                clock()
            }
        ));
        if left.len() + 17 <= left_width {
            left.push_str(if app.nested {
                "  esc back q quit"
            } else {
                "  ? help q quit"
            });
        }
    }
    frame.render_widget(
        Paragraph::new(left).style(theme.accent(theme.cpu)),
        Rect::new(
            area.x,
            area.y,
            area.width.saturating_sub(badge_width),
            area.height,
        ),
    );
    frame.render_widget(
        Paragraph::new(badge)
            .style(theme.muted())
            .alignment(Alignment::Right),
        Rect::new(area.right() - badge_width, area.y, badge_width, area.height),
    );
}

fn draw_footer(frame: &mut Frame, area: Rect, app: &App) {
    let theme = app.theme;
    if let Some(notice) = app.filter_error.as_ref().or(app.notice.as_ref()) {
        frame.render_widget(
            Paragraph::new(safe_text(notice)).style(theme.accent(theme.gpu)),
            area,
        );
        return;
    }
    if app.config.debug && !app.searching {
        let mut text = format!(" {}ms", app.snapshot.collection_ms);
        for (stage, micros) in &app.snapshot.stages {
            text.push_str(&format!(" | {stage} {:.1}", *micros as f64 / 1000.0));
        }
        frame.render_widget(Paragraph::new(text).style(theme.muted()), area);
        return;
    }
    if app.searching || !app.query.is_empty() {
        let prefix = if app.searching { "/ " } else { "filter: " };
        let available = area.width.saturating_sub(25) as usize;
        let query = truncate(&app.query, available, theme.ascii);
        let text = format!(
            "{prefix}{query}  [{} matches / {:?}]",
            app.visible.len(),
            app.config.view.filter
        );
        frame.render_widget(Paragraph::new(text).style(theme.accent(theme.cpu)), area);
        if app.searching && area.width > 2 && app.overlay.is_none() {
            use unicode_width::UnicodeWidthStr;
            let cursor =
                (prefix.width() + query.width()).min(area.width.saturating_sub(1) as usize) as u16;
            frame.set_cursor_position((area.x + cursor, area.y));
        }
    } else {
        let text = if !app.snapshot.fixture {
            let age = app.snapshot.age().map_or_else(
                || {
                    if app.snapshot.captured.is_none() {
                        "waiting"
                    } else {
                        "clock adjusted"
                    }
                    .into()
                },
                |age| format!("{:.1}s old", age.as_secs_f64()),
            );
            format!(
                " {} processes | {:.1}s interval | {} | {} | {}ms collection",
                app.visible.len(),
                app.config.interval.as_secs_f64(),
                app.snapshot.status,
                age,
                app.snapshot.collection_ms
            )
        } else if area.width >= 100 {
            format!(
                " {} fixture processes  |  static sample  |  60s histories  |  tab focus  1-5 panels  c/m/d sort",
                app.visible.len()
            )
        } else {
            format!(
                " {} fixtures  |  tab focus  |  c/m/d sort",
                app.visible.len()
            )
        };
        frame.render_widget(Paragraph::new(text).style(theme.muted()), area);
    }
}

fn draw_cpu(frame: &mut Frame, area: Rect, app: &App, mode: Mode) {
    let theme = app.theme;
    let total_color = theme.usage(app.snapshot.cpu_total.map(|value| value / 100.0));
    if area.height <= 2 {
        line(
            frame,
            area,
            0,
            Line::from({
                let mut spans = Vec::new();
                if app.config.view.boxes[0] {
                    spans.extend([
                        Span::styled(" CPU ", theme.accent(theme.cpu)),
                        Span::styled(cpu_usage(app), theme.accent(total_color)),
                    ]);
                }
                if app.config.view.boxes[1] {
                    spans.extend([
                        Span::styled("  GPU ", theme.accent(theme.gpu)),
                        Span::styled(
                            gpu_usage(app),
                            theme.accent(
                                theme.usage(app.snapshot.gpu.utilization.map(|v| v as f64 / 100.0)),
                            ),
                        ),
                    ]);
                }
                spans
            }),
        );
        line(
            frame,
            area,
            1,
            if app.config.view.boxes[2] {
                let stats = &app.snapshot.memory_stats;
                Line::from(vec![
                    Span::raw(" MEM "),
                    Span::styled(
                        memory_summary(app, false),
                        theme.accent(theme.usage(used_ratio(stats.used, stats.total))),
                    ),
                    Span::raw("   tab / z detail"),
                ])
            } else {
                Line::from(" tab / z resource detail")
            }
            .style(theme.muted()),
        );
        return;
    }
    let block = panel("1 cpu".into(), theme.cpu, app.focus == Focus::Cpu, theme).title_top(
        Line::from(if app.snapshot.system.uptime > 0 {
            let wall = match app.snapshot.wall {
                Some(wall) if area.width >= 60 => format!(" wall {:.0} W /", wall.watts),
                _ => String::new(),
            };
            format!(
                "{wall} load {:.1}/{:.1}/{:.1} / up {} ",
                app.snapshot.system.load[0],
                app.snapshot.system.load[1],
                app.snapshot.system.load[2],
                duration(app.snapshot.system.uptime)
            )
        } else {
            format!(" {} logical cores ", app.snapshot.cores.len())
        })
        .right_aligned()
        .style(theme.muted()),
    );
    let inner = inset(block.inner(area), 1, 0);
    let sensor = cpu_sensors(app);
    let block = if !sensor.is_empty() {
        block.title_bottom(Line::from(sensor).right_aligned().style(theme.muted()))
    } else {
        block
    };
    frame.render_widget(block, area);
    if inner.width == 0 || inner.height == 0 {
        return;
    }
    if app.config.view.cores {
        let rows = inner.height.max(1) as usize;
        let columns = app.snapshot.cores.len().div_ceil(rows).max(1);
        let width = inner.width / columns as u16;
        for (i, value) in app.snapshot.cores.iter().enumerate() {
            let cell = Rect::new(
                inner.x + (i / rows) as u16 * width,
                inner.y + (i % rows) as u16,
                width.saturating_sub(1),
                1,
            );
            let ratio = app.snapshot.cpu_total.map(|_| *value as f64 / 100.0);
            let label = ratio.map_or_else(|| " --% ".into(), |_| format!("{value:3}% "));
            let label_width = 3 + label.len() as u16;
            line(
                frame,
                cell,
                0,
                Line::from(vec![
                    Span::styled(format!("{i:02} "), theme.base()),
                    Span::styled(label, theme.accent(theme.usage(ratio))),
                ]),
            );
            let meter_width = cell.width.saturating_sub(label_width).min(6);
            if let Some(ratio) = ratio {
                line(
                    frame,
                    Rect::new(cell.x + cell.width.min(label_width), cell.y, meter_width, 1),
                    0,
                    meter(ratio, meter_width as usize, theme),
                );
            }
            let g = Rect::new(
                cell.x + cell.width.min(label_width + meter_width + 1),
                cell.y,
                cell.width.saturating_sub(label_width + meter_width + 1),
                1,
            );
            if let Some(history) = app.snapshot.core_histories.get(i) {
                frame.render_widget(
                    History {
                        values: history,
                        max: 100,
                        color_max: 100.0,
                        theme,
                        symbol: app.config.view.graphs[0],
                    },
                    g,
                );
            }
        }
        return;
    }
    let cores_width = if mode == Mode::Full {
        40.min(inner.width / 2)
    } else {
        23.min(inner.width / 2)
    };
    let history = Rect::new(
        inner.x,
        inner.y,
        inner.width.saturating_sub(cores_width + 2),
        inner.height,
    );
    let cores = Rect::new(history.right() + 2, inner.y, cores_width, inner.height);
    line(
        frame,
        history,
        0,
        Line::from(vec![
            Span::styled("total ", theme.muted()),
            Span::styled(cpu_usage(app), theme.value(total_color)),
            Span::styled(
                if history.width >= 30 {
                    "  range 0-100%"
                } else {
                    ""
                },
                theme.muted(),
            ),
        ]),
    );
    if history.height > 2 {
        let graph = Rect::new(history.x, history.y + 1, history.width, history.height - 2);
        frame.render_widget(
            History {
                values: &app.snapshot.cpu,
                max: 100,
                color_max: 100.0,
                theme,
                symbol: app.config.view.graphs[0],
            },
            graph,
        );
        line(
            frame,
            history,
            history.height - 1,
            Line::from(if history.width >= 20 {
                "-60s / 0-100%"
            } else {
                "-60s"
            })
            .style(theme.muted()),
        );
        frame.render_widget(
            Paragraph::new("now")
                .style(theme.muted())
                .alignment(Alignment::Right),
            Rect::new(history.x, history.bottom() - 1, history.width, 1),
        );
    }
    if mode == Mode::Full && cores.height >= 6 {
        let rows = cores.height.saturating_sub(3).max(1) as usize;
        let columns = app.snapshot.cores.len().div_ceil(rows).max(2);
        let column_width = cores.width / columns as u16;
        for (i, value) in app.snapshot.cores.iter().enumerate() {
            let cell = Rect::new(
                cores.x + (i / rows) as u16 * column_width,
                cores.y + (i % rows) as u16,
                column_width.saturating_sub(1),
                1,
            );
            let mut content = vec![Span::styled(format!("{i} "), theme.muted())];
            if app.snapshot.cpu_total.is_some() {
                let ratio = *value as f64 / 100.0;
                content.extend(meter(ratio, cell.width.saturating_sub(7) as usize, theme).spans);
                content.push(Span::styled(
                    format!(" {value:>3}%"),
                    theme.accent(theme.usage(Some(ratio))),
                ));
            } else {
                content.push(Span::styled("--", theme.muted()));
            }
            frame.render_widget(Paragraph::new(Line::from(content)), cell);
        }
        line(
            frame,
            cores,
            rows as u16 + 1,
            Line::from(vec![
                Span::raw("user "),
                usage_percent(app.snapshot.cpu_user, theme),
                Span::raw(" sys "),
                usage_percent(app.snapshot.cpu_system, theme),
            ])
            .style(theme.muted()),
        );
        line(
            frame,
            cores,
            rows as u16 + 2,
            Line::from(vec![
                Span::raw(format!("idle {} io ", percent(app.snapshot.cpu_idle))),
                usage_percent(app.snapshot.cpu_iowait, theme),
            ])
            .style(theme.muted()),
        );
    } else {
        line(
            frame,
            cores,
            0,
            Line::from(vec![
                Span::raw("user   "),
                usage_percent(app.snapshot.cpu_user, theme),
            ])
            .style(theme.base()),
        );
        line(
            frame,
            cores,
            1,
            Line::from(vec![
                Span::raw("system "),
                usage_percent(app.snapshot.cpu_system, theme),
            ])
            .style(theme.base()),
        );
        line(
            frame,
            cores,
            2,
            Line::from(format!("idle   {}", percent(app.snapshot.cpu_idle))).style(theme.muted()),
        );
    }
}

fn gpu_usage(app: &App) -> String {
    app.snapshot
        .gpu
        .utilization
        .map_or_else(|| "unavailable".into(), |value| format!("{value}%"))
}

fn gpu_extras(gpu: &crate::model::Gpu, theme: Theme) -> Vec<Span<'static>> {
    let mut extras = Vec::new();
    if let Some(t) = gpu.temperature_c {
        let reading = if theme.ascii {
            format!("  {t:.0}C")
        } else {
            format!("  {t:.0}°C")
        };
        extras.push(Span::styled(
            reading,
            theme.accent(theme.usage(Some(temperature_ratio(t)))),
        ));
    }
    if let Some(bytes) = gpu.memory_used
        && gpu.memory_total.is_none()
    {
        extras.push(Span::styled(
            format!("  mem {:.1} GiB", bytes as f64 / 1073741824.0),
            theme.muted(),
        ));
    }
    if let Some(w) = gpu.power_w {
        extras.push(Span::styled(format!("  {w:.0}W"), theme.muted()));
    }
    if let Some(mhz) = gpu.clock_mhz {
        extras.push(Span::styled(format!("  {mhz}MHz"), theme.muted()));
    }
    if let Some(v) = gpu.encoder {
        extras.push(Span::styled(
            format!("  enc {v}%"),
            theme.accent(theme.usage(Some(v as f64 / 100.0))),
        ));
    }
    if let Some(v) = gpu.decoder {
        extras.push(Span::styled(
            format!("  dec {v}%"),
            theme.accent(theme.usage(Some(v as f64 / 100.0))),
        ));
    }
    extras
}

fn draw_gpu(frame: &mut Frame, area: Rect, app: &App) {
    let count = app.snapshot.gpus.len();
    if app.config.view.all_gpus && count > 1 && area.width as usize >= count * 30 {
        let width = area.width / count as u16;
        for (i, gpu) in app.snapshot.gpus.iter().enumerate() {
            let x = area.x + i as u16 * width;
            let r = Rect::new(
                x,
                area.y,
                if i + 1 == count {
                    area.right() - x
                } else {
                    width.saturating_sub(1)
                },
                area.height,
            );
            draw_gpu_reading(frame, r, app, gpu, i, count);
        }
    } else {
        draw_gpu_reading(frame, area, app, &app.snapshot.gpu, app.gpu_index, count);
    }
}
fn draw_gpu_reading(
    frame: &mut Frame,
    area: Rect,
    app: &App,
    gpu: &crate::model::Gpu,
    index: usize,
    count: usize,
) {
    let theme = app.theme;
    let title = if count > 1 {
        format!("5 gpu {}/{count}", index % count + 1)
    } else {
        "5 gpu".into()
    };
    let name_width = (area.width as usize)
        .saturating_sub(title.len() + 10)
        .clamp(8, 32);
    let block = panel(title, theme.gpu, app.focus == Focus::Gpu, theme).title_top(
        Line::from(format!(
            " {} ",
            truncate(&gpu.name, name_width, theme.ascii)
        ))
        .right_aligned()
        .style(theme.muted()),
    );
    let inner = inset(block.inner(area), 1, 0);
    frame.render_widget(block, area);
    let mut first = vec![
        Span::styled("utilization ", theme.muted()),
        Span::styled(
            gpu.utilization
                .map_or_else(|| "unavailable".into(), |v| format!("{v}%")),
            theme.value(theme.usage(gpu.utilization.map(|v| v as f64 / 100.0))),
        ),
    ];
    let mut used = first.iter().map(|s| s.width()).sum::<usize>();
    for extra in gpu_extras(gpu, theme) {
        if used + extra.width() > inner.width as usize {
            continue;
        }
        used += extra.width();
        first.push(extra);
    }
    if count > 1 && used + 9 <= inner.width as usize {
        first.push(Span::styled("  g next", theme.muted()));
    }
    line(frame, inner, 0, Line::from(first));
    let Some(usage) = gpu.utilization else {
        line(
            frame,
            inner,
            1,
            Line::from("No GPU measurement").style(theme.muted()),
        );
        line(
            frame,
            inner,
            2,
            Line::from(truncate(&gpu.status, inner.width as usize, theme.ascii))
                .style(theme.muted()),
        );
        return;
    };
    let vram = gpu
        .memory_used
        .zip(gpu.memory_total)
        .filter(|(_, t)| *t > 0);
    let mut graph_start = if inner.height >= 6 {
        line(
            frame,
            inner,
            1,
            meter(usage as f64 / 100.0, inner.width as usize, theme),
        );
        2
    } else {
        1
    };
    if let Some((vram_used, vram_total)) = vram
        && inner.height >= 8
    {
        let label = format!(
            "vram {:.1}/{:.1} GiB ",
            vram_used as f64 / 1073741824.0,
            vram_total as f64 / 1073741824.0
        );
        let width = (inner.width as usize).saturating_sub(label.len());
        let ratio = vram_used as f64 / vram_total as f64;
        let mut spans = vec![Span::styled(label, theme.accent(theme.usage(Some(ratio))))];
        spans.extend(meter(ratio, width, theme).spans);
        line(frame, inner, graph_start, Line::from(spans));
        graph_start += 1;
    }
    if inner.height > graph_start + 1 {
        frame.render_widget(
            History {
                values: &gpu.history,
                max: 100,
                color_max: 100.0,
                theme,
                symbol: app.config.view.graphs[1],
            },
            Rect::new(
                inner.x,
                inner.y + graph_start,
                inner.width,
                inner.height - graph_start - 1,
            ),
        );
        line(
            frame,
            inner,
            inner.height - 1,
            Line::from("-60s / 0-100%").style(theme.muted()),
        );
        frame.render_widget(
            Paragraph::new("now")
                .style(theme.muted())
                .alignment(Alignment::Right),
            Rect::new(inner.x, inner.bottom() - 1, inner.width, 1),
        );
    }
}

fn kv<'a>(
    frame: &mut Frame,
    area: Rect,
    y: u16,
    label: &str,
    value: impl Into<Span<'a>>,
    theme: Theme,
) {
    if y >= area.height || area.width == 0 {
        return;
    }
    frame.render_widget(
        Paragraph::new(" ".repeat(area.width as usize)).style(theme.base()),
        Rect::new(area.x, area.y + y, area.width, 1),
    );
    let value = value.into();
    let value_width = (value.width() as u16).min(area.width);
    let label_area = Rect::new(
        area.x,
        area.y + y,
        area.width.saturating_sub(value_width + 1),
        1,
    );
    frame.render_widget(
        Paragraph::new(truncate(label, label_area.width as usize, theme.ascii))
            .style(theme.muted()),
        label_area,
    );
    frame.render_widget(
        Paragraph::new(Line::from(value))
            .style(theme.base())
            .alignment(Alignment::Right),
        Rect::new(area.right() - value_width, area.y + y, value_width, 1),
    );
}

fn used_ratio(used: Option<u64>, total: Option<u64>) -> Option<f64> {
    used.zip(total.filter(|&total| total > 0))
        .map(|(used, total)| used as f64 / total as f64)
}

pub(crate) fn temperature_ratio(celsius: f64) -> f64 {
    // Ramp from green at 40°C or cooler to red at 85°C.
    (celsius - 40.0) / (85.0 - 40.0) * 0.85
}

fn io_scale(direction: u64, overall: u64) -> u64 {
    if direction > 0 { direction } else { overall }.max(1024)
}

fn process_io_scale(app: &App) -> f64 {
    let disk = &app.snapshot.disk_stats;
    if disk.scale == 0 && disk.read_scale == 0 && disk.write_scale == 0 {
        return 0.0;
    }
    let read = io_scale(disk.read_scale, disk.scale);
    let write = io_scale(disk.write_scale, disk.scale);
    (read as f64 + write as f64) / 1048576.0
}

fn ram_mib(app: &App) -> f64 {
    app.snapshot.memory_stats.total.unwrap_or(0) as f64 / 1048576.0
}

fn percent(value: Option<f64>) -> String {
    value.map_or_else(|| "--".into(), |value| format!("{value:.1}%"))
}

fn usage_percent(value: Option<f64>, theme: Theme) -> Span<'static> {
    Span::styled(
        percent(value),
        theme.accent(theme.usage(value.map(|v| v / 100.0))),
    )
}

fn cpu_usage(app: &App) -> String {
    app.snapshot
        .cpu_total
        .map_or_else(|| "warming".into(), |value| format!("{value:.1}%"))
}

fn memory_summary(app: &App, spaced: bool) -> String {
    let memory = &app.snapshot.memory_stats;
    match memory.used.zip(memory.total) {
        Some((used, total)) => format!(
            "{:.1}{}{:.0} GiB",
            used as f64 / 1073741824.0,
            if spaced { " / " } else { "/" },
            total as f64 / 1073741824.0
        ),
        None => "unavailable".into(),
    }
}

pub(crate) fn bytes(value: Option<u64>, ascii: bool) -> String {
    memory(value.map(|v| v / 1048576), ascii)
}

pub(crate) fn rate(value: Option<f64>) -> String {
    match value {
        Some(v) if v >= 1048576.0 => format!("{:.1} MiB/s", v / 1048576.0),
        Some(v) if v >= 1024.0 => format!("{:.1} KiB/s", v / 1024.0),
        Some(v) => format!("{v:.0} B/s"),
        None => "--".into(),
    }
}

fn draw_memory(frame: &mut Frame, area: Rect, app: &App) {
    let theme = app.theme;
    let stats = &app.snapshot.memory_stats;
    let block = panel(
        "2 memory".into(),
        theme.memory,
        app.focus == Focus::Memory,
        theme,
    )
    .title_bottom(
        Line::from(format!(
            " {} ",
            stats.pressure.as_deref().unwrap_or("pressure unavailable")
        ))
        .style(theme.muted()),
    );
    let inner = inset(block.inner(area), 1, 0);
    frame.render_widget(block, area);
    let used = used_ratio(stats.used, stats.total);
    kv(
        frame,
        inner,
        0,
        "used",
        Span::styled(memory_summary(app, false), theme.accent(theme.usage(used))),
        theme,
    );
    if let Some(ratio) = used {
        line(frame, inner, 1, meter(ratio, inner.width as usize, theme));
    }
    let swap_y = if inner.height >= 9 { 7 } else { 2 };
    if inner.height >= 9 {
        let rows = if stats.wired.is_some() {
            vec![
                ("wired", stats.wired),
                ("compressed", stats.compressed),
                ("app resident", stats.app),
                ("cached", stats.cached),
                ("free", stats.free),
            ]
        } else {
            vec![
                ("available", stats.available),
                ("cached", stats.cached),
                ("buffers", stats.buffers),
                ("free", stats.free),
            ]
        };
        for (i, (name, value)) in rows.into_iter().take(4).enumerate() {
            kv(
                frame,
                inner,
                i as u16 + 3,
                name,
                bytes(value, theme.ascii),
                theme,
            );
        }
    }
    let swap = match stats.swap.zip(stats.swap_total) {
        Some((used, total)) => format!(
            "{} / {}",
            bytes(Some(used), theme.ascii),
            bytes(Some(total), theme.ascii)
        ),
        None => bytes(stats.swap, theme.ascii),
    };
    let swap_used = used_ratio(stats.swap, stats.swap_total);
    kv(
        frame,
        inner,
        swap_y,
        "swap",
        Span::styled(swap, theme.accent(theme.usage(swap_used))),
        theme,
    );
    if let Some(ratio) = swap_used {
        line(
            frame,
            inner,
            swap_y + 1,
            meter(ratio, inner.width as usize, theme),
        );
    }
    if inner.height > 11 {
        frame.render_widget(
            History {
                values: &app.snapshot.memory,
                max: 100,
                color_max: 100.0,
                theme,
                symbol: app.config.view.graphs[2],
            },
            Rect::new(inner.x, inner.y + 10, inner.width, inner.height - 10),
        );
    }
}

fn draw_disk(frame: &mut Frame, area: Rect, app: &App) {
    draw_io(frame, area, app, true);
}

fn draw_network(frame: &mut Frame, area: Rect, app: &App) {
    draw_io(frame, area, app, false);
}

fn draw_io(frame: &mut Frame, area: Rect, app: &App, disk: bool) {
    let theme = app.theme;
    let (stats, color, focus, name, first, second, index) = if disk {
        (
            &app.snapshot.disk_stats,
            theme.disk,
            Focus::Disk,
            "3 disk",
            "read",
            "write",
            3,
        )
    } else {
        (
            &app.snapshot.network_stats,
            theme.network,
            Focus::Network,
            "4 network",
            "receive",
            "send",
            4,
        )
    };
    let mut label = truncate(&stats.label, 18, theme.ascii);
    // All drives together say little: name what the busiest one holds.
    if disk
        && app.disk_index.is_none()
        && let Some(drive) = crate::drive_view::busiest(&app.snapshot.drives)
    {
        let title = truncate(&drive.title(), 13, theme.ascii);
        label = format!("{title} {:.0}%", drive.busy.unwrap_or(0.0));
    }
    let block = panel(
        format!("{name} / {label}"),
        color,
        app.focus == focus,
        theme,
    )
    .title_bottom(
        Line::from(if disk && area.height > 14 {
            " D next / z detail / arrows mounts ".into()
        } else if disk {
            " D next / z detail ".into()
        } else if app.config.view.network_scale != NetworkScale::Own {
            format!(" scale {} ", app.config.view.network_scale.name())
        } else {
            " b/n interface / z detail ".to_owned()
        })
        .style(theme.muted()),
    );
    let inner = inset(block.inner(area), 1, 0);
    frame.render_widget(block, area);
    let h = inner.height;
    let graph_space = if h > 12 {
        h - 6
    } else if disk && h >= 5 && !app.snapshot.mounts.is_empty() {
        h - 1
    } else {
        h
    };
    let row = if h >= 5 { (graph_space / 2).max(2) } else { 1 };
    let read_scale = io_scale(stats.read_scale, stats.scale);
    let write_scale = io_scale(stats.write_scale, stats.scale);
    let chosen = app.config.view.network_scale;
    let (read_scale, write_scale) = if disk {
        (read_scale, write_scale)
    } else {
        chosen.apply(read_scale, write_scale)
    };
    for (y, label, value, scale) in [
        (0, first, stats.read, read_scale),
        (row, second, stats.write, write_scale),
    ] {
        let color = theme.usage(value.map(|value| value / scale as f64));
        kv(
            frame,
            inner,
            y,
            label,
            Span::styled(rate(value), theme.accent(color)),
            theme,
        );
    }
    if h >= 5 {
        let graph_height = row.saturating_sub(1).max(1);
        for (y, values, scale) in [
            (1, &stats.read_history, read_scale),
            (row + 1, &stats.write_history, write_scale),
        ] {
            let remaining = graph_space.saturating_sub(y);
            let height = graph_height.min(remaining);
            let values = if values.is_empty() {
                if disk {
                    &app.snapshot.disk
                } else {
                    &app.snapshot.network
                }
            } else {
                values
            };
            frame.render_widget(
                History {
                    values,
                    max: scale,
                    color_max: scale as f64,
                    theme,
                    symbol: app.config.view.graphs[index],
                },
                Rect::new(inner.x, inner.y + y, inner.width, height),
            );
        }
        // Each direction has an independent scale, shown alongside its graph.
        if graph_space >= 10 {
            kv(
                frame,
                inner,
                row - 1,
                "scale",
                rate(Some(read_scale as f64)),
                theme,
            );
            kv(
                frame,
                inner,
                row * 2 - 1,
                "scale",
                rate(Some(write_scale as f64)),
                theme,
            );
        }
    }
    if h > 12 {
        let mut y = h - 5;
        if !disk {
            let (received, sent) = app.network_totals();
            kv(
                frame,
                inner,
                y,
                "session down",
                bytes(received, theme.ascii),
                theme,
            );
            y += 1;
            kv(
                frame,
                inner,
                y,
                "session up",
                bytes(sent, theme.ascii),
                theme,
            );
            y += 1;
            kv(
                frame,
                inner,
                y,
                "IP",
                stats.address.as_deref().unwrap_or("unavailable"),
                theme,
            );
        } else {
            for mount in app.snapshot.mounts.iter().skip(app.resource_scroll).take(5) {
                let used = used_ratio(
                    Some(mount.total.saturating_sub(mount.free)),
                    Some(mount.total),
                );
                kv(
                    frame,
                    inner,
                    y,
                    &mount.name,
                    Span::styled(
                        used.map_or_else(
                            || "--".into(),
                            |ratio| {
                                format!(
                                    "{:.0}% {} free",
                                    ratio * 100.0,
                                    bytes(Some(mount.free), theme.ascii)
                                )
                            },
                        ),
                        theme.accent(theme.usage(used)),
                    ),
                    theme,
                );
                y += 1;
            }
        }
    } else if disk
        && h >= 5
        && let Some(m) = app.telling_mount()
    {
        let used = used_ratio(Some(m.total.saturating_sub(m.free)), Some(m.total));
        kv(
            frame,
            inner,
            h - 1,
            &m.name,
            Span::styled(
                used.map_or_else(
                    || "--".into(),
                    |ratio| format!("{:.0}% used", ratio * 100.0),
                ),
                theme.accent(theme.usage(used)),
            ),
            theme,
        );
    }
    let old = app.snapshot.mount_status.as_ref().filter(|_| disk);
    if let Some(status) = old
        && h >= 5
    {
        // In place of the first file system, whose numbers may be old too.
        let y = if h > 12 { h - 6 } else { h - 1 };
        let status = truncate(status, inner.width as usize, theme.ascii);
        let status = format!("{status:width$}", width = inner.width as usize);
        line(
            frame,
            inner,
            y,
            Line::from(status).style(theme.accent(theme.usage(Some(1.0)))),
        );
    }
    if stats.read.is_none() {
        line(
            frame,
            inner,
            2,
            Line::from(truncate(&stats.status, inner.width as usize, theme.ascii))
                .style(theme.muted()),
        );
    }
}

#[derive(Clone, Copy)]
enum Column {
    Name,
    Pid,
    Owner,
    Cpu,
    Memory,
    Disk,
    Threads,
    MemoryPercent,
    State,
    Elapsed,
    Command,
    Gpu,
}

fn draw_processes(frame: &mut Frame, area: Rect, app: &mut App) {
    let theme = app.theme;
    let block = panel(
        format!(
            "processes / {}{}{}",
            app.scope.name(),
            if app.tree { " / tree" } else { "" },
            if app.paused { " / PAUSED" } else { "" }
        ),
        theme.border,
        app.focus == Focus::Processes,
        theme,
    )
    .title_style(theme.muted());
    let inner = block.inner(area);
    frame.render_widget(block, area);
    let arrow = if theme.ascii {
        if app.descending { "v" } else { "^" }
    } else if app.descending {
        "↓"
    } else {
        "↑"
    };
    let mut tabs = Line::from(vec![
        Span::styled(" ", theme.base()),
        Span::styled(
            format!(
                "[c CPU{}{}]",
                if app.config.view.average_cpu {
                    " 10s"
                } else {
                    ""
                },
                if app.sort == Sort::Cpu { arrow } else { "" }
            ),
            if app.sort == Sort::Cpu {
                theme.accent(theme.cpu)
            } else {
                theme.muted()
            },
        ),
        Span::styled(
            format!(
                " [m MEM{}]",
                if app.sort == Sort::Memory { arrow } else { "" }
            ),
            if app.sort == Sort::Memory {
                theme.accent(theme.memory)
            } else {
                theme.muted()
            },
        ),
        Span::styled(
            format!(
                " [d I/O{}]",
                if app.sort == Sort::Disk { arrow } else { "" }
            ),
            if app.sort == Sort::Disk {
                theme.accent(theme.disk)
            } else {
                theme.muted()
            },
        ),
    ]);
    if inner.width >= 42 {
        tabs.spans
            .push(Span::styled(" [r order/top]", theme.muted()));
    } else if inner.width >= 33 {
        tabs.spans.push(Span::styled(" [r top]", theme.muted()));
    }
    if !matches!(app.sort, Sort::Cpu | Sort::Memory | Sort::Disk) {
        tabs.spans.push(Span::styled(
            format!(" [{} {}]", app.sort.name(), arrow),
            theme.value(theme.cpu),
        ));
    }
    let mut tab_x = inner.x;
    for (i, span) in tabs.spans.iter().enumerate() {
        let width = span.width() as u16;
        if let Some(sort) = [None, Some(Sort::Cpu), Some(Sort::Memory), Some(Sort::Disk)]
            .get(i)
            .copied()
            .flatten()
            && tab_x + width <= inner.right()
        {
            app.hit_regions
                .push((Rect::new(tab_x, inner.y, width, 1), ClickAction::Sort(sort)));
        }
        tab_x += width;
    }
    line(frame, inner, 0, tabs);
    let table_area = Rect::new(
        inner.x,
        inner.y + inner.height.min(1),
        inner.width,
        inner.height.saturating_sub(1),
    );
    let mut columns = vec![(Column::Name, Constraint::Min(8), "Name")];
    if app.config.columns.pid && inner.width >= 56 {
        columns.push((Column::Pid, Constraint::Length(6), "PID"));
    }
    if app.config.columns.owner && inner.width >= 100 {
        columns.push((Column::Owner, Constraint::Length(10), "User"));
    }
    columns.extend([
        (
            Column::Cpu,
            Constraint::Length(7),
            if app.config.view.total_cpu {
                "CPU/t %"
            } else {
                "CPU %"
            },
        ),
        (Column::Memory, Constraint::Length(9), "RSS"),
    ]);
    if (app.config.columns.io || app.sort == Sort::Disk) && inner.width >= 55 {
        columns.push((Column::Disk, Constraint::Length(8), "I/O MiB/s"));
    }
    if app.config.columns.threads
        && inner.width >= 83
        && app.snapshot.processes.iter().any(|p| p.threads.is_some())
    {
        columns.push((Column::Threads, Constraint::Length(7), "Threads"));
    }
    for (enabled, column, width, label, sort) in [
        (
            app.config.columns.memory_percent,
            Column::MemoryPercent,
            7,
            "Mem %",
            Sort::MemoryPercent,
        ),
        (
            app.config.columns.state,
            Column::State,
            9,
            "State",
            Sort::State,
        ),
        (
            app.config.columns.elapsed,
            Column::Elapsed,
            10,
            "Elapsed",
            Sort::Elapsed,
        ),
        (app.config.columns.gpu, Column::Gpu, 7, "GPU %", Sort::Gpu),
        (
            app.config.columns.command,
            Column::Command,
            24,
            "Command",
            Sort::Command,
        ),
    ] {
        let occupied: u16 = columns
            .iter()
            .map(|(_, c, _)| {
                if let Constraint::Length(n) = c {
                    *n + 1
                } else {
                    12
                }
            })
            .sum();
        if (enabled || app.sort == sort) && occupied + width + 1 < inner.width {
            columns.push((column, Constraint::Length(width), label));
        }
    }
    let fixed: u16 = columns
        .iter()
        .filter_map(|(_, c, _)| {
            if let Constraint::Length(v) = c {
                Some(*v)
            } else {
                None
            }
        })
        .sum();
    let name_width = table_area
        .width
        .saturating_sub(fixed + columns.len() as u16 - 1 + 2);
    // Only format the rows that fit; with ~1,000 processes, building every row
    // each frame dominated draw time while scrolling.
    let body_height = table_area.height.saturating_sub(1) as usize;
    let mut offset = app.table.offset().min(app.visible.len().saturating_sub(1));
    if let Some(selected) = app.table.selected() {
        if selected < offset {
            offset = selected;
        } else if body_height > 0 && selected >= offset + body_height {
            offset = selected + 1 - body_height;
        }
    }
    let window_end = app.visible.len().min(offset + body_height.max(1));
    let ram = ram_mib(app);
    let io_scale = process_io_scale(app);
    let histories = app.histories();
    let rows = app.visible[offset.min(window_end)..window_end]
        .iter()
        .enumerate()
        .map(|(row, index)| {
            let process = &app.snapshot.processes[*index];
            let selected = app.table.selected() == Some(offset + row);
            let text_color = if selected {
                theme.selected_text
            } else {
                theme.text
            };
            let muted_color = if selected {
                theme.selected_text
            } else {
                theme.muted
            };
            let usage_color = |ratio| {
                if selected {
                    theme.selected_usage(ratio)
                } else {
                    theme.usage(ratio)
                }
            };
            let (cpu, rss) = app
                .aggregates
                .get(index)
                .copied()
                .unwrap_or((process.cpu, process.rss_mib));
            let cpu = cpu.map(|v| {
                if app.config.view.total_cpu {
                    v / app.snapshot.cores.len().max(1) as f64
                } else {
                    v
                }
            });
            let rss_ratio = rss.filter(|_| ram > 0.0).map(|v| v as f64 / ram);
            let cells = columns
                .iter()
                .map(|(column, width, _)| {
                    let missing = if theme.ascii { "--" } else { "—" };
                    if matches!(column, Column::Name)
                        && !app.tree
                        && app.config.view.sparklines
                        && name_width > 9
                    {
                        let mut spans = sparkline(&histories.cpu(process.id), theme.ascii)
                            .map(|(glyph, value)| {
                                Span::styled(
                                    glyph,
                                    Style::default()
                                        .fg(usage_color(value.map(|v| v as f64 / 100.0))),
                                )
                            })
                            .collect::<Vec<_>>();
                        let remaining = name_width.saturating_sub(spans.len() as u16 + 1);
                        let name = truncate(&process.name, remaining as usize, theme.ascii);
                        spans.push(Span::styled(
                            format!(" {name}"),
                            Style::default().fg(text_color),
                        ));
                        return Cell::from(Line::from(spans));
                    }
                    let (text, alignment, color) = match column {
                        Column::Name => (
                            truncate(
                                &if app.tree {
                                    let depth = app.depths.get(index).copied().unwrap_or(0).min(8);
                                    let branch = if depth == 0 {
                                        ""
                                    } else if theme.ascii {
                                        "|- "
                                    } else {
                                        "└─ "
                                    };
                                    let child = app.tree_parents.contains(&process.id.pid);
                                    let mark = if child {
                                        if app.collapsed.contains(&process.id) {
                                            "+ "
                                        } else {
                                            "- "
                                        }
                                    } else {
                                        ""
                                    };
                                    format!(
                                        "{}{branch}{mark}{}",
                                        " ".repeat(depth * 2),
                                        process.name
                                    )
                                } else {
                                    process.name.clone()
                                },
                                name_width as usize,
                                theme.ascii,
                            ),
                            Alignment::Left,
                            text_color,
                        ),
                        Column::Pid => (process.id.pid.to_string(), Alignment::Right, muted_color),
                        Column::Owner => (
                            truncate(&process.owner, 10, theme.ascii),
                            Alignment::Left,
                            muted_color,
                        ),
                        Column::Cpu => (
                            cpu.map(|v| format!("{v:.1}")).unwrap_or(missing.into()),
                            Alignment::Right,
                            usage_color(cpu.map(|v| v / 100.0)),
                        ),
                        Column::Memory => (
                            memory(rss, theme.ascii),
                            Alignment::Right,
                            usage_color(rss_ratio),
                        ),
                        Column::Disk => (
                            process
                                .disk_mib
                                .map(|v| format!("{v:.1}"))
                                .unwrap_or(missing.into()),
                            Alignment::Right,
                            usage_color(process.disk_mib.map(|v| v / io_scale)),
                        ),
                        Column::MemoryPercent => (
                            rss_ratio
                                .map(|ratio| format!("{:.1}", ratio * 100.0))
                                .unwrap_or(missing.into()),
                            Alignment::Right,
                            usage_color(rss_ratio),
                        ),
                        Column::State => (process.status.clone(), Alignment::Left, muted_color),
                        Column::Elapsed => (
                            process.elapsed.map(duration).unwrap_or(missing.into()),
                            Alignment::Right,
                            muted_color,
                        ),
                        Column::Command => (
                            process.command.clone().unwrap_or(missing.into()),
                            Alignment::Left,
                            muted_color,
                        ),
                        Column::Gpu => (
                            process
                                .gpu
                                .map(|v| format!("{v:.1}"))
                                .unwrap_or(missing.into()),
                            Alignment::Right,
                            usage_color(process.gpu.map(|v| v / 100.0)),
                        ),
                        Column::Threads => (
                            process
                                .threads
                                .map(|v| v.to_string())
                                .unwrap_or(missing.into()),
                            Alignment::Right,
                            muted_color,
                        ),
                    };
                    let width = if let Constraint::Length(v) = width {
                        *v
                    } else {
                        name_width
                    };
                    Cell::from(
                        Line::from(truncate(&text, width as usize, theme.ascii))
                            .alignment(alignment),
                    )
                    .style(theme.accent(color))
                })
                .collect::<Vec<_>>();
            Row::new(cells).height(1)
        })
        .collect::<Vec<_>>();
    let mut x = table_area.x.saturating_add(2);
    for (column, c, _) in &columns {
        let width = if let Constraint::Length(n) = c {
            *n
        } else {
            name_width
        };
        let sort = match column {
            Column::Name => Sort::Name,
            Column::Pid => Sort::Pid,
            Column::Owner => Sort::Owner,
            Column::Cpu => Sort::Cpu,
            Column::Memory => Sort::Memory,
            Column::Disk => Sort::Disk,
            Column::Threads => Sort::Threads,
            Column::MemoryPercent => Sort::MemoryPercent,
            Column::State => Sort::State,
            Column::Elapsed => Sort::Elapsed,
            Column::Command => Sort::Command,
            Column::Gpu => Sort::Gpu,
        };
        if x + width <= table_area.right() {
            app.hit_regions.push((
                Rect::new(x, table_area.y, width, table_area.height.min(1)),
                ClickAction::Sort(sort),
            ));
        }
        x = x.saturating_add(width + 1);
    }
    let header = Row::new(columns.iter().map(|(col, _, title)| {
        Cell::from(
            Line::from(*title).alignment(if matches!(col, Column::Name | Column::Owner) {
                Alignment::Left
            } else {
                Alignment::Right
            }),
        )
    }))
    .style(theme.muted())
    .height(1);
    let table = Table::new(rows, columns.iter().map(|(_, c, _)| *c))
        .header(header)
        .column_spacing(1)
        .row_highlight_style(Style {
            fg: None,
            ..theme.selection()
        })
        .highlight_symbol(Span::styled(
            format!("{} ", theme.selection_marker),
            theme.selection(),
        ))
        .style(theme.base());
    let mut window = ratatui::widgets::TableState::default()
        .with_selected(app.table.selected().map(|i| i.saturating_sub(offset)));
    frame.render_stateful_widget(table, table_area, &mut window);
    *app.table.offset_mut() = offset;
    app.table_rows = Rect::new(
        table_area.x,
        table_area.y + table_area.height.min(1),
        table_area.width,
        table_area.height.saturating_sub(1),
    );
    if app.visible.is_empty() {
        line(
            frame,
            app.table_rows,
            0,
            Line::from(if app.snapshot.fixture {
                " No matching fixture processes"
            } else {
                " No matching processes"
            })
            .style(theme.muted()),
        );
    }
}

fn draw_help(frame: &mut Frame, area: Rect, app: &App) {
    let target = popup(area, 72, 28);
    frame.render_widget(Clear, target);
    let block = panel(
        "keys / up down scroll / esc close".into(),
        app.theme.cpu,
        true,
        app.theme,
    );
    let inner = inset(block.inner(target), 1, 0);
    frame.render_widget(block, target);
    let lines = [
        "q / Ctrl+C       quit xtop",
        "Ctrl+Z           to the shell, and back with fg",
        "arrows / j k      select process",
        "pgup pgdn home end navigate list",
        "/                filter name, PID, owner",
        "enter            inspect selected process",
        "esc              close overlay / clear filter / back to --hosts",
        "tab / shift-tab  cycle panel focus",
        "1 2 3 4 5        toggle CPU / memory / disk / net / GPU",
        "tab / z          focus panel / expand it; drives: enter = who uses it",
        "g / G            next GPU / show all GPUs when wide",
        "c m d / [ ]      CPU / RSS / I/O / cycle all sorts",
        "r                toggle asc/desc + jump to top",
        "t / T            next / previous theme",
        "p                pause process rows (system stays live)",
        "o                all / my processes",
        "v / space / A E  tree / collapse branch / all / expand all",
        "s / w            settings / save within settings",
        "x / N            signals / renice selected process",
        "a                sort by CPU of the last 10 s / of now",
        "b n / D          interface previous/next / next disk",
        "S / R            network graph scale / network totals to zero",
        "+ - / C          sample interval / total vs core graphs",
        "% / i            process CPU units / inline CPU history",
        "f / L            literal-fuzzy-regex filter / named layout",
        "mouse            select / scroll / click sort headers",
        "--ascii          ASCII frames and graphs",
        "--color never    monochrome",
        "",
        "Live sampling / --fixture for deterministic data.",
    ];
    frame.render_widget(
        Paragraph::new(lines.into_iter().map(Line::from).collect::<Vec<_>>())
            .style(app.theme.base())
            .wrap(Wrap { trim: false })
            .scroll((app.detail_scroll, 0)),
        inner,
    );
}

fn draw_detail(frame: &mut Frame, area: Rect, app: &App) {
    let theme = app.theme;
    let target = popup(area, 76, 26);
    frame.render_widget(Clear, target);
    let block = panel(
        "process / up down text / x action / esc".into(),
        theme.cpu,
        true,
        theme,
    );
    let inner = inset(block.inner(target), 1, 0);
    frame.render_widget(block, target);
    let Some(process) = app.detail_process() else {
        line(
            frame,
            inner,
            0,
            Line::from(format!(
                "PID {} exited; identity is no longer in this snapshot",
                app.detail_id.map_or(0, |id| id.pid)
            ))
            .style(theme.muted()),
        );
        return;
    };
    line(
        frame,
        inner,
        0,
        Line::from(truncate(&process.name, inner.width as usize, theme.ascii))
            .style(theme.value(theme.cpu)),
    );
    let ram = ram_mib(app);
    let rows = [
        format!("PID {} / owner {}", process.id.pid, process.owner).into(),
        format!(
            "parent {} / {}",
            process
                .parent
                .map_or_else(|| "unavailable".into(), |pid| pid.to_string()),
            process.status
        )
        .into(),
        format!("start identity {}", process.id.started).into(),
        Line::from(vec![
            Span::raw("CPU "),
            Span::styled(
                process
                    .cpu
                    .map_or_else(|| "unavailable".into(), |v| format!("{v:.1}%")),
                theme.accent(theme.usage(process.cpu.map(|v| v / 100.0))),
            ),
            Span::raw(" / RSS "),
            Span::styled(
                memory(process.rss_mib, theme.ascii),
                theme.accent(theme.usage(process.rss_mib.map(|v| v as f64 / ram))),
            ),
        ]),
        Line::from(vec![
            Span::raw("I/O "),
            Span::styled(
                process
                    .disk_mib
                    .map_or_else(|| "unavailable".into(), |v| format!("{v:.2}")),
                theme.accent(theme.usage(process.disk_mib.map(|v| v / process_io_scale(app)))),
            ),
            Span::raw(format!(
                " MiB/s / threads {}",
                process
                    .threads
                    .map_or_else(|| "unavailable".into(), |v| v.to_string())
            )),
        ]),
        if app.paused {
            "PAUSED process data / p resumes; system panels remain live".into()
        } else {
            let cpu = process
                .cpu
                .map(|v| v / app.snapshot.cores.len().max(1) as f64);
            Line::from(vec![
                Span::raw("CPU "),
                Span::styled(
                    percent(cpu),
                    theme.accent(theme.usage(cpu.map(|v| v / 100.0))),
                ),
                Span::raw(format!(
                    " of total / {} cores / nice {}",
                    app.snapshot.cores.len(),
                    process.nice.map_or_else(|| "--".into(), |v| v.to_string())
                )),
            ])
        },
    ];
    for (i, row) in rows.into_iter().enumerate() {
        line(frame, inner, i as u16 + 1, row.style(theme.base()));
    }
    let mut metadata_y = 7;
    if inner.height >= 20 {
        let (history, memory_history) = (
            app.histories().cpu(process.id),
            app.histories().rss(process.id),
        );
        let cpu_max = history
            .iter()
            .flatten()
            .copied()
            .max()
            .unwrap_or(100)
            .max(100);
        line(
            frame,
            inner,
            7,
            Line::from(format!("CPU history / 60s / 0-{cpu_max}%")).style(theme.muted()),
        );
        frame.render_widget(
            History {
                values: &history,
                max: cpu_max,
                color_max: 100.0,
                theme,
                symbol: app.config.view.graphs[0],
            },
            Rect::new(inner.x, inner.y + 8, inner.width, 3),
        );
        let mem_max = memory_history
            .iter()
            .flatten()
            .copied()
            .max()
            .unwrap_or(1)
            .max(1);
        line(
            frame,
            inner,
            11,
            Line::from(format!("RSS history / 60s / 0-{mem_max} MiB")).style(theme.muted()),
        );
        frame.render_widget(
            History {
                values: &memory_history,
                max: mem_max,
                color_max: ram,
                theme,
                symbol: app.config.view.graphs[0],
            },
            Rect::new(inner.x, inner.y + 12, inner.width, 3),
        );
        metadata_y = 15;
    }
    if inner.height > metadata_y {
        let metadata = [
            format!("Name: {}", safe_text(&process.name)).into(),
            format!(
                "Executable: {}",
                safe_text(process.path.as_deref().unwrap_or("unavailable"))
            )
            .into(),
            format!(
                "Command: {}",
                safe_text(process.command.as_deref().unwrap_or("unavailable"))
            )
            .into(),
            Line::from(vec![
                Span::raw("GPU: "),
                Span::styled(
                    percent(process.gpu),
                    theme.accent(theme.usage(process.gpu.map(|v| v / 100.0))),
                ),
                Span::raw(format!(
                    " engine utilization / allocations {}",
                    bytes(process.gpu_memory, theme.ascii)
                )),
            ]),
            format!(
                "Elapsed: {}",
                process
                    .elapsed
                    .map_or_else(|| "unavailable".into(), duration)
            )
            .into(),
            format!(
                "UID: {}",
                process
                    .uid
                    .map_or_else(|| "unavailable".into(), |uid| uid.to_string())
            )
            .into(),
        ];
        frame.render_widget(
            Paragraph::new(Vec::from(metadata))
                .style(theme.base())
                .wrap(Wrap { trim: false })
                .scroll((app.detail_scroll, 0)),
            Rect::new(
                inner.x,
                inner.y + metadata_y,
                inner.width,
                inner.height - metadata_y,
            ),
        );
    }
}

fn draw_settings(frame: &mut Frame, area: Rect, app: &App) {
    let theme = app.theme;
    let target = popup(area, 76, 32);
    frame.render_widget(Clear, target);
    let block = panel(
        "settings / w save / P name layout / Esc close".into(),
        theme.cpu,
        true,
        theme,
    );
    let inner = inset(block.inner(target), 1, 0);
    frame.render_widget(block, target);
    line(
        frame,
        inner,
        0,
        Line::from("Up/down select / left/right change").style(theme.muted()),
    );
    let on = |v| if v { "on" } else { "off" };
    let c = &app.config.columns;
    let v = &app.config.view;
    let mut rows = vec![
        format!("Theme       {}", app.config.themes.name()),
        format!("Interval    {:.1}s", app.config.interval.as_secs_f64()),
        format!("Layout      {}", app.config.layout.name()),
        format!("PID column  {}", on(c.pid)),
        format!("User column {}", on(c.owner)),
        format!("I/O column  {}", on(c.io)),
        format!("Threads     {}", on(c.threads)),
        format!("Memory %    {}", on(c.memory_percent)),
        format!("State       {}", on(c.state)),
        format!("Elapsed     {}", on(c.elapsed)),
        format!("Command     {}", on(c.command)),
        format!("GPU column  {}", on(c.gpu)),
        format!("CPU % total {}", on(v.total_cpu)),
        format!("Core graphs {}", on(v.cores)),
        format!("All GPUs    {}", on(v.all_gpus)),
        format!("Filter      {:?}", v.filter),
        format!("Tree context {}", on(v.tree_context)),
        format!("Sparklines  {}", on(v.sparklines)),
    ];
    for (i, name) in ["CPU", "GPU", "Memory", "Disk", "Network"]
        .iter()
        .enumerate()
    {
        rows.push(format!("{name} graphs {}", v.graphs[i].name()));
    }
    rows.extend([
        format!("CPU box     {}", on(v.boxes[0])),
        format!("GPU box     {}", on(v.boxes[1])),
        format!("Memory box  {}", on(v.boxes[2])),
        format!("Disk box    {}", on(v.boxes[3])),
        format!("Network box {}", on(v.boxes[4])),
        format!("CPU sort 10s {}", on(v.average_cpu)),
        format!("Network scale {}", v.network_scale.name()),
        format!("Named layout {}", app.preset_name),
    ]);
    let count = inner.height.saturating_sub(3) as usize;
    let start = app.settings_row.saturating_add(1).saturating_sub(count);
    for (i, row) in rows.iter().enumerate().skip(start).take(count) {
        line(
            frame,
            inner,
            (i - start + 1) as u16,
            Line::from(format!(
                "{} {row}",
                if i == app.settings_row { ">" } else { " " }
            ))
            .style(if i == app.settings_row {
                theme.selection()
            } else {
                theme.base()
            }),
        );
    }
    if inner.height > 2 {
        line(
            frame,
            inner,
            inner.height - 1,
            Line::from("Changes apply now. w saves for future launches.").style(theme.muted()),
        );
    }
}

fn draw_action(frame: &mut Frame, area: Rect, app: &App) {
    let Some(process) = &app.action_target else {
        return;
    };
    let theme = app.theme;
    let target = popup(area, 72, 12);
    frame.render_widget(Clear, target);
    let block = panel(
        if app.action_confirming {
            "confirm exact process / n cancel"
        } else {
            "process action / esc cancel"
        }
        .into(),
        theme.gpu,
        true,
        theme,
    );
    let inner = inset(block.inner(target), 1, 0);
    frame.render_widget(block, target);
    line(
        frame,
        inner,
        0,
        Line::from(truncate(&process.name, inner.width as usize, theme.ascii))
            .style(theme.value(theme.gpu)),
    );
    line(
        frame,
        inner,
        1,
        Line::from(format!("PID {} / owner {}", process.id.pid, process.owner)).style(theme.base()),
    );
    line(
        frame,
        inner,
        2,
        Line::from(format!("start identity {}", process.id.started)).style(theme.muted()),
    );
    for (i, action) in [
        crate::actions::ProcessAction::Quit,
        crate::actions::ProcessAction::ForceQuit,
    ]
    .into_iter()
    .enumerate()
    {
        line(
            frame,
            inner,
            i as u16 + 3,
            Line::from(format!(
                "[{}] {}",
                if action == app.action_kind { "x" } else { " " },
                action.label()
            ))
            .style(theme.base()),
        );
    }
    if matches!(
        app.action_kind,
        crate::actions::ProcessAction::Signal(_) | crate::actions::ProcessAction::Renice(_)
    ) {
        line(
            frame,
            inner,
            3,
            Line::from(app.action_kind.label()).style(theme.value(theme.gpu)),
        );
        line(
            frame,
            inner,
            4,
            Line::from("Arrows change signal / nice value").style(theme.muted()),
        );
    }
    line(
        frame,
        inner,
        5,
        Line::from(if app.action_confirming {
            "y confirm / n cancel"
        } else {
            "Arrows choose / Enter review"
        })
        .style(theme.value(theme.gpu)),
    );
    line(
        frame,
        inner,
        6,
        Line::from(if app.snapshot.fixture {
            "Fixture data: preview only; no signals."
        } else if matches!(app.action_kind, crate::actions::ProcessAction::Renice(_)) {
            "Priority uses PID; not atomic."
        } else if matches!(
            app.action_kind,
            crate::actions::ProcessAction::ForceQuit
                | crate::actions::ProcessAction::Signal(libc::SIGKILL)
        ) {
            "Force Quit gives no chance to save work."
        } else if matches!(app.action_kind, crate::actions::ProcessAction::Signal(_)) {
            "Signal effects depend on the target."
        } else {
            "Quit requests a graceful exit."
        })
        .style(theme.muted()),
    );
    line(
        frame,
        inner,
        7,
        Line::from("Only this PID; identity and owner are rechecked.").style(theme.muted()),
    );
}

pub(crate) fn duration(seconds: u64) -> String {
    if seconds >= 86400 {
        format!("{}d {:02}h", seconds / 86400, seconds / 3600 % 24)
    } else {
        format!(
            "{:02}:{:02}:{:02}",
            seconds / 3600,
            seconds / 60 % 60,
            seconds % 60
        )
    }
}
fn clock() -> String {
    let now = unsafe { libc::time(std::ptr::null_mut()) };
    let mut tm = std::mem::MaybeUninit::<libc::tm>::uninit();
    if unsafe { libc::localtime_r(&now, tm.as_mut_ptr()) }.is_null() {
        return String::new();
    }
    let tm = unsafe { tm.assume_init() };
    format!("{:02}:{:02}:{:02}", tm.tm_hour, tm.tm_min, tm.tm_sec)
}
fn cpu_sensors(app: &App) -> Vec<Span<'static>> {
    let s = &app.snapshot.system;
    let theme = app.theme;
    let mut parts = Vec::new();
    if let Some(v) = s.frequency_mhz {
        parts.push(Span::raw(format!(
            "{v} MHz{}",
            if s.frequency_nominal { " nominal" } else { "" }
        )));
    }
    if let Some(v) = s.temperature_c {
        parts.push(Span::styled(
            format!("{v:.0}C"),
            theme.accent(theme.usage(Some(temperature_ratio(v)))),
        ));
    } else if !app.snapshot.fixture {
        parts.push(Span::raw("temp unavailable"));
    }
    if let Some((percent, state)) = &s.battery {
        parts.push(Span::styled(
            format!("bat {percent}% {state}"),
            theme.accent(theme.usage(Some(1.0 - *percent as f64 / 100.0))),
        ));
    }
    if parts.is_empty() {
        return parts;
    }
    let mut spans = vec![Span::raw(" ")];
    for (index, part) in parts.into_iter().enumerate() {
        if index > 0 {
            spans.push(Span::raw(" / "));
        }
        spans.push(part);
    }
    spans.push(Span::raw(" "));
    spans
}

fn sparkline(
    values: &[Option<u64>],
    ascii: bool,
) -> impl Iterator<Item = (&'static str, Option<u64>)> + '_ {
    let max = values
        .iter()
        .flatten()
        .copied()
        .max()
        .unwrap_or(100)
        .max(100);
    let symbols = if ascii {
        [" ", ".", ":", "-", "=", "+", "*", "#", "@"]
    } else {
        [" ", "▁", "▂", "▃", "▄", "▅", "▆", "▇", "█"]
    };
    values
        .iter()
        .skip(values.len().saturating_sub(8))
        .map(move |v| {
            let glyph = v.map_or(" ", |v| {
                symbols[(v as u128 * 8 / max as u128).min(8) as usize]
            });
            (glyph, *v)
        })
}
