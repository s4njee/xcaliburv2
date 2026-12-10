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
use crate::{
    app::App,
    collectors::Sampler,
    config::{Command, Config, HELP},
    terminal::Session,
    ui,
};

/// `xtop`: the whole program, as the `xtop` binary and the `xcalibur` multicall binary run it.
pub fn main() -> std::process::ExitCode {
    match execute() {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("xtop: {error}");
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
        Command::Run(config) => run(config).map_err(Into::into),
    }
}

fn run(config: Config) -> io::Result<()> {
    let mut applied_interval = config.interval;
    let stop = Arc::new(AtomicBool::new(false));
    #[cfg(unix)]
    let _signals = ShutdownSignals::register(stop.clone())?;
    let mut session = Session::enter(config.mouse)?;
    let wake = Waker::from(Arc::new(UiWake(thread::current())));
    let mut events = event::EventStream::new();
    let mut context = Context::from_waker(&wake);
    let sampler = if config.fixture {
        None
    } else {
        Some(Sampler::start_notifying(config.clone(), wake.clone())?)
    };
    let mut app = if config.fixture {
        App::fixture(config)
    } else {
        App::new(config)
    };
    let result = (|| {
        session.terminal.draw(|frame| ui::draw(frame, &mut app))?;
        let mut last_draw = Instant::now();
        let mut dirty = false;
        while !app.quit && !stop.load(Ordering::Relaxed) {
            if let Some(result) = sampler.as_ref().and_then(Sampler::take) {
                match result {
                    Ok(snapshot) => app.update_snapshot(snapshot),
                    Err(error) => app.snapshot.status = format!("sampler error: {error}"),
                }
                dirty = true;
            }
            let input = Pin::new(&mut events).poll_next(&mut context);
            let input_ready = input.is_ready();
            if let Poll::Ready(event) = input {
                let event = event.ok_or_else(|| io::Error::other("terminal input closed"))??;
                dirty |= app.handle(event);
            }
            if app.config.interval != applied_interval {
                applied_interval = app.config.interval;
                if let Some(sampler) = &sampler
                    && let Err(error) = sampler.set_interval(applied_interval)
                {
                    app.notice = Some(error);
                }
                dirty = true;
            }
            if std::mem::take(&mut app.save_requested) {
                app.notice = Some(app.config.save_preferences().unwrap_or_else(|error| error));
                dirty = true;
            }
            if let Some(request) = app.pending_action.take()
                && !app.quit
                && !stop.load(Ordering::Relaxed)
            {
                app.notice = Some(crate::actions::execute(request).unwrap_or_else(|error| error));
                dirty = true;
            }
            dirty |= !app.snapshot.fixture && last_draw.elapsed() >= Duration::from_secs(1);
            if dirty && !app.quit && last_draw.elapsed() >= Duration::from_millis(33) {
                session.terminal.draw(|frame| ui::draw(frame, &mut app))?;
                dirty = false;
                last_draw = Instant::now();
            }
            if !app.quit && !stop.load(Ordering::Relaxed) && !input_ready {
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
        Ok(())
    })();
    drop(events);
    let restored = session.finish();
    drop(sampler);
    result.and(restored)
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

#[cfg(unix)]
struct ShutdownSignals(Vec<signal_hook::SigId>);

#[cfg(unix)]
impl ShutdownSignals {
    fn register(stop: Arc<AtomicBool>) -> io::Result<Self> {
        let mut signals = Self(Vec::new());
        for signal in [
            signal_hook::consts::SIGINT,
            signal_hook::consts::SIGTERM,
            signal_hook::consts::SIGHUP,
        ] {
            signals
                .0
                .push(signal_hook::flag::register(signal, stop.clone())?);
        }
        Ok(signals)
    }
}

#[cfg(unix)]
impl Drop for ShutdownSignals {
    fn drop(&mut self) {
        for id in &self.0 {
            signal_hook::low_level::unregister(*id);
        }
    }
}
