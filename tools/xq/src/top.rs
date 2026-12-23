//! `xq top`: the queue, the services and the machines on one live screen (plan.md QF-1).
//!
//! It asks for the queue when the daemon's events say that something changed, and otherwise only
//! for the CPU and memory samples, which the daemon has at hand.

use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use x_term::color::{nearest_256, nearest_basic};
use x_term::{Depth, Role, Theme, exit, fmt, text};

use crate::ledger::{Batch, Group, Job, State};
use crate::proto::{self, HostLoad, Request, Response, Sample};
use crate::queue::Queue;
use crate::{Out, Outcome, ask, elapsed, state_role, state_text};

const SAMPLE: Duration = Duration::from_secs(2);
/// Enough for the largest screen's log pane.
const LOG_TAIL: u64 = 64 << 10;

/// What is shown: all of it from the daemon.
#[derive(Default)]
struct Data {
    jobs: Vec<Job>,
    services: Vec<(Job, String)>,
    groups: Vec<Group>,
    hosts: Vec<HostLoad>,
    batches: Vec<Batch>,
    samples: Vec<(i64, Vec<Sample>)>,
}

struct App {
    theme: Theme,
    data: Data,
    /// The selected job's id: rows come and go above it.
    selected: Option<i64>,
    top: usize,
    log: Vec<String>,
    /// The log pane takes the whole screen.
    full_log: bool,
    help: bool,
    /// A kill asks first.
    confirm: Option<i64>,
    notice: Option<(Role, String, Instant)>,
    connected: bool,
}

pub(crate) fn run(paths: &Queue, out: &Out) -> Outcome {
    use std::io::IsTerminal;
    if !std::io::stdout().is_terminal() || !std::io::stdin().is_terminal() {
        return Err((
            "top needs a terminal; xq --json and xq events are for scripts".into(),
            exit::USAGE,
        ));
    }
    let mut app = App::new(out.theme);
    app.refresh(paths)?;
    let stop = Arc::new(AtomicBool::new(false));
    for signal in [
        signal_hook::consts::SIGTERM,
        signal_hook::consts::SIGHUP,
        signal_hook::consts::SIGINT,
    ] {
        signal_hook::flag::register(signal, stop.clone())
            .map_err(|e| (e.to_string(), exit::SOFTWARE))?;
    }
    let failed = |e: io::Error| (format!("top: {e}"), exit::IO_ERR);
    let mut terminal = ratatui::try_init().map_err(failed)?;
    let result = app.run(paths, &mut terminal, &stop);
    ratatui::try_restore().map_err(failed)?;
    result.map(|()| exit::OK).map_err(failed)
}

/// Says when something changed; ends when the daemon does.
fn changes(paths: &Queue) -> Option<mpsc::Receiver<()>> {
    use std::io::BufRead;
    // Only to a daemon that is there: one that was stopped stays stopped.
    if let Queue::Local(paths) = paths {
        std::os::unix::net::UnixStream::connect(&paths.socket).ok()?;
    }
    let mut stream = paths.connect().ok()?;
    proto::send(&mut stream, &Request::Events).ok()?;
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        for line in io::BufReader::new(stream).lines() {
            if line.is_err() || tx.send(()).is_err() {
                return;
            }
        }
    });
    Some(rx)
}

impl App {
    fn new(theme: Theme) -> App {
        App {
            theme,
            data: Data::default(),
            selected: None,
            top: 0,
            log: Vec::new(),
            full_log: false,
            help: false,
            confirm: None,
            notice: None,
            connected: true,
        }
    }

