//! The terminal is a client of the event stream. Controls invoke the normal CLI commands.

mod hosts;
mod link;
mod local;
mod machines;

use std::collections::VecDeque;
use std::ffi::OsString;
use std::io::{self, BufReader, IsTerminal, Stdout};
use std::path::PathBuf;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
    mpsc,
};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, ensure};
use crossterm::{
    event::{Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers},
    execute,
    terminal::{self, EnterAlternateScreen, LeaveAlternateScreen},
};
use ratatui::{Terminal, backend::CrosstermBackend};
use x_term::{
    color::{ColorChoice, Rgb},
    theme::{Role, Theme},
};
use xdis_monitor::{Model, Pane, Screen, Selection, jobs};
use xdis_wire::HostView;

use crate::cli::Env;
use link::{Input, Link, Target, argv};

const FRAME_INTERVAL: Duration = Duration::from_millis(100);

#[derive(Debug, clap::Args)]
pub(crate) struct Args {
    /// Read the event stream on a host from hosts.toml
    #[arg(long, conflicts_with = "replay")]
    on: Option<String>,
    /// Present the latest recorded monitor state from an NDJSON file
    #[arg(long, value_name = "FILE")]
    replay: Option<PathBuf>,
    /// Hide the control bar and keep the display up during reconnects
    #[arg(long)]
    kiosk: bool,
    /// Colors for progress bars and the fleet panes
    #[arg(long, value_enum, default_value_t)]
    theme: Palette,
}

#[derive(Clone, Copy, Debug, Default, clap::ValueEnum)]
enum Palette {
    #[default]
    Legacy,
    Gradient,
}

pub(crate) fn run(env: &Env, args: Args) -> Result<i32> {
    ensure!(
        io::stdout().is_terminal() && io::stdin().is_terminal(),
        "monitor needs an interactive terminal"
    );
    let mut model = Model::default();
    let target = if let Some(path) = &args.replay {
        let input =
            std::fs::File::open(path).with_context(|| format!("open {}", path.display()))?;
        model = xdis_monitor::replay(&mut BufReader::new(input))?;
        None
    } else {
        model.disconnected = Some("Connecting to the coordinator".to_owned());
        Some(Target::new(env, args.on.as_deref())?)
    };
    if let Ok(Some(hosts)) = x_hosts::Hosts::load() {
        model.order = hosts.iter().map(|host| host.name.clone()).collect();
    }
    let mut local = target
        .as_ref()
        .and_then(|target| local::Reader::start(env, target));
    let link = target.clone().map(Link::connect);
    let theme = Theme::detect(true, ColorChoice::Auto, Some("XCAL_XDIS2_COLORS"));
    // Electron blue, apart from the crimson of the bars.
    let accent = match theme.palette {
        x_term::theme::Palette::Dark => Rgb(45, 140, 255),
        x_term::theme::Palette::Light => Rgb(0, 92, 204),
    };
    let mut theme = theme
        .with_color(Role::Accent, accent)
        .with_color(Role::Bar, Rgb(195, 41, 65))
        .with_color(Role::Track, Rgb(80, 79, 86));
    for key in ["XCAL_COLORS", "XCAL_XDIS2_COLORS"] {
        if let Ok(spec) = std::env::var(key) {
            theme = theme.with_colors(&spec);
        }
    }
    let stop = Arc::new(AtomicBool::new(false));
    let signal = signal_hook::flag::register(signal_hook::consts::SIGTERM, stop.clone())?;
    let mut terminal = Console::enter()?;
    let mut selection = Selection::default();
    let mut controls = Controls::default();
    let mut dirty = true;
    let mut rendered = Instant::now() - FRAME_INTERVAL;
    let mut age = None;
    loop {
        if stop.load(Ordering::Relaxed) {
            break;
        }
        if let Some(link) = &link {
            for input in link.input.try_iter().take(128) {
                match input {
                    Input::Record(record) => model.apply(record),
                    Input::Unavailable(message) => model.disconnected = Some(message),
                }
                dirty = true;
            }
        }
        if let Some(local) = &mut local {
            dirty |= local.receive(&mut model);
        }
        let new_age = model
            .disconnected
            .as_ref()
            .map(|_| model.last_event.map(|last| last.elapsed().as_secs()));
        dirty |= new_age != age;
        age = new_age;
        dirty |= controls.receive(target.as_ref());
        if dirty {
            controls.hosts.settle(&model);
        }
        if dirty && rendered.elapsed() >= FRAME_INTERVAL {
            let window = controls
                .machines
                .window(&model)
                .or_else(|| controls.hosts.window(&model));
            let overlay = controls
                .overlay
                .as_ref()
                .or(window.as_ref())
                .map(|(title, lines)| (title.as_str(), lines.as_slice()));
            let screen = Screen {
                model: &model,
                selection: &selection,
                theme: &theme,
                gradient: matches!(args.theme, Palette::Gradient),
                kiosk: args.kiosk,
                replay: args.replay.is_some(),
                status: &controls.message,
                overlay,
            };
            terminal.0.draw(|frame| screen.render(frame))?;
            rendered = Instant::now();
            dirty = false;
        }
        if crossterm::event::poll(FRAME_INTERVAL)? {
            match crossterm::event::read()? {
                Event::Resize(..) => dirty = true,
                Event::Key(key) if key.kind != KeyEventKind::Release => {
                    if key.code == KeyCode::Char('q')
                        || (key.code == KeyCode::Char('c')
                            && key.modifiers.contains(KeyModifiers::CONTROL))
                    {
                        break;
                    }
                    // A display on a wall changes nothing by accident.
                    let target = target.as_ref().filter(|_| !args.kiosk);
                    dirty |= controls.key(key, &model, &mut selection, target);
                }
                _ => {}
            }
        }
    }
    signal_hook::low_level::unregister(signal);
    Ok(x_term::exit::OK)
}

