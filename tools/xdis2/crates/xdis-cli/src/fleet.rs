use std::io::{self, BufReader};
use std::os::unix::{net::UnixStream, process::CommandExt};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
    mpsc,
};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail, ensure};
use clap::{Args, Subcommand};
use x_hosts::cpus::Choice;
use x_term::event::Events;
use x_term::exit;
use xdis_monitor::gib;
use xdis_wire::{FleetReply, FleetRequest, HostChange, HostView, JobView, VERSION};

use crate::cli::{Env, ProgressFormat, RunArgs};
use crate::machines::{self, AddArgs, UpgradeArgs};

#[derive(Debug, Args)]
pub(crate) struct DaemonArgs {
    /// The local agent's initial chunk slots
    #[arg(long, default_value_t = 2)]
    slots: u16,
    /// The local agent's minimum free memory in MiB
    #[arg(long, default_value_t = 2048)]
    min_free_mib: u64,
    /// Coordinator scratch directory
    #[arg(long)]
    scratch: Option<PathBuf>,
}

#[derive(Debug, Args)]
pub(crate) struct FleetArgs {
    /// Print JSON: the fleet, or the settings before and after a change
    #[arg(long, global = true)]
    json: bool,
    /// Where the change comes from, for the log
    #[arg(long, global = true, hide = true, default_value = "command")]
    source: String,
    #[command(subcommand)]
    action: Option<FleetAction>,
}

#[derive(Debug, Subcommand)]
enum FleetAction {
    /// Change each named host's chunk slot target, as HOST=N.
    Slots {
        /// Machines with their numbers, such as workstation1=4
        #[arg(required = true, value_name = "HOST=N")]
        targets: Vec<String>,
        /// Give back the chunks that have done the least, instead of waiting for them
        #[arg(long)]
        now: bool,
        #[command(flatten)]
        time: TimeArgs,
    },
    /// Change settings of one or more hosts, or of `all`: HOST... SETTING=VALUE.... Every value is
    /// checked for every host before anything changes.
    ///
    /// SETTING is one of:
    ///   slots=N           chunks at a time, 0 to 32
    ///   min-free=6G       memory to keep free
    ///   cores=N           cores that tasks may use, for running ones too; also -2 (all but two),
    ///                     leave-threads=4, fast, slow or all
    ///   cpu=50%           the most that all tasks together use of the processor
    ///   yield=on|off      run tasks at the lowest priority, so that other programs go first
    ///   staging=pieces|whole
    ///   bandwidth=50M     the most that copies to the host take a second, and those from it; or off
    #[command(verbatim_doc_comment)]
    Set {
        /// Machines, or `all`, and then settings from the list above
        #[arg(required = true, value_name = "HOST|SETTING=VALUE")]
        words: Vec<String>,
        /// Give chunks back until the new slots and min-free fit, instead of waiting
        #[arg(long)]
        now: bool,
        #[command(flatten)]
        time: TimeArgs,
    },
    /// Freeze every task on the hosts at once. They keep their memory and their place, and
    /// `resume` continues them at the same frame.
    Pause {
        /// The hosts, or `all`
        #[arg(required = true, value_name = "HOST")]
        hosts: Vec<String>,
        /// After this time, give the paused chunks to other hosts (such as 30m)
        #[arg(long, value_name = "TIME")]
        give_back: Option<String>,
        #[command(flatten)]
        time: TimeArgs,
    },
    /// Stop assigning work to the hosts as their current tasks finish.
    Drain {
        /// The hosts, or `all`
        #[arg(required = true, value_name = "HOST")]
        hosts: Vec<String>,
        #[command(flatten)]
        time: TimeArgs,
    },
    /// End a pause or drain: the hosts continue and take new tasks again.
    Resume {
        /// The hosts, or `all`
        #[arg(required = true, value_name = "HOST")]
        hosts: Vec<String>,
    },
    /// Read hosts.toml and xdis2.toml again. The coordinator also does so by itself a moment after
    /// they change.
    Reload,
    /// Bring a new machine from "ssh works" to its first chunk: check it, copy the program and the
    /// runtime, encode two seconds there, and then add it to hosts.toml.
    Add(AddArgs),
    /// Copy this xdis2, and the runtime if it changed, to the machines, one after another. Chunks
    /// that run carry on under the old program.
    Upgrade(UpgradeArgs),
    /// Take a machine out of the fleet and out of hosts.toml. Its running chunks finish first, and
    /// then what xdis2 made there is deleted.
    Remove {
        /// The machine, as hosts.toml names it
        host: String,
        /// Stop its chunks and give them to other machines, instead of waiting for them
        #[arg(long)]
        now: bool,
        /// Leave sources, chunks and scripts where they are
        #[arg(long)]
        keep_files: bool,
    },
    /// Try several numbers of slots during a real encode, and say which is fastest. Nothing is
    /// changed for good without --apply.
    Tune(crate::tune::Args),
    /// Drop the live changes made with `set` and `slots`: the values in hosts.toml count again.
    Reset {
        /// The hosts, or `all`
        #[arg(required = true, value_name = "HOST")]
        hosts: Vec<String>,
    },
}