    fn run(
        &mut self,
        paths: &Queue,
        terminal: &mut ratatui::DefaultTerminal,
        stop: &AtomicBool,
    ) -> io::Result<()> {
        let mut events = changes(paths);
        let mut sampled: Option<Instant> = None;
        let mut asked = Instant::now();
        let mut stale = false;
        while !stop.load(Ordering::Relaxed) {
            match &events {
                Some(rx) => loop {
                    match rx.try_recv() {
                        Ok(()) => stale = true,
                        Err(mpsc::TryRecvError::Empty) => break,
                        Err(mpsc::TryRecvError::Disconnected) => {
                            events = None;
                            break;
                        }
                    }
                },
                None if asked.elapsed() > Duration::from_secs(1) => {
                    asked = Instant::now();
                    events = changes(paths);
                    stale = events.is_some();
                }
                None => {}
            }
            self.connected = events.is_some();
            // Many changes at once are one look.
            if stale && self.connected && asked.elapsed() > Duration::from_millis(200) {
                stale = false;
                asked = Instant::now();
                if let Err((e, _)) = self.refresh(paths) {
                    self.say(Role::Error, e);
                }
            }
            if self.connected && sampled.is_none_or(|at| at.elapsed() >= SAMPLE) {
                sampled = Some(Instant::now());
                if let Ok(Response::Samples { samples }) = ask(paths, &Request::Samples) {
                    self.data.samples = samples;
                }
                self.read_log(paths);
            }
            if self
                .notice
                .as_ref()
                .is_some_and(|(_, _, at)| at.elapsed() > Duration::from_secs(5))
            {
                self.notice = None;
            }
            terminal.draw(|frame| self.draw(frame))?;
            let mut ready = event::poll(Duration::from_millis(200))?;
            while ready {
                if let Event::Key(key) = event::read()?
                    && key.kind != KeyEventKind::Release
                {
                    let ctrl_c = key.modifiers.contains(KeyModifiers::CONTROL)
                        && key.code == KeyCode::Char('c');
                    if ctrl_c || self.key(paths, key.code) {
                        return Ok(());
                    }
                    stale = true;
                }
                ready = event::poll(Duration::ZERO)?;
            }
        }
        Ok(())
    }

    fn say(&mut self, role: Role, text: impl Into<String>) {
        self.notice = Some((role, text.into(), Instant::now()));
    }

    fn refresh(&mut self, paths: &Queue) -> Result<(), (String, i32)> {
        let hour = crate::daemon::now_ms() - 3_600_000;
        let request = Request::List {
            since_ms: Some(hour),
            all: false,
            ids: None,
        };
        let Response::Queue {
            mut jobs,
            groups,
            hosts,
            batches,
            ..
        } = ask(paths, &request)?
        else {
            return Err(("the daemon sent no queue".into(), exit::PROTOCOL));
        };
        // Running, then the queue in start order, then what ended, the last first.
        jobs.sort_by_key(|j| {
            let rank = match j.state {
                State::Running | State::Paused => 0,
                State::Queued => 1,
                _ => 2,
            };
            let order = match rank {
                0 => (j.started_ms.unwrap_or(0), 0),
                1 => (-j.priority, j.position),
                _ => (-j.finished_ms.unwrap_or(0), 0),
            };
            (rank, order)
        });
        let services = match ask(paths, &Request::Services)? {
            Response::Services { services } => {
                services.into_iter().map(|s| (s.job, s.status)).collect()
            }
            _ => Vec::new(),
        };
        self.data = Data {
            jobs,
            services,
            groups,
            hosts,
            batches,
            samples: std::mem::take(&mut self.data.samples),
        };
        if self.position().is_none() {
            self.selected = self.rows().first().map(|(job, _)| job.id);
        }
        self.read_log(paths);
        Ok(())
    }

    /// Services first, then jobs; with a service's status.
    fn rows(&self) -> Vec<(&Job, Option<&str>)> {
        let services = self
            .data
            .services
            .iter()
            .map(|(j, s)| (j, Some(s.as_str())));
        services
            .chain(self.data.jobs.iter().map(|j| (j, None)))
            .collect()
    }

    fn position(&self) -> Option<usize> {
        let id = self.selected?;
        self.rows().iter().position(|(job, _)| job.id == id)
    }

    fn read_log(&mut self, paths: &Queue) {
        self.log.clear();
        let Some(id) = self.selected else { return };
        let bytes = match paths {
            Queue::Local(paths) => end_of(&paths.log(id)).unwrap_or_default(),
            _ => crate::remote_tail(paths, id, 200).unwrap_or_default(),
        };
        self.log = shown_lines(&bytes);
    }

