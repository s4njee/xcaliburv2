//! The `xdis` command line (plan.md E10.3): `run comics-avif`, `runs`, `status`, `view`, `doctor`
//! and `clean`; and for video sources, `probe`, `scenes`, `plan --explain` and `split`
//! (backlog-ffmpeg.md F1 and F2).

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{bail, Context};
use clap::{ArgGroup, Args, Parser, Subcommand};
use xdis_ledger::{format_utc_ms, Ledger, RunRecord, RunSpec, RunState, RunSummary, UnitState};

use crate::comics;
use crate::config::{Config, ConfigError, Slots, WorkerKind};
use crate::guard;
use crate::paths::{is_archive, nested, resolve_target};

/// Exit codes from plan.md E7.1.
pub mod exit {
    pub const OK: u8 = 0;
    pub const FAILED: u8 = 1;
    pub const USAGE: u8 = 2;
    /// Every worker was excluded because its fingerprint differs (E8.4).
    pub const NO_WORKERS: u8 = 3;
    /// Ctrl-C stopped the run; rerunning resumes it. The suite's code (`x_term::exit`).
    pub const INTERRUPTED: u8 = x_term::exit::INTERRUPTED as u8;
}

/// A mistake on the command line or in a job file: exit 2.
#[derive(Debug, thiserror::Error)]
#[error("{0}")]
struct UsageError(String);

#[derive(Debug, Parser)]
#[command(
    name = "xdis",
    version,
    about = "Distributed, resumable batch runs over several machines"
)]
pub struct Cli {
    /// Config file (also XDIS_CONFIG) [default: ~/.config/xcalibur/xdis.toml, or ~/.config/xdis/xdis.toml while only that exists, or built-in local-only settings]
    #[arg(long, global = true, env = "XCAL_XDIS_CONFIG", value_name = "FILE")]
    config: Option<PathBuf>,
    /// Ledger database (also XDIS_DB) [default: ~/.local/state/xcalibur/xdis/xdis.db, or ~/.local/state/xdis/xdis.db while only that exists]
    #[arg(long, global = true, env = "XCAL_XDIS_DB", value_name = "FILE")]
    db: Option<PathBuf>,
    /// Debug detail in the run log (logs/RUN.log beside the ledger)
    #[arg(short, long, global = true)]
    verbose: bool,
    /// Print how to use xdis, written for a language model
    // `main` answers this one before the command line is read.
    #[arg(long, exclusive = true)]
    help_llm: bool,
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Start a run, or resume the unfinished run with the same input, output and options
    Run(RunArgs),
    /// List recorded runs, newest first
    Runs {
        /// Print them as one JSON document
        #[arg(long)]
        json: bool,
    },
    /// Show a run's progress from the ledger, also while it runs [default: the newest active run]
    Status {
        run: Option<String>,
        /// Print it as one JSON document, or null when there is no run
        #[arg(long)]
        json: bool,
    },
    /// Show the running coordinator's full-screen view, at this terminal's size, from the frame it
    /// writes once a second: on another screen, or from another machine with `ssh -t host xdis view`
    View {
        /// The frame file [default: live.json beside the ledger]
        #[arg(long, value_name = "PATH")]
        file: Option<PathBuf>,
    },
    /// List the files that failed, with their xxh3, kept for processing later (runs skip them)
    Failures {
        /// Only this job's failures, such as comics-avif [default: every job]
        #[arg(long)]
        job: Option<String>,
        /// Tab-separated, one file a line: job, xxh3, size, mtime_ns, failed_at, run, path, error
        #[arg(long)]
        tsv: bool,
        /// Print them as one JSON document
        #[arg(long, conflicts_with = "tsv")]
        json: bool,
    },
    /// Reach every worker: fingerprints, differences, and a push and pull over ssh
    Doctor {
        /// Check only this worker; repeat for several [default: every worker]
        #[arg(long = "worker", value_name = "NAME")]
        workers: Vec<String>,
    },
    /// Remove a finished or abandoned run's staging, and its scratch on ssh workers
    Clean {
        run: String,
        /// Do not ask first
        #[arg(long, short)]
        yes: bool,
        /// Abandon the run first if it is still active (its committed archives stay)
        #[arg(long)]
        abandon: bool,
    },
    /// Probe video sources with ffprobe once, and keep what it finds in the ledger
    Probe(ProbeArgs),
    /// Find the scene cuts of video sources and keep them in the ledger (decodes each one: CPU work)
    Scenes(ScenesArgs),
    /// Show how video sources would be split into chunks for encoding, and why
    Plan(PlanArgs),
    /// Cut one video source into checked segments for chunked encoding, with the chunk layout
    Split(SplitArgs),
    /// Encode an MKV in verified AV1 chunks locally and on optional SSH hosts
    Av1(crate::av1::Options),
    /// Run a video recipe or adjust its live worker targets
    Video(crate::video::Video),
    /// Add video recipes to the default xq queue
    Queue(crate::video::Queue),
    /// Build a verified HLS or DASH rendition ladder across local and SSH workers
    Ladder(crate::av1::ladder::Options),
    /// Show the per-scene quality report for a published AV1 video
    Report {
        /// Encoded video whose .quality.json report should be opened
        #[arg(value_name = "FILE")]
        video: PathBuf,
        /// Print the full report as JSON
        #[arg(long)]
        json: bool,
    },
    /// Run tasks for a coordinator over stdin and stdout (started by xdis itself)
    #[command(hide = true)]
    Worker(WorkerCmd),
}

#[derive(Debug, Args)]
struct WorkerCmd {
    /// Speak the control protocol on stdin and stdout (the only mode)
    #[arg(long, required = true)]
    stdio: bool,
    /// Tasks to run at once [default: the CPU count]
    #[arg(long)]
    slots: Option<u32>,
    /// Scratch root for task files copied to this host
    #[arg(long, value_name = "DIR")]
    scratch: Option<PathBuf>,
    /// This host's xs-rs, reported in the fingerprint
    #[arg(long, value_name = "PATH")]
    xs_rs: Option<PathBuf>,
    /// The run's job, which decides what the fingerprint covers
    #[arg(long, default_value = "comics-avif")]
    job: String,
    /// A tool the job needs, for the fingerprint (exec jobs); repeatable
    #[arg(long = "tool", value_name = "NAME")]
    tools: Vec<String>,
}

