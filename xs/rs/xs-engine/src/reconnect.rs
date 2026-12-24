//! `--reconnect`: run a remote copy again when its connection is lost (FEAT-F19).
//!
//! Nothing is saved between runs. A run finds what is finished by comparing the trees, which
//! takes a tenth of a second for 40,000 files; what a lost connection really costs is the file
//! it cut off. So each run keeps that file's verified start in a `--partial-dir`, away from its
//! final name, and the next one sends only the rest.

use std::ffi::OsString;
use std::io;
use std::time::{Duration, Instant};

use crate::cli::Cli;
use crate::watch::Runner;

/// `--reconnect` without a number: about eight minutes of a host that does not answer.
pub const ATTEMPTS: u32 = 12;
const LONGEST_WAIT: Duration = Duration::from_secs(60);
/// A run that lasted this long got somewhere: the count of failures starts again.
const WORKED: Duration = Duration::from_secs(60);
/// Where the start of a cut off file waits, inside its directory.
const PARTIAL_DIR: &str = "--partial-dir=.xs-partial";
/// Without a timeout, a connection whose other end is gone can look open for hours.
const TIMEOUT: &str = "--timeout=60";

/// What `--reconnect` cannot be used with, checked before anything runs.
fn usage(cli: &Cli) -> Result<(), String> {
    let remote = cli.paths.iter().any(|path| crate::cli::parse_remote(path).remote);
    let refused = [
        (!remote, "needs a remote source or destination"),
        (cli.watch, "does not work with --watch, which tries again by itself"),
        (cli.options.list_only, "does not work with --list-only"),
        (
            cli.progress_mode == crate::progress::Mode::Json,
            "does not work with --progress=json, whose stream ends with the first run",
        ),
        (cli.files_from.as_ref().is_some_and(|file| file == "-"), "cannot read --files-from=- again: save the list in a file"),
    ];
    match refused.iter().find(|(refused, _)| *refused) {
        Some((_, why)) => Err(format!("--reconnect {why}")),
        None => Ok(()),
    }
}

/// Whether a run that ended with `code` lost its connection. One that never had a connection
/// (255: a wrong host or password) is worth trying again only after another run had one.
fn lost(code: i32, connected: bool) -> bool {
    match code {
        // rsync's codes for the socket, the protocol stream, a timeout and connecting.
        10 | 12 | 30 | 35 => true,
        255 => connected,
        _ => false,
    }
}

fn wait_before(attempt: u32) -> Duration {
    Duration::from_secs(1 << attempt.min(6)).min(LONGEST_WAIT)
}

/// What each run gets before the user's own options, which come later and win.
fn defaults(cli: &Cli) -> Vec<OsString> {
    let options = &cli.options;
    let mut args = Vec::new();
    // Each of these already says what becomes of a file that is cut off.
    if !options.partial && options.partial_dir.is_none() && !options.inplace && options.append == 0 && !options.delay_updates {
        args.push(PARTIAL_DIR.into());
    }
    if let Some(run) = &options.trash_request {
        // All of them are one run, with one folder in the trash.
        args.push(format!("--trash-run={}", run.text()).into());
    }
    if options.timeout == 0 {
        args.push(TIMEOUT.into());
    }
    args
}

pub fn run(cli: &Cli, attempts: u32) -> io::Result<i32> {
    if let Err(text) = usage(cli) {
        eprintln!("xs: {text}");
        return Ok(1);
    }
    crate::signals::reconnecting();
    let runner = Runner::new(cli.filter_stdin.as_deref());
    let defaults = defaults(cli);
    let (mut failures, mut connected) = (0, false);
    loop {
        let started = Instant::now();
        let code = runner.start("--reconnect-child".into(), &defaults, cli.verbose);
        if !lost(code, connected) {
            return Ok(code);
        }
        connected = true;
        if started.elapsed() >= WORKED {
            failures = 0;
        }
        if failures == attempts {
            crate::progress::eprint(&format!(
                "xs: giving up after trying to reconnect {attempts} times in a row; run the same command to go on"
            ));
            return Ok(code);
        }
        failures += 1;
        let wait = wait_before(failures);
        if cli.verbose >= 0 {
            crate::progress::eprint(&format!(
                "xs: connection lost; trying again in {} s ({failures} of {attempts})",
                wait.as_secs()
            ));
        }
        std::thread::sleep(wait);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_lost_connection_is_tried_again() {
        for code in [0, 1, 2, 4, 11, 20, 23, 24, 25] {
            assert!(!lost(code, true), "{code}");
        }
        assert!(lost(12, false) && lost(30, false));
        assert!(!lost(255, false), "a wrong password is not a lost connection");
        assert!(lost(255, true));
    }

    #[test]
    fn waits_grow_to_a_minute() {
        let waits: Vec<u64> = (1..=ATTEMPTS).map(|attempt| wait_before(attempt).as_secs()).collect();
        assert_eq!(waits[..7], [2, 4, 8, 16, 32, 60, 60]);
        assert!((400..600).contains(&waits.iter().sum::<u64>()));
    }

    #[test]
    fn the_users_own_choice_for_partial_files_stands() {
        let defaults = |args: &[&str]| {
            let args = args.iter().chain(&["src", "host:dst"]).map(OsString::from).collect();
            defaults(&crate::cli::parse(args).unwrap())
        };
        assert_eq!(defaults(&["-a"]), [PARTIAL_DIR, TIMEOUT]);
        assert_eq!(defaults(&["-a", "--partial", "--timeout=5"]), [""; 0]);
        for own in ["--inplace", "--append", "--partial-dir=.p", "--delay-updates"] {
            assert_eq!(defaults(&[own]), [TIMEOUT], "{own}");
        }
    }
}
