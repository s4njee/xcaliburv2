//! `xs backup`: dated copies that share their unchanged files (UX-U10 to UX-U12).
//!
//! Each run is an ordinary copy with `--link-dest`, started as a child, into a folder that
//! `keeper` prepares beside the backups and turns into `DST/DATE/` once the copy is complete.

pub(crate) mod dates;
pub mod keeper;

use std::ffi::{OsStr, OsString};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::Path;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

use crate::cli::{self, Cli, RemoteSpec};
use crate::plan::take;
use crate::remote::{self, shell_quote};
use crate::watch::Runner;

pub const KEEPER: &str = "--backup-keeper";
const FAR_END: Kind = Kind { option: KEEPER, hello: keeper::HELLO, purpose: "backups" };

const HELP: &str = "usage: xs backup [options] SRC... DST
       xs backup list DST
       xs backup versions DST PATH
       xs backup restore [--from=DATE] --to=DIR DST PATH
       xs backup prune --keep=daily=7,weekly=4,monthly=12 [--yes] DST

Each backup is a folder DST/2026-12-22T19-05-33/ with everything in it. Files that have not
changed since the last one are hard links to it, so they take no more room. DST/latest leads
to the newest. A backup that is cut off never gets a dated folder; run the command again and
what it had copied is used.

  SRC... DST    make a backup, with -aHAX and any of xs's options for a copy; one of SRC and
                DST may be HOST:PATH. SRC/ backs up what is in SRC, SRC the folder itself
  list          name the backups in DST, oldest first
  versions      show when PATH changed, from backup to backup
  restore       copy PATH back, into DIR, from the latest backup or the last one of DATE or
                before it (2026-12-22, or 2026-12-22T19-05). Nothing in DIR is replaced
  prune         keep the last backup of each of the newest N days, weeks, months (also last,
                hourly, yearly) and show which others would go; with --yes, delete those

To back up a folder called list, versions, restore or prune, write it as ./list";

/// What every backup and restore is copied with, before the user's own options.
const PRESET: [&str; 4] = ["-H", "-A", "-X", "--no-fallback"];

/// A message for the user, and the exit code.
pub(crate) type Failure = (i32, String);

fn usage(text: impl Into<String>) -> Failure {
    (1, text.into())
}

pub fn run(args: &[OsString]) -> i32 {
    if args.is_empty() || args.iter().take_while(|arg| *arg != "--").any(|arg| arg == "--help") {
        println!("{HELP}");
        return i32::from(args.is_empty());
    }
    let result = match args[0].to_str() {
        Some("list") => look("list", &args[1..]),
        Some("versions") => look("versions", &args[1..]),
        Some("restore") => restore(&args[1..]),
        Some("prune") => prune(&args[1..]),
        _ if ["--plan", "--apply", "--confirm"].iter().any(|name| !matches!(take(&mut args.to_vec(), name), Ok(None))) => {
            Err(usage("backup does not work with --plan, --apply or --confirm: -n shows what it would copy"))
        }
        _ => make(args),
    };
    finish(result)
}

/// A command's exit code, once what went wrong is said.
pub(crate) fn finish(result: Result<i32, Failure>) -> i32 {
    match result {
        Ok(code) => code,
        Err((code, text)) => {
            if !text.is_empty() {
                crate::progress::eprint(&format!("xs: {text}"));
            }
            code
        }
    }
}

/// The options and paths of `command`, whose paths are folders here or over ssh.
pub(crate) fn parse(command: &str, args: &[OsString]) -> Result<Cli, Failure> {
    let mut parsed = cli::parse(args.to_vec()).map_err(|text| usage(crate::with_suggestion(text)))?;
    crate::transport::load_pq_defaults(&mut parsed).map_err(|error| usage(error.to_string()))?;
    for path in &parsed.paths {
        let spec = cli::parse_remote(path);
        if cli::object_url(path)
            || cli::daemon_address(path)
            || crate::download::has_url(std::slice::from_ref(path))
            || spec.iroh
            || spec.xsh
        {
            return Err(usage(format!(
                "{command} works with folders here and over ssh (HOST:PATH), not {}",
                path.to_string_lossy()
            )));
        }
    }
    Ok(parsed)
}