#[derive(Debug, Args)]
struct ProbeArgs {
    /// Video files, or directories searched recursively for them
    #[arg(required = true, value_name = "PATH")]
    paths: Vec<PathBuf>,
    /// Probe again even where the ledger has a probe of the unchanged file
    #[arg(long)]
    refresh: bool,
    /// Files probed at once (each read is a whole file, so this is mostly disk bandwidth)
    #[arg(short = 'j', long, default_value_t = 2, value_parser = clap::value_parser!(u16).range(1..=64))]
    jobs: u16,
    /// The ffprobe to run
    #[arg(long, default_value = "ffprobe", value_name = "PATH")]
    ffprobe: PathBuf,
    /// One JSON object a line instead of text
    #[arg(long)]
    json: bool,
}

#[derive(Debug, Args)]
struct PlanArgs {
    /// Print each file's split and the reasons for it (the only mode until chunked jobs run)
    #[arg(long, required = true)]
    explain: bool,
    /// auto, whole, keyframes or scenes (scenes falls back to keyframes until scene detection)
    #[arg(long, default_value = "auto", value_name = "METHOD")]
    method: xdis_media::Requested,
    /// Seconds a chunk aims for; the shortest is a third of it, the longest twice it
    #[arg(long, default_value_t = 30, value_parser = clap::value_parser!(u16).range(5..=120), value_name = "SECS")]
    chunk: u16,
    #[command(flatten)]
    probe: ProbeArgs,
}

#[derive(Debug, Args)]
struct ScenesArgs {
    /// scdet's threshold, 0 to 100: higher finds fewer cuts
    #[arg(long, default_value_t = 10.0)]
    threshold: f64,
    /// Lines to scale each frame to before detecting
    #[arg(long, default_value_t = 360, value_parser = clap::value_parser!(u32).range(64..=2160))]
    height: u32,
    /// The ffmpeg to run
    #[arg(long, default_value = "ffmpeg", value_name = "PATH")]
    ffmpeg: PathBuf,
    #[command(flatten)]
    probe: ProbeArgs,
}

#[derive(Debug, Args)]
struct SplitArgs {
    /// The video file
    source: PathBuf,
    /// Directory for the segments and chunks.json
    #[arg(long, value_name = "DIR")]
    out: PathBuf,
    /// auto, whole, keyframes or scenes (scenes uses the list from xdis scenes)
    #[arg(long, default_value = "auto", value_name = "METHOD")]
    method: xdis_media::Requested,
    /// Seconds a chunk aims for; the shortest is a third of it, the longest twice it
    #[arg(long, default_value_t = 30, value_parser = clap::value_parser!(u16).range(5..=120), value_name = "SECS")]
    chunk: u16,
    /// Print the plan, the layout and the ffmpeg command, and cut nothing
    #[arg(long)]
    dry_run: bool,
    /// The ffmpeg to run
    #[arg(long, default_value = "ffmpeg", value_name = "PATH")]
    ffmpeg: PathBuf,
    /// The ffprobe to run
    #[arg(long, default_value = "ffprobe", value_name = "PATH")]
    ffprobe: PathBuf,
}

#[derive(Debug, Args)]
struct RunArgs {
    /// Status display: auto (full screen on a terminal), always (summary lines even on a pipe),
    /// never, or json (the suite's NDJSON events on stderr, docs/events.md)
    #[arg(long, global = true, value_enum, value_name = "WHEN")]
    progress: Option<crate::events::Progress>,
    #[command(subcommand)]
    job: Job,
}

#[derive(Debug, Subcommand)]
enum Job {
    /// Convert the JPEG and PNG pages of CBZ/ZIP archives to AVIF
    ComicsAvif(ComicsAvifArgs),
    /// Run a command from a job file on every matching file, one task per file (plan.md E9)
    Command(CommandArgs),
}

#[derive(Debug, Args)]
struct CommandArgs {
    /// The job file: match globs, the command, verify, tools (see docs/job.example.toml)
    #[arg(long = "job", value_name = "FILE")]
    job_file: PathBuf,
    #[command(flatten)]
    run: ComicsAvifArgs,
}

