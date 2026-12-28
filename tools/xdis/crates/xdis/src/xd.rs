//! `xd` (plan.md E13): `fd … -x command -jN`, with the commands spread over xdis's workers.
//!
//! fd still finds the files, here. xd expands the command for each one exactly as fd would, and
//! runs it on a worker: on this machine in the real directory, or on an ssh worker in a mirror
//! of the file's path, whose new and changed files come back.

use std::collections::HashMap;
use std::ffi::{OsStr, OsString};
use std::io::Write;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};
use std::sync::Arc;

use anyhow::{bail, Context};
use xdis_ledger::{Ledger, RunSpec, RunState, UnitState};

use crate::cli::exit;
use crate::comics::{self, WorkerSpec, WorkerSpecKind};
use crate::config::Config;
use crate::guard;
use crate::job::Job;

const HELP: &str = "\
xd: fd -x, with the commands spread over xdis's workers (plan.md E13)

Usage: xd [fd options and arguments] -x COMMAND... [;] [-j N] [--xd-…]

Everything but -x/--exec, -j/--threads and the --xd- options goes to fd, which finds the files on
this machine. Each command runs on a worker: here in the current directory, as fd would run it,
or on an ssh worker in a mirror of the file's path. Files a remote command creates or changes
under that mirror come back; writes anywhere else (absolute paths, /tmp, the network) do not.
A remote command that fails leaves its file here as it was.

  -j, --threads N         commands at once, over all workers [default: all workers' slots]
  --xd-files FILE         run for the paths in FILE (- is stdin), each ended by a NUL; no fd
  --xd-hosts A=N,B=M      use these workers, with this many commands each
  --xd-local-only         run plain fd
  --xd-fresh              do not resume an interrupted run
  --xd-env VAR            pass VAR from here to remote commands (repeatable)
  --xd-apply-deletes      delete a file here when its remote command succeeded and deleted it
                          (if unchanged)
  --xd-dry-run            print each command and where it may run, and run nothing
  --progress WHEN         auto, always, never, or json: the suite's NDJSON events on stderr
                          (docs/events.md); also --xd-progress
  --xd-help               show this help
  --help-llm              print how to use xd, written for a language model
";

/// The command line, split into fd's part and xd's.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct XdArgs {
    /// For fd, in order.
    pub fd_args: Vec<OsString>,
    /// The paths come from this file (`-`: stdin), not from fd.
    pub files: Option<PathBuf>,
    /// The `-x` command.
    pub exec: Option<Vec<OsString>>,
    /// `-X` was given: fd runs everything (E13.7).
    pub batch: bool,
    pub threads: Option<usize>,
    pub hosts: Option<Vec<(String, usize)>>,
    pub local_only: bool,
    pub fresh: bool,
    pub env: Vec<String>,
    pub dry_run: bool,
    pub apply_deletes: bool,
    pub help: bool,
    /// `--help-llm`: the page for language models.
    pub help_llm: bool,
    /// `--progress`: json for the suite's events.
    pub progress: Option<crate::events::Progress>,
}

fn value(
    args: &mut impl Iterator<Item = OsString>,
    inline: Option<&str>,
    name: &str,
) -> Result<String, String> {
    match inline {
        Some(v) => Ok(v.to_string()),
        None => args
            .next()
            .and_then(|v| v.into_string().ok())
            .ok_or_else(|| format!("{name} needs a value")),
    }
}

fn parse_hosts(text: &str) -> Result<Vec<(String, usize)>, String> {
    text.split(',')
        .map(|part| {
            let (name, n) = part
                .split_once('=')
                .ok_or_else(|| format!("--xd-hosts: {part:?} is not NAME=N"))?;
            let n: usize = n
                .parse()
                .map_err(|_| format!("--xd-hosts: {n:?} is not a number"))?;
            Ok((name.to_string(), n))
        })
        .collect()
}