struct Console(Terminal<CrosstermBackend<Stdout>>);

impl Console {
    fn enter() -> io::Result<Self> {
        let mut terminal = Terminal::new(CrosstermBackend::new(io::stdout()))?;
        terminal::enable_raw_mode()?;
        if let Err(error) = execute!(
            terminal.backend_mut(),
            EnterAlternateScreen,
            crossterm::cursor::Hide
        ) {
            let _ = terminal::disable_raw_mode();
            let _ = execute!(
                terminal.backend_mut(),
                LeaveAlternateScreen,
                crossterm::cursor::Show
            );
            return Err(error);
        }
        Ok(Self(terminal))
    }
}

impl Drop for Console {
    fn drop(&mut self) {
        let _ = execute!(
            self.0.backend_mut(),
            LeaveAlternateScreen,
            crossterm::cursor::Show
        );
        let _ = terminal::disable_raw_mode();
    }
}

#[derive(Default)]
struct Controls {
    message: String,
    overlay: Option<(String, Vec<String>)>,
    pending: Option<mpsc::Receiver<Result<(bool, String)>>>,
    /// Commands that wait for the one before them.
    queue: VecDeque<(bool, Vec<OsString>)>,
    hosts: hosts::HostControls,
    machines: machines::Machines,
}

impl Controls {
    fn receive(&mut self, target: Option<&Target>) -> bool {
        let (changed, message) = self.machines.receive();
        if let Some(message) = message {
            self.message = message;
        }
        let Some(pending) = &self.pending else {
            return changed;
        };
        match pending.try_recv() {
            Ok(Ok((log, output))) => {
                if log {
                    self.overlay = Some((
                        " Job log  ·  Esc closes ".to_owned(),
                        output.lines().map(String::from).collect(),
                    ));
                }
                self.message.clear();
            }
            Ok(Err(error)) => self.fail(format!("{error:#}")),
            Err(mpsc::TryRecvError::Disconnected) => {
                self.fail("Control command ended without a result".into())
            }
            Err(mpsc::TryRecvError::Empty) => return changed,
        }
        self.pending = None;
        self.start(target);
        true
    }

    /// The commands after a failed one were meant to follow it.
    fn fail(&mut self, message: String) {
        self.message = message;
        self.queue.clear();
        self.hosts.failed();
    }

    fn send(&mut self, log: bool, command: Vec<OsString>, target: Option<&Target>) {
        self.queue.push_back((log, command));
        self.start(target);
    }

    fn start(&mut self, target: Option<&Target>) {
        if self.pending.is_some() {
            return;
        }
        let Some(target) = target.cloned() else {
            return;
        };
        let Some((log, command)) = self.queue.pop_front() else {
            return;
        };
        let (send, receive) = mpsc::sync_channel(1);
        self.pending = Some(receive);
        self.message = "Sending command…".into();
        std::thread::spawn(move || {
            let result = (|| -> Result<(bool, String)> {
                let output = target.command(&command).output()?;
                if !output.status.success() {
                    let stderr = String::from_utf8_lossy(&output.stderr);
                    anyhow::bail!("{}", stderr.trim());
                }
                Ok((log, String::from_utf8_lossy(&output.stdout).into_owned()))
            })();
            let _ = send.send(result);
        });
    }

