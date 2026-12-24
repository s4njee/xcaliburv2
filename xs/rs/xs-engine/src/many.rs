//! `xs get` (UX-U41): the same path from several hosts, each into a folder of its own.
//!
//! Every host is a run of its own, with its own connection, so that one that cannot be reached
//! holds up none of the others.

use std::collections::VecDeque;
use std::ffi::OsString;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::Ordering;
use std::thread::JoinHandle;
use std::time::Duration;

use crate::cli;
use crate::plan::Failure;

const HELP: &str = "usage: xs get [options] HOST:PATH... FOLDER

Copy the same path from several computers at once, each into a folder of its own:

    xs get 'web{1..4}:/var/log/app/*.log' logs/{host}/

{1..4} and {a,b} in a host's name stand for several, and {host} in FOLDER for each one's name.
Copies as -a does, with any of xs's options for a copy. Each line says which host it is about.

      --hosts=N    copy from N computers at a time (8 unless given)

The exit code is 0 when every copy worked, that of the failed ones when they agree, and else 23.

To copy a folder called get, write it as ./get";

const AT_ONCE: usize = 8;
/// Hosts one command may name, against a slip such as {1..10000000}.
const MOST: usize = 10_000;

fn usage(text: impl Into<String>) -> Failure {
    (1, text.into())
}

/// `web{1..3}` and `{a,b}.lan`, as a shell writes them out. Zeros at the front are kept.
fn braces(pattern: &str) -> Result<Vec<String>, String> {
    let Some(open) = pattern.find('{') else { return Ok(vec![pattern.to_string()]) };
    let Some(close) = pattern[open..].find('}').map(|at| open + at) else { return Err(format!("{pattern}: a {{ has no }}")) };
    let (before, inside, after) = (&pattern[..open], &pattern[open + 1..close], &pattern[close + 1..]);
    let parts: Vec<String> = match inside.split_once("..") {
        Some((from, to)) => {
            let number = |text: &str| text.parse::<u64>().map_err(|_| format!("{pattern}: {{{inside}}} needs two numbers"));
            let (first, last) = (number(from)?, number(to)?);
            if first.abs_diff(last) >= MOST as u64 {
                return Err(format!("{pattern}: more than {MOST} hosts"));
            }
            let width = if from.starts_with('0') || to.starts_with('0') { from.len().max(to.len()) } else { 0 };
            let mut all: Vec<u64> = (first.min(last)..=first.max(last)).collect();
            if first > last {
                all.reverse();
            }
            all.into_iter().map(|n| format!("{n:0width$}")).collect()
        }
        None => inside.split(',').map(String::from).collect(),
    };
    let rest = braces(after)?;
    if parts.len() * rest.len() > MOST {
        return Err(format!("{pattern}: more than {MOST} hosts"));
    }
    Ok(parts.iter().flat_map(|part| rest.iter().map(move |rest| format!("{before}{part}{rest}"))).collect())
}

/// One host's copy.
#[derive(Debug, PartialEq, Eq)]
struct Job {
    name: String,
    sources: Vec<OsString>,
    dest: OsString,
}

/// The copies that `paths` ask for: one for each host, in the order they are named.
fn jobs(paths: &[OsString]) -> Result<Vec<Job>, String> {
    let [sources @ .., dest] = paths else { return Err("get needs where from and where to".into()) };
    if sources.is_empty() {
        return Err("get needs where from and where to: xs get HOST:PATH... FOLDER".into());
    }
    if cli::parse_remote(dest).remote {
        return Err("get copies to this computer: the folder comes last, and has no HOST:".into());
    }
    let mut jobs: Vec<Job> = Vec::new();
    for source in sources {
        let spec = cli::parse_remote(source);
        let shown = source.to_string_lossy();
        if !spec.remote || spec.host.is_empty() || spec.iroh || spec.xsh || cli::daemon_address(source) || cli::object_url(source)
        {
            return Err(format!("get copies from other computers over ssh (HOST:PATH), not {shown}"));
        }
        let host = std::str::from_utf8(&spec.host).map_err(|_| format!("{shown}: the host is not valid text"))?;
        for host in braces(host)? {
            // An IPv6 address needs its brackets back.
            let host = if host.contains(':') { format!("[{host}]") } else { host };
            let mut from = OsString::from(format!("{host}:"));
            from.push(OsString::from_vec(spec.path.clone()));
            let name = host.rsplit('@').next().unwrap_or_default().trim_matches(['[', ']']).to_string();
            if name.is_empty() || name.starts_with(['-', '.']) || name.contains('/') {
                return Err(format!("{shown}: {host} is no host's name"));
            }
            match jobs.iter_mut().find(|job| job.name == name) {
                Some(job) => job.sources.push(from),
                None => jobs.push(Job { dest: named(dest, &name), name, sources: vec![from] }),
            }
        }
    }
    if jobs.len() > 1 && named(dest, "a") == named(dest, "b") {
        return Err(format!(
            "put {{host}} in {}, so that each computer's files get a folder of their own",
            dest.to_string_lossy()
        ));
    }
    Ok(jobs)
}

