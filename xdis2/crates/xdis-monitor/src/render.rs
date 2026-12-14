use std::collections::BTreeMap;

use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, Paragraph};
use x_term::color::Rgb;
use x_term::theme::{Role, Theme};
use xdis_core::{JobState, TaskKind, TaskState};
use xdis_wire::{HostView, MonitorJob, QueueView, SourceProgress, TransferDirection};

use super::model::{Model, cpu_busy};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Pane {
    #[default]
    Queues,
    Encodes,
    Fleet,
    Log,
}

#[derive(Default)]
pub struct Selection {
    pub pane: Pane,
    pub queue: usize,
    pub job: usize,
    pub host: usize,
    pub log: usize,
}

impl Selection {
    pub fn cycle(&mut self, reverse: bool) {
        let choices = [Pane::Queues, Pane::Encodes, Pane::Fleet, Pane::Log];
        let current = choices
            .iter()
            .position(|pane| *pane == self.pane)
            .unwrap_or(0);
        self.pane = choices[(current + if reverse { 3 } else { 1 }) % choices.len()];
    }

    pub fn shift(&mut self, by: isize, model: &Model) {
        let (index, count) = match self.pane {
            Pane::Queues => (&mut self.queue, model.state.queues.len()),
            Pane::Encodes => (&mut self.job, model.state.jobs.len()),
            Pane::Fleet => (&mut self.host, model.state.hosts.len()),
            Pane::Log => (&mut self.log, model.log.len()),
        };
        *index = index.saturating_add_signed(by).min(count.saturating_sub(1));
    }

    pub fn host_by(&mut self, by: isize, model: &Model) {
        self.pane = Pane::Fleet;
        self.shift(by, model);
    }
}

pub fn jobs(model: &Model) -> Vec<&MonitorJob> {
    let mut jobs: Vec<_> = model.state.jobs.values().collect();
    jobs.sort_by_key(|job| {
        let rank = match job.view.state {
            JobState::Open | JobState::Muxing => 0,
            JobState::Ready | JobState::Preparing => 1,
            JobState::Added => 2,
            _ => 3,
        };
        (rank, &job.view.queue, job.order, job.view.id)
    });
    jobs
}

pub struct Screen<'a> {
    pub model: &'a Model,
    pub selection: &'a Selection,
    pub theme: &'a Theme,
    pub gradient: bool,
    pub kiosk: bool,
    pub replay: bool,
    pub status: &'a str,
    pub overlay: Option<(&'a str, &'a [String])>,
}

