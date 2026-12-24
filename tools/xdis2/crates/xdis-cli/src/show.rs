//! `xdis2 job list` and `xdis2 job show`.

use anyhow::Result;
use x_term::exit;
use xdis_core::{TaskKind, TaskState};

use crate::cli::Env;

pub(crate) fn list(env: &Env, json: bool) -> Result<i32> {
    let store = env.store()?;
    let jobs = store.jobs(None)?;
    if json {
        for j in &jobs {
            println!(
                "{}",
                serde_json::json!({"id": j.id, "title": j.title, "queue": j.queue, "state": j.state,
                    "source": j.spec.source, "output": j.spec.output, "error": j.error})
            );
        }
        return Ok(exit::OK);
    }
    if jobs.is_empty() {
        eprintln!("xdis2: no jobs");
        return Ok(exit::OK);
    }
    println!(
        "{:>5}  {:<10} {:<10} {:<24} OUTPUT",
        "ID", "STATE", "QUEUE", "TITLE"
    );
    for j in &jobs {
        let title: String = j.title.chars().take(24).collect();
        let out = j
            .spec
            .output
            .file_name()
            .map(|f| f.to_string_lossy().into_owned())
            .unwrap_or_default();
        println!(
            "{:>5}  {:<10} {:<10} {:<24} {out}",
            j.id, j.state, j.queue, title
        );
    }
    Ok(exit::OK)
}

pub(crate) fn show(env: &Env, id: i64, json: bool) -> Result<i32> {
    let store = env.store()?;
    let job = match store.job(id) {
        Ok(j) => j,
        Err(xdis_store::Error::NotFound(..)) => {
            eprintln!("xdis2: no job {id}");
            return Ok(exit::NO_INPUT);
        }
        Err(e) => return Err(e.into()),
    };
    let tasks = store.tasks(id)?;
    let tracks = crate::doubts::tracks(&store, &env.database()?, &job)?;
    let doubtful: usize = tracks.iter().map(crate::doubts::Track::open).sum();
    if json {
        let tasks: Vec<_> = tasks
            .iter()
            .map(|t| {
                serde_json::json!({"id": t.id, "kind": t.kind, "ordinal": t.ordinal, "state": t.state, "host": t.host,
                    "attempts": t.attempts, "error": t.failure.as_ref().map(|f| &f.1)})
            })
            .collect();
        println!(
            "{}",
            serde_json::json!({"id": job.id, "title": job.title, "queue": job.queue, "state": job.state,
                "error": job.error, "identity": job.identity, "spec": job.spec, "tasks": tasks,
                "published_size": job.published_size,
                "doubtful_lines": (!tracks.is_empty()).then_some(doubtful)})
        );
        return Ok(exit::OK);
    }
    let s = &job.spec;
    println!("job {}  {}", job.id, job.state);
    println!("title       {}  (queue {})", job.title, job.queue);
    println!("source      {}", s.source.display());
    println!("output      {}", s.output.display());
    println!(
        "makes       {}",
        crate::title::describe(&xdis_pipeline::Planned {
            spec: s.clone(),
            identity: job.identity.clone(),
            note: None,
            video_key: job.video_key.clone()
        })
    );
    let v = &s.settings.video;
    println!(
        "video       SVT-AV1 CRF {} preset {} lp {}, {} frames at {}",
        v.crf, v.preset, v.lp, s.decision.frames, s.decision.rate
    );
    println!("ffmpeg      {}", s.ffmpeg_version);
    if let Some(e) = &job.error {
        println!("error       {e}");
    }
    for kind in TaskKind::ALL {
        let of: Vec<_> = tasks.iter().filter(|t| t.kind == *kind).collect();
        if of.is_empty() {
            continue;
        }
        let mut by_state = std::collections::BTreeMap::new();
        for t in &of {
            *by_state.entry(t.state.as_str()).or_insert(0) += 1;
        }
        let states: Vec<String> = by_state.iter().map(|(s, n)| format!("{n} {s}")).collect();
        println!("{:<11} {}", kind.as_str(), states.join(", "));
        for t in of
            .iter()
            .filter(|t| t.state == TaskState::Failed || t.failure.is_some())
        {
            if let Some((class, msg)) = &t.failure {
                let first = msg.lines().next().unwrap_or("");
                println!(
                    "            {} {}: {class} after {} attempt(s): {first}",
                    kind, t.ordinal, t.attempts
                );
            }
        }
    }
    if !tracks.is_empty() {
        let all: usize = tracks.iter().map(|track| track.reading.cues.len()).sum();
        println!("doubtful    {doubtful} of {all} subtitle lines (xdis2 job doubts {id})");
    }
    if let Some(size) = job.published_size {
        println!("published   {size} bytes");
    }
    Ok(exit::OK)
}
