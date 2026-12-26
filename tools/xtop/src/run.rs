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
use std::{
    io,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    task::{Wake, Waker},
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
            x_term::out::print(HELP);
            Ok(())
        }
        Command::HelpLlm => {
            x_term::llm::print(include_str!("../../../docs/llm/xtop.md"));
            Ok(())
        }
        Command::Version => {
            x_term::out::print(concat!("xtop ", env!("CARGO_PKG_VERSION"), "\n"));
            Ok(())
        }
        Command::Themes(themes) => {
            let names: String = themes.names().map(|name| format!("{name}\n")).collect();
            x_term::out::print(&names);
            Ok(())
        }
        Command::Diagnose(config) => {
            x_term::out::print(&crate::diagnose::run(config)?);
            Ok(())
        }
        Command::Json(config) => {
            x_term::out::print(&crate::once::run(config)?);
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

/// The keyboard and mouse. One for the whole run: a second one would compete with it for keys.
///
/// Only a thread of its own reads the terminal. crossterm tries again for ever, at full speed, once
/// a terminal that is gone answers "end of file", even when asked not to wait. That must not happen
/// to the thread that notices the loss and ends xtop.
pub(crate) struct Input {
    /// Asks for one event. Nothing is read ahead: what is typed after `q` is for the shell.
    ask: mpsc::Sender<()>,
    events: mpsc::Receiver<io::Result<event::Event>>,
    asked: bool,
    /// Unparks the thread that made this, for a key or whatever else it waits for.
    wake: Waker,
}

impl Input {
    pub(crate) fn new() -> Self {
        let wake = Waker::from(Arc::new(UiWake(thread::current())));
        let (ask, asked) = mpsc::channel();
        let (sender, events) = mpsc::channel();
        let ready = wake.clone();
        // It ends with xtop: nothing can interrupt a read that waits for a key.
        thread::spawn(move || {
            while asked.recv().is_ok() {
                if sender.send(event::read()).is_err() {
                    break;
                }
                ready.wake_by_ref();
            }
        });
        Self {
            ask,
            events,
            asked: false,
            wake,
        }
    }

    /// What was pressed, if anything. If not, pressing something unparks the thread.
    pub(crate) fn next(&mut self) -> io::Result<Option<event::Event>> {
        let closed = || io::Error::other("terminal input closed");
        if !self.asked {
            self.ask.send(()).map_err(|_| closed())?;
            self.asked = true;
        }
        match self.events.try_recv() {
            Ok(event) => {
                self.asked = false;
                event.map(Some)
            }
            Err(mpsc::TryRecvError::Empty) => Ok(None),
            Err(mpsc::TryRecvError::Disconnected) => Err(closed()),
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

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::{
        fs::File,
        os::fd::{AsRawFd, FromRawFd},
        process::{Command, Stdio},
    };

    fn hung_up() -> bool {
        let mut input = libc::pollfd {
            fd: libc::STDIN_FILENO,
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: poll writes only the structure it is given.
        unsafe { libc::poll(&mut input, 1, 0) == 1 && input.revents & libc::POLLHUP != 0 }
    }

    /// Not a test of its own: the process that the next one starts in a terminal.
    #[test]
    fn input_probe_child() {
        if std::env::var_os("XTOP_INPUT_PROBE").is_none() {
            return;
        }
        let mut input = Input::new();
        println!("probe ready");
        while !hung_up() {
            thread::sleep(Duration::from_millis(5));
        }
        // Whatever these say, they have to return.
        for _ in 0..3 {
            let _ = input.next();
            thread::sleep(Duration::from_millis(20));
        }
        std::process::exit(7);
    }

    #[test]
    fn looking_for_a_key_returns_when_the_terminal_is_gone() {
        let (mut master, mut slave) = (-1, -1);
        // SAFETY: openpty fills in both descriptors, which are then owned here alone.
        let (mut master, slave) = unsafe {
            let none = std::ptr::null_mut();
            #[allow(clippy::unnecessary_mut_passed)]
            let opened = libc::openpty(&mut master, &mut slave, none, none.cast(), none.cast());
            assert_eq!(opened, 0);
            libc::fcntl(master, libc::F_SETFD, libc::FD_CLOEXEC);
            libc::fcntl(slave, libc::F_SETFD, libc::FD_CLOEXEC);
            (File::from_raw_fd(master), File::from_raw_fd(slave))
        };
        let mut command = Command::new(std::env::current_exe().unwrap());
        command
            .args(["--exact", "run::tests::input_probe_child", "--nocapture"])
            .env("XTOP_INPUT_PROBE", "1")
            .stdin(Stdio::from(slave.try_clone().unwrap()))
            .stdout(Stdio::from(slave.try_clone().unwrap()))
            .stderr(Stdio::null());
        // As a terminal's own program, and raw, so that a read does not wait for a line.
        // SAFETY: setsid is async-signal-safe; the others get a valid structure.
        unsafe {
            use std::os::unix::process::CommandExt;
            command.pre_exec(|| {
                libc::setsid();
                Ok(())
            });
            let mut modes = std::mem::zeroed();
            assert_eq!(libc::tcgetattr(slave.as_raw_fd(), &mut modes), 0);
            libc::cfmakeraw(&mut modes);
            assert_eq!(libc::tcsetattr(slave.as_raw_fd(), libc::TCSANOW, &modes), 0);
        }
        let mut child = command.spawn().unwrap();
        // The command keeps its copies of the terminal until it is dropped.
        drop(command);
        drop(slave);
        let mut said = Vec::new();
        while !String::from_utf8_lossy(&said).contains("probe ready") {
            let mut bytes = [0; 1024];
            let size = io::Read::read(&mut master, &mut bytes).unwrap();
            assert!(size > 0, "the probe ended");
            said.extend_from_slice(&bytes[..size]);
        }
        drop(master);
        let deadline = Instant::now() + Duration::from_secs(10);
        let status = loop {
            if let Some(status) = child.try_wait().unwrap() {
                break status;
            }
            if Instant::now() > deadline {
                let _ = child.kill();
                let _ = child.wait();
                panic!("the probe never came back from looking for a key");
            }
            thread::sleep(Duration::from_millis(10));
        };
        assert_eq!(status.code(), Some(7), "{status}");
    }
}