#[derive(Debug, Args)]
#[command(group(ArgGroup::new("target").required(true).args(["in_place", "output"])))]
struct ComicsAvifArgs {
    /// A file, or a directory searched recursively
    input: PathBuf,
    /// Replace each file at its own path once its replacement verifies (no backup); a command
    /// whose output has another extension writes beside its input instead
    #[arg(long)]
    in_place: bool,
    /// Write the results under this directory instead
    #[arg(long, value_name = "DIR")]
    output: Option<PathBuf>,
    /// Keep the original when the replacement is not smaller (requires --in-place)
    // `requires = "in_place"` is not enforced for a boolean flag, but exactly one of --in-place and
    // --output is required, so conflicting with --output means the same thing.
    #[arg(long, conflicts_with = "output")]
    smaller_only: bool,
    /// Abandon the unfinished run with these settings and start a new one
    #[arg(long)]
    fresh: bool,
    /// Pages per task (comics-avif)
    #[arg(long, default_value_t = 12, value_parser = clap::value_parser!(u16).range(1..=256))]
    chunk_pages: u16,
    /// Most archives planned and staged at once (fewer are opened when the encoders have enough work)
    #[arg(long, default_value_t = 16, value_parser = clap::value_parser!(u16).range(1..=256))]
    open_units: u16,
    /// Physical cores xdis may use on this machine, its encoders, packing and transfers included
    /// [default: `cores` in [coordinator], or all]
    #[arg(long, value_parser = clap::value_parser!(u16).range(1..=1024))]
    cores: Option<u16>,
    /// Pages encoded at once on this machine [default: the local worker's slots]
    #[arg(short = 'j', long, value_parser = clap::value_parser!(u16).range(1..=1024))]
    jobs: Option<u16>,
    /// Use only this worker from the config; repeat for several [default: every worker]
    #[arg(long = "worker", value_name = "NAME")]
    workers: Vec<String>,
    /// Accept a worker whose fingerprint differs from the baseline, by fingerprint ID; repeatable
    #[arg(long, value_name = "ID")]
    accept_mismatch: Vec<String>,
    /// Exclude this worker, without asking, if its fingerprint differs; repeatable
    #[arg(long, value_name = "NAME")]
    exclude_worker: Vec<String>,
    /// Encode files that failed before again: those this run settled as failed, and those in the
    /// failure record (`xdis failures`), which are otherwise left alone
    #[arg(long)]
    retry_failures: bool,
    /// Start even though czbtoavif seems to be running
    #[arg(long)]
    ignore_czbtoavif: bool,
    /// Seconds a task may run per page before it is cancelled and retried
    #[arg(long, default_value_t = 120, value_name = "SECS")]
    page_timeout: u64,
    /// Seconds the first Ctrl-C waits for tasks in flight before aborting
    #[arg(long, default_value_t = 120, value_name = "SECS")]
    drain_timeout: u64,
}

pub fn main() -> ExitCode {
    if x_term::llm::asked() {
        let page = include_str!("../../../../../docs/llm/xdis.md");
        return ExitCode::from(x_term::llm::print(page) as u8);
    }
    crate::legacy_env();
    let cli = Cli::parse();
    let code = match run(cli) {
        Ok(code) => code,
        Err(e) => {
            let (code, name) =
                if e.downcast_ref::<ConfigError>().is_some() || e.downcast_ref::<UsageError>().is_some() {
                    (exit::USAGE, "usage")
                } else if e.downcast_ref::<comics::NoWorkers>().is_some() {
                    (exit::NO_WORKERS, "no_workers")
                } else {
                    (exit::FAILED, "failed")
                };
            if crate::events::on() {
                crate::events::error(name, &format!("{e:#}"));
            } else {
                eprintln!("xdis: {e:#}");
            }
            code
        }
    };
    crate::events::done(code);
    ExitCode::from(code)
}

/// xdis's setting `name` from the environment: `XCAL_XDIS_<NAME>` (plan.md §5.4), else the older
/// `XDIS_<NAME>`.
pub fn env_var(name: &str) -> Option<std::ffi::OsString> {
    let older = format!("XDIS_{}", name.to_ascii_uppercase());
    x_config::var("xdis", name, &[&older])
}

/// [`env_var`] as text.
pub fn env_string(name: &str) -> Option<String> {
    env_var(name).and_then(|v| v.into_string().ok())
}

fn run(cli: Cli) -> anyhow::Result<u8> {
    let cli = match cli.command {
        Command::Video(args) => return crate::video::video(args),
        Command::Queue(args) => return crate::video::queue(args),
        command => Cli { command, ..cli },
    };
    if let Command::Report { video, json } = &cli.command {
        return crate::av1::report(video, *json);
    }
    if let Command::Worker(w) = &cli.command {
        let slots = w
            .slots
            .unwrap_or_else(|| std::thread::available_parallelism().map_or(1, |n| n.get() as u32));
        return crate::worker::main(crate::worker::WorkerArgs {
            slots: slots.max(1),
            scratch: w.scratch.clone(),
            xs_rs: w.xs_rs.clone(),
            job: w.job.clone(),
            tools: w.tools.clone(),
        });
    }
    let db = match cli.db.or_else(|| env_var("db").map(PathBuf::from)) {
        Some(db) => db,
        None => Ledger::default_path()
            .context("cannot find the ledger: set XDG_STATE_HOME or HOME, or pass --db")?,
    };
    // AV1 receives its SSH destinations explicitly and must not migrate or
    // reinterpret unrelated workers in the suite's configuration.
    if let Command::Av1(args) = &cli.command {
        crate::events::choose(args.progress);
        crate::events::start("xdis", "av1", &[]);
        return crate::av1::run(&mut Ledger::open(&db)?, args);
    }
    if let Command::Ladder(args) = &cli.command {
        crate::events::choose(args.progress);
        crate::events::start("xdis", "ladder", &[]);
        return crate::av1::ladder::run(&mut Ledger::open(&db)?, args);
    }
    if let Command::View { file } = &cli.command {
        return view(&db, file.clone());
    }
    let config = Config::load(cli.config.or_else(|| env_var("config").map(PathBuf::from)).as_deref())?;
    if let Command::Run(run) = &cli.command {
        crate::events::choose(run.progress.unwrap_or_default());
        let job = match run.job {
            Job::ComicsAvif(_) => "comics-avif",
            Job::Command(_) => "command",
        };
        crate::events::start("xdis", "run", &[("kind", job.into())]);
    }
    match cli.command {
        Command::Run(RunArgs {
            job: Job::ComicsAvif(args),
            ..
        }) => comics_avif(&config, &db, args, cli.verbose, crate::job::Job::Comics),
        Command::Run(RunArgs {
            job: Job::Command(args),
            ..
        }) => {
            let exec = crate::job::ExecJob::load(&args.job_file).map_err(|e| UsageError(format!("{e:#}")))?;
            if args.run.smaller_only {
                return Err(UsageError("--smaller-only is for comics-avif only".into()).into());
            }
            let job = crate::job::Job::Exec(std::sync::Arc::new(exec));
            comics_avif(&config, &db, args.run, cli.verbose, job)
        }
        Command::Runs { json } => print(&runs(&db, json)?),
        Command::Failures { job, tsv, json } => print(&failures(&db, job.as_deref(), tsv, json)?),
        Command::Status { run, json } => print(&status(&db, run.as_deref(), json)?),
        Command::Doctor { workers } => doctor(&config, &db, &workers),
        Command::Clean { run, yes, abandon } => clean(&config, &db, &run, yes, abandon),
        Command::Probe(args) => {
            let mut ledger = Ledger::open(&db)?;
            let failed = crate::media::probe_cmd(&mut ledger, &probe_request(&args), args.json)?;
            Ok(if failed > 0 { exit::FAILED } else { exit::OK })
        }
        Command::Plan(args) => {
            let mut ledger = Ledger::open(&db)?;
            let settings = xdis_media::SplitSettings::with_target(args.method, f64::from(args.chunk));
            let failed =
                crate::media::plan_cmd(&mut ledger, &probe_request(&args.probe), &settings, args.probe.json)?;
            Ok(if failed > 0 { exit::FAILED } else { exit::OK })
        }
        Command::Scenes(args) => {
            let mut ledger = Ledger::open(&db)?;
            let opts = xdis_media::SceneOptions {
                ffmpeg: args.ffmpeg.clone(),
                threshold: args.threshold,
                height: args.height,
                threads: 0,
            };
            let failed = crate::media::scenes_cmd(&mut ledger, &probe_request(&args.probe), &opts)?;
            Ok(if failed > 0 { exit::FAILED } else { exit::OK })
        }
        Command::Split(args) => {
            let mut ledger = Ledger::open(&db)?;
            crate::media::split_cmd(
                &mut ledger,
                &crate::media::SplitRequest {
                    source: args.source,
                    out_dir: args.out,
                    settings: xdis_media::SplitSettings::with_target(args.method, f64::from(args.chunk)),
                    ffmpeg: args.ffmpeg,
                    ffprobe: args.ffprobe,
                    dry_run: args.dry_run,
                },
            )?;
            Ok(exit::OK)
        }
        Command::Av1(_) | Command::Ladder(_) | Command::Report { .. } | Command::View { .. } | Command::Worker(_)
        | Command::Video(_) | Command::Queue(_) => {
            unreachable!("handled above")
        }
    }
}

