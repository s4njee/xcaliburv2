//! The command line (plan.md §4.8, phase 1's part of it).

use std::path::PathBuf;

use anyhow::{Context, Result};
use clap::{Args, Parser, Subcommand};
use xdis_core::Config;
use xdis_store::Store;

#[derive(Debug, Parser)]
#[command(
    name = "xdis2",
    version,
    about = "Queues of distributed video encodes (the rebuild of xdis)"
)]
pub(crate) struct Cli {
    /// The settings file [default: ~/.config/xcalibur/xdis2.toml, or $XCAL_XDIS2_CONFIG]
    #[arg(long, global = true, value_name = "FILE")]
    config: Option<PathBuf>,
    /// The fleet ledger [default: ~/.local/state/xcalibur/xdis2/fleet.db, or $XCAL_XDIS2_DB]
    #[arg(long, global = true, value_name = "FILE")]
    db: Option<PathBuf>,
    /// Coordinator socket [default: $XDG_RUNTIME_DIR/xcalibur/xdis2.sock]
    #[arg(long, global = true, value_name = "PATH")]
    socket: Option<PathBuf>,
    /// Print how to use xdis2, written for a language model.
    #[arg(long, exclusive = true)]
    #[expect(dead_code, reason = "main answers it before the command line is read")]
    help_llm: bool,
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// List what a title would make, one line per file, without adding or running anything.
    Plan(PlanArgs),
    /// Set xdis2 up on this machine and others, with a few questions.
    Setup(crate::setup::Args),
    /// Encode samples of a file with several settings, to choose one.
    Compare(crate::compare::Args),
    /// Find out which episodes the files of a disc are, and write a recipe that names them.
    Names(crate::names::Args),
    /// Plan and submit every file of a title to xq.
    Add(crate::queue::AddArgs),
    /// Queue new files in the folders of the settings file as they arrive.
    Watch(crate::watch::Args),
    /// Turn a legacy runner's job.json into a recipe of the episodes it has not published.
    Migrate(crate::migrate::Args),
    /// Show queues or change their policies.
    Queue(crate::queue::QueueArgs),
    /// Follow coordinator snapshots and ordered events.
    Events(crate::events::Args),
    /// Watch the queues, encodes and worker hosts in one terminal.
    Monitor(crate::monitor::Args),
    /// Jobs: one source file to one published file.
    #[command(subcommand)]
    Job(JobCommand),
    /// The runtime bundle: the tools an encode needs, the same on every host.
    #[command(subcommand)]
    Runtime(RuntimeCommand),
    /// Start a fleet agent session over standard input and output.
    Agent(crate::agent::AgentArgs),
    /// Run the per-user fleet coordinator in the foreground.
    Daemon(crate::fleet::DaemonArgs),
    /// Inspect or adjust the live fleet.
    Fleet(crate::fleet::FleetArgs),
    /// Check hosts, transfers and a two-second test encode.
    Doctor(crate::doctor::Args),
    /// Check that published files are still there and unchanged.
    Verify(crate::verify::Args),
    /// Make a part of published files again, without encoding them.
    #[command(subcommand)]
    Redo(crate::redo::Command),
    /// What a title took: sizes, hours, each machine's share, retries and energy.
    Report(crate::report::Args),
    /// Copies of the ledger, which knows every job and published file.
    #[command(subcommand)]
    Ledger(crate::ledger::LedgerCommand),
    /// Move the coordinator to another machine.
    #[command(subcommand)]
    Coordinator(crate::coordinator::CoordinatorCommand),
    /// Install systemd user units for socket activation.
    #[command(subcommand)]
    Service(crate::service::ServiceCommand),
    #[command(hide = true)]
    AgentWorker(crate::agent::WorkerArgs),
}

