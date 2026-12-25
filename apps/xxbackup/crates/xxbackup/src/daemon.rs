//! `xxbackup daemon`: the backup service, over its socket (DMN-2).

use crate::cli::{DaemonCommand, Options};
use crate::output::{self, clean, size};
use serde_json::{Value, json};
use std::io::{self, Write};
use std::path::{Path, PathBuf, absolute};
use std::process::ExitCode;
use xb_core::job::{Error, ErrorKind, JobPath, Result};
use xb_proto::{Call, Client, FailureKind, Job, Push, Repository, State, Status};

fn failed(error: xb_proto::Error) -> Error {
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

fn connect(system: bool) -> Result<Client> {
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
                println!("{} since {}", clean(&status.server), clean(&status.since));
                println!(
                    "{} repositories, {} jobs running",
                    status.repositories, status.running
                );
            }
        }
        DaemonCommand::Repositories => {
            let all: Vec<Repository> = client.call(Call::Repositories).map_err(failed)?;
            if options.json {
                output::json(&all)?;
            } else {
                for one in all {
                    println!("{}  {}", one.name, clean(&one.url));
                }
            }
        }
        DaemonCommand::Jobs => {
            let jobs: Vec<Job> = client.call(Call::Jobs).map_err(failed)?;
            if options.json {
                output::json(&jobs)?;
            } else {
                for job in &jobs {
                    println!("{}", line(job));
                }
            }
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
                return follow(client, Some(job.id), options);
            }
            if options.json {
                output::json(&job)?;
            } else {
                println!("Started job {}", job.id);
            }
        }
        DaemonCommand::Watch { job } => {
            let jobs: Vec<Job> = client.call(Call::Subscribe).map_err(failed)?;
            if let Some(id) = job {
                let found = jobs.iter().find(|job| job.id == *id).ok_or_else(|| {
                    Error::invalid_request(format!("the daemon knows no job {id}"))
                })?;
                if found.state != State::Running {
                    show(found, options)?;
                    return Ok(code(found.state));
                }
            }
            return follow(client, *job, options);
        }
        DaemonCommand::Add { .. } | DaemonCommand::Remove { .. } | DaemonCommand::Cancel { .. } => {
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
    Ok(Repository {
        name: name.to_owned(),
        url: text(url)?,
        password_file: file(&options.password_file)?,
        password_command: command.map(text).transpose()?,
        identity: file(&options.identity)?,
        cache_dir: file(&options.cache_dir)?,
        limit_upload: options.limit_upload,
    })
}

fn is_address(url: &Path) -> bool {
    url.to_str().is_some_and(|url| url.contains("://"))
}

fn code(state: State) -> ExitCode {
    match state {
        State::Running | State::Succeeded => ExitCode::SUCCESS,
        State::Partial => ExitCode::from(3),
        _ => ExitCode::FAILURE,
    }
}

fn state(state: State) -> &'static str {
    match state {
        State::Running => "running",
        State::Succeeded => "succeeded",
        State::Partial => "ended, some entries failed",
        State::Failed => "failed",
        State::Cancelled => "cancelled",
        State::Unknown => "unknown",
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

/// Until this job ends, or the daemon does.
fn follow(mut client: Client, only: Option<u64>, options: &Options) -> Result<ExitCode> {
    let concerns = |id| only.is_none_or(|only| only == id);
    let mut shown = None;
    loop {
        let push = client.push().map_err(failed)?;
        match &push {
            Push::Job(job) if concerns(job.id) => {
                let ended = job.state != State::Running;
                let now = (job.id, job.progress.phase.clone());
                if options.json || ended || shown.as_ref() != Some(&now) {
                    show(job, options)?;
                    shown = Some(now);
                }
                if ended && only.is_some() {
                    return Ok(code(job.state));
                }
            }
            Push::Log { job, message, .. } if concerns(*job) && !options.json => {
                eprintln!("job {job}: {}", clean(message));
            }
            Push::Log { job, .. } if concerns(*job) => output::json(&push)?,
            Push::Stopping if !options.json => eprintln!("The daemon is stopping"),
            _ => {}
        }
    }
}