/// The configured workers, or the ones `--worker` names. The local worker's slots are `-j`, its
/// configured count, or the CPU count minus two (at least one); an ssh worker's are its configured
/// count or what it reports.
pub(crate) fn worker_specs(
    config: &Config,
    only: &[String],
    jobs: Option<u16>,
) -> anyhow::Result<Vec<comics::WorkerSpec>> {
    for name in only {
        if !config.workers.iter().any(|w| &w.name == name) {
            let known: Vec<&str> = config.workers.iter().map(|w| w.name.as_str()).collect();
            bail!(
                "no worker named {name:?} in the config (workers: {})",
                known.join(", ")
            );
        }
    }
    let auto = || {
        std::thread::available_parallelism()
            .map_or(1, |n| n.get())
            .saturating_sub(2)
            .max(1)
    };
    let specs: Vec<comics::WorkerSpec> = config
        .workers
        .iter()
        .filter(|w| only.is_empty() || only.contains(&w.name))
        .map(|w| {
            let configured = match w.slots {
                Slots::Fixed(n) => Some(n as usize),
                Slots::Auto => None,
            };
            match &w.kind {
                WorkerKind::Local => comics::WorkerSpec {
                    name: w.name.clone(),
                    slots: Some(jobs.map_or_else(|| configured.unwrap_or_else(auto), usize::from)),
                    kind: comics::WorkerSpecKind::Local,
                },
                WorkerKind::Ssh {
                    host,
                    scratch,
                    xs_rs_path,
                } => comics::WorkerSpec {
                    name: w.name.clone(),
                    slots: configured,
                    kind: comics::WorkerSpecKind::Ssh {
                        host: host.clone(),
                        scratch: scratch.as_str().into(),
                        xs_rs: xs_rs_path.as_str().into(),
                    },
                },
            }
        })
        .collect();
    if specs.is_empty() {
        bail!("the config has no workers");
    }
    Ok(specs)
}

