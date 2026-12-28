//! `xxbackup daemon`: the backup service, over its socket (DMN-2).

use crate::cli::{DaemonCommand, Options};
use crate::output::{self, clean, size};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::io::{self, Write};
use std::path::{Path, PathBuf, absolute};
use std::process::ExitCode;
use xb_core::job::{Error, ErrorKind, JobPath, Result};
use xb_proto::{
    Call, Client, FailureKind, Job, Level, PlanStatus, Plans, Push, Repository, State, Status,
};

pub fn failed(error: xb_proto::Error) -> Error {
    match error {
        xb_proto::Error::Refused(failure) => {
            let kind = match failure.kind {
                FailureKind::Invalid | FailureKind::NotFound => {
                    return Error::invalid_request(failure.message);
                }
                _ => ErrorKind::Other,
            };
            Error::new(kind, failure.message)
        }
        xb_proto::Error::Io(error) => Error::new(
            ErrorKind::Other,
            format!("the connection to the backup daemon ended: {error}"),
        ),
    }
}

pub fn connect(system: bool) -> Result<Client> {
    let path = xb_proto::socket(system)
        .ok_or_else(|| Error::invalid_request("HOME is not set, so the daemon cannot be found"))?;
    Client::connect(&path, concat!("xxbackup ", env!("CARGO_PKG_VERSION"))).map_err(|error| {
        match error {
            xb_proto::Error::Io(error) => Error::new(
                ErrorKind::Other,
                format!(
                    "no backup daemon answers at {}: {error}. Start it with {}",
                    path.display(),
                    if system {
                        "systemctl start xxbackupd"
                    } else {
                        "systemctl --user start xxbackupd, or run xxbackupd"
                    }
                ),
            ),
            refused => failed(refused),
        }
    })
}

pub fn run(system: bool, command: &DaemonCommand, options: &Options) -> Result<ExitCode> {
    // What can be wrong without a daemon comes first.
    let call = match command {
        DaemonCommand::Add { name } => Some(Call::PutRepository(repository(name, options)?)),
        DaemonCommand::Remove { name } => Some(Call::RemoveRepository { name: name.clone() }),
        DaemonCommand::Cancel { job } => Some(Call::Cancel { job: *job }),
        DaemonCommand::Notify { channel } => Some(Call::TestChannel {
            name: channel.clone(),
        }),
        _ => None,
    };
    let mut client = connect(system)?;
    if let Some(call) = call {
        client.call::<Value>(call).map_err(failed)?;
        return Ok(ExitCode::SUCCESS);
    }
    match command {
        DaemonCommand::Status => {
            let status: Status = client.call(Call::Status).map_err(failed)?;
            if options.json {
                output::json(&status)?;
            } else {
                writeln!(
                    io::stdout(),
                    "{} since {}",
                    clean(&status.server),
                    clean(&status.since)
                )?;
                writeln!(
                    io::stdout(),
                    "{} repositories, {} jobs running, {} waiting",
                    status.repositories,
                    status.running,
                    status.queued
                )?;
            }
        }
        DaemonCommand::Repositories => {
            let all: Vec<Repository> = client.call(Call::Repositories).map_err(failed)?;
            if options.json {
                output::json(&all)?;
            } else {
                for one in all {
                    writeln!(io::stdout(), "{}  {}", one.name, clean(&one.url))?;
                }
            }
        }
        DaemonCommand::Plans => {
            let all: Plans = client.call(Call::Plans).map_err(failed)?;
            if options.json {
                output::json(&all)?;
            } else {
                for plan in &all.plans {
                    writeln!(io::stdout(), "{}", about(plan))?;
                }
                for message in &all.broken {
                    eprintln!("{}", clean(message));
                }
            }
        }
        DaemonCommand::Run { plan, follow: wait } | DaemonCommand::Drill { plan, follow: wait } => {
            if *wait {
                client.call::<Vec<Job>>(Call::Subscribe).map_err(failed)?;
            }
            let name = plan.clone();
            let (call, to) = match command {
                DaemonCommand::Drill { .. } => (Call::DrillPlan { name }, "with"),
                _ => (Call::RunPlan { name }, "to"),
            };
            let jobs: Vec<Job> = client.call(call).map_err(failed)?;
            if *wait {
                let ids = jobs.iter().map(|job| job.id).collect();
                return follow(client, Some(ids), options);
            }
            if options.json {
                output::json(&jobs)?;
            } else {
                for job in &jobs {
                    writeln!(
                        io::stdout(),
                        "Started job {} {to} {}",
                        job.id,
                        clean(&job.repository)
                    )?;
                }
            }
        }
        DaemonCommand::Jobs => {
            let jobs: Vec<Job> = client.call(Call::Jobs).map_err(failed)?;
            list(&jobs, options)?;
        }
        DaemonCommand::History { plan, limit } => {
            let call = Call::History {
                plan: plan.clone(),
                before: None,
                limit: usize::from(*limit),
            };
            let jobs: Vec<Job> = client.call(call).map_err(failed)?;
            list(&jobs, options)?;
        }
        DaemonCommand::Backup {
            repository,
            paths,
            follow: wait,
        } => {
            let sources = paths
                .iter()
                .map(|path| absolute(path).map(JobPath))
                .collect::<io::Result<Vec<_>>>()?;
            let request = json!({"op": "backup", "repo": repository, "sources": sources});
            if *wait {
                // First, or a quick job could end before.
                client.call::<Vec<Job>>(Call::Subscribe).map_err(failed)?;
            }
            let job: Job = client.call(Call::Start { request }).map_err(failed)?;
            if *wait {
                return follow(client, Some(BTreeSet::from([job.id])), options);
            }
            if options.json {
                output::json(&job)?;
            } else {
                writeln!(io::stdout(), "Started job {}", job.id)?;
            }
        }
        DaemonCommand::Watch { job } => {
            let jobs: Vec<Job> = client.call(Call::Subscribe).map_err(failed)?;
            if let Some(id) = job {
                let found = jobs.iter().find(|job| job.id == *id).ok_or_else(|| {
                    Error::invalid_request(format!("the daemon knows no job {id}"))
                })?;
                if found.state.is_over() {
                    show(found, options)?;
                    return Ok(code(found.state));
                }
            }
            return follow(client, job.map(|job| BTreeSet::from([job])), options);
        }
        DaemonCommand::Notify { .. }
        | DaemonCommand::Add { .. }
        | DaemonCommand::Remove { .. }
        | DaemonCommand::Cancel { .. } => {
            unreachable!("answered above")
        }
    }
    Ok(ExitCode::SUCCESS)
}

