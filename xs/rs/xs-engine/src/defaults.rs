//! Personal defaults (P1-15): options from `~/.config/xsync/config` and `$XSYNC_OPTS`, put
//! before those of the command line, so that a later one wins.
//!
//! They become part of the arguments before anything is parsed, after `--no-defaults`, which
//! tells the runs this one starts that they are in already. Only a client's copies get them:
//! not a server, `xs backup`, `xs mv`, `xs trash`, `xs undo`, a download or a disk image, nor a program named `rsync`.

use std::ffi::{OsStr, OsString};
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use crate::cli::{self, Cli};

/// Says that the defaults are not to be read, or have been.
pub const OFF: &str = "--no-defaults";

/// The first words of the lines [`crate::transport::load_pq_defaults`] reads. They name hosts.
const PQ: [&[u8]; 4] = [b"--require-pq", b"--no-require-pq", b"--require-pq-for", b"--no-require-pq-for"];

static ARGS: Mutex<Option<Vec<OsString>>> = Mutex::new(None);

/// This process's arguments, defaults included.
pub fn args() -> Vec<OsString> {
    ARGS.lock().unwrap().clone().unwrap_or_else(|| std::env::args_os().skip(1).collect())
}

/// `args` stand for this process's own from now on: runs it starts, and rsync, get them.
pub fn set(args: &[OsString]) {
    *ARGS.lock().unwrap() = Some(args.to_vec());
}

/// The defaults file, if there is to be one, and whether it was named and so must exist.
pub fn file() -> Option<(PathBuf, bool)> {
    match std::env::var_os("XSYNC_CONFIG") {
        Some(path) if path.is_empty() => None,
        Some(path) => Some((path.into(), true)),
        None => {
            let set = |name: &str| std::env::var_os(name).filter(|path| !path.is_empty()).map(PathBuf::from);
            let dir = set("XDG_CONFIG_HOME").or_else(|| set("HOME").map(|home| home.join(".config")))?;
            Some((dir.join("xsync/config"), false))
        }
    }
}

/// The defaults file's contents.
pub fn read() -> io::Result<Option<(PathBuf, Vec<u8>)>> {
    let Some((path, named)) = file() else { return Ok(None) };
    match std::fs::read(&path) {
        Ok(content) => Ok(Some((path, content))),
        Err(error) if !named && matches!(error.kind(), io::ErrorKind::NotFound | io::ErrorKind::NotADirectory) => Ok(None),
        Err(error) => {
            Err(io::Error::new(error.kind(), format!("reading {}: {}", path.display(), crate::errors::describe(&error))))
        }
    }
}

/// `args` with the personal defaults in them, kept for [`args`].
pub fn expand(args: Vec<OsString>) -> Result<Vec<OsString>, String> {
    let given = args.clone();
    let args = crate::places::expand(args)?;
    let named = args != given;
    if !applies(&args) {
        if named {
            set(&args);
        }
        return Ok(args);
    }
    let mut all = merge(args)?;
    if named && !all.iter().any(|arg| arg == OFF) {
        // The runs this one starts are not to look for places in them again.
        all.insert(usize::from(all[0] == "mirror"), OFF.into());
    }
    set(&all);
    Ok(all)
}

/// Whether `args` are a copy's, as far as can be told before they are parsed.
fn applies(args: &[OsString]) -> bool {
    let stop = |arg: &OsString| {
        let name = arg.as_bytes().split(|&byte| byte == b'=').next().unwrap_or_default();
        // A plan has the options it was made with.
        [OFF, "--server", "--browse", "--help", crate::HELP_LLM, "--version", "--install", "--upgrade", "--download", "--apply"]
            .iter()
            .any(|option| option.as_bytes() == name)
    };
    let device = |arg: &OsString| arg.as_bytes().starts_with(b"/dev/");
    !args.is_empty()
        && !cli::as_rsync()
        && ![
            "backup",
            "diff",
            "get",
            "help",
            "import",
            "mv",
            "pack",
            "place",
            "trash",
            "undo",
            "unpack",
            crate::backup::KEEPER,
            crate::trash::KEEPER,
        ]
        .iter()
        .any(|command| args[0] == *command)
        && !args.iter().take_while(|arg| *arg != "--").any(stop)
        && !crate::download::has_url(args)
        && !args.iter().any(device)
}

fn merge(mut args: Vec<OsString>) -> Result<Vec<OsString>, String> {
    let mut defaults = Vec::new();
    if let Some((path, content)) = read().map_err(|error| error.to_string())? {
        defaults = from_file(&path, &content)?;
    }
    if let Some(words) = std::env::var_os("XSYNC_OPTS") {
        let words = cli::split_words(&words);
        check(&words).map_err(|text| format!("XSYNC_OPTS: {text}"))?;
        defaults.extend(words);
    }
    if defaults.is_empty() {
        return Ok(args);
    }
    let cli = check(&defaults).map_err(|text| format!("the personal defaults: {text}"))?;
    defaults.extend(environment(&cli));
    defaults.insert(0, OFF.into());
    // `mirror` is a command only as the first argument.
    let at = usize::from(args[0] == "mirror");
    args.splice(at..at, defaults);
    Ok(args)
}

