//! The commands for services (plan.md QD): `start`, `stop`, `ps`, `logs`, `reload`, `signal`,
//! `env`, `up`, `down` and `metrics`.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::io::{IsTerminal, Read, Write};
use std::os::unix::ffi::OsStringExt;
use std::path::PathBuf;
use std::time::Duration;

use clap::Args;
use x_term::{Role, exit};

use crate::ledger::{Hooks, NewJob, State};
use crate::logs::{self, Lines, Record, Stream};
use crate::project::{self, SERVICES};
use crate::proto::{Request, Response, ServiceView};
use crate::queue::Queue;
use crate::spec::{Health, Restart, Service, Spec, Watch};
use crate::{LimitArgs, Out, Outcome, ask, done, duration_ms, elapsed, get, resolve, unexpected};

/// How a job starts and ends, for `xq add` and `xq start`.
#[derive(Args, Debug, Clone, Default)]
pub(crate) struct RunArgs {
    /// Read variables from this file (NAME=VALUE lines) each time it starts
    #[arg(long, value_name = "FILE")]
    env_file: Vec<String>,
    /// Take this variable from the daemon's environment at each start, and never store it
    #[arg(long, value_name = "NAME")]
    env_pass: Vec<String>,
    /// The signal that asks it to stop (default TERM)
    #[arg(long, value_name = "SIGNAL")]
    stop_signal: Option<String>,
    /// How long it has to stop before SIGKILL (default 10s)
    #[arg(long, value_name = "DURATION")]
    stop_timeout: Option<String>,
    /// Run it again when these files or folders change (.gitignore is respected)
    #[arg(long, value_name = "PATH")]
    pub watch: Vec<String>,
    /// Changes to leave out: names and globs, as in .gitignore
    #[arg(long, value_name = "LIST", value_delimiter = ',', requires = "watch")]
    ignore: Vec<String>,
}

impl RunArgs {
    /// Puts these into `spec`. An `add --watch` job becomes a service that runs at each change.
    pub fn apply(&self, spec: &mut Spec, name: Option<&str>) -> Result<(), (String, i32)> {
        spec.stop_signal = self.stop_signal.clone();
        spec.stop_timeout_ms = millis("--stop-timeout", self.stop_timeout.as_ref())?;
        spec.env_files = self.env_file.clone();
        spec.env_pass = self.env_pass.clone();
        if let Some(watch) = self.watched()
            && spec.service.is_none()
        {
            spec.service = Some(Service {
                app: name.unwrap_or_default().into(),
                restart: Restart::OnChange,
                watch: Some(watch),
                ..Service::default()
            });
        }
        spec.check().map_err(|e| (format!("--{e}"), exit::USAGE))
    }

    fn watched(&self) -> Option<Watch> {
        (!self.watch.is_empty()).then(|| Watch {
            paths: self.watch.clone(),
            ignore: self.ignore.clone(),
        })
    }
}

