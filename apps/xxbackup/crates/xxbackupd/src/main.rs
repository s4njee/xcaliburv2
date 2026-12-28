//! The backup service (DMN-1): it runs jobs for clients that connect to its
//! socket, and goes on when they leave.

mod browse;
mod conditions;
mod config;
mod edit;
mod jobs;
mod log;
mod manage;
mod metrics;
mod notify;
mod peer;
mod scheduler;
mod server;
mod store;
mod suggest;
mod systemd;
mod traces;

use clap::Parser;
use config::Config;
use jobs::Jobs;
use log::{Level, log};
use metrics::Metrics;
use notify::Notifier;
use rustix::fs::Mode;
use scheduler::{Outlooks, Scheduler};
use server::{PROGRAM, Server};
use std::fs::{self, DirBuilder, Permissions};
use std::io;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::{Arc, mpsc};
use std::thread;
use std::time::{Duration, Instant};
use store::Store;
use systemd::Notify;

/// How long jobs have to end in order. Commands after a backup count too.
const PATIENCE: Duration = Duration::from_secs(15 * 60);

/// Backup service
#[derive(Parser)]
#[command(name = "xxbackupd", version)]
struct Options {
    /// Serve the whole computer and not only the user who starts it
    #[arg(long)]
    system: bool,
    /// Where the settings are [/etc/xxbackup or ~/.config/xxbackup]
    #[arg(long, value_name = "DIR")]
    config: Option<PathBuf>,
    /// Where to listen [/run/xxbackup or $XDG_RUNTIME_DIR/xxbackup, daemon.sock]
    #[arg(long, value_name = "PATH")]
    socket: Option<PathBuf>,
    /// Where to remember what ran [/var/lib/xxbackup or ~/.local/state/xxbackup]
    #[arg(long, value_name = "DIR")]
    state: Option<PathBuf>,
}

fn main() -> ExitCode {
    match run(Options::parse()) {
        Ok(code) => code,
        Err(error) => {
            log(Level::Error, format!("cannot start: {error}"));
            ExitCode::FAILURE
        }
    }
}

fn settings(system: bool) -> Option<PathBuf> {
    if system {
        return Some("/etc/xxbackup".into());
    }
    home("XDG_CONFIG_HOME", ".config")
}

fn state(system: bool) -> Option<PathBuf> {
    if system {
        return Some("/var/lib/xxbackup".into());
    }
    home("XDG_STATE_HOME", ".local/state")
}

fn home(name: &str, usual: &str) -> Option<PathBuf> {
    let set = |name| std::env::var_os(name).filter(|value| !value.is_empty());
    let base = set(name).map(PathBuf::from);
    let base = base.or_else(|| Some(Path::new(&set("HOME")?).join(usual)));
    Some(base?.join("xxbackup"))
}

/// The folder of the socket belongs to this user, or someone else could put
/// their own socket there.
fn prepare(folder: &Path, system: bool) -> io::Result<()> {
    let mode = if system { 0o755 } else { 0o700 };
    DirBuilder::new()
        .recursive(true)
        .mode(mode)
        .create(folder)?;
    let metadata = fs::metadata(folder)?;
    let ours = metadata.uid() == nix::unistd::Uid::effective().as_raw();
    if !ours || metadata.mode() & 0o022 != 0 {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("others can change {}", folder.display()),
        ));
    }
    Ok(())
}

