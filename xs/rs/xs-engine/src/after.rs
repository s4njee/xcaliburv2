//! What a run does once the copy is over: `--then` (UX-U39) and `--notify` (UX-U27).

use std::ffi::{OsStr, OsString};
use std::process::{Command, ExitStatus, Stdio};
use std::sync::atomic::Ordering::Relaxed;

use crate::cli::{self, Cli};

/// Whether any option asks for something that rsync, and xs's commands, do not do.
pub fn asked(cli: &Cli) -> bool {
    cli.then.is_some() || cli.notify.is_some() || cli.remote_sudo
}

/// Why these options cannot go with the rest of the command line.
pub fn usage(cli: &Cli) -> Result<(), String> {
    if cli.server || !asked(cli) {
        return Ok(());
    }
    if cli.notify.is_some() && cli.watch {
        return Err("--notify cannot be used with --watch, which does not end".into());
    }
    let specs: Vec<_> = cli.paths.iter().map(|path| cli::parse_remote(path)).collect();
    if cli.remote_sudo && !specs.iter().any(|spec| spec.remote && !spec.xsh && !spec.iroh) {
        return Err("--remote-sudo needs a source or destination over ssh (HOST:PATH)".into());
    }
    if cli.then.is_some() {
        if cli.options.list_only || cli.paths.len() < 2 {
            return Err("--then needs a copy to come after".into());
        }
        if specs.last().is_some_and(|spec| spec.xsh || spec.iroh) || cli.paths.last().is_some_and(|path| cli::object_url(path)) {
            return Err("--then needs a destination on this computer or over ssh (HOST:PATH)".into());
        }
    }
    Ok(())
}

fn changed() -> bool {
    let stats = crate::progress::stats();
    let counts = [
        &stats.done_files, &stats.acked_files, &stats.deleted, &stats.created_files, &stats.created_dirs, &stats.created_links,
        &stats.created_specials,
    ];
    counts.iter().any(|count| count.load(Relaxed) > 0)
}

/// After a run without errors: the command, on the computer that has the destination. The exit
/// code.
pub fn then(cli: &Cli) -> i32 {
    let Some((command, if_changed)) = &cli.then else { return 0 };
    // A run that starts others leaves it to them.
    if cli.reconnect.is_some() && !cli.reconnect_child || cli.watch && !cli.watch_child {
        return 0;
    }
    if *if_changed && !changed() {
        return 0;
    }
    let shown = command.to_string_lossy();
    if cli.options.dry_run {
        crate::output::info(&format!("Would run: {shown}"));
        return 0;
    }
    match run(cli, command) {
        Ok(status) if status.success() => 0,
        Ok(status) => {
            eprintln!("xs: the copy is done, but --then failed ({status}): {shown}");
            11
        }
        Err(error) => {
            eprintln!("xs: the copy is done, but --then could not run: {error}");
            11
        }
    }
}

fn run(cli: &Cli, command: &OsStr) -> std::io::Result<ExitStatus> {
    let dest = cli::parse_remote(cli.paths.last().expect("checked by usage"));
    let mut shell = if dest.remote {
        let mut shell = crate::remote::shell_command(cli, &dest.host)?;
        shell.arg(command);
        shell
    } else {
        let mut shell = Command::new("/bin/sh");
        shell.arg("-c").arg(command);
        shell
    };
    shell.stdin(Stdio::null()).status()
}

/// Say that the run has ended, however it did.
pub fn notify(cli: &Cli, code: i32) {
    let Some(command) = &cli.notify else { return };
    if cli.reconnect_child || cli.options.dry_run || cli.options.list_only {
        return;
    }
    let dest = cli.paths.last().map(|path| path.to_string_lossy().into_owned()).unwrap_or_default();
    let summary = summary(code, &dest);
    let status = tool(command, &summary).env("XS_EXIT", code.to_string()).env("XS_SUMMARY", &summary).env("XS_DEST", &dest)
        .stdin(Stdio::null()).stdout(Stdio::null()).status();
    let why = match status {
        Ok(status) if status.success() => return,
        Ok(status) => status.to_string(),
        Err(error) => crate::errors::describe(&error),
    };
    eprintln!("xs: --notify failed: {why}");
}

fn summary(code: i32, dest: &str) -> String {
    let stats = crate::progress::stats();
    let count = |of: &std::sync::atomic::AtomicU64| of.load(Relaxed);
    let files = count(&stats.done_files).max(count(&stats.acked_files));
    let files = format!("{} {}", crate::output::fmt_num(files), if files == 1 { "file" } else { "files" });
    match code {
        0 => format!("Copied {files} to {dest}"),
        _ => format!("The copy to {dest} ended with errors (exit {code}) after {files}"),
    }
}

/// The program that says it: the user's, or the desktop's.
fn tool(command: &OsString, summary: &str) -> Command {
    let (program, args): (&str, &[&str]) = if !command.is_empty() {
        ("/bin/sh", &["-c"])
    } else if cfg!(target_os = "macos") {
        // The text is an argument, never part of the script.
        ("/usr/bin/osascript", &["-e", "on run argv", "-e", "display notification (item 1 of argv) with title \"xs\"", "-e", "end run"])
    } else {
        ("notify-send", &["--app-name=xs", "xs"])
    };
    let mut tool = Command::new(program);
    tool.args(args);
    if command.is_empty() { tool.arg(summary) } else { tool.arg(command) };
    tool
}
