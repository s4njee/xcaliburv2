//! A job that touches nothing, to test the event stream and the exit codes.

use crate::cli::Outcome;
use std::path::PathBuf;
use xb_core::job::{
    self, EntryOutcome, Error, ErrorKind, Event, JobHandle, Phase, Request, Warning,
};

/// Exercise FD-2's validation, worker, events and result accounting without I/O.
pub fn fake_job(repo: PathBuf, path: PathBuf, outcome: Outcome) -> job::Result<JobHandle> {
    let request = Request::Backup {
        repo: repo.into(),
        sources: vec![path.into()],
        dry_run: true,
        options: Box::default(),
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
