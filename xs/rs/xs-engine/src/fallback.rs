//! Falling back to rsync when the remote has no xs to talk to: the same command
//! line runs under the local rsync, less the options only xs knows. This is the C++
//! `fallback_to_rsync` (`src/fallback.cpp`), limited to a missing remote program: a remote
//! that runs and refuses the protocol is an error, not a reason to fall back.

use std::ffi::{OsStr, OsString};
use std::fs;
use std::io::{self, Seek, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::Command;

use xs_wire::io_control::Schedule;

use crate::cli::Cli;

/// Long options of xs that take a value as the next argument when not given `=VALUE`.
const LONG_WITH_VALUE: &[&str] = &[
    "rsh",
    "rsync-path",
    "chown",
    "usermap",
    "then",
    "then-if-changed",
    "metrics",
    "remote-option",
    "groupmap",
    "port",
    "contimeout",
    "block-size",
    "checksum-choice",
    "cc",
    "bwlimit",
    "memory",
    "timeout",
    "compress-level",
    "zl",
    "skip-compress",
    "compress-choice",
    "zc",
    "out-format",
    "log-format",
    "filter",
    "exclude",
    "exclude-from",
    "include",
    "include-from",
    "max-size",
    "min-size",
    "files-from",
    "jobs",
    "lanes",
    "chmod",
    "info",
    "direct-port",
    "stderr",
    "debug",
    "max-alloc",
    "outbuf",
    "checksum-seed",
    "stop-after",
    "time-limit",
    "stop-at",
    "protocol",
    "early-input",
    "iconv",
];

/// Long options rsync does not have: dropped, with their value.
const XS_ONLY: &[&str] = &[
    "allow-sleep",
    "tui",
    "metrics",
    "nice",
    "notify",
    "snapshot-dest",
    "remote-sudo",
    "then",
    "then-if-changed",
    "jobs",
    "lanes",
    "atomic",
    "clone",
    "dedup",
    "immutable",
    "defaults",
    "detect-renames",
    "eject",
    "gitignore",
    "git-dir",
    "skip",
    "only",
    "newer-than",
    "older-than",
    "fallback",
    "auto-compress",
    "local-peer",
    "object-store",
    "direct",
    "direct-port",
    "reconnect",
    "reconnect-child",
    "require-pq",
    "trash",
    "trash-run",
    "moving",
];

/// Whether the argument after `arg` is its value.
pub fn wants_value(arg: &OsStr) -> bool {
    let bytes = arg.as_bytes();
    let more = [
        "max-delete",
        "log-file",
        "link-dest",
        "compare-dest",
        "copy-dest",
        "backup-dir",
        "suffix",
        "temp-dir",
        "partial-dir",
        "modify-window",
        "newer-than",
        "older-than",
        "skip",
        "only",
        "plan",
        "explain",
    ];
    match bytes.strip_prefix(b"--") {
        Some(long) => std::str::from_utf8(long).is_ok_and(|long| LONG_WITH_VALUE.contains(&long) || more.contains(&long)),
        None => bytes.starts_with(b"-") && bytes.last().is_some_and(|flag| b"efjBMT@".contains(flag)),
    }
}

/// rsync knows one rate for a whole run: of a `--bwlimit` with times, the one of now.
fn plain_rate(value: &OsStr) -> OsString {
    let schedule = value.to_str().filter(|value| Schedule::is(value)).and_then(|value| Schedule::parse(value).ok());
    schedule.map_or_else(|| value.into(), |rates| (rates.rate_at(crate::second_of_day()) / 1024).to_string().into())
}

/// The arguments to give rsync: `args` without xs's own options, `--progress=json` as
/// plain `--progress` (refused separately), and `-j` taken out of short-option bundles.
pub fn rsync_arguments(args: &[OsString]) -> Vec<OsString> {
    let mut kept = Vec::new();
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        let bytes = arg.as_bytes();
        if bytes == b"--" {
            kept.push(arg.clone());
            kept.extend(iter.cloned());
            break;
        }
        if let Some(long) = bytes.strip_prefix(b"--") {
            let text = String::from_utf8_lossy(long);
            let (name, has_value) = match text.split_once('=') {
                Some((name, _)) => (name.to_string(), true),
                None => (text.to_string(), false),
            };
            let bare = name.strip_prefix("no-").unwrap_or(&name);
            let separate = !has_value && LONG_WITH_VALUE.contains(&name.as_str());
            if XS_ONLY.contains(&bare) {
                if separate {
                    iter.next();
                }
                continue;
            }
            if let Some(value) = bytes.strip_prefix(b"--bwlimit=") {
                let mut limit = OsString::from("--bwlimit=");
                limit.push(plain_rate(OsStr::from_bytes(value)));
                kept.push(limit);
                continue;
            }
            kept.push(if bytes == b"--progress=json" { OsString::from("--progress") } else { arg.clone() });
            if separate {
                if let Some(value) = iter.next() {
                    kept.push(if name == "bwlimit" { plain_rate(value) } else { value.clone() });
                }
            }
            continue;
        }
        if bytes.len() < 2 || bytes[0] != b'-' {
            kept.push(arg.clone());
            continue;
        }
        // A bundle such as `-avj8` or `-ezssh`: e, f and j take the rest, or the next word.
        let mut flags = vec![b'-'];
        let mut index = 1;
        while index < bytes.len() {
            let flag = bytes[index];
            index += 1;
            if !matches!(flag, b'e' | b'f' | b'j') {
                flags.push(flag);
                continue;
            }
            let attached = &bytes[index..];
            if flag != b'j' {
                flags.push(flag);
                flags.extend_from_slice(attached);
            }
            if flags.len() > 1 {
                kept.push(OsStr::from_bytes(&flags).to_owned());
            }
            flags = vec![b'-'];
            if attached.is_empty() {
                if let Some(value) = iter.next() {
                    if flag != b'j' {
                        kept.push(value.clone());
                    }
                }
            }
            break;
        }
        if flags.len() > 1 {
            kept.push(OsStr::from_bytes(&flags).to_owned());
        }
    }
    kept
}