/// For how long a change counts. Afterwards the earlier value returns.
#[derive(Debug, Args)]
struct TimeArgs {
    /// Go back to the earlier value after this time (such as 2h)
    #[arg(long = "for", value_name = "TIME", conflicts_with = "until")]
    span: Option<String>,
    /// Go back to the earlier value at this time (such as 18:00 or "tomorrow 09:00")
    #[arg(long, value_name = "WHEN")]
    until: Option<String>,
}

impl TimeArgs {
    fn until_ms(&self) -> Result<Option<i64>> {
        let now = x_time::now();
        let at = match (&self.span, &self.until) {
            (Some(span), _) => {
                let span = x_time::parse_duration(span).context("--for")?;
                ensure!(!span.is_zero(), "--for needs a time longer than zero");
                x_time::after(&now, span)
            }
            (None, Some(until)) => x_time::parse_time(until, &now).context("--until")?,
            (None, None) => return Ok(None),
        };
        ensure!(at > now, "--until {at} has passed already");
        Ok(Some(at.timestamp().as_millisecond()))
    }
}

pub(crate) fn daemon(env: &Env, args: DaemonArgs) -> Result<i32> {
    let scratch = match args.scratch {
        Some(scratch) => scratch,
        None => env.scratch()?,
    };
    xdis_fleet::daemon::run(xdis_fleet::daemon::Options {
        database: std::path::absolute(env.database()?)?,
        socket: std::path::absolute(env.socket())?,
        executable: std::env::current_exe()?,
        config: std::path::absolute(&env.config_path)?,
        scratch: std::path::absolute(scratch)?,
        slots: args.slots,
        min_free_mib: args.min_free_mib,
    })?;
    Ok(exit::OK)
}

/// How long the coordinator may take to answer. It accepts clients between other work, which a
/// slow disk can hold up for seconds.
const ANSWER: Duration = Duration::from_secs(30);

pub(crate) struct Client {
    output: UnixStream,
    input: BufReader<UnixStream>,
}

impl Client {
    pub(crate) fn connect(path: &std::path::Path) -> Result<Self> {
        let output =
            UnixStream::connect(path).with_context(|| format!("connect to {}", path.display()))?;
        Self::hello(output, ANSWER)
    }

    fn hello(mut output: UnixStream, within: Duration) -> Result<Self> {
        output.set_write_timeout(Some(Duration::from_secs(2)))?;
        let mut input = BufReader::new(output.try_clone()?);
        input.get_ref().set_read_timeout(Some(within))?;
        xdis_wire::write(&mut output, &FleetRequest::Hello { version: VERSION })?;
        let answer = xdis_wire::read(&mut input).map_err(|error| match error.kind() {
            io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut => anyhow::anyhow!(
                "the coordinator runs but did not answer within {} s",
                within.as_secs()
            ),
            _ => error.into(),
        })?;
        ensure!(
            matches!(answer, Some(FleetReply::Hello { version: VERSION })),
            "the fleet coordinator did not accept protocol {VERSION}"
        );
        input.get_ref().set_read_timeout(None)?;
        Ok(Self { output, input })
    }

    pub(crate) fn request(&mut self, request: FleetRequest) -> Result<FleetReply> {
        xdis_wire::write(&mut self.output, &request)?;
        let reply = xdis_wire::read(&mut self.input)?.context("coordinator went away")?;
        if let FleetReply::Error { message, .. } = &reply {
            bail!(message.to_owned());
        }
        Ok(reply)
    }
}

/// The state of a coordinator that runs. None is started.
pub(crate) fn ask_running(socket: &std::path::Path) -> Result<FleetReply> {
    Client::connect(socket)?.request(FleetRequest::Snapshot)
}

pub(crate) fn subscribe(
    socket: &std::path::Path,
    since: Option<i64>,
) -> Result<(FleetReply, BufReader<UnixStream>)> {
    let mut client = Client::connect(socket)?;
    let reply = client.request(FleetRequest::Subscribe { since })?;
    ensure!(
        matches!(reply, FleetReply::StreamSnapshot { .. }),
        "expected a monitor snapshot"
    );
    Ok((reply, client.input))
}

