use std::collections::BTreeMap;

use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, Paragraph};
use x_term::color::Rgb;
use x_term::text::{truncate, width as cells};
use x_term::theme::{Role, Theme};
use xdis_core::{JobState, TaskKind, TaskState, naming::SceneName};
use xdis_wire::{MonitorJob, QueueView, SourceProgress, TransferDirection};

use super::model::Model;

/// The width from which the log goes beside the encodes instead of under them.
const SIDE_BY_SIDE: u16 = 96;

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
            Pane::Queues => (&mut self.queue, model.queues().len()),
            Pane::Encodes => (&mut self.job, jobs(model).len()),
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

/// The encodes that are running now. A paused one stays, so that it can be resumed.
/// "S01E01", from the output's name. A source can be called anything ("1x01 Pilot.mkv").
fn episode(job: &MonitorJob) -> Option<String> {
    let name = job.output.file_stem()?.to_string_lossy();
    let scene = SceneName::parse(&name);
    let (Some(season), Some(number)) = (scene.season, scene.episode) else {
        return job.episode.clone();
    };
    Some(format!("S{season:02}E{number:02}"))
}

pub fn jobs(model: &Model) -> Vec<&MonitorJob> {
    let mut jobs: Vec<_> = model
        .state
        .jobs
        .values()
        .filter(|job| {
            matches!(job.view.state, JobState::Open | JobState::Muxing)
                && job
                    .xq_state
                    .as_deref()
                    .is_none_or(|state| matches!(state, "running" | "paused"))
        })
        .collect();
    jobs.sort_by_key(|job| (&job.view.queue, job.order, job.view.id));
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
        let queues = 2 * self.model.queues().len().max(1) as u16;
        let queue_rows = queues.min((area.height / 5).max(2)) + 2;
        let body = area.height.saturating_sub(1 + queue_rows + info_rows);
        let beside = area.width >= SIDE_BY_SIDE;
        let log_rows = if !beside && area.height >= 28 {
            (area.height / 8).min(7)
        } else {
            0
        };
        // The encodes get what they ask for after the machines, and always two fifths.
        let wanted = 2 + (4 * jobs(self.model).len() as u16).max(1);
        let least = wanted.min(body * 2 / 5).max(3) + log_rows;
        let plan = self.fleet_plan(
            area.width,
            body.saturating_sub(least),
            body.saturating_sub(wanted + log_rows),
        );
        let [header, queue, encode, log, fleet, footer] = Layout::vertical([
            Constraint::Length(1),
            Constraint::Length(queue_rows),
            Constraint::Min(3),
            Constraint::Length(log_rows),
            Constraint::Length(plan.height),
            Constraint::Length(info_rows),
        ])
        .areas(area);
        let (encode, log) = if beside {
            let [left, right] =
                Layout::horizontal([Constraint::Fill(1), Constraint::Fill(1)]).areas(encode);
            (left, right)
        } else {
            (encode, log)
        };
        self.header(frame, header);
        self.queues(frame, queue);
        self.encodes(frame, encode);
        if log.height > 0 {
            self.log(frame, log);
        }
        self.fleet(frame, fleet, plan);
        if info_rows > 0 {
            let help = if self.replay {
                "q quit   Tab pane   ↑↓ select   ←→ host   ? help"
            } else {
                "q quit   Tab pane   ↑↓ select   ←→ host   +/− slots   Enter edit   d drain   a add   x remove   p pause   K stop   l log   ? help"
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
            let content: Vec<_> = content
                .iter()
                .flat_map(|line| wrap(&clean(line), usize::from(width) - 2))
                .collect();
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
                .map(|line| Line::from(line.as_str()))
                .collect();
            frame.render_widget(
                Paragraph::new(rows).block(self.block(clean(title), true)),
                rect,
            );
        }
    }

    fn log(&self, frame: &mut Frame<'_>, area: Rect) {
        let block = self.pane(Pane::Log);
        let inner = block.inner(area);
        let end = self.model.log.len().saturating_sub(self.selection.log);
        let rows: Vec<_> = self
            .model
            .log
            .iter()
            .take(end)
            .skip(end.saturating_sub(inner.height.into()))
            .map(|line| Line::styled(self.fit(line, inner.width.into()), self.style(Role::Muted)))
            .collect();
        frame.render_widget(Paragraph::new(rows).block(block), area);
    }

    fn header(&self, frame: &mut Frame<'_>, rect: Rect) {
        let state = &self.model.state;
        let (running, slots) = state
            .hosts
            .values()
            .fold((0u32, 0u32), |(running, slots), h| {
                (running + u32::from(h.running), slots + u32::from(h.slots))
            });
        // An empty sum of floats is -0.
        let fps = state.jobs.values().fold(0.0, |fps, j| fps + j.view.fps);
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
        } else if let Some(note) = state.notes.first() {
            // The whole text is in the log and in `xdis2 fleet`.
            format!("  ·  {}", self.fit(note, usize::from(rect.width) / 3))
        } else {
            String::new()
        };
        let detail = format!(
            "  ·  {} queues  ·  {} hosts  ·  {running}/{slots} slots  ·  {fps:.1} fps  ·  today {}  {} → {}",
            self.model.queues().len(),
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
        let inner = block.inner(area);
        let max = usize::from(inner.height).div_ceil(2);
        let queues = self.model.queues();
        let selected = self.selection.queue.min(queues.len().saturating_sub(1));
        let start = selected.saturating_sub(max.saturating_sub(1));
        let mut lines: Vec<_> = queues
            .into_iter()
            .enumerate()
            .skip(start)
            .take(max)
            .flat_map(|(index, queue)| {
                [
                    self.queue_line(
                        queue,
                        index == selected && self.selection.pane == Pane::Queues,
                    ),
                    self.queue_totals(queue, inner.width.into()),
                ]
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
        let failed = self
            .model
            .state
            .jobs
            .values()
            .filter(|job| job.view.queue == queue.name && job.view.state == JobState::Failed)
            .count();
        let failed = if failed > 0 {
            format!("  {failed} failed")
        } else {
            String::new()
        };
        let info = format!(
            "  {state}  w{}  {}/{} open  {} waiting  {} done",
            queue.policy.weight, queue.open, queue.slots, queue.waiting, queue.done,
        );
        Line::from(vec![
            Span::styled(
                format!("{} {}", marker(selected), clean(&queue.name)),
                self.style(if selected { Role::Strong } else { Role::Accent }),
            ),
            Span::styled(info, self.style(Role::Muted)),
            Span::styled(failed, self.style(Role::Warning)),
            Span::styled(
                format!("  ETA {eta}    {}", clean(&queue.titles.join(", "))),
                self.style(Role::Muted),
            ),
        ])
    }

    /// Frames encoded, and the source bytes they stand for against the bytes written.
    fn queue_totals(&self, queue: &QueueView, width: usize) -> Line<'static> {
        let style = self.style(Role::Muted);
        let Some(totals) = self.model.totals(queue) else {
            return Line::styled("    —", style);
        };
        let fraction = totals.frames as f64 / totals.total_frames.max(1) as f64;
        let text = format!(
            "  {:.1}%  {}/{} frames  ·  {}{} in → {} out",
            fraction * 100.0,
            count(totals.frames),
            count(totals.total_frames),
            if totals.estimated { "≈" } else { "" },
            bytes(totals.input_bytes),
            bytes(totals.output_bytes),
        );
        let length = width.saturating_sub(4 + cells(&text)).clamp(5, 32);
        let mut spans = vec![Span::raw("    ")];
        spans.extend(self.bar(fraction, length, self.progress_style(fraction)));
        spans.push(Span::styled(text, style));
        Line::from(spans)
    }

    fn encodes(&self, frame: &mut Frame<'_>, area: Rect) {
        let block = self.pane(Pane::Encodes);
        let inner = block.inner(area);
        let jobs = jobs(self.model);
        let max = usize::from(inner.height);
        let width = usize::from(inner.width);
        let selected = self.selection.job.min(jobs.len().saturating_sub(1));
        // Name and progress at least, then the chunks, then what each machine is doing.
        let shown = jobs.len().min((max / 2).max(1));
        let start = (selected + 1).saturating_sub(shown);
        let mut blocks: Vec<_> = jobs
            .into_iter()
            .enumerate()
            .skip(start)
            .take(shown)
            .map(|(index, job)| {
                let chosen = index == selected && self.selection.pane == Pane::Encodes;
                let mut lines = vec![
                    self.encode_line(job, width, chosen),
                    self.progress(job, width),
                    self.chunks(job, width),
                ];
                lines.extend(self.activity(job, width));
                lines
            })
            .collect();
        // Take a line at a time from the longest, the last first.
        while blocks.iter().map(Vec::len).sum::<usize>() > max {
            let Some(longest) = blocks.iter_mut().max_by_key(|lines| lines.len()) else {
                break;
            };
            longest.pop();
        }
        let mut lines: Vec<_> = blocks.into_iter().flatten().collect();
        if lines.is_empty() {
            lines.push(Line::styled(" No active encodes", self.style(Role::Muted)));
        }
        frame.render_widget(Paragraph::new(lines).block(block), area);
    }

    fn encode_line(&self, job: &MonitorJob, width: usize, selected: bool) -> Line<'static> {
        let state = if job.xq_state.as_deref() == Some("paused") {
            "paused"
        } else if job.view.state == JobState::Muxing {
            "muxing"
        } else if job
            .tasks
            .iter()
            .any(|t| t.kind == TaskKind::Encode && t.state == TaskState::Running)
        {
            "encoding"
        } else {
            "starting"
        };
        let mut head = format!("{} {}  #{}", marker(selected), job.view.queue, job.view.id);
        if let Some(episode) = episode(job) {
            head.push_str(&format!("  {}", clean(&episode)));
        }
        // Before the title, which is cut where there is no room.
        if let Some(times) = job.view.oversize {
            head.push_str(&format!("  LARGE {times:.1}x"));
        }
        let head = format!("{head}  {}", job.view.title);
        let room = width.saturating_sub(state.len() + 2);
        Line::from(vec![
            Span::styled(
                self.fit(&head, room),
                self.style(if selected { Role::Strong } else { Role::Accent }),
            ),
            Span::styled(format!("  {state}"), self.style(Role::Muted)),
        ])
    }

    fn progress(&self, job: &MonitorJob, width: usize) -> Line<'static> {
        let fraction = job.view.frames as f64 / job.view.total_frames.max(1) as f64;
        let eta = job.eta_seconds.map_or_else(|| "—".into(), duration);
        let rate = format!("  {:.1} fps  ETA {eta}", job.view.fps);
        let percent = format!("  {:.1}%", fraction * 100.0);
        let mut text = format!(
            "{percent}  {}/{}{rate}",
            job.view.frames, job.view.total_frames
        );
        if cells(&text) + 12 > width {
            text = percent + &rate;
        }
        let length = width.saturating_sub(4 + cells(&text)).clamp(4, 32);
        let mut spans = vec![Span::raw("    ")];
        spans.extend(self.bar(fraction, length, self.progress_style(fraction)));
        spans.push(Span::styled(text, self.style(Role::Muted)));
        Line::from(spans)
    }

    fn progress_style(&self, fraction: f64) -> Style {
        if self.gradient && self.theme.colored() {
            self.rgb(Rgb(45, 170, 93).blend(self.theme.color(Role::Bar), fraction as f32))
        } else {
            self.style(Role::Bar)
        }
    }

    /// One thin line for the chunks: green when checked, crimson while they encode.
    fn chunks(&self, job: &MonitorJob, width: usize) -> Line<'static> {
        let mut spans = vec![Span::raw("    ")];
        let n = width.saturating_sub(32).clamp(4, 96);
        let chunks: Vec<_> = job
            .tasks
            .iter()
            .filter(|task| task.kind == TaskKind::Encode)
            .collect();
        let stride = chunks.len().div_ceil(n).max(1);
        let thin = self.theme.colored() && self.theme.unicode;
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
            // Shape tells the states apart where colour cannot.
            let (symbol, color) = if group.iter().all(|task| task.state == TaskState::Verified) {
                (self.theme.glyph("━", "#"), Role::Done)
            } else if running > 0 {
                (if thin { "━" } else { ">" }, Role::Bar)
            } else if group.iter().any(|task| task.state == TaskState::Failed) {
                ("!", Role::Error)
            } else if thin {
                ("━", Role::Track)
            } else {
                (self.theme.glyph("─", "-"), Role::Track)
            };
            spans.push(Span::styled(symbol, self.style(color)));
        }
        spans.push(Span::styled(
            format!(
                "  {}/{} chunks  {working} active",
                job.view.verified, job.view.chunks
            ),
            self.style(Role::Muted),
        ));
        Line::from(spans)
    }

    /// What each machine and step of an encode is doing, on as many lines as that takes.
    fn activity(&self, job: &MonitorJob, width: usize) -> Vec<Line<'static>> {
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
        let mut busy: Vec<_> = hosts.iter().collect();
        busy.sort_by_key(|(host, _)| self.model.place(host));
        let mut labels: Vec<_> = busy
            .into_iter()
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
            let percent = transfer.bytes.saturating_mul(100) / transfer.total_bytes.max(1);
            let kind = match transfer.direction {
                TransferDirection::Stage => "staging",
                TransferDirection::Return => "returning",
                TransferDirection::Piece => {
                    let chunk = transfer.chunk.unwrap_or_default();
                    labels.push(format!("piece {chunk} → {} {percent}%", transfer.host));
                    continue;
                }
            };
            let batch = if transfer.batch { " batch" } else { "" };
            labels.push(format!("{} {kind}{batch} {percent}%", transfer.host));
        }
        for (host, source) in &job.sources {
            let step = match source {
                SourceProgress::Staging => "staging",
                SourceProgress::Checking => "checking",
                SourceProgress::Indexing => "indexing",
                // Ready, and waiting for an encode.
                SourceProgress::Staged | SourceProgress::Indexed => continue,
            };
            let staging = job
                .transfers
                .iter()
                .any(|t| t.direction == TransferDirection::Stage && t.host == *host);
            if !hosts.contains_key(host.as_str()) && !staging {
                labels.push(format!("{host} {step}"));
            }
        }
        let mut lines: Vec<String> = Vec::new();
        for label in labels {
            match lines.last_mut() {
                Some(line) if cells(line) + cells(&label) + 9 <= width => {
                    line.push_str("  ·  ");
                    line.push_str(&label);
                }
                _ => lines.push(label),
            }
        }
        lines
            .into_iter()
            .map(|line| {
                let line = self.fit(&line, width.saturating_sub(4));
                Line::styled(format!("    {line}"), self.style(Role::Muted))
            })
            .collect()
    }

    /// A thin bar in pip's style: a heavy line with a half cell at its edge, on a grey line of
    /// the same weight. Without colour the track is a lighter line instead.
    pub(super) fn bar(&self, fraction: f64, width: usize, fill: Style) -> Vec<Span<'static>> {
        let track = self.style(Role::Track);
        if !(self.theme.colored() && self.theme.unicode) {
            let (full, empty) = self.theme.bar_parts(fraction, width);
            return vec![Span::styled(full, fill), Span::styled(empty, track)];
        }
        let halves = (fraction.clamp(0.0, 1.0) * width as f64 * 2.0) as usize;
        let (full, half) = (halves / 2, halves % 2);
        let mut spans = vec![Span::styled(
            format!("{}{}", "━".repeat(full), "╸".repeat(half)),
            fill,
        )];
        let rest = width - full - half;
        if rest > 0 {
            // The track starts half a cell in, so the edge shows on a whole cell too.
            let gap = full > 0 && half == 0;
            spans.push(Span::styled(
                format!(
                    "{}{}",
                    if gap { "╺" } else { "" },
                    "━".repeat(rest - usize::from(gap))
                ),
                track,
            ));
        }
        spans
    }

    fn fit(&self, text: &str, width: usize) -> String {
        truncate(&clean(text), width, self.theme.ellipsis())
    }

    pub(super) fn pane(&self, pane: Pane) -> Block<'static> {
        let name = match pane {
            Pane::Queues => " QUEUES ",
            Pane::Encodes => " ENCODES ",
            Pane::Fleet => " FLEET ",
            Pane::Log => " LOG ",
        };
        self.block(name.to_owned(), self.selection.pane == pane)
    }

    pub(super) fn block(&self, name: String, active: bool) -> Block<'static> {
        Block::default()
            .borders(Borders::ALL)
            .border_style(self.style(if active { Role::Accent } else { Role::Track }))
            .title(Line::styled(name, self.style(Role::Strong)))
    }

    pub(super) fn rgb(&self, color: Rgb) -> Style {
        if self.theme.colored() {
            Style::default().fg(Color::Rgb(color.0, color.1, color.2))
        } else {
            Style::default()
        }
    }

    pub(super) fn style(&self, role: Role) -> Style {
        let style = self.rgb(self.theme.color(role));
        if role.is_bold() {
            style.add_modifier(Modifier::BOLD)
        } else {
            style
        }
    }
}