#[derive(Args, Debug)]
pub(crate) struct StartArgs {
    /// The service to define, with its command after `--`; or stopped services to start again
    #[arg(required = true, value_name = "NAME")]
    names: Vec<String>,
    /// Its instances: N, or `cores` for one a core. Each has XQ_INSTANCE (0, 1, …)
    #[arg(short, long, value_name = "N")]
    instances: Option<String>,
    /// Set PORT to N plus the instance's number
    #[arg(long, value_name = "N")]
    port_base: Option<u16>,
    /// When it ends, start it again: always, on-failure or never
    #[arg(long, value_name = "WHEN", default_value = "always")]
    restart: String,
    /// Wait this long before a restart; doubled after each quick failure, up to a minute
    #[arg(long, value_name = "DURATION", default_value = "100ms")]
    restart_delay: String,
    /// Give up (errored) after more restarts than this within --within
    #[arg(long, value_name = "N", default_value_t = 10)]
    max_restarts: u32,
    /// The time --max-restarts counts in
    #[arg(long, value_name = "DURATION", default_value = "1m")]
    within: String,
    /// A run this long was a good start: the delay starts over
    #[arg(long, value_name = "DURATION", default_value = "5s")]
    min_uptime: String,
    /// What `xq reload` sends it instead of a restart: HUP
    #[arg(long, value_name = "SIGNAL")]
    reload_signal: Option<String>,
    /// It works when this shell line exits 0
    #[arg(long, value_name = "CMD", conflicts_with_all = ["health_http", "health_tcp"])]
    health_cmd: Option<String>,
    /// It works when this http:// address answers with 200 to 399
    #[arg(long, value_name = "URL", conflicts_with = "health_tcp")]
    health_http: Option<String>,
    /// It works when this port takes a connection
    #[arg(long, value_name = "[HOST:]PORT")]
    health_tcp: Option<String>,
    /// Time between checks
    #[arg(long, value_name = "DURATION", default_value = "10s")]
    health_interval: String,
    /// Failed checks in a row before it is restarted
    #[arg(long, value_name = "N", default_value_t = 3)]
    health_failures: u32,
    /// It may fail this long after a start, until a check first passes
    #[arg(long, value_name = "DURATION", default_value = "30s")]
    health_start: String,
    /// Send its output to journald, not to xq's log
    #[arg(long)]
    journal: bool,
    /// Take a slot in this group (without one, a service takes none)
    #[arg(short, long)]
    group: Option<String>,
    /// A note to show in `xq ps`
    #[arg(short, long)]
    label: Option<String>,
    /// Start after these have succeeded, or are ready if they are services
    #[arg(long, value_name = "JOBS", value_delimiter = ',')]
    after: Vec<String>,
    /// Set a variable for it
    #[arg(short = 'e', long = "env", value_name = "NAME=VALUE")]
    env: Vec<String>,
    /// Run the command as one line of /bin/sh (pipes, redirections)
    #[arg(short, long)]
    shell: bool,
    /// Run this shell line when it is errored, or has ended for good with a failure
    #[arg(long, value_name = "CMD")]
    on_failure: Option<String>,
    /// Send a notification when it stops for good
    #[arg(long)]
    notify: bool,
    #[command(flatten)]
    run: RunArgs,
    #[command(flatten)]
    limits: LimitArgs,
    /// Its command and arguments
    #[arg(last = true, value_name = "COMMAND")]
    command: Vec<OsString>,
}

fn millis(flag: &str, text: Option<&String>) -> Result<Option<i64>, (String, i32)> {
    text.map(|text| duration_ms(flag, text)).transpose()
}

pub(crate) fn start(paths: &Queue, out: &Out, args: StartArgs) -> Outcome {
    if args.command.is_empty() {
        let refs = args.names;
        let code = done(out, ask(paths, &Request::StartAgain { refs })?)?;
        boot(paths);
        return Ok(code);
    }
    let [name] = args.names.as_slice() else {
        return Err((
            "one name for one command: xq start NAME -- COMMAND".into(),
            exit::USAGE,
        ));
    };
    if !paths.local() {
        return Err((
            "start a service on its own machine; --queue-host can stop, restart and list them"
                .into(),
            exit::USAGE,
        ));
    }
    let mut spec = args.limits.spec()?;
    let restart = Restart::parse(&args.restart).ok_or_else(|| {
        (
            format!(
                "--restart {}: give always, on-failure or never",
                args.restart
            ),
            exit::USAGE,
        )
    })?;
    let checked =
        args.health_cmd.is_some() || args.health_http.is_some() || args.health_tcp.is_some();
    let health = Health {
        cmd: args.health_cmd,
        http: args.health_http,
        tcp: args.health_tcp,
        interval_ms: duration_ms("--health-interval", &args.health_interval)?,
        failures: args.health_failures,
        start_ms: duration_ms("--health-start", &args.health_start)?,
        ..Health::default()
    };
    let instances = match &args.instances {
        None => 1,
        Some(text) => project::count(text, cores(), args.limits.cores)
            .map_err(|e| (format!("--{e}"), exit::USAGE))?,
    };
    spec.service = Some(Service {
        app: name.clone(),
        instance: 0,
        instances,
        restart,
        restart_delay_ms: duration_ms("--restart-delay", &args.restart_delay)?,
        max_restarts: args.max_restarts,
        within_ms: duration_ms("--within", &args.within)?,
        min_uptime_ms: duration_ms("--min-uptime", &args.min_uptime)?,
        reload_signal: args.reload_signal,
        port_base: args.port_base,
        watch: args.run.watched(),
        health: checked.then_some(health),
        journal: args.journal,
    });
    args.run.apply(&mut spec, Some(name))?;
    let after = if args.after.is_empty() {
        Vec::new()
    } else {
        resolve(paths, &args.after).map_err(|(m, _)| (format!("--after: {m}"), exit::USAGE))?
    };
    let job = NewJob {
        immediate: args.group.is_none(),
        group: args.group.unwrap_or_else(|| SERVICES.into()),
        name: Some(name.clone()),
        label: args.label,
        shell: args.shell,
        argv: crate::words(args.shell, args.command),
        cwd: crate::folder()?,
        env: crate::environment(true, &args.env)?,
        after,
        hooks: Hooks {
            on_failure: args.on_failure,
            ..Hooks::default()
        },
        notify: args.notify,
        spec,
        ..NewJob::default()
    };
    let jobs = project::instances(job);
    let code = done(out, ask(paths, &Request::Start { jobs })?)?;
    boot(paths);
    Ok(code)
}

