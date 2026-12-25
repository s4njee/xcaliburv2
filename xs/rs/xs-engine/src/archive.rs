//! `xs pack` and `xs unpack` (FEAT-F21): a folder into one archive, and back, here or on another
//! computer.
//!
//! xs chooses what goes in, with its own filters, and carries the bytes; xc makes and reads the
//! archive (xc/docs/used-by-xs.md). The other computer needs only a shell.

use std::ffi::{OsStr, OsString};
use std::fs;
use std::io::{ErrorKind, Read, Write};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::os::unix::process::CommandExt;
use std::path::{Component, Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::backup::finish;
use crate::cli::{self, Cli, RemoteSpec};
use crate::job_display::{Display, Mode};
use crate::plan::{self, Failure};
use crate::remote::{self, shell_quote};

const PACK_HELP: &str = "usage: xs pack [options] SRC... [HOST:]ARCHIVE

Put folders and files into one archive, here or on another computer, which needs only ssh and a
shell. SRC and SRC/ mean what they do for a copy: the folder, or what is in it. The archive's
name says its format: .tar, .tar.gz, .tar.bz2, .tar.xz, .tar.zst, .tar.lz4, .zip or .7z.

    xs pack --gitignore project nas:backups/project.tar.zst

      --overwrite          replace an archive that is there; otherwise it is left as it is
      --level=N            how hard to compress, in the format's own numbers
      --encrypt-to=KEY     encrypt before anything leaves this computer, for a name from
                           `xc key list` or a public key. The archive's name then ends in .age
      --exclude=PATTERN, --include, --filter, --gitignore, -x, --max-size and the like
                           choose what goes in, as for a copy
  -n, --dry-run            name what would go in, and write nothing
  -v, --verbose            name what goes in
  -e, --rsh=COMMAND        the remote shell to use

The archive appears under its name only when it is complete. Links stay links; sockets, devices
and named pipes are left out. It needs xc, the suite's archiver, beside xs or on the PATH.

To copy a folder called pack, write it as ./pack";

const UNPACK_HELP: &str = "usage: xs unpack [options] [HOST:]ARCHIVE FOLDER

Unpack an archive that is here or on another computer, which needs only ssh and a shell, into a
folder here:

    xs unpack nas:backups/project.tar.zst restored/

If one of the files is there already, nothing is changed, unless one of these says what to do:

      --overwrite          replace it
      --skip-existing      keep it, and unpack the others
      --keep-newer         replace it only if the archive's is newer
  -n, --dry-run            say what would be written, and write nothing
  -v, --verbose            name what is unpacked
  -e, --rsh=COMMAND        the remote shell to use

An archive that is cut short or damaged leaves nothing behind. It needs xc, the
suite's archiver, beside xs or on the PATH.

To copy a folder called unpack, write it as ./unpack";

/// Ends of a name, and what xc calls the format.
const FORMATS: [(&str, &str); 13] = [
    (".tar", "tar"),
    (".tar.gz", "tar.gz"),
    (".tgz", "tar.gz"),
    (".tar.bz2", "tar.bz2"),
    (".tbz2", "tar.bz2"),
    (".tar.xz", "tar.xz"),
    (".txz", "tar.xz"),
    (".tar.zst", "tar.zst"),
    (".tzst", "tar.zst"),
    (".tar.lz4", "tar.lz4"),
    (".tlz4", "tar.lz4"),
    (".zip", "zip"),
    (".7z", "7z"),
];

/// Options of a copy that choose what goes in, with a value and without.
const CHOOSE: [&str; 9] = [
    "--exclude",
    "--include",
    "--filter",
    "--exclude-from",
    "--include-from",
    "--max-size",
    "--min-size",
    "--newer-than",
    "--older-than",
];
const CHOOSE_FLAGS: [&str; 4] = ["--gitignore", "--no-git-dir", "--cvs-exclude", "--one-file-system"];
/// Options about the run and the connection.
const CONNECT: [&str; 4] = ["--rsh", "--port", "--timeout", "--contimeout"];
const RUN_FLAGS: [&str; 10] = [
    "--dry-run",
    "--verbose",
    "--quiet",
    "--progress",
    "--no-progress",
    "--ipv4",
    "--ipv6",
    "--require-pq",
    "--no-require-pq",
    crate::defaults::OFF,
];

/// What the other computer's shell ends with.
const FOLDER: i32 = 71;
const FAILED: i32 = 72;
const EXISTS: i32 = 73;
const CUT: i32 = 74;
const MISSING: i32 = 75;
/// Stopped by a guard, as `--max-delete` is.
const GUARDED: i32 = 25;
const MARK: usize = 32;
/// xc's exit code for a file that is in the way.
const XC_CONFLICT: i32 = 6;

fn usage(text: impl Into<String>) -> Failure {
    (1, text.into())
}

fn io_failure(what: &str) -> impl Fn(std::io::Error) -> Failure + '_ {
    move |error| (11, format!("{what}: {}", crate::errors::describe(&error)))
}

