use std::process::{Command, Stdio};
use std::time::Duration;

use anyhow::{Context, Result, ensure};

use crate::cli::Notify;
use crate::clock::Clock;
use crate::process::{self, Outcome, Running, Signals};

pub fn command(target: &Notify, title: &str, body: &str, url: Option<&str>) -> Command {
    match target {
        Notify::Desktop => desktop(title, body),
        Notify::Topic(topic) => {
            let base = url.unwrap_or("https://ntfy.sh");
            let mut cmd = Command::new("curl");
            cmd.args([
                "--disable",
                "--proto",
                "=http,https",
                "--fail",
                "--silent",
                "--show-error",
                "--max-time",
                "5",
                "--header",
                &format!("Title: {title}"),
                "--data-binary",
                body,
                "--",
                &format!("{}/{topic}", base.trim_end_matches('/')),
            ]);
            cmd
        }
    }
}

#[cfg(target_os = "linux")]
fn desktop(title: &str, body: &str) -> Command {
    let mut cmd = Command::new("notify-send");
    cmd.args(["--app-name=xt", "--", title, body]);
    cmd
}

#[cfg(target_os = "macos")]
fn desktop(title: &str, body: &str) -> Command {
    let mut cmd = Command::new("osascript");
    cmd.args([
        "-e",
        "on run argv",
        "-e",
        "display notification (item 2 of argv) with title (item 1 of argv)",
        "-e",
        "end run",
        "--",
        title,
        body,
    ]);
    cmd
}

pub fn result(outcome: &Outcome) -> String {
    format!(
        "Exit status {} after {}",
        outcome.code,
        x_time::format_short(outcome.duration)
    )
}

pub fn start(target: &Notify, title: &str, body: &str, url: Option<&str>) -> Result<Running> {
    let mut cmd = command(target, title, body, url);
    cmd.stdout(Stdio::null()).stderr(Stdio::null());
    Running::spawn(
        cmd,
        Clock::Awake,
        Some(Duration::from_secs(6)),
        false,
        false,
    )
    .context("start notification")
}

pub fn send(
    target: &Notify,
    title: &str,
    body: &str,
    signals: &Signals,
    url: Option<&str>,
) -> Result<()> {
    let job = start(target, title, body, url)?;
    let outcome = process::wait(job, Clock::Awake, Duration::from_millis(100), signals)?;
    ensure!(
        outcome.code == 0,
        "notification exited with status {}",
        outcome.code
    );
    Ok(())
}
