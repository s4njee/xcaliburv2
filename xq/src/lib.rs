//! xq: a job queue (plan.md E6.1). `xq CMD` queues a command; a per-user daemon runs the
//! queue in the background, keeps each job's output, and survives the terminal that added it.
//! README.md explains the design.

pub mod daemon;
pub mod ledger;
pub mod logs;
pub mod paths;
pub mod proto;
pub mod remote;
mod service;

use std::ffi::OsString;
use std::io::{IsTerminal, Write};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::net::UnixStream;
use std::process::ExitCode;
use std::time::{Duration, Instant};

use clap::{Args, CommandFactory, Parser, Subcommand};
use x_term::exit;
use x_term::{ColorChoice, Role, Theme};

use ledger::{Job, NewJob, State};
use paths::Paths;
use proto::{Request, Response};

/// `xq --version`: `xq <semver> (<commit>)`.
pub const VERSION: &str = concat!(env!("CARGO_PKG_VERSION"), " (", env!("XQ_GIT"), ")");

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
                  Examples:\n  xq ffmpeg -i a.mkv a.mp4             queue a command\n  xq                                   show the queue\n  xq log 3 -f                          follow job 3's output\n  xq --after 3 ./publish.sh            run once job 3 has succeeded\n  xq -g encode x265 ...                queue in the group encode\n  xq -j 4                              run four at once"
)]
pub struct Cli {
    /// Jobs at once: N for the default group, GROUP=N for another
    #[arg(short = 'j', long = "parallel", value_name = "[GROUP=]N")]
    parallel: Option<String>,
    /// Print the queue as JSON
    #[arg(long)]
    json: bool,
    /// Print less: errors only
    #[arg(short, long, global = true)]
    quiet: bool,
    /// Print more
    #[arg(short, long, global = true)]
    verbose: bool,
    /// Colour: auto, always or never
    #[arg(long, global = true, value_name = "WHEN", default_value = "auto")]
    color: String,
    #[command(subcommand)]
    command: Option<Cmd>,
}

#[derive(Subcommand, Debug)]
enum Cmd {
    /// Queue a command
    Add(AddArgs),
    /// Show the queue (what `xq` alone does)
    List {
        /// Print it as JSON
        #[arg(long)]
        json: bool,
    },
    /// Print a job's output
    Log {
        id: i64,
        /// Keep printing what it writes until it ends
        #[arg(short, long)]
        follow: bool,
        /// Only the last N lines
        #[arg(short = 'n', long, value_name = "N")]
        lines: Option<usize>,
    },
    /// Stop starting jobs (all, or a group's); with IDs, stop those running jobs (SIGSTOP)
    Pause {
        ids: Vec<i64>,
        /// Only this group
        #[arg(short, long, conflicts_with = "ids")]
        group: Option<String>,
    },
    /// Start jobs again; with IDs, continue those paused jobs (SIGCONT)
    Resume {
        ids: Vec<i64>,
        /// Only this group
        #[arg(short, long, conflicts_with = "ids")]
        group: Option<String>,
    },
    /// Stop running jobs (SIGTERM, then SIGKILL after 10s); a queued job is taken out
    Kill {
        #[arg(required_unless_present = "all")]
        ids: Vec<i64>,
        /// Every running job
        #[arg(long)]
        all: bool,
    },
    /// Queue finished jobs again, as they were added
    Restart {
        #[arg(required = true)]
        ids: Vec<i64>,
    },
    /// Remove finished or queued jobs, and their output
    Remove {
        #[arg(required = true)]
        ids: Vec<i64>,
    },
    /// Remove succeeded jobs (with --all, every finished one)
    Clean {
        /// Failed, killed, blocked and interrupted ones too
        #[arg(long)]
        all: bool,
    },
    /// Wait for jobs to finish (all queued and running ones, without IDs); exit as they did
    Wait { ids: Vec<i64> },
    /// Run the daemon in the foreground (clients start it when it is not running)
    Daemon,
    /// Stop the daemon
    Shutdown {
        /// Even with jobs running: they end, and are interrupted
        #[arg(long)]
        force: bool,
    },
    /// Install or remove the systemd user units (socket activation)
    Service {
        #[command(subcommand)]
        action: ServiceAction,
    },
}

#[derive(Subcommand, Debug)]
enum ServiceAction {
    /// Write xq.socket and xq.service to ~/.config/systemd/user and enable the socket
    Install {
        /// Only print the units
        #[arg(short = 'n', long)]
        dry_run: bool,
    },
    /// Disable the socket and remove the units
    Uninstall,
}