/// Whether to fall back: `--fallback`/`--no-fallback`, else `$XSYNC_FALLBACK` (0 is off).
/// An explicit `--rsync-path` names the remote program, so its absence is an error.
pub fn enabled(cli: &Cli) -> bool {
    cli.rsync_path.is_none() && allowed(cli)
}

fn allowed(cli: &Cli) -> bool {
    cli.fallback.unwrap_or_else(|| std::env::var_os("XSYNC_FALLBACK").is_none_or(|value| value != "0"))
}

/// The first `rsync` on PATH that is not this program under another name.
fn find_rsync() -> Option<PathBuf> {
    let me = std::env::current_exe().ok().and_then(|path| fs::metadata(path).ok());
    let path = std::env::var_os("PATH").unwrap_or_else(|| OsString::from("/usr/bin:/bin"));
    std::env::split_paths(&path).map(|dir| dir.join("rsync")).find(|candidate| {
        let Ok(meta) = fs::metadata(candidate) else { return false };
        let ours = me.as_ref().is_some_and(|me| me.dev() == meta.dev() && me.ino() == meta.ino());
        meta.is_file() && meta.mode() & 0o111 != 0 && !ours
    })
}

/// Replace this process with rsync, or return the exit code when that is not possible.
/// Replay stdin when a filter or `--files-from=-` has already consumed it.
pub fn run_rsync(cli: &Cli, reason: &str, strict_code: i32, stdin: Option<&[u8]>) -> i32 {
    run(cli, reason, strict_code, stdin, enabled(cli), false)
}

/// For a server too old to list (P2-3). One that `--rsync-path` names has answered as xs, so
/// it is no program for rsync, which gets its own.
pub fn list_with_rsync(cli: &Cli, reason: &str, strict_code: i32, stdin: Option<&[u8]>) -> i32 {
    run(cli, reason, strict_code, stdin, allowed(cli), true)
}

fn run(cli: &Cli, reason: &str, strict_code: i32, stdin: Option<&[u8]>, enabled: bool, own_program: bool) -> i32 {
    if !enabled {
        eprintln!("xs: {reason}");
        return strict_code;
    }
    let args = crate::defaults::args();
    if args.iter().any(|arg| arg == "--progress=json") {
        eprintln!("xs: {reason}; JSON progress needs a native transfer");
        return strict_code;
    }
    let Some(rsync) = find_rsync() else {
        eprintln!("xs: {reason}; no rsync to fall back to in PATH");
        return crate::remote::NOT_FOUND;
    };
    eprintln!("xs: falling back to rsync: {reason}");
    let mut command = Command::new(&rsync);
    let mut args = rsync_arguments(&args);
    if own_program {
        drop_options(&mut args, &["--rsync-path"]);
    }
    if !cli.paths.iter().any(|path| crate::cli::daemon_address(path)) {
        over_ssh(&mut args, crate::remote::rsync_shell(cli));
    }
    command.args(args);
    if let Some(content) = cli.filter_stdin.as_deref().or(stdin) {
        match replay(content) {
            Ok(file) => {
                command.stdin(file);
            }
            Err(error) => {
                eprintln!("xs: cannot keep stdin for rsync: {error}");
                return 11;
            }
        }
    }
    let _ = io::stdout().flush();
    // exec resets the signal mask that `signals::install` set, so rsync handles ^C itself.
    let error = command.exec();
    eprintln!("xs: cannot execute {}: {error}", rsync.display());
    crate::remote::NOT_FOUND
}