/// Refuse an option that would silently do nothing here. Those that choose files are returned.
fn chosen(command: &str, args: &[OsString], choose: bool) -> Result<Vec<OsString>, Failure> {
    let refuse = |option: &str| usage(format!("{command} does not work with {option} (xs {command} --help)"));
    let mut kept = Vec::new();
    let mut at = 0;
    while at < args.len() && args[at] != "--" {
        let arg = args[at].as_bytes();
        let from = at;
        at += 1;
        if arg.starts_with(b"--") {
            let end = arg.iter().position(|&byte| byte == b'=').unwrap_or(arg.len());
            let name = String::from_utf8_lossy(&arg[..end]).into_owned();
            let filter = CHOOSE.contains(&name.as_str());
            if filter || CONNECT.contains(&name.as_str()) {
                at += usize::from(end == arg.len());
            } else if !(CHOOSE_FLAGS.contains(&name.as_str()) || RUN_FLAGS.contains(&name.as_str())) {
                return Err(refuse(&name));
            }
            if filter || CHOOSE_FLAGS.contains(&name.as_str()) {
                if !choose {
                    return Err(refuse(&name));
                }
                kept.extend_from_slice(&args[from..at.min(args.len())]);
            }
        } else if arg.len() > 1 && arg[0] == b'-' {
            for (index, &letter) in arg.iter().enumerate().skip(1) {
                match letter {
                    b'n' | b'v' | b'q' | b'4' | b'6' => {}
                    b'x' | b'C' if choose => kept.push(format!("-{}", char::from(letter)).into()),
                    b'e' | b'f' if letter == b'e' || choose => {
                        let mut words = vec![OsString::from(format!("-{}", char::from(letter)))];
                        if index + 1 < arg.len() {
                            words[0].push(OsStr::from_bytes(&arg[index + 1..]));
                        } else if at < args.len() {
                            words.push(args[at].clone());
                            at += 1;
                        }
                        if letter == b'f' {
                            kept.append(&mut words);
                        }
                        break;
                    }
                    other => return Err(refuse(&format!("-{}", char::from(other)))),
                }
            }
        }
    }
    Ok(kept)
}

/// Take a flag out of `args`.
fn flag(args: &mut Vec<OsString>, name: &str) -> bool {
    let end = args.iter().position(|arg| arg == "--").unwrap_or(args.len());
    let at = args[..end].iter().position(|arg| arg == name);
    at.map(|at| args.remove(at)).is_some()
}

/// xc's format for a name, and whether it is to be encrypted.
fn format(name: &[u8]) -> Result<(&'static str, bool), Failure> {
    let lower = name.to_ascii_lowercase();
    let (inner, age) = lower.strip_suffix(b".age").map_or((&lower[..], false), |inner| (inner, true));
    FORMATS
        .iter()
        .find(|(end, _)| inner.len() > end.len() && inner.ends_with(end.as_bytes()))
        .map(|(_, format)| (*format, age))
        .ok_or_else(|| {
            usage(format!(
                "{}: the archive's name says its format, and must end in .tar, .tar.gz, .tar.bz2, .tar.xz, .tar.zst, .tar.lz4, .zip or .7z",
                String::from_utf8_lossy(name)
            ))
        })
}

/// xc beside this program, else on the PATH.
fn xc(command: &str) -> Command {
    let beside =
        std::env::current_exe().ok().and_then(|exe| exe.parent().map(|dir| dir.join("xc"))).filter(|path| path.is_file());
    let mut found = Command::new(beside.unwrap_or_else(|| "xc".into()));
    // The run's own terms, not those of a settings file.
    found.args([command, "--no-config", "--color", "never"]);
    found
}

