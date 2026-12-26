//! xq: a job queue (plan.md E6.1). `xq CMD` queues a command; a per-user daemon runs the
//! queue in the background, keeps each job's output, and survives the terminal that added it.
//! README.md explains the design; tools/xq/plan.md what comes next.

// `xq --json` has a long list of keys.
#![recursion_limit = "256"]

// A reader that stops early, as in `| head`, causes no panic.
#[macro_use(print, println)]
extern crate x_term;

mod apps;
mod batches;
mod cgroup;
mod complete;
pub mod config;
pub mod daemon;
mod delegation;
mod hosts;
mod input;
pub mod ledger;
pub mod logs;
mod machine;
pub mod notify;
pub mod paths;
mod pressure;
mod process;
pub mod progress;
mod project;
pub mod proto;
mod queue;
pub mod remote;
mod search;
mod service;
mod services;
pub mod spec;
pub mod timers;
mod top;
mod version;
mod when;
mod xdis;

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::io::{IsTerminal, Write};
use std::os::unix::ffi::OsStringExt;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::{Duration, Instant};

use clap::{ArgGroup, Args, CommandFactory, Parser, Subcommand};
use x_term::event::{Events, Value};
use x_term::exit;
use x_term::{ColorChoice, Role, Theme};

use ledger::{Attempt, Cost, Hooks, Job, NewJob, Retry, State, Why};
use paths::Paths;
use proto::{Request, Response};
use queue::Queue;
use spec::{Limits, Needs, Spec, Usage};

/// `xq --version`: `xq <semver> (<commit>)`.
pub const VERSION: &str = concat!(env!("CARGO_PKG_VERSION"), " (", env!("XQ_GIT"), ")");

/// How far back the default view shows finished jobs.
const RECENT: Duration = Duration::from_secs(24 * 3600);

#[derive(Parser, Debug)]
#[command(
    name = "xq",
    version = VERSION,
    about = "A job queue: long commands run one after another in the background",
    long_about = "A job queue: long commands run one after another in the background, kept by a \
                  per-user daemon, on this machine or another. With no command, shows the queue.",
    disable_help_subcommand = true,
    override_usage = "xq [ADD OPTIONS] [--] COMMAND [ARGS]...   queue a command (xq add)\n       xq [OPTIONS] [SUBCOMMAND]",
    after_help = "Anything that is not a subcommand is queued: xq CMD is xq add CMD. To queue a program \
                  named like a subcommand, write xq -- log ... or xq add log ...\n\n\
                  A job is named by its id, its name (-n), last, a range (3-7) or a group (@encode).\n\n\
                  Examples:\n  xq ffmpeg -i a.mkv a.mp4             queue a command\n  xq                                   show the queue\n  xq log 3 -f                          follow job 3's output\n  xq -w make test                      queue, wait, and exit as it did\n  xq -n enc -p 5 x265 ...              a named job that goes ahead of others\n  xq --after enc ./publish.sh          run once enc has succeeded\n  xq --retry 3 --timeout 1h rsync ...  stop it after an hour; try up to four times\n  xq -j 4                              run four at once"
)]
pub struct Cli {
    /// Address the queue on a paired xsh peer
    #[arg(long, global = true, value_name = "PEER")]
    queue_host: Option<String>,
    /// Jobs at once: N for the default group, GROUP=N for another
    #[arg(short = 'j', long = "parallel", value_name = "[GROUP=]N")]
    parallel: Option<String>,
    /// Jobs at once in all groups together (0: no limit); groups share them by weight
    #[arg(long, value_name = "N")]
    max_total: Option<u32>,
    #[command(flatten)]
    view: ViewArgs,
    /// Print less: errors only
    #[arg(short, long, global = true)]
    quiet: bool,
    /// Print more
    #[arg(short, long, global = true)]
    verbose: bool,
    /// Colour: auto, always or never
    #[arg(long, global = true, value_name = "WHEN", default_value = "auto")]
    color: String,
    /// Print this tool's page for language models
    #[arg(long, exclusive = true)]
    help_llm: bool,
    #[command(subcommand)]
    command: Option<Cmd>,
}

/// How the queue is shown (QA-5).
#[derive(Args, Debug, Clone, Default)]
struct ViewArgs {
    /// Print the queue as JSON
    #[arg(long)]
    json: bool,
    /// Every job, however long ago it ended
    #[arg(short = 'a', long)]
    all: bool,
    /// Only jobs in these states (queued, running, paused, succeeded, failed, timed_out, killed,
    /// blocked, interrupted)
    #[arg(long, value_name = "STATES", value_delimiter = ',')]
    state: Vec<String>,
    /// Finished jobs since: 2d, 6h, yesterday 18:00 (default: a day)
    #[arg(long, value_name = "WHEN")]
    since: Option<String>,
    /// Columns: id, name, state, pri, group, host, start, time, cmd
    #[arg(long, value_name = "COLUMNS", value_delimiter = ',')]
    format: Vec<String>,
    /// Redraw the table every SECONDS (2), like watch
    #[arg(
        short = 'W',
        long,
        value_name = "SECONDS",
        num_args = 0..=1,
        default_missing_value = "2"
    )]
    watch: Option<f64>,
}

#[derive(Subcommand, Debug)]
enum Cmd {
    /// Queue a command
    Add(Box<AddArgs>),
    /// Show the queue (what `xq` alone does)
    List {
        #[command(flatten)]
        view: ViewArgs,
        /// Only these groups
        #[arg(short, long, value_name = "GROUP", value_delimiter = ',')]
        group: Vec<String>,
        /// Only these: a batch (%3) and its jobs, a range, …
        jobs: Vec<String>,
    },
    /// Queue the jobs that a workflow file declares, as one batch
    Run(batches::FlowArgs),
    /// One live screen: the queue, the services, the machines, and the selected job's output
    Top,
    /// Say in a line how the queue is, for a prompt or a status bar
    Status {
        /// As short as it gets (2▶ 5… 1✗), and nothing when there is nothing to say
        #[arg(long)]
        short: bool,
        /// JSON for waybar's custom module ("return-type": "json")
        #[arg(long, conflicts_with = "short")]
        waybar: bool,
    },
    /// Change a job that has not started, in $EDITOR
    Edit { job: String },
    /// Search the jobs that left the queue (xq clean, or [history] keep in xq.toml)
    History(search::HistoryArgs),
    /// Search the output of jobs; without JOBS all that is kept
    Grep {
        /// A regular expression
        pattern: String,
        jobs: Vec<String>,
        #[arg(short, long)]
        ignore_case: bool,
    },
    /// Draw what waits for what
    Graph {
        /// Only the jobs joined to these
        jobs: Vec<String>,
    },
    /// List the recurring jobs (--every, --cron) and when each is next due
    Timers {
        /// Print them as JSON
        #[arg(long)]
        json: bool,
        #[command(subcommand)]
        action: Option<TimerCommand>,
    },
    /// The machines from hosts.toml: how busy they are and what xq runs there
    Hosts {
        /// Print them as JSON
        #[arg(long)]
        json: bool,
        #[command(subcommand)]
        action: Option<hosts::HostCommand>,
    },
    /// Everything about one job
    Show {
        job: String,
        /// Its saved environment (values of secret-looking names masked)
        #[arg(long)]
        env: bool,
        /// Only what differs from this shell's environment
        #[arg(long, conflicts_with = "env")]
        env_diff: bool,
        /// Do not mask values
        #[arg(long)]
        reveal: bool,
        /// Print it as JSON
        #[arg(long)]
        json: bool,
    },
    /// Print a job's output
    Log {
        job: String,
        /// Keep printing what it writes until it ends; exit as it did
        #[arg(short, long)]
        follow: bool,
        /// Only the last N lines
        #[arg(short = 'n', long, value_name = "N")]
        lines: Option<usize>,
        /// `json`: the suite's events on stderr (docs/events.md)
        #[arg(long, value_name = "WHEN")]
        progress: Option<String>,
        #[command(flatten)]
        how: apps::LineArgs,
    },
    /// Keep a command running as a service: xq start web -- npm run serve
    Start(Box<apps::StartArgs>),
    /// Stop services; they stay defined, and xq start NAME starts them again
    Stop {
        #[arg(required_unless_present = "all")]
        names: Vec<String>,
        /// Every service
        #[arg(long)]
        all: bool,
    },
    /// List the services: status, uptime, restarts, CPU and memory
    Ps {
        /// Print them as JSON
        #[arg(long)]
        json: bool,
    },
    /// Print the output of services together, each line with its service's name
    Logs {
        /// Only these (default: every service)
        names: Vec<String>,
        /// Keep printing what they write
        #[arg(short, long)]
        follow: bool,
        /// The last N lines of each
        #[arg(short = 'n', long, value_name = "N", default_value_t = 15)]
        lines: usize,
        #[command(flatten)]
        how: apps::LineArgs,
    },
    /// Start and update the services and jobs that a project's xq.toml declares
    Up(apps::UpArgs),
    /// Stop a project file's services
    Down(apps::DownArgs),
    /// Send a signal to a running job or service: xq signal web USR1
    Signal {
        job: String,
        #[arg(value_name = "SIGNAL")]
        signal: String,
    },
    /// Print the environment a job starts with, or change its saved variables
    Env {
        job: String,
        /// Variables to change, from its next start
        #[arg(value_name = "NAME=VALUE")]
        set: Vec<String>,
        /// Do not mask values of secret-looking names
        #[arg(long)]
        reveal: bool,
    },
    /// Print the services' and the queue's numbers as OpenMetrics, for Prometheus
    Metrics {
        /// Serve them over HTTP instead: 127.0.0.1:9101
        #[arg(long, value_name = "ADDRESS")]
        listen: Option<String>,
    },
    /// Stop starting jobs (all, or a group's); with JOBS, stop those running jobs (SIGSTOP)
    Pause {
        jobs: Vec<String>,
        /// Only this group
        #[arg(short, long, conflicts_with = "jobs")]
        group: Option<String>,
    },
    /// Start jobs again; with JOBS, continue those paused jobs (SIGCONT)
    Resume {
        jobs: Vec<String>,
        /// Only this group
        #[arg(short, long, conflicts_with = "jobs")]
        group: Option<String>,
    },
    /// Stop running jobs (SIGTERM, then SIGKILL after 10s); a queued job is taken out
    Kill {
        #[arg(required_unless_present = "all")]
        jobs: Vec<String>,
        /// Every running job
        #[arg(long)]
        all: bool,
    },
    /// Queue finished jobs again, as they were added; restart services
    Restart {
        #[arg(required = true)]
        jobs: Vec<String>,
        /// Only those that did not succeed: xq restart %3 --failed
        #[arg(long)]
        failed: bool,
    },
    /// What jobs cost: runs, wall and CPU time, peak memory, bytes read and written
    Stats {
        /// Sum by this
        #[arg(long, value_name = "WHAT", default_value = "group", value_parser = ["group", "command", "day"])]
        by: String,
        /// Only what ended since: 2d, 6h, yesterday 18:00
        #[arg(long, value_name = "WHEN")]
        since: Option<String>,
        /// Print it as JSON
        #[arg(long)]
        json: bool,
    },
    /// Check xq.toml, or say where it is
    Config {
        #[command(subcommand)]
        action: ConfigAction,
    },
    /// Restart services one instance at a time; without NAMES, read xq.toml and hosts.toml again
    Reload { names: Vec<String> },
    /// Remove finished or queued jobs, and their output
    Remove {
        #[arg(required = true)]
        jobs: Vec<String>,
    },
    /// Remove succeeded jobs (with --all, every finished one)
    Clean {
        /// Failed, killed, blocked and interrupted ones too
        #[arg(long)]
        all: bool,
    },
    /// Wait for jobs to finish (all queued and running ones, without JOBS); exit as they did
    Wait {
        jobs: Vec<String>,
        /// `json`: the suite's events on stderr (docs/events.md)
        #[arg(long, value_name = "WHEN")]
        progress: Option<String>,
    },
    /// Start a queued job next: ahead of the rest of the queue
    First { job: String },
    /// Move a queued job next to another job or into another group
    #[command(group(ArgGroup::new("place").required(true).args(["before", "after", "group"])))]
    Move {
        job: String,
        /// Just before this job
        #[arg(long, value_name = "JOB")]
        before: Option<String>,
        /// Just after this job
        #[arg(long, value_name = "JOB")]
        after: Option<String>,
        /// Put the job at the end of this group's jobs of the same priority
        #[arg(short, long, value_name = "GROUP")]
        group: Option<String>,
    },
    /// Move a queued job one place up
    Bump { job: String },
    /// Set a job's priority: N, or +N / -N to change it
    Priority {
        job: String,
        #[arg(allow_hyphen_values = true, value_name = "N")]
        value: String,
    },
    /// Print every change in the queue as it happens
    Events {
        /// A JSON object a line
        #[arg(long)]
        json: bool,
    },
    /// Run the daemon in the foreground (clients start it when it is not running)
    Daemon,
    /// Stop the daemon
    Shutdown {
        /// Even with jobs running: they end, and are interrupted
        #[arg(long)]
        force: bool,
    },
    /// Have systemd or launchd start the daemon when it is needed (socket activation)
    Service {
        #[command(subcommand)]
        action: ServiceAction,
    },
}

