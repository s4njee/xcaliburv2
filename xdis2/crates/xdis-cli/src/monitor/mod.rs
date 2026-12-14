//! The terminal is a client of the event stream. Controls invoke the normal CLI commands.

mod link;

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
    let link = target.clone().map(Link::connect);
    let mut theme = Theme::detect(true, ColorChoice::Auto, Some("XCAL_XDIS2_COLORS"))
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
        let new_age = model
            .disconnected
            .as_ref()
            .map(|_| model.last_event.map(|last| last.elapsed().as_secs()));
        dirty |= new_age != age;
        age = new_age;
        dirty |= controls.receive();
        if dirty && rendered.elapsed() >= FRAME_INTERVAL {
            let overlay = controls
                .overlay
                .as_ref()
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
                    dirty |= controls.key(key, &model, &mut selection, target.as_ref());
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
}

impl Controls {
    fn receive(&mut self) -> bool {
        let Some(pending) = &self.pending else {
            return false;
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
            Ok(Err(error)) => self.message = format!("{error:#}"),
            Err(mpsc::TryRecvError::Disconnected) => {
                self.message = "Control command ended without a result".into()
            }
            Err(mpsc::TryRecvError::Empty) => return false,
        }
        self.pending = None;
        true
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
            KeyCode::Char('?') => {
                self.overlay = Some((
                    " Monitor keys  ·  Esc closes ".into(),
                    [
                        "Tab / Shift-Tab   Select pane",
                        "↑ / ↓             Select queue, job or host",
                        "← / →             Select host",
                        "+ / −             Change host slots",
                        "d                 Drain or resume selected host",
                        "p                 Pause or resume selected queue or job",
                        "K / r             Stop or retry selected job",
                        "[ / ]             Move queued job earlier or later",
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
                let Some(command) = action(key, model, selected) else {
                    return false;
                };
                if self.pending.is_some() {
                    return false;
                }
                let target = target.expect("known target").clone();
                let (send, receive) = mpsc::sync_channel(1);
                let log = key == 'l';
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
            _ => return false,
        }
        true
    }
}

fn action(key: char, model: &Model, selection: &Selection) -> Option<Vec<OsString>> {
    match key {
        '+' | '=' | '-' | 'd' => {
            let host = model.state.hosts.values().nth(
                selection
                    .host
                    .min(model.state.hosts.len().saturating_sub(1)),
            )?;
            if key == 'd' {
                return Some(argv(&[
                    "fleet",
                    if host.draining { "resume" } else { "drain" },
                    &host.name,
                ]));
            }
            let slots = if key == '-' {
                host.slots.saturating_sub(1)
            } else {
                (host.slots + 1).min(32)
            };
            Some(argv(&["fleet", "slots", &format!("{}={slots}", host.name)]))
        }
        'p' if selection.pane == Pane::Queues => {
            let queue = model.state.queues.values().nth(
                selection
                    .queue
                    .min(model.state.queues.len().saturating_sub(1)),
            )?;
            Some(argv(&[
                "queue",
                if queue.paused? { "resume" } else { "pause" },
                &queue.name,
            ]))
        }
        'p' | 'K' | 'r' | '[' | ']' | 'l' if selection.pane == Pane::Encodes => {
            let jobs = jobs(model);
            let job = jobs.get(selection.job.min(jobs.len().saturating_sub(1)))?;
            let id = job.view.id.to_string();
            match key {
                'K' => Some(argv(&["job", "stop", &id])),
                'r' => Some(argv(&["job", "retry", &id])),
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
                '[' | ']' => {
                    let mut queue: Vec<_> = jobs
                        .iter()
                        .filter(|j| {
                            j.view.queue == job.view.queue
                                && j.xq_state.as_deref() == Some("queued")
                        })
                        .collect();
                    queue.sort_by_key(|j| j.order);
                    let current = queue.iter().position(|j| j.view.id == job.view.id)?;
                    let next = if key == '[' {
                        current.checked_sub(1)?
                    } else {
                        current + 1
                    };
                    let other = queue.get(next)?.view.id.to_string();
                    Some(argv(&[
                        "job",
                        "move",
                        &id,
                        if key == '[' { "--before" } else { "--after" },
                        &other,
                    ]))
                }
                _ => None,
            }
        }
        _ => None,
    }
}
