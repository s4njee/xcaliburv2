//! Falling back to rsync when the remote has no xs-rs (or xs) to talk to: the same command
//! line runs under the local rsync, less the options only xs-rs knows. This is the C++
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

use crate::cli::Cli;

/// The arguments to give rsync: `args` without xs-rs's own options, `--progress=json` as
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
            let separate = !has_value && crate::cli::takes_value(&name);
            if !crate::cli::known_to_rsync(&name) {
                if separate {
                    iter.next();
                }
                continue;
            }
            kept.push(if bytes == b"--progress=json" { OsString::from("--progress") } else { arg.clone() });
            if separate {
                if let Some(value) = iter.next() {
                    kept.push(value.clone());
                }
            }
            continue;
        }
        if bytes.len() < 2 || bytes[0] != b'-' {
            kept.push(arg.clone());
            continue;
        }
        // A bundle such as `-avj8` or `-ezssh`: e, f, j, M, B, T and @ take the rest, or the next word.
        let mut flags = vec![b'-'];
        let mut index = 1;
        while index < bytes.len() {
            let flag = bytes[index];
            index += 1;
            if !matches!(flag, b'e' | b'f' | b'j' | b'M' | b'B' | b'T' | b'@') {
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
fn enabled(cli: &Cli) -> bool {
    cli.fallback.unwrap_or_else(|| std::env::var_os("XSYNC_FALLBACK").is_none_or(|value| value != "0"))
}

/// Whether an `--rsync-path` command runs rsync itself: `rsync`, `sudo /usr/bin/rsync`,
/// `mkdir -p DIR && rsync`. It speaks rsync's protocol, so this side must be rsync too.
pub fn names_rsync(command: &OsStr) -> bool {
    let ends = |byte: &u8| byte.is_ascii_whitespace() || matches!(byte, b';' | b'&' | b'|' | b'(' | b')' | b'\'' | b'"' | b'=');
    command.as_bytes().split(|byte| ends(byte)).any(|word| word.rsplit(|&byte| byte == b'/').next() == Some(b"rsync"))
}

/// A server that a real rsync started: `rsync --server -logDtpre.iLsfxCIvu . DIR`, or with
/// `--daemon`. Only rsync can answer it, under whatever name this program was run.
pub fn started_by_rsync(args: &[OsString]) -> bool {
    let letters = |arg: &OsString| {
        let text = arg.as_bytes();
        text.starts_with(b"-") && !text.starts_with(b"--") && text.windows(2).any(|pair| pair == b"e.")
    };
    args.iter().any(|arg| arg == "--daemon") || args.iter().any(letters)
}

/// Become rsync, with every argument as it was given, for what is rsync's alone (a daemon, the
/// far side of a real rsync). Returns the exit code when that cannot be.
pub fn become_rsync(args: &[OsString], what: &str) -> i32 {
    let Some(rsync) = find_rsync() else {
        eprintln!("xs-rs: {what} needs rsync, and there is none in PATH");
        return crate::remote::NOT_FOUND;
    };
    let error = Command::new(&rsync).args(args).exec();
    eprintln!("xs-rs: cannot execute {}: {error}", rsync.display());
    crate::remote::NOT_FOUND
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

fn without_rsync_path(args: Vec<OsString>) -> Vec<OsString> {
    let mut kept = Vec::new();
    let mut iter = args.into_iter();
    while let Some(arg) = iter.next() {
        if arg == "--" {
            kept.push(arg);
            kept.extend(iter);
            break;
        }
        if arg == "--rsync-path" {
            iter.next();
        } else if !arg.as_bytes().starts_with(b"--rsync-path=") {
            let value = arg
                .to_str()
                .and_then(|text| text.strip_prefix("--"))
                .is_some_and(|name| !name.contains('=') && crate::cli::takes_value(name));
            kept.push(arg);
            kept.extend(value.then(|| iter.next()).flatten());
        }
    }
    kept
}

/// Replace this process with rsync, or return the exit code when that is not possible.
/// Replay stdin when a filter or `--files-from=-` has already consumed it.
pub fn run_rsync(cli: &Cli, reason: &str, strict_code: i32, stdin: Option<&[u8]>) -> i32 {
    hand_over(cli, reason, strict_code, stdin, true)
}

/// [`run_rsync`] for a server that turned out to be an xs too old for what is asked: its
/// `--rsync-path` is left out, and rsync finds the far side's own rsync.
pub fn run_rsync_past_xs(cli: &Cli, reason: &str, strict_code: i32, stdin: Option<&[u8]>) -> i32 {
    hand_over(cli, reason, strict_code, stdin, false)
}

fn hand_over(cli: &Cli, reason: &str, strict_code: i32, stdin: Option<&[u8]>, path_too: bool) -> i32 {
    if !enabled(cli) {
        eprintln!("xs-rs: {reason}");
        return strict_code;
    }
    let mut args = crate::defaults::effective_arguments();
    let asked_for = cli.rsync_path.as_deref().is_some_and(names_rsync);
    if !path_too {
        // It names an xs, which rsync cannot talk to.
        args = without_rsync_path(args);
    }
    if args.iter().any(|arg| arg == "--progress=json") {
        eprintln!("xs-rs: {reason}; JSON progress needs a native transfer");
        return strict_code;
    }
    let Some(rsync) = find_rsync() else {
        eprintln!("xs-rs: {reason}; no rsync to fall back to in PATH");
        return crate::remote::NOT_FOUND;
    };
    // Under rsync's name nobody asked for xs.
    if !asked_for && !crate::cli::as_rsync() {
        eprintln!("xs-rs: falling back to rsync: {reason}");
    }
    let mut command = Command::new(&rsync);
    command.args(rsync_arguments(&args));
    if let Some(content) = cli.filter_stdin.as_deref().or(stdin) {
        match replay(content) {
            Ok(file) => {
                command.stdin(file);
            }
            Err(error) => {
                eprintln!("xs-rs: cannot keep stdin for rsync: {error}");
                return 11;
            }
        }
    }
    let _ = io::stdout().flush();
    // exec resets the signal mask that `signals::install` set, so rsync handles ^C itself.
    let error = command.exec();
    eprintln!("xs-rs: cannot execute {}: {error}", rsync.display());
    crate::remote::NOT_FOUND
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

    #[test]
    fn an_rsync_path_that_runs_rsync_is_known() {
        for command in
            ["rsync", "/usr/bin/rsync", "sudo rsync", "mkdir -p /a/b && rsync", "sudo -u x /opt/bin/rsync", "rsync --fake-super"]
        {
            assert!(names_rsync(OsStr::new(command)), "{command}");
        }
        for command in ["xs-rs", "/opt/rsync/xs-rs", "sudo xs-rs", "myrsync"] {
            assert!(!names_rsync(OsStr::new(command)), "{command}");
        }
        let args = |words: &[&str]| words.iter().map(OsString::from).collect::<Vec<_>>();
        assert!(started_by_rsync(&args(&["--server", "--sender", "-logDtpre.iLsfxCIvu", ".", "/src"])));
        assert!(!started_by_rsync(&args(&["--server"])));
        assert_eq!(
            without_rsync_path(args(&["-a", "--rsync-path", "x", "--rsync-path=y", "--rsh", "--rsync-path", "z"])),
            args(&["-a", "--rsh", "--rsync-path", "z"])
        );
    }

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
    }
}