pub(crate) fn text(value: OsString) -> Result<String, Failure> {
    value.into_string().map_err(|value| usage(format!("{}: not valid text", value.to_string_lossy())))
}

/// The options among `args`, without the paths.
pub(crate) fn options(args: &[OsString], cli: &Cli) -> Vec<OsString> {
    let end = cli.rest_at.unwrap_or(args.len());
    args[..end].iter().enumerate().filter(|(at, _)| !cli.path_at.contains(at)).map(|(_, arg)| arg.clone()).collect()
}

/// `HOST:` as it was written, for another path there; empty for this computer.
fn host_prefix(arg: &OsStr, spec: &RemoteSpec) -> Vec<u8> {
    if !spec.remote {
        return Vec::new();
    }
    let bytes = arg.as_bytes();
    // `HOST:` alone stands for `HOST:.`.
    bytes.strip_suffix(&spec.path[..]).filter(|host| host.ends_with(b":")).unwrap_or(bytes).to_vec()
}

fn join(parts: &[&[u8]]) -> OsString {
    OsString::from_vec(parts.concat())
}

/// What a process beside the destination is for, and how it is started and known.
pub(crate) struct Kind {
    pub(crate) option: &'static str,
    pub(crate) hello: &'static str,
    pub(crate) purpose: &'static str,
}

/// The keeper's process and what it says.
pub(crate) struct Keeper {
    child: Child,
    input: Option<ChildStdin>,
    output: BufReader<ChildStdout>,
    pub(crate) place: String,
}

