//! Many jobs at once (plan.md QB-7 to QB-9): a workflow file (`xq run`), a job for each file
//! (`xq --each`), and the graph of what waits for what.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::io::{IsTerminal, Read};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};

use clap::Args;
use x_term::{Role, exit};

use crate::ledger::{Job, NewJob, State};
use crate::project;
use crate::proto::{Request, Response};
use crate::queue::Queue;
use crate::spec::Files;
use crate::{Out, Outcome, ask, unexpected};

/// Of more than this, xdis makes one run.
pub(crate) const MOST: usize = 10_000;

#[derive(Args, Debug)]
pub(crate) struct FlowArgs {
    /// The workflow: jobs in [jobs.NAME] tables, as in a project's xq.toml
    #[arg(value_name = "FILE")]
    file: PathBuf,
    /// The batch's name (default: the file's)
    #[arg(short, long)]
    name: Option<String>,
    /// Put [profile.NAME]'s changes on top
    #[arg(long, value_name = "NAME")]
    profile: Option<String>,
    /// Only check the file, and print the jobs in the order they depend on one another
    #[arg(long)]
    dry_run: bool,
    /// Wait for all of it, and exit 1 if a job did not succeed
    #[arg(short, long)]
    wait: bool,
}

pub(crate) fn run(paths: &Queue, out: &Out, args: FlowArgs) -> Outcome {
    if !paths.local() {
        return Err(("run a workflow file on its own machine".into(), exit::USAGE));
    }
    let file = args
        .file
        .canonicalize()
        .map_err(|e| (format!("{}: {e}", args.file.display()), exit::NO_INPUT))?;
    let bad = |e: String| (format!("{}: {e}", file.display()), exit::CONFIG);
    let project = project::read(&file, args.profile.as_deref()).map_err(|e| (e, exit::CONFIG))?;
    if let Some(name) = project.services.keys().next() {
        return Err(bad(format!(
            "[services.{name}]: xq run takes jobs only; xq up starts services"
        )));
    }
    let base = crate::environment(true, &[])?;
    let env = |given: &BTreeMap<String, String>| {
        let mut env = base.clone();
        for (name, value) in given {
            crate::set_variable(&mut env, name, value);
        }
        env
    };
    let source = project::Source {
        file: &file,
        env: &env,
        cores: 1,
    };
    let mut jobs: Vec<NewJob> = Vec::new();
    for mut job in project.entries(&source).map_err(bad)?.into_iter().flatten() {
        job.spec.task = job.name.take();
        jobs.push(job);
    }
    if jobs.is_empty() {
        return Err(bad("it has no [jobs.NAME]".into()));
    }
    if args.dry_run {
        for job in &jobs {
            let shown = Job {
                argv: job.argv.clone(),
                shell: job.shell,
                ..Job::default()
            };
            let task = job.spec.task.as_deref().unwrap_or_default();
            let after = match job.spec.after.as_slice() {
                [] => String::new(),
                after => format!(" (after {})", after.join(", ")),
            };
            println!("{task}{after}: {}", shown.command_line());
        }
        return Ok(exit::OK);
    }
    let stem = file.file_stem().unwrap_or_default().to_string_lossy();
    let name = args.name.unwrap_or_else(|| stem.into_owned());
    submit(paths, out, name, jobs, args.wait)
}

/// Queues a batch, all of it or nothing.
pub(crate) fn submit(
    paths: &Queue,
    out: &Out,
    name: String,
    mut jobs: Vec<NewJob>,
    wait: bool,
) -> Outcome {
    let n = jobs.len();
    // Sent once when all have the same.
    let env = jobs.first().map(|j| j.env.clone()).unwrap_or_default();
    if jobs.iter().all(|j| j.env == env) {
        jobs.iter_mut().for_each(|j| j.env.clear());
    }
    let Response::Batch { id, ids } = ask(paths, &Request::AddBatch { name, env, jobs })? else {
        return Err((
            "the daemon did not say the batch's id".into(),
            exit::PROTOCOL,
        ));
    };
    if wait {
        if !out.quiet {
            eprintln!("xq: batch %{id}: {n} jobs queued");
        }
        let refs: Vec<String> = ids.iter().map(i64::to_string).collect();
        return crate::wait(paths, out, &refs, false);
    }
    if std::io::stdout().is_terminal() {
        out.say(&format!(
            "batch {}: {n} jobs queued (xq list %{id})",
            out.theme.bold(Role::Strong, &format!("%{id}"))
        ));
    } else {
        out.say(&format!("%{id}"));
    }
    Ok(exit::OK)
}