    /// Whether to leave.
    fn key(&mut self, paths: &Queue, key: KeyCode) -> bool {
        if let Some(id) = self.confirm.take() {
            if key == KeyCode::Char('y') {
                let refs = vec![id.to_string()];
                self.act(paths, Request::Kill { refs, all: false });
            } else {
                self.say(Role::Muted, "nothing was killed");
            }
            return false;
        }
        if self.help {
            self.help = false;
            return false;
        }
        let count = self.rows().len();
        let at = self.position().unwrap_or(0);
        let mut go = |to: usize| {
            self.selected = self
                .rows()
                .get(to.min(count.saturating_sub(1)))
                .map(|r| r.0.id);
        };
        match key {
            KeyCode::Down | KeyCode::Char('j') => go(at + 1),
            KeyCode::Up | KeyCode::Char('k') => go(at.saturating_sub(1)),
            KeyCode::PageDown => go(at + 10),
            KeyCode::PageUp => go(at.saturating_sub(10)),
            KeyCode::Home | KeyCode::Char('g') => go(0),
            KeyCode::End | KeyCode::Char('G') => go(count),
            KeyCode::Char('?') => self.help = true,
            KeyCode::Char('q') => return true,
            KeyCode::Esc if self.full_log => self.full_log = false,
            KeyCode::Esc => return true,
            KeyCode::Enter | KeyCode::Char('l') => self.full_log = !self.full_log,
            _ => {
                let Some((job, _)) = self.rows().get(at).copied() else {
                    return false;
                };
                let (id, state) = (job.id, job.state);
                let refs = vec![id.to_string()];
                match key {
                    KeyCode::Char('p') if state == State::Paused => {
                        self.act(paths, Request::Resume { refs, group: None });
                    }
                    KeyCode::Char('p') => self.act(paths, Request::Pause { refs, group: None }),
                    KeyCode::Char('K') if state.finished() => {
                        self.say(Role::Muted, format!("job {id} has ended"));
                    }
                    KeyCode::Char('K') => self.confirm = Some(id),
                    KeyCode::Char('r') => {
                        self.act(
                            paths,
                            Request::Restart {
                                refs,
                                failed: false,
                            },
                        );
                    }
                    KeyCode::Char(sign @ ('+' | '-')) => self.act(
                        paths,
                        Request::Priority {
                            reference: id.to_string(),
                            value: if sign == '+' { 1 } else { -1 },
                            relative: true,
                        },
                    ),
                    _ => {}
                }
            }
        }
        self.read_log(paths);
        false
    }

    fn act(&mut self, paths: &Queue, request: Request) {
        match ask(paths, &request) {
            Ok(Response::Done { lines, .. }) => self.say(Role::Done, lines.join("; ")),
            Ok(_) => {}
            Err((e, _)) => self.say(Role::Error, e),
        }
    }

    // ---------------------------------------------------------------------------------------- drawing

    fn style(&self, role: Role) -> Style {
        let mut style = Style::new();
        if role.is_bold() {
            style = style.add_modifier(Modifier::BOLD);
        }
        if role == Role::Strong {
            return style;
        }
        let rgb = self.theme.color(role);
        style.fg(match self.theme.depth {
            Depth::None => Color::Reset,
            Depth::TrueColor => Color::Rgb(rgb.0, rgb.1, rgb.2),
            Depth::Ansi256 => Color::Indexed(nearest_256(rgb)),
            // An SGR code: 30 to 37, 90 to 97, or 39 for the terminal's own.
            Depth::Basic => match nearest_basic(rgb) {
                code @ 30..=37 => Color::Indexed(code - 30),
                code @ 90..=97 => Color::Indexed(code - 82),
                _ => Color::Reset,
            },
        })
    }

    fn draw(&mut self, frame: &mut Frame) {
        let hosts = u16::from(self.data.hosts.len() > 1);
        let [title, machines, body, status] = Layout::vertical([
            Constraint::Length(1),
            Constraint::Length(hosts),
            Constraint::Fill(1),
            Constraint::Length(1),
        ])
        .areas(frame.area());
        self.draw_title(frame, title);
        self.draw_hosts(frame, machines);
        if self.help {
            self.draw_help(frame, body);
        } else if self.full_log {
            self.draw_log(frame, body);
        } else {
            let [list, log] =
                Layout::vertical([Constraint::Percentage(60), Constraint::Fill(1)]).areas(body);
            self.draw_list(frame, list);
            self.draw_log(frame, log);
        }
        self.draw_status(frame, status);
    }