fn ensure_coordinator(env: &Env, args: &RunArgs) -> Result<Client> {
    let path = env.socket();
    match UnixStream::connect(&path) {
        Ok(stream) => return Client::hello(stream, ANSWER),
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
            ) => {}
        Err(error) => return Err(error).with_context(|| format!("connect to {}", path.display())),
    }
    let mut command = Command::new(std::env::current_exe()?);
    command
        .arg("--config")
        .arg(std::path::absolute(&env.config_path)?)
        .arg("--db")
        .arg(std::path::absolute(env.database()?)?)
        .arg("--socket")
        .arg(&path)
        .arg("daemon")
        .args([
            "--slots",
            &args.slots.to_string(),
            "--min-free-mib",
            &args.min_free_mib.to_string(),
        ]);
    if let Some(scratch) = &args.scratch {
        command.arg("--scratch").arg(scratch);
    }
    let mut child = command
        .process_group(0)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        if let Ok(output) = UnixStream::connect(&path) {
            std::thread::spawn(move || {
                let _ = child.wait();
            });
            return Client::hello(output, ANSWER);
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let _ = child.try_wait();
    bail!(
        "cannot start coordinator at {}; run xdis2 daemon to see its startup error",
        path.display()
    )
}

/// Makes sure that a coordinator runs.
pub(crate) fn start(env: &Env) -> Result<()> {
    let args = RunArgs {
        job: 0,
        local: false,
        slots: 2,
        min_free_mib: 2048,
        scratch: None,
        every: 15,
        progress: None,
    };
    ensure_coordinator(env, &args).map(drop)
}

/// The error of a job that [`follow`] was told to stop.
pub(crate) const STOPPED: &str = "it was stopped";