fn comics_avif(
    config: &Config,
    db: &Path,
    args: ComicsAvifArgs,
    verbose: bool,
    job: crate::job::Job,
) -> anyhow::Result<u8> {
    // Before anything starts a thread or a process, so that all of them inherit it.
    let cores = args.cores.map(u32::from).or(config.coordinator.cores);
    if let Some(n) = cores {
        let cpus = crate::cpus::limit_to_cores(n as usize)?;
        let noun = if n == 1 { "core" } else { "cores" };
        eprintln!("xdis: using {n} {noun} here (CPUs {})", crate::cpus::list(&cpus));
    }
    let input = args
        .input
        .canonicalize()
        .with_context(|| format!("open input {}", args.input.display()))?;
    let meta = input
        .metadata()
        .with_context(|| format!("read input {}", input.display()))?;
    let exec = match &job {
        crate::job::Job::Exec(e) => Some(e.clone()),
        _ => None,
    };
    if !(meta.is_dir() || (meta.is_file() && (exec.is_some() || is_archive(&input)))) {
        bail!(
            "input must be a directory or a .cbz/.zip file: {}",
            input.display()
        );
    }
    let extension = match &exec {
        None => Some("cbz".to_string()),
        Some(e) => e.output_extension.clone(),
    };
    let output = args
        .output
        .as_deref()
        .map(|o| resolve_target(o).with_context(|| format!("resolve output {}", o.display())))
        .transpose()?;
    if let Some(out) = &output {
        let input_dir = if meta.is_dir() {
            input.as_path()
        } else {
            input.parent().unwrap_or(&input)
        };
        if meta.is_dir() && nested(input_dir, out) {
            bail!("input and output directories must be separate (neither may contain the other)");
        }
        let target = out.join(input.file_name().unwrap_or_default());
        let target = match &extension {
            Some(ext) => target.with_extension(ext),
            None => target,
        };
        if !meta.is_dir() && target == input {
            bail!("the output would replace the input: {}", input.display());
        }
    }
    let opts = comics::Options {
        job: job.clone(),
        input: input.clone(),
        output: output.clone(),
        smaller_only: args.smaller_only,
        chunk_pages: args.chunk_pages.into(),
        open_units: args.open_units.into(),
        workers: worker_specs(config, &args.workers, args.jobs)?,
        xs_rs: config.coordinator.xs_rs_path.resolve_local(),
        state_dir: db.parent().map_or_else(|| PathBuf::from("."), Path::to_path_buf),
        staging: config
            .coordinator
            .staging
            .as_ref()
            .map(crate::config::HostPath::resolve_local),
        accept_mismatch: args.accept_mismatch.clone(),
        exclude_workers: args.exclude_worker.clone(),
        ignore_czbtoavif: args.ignore_czbtoavif,
        retry_failures: args.retry_failures,
        page_timeout: std::time::Duration::from_secs(args.page_timeout.max(1)),
        drain_timeout: std::time::Duration::from_secs(args.drain_timeout),
        verbose,
    };
    // Before the lock, so that a Ctrl-C from the moment the lock exists is a drain, not a kill.
    let signals = comics::interrupt_signals()?;
    let _lock = guard::lock(opts.root())?;
    if !args.ignore_czbtoavif {
        let pids = guard::czbtoavif_processes(opts.root());
        if !pids.is_empty() {
            bail!(
                "czbtoavif is working on {} (pid {}); wait for it to finish, or pass --ignore-czbtoavif",
                opts.root().display(),
                pids.iter().map(u32::to_string).collect::<Vec<_>>().join(", ")
            );
        }
    }
    let options = match &exec {
        None => serde_json::json!({ "smaller_only": args.smaller_only }),
        Some(e) => serde_json::json!({ "job_file": e.hash }),
    };
    let spec = RunSpec {
        job: job.name().into(),
        input,
        output,
        options,
    };
    let mut ledger = Ledger::open(db)?;
    let opened = ledger.open_run(&spec, args.fresh)?;
    if let Some(old) = &opened.abandoned {
        crate::events::say(format!("Abandoned run {old}. Its committed archives stay as they are."), false);
    }
    if opened.resumed {
        crate::events::say(
            format!("Resuming run {} (started {}).", opened.run.id, format_utc_ms(opened.run.created_at_ms)),
            false,
        );
    } else {
        crate::events::say(format!("Started run {}.", opened.run.id), false);
    }
    crate::events::totals(vec![("run", opened.run.id.clone().into()), ("resumed", opened.resumed.into())]);
    let summary = comics::run(&mut ledger, &opened.run, &opts, signals, std::io::stderr())?;
    crate::events::totals(crate::events::summary_fields(&summary));
    crate::events::say(comics::summary_text(&summary), false);
    if summary.interrupted {
        crate::events::say("Interrupted. Rerun the same command to resume.", false);
        return Ok(exit::INTERRUPTED);
    }
    if summary.failed > 0 {
        crate::events::say(
            format!(
                "Errors are in {}. `xdis failures` lists the failed files with their xxh3; a rerun leaves \
                 them alone, and --retry-failures encodes them again.",
                guard::work_dir(opts.root()).join("runs").join(&opened.run.id).join("errors.log").display()
            ),
            true,
        );
        return Ok(exit::FAILED);
    }
    // Left alone, and named at the start and in the summary; but not everything is done.
    Ok(if summary.failed_before > 0 {
        exit::FAILED
    } else {
        exit::OK
    })
}

/// Prints a whole answer. `xdis runs | head -1` is not an error.
fn print(text: &[u8]) -> anyhow::Result<u8> {
    let mut out = std::io::stdout().lock();
    match out.write_all(text).and_then(|()| out.flush()) {
        Err(e) if e.kind() != std::io::ErrorKind::BrokenPipe => Err(e).context("write the answer"),
        _ => Ok(exit::OK),
    }
}

fn json_line(value: serde_json::Value) -> Vec<u8> {
    format!("{value}\n").into_bytes()
}

fn failures(db: &Path, job: Option<&str>, tsv: bool, json: bool) -> anyhow::Result<Vec<u8>> {
    let failures = if db.exists() {
        Ledger::open_read_only(db)?.failures(job)?
    } else if json {
        Vec::new()
    } else {
        return Ok(format!("No failures recorded ({} does not exist yet).\n", db.display()).into_bytes());
    };
    if json {
        let failures: Vec<_> = failures
            .iter()
            .map(|f| {
                serde_json::json!({
                    "job": f.job, "run": f.run_id, "path": f.path.to_string_lossy(), "error": f.error,
                    "bytes": f.size, "xxh3": f.xxh3, "failed_at_ms": f.failed_at,
                })
            })
            .collect();
        return Ok(json_line(serde_json::json!({ "failures": failures })));
    }
    let mut out = Vec::new();
    write_failures(&mut out, &failures, tsv)?;
    Ok(out)
}

fn write_failures(
    out: &mut impl Write,
    failures: &[xdis_ledger::FailureRecord],
    tsv: bool,
) -> std::io::Result<()> {
    if tsv {
        // Tabs and newlines inside a field would break the format; they become spaces.
        let field = |s: &str| s.replace(['\t', '\n', '\r'], " ");
        for f in failures {
            writeln!(
                out,
                "{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}",
                f.job,
                f.xxh3.as_deref().unwrap_or(""),
                f.size,
                f.mtime_ns,
                format_utc_ms(f.failed_at),
                f.run_id,
                field(&f.path.to_string_lossy()),
                field(f.error.lines().next().unwrap_or(""))
            )?;
        }
        return Ok(());
    }
    if failures.is_empty() {
        return writeln!(out, "No failures recorded.");
    }
    for f in failures {
        writeln!(
            out,
            "{}  {:>10}  {}  {}  {}\n    {}",
            f.xxh3.as_deref().unwrap_or("(not hashed yet)"),
            comics::human_bytes(f.size),
            format_utc_ms(f.failed_at),
            f.job,
            f.path.display(),
            f.error.lines().next().unwrap_or("")
        )?;
    }
    let unhashed = failures.iter().filter(|f| f.xxh3.is_none()).count();
    writeln!(
        out,
        "{} files failed; a run leaves each alone while it is unchanged (--retry-failures encodes them again).",
        failures.len()
    )?;
    if unhashed > 0 {
        writeln!(
            out,
            "{unhashed} are not hashed yet: the next run over their folder hashes them."
        )?;
    }
    Ok(())
}