/// `dest` with each `{host}` as `name`.
fn named(dest: &OsString, name: &str) -> OsString {
    let mut out = Vec::new();
    let mut rest = dest.as_bytes();
    while let Some(at) = rest.windows(6).position(|word| word == b"{host}") {
        out.extend_from_slice(&rest[..at]);
        out.extend_from_slice(name.as_bytes());
        rest = &rest[at + 6..];
    }
    out.extend_from_slice(rest);
    OsString::from_vec(out)
}

/// Pass on what a run says, with the host's name before each line.
fn pass_on(from: impl Read + Send + 'static, name: String, errors: bool) -> JoinHandle<()> {
    std::thread::spawn(move || {
        let mut from = BufReader::new(from);
        let mut line = Vec::new();
        while from.read_until(b'\n', &mut line).is_ok_and(|read| read > 0) {
            if !line.ends_with(b"\n") {
                line.push(b'\n');
            }
            let said = [name.as_bytes(), b": ", &line[..]].concat();
            // Whole lines, so that no two hosts share one.
            let _ = if errors { std::io::stderr().lock().write_all(&said) } else { std::io::stdout().lock().write_all(&said) };
            line.clear();
        }
    })
}

struct Running {
    name: String,
    child: Child,
    said: [JoinHandle<()>; 2],
}

fn start(options: &[OsString], job: Job) -> Result<Running, Failure> {
    let failed = |error: std::io::Error| (12, format!("cannot start a run: {}", crate::errors::describe(&error)));
    let mut command = Command::new(std::env::current_exe().map_err(failed)?);
    command.arg(crate::defaults::OFF).args(["-a", "--no-progress"]).args(options).arg("--").args(&job.sources).arg(&job.dest);
    let mut child = command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().map_err(failed)?;
    let out = pass_on(child.stdout.take().expect("piped above"), job.name.clone(), false);
    let err = pass_on(child.stderr.take().expect("piped above"), job.name.clone(), true);
    Ok(Running { name: job.name, child, said: [out, err] })
}

/// Tell every run to stop, which leaves no temporary files, and wait for them.
fn stop(running: Vec<Running>) {
    for run in &running {
        // SAFETY: the child has not been waited for, so its pid is still its own.
        unsafe { libc::kill(run.child.id() as i32, libc::SIGTERM) };
    }
    for mut run in running {
        let _ = run.child.wait();
    }
}

