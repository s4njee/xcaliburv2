use crate::{
    app::App,
    collectors::Sampler,
    config::{Command, Config, HELP},
    drives::Order,
    model::Snapshot,
    remote::Feed,
    terminal::Session,
    ui,
};
use crossterm::event;
use futures_core::Stream;
use std::{
    io,
    pin::Pin,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    task::{Context, Poll, Wake, Waker},
    thread,
    time::{Duration, Instant},
};

/// `xtop`: the whole program, as the `xtop` binary and the `xcalibur` multicall binary run it.
pub fn main() -> std::process::ExitCode {
    match execute() {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(error) => {
            // The terminal may be gone, and eprintln! would panic about it.
            use io::Write;
            let _ = writeln!(io::stderr(), "xtop: {error}");
            std::process::ExitCode::FAILURE
        }
    }
}

fn execute() -> Result<(), Box<dyn std::error::Error>> {
    match Config::parse(std::env::args().skip(1))? {
        Command::Help => {
            print!("{HELP}");
            Ok(())
        }
        Command::HelpLlm => {
            x_term::llm::print(include_str!("../../../docs/llm/xtop.md"));
            Ok(())
        }
        Command::Version => {
            println!("xtop {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        Command::Themes(themes) => {
            for name in themes.names() {
                println!("{name}");
            }
            Ok(())
        }
        Command::Diagnose(config) => {
            print!("{}", crate::diagnose::run(config)?);
            Ok(())
        }
        Command::Run(config) => run(config).map_err(Into::into),
        Command::Sample(config, kind) => crate::remote::sample(config, kind).map_err(Into::into),
        Command::Remote(config, selection) => {
            let signals = Signals::register()?;
            let result = crate::remote::run(config, selection, &signals);
            if signals.hung_up() { Ok(()) } else { result }
        }
    }
}

fn run(config: Config) -> io::Result<()> {
    let fixture = config.fixture.then(Snapshot::fixture);
    show(config, fixture)
}

/// The screen with this snapshot, which stays as it is, or without one this machine's.
pub fn show(config: Config, fixture: Option<Snapshot>) -> io::Result<()> {
    let signals = Signals::register()?;
    let mut session = Session::enter(config.mouse)?;
    let still = fixture.is_some();
    let mut app = App::new(config);
    if let Some(snapshot) = fixture {
        app.show_fixture(snapshot);
    }
    let mut input = Input::new();
    let result = watch(
        &mut session,
        &mut app,
        &mut input,
        &signals,
        |config, wake| {
            if still {
                Ok(Readings::Fixture)
            } else {
                Sampler::start_notifying(config.clone(), wake).map(Readings::Live)
            }
        },
    );
    drop(input);
    let result = result.map(|_| ()).and(session.finish());
    // Nobody is left to tell.
    if signals.hung_up() { Ok(()) } else { result }
}

/// The keyboard and mouse. One for the whole run: a reader that closes can take with it the news
/// of a key meant for the next one.
pub(crate) struct Input {
    events: event::EventStream,
    /// Unparks the thread that made this, for a key or whatever else it waits for.
    wake: Waker,
}

impl Input {
    pub(crate) fn new() -> Self {
        Self {
            events: event::EventStream::new(),
            wake: Waker::from(Arc::new(UiWake(thread::current()))),
        }
    }

    /// What was pressed, if anything. If not, pressing something unparks the thread.
    pub(crate) fn next(&mut self) -> io::Result<Option<event::Event>> {
        let mut context = Context::from_waker(&self.wake);
        match Pin::new(&mut self.events).poll_next(&mut context) {
            Poll::Ready(Some(event)) => event.map(Some),
            Poll::Ready(None) => Err(io::Error::other("terminal input closed")),
            Poll::Pending => Ok(None),
        }
    }
}

/// Where the screen's snapshots come from.
pub(crate) enum Readings {
    Fixture,
    Live(Sampler),
    Remote(Box<Feed>),
}

impl Readings {
    fn take(&mut self) -> Option<Result<Snapshot, String>> {
        match self {
            Self::Fixture => None,
            Self::Live(sampler) => sampler.take(),
            Self::Remote(feed) => feed.take(),
        }
    }

    fn look_into(&mut self, drive: Option<Order>) -> Result<(), String> {
        match self {
            Self::Fixture => Ok(()),
            Self::Live(sampler) => sampler.look_into(drive),
            Self::Remote(feed) => {
                feed.look_into(drive);
                Ok(())
            }
        }
    }

    fn set_interval(&mut self, interval: Duration) -> Result<(), String> {
        match self {
            Self::Fixture => Ok(()),
            Self::Live(sampler) => sampler.set_interval(interval),
            Self::Remote(feed) => {
                feed.set_interval(interval);
                Ok(())
            }
        }
    }
}

/// Why the screen closed.
pub(crate) enum Closed {
    Quit,
    /// Esc, in a screen opened from the overview.
    Back,
    /// The other machine never sent a sample.
    Unreachable(String),
}

/// Show one machine on the whole screen until the user leaves it.
pub(crate) fn watch(
    session: &mut Session,
    app: &mut App,
    input: &mut Input,
    signals: &Signals,
    start: impl FnOnce(&Config, Waker) -> io::Result<Readings>,
) -> io::Result<Closed> {
    let mut applied_interval = app.config.interval;
    let mut asked_drive = None;
    let mut readings = start(&app.config, input.wake.clone())?;
    session.terminal.draw(|frame| ui::draw(frame, app))?;
    let mut last_draw = Instant::now();
    let mut dirty = false;
    while !app.quit && !app.back && !signals.stopped() {
        if signals.job_control(session, std::mem::take(&mut app.suspend))? {
            dirty = true;
            last_draw = Instant::now() - Duration::from_millis(33);
        }
        if let Some(result) = readings.take() {
            match result {
                Ok(snapshot) => {
                    if let Readings::Remote(feed) = &readings {
                        app.current_uid = feed.uid;
                    }
                    app.update_snapshot(snapshot);
                }
                Err(error) => match &readings {
                    Readings::Remote(feed) if !feed.reached => {
                        return Ok(Closed::Unreachable(error));
                    }
                    _ => app.snapshot.status = format!("sampler error: {error}"),
                },
            }
            dirty = true;
        }
        let event = input.next()?;
        let input_ready = event.is_some();
        if let Some(event) = event {
            dirty |= app.handle(event);
        }
        if app.config.interval != applied_interval {
            applied_interval = app.config.interval;
            if let Err(error) = readings.set_interval(applied_interval) {
                app.notice = Some(error);
            }
            dirty = true;
        }
        let drive = app.drives.order();
        if drive != asked_drive {
            asked_drive = drive.clone();
            if let Err(error) = readings.look_into(drive) {
                app.notice = Some(error);
            }
        }
        if std::mem::take(&mut app.save_requested) {
            app.notice = Some(app.save_preferences().unwrap_or_else(|error| error));
            dirty = true;
        }
        if let Some(request) = app.pending_action.take()
            && !app.quit
            && !signals.stopped()
            // Another machine's process ids are other processes here.
            && app.remote.is_none()
        {
            app.notice = Some(crate::actions::execute(request).unwrap_or_else(|error| error));
            dirty = true;
        }
        dirty |= !app.snapshot.fixture && last_draw.elapsed() >= Duration::from_secs(1);
        let leaving = app.quit || app.back;
        if dirty && !leaving && last_draw.elapsed() >= Duration::from_millis(33) {
            session.terminal.draw(|frame| ui::draw(frame, app))?;
            dirty = false;
            last_draw = Instant::now();
        }
        if !leaving && !signals.stopped() && !input_ready {
            // Input and sampler publication unpark us immediately. The
            // deadline handles redraw throttling and sample-age updates;
            // it also bounds shutdown-signal latency to one second.
            let delay = if dirty {
                Duration::from_millis(33)
            } else {
                Duration::from_secs(1)
            };
            let wait = if app.snapshot.fixture && !dirty {
                delay
            } else {
                delay.saturating_sub(last_draw.elapsed())
            };
            thread::park_timeout(wait);
        }
    }
    Ok(if app.back { Closed::Back } else { Closed::Quit })
}

struct UiWake(thread::Thread);
impl Wake for UiWake {
    fn wake(self: Arc<Self>) {
        self.0.unpark();
    }
    fn wake_by_ref(self: &Arc<Self>) {
        self.0.unpark();
    }
}

/// What the outside asks of xtop: to stop for good, to stop for now, and to go on.
pub(crate) struct Signals {
    stop: Arc<AtomicBool>,
    #[cfg(unix)]
    suspend: Arc<AtomicBool>,
    #[cfg(unix)]
    resumed: Arc<AtomicBool>,
    #[cfg(unix)]
    ids: Vec<signal_hook::SigId>,
}

impl Signals {
    fn register() -> io::Result<Self> {
        #[allow(unused_mut)]
        let mut signals = Self {
            stop: Arc::default(),
            #[cfg(unix)]
            suspend: Arc::default(),
            #[cfg(unix)]
            resumed: Arc::default(),
            #[cfg(unix)]
            ids: Vec::new(),
        };
        #[cfg(unix)]
        {
            use signal_hook::consts::{SIGCONT, SIGHUP, SIGINT, SIGTERM, SIGTSTP};
            for (signal, flag) in [
                (SIGINT, &signals.stop),
                (SIGTERM, &signals.stop),
                (SIGHUP, &signals.stop),
                (SIGTSTP, &signals.suspend),
                (SIGCONT, &signals.resumed),
            ] {
                let id = signal_hook::flag::register(signal, flag.clone())?;
                signals.ids.push(id);
            }
        }
        Ok(signals)
    }

    /// Whether to leave: a signal said so, or the terminal is gone.
    pub(crate) fn stopped(&self) -> bool {
        self.stop.load(Ordering::Relaxed) || self.hung_up()
    }

    fn hung_up(&self) -> bool {
        crate::terminal::gone()
    }

    /// Stop until the shell continues xtop, if `asked` or signalled to. Returns whether the
    /// screen has to be drawn again.
    pub(crate) fn job_control(&self, session: &mut Session, asked: bool) -> io::Result<bool> {
        #[cfg(unix)]
        {
            if self.suspend.swap(false, Ordering::Relaxed) || asked {
                session.suspend()?;
                self.suspend.store(false, Ordering::Relaxed);
                self.resumed.store(false, Ordering::Relaxed);
                return Ok(true);
            }
            // Stopped in a way that left no time to clean up, and continued.
            if self.resumed.swap(false, Ordering::Relaxed) {
                session.resume()?;
                return Ok(true);
            }
        }
        let _ = (session, asked);
        Ok(false)
    }
}

#[cfg(unix)]
impl Drop for Signals {
    fn drop(&mut self) {
        for id in &self.ids {
            signal_hook::low_level::unregister(*id);
        }
    }
}