/// A title: a recipe file, or files and folders with --output.
#[derive(Debug, Args)]
pub(crate) struct TitleArgs {
    /// Recipe files (.toml), or video files and folders
    #[arg(required = true, value_name = "RECIPE|PATH")]
    pub inputs: Vec<PathBuf>,
    /// The folder to publish into (with files and folders)
    #[arg(short, long, value_name = "DIR")]
    pub output: Option<PathBuf>,
    /// A profile from the settings file
    #[arg(short, long)]
    pub profile: Option<String>,
    /// The title's name [default: the recipe's, or the first input's name]
    #[arg(long)]
    pub name: Option<String>,
    /// The queue, whose profile applies when none is given
    #[arg(short, long, default_value = "default")]
    pub queue: String,
    /// One JSON object per file
    #[arg(long)]
    pub json: bool,
}

#[derive(Debug, Args)]
struct PlanArgs {
    #[command(flatten)]
    title: TitleArgs,
    /// Encode a few samples on the fleet, and say how large the files will be
    #[arg(long)]
    estimate: bool,
}

#[derive(Debug, Default, Args)]
pub(crate) struct AimArgs {
    /// Find the CRF of each title from samples, so that they reach this score. One CRF goes for
    /// all of its files
    #[arg(long, value_name = "SCORE", value_parser = score)]
    pub vmaf: Option<f64>,
    /// Take a higher CRF than --vmaf needs when a file would be larger, such as 2G
    #[arg(long, value_name = "SIZE", requires = "vmaf", value_parser = size)]
    pub max_size: Option<u64>,
}

fn score(text: &str) -> Result<f64, String> {
    let score = text.parse().ok();
    score
        .filter(|score| (50.0..100.0).contains(score))
        .ok_or_else(|| "a VMAF score from 50 to below 100".into())
}

/// `1.5G` or `1.5GiB`, and `1.5GB` with thousands.
fn size(text: &str) -> Result<u64, String> {
    let split = text
        .trim_end_matches(|c: char| c.is_ascii_alphabetic())
        .len();
    let (number, unit) = text.split_at(split);
    let unit = unit.to_ascii_uppercase();
    let (letter, step) = match unit.strip_suffix("IB") {
        Some(letter) => (letter, 1024.0),
        None => match unit.strip_suffix('B') {
            Some(letter) => (letter, 1000.0),
            None => (unit.as_str(), 1024.0),
        },
    };
    let power = ["", "K", "M", "G", "T"].iter().position(|l| *l == letter);
    let number: Option<f64> = number
        .parse()
        .ok()
        .filter(|n: &f64| n.is_finite() && *n > 0.0);
    match (number, power) {
        (Some(number), Some(power)) => Ok((number * f64::powi(step, power as i32)) as u64),
        _ => Err("a size such as 2G or 700M".into()),
    }
}

#[derive(Debug, Args)]
struct JobAddArgs {
    #[command(flatten)]
    title: TitleArgs,
    #[command(flatten)]
    aim: AimArgs,
    #[command(flatten)]
    replace: ReplaceArgs,
}

#[derive(Debug, Args)]
pub(crate) struct ReplaceArgs {
    /// Encode files that xdis2 published once more, with other settings. The new file takes the
    /// old one's name when it is done and checked, and the old one goes to the trash
    #[arg(long)]
    pub replace: bool,
    /// The folder for the old files, instead of the trash
    #[arg(long, value_name = "DIR", requires = "replace")]
    pub keep_old: Option<PathBuf>,
}