impl Keeper {
    /// Start one beside `dest` with `action` and its arguments, and hear that it is there.
    pub(crate) fn open(kind: &Kind, cli: &Cli, dest: &OsStr, action: &str, rest: &[OsString]) -> Result<Keeper, Failure> {
        let spec = cli::parse_remote(dest);
        let place = if spec.remote { String::from_utf8_lossy(&spec.host).into_owned() } else { "this computer".into() };
        let mut words = vec![OsString::from(kind.option), action.into(), OsString::from_vec(spec.path.clone())];
        words.extend_from_slice(rest);
        let mut command = if spec.remote {
            let mut command = remote::shell_command(cli, &spec.host).map_err(|error| usage(error.to_string()))?;
            let mut line = match &cli.rsync_path {
                Some(program) => program.as_bytes().to_vec(),
                None => remote::lookup_command(std::env::var_os("XSYNC_REMOTE_PATH").as_deref(), false),
            };
            for word in &words {
                line.push(b' ');
                line.extend_from_slice(&shell_quote(word.as_bytes()));
            }
            command.arg(OsString::from_vec(line));
            command
        } else {
            let mut command = Command::new(std::env::current_exe().map_err(|error| (11, error.to_string()))?);
            if let Some(name) = std::env::args_os().next() {
                std::os::unix::process::CommandExt::arg0(&mut command, name);
            }
            command.args(&words);
            command
        };
        command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::inherit());
        let mut child = command.spawn().map_err(|error| {
            (11, format!("cannot start {}: {}", command.get_program().to_string_lossy(), crate::errors::describe(&error)))
        })?;
        let input = child.stdin.take();
        let output = BufReader::new(child.stdout.take().expect("piped above"));
        let mut keeper = Keeper { child, input, output, place };
        // A login shell may print something of its own first.
        for _ in 0..1000 {
            match keeper.raw_line() {
                Some(line) if line == kind.hello.as_bytes() => return Ok(keeper),
                Some(_) => {}
                None => break,
            }
        }
        let code = keeper.end();
        Err(match code {
            255 => (255, format!("cannot connect to {}", keeper.place)),
            127 => (127, format!("xs is not installed on {0}; `xs --install {0}` puts it there", keeper.place)),
            _ => (
                code.max(1),
                format!("the xs on {0} is too old for {1}; `xs --install {0}` updates it", keeper.place, kind.purpose),
            ),
        })
    }

    fn raw_line(&mut self) -> Option<Vec<u8>> {
        let mut line = Vec::new();
        let read = self.output.read_until(b'\n', &mut line).unwrap_or(0);
        (read > 0 && line.pop() == Some(b'\n')).then_some(line)
    }

    /// Its next line that is not only a sign of life, as a word and the rest. `None` when it
    /// is gone.
    pub(crate) fn line(&mut self) -> Result<Option<(String, Vec<u8>)>, Failure> {
        loop {
            let Some(line) = self.raw_line() else { return Ok(None) };
            let at = line.iter().position(|&byte| byte == b' ').unwrap_or(line.len());
            let word = String::from_utf8_lossy(&line[..at]).into_owned();
            let rest = line.get(at + 1..).unwrap_or_default().to_vec();
            match word.as_str() {
                "." => {}
                "error" => return Err((11, String::from_utf8_lossy(&rest).into_owned())),
                _ => return Ok(Some((word, rest))),
            }
        }
    }

    /// The answers before `ready`.
    fn answers(&mut self) -> Result<Vec<(String, Vec<u8>)>, Failure> {
        let mut answers = Vec::new();
        while let Some((word, rest)) = self.line()? {
            if word == "ready" {
                return Ok(answers);
            }
            answers.push((word, rest));
        }
        Err((12, format!("lost the connection to {}", self.place)))
    }

    /// Tell it that the copy is complete. Whether it said that the backup is.
    fn done(&mut self) -> Result<bool, Failure> {
        let told = self.input.as_mut().is_some_and(|input| input.write_all(b"done\n").and_then(|()| input.flush()).is_ok());
        Ok(told && self.saved()?)
    }

    fn saved(&mut self) -> Result<bool, Failure> {
        Ok(self.line()?.is_some_and(|(word, _)| word == "saved"))
    }

    /// Close its input, which ends it, and wait for it.
    pub(crate) fn end(&mut self) -> i32 {
        self.input = None;
        let _ = std::io::copy(&mut self.output, &mut std::io::sink());
        self.child.wait().ok().and_then(|status| status.code()).unwrap_or(12)
    }
}

fn answer<'a>(answers: &'a [(String, Vec<u8>)], word: &str) -> &'a [u8] {
    answers.iter().find(|(known, _)| known == word).map_or(&[], |(_, rest)| rest)
}

/// What a backup cannot be made with.
fn refuse(cli: &Cli) -> Result<(), Failure> {
    let options = &cli.options;
    let refused = [
        (
            cli.server || cli.install.is_some() || cli.upgrade || options.list_only || cli.version,
            "makes a copy: xs backup [options] SRC... DST",
        ),
        (cli.watch, "does not work with --watch; xt can run it on a schedule"),
        (crate::after::asked(cli), "does not work with --then, --snapshot-dest, --notify or --remote-sudo"),
        (options.alt_dest != 0, "chooses what to link to by itself, without --link-dest, --compare-dest or --copy-dest"),
        (
            options.inplace || options.append != 0 || options.write_devices,
            "does not work with --inplace, --append or --write-devices",
        ),
        (options.del, "needs no --delete: each backup is a new folder"),
        (cli.trash, "needs no --trash: each backup is a new folder"),
        (options.backup, "needs no -b: each backup is a new folder"),
        (options.remove_source, "does not remove what it backs up (--remove-source-files)"),
    ];
    match refused.iter().find(|(refused, _)| *refused) {
        Some((_, why)) => Err(usage(format!("backup {why}"))),
        None => Ok(()),
    }
}