fn cores() -> u32 {
    crate::machine::Machine::detect(&crate::config::load_or_default().machine)
        .capacity()
        .cores
}

/// After services change: the daemon starts with the session (or at boot) while there are any.
pub(crate) fn boot(paths: &Queue) {
    let Queue::Local(local) = paths else { return };
    if crate::service::installed(local).is_none() {
        return;
    }
    if let (Ok(services), Ok(timers)) = (services(paths), crate::timers::all(paths)) {
        let wanted = !timers.is_empty() || services.iter().any(|s| !s.job.state.finished());
        if let Err((e, _)) = crate::service::at_boot(local, wanted) {
            eprintln!("xq: services will not start by themselves after a reboot: {e}");
        }
    }
}

// --------------------------------------------------------------------------------------- project files

#[derive(Args, Debug)]
pub(crate) struct UpArgs {
    /// The project file (default: xq.toml in this folder)
    #[arg(value_name = "FILE")]
    file: Option<PathBuf>,
    /// The project file, from another folder
    #[arg(short, long = "file", value_name = "FILE", conflicts_with = "file")]
    from: Option<PathBuf>,
    /// Put [profile.NAME]'s changes on top
    #[arg(long, value_name = "NAME")]
    profile: Option<String>,
    /// Only check the file, and print what it declares
    #[arg(short = 'n', long)]
    dry_run: bool,
}

#[derive(Args, Debug)]
pub(crate) struct DownArgs {
    /// The project file (default: xq.toml in this folder)
    #[arg(value_name = "FILE")]
    file: Option<PathBuf>,
    /// The project file, from another folder
    #[arg(short, long = "file", value_name = "FILE", conflicts_with = "file")]
    from: Option<PathBuf>,
}

pub(crate) fn project_file(file: Option<PathBuf>) -> Result<PathBuf, (String, i32)> {
    let path = file.unwrap_or_else(|| "xq.toml".into());
    path.canonicalize()
        .map_err(|e| (format!("{}: {e}", path.display()), exit::NO_INPUT))
}

fn here_only(paths: &Queue) -> Result<(), (String, i32)> {
    if paths.local() {
        Ok(())
    } else {
        Err((
            "project files work on their own machine".into(),
            exit::USAGE,
        ))
    }
}

pub(crate) fn up(paths: &Queue, out: &Out, args: UpArgs) -> Outcome {
    here_only(paths)?;
    let file = project_file(args.file.or(args.from))?;
    let project = project::read(&file, args.profile.as_deref()).map_err(|e| (e, exit::CONFIG))?;
    let base = crate::environment(true, &[])?;
    let env = |given: &BTreeMap<String, String>| {
        let mut env = base.clone();
        for (name, value) in given {
            crate::set_variable(&mut env, name, value);
        }
        env
    };
    let entries = project
        .entries(&project::Source {
            file: &file,
            env: &env,
            cores: cores(),
        })
        .map_err(|e| (format!("{}: {e}", file.display()), exit::CONFIG))?;
    if args.dry_run {
        for job in entries.iter().flatten() {
            let kind = if job.spec.service.is_some() {
                "service"
            } else {
                "job"
            };
            let shown = crate::ledger::Job {
                argv: job.argv.clone(),
                shell: job.shell,
                ..Default::default()
            };
            let name = job.name.as_deref().unwrap_or_default();
            println!("{kind} {name}: {}", shown.command_line());
        }
        return Ok(exit::OK);
    }
    let request = Request::Up {
        project: file.display().to_string(),
        entries,
    };
    let code = done(out, ask(paths, &request)?)?;
    boot(paths);
    Ok(code)
}