fn get(args: &[OsString]) -> Result<i32, Failure> {
    let mut args = args.to_vec();
    let at_once = match crate::plan::take(&mut args, "--hosts")? {
        None => AT_ONCE,
        Some(count) => count
            .to_str()
            .and_then(|count| count.parse().ok())
            .filter(|count| *count > 0)
            .ok_or_else(|| usage("--hosts needs a number from 1"))?,
    };
    let parsed = cli::parse(args.clone()).map_err(|text| usage(crate::with_suggestion(text)))?;
    let json = parsed.progress_mode == crate::progress::Mode::Json;
    let refused = [
        (
            parsed.server || parsed.install.is_some() || parsed.upgrade || parsed.version || parsed.options.list_only,
            "needs a copy: xs get HOST:PATH... FOLDER",
        ),
        (parsed.watch, "does not work with --watch"),
        (json, "does not work with --progress=json"),
        (
            parsed.options.files_from_set
                || parsed.files_from.as_ref().is_some_and(|file| file == "-")
                || parsed.filter_stdin.is_some(),
            "cannot read a list from stdin for several copies: save it in a file",
        ),
    ];
    if let Some((_, why)) = refused.iter().find(|(refused, _)| *refused) {
        return Err(usage(format!("get {why}")));
    }
    let options = crate::backup::options(&args, &parsed);
    let mut left: VecDeque<Job> = jobs(&parsed.paths).map_err(usage)?.into();
    let count = left.len();
    crate::signals::cooperative_io();
    let mut running: Vec<Running> = Vec::new();
    let mut failed: Vec<(String, i32)> = Vec::new();
    while !(left.is_empty() && running.is_empty()) {
        if crate::signals::IO_CANCELLED.load(Ordering::Relaxed) {
            stop(running);
            return Err((crate::signals::EXIT_SIGNAL, "stopped".into()));
        }
        while running.len() < at_once {
            let Some(job) = left.pop_front() else { break };
            match start(&options, job) {
                Ok(run) => running.push(run),
                Err(failure) => {
                    stop(running);
                    return Err(failure);
                }
            }
        }
        let mut at = 0;
        while at < running.len() {
            let Ok(status) = running[at].child.try_wait() else {
                at += 1;
                continue;
            };
            let Some(status) = status else {
                at += 1;
                continue;
            };
            let run = running.swap_remove(at);
            run.said.into_iter().for_each(|said| drop(said.join()));
            let code = status.code().unwrap_or(12);
            if code != 0 {
                failed.push((run.name, code));
            }
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    if failed.is_empty() {
        if parsed.verbose >= 0 && count > 1 {
            crate::progress::eprint(&format!("xs: copied from all {count} computers"));
        }
        return Ok(0);
    }
    failed.sort();
    let code = if failed.iter().all(|(_, code)| *code == failed[0].1) { failed[0].1 } else { 23 };
    let names: Vec<String> = failed.iter().map(|(name, code)| format!("{name} (exit {code})")).collect();
    Err((code, format!("{} of {count} computers failed: {}", failed.len(), names.join(", "))))
}

/// `xs get …`. The exit code.
pub fn run(args: &[OsString]) -> i32 {
    if args.is_empty() || args.iter().take_while(|arg| *arg != "--").any(|arg| arg == "--help") {
        println!("{HELP}");
        return i32::from(args.is_empty());
    }
    crate::backup::finish(get(args))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn braces_are_written_out() {
        assert_eq!(braces("web").unwrap(), ["web"]);
        assert_eq!(braces("web{1..3}").unwrap(), ["web1", "web2", "web3"]);
        assert_eq!(braces("web{08..10}.lan").unwrap(), ["web08.lan", "web09.lan", "web10.lan"]);
        assert_eq!(braces("{a,b}{2..1}").unwrap(), ["a2", "a1", "b2", "b1"]);
        for wrong in ["web{1..", "web{a..b}", "web{1..99999999}", "{1..5000}{1..5000}"] {
            assert!(braces(wrong).is_err(), "{wrong}");
        }
    }

    #[test]
    fn each_host_gets_one_copy() {
        let paths = |text: &str| text.split(' ').map(OsString::from).collect::<Vec<_>>();
        let found = jobs(&paths("me@web{1,2}:/log/*.txt web1:b logs/{host}/")).unwrap();
        assert_eq!(found.len(), 2);
        assert_eq!((found[0].name.as_str(), &found[0].sources[..]), ("web1", &paths("me@web1:/log/*.txt web1:b")[..]));
        assert_eq!(found[1].dest, "logs/web2/");
        assert_eq!(jobs(&paths("web1:a logs")).unwrap()[0].dest, "logs");
        for wrong in ["a{1,2}:x logs", "local logs/{host}", "a:x b:y", "a:x", "..:x logs/{host}", "h::m logs"] {
            assert!(jobs(&paths(wrong)).is_err(), "{wrong}");
        }
    }
}