fn spawn(command: &mut Command) -> Result<Child, Failure> {
    // This program blocks the signals that its own thread waits for, and a child would keep them
    // blocked: neither Ctrl-C nor `tell` would reach it.
    // SAFETY: these calls are async-signal-safe, and `set` is initialised by the first.
    unsafe {
        command.pre_exec(|| {
            let mut set = std::mem::zeroed();
            libc::sigemptyset(&mut set);
            libc::sigprocmask(libc::SIG_SETMASK, &set, std::ptr::null_mut());
            // A shell without job control has background jobs ignore it.
            libc::signal(libc::SIGINT, libc::SIG_DFL);
            Ok(())
        });
    }
    command.spawn().map_err(|error| {
        let program = command.get_program().to_string_lossy().into_owned();
        if error.kind() == ErrorKind::NotFound && program == "xc" {
            return (4, "this needs xc, the suite's archiver: put it beside xs, or on the PATH".into());
        }
        (11, format!("cannot start {program}: {}", crate::errors::describe(&error)))
    })
}

/// Programs of a run that have not been told to stop, and how to tell each.
type Children = Arc<Mutex<Vec<(u32, libc::c_int)>>>;

/// Ends the programs of a run when a signal stops it, which also frees a read or a write that
/// waits for one of them.
struct Stopper {
    children: Children,
    over: Arc<AtomicBool>,
}

impl Stopper {
    fn new() -> Stopper {
        crate::signals::cooperative_io();
        let stopper = Stopper { children: Arc::default(), over: Arc::default() };
        let (children, over) = (stopper.children.clone(), stopper.over.clone());
        std::thread::spawn(move || {
            while !over.load(Ordering::Relaxed) {
                if stopped() {
                    children.lock().unwrap().drain(..).for_each(tell);
                }
                std::thread::sleep(Duration::from_millis(50));
            }
        });
        stopper
    }

    /// Stopped with `signal`: SIGINT for xc, which undoes what it wrote after that one alone.
    fn watch(&self, child: Child, signal: libc::c_int) -> Running {
        self.children.lock().unwrap().push((child.id(), signal));
        Running { child, children: self.children.clone() }
    }
}

impl Drop for Stopper {
    fn drop(&mut self) {
        self.over.store(true, Ordering::Relaxed);
    }
}

fn stopped() -> bool {
    crate::signals::IO_CANCELLED.load(Ordering::Acquire)
}

/// Tell a child to stop, once: at a second SIGINT xc gives up cleaning. The first may have come
/// from the terminal's Ctrl-C.
fn tell((pid, signal): (u32, libc::c_int)) {
    if signal == libc::SIGINT && stopped() && crate::signals::INTERRUPTED.load(Ordering::Relaxed) {
        return;
    }
    // SAFETY: a pid is on the list only until its child has been waited for.
    unsafe { libc::kill(pid as i32, signal) };
}

/// A program of this run. One that is dropped is stopped.
struct Running {
    child: Child,
    children: Children,
}