#[derive(Subcommand, Debug)]
enum ServiceAction {
    /// Write and enable systemd user units (on macOS, a launchd agent)
    Install {
        /// Only print what it would write
        #[arg(short = 'n', long)]
        dry_run: bool,
    },
    /// Disable them and remove their files
    Uninstall,
}

#[derive(Subcommand, Debug)]
enum TimerCommand {
    /// Queue no more jobs for these timers; the jobs there are stay
    Remove {
        #[arg(required = true, id = "timers", value_name = "NAMES")]
        names: Vec<String>,
    },
    /// Queue none until resumed
    Pause {
        #[arg(required = true, id = "timers", value_name = "NAMES")]
        names: Vec<String>,
    },
    Resume {
        #[arg(required = true, id = "timers", value_name = "NAMES")]
        names: Vec<String>,
    },
    /// Queue a run now, too
    Run {
        #[arg(required = true, id = "timers", value_name = "NAMES")]
        names: Vec<String>,
    },
}

#[derive(Subcommand, Debug)]
enum ConfigAction {
    /// Say what is wrong with xq.toml, if anything
    Check,
    /// Print where xq.toml is
    Path,
}

/// What a job may use of the machine (QC); its group's settings in xq.toml fill in the rest.
#[derive(Args, Debug, Clone, Default)]
#[command(next_help_heading = "Resources")]
struct LimitArgs {
    /// Keep it to these logical CPUs: 0-7,16
    #[arg(long, value_name = "LIST", conflicts_with = "cores")]
    cpus: Option<String>,
    /// Give it N whole physical cores that no other job with --cores has
    #[arg(long, value_name = "N")]
    cores: Option<u32>,
    /// Give way to other programs: 1 to 19 (below 0 needs the right to it)
    #[arg(long, value_name = "N", allow_negative_numbers = true)]
    nice: Option<i32>,
    /// Disk priority: idle, best-effort or best-effort:0 to :7
    #[arg(long, value_name = "CLASS")]
    ionice: Option<String>,
    /// CPU scheduling: batch or idle
    #[arg(long, value_name = "POLICY")]
    sched: Option<String>,
    /// End it when it uses more memory than this: 8G
    #[arg(long, value_name = "SIZE")]
    mem: Option<String>,
    /// Most CPU time, in percent of one CPU: 400% is four CPUs' worth
    #[arg(long, value_name = "PERCENT")]
    cpu: Option<String>,
    /// Its share of the disks against others': 1 to 10000 (default 100)
    #[arg(long, value_name = "N")]
    io_weight: Option<u32>,
    /// Most processes at once
    #[arg(long, value_name = "N")]
    pids_max: Option<u32>,
    /// Start only when this much is free, and keep it while it runs: cores=4,mem=8G,gpu=1
    #[arg(long, value_name = "LIST")]
    needs: Option<String>,
    /// Give it N GPUs of its own (CUDA_VISIBLE_DEVICES, ROCR_VISIBLE_DEVICES)
    #[arg(long, value_name = "N")]
    gpus: Option<u32>,
}

impl LimitArgs {
    fn spec(&self) -> Result<Spec, (String, i32)> {
        let bad = |e: String| (format!("--{e}"), exit::USAGE);
        let limits = Limits {
            cpus: self.cpus.clone(),
            cores: self.cores,
            nice: self.nice,
            ionice: self.ionice.clone(),
            sched: self.sched.clone(),
            mem: self.mem.clone(),
            cpu: self.cpu.clone(),
            io_weight: self.io_weight,
            pids_max: self.pids_max,
        };
        limits.check().map_err(bad)?;
        let mut needs = match &self.needs {
            Some(text) => Needs::parse(text).map_err(|e| bad(format!("needs {e}")))?,
            None => Needs::default(),
        };
        needs.gpus = needs.gpus.max(self.gpus.unwrap_or(0));
        Ok(Spec {
            limits,
            needs,
            ..Spec::default()
        })
    }
}

#[derive(Args, Debug)]
struct AddArgs {
    /// The job's group; each has its own number of slots [default: default, or xdis for its runs]
    #[arg(short, long)]
    group: Option<String>,
    /// A name to refer to it by, unique among jobs that have not finished
    #[arg(short, long)]
    name: Option<String>,
    /// A note to show in the queue
    #[arg(short, long)]
    label: Option<String>,
    /// Higher starts first (default 0); equal ones start in queue order
    #[arg(
        short,
        long,
        value_name = "N",
        allow_negative_numbers = true,
        default_value_t = 0
    )]
    priority: i64,
    /// Start after these jobs have succeeded (3:exit=2: ended with 2); blocked if one does not
    #[arg(
        long,
        value_name = "JOBS",
        value_delimiter = ',',
        conflicts_with = "after_any"
    )]
    after: Vec<String>,
    /// Start after these jobs have finished, however they ended
    #[arg(long, value_name = "JOBS", value_delimiter = ',')]
    after_any: Vec<String>,
    /// Not before TIME: 02:00, tomorrow 9:00, in 2h, 2026-12-24 18:00
    #[arg(long, value_name = "TIME")]
    at: Option<String>,
    /// Queue it again every so often, starting now or at --at: 1h, 30m
    #[arg(long, value_name = "DURATION", conflicts_with = "cron")]
    every: Option<String>,
    /// Queue it at these times: '0 2 * * *' (minute, hour, day, month, weekday), @daily
    #[arg(long, value_name = "EXPRESSION")]
    cron: Option<String>,
    /// If a run is due before the last one finished: skip it, queue it after, or parallel
    #[arg(long, value_name = "WHAT", default_value = "skip", value_parser = ["skip", "queue", "parallel"])]
    overlap: String,
    /// Run once, late, when the machine was off at the time
    #[arg(long)]
    catch_up: bool,
    /// Only start between these times: 01:00-07:00
    #[arg(long, value_name = "FROM-TO")]
    window: Option<String>,
    /// Pause it outside the window too
    #[arg(long, requires = "window")]
    window_stop: bool,
    /// Start when these hold: power, idle:10m, load<4, free:/data>50G, exists:PATH, host:NAME, cool
    #[arg(long, value_name = "CONDITIONS")]
    when: Vec<String>,
    /// A job for each file: --each '*.mkv' ffmpeg -i {} {.}.mp4 ({/} name, {//} folder, {/.} stem)
    #[arg(long, value_name = "GLOB")]
    each: Vec<String>,
    /// A job for each line of stdin
    #[arg(long)]
    each_line: bool,
    /// With --each: one xdis run on all its machines (as with more than 10,000 files)
    #[arg(long)]
    xdis: bool,
    /// Its input: a file, or - to save what comes on stdin (a pipe of its own is saved anyway)
    #[arg(long, value_name = "FILE")]
    stdin: Option<String>,
    /// Read how far it is from its output: the number in brackets, as '(\d+)%'
    #[arg(long, value_name = "REGEX")]
    progress_regex: Option<String>,
    /// Start at once, past its group's slots and pause
    #[arg(long, conflicts_with = "at")]
    now: bool,
    /// Run on a host from hosts.toml, or `any` for the least loaded one
    #[arg(long, value_name = "HOST")]
    on: Option<String>,
    /// With --on: send this file or folder there, to a folder of the job's own
    #[arg(long = "in", value_name = "PATH", requires = "on")]
    send: Vec<String>,
    /// With --on: bring this file or folder back when it succeeds
    #[arg(long = "out", value_name = "PATH", requires = "on")]
    bring: Vec<String>,
    /// With --on: bring back every file it makes or changes in its folder
    #[arg(long, requires = "on")]
    changes: bool,
    /// Stop it after this long: SIGTERM, then SIGKILL 10s later (timed_out)
    #[arg(long, value_name = "DURATION")]
    timeout: Option<String>,
    /// Try again up to N times when it fails or times out
    #[arg(long, value_name = "N", default_value_t = 0)]
    retry: u32,
    /// Wait this long before each retry
    #[arg(long, value_name = "DURATION", requires = "retry")]
    retry_delay: Option<String>,
    /// Double the delay after each failure (from 1s, up to an hour)
    #[arg(long, requires = "retry")]
    backoff: bool,
    /// Retry only these ends: exit codes, `signal`, `timeout`
    #[arg(long, value_name = "LIST", requires = "retry")]
    retry_on: Option<String>,
    /// Queue it again if it was running when the daemon stopped
    #[arg(long)]
    retry_interrupted: bool,
    /// Run this shell line when it succeeds
    #[arg(long, value_name = "CMD")]
    on_success: Option<String>,
    /// Run this shell line when it fails, times out, or is blocked or interrupted
    #[arg(long, value_name = "CMD")]
    on_failure: Option<String>,
    /// Run this shell line when it ends, however it ends
    #[arg(long, value_name = "CMD")]
    on_finish: Option<String>,
    /// Send a notification when it ends ([notify] in xq.toml says where)
    #[arg(long)]
    notify: bool,
    /// Wait for it to end, and exit as it did
    #[arg(short, long)]
    wait: bool,
    /// Print its output as it runs, and exit as it did
    #[arg(short, long, conflicts_with = "wait")]
    follow: bool,
    /// Set a variable for the job (also passed to a remote host, and kept even if excluded)
    #[arg(short = 'e', long = "env", value_name = "NAME=VALUE")]
    env: Vec<String>,
    /// Run the command as one line of /bin/sh (pipes, redirections)
    #[arg(short, long)]
    shell: bool,
    #[command(flatten)]
    run: apps::RunArgs,
    #[command(flatten)]
    limits: LimitArgs,
    /// The command and its arguments
    // Without allow_hyphen_values a misspelled option is an error, not the program to run. What
    // follows the program, or `--`, may still start with a dash.
    #[arg(required = true, trailing_var_arg = true, value_name = "COMMAND")]
    command: Vec<OsString>,
}

pub fn command() -> clap::Command {
    Cli::command()
}

/// `xq CMD …` means `xq add CMD …`: puts `add` in front of a command line whose first word is
/// not a subcommand. Options before the command go to `add` (and the global ones still work
/// there); `--` always starts a command; xq's own options (`-j`, `--json`, `--all`, `--help`, …)
/// leave the line as it is.
pub fn queue_shorthand(mut args: Vec<OsString>) -> Vec<OsString> {
    let cli = Cli::command();
    let mut subcommands: Vec<String> = vec!["help".into()];
    for sub in cli.get_subcommands() {
        subcommands.push(sub.get_name().into());
        subcommands.extend(sub.get_all_aliases().map(String::from));
    }
    let add = cli.find_subcommand("add").expect("the add subcommand");
    let mut takes_value: Vec<String> = Vec::new();
    for arg in add
        .get_arguments()
        .chain(cli.get_arguments().filter(|a| a.is_global_set()))
    {
        if arg.is_positional() || !arg.get_action().takes_values() {
            continue;
        }
        takes_value.extend(arg.get_long().map(|l| format!("--{l}")));
        takes_value.extend(arg.get_short().map(|c| format!("-{c}")));
    }
    // The top level's own options: long ones (also as --name=value), and short ones (also with
    // their value attached, -j4).
    let mut own_long: Vec<String> = vec!["--help".into(), "--version".into()];
    let mut own_short: Vec<char> = vec!['h', 'V'];
    for arg in cli
        .get_arguments()
        .filter(|a| !a.is_global_set() && !a.is_positional())
    {
        own_long.extend(arg.get_long().map(|l| format!("--{l}")));
        own_short.extend(arg.get_short());
    }
    let own = |a: &str| {
        if a.starts_with("--") {
            let name = a.split('=').next().unwrap_or(a);
            own_long.iter().any(|l| l == name)
        } else {
            a.chars().nth(1).is_some_and(|c| own_short.contains(&c))
        }
    };
    let mut i = 1;
    while i < args.len() {
        let arg = args[i].to_string_lossy().into_owned();
        if arg == "--" {
            break;
        }
        // `xq --watch . CMD` watches files; `xq --watch 5` is the queue, redrawn (as -W 5).
        let next = args.get(i + 1).map(|a| a.to_string_lossy());
        if arg == "--watch" && next.is_some_and(|v| v.parse::<f64>().is_err()) {
            i += 2;
            continue;
        }
        if arg.starts_with('-') && arg.len() > 1 {
            if own(&arg) {
                return args;
            }
            i += if takes_value.contains(&arg) { 2 } else { 1 };
            continue;
        }
        if subcommands.contains(&arg) {
            return args;
        }
        break;
    }
    if i < args.len() {
        args.insert(1, OsString::from("add"));
    }
    args
}