#[derive(Args, Debug)]
struct AddArgs {
    /// The job's group; each group has its own number of slots
    #[arg(short, long, default_value = "default")]
    group: String,
    /// A name to show in the queue
    #[arg(short, long)]
    label: Option<String>,
    /// Start after these jobs have succeeded; blocked if one does not
    #[arg(
        long,
        value_name = "IDS",
        value_delimiter = ',',
        conflicts_with = "after_any"
    )]
    after: Vec<i64>,
    /// Start after these jobs have finished, however they ended
    #[arg(long, value_name = "IDS", value_delimiter = ',')]
    after_any: Vec<i64>,
    /// Not before TIME: 02:00, tomorrow 9:00, in 2h, 2026-12-24 18:00
    #[arg(long, value_name = "TIME")]
    at: Option<String>,
    /// Run on a host from hosts.toml, or `any` for the least loaded one
    #[arg(long, value_name = "HOST")]
    on: Option<String>,
    /// Queue it again if it was running when the daemon stopped
    #[arg(long)]
    retry_interrupted: bool,
    /// Set a variable for the job (also passed to a remote host)
    #[arg(short = 'e', long = "env", value_name = "NAME=VALUE")]
    env: Vec<String>,
    /// Run the command as one line of /bin/sh (pipes, redirections)
    #[arg(short, long)]
    shell: bool,
    /// The command and its arguments
    #[arg(
        required = true,
        trailing_var_arg = true,
        allow_hyphen_values = true,
        value_name = "COMMAND"
    )]
    command: Vec<OsString>,
}

pub fn command() -> clap::Command {
    Cli::command()
}