    fn draw_title(&self, frame: &mut Frame, area: Rect) {
        let count = |state| self.data.jobs.iter().filter(|j| j.state == state).count();
        let dot = self.theme.glyph(" · ", " | ");
        let mut parts = vec![
            format!("{} running", count(State::Running) + count(State::Paused)),
            format!("{} queued", count(State::Queued)),
        ];
        let online = self.data.services.iter().filter(|(_, s)| s == "online");
        if !self.data.services.is_empty() {
            let all = self.data.services.len();
            parts.push(format!("{}/{all} services online", online.count()));
        }
        let paused = self.data.groups.iter().filter(|g| g.paused);
        let paused: Vec<&str> = paused.map(|g| g.name.as_str()).collect();
        if !paused.is_empty() {
            parts.push(format!("paused: {}", paused.join(", ")));
        }
        for batch in self.data.batches.iter().rev().take(2) {
            let progress = crate::batches::progress(&batch.counts);
            parts.push(format!("%{} {}: {progress}", batch.id, batch.name));
        }
        let mut line = Line::from(vec![
            Span::styled(" xq ", self.style(Role::Accent)),
            Span::raw(parts.join(dot)),
        ]);
        if !self.connected {
            line.push_span(Span::styled(
                format!("{dot}the daemon is not running"),
                self.style(Role::Warning),
            ));
        }
        frame.render_widget(line, area);
    }

    fn draw_hosts(&self, frame: &mut Frame, area: Rect) {
        let mut line = Line::raw(" ");
        for host in &self.data.hosts {
            let load = f64::from(host.running) / f64::from(host.slots.max(1));
            let (full, rest) = self.theme.bar_parts(load, 6);
            line.push_span(Span::raw(format!("{} ", host.name)));
            line.push_span(Span::styled(full, self.style(Role::Bar)));
            line.push_span(Span::styled(rest, self.style(Role::Track)));
            let text = format!(" {}/{}   ", host.running, host.slots);
            line.push_span(Span::styled(text, self.style(Role::Muted)));
        }
        frame.render_widget(line, area);
    }

    fn draw_list(&mut self, frame: &mut Frame, area: Rect) {
        let height = usize::from(area.height);
        let at = self.position().unwrap_or(0);
        self.top = self.top.min(at).max((at + 1).saturating_sub(height));
        let rows = self.rows();
        if rows.is_empty() {
            let line = Line::styled("   no jobs", self.style(Role::Muted));
            return frame.render_widget(line, area);
        }
        let width = usize::from(area.width);
        // The columns that fit, the least useful dropped first.
        let (graphs, times) = (width >= 90, width >= 60);
        let now = crate::daemon::now_ms();
        let lines: Vec<Line> = rows
            .iter()
            .enumerate()
            .skip(self.top)
            .take(height)
            .map(|(i, (job, status))| {
                let state = status.map_or_else(|| state_text(job), str::to_string);
                let role = match *status {
                    Some("online") => Role::Done,
                    Some("errored") => Role::Error,
                    Some(_) => Role::Warning,
                    None => state_role(job.state),
                };
                let name = crate::shown_name(job).unwrap_or_default();
                let mut spans = vec![
                    Span::styled(format!(" {:>5} ", job.id), self.style(Role::Muted)),
                    Span::styled(cell(&name, 14), self.style(Role::Strong)),
                    Span::styled(cell(&state, 18), self.style(role)),
                ];
                if times {
                    let end = job.finished_ms.unwrap_or(now);
                    let took = job
                        .started_ms
                        .map_or_else(String::new, |s| elapsed(end - s));
                    spans.push(Span::styled(
                        format!("{:>8} ", text::truncate(&took, 8, "…")),
                        self.style(Role::Time),
                    ));
                }
                if graphs {
                    spans.extend(self.graph(job.id));
                }
                let used: usize = spans.iter().map(|s| text::width(&s.content)).sum();
                let command = clean(&job.command_line());
                let room = width.saturating_sub(used + 1);
                let ellipsis = self.theme.glyph("…", "...");
                spans.push(Span::raw(text::truncate(&command, room, ellipsis)));
                let mut line = Line::from(spans);
                if i == at {
                    line = line.style(Style::new().add_modifier(Modifier::REVERSED));
                }
                line
            })
            .collect();
        frame.render_widget(ratatui::text::Text::from(lines), area);
    }