pub fn main() -> ExitCode {
    let args: Vec<OsString> = std::env::args_os().collect();
    if complete::answered(&args) {
        return ExitCode::SUCCESS;
    }
    let cli = match Cli::try_parse_from(queue_shorthand(args)) {
        Ok(cli) => cli,
        Err(e) => {
            let code = if e.use_stderr() {
                exit::USAGE
            } else {
                exit::OK
            };
            let _ = e.print();
            return ExitCode::from(code as u8);
        }
    };
    let code = if cli.help_llm {
        x_term::llm::print(include_str!("../../../docs/llm/xq.md"))
    } else {
        run(cli)
    };
    ExitCode::from(code.clamp(0, 255) as u8)
}

struct Out {
    quiet: bool,
    verbose: bool,
    theme: Theme,
}

impl Out {
    fn say(&self, line: &str) {
        if !self.quiet {
            println!("{line}");
        }
    }
}

fn run(mut cli: Cli) -> i32 {
    let choice: ColorChoice = match cli.color.parse() {
        Ok(c) => c,
        Err(e) => return error(&format!("--color: {e}"), exit::USAGE),
    };
    let out = Out {
        quiet: cli.quiet,
        verbose: cli.verbose,
        theme: Theme::detect(std::io::stdout().is_terminal(), choice, Some("XQ_COLORS")),
    };
    if !matches!(cli.command, Some(Cmd::Daemon)) {
        // A client on a closed pipe (xq | head) ends quietly, as other command-line tools do.
        // The daemon keeps Rust's default (ignored), so a client that goes away cannot end it.
        unsafe {
            libc::signal(libc::SIGPIPE, libc::SIG_DFL);
        }
    }
    let mut peer = cli.queue_host.take();
    if let Some(Cmd::Add(args)) = &mut cli.command
        && let Some(on) = &args.on
    {
        if peer.is_some() {
            return error("choose either --queue-host or --on", exit::USAGE);
        }
        if on != "any"
            && let Ok(Some(hosts)) = x_hosts::Hosts::load()
            && hosts
                .get(on)
                .is_some_and(|host| host.transport == x_hosts::Transport::Xsh)
        {
            peer = args.on.take();
        }
    }
    let paths = if let Some(peer) = peer {
        Queue::Peer(peer)
    } else {
        match Paths::new() {
            Ok(paths) => Queue::Local(paths),
            Err(e) => return error(&e, exit::CONFIG),
        }
    };
    let result = match (cli.command, cli.parallel) {
        (Some(_), Some(_)) => Err((
            "-j goes alone: xq -j 4, or xq -j GROUP=4".into(),
            exit::USAGE,
        )),
        (None, Some(spec)) => parallel(&paths, &out, &spec),
        (None, None) => match cli.max_total {
            Some(max) => ask(&paths, &Request::MaxTotal { max }).and_then(|r| done(&out, r)),
            None => list(&paths, &out, &cli.view, &[], &[]),
        },
        (Some(Cmd::List { view, group, jobs }), None) => {
            let mut view = view;
            view.json |= cli.view.json;
            list(&paths, &out, &view, &group, &jobs)
        }
        (Some(Cmd::Run(args)), None) => batches::run(&paths, &out, args),
        (Some(Cmd::Hosts { json, action }), None) => hosts::run(&paths, &out, json, action),
        (Some(Cmd::Top), None) => top::run(&paths, &out),
        (Some(Cmd::Status { short, waybar }), None) => search::status(&paths, &out, short, waybar),
        (Some(Cmd::Edit { job }), None) => search::edit(&paths, &out, &job),
        (Some(Cmd::History(args)), None) => search::history(&paths, &out, args),
        (
            Some(Cmd::Grep {
                pattern,
                jobs,
                ignore_case,
            }),
            None,
        ) => search::grep(&paths, &out, pattern, jobs, ignore_case),
        (Some(Cmd::Graph { jobs }), None) => batches::graph(&paths, &out, &jobs),
        (Some(Cmd::Timers { json, action }), None) => {
            use proto::TimerAction as Do;
            match action {
                None => timers::list(&paths, &out, json),
                Some(TimerCommand::Remove { names }) => {
                    timers::act(&paths, &out, names, Do::Remove)
                }
                Some(TimerCommand::Pause { names }) => timers::act(&paths, &out, names, Do::Pause),
                Some(TimerCommand::Resume { names }) => {
                    timers::act(&paths, &out, names, Do::Resume)
                }
                Some(TimerCommand::Run { names }) => timers::act(&paths, &out, names, Do::Run),
            }
        }
        (Some(Cmd::Daemon), None) => match paths {
            Queue::Local(paths) => daemon::run(paths)
                .map(|()| exit::OK)
                .map_err(|e| (e, exit::SOFTWARE)),
            Queue::Peer(_) => Err(("daemon starts a local queue".into(), exit::USAGE)),
        },
        (Some(Cmd::Service { action }), None) => match &paths {
            Queue::Local(paths) => service::run(paths, action, &out),
            Queue::Peer(_) => Err(("service manages this machine's daemon".into(), exit::USAGE)),
        },
        (Some(Cmd::Add(args)), None) => add(&paths, &out, *args),
        (
            Some(Cmd::Show {
                job,
                env,
                env_diff,
                reveal,
                json,
            }),
            None,
        ) => show(&paths, &out, &job, env, env_diff, reveal, json),
        (
            Some(Cmd::Log {
                job,
                follow,
                lines,
                progress,
                how,
            }),
            None,
        ) => json_progress(progress.as_deref()).and_then(|json| {
            if how.any() {
                apps::log_lines(&paths, &out, &job, &how, lines, follow)
            } else {
                log(&paths, &job, follow, lines, json)
            }
        }),
        (Some(Cmd::Start(args)), None) => apps::start(&paths, &out, *args),
        (Some(Cmd::Stop { names, all }), None) => apps::stop(&paths, &out, names, all),
        (Some(Cmd::Ps { json }), None) => apps::ps(&paths, &out, json),
        (
            Some(Cmd::Logs {
                names,
                follow,
                lines,
                how,
            }),
            None,
        ) => apps::logs(&paths, &out, &names, &how, lines, follow),
        (Some(Cmd::Up(args)), None) => apps::up(&paths, &out, args),
        (Some(Cmd::Down(args)), None) => apps::down(&paths, &out, args),
        (Some(Cmd::Env { job, set, reveal }), None) => apps::env(&paths, &job, &set, reveal),
        (Some(Cmd::Metrics { listen }), None) => apps::metrics(&paths, &out, listen.as_deref()),
        (Some(Cmd::Wait { jobs, progress }), None) => {
            json_progress(progress.as_deref()).and_then(|json| wait(&paths, &out, &jobs, json))
        }
        (Some(Cmd::Stats { by, since, json }), None) => {
            stats(&paths, &out, &by, since.as_deref(), json)
        }
        (Some(Cmd::Config { action }), None) => config_command(&out, &action),
        (Some(Cmd::Events { json }), None) => events(&paths, &out, json),
        (Some(cmd), None) => control(&paths, &out, cmd),
    };
    match result {
        Ok(code) => code,
        Err((message, code)) => error(&message, code),
    }
}

fn error(message: &str, code: i32) -> i32 {
    let theme = Theme::detect(
        std::io::stderr().is_terminal(),
        ColorChoice::Auto,
        Some("XQ_COLORS"),
    );
    for line in message.lines() {
        match line.strip_prefix("error: ") {
            Some(rest) => eprintln!("{} {rest}", theme.bold(Role::Error, "xq: error:")),
            None => eprintln!("{} {line}", theme.bold(Role::Error, "xq:")),
        }
    }
    code
}

type Outcome = Result<i32, (String, i32)>;

/// `--progress=WHEN`: whether to write the suite's events (only `json` does).
fn json_progress(value: Option<&str>) -> Result<bool, (String, i32)> {
    match value {
        None | Some("auto" | "always" | "never") => Ok(false),
        Some("json") => Ok(true),
        Some(other) => Err((
            format!("--progress {other}: give json, auto, always or never"),
            exit::USAGE,
        )),
    }
}

fn duration_ms(flag: &str, text: &str) -> Result<i64, (String, i32)> {
    x_time::parse_duration(text)
        .map(|d| d.as_millis() as i64)
        .map_err(|e| (format!("{flag} {text}: {e}"), exit::USAGE))
}

// ------------------------------------------------------------------------------------------- client

/// Connect and, if necessary, start the daemon using the caller's xq executable.
pub fn connect_with(
    paths: &Paths,
    executable: impl FnOnce() -> Result<std::path::PathBuf, (String, i32)>,
) -> Result<UnixStream, (String, i32)> {
    paths.check_socket().map_err(|e| (e, exit::CONFIG))?;
    version::meet(paths);
    if let Ok(stream) = UnixStream::connect(&paths.socket) {
        return Ok(stream);
    }
    start_daemon(paths, &executable()?)?;
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        match UnixStream::connect(&paths.socket) {
            Ok(stream) => return Ok(stream),
            Err(e) if Instant::now() > deadline => {
                return Err((
                    format!(
                        "the daemon did not start ({}: {e}); see {}",
                        paths.socket.display(),
                        paths.daemon_log().display()
                    ),
                    exit::UNAVAILABLE,
                ));
            }
            Err(_) => std::thread::sleep(Duration::from_millis(25)),
        }
    }
}

fn start_daemon(paths: &Paths, exe: &std::path::Path) -> Result<(), (String, i32)> {
    use std::os::unix::process::CommandExt;
    let fail = |e: std::io::Error| {
        (
            format!("could not start the daemon: {e}"),
            exit::UNAVAILABLE,
        )
    };
    logs::private_dir(&paths.state).map_err(fail)?;
    let log = logs::private_append(&paths.daemon_log()).map_err(fail)?;
    let mut cmd = std::process::Command::new(exe);
    // In the multicall binary (docs/portable.md) the tool is named by this variable.
    cmd.arg("daemon")
        .env("XCALIBUR_TOOL", "xq")
        .stdin(std::process::Stdio::null())
        .stdout(log.try_clone().map_err(fail)?)
        .stderr(log);
    // Its own session: it outlives this terminal. The daemon is reaped by init.
    unsafe {
        cmd.pre_exec(|| {
            libc::setsid();
            Ok(())
        });
    }
    cmd.spawn().map_err(fail)?;
    Ok(())
}

fn ask(paths: &Queue, request: &Request) -> Result<Response, (String, i32)> {
    let mut stream = paths.connect()?;
    if paths.local() {
        version::may_send(request)?;
    }
    let io = |e: std::io::Error| (format!("talking to the daemon: {e}"), exit::UNAVAILABLE);
    proto::send(&mut stream, request).map_err(io)?;
    match proto::receive::<Response>(&mut stream).map_err(io)? {
        Response::Error { message, code } => Err((message, code)),
        response => Ok(response),
    }
}

fn unexpected(r: Response) -> (String, i32) {
    (format!("the daemon answered {r:?}"), exit::PROTOCOL)
}

/// Job references to ids (the daemon knows the names).
fn resolve(paths: &Queue, refs: &[String]) -> Result<Vec<i64>, (String, i32)> {
    match ask(
        paths,
        &Request::Resolve {
            refs: refs.to_vec(),
            unfinished: false,
        },
    )? {
        Response::Ids { ids } => Ok(ids),
        r => Err(unexpected(r)),
    }
}

