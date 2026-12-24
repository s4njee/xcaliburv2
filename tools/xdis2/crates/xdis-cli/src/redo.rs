//! `xdis2 redo`: a part of published files made again, without encoding (backlog.md G20.2).

use std::collections::BTreeMap;
use std::path::PathBuf;

use anyhow::{Context, Result, ensure};
use x_term::exit;
use xdis_core::{JobState, Reuse, SubAction};
use xdis_pipeline::{Planned, ResolvedTools};
use xdis_store::JobRow;

use crate::cli::{Env, TitleArgs};
use crate::queue::AddArgs;
use crate::title::{Earlier, old_file, submit_title};

#[derive(Debug, clap::Subcommand)]
pub(crate) enum Command {
    /// Read the picture subtitles of published files again and replace only those tracks. The
    /// picture and the sound are copied from the published file
    Subtitles(Args),
}

#[derive(Debug, clap::Args)]
pub(crate) struct Args {
    /// Titles or job numbers
    #[arg(required = true, value_name = "TITLE|JOB")]
    only: Vec<String>,
    /// The folder for the old files, instead of the trash
    #[arg(long, value_name = "DIR")]
    keep_old: Option<PathBuf>,
    /// Only record the jobs, without xq; `xdis2 job run` starts them
    #[arg(long)]
    no_xq: bool,
    /// One JSON object per file
    #[arg(long)]
    json: bool,
}

pub(crate) fn run(env: &Env, command: Command) -> Result<i32> {
    let Command::Subtitles(args) = command;
    let mut store = env.store()?;
    let published: Vec<_> = store
        .jobs(None)?
        .into_iter()
        .filter(|job| job.state == JobState::Published)
        .collect();
    let jobs = crate::verify::select(published, &args.only)?;
    let (jobs, without): (Vec<_>, Vec<_>) = jobs.into_iter().partition(was_read);
    if !without.is_empty() {
        eprintln!(
            "xdis2: left alone, as none of their subtitles were read from pictures: {}",
            without.len()
        );
    }
    if jobs.is_empty() {
        return Ok(exit::OK);
    }
    let version = ResolvedTools::resolve(&env.config.tools)
        .ffmpeg_version()
        .context("run ffmpeg -version")?;
    let keep = args
        .keep_old
        .as_deref()
        .map(std::path::absolute)
        .transpose()?;
    // By title and queue, in the order of the ledger.
    let mut groups: BTreeMap<(String, String), (Vec<Planned>, Vec<Earlier>)> = BTreeMap::new();
    for job in jobs {
        let source = &job.spec.source;
        let now = std::fs::metadata(source)
            .map(|meta| xdis_pipeline::probe::source_id(&meta))
            .with_context(|| format!("the source of job {}: {}", job.id, source.display()))?;
        ensure!(
            (now.size, now.mtime_ns) == (job.spec.source_id.size, job.spec.source_id.mtime_ns),
            "the source of job {} has changed: {}",
            job.id,
            source.display()
        );
        let old = match old_file(&store, &job, keep.as_deref())? {
            Ok(old) => old,
            Err(why) => {
                eprintln!("xdis2: {why}; nothing was added");
                return Ok(exit::REFUSED);
            }
        };
        let mut spec = job.spec.clone();
        // A disk that was mounted again has other numbers.
        spec.source_id = now;
        spec.reuse = Some(Reuse {
            file: spec.output.clone(),
            audio: true,
            same_text: true,
        });
        // Nothing is encoded, so the tools that are here now will do.
        spec.ffmpeg_version.clone_from(&version);
        let (planned, earlier) = groups.entry((job.title, job.queue)).or_default();
        planned.push(Planned {
            spec,
            // The old job has this one until its file is replaced.
            identity: xdis_store::redo_identity(&job.identity, job.id),
            note: None,
            video_key: job.video_key,
        });
        earlier.push(Earlier::Replaced(old));
    }
    for ((name, queue), (planned, earlier)) in groups {
        store.ensure_queue(&queue, &env.config.queue(&queue))?;
        let options = AddArgs::plain(TitleArgs {
            inputs: Vec::new(),
            output: None,
            profile: None,
            name: None,
            queue,
            json: args.json,
        });
        submit_title(
            env,
            &options.title,
            (!args.no_xq).then_some(&options),
            &mut store,
            (&name, None),
            &planned,
            &earlier,
        )?;
    }
    Ok(exit::OK)
}

fn was_read(job: &JobRow) -> bool {
    let tracks = &job.spec.decision.subtitles;
    tracks
        .iter()
        .any(|track| matches!(track.action, SubAction::Ocr { .. }))
}
