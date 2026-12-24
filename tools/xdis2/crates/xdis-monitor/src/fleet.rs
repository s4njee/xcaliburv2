//! The fleet pane: what each machine is doing, with a meter for every CPU.
//!
//! Every CPU is drawn whenever one column each fits. As room runs out the meters lose their
//! numbers, then their length, before any is left out.

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use x_hosts::stats::{GpuStats, HostStats};
use x_term::color::Rgb;
use x_term::text::width as cells;
use x_term::theme::Role;
use xdis_core::{TaskKind, TaskState};
use xdis_wire::{HostView, SensorReading};

use super::model::cpu_busy;
use super::render::{Pane, Screen, bytes, clean, duration, marker, rate};

/// The narrowest machine panel: two columns of numbered meters.
const PANEL: u16 = 34;

/// How each CPU is drawn, richest first.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Cores {
    /// `07 ━━╸  83%`
    Numbered,
    /// `━━╸`
    Meter,
    /// `╸`, brighter when busier.
    Cell,
    Hidden,
}

/// A fleet pane that fits: side-by-side panels, or a few lines a machine.
#[derive(Clone, Copy)]
pub(super) struct Plan {
    pub height: u16,
    panels: Option<(u16, u16)>,
    cores: Cores,
}

struct Panel {
    head: Vec<Line<'static>>,
    tail: Vec<Line<'static>>,
    /// Shown while there is room, in this order.
    optional: Vec<Line<'static>>,
}

/// Why it has stepped back or slots are free, unless the title or the problem's line says it.
fn why_idle(host: &HostView) -> Option<&str> {
    let idle = || {
        host.idle.iter().map(String::as_str).find(|reason| {
            host.blocked.as_deref() != Some(reason)
                && !matches!(*reason, "offline" | "paused" | "drained")
        })
    };
    host.busy.as_deref().or_else(idle)
}