/// One option to a line, quoted as in a shell, with `#` lines for comments.
fn from_file(path: &Path, content: &[u8]) -> Result<Vec<OsString>, String> {
    let mut all = Vec::new();
    for (index, line) in content.split(|&byte| byte == b'\n').enumerate() {
        let line = line.trim_ascii();
        let first = line.split(u8::is_ascii_whitespace).next().unwrap_or_default();
        if line.starts_with(b"#") || PQ.contains(&first) {
            continue;
        }
        let words = cli::split_words(OsStr::from_bytes(line));
        // Alone, a line may lack another it goes with, so only what is wrong in any company
        // is refused here.
        if let Err(text) = check(&words) {
            if !text.contains(" needs ") || words.len() < 2 && text.ends_with("needs a value") {
                return Err(format!("{} line {}: {text}", path.display(), index + 1));
            }
        }
        all.extend(words);
    }
    Ok(all)
}

/// Parse `defaults`, which must be options of a copy and nothing else.
fn check(defaults: &[OsString]) -> Result<Cli, String> {
    // Before anything is parsed, which would read it.
    if defaults.iter().any(|arg| arg == "-" || arg.as_bytes().ends_with(b"=-")) {
        return Err("only a copy's options can be defaults, not a list on stdin".into());
    }
    let mut args = defaults.to_vec();
    args.extend(["a".into(), "b".into()]);
    let cli = cli::parse(args)?;
    if defaults.iter().any(|arg| arg == "--") || cli.paths != ["a", "b"] {
        let word = cli.paths.iter().find(|path| *path != "a").unwrap_or(&defaults[0]);
        return Err(format!("{} is not an option; paths go on the command line", word.to_string_lossy()));
    }
    let action = cli.server || cli.help || cli.version || cli.upgrade || cli.install.is_some() || cli.watch_child;
    if action {
        return Err("only a copy's options can be defaults".into());
    }
    Ok(cli)
}

/// What the environment says of an option the defaults have too: it wins over them.
fn environment(defaults: &Cli) -> Vec<OsString> {
    let set = |name: &str| std::env::var_os(name);
    let mut more = Vec::new();
    if defaults.rsh.is_some() {
        if let Some(shell) = set("XSYNC_RSH").or_else(|| set("RSYNC_RSH")) {
            let mut option = OsString::from("--rsh=");
            option.push(shell);
            more.push(option);
        }
    }
    if defaults.fallback.is_some() {
        if let Some(value) = set("XSYNC_FALLBACK") {
            more.push(if value == "0" { "--no-fallback" } else { "--fallback" }.into());
        }
    }
    match set("XSYNC_PROGRESS").filter(|_| defaults.progress.is_some()) {
        Some(value) if value == "0" => more.push("--no-progress".into()),
        Some(value) if value == "1" => more.push("--progress".into()),
        _ => {}
    }
    more
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(text: &str) -> Vec<OsString> {
        text.split_whitespace().map(OsString::from).collect()
    }

    #[test]
    fn a_file_has_an_option_to_a_line() {
        let path = Path::new("config");
        let content = b"# mine\n\n  --jobs=4\n--exclude 'scratch files'\n--require-pq-for neo\n-e \"ssh -p 22\"\n";
        assert_eq!(
            from_file(path, content).unwrap(),
            ["--jobs=4", "--exclude", "scratch files", "-e", "ssh -p 22"].map(OsString::from)
        );
        for (content, why) in [
            (&b"\n--jbos=4\n"[..], "config line 2: --jbos"),
            (b"src/", "config line 1: src/ is not an option"),
            (b"-a\n-v dst/", "config line 2: dst/ is not an option"),
            (b"--exclude", "config line 1: "),
            (b"--help", "config line 1: only a copy's options"),
            (b"--server", "config line 1: "),
            (b"--exclude-from=-", "config line 1: only a copy's options"),
        ] {
            let error = from_file(path, content).unwrap_err();
            assert!(error.starts_with(why), "{error}");
        }
    }

    #[test]
    fn only_a_copy_gets_them() {
        for copy in ["-a s/ d/", "mirror s/ d/", "-n s d --plan=f", "-a -- --server d"] {
            assert!(applies(&words(copy)), "{copy}");
        }
        for other in [
            "",
            "--server",
            "backup s d",
            "mv s d",
            "trash list d",
            "undo d",
            "--backup-keeper x",
            "--install host",
            "--version",
            "--apply=f",
            "--no-defaults s d",
            "http://h/f",
            "/dev/sdb d",
        ] {
            assert!(!applies(&words(other)), "{other}");
        }
    }
}