#[derive(Debug, Subcommand)]
enum JobCommand {
    /// Add a title's files as jobs, in order. Files already added are found, not added again.
    Add(JobAddArgs),
    /// List jobs.
    List {
        /// Output JSON
        #[arg(long)]
        json: bool,
    },
    /// Everything about one job: its spec, its tasks and where its output goes.
    Show {
        /// The job's number, as `xdis2 job list` shows it
        job: i64,
        /// Output JSON
        #[arg(long)]
        json: bool,
    },
    /// Subtitle lines that the readers are not sure of.
    Doubts(crate::doubts::Args),
    /// Put a subtitle line right. It is used whenever the file's subtitles are read again.
    Correct(crate::doubts::CorrectArgs),
    /// Attach to an encode on the fleet, starting the coordinator if needed.
    Run(RunArgs),
    /// Stop an encode on the fleet and keep its checked chunks.
    Stop {
        /// The job's number, as `xdis2 job list` shows it
        job: i64,
    },
    /// Change an unpublished job's output filename and keep its checked chunks.
    Rename {
        /// The job's number, as `xdis2 job list` shows it
        job: i64,
        /// The new file name, which ends in .mkv
        name: String,
    },
    /// Pause an active job through xq.
    Pause {
        /// The job's number, as `xdis2 job list` shows it
        job: i64,
    },
    /// Resume a paused job through xq.
    Resume {
        /// The job's number, as `xdis2 job list` shows it
        job: i64,
    },
    /// Retry a finished xq job with its checked chunks.
    Retry {
        /// The job's number, as `xdis2 job list` shows it
        job: i64,
    },
    #[command(hide = true)]
    Piece(crate::piece::PieceArgs),
    /// Change a queued job's start order in xq.
    Move {
        /// The job's number, as `xdis2 job list` shows it
        job: i64,
        /// Start it before this job
        #[arg(
            long,
            value_name = "JOB",
            conflicts_with = "after",
            required_unless_present = "after"
        )]
        before: Option<i64>,
        /// Start it after this job
        #[arg(
            long,
            value_name = "JOB",
            conflicts_with = "before",
            required_unless_present = "before"
        )]
        after: Option<i64>,
    },
    /// Print the saved output from this job's xq client.
    Log {
        /// The job's number, as `xdis2 job list` shows it
        job: i64,
        /// How many lines, counted from the end
        #[arg(short = 'n', long, default_value_t = 80)]
        lines: usize,
    },
}

#[derive(Debug, Args)]
pub(crate) struct RunArgs {
    /// The job's number, as `xdis2 job list` shows it
    pub job: i64,
    /// Run the original single-host pipeline without a fleet daemon.
    #[arg(long)]
    pub local: bool,
    /// Chunks encoded at once here
    #[arg(long, default_value_t = 2)]
    pub slots: u16,
    /// Start no chunk while free memory would fall below this
    #[arg(long, default_value_t = 2048, value_name = "MIB")]
    pub min_free_mib: u64,
    /// Scratch folder [default: [fleet] coordinator_scratch, else ~/.cache/xcalibur/xdis2]
    #[arg(long, value_name = "DIR")]
    pub scratch: Option<PathBuf>,
    /// Seconds between status lines while encoding
    #[arg(long, default_value_t = 15)]
    pub every: u64,
    /// Write structured progress to stderr
    #[arg(long, value_enum, conflicts_with = "local")]
    pub progress: Option<ProgressFormat>,
}

#[derive(Clone, Copy, Debug, clap::ValueEnum)]
pub(crate) enum ProgressFormat {
    Text,
    Json,
}

#[derive(Debug, Subcommand)]
enum RuntimeCommand {
    /// Build and install the runtime from pinned inputs.
    Build {
        #[command(flatten)]
        inputs: crate::runtime::Inputs,
        /// The input checksums [default: the reference runtime's checked-in pins]
        #[arg(long, value_name = "FILE")]
        pins: Option<PathBuf>,
        /// The bundle [default: [tools] runtime, else ~/.local/share/xdis-runtime]
        #[arg(long, value_name = "DIR")]
        to: Option<PathBuf>,
    },
    /// Write the checksums for a new set of runtime inputs to stdout.
    Pin(crate::runtime::Inputs),
    /// Transfer, verify and activate a built runtime on a fleet host.
    Push {
        /// The machine, as hosts.toml names it
        host: String,
        /// The installed runtime to send [default: [tools] runtime, else ~/.local/share/xdis-runtime]
        #[arg(long, value_name = "DIR")]
        from: Option<PathBuf>,
        /// Destination on the host [default: its runtime in hosts.toml, else ~/.local/share/xdis-runtime]
        #[arg(long, value_name = "DIR")]
        to: Option<String>,
    },
    /// Hash every file of the bundle: the bundle's fingerprint, compared across hosts.
    Manifest {
        /// The bundle [default: [tools] runtime, else ~/.local/share/xdis-runtime]
        dir: Option<PathBuf>,
        /// Output JSON
        #[arg(long)]
        json: bool,
    },
}

