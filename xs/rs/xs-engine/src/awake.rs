//! Keep this computer awake during a long copy (UX-U28).

use std::process::{Command, Stdio};
use std::time::Duration;

use crate::cli::{self, Cli};

/// A shorter copy ends before any computer sleeps, and starts no helper.
const LONG: Duration = Duration::from_secs(60);

/// The system's own tool, which holds its lock for as long as this process lives.
fn helper(pid: u32) -> Command {
    let pid = pid.to_string();
    if cfg!(target_os = "macos") {
        let mut command = Command::new("/usr/bin/caffeinate");
        command.args(["-i", "-w", &pid]);
        return command;
    }
    let mut command = Command::new("systemd-inhibit");
    command.args(["--what=idle:sleep", "--who=xs", "--why=Copying files", "--mode=block", "tail", "-f", "/dev/null"]);
    command.arg(format!("--pid={pid}"));
    command
}

/// From a minute into this run until it ends. A `--watch` run waits most of the time, so only
/// its copies count, each a run of its own.
pub fn keep(cli: &Cli) {
    if cli.allow_sleep
        || cli.watch && !cli.watch_child
        || cli.reconnect_child
        || cli.options.dry_run
        || cli.options.list_only
        || cli::as_rsync()
    {
        return;
    }
    let wait = || {
        std::thread::sleep(LONG);
        // Without the tool, or its service, the computer sleeps as it would have.
        let started = helper(std::process::id()).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn();
        if let Ok(mut helper) = started {
            let _ = helper.wait();
        }
    };
    let _ = std::thread::Builder::new().name("awake".into()).stack_size(64 << 10).spawn(wait);
}
