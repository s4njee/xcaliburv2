//! The CLI consumes the same job stream as the daemon. Only fake-job has a worker so far.

mod cli;

use clap::FromArgMatches;
use cli::{Options, Outcome};
use std::{
    io::{self, Write},
    path::PathBuf,
    process::ExitCode,
};
use xb_core::job::{
    self, EntryOutcome, Error, ErrorKind, Event, JobHandle, Phase, Request, Status, Warning,
};
#[cfg(feature = "fuse")]
use xb_fuse as _;

fn main() -> ExitCode {
    let matches = match cli::command().try_get_matches() {
        Ok(matches) => matches,
        Err(error) => {
            let code = if error.use_stderr() {
                ExitCode::FAILURE
            } else {
                ExitCode::SUCCESS
            };
            return if error.print().is_ok() {
                code
            } else {
                ExitCode::FAILURE
            };
        }
    };
    let options = Options::from_arg_matches(&matches).expect("clap validated global arguments");
    // clap checks conflicts per command before propagating global options.
    if options.password_file.is_some() && options.password_command.is_some() {
        return failure(
            options.json,
            "invalid_request",
            "Choose either --password-file or --password-command",
        );
    }
    let (name, args) = matches.subcommand().expect("a subcommand is required");
    if name != "fake-job" {
        return failure(
            options.json,
            "not_implemented",
            &format!("xxbackup {name} is not yet implemented"),
        );
    }
    let path = args
        .get_one::<PathBuf>("PATH")
        .expect("default entry")
        .clone();
    let outcome = *args.get_one::<Outcome>("outcome").expect("default outcome");
    let job = match fake_job(
        options.repo.clone().unwrap_or_else(|| "example".into()),
        path,
        outcome,
    ) {
        Ok(job) => job,
        Err(error) => return failure(options.json, error.kind().code(), &error.to_string()),
    };
    match report(job, &options, &mut io::stdout().lock()) {
        Ok(code) => code,
        Err(error) => failure(options.json, "output", &error.to_string()),
    }
}

fn failure(json: bool, code: &str, message: &str) -> ExitCode {
    if json {
        eprintln!("{}", serde_json::json!({"error": code, "message": message}));
    } else {
        eprintln!("{message}");
    }
    ExitCode::FAILURE
}

fn report(job: JobHandle, options: &Options, out: &mut impl Write) -> io::Result<ExitCode> {
    while let Some(event) = job.events().recv() {
        if let Err(error) = write_event(out, &event, options) {
            job.cancel();
            job.wait();
            return Err(error);
        }
        // No interactive decisions until a command has an answer policy.
        if matches!(event, Event::Question(_)) {
            job.cancel();
        }
    }
    let result = job.wait();
    Ok(match result.status {
        Status::Succeeded => ExitCode::SUCCESS,
        Status::Partial => ExitCode::from(3),
        Status::Failed | Status::Cancelled => match result.error {
            Some(error) => failure(options.json, error.code(), &error.message),
            None => failure(options.json, "failed", "Job stopped without a result"),
        },
    })
}

fn write_event(out: &mut impl Write, event: &Event, options: &Options) -> io::Result<()> {
    if options.json {
        serde_json::to_writer(&mut *out, event)?;
        writeln!(out)?;
        return out.flush();
    }
    match event {
        Event::Warning(warning) => eprintln!("warning: {}", warning.message),
        _ if options.quiet => {}
        Event::Phase(phase) if options.verbose > 0 => writeln!(out, "{phase:?}")?,
        Event::EntryStarted { path, .. } if options.verbose > 1 => {
            writeln!(out, "Processing {:?}", path.0)?;
        }
        Event::Finished(summary) => {
            let noun = if summary.entries == 1 {
                "entry"
            } else {
                "entries"
            };
            writeln!(
                out,
                "{} {noun} processed, {} bytes in, {} bytes out",
                summary.entries, summary.input, summary.output
            )?;
        }
        _ => {}
    }
    Ok(())
}

/// Exercise FD-2's validation, worker, events and result accounting without I/O.
fn fake_job(repo: PathBuf, path: PathBuf, outcome: Outcome) -> job::Result<JobHandle> {
    let request = Request::Backup {
        repo: repo.into(),
        sources: vec![path.into()],
        dry_run: true,
    };
    job::start(request, move |request, ctx| {
        let Request::Backup { sources, .. } = request else {
            unreachable!()
        };
        ctx.emit(Event::Phase(Phase::Scanning))?;
        if matches!(outcome, Outcome::Failed) {
            return Err(Error::new(ErrorKind::Other, "Simulated job failure"));
        }
        if matches!(outcome, Outcome::Cancelled) {
            return Err(Error::new(ErrorKind::Cancelled, "Simulated cancellation"));
        }
        let partial = matches!(outcome, Outcome::Partial);
        ctx.emit(Event::Scan {
            files: if partial { 2 } else { 1 },
            bytes: 100,
        })?;
        ctx.emit(Event::EntryStarted {
            id: 1,
            path: sources[0].clone(),
            size: Some(100),
        })?;
        ctx.emit(Event::Bytes {
            input: 100,
            output: 40,
        })?;
        ctx.emit(Event::EntryFinished {
            id: 1,
            outcome: EntryOutcome::Done,
            entries_done: 1,
        })?;
        if partial {
            let path = job::JobPath::from("unreadable.txt");
            ctx.emit(Event::EntryStarted {
                id: 2,
                path: path.clone(),
                size: None,
            })?;
            ctx.emit(Event::Warning(Warning {
                path: Some(path),
                message: "Simulated read failure".into(),
            }))?;
            ctx.emit(Event::EntryFinished {
                id: 2,
                outcome: EntryOutcome::Failed,
                entries_done: 2,
            })?;
        }
        Ok(())
    })
}