pub(crate) fn down(paths: &Queue, out: &Out, args: DownArgs) -> Outcome {
    here_only(paths)?;
    let file = args.file.or(args.from);
    // A file that is gone still has services: its folder tells which.
    let project = project_file(file.clone()).or_else(|e| {
        let path = file.unwrap_or_else(|| "xq.toml".into());
        let folder = path.parent().filter(|p| !p.as_os_str().is_empty());
        let folder = folder.unwrap_or(std::path::Path::new("."));
        match (folder.canonicalize(), path.file_name()) {
            (Ok(folder), Some(name)) => Ok(folder.join(name)),
            _ => Err(e),
        }
    })?;
    let request = Request::Down {
        project: project.display().to_string(),
    };
    let code = done(out, ask(paths, &request)?)?;
    boot(paths);
    Ok(code)
}

// ------------------------------------------------------------------------------------------------- ps

pub(crate) fn services(paths: &Queue) -> Result<Vec<ServiceView>, (String, i32)> {
    match ask(paths, &Request::Services)? {
        Response::Services { services } => Ok(services),
        r => Err(unexpected(r)),
    }
}

fn role(status: &str) -> Role {
    match status {
        "online" => Role::Done,
        "errored" => Role::Error,
        "starting" | "restarting" | "watching" => Role::Accent,
        "paused" | "stopped" => Role::Warning,
        _ => Role::Muted,
    }
}

/// How often it was started again.
fn restarts(service: &ServiceView) -> i64 {
    let queued = service.job.state == State::Queued;
    (service.job.attempts - i64::from(!queued)).max(0)
}

pub(crate) fn ps(paths: &Queue, out: &Out, json: bool) -> Outcome {
    let services = services(paths)?;
    if json {
        let list: Vec<serde_json::Value> = services
            .iter()
            .map(|s| {
                let mut value = crate::job_json(&s.job);
                value["status"] = s.status.clone().into();
                value["cpu_percent"] = s.cpu.into();
                value["memory"] = s.mem.into();
                value["restarts"] = restarts(s).into();
                value["service"] = serde_json::to_value(&s.job.spec.service).unwrap_or_default();
                value["project"] = s.job.spec.project.clone().into();
                value["log"] = s.log.display().to_string().into();
                value
            })
            .collect();
        println!("{}", serde_json::Value::from(list));
        return Ok(exit::OK);
    }
    if services.is_empty() {
        out.say("no services: xq start NAME -- COMMAND starts one");
        return Ok(exit::OK);
    }
    let now = crate::daemon::now_ms();
    let rows: Vec<Vec<(Role, String)>> = services
        .iter()
        .map(|s| {
            let job = &s.job;
            let up = job
                .started_ms
                .filter(|_| job.state.active())
                .map_or_else(|| "-".into(), |t| elapsed(now - t));
            let status = match (&job.reason, s.status.as_str()) {
                (Some(reason), "errored") => format!("errored ({reason})"),
                (_, status) => status.to_string(),
            };
            vec![
                (
                    Role::Strong,
                    job.name.clone().unwrap_or_else(|| job.id.to_string()),
                ),
                (role(&s.status), status),
                (Role::Time, up),
                (Role::Muted, restarts(s).to_string()),
                (
                    Role::Muted,
                    s.cpu.map_or_else(|| "-".into(), |c| format!("{c:.0}%")),
                ),
                (
                    Role::Muted,
                    s.mem.map_or_else(|| "-".into(), x_term::fmt::size),
                ),
                (
                    Role::Strong,
                    match &job.label {
                        Some(label) => format!("{label}: {}", job.command_line()),
                        None => job.command_line(),
                    },
                ),
            ]
        })
        .collect();
    let header = [
        "NAME", "STATUS", "UPTIME", "RESTARTS", "CPU", "MEMORY", "COMMAND",
    ];
    print!("{}", crate::table(out, &header, rows));
    Ok(exit::OK)
}