/// Exit codes that some jobs must end with.
type Codes = Vec<(i64, i32)>;

/// `--after`: the jobs, and the exit codes that some of them must end with.
fn after(paths: &Queue, refs: &[String]) -> Result<(Vec<i64>, Codes), (String, i32)> {
    let mut ids = Vec::new();
    let mut codes = Vec::new();
    for text in refs {
        let (name, code) = match text.rsplit_once(":exit=") {
            Some((name, code)) => {
                let code = code.parse::<i32>().map_err(|_| {
                    let text = format!("--after {text}: give an exit code, as 3:exit=2");
                    (text, exit::USAGE)
                })?;
                (name, Some(code))
            }
            None => (text.as_str(), None),
        };
        let request = Request::Resolve {
            refs: vec![name.into()],
            unfinished: true,
        };
        let found = match ask(paths, &request) {
            Ok(Response::Ids { ids }) => ids,
            Ok(r) => return Err(unexpected(r)),
            Err((m, _)) => return Err((format!("--after: {m}"), exit::USAGE)),
        };
        codes.extend(
            code.iter()
                .flat_map(|code| found.iter().map(|id| (*id, *code))),
        );
        ids.extend(found);
    }
    ids.sort_unstable();
    ids.dedup();
    Ok((ids, codes))
}

fn jobs_by_ids(paths: &Queue, ids: &[i64]) -> Result<Vec<Job>, (String, i32)> {
    match ask(paths, &Request::Jobs { ids: ids.to_vec() })? {
        Response::Jobs { jobs } => Ok(jobs),
        r => Err(unexpected(r)),
    }
}

struct Detail {
    job: Job,
    log: PathBuf,
    log_bytes: Option<u64>,
    attempts: Vec<Attempt>,
    deps: Vec<(i64, Option<State>)>,
}

fn get(paths: &Queue, reference: &str, env: bool) -> Result<Detail, (String, i32)> {
    match ask(
        paths,
        &Request::Get {
            reference: reference.into(),
            env,
        },
    )? {
        Response::Job {
            job,
            log,
            log_bytes,
            attempts,
            deps,
        } => Ok(Detail {
            job: *job,
            log,
            log_bytes,
            attempts,
            deps,
        }),
        r => Err(unexpected(r)),
    }
}

/// `NAME=VALUE`.
fn pair(text: &str) -> Result<(&str, &str), (String, i32)> {
    text.split_once('=')
        .filter(|(name, _)| !name.is_empty())
        // Without what was given: it may be a secret.
        .ok_or_else(|| ("give a variable as NAME=VALUE".into(), exit::USAGE))
}

/// The folder a job added now runs in.
fn folder() -> Result<Vec<u8>, (String, i32)> {
    std::env::current_dir()
        .map(|dir| dir.into_os_string().into_vec())
        .map_err(|e| (format!("the current folder: {e}"), exit::NO_INPUT))
}

/// The environment of a job added now, with `-e`'s variables. One for another machine's queue has
/// only those.
fn environment(local: bool, given: &[String]) -> Result<ledger::Variables, (String, i32)> {
    let mut env = if local { job_environment() } else { Vec::new() };
    for text in given {
        let (name, value) = pair(text)?;
        if local {
            set_variable(&mut env, name, value);
        } else {
            env.retain(|(k, _)| k != name.as_bytes());
            env.push((name.into(), value.into()));
        }
    }
    Ok(env)
}

/// Sets a variable as `-e` does: passed to another host too, and kept even if excluded.
fn set_variable(env: &mut Vec<(Vec<u8>, Vec<u8>)>, name: &str, value: &str) {
    let marker = format!("{}{name}", remote::PASS).into_bytes();
    env.retain(|(k, _)| k != name.as_bytes() && *k != marker);
    env.push((name.into(), value.into()));
    env.push((marker, value.into()));
}

/// A command as the ledger keeps it: its words, or one line for /bin/sh.
fn words(shell: bool, command: Vec<OsString>) -> Vec<Vec<u8>> {
    let words: Vec<Vec<u8>> = command.into_iter().map(OsString::into_vec).collect();
    if shell {
        vec![words.join(&b' ')]
    } else {
        words
    }
}

fn add(paths: &Queue, out: &Out, args: AddArgs) -> Outcome {
    let cwd = folder()?;
    let env = environment(paths.local(), &args.env)?;
    let batch = args.name.clone();
    let batch = batch.unwrap_or_else(|| batches::name_of(&args.command));
    let argv = words(args.shell, args.command);
    let start_at_ms = match &args.at {
        None => None,
        Some(text) => Some(at(text)?),
    };
    let after_any = !args.after_any.is_empty();
    let after_refs = if after_any {
        &args.after_any
    } else {
        &args.after
    };
    let (after, after_exit) = after(paths, after_refs)?;
    if after_any && !after_exit.is_empty() {
        return Err((
            "--after-any takes any end; :exit= goes with --after".into(),
            exit::USAGE,
        ));
    }
    let rule = match (&args.every, &args.cron) {
        (None, None) => None,
        (every, cron) => Some(timers::Rule {
            every_ms: every
                .as_ref()
                .map(|text| duration_ms("--every", text))
                .transpose()?,
            cron: cron.clone(),
            overlap: timers::Overlap::parse(&args.overlap).unwrap_or_default(),
            catch_up: args.catch_up,
        }),
    };
    let each = !args.each.is_empty() || args.each_line;
    if rule.is_some() && (each || !after.is_empty() || args.wait || args.follow) {
        return Err((
            "--every and --cron go without --each, --after, -w and -f".into(),
            exit::USAGE,
        ));
    }
    if rule.is_none() && args.catch_up {
        return Err(("--catch-up goes with --every or --cron".into(), exit::USAGE));
    }
    if args.xdis && !each {
        return Err(("--xdis goes with --each or --each-line".into(), exit::USAGE));
    }
    if each && (args.follow || !args.run.watch.is_empty()) {
        return Err(("--each goes without -f and --watch".into(), exit::USAGE));
    }
    let timeout_ms = match &args.timeout {
        Some(text) => Some(duration_ms("--timeout", text)?),
        None => None,
    };
    let retry = Retry {
        retries: args.retry,
        delay_ms: match &args.retry_delay {
            Some(text) => duration_ms("--retry-delay", text)?,
            None => 0,
        },
        backoff: args.backoff,
        on: args.retry_on.clone(),
    };
    if let Some(on) = &retry.on {
        for word in on.split(',').map(str::trim) {
            if !matches!(word, "signal" | "timeout") && word.parse::<i32>().is_err() {
                return Err((
                    format!("--retry-on {word}: give exit codes, signal or timeout"),
                    exit::USAGE,
                ));
            }
        }
    }
    if let Some(name) = &args.name {
        ledger::valid_name(name).map_err(|e| (e, exit::USAGE))?;
    }
    let mut spec = args.limits.spec()?;
    args.run.apply(&mut spec, args.name.as_deref())?;
    let watched = spec.service.is_some();
    if watched && rule.is_some() {
        return Err((
            "--watch goes without --every and --cron".into(),
            exit::USAGE,
        ));
    }
    spec.after_exit = after_exit;
    spec.window = args.window;
    spec.window_stop = args.window_stop;
    let folder = PathBuf::from(OsString::from_vec(cwd.clone()));
    for text in &args.when {
        let conditions = when::conditions(text, &folder);
        spec.when
            .extend(conditions.map_err(|e| (format!("--{e}"), exit::USAGE))?);
    }
    spec.progress_regex = args.progress_regex;
    let relative = |option: &str, paths: &[String]| -> Result<Vec<String>, (String, i32)> {
        let one = |path: &String| spec::Files::relative(&folder, path);
        let all: Result<_, _> = paths.iter().map(one).collect();
        all.map_err(|e| (format!("{option} {e}"), exit::USAGE))
    };
    spec.files = spec::Files {
        send: relative("--in", &args.send)?,
        bring: relative("--out", &args.bring)?,
        changes: args.changes,
    };
    if !spec.files.is_empty() && !paths.local() {
        let text = "--in, --out and --changes: use --on, not --queue-host";
        return Err((text.into(), exit::USAGE));
    }
    if let Some(file) = args.stdin.as_ref().filter(|f| *f != "-") {
        let file = folder.join(file);
        if paths.local()
            && let Err(e) = std::fs::File::open(&file)
        {
            return Err((format!("--stdin {}: {e}", file.display()), exit::NO_INPUT));
        }
        let text = file.to_str().ok_or_else(|| {
            let text = "--stdin: the file's path is not UTF-8";
            (text.to_string(), exit::USAGE)
        })?;
        spec.stdin = Some(text.into());
    }
    spec.check().map_err(|e| (format!("--{e}"), exit::USAGE))?;
    let once = rule.is_none() && !each && !watched;
    let asked = args.stdin.as_deref() == Some("-");
    if asked && !once {
        let text =
            "--stdin - gives one job its input; --every, --cron, --each and --watch take a file";
        return Err((text.into(), exit::USAGE));
    }
    let saved = match paths {
        Queue::Local(paths) if asked || (args.stdin.is_none() && once && input::given()) => {
            spec.input = Some(input::save(paths)?);
            Some((paths, spec.input.clone().unwrap_or_default()))
        }
        _ if asked => {
            let text = "--stdin -: save the input in a file there, and give its path";
            return Err((text.into(), exit::USAGE));
        }
        _ => None,
    };
    let named = args.group.is_some();
    let group = args.group.unwrap_or_else(|| {
        let run = xdis::is_run(&argv, args.shell) && spec.service.is_none();
        if run { xdis::GROUP } else { "default" }.into()
    });
    let mut job = NewJob {
        group,
        name: args.name,
        label: args.label,
        shell: args.shell,
        argv,
        cwd,
        env,
        start_at_ms,
        after,
        after_any,
        retry_interrupted: args.retry_interrupted,
        on: args.on,
        priority: args.priority,
        immediate: args.now,
        timeout_ms,
        retry,
        hooks: Hooks {
            on_success: args.on_success,
            on_failure: args.on_failure,
            on_finish: args.on_finish,
        },
        notify: args.notify,
        spec,
    };
    if let Some(rule) = rule {
        return timers::add(paths, out, rule, job);
    }
    let mut saved = saved;
    if each {
        let Queue::Local(own) = paths else {
            return Err(("--each queues on this machine only".into(), exit::USAGE));
        };
        let items = batches::items(&args.each, args.each_line)?;
        if !args.xdis && items.len() <= batches::MOST {
            let jobs = batches::each(&job, items);
            return batches::submit(paths, out, batch, jobs, args.wait);
        }
        let n = items.len();
        let list = batches::one_run(&mut job, &items).map_err(|e| {
            let text = format!("{n} items as one xdis run: this goes without {e}");
            (text, exit::USAGE)
        })?;
        if !named {
            job.group = xdis::GROUP.into();
        }
        if job.label.is_none() {
            job.label = Some(format!("{batch}: {n} items"));
        }
        let name = input::save_bytes(own, &list)?;
        job.spec.input = Some(name.clone());
        saved = Some((own, name));
        if !out.quiet {
            eprintln!("xq: {n} items go to xdis as one run");
        }
    }
    let job = Box::new(job);
    let request = if paths.local() {
        Request::Add { job }
    } else {
        Request::AddRemote { job }
    };
    let answer = ask(paths, &request);
    if let (Err(_), Some((paths, name))) = (&answer, &saved) {
        input::discard(paths, name);
    }
    let Response::Added { id } = answer? else {
        return Err(("the daemon did not say the job's id".into(), exit::PROTOCOL));
    };
    if args.wait || args.follow {
        // stdout is the job's (with -f) or nothing: the id goes to stderr.
        if !out.quiet {
            eprintln!("xq: job {id} queued");
        }
        let id = id.to_string();
        return if args.follow {
            log(paths, &id, true, None, false)
        } else {
            wait(paths, out, &[id], false)
        };
    }
    // Only the id on a pipe, for `id=$(xq add …)`.
    if std::io::stdout().is_terminal() && !out.quiet {
        let when = start_at_ms
            .map(|ms| format!(", not before {}", time_text(ms)))
            .unwrap_or_default();
        let when = if watched {
            format!("{when}, and again after each change (xq ps lists it)")
        } else {
            when
        };
        println!(
            "job {} queued{when}",
            out.theme.bold(Role::Strong, &id.to_string())
        );
    } else if !out.quiet {
        println!("{id}");
    }
    Ok(exit::OK)
}