/// Splits xd's command line (E13.1).
pub fn parse_args(args: impl IntoIterator<Item = OsString>) -> Result<XdArgs, String> {
    let mut out = XdArgs::default();
    let mut args = args.into_iter();
    let mut positional_only = false;
    while let Some(arg) = args.next() {
        if positional_only {
            out.fd_args.push(arg);
            continue;
        }
        let Some(text) = arg.to_str() else {
            out.fd_args.push(arg);
            continue;
        };
        let (flag, inline) = match text.split_once('=') {
            Some((f, v)) if f.starts_with("--") => (f, Some(v)),
            _ => (text, None),
        };
        match flag {
            "--" => {
                positional_only = true;
                out.fd_args.push(arg);
            }
            "-x" | "--exec" => {
                let mut command = Vec::new();
                for a in args.by_ref() {
                    if a == ";" {
                        break;
                    }
                    command.push(a);
                }
                if command.is_empty() {
                    return Err("-x needs a command".into());
                }
                out.exec = Some(command);
            }
            "-X" | "--exec-batch" => {
                out.batch = true;
                out.fd_args.push(arg);
            }
            "-j" | "--threads" => {
                let v = value(&mut args, inline, flag)?;
                out.threads = Some(v.parse().map_err(|_| format!("{flag}: {v:?} is not a number"))?);
            }
            _ if text.starts_with("-j")
                && text[2..].chars().all(|c| c.is_ascii_digit())
                && text.len() > 2 =>
            {
                out.threads = Some(text[2..].parse().expect("digits"));
            }
            "--xd-files" => out.files = Some(value(&mut args, inline, flag)?.into()),
            "--xd-hosts" => out.hosts = Some(parse_hosts(&value(&mut args, inline, flag)?)?),
            "--xd-local-only" => out.local_only = true,
            "--xd-fresh" => out.fresh = true,
            "--xd-env" => out.env.push(value(&mut args, inline, flag)?),
            "--xd-dry-run" => out.dry_run = true,
            "--xd-apply-deletes" => out.apply_deletes = true,
            "--xd-help" => out.help = true,
            "--help-llm" => out.help_llm = true,
            "--progress" | "--xd-progress" => out.progress = Some(value(&mut args, inline, flag)?.parse()?),
            _ if flag.starts_with("--xd-") => {
                return Err(format!("unknown option {flag} (see xd --xd-help)"))
            }
            _ => out.fd_args.push(arg),
        }
    }
    if out.files.is_some() {
        if out.exec.is_none() || out.batch || out.local_only {
            return Err("--xd-files goes with -x, and without --xd-local-only".into());
        }
        if !out.fd_args.is_empty() {
            return Err("--xd-files takes the place of fd: no patterns or fd options".into());
        }
    }
    if out.threads == Some(0) {
        return Err("-j needs at least 1".into());
    }
    Ok(out)
}

// ---------------------------------------------------------------------------------------------
// Placeholders, exactly as fd 10 expands them (E13.2)

#[derive(Debug, Clone, PartialEq, Eq)]
enum Token {
    Text(Vec<u8>),
    Path,
    Basename,
    Parent,
    NoExt,
    BasenameNoExt,
}

fn tokens(arg: &[u8]) -> Vec<Token> {
    const PLACEHOLDERS: [(&[u8], Token); 5] = [
        (b"{}", Token::Path),
        (b"{/}", Token::Basename),
        (b"{//}", Token::Parent),
        (b"{.}", Token::NoExt),
        (b"{/.}", Token::BasenameNoExt),
    ];
    let mut out = Vec::new();
    let mut text = Vec::new();
    let mut i = 0;
    while i < arg.len() {
        let rest = &arg[i..];
        if rest.starts_with(b"{{") || rest.starts_with(b"}}") {
            text.push(rest[0]);
            i += 2;
            continue;
        }
        if let Some((p, t)) = PLACEHOLDERS.iter().find(|(p, _)| rest.starts_with(p)) {
            if !text.is_empty() {
                out.push(Token::Text(std::mem::take(&mut text)));
            }
            out.push(t.clone());
            i += p.len();
            continue;
        }
        text.push(rest[0]);
        i += 1;
    }
    if !text.is_empty() {
        out.push(Token::Text(text));
    }
    out
}