pub(crate) fn stop(paths: &Queue, out: &Out, refs: Vec<String>, all: bool) -> Outcome {
    let ids: Vec<i64> = if all {
        services(paths)?
            .iter()
            .filter(|s| !s.job.state.finished())
            .map(|s| s.job.id)
            .collect()
    } else {
        resolve(paths, &refs)?
    };
    let code = done(out, ask(paths, &Request::Stop { refs, all })?)?;
    // Stopped means stopped: the next command may start another on the same port.
    loop {
        let jobs = crate::jobs_by_ids(paths, &ids)?;
        if jobs.iter().all(|j| !j.state.active()) {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    boot(paths);
    Ok(code)
}

// ----------------------------------------------------------------------------------------------- logs

/// How a log's lines are shown.
#[derive(Args, Debug, Clone, Default)]
pub(crate) struct LineArgs {
    /// Put the time before each line
    #[arg(short, long)]
    pub timestamps: bool,
    /// Only what a service wrote to stderr
    #[arg(long)]
    pub stderr: bool,
    /// Only what was written since: 10m, 6h, yesterday 18:00
    #[arg(long, value_name = "WHEN")]
    pub since: Option<String>,
}

impl LineArgs {
    pub fn any(&self) -> bool {
        self.timestamps || self.stderr || self.since.is_some()
    }
}

struct Source {
    id: i64,
    path: PathBuf,
    prefix: String,
    lines: Lines,
    follow: Option<logs::Follow>,
}

/// Prints whole lines of some jobs' logs, merged by time; with `follow`, goes on until `until`'s
/// job ends, or for ever.
fn print_lines(
    paths: &Queue,
    out: &Out,
    mut sources: Vec<Source>,
    how: &LineArgs,
    last: Option<usize>,
    follow: bool,
    until: Option<i64>,
) -> Outcome {
    let since = how.since.as_deref().map(crate::since).transpose()?;
    let theme = &out.theme;
    let io = |e: std::io::Error| (e.to_string(), exit::IO_ERR);
    let show = |prefix: &str, line: &Record| {
        let mut text = Vec::new();
        if how.timestamps {
            let time = line.ms.map_or_else(|| "-".into(), stamp);
            text.extend(theme.paint(Role::Time, &time).into_bytes());
            text.push(b' ');
        }
        text.extend_from_slice(prefix.as_bytes());
        text.extend_from_slice(&line.bytes);
        if !line.bytes.ends_with(b"\n") {
            text.push(b'\n');
        }
        text
    };
    let wanted = |line: &Record| {
        (!how.stderr || line.stream == Stream::Err)
            && since.is_none_or(|since| line.ms.is_some_and(|ms| ms >= since))
    };
    let mut kept: Vec<(usize, Record)> = Vec::new();
    for (n, source) in sources.iter_mut().enumerate() {
        let records = if follow {
            let (records, follow) = logs::records_and_follow(&source.path).map_err(io)?;
            source.follow = Some(follow);
            records
        } else {
            logs::records(&source.path).map_err(io)?
        };
        let mut lines = source.lines.add(records);
        lines.extend(source.lines.rest());
        lines.retain(wanted);
        let skip = last.map_or(0, |last| lines.len().saturating_sub(last));
        kept.extend(lines.into_iter().skip(skip).map(|line| (n, line)));
    }
    // Each log is in its own order already: a stable sort keeps it.
    kept.sort_by_key(|(_, line)| line.ms);
    let mut stdout = std::io::stdout().lock();
    for (n, line) in &kept {
        stdout
            .write_all(&show(&sources[*n].prefix, line))
            .map_err(io)?;
    }
    stdout.flush().map_err(io)?;
    if !follow {
        return Ok(exit::OK);
    }
    let mut looked = std::time::Instant::now();
    let mut ended = None;
    loop {
        for source in &mut sources {
            let Some(follow) = &mut source.follow else {
                continue;
            };
            let mut lines = source.lines.add(follow.records().map_err(io)?);
            if ended.is_some() {
                lines.extend(source.lines.rest());
            }
            for line in lines.iter().filter(|line| wanted(line)) {
                stdout.write_all(&show(&source.prefix, line)).map_err(io)?;
            }
        }
        stdout.flush().map_err(io)?;
        if let Some(code) = ended {
            return Ok(code);
        }
        std::thread::sleep(Duration::from_millis(100));
        if let Some(id) = until
            && looked.elapsed() > Duration::from_millis(400)
        {
            looked = std::time::Instant::now();
            let job = get(paths, &id.to_string(), false)?.job;
            ended = job.state.finished().then(|| crate::job_exit(&job));
        }
    }
}

/// `2026-12-23 14:03:07.123`, here.
fn stamp(ms: i64) -> String {
    x_time::jiff::Timestamp::from_millisecond(ms).map_or_else(
        |_| "?".into(),
        |t| {
            t.to_zoned(x_time::now().time_zone().clone())
                .strftime("%Y-%m-%d %H:%M:%S%.3f")
                .to_string()
        },
    )
}

/// `xq log JOB` with times, one stream or a start.
pub(crate) fn log_lines(
    paths: &Queue,
    out: &Out,
    reference: &str,
    how: &LineArgs,
    last: Option<usize>,
    follow: bool,
) -> Outcome {
    if !paths.local() {
        return Err((
            "--timestamps, --stderr and --since read this machine's logs only".into(),
            exit::USAGE,
        ));
    }
    let detail = get(paths, reference, false)?;
    if how.stderr && detail.job.spec.service.is_none() {
        return Err((
            "--stderr is for services: a job's stdout and stderr are kept together, in order"
                .into(),
            exit::USAGE,
        ));
    }
    let source = Source {
        id: detail.job.id,
        path: detail.log,
        prefix: String::new(),
        lines: Lines::default(),
        follow: None,
    };
    let until = Some(source.id);
    print_lines(paths, out, vec![source], how, last, follow, until)
}

pub(crate) fn logs(
    paths: &Queue,
    out: &Out,
    names: &[String],
    how: &LineArgs,
    last: usize,
    follow: bool,
) -> Outcome {
    if !paths.local() {
        return Err((
            "xq logs reads this machine's logs; over --queue-host, xq log NAME".into(),
            exit::USAGE,
        ));
    }
    let mut services = services(paths)?;
    if !names.is_empty() {
        let ids = resolve(paths, names)?;
        if let Some(id) = ids
            .iter()
            .find(|id| !services.iter().any(|s| s.job.id == **id))
        {
            return Err((
                format!("job {id} is not a service; xq log {id} prints its output"),
                exit::USAGE,
            ));
        }
        services.retain(|s| ids.contains(&s.job.id));
    }
    if services.is_empty() {
        out.say("no services: xq start NAME -- COMMAND starts one");
        return Ok(exit::OK);
    }
    let name = |s: &ServiceView| s.job.name.clone().unwrap_or_else(|| s.job.id.to_string());
    let width = services.iter().map(|s| name(s).len()).max().unwrap_or(0);
    let colours = [
        Role::Accent,
        Role::Done,
        Role::Warning,
        Role::Time,
        Role::Strong,
    ];
    let sources = services
        .iter()
        .enumerate()
        .map(|(n, s)| Source {
            id: s.job.id,
            path: s.log.clone(),
            prefix: format!(
                "{} ",
                out.theme
                    .paint(colours[n % colours.len()], &format!("{:width$} |", name(s)))
            ),
            lines: Lines::default(),
            follow: None,
        })
        .collect();
    print_lines(paths, out, sources, how, Some(last), follow, None)
}

// ------------------------------------------------------------------------------------------ environment

pub(crate) fn env(paths: &Queue, reference: &str, set: &[String], reveal: bool) -> Outcome {
    let set = set
        .iter()
        .map(|pair| crate::pair(pair).map(|(k, v)| (k.as_bytes().to_vec(), v.as_bytes().to_vec())))
        .collect::<Result<Vec<_>, _>>()?;
    let changed = !set.is_empty();
    let request = Request::Env {
        reference: reference.into(),
        set,
    };
    let Response::Env { env } = ask(paths, &request)? else {
        return Err(("the daemon sent no environment".into(), exit::PROTOCOL));
    };
    if changed {
        println!("changed; it applies from the next start");
        return Ok(exit::OK);
    }
    let config = crate::config::load_or_default();
    for (name, value) in env {
        let name = OsString::from_vec(name).to_string_lossy().into_owned();
        let value = String::from_utf8_lossy(&value).into_owned();
        let hidden = !reveal && crate::config::sensitive(&name, &config);
        println!("{name}={}", if hidden { "****" } else { &value });
    }
    Ok(exit::OK)
}

// -------------------------------------------------------------------------------------------- metrics

/// The services and the queue as OpenMetrics text (QD-11).
fn metrics_text(paths: &Queue) -> Result<String, (String, i32)> {
    use std::fmt::Write;
    let services = services(paths)?;
    let mut text = String::new();
    let label = |s: &ServiceView| {
        let service = s.job.spec.service.clone().unwrap_or_default();
        let app = if service.app.is_empty() {
            s.job.id.to_string()
        } else {
            service.app
        };
        let app = app.replace('\\', "\\\\").replace('"', "\\\"");
        format!("{{service=\"{app}\",instance=\"{}\"}}", service.instance)
    };
    type Value = fn(&ServiceView) -> Option<f64>;
    let up: Value = |s| Some(f64::from(s.status == "online"));
    let started: Value = |s| {
        let ms = s.job.started_ms.filter(|_| s.job.state.active())?;
        Some(ms as f64 / 1000.0)
    };
    let gauges: [(&str, &str, &str, Value); 5] = [
        ("xq_service_up", "gauge", "Whether it runs and is ready", up),
        (
            "xq_service_start_time_seconds",
            "gauge",
            "When its process started",
            started,
        ),
        (
            "xq_service_restarts",
            "counter",
            "Starts after the first",
            |s| Some(restarts(s) as f64),
        ),
        (
            "xq_service_cpu_ratio",
            "gauge",
            "CPU use, 1 for one whole CPU",
            |s| s.cpu.map(|c| c / 100.0),
        ),
        ("xq_service_memory_bytes", "gauge", "Memory in use", |s| {
            s.mem.map(|m| m as f64)
        }),
    ];
    for (name, kind, help, value) in gauges {
        let _ = writeln!(text, "# TYPE {name} {kind}\n# HELP {name} {help}");
        let suffix = if kind == "counter" { "_total" } else { "" };
        for service in &services {
            if let Some(value) = value(service) {
                let _ = writeln!(text, "{name}{suffix}{} {value}", label(service));
            }
        }
    }
    let list = Request::List {
        since_ms: Some(crate::daemon::now_ms()),
        all: false,
        ids: None,
    };
    let Response::Queue { jobs, folded, .. } = ask(paths, &list)? else {
        return Err(("the daemon sent no queue".into(), exit::PROTOCOL));
    };
    let mut states: BTreeMap<String, u64> = State::ALL
        .iter()
        .map(|state| (state.name().to_string(), 0))
        .collect();
    for (state, n) in folded {
        *states.entry(state).or_default() += n;
    }
    for job in &jobs {
        *states.entry(job.state.name().into()).or_default() += 1;
    }
    let _ = writeln!(
        text,
        "# TYPE xq_jobs gauge\n# HELP xq_jobs Jobs in the ledger, by state"
    );
    for (state, n) in states {
        let _ = writeln!(text, "xq_jobs{{state=\"{state}\"}} {n}");
    }
    text += "# EOF\n";
    Ok(text)
}

pub(crate) fn metrics(paths: &Queue, out: &Out, listen: Option<&str>) -> Outcome {
    let Some(address) = listen else {
        print!("{}", metrics_text(paths)?);
        return Ok(exit::OK);
    };
    let listener = std::net::TcpListener::bind(address)
        .map_err(|e| (format!("--listen {address}: {e}"), exit::UNAVAILABLE))?;
    let at = listener
        .local_addr()
        .map_or_else(|_| address.to_string(), |a| a.to_string());
    out.say(&format!("serving http://{at}/metrics"));
    let _ = std::io::stdout().flush();
    for stream in listener.incoming() {
        let Ok(mut stream) = stream else { continue };
        let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
        let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
        let mut request = [0u8; 4096];
        let n = stream.read(&mut request).unwrap_or(0);
        let (status, body) = if !request[..n].starts_with(b"GET ") {
            ("405 Method Not Allowed", String::new())
        } else {
            match metrics_text(paths) {
                Ok(text) => ("200 OK", text),
                Err((e, _)) => ("503 Service Unavailable", format!("{e}\n")),
            }
        };
        let _ = write!(
            stream,
            "HTTP/1.1 {status}\r\nContent-Type: application/openmetrics-text; version=1.0.0; \
             charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
    }
    Ok(exit::OK)
}

/// Asks a yes-or-no question on the terminal; no without one.
pub(crate) fn confirm(question: &str) -> bool {
    if !std::io::stdin().is_terminal() || !std::io::stderr().is_terminal() {
        return false;
    }
    eprint!("{question} [y/N] ");
    let _ = std::io::stderr().flush();
    let mut answer = String::new();
    let _ = std::io::stdin().read_line(&mut answer);
    matches!(answer.trim(), "y" | "Y" | "yes")
}