    fn key(
        &mut self,
        key: KeyEvent,
        model: &Model,
        selected: &mut Selection,
        target: Option<&Target>,
    ) -> bool {
        match key.code {
            KeyCode::Esc if self.overlay.take().is_some() => return true,
            _ if self.overlay.is_some() => return false,
            KeyCode::Esc if self.machines.close() || self.hosts.close() => return true,
            code if self.machines.is_open() => {
                let Some(target) = target else {
                    return false;
                };
                if let Some(command) = self.machines.key(code, target) {
                    self.send(false, command, Some(target));
                }
            }
            KeyCode::Up | KeyCode::Down | KeyCode::Left | KeyCode::Right | KeyCode::Enter
                if self.hosts.is_open() =>
            {
                let (rows, step) = match key.code {
                    KeyCode::Up => (-1, 0),
                    KeyCode::Down => (1, 0),
                    KeyCode::Left => (0, -1),
                    KeyCode::Right => (0, 1),
                    _ => (0, 0),
                };
                if model.disconnected.is_none()
                    && let Some(command) = self.hosts.arrow(model, rows, step)
                {
                    self.send(false, command, target);
                }
            }
            KeyCode::Enter if selected.pane == Pane::Fleet && target.is_some() => {
                let Some(host) = selected_host(model, selected) else {
                    return false;
                };
                if host.cores.is_empty() {
                    self.message = "This needs a newer coordinator".into();
                } else {
                    self.hosts.open(host);
                }
            }
            KeyCode::Char('?') => {
                self.overlay = Some((
                    " Monitor keys  ·  Esc closes ".into(),
                    [
                        "Tab / Shift-Tab   Select pane",
                        "↑ / ↓             Select queue, job or host",
                        "← / →             Select host",
                        "+ / −             Change host slots",
                        "Enter             Edit the selected host: slots, cores, CPU share, yield, memory",
                        "Space             Pause or resume selected host",
                        "d                 Drain or resume selected host",
                        "a                 Add a machine of hosts.toml to the fleet",
                        "x                 Remove the selected host, after a question",
                        "z                 Take back the last change of a host",
                        "p                 Pause or resume selected queue or job",
                        "K                 Stop selected job",
                        "l                 Open selected job log",
                        "q                 Quit",
                    ]
                    .into_iter()
                    .map(String::from)
                    .collect(),
                ));
            }
            KeyCode::Tab => selected.cycle(false),
            KeyCode::BackTab => selected.cycle(true),
            KeyCode::Up => selected.shift(if selected.pane == Pane::Log { 1 } else { -1 }, model),
            KeyCode::Down => selected.shift(if selected.pane == Pane::Log { -1 } else { 1 }, model),
            KeyCode::Left => selected.host_by(-1, model),
            KeyCode::Right => selected.host_by(1, model),
            KeyCode::Char(key) if target.is_some() && model.disconnected.is_none() => {
                let host = selected_host(model, selected);
                let command = match key {
                    'a' => {
                        self.message = target.map(|to| self.machines.add(to)).unwrap_or_default();
                        return true;
                    }
                    'x' => {
                        if let Some(host) = host {
                            self.machines.ask_to_remove(&host.name);
                        }
                        return host.is_some();
                    }
                    '+' | '=' | '-' | 'd' | ' ' | 'z' => self.hosts.key(key, host),
                    _ => action(key, model, selected),
                };
                let Some(command) = command else {
                    return false;
                };
                self.send(key == 'l', command, target);
            }
            _ => return false,
        }
        true
    }
}

fn selected_host<'a>(model: &'a Model, selection: &Selection) -> Option<&'a HostView> {
    let hosts = model.hosts();
    let last = hosts.len().saturating_sub(1);
    hosts.get(selection.host.min(last)).copied()
}

fn action(key: char, model: &Model, selection: &Selection) -> Option<Vec<OsString>> {
    match key {
        'p' if selection.pane == Pane::Queues => {
            let queues = model.queues();
            let queue = queues.get(selection.queue.min(queues.len().saturating_sub(1)))?;
            Some(argv(&[
                "queue",
                if queue.paused? { "resume" } else { "pause" },
                &queue.name,
            ]))
        }
        'p' | 'K' | 'l' if selection.pane == Pane::Encodes => {
            let jobs = jobs(model);
            let job = jobs.get(selection.job.min(jobs.len().saturating_sub(1)))?;
            let id = job.view.id.to_string();
            match key {
                'K' => Some(argv(&["job", "stop", &id])),
                'l' => Some(argv(&["job", "log", &id, "--lines", "100"])),
                'p' => Some(argv(&[
                    "job",
                    if job.xq_state.as_deref() == Some("paused") {
                        "resume"
                    } else {
                        "pause"
                    },
                    &id,
                ])),
                _ => None,
            }
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use xdis_wire::MonitorJob;

    pub fn job() -> MonitorJob {
        serde_json::from_value(serde_json::json!({
            "id": 1, "title": "Show", "queue": "tv", "state": "open", "error": null,
            "verified": 0, "chunks": 4, "frames": 0, "total_frames": 1000, "fps": 0.0,
            "xq_id": null, "xq_state": null, "order": 0, "episode": null, "output": "/out.mkv",
            "eta_seconds": null, "tasks": [], "sources": {}
        }))
        .unwrap()
    }
}
