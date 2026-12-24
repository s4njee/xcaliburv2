use std::io::{self, BufReader};
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result};
use clap::Args;
use xdis_agent::{Agent, service};
use xdis_pipeline::{Layout, ResolvedTools, files};
use xdis_wire::{AgentFacts, Lease};

use crate::cli::Env;

#[derive(Debug, Args)]
pub(crate) struct AgentArgs {
    /// Speak the versioned agent protocol on stdin and stdout
    #[arg(long, required = true)]
    stdio: bool,
    /// Scratch directory [default: [fleet] coordinator_scratch, else ~/.cache/xcalibur/xdis2]
    #[arg(long, value_name = "DIR")]
    scratch: Option<PathBuf>,
    /// Host name used by the fleet [default: this machine's hostname]
    #[arg(long)]
    host: Option<String>,
    /// Installed bundle to use for this agent session
    #[arg(long, value_name = "DIR")]
    runtime_dir: Option<PathBuf>,
}

#[derive(Debug, Args)]
pub(crate) struct WorkerArgs {
    #[arg(long)]
    scratch: PathBuf,
    #[arg(long)]
    host: String,
    #[arg(long)]
    runtime_dir: Option<PathBuf>,
    job: i64,
    task: i64,
    epoch: i64,
}

pub(crate) fn serve(env: &Env, args: AgentArgs) -> Result<i32> {
    let scratch = args
        .scratch
        .or_else(|| env.config.fleet.coordinator_scratch.clone())
        .or_else(|| env.cache())
        .context("no agent scratch directory; pass --scratch")?;
    let scratch = std::path::absolute(if let Ok(tail) = scratch.strip_prefix("~") {
        PathBuf::from(std::env::var_os("HOME").context("no home for agent scratch")?).join(tail)
    } else {
        scratch
    })?;
    let host = args
        .host
        .or_else(xdis_agent::host_name)
        .unwrap_or_else(|| "local".into());
    let executable = std::env::current_exe()?;
    let tools = match args.runtime_dir {
        Some(path) => {
            let path = path
                .to_str()
                .map(xdis_pipeline::tools::expand)
                .unwrap_or(path);
            ResolvedTools::with_runtime(&env.config.tools, Some(path))
        }
        None => ResolvedTools::resolve(&env.config.tools),
    };
    let agent = Agent::new(&host, tools, Layout::new(&scratch))?;
    let fingerprint = agent
        .tools
        .runtime
        .as_deref()
        .map(crate::runtime::fingerprint)
        .transpose()?;
    let ffmpeg_version = agent.tools.ffmpeg_version().ok();
    let tools = [
        ("ffmpeg", &agent.tools.ffmpeg),
        ("ffprobe", &agent.tools.ffprobe),
        ("vspipe", &agent.tools.vspipe),
        ("ocr_python", &agent.tools.ocr_python),
    ]
    .into_iter()
    .filter(|(_, path)| installed(path))
    .map(|(name, _)| name.into())
    .collect();
    let facts = AgentFacts {
        host: host.clone(),
        build: format!(
            "{}+{}",
            env!("CARGO_PKG_VERSION"),
            files::hash_file(&executable)
                .context("fingerprint the agent binary")?
                .1
        ),
        target: format!("{}-{}", std::env::consts::ARCH, std::env::consts::OS),
        runtime_fingerprint: fingerprint,
        ffmpeg_version,
        tools,
        scratch_root: agent.layout.root.clone(),
        cache_eviction: true,
        batch_push: true,
        sensors: true,
        remote_mux: true,
        peer_copies: true,
        pieces: true,
        live_limits: true,
        cpu_share: xdis_agent::quota::possible(),
        cleans: true,
        time_zone: x_time::now().time_zone().iana_name().map(str::to_owned),
        core_kinds: x_hosts::cpus::allowed()
            .ok()
            .and_then(|allowed| x_hosts::cpus::fast_cpus(&allowed))
            .is_some(),
    };
    service::serve(
        &agent,
        facts,
        BufReader::new(io::stdin()),
        io::stdout().lock(),
        |lease| {
            let mut worker = Command::new(&executable);
            worker
                .arg("--config")
                .arg(&env.config_path)
                .arg("agent-worker")
                .arg("--scratch")
                .arg(&scratch)
                .arg("--host")
                .arg(&host);
            if let Some(runtime) = &agent.tools.runtime {
                worker.arg("--runtime-dir").arg(runtime);
            }
            worker.args([lease.job, lease.task, lease.epoch].map(|n| n.to_string()));
            worker
        },
    )?;
    Ok(0)
}

pub(crate) fn worker(env: &Env, args: WorkerArgs) -> Result<i32> {
    let tools = ResolvedTools::with_runtime(&env.config.tools, args.runtime_dir);
    let agent = Agent::new(&args.host, tools, Layout::new(&args.scratch))?;
    service::worker(
        agent,
        Lease {
            job: args.job,
            task: args.task,
            epoch: args.epoch,
        },
    )?;
    Ok(0)
}

fn installed(path: &Path) -> bool {
    if path.components().count() > 1 {
        return path.is_file();
    }
    std::env::var_os("PATH")
        .iter()
        .flat_map(std::env::split_paths)
        .any(|dir| dir.join(path).is_file())
}
