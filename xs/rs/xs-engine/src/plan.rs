//! `--plan=FILE` and `--apply=FILE`: see what a copy would do, then do exactly that (FEAT-F18).
//!
//! A plan is a dry run's list of changes, and what each entry it would replace or delete looks
//! like at the destination. Applying works both out again and goes on only if they are the
//! same. The file is text, one entry to a line, for a person to read; its first line has a
//! version, so that its form can change.

use std::collections::BTreeSet;
use std::ffi::{OsStr, OsString};
use std::fmt::Write as _;
use std::io::{Read, Write};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use std::process::{Command, Stdio};

use crate::cli::{self, Cli};
use crate::watch::Runner;

const HEADER: &str = "xs plan 1";
/// What a dry run prints for each change: the marker tells it from anything else on stdout.
/// The name comes last but for a link's target, which `//` sets off: no name has two.
const FORMAT: &str = "--out-format=xs-plan %i %l %M %B %U:%G %n//%L";
const MARKER: &str = "xs-plan ";
/// Differences to name before only counting them.
const SHOWN: usize = 10;
/// Stopped by a guard, as `--max-delete` and `xs mirror` are.
const CHANGED: i32 = 25;

/// A message for the user, and the exit code.
pub type Failure = (i32, String);

fn usage(text: impl Into<String>) -> Failure {
    (1, text.into())
}

/// Take `--name=VALUE` or `--name VALUE` out of `args`.
pub fn take(args: &mut Vec<OsString>, name: &str) -> Result<Option<OsString>, Failure> {
    let end = args.iter().position(|arg| arg == "--").unwrap_or(args.len());
    let inline = format!("{name}=");
    let Some(at) = args[..end].iter().position(|arg| arg == name || arg.as_bytes().starts_with(inline.as_bytes())) else {
        return Ok(None);
    };
    let arg = args.remove(at);
    if let Some(value) = arg.as_bytes().strip_prefix(inline.as_bytes()) {
        return Ok(Some(OsStr::from_bytes(value).to_owned()));
    }
    if at < args.len() {
        Ok(Some(args.remove(at)))
    } else {
        Err(usage(format!("{name} needs a value")))
    }
}

/// `--plan` or `--apply` among `args`: do it, and return the exit code.
pub fn run(args: &[OsString]) -> Option<i32> {
    let mut args = args.to_vec();
    let result = match (take(&mut args, "--plan"), take(&mut args, "--apply")) {
        (Ok(None), Ok(None)) => return None,
        (Ok(Some(_)), Ok(Some(_))) => Err(usage("--plan and --apply do not go together")),
        (Ok(Some(file)), _) => make(Path::new(&file), args),
        (_, Ok(Some(file))) if args.is_empty() => apply(Path::new(&file)),
        (_, Ok(Some(_))) => Err(usage("--apply=FILE takes nothing else: the plan has the options and paths")),
        (Err(failure), _) | (_, Err(failure)) => Err(failure),
    };
    Some(result.unwrap_or_else(|(code, text)| {
        crate::progress::eprint(&format!("xs: {text}"));
        code
    }))
}

/// What a copy would do now.
#[derive(Debug, Default, PartialEq, Eq)]
struct Outcome {
    /// Each change, as `FORMAT` has it without the marker.
    changes: BTreeSet<String>,
    /// What is at the destination now where something is replaced or deleted, as listed.
    there: BTreeSet<String>,
}

pub(crate) fn code(change: &str) -> &str {
    change.get(..width(change)).unwrap_or(change)
}

/// How wide the code is: `--fileflags` adds a column. After the code there is one space.
fn width(change: &str) -> usize {
    match change.as_bytes().get(11..13) {
        Some([b' ', after]) if *after != b' ' => 11,
        Some(_) => 12,
        None => 11,
    }
}

/// The name in a change, still escaped.
pub(crate) fn name(change: &str) -> &str {
    let named = change.rsplit_once("//").map_or(change, |(before, _)| before);
    // After the code, which may hold spaces: size, time, mode and owner.
    named.get(width(change) + 1..).unwrap_or_default().splitn(5, ' ').nth(4).unwrap_or_default()
}

pub(crate) fn deletes(change: &str) -> bool {
    change.starts_with("*deleting")
}