pub(crate) struct Env {
    pub config: Config,
    pub config_path: PathBuf,
    db: Option<PathBuf>,
    socket: Option<PathBuf>,
}

impl Env {
    /// With the settings file as it is now.
    pub fn reloaded(&self) -> Result<Self> {
        Ok(Self {
            config: Config::load(&self.config_path)?,
            config_path: self.config_path.clone(),
            db: self.db.clone(),
            socket: self.socket.clone(),
        })
    }

    pub fn database(&self) -> Result<PathBuf> {
        self.db
            .clone()
            .or_else(Store::default_path)
            .context("cannot find a place for the ledger")
    }

    pub fn socket(&self) -> PathBuf {
        self.socket
            .clone()
            .or_else(|| x_config::var("xdis2", "socket", &[]).map(PathBuf::from))
            .unwrap_or_else(xdis_fleet::socket::default_path)
    }

    pub fn store(&self) -> Result<Store> {
        let path = self.database()?;
        let backups = xdis_fleet::daemon::backup::backups(&self.config, &path);
        Store::open_with(backups, &path).with_context(|| format!("open {}", path.display()))
    }

    /// Where the coordinator keeps its files, unless `--scratch` says otherwise.
    pub fn scratch(&self) -> Result<PathBuf> {
        let named = self.config.fleet.coordinator_scratch.as_ref();
        named
            .map(|p| xdis_pipeline::tools::expand(&p.to_string_lossy()))
            .or_else(|| self.cache())
            .context("no coordinator scratch directory; pass --scratch")
    }

    pub fn cache(&self) -> Option<PathBuf> {
        Some(x_config::Dirs::new()?.cache("xdis2"))
    }
}

fn config_path(given: Option<PathBuf>) -> Result<PathBuf> {
    if let Some(p) = given.or_else(|| x_config::var("xdis2", "config", &[]).map(PathBuf::from)) {
        return Ok(p);
    }
    Ok(x_config::Dirs::new()
        .context("no home folder")?
        .config_file("xdis2"))
}

/// A reader such as `head` may close the pipe early, which is not a failure of a command that
/// only prints. Rust reports it by panicking.
fn stop_quietly_on_a_closed_pipe() {
    let report = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |panic| {
        let closed = panic
            .payload()
            .downcast_ref::<String>()
            .is_some_and(|m| m.starts_with("failed printing to stdout: Broken pipe"));
        if closed {
            std::process::exit(x_term::exit::OK);
        }
        report(panic);
    }));
}