/// `--at`: a time today or later, or a delay.
pub fn at(text: &str) -> Result<i64, (String, i32)> {
    let now = x_time::now();
    match x_time::parse(text, &now) {
        Ok(x_time::When::At(time)) => Ok(time.timestamp().as_millisecond()),
        Ok(x_time::When::After(d)) => Ok(x_time::after(&now, d).timestamp().as_millisecond()),
        Ok(x_time::When::Every(_)) => Err((
            "--at takes one time; for a repeat, --every 1h or --cron".into(),
            exit::USAGE,
        )),
        Err(e) => Err((format!("--at {text}: {e}"), exit::USAGE)),
    }
}

/// Capture the submitting user's environment as used by jobs.
pub fn job_environment() -> Vec<(Vec<u8>, Vec<u8>)> {
    // The multicall binary's variable names the client, not the job's tool.
    std::env::vars_os()
        .filter(|(k, _)| k != "XCALIBUR_TOOL")
        .map(|(k, v)| (k.into_vec(), v.into_vec()))
        .collect()
}

/// `--since`: a duration back from now (2d), or a time.
fn since(text: &str) -> Result<i64, (String, i32)> {
    if let Ok(d) = x_time::parse_duration(text) {
        return Ok(daemon::now_ms() - d.as_millis() as i64);
    }
    let now = x_time::now();
    match x_time::parse(text, &now) {
        Ok(x_time::When::At(time)) => {
            let ms = time.timestamp().as_millisecond();
            // `18:00` later today means yesterday's.
            Ok(if ms > daemon::now_ms() {
                ms - 86_400_000
            } else {
                ms
            })
        }
        Ok(x_time::When::After(d)) => Ok(daemon::now_ms() - d.as_millis() as i64),
        _ => Err((
            format!("--since {text}: give a duration (2d) or a time"),
            exit::USAGE,
        )),
    }
}

fn parallel(paths: &Queue, out: &Out, spec: &str) -> Outcome {
    let (group, n) = match spec.split_once('=') {
        Some((g, n)) => (g.to_string(), n),
        None => ("default".to_string(), spec),
    };
    let slots: u32 = n
        .parse()
        .ok()
        .filter(|&n| n >= 1)
        .ok_or_else(|| (format!("-j {spec}: give a number from 1"), exit::USAGE))?;
    done(out, ask(paths, &Request::Parallel { group, slots })?)
}

fn done(out: &Out, response: Response) -> Outcome {
    match response {
        Response::Done { lines } => {
            for line in lines {
                out.say(&line);
            }
            Ok(exit::OK)
        }
        r => Err(unexpected(r)),
    }
}

fn control(paths: &Queue, out: &Out, cmd: Cmd) -> Outcome {
    let request = match cmd {
        Cmd::Pause { jobs, group } => Request::Pause { refs: jobs, group },
        Cmd::Resume { jobs, group } => Request::Resume { refs: jobs, group },
        Cmd::Kill { jobs, all } => Request::Kill { refs: jobs, all },
        Cmd::Restart { jobs, failed } => Request::Restart { refs: jobs, failed },
        Cmd::Remove { jobs } => Request::Remove { refs: jobs },
        Cmd::Clean { all } => Request::Clean { all },
        Cmd::Reload { names } if names.is_empty() => Request::Reload,
        Cmd::Reload { names } => Request::ReloadServices { refs: names },
        Cmd::Signal { job, signal } => Request::Signal {
            refs: vec![job],
            signal,
        },
        Cmd::First { job } => Request::First { reference: job },
        Cmd::Move {
            job,
            before,
            after,
            group,
        } => Request::Move {
            reference: job,
            before,
            after,
            group,
        },
        Cmd::Bump { job } => Request::Move {
            reference: job,
            before: None,
            after: None,
            group: None,
        },
        Cmd::Priority { job, value } => {
            let relative = value.starts_with(['+', '-']);
            let n: i64 = value
                .trim_start_matches('+')
                .parse()
                .map_err(|_| (format!("priority {value}: give N, +N or -N"), exit::USAGE))?;
            Request::Priority {
                reference: job,
                value: n,
                relative,
            }
        }
        Cmd::Shutdown { force } => {
            if let Queue::Local(paths) = paths
                && UnixStream::connect(&paths.socket).is_err()
            {
                out.say("the daemon is not running");
                return Ok(exit::OK);
            }
            Request::Shutdown { force }
        }
        _ => unreachable!("handled in run"),
    };
    done(out, ask(paths, &request)?)
}

// ------------------------------------------------------------------------------------------- queue

fn time_text(ms: i64) -> String {
    let now = x_time::now();
    match x_time::jiff::Timestamp::from_millisecond(ms) {
        Ok(t) => x_time::format_time(&t.to_zoned(now.time_zone().clone()), &now),
        Err(_) => "?".into(),
    }
}

/// A duration someone set (`--timeout`, `--retry-delay`): `1h`, `30s`, `300ms`.
fn setting(ms: i64) -> String {
    if ms < 1000 {
        format!("{}ms", ms.max(0))
    } else {
        x_time::format_short(Duration::from_millis(ms as u64))
    }
}

fn elapsed(ms: i64) -> String {
    x_term::fmt::elapsed(Duration::from_millis(ms.max(0) as u64))
}

fn state_role(state: State) -> Role {
    match state {
        State::Running => Role::Accent,
        State::Succeeded => Role::Done,
        State::Failed | State::Blocked | State::TimedOut => Role::Error,
        State::Killed | State::Interrupted | State::Paused => Role::Warning,
        State::Queued => Role::Muted,
    }
}

/// What the STATE column says: the state, with why a queued job waits or how one ended.
fn state_text(job: &Job) -> String {
    match job.state {
        State::Queued => match &job.why {
            Some(Why::After { id }) => format!("queued (after {id})"),
            Some(Why::At { ms }) => format!("queued (at {})", time_text(*ms)),
            Some(Why::Retry { failure, of, ms }) => {
                format!("queued (retry {failure}/{of} at {})", time_text(*ms))
            }
            Some(Why::GroupPaused) => "queued (paused)".into(),
            Some(Why::HostsFull) => "queued (hosts full)".into(),
            Some(Why::HostsDrained) => "queued (host drained)".into(),
            Some(Why::Window { ms }) => format!("queued (from {})", time_text(*ms)),
            Some(Why::When { condition, .. }) => format!("queued ({condition})"),
            Some(Why::Resources { .. }) => "queued (needs room)".into(),
            Some(Why::Pressure { .. }) => "queued (pressure)".into(),
            Some(Why::Change) => "waiting for a change".into(),
            _ => "queued".into(),
        },
        State::Failed => match (job.exit_code, job.signal) {
            _ if job.reason.is_some() => {
                format!("failed ({})", job.reason.as_deref().unwrap_or_default())
            }
            (Some(code), _) => format!("failed ({code})"),
            (None, Some(sig)) => format!("failed (signal {sig})"),
            _ => "failed".into(),
        },
        State::TimedOut => "timed out".into(),
        State::Running if job.progress.is_some() => {
            let progress = job.progress.clone().unwrap_or_default();
            let left = progress.eta_ms.filter(|ms| *ms > 0);
            let left = left.map_or_else(String::new, |ms| format!(", {} left", elapsed(ms)));
            format!("running {:.0}%{left}", progress.percent.floor())
        }
        state => state.name().into(),
    }
}

/// Why a queued job waits, in a sentence (`xq show`).
fn why_text(why: &Why) -> String {
    match why {
        Why::After { id } => format!("for job {id} to finish"),
        Why::At { ms } => format!("until {}", time_text(*ms)),
        Why::Retry { failure, of, ms } => {
            format!("to retry ({failure} of {of}) at {}", time_text(*ms))
        }
        Why::GroupPaused => "for its group to be resumed (xq resume)".into(),
        Why::GroupFull { running, slots } => {
            format!("for a slot: its group runs {running} of {slots} (xq -j)")
        }
        Why::Behind { ahead } => format!("behind {ahead} other job(s) in its group"),
        Why::HostsFull => "for room on a host that answers (xq hosts)".into(),
        Why::HostsDrained => "for a host to take jobs again (xq hosts resume)".into(),
        Why::HostsAsked => "for the hosts to say how busy they are".into(),
        Why::Total { running, max } => {
            format!("for a slot: {running} of {max} jobs run in all (xq --max-total)")
        }
        Why::Window { ms } => format!("until {}, when its window opens", time_text(*ms)),
        Why::When { condition, detail } => format!("for {condition} ({detail})"),
        Why::Resources { lacks } => format!("for {lacks}"),
        Why::Pressure { detail } => format!("for the machine: {detail}"),
        Why::Change => "for a watched file to change".into(),
    }
}

const COLUMNS: [&str; 9] = [
    "id", "name", "state", "pri", "group", "host", "start", "time", "cmd",
];

/// How a job is called: its name, or its place in its batch.
fn shown_name(job: &Job) -> Option<String> {
    let batched = || {
        let (batch, task) = (job.spec.batch?, job.spec.task.as_ref()?);
        Some(format!("%{batch}/{task}"))
    };
    job.name.clone().or_else(batched)
}

fn list(paths: &Queue, out: &Out, view: &ViewArgs, groups: &[String], refs: &[String]) -> Outcome {
    for state in &view.state {
        if State::parse(state).is_none() {
            return Err((format!("--state {state}: not a state"), exit::USAGE));
        }
    }
    for column in &view.format {
        if !COLUMNS.contains(&column.as_str()) {
            return Err((
                format!("--format {column}: give some of {}", COLUMNS.join(",")),
                exit::USAGE,
            ));
        }
    }
    let since_ms = match &view.since {
        Some(text) => Some(since(text)?),
        None if view.all => None,
        None => Some(daemon::now_ms() - RECENT.as_millis() as i64),
    };
    let ids = if refs.is_empty() {
        None
    } else {
        Some(resolve(paths, refs)?)
    };
    let request = Request::List {
        since_ms,
        all: view.all,
        ids,
    };
    let Some(every) = view.watch else {
        let text = queue_text(paths, out, view, groups, &request)?;
        print!("{text}");
        return Ok(exit::OK);
    };
    if !(0.1..=86_400.0).contains(&every) {
        return Err(("--watch: give seconds from 0.1".into(), exit::USAGE));
    }
    loop {
        let text = queue_text(paths, out, view, groups, &request)?;
        let stamp = out.theme.paint(
            Role::Muted,
            &format!("every {every}s: xq   {}\n", time_text(daemon::now_ms())),
        );
        print!("\x1b[H\x1b[2J{stamp}{text}");
        let _ = std::io::stdout().flush();
        std::thread::sleep(Duration::from_secs_f64(every));
    }
}