// ---------------------------------------------------------------------------------------- one a file

/// The items of `--each GLOB` and `--each-line`.
pub(crate) fn items(globs: &[String], lines: bool) -> Result<Vec<Vec<u8>>, (String, i32)> {
    let mut out: Vec<Vec<u8>> = Vec::new();
    for pattern in globs {
        let found = expand(pattern).map_err(|e| (format!("--each {e}"), exit::USAGE))?;
        if found.is_empty() {
            return Err((format!("--each {pattern}: no such files"), exit::NO_INPUT));
        }
        out.extend(found.into_iter().map(|p| p.into_os_string().into_vec()));
    }
    if lines {
        let mut text = Vec::new();
        std::io::stdin()
            .read_to_end(&mut text)
            .map_err(|e| (format!("--each-line: {e}"), exit::IO_ERR))?;
        let lines = text.split(|b| *b == b'\n');
        let lines = lines.map(|l| l.strip_suffix(b"\r").unwrap_or(l));
        out.extend(lines.filter(|l| !l.is_empty()).map(<[u8]>::to_vec));
    }
    let mut seen = BTreeSet::new();
    out.retain(|item| seen.insert(item.clone()));
    if out.is_empty() {
        return Err(("--each-line: stdin had no lines".into(), exit::NO_INPUT));
    }
    Ok(out)
}

/// The files a pattern names, in order: `*.mkv`, `src/**/*.c`. As in a shell, `*` leaves out names
/// that start with a dot, unless the pattern has one there.
fn expand(pattern: &str) -> Result<Vec<PathBuf>, String> {
    if !pattern.contains(['*', '?', '[', '{']) {
        let path = PathBuf::from(pattern);
        return Ok(path.symlink_metadata().map_or(Vec::new(), |_| vec![path]));
    }
    let glob = globset::GlobBuilder::new(pattern)
        .literal_separator(true)
        .build()
        .map_err(|e| format!("{pattern}: {e}"))?
        .compile_matcher();
    // From the last folder before the first wildcard down, as deep as the pattern goes.
    let parts: Vec<&str> = pattern.split('/').collect();
    let plain = parts
        .iter()
        .take_while(|p| !p.contains(['*', '?', '[', '{']))
        .count();
    let base = parts[..plain].join("/");
    let base = match (base.is_empty(), pattern.starts_with('/')) {
        (true, true) => PathBuf::from("/"),
        (true, false) => PathBuf::from("."),
        _ => PathBuf::from(base),
    };
    let depth = if pattern.contains("**") {
        None
    } else {
        Some(parts.len() - plain)
    };
    let hidden = parts[plain..].iter().any(|p| p.starts_with('.'));
    let mut out: Vec<PathBuf> = ignore::WalkBuilder::new(&base)
        .standard_filters(false)
        .hidden(!hidden)
        .max_depth(depth)
        .build()
        .flatten()
        .filter(|entry| entry.depth() > 0)
        .map(|entry| {
            let path = entry.into_path();
            path.strip_prefix("./")
                .map(Path::to_path_buf)
                .unwrap_or(path)
        })
        .filter(|path| glob.is_match(path))
        .collect();
    out.sort();
    Ok(out)
}