/// What is compared of a change. A folder's size and time are left out, and with them a change
/// of nothing else: they follow from any file made beside the planned ones.
fn compared(change: &str) -> Option<String> {
    let code = code(change);
    if deletes(change) || code.as_bytes().get(1) != Some(&b'd') {
        return Some(change.to_string());
    }
    let code: String = code.char_indices().map(|(at, c)| if at == 4 && c != '+' { '.' } else { c }).collect();
    if code.starts_with('.') && code[2..].bytes().all(|c| c == b'.') {
        return None;
    }
    let rest = change.get(12..)?.splitn(3, ' ').nth(2)?;
    Some(format!("{code} - - {rest}"))
}

/// Undo `output::escape_name`: `\#ooo` is a byte.
pub(crate) fn unescape(text: &str) -> Vec<u8> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        let value = bytes[at..].strip_prefix(b"\\#").and_then(|rest| rest.get(..3)).and_then(|digits| {
            let digits = std::str::from_utf8(digits).ok()?;
            u8::from_str_radix(digits, 8).ok()
        });
        match value {
            Some(byte) => {
                out.push(byte);
                at += 5;
            }
            None => {
                out.push(bytes[at]);
                at += 1;
            }
        }
    }
    out
}

pub(crate) fn escape(bytes: &[u8]) -> String {
    String::from_utf8_lossy(&crate::output::escape_name(bytes, false)).into_owned()
}

impl Outcome {
    /// Names of entries that are at the destination and lose what they hold. A folder is not
    /// one: what is in it has lines of its own, and its time changes with any new neighbour.
    fn at_stake(&self) -> Vec<Vec<u8>> {
        let taken = |change: &&String| deletes(change) || !code(change).ends_with("+++++++++");
        self.changes.iter().filter(taken).map(|change| name(change)).filter(|name| !name.ends_with('/')).map(unescape).collect()
    }

    /// Lines that are in one and not in the other.
    fn differences(&self, now: &Outcome) -> Vec<String> {
        let compared = |outcome: &Outcome| outcome.changes.iter().filter_map(|change| compared(change)).collect::<BTreeSet<_>>();
        let (planned, would) = (compared(self), compared(now));
        let mut found = Vec::new();
        found.extend(would.difference(&planned).map(|line| format!("now:     {}", shown(line))));
        found.extend(planned.difference(&would).map(|line| format!("planned: {}", shown(line))));
        found.extend(now.there.difference(&self.there).map(|line| format!("there now:  {line}")));
        found.extend(self.there.difference(&now.there).map(|line| format!("there then: {line}")));
        found
    }
}

/// A change as `-i` shows it.
fn shown(change: &str) -> String {
    let target = change.rsplit_once("//").map_or("", |(_, target)| target);
    format!("{} {}{target}", code(change), name(change))
}

/// The options of `args`, with what is to come before the paths, and the paths.
pub fn command(args: &[OsString], cli: &Cli, more: &[OsString]) -> Vec<OsString> {
    // The parser counts `mirror` as the options it stands for.
    let extra = if cli.mirror { cli::MIRROR_PRESET.len() - 1 } else { 0 };
    let end = cli.rest_at.map_or(args.len(), |at| at - extra);
    let is_path = |at: usize| cli.path_at.contains(&(at + extra));
    let mut all: Vec<OsString> =
        args[..end].iter().enumerate().filter(|(at, _)| !is_path(*at)).map(|(_, arg)| arg.clone()).collect();
    all.extend_from_slice(more);
    all.push("--".into());
    all.extend_from_slice(&cli.paths);
    all
}

/// Run this program with `args` and return its exit code and what it prints.
pub(crate) fn capture(args: &[OsString]) -> Result<(i32, String), Failure> {
    capture_with(args, Stdio::inherit())
}

/// The same, with its messages sent to `messages`.
fn capture_with(args: &[OsString], messages: Stdio) -> Result<(i32, String), Failure> {
    let failed = |error: std::io::Error| (12, format!("cannot start a run: {}", crate::errors::describe(&error)));
    let mut command = Command::new(std::env::current_exe().map_err(failed)?);
    if let Some(name) = std::env::args_os().next() {
        std::os::unix::process::CommandExt::arg0(&mut command, name);
    }
    let mut child = command.args(args).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(messages).spawn().map_err(failed)?;
    crate::signals::watch_child(Some(child.id()));
    let mut text = Vec::new();
    let read = child.stdout.take().expect("piped above").read_to_end(&mut text);
    let status = child.wait();
    crate::signals::watch_child(None);
    read.map_err(failed)?;
    Ok((status.ok().and_then(|status| status.code()).unwrap_or(12), String::from_utf8_lossy(&text).into_owned()))
}