/// `path` as a filter pattern that matches only it. A backslash is literal in a pattern
/// without wildcards.
fn literal(path: &[u8]) -> Vec<u8> {
    if !path.iter().any(|byte| b"*?[".contains(byte)) {
        return path.to_vec();
    }
    let mut pattern = Vec::with_capacity(path.len() + 8);
    for &byte in path {
        if b"*?[\\".contains(&byte) {
            pattern.push(b'\\');
        }
        pattern.push(byte);
    }
    pattern
}

/// The backups' own folder is left out of a backup of the folder it is in.
fn leave_out(cli: &Cli, sources: &[OsString], root: &Path) -> Result<Vec<OsString>, Failure> {
    let mut args = Vec::new();
    for source in sources {
        let Ok(real) = Path::new(source).canonicalize() else { continue };
        let Ok(rest) = root.strip_prefix(&real) else { continue };
        if rest.as_os_str().is_empty() {
            return Err(usage("the folder to back up and the folder for the backups are the same"));
        }
        if cli.options.relative {
            return Err(usage(format!("{} is inside {}, which backup cannot leave out with -R", root.display(), real.display())));
        }
        let bytes = source.as_bytes();
        // `SRC/`, `.` and `..` copy what is in the folder; `SRC` the folder too.
        let contents =
            bytes.ends_with(b"/") || bytes.ends_with(b"/.") || Path::new(source).file_name().is_none() || bytes == b".";
        let name =
            if contents { Vec::new() } else { [b"/", Path::new(source).file_name().unwrap_or_default().as_bytes()].concat() };
        args.push(join(&[b"--exclude=", &literal(&[&name[..], b"/", rest.as_os_str().as_bytes()].concat()), b"/"]));
    }
    Ok(args)
}

fn make(args: &[OsString]) -> Result<i32, Failure> {
    // Parsed as a run will parse it, so that what is wrong is said before anything is made.
    let cli = parse("backup", args)?;
    let Some((dest, sources)) = cli.paths.split_last().filter(|(_, sources)| !sources.is_empty()) else {
        return Err(usage(
            "backup needs what to back up and where to: xs backup [options] SRC... DST (a folder called backup is ./backup)",
        ));
    };
    refuse(&cli)?;
    let spec = cli::parse_remote(dest);
    let remote_source = sources.iter().any(|source| cli::parse_remote(source).remote);
    if spec.remote && remote_source {
        return Err(usage("backup works to or from another computer, not between two others"));
    }
    if let Some(missing) = sources.iter().find(|source| !remote_source && Path::new(source).symlink_metadata().is_err()) {
        return Err((23, format!("{}: No such file or directory", missing.to_string_lossy())));
    }
    let quiet = cli.verbose < 0;
    let dry_run = cli.options.dry_run;
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |now| now.as_secs() as i64);
    // Two backups can start within a second of each other.
    let names: Vec<OsString> = (0..10).map(|later| dates::name_at(now + later).into()).collect();
    crate::signals::reconnecting();
    let mut keeper =
        Keeper::open(&FAR_END, &cli, dest, if dry_run { "peek" } else { "start" }, if dry_run { &[] } else { &names })?;
    let answers = keeper.answers()?;
    let root = answer(&answers, "root");
    let name = if dry_run { names[0].as_bytes().to_vec() } else { answer(&answers, "name").to_vec() };
    let bases: Vec<&[u8]> = answers.iter().filter(|(word, _)| word == "base").map(|(_, base)| &base[..]).collect();

    let mut run: Vec<OsString> = [crate::defaults::OFF].iter().chain(&PRESET).map(OsString::from).collect();
    run.extend(bases.iter().map(|base| join(&[b"--link-dest=", base])));
    if !spec.remote && !remote_source {
        run.extend(leave_out(&cli, sources, Path::new(OsStr::from_bytes(root)))?);
    }
    run.extend(options(args, &cli));
    run.push("--".into());
    run.extend_from_slice(sources);
    let within: &[u8] = if dry_run { b"/" } else { b"/.xs-backup/" };
    run.push(join(&[&host_prefix(dest, &spec), root, within, &name, b"/"]));

    let shown = join(&[&host_prefix(dest, &spec), root, b"/", &name]).to_string_lossy().into_owned();
    if !quiet && bases.is_empty() {
        crate::progress::eprint("xs: the first backup here, so everything is copied");
    }
    let code = Runner::bare(cli.filter_stdin.as_deref()).start("-a".into(), &run, cli.verbose);
    if dry_run {
        return Ok(code);
    }
    // 24: files went away while they were being copied, as they do in a folder in use.
    if !matches!(code, 0 | 24) {
        keeper.end();
        let why = if code == 23 {
            "some files could not be copied (exclude them if they need not be)"
        } else {
            "the copy did not finish"
        };
        return Err((code, format!("no backup was made: {why}. Run it again to go on from what was copied")));
    }
    if !keeper.done()? {
        // Its connection may have been lost during the copy, which had one of its own.
        keeper.end();
        keeper = Keeper::open(&FAR_END, &cli, dest, "finish", &[OsStr::from_bytes(&name).to_owned()])?;
        if !keeper.saved()? {
            return Err((
                12,
                format!(
                    "lost the connection to {} before the backup was complete. Run it again to go on from what was copied",
                    keeper.place
                ),
            ));
        }
    }
    if !quiet {
        crate::progress::eprint(&format!("xs: backed up to {shown}"));
    }
    keeper.end();
    Ok(code)
}