/// Fills fd's placeholders in a word: `{}` the item, `{.}` without its extension, `{/}` its file
/// name, `{//}` its folder, `{/.}` its file name without the extension. `quote`: for a shell line.
fn fill(word: &[u8], item: &[u8], quote: bool) -> (Vec<u8>, bool) {
    let path = Path::new(std::ffi::OsStr::from_bytes(item));
    let bytes = |p: Option<&std::ffi::OsStr>| p.map_or(item.to_vec(), |p| p.as_bytes().to_vec());
    let parent = || match path.parent() {
        Some(p) if !p.as_os_str().is_empty() => p.as_os_str().as_bytes().to_vec(),
        _ => b".".to_vec(),
    };
    let mut out = Vec::new();
    let mut filled = false;
    let mut rest = word;
    'word: while !rest.is_empty() {
        for (mark, value) in [
            ("{}", item.to_vec()),
            ("{.}", path.with_extension("").into_os_string().into_vec()),
            ("{/}", bytes(path.file_name())),
            ("{//}", parent()),
            ("{/.}", bytes(path.file_stem())),
        ] {
            if let Some(after) = rest.strip_prefix(mark.as_bytes()) {
                if quote {
                    out.push(b'\'');
                    for b in value {
                        match b {
                            b'\'' => out.extend(b"'\\''"),
                            b => out.push(b),
                        }
                    }
                    out.push(b'\'');
                } else {
                    out.extend(value);
                }
                rest = after;
                filled = true;
                continue 'word;
            }
        }
        out.push(rest[0]);
        rest = &rest[1..];
    }
    (out, filled)
}

/// One job for each item. A command without a placeholder gets the item at its end.
pub(crate) fn each(job: &NewJob, items: Vec<Vec<u8>>) -> Vec<NewJob> {
    items
        .into_iter()
        .map(|item| {
            let mut job = job.clone();
            let mut any = false;
            for word in &mut job.argv {
                let (new, filled) = fill(word, &item, job.shell);
                *word = new;
                any |= filled;
            }
            if !any && job.shell {
                let (quoted, _) = fill(b" {}", &item, true);
                job.argv[0].extend(quoted);
            } else if !any {
                job.argv.push(item.clone());
            }
            let folder = PathBuf::from(OsString::from_vec(job.cwd.clone()));
            let files = &mut job.spec.files;
            for path in files.send.iter_mut().chain(&mut files.bring) {
                let filled = fill(path.as_bytes(), &item, false).0;
                let filled = String::from_utf8_lossy(&filled);
                // One that is not in the folder is refused with the job.
                *path = Files::relative(&folder, &filled).unwrap_or_else(|_| filled.into());
            }
            job.spec.task = Some(String::from_utf8_lossy(&item).into_owned());
            job.name = None;
            job
        })
        .collect()
}

/// `job` for all of `items` as one run of xd (QH-2), which reads them as its input. xd fills the
/// same placeholders, on every machine that xdis has.
pub(crate) fn one_run(job: &mut NewJob, items: &[Vec<u8>]) -> Result<Vec<u8>, String> {
    let spec = &job.spec;
    if job.shell {
        return Err("a shell line (-s): write it as sh -c '…' sh {}".into());
    }
    if job.on.is_some() {
        return Err("--on: xdis has its own workers (xdis hosts)".into());
    }
    if spec.stdin.is_some() || spec.service.is_some() {
        return Err("--stdin and --watch".into());
    }
    if job.argv.iter().any(|word| word == b";") {
        return Err("a lone ; in the command".into());
    }
    let mut argv: Vec<Vec<u8>> = vec![b"xd".to_vec(), b"--xd-files=-".to_vec()];
    // What -e set here is for the commands, wherever they run.
    for (name, _) in &job.env {
        if let Some(name) = name.strip_prefix(crate::remote::PASS.as_bytes()) {
            argv.push([b"--xd-env=", name].concat());
        }
    }
    argv.push(b"-x".to_vec());
    for word in &job.argv {
        // There, {{ stands for {.
        let word = bytes_replaced(word, b"{{", b"{{{{");
        argv.push(bytes_replaced(&word, b"}}", b"}}}}"));
    }
    job.argv = argv;
    let mut list = Vec::new();
    for item in items {
        list.extend_from_slice(item);
        list.push(0);
    }
    Ok(list)
}

fn bytes_replaced(text: &[u8], from: &[u8], to: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(text.len());
    let mut rest = text;
    while !rest.is_empty() {
        if let Some(after) = rest.strip_prefix(from) {
            out.extend_from_slice(to);
            rest = after;
        } else {
            out.push(rest[0]);
            rest = &rest[1..];
        }
    }
    out
}