fn queue_text(
    paths: &Queue,
    out: &Out,
    view: &ViewArgs,
    group_filter: &[String],
    request: &Request,
) -> Result<String, (String, i32)> {
    let Response::Queue {
        mut jobs,
        groups,
        hosts,
        folded,
        services,
        batches,
        max_total,
        ..
    } = ask(paths, request)?
    else {
        return Err(("the daemon sent no queue".into(), exit::PROTOCOL));
    };
    jobs.retain(|j| {
        (view.state.is_empty() || view.state.iter().any(|s| s == j.state.name()))
            && (group_filter.is_empty() || group_filter.contains(&j.group))
    });
    // Ended and running jobs as they came, then the queue in the order it will start.
    jobs.sort_by_key(|j| {
        if j.state == State::Queued {
            (1, j.start_key())
        } else {
            (0, (std::cmp::Reverse(0), j.id, 0))
        }
    });
    if view.json {
        let jobs: Vec<serde_json::Value> = jobs.iter().map(job_json).collect();
        let value = serde_json::json!({
            "jobs": jobs, "groups": groups, "hosts": hosts, "folded": folded,
            "services": services, "batches": batches, "max_total": max_total,
        });
        return Ok(format!("{value}\n"));
    }
    let theme = &out.theme;
    let mut text = String::new();
    let paused = groups.iter().any(|g| g.paused);
    // A batch is one line, unless its jobs were asked for.
    let whole = matches!(request, Request::List { ids: None, .. }) && view.state.is_empty();
    let batches: Vec<ledger::Batch> = batches
        .into_iter()
        .filter(|b| whole && jobs.iter().any(|j| j.spec.batch == Some(b.id)))
        .collect();
    jobs.retain(|j| !whole || !batches.iter().any(|b| j.spec.batch == Some(b.id)));
    if max_total > 0 && !out.quiet {
        text += &theme.paint(Role::Muted, &format!("in all: {max_total} at once"));
        text.push('\n');
    }
    if !out.quiet
        && (groups.len() > 1 || groups.iter().any(|g| g.slots != 1) || paused || out.verbose)
    {
        let list: Vec<String> = groups
            .iter()
            .map(|g| {
                format!(
                    "{} {}{}",
                    g.name,
                    g.slots,
                    if g.paused { " (paused)" } else { "" }
                )
            })
            .collect();
        text += &theme.paint(Role::Muted, &format!("groups: {}", list.join(", ")));
        text.push('\n');
    }
    if out.verbose && !hosts.is_empty() {
        let list: Vec<String> = hosts
            .iter()
            .map(|h| format!("{} {}/{}", h.name, h.running, h.slots))
            .collect();
        text += &theme.paint(Role::Muted, &format!("hosts: {}", list.join(", ")));
        text.push('\n');
    }
    if !services.is_empty() && !out.quiet {
        let list: Vec<String> = services.iter().map(|(s, n)| format!("{n} {s}")).collect();
        let line = format!("services: {} (xq ps)", list.join(", "));
        text += &theme.paint(Role::Muted, &line);
        text.push('\n');
    }
    let folded_total: u64 = folded.values().sum();
    if folded_total > 0 && !out.quiet {
        text += &theme.paint(Role::Muted, &folded_line(&folded, folded_total));
        text.push('\n');
    }
    if jobs.is_empty() && batches.is_empty() {
        if !out.quiet {
            let empty = if view.state.is_empty() && group_filter.is_empty() {
                "the queue is empty: xq COMMAND queues one"
            } else {
                "no jobs match"
            };
            text += &theme.paint(Role::Muted, empty);
            text.push('\n');
        }
        return Ok(text);
    }
    let columns: Vec<&str> = if view.format.is_empty() {
        let mut c = vec!["id"];
        if !batches.is_empty() || jobs.iter().any(|j| shown_name(j).is_some()) {
            c.push("name");
        }
        c.push("state");
        if jobs.iter().any(|j| j.priority != 0) {
            c.push("pri");
        }
        if groups.len() > 1 {
            c.push("group");
        }
        if jobs.iter().any(|j| j.host.is_some() || j.on.is_some()) {
            c.push("host");
        }
        c.extend(["start", "time", "cmd"]);
        c
    } else {
        view.format.iter().map(String::as_str).collect()
    };
    let now = daemon::now_ms();
    let cell = |job: &Job, column: &str| -> (Role, String) {
        match column {
            "id" => (Role::Strong, job.id.to_string()),
            "name" => (Role::Strong, shown_name(job).unwrap_or_else(|| "-".into())),
            "state" => (state_role(job.state), state_text(job)),
            "pri" => (Role::Muted, job.priority.to_string()),
            "group" => (Role::Muted, job.group.clone()),
            "host" => (
                Role::Muted,
                job.host
                    .clone()
                    .or_else(|| job.on.clone())
                    .unwrap_or_else(|| "-".into()),
            ),
            "start" => (
                Role::Time,
                job.started_ms.map_or_else(|| "-".into(), time_text),
            ),
            "time" => (
                Role::Time,
                job.started_ms.map_or_else(
                    || "-".into(),
                    |s| elapsed(job.finished_ms.unwrap_or(now) - s),
                ),
            ),
            _ => (
                Role::Strong,
                match &job.label {
                    Some(label) => format!("{label}: {}", job.command_line()),
                    None => job.command_line(),
                },
            ),
        }
    };
    let batch_cell = |batch: &ledger::Batch, column: &str| -> (Role, String) {
        let count = |state: State| batch.counts.get(state.name()).copied().unwrap_or(0);
        let total: u64 = batch.counts.values().sum();
        let live = count(State::Queued) + count(State::Running) + count(State::Paused) > 0;
        let bad = State::ALL.iter().any(|s| s.bad() && count(*s) > 0);
        match column {
            "id" => (Role::Strong, format!("%{}", batch.id)),
            "name" => (Role::Strong, batch.name.clone()),
            "state" => (
                match (bad, live) {
                    (true, _) => Role::Error,
                    (_, true) => Role::Accent,
                    _ => Role::Done,
                },
                batches::progress(&batch.counts),
            ),
            "start" => (
                Role::Time,
                batch.started_ms.map_or_else(|| "-".into(), time_text),
            ),
            "time" => (
                Role::Time,
                batch.started_ms.map_or_else(
                    || "-".into(),
                    |s| {
                        let end = batch.finished_ms.filter(|_| !live).unwrap_or(now);
                        elapsed(end - s)
                    },
                ),
            ),
            "cmd" => (
                Role::Strong,
                format!("{total} jobs (xq list %{})", batch.id),
            ),
            _ => (Role::Muted, "-".into()),
        }
    };
    let rows: Vec<Vec<(Role, String)>> = batches
        .iter()
        .map(|batch| columns.iter().map(|c| batch_cell(batch, c)).collect())
        .chain(
            jobs.iter()
                .map(|job| columns.iter().map(|c| cell(job, c)).collect()),
        )
        .collect();
    let header: Vec<String> = columns
        .iter()
        .map(|c| {
            if *c == "cmd" {
                "COMMAND".into()
            } else {
                c.to_uppercase()
            }
        })
        .collect();
    let header: Vec<&str> = header.iter().map(String::as_str).collect();
    Ok(text + &table(out, &header, rows))
}

/// A table for the terminal. The last column takes what room is left; commands are not painted.
fn table(out: &Out, header: &[&str], rows: Vec<Vec<(Role, String)>>) -> String {
    let theme = &out.theme;
    let mut text = String::new();
    let n = header.len();
    let mut widths: Vec<usize> = header.iter().map(|h| h.len()).collect();
    for row in &rows {
        for (i, (_, t)) in row.iter().enumerate() {
            widths[i] = widths[i].max(x_term::text::width(t));
        }
    }
    let total = if std::io::stdout().is_terminal() {
        x_term::live::terminal_size().0
    } else {
        usize::MAX
    };
    let used: usize = widths[..n - 1].iter().map(|w| w + 2).sum();
    let room = total.saturating_sub(used).max(20);
    let head: Vec<String> = header
        .iter()
        .enumerate()
        .map(|(i, h)| {
            if i + 1 < n {
                x_term::text::pad(h, widths[i])
            } else {
                h.to_string()
            }
        })
        .collect();
    text += &theme.paint(Role::Muted, head.join("  ").trim_end());
    text.push('\n');
    for row in rows {
        let cells: Vec<String> = row
            .into_iter()
            .enumerate()
            .map(|(i, (role, cell))| {
                if i + 1 == n {
                    let cell = x_term::text::truncate(&cell, room, theme.ellipsis());
                    if header[i] == "COMMAND" {
                        cell
                    } else {
                        theme.paint(role, &cell)
                    }
                } else {
                    x_term::text::pad(&theme.paint(role, &cell), widths[i])
                }
            })
            .collect();
        text += cells.join("  ").trim_end();
        text.push('\n');
    }
    text
}

/// The line that stands for the finished jobs the default view leaves out.
fn folded_line(folded: &BTreeMap<String, u64>, total: u64) -> String {
    let mut parts: Vec<(u64, String)> = folded
        .iter()
        .map(|(state, n)| (*n, format!("{n} {}", state.replace('_', " "))))
        .collect();
    parts.sort_by_key(|p| std::cmp::Reverse(p.0));
    let parts: Vec<String> = parts.into_iter().map(|(_, p)| p).collect();
    format!(
        "{total} job{} ended over a day ago: {} (xq --all)",
        if total == 1 { "" } else { "s" },
        parts.join(", ")
    )
}

/// A job for `--json`: words and folders as text (bytes that are not UTF-8 become U+FFFD).
fn job_json(job: &Job) -> serde_json::Value {
    let text = |b: &[u8]| String::from_utf8_lossy(b).into_owned();
    serde_json::json!({
        "id": job.id,
        "name": job.name,
        "state": job.state,
        "group": job.group,
        "label": job.label,
        "command": job.command_line(),
        "argv": job.argv.iter().map(|a| text(a)).collect::<Vec<_>>(),
        "shell": job.shell,
        "cwd": text(&job.cwd),
        "priority": job.priority,
        "position": job.position,
        "now": job.immediate,
        "added_ms": job.added_ms,
        "start_at_ms": job.start_at_ms,
        "pid": job.pid,
        "started_ms": job.started_ms,
        "finished_ms": job.finished_ms,
        "exit_code": job.exit_code,
        "signal": job.signal,
        "after": job.after,
        "after_any": job.after_any,
        "retry_interrupted": job.retry_interrupted,
        "on": job.on,
        "host": job.host,
        "attempts": job.attempts,
        "timeout_ms": job.timeout_ms,
        "retry": job.retry,
        "failures": job.failures,
        "hooks": job.hooks,
        "notify": job.notify,
        "limits": job.spec.limits,
        "needs": job.spec.needs,
        "granted": job.granted,
        "usage": job.usage,
        "reason": job.reason,
        "batch": job.spec.batch,
        "task": job.spec.task,
        "when": job.spec.when,
        "window": job.spec.window,
        "window_stop": job.spec.window_stop,
        "stop_signal": job.spec.stop_signal,
        "stop_timeout_ms": job.spec.stop_timeout_ms,
        "env_files": job.spec.env_files,
        "env_pass": job.spec.env_pass,
        "why": job.why,
        "progress": job.progress,
        "stdin": job.spec.stdin,
    })
}

// -------------------------------------------------------------------------------------------- show

/// The saved environment as `show` prints it: masked where the name looks secret, unless
/// `reveal`. `-e` markers are left out.
fn shown_env(job: &Job, reveal: bool) -> Vec<(String, String)> {
    let config = config::load_or_default();
    let mut env: Vec<(String, String)> = job
        .env
        .iter()
        .filter(|(k, _)| !k.starts_with(remote::PASS.as_bytes()))
        .map(|(k, v)| {
            let k = String::from_utf8_lossy(k).into_owned();
            let v = if !reveal && config::sensitive(&k, &config) {
                "****".to_string()
            } else {
                String::from_utf8_lossy(v).into_owned()
            };
            (k, v)
        })
        .collect();
    env.sort();
    env
}