fn basename(path: &Path) -> &OsStr {
    path.file_name().unwrap_or(path.as_os_str())
}

fn dirname(path: &Path) -> OsString {
    path.parent()
        .map(|p| {
            if p.as_os_str().is_empty() {
                OsString::from(".")
            } else {
                p.as_os_str().to_owned()
            }
        })
        .unwrap_or_else(|| path.as_os_str().to_owned())
}

fn remove_extension(path: &Path) -> OsString {
    let stem = path.file_stem().unwrap_or(path.as_os_str());
    let joined = PathBuf::from(dirname(path)).join(stem);
    joined.strip_prefix(".").unwrap_or(&joined).as_os_str().to_owned()
}

/// The command for `path`. With no placeholder anywhere, the path is appended.
pub fn expand(template: &[OsString], path: &OsStr) -> Vec<OsString> {
    let p = Path::new(path);
    let parsed: Vec<Vec<Token>> = template.iter().map(|a| tokens(a.as_bytes())).collect();
    let any = parsed.iter().flatten().any(|t| !matches!(t, Token::Text(_)));
    let mut argv: Vec<OsString> = parsed
        .iter()
        .map(|toks| {
            let mut arg = Vec::new();
            for t in toks {
                match t {
                    Token::Text(b) => arg.extend_from_slice(b),
                    Token::Path => arg.extend_from_slice(path.as_bytes()),
                    Token::Basename => arg.extend_from_slice(basename(p).as_bytes()),
                    Token::Parent => arg.extend_from_slice(dirname(p).as_bytes()),
                    Token::NoExt => arg.extend_from_slice(remove_extension(p).as_bytes()),
                    Token::BasenameNoExt => {
                        arg.extend_from_slice(remove_extension(Path::new(basename(p))).as_bytes())
                    }
                }
            }
            OsString::from_vec(arg)
        })
        .collect();
    if !any {
        argv.push(path.to_owned());
    }
    argv
}

/// Where a file fd printed lives in a remote task's mirror: relative to the mirror's root, which
/// is the command's working directory (E13.4).
pub fn mirror_path(printed: &OsStr) -> PathBuf {
    let p = Path::new(printed);
    p.strip_prefix("/").unwrap_or(p).to_path_buf()
}

// ---------------------------------------------------------------------------------------------
// The run

/// What a run of `xd` does: the job behind its tasks (E13).
#[derive(Debug, Clone, PartialEq)]
pub struct XdJob {
    /// Where fd ran: relative paths are relative to it.
    pub cwd: PathBuf,
    /// The `-x` command, unexpanded.
    pub template: Vec<OsString>,
    /// The paths fd printed, keyed by their absolute form.
    pub printed: HashMap<PathBuf, OsString>,
    /// Variables for remote commands, with their values here.
    pub env: Vec<(String, String)>,
    pub apply_deletes: bool,
}

impl XdJob {
    pub fn absolute(&self, printed: &OsStr) -> PathBuf {
        self.cwd.join(printed)
    }
}

fn fd_program(config: &Config) -> PathBuf {
    config
        .coordinator
        .fd_path
        .as_ref()
        .map_or_else(|| PathBuf::from("fd"), |p| p.resolve_local())
}

/// Runs `fd --print0 --color never ARGS`; its stderr passes through.
fn find(fd: &Path, args: &[OsString]) -> anyhow::Result<(Vec<OsString>, i32)> {
    let out = Command::new(fd)
        .args(["--print0", "--color", "never"])
        .args(args)
        .stderr(std::process::Stdio::inherit())
        .output()
        .with_context(|| format!("run {}", fd.display()))?;
    Ok((split_paths(&out.stdout), out.status.code().unwrap_or(1)))
}