/// A batch's name when none was given: its program's.
pub(crate) fn name_of(command: &[OsString]) -> String {
    let word = command.first().cloned().unwrap_or_default();
    let word = word.to_string_lossy().into_owned();
    let word = word.split_whitespace().next().unwrap_or("batch");
    word.rsplit('/').next().unwrap_or("batch").into()
}

// --------------------------------------------------------------------------------------------- graph

pub(crate) fn graph(paths: &Queue, out: &Out, refs: &[String]) -> Outcome {
    let request = Request::List {
        since_ms: Some(crate::daemon::now_ms() - crate::RECENT.as_millis() as i64),
        all: false,
        ids: None,
    };
    let Response::Queue { jobs, .. } = ask(paths, &request)? else {
        return Err(("the daemon sent no queue".into(), exit::PROTOCOL));
    };
    let mut all: BTreeMap<i64, Job> = jobs.into_iter().map(|j| (j.id, j)).collect();
    let wanted = if refs.is_empty() {
        Vec::new()
    } else {
        crate::resolve(paths, refs)?
    };
    // What they wait for may have ended long ago.
    let mut look: Vec<i64> = wanted.clone();
    look.extend(all.values().flat_map(|j| j.after.iter().copied()));
    loop {
        look.retain(|id| !all.contains_key(id));
        look.sort_unstable();
        look.dedup();
        if look.is_empty() {
            break;
        }
        let found = match ask(paths, &Request::Jobs { ids: look.clone() })? {
            Response::Jobs { jobs } => jobs,
            r => return Err(unexpected(r)),
        };
        look = found.iter().flat_map(|j| j.after.iter().copied()).collect();
        if found.is_empty() {
            break;
        }
        all.extend(found.into_iter().map(|j| (j.id, j)));
    }
    let shown = connected(&all, &wanted);
    if shown.is_empty() {
        out.say("no job waits for another");
        return Ok(exit::OK);
    }
    print!(
        "{}",
        draw(&all, &shown, &|job| {
            let theme = &out.theme;
            let name = crate::shown_name(job)
                .map(|n| format!(" {n}"))
                .unwrap_or_default();
            format!(
                "{}{name}  {}  {}",
                theme.bold(Role::Strong, &job.id.to_string()),
                theme.paint(crate::state_role(job.state), &crate::state_text(job)),
                job.command_line()
            )
        })
    );
    Ok(exit::OK)
}

/// The jobs joined to `wanted` by dependencies; without any, every job that has one or is one,
/// where something has not finished.
fn connected(all: &BTreeMap<i64, Job>, wanted: &[i64]) -> BTreeSet<i64> {
    let mut near: BTreeMap<i64, BTreeSet<i64>> = BTreeMap::new();
    for job in all.values() {
        for dep in job.after.iter().filter(|dep| all.contains_key(dep)) {
            near.entry(job.id).or_default().insert(*dep);
            near.entry(*dep).or_default().insert(job.id);
        }
    }
    let mut todo: Vec<i64> = if wanted.is_empty() {
        let live = |id: &i64| all.get(id).is_some_and(|j| !j.state.finished());
        near.keys().copied().filter(live).collect()
    } else {
        wanted.to_vec()
    };
    let mut out = BTreeSet::new();
    while let Some(id) = todo.pop() {
        if out.insert(id) {
            todo.extend(near.get(&id).into_iter().flatten());
        }
    }
    out
}