fn show(
    paths: &Queue,
    out: &Out,
    reference: &str,
    env: bool,
    env_diff: bool,
    reveal: bool,
    json: bool,
) -> Outcome {
    let detail = get(paths, reference, env || env_diff || json)?;
    let job = &detail.job;
    let saved = shown_env(job, reveal);
    let log_size = detail.log_bytes.unwrap_or_else(|| {
        if paths.local() {
            std::fs::metadata(&detail.log).map_or(0, |m| m.len())
                + std::fs::metadata(logs::older(&detail.log)).map_or(0, |m| m.len())
        } else {
            0
        }
    });
    if json {
        let mut value = job_json(job);
        value["log"] = detail.log.display().to_string().into();
        value["log_bytes"] = log_size.into();
        value["attempt_ends"] = serde_json::to_value(&detail.attempts).unwrap_or_default();
        value["deps"] = detail
            .deps
            .iter()
            .map(|(id, s)| serde_json::json!({ "id": id, "state": s }))
            .collect();
        value["env"] = saved
            .iter()
            .map(|(k, v)| (k.clone(), serde_json::Value::from(v.clone())))
            .collect::<serde_json::Map<_, _>>()
            .into();
        println!("{value}");
        return Ok(exit::OK);
    }
    if env_diff {
        let mine: BTreeMap<String, String> = std::env::vars_os()
            .filter(|(k, _)| k != "XCALIBUR_TOOL")
            .map(|(k, v)| {
                (
                    k.to_string_lossy().into_owned(),
                    v.to_string_lossy().into_owned(),
                )
            })
            .collect();
        let config = config::load_or_default();
        let theirs: BTreeMap<&str, &str> = saved
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect();
        for (k, v) in &theirs {
            let differs = match mine.get(*k) {
                None => true,
                Some(m) if *v == "****" && !reveal => {
                    // Masked: compare the real values.
                    job.env
                        .iter()
                        .any(|(jk, jv)| jk == k.as_bytes() && jv != m.as_bytes())
                }
                Some(m) => m != v,
            };
            if differs {
                println!("{}", out.theme.paint(Role::Done, &format!("+{k}={v}")));
            }
        }
        for k in mine.keys() {
            if !theirs.contains_key(k.as_str()) && !config::matches_any(&config.env.exclude, k) {
                println!("{}", out.theme.paint(Role::Error, &format!("-{k}")));
            }
        }
        return Ok(exit::OK);
    }
    if env {
        for (k, v) in &saved {
            println!("{k}={v}");
        }
        return Ok(exit::OK);
    }
    let theme = &out.theme;
    let key = |k: &str| theme.paint(Role::Muted, &format!("{k:<12}"));
    let mut lines = vec![format!(
        "job {}  {}",
        theme.bold(Role::Strong, &job.title()),
        theme.paint(state_role(job.state), &state_text(job))
    )];
    lines.push(format!("{}{}", key("command"), job.command_line()));
    if let Some(label) = &job.label {
        lines.push(format!("{}{label}", key("label")));
    }
    lines.push(format!(
        "{}{}",
        key("folder"),
        String::from_utf8_lossy(&job.cwd)
    ));
    let mut place = format!("{}  priority {}", job.group, job.priority);
    if job.immediate {
        place.push_str("  (--now)");
    }
    lines.push(format!("{}{place}", key("group")));
    if let Some(on) = job.host.as_ref().or(job.on.as_ref()) {
        lines.push(format!("{}{on}", key("host")));
    }
    let input = job.spec.input.as_ref().map(|_| "saved with the job");
    if let Some(input) = input.or(job.spec.stdin.as_deref()) {
        lines.push(format!("{}{input}", key("input")));
    }
    let files = &job.spec.files;
    if !files.send.is_empty() {
        lines.push(format!("{}{}", key("in"), files.send.join(", ")));
    }
    if files.changes {
        lines.push(format!("{}what it changes", key("out")));
    } else if !files.bring.is_empty() {
        lines.push(format!("{}{}", key("out"), files.bring.join(", ")));
    }
    if let Some(why) = &job.why {
        lines.push(format!("{}{}", key("waiting"), why_text(why)));
    }
    if let Some(batch) = job.spec.batch {
        let task = job.spec.task.as_deref().unwrap_or("-");
        lines.push(format!("{}%{batch}, as {task}", key("batch")));
    }
    if let Some(window) = &job.spec.window {
        let stop = if job.spec.window_stop {
            ", paused outside it"
        } else {
            ""
        };
        lines.push(format!("{}{window}{stop}", key("window")));
    }
    if !job.spec.when.is_empty() {
        lines.push(format!("{}{}", key("when"), job.spec.when.join(", ")));
    }
    if let Some(service) = &job.spec.service {
        lines.push(format!("{}{}", key("service"), service.describe()));
    }
    if let Some(project) = &job.spec.project {
        lines.push(format!("{}{project}", key("file")));
    }
    if !job.spec.env_files.is_empty() {
        let files = job.spec.env_files.join(", ");
        lines.push(format!("{}{files}", key("env files")));
    }
    if !job.spec.limits.is_empty() {
        lines.push(format!("{}{}", key("limits"), job.spec.limits.describe()));
    }
    if !job.spec.needs.is_empty() {
        lines.push(format!("{}{}", key("needs"), job.spec.needs.describe()));
    }
    if let Some(grant) = &job.granted {
        if !grant.cpus.is_empty() {
            lines.push(format!(
                "{}{}",
                key("cpus"),
                x_hosts::cpus::list(&grant.cpus)
            ));
        }
        if !grant.gpus.is_empty() {
            let gpus: Vec<String> = grant.gpus.iter().map(u32::to_string).collect();
            lines.push(format!("{}{}", key("gpus"), gpus.join(",")));
        }
    }
    if !detail.deps.is_empty() {
        let deps: Vec<String> = detail
            .deps
            .iter()
            .map(|(id, s)| format!("{id} ({})", s.map_or("removed", State::name)))
            .collect();
        let how = if job.after_any { "after any" } else { "after" };
        lines.push(format!("{}{}", key(how), deps.join(", ")));
    }
    let mut times = vec![format!("added {}", time_text(job.added_ms))];
    if let Some(at) = job.start_at_ms.filter(|_| job.started_ms.is_none()) {
        times.push(format!("not before {}", time_text(at)));
    }
    if let Some(s) = job.started_ms {
        times.push(format!("started {}", time_text(s)));
    }
    if let Some(f) = job.finished_ms {
        times.push(format!("ended {}", time_text(f)));
    }
    if let Some(s) = job.started_ms {
        times.push(format!(
            "ran {}",
            elapsed(job.finished_ms.unwrap_or_else(daemon::now_ms) - s)
        ));
    }
    lines.push(format!("{}{}", key("times"), times.join(", ")));
    if let Some(t) = job.timeout_ms {
        lines.push(format!("{}{}", key("timeout"), setting(t)));
    }
    if job.retry.retries > 0 {
        let mut r = format!("{} of {} used", job.failures, job.retry.retries);
        if job.retry.delay_ms > 0 || job.retry.backoff {
            r += &format!(", delay {}", setting(job.retry.delay_ms));
        }
        if job.retry.backoff {
            r += ", doubling";
        }
        if let Some(on) = &job.retry.on {
            r += &format!(", on {on}");
        }
        lines.push(format!("{}{r}", key("retries")));
    }
    for (name, hook) in [
        ("on-success", &job.hooks.on_success),
        ("on-failure", &job.hooks.on_failure),
        ("on-finish", &job.hooks.on_finish),
    ] {
        if let Some(line) = hook {
            lines.push(format!("{}{line}", key(name)));
        }
    }
    if job.notify {
        lines.push(format!("{}yes", key("notify")));
    }
    for a in &detail.attempts {
        let how = match (a.state, a.exit_code, a.signal) {
            (state, _, _) if a.reason.is_some() => {
                format!(
                    "{} ({})",
                    state.name(),
                    a.reason.as_deref().unwrap_or_default()
                )
            }
            (State::Failed, Some(c), _) => format!("failed ({c})"),
            (State::Failed, None, Some(s)) => format!("failed (signal {s})"),
            (state, _, _) => state.name().replace('_', " "),
        };
        let host = a
            .host
            .as_ref()
            .map(|h| format!(" on {h}"))
            .unwrap_or_default();
        let cost = a
            .usage
            .map(|u| format!("; {}", usage_text(&u)))
            .unwrap_or_default();
        lines.push(format!(
            "{}{} {how}, {} at {}{host}{cost}",
            key(if a.n == 1 { "attempts" } else { "" }),
            a.n,
            elapsed(a.finished_ms - a.started_ms),
            time_text(a.started_ms)
        ));
    }
    lines.push(format!(
        "{}{} ({})",
        key("log"),
        detail.log.display(),
        x_term::fmt::size(log_size)
    ));
    for line in lines {
        println!("{line}");
    }
    Ok(exit::OK)
}

/// `1:02 of CPU, 310 MiB at most, read 1.2 GiB, wrote 80 MiB`.
fn usage_text(usage: &Usage) -> String {
    let mut text = format!(
        "{} of CPU, {} at most",
        elapsed(usage.cpu_ms as i64),
        x_term::fmt::size(usage.mem_peak)
    );
    for (verb, bytes) in [("read", usage.read), ("wrote", usage.written)] {
        if let Some(bytes) = bytes.filter(|n| *n > 0) {
            text += &format!(", {verb} {}", x_term::fmt::size(bytes));
        }
    }
    text
}

/// `xq stats` (QC-5): what the attempts in the ledger cost, summed.
fn stats(paths: &Queue, out: &Out, by: &str, from: Option<&str>, json: bool) -> Outcome {
    #[derive(Default, serde::Serialize)]
    struct Sum {
        runs: u64,
        wall_ms: i64,
        cpu_ms: u64,
        mem_peak: u64,
        read: u64,
        written: u64,
    }
    let since_ms = from.map(since).transpose()?.unwrap_or(0);
    let Response::Costs { costs } = ask(paths, &Request::Costs { since_ms })? else {
        return Err(("the daemon sent no costs".into(), exit::PROTOCOL));
    };
    let zone = x_time::now().time_zone().clone();
    let name = |cost: &Cost| match by {
        "command" => cost.command.clone(),
        "day" => x_time::jiff::Timestamp::from_millisecond(cost.finished_ms).map_or_else(
            |_| "?".into(),
            |t| t.to_zoned(zone.clone()).date().to_string(),
        ),
        _ => cost.group.clone(),
    };
    let mut sums: BTreeMap<String, Sum> = BTreeMap::new();
    for cost in &costs {
        let sum = sums.entry(name(cost)).or_default();
        let usage = cost.usage.unwrap_or_default();
        sum.runs += 1;
        sum.wall_ms += (cost.finished_ms - cost.started_ms).max(0);
        sum.cpu_ms += usage.cpu_ms;
        sum.mem_peak = sum.mem_peak.max(usage.mem_peak);
        sum.read += usage.read.unwrap_or(0);
        sum.written += usage.written.unwrap_or(0);
    }
    if json {
        println!("{}", serde_json::to_string(&sums).unwrap_or_default());
        return Ok(exit::OK);
    }
    if sums.is_empty() {
        out.say("no job has ended");
        return Ok(exit::OK);
    }
    let mut rows: Vec<(String, Sum)> = sums.into_iter().collect();
    if by != "day" {
        rows.sort_by_key(|(_, sum)| std::cmp::Reverse(sum.cpu_ms));
    }
    let size = x_term::fmt::size;
    let head = ["RUNS", "WALL", "CPU", "PEAK MEM", "READ", "WRITTEN"].map(String::from);
    let mut table = vec![(head, by.to_uppercase())];
    for (name, sum) in rows {
        let cells = [
            sum.runs.to_string(),
            elapsed(sum.wall_ms),
            elapsed(sum.cpu_ms as i64),
            size(sum.mem_peak),
            size(sum.read),
            size(sum.written),
        ];
        table.push((cells, name));
    }
    let widths: Vec<usize> = (0..6)
        .map(|i| table.iter().map(|(c, _)| c[i].len()).max().unwrap_or(0))
        .collect();
    for (i, (cells, name)) in table.iter().enumerate() {
        let cells: Vec<String> = cells
            .iter()
            .zip(&widths)
            .map(|(cell, width)| format!("{cell:<width$}"))
            .collect();
        let line = format!("{}  {name}", cells.join("  "));
        println!(
            "{}",
            if i == 0 {
                out.theme.paint(Role::Muted, &line)
            } else {
                line
            }
        );
    }
    Ok(exit::OK)
}

fn config_command(out: &Out, action: &ConfigAction) -> Outcome {
    let path = config::path().ok_or(("no home folder".to_string(), exit::CONFIG))?;
    match action {
        ConfigAction::Path => println!("{}", path.display()),
        ConfigAction::Check => {
            config::load().map_err(|e| (e, exit::CONFIG))?;
            out.say(&if path.exists() {
                format!("{}: no problems", path.display())
            } else {
                format!("{}: no such file; the defaults apply", path.display())
            });
        }
    }
    Ok(exit::OK)
}

// --------------------------------------------------------------------------------------- following

/// The exit status a waiting client takes from its job: the job's own when one job failed,
/// 124 for a timeout (as timeout(1)), 128+N for a signal.
fn job_exit(job: &Job) -> i32 {
    match (job.state, job.exit_code, job.signal) {
        (State::Succeeded, _, _) => exit::OK,
        (State::Failed, Some(code), _) if code != 0 => code,
        (State::Failed, None, Some(sig)) => 128 + sig,
        (State::TimedOut, _, _) => 124,
        _ => exit::PARTIAL,
    }
}

fn events_out(json: bool) -> Option<Events> {
    json.then(|| Events::stderr("xq", env!("CARGO_PKG_VERSION")))
}

fn item_fields(job: &Job) -> Vec<(&'static str, Value)> {
    vec![
        ("id", job.id.into()),
        ("name", job.name.clone().into()),
        ("state", job.state.name().into()),
        ("exit_code", job.exit_code.into()),
        ("signal", job.signal.into()),
    ]
}

