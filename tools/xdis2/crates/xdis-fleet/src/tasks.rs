//! Translate a frozen job spec into ledger tasks and agent requests.

use xdis_core::{Spec, TaskKind};
use xdis_pipeline::commands::has_audio_task;
use xdis_pipeline::{Layout, readings};
use xdis_store::{NewTask, Store, TaskRow};
use xdis_wire::Task;

/// The job's tasks, in the ledger's terms and the agent's.
pub fn task_list(spec: &Spec) -> Vec<(NewTask, Task)> {
    let mut out = vec![(
        NewTask {
            kind: TaskKind::Index,
            ordinal: 0,
            start_frame: None,
            frames: None,
        },
        Task::Index,
    )];
    if has_audio_task(spec) {
        out.push((
            NewTask {
                kind: TaskKind::Audio,
                ordinal: 0,
                start_frame: None,
                frames: None,
            },
            Task::Audio,
        ));
    }
    for t in &spec.decision.subtitles {
        if matches!(t.action, xdis_core::SubAction::Ocr { .. }) {
            out.push((
                NewTask {
                    kind: TaskKind::Subs,
                    ordinal: t.ordinal,
                    start_frame: None,
                    frames: None,
                },
                Task::Subs(t.clone()),
            ));
        }
    }
    for c in spec.decision.chunks.iter().filter(|_| spec.reuse.is_none()) {
        out.push((
            NewTask {
                kind: TaskKind::Encode,
                ordinal: c.index,
                start_frame: Some(c.start),
                frames: Some(c.count),
            },
            Task::Encode(c.clone()),
        ));
    }
    out.push((
        NewTask {
            kind: TaskKind::Mux,
            ordinal: 0,
            start_frame: None,
            frames: None,
        },
        Task::Mux,
    ));
    out
}

pub fn task_for(spec: &Spec, row: &TaskRow) -> Option<Task> {
    Some(match row.kind {
        TaskKind::Index => Task::Index,
        TaskKind::Audio => Task::Audio,
        TaskKind::Mux => Task::Mux,
        TaskKind::Encode => Task::Encode(
            spec.decision
                .chunks
                .iter()
                .find(|c| c.index == row.ordinal)?
                .clone(),
        ),
        TaskKind::Subs => Task::Subs(
            spec.decision
                .subtitles
                .iter()
                .find(|t| t.ordinal == row.ordinal)?
                .clone(),
        ),
    })
}

/// The job's spec for a task that reads subtitles, with the lines that the user has put right.
pub fn with_corrections(store: &Store, spec: &Spec) -> xdis_store::Result<Spec> {
    let mut spec = spec.clone();
    let mut tracks = std::mem::take(&mut spec.decision.subtitles);
    for track in &mut tracks {
        track.corrections = store.corrections(&spec, track.ordinal)?;
    }
    spec.decision.subtitles = tracks;
    Ok(spec)
}

/// Keeps what the readers said about a track beside the ledger. It is only for the reports, so a
/// job goes on without it.
pub fn keep_reading(store: &Store, layout: &Layout, job: i64, spec: &Spec, track: u32) {
    let made = layout.reading(job, track);
    if let Some(ledger) = store.place()
        && let Err(error) = readings::keep(&made, ledger, spec, track)
    {
        eprintln!("xdis2: the doubtful lines of job {job} were not kept: {error}");
    }
}