fn split_paths(list: &[u8]) -> Vec<OsString> {
    list.split(|b| *b == 0)
        .filter(|p| !p.is_empty())
        .map(|p| OsString::from_vec(p.to_vec()))
        .collect()
}

/// The paths in `file`, each once: a run has one unit for a path.
fn listed(file: &Path) -> anyhow::Result<Vec<OsString>> {
    use std::io::Read;
    let mut list = Vec::new();
    if file == Path::new("-") {
        std::io::stdin()
            .read_to_end(&mut list)
            .context("--xd-files: read stdin")?;
    } else {
        list = std::fs::read(file).with_context(|| format!("--xd-files: read {}", file.display()))?;
    }
    if !list.contains(&0) && list.contains(&b'\n') {
        // The whole list would be one path that does not exist, and nothing would run.
        bail!(
            "--xd-files: {} has a path on each line, and xd needs a NUL after each: use \
             `find -print0`, or `tr '\\n' '\\0'`",
            file.display()
        );
    }
    let mut paths = split_paths(&list);
    let mut seen = std::collections::HashSet::new();
    paths.retain(|p| seen.insert(p.clone()));
    Ok(paths)
}

/// Gives each worker its share of `-j N` (E13.6): the local worker first, the rest in proportion
/// to the others' slots.
fn split(
    specs: &mut Vec<WorkerSpec>,
    threads: Option<usize>,
    hosts: Option<&[(String, usize)]>,
) -> anyhow::Result<()> {
    if let Some(hosts) = hosts {
        for (name, _) in hosts {
            if !specs.iter().any(|s| &s.name == name) {
                bail!("--xd-hosts: no worker named {name:?}");
            }
        }
        specs.retain(|s| hosts.iter().any(|(n, k)| *n == s.name && *k > 0));
        for s in specs.iter_mut() {
            s.slots = hosts.iter().find(|(n, _)| *n == s.name).map(|(_, k)| *k);
        }
        return Ok(());
    }
    let Some(mut left) = threads else {
        return Ok(());
    };
    let local = specs.iter().position(|s| s.kind == WorkerSpecKind::Local);
    if let Some(i) = local {
        let n = specs[i].slots.unwrap_or(1).min(left);
        specs[i].slots = Some(n);
        left -= n;
    }
    let remote: Vec<usize> = (0..specs.len()).filter(|i| Some(*i) != local).collect();
    let weights: Vec<usize> = remote
        .iter()
        .map(|i| specs[*i].slots.unwrap_or(1).max(1))
        .collect();
    let total: usize = weights.iter().sum();
    let mut given = 0;
    for (k, i) in remote.iter().enumerate() {
        let share = if k + 1 == remote.len() {
            left - given
        } else {
            left * weights[k] / total.max(1)
        };
        given += share;
        specs[*i].slots = Some(share);
    }
    specs.retain(|s| s.slots != Some(0));
    Ok(())
}