/// How to reach the destination, as the copy does.
pub(crate) fn connection(cli: &Cli) -> Vec<OsString> {
    let mut args = vec![crate::defaults::OFF.into(), "--no-fallback".into()];
    for (option, value) in [("--rsh=", &cli.rsh), ("--rsync-path=", &cli.rsync_path)] {
        if let Some(value) = value {
            let mut arg = OsString::from(option);
            arg.push(value);
            args.push(arg);
        }
    }
    if let Some(required) = cli.require_pq {
        args.push(if required { "--require-pq" } else { "--no-require-pq" }.into());
    }
    if cli.options.timeout > 0 {
        args.push(format!("--timeout={}", cli.options.timeout).into());
    }
    args
}

/// What is at `cli`'s destination under `names`.
pub(crate) fn look(cli: &Cli, names: &[Vec<u8>], lone: bool) -> Result<BTreeSet<String>, Failure> {
    if names.is_empty() {
        return Ok(BTreeSet::new());
    }
    let dest = cli.paths.last().expect("checked by `usable`");
    let lines = |text: String| text.lines().map(String::from).collect::<BTreeSet<_>>();
    let mut args = connection(cli);
    args.extend(["--list-only", "-l", "--"].map(OsString::from));
    if lone {
        // One file may go to another name, or into a folder.
        let (code, text) = capture(&[&args[..], std::slice::from_ref(dest)].concat())?;
        if code != 0 {
            return Err((code, "cannot look at the destination".into()));
        }
        if !text.starts_with('d') && !text.starts_with('l') {
            return Ok(lines(text));
        }
    }
    let failed = |error: std::io::Error| (11, format!("cannot write a list of files: {}", crate::errors::describe(&error)));
    let mut list = tempfile::NamedTempFile::new().map_err(failed)?;
    list.write_all(&names.join(&0)).and_then(|()| list.flush()).map_err(failed)?;
    let mut from = OsString::from("--files-from=");
    from.push(list.path());
    args.pop();
    args.extend(["--from0".into(), from, "--".into()]);
    // The folder itself, though `dest` be a link to it.
    let mut inside = dest.clone();
    let colon = cli::parse_remote(dest).remote && dest.as_bytes().ends_with(b":");
    inside.push(if colon { "./" } else { "/" });
    args.push(inside);
    match capture(&args)? {
        (0, text) => Ok(lines(text)),
        (code, _) => Err((code, "cannot look at what would be replaced or deleted at the destination".into())),
    }
}

/// Which of `names` are at `cli`'s destination, a folder.
pub(crate) fn present(cli: &Cli, names: &[Vec<u8>]) -> Result<Vec<Vec<u8>>, Failure> {
    if names.is_empty() {
        return Ok(Vec::new());
    }
    let failed = |error: std::io::Error| (11, format!("cannot write a list of files: {}", crate::errors::describe(&error)));
    let mut list = tempfile::NamedTempFile::new().map_err(failed)?;
    list.write_all(&names.join(&0)).and_then(|()| list.flush()).map_err(failed)?;
    let mut from = OsString::from("--files-from=");
    from.push(list.path());
    let mut args = connection(cli);
    args.extend(["--list-only".into(), "-l".into(), "--from0".into(), from, "--".into()]);
    args.push(cli.paths.last().expect("a destination").clone());
    // It would say which are missing, and end with 23 for them.
    let (code, text) = capture_with(&args, Stdio::null())?;
    if !matches!(code, 0 | 23) {
        return Err((code, "cannot look at the destination".into()));
    }
    Ok(text.lines().filter_map(listed).collect())
}

/// The name in a line of a listing: mode, size, date, time and name.
pub(crate) fn listed(line: &str) -> Option<Vec<u8>> {
    let (mode, rest) = line.split_once(' ')?;
    let name = rest.trim_start().splitn(4, ' ').nth(3)?;
    let name = if mode.starts_with('l') { name.split_once(" -> ").map_or(name, |(name, _)| name) } else { name };
    Some(unescape(name))
}

/// A dry run of `args`, with `cli`'s paths: its exit code and output.
pub(crate) fn dry_run(args: &[OsString], cli: &Cli) -> Result<(i32, String), Failure> {
    dry_run_with(args, cli, &[])
}

