//! What a run does once the copy is over: `--snapshot-dest` (FEAT-F4), `--then` (UX-U39) and
//! `--notify` (UX-U27).

use std::ffi::{OsStr, OsString};
use std::os::unix::ffi::OsStrExt;
use std::process::{Command, ExitStatus, Stdio};
use std::sync::atomic::Ordering::Relaxed;

use crate::cli::{self, Cli};

/// Whether any option asks for something that rsync, and xs's commands, do not do.
pub fn asked(cli: &Cli) -> bool {
    cli.then.is_some() || cli.snapshot_dest.is_some() || cli.notify.is_some() || cli.remote_sudo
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
    if cli.snapshot_dest.is_some() && cli.watch {
        return Err("--snapshot-dest cannot be used with --watch, which would take one after every change".into());
    }
    let option = if cli.snapshot_dest.is_some() { "--snapshot-dest" } else { "--then" };
    if cli.then.is_some() || cli.snapshot_dest.is_some() {
        if cli.options.list_only || cli.paths.len() < 2 {
            return Err(format!("{option} needs a copy to come after"));
        }
        if specs.last().is_some_and(|spec| spec.xsh || spec.iroh) || cli.paths.last().is_some_and(|path| cli::object_url(path)) {
            return Err(format!("{option} needs a destination on this computer or over ssh (HOST:PATH)"));
        }
    }
    Ok(())
}

fn changed() -> bool {
    let stats = crate::progress::stats();
    let counts = [
        &stats.done_files,
        &stats.acked_files,
        &stats.deleted,
        &stats.created_files,
        &stats.created_dirs,
        &stats.created_links,
        &stats.created_specials,
    ];
    counts.iter().any(|count| count.load(Relaxed) > 0)
}

/// Takes the snapshot, in the shell of the computer that has the destination: its path, the
/// name, and what runs zfs as root, if anything. `zfs list` finds the dataset that a path is on,
/// and fails for any other kind of filesystem.
const SNAPSHOT: &str = r#"PATH="$PATH:/usr/sbin:/sbin:/usr/local/sbin"; zfs="${XS_RS_ZFS:-zfs}"
case "$1" in /*) at="$1" ;; *) at="./$1" ;; esac
command -v "$zfs" >/dev/null || { echo "xs: --snapshot-dest needs ZFS, and there is no zfs command here" >&2; exit 1; }
set="$("$zfs" list -H -o name "$at")" && [ -n "$set" ] || exit 1
snapshot="$set@$2-$(date -u +%Y-%m-%d-%H%M%S)"
$3 "$zfs" snapshot "$snapshot" && echo "Snapshot $snapshot" && exit 0
echo "xs: if this user may not take snapshots, an administrator can allow it: zfs allow $(id -un) snapshot,mount $set" >&2
exit 1"#;

/// A snapshot of the dataset that the destination is on. The datasets below it are not in it.
fn snapshot(cli: &Cli, name: &OsStr) -> i32 {
    let dest = cli.paths.last().expect("checked by usage");
    if cli.options.dry_run {
        crate::output::info(&format!("Would take a snapshot of the ZFS dataset of {}", dest.to_string_lossy()));
        return 0;
    }
    let spec = cli::parse_remote(dest);
    let path = if spec.remote { spec.path.strip_prefix(b"~/").unwrap_or(&spec.path) } else { dest.as_bytes() };
    let mut command = b"exec sh -c".to_vec();
    let sudo: &[u8] = if cli.remote_sudo && spec.remote { b"sudo -n --" } else { b"" };
    for word in [SNAPSHOT.as_bytes(), b"xs", path, name.as_bytes(), sudo] {
        command.push(b' ');
        command.extend(crate::remote::shell_quote(word));
    }
    let why = match run(cli, OsStr::from_bytes(&command)) {
        Ok(status) if status.success() => return 0,
        Ok(status) => status.to_string(),
        Err(error) => error.to_string(),
    };
    eprintln!("xs: the copy is done, but --snapshot-dest failed: {why}");
    11
}

/// After a run without errors: the snapshot, then the command, on the computer that has the
/// destination. The exit code.
pub fn then(cli: &Cli) -> i32 {
    // A run that starts others leaves it to them.
    if cli.reconnect.is_some() && !cli.reconnect_child || cli.watch && !cli.watch_child {
        return 0;
    }
    if let Some(name) = &cli.snapshot_dest {
        let code = snapshot(cli, name);
        if code != 0 {
            return code;
        }
    }
    let Some((command, if_changed)) = &cli.then else { return 0 };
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
    let status = tool(command, &summary)
        .env("XS_EXIT", code.to_string())
        .env("XS_SUMMARY", &summary)
        .env("XS_DEST", &dest)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .status();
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
        (
            "/usr/bin/osascript",
            &["-e", "on run argv", "-e", "display notification (item 1 of argv) with title \"xs\"", "-e", "end run"],
        )
    } else {
        ("notify-send", &["--app-name=xs", "xs"])
    };
    let mut tool = Command::new(program);
    tool.args(args);
    if command.is_empty() {
        tool.arg(summary)
    } else {
        tool.arg(command)
    };
    tool
}
