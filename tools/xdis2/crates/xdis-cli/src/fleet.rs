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
use x_term::event::Events;
use x_term::exit;
use xdis_wire::{FleetReply, FleetRequest, JobView, VERSION};

use crate::cli::{Env, ProgressFormat, RunArgs};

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
    #[arg(long)]
    json: bool,
    #[command(subcommand)]
    action: Option<FleetAction>,
}

#[derive(Debug, Subcommand)]
enum FleetAction {
    /// Change each named host's chunk slot target, as HOST=N.
    Slots {
        #[arg(required = true)]
        targets: Vec<String>,
    },
    /// Change settings of one or more hosts: HOST... SETTING=VALUE..., where SETTING is
    /// `slots` (0 to 32) or `staging` (`pieces` or `whole`). Every value is checked first.
    Set {
        #[arg(required = true, value_name = "HOST|SETTING=VALUE")]
        words: Vec<String>,
    },
    /// Stop assigning work to this host as its current tasks finish.
    Drain { host: String },
    /// Let this host accept new tasks again.
    Resume { host: String },
    /// Drop live changes of slots, the memory floor and staging: the values in hosts.toml count
    /// again.
    Reset {
        #[arg(required = true)]
        hosts: Vec<String>,
    },
}

pub(crate) fn daemon(env: &Env, args: DaemonArgs) -> Result<i32> {
    let scratch = args
        .scratch
        .or_else(|| {
            env.config
                .fleet
                .coordinator_scratch
                .as_ref()
                .map(|p| xdis_pipeline::tools::expand(&p.to_string_lossy()))
        })
        .or_else(|| env.cache())
        .context("no coordinator scratch directory; pass --scratch")?;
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

struct Client {
    output: UnixStream,
    input: BufReader<UnixStream>,
}

impl Client {
    fn connect(path: &std::path::Path) -> Result<Self> {
        let output =
            UnixStream::connect(path).with_context(|| format!("connect to {}", path.display()))?;
        Self::hello(output)
    }

    fn hello(mut output: UnixStream) -> Result<Self> {
        output.set_write_timeout(Some(Duration::from_secs(2)))?;
        let mut input = BufReader::new(output.try_clone()?);
        input
            .get_ref()
            .set_read_timeout(Some(Duration::from_secs(3)))?;
        xdis_wire::write(&mut output, &FleetRequest::Hello { version: VERSION })?;
        ensure!(
            matches!(
                xdis_wire::read(&mut input)?,
                Some(FleetReply::Hello { version: VERSION })
            ),
            "the fleet coordinator did not accept protocol {VERSION}"
        );
        input.get_ref().set_read_timeout(None)?;
        Ok(Self { output, input })
    }

    fn request(&mut self, request: FleetRequest) -> Result<FleetReply> {
        xdis_wire::write(&mut self.output, &request)?;
        let reply = xdis_wire::read(&mut self.input)?.context("coordinator went away")?;
        if let FleetReply::Error { message, .. } = &reply {
            bail!(message.to_owned());
        }
        Ok(reply)
    }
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
        Ok(stream) => return Client::hello(stream),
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
            return Client::hello(output);
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let _ = child.try_wait();
    bail!(
        "cannot start coordinator at {}; run xdis2 daemon to see its startup error",
        path.display()
    )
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
    let mut client = Client::connect(&env.socket())?;
    match args.action {
        None => {
            let reply = client.request(FleetRequest::Snapshot)?;
            if args.json {
                println!("{}", serde_json::to_string(&reply)?);
            } else if let FleetReply::Snapshot { hosts, .. } = reply {
                for host in hosts {
                    let state = if !host.online {
                        "offline"
                    } else if host.draining || host.slots == 0 {
                        "draining"
                    } else {
                        "online"
                    };
                    let problem = host
                        .blocked
                        .map(|reason| format!(" · {reason}"))
                        .unwrap_or_default();
                    let normally = host
                        .normal_slots
                        .map(|slots| format!(" (normally {slots})"))
                        .unwrap_or_default();
                    let floor = host
                        .normal_min_free_mib
                        .map(|mib| {
                            format!(" · keeps {} MiB free (normally {mib})", host.min_free_mib)
                        })
                        .unwrap_or_default();
                    let staging = |pieces| if pieces { "pieces" } else { "whole sources" };
                    let staging = host
                        .pieces
                        .map(|pieces| {
                            let normally = host
                                .normal_pieces
                                .map(|normal| format!(" (normally {})", staging(normal)))
                                .unwrap_or_default();
                            format!(" · {}{normally}", staging(pieces))
                        })
                        .unwrap_or_default();
                    println!(
                        "{} · {state} · {}/{} slots{normally}{floor}{staging}{problem}",
                        host.name, host.running, host.slots
                    );
                }
            }
        }
        Some(FleetAction::Slots { targets }) => {
            let slots = targets
                .iter()
                .map(|target| -> Result<_> {
                    let (host, count) = target
                        .split_once('=')
                        .context("slot targets must be HOST=N")?;
                    let slots: u16 = count.parse().context("invalid slot count")?;
                    ensure!(
                        !host.is_empty() && slots <= 32,
                        "slot target must be HOST=N with N between 0 and 32"
                    );
                    Ok((host.to_owned(), slots))
                })
                .collect::<Result<Vec<_>>>()?;
            for (host, slots) in slots {
                client.request(FleetRequest::SetSlots { host, slots })?;
            }
        }
        Some(FleetAction::Set { words }) => {
            for request in set_requests(&words)? {
                client.request(request)?;
            }
        }
        Some(FleetAction::Drain { host }) => {
            client.request(FleetRequest::SetHost { host, drain: true })?;
        }
        Some(FleetAction::Resume { host }) => {
            client.request(FleetRequest::SetHost { host, drain: false })?;
        }
        Some(FleetAction::Reset { hosts }) => {
            for host in hosts {
                client.request(FleetRequest::Reset { host })?;
            }
        }
    }
    Ok(exit::OK)
}

/// `fleet set`'s words as requests, once every one is understood.
fn set_requests(words: &[String]) -> Result<Vec<FleetRequest>> {
    let (settings, hosts): (Vec<_>, Vec<_>) = words.iter().partition(|word| word.contains('='));
    ensure!(
        !hosts.is_empty() && !settings.is_empty(),
        "name one or more hosts, then SETTING=VALUE, for example: fleet set apollo staging=whole"
    );
    let mut requests = Vec::new();
    for setting in settings {
        let (key, value) = setting.split_once('=').expect("partitioned on '='");
        for host in &hosts {
            let host = (*host).clone();
            requests.push(match key {
                "slots" => {
                    let slots = value
                        .parse()
                        .ok()
                        .filter(|slots| *slots <= 32)
                        .with_context(|| format!("slots is 0 to 32, not {value:?}"))?;
                    FleetRequest::SetSlots { host, slots }
                }
                "staging" => FleetRequest::SetStaging {
                    host,
                    pieces: match value {
                        "pieces" => true,
                        "whole" => false,
                        _ => bail!("staging is \"pieces\" or \"whole\", not {value:?}"),
                    },
                },
                _ => bail!("{key} is not a setting fleet set knows; it knows slots and staging"),
            });
        }
    }
    Ok(requests)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(line: &str) -> Vec<String> {
        line.split_whitespace().map(String::from).collect()
    }

    #[test]
    fn fleet_set_checks_every_value_before_sending_any() {
        assert_eq!(
            set_requests(&words("north south staging=whole slots=2")).unwrap(),
            [
                FleetRequest::SetStaging {
                    host: "north".into(),
                    pieces: false
                },
                FleetRequest::SetStaging {
                    host: "south".into(),
                    pieces: false
                },
                FleetRequest::SetSlots {
                    host: "north".into(),
                    slots: 2
                },
                FleetRequest::SetSlots {
                    host: "south".into(),
                    slots: 2
                },
            ]
        );
        for wrong in [
            "north staging=some",
            "north slots=33",
            "north cores=4",
            "staging=whole",
            "north",
        ] {
            assert!(set_requests(&words(wrong)).is_err(), "{wrong}");
        }
    }
}