/// Runs a job on the fleet to its end, saying nothing.
pub(crate) fn follow(env: &Env, job: i64, stop: &dyn Fn() -> bool) -> Result<()> {
    let Client { mut output, input } = Client::connect(&env.socket())?;
    xdis_wire::write(&mut output, &FleetRequest::Attach { job })?;
    let (send, receive) = mpsc::sync_channel(4);
    let mut input = input;
    std::thread::spawn(move || {
        while let Ok(Some(message)) = xdis_wire::read(&mut input) {
            if send.send(message).is_err() {
                return;
            }
        }
    });
    let mut heartbeat = Instant::now();
    let mut stopped: Option<Instant> = None;
    loop {
        if heartbeat.elapsed() >= Duration::from_secs(2) {
            xdis_wire::write(&mut output, &FleetRequest::Heartbeat { job })?;
            heartbeat = Instant::now();
        }
        if stop() && stopped.is_none() {
            xdis_wire::write(&mut output, &FleetRequest::Stop { job })?;
            stopped = Some(Instant::now());
        }
        ensure!(
            stopped.is_none_or(|at| at.elapsed() < Duration::from_secs(3)),
            STOPPED
        );
        match receive.recv_timeout(Duration::from_millis(200)) {
            Ok(FleetReply::Published { .. }) => return Ok(()),
            Ok(FleetReply::Finished { message, .. } | FleetReply::Error { message, .. }) => {
                if stopped.is_some() {
                    bail!(STOPPED);
                }
                bail!("job {job}: {message}");
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => bail!("the coordinator went away"),
            _ => {}
        }
    }
}

pub(crate) fn run_job(env: &Env, args: RunArgs) -> Result<i32> {
    let mut events = matches!(args.progress, Some(ProgressFormat::Json))
        .then(|| Events::stderr("xdis2", env!("CARGO_PKG_VERSION")));
    if let Some(events) = &mut events {
        events.start(&[("command", "job run".into()), ("job_id", args.job.into())])?;
    }
    let code = match run_attached(env, &args, &mut events) {
        Ok(code) => code,
        Err(error) => {
            report_error(&mut events, exit::PARTIAL, &format!("{error:#}"))?;
            exit::PARTIAL
        }
    };
    if let Some(events) = &mut events {
        events.done(code, &[("success", (code == exit::OK).into())])?;
    }
    Ok(code)
}

fn run_attached(env: &Env, args: &RunArgs, events: &mut Option<Events>) -> Result<i32> {
    let client = match ensure_coordinator(env, args) {
        Ok(client) => client,
        Err(error) => {
            report_error(events, exit::TEMP_FAIL, &format!("{error:#}"))?;
            return Ok(exit::TEMP_FAIL);
        }
    };
    let Client {
        mut output,
        mut input,
    } = client;
    if let Err(error) = xdis_wire::write(&mut output, &FleetRequest::Attach { job: args.job }) {
        report_error(events, exit::TEMP_FAIL, &error.to_string())?;
        return Ok(exit::TEMP_FAIL);
    }
    let (send, receive) = mpsc::sync_channel(4);
    std::thread::spawn(move || {
        loop {
            let message = xdis_wire::read(&mut input);
            let end = !matches!(message, Ok(Some(_)));
            if send.send(message).is_err() || end {
                break;
            }
        }
    });
    let interrupted = Arc::new(AtomicBool::new(false));
    for sig in [
        signal_hook::consts::SIGINT,
        signal_hook::consts::SIGTERM,
        signal_hook::consts::SIGHUP,
    ] {
        signal_hook::flag::register(sig, interrupted.clone())?;
    }
    let mut heartbeat = Instant::now();
    let mut stop_at = None;
    let mut last_line: Option<Instant> = None;
    let mut last_state = None;
    loop {
        if heartbeat.elapsed() >= Duration::from_secs(2) {
            if xdis_wire::write(&mut output, &FleetRequest::Heartbeat { job: args.job }).is_err() {
                report_error(events, exit::TEMP_FAIL, "coordinator disconnected")?;
                return Ok(exit::TEMP_FAIL);
            }
            heartbeat = Instant::now();
        }
        if interrupted.load(Ordering::SeqCst) && stop_at.is_none() {
            if xdis_wire::write(&mut output, &FleetRequest::Stop { job: args.job }).is_err() {
                report_error(events, exit::TEMP_FAIL, "coordinator disconnected")?;
                return Ok(exit::TEMP_FAIL);
            }
            stop_at = Some(Instant::now());
        }
        if stop_at.is_some_and(|at| at.elapsed() > Duration::from_secs(3)) {
            return Ok(exit::INTERRUPTED);
        }
        match receive.recv_timeout(Duration::from_millis(200)) {
            Ok(Ok(Some(FleetReply::Status { job }))) => {
                if last_state != Some(job.state)
                    || last_line
                        .is_none_or(|at| at.elapsed() >= Duration::from_secs(args.every.max(1)))
                {
                    print_status(events, &job)?;
                    last_line = Some(Instant::now());
                    last_state = Some(job.state);
                }
            }
            Ok(Ok(Some(FleetReply::Published { path, .. }))) => {
                if let Some(events) = events {
                    events.item(&[
                        ("path", path.to_string_lossy().into_owned().into()),
                        ("outcome", "published".into()),
                    ])?;
                }
                println!("{}", path.display());
                return Ok(exit::OK);
            }
            Ok(Ok(Some(
                FleetReply::Finished { code, message, .. } | FleetReply::Error { code, message },
            ))) => {
                let code = i32::from(code);
                report_error(events, code, &message)?;
                return Ok(code);
            }
            Ok(Ok(None) | Err(_)) | Err(mpsc::RecvTimeoutError::Disconnected) => {
                report_error(events, exit::TEMP_FAIL, "coordinator disconnected")?;
                return Ok(exit::TEMP_FAIL);
            }
            _ => {}
        }
    }
}

fn report_error(events: &mut Option<Events>, code: i32, message: &str) -> io::Result<()> {
    if let Some(events) = events {
        let kind = match code {
            exit::TEMP_FAIL => "coordinator_unavailable",
            exit::NO_INPUT => "unknown_job",
            exit::INTERRUPTED => "interrupted",
            _ => "job_failed",
        };
        events.error(kind, message, &[("exit_code", code.into())])
    } else {
        eprintln!("xdis2: {message}");
        Ok(())
    }
}

fn print_status(events: &mut Option<Events>, job: &JobView) -> io::Result<()> {
    if let Some(events) = events {
        return events.progress(&[
            ("phase", job.state.to_string().into()),
            ("chunks", (job.verified as u64).into()),
            ("chunks_total", (job.chunks as u64).into()),
            ("frames", job.frames.into()),
            ("frames_total", job.total_frames.into()),
            ("fps", job.fps.into()),
        ]);
    }
    eprintln!(
        "job {} {} · {} · {}/{} chunks · {}/{} frames · {:.1} fps",
        job.id,
        job.title,
        job.state,
        job.verified,
        job.chunks,
        job.frames,
        job.total_frames,
        job.fps
    );
    Ok(())
}

pub(crate) fn stop(env: &Env, job: i64) -> Result<i32> {
    if env.store()?.job(job)?.xq_id.is_some()
        && crate::queue::control_job(env, job, crate::queue::JobControl::Stop).is_ok()
    {
        return Ok(exit::OK);
    }
    Client::connect(&env.socket())?.request(FleetRequest::Stop { job })?;
    Ok(exit::OK)
}

pub(crate) fn fleet(env: &Env, args: FleetArgs) -> Result<i32> {
    let args = match args {
        FleetArgs {
            action: Some(FleetAction::Add(add)),
            json,
            ..
        } => {
            if add.is_question() {
                let names = machines::addable()?;
                if json {
                    println!("{}", serde_json::json!({ "hosts": names }));
                } else if names.is_empty() {
                    println!("every other machine in hosts.toml encodes already");
                } else {
                    names.iter().for_each(|name| println!("{name}"));
                }
                return Ok(exit::OK);
            }
            ensure!(!json, "fleet add has JSON output only for the list");
            let mut messages = machines::add(env, add)?;
            match Client::connect(&env.socket()) {
                Ok(mut client) => messages.extend(done(client.request(FleetRequest::Reload))?),
                Err(_) => messages.push("it gets work when the coordinator starts".into()),
            }
            messages.iter().for_each(|message| println!("{message}"));
            return Ok(exit::OK);
        }
        FleetArgs {
            action: Some(FleetAction::Upgrade(upgrade)),
            json,
            ..
        } => {
            let (hosts, code) = machines::upgrade(env, &upgrade, json)?;
            let mut messages = Vec::new();
            if !hosts.is_empty()
                && let Ok(mut client) = Client::connect(&env.socket())
            {
                let own = xdis_pipeline::files::hash_file(&std::env::current_exe()?)?.1;
                let request = FleetRequest::Reconnect {
                    hosts: hosts.clone(),
                    build: upgrade.is_own().then_some(own),
                };
                messages = done(client.request(request))
                    .context("the machines are updated and use it when they connect again")?;
            }
            if json {
                println!(
                    "{}",
                    serde_json::json!({ "changed": hosts, "messages": messages })
                );
            } else {
                messages.iter().for_each(|message| println!("{message}"));
            }
            return Ok(code);
        }
        FleetArgs {
            action: Some(FleetAction::Tune(tune)),
            json,
            ..
        } => return crate::tune::run(env, &tune, json),
        args => args,
    };
    let mut client = Client::connect(&env.socket())?;
    match args.action {
        None => {
            let reply = client.request(FleetRequest::Snapshot)?;
            if args.json {
                println!("{}", serde_json::to_string(&reply)?);
            } else if let FleetReply::Snapshot { hosts, notes, .. } = reply {
                for host in &hosts {
                    println!("{}", host_line(host));
                }
                for note in &notes {
                    println!("note: {note}");
                }
            }
        }
        Some(FleetAction::Reload) => {
            let messages = done(client.request(FleetRequest::Reload))?;
            if args.json {
                println!("{}", serde_json::json!({ "messages": messages }));
            } else if messages.is_empty() {
                println!("nothing changed that the fleet has to do something for");
            } else {
                messages.iter().for_each(|message| println!("{message}"));
            }
        }
        Some(FleetAction::Remove {
            host,
            now,
            keep_files,
        }) => {
            let store = env.store()?;
            let (_, since) = store.event_bounds()?;
            let request = FleetRequest::Remove {
                host: host.clone(),
                now,
                keep_files,
            };
            let mut messages = done(client.request(request))?;
            if !args.json {
                messages.iter().for_each(|message| println!("{message}"));
            }
            if !keep_files && let Some(message) = cleaned(&mut client, &store, since, &host)? {
                if !args.json {
                    println!("{message}");
                }
                messages.push(message);
            }
            if args.json {
                println!("{}", serde_json::json!({ "messages": messages }));
            }
        }
        Some(action) => {
            let mut changed = Vec::new();
            for (hosts, change, now, until_ms) in changes(action)? {
                let request = FleetRequest::Change {
                    hosts,
                    change,
                    now,
                    until_ms,
                    source: args.source.clone(),
                };
                let reply = client.request(request).context(
                    "the coordinator did not change it; if it is older than this xdis2, restart it",
                );
                match reply? {
                    FleetReply::Changed { hosts } => changed.extend(hosts),
                    _ => bail!("the coordinator sent an unexpected reply"),
                }
            }
            for host in &changed {
                if let Some(warning) = &host.warning {
                    eprintln!("xdis2: {}: {warning}", host.host);
                }
            }
            if args.json {
                println!("{}", serde_json::json!({ "hosts": changed }));
            }
        }
    }
    Ok(exit::OK)
}

fn done(reply: Result<FleetReply>) -> Result<Vec<String>> {
    let reply = reply
        .context("nothing was changed; if the coordinator is older than this xdis2, restart it")?;
    match reply {
        FleetReply::Done { messages } => Ok(messages),
        _ => bail!("the coordinator sent an unexpected reply"),
    }
}

/// How the clean-up of a removed machine ended, or after 15 seconds how far it is.
fn cleaned(
    client: &mut Client,
    store: &xdis_store::Store,
    mut since: i64,
    name: &str,
) -> Result<Option<String>> {
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        for event in store.events(since, 1000)? {
            since = event.seq;
            let text = event.body["message"].as_str().unwrap_or_default();
            if event.kind == "log" && event.body["host"] == name && text.contains(" deleted: ") {
                return Ok(Some(text.to_owned()));
            }
        }
        let FleetReply::Snapshot { hosts, notes, .. } = client.request(FleetRequest::Snapshot)?
        else {
            bail!("the coordinator sent an unexpected reply");
        };
        let host = hosts.iter().find(|host| host.name == name);
        let working = host
            .and_then(|host| host.leaving.as_ref())
            .is_some_and(|leaving| leaving.chunks + leaving.episodes > 0);
        // One that cannot be reached says so at once.
        let note = notes
            .into_iter()
            .find(|note| note.starts_with(&format!("{name} has left")));
        let away = note
            .as_ref()
            .is_some_and(|note| note.contains("can be reached"));
        if working || away || Instant::now() >= deadline {
            return Ok(note);
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

/// A machine's line in `xdis2 fleet`: its state, then every setting that is not the usual one.
fn host_line(host: &HostView) -> String {
    let clock = |setting: &str| {
        host.timers
            .get(setting)
            .and_then(|&at| away(at))
            .map(|left| format!(" for {left} more"))
            .unwrap_or_default()
    };
    let state = if let Some(leaving) = &host.leaving {
        let away = if host.online { "" } else { ", offline" };
        format!("{}{away}", leaving.words())
    } else if !host.online {
        let word = if host.optional { "away" } else { "offline" };
        word.to_owned()
    } else if host.paused.is_some() {
        format!("paused{}", clock("paused"))
    } else if host.draining || host.slots == 0 {
        format!("draining{}", clock("draining"))
    } else {
        "online".to_owned()
    };
    let normally = |normal: Option<String>, setting: &str| match normal {
        Some(normal) => format!(" (normally {normal}{})", clock(setting)),
        None => clock(setting),
    };
    let ruled = |setting: &str| match host.rules.get(setting) {
        Some(rule) => format!(" by {rule}"),
        None => String::new(),
    };
    let normally = |normal, setting: &str| ruled(setting) + &normally(normal, setting);
    let mut parts = vec![host.name.clone(), state];
    let settling = match host.settling_seconds {
        Some(seconds) if host.running > host.slots => format!(
            ", {} → {} in about {}",
            host.running,
            host.slots,
            x_time::format_short(Duration::from_secs(seconds))
        ),
        _ => String::new(),
    };
    parts.push(format!(
        "{}/{} slots{}{settling}",
        host.running,
        host.slots,
        normally(host.normal_slots.map(|n| n.to_string()), "slots"),
    ));
    if let Some(pause) = &host.paused {
        let give_back = pause
            .give_back_ms
            .and_then(away)
            .map(|left| format!(", given back in {left}"))
            .unwrap_or_default();
        parts.push(format!(
            "{} chunks wait with about {} of memory{give_back}",
            pause.chunks,
            gib(pause.held_mib)
        ));
    }
    let ruled = |setting: &str| host.rules.contains_key(setting);
    if !matches!(host.cores.as_str(), "" | "all") || host.normal_cores.is_some() || ruled("cores") {
        parts.push(format!(
            "cores {}{}",
            host.cores,
            normally(host.normal_cores.clone(), "cores")
        ));
    }
    if host.yields || host.normal_yield.is_some() || ruled("yield") {
        let on = |on| if on { "on" } else { "off" };
        parts.push(format!(
            "yield {}{}",
            on(host.yields),
            normally(host.normal_yield.map(|n| on(n).to_owned()), "yield")
        ));
    }
    if host.cpu.is_some() || host.normal_cpu.is_some() || ruled("cpu") {
        let by = match (&host.share, host.cpu) {
            (Some(share), Some(_)) => format!(" by {}", share.by),
            _ => String::new(),
        };
        parts.push(format!(
            "cpu {}%{by}{}",
            host.cpu.unwrap_or(100),
            normally(host.normal_cpu.map(|n| format!("{n}%")), "cpu")
        ));
    }
    if host.normal_min_free_mib.is_some()
        || host.timers.contains_key("min_free_mib")
        || ruled("min_free_mib")
    {
        parts.push(format!(
            "keeps {} free{}",
            gib(host.min_free_mib),
            normally(host.normal_min_free_mib.map(gib), "min_free_mib")
        ));
    }
    if let Some(pieces) = host.pieces {
        let name = |pieces| if pieces { "pieces" } else { "whole sources" };
        parts.push(format!(
            "{}{}",
            name(pieces),
            normally(host.normal_pieces.map(|n| name(n).to_owned()), "staging")
        ));
    }
    if host.bandwidth.is_some() || host.normal_bandwidth.is_some() || ruled("bandwidth") {
        parts.push(format!(
            "copies {}{}",
            host.bandwidth
                .as_ref()
                .map_or("without a limit".into(), |limit| format!("at {limit}/s")),
            normally(host.normal_bandwidth.clone(), "bandwidth")
        ));
    }
    let busy = host.busy.as_ref();
    parts.extend(busy.map(|why| format!("stepped back: {why}")));
    let held = host.held.as_ref();
    parts.extend(held.map(|why| format!("held back: it had {why}")));
    parts.extend(host.next.as_ref().map(|next| next.text.clone()));
    parts.extend(host.blocked.clone());
    // The state says these already.
    let told = |reason: &&String| {
        host.blocked.as_ref() == Some(reason)
            || matches!(reason.as_str(), "offline" | "paused" | "drained")
    };
    parts.extend(host.idle.iter().filter(|reason| !told(reason)).cloned());
    parts.join(" · ")
}

/// The time left until `at_ms`.
fn away(at_ms: i64) -> Option<String> {
    let left = at_ms.checked_sub(xdis_store::now_ms())?.max(0) as u64;
    Some(x_time::format_short(Duration::from_millis(left)))
}

type Change = (Vec<String>, HostChange, bool, Option<i64>);

/// `all` is every host, which the coordinator gets as no name.
fn every(hosts: Vec<String>) -> Vec<String> {
    if hosts.iter().any(|host| host == "all") {
        Vec::new()
    } else {
        hosts
    }
}

/// A command as changes, once every word is understood.
fn changes(action: FleetAction) -> Result<Vec<Change>> {
    Ok(match action {
        FleetAction::Slots { targets, now, time } => {
            let until = time.until_ms()?;
            targets
                .iter()
                .map(|target| {
                    let (host, slots) = target
                        .split_once('=')
                        .filter(|(host, _)| !host.is_empty())
                        .context("slot targets must be HOST=N")?;
                    let change = HostChange {
                        slots: Some(parse_slots(slots)?),
                        ..HostChange::default()
                    };
                    Ok((every(vec![host.to_owned()]), change, now, until))
                })
                .collect::<Result<_>>()?
        }
        FleetAction::Set { words, now, time } => {
            let (hosts, change) = set_change(&words)?;
            ensure!(
                !now || change.slots.is_some() || change.min_free_mib.is_some(),
                "--now gives chunks back for slots and min-free; the other settings already apply \
                 at once"
            );
            vec![(hosts, change, now, time.until_ms()?)]
        }
        FleetAction::Pause {
            hosts,
            give_back,
            time,
        } => {
            let give_back_ms = give_back
                .map(|text| x_time::parse_duration(&text))
                .transpose()
                .context("--give-back")?
                .map(|after| after.as_millis() as u64);
            let change = HostChange {
                paused: Some(true),
                give_back_ms,
                ..HostChange::default()
            };
            vec![(every(hosts), change, false, time.until_ms()?)]
        }
        FleetAction::Drain { hosts, time } => {
            let change = HostChange {
                draining: Some(true),
                ..HostChange::default()
            };
            vec![(every(hosts), change, false, time.until_ms()?)]
        }
        FleetAction::Resume { hosts } => {
            let change = HostChange {
                draining: Some(false),
                paused: Some(false),
                ..HostChange::default()
            };
            vec![(every(hosts), change, false, None)]
        }
        FleetAction::Reload
        | FleetAction::Remove { .. }
        | FleetAction::Add(_)
        | FleetAction::Tune(_)
        | FleetAction::Upgrade(_) => unreachable!("handled by the caller"),
        FleetAction::Reset { hosts } => {
            let change = HostChange {
                reset: true,
                ..HostChange::default()
            };
            vec![(every(hosts), change, false, None)]
        }
    })
}

fn parse_slots(text: &str) -> Result<u16> {
    text.parse()
        .ok()
        .filter(|slots| *slots <= 32)
        .with_context(|| format!("slots is 0 to 32, not {text:?}"))
}

/// `6G`, `1.5GiB`, `800M` or a number of MiB.
pub(crate) fn parse_mib(text: &str) -> Result<u64> {
    let wrong = || format!("min-free is an amount of memory such as 6G or 800M, not {text:?}");
    let lower = text.to_ascii_lowercase();
    let number = lower.trim_end_matches("ib").trim_end_matches('b');
    let (number, scale) = match number.strip_suffix(['m', 'g', 't']) {
        Some(rest) if number.ends_with('g') => (rest, 1024.0),
        Some(rest) if number.ends_with('t') => (rest, 1024.0 * 1024.0),
        Some(rest) => (rest, 1.0),
        None => (number, 1.0),
    };
    let amount: f64 = number.trim().parse().ok().with_context(wrong)?;
    ensure!(
        amount.is_finite() && (0.0..1e9).contains(&(amount * scale)),
        wrong()
    );
    Ok((amount * scale).round() as u64)
}

/// What `fleet set` takes.
pub(crate) const SETTINGS: [&str; 8] = [
    "slots",
    "min-free",
    "cores",
    "leave-threads",
    "cpu",
    "yield",
    "staging",
    "bandwidth",
];

/// `fleet set`'s words: hosts, then settings.
fn set_change(words: &[String]) -> Result<(Vec<String>, HostChange)> {
    let (settings, hosts): (Vec<_>, Vec<_>) =
        words.iter().cloned().partition(|word| word.contains('='));
    ensure!(
        !hosts.is_empty() && !settings.is_empty(),
        "name one or more hosts, then SETTING=VALUE, for example: fleet set workstation1 cores=-2 yield=on"
    );
    let mut change = HostChange::default();
    for setting in settings {
        let (key, value) = setting.split_once('=').expect("partitioned on '='");
        let twice = match key {
            "slots" => change.slots.replace(parse_slots(value)?).is_some(),
            "min-free" => change.min_free_mib.replace(parse_mib(value)?).is_some(),
            "staging" => {
                let pieces = match value {
                    "pieces" => true,
                    "whole" => false,
                    _ => bail!("staging is \"pieces\" or \"whole\", not {value:?}"),
                };
                change.pieces.replace(pieces).is_some()
            }
            "cores" | "leave-threads" => {
                let text = if key == "cores" { value } else { &setting };
                let choice: Choice = text.parse().map_err(anyhow::Error::msg)?;
                change.cores.replace(choice.to_string()).is_some()
            }
            "yield" => {
                let on = match value {
                    "on" => true,
                    "off" => false,
                    _ => bail!("yield is \"on\" or \"off\", not {value:?}"),
                };
                change.yields.replace(on).is_some()
            }
            "cpu" => {
                let percent = xdis_core::parse_percent(value).map_err(anyhow::Error::msg)?;
                change.cpu.replace(percent).is_some()
            }
            "bandwidth" => {
                let limit = xdis_core::bandwidth::parse(value).map_err(anyhow::Error::msg)?;
                let text = xdis_core::bandwidth::show(limit);
                change.bandwidth.replace(text).is_some()
            }
            _ => bail!(
                "{key} is not a setting; the settings are {}",
                SETTINGS.join(", ")
            ),
        };
        ensure!(!twice, "{key} is given twice");
    }
    Ok((every(hosts), change))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(line: &str) -> Vec<String> {
        line.split_whitespace().map(String::from).collect()
    }

    #[test]
    fn a_busy_coordinator_has_time_to_answer() {
        let (here, there) = UnixStream::pair().unwrap();
        let error = Client::hello(here, Duration::from_secs(1)).err().unwrap();
        assert_eq!(
            error.to_string(),
            "the coordinator runs but did not answer within 1 s"
        );
        drop(there);

        let (here, mut there) = UnixStream::pair().unwrap();
        let late = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_secs(4));
            xdis_wire::write(&mut there, &FleetReply::Hello { version: VERSION }).unwrap();
            there
        });
        assert!(Client::hello(here, ANSWER).is_ok());
        late.join().unwrap();
    }

    #[test]
    fn fleet_set_checks_every_word_first() {
        assert_eq!(
            set_change(&words(
                "north south staging=whole slots=2 min-free=1.5G yield=on cpu=50% leave-threads=4"
            ))
            .unwrap(),
            (
                words("north south"),
                HostChange {
                    slots: Some(2),
                    min_free_mib: Some(1536),
                    pieces: Some(false),
                    cores: Some("leave-threads=4".into()),
                    yields: Some(true),
                    cpu: Some(50),
                    ..HostChange::default()
                }
            )
        );
        assert_eq!(set_change(&words("all cores=-2")).unwrap().0, words(""));
        for wrong in [
            "north staging=some",
            "north bandwidth=50",
            "north slots=33",
            "north slots=2 slots=3",
            "north cores=few",
            "north min-free=-1",
            "north min-free=lots",
            "north yield=maybe",
            "north cpu=0",
            "north speed=4",
            "staging=whole",
            "north",
        ] {
            assert!(set_change(&words(wrong)).is_err(), "{wrong}");
        }
    }

    #[test]
    fn the_guide_shows_what_fleet_says() {
        let recording = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../xdis-monitor/tests/fixtures/monitor/demo.ndjson");
        let file = std::fs::File::open(recording).unwrap();
        let model = xdis_monitor::replay(&mut std::io::BufReader::new(file)).unwrap();
        let mut text = String::new();
        for host in model.state.hosts.values() {
            text += &format!("{}\n", host_line(host));
        }
        crate::pages::assert_shown("docs/troubleshooting.md", "fleet", &text);
    }

    #[test]
    fn a_machine_shows_what_is_not_as_usual() {
        let mut host = HostView {
            name: "north".into(),
            online: true,
            slots: 2,
            running: 2,
            cores: "all".into(),
            ..HostView::default()
        };
        assert_eq!(host_line(&host), "north · online · 2/2 slots");
        host.slots = 1;
        host.normal_slots = Some(2);
        host.settling_seconds = Some(360);
        host.cores = "-2".into();
        host.normal_cores = Some("all".into());
        host.yields = true;
        assert_eq!(
            host_line(&host),
            "north · online · 2/1 slots (normally 2), 2 → 1 in about 6m · \
             cores -2 (normally all) · yield on"
        );
    }
}