    /// CPU as a sparkline with its last value, and memory.
    fn graph(&self, id: i64) -> Vec<Span<'static>> {
        let samples = self.data.samples.iter().find(|(job, _)| *job == id);
        let samples = samples.map_or(&[][..], |(_, samples)| samples);
        let cpu: Vec<f64> = samples
            .windows(2)
            .map(|pair| {
                let wall = (pair[1].ms - pair[0].ms).max(1) as f64;
                pair[1].cpu_ms.saturating_sub(pair[0].cpu_ms) as f64 / wall * 100.0
            })
            .collect();
        let shown = &cpu[cpu.len().saturating_sub(10)..];
        let (percent, memory) = match (cpu.last(), samples.last()) {
            (Some(cpu), Some(last)) => (format!("{cpu:.0}%"), fmt::size(last.mem)),
            (None, Some(last)) => (String::new(), fmt::size(last.mem)),
            _ => Default::default(),
        };
        vec![
            Span::styled(
                format!("{:>10}", sparkline(shown, self.theme.unicode)),
                self.style(Role::Bar),
            ),
            Span::styled(format!("{percent:>6} "), self.style(Role::Percent)),
            Span::styled(format!("{memory:>10}  "), self.style(Role::Size)),
        ]
    }

    fn draw_log(&self, frame: &mut Frame, area: Rect) {
        let [head, body] =
            Layout::vertical([Constraint::Length(1), Constraint::Fill(1)]).areas(area);
        let rule = self.theme.glyph("─", "-");
        let title = self
            .selected
            .map_or_else(String::new, |id| format!(" log of {id} "));
        let rest = usize::from(area.width).saturating_sub(text::width(&title) + 2);
        let text = format!("{}{title}{}", rule.repeat(2), rule.repeat(rest));
        frame.render_widget(Line::styled(text, self.style(Role::Muted)), head);
        let from = self.log.len().saturating_sub(usize::from(body.height));
        let lines: Vec<Line> = self.log[from..]
            .iter()
            .map(|l| Line::raw(l.as_str()))
            .collect();
        frame.render_widget(ratatui::text::Text::from(lines), body);
    }

    fn draw_status(&self, frame: &mut Frame, area: Rect) {
        if let Some(id) = self.confirm {
            let line = Line::styled(
                format!(" kill {id}? y: yes, any other key: no"),
                self.style(Role::Warning),
            );
            return frame.render_widget(line, area);
        }
        if let Some((role, text, _)) = &self.notice {
            return frame.render_widget(
                Line::styled(format!(" {}", clean(text)), self.style(*role)),
                area,
            );
        }
        let mut line = Line::raw(" ");
        for (key, what) in [
            ("p", "pause"),
            ("K", "kill"),
            ("r", "restart"),
            ("+/-", "priority"),
            ("l", "log"),
            ("?", "help"),
            ("q", "quit"),
        ] {
            line.push_span(Span::styled(key, self.style(Role::Strong).bold_key()));
            line.push_span(Span::styled(format!(" {what}   "), self.style(Role::Muted)));
        }
        frame.render_widget(line, area);
    }

    fn draw_help(&self, frame: &mut Frame, area: Rect) {
        let lines: Vec<Line> = [
            ("up, down, j, k", "select a job or a service"),
            ("PgUp, PgDn, g, G", "further"),
            ("Enter, l", "its log on the whole screen, and back"),
            ("p", "pause it, or let it go on"),
            ("K", "kill it (asks first)"),
            ("r", "restart it"),
            ("+, -", "raise or lower its priority"),
            ("q, Esc", "leave; the jobs go on"),
        ]
        .iter()
        .map(|(keys, what)| {
            Line::from(vec![
                Span::styled(format!("   {keys:<20}"), self.style(Role::Accent)),
                Span::raw(*what),
            ])
        })
        .collect();
        frame.render_widget(ratatui::text::Text::from(lines), area);
    }
}

trait BoldKey {
    fn bold_key(self) -> Self;
}

impl BoldKey for Style {
    fn bold_key(self) -> Self {
        self.add_modifier(Modifier::BOLD)
    }
}

fn cell(content: &str, width: usize) -> String {
    let content = text::truncate(&clean(content), width - 1, "…");
    text::pad(&content, width)
}