/// The same, with `more` options.
pub(crate) fn dry_run_with(args: &[OsString], cli: &Cli, more: &[&str]) -> Result<(i32, String), Failure> {
    let ours = [crate::defaults::OFF, "--dry-run", "--no-fallback", "--no-progress", FORMAT];
    let more: Vec<OsString> = more.iter().chain(&ours).map(OsString::from).collect();
    capture(&command(args, cli, &more))
}

/// The changes in a dry run's output.
pub(crate) fn changes(text: &str) -> Vec<&str> {
    text.lines().filter_map(|line| line.strip_prefix(MARKER)).collect()
}

/// Work out what `args` would do now.
fn work_out(args: &[OsString], cli: &Cli) -> Result<Outcome, Failure> {
    let (code, text) = dry_run(args, cli)?;
    if !matches!(code, 0 | 24) {
        return Err((code, "the dry run did not finish, so there is no plan".into()));
    }
    let changes = changes(&text).into_iter().map(String::from).collect();
    let mut outcome = Outcome { changes, there: BTreeSet::new() };
    let names = outcome.at_stake();
    outcome.there = look(cli, &names, outcome.changes.len() == 1)?;
    Ok(outcome)
}

/// Parse the planned command, and refuse what a plan cannot hold. `option` is what asks.
pub fn usable(args: &[OsString], option: &str) -> Result<Cli, Failure> {
    let cli = cli::parse(args.to_vec()).map_err(|text| usage(crate::with_suggestion(text)))?;
    let options = &cli.options;
    let device = |path: &OsString| path.as_bytes().starts_with(b"/dev/");
    let elsewhere = |path: &OsString| cli::object_url(path) || cli::daemon_address(path);
    let refused = [
        (
            cli.server
                || cli.install.is_some()
                || cli.upgrade
                || cli.help
                || cli.version
                || options.list_only
                || cli.paths.len() < 2,
            "needs a copy: SRC... DEST",
        ),
        (crate::download::has_url(&cli.paths) || cli.paths.iter().any(elsewhere), "works between folders here and over ssh"),
        (options.write_devices || cli.paths.iter().any(device), "does not work with devices"),
        (cli.watch, "does not work with --watch"),
        (cli.verbose < 0, "does not work with -q"),
        (cli.progress_mode == crate::progress::Mode::Json, "does not work with --progress=json"),
        (
            cli.filter_stdin.is_some() || cli.files_from.as_ref().is_some_and(|file| file == "-"),
            "cannot read a list from stdin again: save it in a file",
        ),
    ];
    match refused.iter().find(|(refused, _)| *refused) {
        Some((_, why)) => Err(usage(format!("{option} {why}"))),
        None => Ok(cli),
    }
}

/// `3 to copy (12.0K), 1 to delete, 2 other changes`
fn summary(outcome: &Outcome) -> String {
    let (mut copies, mut bytes, mut deleted, mut other) = (0, 0u64, 0, 0);
    for change in &outcome.changes {
        if deletes(change) {
            deleted += 1;
        } else if change.starts_with(['<', '>']) {
            copies += 1;
            bytes += change.get(12..).and_then(|rest| rest.split(' ').next()?.replace(',', "").parse::<u64>().ok()).unwrap_or(0);
        } else {
            other += 1;
        }
    }
    format!("{copies} to copy ({}), {deleted} to delete, {other} other changes", crate::output::fmt_size(bytes))
}

fn render(cwd: &Path, args: &[OsString], outcome: &Outcome) -> String {
    let mut text = format!("{HEADER}\n# {}; do it with: xs --apply=THIS_FILE\n", summary(outcome));
    let _ = writeln!(text, "in {}", escape(cwd.as_os_str().as_bytes()));
    for arg in args {
        let _ = writeln!(text, "arg {}", escape(arg.as_bytes()));
    }
    for change in &outcome.changes {
        let _ = writeln!(text, "do {change}");
    }
    for line in &outcome.there {
        let _ = writeln!(text, "there {line}");
    }
    let _ = writeln!(text, "end {}", outcome.changes.len() + outcome.there.len());
    text
}

struct Plan {
    cwd: OsString,
    args: Vec<OsString>,
    outcome: Outcome,
}