fn run(options: Options) -> io::Result<ExitCode> {
    let missing = |what| io::Error::new(io::ErrorKind::NotFound, format!("no place for {what}"));
    let system = options.system;
    let config = options
        .config
        .or_else(|| settings(system))
        .ok_or_else(|| missing("the settings, HOME is not set"))?;
    let socket = options
        .socket
        .or_else(|| xb_proto::socket(system))
        .ok_or_else(|| missing("the socket, HOME is not set"))?;
    let state = options
        .state
        .or_else(|| state(system))
        .ok_or_else(|| missing("what ran, HOME is not set"))?;
    let folder = socket.parent().ok_or_else(|| missing("the socket"))?;
    prepare(folder, system)?;
    let _lock = config::lock(&socket.with_extension("lock"))?;
    // Nobody else has it, so it is left from a daemon that was killed.
    match fs::remove_file(&socket) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
        _ => {}
    }

    // Before the socket is there, so that no signal ends jobs without order.
    let (signal, signals) = mpsc::channel();
    ctrlc::set_handler(move || {
        let _ = signal.send(());
    })
    .map_err(io::Error::other)?;

    // Closed to others from the start. No other thread makes files yet.
    let usual = rustix::process::umask(Mode::from_raw_mode(0o177));
    let listener = UnixListener::bind(&socket);
    rustix::process::umask(usual);
    let listener = listener?;
    // On the computer's daemon everyone may ask, and polkit decides.
    let mode = if system { 0o666 } else { 0o600 };
    fs::set_permissions(&socket, Permissions::from_mode(mode))?;

    let config = Config::new(config);
    let failed = |failure: xb_proto::Failure| io::Error::other(failure.message);
    let settings = config.settings().map_err(failed)?;
    log::set(settings.log);
    let store = Store::open(state, settings.history_days, &x_time::now())?;
    let store = Arc::new(store);
    let metrics = Arc::new(Metrics::new(&store.all()));
    let notifier = Notifier::new(config.clone(), system);
    let jobs = Jobs::new(
        Arc::clone(&store),
        notifier.clone(),
        settings.concurrent_jobs,
        Arc::clone(&metrics),
        settings.traces.clone(),
    )
    .map_err(failed)?;
    let outlooks = Outlooks::default();
    let (wake, woken) = mpsc::channel();
    let server = Arc::new(Server {
        config: config.clone(),
        jobs: jobs.clone(),
        store: Arc::clone(&store),
        outlooks: Arc::clone(&outlooks),
        notifier: notifier.clone(),
        metrics,
        wake,
        browser: browse::Browser::default(),
        started: settings.clone(),
        system,
        since: jiff::Timestamp::now().to_string(),
    });
    let address = settings.metrics.as_deref();
    if let Some(address) = address.and_then(|address| address.parse().ok()) {
        metrics::listen(address, Arc::clone(&server));
    }
    let looked_at = Arc::clone(&server);
    thread::spawn(move || {
        let mut cleaned = Instant::now();
        loop {
            thread::sleep(Duration::from_secs(60));
            looked_at.browser.close_idle();
            if cleaned.elapsed() > Duration::from_secs(24 * 3600) {
                cleaned = Instant::now();
                looked_at.clean();
            }
        }
    });
    thread::spawn(move || server::listen(&listener, &server));
    let scheduler = Scheduler::new(store, outlooks);
    let (queue, teller) = (jobs.clone(), notifier.clone());
    thread::spawn(move || scheduler.run(config, queue, &teller, &woken));
    log(
        Level::Info,
        format!("{PROGRAM} listens on {}", socket.display()),
    );

    let notify = Notify::from_environment();
    notify.send("READY=1");
    let beat = systemd::watchdog().map_or(Duration::from_secs(3600), |time| time / 3);
    while signals.recv_timeout(beat).is_err() {
        // This waits for the lock on the jobs, so it does not come when that hangs.
        let (running, queued) = jobs.count();
        notify.send(&format!(
            "WATCHDOG=1\nSTATUS={running} jobs running, {queued} waiting"
        ));
    }

    notify.send("STOPPING=1\nSTATUS=Ending jobs");
    log(Level::Info, "stopping");
    jobs.stop();
    let asked = Instant::now();
    let mut done = false;
    while !done && asked.elapsed() < PATIENCE && signals.try_recv().is_err() {
        notify.send("WATCHDOG=1\nEXTEND_TIMEOUT_USEC=30000000");
        done = jobs.wait(Duration::from_secs(1).min(beat));
    }
    let _ = fs::remove_file(&socket);
    // The clients are still being told how their jobs ended.
    thread::sleep(Duration::from_millis(200));
    notifier.finish(Duration::from_secs(10));
    if !done {
        log(Level::Warning, "stopped while jobs were running");
        return Ok(ExitCode::FAILURE);
    }
    Ok(ExitCode::SUCCESS)
}

#[cfg(test)]
mod docs_tests {
    use clap::CommandFactory;

    #[test]
    fn man_page_and_completions() {
        let command = super::Options::command();
        x_docs::check(command, include_str!("../../../man/xxbackupd.roff"));
    }
}