impl Screen<'_> {
    /// The richest pane at most `cap` rows high. It grows to `wanted` for the optional lines.
    pub(super) fn fleet_plan(&self, width: u16, cap: u16, wanted: u16) -> Plan {
        let hosts = self.model.hosts();
        let count = hosts.len().max(1) as u16;
        let inner = width.saturating_sub(2);
        let columns = (inner / PANEL).min(count);
        if columns >= 2 || (columns == 1 && count == 1) {
            let rows = count.div_ceil(columns);
            let content = usize::from((inner / columns).saturating_sub(2));
            let panels: Vec<_> = hosts.iter().map(|h| self.panel(h, content)).collect();
            for cores in [Cores::Numbered, Cores::Meter, Cores::Cell] {
                let heights = |optional: bool| {
                    hosts
                        .iter()
                        .zip(&panels)
                        .map(|(host, panel)| {
                            panel.head.len()
                                + panel.tail.len()
                                + self.cores(host, content, cores).len()
                                + if optional { panel.optional.len() } else { 0 }
                        })
                        .max()
                        .unwrap_or(1) as u16
                };
                let needed = rows * (heights(false) + 2) + 2;
                if needed <= cap {
                    let full = rows * (heights(true) + 2) + 2;
                    return Plan {
                        height: full.min(wanted).max(needed),
                        panels: Some((columns, rows)),
                        cores,
                    };
                }
            }
        }
        for cores in [Cores::Numbered, Cores::Meter, Cores::Cell, Cores::Hidden] {
            let lines: usize = hosts
                .iter()
                .map(|host| self.compact(host, inner.into(), cores, false).len())
                .sum();
            let needed = lines.max(1) as u16 + 2;
            if needed <= cap || cores == Cores::Hidden {
                return Plan {
                    height: needed.min(cap),
                    panels: None,
                    cores,
                };
            }
        }
        unreachable!("the last choice always returns")
    }

    pub(super) fn fleet(&self, frame: &mut Frame<'_>, area: Rect, plan: Plan) {
        let block = self.pane(Pane::Fleet);
        let inner = block.inner(area);
        frame.render_widget(block, area);
        let hosts = self.model.hosts();
        let selected = self.selection.host.min(hosts.len().saturating_sub(1));
        let active = |index| self.selection.pane == Pane::Fleet && index == selected;
        let Some((columns, rows)) = plan.panels else {
            let blocks: Vec<_> = hosts
                .iter()
                .enumerate()
                .map(|(i, host)| self.compact(host, inner.width.into(), plan.cores, active(i)))
                .collect();
            let mut start = 0;
            while start < selected
                && blocks[start..=selected].iter().map(Vec::len).sum::<usize>()
                    > usize::from(inner.height)
            {
                start += 1;
            }
            let lines: Vec<_> = blocks.into_iter().skip(start).flatten().collect();
            frame.render_widget(Paragraph::new(lines), inner);
            return;
        };
        let (width, height) = (inner.width / columns, inner.height / rows);
        for (index, host) in hosts.into_iter().enumerate() {
            let (column, row) = (index as u16 % columns, index as u16 / columns);
            let rect = Rect::new(
                inner.x + column * width,
                inner.y + row * height,
                if column + 1 == columns {
                    inner.width - column * width
                } else {
                    width
                },
                height,
            );
            let block = self.block(
                format!("{} ", self.host_summary(host, active(index))),
                active(index),
            );
            let content = block.inner(rect);
            frame.render_widget(block, rect);
            let width = usize::from(content.width);
            let panel = self.panel(host, width);
            let cores = self.cores(host, width, plan.cores);
            let spare = usize::from(content.height)
                .saturating_sub(panel.head.len() + cores.len() + panel.tail.len());
            let lines: Vec<_> = panel
                .head
                .into_iter()
                .chain(cores)
                .chain(panel.tail)
                .chain(panel.optional.into_iter().take(spare))
                .collect();
            frame.render_widget(Paragraph::new(lines), content);
        }
    }

    fn host_summary(&self, host: &HostView, selected: bool) -> String {
        let leaving = host
            .leaving
            .as_ref()
            .map(|leaving| format!(" {}", leaving.words()));
        let mode = if let Some(leaving) = &leaving {
            leaving
        } else if !host.online {
            if host.optional {
                " away"
            } else if host.xsh.is_some() {
                " agent offline"
            } else {
                " offline"
            }
        } else if host.paused.is_some() {
            " paused"
        } else if host.draining || host.slots == 0 {
            " drained"
        } else {
            ""
        };
        // The nearest end of a change for a while.
        let left = host.timers.values().min().map_or_else(String::new, |&at| {
            let left = (at - self.model.at_ms).max(0) as u64 / 1000;
            format!(" for {}", duration(left))
        });
        let settling = host
            .settling_seconds
            .map_or_else(String::new, |s| format!(" in {}", duration(s)));
        let fps: f64 = self
            .model
            .state
            .jobs
            .values()
            .flat_map(|job| &job.tasks)
            .filter(|task| {
                task.kind == TaskKind::Encode
                    && task.host.as_deref() == Some(host.name.as_str())
                    && task.state == TaskState::Running
            })
            .filter_map(|task| task.progress.as_ref().map(|p| p.fps))
            .sum();
        let rate = if fps > 0.0 {
            format!("  {fps:.1} fps")
        } else {
            String::new()
        };
        let machine = self
            .model
            .this_machine(host)
            .map(|here| here.machine.as_str())
            .filter(|machine| !machine.is_empty() && *machine != host.name)
            .map_or_else(String::new, |machine| format!(" ({})", clean(machine)));
        format!(
            "{} {}{machine}  {}/{}{settling}{mode}{left}{rate}",
            marker(selected),
            clean(&host.name),
            host.running,
            host.slots
        )
    }

    /// A line or three for a machine where panels do not fit.
    fn compact(
        &self,
        host: &HostView,
        width: usize,
        cores: Cores,
        selected: bool,
    ) -> Vec<Line<'static>> {
        let summary = self.host_summary(host, selected);
        let (memory, low) = free_memory(host);
        let xsh = host.xsh.as_ref().map_or_else(String::new, |peer| {
            let status = match peer.reachable {
                Some(true) => "up",
                Some(false) => "down",
                None => "?",
            };
            format!("  xsh {status}")
        });
        let mut lines = vec![Line::styled(
            format!(
                "{summary}{xsh}  CPU {}  free {memory}  {}",
                cpu_busy(&host.stats).map_or("—".into(), |n| format!("{n}%")),
                clean(
                    host.blocked
                        .as_deref()
                        .or(why_idle(host))
                        .unwrap_or_default()
                )
            ),
            self.style(if low {
                Role::Warning
            } else if selected {
                Role::Strong
            } else {
                Role::Muted
            }),
        )];
        if cores == Cores::Hidden {
            return lines;
        }
        lines.extend(self.cores(host, width, cores));
        let gpu = primary(self.model.gpus(host));
        let power = self.power(host);
        if gpu.is_some() || power.is_some() {
            let mut spans = gpu.map_or_else(Vec::new, |gpu| self.gpu(gpu, width).spans);
            if let Some(power) = power {
                spans.push(Span::styled(
                    format!("{}{power}", if spans.is_empty() { " " } else { "  " }),
                    self.style(Role::Muted),
                ));
            }
            lines.push(Line::from(spans));
        }
        lines
    }

    fn panel(&self, host: &HostView, width: usize) -> Panel {
        let style = self.style(Role::Muted);
        let warning = self.style(Role::Warning);
        let mut head = Vec::new();
        let mut tail = Vec::new();
        let mut optional = Vec::new();
        if let Some(problem) = &host.blocked {
            head.push(Line::styled(format!(" {}", clean(problem)), warning));
        }
        if let Some(reason) = why_idle(host) {
            head.push(Line::styled(format!(" {}", clean(reason)), style));
        }
        if let Some(next) = &host.next {
            optional.push(Line::styled(format!(" {}", clean(&next.text)), style));
        }
        if let Some(peer) = &host.xsh {
            let path = peer.path.as_deref().map(clean).unwrap_or_default();
            match peer.reachable {
                Some(true) if path.is_empty() => {
                    head.push(Line::styled(" xsh reachable", style));
                }
                Some(true) => head.push(Line::styled(format!(" xsh reachable via {path}"), style)),
                Some(false) => head.push(Line::styled(" xsh unreachable", warning)),
                None => {}
            }
        }
        let Some(stats) = &host.stats.host else {
            head.push(if host.online {
                Line::styled(" waiting for telemetry", style)
            } else {
                Line::styled(" disconnected", warning)
            });
            return Panel {
                head,
                tail,
                optional,
            };
        };

        let cpu = cpu_busy(&host.stats).unwrap_or(0);
        let load = format!(
            "  load {:.1} {:.1} {:.1}",
            stats.load[0], stats.load[1], stats.load[2]
        );
        let load = if width >= 24 + load.len() {
            load
        } else {
            format!("  load {:.1}", stats.load[0])
        };
        let length = width.saturating_sub(12 + load.len()).clamp(4, 24);
        let mut line = vec![Span::styled(" cpu   ", style)];
        line.extend(self.bar(f64::from(cpu) / 100.0, length, self.style(Role::Bar)));
        line.push(Span::styled(format!(" {cpu:>3}%{load}"), style));
        head.push(Line::from(line));
        head.push(self.temperatures(stats, width));

        tail.push(primary(self.model.gpus(host)).map_or_else(
            || Line::styled(" gpu   —", style),
            |gpu| self.gpu(gpu, width),
        ));
        tail.push(Line::styled(
            format!(" power {}", self.power(host).unwrap_or_else(|| "—".into())),
            style,
        ));
        let used = stats.mem_total.saturating_sub(stats.mem_available);
        let fraction = used as f64 / stats.mem_total.max(1) as f64;
        let mut line = vec![Span::styled(" mem   ", style)];
        line.extend(self.bar(fraction, 8, self.style(Role::Bar)));
        line.push(Span::styled(format!(" {:>3.0}%", fraction * 100.0), style));
        self.push_memory(&mut line, used, stats.mem_total, width);
        tail.push(Line::from(line));

        let (memory, low) = free_memory(host);
        let free = format!(" free  {memory}");
        if low {
            tail.push(Line::styled(free, warning));
        } else {
            optional.push(Line::styled(free, style));
        }
        if let Some(history) = self.model.history.get(&host.name) {
            let dots = if self.theme.unicode {
                ['⣀', '⣤', '⣶', '⣿']
            } else {
                ['_', '.', ':', '#']
            };
            let graph: String = history
                .iter()
                .skip(history.len().saturating_sub(width.saturating_sub(7)))
                .map(|busy| dots[(usize::from(*busy) * 3 + 50) / 100])
                .collect();
            optional.push(Line::from(vec![
                Span::styled(" past  ", style),
                Span::styled(graph, self.style(Role::Bar)),
            ]));
        }
        let mut more = |text: String| optional.push(Line::styled(text, style));
        more(format!(
            " net   ↓{} ↑{}",
            rate(stats.net_rx),
            rate(stats.net_tx)
        ));
        more(format!(
            " disk  ↓{} ↑{}",
            rate(stats.disk_read),
            rate(stats.disk_write)
        ));
        let scratch = host.stats.scratch_free_bytes.map_or("—".into(), bytes);
        more(format!(" room  {scratch} scratch"));
        let arc = stats
            .zfs_arc
            .map_or_else(String::new, |n| format!("  ARC {}", bytes(n)));
        more(format!(
            " swap  {} / {}{arc}",
            bytes(stats.swap_total.saturating_sub(stats.swap_free)),
            bytes(stats.swap_total)
        ));
        let clock = stats
            .mhz
            .map_or_else(String::new, |mhz| format!("  {mhz} MHz"));
        more(format!(
            " cores {} of {}{clock}",
            stats.cores, stats.cores_total
        ));
        let others: Vec<_> = self
            .model
            .sensors(host)
            .iter()
            .filter(|reading| reading.unit != "W")
            .map(sensor)
            .collect();
        if !others.is_empty() {
            more(format!(" also  {}", others.join("  ·  ")));
        }
        Panel {
            head,
            tail,
            optional,
        }
    }

    /// Sensors in order while they fit, green when cool to red when hot.
    fn temperatures(&self, stats: &HostStats, width: usize) -> Line<'static> {
        let style = self.style(Role::Muted);
        let mut line = vec![Span::styled(" temp  ", style)];
        let mut used = 7;
        let package = stats
            .temp_c
            .filter(|_| stats.temps.iter().all(|t| t.label != "cpu"))
            .map(|celsius| ("cpu", celsius));
        let sensors = stats.temps.iter().map(|t| (t.label.as_str(), t.celsius));
        for (label, celsius) in package.into_iter().chain(sensors) {
            let (label, value) = (format!("{} ", clean(label)), format!("{celsius:.0}°C"));
            used += cells(&label) + cells(&value) + 2;
            if used > width + 2 {
                break;
            }
            line.extend([
                Span::styled(label, style),
                Span::styled(value, self.heat(celsius)),
                Span::raw("  "),
            ]);
        }
        if line.len() == 1 {
            line.push(Span::styled("—", style));
        }
        Line::from(line)
    }

    fn gpu(&self, gpu: &GpuStats, width: usize) -> Line<'static> {
        let style = self.style(Role::Muted);
        let mut line = vec![Span::styled(" gpu   ", style)];
        if let Some(load) = gpu.load_percent {
            line.extend(self.bar(f64::from(load) / 100.0, 8, self.style(Role::Bar)));
            line.push(Span::styled(format!(" {load:>3}%"), style));
        } else {
            line.push(Span::styled("—", style));
        }
        if let Some(celsius) = gpu.temp_c {
            line.extend([
                Span::raw("  "),
                Span::styled(format!("{celsius:.0}°C"), self.heat(celsius)),
            ]);
        }
        if let Some(watts) = gpu.watts {
            line.push(Span::styled(format!("  {watts:.0} W"), style));
        }
        if let Some((used, total)) = gpu.memory_used.zip(gpu.memory_total) {
            self.push_memory(&mut line, used, total, width);
        }
        Line::from(line)
    }

    /// `  2.7 / 15.9 GiB`, if it fits.
    fn push_memory(&self, line: &mut Vec<Span<'static>>, used: u64, total: u64, width: usize) {
        let unit = (total.max(1).ilog2() / 10 * 10).min(50);
        let amount = used as f64 / (1u64 << unit) as f64;
        let memory = format!("  {amount:.1} / {}", bytes(total));
        let taken: usize = line.iter().map(|span| cells(&span.content)).sum();
        if taken + cells(&memory) <= width {
            line.push(Span::styled(memory, self.style(Role::Muted)));
        }
    }

    /// The machine's power readings. A card's own draw is with the card.
    fn power(&self, host: &HostView) -> Option<String> {
        let cpu = host.stats.host.as_ref().and_then(|stats| stats.cpu_watts);
        let readings: Vec<_> = self
            .model
            .sensors(host)
            .iter()
            .filter(|reading| reading.unit == "W")
            .map(|reading| format!("{} {:.0} W", clean(&reading.label), reading.value))
            .chain(cpu.map(|watts| format!("cpu {watts:.0} W")))
            .collect();
        (!readings.is_empty()).then(|| readings.join("  ·  "))
    }

    /// Every CPU of the machine, in columns. Those the agent may not use have dim numbers.
    fn cores(&self, host: &HostView, width: usize, cores: Cores) -> Vec<Line<'static>> {
        let Some(stats) = &host.stats.host else {
            return Vec::new();
        };
        let count = stats.cpus.len();
        if count == 0 || cores == Cores::Hidden {
            return Vec::new();
        }
        let fill = self.style(Role::Bar);
        let digits = (count - 1).to_string().len().max(2);
        // Each cell ends in a space, and a line starts with one.
        let cell = match cores {
            Cores::Numbered => digits + 10,
            Cores::Meter => 4,
            Cores::Cell | Cores::Hidden => 1,
        };
        let lead = usize::from(cores == Cores::Cell);
        let columns = (width.saturating_sub(lead) / cell).max(1);
        let rows = count.div_ceil(columns);
        let gap = if cores == Cores::Numbered {
            (width / columns).saturating_sub(cell).min(3)
        } else {
            0
        };
        (0..rows)
            .map(|row| {
                let mut line = vec![Span::raw(" ")];
                let in_row: Vec<_> = if cores == Cores::Cell {
                    (row * columns..count.min((row + 1) * columns)).collect()
                } else {
                    (row..count).step_by(rows).collect()
                };
                for id in in_row {
                    let busy = stats.cpus[id].min(100);
                    let fraction = f64::from(busy) / 100.0;
                    if cores == Cores::Cell {
                        line.push(self.shade(busy));
                        continue;
                    }
                    if cores == Cores::Numbered {
                        let ours = stats.allowed.is_empty() || stats.allowed.contains(&(id as u16));
                        line.push(Span::styled(
                            format!("{id:0digits$} "),
                            self.style(if ours { Role::Muted } else { Role::Track }),
                        ));
                    }
                    line.extend(self.bar(fraction, 3, fill));
                    line.push(if cores == Cores::Numbered {
                        Span::styled(
                            format!(" {busy:>3}% {}", " ".repeat(gap)),
                            self.style(Role::Muted),
                        )
                    } else {
                        Span::raw(" ")
                    });
                }
                Line::from(line)
            })
            .collect()
    }

    /// A CPU in one cell: a digit from 0 to 9 without colour.
    fn shade(&self, busy: u8) -> Span<'static> {
        if !(self.theme.colored() && self.theme.unicode) {
            return Span::raw((busy / 11).to_string());
        }
        let (idle, full) = (self.theme.color(Role::Track), self.theme.color(Role::Bar));
        Span::styled("╸", self.rgb(idle.blend(full, f32::from(busy) / 100.0)))
    }

    fn heat(&self, celsius: f32) -> Style {
        let amount = ((celsius - 32.0) / 63.0).clamp(0.0, 1.0);
        self.rgb(Rgb(54, 176, 105).blend(Rgb(248, 54, 70), amount))
    }
}

/// The card with the most memory. The one built into the processor is idle here, and what it
/// reports as its power is not its own.
fn primary(gpus: &[GpuStats]) -> Option<&GpuStats> {
    gpus.iter().max_by_key(|gpu| gpu.memory_total)
}

fn sensor(reading: &SensorReading) -> String {
    format!(
        "{} {:.1} {}",
        clean(&reading.label),
        reading.value,
        clean(&reading.unit)
    )
}

fn free_memory(host: &HostView) -> (String, bool) {
    let available = host.stats.mem_available_mib;
    let mut label = available.map_or_else(|| "—".into(), |mib| bytes(mib.saturating_mul(1 << 20)));
    let low = available.is_some_and(|mib| mib < host.min_free_mib);
    if host.min_free_mib > 0 {
        let floor = bytes(host.min_free_mib.saturating_mul(1 << 20));
        label.push_str(&format!(" / {floor} floor"));
        if low {
            label.push_str(" (low)");
        }
    }
    (label, low)
}