fn read(text: &str) -> Result<Plan, &'static str> {
    let mut lines = text.lines();
    match lines.next() {
        Some(HEADER) => {}
        Some(line) if line.starts_with("xs plan ") => return Err("another version of xs made this plan; make it again"),
        _ => return Err("this is not a plan"),
    }
    let mut plan = Plan { cwd: OsString::new(), args: Vec::new(), outcome: Outcome::default() };
    let mut ended = None;
    for line in lines {
        if ended.is_some() {
            return Err("the plan goes on after its end");
        }
        let (word, rest) = line.split_once(' ').unwrap_or((line, ""));
        match word {
            "#" => {}
            "in" => plan.cwd = OsString::from_vec(unescape(rest)),
            "arg" => plan.args.push(OsString::from_vec(unescape(rest))),
            "do" => {
                plan.outcome.changes.insert(rest.to_string());
            }
            "there" => {
                plan.outcome.there.insert(rest.to_string());
            }
            "end" => ended = Some(rest.parse::<usize>().unwrap_or(usize::MAX)),
            _ => return Err("the plan has a line that xs does not know"),
        }
    }
    if ended != Some(plan.outcome.changes.len() + plan.outcome.there.len()) || plan.cwd.is_empty() {
        return Err("the plan is not whole; make it again");
    }
    Ok(plan)
}

/// Write a plan, over an older one but over nothing else.
fn save(file: &Path, text: &str) -> Result<(), Failure> {
    let failed = |error: std::io::Error| (11, format!("{}: {}", file.display(), crate::errors::describe(&error)));
    if file.symlink_metadata().is_ok() {
        let mut start = Vec::new();
        std::fs::File::open(file).and_then(|old| old.take(8).read_to_end(&mut start)).map_err(failed)?;
        if start != b"xs plan " {
            return Err(usage(format!("{} is there already and is not a plan", file.display())));
        }
    }
    let dir = file.parent().filter(|dir| !dir.as_os_str().is_empty()).unwrap_or(Path::new("."));
    let mut temp = tempfile::Builder::new().prefix(".xs-plan").tempfile_in(dir).map_err(failed)?;
    temp.write_all(text.as_bytes()).map_err(failed)?;
    temp.persist(file).map_err(|error| failed(error.error))?;
    Ok(())
}

fn make(file: &Path, args: Vec<OsString>) -> Result<i32, Failure> {
    let cli = usable(&args, "--plan")?;
    // Said before the work, not after it.
    if file.is_dir() {
        return Err(usage(format!("{} is a folder; --plan needs a file", file.display())));
    }
    // It would be a change itself, and no plan could be applied.
    let dir = file.parent().filter(|dir| !dir.as_os_str().is_empty()).unwrap_or(Path::new("."));
    let copied = if cli.options.del { cli.paths.len() } else { cli.paths.len() - 1 };
    let inside = |path: &OsString| {
        !cli::parse_remote(path).remote
            && matches!((dir.canonicalize(), Path::new(path).canonicalize()), (Ok(dir), Ok(path)) if dir.starts_with(&path))
    };
    if cli.paths[..copied].iter().any(inside) {
        return Err(usage(format!("{} would be part of the copy; put the plan in another folder", file.display())));
    }
    crate::signals::reconnecting();
    let outcome = work_out(&args, &cli)?;
    let cwd = std::env::current_dir().map_err(|error| (11, crate::errors::describe(&error)))?;
    save(file, &render(&cwd, &args, &outcome))?;
    let mut out = std::io::stdout().lock();
    for change in &outcome.changes {
        if writeln!(out, "{}", shown(change)).is_err() {
            break;
        }
    }
    crate::progress::eprint(&format!(
        "xs: {}. Nothing is changed yet; do it with: xs --apply={}",
        summary(&outcome),
        file.display()
    ));
    Ok(0)
}