impl Running {
    /// Its end. Until it comes, a signal still reaches it.
    fn wait(&mut self) -> Result<ExitStatus, Failure> {
        loop {
            {
                let mut children = self.children.lock().unwrap();
                if let Some(status) = self.child.try_wait().map_err(io_failure("cannot wait for a program"))? {
                    children.retain(|(pid, _)| *pid != self.child.id());
                    return Ok(status);
                }
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn tell(&self) {
        let mut children = self.children.lock().unwrap();
        if let Some(at) = children.iter().position(|(pid, _)| *pid == self.child.id()) {
            tell(children.swap_remove(at));
        }
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        // Its input is closed first: a shell that waits for more would not end.
        drop(self.child.stdin.take());
        drop(self.child.stdout.take());
        self.tell();
        let _ = self.wait();
    }
}

fn check_stop() -> Result<(), Failure> {
    if stopped() {
        return Err((crate::signals::EXIT_SIGNAL, "stopped".into()));
    }
    Ok(())
}

/// Where a copy between two programs ended.
enum Copied {
    All,
    /// The writer's end takes no more.
    Refused(std::io::Error),
}

fn carry(
    from: &mut impl Read,
    to: &mut impl Write,
    display: &mut Display,
    phase: &str,
    done: &mut u64,
) -> Result<Copied, Failure> {
    let mut buffer = vec![0u8; 256 << 10];
    loop {
        check_stop()?;
        let read = match from.read(&mut buffer) {
            Ok(0) => return Ok(Copied::All),
            Ok(read) => read,
            Err(error) if error.kind() == ErrorKind::Interrupted => continue,
            Err(error) => return Err(io_failure("cannot read")(error)),
        };
        if let Err(error) = to.write_all(&buffer[..read]) {
            check_stop()?;
            return Ok(Copied::Refused(error));
        }
        *done += read as u64;
        display.progress(phase, *done, None);
    }
}

/// Common beginning of the other computer's scripts: the archive's path, relative to home.
fn script(path: &[u8], rest: &str) -> OsString {
    let head = [
        b"f=".as_slice(),
        &shell_quote(path),
        b"; case $f in '~/'*) f=$HOME/${f#'~/'};; /*) ;; *) f=./$f;; esac; [ ! -d \"$f\" ] || exit 71; ",
        rest.as_bytes(),
    ]
    .concat();
    // Whatever the login shell is.
    OsString::from_vec([b"exec sh -c ".as_slice(), &shell_quote(&head)].concat())
}

/// Store what comes in beside the archive, and give it its name if `mark` ends it: a lost
/// connection looks like an end too. Cutting the mark off needs no second copy.
fn store_script(path: &[u8], mark: &str, overwrite: bool) -> OsString {
    let refuse = if overwrite { "" } else { "! there || exit 73; " };
    let publish = if overwrite {
        "mv -f \"$p\" \"$f\" || exit 72"
    } else {
        // A link never replaces. Where there are none, as on exFAT, look once more and rename.
        "ln \"$p\" \"$f\" 2>/dev/null || { there && exit 73; mv \"$p\" \"$f\" || exit 72; }"
    };
    script(
        path,
        &format!(
            "there() {{ [ -e \"$f\" ] || [ -L \"$f\" ]; }}; {refuse}\
             p=${{f%/*}}/.xs-pack.{mark}; trap 'rm -f \"$p\"' EXIT; trap 'exit 74' HUP INT TERM PIPE; \
             cat >\"$p\" || exit 72; \
             {{ m=$(tail -c {MARK} \"$p\"); }} 2>/dev/null; [ \"$m\" = {mark} ] || exit 74; \
             n=$(($(wc -c <\"$p\") - {MARK})); \
             dd if=/dev/null of=\"$p\" bs=1 seek=$n 2>/dev/null; \
             [ $(wc -c <\"$p\") -eq $n ] || exit 72; {publish}"
        ),
    )
}

fn read_script(path: &[u8]) -> OsString {
    script(path, "[ -e \"$f\" ] || exit 75; exec cat <\"$f\"")
}

fn connect(cli: &Cli, spec: &RemoteSpec, line: OsString, stopper: &Stopper, write: bool) -> Result<Running, Failure> {
    let (mut command, watch) = remote::transfer_command(cli, &spec.host).map_err(|error| usage(error.to_string()))?;
    command.arg(line);
    if write {
        command.stdin(Stdio::piped()).stdout(Stdio::null());
    } else {
        command.stdin(Stdio::null()).stdout(Stdio::piped());
    }
    let child = spawn(&mut command)?;
    if let Some(watch) = watch {
        watch.start();
    }
    Ok(stopper.watch(child, libc::SIGTERM))
}

/// What the other computer's end means.
fn remote_end(status: ExitStatus, name: &str) -> Result<(), Failure> {
    Err(match status.code() {
        Some(0) => return Ok(()),
        Some(FOLDER) => usage(format!("{name} is a folder")),
        Some(EXISTS) => exists(name),
        Some(MISSING) => (23, format!("{name}: no such file")),
        Some(CUT) => (12, format!("the connection was lost before all of {name} was sent; nothing is left of it there")),
        Some(FAILED) => (11, format!("{name} could not be written")),
        Some(255) => (255, format!("the connection for {name} failed")),
        code => (code.unwrap_or(12), format!("the shell on the other computer failed for {name}")),
    })
}

fn exists(name: &str) -> Failure {
    (GUARDED, format!("{name} is there already, and is left as it is; --overwrite replaces it"))
}

fn xc_end(status: ExitStatus, what: &str) -> Result<(), Failure> {
    match status.code() {
        Some(0) => Ok(()),
        // xc has said why.
        Some(XC_CONFLICT) => Err((GUARDED, format!("{what}: nothing was changed"))),
        Some(code) => Err((23, format!("{what} (xc ended with {code})"))),
        None => Err((23, format!("{what} (xc was stopped)"))),
    }
}

fn display(cli: &Cli, operation: &str) -> Display {
    let mode = match (cli.progress_mode, cli.progress) {
        (crate::progress::Mode::Json, _) => Mode::Json,
        (_, Some(true)) => Mode::Always,
        (_, Some(false)) => Mode::Never,
        (_, None) => Mode::Auto,
    };
    Display::new(mode, cli.verbose < 0, operation, 1)
}

/// The folder in which a source's names begin: itself for `dir/`, else the one that holds it.
fn base(source: &OsStr) -> PathBuf {
    let path = Path::new(source);
    let itself = source.as_bytes().ends_with(b"/")
        || source.as_bytes().ends_with(b"/.")
        || matches!(path.components().next_back(), Some(Component::CurDir | Component::ParentDir));
    let folder = if itself { path } else { path.parent().unwrap_or(path) };
    if folder.as_os_str().is_empty() {
        ".".into()
    } else {
        folder.into()
    }
}

/// The folder that all sources' names begin in.
fn shared_base(sources: &[OsString]) -> Result<PathBuf, Failure> {
    let mut found: Option<PathBuf> = None;
    for source in sources {
        let folder = base(source);
        let folder = fs::canonicalize(&folder)
            .map_err(|error| (23, format!("{}: {}", source.to_string_lossy(), crate::errors::describe(&error))))?;
        if found.as_ref().is_some_and(|other| *other != folder) {
            return Err(usage(format!(
                "pack takes several sources only from one folder: {} and {} are not in the same",
                sources[0].to_string_lossy(),
                source.to_string_lossy()
            )));
        }
        found = Some(folder);
    }
    found.ok_or_else(|| usage("pack needs what to pack and where to: xs pack SRC... [HOST:]ARCHIVE"))
}

/// Names that a copy of `sources` with these filters would send, and that run's exit code.
fn listing(cli: &Cli, sources: &[OsString], filters: &[OsString]) -> Result<(Vec<Vec<u8>>, i32), Failure> {
    const MARKER: &str = "xs-pack ";
    let nowhere = tempfile::tempdir().map_err(io_failure("cannot make a temporary folder"))?;
    let mut args: Vec<OsString> = [crate::defaults::OFF, "-rln", "--no-progress"].map(OsString::from).to_vec();
    args.push(format!("--out-format={MARKER}%n").into());
    args.extend_from_slice(filters);
    args.push("--".into());
    args.extend_from_slice(sources);
    args.push(nowhere.path().join("new/").into());
    let (code, text) = plan::capture(&args)?;
    check_stop()?;
    // 23 and 24: some of it could not be read, or went away meanwhile.
    if !matches!(code, 0 | 23 | 24) {
        return Err((code, "cannot list what to pack".into()));
    }
    let mut names = Vec::new();
    for line in text.lines() {
        match line.strip_prefix(MARKER) {
            Some("./") => {}
            Some(name) => {
                let mut name = plan::unescape(name);
                if name.ends_with(b"/") {
                    name.pop();
                }
                names.push(name);
            }
            None if line.starts_with("would transfer ") => {}
            None if !line.is_empty() && cli.verbose >= 0 => crate::progress::eprint(line),
            None => {}
        }
    }
    Ok((names, code))
}

fn pack(args: &[OsString]) -> Result<i32, Failure> {
    let mut args = args.to_vec();
    let overwrite = flag(&mut args, "--overwrite");
    let level = plan::take(&mut args, "--level")?;
    let recipient = plan::take(&mut args, "--encrypt-to")?;
    let filters = chosen("pack", &args, true)?;
    let cli = crate::backup::parse("pack", &args)?;
    let [sources @ .., archive] = &cli.paths[..] else {
        return Err(usage("pack needs what to pack and where to: xs pack SRC... [HOST:]ARCHIVE"));
    };
    if let Some(source) = sources.iter().find(|source| cli::parse_remote(source).remote) {
        return Err(usage(format!("pack reads from this computer: run it where {} is", source.to_string_lossy())));
    }
    let spec = cli::parse_remote(archive);
    let shown = archive.to_string_lossy().into_owned();
    let (format, age) = format(&spec.path)?;
    if age != recipient.is_some() {
        return Err(usage(if age {
            format!("{shown}: an encrypted archive needs --encrypt-to=KEY")
        } else {
            format!("{shown}: with --encrypt-to its name ends in .age, so that it says what it is")
        }));
    }
    let base = shared_base(sources)?;
    let local = (!spec.remote).then(|| PathBuf::from(archive));
    let there = local.as_ref().and_then(|path| fs::symlink_metadata(path).ok());
    if there.as_ref().is_some_and(fs::Metadata::is_dir) {
        return Err(usage(format!("{shown} is a folder")));
    }
    if there.is_some() && !overwrite && !cli.options.dry_run {
        return Err(exists(&shown));
    }
    let stopper = Stopper::new();
    let (mut names, listed) = listing(&cli, sources, &filters)?;
    // An earlier archive in the folder is no part of the next.
    if let Some(there) = there {
        names.retain(|name| {
            !fs::symlink_metadata(base.join(OsStr::from_bytes(name)))
                .is_ok_and(|meta| (meta.dev(), meta.ino()) == (there.dev(), there.ino()))
        });
    }
    if names.is_empty() {
        return Err((23, "there is nothing to pack".into()));
    }
    if cli.options.dry_run || cli.verbose > 0 {
        let mut out = std::io::stdout().lock();
        let text: String = names.iter().map(|name| plan::escape(name) + "\n").collect();
        let _ = out.write_all(text.as_bytes());
    }
    if cli.options.dry_run {
        return Ok(listed);
    }

    let mut display = display(&cli, "pack");
    let mut bytes = 0;
    // xc goes on past a file that it cannot read, and ends with 0.
    let warnings = tempfile::tempdir().map_err(io_failure("cannot make a temporary folder"))?;
    let warnings = warnings.path().join("warnings");
    let result = (|| {
        let mut temp = None;
        let mut far = None;
        let mark: String = blake3::Hash::from_bytes(random()?).to_hex()[..MARK].to_string();
        match &local {
            Some(path) => {
                let folder = path.parent().filter(|dir| !dir.as_os_str().is_empty()).unwrap_or(Path::new("."));
                let file = tempfile::Builder::new()
                    .prefix(".xs-pack.")
                    .permissions(fs::Permissions::from_mode(0o666))
                    .tempfile_in(folder)
                    .map_err(io_failure(&shown))?;
                temp = Some(file);
            }
            None => far = Some(connect(&cli, &spec, store_script(&spec.path, &mark, overwrite), &stopper, true)?),
        }
        let mut command = xc("create");
        command.args([
            "--progress",
            "never",
            "--format",
            format,
            "--files-from",
            "-",
            "--null",
            "--no-recursion",
            "--no-xcignore",
        ]);
        if let Some(level) = &level {
            command.arg("--level").arg(level);
        }
        if let Some(recipient) = &recipient {
            command.args(["--encrypt", "age", "--recipient"]).arg(recipient);
        }
        command.arg("--warnings-file").arg(&warnings);
        command.arg("-").current_dir(&base).stdin(Stdio::piped()).stdout(Stdio::piped());
        let mut packer = stopper.watch(spawn(&mut command)?, libc::SIGINT);
        let mut list = packer.child.stdin.take().expect("piped above");
        let text = names.join(&0);
        let feed = std::thread::spawn(move || drop(list.write_all(&text)));
        let mut from = packer.child.stdout.take().expect("piped above");
        let copied = match (&mut temp, &mut far) {
            (Some(file), _) => carry(&mut from, file, &mut display, "packing", &mut bytes)?,
            (_, Some(far)) => {
                carry(&mut from, far.child.stdin.as_mut().expect("piped above"), &mut display, "packing", &mut bytes)?
            }
            _ => unreachable!("one of the two is made above"),
        };
        if let Copied::Refused(error) = copied {
            // The other end stopped listening: it knows why.
            if let Some(far) = &mut far {
                drop(far.child.stdin.take());
                remote_end(far.wait()?, &shown)?;
            }
            return Err(io_failure(&shown)(error));
        }
        let status = packer.wait()?;
        let _ = feed.join();
        check_stop()?;
        xc_end(status, &format!("{shown} was not made"))?;
        if let Some(mut far) = far {
            let mut to = far.child.stdin.take().expect("still open");
            let sent = to.write_all(mark.as_bytes());
            drop(to);
            let status = far.wait()?;
            check_stop()?;
            remote_end(status, &shown)?;
            return sent.map_err(io_failure(&shown));
        }
        let (file, path) = (temp.expect("made above"), local.as_ref().expect("a file here"));
        let kept = if overwrite { file.persist(path) } else { file.persist_noclobber(path) };
        kept.map(drop).map_err(|error| match error.error.kind() {
            ErrorKind::AlreadyExists => exists(&shown),
            _ => io_failure(&shown)(error.error),
        })
    })();
    let left_out = listed != 0 || fs::metadata(&warnings).is_ok_and(|meta| meta.len() > 0);
    let code = result.as_ref().map_or_else(|(code, _)| *code, |()| if left_out { 23 } else { 0 });
    display.done(code, bytes);
    result?;
    if cli.verbose >= 0 {
        let count = names.len();
        crate::progress::eprint(&format!(
            "xs: packed {count} item{} into {shown} ({})",
            if count == 1 { "" } else { "s" },
            x_term::fmt::size(bytes)
        ));
        if left_out {
            crate::progress::eprint("xs: something was left out of it, as said above");
        }
    }
    Ok(code)
}

fn random() -> Result<[u8; 32], Failure> {
    let mut bytes = [0; 32];
    aws_lc_rs::rand::fill(&mut bytes).map_err(|_| (11, "no random numbers".to_string()))?;
    Ok(bytes)
}

fn unpack(args: &[OsString]) -> Result<i32, Failure> {
    let mut args = args.to_vec();
    let policies: Vec<&str> =
        ["--overwrite", "--skip-existing", "--keep-newer"].into_iter().filter(|name| flag(&mut args, name)).collect();
    if policies.len() > 1 {
        return Err(usage(format!("{} and {} do not go together", policies[0], policies[1])));
    }
    chosen("unpack", &args, false)?;
    let cli = crate::backup::parse("unpack", &args)?;
    let [archive, folder] = &cli.paths[..] else {
        return Err(usage("unpack needs an archive and a folder: xs unpack [HOST:]ARCHIVE FOLDER"));
    };
    if cli::parse_remote(folder).remote {
        return Err(usage(format!("unpack writes on this computer: run it where {} is", folder.to_string_lossy())));
    }
    let here = std::env::current_dir().map_err(io_failure("the current folder"))?;
    let spec = cli::parse_remote(archive);
    let shown = archive.to_string_lossy().into_owned();
    let mut command = xc("extract");
    command.args(&policies).arg("--no-input");
    command.arg("--directory").arg(here.join(folder));
    if cli.options.dry_run {
        command.arg("--dry-run");
    }
    match cli.verbose {
        ..0 => drop(command.arg("--quiet")),
        0 => {}
        _ => drop(command.arg("--verbose")),
    }
    let failed = format!("{shown} was not unpacked");
    let stopper = Stopper::new();
    let mut display = display(&cli, "unpack");
    let mut bytes = 0;
    // From a pipe xc makes no dry run, and it opens no key: its sandbox is shut by then. Such an
    // archive is brought here first.
    let brought = if spec.remote && (cli.options.dry_run || format(&spec.path).is_ok_and(|(_, age)| age)) {
        let name = Path::new(OsStr::from_bytes(&spec.path)).file_name().unwrap_or_default();
        let mut suffix = OsString::from("-");
        suffix.push(name);
        let mut file = tempfile::Builder::new().suffix(&suffix).tempfile().map_err(io_failure("cannot make a temporary file"))?;
        let mut far = connect(&cli, &spec, read_script(&spec.path), &stopper, false)?;
        let mut from = far.child.stdout.take().expect("piped above");
        let copied = carry(&mut from, &mut file, &mut display, "fetching", &mut bytes)?;
        if let Copied::Refused(error) = copied {
            return Err(io_failure("cannot keep the archive in a temporary file")(error));
        }
        let status = far.wait()?;
        check_stop()?;
        remote_end(status, &shown)?;
        Some(file)
    } else {
        None
    };
    if brought.is_some() || !spec.remote {
        let archive = brought.as_ref().map_or(Path::new(archive), |file| file.path());
        fs::metadata(archive).map_err(|error| (23, format!("{shown}: {}", crate::errors::describe(&error))))?;
        let progress = match (cli.progress_mode, cli.progress) {
            (crate::progress::Mode::Json, _) => "json",
            (_, Some(false)) => "never",
            (_, Some(true)) => "always",
            (_, None) if crate::progress::wanted(None) => "auto",
            (_, None) => "never",
        };
        // xc reads a file here by itself: it can jump about in it.
        command.args(["--progress", progress]).arg(here.join(archive)).stdin(Stdio::null());
        // Its live line goes before xc draws one.
        display.clear();
        let status = stopper.watch(spawn(&mut command)?, libc::SIGINT).wait()?;
        check_stop()?;
        return xc_end(status, &failed).map(|()| 0);
    }

    let result = (|| {
        let mut far = connect(&cli, &spec, read_script(&spec.path), &stopper, false)?;
        command.args(["--progress", "never", "-"]).stdin(Stdio::piped());
        let mut unpacker = stopper.watch(spawn(&mut command)?, libc::SIGINT);
        let mut from = far.child.stdout.take().expect("piped above");
        let mut to = unpacker.child.stdin.take().expect("piped above");
        let copied = carry(&mut from, &mut to, &mut display, "unpacking", &mut bytes);
        // xc undoes what it wrote when it is stopped. Were its input closed first, it might take
        // a lost connection for the archive's end.
        let told = match copied {
            Ok(Copied::All) => far.wait().and_then(|status| remote_end(status, &shown)),
            Ok(Copied::Refused(_)) => {
                drop((from, to, far));
                return xc_end(unpacker.wait()?, &failed);
            }
            Err(failure) => Err(failure),
        };
        if let Err(failure) = told {
            unpacker.tell();
            // It reads on after the signal: time for the signal to arrive, then the end.
            std::thread::sleep(Duration::from_millis(200));
            drop(to);
            unpacker.wait()?;
            check_stop()?;
            return Err(failure);
        }
        drop(to);
        let status = unpacker.wait()?;
        check_stop()?;
        xc_end(status, &failed)
    })();
    display.done(result.as_ref().map_or_else(|(code, _)| *code, |()| 0), bytes);
    result.map(|()| 0)
}

fn main(args: &[OsString], help: &str, run: fn(&[OsString]) -> Result<i32, Failure>) -> i32 {
    if args.is_empty() || args.iter().take_while(|arg| *arg != "--").any(|arg| arg == "--help") {
        println!("{help}");
        return i32::from(args.is_empty());
    }
    finish(run(args))
}

/// `xs pack …`. The exit code.
pub fn run_pack(args: &[OsString]) -> i32 {
    main(args, PACK_HELP, pack)
}

/// `xs unpack …`. The exit code.
pub fn run_unpack(args: &[OsString]) -> i32 {
    main(args, UNPACK_HELP, unpack)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(text: &str) -> Vec<OsString> {
        text.split(' ').map(OsString::from).collect()
    }

    #[test]
    fn the_name_says_the_format() {
        assert_eq!(format(b"a/b.tar.zst").unwrap(), ("tar.zst", false));
        assert_eq!(format(b"B.TGZ").unwrap(), ("tar.gz", false));
        assert_eq!(format(b"x.tar.zst.age").unwrap(), ("tar.zst", true));
        for wrong in [&b"folder"[..], b"x.rar", b".tar", b"x.zst", b"x.age"] {
            assert!(format(wrong).is_err(), "{}", String::from_utf8_lossy(wrong));
        }
    }

    #[test]
    fn only_options_that_do_something_are_taken() {
        let all = words("-vne ssh --exclude x --gitignore --max-size=3 -xC -f -_y src a.tar");
        assert_eq!(chosen("pack", &all, true).unwrap(), words("--exclude x --gitignore --max-size=3 -x -C -f -_y"));
        assert!(chosen("unpack", &words("-v --rsh=ssh a.tar b"), false).unwrap().is_empty());
        for wrong in ["-a src a.tar", "--delete src a.tar", "-L src a.tar", "--chmod=0 s a.tar"] {
            assert_eq!(chosen("pack", &words(wrong), true).unwrap_err().0, 1, "{wrong}");
        }
        assert!(chosen("unpack", &words("--exclude=x a.tar b"), false).is_err());
        assert!(chosen("pack", &words("-- -a a.tar"), true).unwrap().is_empty());
    }

    #[test]
    fn names_begin_where_a_copys_do() {
        for (source, folder) in
            [("a/b", "a"), ("a/b/", "a/b/"), ("b", "."), (".", "."), ("a/..", "a/.."), ("a/.", "a/."), ("/b", "/")]
        {
            assert_eq!(base(OsStr::new(source)), Path::new(folder), "{source}");
        }
    }
}
