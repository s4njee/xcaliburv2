//! `--confirm`: say what a copy would do and ask before it starts (UX-U2, UX-U23).
//!
//! The figures come from a dry run in a process of its own, as a plan's do (plan.rs). A copy
//! that would not fit is not asked about: it stops there.

use std::ffi::OsString;
use std::io::{IsTerminal, Write};

use crate::plan::{self, Failure};

/// With `--confirm` among `args`: the rest of them once the answer is yes, or the exit code.
pub fn run(args: &[OsString]) -> Option<Result<Vec<OsString>, i32>> {
    let end = args.iter().position(|arg| arg == "--").unwrap_or(args.len());
    if !args[..end].iter().any(|arg| arg == "--confirm") {
        return None;
    }
    let mut at = 0..args.len();
    let args: Vec<OsString> =
        args.iter().filter(|arg| at.next().is_some_and(|at| at >= end) || *arg != "--confirm").cloned().collect();
    Some(ask(&args).and_then(|yes| if yes { Ok(args) } else { Err((0, "nothing was copied".into())) }).map_err(
        |(code, text)| {
            crate::progress::eprint(&format!("xs: {text}"));
            code
        },
    ))
}

fn ask(args: &[OsString]) -> Result<bool, Failure> {
    let cli = plan::usable(args, "--confirm")?;
    if cli.options.dry_run {
        return Err((1, "--confirm asks about a copy; -n makes none".into()));
    }
    let mut terminal = std::io::stderr().lock();
    if !std::io::stdin().is_terminal() || !terminal.is_terminal() {
        return Err((1, "--confirm needs a terminal to ask on (--plan=FILE saves what a copy would do)".into()));
    }
    let _ = writeln!(terminal, "xs: working out what this would do …");
    drop(terminal);
    crate::signals::reconnecting();
    let more = [crate::defaults::OFF, "--dry-run", "--no-fallback", "--no-progress"].map(OsString::from);
    let (code, text) = plan::capture(&plan::command(args, &cli, &more))?;
    if !matches!(code, 0 | 24) {
        return Err((code, "the dry run did not finish, so nothing was copied".into()));
    }
    let lines = |start: &str| text.lines().rev().find(|line| line.starts_with(start));
    let Some(would) = lines("would transfer ") else {
        return Err((12, "the dry run did not say what it would do, so nothing was copied".into()));
    };
    let room = lines(crate::progress::ROOM);
    let mut terminal = std::io::stderr().lock();
    let _ = writeln!(terminal, "This {would}.");
    if let Some(room) = room {
        let _ = writeln!(terminal, "{room}.");
    }
    if room.is_some_and(|room| room.ends_with(crate::progress::TOO_LITTLE)) {
        return Err((11, "it would not fit, so nothing was copied".into()));
    }
    let _ = write!(terminal, "Go on? [y/N] ");
    let _ = terminal.flush();
    let mut answer = String::new();
    std::io::stdin().read_line(&mut answer).map_err(|error| (11, crate::errors::describe(&error)))?;
    crate::signals::copying();
    Ok(matches!(answer.trim().to_ascii_lowercase().as_str(), "y" | "yes"))
}