/// From the same options that name a repository for the other commands.
fn repository(name: &str, options: &Options) -> Result<Repository> {
    let text = |path: PathBuf| {
        path.into_os_string()
            .into_string()
            .map_err(|_| Error::invalid_request("the settings of the daemon need names in UTF-8"))
    };
    let file = |path: &Option<PathBuf>| path.as_ref().map(|path| text(absolute(path)?)).transpose();
    let url = crate::repo(options)?;
    let url = if is_address(&url) {
        url
    } else {
        absolute(url)?
    };
    let command = options.password_command.clone().map(PathBuf::from);
    // The daemon does not see the environment of this command.
    let given = |option: &Option<PathBuf>, name: &str| {
        let set = || std::env::var_os(name).filter(|value| !value.is_empty());
        option.clone().or_else(|| set().map(PathBuf::from))
    };
    let password = match command {
        Some(_) => options.password_file.clone(),
        None => given(&options.password_file, "XXB_PASSWORD_FILE"),
    };
    Ok(Repository {
        name: name.to_owned(),
        url: text(url)?,
        password_file: file(&password)?,
        password_command: command.map(text).transpose()?,
        identity: file(&given(&options.identity, "XXB_IDENTITY_FILE"))?,
        cache_dir: file(&options.cache_dir)?,
        limit_upload: options.limit_upload,
        limit_download: options.limit_download,
    })
}

fn is_address(url: &Path) -> bool {
    url.to_str().is_some_and(|url| url.contains("://"))
}

fn code(state: State) -> ExitCode {
    match state {
        State::Queued | State::Running | State::Succeeded => ExitCode::SUCCESS,
        State::Partial => ExitCode::from(3),
        _ => ExitCode::FAILURE,
    }
}

fn state(state: State) -> &'static str {
    match state {
        State::Queued => "waiting",
        State::Running => "running",
        State::Succeeded => "succeeded",
        State::Partial => "ended, some entries failed",
        State::Failed => "failed",
        State::Cancelled => "cancelled",
        State::Unknown => "unknown",
    }
}