fn shell_words(argv: &[OsString]) -> String {
    argv.iter()
        .map(|a| {
            let s = a.to_string_lossy();
            if !s.is_empty()
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_./=:,+@%".contains(&b))
            {
                s.into_owned()
            } else {
                crate::remote::sh_quote(&s)
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

pub fn main() -> ExitCode {
    crate::legacy_env();
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    let xa = match parse_args(args) {
        Ok(xa) => xa,
        Err(e) => {
            eprintln!("xd: {e}");
            return ExitCode::from(exit::USAGE);
        }
    };
    let code = match run(xa) {
        Ok(code) => code,
        Err(e) => {
            if crate::events::on() {
                crate::events::error("failed", &format!("{e:#}"));
            } else {
                eprintln!("xd: {e:#}");
            }
            exit::FAILED
        }
    };
    crate::events::done(code);
    ExitCode::from(code)
}

fn run(xa: XdArgs) -> anyhow::Result<u8> {
    if xa.help {
        return Ok(x_term::out::print(HELP) as u8);
    }
    if xa.help_llm {
        return Ok(x_term::llm::print(include_str!("../../../../../docs/llm/xd.md")) as u8);
    }
    let config = Config::load(crate::cli::env_var("config").as_deref().map(Path::new))?;
    // Before fd or any worker starts, so that everything xd runs here inherits it.
    if let Some(n) = config.coordinator.cores {
        crate::cpus::limit_to_cores(n as usize)?;
    }
    let fd = fd_program(&config);
    if xa.exec.is_none() && matches!(&xa.fd_args[..], [arg] if arg == "--version" || arg == "-V") {
        // fd's answer alone would look like fd itself.
        let found = Command::new(&fd).arg("--version").output();
        let found = found.map_or_else(
            |e| format!("not found ({e})"),
            |o| String::from_utf8_lossy(&o.stdout).trim().to_owned(),
        );
        let text = format!("xd {}\nfinds files with {}: {found}\n", env!("CARGO_PKG_VERSION"), fd.display());
        return Ok(x_term::out::print(&text) as u8);
    }
    let Some(template) = xa.exec.clone().filter(|_| !xa.batch && !xa.local_only) else {
        // Plain fd: no -x, -X (E13.7), or --xd-local-only.
        let mut cmd = Command::new(&fd);
        cmd.args(&xa.fd_args);
        if let Some(x) = &xa.exec {
            cmd.arg("-x").args(x).arg(";");
        }
        if let Some(j) = xa.threads {
            cmd.arg("-j").arg(j.to_string());
        }
        let e = cmd.exec();
        bail!("run {}: {e}", fd.display());
    };
    let (paths, fd_status) = match &xa.files {
        Some(file) => (listed(file)?, 0),
        None => find(&fd, &xa.fd_args)?,
    };
    if fd_status == 2 {
        return Ok(2);
    }
    let cwd = std::env::current_dir().context("find the current directory")?;
    let own = [cwd.join(guard::XDIS_DIR), cwd.join(guard::LEGACY_DIR)];
    let paths: Vec<OsString> = paths
        .into_iter()
        .filter(|p| !own.iter().any(|o| cwd.join(p).starts_with(o)))
        .collect();
    // fd found its files a moment ago, but a list can be old, or made in another directory.
    let missing: Vec<&OsString> = match xa.files {
        Some(_) => paths
            .iter()
            .filter(|p| cwd.join(p).symlink_metadata().is_err())
            .collect(),
        None => Vec::new(),
    };
    let missing_line = missing.first().map(|first| {
        format!(
            "xd: {} of {} paths in the list do not exist and are left out, such as {}",
            missing.len(),
            paths.len(),
            first.to_string_lossy()
        )
    });
    if xa.dry_run {
        if let Some(line) = &missing_line {
            eprintln!("{line}");
        }
        let mut stdout = std::io::stdout().lock();
        for p in paths.iter().filter(|p| !missing.contains(p)) {
            let local_only = !cwd.join(p).symlink_metadata().is_ok_and(|m| m.is_file());
            let host = if local_only { "local" } else { "any worker" };
            writeln!(stdout, "{host}\t{}", shell_words(&expand(&template, p)))?;
        }
        eprintln!("xd: remote commands see a mirror of each file's path; only files they create or change there come back.");
        return Ok(exit::OK);
    }
    crate::events::choose(xa.progress.unwrap_or_default());
    crate::events::start("xd", "exec", &[("files", paths.len().into())]);
    let mut env = Vec::new();
    for var in &xa.env {
        match std::env::var(var) {
            Ok(v) => env.push((var.clone(), v)),
            Err(_) => bail!("--xd-env {var}: it is not set here"),
        }
    }
    let job = XdJob {
        printed: paths.iter().map(|p| (cwd.join(p), p.clone())).collect(),
        cwd: cwd.clone(),
        template: template.clone(),
        env,
        apply_deletes: xa.apply_deletes,
    };
    let db = crate::cli::env_var("db")
        .map(PathBuf::from)
        .or_else(Ledger::default_path)
        .context("cannot find the ledger: set XDG_STATE_HOME or HOME, or XCAL_XDIS_DB")?;
    let mut workers = crate::cli::worker_specs(&config, &[], None)?;
    split(&mut workers, xa.threads, xa.hosts.as_deref())?;
    let opts = comics::Options {
        job: Job::Xd(Arc::new(job)),
        input: cwd.clone(),
        output: None,
        smaller_only: false,
        chunk_pages: 1,
        open_units: 64,
        workers,
        xs_rs: config.coordinator.xs_rs_path.resolve_local(),
        state_dir: db.parent().map_or_else(|| PathBuf::from("."), Path::to_path_buf),
        staging: config
            .coordinator
            .staging
            .as_ref()
            .map(crate::config::HostPath::resolve_local),
        accept_mismatch: Vec::new(),
        exclude_workers: Vec::new(),
        ignore_czbtoavif: true,
        page_timeout: std::time::Duration::from_secs(120),
        drain_timeout: std::time::Duration::from_secs(120),
        retry_failures: false,
        verbose: false,
    };
    let signals = comics::interrupt_signals()?;
    let _lock = guard::lock(&cwd)?;
    let lossy = |v: &[OsString]| {
        v.iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect::<Vec<_>>()
    };
    let mut options = serde_json::json!({ "fd": lossy(&xa.fd_args), "exec": lossy(&template) });
    if xa.files.is_some() {
        // The same list resumes the run, wherever it is read from.
        let list = paths.join(OsStr::new("\0"));
        let hash = xxhash_rust::xxh3::xxh3_128(list.as_bytes());
        options["files"] = format!("{hash:032x}").into();
    }
    let spec = RunSpec {
        job: "xd".into(),
        input: cwd,
        output: None,
        options,
    };
    if let Some(parent) = db.parent() {
        std::fs::create_dir_all(parent).with_context(|| format!("create {}", parent.display()))?;
    }
    let mut ledger = Ledger::open(&db)?;
    let opened = ledger.open_run(&spec, xa.fresh)?;
    if opened.resumed {
        let done = ledger
            .units(&opened.run.id)?
            .iter()
            .filter(|u| u.state == UnitState::Committed)
            .count();
        crate::events::say(format!("resuming: {done} of {} done", paths.len()), false);
    }
    if let Some(line) = &missing_line {
        crate::events::say(line, true);
    }
    let summary = comics::run(&mut ledger, &opened.run, &opts, signals, std::io::stderr())?;
    crate::events::totals(crate::events::summary_fields(&summary));
    if summary.interrupted {
        return Ok(exit::INTERRUPTED);
    }
    // Like fd, the next xd runs everything again, failures included (E13.8).
    ledger.set_run_state(&opened.run.id, RunState::Completed)?;
    // The commands of an interrupted run may have moved or deleted their files.
    let left_out = missing_line.is_some() && !opened.resumed;
    Ok(if summary.failed > 0 || fd_status != 0 || left_out {
        exit::FAILED
    } else {
        exit::OK
    })
}

/// xd's own options, for the man page and completions (plan.md CONTRACT-2); a test checks that
/// [`parse_args`] takes each one and that [`HELP`] lists it. The rest go to fd.
#[cfg(test)]
const OPTIONS: &[x_docs::Opt] = &[
    x_docs::Opt::value(Some('x'), "exec", "COMMAND", "run COMMAND for each file, on xdis's workers (ends at ;)"),
    x_docs::Opt::value(Some('X'), "exec-batch", "COMMAND", "run COMMAND once with every file: fd runs it, here"),
    x_docs::Opt::value(Some('j'), "threads", "N", "commands at once, over all workers [default: all workers' slots]"),
    x_docs::Opt::value(None, "xd-files", "FILE", "run for the paths in FILE (- is stdin), each ended by a NUL; no fd"),
    x_docs::Opt::value(None, "xd-hosts", "A=N,B=M", "use these workers, with this many commands each"),
    x_docs::Opt::flag(None, "xd-local-only", "run plain fd"),
    x_docs::Opt::flag(None, "xd-fresh", "do not resume an interrupted run"),
    x_docs::Opt::value(None, "xd-env", "VAR", "pass VAR from here to remote commands (repeatable)"),
    x_docs::Opt::flag(None, "xd-apply-deletes", "delete a file here when its remote command succeeded and deleted it (if unchanged)"),
    x_docs::Opt::flag(None, "xd-dry-run", "print each command and where it may run, and run nothing"),
    x_docs::Opt {
        short: None,
        long: Some("progress"),
        value: Some("WHEN"),
        optional: false,
        help: "auto, always, never, or json: the suite's NDJSON events on stderr (docs/events.md)",
        aliases: &["xd-progress"],
    },
    x_docs::Opt::flag(None, "xd-help", "show this help"),
    x_docs::Opt::flag(None, "help-llm", "print how to use xd, written for a language model"),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_list_takes_the_place_of_fd() {
        let args = |line: &str| parse_args(line.split(' ').map(OsString::from));
        let ok = args("--xd-files list -j2 -x gzip {}").unwrap();
        assert_eq!(ok.files.as_deref(), Some(Path::new("list")));
        assert!(args("--xd-files list").is_err());
        assert!(args("--xd-files list -e txt -x gzip").is_err());
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("list");
        std::fs::write(&file, b"a b\0c\nd\0a b\0").unwrap();
        assert_eq!(listed(&file).unwrap(), ["a b", "c\nd"]);
    }

    #[test]
    fn man_page_and_completions_follow_the_options() {
        for opt in OPTIONS {
            let mut spellings = opt.spellings(match opt.long {
                Some("progress") => "json",
                Some("xd-hosts") => "local=1",
                _ => "1",
            });
            if let Some(long @ ("exec" | "exec-batch")) = opt.long {
                // The command is the words after it, up to `;`.
                spellings = vec![vec![format!("--{long}"), "true".into()], vec![format!("-{}", opt.short.unwrap()), "true".into()]];
            }
            if opt.long == Some("xd-files") {
                // It needs a command.
                for spelling in &mut spellings {
                    spelling.extend(["-x".into(), "true".into()]);
                }
            }
            for spelling in spellings {
                let parsed = parse_args(spelling.iter().map(OsString::from));
                assert!(parsed.is_ok(), "{spelling:?}: {parsed:?}");
                let parsed = parsed.unwrap();
                // -X is xd's to notice and fd's to run.
                assert!(parsed.fd_args.is_empty() || parsed.batch, "{spelling:?} went to fd");
            }
            let long = opt.long.unwrap();
            let listed = HELP.contains(&format!("--{long}")) || ["exec", "exec-batch"].contains(&long);
            assert!(listed, "--{long} is not in xd's help");
        }
        let cmd = x_docs::command(
            "xd",
            "fd -x, with the commands spread over xdis's workers",
            "xd [fd options and arguments] -x COMMAND... [;] [-j N] [--xd-...]",
            OPTIONS,
            Some("FD ARGUMENTS"),
        );
        x_docs::check(cmd, include_str!("../../../man/xd.roff"));
    }

    fn os(v: &[&str]) -> Vec<OsString> {
        v.iter().map(OsString::from).collect()
    }

    #[test]
    fn arguments_are_split_between_fd_and_xd() {
        let a = parse_args(os(&[
            "-e",
            "mkv",
            "-x",
            "ffmpeg",
            "-i",
            "{}",
            "{.}.av1.mkv",
            ";",
            "-H",
            "-j4",
            "--xd-env",
            "PATH",
            "--xd-hosts=local=2,far=3",
        ]))
        .unwrap();
        assert_eq!(a.fd_args, os(&["-e", "mkv", "-H"]));
        assert_eq!(a.exec, Some(os(&["ffmpeg", "-i", "{}", "{.}.av1.mkv"])));
        assert_eq!(a.threads, Some(4));
        assert_eq!(a.env, ["PATH"]);
        assert_eq!(a.hosts, Some(vec![("local".into(), 2), ("far".into(), 3)]));
        let b = parse_args(os(&["--threads", "8", "-x", "echo", "--", "-x"])).unwrap();
        assert_eq!(b.exec, Some(os(&["echo", "--", "-x"])));
        assert_eq!(b.threads, Some(8));
        assert!(parse_args(os(&["--xd-nope"])).is_err());
        assert!(parse_args(os(&["-x"])).is_err());
        let c = parse_args(os(&["--", "-x", "pattern"])).unwrap();
        assert_eq!(c.fd_args, os(&["--", "-x", "pattern"]));
        assert_eq!(c.exec, None);
        assert!(parse_args(os(&["-X", "rm"])).unwrap().batch);
    }

    #[test]
    fn placeholders_expand_like_fd() {
        let t = os(&["cmd", "{}", "{/}", "{//}", "{.}", "{/.}", "x{}y", "{{}}", "{"]);
        let e = |p: &str| {
            expand(&t, OsStr::new(p))
                .into_iter()
                .map(|a| a.into_string().unwrap())
                .collect::<Vec<_>>()
        };
        assert_eq!(
            e("./sub/b.tar.gz"),
            [
                "cmd",
                "./sub/b.tar.gz",
                "b.tar.gz",
                "./sub",
                "sub/b.tar",
                "b.tar",
                "x./sub/b.tar.gzy",
                "{}",
                "{"
            ]
        );
        assert_eq!(e("./a.txt")[1..6], ["./a.txt", "a.txt", ".", "a", "a"]);
        assert_eq!(e("./.hid")[3..6], [".", ".hid", ".hid"]);
        assert_eq!(e("sub/b.tar.gz")[3..5], ["sub", "sub/b.tar"]);
        assert_eq!(e("/abs/x.y")[3..5], ["/abs", "/abs/x"]);
        assert_eq!(
            expand(&os(&["echo", "hi"]), OsStr::new("./a")),
            os(&["echo", "hi", "./a"])
        );
    }

    #[test]
    fn mirror_paths_are_relative() {
        assert_eq!(mirror_path(OsStr::new("./sub/a")), PathBuf::from("./sub/a"));
        assert_eq!(mirror_path(OsStr::new("/abs/a")), PathBuf::from("abs/a"));
    }

    #[test]
    fn threads_are_split_local_first() {
        let spec = |name: &str, slots, local| WorkerSpec {
            name: name.into(),
            slots: Some(slots),
            kind: if local {
                WorkerSpecKind::Local
            } else {
                WorkerSpecKind::Ssh {
                    host: "h".into(),
                    scratch: "s".into(),
                    xs_rs: "x".into(),
                }
            },
        };
        let all = vec![
            spec("local", 6, true),
            spec("far", 20, false),
            spec("mac", 10, false),
        ];
        let mut w = all.clone();
        split(&mut w, Some(4), None).unwrap();
        assert_eq!(
            w.iter().map(|s| (s.name.as_str(), s.slots)).collect::<Vec<_>>(),
            [("local", Some(4))]
        );
        let mut w = all.clone();
        split(&mut w, Some(15), None).unwrap();
        assert_eq!(
            w.iter().map(|s| s.slots.unwrap()).collect::<Vec<_>>(),
            [6, 6, 3],
            "{w:?}"
        );
        let mut w = all.clone();
        split(&mut w, None, Some(&[("far".into(), 2)])).unwrap();
        assert_eq!(
            w.iter().map(|s| (s.name.as_str(), s.slots)).collect::<Vec<_>>(),
            [("far", Some(2))]
        );
        assert!(split(&mut all.clone(), None, Some(&[("nope".into(), 1)])).is_err());
    }
}