impl Screen<'_> {
    pub fn render(&self, frame: &mut Frame<'_>) {
        let area = frame.area();
        if area.height < 8 || area.width < 20 {
            frame.render_widget(
                Paragraph::new("xdis2 monitor").style(self.style(Role::Strong)),
                area,
            );
            return;
        }
        let info_rows = u16::from(!self.kiosk || !self.status.is_empty());
        let log_rows = if area.height >= 28 {
            (area.height / 8).min(7)
        } else {
            0
        };
        let queue_rows =
            (self.model.state.queues.len().max(1) as u16).min((area.height / 5).max(2)) + 2;
        let rich = area.width >= 104 && area.height >= 34;
        let host_cols = if rich {
            (area.width / 39)
                .max(1)
                .min(self.model.state.hosts.len().max(1) as u16)
        } else {
            1
        };
        let host_rows = if rich {
            let panel = if area.height >= 52 { 17 } else { 12 };
            ((self.model.state.hosts.len().max(1) as u16).div_ceil(host_cols) * panel + 2)
                .min(area.height / 2)
        } else {
            (self.model.state.hosts.len().max(1) as u16 + 2).min(area.height / 3)
        };
        let [header, queue, encode, fleet, log, footer] = Layout::vertical([
            Constraint::Length(1),
            Constraint::Length(queue_rows),
            Constraint::Min(3),
            Constraint::Length(host_rows),
            Constraint::Length(log_rows),
            Constraint::Length(info_rows),
        ])
        .areas(area);
        self.header(frame, header);
        self.queues(frame, queue);
        self.encodes(frame, encode);
        self.fleet(frame, fleet, host_cols, rich);
        if log_rows > 0 {
            let block = self.pane(Pane::Log);
            let limit = block.inner(log).height as usize;
            let end = self.model.log.len().saturating_sub(self.selection.log);
            let rows: Vec<_> = self
                .model
                .log
                .iter()
                .take(end)
                .skip(end.saturating_sub(limit))
                .map(|line| Line::styled(clean(line), self.style(Role::Muted)))
                .collect();
            frame.render_widget(Paragraph::new(rows).block(block), log);
        }
        if info_rows > 0 {
            let help = if self.replay {
                "q quit   Tab pane   ↑↓ select   ←→ host   ? help"
            } else {
                "q quit   Tab pane   ↑↓ select   ←→ host   +/− slots   d drain   p pause   K stop   r retry   [/] order   l log   ? help"
            };
            let line = if self.status.is_empty() {
                help
            } else {
                self.status
            };
            frame.render_widget(
                Paragraph::new(clean(line)).style(self.style(Role::Muted)),
                footer,
            );
        }
        if let Some((title, content)) = self.overlay {
            let width = area.width.saturating_sub(8).min(120);
            let height = ((content.len() as u16).min(area.height.saturating_sub(7)) + 2).max(3);
            let rect = Rect::new(
                area.x + (area.width - width) / 2,
                area.y + (area.height - height) / 2,
                width,
                height,
            );
            frame.render_widget(Clear, rect);
            let rows: Vec<_> = content
                .iter()
                .rev()
                .take(height.saturating_sub(2) as usize)
                .rev()
                .map(|line| Line::from(clean(line)))
                .collect();
            frame.render_widget(
                Paragraph::new(rows).block(self.block(clean(title), true)),
                rect,
            );
        }
    }

    fn header(&self, frame: &mut Frame<'_>, rect: Rect) {
        let state = &self.model.state;
        let (running, slots) = state
            .hosts
            .values()
            .fold((0u32, 0u32), |(running, slots), h| {
                (running + u32::from(h.running), slots + u32::from(h.slots))
            });
        let fps: f64 = state.jobs.values().map(|j| j.view.fps).sum();
        let link = if self.model.disconnected.is_some() {
            let age = self
                .model
                .last_event
                .map_or("no events yet".into(), |time| {
                    format!("last event {} ago", duration(time.elapsed().as_secs()))
                });
            format!("  ·  DISCONNECTED  {age}")
        } else if self.replay {
            "  ·  REPLAY".into()
        } else if !state.xq_available {
            "  ·  xq offline".into()
        } else {
            String::new()
        };
        let detail = format!(
            "  ·  {} queues  ·  {} hosts  ·  {running}/{slots} slots  ·  {fps:.1} fps  ·  today {}  {} → {}",
            state.queues.len(),
            state.hosts.len(),
            state.today.jobs,
            bytes(state.today.input_bytes),
            bytes(state.today.output_bytes)
        );
        let line = Line::from(vec![
            Span::styled(" XDIS", self.style(Role::Strong)),
            Span::styled(link, self.style(Role::Warning)),
            Span::styled(detail, self.style(Role::Muted)),
        ]);
        frame.render_widget(Paragraph::new(line), rect);
    }

    fn queues(&self, frame: &mut Frame<'_>, area: Rect) {
        let block = self.pane(Pane::Queues);
        let max = block.inner(area).height as usize;
        let selected = self
            .selection
            .queue
            .min(self.model.state.queues.len().saturating_sub(1));
        let start = selected.saturating_sub(max.saturating_sub(1));
        let mut lines: Vec<_> = self
            .model
            .state
            .queues
            .values()
            .enumerate()
            .skip(start)
            .take(max)
            .map(|(index, queue)| {
                self.queue_line(
                    queue,
                    index == selected && self.selection.pane == Pane::Queues,
                )
            })
            .collect();
        if lines.is_empty() {
            lines.push(Line::styled(" No queues", self.style(Role::Muted)));
        }
        frame.render_widget(Paragraph::new(lines).block(block), area);
    }

    fn queue_line(&self, queue: &QueueView, selected: bool) -> Line<'static> {
        let state = match queue.paused {
            Some(true) => "paused",
            Some(false) => "running",
            None => "offline",
        };
        let eta = queue
            .eta_seconds
            .map(duration)
            .unwrap_or_else(|| "—".into());
        let info = format!(
            "  {state}  w{}  {}/{} open  {} waiting  {} done  ETA {eta}    {}",
            queue.policy.weight,
            queue.open,
            queue.slots,
            queue.waiting,
            queue.done,
            clean(&queue.titles.join(", "))
        );
        Line::from(vec![
            Span::styled(
                format!("{} {}", marker(selected), clean(&queue.name)),
                self.style(if selected { Role::Strong } else { Role::Accent }),
            ),
            Span::styled(info, self.style(Role::Muted)),
        ])
    }

    fn encodes(&self, frame: &mut Frame<'_>, area: Rect) {
        let block = self.pane(Pane::Encodes);
        let inner = block.inner(area);
        let jobs = jobs(self.model);
        let max = inner.height as usize;
        let selected = self.selection.job.min(jobs.len().saturating_sub(1));
        let detail_rows = if max > 8 { 3 } else { 2 };
        let start = selected.saturating_sub(max.div_ceil(detail_rows).saturating_sub(1));
        let mut lines = Vec::new();
        for (index, job) in jobs.into_iter().enumerate().skip(start) {
            if lines.len() >= max {
                break;
            }
            let active = matches!(job.view.state, JobState::Open | JobState::Muxing);
            let selected = index == selected && self.selection.pane == Pane::Encodes;
            let head = format!(
                "{} {}  #{}  {} {}  {}",
                marker(selected),
                clean(&job.view.queue),
                job.view.id,
                clean(&job.view.title),
                job.episode.as_deref().unwrap_or_default(),
                if job.xq_state.as_deref() == Some("paused") {
                    "paused"
                } else {
                    job.view.state.as_str()
                }
            );
            let mut spans = vec![Span::styled(
                head,
                self.style(if selected { Role::Strong } else { Role::Accent }),
            )];
            if active && inner.width >= 95 {
                spans.extend(self.progress(job));
            }
            lines.push(Line::from(spans));
            if active && inner.width < 95 {
                lines.push(Line::from(self.progress(job)));
            }
            if active {
                lines.push(self.chunks(job, inner.width));
                if detail_rows == 3 {
                    lines.push(self.activity(job));
                }
            } else if matches!(job.view.state, JobState::Preparing | JobState::Ready) {
                lines.push(self.activity(job));
            }
        }
        if lines.is_empty() {
            lines.push(Line::styled(" No encodes", self.style(Role::Muted)));
        }
        lines.truncate(max);
        frame.render_widget(Paragraph::new(lines).block(block), area);
    }

    fn progress(&self, job: &MonitorJob) -> Vec<Span<'static>> {
        let fraction = job.view.frames as f64 / job.view.total_frames.max(1) as f64;
        let (full, empty) = self.theme.bar_parts(fraction, 16);
        let style = if self.gradient && self.theme.colored() {
            self.rgb(Rgb(45, 170, 93).blend(self.theme.color(Role::Bar), fraction as f32))
        } else {
            self.style(Role::Bar)
        };
        vec![
            Span::raw("   "),
            Span::styled(full, style),
            Span::styled(empty, self.style(Role::Track)),
            Span::styled(
                format!(
                    "  {:.1}%  {}/{}  {:.1} fps  ETA {}",
                    fraction * 100.0,
                    job.view.frames,
                    job.view.total_frames,
                    job.view.fps,
                    job.eta_seconds.map(duration).unwrap_or_else(|| "—".into())
                ),
                self.style(Role::Muted),
            ),
        ]
    }

    fn chunks(&self, job: &MonitorJob, width: u16) -> Line<'static> {
        let mut spans = vec![Span::styled("    chunks ", self.style(Role::Muted))];
        let n = usize::from(width).saturating_sub(36).clamp(4, 96);
        let chunks: Vec<_> = job
            .tasks
            .iter()
            .filter(|task| task.kind == TaskKind::Encode)
            .collect();
        let stride = chunks.len().div_ceil(n).max(1);
        let mut working = 0;
        for group in chunks.chunks(stride) {
            let running = group
                .iter()
                .filter(|task| {
                    matches!(
                        task.state,
                        TaskState::Leased | TaskState::Running | TaskState::Returned
                    )
                })
                .count();
            working += running;
            let (symbol, color) = if group.iter().all(|task| task.state == TaskState::Verified) {
                (self.theme.glyph("▮", "#"), Role::Done)
            } else if running > 0 {
                (self.theme.glyph("▯", "+"), Role::Bar)
            } else if group.iter().any(|task| task.state == TaskState::Failed) {
                ("!", Role::Error)
            } else {
                (self.theme.glyph("·", "."), Role::Track)
            };
            spans.push(Span::styled(symbol, self.style(color)));
        }
        spans.push(Span::styled(
            format!("  {} verified  {working} active", job.view.verified),
            self.style(Role::Muted),
        ));
        Line::from(spans)
    }

    fn activity(&self, job: &MonitorJob) -> Line<'static> {
        let mut hosts = BTreeMap::<&str, (usize, f64)>::new();
        for task in job
            .tasks
            .iter()
            .filter(|t| t.kind == TaskKind::Encode && t.state == TaskState::Running)
        {
            if let Some(host) = &task.host {
                let entry = hosts.entry(host).or_default();
                entry.0 += 1;
                entry.1 += task.progress.as_ref().map_or(0.0, |p| p.fps);
            }
        }
        let mut labels: Vec<_> = hosts
            .iter()
            .map(|(host, (count, fps))| format!("{host} {count} at {fps:.1} fps"))
            .collect();
        for (kind, label) in [
            (TaskKind::Audio, "audio"),
            (TaskKind::Subs, "subs"),
            (TaskKind::Mux, "mux"),
        ] {
            let tasks: Vec<_> = job.tasks.iter().filter(|t| t.kind == kind).collect();
            if !tasks.is_empty() {
                let checked = tasks
                    .iter()
                    .filter(|t| t.state == TaskState::Verified)
                    .count();
                let progress = tasks
                    .iter()
                    .filter_map(|t| t.progress.as_ref())
                    .find(|p| p.bytes > 0 || p.out_seconds > 0.0);
                let extra = progress
                    .map(|p| format!("  {} / {}", bytes(p.bytes), duration(p.out_seconds as u64)))
                    .unwrap_or_default();
                labels.push(format!("{label} {checked}/{}{extra}", tasks.len()));
            }
        }
        for transfer in &job.transfers {
            let kind = match transfer.direction {
                TransferDirection::Stage => "staging",
                TransferDirection::Return => "returning",
            };
            let batch = if transfer.batch { " batch" } else { "" };
            let percent = transfer.bytes.saturating_mul(100) / transfer.total_bytes.max(1);
            labels.push(format!("{} {kind}{batch} {percent}%", transfer.host));
        }
        for (host, source) in &job.sources {
            let step = match source {
                SourceProgress::Staging => "staging",
                SourceProgress::Checking => "checking",
                SourceProgress::Staged => "staged",
                SourceProgress::Indexing => "indexing",
                SourceProgress::Indexed => "indexed",
            };
            let staging = job
                .transfers
                .iter()
                .any(|t| t.direction == TransferDirection::Stage && t.host == *host);
            if !hosts.contains_key(host.as_str()) && !staging {
                labels.push(format!("{host} {step}"));
            }
        }
        Line::styled(
            format!("    {}", clean(&labels.join("  ·  "))),
            self.style(Role::Muted),
        )
    }

    fn fleet(&self, frame: &mut Frame<'_>, area: Rect, columns: u16, rich: bool) {
        let block = self.pane(Pane::Fleet);
        let inner = block.inner(area);
        frame.render_widget(block, area);
        let hosts: Vec<_> = self.model.state.hosts.values().collect();
        let selected = self.selection.host.min(hosts.len().saturating_sub(1));
        if !rich {
            let start = selected.saturating_sub(usize::from(inner.height).saturating_sub(1));
            let rows: Vec<_> = hosts
                .into_iter()
                .enumerate()
                .skip(start)
                .take(inner.height.into())
                .map(|(i, host)| {
                    let highlighted = self.selection.pane == Pane::Fleet && selected == i;
                    let summary = self.host_summary(host, highlighted);
                    let (memory, low) = free_memory(host);
                    let xsh = host.xsh.as_ref().map_or_else(String::new, |peer| {
                        let status = match peer.reachable {
                            Some(true) => "up",
                            Some(false) => "down",
                            None => "?",
                        };
                        format!("  xsh {status}")
                    });
                    Line::styled(
                        format!(
                            "{summary}{xsh}  CPU {}  free {memory}  {}",
                            cpu_busy(&host.stats).map_or("—".into(), |n| format!("{n}%")),
                            clean(host.blocked.as_deref().unwrap_or_default())
                        ),
                        self.style(if low {
                            Role::Warning
                        } else if highlighted {
                            Role::Strong
                        } else {
                            Role::Muted
                        }),
                    )
                })
                .collect();
            frame.render_widget(Paragraph::new(rows), inner);
            return;
        }
        let rows = (inner.height / 9).max(1);
        let page = usize::from(columns * rows);
        let start = (selected / page) * page;
        let height = inner.height / rows;
        let width = inner.width / columns;
        for (offset, host) in hosts.into_iter().skip(start).take(page).enumerate() {
            let col = offset as u16 % columns;
            let row = offset as u16 / columns;
            let rect = Rect::new(
                inner.x + col * width,
                inner.y + row * height,
                if col + 1 == columns {
                    inner.width - col * width
                } else {
                    width
                },
                height,
            );
            let selected = self.selection.pane == Pane::Fleet && start + offset == selected;
            let block = self.block(self.host_summary(host, selected), selected);
            let content = block.inner(rect);
            frame.render_widget(block, rect);
            frame.render_widget(Paragraph::new(self.host_details(host, content)), content);
        }
    }

    fn host_summary(&self, host: &HostView, selected: bool) -> String {
        let mode = if !host.online {
            if host.xsh.is_some() {
                " agent offline"
            } else {
                " offline"
            }
        } else if host.draining || host.slots == 0 {
            " drained"
        } else {
            ""
        };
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
        format!(
            "{} {}  {}/{}{mode}{rate}",
            marker(selected),
            clean(&host.name),
            host.running,
            host.slots
        )
    }

    fn host_details(&self, host: &HostView, area: Rect) -> Vec<Line<'static>> {
        let style = self.style(Role::Muted);
        let mut lines = Vec::new();
        if let Some(problem) = &host.blocked {
            lines.push(Line::styled(clean(problem), self.style(Role::Warning)));
        }
        if let Some(peer) = &host.xsh {
            let (label, status_style) = match peer.reachable {
                Some(true) => ("reachable", style),
                Some(false) => ("unreachable", self.style(Role::Warning)),
                None => ("unknown", style),
            };
            let path = peer.path.as_deref().map(clean).unwrap_or_default();
            let details = if path.is_empty() || peer.reachable != Some(true) {
                format!(" xsh {label}")
            } else {
                format!(" xsh {label} via {path}")
            };
            lines.push(Line::styled(details, status_style));
        }
        let Some(stats) = &host.stats.host else {
            lines.push(Line::styled(" waiting for telemetry", style));
            return lines;
        };
        let cpu = cpu_busy(&host.stats).unwrap_or(0);
        let (full, empty) = self.theme.bar_parts(
            f64::from(cpu) / 100.0,
            usize::from(area.width.saturating_sub(20).min(16)),
        );
        lines.push(Line::from(vec![
            Span::styled(format!(" CPU {cpu:>3}%  "), style),
            Span::styled(full, self.style(Role::Bar)),
            Span::styled(empty, self.style(Role::Track)),
            Span::styled(format!("  L {:.1}", stats.load[0]), style),
        ]));
        if host.min_free_mib > 0 {
            let (memory, low) = free_memory(host);
            lines.push(Line::styled(
                format!(" Free {memory}"),
                if low {
                    self.style(Role::Warning)
                } else {
                    style
                },
            ));
        }
        if !host.stats.sensors.is_empty() {
            let sensors: Vec<_> = host
                .stats
                .sensors
                .iter()
                .map(|reading| {
                    format!(
                        "{} {:.1} {}",
                        clean(&reading.label),
                        reading.value,
                        clean(&reading.unit)
                    )
                })
                .collect();
            lines.push(Line::styled(format!(" {}", sensors.join("  ·  ")), style));
        }
        if area.height >= 8
            && area.width >= 33
            && let Some(history) = self.model.history.get(&host.name)
        {
            let glyphs = ['▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];
            let bars: String = history
                .iter()
                .map(|n| glyphs[usize::from(*n) * 7 / 100])
                .collect();
            lines.push(Line::styled(format!(" CPU  {bars}"), self.style(Role::Bar)));
        }
        lines.push(Line::styled(
            format!(
                " RAM  {} / {}",
                bytes(stats.mem_total.saturating_sub(stats.mem_available)),
                bytes(stats.mem_total)
            ),
            style,
        ));
        let arc = stats
            .zfs_arc
            .map_or_else(String::new, |n| format!("  ARC {}", bytes(n)));
        lines.push(Line::styled(
            format!(
                " Swap {} / {}{arc}",
                bytes(stats.swap_total.saturating_sub(stats.swap_free)),
                bytes(stats.swap_total)
            ),
            style,
        ));
        let scratch = host.stats.scratch_free_bytes.map_or("—".into(), bytes);
        let memory_and_scratch = if host.min_free_mib > 0 {
            format!(" Scratch {scratch}")
        } else {
            let (memory, _) = free_memory(host);
            format!(" Free {memory}  scratch {scratch}")
        };
        lines.push(Line::styled(memory_and_scratch, style));
        lines.push(Line::styled(
            format!(
                " Disk ↓{} ↑{}",
                rate(stats.disk_read),
                rate(stats.disk_write)
            ),
            style,
        ));
        lines.push(Line::styled(
            format!(" Net  ↓{} ↑{}", rate(stats.net_rx), rate(stats.net_tx)),
            style,
        ));
        let temp = stats.temp_c.map_or("—".into(), |t| format!("{t:.0}°C"));
        let extra = stats
            .temps
            .iter()
            .filter(|t| t.label != "cpu")
            .map(|t| format!("{} {:.0}°C", t.label, t.celsius))
            .collect::<Vec<_>>()
            .join("  ");
        let amount = ((stats.temp_c.unwrap_or(32.0) - 32.0) / 63.0).clamp(0.0, 1.0);
        lines.push(Line::styled(
            format!(" CPU {temp}  {}", clean(&extra)),
            self.rgb(Rgb(54, 176, 105).blend(Rgb(248, 54, 70), amount)),
        ));
        if area.width >= 42 && area.height >= 9 {
            let ids = if stats.allowed.is_empty() {
                (0..stats.cpus.len()).collect()
            } else {
                stats
                    .allowed
                    .iter()
                    .map(|n| usize::from(*n))
                    .collect::<Vec<_>>()
            };
            let thread_width = (usize::from(area.width).saturating_sub(1) / 12).max(1);
            let meters: Vec<_> = ids
                .into_iter()
                .filter_map(|id| stats.cpus.get(id).map(|n| (id, *n)))
                .collect();
            for cpus in meters.chunks(thread_width).take(3) {
                let mut row = vec![Span::raw(" ")];
                for (id, busy) in cpus {
                    let (full, track) = self.theme.bar_parts(f64::from(*busy) / 100.0, 4);
                    row.extend([
                        Span::styled(format!("{id:02} "), style),
                        Span::styled(full, self.style(Role::Bar)),
                        Span::styled(track, self.style(Role::Track)),
                        Span::styled(format!("{busy:>3}% "), style),
                    ]);
                }
                lines.push(Line::from(row));
            }
        }
        if area.height >= 10 {
            let clock = stats
                .mhz
                .map_or_else(String::new, |mhz| format!("  {mhz} MHz"));
            let watts = stats
                .cpu_watts
                .map_or_else(String::new, |watts| format!("  {watts:.0} W"));
            lines.push(Line::styled(
                format!(
                    " {} cores / {}{clock}{watts}",
                    stats.cores, stats.cores_total
                ),
                style,
            ));
            for gpu in &host.stats.gpus {
                let busy = gpu.load_percent.map_or("—".into(), |n| format!("{n}%"));
                let temp = gpu.temp_c.map_or("—".into(), |n| format!("{n:.0}°C"));
                let memory = gpu
                    .memory_used
                    .zip(gpu.memory_total)
                    .map_or_else(String::new, |(used, total)| {
                        format!("  {} / {}", bytes(used), bytes(total))
                    });
                lines.push(Line::styled(
                    format!(" GPU {}  {busy}  {temp}{memory}", clean(&gpu.device)),
                    style,
                ));
            }
        }
        lines
    }

    fn pane(&self, pane: Pane) -> Block<'static> {
        let name = match pane {
            Pane::Queues => " QUEUES ",
            Pane::Encodes => " ENCODES ",
            Pane::Fleet => " FLEET ",
            Pane::Log => " LOG ",
        };
        self.block(name.to_owned(), self.selection.pane == pane)
    }

    fn block(&self, name: String, active: bool) -> Block<'static> {
        Block::default()
            .borders(Borders::ALL)
            .border_style(self.style(if active { Role::Accent } else { Role::Track }))
            .title(Line::styled(name, self.style(Role::Strong)))
    }

    fn rgb(&self, color: Rgb) -> Style {
        if self.theme.colored() {
            Style::default().fg(Color::Rgb(color.0, color.1, color.2))
        } else {
            Style::default()
        }
    }

    fn style(&self, role: Role) -> Style {
        let style = self.rgb(self.theme.color(role));
        if role.is_bold() {
            style.add_modifier(Modifier::BOLD)
        } else {
            style
        }
    }
}

fn marker(selected: bool) -> &'static str {
    if selected { "›" } else { " " }
}

fn clean(text: &str) -> String {
    text.chars()
        .map(|ch| if ch.is_control() { ' ' } else { ch })
        .collect()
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

fn bytes(value: u64) -> String {
    const UNITS: &[&str] = &["B", "KiB", "MiB", "GiB", "TiB", "PiB"];
    let mut n = value as f64;
    let mut unit = 0;
    while n >= 1024.0 && unit < UNITS.len() - 1 {
        n /= 1024.0;
        unit += 1;
    }
    format!("{n:.1} {}", UNITS[unit])
}

fn rate(value: u64) -> String {
    format!("{}/s", bytes(value))
}

pub fn duration(seconds: u64) -> String {
    if seconds < 60 {
        format!("{seconds}s")
    } else if seconds < 3600 {
        format!("{}m", seconds / 60)
    } else if seconds < 86_400 {
        format!("{}h {:02}m", seconds / 3600, seconds / 60 % 60)
    } else {
        format!("{}d {}h", seconds / 86_400, seconds / 3600 % 24)
    }
}