/// `list` and `versions`.
fn look(action: &str, args: &[OsString]) -> Result<i32, Failure> {
    let cli = parse("backup", args)?;
    let wanted = if action == "list" { 1 } else { 2 };
    if cli.paths.len() != wanted {
        return Err(usage(format!("usage: xs backup {action} DST{}", if wanted == 2 { " PATH" } else { "" })));
    }
    print(Keeper::open(&FAR_END, &cli, &cli.paths[0], action, &cli.paths[1..])?)
}

fn print(mut keeper: Keeper) -> Result<i32, Failure> {
    let mut out = std::io::stdout().lock();
    while let Some((word, rest)) = keeper.line()? {
        if word == "|" && out.write_all(&[&rest[..], b"\n"].concat()).is_err() {
            break;
        }
    }
    match keeper.end() {
        0 => Ok(0),
        code => Err((code, format!("lost the connection to {}", keeper.place))),
    }
}

fn prune(args: &[OsString]) -> Result<i32, Failure> {
    let mut args = args.to_vec();
    let keep =
        text(take(&mut args, "--keep")?.ok_or_else(|| usage("prune needs --keep, such as --keep=daily=7,weekly=4,monthly=12"))?)?;
    dates::Keep::parse(&keep).map_err(usage)?;
    let before = args.len();
    args.retain(|arg| arg != "--yes");
    let yes = args.len() < before;
    let cli = parse("backup", &args)?;
    let [dest] = &cli.paths[..] else {
        return Err(usage("usage: xs backup prune --keep=daily=7,weekly=4,monthly=12 [--yes] DST"));
    };
    if yes && cli.options.dry_run {
        return Err(usage("prune takes --yes or -n, not both"));
    }
    print(Keeper::open(&FAR_END, &cli, dest, "prune", &[keep.into(), if yes { "yes" } else { "no" }.into()])?)
}