/// Take `--port` and `--contimeout`, which rsync knows for its daemon only, out of `args`, and
/// give `shell`, which has them, as `-e`.
fn over_ssh(args: &mut Vec<OsString>, shell: Option<OsString>) {
    drop_options(args, &["--port", "--contimeout"]);
    if let Some(shell) = shell {
        let at = args.iter().position(|arg| arg == "--").unwrap_or(args.len());
        args.splice(at..at, ["-e".into(), shell]);
    }
}

/// Take the options `names`, which have values, out of `args`.
fn drop_options(args: &mut Vec<OsString>, names: &[&str]) {
    let mut value = false;
    let mut ended = false;
    args.retain(|arg| {
        ended |= arg == "--";
        if std::mem::take(&mut value) {
            return false;
        }
        value = !ended && names.iter().any(|name| arg == name);
        let joined = |name: &&str| arg.as_bytes().strip_prefix(name.as_bytes()).is_some_and(|rest| rest.starts_with(b"="));
        ended || !(value || names.iter().any(joined))
    });
}

/// An unlinked temporary file holding `content`, positioned at its start.
pub(crate) fn replay(content: &[u8]) -> io::Result<fs::File> {
    let mut file = tempfile::tempfile()?;
    file.write_all(content)?;
    file.rewind()?;
    Ok(file)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strip(args: &[&str]) -> Vec<String> {
        let args: Vec<OsString> = args.iter().map(OsString::from).collect();
        rsync_arguments(&args).into_iter().map(|arg| arg.to_string_lossy().into_owned()).collect()
    }

    #[test]
    fn xs_only_options_are_stripped_and_the_rest_kept() {
        // The rest of a bundle after j is its value: -j8.
        assert_eq!(strip(&["-avj8", "src/", "h:dst/"]), ["-av", "src/", "h:dst/"]);
        assert_eq!(strip(&["-8vj", "4", "x"]), ["-8v", "x"]);
        assert_eq!(strip(&["-aj", "4", "--jobs", "2", "--jobs=3", "x", "y"]), ["-a", "x", "y"]);
        assert_eq!(strip(&["-ae", "ssh -p 22", "x", "y"]), ["-ae", "ssh -p 22", "x", "y"]);
        assert_eq!(strip(&["-azessh", "x", "y"]), ["-azessh", "x", "y"]);
        assert_eq!(strip(&["--no-fallback", "--fallback", "--no-atomic", "--clone", "--no-auto-compress", "x"]), ["x"]);
        assert_eq!(strip(&["--exclude", "--jobs", "--rsh=ssh", "x"]), ["--exclude", "--jobs", "--rsh=ssh", "x"]);
        assert_eq!(strip(&["--progress=json", "-P"]), ["--progress", "-P"]);
        assert_eq!(strip(&["--direct", "--direct-port", "7400", "--direct-port=7401", "--no-direct", "x"]), ["x"]);
        assert_eq!(strip(&["--lanes", "3", "--lanes=4", "x"]), ["x"]);
        assert_eq!(strip(&["-a", "--", "-j", "--jobs"]), ["-a", "--", "-j", "--jobs"]);
        assert_eq!(strip(&["-f", "- *.o", "-j2"]), ["-f", "- *.o"]);
        assert_eq!(strip(&["--nice", "--no-nice", "x"]), ["x"]);
        // One rate, whatever the time.
        assert_eq!(strip(&["--bwlimit=0-24:2M,0", "--bwlimit", "0-24:100", "x"]), ["--bwlimit=2048", "--bwlimit", "100", "x"]);
        assert_eq!(strip(&["--bwlimit=1.5m", "x"]), ["--bwlimit=1.5m", "x"]);
    }

    #[test]
    fn rsync_gets_the_port_as_ssh_s() {
        let mut args: Vec<OsString> =
            ["-a", "--port", "22", "-e", "x", "--contimeout=3", "s", "--", "--port=1"].map(OsString::from).to_vec();
        over_ssh(&mut args, Some("ssh -p22".into()));
        assert_eq!(args, ["-a", "-e", "x", "s", "-e", "ssh -p22", "--", "--port=1"]);
    }
}