/// Each job below what it waits for. One that waits for several is drawn below the last of them,
/// and named below the others.
fn draw(all: &BTreeMap<i64, Job>, shown: &BTreeSet<i64>, line: &dyn Fn(&Job) -> String) -> String {
    let mut below: BTreeMap<i64, Vec<i64>> = BTreeMap::new();
    let mut roots = Vec::new();
    for job in shown.iter().filter_map(|id| all.get(id)) {
        let deps: Vec<i64> = job
            .after
            .iter()
            .copied()
            .filter(|d| shown.contains(d))
            .collect();
        if deps.is_empty() {
            roots.push(job.id);
        }
        for dep in deps {
            below.entry(dep).or_default().push(job.id);
        }
    }
    let home = |id: i64| {
        let after = &all[&id].after;
        after.iter().copied().filter(|d| shown.contains(d)).max()
    };
    let mut text = String::new();
    // A stack, not recursion: a chain may be thousands of jobs long.
    let mut stack: Vec<(i64, Option<i64>, String, bool)> = roots
        .iter()
        .rev()
        .map(|id| (*id, None, String::new(), true))
        .collect();
    while let Some((id, parent, indent, last)) = stack.pop() {
        let branch = match (parent.is_some(), last) {
            (false, _) => "",
            (true, true) => "└─ ",
            (true, false) => "├─ ",
        };
        if parent.is_some() && home(id) != parent {
            text += &format!("{indent}{branch}{id} (below {})\n", home(id).unwrap_or(id));
            continue;
        }
        text += &format!("{indent}{branch}{}\n", line(&all[&id]));
        let indent = match (parent.is_some(), last) {
            (false, _) => indent,
            (true, true) => format!("{indent}   "),
            (true, false) => format!("{indent}│  "),
        };
        let children = below.get(&id).cloned().unwrap_or_default();
        let n = children.len();
        for (i, child) in children.into_iter().enumerate().rev() {
            stack.push((child, Some(id), indent.clone(), i + 1 == n));
        }
    }
    text
}

/// `3/12 done, 1 failed, 2 running`.
pub(crate) fn progress(counts: &BTreeMap<String, u64>) -> String {
    let count = |state: State| counts.get(state.name()).copied().unwrap_or(0);
    let total: u64 = counts.values().sum();
    let bad: u64 = State::ALL
        .iter()
        .filter(|s| s.bad())
        .map(|s| count(*s))
        .sum();
    let mut text = format!("{}/{total} done", count(State::Succeeded));
    for (n, what) in [
        (bad, "failed"),
        (count(State::Killed), "killed"),
        (count(State::Running) + count(State::Paused), "running"),
    ] {
        if n > 0 {
            text += &format!(", {n} {what}");
        }
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn placeholders_follow_fd() {
        let one = |word: &str, item: &str| {
            let (out, _) = fill(word.as_bytes(), item.as_bytes(), false);
            String::from_utf8(out).unwrap()
        };
        assert_eq!(one("{}", "a b/c.mkv"), "a b/c.mkv");
        assert_eq!(one("out/{/.}.mp4", "a b/c.mkv"), "out/c.mp4");
        assert_eq!(one("{//}/x{.}y{/}", "a/c.mkv"), "a/xa/cyc.mkv");
        assert_eq!(one("{//}", "c.mkv"), ".");
        assert_eq!(one("{x} {", "c"), "{x} {");
        // An item that looks like a placeholder is left as it is.
        assert_eq!(one("{} {/}", "{.}"), "{.} {.}");
        let (line, _) = fill(b"cat {} | wc", b"it's", true);
        assert_eq!(line, br"cat 'it'\''s' | wc");
        let job = NewJob {
            argv: vec![b"gzip".to_vec()],
            ..NewJob::default()
        };
        let jobs = each(&job, vec![b"a".to_vec(), b"b".to_vec()]);
        assert_eq!(jobs[1].argv, [b"gzip".to_vec(), b"b".to_vec()]);
        assert_eq!(jobs[1].spec.task.as_deref(), Some("b"));
    }

    #[test]
    fn a_graph_is_drawn_once_a_job() {
        let job = |id: i64, after: &[i64]| Job {
            id,
            after: after.to_vec(),
            ..Job::default()
        };
        let all: BTreeMap<i64, Job> = [
            job(1, &[]),
            job(2, &[1]),
            job(3, &[1]),
            job(4, &[2, 3]),
            job(5, &[]),
        ]
        .map(|j| (j.id, j))
        .into();
        let shown = connected(&all, &[]);
        assert_eq!(shown, [1, 2, 3, 4].into());
        assert_eq!(
            draw(&all, &shown, &|j| j.id.to_string()),
            "1\n├─ 2\n│  └─ 4 (below 3)\n└─ 3\n   └─ 4\n"
        );
        assert_eq!(connected(&all, &[5]), [5].into());
    }
}