/// Text without what would move the cursor or change the screen.
fn clean(content: &str) -> String {
    text::strip(content)
        .chars()
        .map(|c| match c {
            '\t' => ' ',
            c if c.is_control() => '\u{fffd}',
            c => c,
        })
        .collect()
}

/// From nothing to the most among them, or one whole CPU if that is more.
fn sparkline(values: &[f64], unicode: bool) -> String {
    let marks: Vec<char> = if unicode {
        "▁▂▃▄▅▆▇█"
    } else {
        "_.-=+*%#"
    }
    .chars()
    .collect();
    let most = values.iter().copied().fold(100.0, f64::max);
    values
        .iter()
        .map(|v| marks[((v / most * 7.0).round() as usize).min(7)])
        .collect()
}

fn end_of(path: &std::path::Path) -> io::Result<Vec<u8>> {
    use std::io::{Read, Seek, SeekFrom};
    let mut file = std::fs::File::open(path)?;
    let length = file.metadata()?.len();
    file.seek(SeekFrom::Start(length.saturating_sub(LOG_TAIL)))?;
    let mut bytes = Vec::new();
    file.take(LOG_TAIL).read_to_end(&mut bytes)?;
    Ok(bytes)
}

/// A log's lines as a terminal would leave them: a line drawn over with `\r` shows its last state.
fn shown_lines(bytes: &[u8]) -> Vec<String> {
    let content = String::from_utf8_lossy(bytes);
    content
        .lines()
        .map(|line| {
            let line = line.trim_end_matches('\r');
            clean(line.rsplit('\r').next().unwrap_or_default())
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    fn screen(app: &mut App, width: u16, height: u16) -> String {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        terminal.draw(|frame| app.draw(frame)).unwrap();
        let buffer = terminal.backend().buffer().clone();
        let lines = buffer.content().chunks(usize::from(width));
        lines
            .map(|row| row.iter().map(|c| c.symbol()).collect::<String>() + "\n")
            .collect()
    }

    #[test]
    fn the_screen_shows_jobs_services_hosts_and_the_log() {
        let mut app = App::new(Theme::detect(false, x_term::ColorChoice::Never, None));
        let job = |id: i64, state: State, command: &str| Job {
            id,
            state,
            argv: vec![command.into()],
            started_ms: Some(1000),
            ..Job::default()
        };
        app.data.jobs = vec![
            job(4, State::Running, "encode"),
            job(5, State::Queued, "next"),
        ];
        let mut web = job(2, State::Running, "serve");
        web.name = Some("web".into());
        app.data.services = vec![(web, "online".into())];
        app.data.hosts = ["here", "far"]
            .map(|name| HostLoad {
                name: name.into(),
                running: 1,
                slots: 2,
                ..HostLoad::default()
            })
            .into();
        let sample = |ms: i64, cpu_ms: u64| Sample {
            ms,
            cpu_ms,
            mem: 5 << 20,
        };
        app.data.samples = vec![(4, vec![sample(0, 0), sample(2000, 1000)])];
        app.selected = Some(4);
        app.log = shown_lines(b"one\r\n 1%\r 2%\nthree \x1b[31mred\x1b[2J");
        let text = screen(&mut app, 110, 20);
        for part in [
            "1 running",
            "1 queued",
            "1/1 services online",
            "far",
            "1/2",
            "web",
            "online",
            "encode",
            "50%",
            "5.0 MiB",
            "next",
            "log of 4",
            " 2%",
            "three red",
            "restart",
        ] {
            assert!(text.contains(part), "{part}:\n{text}");
        }
        assert!(!text.contains("1%\n") && !text.contains('\x1b'));
        // Small screens drop columns, and nothing panics.
        for (width, height) in [(60, 10), (30, 5), (8, 3), (1, 1)] {
            screen(&mut app, width, height);
        }
        app.confirm = Some(4);
        assert!(screen(&mut app, 80, 10).contains("kill 4?"));
        app.help = true;
        assert!(screen(&mut app, 80, 20).contains("raise or lower"));
    }

    #[test]
    fn sparklines_scale_to_one_cpu_or_more() {
        assert_eq!(sparkline(&[0.0, 50.0, 100.0], true), "▁▅█");
        assert_eq!(sparkline(&[100.0, 800.0], true), "▂█");
    }
}