pub fn main() -> Result<i32> {
    let cli = Cli::parse();
    // These go on working after their output is gone, or report it themselves.
    if !matches!(
        cli.command,
        Command::Daemon(_)
            | Command::Agent(_)
            | Command::AgentWorker(_)
            | Command::Events(_)
            | Command::Job(JobCommand::Run(_))
    ) {
        stop_quietly_on_a_closed_pipe();
    }
    let config_path = config_path(cli.config)?;
    let config = Config::load(&config_path)?;
    let env = Env {
        config,
        config_path,
        db: cli.db,
        socket: cli.socket,
    };
    match cli.command {
        Command::Plan(args) => crate::title::plan(&env, &args.title, args.estimate),
        Command::Add(args) => {
            crate::title::add(&env, &args.title, &args.replace, &args.aim, Some(&args))
        }
        Command::Watch(args) => crate::watch::run(&env, &args),
        Command::Migrate(args) => crate::migrate::run(&args),
        Command::Queue(args) => crate::queue::run(&env, args),
        Command::Events(args) => crate::events::run(&env, args),
        Command::Monitor(args) => crate::monitor::run(&env, args),
        Command::Job(JobCommand::Add(args)) => {
            crate::title::add(&env, &args.title, &args.replace, &args.aim, None)
        }
        Command::Job(JobCommand::List { json }) => crate::show::list(&env, json),
        Command::Job(JobCommand::Show { job, json }) => crate::show::show(&env, job, json),
        Command::Job(JobCommand::Doubts(args)) => crate::doubts::run(&env, &args),
        Command::Job(JobCommand::Correct(args)) => crate::doubts::correct(&env, &args),
        Command::Job(JobCommand::Run(args)) if args.local => crate::run::run(&env, &args),
        Command::Job(JobCommand::Run(args)) => crate::fleet::run_job(&env, args),
        Command::Job(JobCommand::Stop { job }) => crate::fleet::stop(&env, job),
        Command::Job(JobCommand::Rename { job, name }) => {
            let output = env.store()?.rename_output(job, &name)?;
            println!("{}", output.display());
            Ok(x_term::exit::OK)
        }
        Command::Job(JobCommand::Pause { job }) => {
            crate::queue::control_job(&env, job, crate::queue::JobControl::Pause)
        }
        Command::Job(JobCommand::Resume { job }) => {
            crate::queue::control_job(&env, job, crate::queue::JobControl::Resume)
        }
        Command::Job(JobCommand::Retry { job }) => {
            crate::queue::control_job(&env, job, crate::queue::JobControl::Retry)
        }
        Command::Job(JobCommand::Piece(args)) => crate::piece::run(&env, &args),
        Command::Job(JobCommand::Move { job, before, after }) => {
            crate::queue::control_job(&env, job, crate::queue::JobControl::Move { before, after })
        }
        Command::Job(JobCommand::Log { job, lines }) => {
            crate::queue::control_job(&env, job, crate::queue::JobControl::Log { lines })
        }
        Command::Daemon(args) => crate::fleet::daemon(&env, args),
        Command::Fleet(args) => crate::fleet::fleet(&env, args),
        Command::Verify(args) => crate::verify::run(&env, &args),
        Command::Redo(command) => crate::redo::run(&env, command),
        Command::Setup(args) => crate::setup::run(&env, &args),
        Command::Names(args) => crate::names::run(&env, &args),
        Command::Compare(args) => crate::compare::run(&env, &args),
        Command::Report(args) => crate::report::run(&env, &args),
        Command::Ledger(command) => crate::ledger::run(&env, command),
        Command::Coordinator(command) => crate::coordinator::run(&env, command),
        Command::Doctor(args) => crate::doctor::run(&env, args),
        Command::Service(crate::service::ServiceCommand::Install) => crate::service::install(&env),
        Command::Agent(args) => crate::agent::serve(&env, args),
        Command::AgentWorker(args) => crate::agent::worker(&env, args),
        Command::Runtime(RuntimeCommand::Build { inputs, pins, to }) => {
            crate::runtime::build(&env.config.tools, inputs, pins, to)
        }
        Command::Runtime(RuntimeCommand::Pin(inputs)) => crate::runtime::pin(inputs),
        Command::Runtime(RuntimeCommand::Push { host, from, to }) => {
            crate::runtime::push(&env.config.tools, &host, from, to.as_deref())
        }
        Command::Runtime(RuntimeCommand::Manifest { dir, json }) => {
            let dir = dir.unwrap_or_else(|| crate::runtime::default_path(&env.config.tools));
            crate::runtime::manifest(&dir, json)
        }
    }
}

#[cfg(test)]
mod docs_tests {
    use clap::CommandFactory;

    #[test]
    fn man_pages_and_completions() {
        x_docs::check(super::Cli::command(), "");
    }
}