fn list(jobs: &[Job], options: &Options) -> io::Result<()> {
    if options.json {
        return output::json(&jobs);
    }
    for job in jobs {
        writeln!(io::stdout(), "{}", line(job))?;
    }
    Ok(())
}

fn about(status: &PlanStatus) -> String {
    let plan = &status.plan;
    let mut text = plan.name.clone();
    match (&status.next, &status.waiting) {
        (_, Some(waiting)) => {
            text.push_str(": waits because ");
            text.push_str(&clean(waiting));
        }
        (Some(next), None) => {
            text.push_str(": next at ");
            text.push_str(&clean(&local(next)));
        }
        (None, None) if !plan.enabled => text.push_str(": off"),
        (None, None) => text.push_str(": no schedule"),
    }
    for destination in plan.destinations.iter().filter(|it| it.enabled) {
        let last = status.last_success.get(&destination.repository);
        let last = last.map_or_else(|| "never".into(), |time| local(time));
        text.push_str(&format!(
            "\n  {}: last good backup {}",
            clean(&destination.repository),
            clean(&last)
        ));
        if status.overdue.contains(&destination.repository) {
            text.push_str(", which is too old");
        }
    }
    text
}

fn local(time: &str) -> String {
    match time.parse::<jiff::Timestamp>() {
        Ok(at) => {
            let at = at.to_zoned(jiff::tz::TimeZone::system());
            at.strftime("%Y-%m-%d %H:%M").to_string()
        }
        Err(_) => time.to_owned(),
    }
}

fn line(job: &Job) -> String {
    let progress = &job.progress;
    let mut text = format!(
        "{}  {} to {}: {}, {} read, {} stored",
        job.id,
        clean(&job.kind),
        clean(&job.repository),
        state(job.state),
        size(progress.read),
        size(progress.written)
    );
    if job.kind != "backup" {
        text = text.replacen(" to ", " with ", 1);
    }
    if let Some(plan) = &job.plan {
        text.push_str(", plan ");
        text.push_str(&clean(plan));
    }
    for more in [&job.snapshot, &job.error].into_iter().flatten() {
        text.push_str(", ");
        text.push_str(&clean(more));
    }
    text
}

fn show(job: &Job, options: &Options) -> io::Result<()> {
    if options.json {
        output::json(job)
    } else if options.quiet {
        Ok(())
    } else {
        writeln!(io::stdout(), "{}", line(job))
    }
}

/// Until these jobs end, or the daemon does.
fn follow(
    mut client: Client,
    mut only: Option<BTreeSet<u64>>,
    options: &Options,
) -> Result<ExitCode> {
    // The worst end of them.
    let mut worst = State::Succeeded;
    let mut shown = None;
    loop {
        let push = client.push().map_err(failed)?;
        match &push {
            Push::Job(job) if concerns(&only, job.id) => {
                let ended = job.state.is_over();
                let now = (job.id, job.progress.phase.clone());
                if options.json || ended || shown.as_ref() != Some(&now) {
                    show(job, options)?;
                    shown = Some(now);
                }
                if ended && let Some(only) = &mut only {
                    only.remove(&job.id);
                    if job.state != State::Succeeded && worst != State::Failed {
                        worst = match job.state {
                            State::Partial => State::Partial,
                            _ => State::Failed,
                        };
                    }
                    if only.is_empty() {
                        return Ok(code(worst));
                    }
                }
            }
            // Too many to read.
            Push::Log {
                level: Level::Detail,
                ..
            } if !options.json => {}
            Push::Log { job, message, .. } if concerns(&only, *job) && !options.json => {
                eprintln!("job {job}: {}", clean(message));
            }
            Push::Log { job, .. } if concerns(&only, *job) => output::json(&push)?,
            Push::Overdue { message, .. } if only.is_none() && !options.json => {
                eprintln!("{}", clean(message));
            }
            Push::Stopping if !options.json => eprintln!("The daemon is stopping"),
            _ => {}
        }
    }
}

fn concerns(only: &Option<BTreeSet<u64>>, id: u64) -> bool {
    only.as_ref().is_none_or(|only| only.contains(&id))
}