fn log(paths: &Queue, reference: &str, follow: bool, lines: Option<usize>, json: bool) -> Outcome {
    if !paths.local() {
        return remote_log(paths, reference, follow, lines, json);
    }
    let Detail {
        mut job, log: path, ..
    } = get(paths, reference, false)?;
    let id = job.id.to_string();
    let mut events = events_out(json && follow);
    if let Some(e) = &mut events {
        let _ = e.start(&[
            ("id", job.id.into()),
            ("log", path.display().to_string().into()),
        ]);
    }
    let mut stdout = std::io::stdout().lock();
    let kept = if follow {
        logs::read_and_follow(&path).map(|(kept, follower)| (kept, Some(follower)))
    } else {
        logs::read(&path).map(|kept| (kept, None))
    };
    let (kept, mut follower) =
        kept.map_err(|e| (format!("{}: {e}", path.display()), exit::IO_ERR))?;
    let shown = match lines {
        Some(n) => logs::tail(&kept, n),
        None => &kept[..],
    };
    let write = |out: &mut std::io::StdoutLock<'_>, bytes: &[u8]| -> Result<(), (String, i32)> {
        match out.write_all(bytes).and_then(|()| out.flush()) {
            Ok(()) => Ok(()),
            // A closed pipe (xq log 3 -f | head) ends it quietly.
            Err(e) if e.kind() == std::io::ErrorKind::BrokenPipe => Err((String::new(), exit::OK)),
            Err(e) => Err((e.to_string(), exit::IO_ERR)),
        }
    };
    let result = (|| {
        write(&mut stdout, shown)?;
        let Some(follower) = &mut follower else {
            return Ok(exit::OK);
        };
        let mut last_check = Instant::now();
        let mut seen_state = job.state;
        loop {
            let more = follower.more().map_err(|e| (e.to_string(), exit::IO_ERR))?;
            write(&mut stdout, &more)?;
            if job.state.finished() {
                // One more read: what it wrote just before it ended.
                write(&mut stdout, &follower.more().unwrap_or_default())?;
                return Ok(job_exit(&job));
            }
            std::thread::sleep(Duration::from_millis(100));
            if last_check.elapsed() > Duration::from_millis(400) {
                job = get(paths, &id, false)?.job;
                last_check = Instant::now();
                if job.state != seen_state {
                    seen_state = job.state;
                    if let Some(e) = &mut events {
                        let _ = e.progress(&item_fields(&job));
                    }
                }
            }
        }
    })();
    let code = match result {
        Err((message, code)) if message.is_empty() => Ok(code),
        other => other,
    };
    if let (Some(e), Ok(c)) = (&mut events, &code) {
        let _ = e.done(*c, &item_fields(&job));
    }
    code
}

fn remote_log(
    paths: &Queue,
    reference: &str,
    follow: bool,
    lines: Option<usize>,
    json: bool,
) -> Outcome {
    let mut stream = paths.connect()?;
    let io = |e: std::io::Error| (format!("reading the remote log: {e}"), exit::IO_ERR);
    proto::send(
        &mut stream,
        &Request::Log {
            reference: reference.into(),
            follow,
            lines,
        },
    )
    .map_err(io)?;
    let mut reader = std::io::BufReader::new(stream);
    let mut stdout = std::io::stdout().lock();
    let mut events = events_out(json && follow);
    loop {
        match proto::receive_line::<Response>(&mut reader).map_err(io)? {
            Response::LogStart { id, path } => {
                if let Some(e) = &mut events {
                    let _ = e.start(&[
                        ("id", id.into()),
                        ("log", path.display().to_string().into()),
                    ]);
                }
            }
            Response::LogData { bytes } => {
                stdout
                    .write_all(&bytes)
                    .and_then(|()| stdout.flush())
                    .map_err(io)?;
            }
            Response::LogState { job } => {
                if let Some(e) = &mut events {
                    let _ = e.progress(&item_fields(&job));
                }
            }
            Response::LogEnd { job, code } => {
                if let Some(e) = &mut events {
                    let _ = e.done(code, &item_fields(&job));
                }
                return Ok(code);
            }
            Response::Error { message, code } => return Err((message, code)),
            response => return Err(unexpected(response)),
        }
    }
}

fn wait(paths: &Queue, out: &Out, refs: &[String], json: bool) -> Outcome {
    let watched: Vec<i64> = if refs.is_empty() {
        match ask(
            paths,
            &Request::List {
                since_ms: Some(daemon::now_ms()),
                all: false,
                ids: None,
            },
        )? {
            Response::Queue { jobs, .. } => jobs
                .iter()
                .filter(|j| !j.state.finished())
                .map(|j| j.id)
                .collect(),
            r => return Err(unexpected(r)),
        }
    } else {
        resolve(paths, refs)?
    };
    let mut events = events_out(json);
    if let Some(e) = &mut events {
        let _ = e.start(&[("jobs", watched.len().into())]);
    }
    let mut reported: Vec<i64> = Vec::new();
    loop {
        let jobs = jobs_by_ids(paths, &watched)?;
        if let Some(id) = watched.iter().find(|id| !jobs.iter().any(|j| j.id == **id)) {
            return Err((format!("no job {id}"), exit::NO_INPUT));
        }
        let ended: Vec<&Job> = jobs.iter().filter(|j| j.state.finished()).collect();
        for j in &ended {
            if !reported.contains(&j.id) {
                reported.push(j.id);
                if let Some(e) = &mut events {
                    let _ = e.item(&item_fields(j));
                }
                if out.verbose {
                    out.say(&format!("job {}: {}", j.title(), state_text(j)));
                }
            }
        }
        if ended.len() == watched.len() {
            let code = match ended.as_slice() {
                [one] => job_exit(one),
                all if all.iter().all(|j| j.state == State::Succeeded) => exit::OK,
                _ => exit::PARTIAL,
            };
            if let Some(e) = &mut events {
                let _ = e.done(code, &[("jobs", watched.len().into())]);
            }
            return Ok(code);
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

/// `xq events`: a line per change until interrupted.
/// The last lines of a job's output on another machine.
fn remote_tail(paths: &Queue, id: i64, lines: usize) -> Option<Vec<u8>> {
    let mut stream = paths.connect().ok()?;
    let request = Request::Log {
        reference: id.to_string(),
        follow: false,
        lines: Some(lines),
    };
    proto::send(&mut stream, &request).ok()?;
    let mut reader = std::io::BufReader::new(stream);
    let mut out = Vec::new();
    loop {
        match proto::receive_line::<Response>(&mut reader).ok()? {
            Response::LogData { bytes } => out.extend(bytes),
            Response::LogStart { .. } => {}
            _ => return Some(out),
        }
    }
}

fn events(paths: &Queue, out: &Out, json: bool) -> Outcome {
    use std::io::BufRead;
    let mut stream = paths.connect()?;
    let io = |e: std::io::Error| (format!("talking to the daemon: {e}"), exit::UNAVAILABLE);
    proto::send(&mut stream, &Request::Events).map_err(io)?;
    let mut reader = std::io::BufReader::new(stream);
    let mut first = String::new();
    reader.read_line(&mut first).map_err(io)?;
    match serde_json::from_str::<Response>(&first) {
        Ok(Response::Done { .. }) => {}
        Ok(Response::Error { message, code }) => return Err((message, code)),
        _ => return Err(("the daemon did not start the stream".into(), exit::PROTOCOL)),
    }
    let mut stdout = std::io::stdout();
    for line in reader.lines() {
        let line = line.map_err(io)?;
        let text = if json {
            line
        } else {
            let Ok(v) = serde_json::from_str::<serde_json::Value>(&line) else {
                continue;
            };
            // Many a second: for programs only.
            if v["event"] == "progress" {
                continue;
            }
            let id = match v["name"].as_str() {
                Some(name) => format!("{} ({name})", v["id"]),
                None => v["id"].to_string(),
            };
            let state = v["state"].as_str().unwrap_or("?");
            let mut extra = String::new();
            if let Some(code) = v["exit_code"].as_i64().filter(|_| state == "failed") {
                extra = format!(" ({code})");
            }
            format!(
                "{}  {:<9} job {id} {}{extra}  {}",
                out.theme.paint(Role::Time, &time_text(daemon::now_ms())),
                v["event"].as_str().unwrap_or("?"),
                out.theme
                    .paint(state_role(State::parse(state).unwrap_or_default()), state),
                v["command"].as_str().unwrap_or("")
            )
        };
        if writeln!(stdout, "{text}")
            .and_then(|()| stdout.flush())
            .is_err()
        {
            return Ok(exit::OK);
        }
    }
    Err(("the daemon went away".into(), exit::UNAVAILABLE))
}

#[cfg(test)]
mod shorthand_tests {
    use super::queue_shorthand;

    fn line(words: &str) -> Vec<String> {
        let args = std::iter::once("xq")
            .chain(words.split_whitespace())
            .map(Into::into)
            .collect();
        queue_shorthand(args)
            .into_iter()
            .map(|a| a.into_string().unwrap())
            .collect()
    }

    #[test]
    fn a_command_that_is_not_a_subcommand_is_queued() {
        assert_eq!(
            line("ffmpeg -i a.mkv"),
            ["xq", "add", "ffmpeg", "-i", "a.mkv"]
        );
        assert_eq!(
            line("-g encode --after 3 x265 -o x"),
            [
                "xq", "add", "-g", "encode", "--after", "3", "x265", "-o", "x"
            ]
        );
        assert_eq!(
            line("-q -s echo hi"),
            ["xq", "add", "-q", "-s", "echo", "hi"]
        );
        assert_eq!(
            line("--color never ls -la"),
            ["xq", "add", "--color", "never", "ls", "-la"]
        );
        assert_eq!(line("-- log 3"), ["xq", "add", "--", "log", "3"]);
        assert_eq!(line("rm -rf build"), ["xq", "add", "rm", "-rf", "build"]);
        assert_eq!(
            line("-w -n enc -p -2 make"),
            ["xq", "add", "-w", "-n", "enc", "-p", "-2", "make"]
        );
        assert_eq!(
            line("--timeout 1h --retry 3 rsync"),
            ["xq", "add", "--timeout", "1h", "--retry", "3", "rsync"]
        );
    }

    #[test]
    fn subcommands_and_xqs_own_options_are_left_alone() {
        for words in [
            "",
            "log 3 -f",
            "add -- true",
            "-q list",
            "-j 4",
            "-j4",
            "--json",
            "--all",
            "-a",
            "--state failed",
            "--since=2d",
            "-W",
            "-W1",
            "--version",
            "--help-llm",
            "help",
            "-v",
            "show enc",
        ] {
            let expected: Vec<String> = std::iter::once("xq")
                .chain(words.split_whitespace())
                .map(Into::into)
                .collect();
            assert_eq!(line(words), expected, "{words:?}");
        }
    }
}

#[cfg(test)]
mod command_tests {
    use super::{Cli, Cmd, queue_shorthand};
    use clap::{Parser, error::ErrorKind};

    fn parse(words: &str) -> Result<Vec<String>, clap::Error> {
        let args = std::iter::once("xq")
            .chain(words.split_whitespace())
            .map(Into::into)
            .collect();
        match Cli::try_parse_from(queue_shorthand(args))?.command {
            Some(Cmd::Add(add)) => Ok(add
                .command
                .into_iter()
                .map(|word| word.into_string().unwrap())
                .collect()),
            other => panic!("{words:?} is not queued: {other:?}"),
        }
    }

    #[test]
    fn a_misspelled_option_is_not_queued() {
        for words in [
            "--timout 2h make",
            "add --timout 2h make",
            "--timout=2h make",
            "-n enc --rety 3 make",
            "-Z make",
        ] {
            let error = parse(words).expect_err(words);
            assert_eq!(error.kind(), ErrorKind::UnknownArgument, "{words:?}");
        }
    }

    #[test]
    fn what_follows_the_program_or_the_separator_may_start_with_a_dash() {
        for (words, command) in [
            ("make -j8 --timout 2h", "make -j8 --timout 2h"),
            ("-- -odd-name -x", "-odd-name -x"),
            ("add -- --timout 2h", "--timout 2h"),
            ("--timeout 2h -- -odd-name", "-odd-name"),
            ("make -- -x", "make -- -x"),
            ("-- make -- -x", "make -- -x"),
            ("printenv --json", "printenv --json"),
        ] {
            assert_eq!(parse(words).expect(words).join(" "), command, "{words:?}");
        }
    }
}

#[cfg(test)]
mod docs_tests {
    #[test]
    fn man_page_and_completions() {
        let sections = include_str!("../man/xq.roff");
        x_docs::check_with(super::command(), sections, crate::complete::amend);
    }
}