fn runs(db: &Path, json: bool) -> anyhow::Result<Vec<u8>> {
    let summaries = if db.exists() {
        Ledger::open_read_only(db)?.list_runs()?
    } else if json {
        Vec::new()
    } else {
        return Ok(format!("No runs recorded ({} does not exist yet).\n", db.display()).into_bytes());
    };
    if json {
        let runs: Vec<_> = summaries.iter().map(run_json).collect();
        return Ok(json_line(serde_json::json!({ "runs": runs })));
    }
    if summaries.is_empty() {
        return Ok(format!("No runs recorded in {}.\n", db.display()).into_bytes());
    }
    let mut out = Vec::new();
    write_runs_table(&mut out, &summaries)?;
    Ok(out)
}

fn run_json(s: &RunSummary) -> serde_json::Value {
    let run = &s.run;
    let units: serde_json::Map<String, serde_json::Value> =
        s.units.iter().map(|(state, n)| (state.to_string(), (*n).into())).collect();
    serde_json::json!({
        "id": run.id, "state": run.state.to_string(), "job": run.job, "input": run.input.to_string_lossy(),
        "output": run.output.as_ref().map(|o| o.to_string_lossy()), "running": guard::is_locked(&run_root(run)),
        "units_total": s.total_units(), "units": units, "created_at_ms": run.created_at_ms,
        "updated_at_ms": run.updated_at_ms, "completed_at_ms": run.completed_at_ms,
    })
}

/// The run `id`, or the newest active run, or the newest run.
fn pick_run<'a>(summaries: &'a [RunSummary], id: Option<&str>) -> anyhow::Result<&'a RunSummary> {
    match id {
        Some(id) => summaries
            .iter()
            .find(|s| s.run.id == id)
            .with_context(|| format!("no run {id} in the ledger (see xdis runs)")),
        None => summaries
            .iter()
            .find(|s| s.run.state == RunState::Active)
            .or_else(|| summaries.first())
            .context("no runs recorded"),
    }
}

/// The folder that holds a run's `.xdis/`.
fn probe_request(args: &ProbeArgs) -> crate::media::ProbeRequest {
    crate::media::ProbeRequest {
        paths: args.paths.clone(),
        ffprobe: args.ffprobe.clone(),
        refresh: args.refresh,
        jobs: usize::from(args.jobs),
    }
}

fn run_root(run: &RunRecord) -> PathBuf {
    if run.input.is_dir() || !is_archive(&run.input) {
        run.input.clone()
    } else {
        run.input
            .parent()
            .map_or_else(|| PathBuf::from("/"), Path::to_path_buf)
    }
}