fn apply(file: &Path) -> Result<i32, Failure> {
    let failed = |error: std::io::Error| (11, format!("{}: {}", file.display(), crate::errors::describe(&error)));
    let mut text = String::new();
    std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_CLOEXEC)
        .open(file)
        .and_then(|mut file| file.read_to_string(&mut text))
        .map_err(failed)?;
    let plan = read(&text).map_err(|why| usage(format!("{}: {why}", file.display())))?;
    std::env::set_current_dir(&plan.cwd)
        .map_err(|error| (3, format!("{}: {}", plan.cwd.to_string_lossy(), crate::errors::describe(&error))))?;
    let cli = usable(&plan.args, "--apply")?;
    crate::signals::reconnecting();
    let now = work_out(&plan.args, &cli)?;
    let differences = plan.outcome.differences(&now);
    if !differences.is_empty() {
        for line in differences.iter().take(SHOWN) {
            crate::progress::eprint(line);
        }
        if differences.len() > SHOWN {
            crate::progress::eprint(&format!("and {} more", differences.len() - SHOWN));
        }
        return Err((CHANGED, "something changed since the plan was made, so nothing was done. Make a new plan".into()));
    }
    // A last guard, for what changes between that look and the copy.
    let mut more = vec![OsString::from(crate::defaults::OFF), "--no-fallback".into()];
    if cli.options.del && cli.options.max_delete < 0 {
        more.push(format!("--max-delete={}", now.changes.iter().filter(|change| deletes(change)).count()).into());
    }
    let run = command(&plan.args, &cli, &more);
    Ok(Runner::bare(None).start(run[0].clone(), &run[1..], cli.verbose))
}

#[cfg(test)]
mod tests {
    use super::*;

    const NEW: &str = ">f+++++++++ 3 2026/12/22-19:57:23 rw-r--r-- 501:20 n/a file//";
    const LINK: &str = "cL.sT...... 1 2026/12/22-19:57:23 rwxr-xr-x 501:20 l// -> a//b";
    const GONE: &str = "*deleting   0     old/q r//";

    fn words(args: &[&str]) -> Vec<OsString> {
        args.iter().map(OsString::from).collect()
    }

    #[test]
    fn names_are_found_in_changes() {
        assert_eq!(name(NEW), "n/a file");
        assert_eq!(shown(NEW), ">f+++++++++ n/a file");
        assert!(deletes(GONE) && !deletes(NEW));
    }

    #[test]
    fn a_folders_time_is_no_difference_but_its_mode_is() {
        assert_eq!(compared(".d..t...... 96 2026/12/22-19:57:23 rwxr-xr-x 501:20 a b///"), None);
        let mode = |size, time| compared(&format!(".d..{time}p..... {size} 2026/12/22-19:57:23 rwx------ 501:20 a b///"));
        assert_eq!(mode(96, 't'), mode(128, '.'));
        assert!(mode(96, 't').is_some_and(|line| name(&line) == "a b/"));
        assert_eq!(compared(NEW).as_deref(), Some(NEW));
    }

    #[test]
    fn escapes_go_both_ways() {
        for bytes in [&b"plain"[..], b"a\nb", b"back\\#101", b"\xff\xfe", "é\t".as_bytes(), b"\\#9", b"\\"] {
            assert_eq!(unescape(&escape(bytes)), bytes);
        }
    }

    #[test]
    fn a_plan_reads_back_as_it_was_written() {
        let outcome = Outcome {
            changes: [NEW, LINK, GONE].map(String::from).into(),
            there: ["-rw-r--r-- 2 2026/12/22 19:58:13 old/q r".to_string()].into(),
        };
        let args = vec!["-a".into(), OsString::from_vec(b"s\n\xff/".to_vec()), "d".into()];
        let text = render(Path::new("/tmp/x y"), &args, &outcome);
        let plan = read(&text).unwrap();
        assert_eq!((plan.cwd, plan.args, plan.outcome), ("/tmp/x y".into(), args, outcome));
        // Cut off anywhere, it is not taken for a shorter plan.
        for end in text.char_indices().map(|(at, _)| at).take_while(|&at| at + 1 < text.len()) {
            assert!(read(&text[..end]).is_err(), "{}", &text[..end]);
        }
        assert!(read(&text.replace("plan 1", "plan 2")).is_err());
        assert!(read(&format!("{text}do more\n")).is_err());
    }

    #[test]
    fn the_command_keeps_its_options_and_paths() {
        let more = words(&["-n"]);
        let args = words(&["-a", "s/", "--exclude", "x", "d", "-v"]);
        assert_eq!(
            command(&args, &usable(&args, "--plan").unwrap(), &more),
            words(&["-a", "--exclude", "x", "-v", "-n", "--", "s/", "d"])
        );
        let args = words(&["mirror", "--max-delete=90%", "s/", "--", "d"]);
        assert_eq!(
            command(&args, &usable(&args, "--plan").unwrap(), &more),
            words(&["mirror", "--max-delete=90%", "-n", "--", "s/", "d"])
        );
    }
}