fn restore(args: &[OsString]) -> Result<i32, Failure> {
    let mut args = args.to_vec();
    let from = match take(&mut args, "--from")? {
        Some(from) => dates::moment(&text(from)?).map_err(usage)?,
        None => String::new(),
    };
    let to = take(&mut args, "--to")?.ok_or_else(|| usage("restore needs --to=DIR, the folder to copy into"))?;
    let cli = parse("backup", &args)?;
    refuse(&cli)?;
    let [dest, path] = &cli.paths[..] else {
        return Err(usage(
            "usage: xs backup restore [--from=DATE] --to=DIR DST PATH (PATH as it is inside a backup, . for all of it)",
        ));
    };
    if cli::parse_remote(&to).remote {
        return Err(usage("restore copies to this computer: --to is a folder here"));
    }
    crate::signals::reconnecting();
    let mut keeper = Keeper::open(&FAR_END, &cli, dest, "find", &[path.clone(), from.into()])?;
    let answers = keeper.answers()?;
    keeper.end();
    let (root, name, path) = (answer(&answers, "root"), answer(&answers, "name"), answer(&answers, "path"));
    let to = Path::new(&to);
    // Restoring must not cost what is there now, which may be the better version.
    let taken = match Path::new(OsStr::from_bytes(path)).file_name() {
        Some(last) => Some(to.join(last)).filter(|target| target.symlink_metadata().is_ok()),
        None => std::fs::read_dir(to).is_ok_and(|mut entries| entries.next().is_some()).then(|| to.to_path_buf()),
    };
    if let Some(taken) = taken {
        return Err(usage(format!("{} is there already, and restore replaces nothing; choose another --to", taken.display())));
    }
    let spec = cli::parse_remote(dest);
    let mut run: Vec<OsString> = [crate::defaults::OFF].iter().chain(&PRESET).map(OsString::from).collect();
    run.extend(options(&args, &cli));
    run.push("--ignore-existing".into());
    run.push("--".into());
    run.push(join(&[&host_prefix(dest, &spec), root, b"/", name, b"/", path]));
    run.push(join(&[to.as_os_str().as_bytes(), b"/"]));
    let code = Runner::bare(cli.filter_stdin.as_deref()).start("-a".into(), &run, cli.verbose);
    if code == 0 && cli.verbose >= 0 && !cli.options.dry_run {
        crate::progress::eprint(&format!("xs: restored from the backup of {}", String::from_utf8_lossy(name)));
    }
    Ok(code)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(args: &[&str]) -> Vec<OsString> {
        args.iter().map(OsString::from).collect()
    }

    #[test]
    fn options_are_told_from_paths() {
        let args = words(&["-e", "ssh -p 2", "a/", "--exclude=x", "--exclude", "y", "b", "-v", "--", "-c", "host:d"]);
        let cli = parse("backup", &args).unwrap();
        assert_eq!(cli.paths, words(&["a/", "b", "-c", "host:d"]));
        assert_eq!(options(&args, &cli), words(&["-e", "ssh -p 2", "--exclude=x", "--exclude", "y", "-v"]));
    }

    #[test]
    fn values_are_taken_out_of_the_arguments() {
        let mut args = words(&["--to", "x", "dst", "--from=2026", "--", "--to=y"]);
        assert_eq!(take(&mut args, "--to").unwrap(), Some("x".into()));
        assert_eq!(take(&mut args, "--from").unwrap(), Some("2026".into()));
        assert_eq!(take(&mut args, "--to").unwrap(), None);
        assert_eq!(args, words(&["dst", "--", "--to=y"]));
        assert!(take(&mut words(&["--to"]), "--to").is_err());
    }

    #[test]
    fn a_host_stays_as_it_was_written() {
        for (arg, host) in [("h:d", "h:"), ("me@h:/a/b", "me@h:"), ("h:", "h:"), ("me@[::1]:d", "me@[::1]:"), ("a/b:c", "")] {
            assert_eq!(host_prefix(OsStr::new(arg), &cli::parse_remote(OsStr::new(arg))), host.as_bytes(), "{arg}");
        }
    }

    #[test]
    fn names_with_wildcards_match_themselves_only() {
        assert_eq!(literal(b"/a\\b"), b"/a\\b");
        assert_eq!(literal(b"/a[1]\\*"), b"/a\\[1]\\\\\\*");
    }
}