pub(super) fn marker(selected: bool) -> &'static str {
    if selected { "›" } else { " " }
}

pub(super) fn clean(text: &str) -> String {
    text.chars()
        .map(|ch| if ch.is_control() { ' ' } else { ch })
        .collect()
}

/// `123,456`
fn count(value: u64) -> String {
    let digits = value.to_string();
    let mut out = String::new();
    for (i, digit) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(digit);
    }
    out
}

pub(super) fn bytes(value: u64) -> String {
    const UNITS: &[&str] = &["B", "KiB", "MiB", "GiB", "TiB", "PiB"];
    let mut n = value as f64;
    let mut unit = 0;
    while n >= 1024.0 && unit < UNITS.len() - 1 {
        n /= 1024.0;
        unit += 1;
    }
    format!("{n:.1} {}", UNITS[unit])
}

pub(super) fn rate(value: u64) -> String {
    format!("{}/s", bytes(value))
}

/// An amount of memory given in MiB.
/// The line in rows of at most `width` characters, broken at spaces where there are some.
fn wrap(line: &str, width: usize) -> Vec<String> {
    let mut rows = Vec::new();
    let mut rest: Vec<char> = line.chars().collect();
    while rest.len() > width {
        let space = rest[..=width].iter().rposition(|c| *c == ' ');
        let at = space.filter(|at| *at > width / 2).unwrap_or(width);
        let next = rest.split_off(at);
        rows.push(std::mem::replace(&mut rest, next).into_iter().collect());
        if rest[0] == ' ' {
            rest.remove(0);
        }
    }
    rows.push(rest.into_iter().collect());
    rows
}

pub fn gib(mib: u64) -> String {
    let text = format!("{:.1}", mib as f64 / 1024.0);
    format!("{} GiB", text.strip_suffix(".0").unwrap_or(&text))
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

#[cfg(test)]
mod tests {
    #[test]
    fn long_lines_are_broken_at_spaces() {
        let wrap = super::wrap;
        assert_eq!(wrap("", 10), [""]);
        assert_eq!(wrap("0123456789", 10), ["0123456789"]);
        assert_eq!(wrap("one two three", 9), ["one two", "three"]);
        assert_eq!(wrap("0123456789ab", 10), ["0123456789", "ab"]);
    }
}
