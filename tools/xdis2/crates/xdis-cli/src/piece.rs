//! `xdis2 job piece JOB CHUNK` (hidden, for tests; backlog.md G27.1): one chunk of a ledger job
//! encoded on this host, from its piece or from the whole source. The ledger is only read: the
//! chunk goes to the scratch folder, not into the job.

use std::path::PathBuf;

use anyhow::{Context, Result, bail};
use clap::Args;
use x_term::exit;
use xdis_agent::{Agent, CancelToken, Manifest, TaskError};
use xdis_core::Fingerprint;
use xdis_pipeline::{Layout, ResolvedTools};

use crate::cli::Env;

#[derive(Debug, Args)]
pub(crate) struct PieceArgs {
    pub job: i64,
    pub chunk: u32,
    /// Scratch folder, where the piece and the chunk go
    #[arg(long, value_name = "DIR")]
    pub scratch: PathBuf,
    /// Cut the piece and print its fingerprint, and encode nothing
    #[arg(long, conflicts_with_all = ["whole", "piece"])]
    pub cut_only: bool,
    /// Encode from the whole source, as a host without pieces does
    #[arg(long, conflicts_with = "piece")]
    pub whole: bool,
    /// Encode from this piece, found with this fingerprint (JSON), instead of cutting one
    #[arg(long, value_name = "FILE", requires = "fingerprint")]
    pub piece: Option<PathBuf>,
    #[arg(long, value_name = "FILE", requires = "piece")]
    pub fingerprint: Option<PathBuf>,
}

fn report(e: TaskError) -> Result<i32> {
    match e {
        TaskError::Cancelled => Ok(exit::INTERRUPTED),
        TaskError::Failed { class, message } => {
            eprintln!("xdis2: {class}: {message}");
            Ok(exit::PARTIAL)
        }
    }
}

pub(crate) fn run(env: &Env, args: &PieceArgs) -> Result<i32> {
    let job = env.store()?.job(args.job)?;
    let spec = &job.spec;
    let Some(chunk) = spec.decision.chunks.iter().find(|c| c.index == args.chunk) else {
        bail!("job {} has no chunk {}", job.id, args.chunk);
    };
    let tools = ResolvedTools::resolve(&env.config.tools.overlaid(&spec.tools));
    let agent =
        Agent::new("local", tools, Layout::new(&args.scratch)).context("prepare scratch")?;
    let cancel = CancelToken::new();
    let quiet = |_: &xdis_agent::Progress| {};
    let done = |m: Manifest, more: serde_json::Value| {
        let mut out = serde_json::json!({
            "chunk": chunk.index, "path": m.path, "size": m.size, "xxh3": m.xxh3,
        });
        out.as_object_mut()
            .unwrap()
            .extend(more.as_object().cloned().unwrap_or_default());
        println!("{out}");
        Ok(exit::OK)
    };

    if args.whole {
        let encode = xdis_wire::Task::Encode(chunk.clone());
        let manifest = agent
            .run(job.id, spec, &xdis_wire::Task::Index, &cancel, &quiet)
            .and_then(|_| agent.run(job.id, spec, &encode, &cancel, &quiet));
        return match manifest {
            Ok(Some(m)) => done(m, serde_json::json!({})),
            Ok(None) => bail!("an encode gave no chunk"),
            Err(e) => report(e),
        };
    }
    let (piece, fp) = match (&args.piece, &args.fingerprint) {
        (Some(piece), Some(fp)) => {
            let text = std::fs::read(fp).with_context(|| format!("read {}", fp.display()))?;
            let fp: Fingerprint = serde_json::from_slice(&text).context("a fingerprint")?;
            (piece.clone(), fp)
        }
        _ => match agent.make_piece(job.id, spec, chunk, &cancel) {
            Ok(made) => made,
            Err(e) => return report(e),
        },
    };
    let size = std::fs::metadata(&piece)
        .with_context(|| format!("read {}", piece.display()))?
        .len();
    let about = serde_json::json!({"piece": piece, "piece_size": size, "fingerprint": fp});
    if args.cut_only {
        println!("{about}");
        return Ok(exit::OK);
    }
    match agent.encode_piece(job.id, spec, &piece, &fp, &cancel, &quiet) {
        Ok(m) => done(m, about),
        Err(e) => report(e),
    }
}