/// `xq CMD …` means `xq add CMD …`: puts `add` in front of a command line whose first word is
/// not a subcommand. Options before the command go to `add` (and the global ones still work
/// there); `--` always starts a command; xq's own options (`-j`, `--json`, `--help`,
/// `--version`) leave the line as it is.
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
    let own = |a: &str| {
        matches!(a, "--json" | "-h" | "--help" | "-V" | "--version")
            || a == "--parallel"
            || a.starts_with("--parallel=")
            || a.starts_with("-j")
    };
    let mut i = 1;
    while i < args.len() {
        let arg = args[i].to_string_lossy().into_owned();
        if arg == "--" {
            break;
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
    let cli = match Cli::try_parse_from(queue_shorthand(std::env::args_os().collect())) {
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
    let code = run(cli);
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

fn run(cli: Cli) -> i32 {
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
    let paths = match Paths::new() {
        Ok(p) => p,
        Err(e) => return error(&e, exit::CONFIG),
    };
    let result = match (cli.command, cli.parallel) {
        (Some(_), Some(_)) => Err((
            "-j goes alone: xq -j 4, or xq -j GROUP=4".into(),
            exit::USAGE,
        )),
        (None, Some(spec)) => parallel(&paths, &out, &spec),
        (None, None) => list(&paths, &out, cli.json),
        (Some(Cmd::List { json }), None) => list(&paths, &out, json || cli.json),
        (Some(Cmd::Daemon), None) => daemon::run(paths)
            .map(|()| exit::OK)
            .map_err(|e| (e, exit::SOFTWARE)),
        (Some(Cmd::Service { action }), None) => service::run(&paths, action, &out),
        (Some(Cmd::Add(args)), None) => add(&paths, &out, args),
        (Some(Cmd::Log { id, follow, lines }), None) => log(&paths, id, follow, lines),
        (Some(Cmd::Wait { ids }), None) => wait(&paths, &out, &ids),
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

// ------------------------------------------------------------------------------------------- client

/// Connects to the daemon, starting it when nothing answers.
fn connect(paths: &Paths) -> Result<UnixStream, (String, i32)> {
    if let Ok(stream) = UnixStream::connect(&paths.socket) {
        return Ok(stream);
    }
    start_daemon(paths)?;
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

fn start_daemon(paths: &Paths) -> Result<(), (String, i32)> {
    use std::os::unix::process::CommandExt;
    let fail = |e: std::io::Error| {
        (
            format!("could not start the daemon: {e}"),
            exit::UNAVAILABLE,
        )
    };
    std::fs::create_dir_all(&paths.state).map_err(fail)?;
    let log = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(paths.daemon_log())
        .map_err(fail)?;
    let exe = std::env::current_exe().map_err(fail)?;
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

fn ask(paths: &Paths, request: &Request) -> Result<Response, (String, i32)> {
    let mut stream = connect(paths)?;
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

fn add(paths: &Paths, out: &Out, args: AddArgs) -> Outcome {
    let cwd = std::env::current_dir()
        .map_err(|e| (format!("the current folder: {e}"), exit::NO_INPUT))?;
    // The multicall binary's own variable names this client, not the job's tool.
    let mut env: Vec<(Vec<u8>, Vec<u8>)> = std::env::vars_os()
        .filter(|(k, _)| k != "XCALIBUR_TOOL")
        .map(|(k, v)| (k.into_vec(), v.into_vec()))
        .collect();
    for pair in &args.env {
        let Some((name, value)) = pair.split_once('=').filter(|(n, _)| !n.is_empty()) else {
            return Err((format!("-e {pair}: give NAME=VALUE"), exit::USAGE));
        };
        env.retain(|(k, _)| k != name.as_bytes());
        env.push((name.as_bytes().to_vec(), value.as_bytes().to_vec()));
        env.push((
            format!("{}{name}", remote::PASS).into_bytes(),
            value.as_bytes().to_vec(),
        ));
    }
    let argv: Vec<Vec<u8>> = if args.shell {
        let line = args
            .command
            .iter()
            .map(|a| a.as_bytes())
            .collect::<Vec<_>>()
            .join(&b' ');
        vec![line]
    } else {
        args.command.into_iter().map(OsString::into_vec).collect()
    };
    let start_at_ms = match &args.at {
        None => None,
        Some(text) => Some(at(text)?),
    };
    let after_any = !args.after_any.is_empty();
    let job = NewJob {
        group: args.group,
        label: args.label,
        shell: args.shell,
        argv,
        cwd: cwd.into_os_string().into_vec(),
        env,
        start_at_ms,
        after: if after_any {
            args.after_any
        } else {
            args.after
        },
        after_any,
        retry_interrupted: args.retry_interrupted,
        on: args.on,
    };
    match ask(paths, &Request::Add { job })? {
        Response::Added { id } => {
            // Only the id on a pipe, for `id=$(xq add …)`.
            if std::io::stdout().is_terminal() && !out.quiet {
                let when = start_at_ms
                    .map(|ms| format!(", not before {}", time_text(ms)))
                    .unwrap_or_default();
                println!(
                    "job {} queued{when}",
                    out.theme.bold(Role::Strong, &id.to_string())
                );
            } else if !out.quiet {
                println!("{id}");
            }
            Ok(exit::OK)
        }
        r => Err(unexpected(r)),
    }
}

/// `--at`: a time today or later, or a delay; repeats are xt's (`xt --every`).
fn at(text: &str) -> Result<i64, (String, i32)> {
    let now = x_time::now();
    match x_time::parse(text, &now) {
        Ok(x_time::When::At(time)) => Ok(time.timestamp().as_millisecond()),
        Ok(x_time::When::After(d)) => Ok(x_time::after(&now, d).timestamp().as_millisecond()),
        Ok(x_time::When::Every(_)) => Err((
            "--at takes one time; for a repeat, xt every 1h -x xq CMD".into(),
            exit::USAGE,
        )),
        Err(e) => Err((format!("--at {text}: {e}"), exit::USAGE)),
    }
}

fn parallel(paths: &Paths, out: &Out, spec: &str) -> Outcome {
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

fn control(paths: &Paths, out: &Out, cmd: Cmd) -> Outcome {
    let request = match cmd {
        Cmd::Pause { ids, group } => Request::Pause { ids, group },
        Cmd::Resume { ids, group } => Request::Resume { ids, group },
        Cmd::Kill { ids, all } => Request::Kill { ids, all },
        Cmd::Restart { ids } => Request::Restart { ids },
        Cmd::Remove { ids } => Request::Remove { ids },
        Cmd::Clean { all } => Request::Clean { all },
        Cmd::Shutdown { force } => {
            if UnixStream::connect(&paths.socket).is_err() {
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

fn state_role(state: State) -> Role {
    match state {
        State::Running => Role::Accent,
        State::Succeeded => Role::Done,
        State::Failed | State::Blocked => Role::Error,
        State::Killed | State::Interrupted | State::Paused => Role::Warning,
        State::Queued => Role::Muted,
    }
}

/// What the STATE column says: the state, with why a queued job waits or how one ended.
fn state_text(job: &Job, jobs: &[Job], now: i64) -> String {
    match job.state {
        State::Queued => {
            let by_id = jobs.iter().map(|j| (j.id, j)).collect();
            match daemon::waits_for(job, &by_id, now) {
                daemon::Wait::After(id) => format!("queued (after {id})"),
                daemon::Wait::Time(ms) => format!("queued (at {})", time_text(ms)),
                _ => "queued".into(),
            }
        }
        State::Failed => match (job.exit_code, job.signal) {
            (Some(code), _) => format!("failed ({code})"),
            (None, Some(sig)) => format!("failed (signal {sig})"),
            _ => "failed".into(),
        },
        state => state.name().into(),
    }
}

fn list(paths: &Paths, out: &Out, json: bool) -> Outcome {
    let Response::Queue {
        jobs,
        groups,
        hosts,
        ..
    } = ask(paths, &Request::List)?
    else {
        return Err(("the daemon sent no queue".into(), exit::PROTOCOL));
    };
    if json {
        let jobs: Vec<serde_json::Value> = jobs.iter().map(job_json).collect();
        let value = serde_json::json!({ "jobs": jobs, "groups": groups, "hosts": hosts });
        println!("{value}");
        return Ok(exit::OK);
    }
    let theme = &out.theme;
    let paused: Vec<&str> = groups
        .iter()
        .filter(|g| g.paused)
        .map(|g| g.name.as_str())
        .collect();
    if !out.quiet
        && (groups.len() > 1
            || groups.iter().any(|g| g.slots != 1)
            || !paused.is_empty()
            || out.verbose)
    {
        let text: Vec<String> = groups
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
        println!(
            "{}",
            theme.paint(Role::Muted, &format!("groups: {}", text.join(", ")))
        );
    }
    if out.verbose && !hosts.is_empty() {
        let text: Vec<String> = hosts
            .iter()
            .map(|h| format!("{} {}/{}", h.name, h.running, h.slots))
            .collect();
        println!(
            "{}",
            theme.paint(Role::Muted, &format!("hosts: {}", text.join(", ")))
        );
    }
    if jobs.is_empty() {
        out.say(&theme.paint(Role::Muted, "the queue is empty: xq add -- COMMAND"));
        return Ok(exit::OK);
    }
    let now = daemon::now_ms();
    let show_group = groups.len() > 1;
    let show_host = jobs.iter().any(|j| j.host.is_some() || j.on.is_some());
    let mut rows: Vec<Vec<(Role, String)>> = Vec::new();
    for job in &jobs {
        let mut row = vec![
            (Role::Strong, job.id.to_string()),
            (state_role(job.state), state_text(job, &jobs, now)),
        ];
        if show_group {
            row.push((Role::Muted, job.group.clone()));
        }
        if show_host {
            row.push((
                Role::Muted,
                job.host
                    .clone()
                    .or_else(|| job.on.clone())
                    .unwrap_or_else(|| "-".into()),
            ));
        }
        row.push((
            Role::Time,
            job.started_ms.map_or_else(|| "-".into(), time_text),
        ));
        let duration = job
            .started_ms
            .map(|s| Duration::from_millis((job.finished_ms.unwrap_or(now) - s).max(0) as u64));
        row.push((
            Role::Time,
            duration.map_or_else(|| "-".into(), x_term::fmt::elapsed),
        ));
        let command = match &job.label {
            Some(label) => format!("{label}: {}", job.command_line()),
            None => job.command_line(),
        };
        row.push((Role::Strong, command));
        rows.push(row);
    }
    let mut header = vec!["ID", "STATE"];
    if show_group {
        header.push("GROUP");
    }
    if show_host {
        header.push("HOST");
    }
    header.extend(["START", "TIME", "COMMAND"]);
    let columns = header.len();
    let mut widths: Vec<usize> = header.iter().map(|h| h.len()).collect();
    for row in &rows {
        for (i, (_, text)) in row.iter().enumerate().take(columns - 1) {
            widths[i] = widths[i].max(x_term::text::width(text));
        }
    }
    let total = if std::io::stdout().is_terminal() {
        x_term::live::terminal_size().0
    } else {
        usize::MAX
    };
    let used: usize = widths[..columns - 1].iter().map(|w| w + 2).sum();
    let room = total.saturating_sub(used).max(20);
    let mut text = String::new();
    let head: Vec<String> = header
        .iter()
        .enumerate()
        .map(|(i, h)| {
            if i + 1 < columns {
                x_term::text::pad(h, widths[i])
            } else {
                h.to_string()
            }
        })
        .collect();
    text.push_str(&theme.paint(Role::Muted, head.join("  ").trim_end()));
    text.push('\n');
    for row in rows {
        let cells: Vec<String> = row
            .into_iter()
            .enumerate()
            .map(|(i, (role, cell))| {
                let painted_role = if i + 1 == columns { Role::Strong } else { role };
                let cell = if i + 1 == columns {
                    x_term::text::truncate(&cell, room, theme.ellipsis())
                } else {
                    cell
                };
                let painted = if i + 1 == columns {
                    cell.clone()
                } else {
                    theme.paint(painted_role, &cell)
                };
                if i + 1 < columns {
                    x_term::text::pad(&painted, widths[i])
                } else {
                    painted
                }
            })
            .collect();
        text.push_str(cells.join("  ").trim_end());
        text.push('\n');
    }
    print!("{text}");
    Ok(exit::OK)
}

/// A job for `--json`: words and folders as text (bytes that are not UTF-8 become U+FFFD).
fn job_json(job: &Job) -> serde_json::Value {
    let text = |b: &[u8]| String::from_utf8_lossy(b).into_owned();
    serde_json::json!({
        "id": job.id,
        "state": job.state,
        "group": job.group,
        "label": job.label,
        "command": job.command_line(),
        "argv": job.argv.iter().map(|a| text(a)).collect::<Vec<_>>(),
        "shell": job.shell,
        "cwd": text(&job.cwd),
        "added_ms": job.added_ms,
        "start_at_ms": job.start_at_ms,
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
    })
}

fn get(paths: &Paths, id: i64) -> Result<(Job, std::path::PathBuf), (String, i32)> {
    match ask(paths, &Request::Get { id })? {
        Response::Job { job, log } => Ok((*job, log)),
        r => Err(unexpected(r)),
    }
}

fn log(paths: &Paths, id: i64, follow: bool, lines: Option<usize>) -> Outcome {
    let (mut job, path) = get(paths, id)?;
    let mut stdout = std::io::stdout().lock();
    let mut follower = follow.then(|| logs::Follow::from_end(&path));
    let kept = logs::read(&path).map_err(|e| (format!("{}: {e}", path.display()), exit::IO_ERR))?;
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
        loop {
            let more = follower.more().map_err(|e| (e.to_string(), exit::IO_ERR))?;
            write(&mut stdout, &more)?;
            if job.state.finished() {
                // One more read: what it wrote just before it ended.
                write(&mut stdout, &follower.more().unwrap_or_default())?;
                return Ok(exit::OK);
            }
            std::thread::sleep(Duration::from_millis(100));
            if last_check.elapsed() > Duration::from_millis(400) {
                job = get(paths, id)?.0;
                last_check = Instant::now();
            }
        }
    })();
    match result {
        Err((message, code)) if message.is_empty() => Ok(code),
        other => other,
    }
}

fn wait(paths: &Paths, out: &Out, ids: &[i64]) -> Outcome {
    let watched: Vec<i64> = if ids.is_empty() {
        match ask(paths, &Request::List)? {
            Response::Queue { jobs, .. } => jobs
                .iter()
                .filter(|j| !j.state.finished())
                .map(|j| j.id)
                .collect(),
            r => return Err(unexpected(r)),
        }
    } else {
        ids.to_vec()
    };
    loop {
        let jobs: Vec<Job> = match ask(paths, &Request::List)? {
            Response::Queue { jobs, .. } => jobs,
            r => return Err(unexpected(r)),
        };
        let mut ended = Vec::new();
        for id in &watched {
            match jobs.iter().find(|j| j.id == *id) {
                None => return Err((format!("no job {id}"), exit::NO_INPUT)),
                Some(j) if j.state.finished() => ended.push(j.clone()),
                Some(_) => {}
            }
        }
        if ended.len() == watched.len() {
            if out.verbose {
                for j in &ended {
                    out.say(&format!("job {}: {}", j.id, state_text(j, &jobs, 0)));
                }
            }
            return Ok(match ended.as_slice() {
                [one] if one.state == State::Succeeded => exit::OK,
                [one] if one.state == State::Failed => {
                    one.exit_code.filter(|c| *c != 0).unwrap_or(exit::PARTIAL)
                }
                [_] => exit::PARTIAL,
                all if all.iter().all(|j| j.state == State::Succeeded) => exit::OK,
                _ => exit::PARTIAL,
            });
        }
        std::thread::sleep(Duration::from_millis(200));
    }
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
            "--version",
            "help",
            "-v",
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
mod docs_tests {
    #[test]
    fn man_page_and_completions() {
        x_docs::check(super::command(), include_str!("../man/xq.roff"));
    }
}