/// Draws the coordinator's published frames until Ctrl-C, or the ssh connection ends. A frame
/// older than [`VIEW_STALE_MS`] means the run stopped: the view says so, and keeps the last frame.
fn view(db: &Path, file: Option<PathBuf>) -> anyhow::Result<u8> {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;
    use std::time::Duration;

    use crate::display::{LiveFrame, Snapshot};

    const VIEW_STALE_MS: i64 = 10_000;
    let path = file.unwrap_or_else(|| {
        db.parent()
            .map_or_else(|| PathBuf::from("."), Path::to_path_buf)
            .join(crate::display::LIVE_FILE)
    });
    let stop = Arc::new(AtomicBool::new(false));
    for sig in [
        signal_hook::consts::SIGINT,
        signal_hook::consts::SIGTERM,
        signal_hook::consts::SIGHUP,
    ] {
        signal_hook::flag::register(sig, Arc::clone(&stop)).context("handle Ctrl-C")?;
    }
    let style = crate::view::Style::detect();
    let mut tui = crate::tui::Tui::new(true);
    let mut err = std::io::stderr();
    let mut last: Option<LiveFrame> = None;
    while !stop.load(Ordering::SeqCst) {
        if let Some(frame) = std::fs::read(&path)
            .ok()
            .and_then(|b| serde_json::from_slice::<LiveFrame>(&b).ok())
        {
            last = Some(frame);
        }
        let (mut snapshot, log) = match &last {
            Some(f) => {
                let mut s = f.snapshot.clone();
                if xdis_ledger::now_ms() - f.at_ms > VIEW_STALE_MS {
                    s.state = "Stopped";
                }
                (s, f.log.clone())
            }
            None => (
                Snapshot {
                    state: "Waiting",
                    ..Snapshot::default()
                },
                vec![format!("Waiting for a run's view: {}", path.display())],
            ),
        };
        snapshot.selected = None;
        for w in &mut snapshot.workers {
            w.selected = false;
        }
        tui.set_log(log);
        let (columns, rows) = crate::display::terminal_size();
        if let Ok(bytes) = tui.draw(&snapshot, columns, rows, style) {
            if err.write_all(&bytes).and_then(|()| err.flush()).is_err() {
                break;
            }
        }
        for _ in 0..5 {
            if stop.load(Ordering::SeqCst) {
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }
    crate::tui::restore_terminal();
    Ok(exit::OK)
}

fn status(db: &Path, id: Option<&str>, json: bool) -> anyhow::Result<Vec<u8>> {
    if !db.exists() {
        return Ok(if json {
            json_line(serde_json::Value::Null)
        } else {
            format!("No runs recorded ({} does not exist yet).\n", db.display()).into_bytes()
        });
    }
    let ledger = Ledger::open_read_only(db)?;
    let summaries = ledger.list_runs()?;
    if json && id.is_none() && summaries.is_empty() {
        return Ok(json_line(serde_json::Value::Null));
    }
    let s = pick_run(&summaries, id)?;
    if json {
        return Ok(json_line(status_json(&ledger, s)?));
    }
    let mut out = Vec::new();
    write_status(&mut out, &ledger, s)?;
    Ok(out)
}

/// [`run_json`] with what each file came to in total, and every failure of this run.
fn status_json(ledger: &Ledger, s: &RunSummary) -> anyhow::Result<serde_json::Value> {
    let mut value = run_json(s);
    let units = ledger.units(&s.run.id)?;
    let committed = |bytes: fn(&xdis_ledger::UnitRecord) -> Option<u64>| -> u64 {
        units.iter().filter(|u| u.state == UnitState::Committed).filter_map(bytes).sum()
    };
    value["bytes_before"] = committed(|u| u.bytes_before).into();
    value["bytes_after"] = committed(|u| u.bytes_after).into();
    value["tasks_done_by_worker"] = serde_json::json!(ledger.done_by_worker(&s.run.id)?);
    value["failures"] = units
        .iter()
        .filter(|u| u.state == UnitState::Failed)
        .map(|u| serde_json::json!({ "path": u.path.to_string_lossy(), "error": u.error }))
        .collect();
    Ok(value)
}

fn write_status(out: &mut impl Write, ledger: &Ledger, s: &RunSummary) -> anyhow::Result<()> {
    let run = &s.run;
    let root = run_root(run);
    let running = guard::is_locked(&root);
    writeln!(
        out,
        "Run {} ({}{}), {}",
        run.id,
        run.state,
        if running { ", running now" } else { "" },
        run.job
    )?;
    writeln!(out, "  input:   {}", run.input.display())?;
    writeln!(
        out,
        "  output:  {}",
        run.output
            .as_ref()
            .map_or_else(|| "(in place)".to_string(), |o| o.display().to_string())
    )?;
    writeln!(
        out,
        "  started: {}   updated: {}",
        format_utc_ms(run.created_at_ms),
        format_utc_ms(run.updated_at_ms)
    )?;
    let states: Vec<String> = s
        .units
        .iter()
        .filter(|(_, n)| **n > 0)
        .map(|(state, n)| format!("{n} {state}"))
        .collect();
    writeln!(out, "Archives: {}: {}", units_cell(s), states.join(", "))?;
    let tasks = ledger.task_counts(&run.id)?;
    if !tasks.is_empty() {
        let states: Vec<String> = tasks.iter().map(|(state, n)| format!("{n} {state}")).collect();
        writeln!(out, "Tasks: {}", states.join(", "))?;
    }
    let units = ledger.units(&run.id)?;
    let (before, after) = units
        .iter()
        .filter(|u| u.state == UnitState::Committed)
        .fold((0, 0), |(b, a), u| {
            (b + u.bytes_before.unwrap_or(0), a + u.bytes_after.unwrap_or(0))
        });
    if before > 0 {
        writeln!(
            out,
            "Converted: {} → {} ({:.1}%)",
            comics::human_bytes(before),
            comics::human_bytes(after),
            after as f64 * 100.0 / before as f64
        )?;
    }
    let done = ledger.done_by_worker(&run.id)?;
    let sessions = ledger.sessions(&run.id)?;
    let mut names: Vec<&str> = sessions.iter().map(|s| s.worker.as_str()).collect();
    names.sort_unstable();
    names.dedup();
    if !names.is_empty() {
        writeln!(out, "Workers:")?;
        let baseline = ledger
            .baseline(&run.id)?
            .and_then(|j| crate::fingerprint::Fingerprint::from_str_json(&j))
            .map(|f| f.id);
        for name in names {
            let mine: Vec<_> = sessions.iter().filter(|s| s.worker == name).collect();
            let last = mine.last().expect("one at least");
            let state = match (&last.ended_at_ms, &last.end_reason) {
                (None, _) if running => "connected".to_string(),
                (None, _) => "no session".to_string(),
                (Some(at), reason) => format!(
                    "last session ended {} ({})",
                    format_utc_ms(*at),
                    reason.as_deref().unwrap_or("?")
                ),
            };
            let fp = match &last.fingerprint_id {
                Some(id) if Some(id) == baseline.as_ref() => format!(", fingerprint {id} (baseline)"),
                Some(id) => match ledger.approval(&run.id, id)? {
                    Some(d) => format!(", fingerprint {id} ({})", d.as_str()),
                    None => format!(", fingerprint {id} (not decided)"),
                },
                None => String::new(),
            };
            writeln!(
                out,
                "  {name}: {} tasks done, {} sessions, {state}{fp}",
                done.get(name).copied().unwrap_or(0),
                mine.len()
            )?;
        }
    }
    let failed: Vec<_> = units.iter().filter(|u| u.state == UnitState::Failed).collect();
    if !failed.is_empty() {
        writeln!(out, "Failed archives:")?;
        for u in failed.iter().take(20) {
            let error = u.error.as_deref().unwrap_or("").lines().next().unwrap_or("");
            writeln!(out, "  {}: {error}", u.path.display())?;
        }
        if failed.len() > 20 {
            writeln!(out, "  … and {} more", failed.len() - 20)?;
        }
        let log = guard::work_dir(&root)
            .join("runs")
            .join(&run.id)
            .join("errors.log");
        if log.exists() {
            writeln!(out, "Errors: {}", log.display())?;
        }
    }
    Ok(())
}

fn doctor(config: &Config, db: &Path, only: &[String]) -> anyhow::Result<u8> {
    let opts = crate::doctor::Options {
        workers: worker_specs(config, only, None)?,
        xs_rs: config.coordinator.xs_rs_path.resolve_local(),
        state_dir: db.parent().map_or_else(|| PathBuf::from("."), Path::to_path_buf),
    };
    let mut out = std::io::stdout().lock();
    let ok = crate::doctor::run(&opts, &mut out)?;
    Ok(if ok { exit::OK } else { exit::FAILED })
}

fn clean(config: &Config, db: &Path, id: &str, yes: bool, abandon: bool) -> anyhow::Result<u8> {
    if !db.exists() {
        bail!("no runs recorded ({} does not exist yet)", db.display());
    }
    let mut ledger = Ledger::open(db)?;
    let run = ledger
        .get_run(id)
        .with_context(|| format!("no run {id} in the ledger (see xdis runs)"))?;
    let root = run_root(&run);
    if guard::is_locked(&root) {
        bail!("an xdis run is working on {} now", root.display());
    }
    if run.state == RunState::Active && !abandon {
        bail!(
            "run {id} is still active: rerun it to finish it, or pass --abandon to give it up (its \
             committed archives stay)"
        );
    }
    let staging = guard::work_dir(&root).join("runs").join(id);
    // Units staged on the configured disk, not beside the inputs.
    let elsewhere = config
        .coordinator
        .staging
        .as_ref()
        .map(|s| s.resolve_local().join(id))
        .filter(|d| d.exists());
    let remote: Vec<_> = config
        .workers
        .iter()
        .filter_map(|w| match &w.kind {
            WorkerKind::Ssh { host, scratch, .. } => {
                Some((w.name.clone(), host.clone(), scratch.as_str().to_string()))
            }
            WorkerKind::Local => None,
        })
        .collect();
    let mut what = vec![if staging.exists() {
        format!("staging {}", staging.display())
    } else {
        format!("staging {} (already gone)", staging.display())
    }];
    if let Some(dir) = &elsewhere {
        what.push(format!("staging {}", dir.display()));
    }
    for (name, host, scratch) in &remote {
        what.push(format!("scratch {scratch}/{id} on {name} ({host})"));
    }
    if run.state == RunState::Active {
        what.insert(0, format!("abandon run {id}"));
    }
    if !yes {
        use std::io::IsTerminal;
        if !std::io::stdin().is_terminal() {
            bail!("pass --yes to clean without a terminal to confirm on");
        }
        eprintln!("This will:");
        for w in &what {
            eprintln!("  {w}");
        }
        eprint!("Go ahead? [y/N] ");
        let mut answer = String::new();
        std::io::stdin().read_line(&mut answer)?;
        if !matches!(answer.trim(), "y" | "Y" | "yes") {
            eprintln!("Nothing removed.");
            return Ok(exit::FAILED);
        }
    }
    if run.state == RunState::Active {
        ledger.set_run_state(id, RunState::Abandoned)?;
        eprintln!("Abandoned run {id}.");
    }
    if let Some(dir) = &elsewhere {
        std::fs::remove_dir_all(dir).with_context(|| format!("remove {}", dir.display()))?;
        eprintln!("Removed {}.", dir.display());
    }
    if staging.exists() {
        std::fs::remove_dir_all(&staging).with_context(|| format!("remove {}", staging.display()))?;
        eprintln!("Removed {}.", staging.display());
    }
    let state_dir = db.parent().map_or_else(|| PathBuf::from("."), Path::to_path_buf);
    let mut code = exit::OK;
    for (name, host, scratch) in remote {
        let ssh = crate::remote::Ssh::new(&state_dir.join("ssh"), &name, &host)?;
        let script = format!(
            "rm -rf {}/{}",
            crate::remote::sh_path(&scratch),
            crate::remote::sh_quote(id)
        );
        match ssh.run(&script, &xdis_jobs::CancelToken::new()) {
            Ok(_) => eprintln!("Removed {scratch}/{id} on {name}."),
            Err(e) => {
                eprintln!("Could not clean {name}: {e}");
                code = exit::FAILED;
            }
        }
        ssh.stop_master();
    }
    Ok(code)
}

fn units_cell(s: &RunSummary) -> String {
    let settled = s.count(UnitState::Committed) + s.count(UnitState::Skipped) + s.count(UnitState::Failed);
    let failed = s.count(UnitState::Failed);
    let mut cell = format!("{settled}/{}", s.total_units());
    if failed > 0 {
        cell.push_str(&format!(" ({failed} failed)"));
    }
    cell
}

fn write_runs_table(out: &mut impl Write, summaries: &[RunSummary]) -> std::io::Result<()> {
    let header = ["RUN", "STATE", "JOB", "UNITS", "CREATED", "INPUT", "OUTPUT"].map(String::from);
    let rows: Vec<[String; 7]> = summaries
        .iter()
        .map(|s| {
            [
                s.run.id.clone(),
                s.run.state.to_string(),
                s.run.job.clone(),
                units_cell(s),
                format_utc_ms(s.run.created_at_ms),
                s.run.input.display().to_string(),
                s.run
                    .output
                    .as_ref()
                    .map_or_else(|| "(in place)".to_string(), |o| o.display().to_string()),
            ]
        })
        .collect();
    let mut widths = header.clone().map(|h| h.chars().count());
    for row in &rows {
        for (w, cell) in widths.iter_mut().zip(row) {
            *w = (*w).max(cell.chars().count());
        }
    }
    for row in std::iter::once(&header).chain(&rows) {
        let mut line = String::new();
        for (i, (cell, w)) in row.iter().zip(widths).enumerate() {
            if i + 1 == row.len() {
                line.push_str(cell);
            } else {
                line.push_str(&format!("{cell:<w$}  "));
            }
        }
        writeln!(out, "{}", line.trim_end())?;
    }
    Ok(())
}

#[cfg(test)]
mod docs {
    /// The man pages and completions (plan.md CONTRACT-2), from the clap definitions.
    #[test]
    fn man_pages_and_completions_follow_the_cli() {
        use clap::CommandFactory;
        x_docs::check(super::Cli::command(), include_str!("../../../man/xdis.roff"));
    }
}
