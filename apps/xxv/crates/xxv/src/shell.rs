//! Open an interactive shell using a name explicitly configured in the suite's hosts file.

use std::io;

#[cfg(unix)]
use std::process::Command;

pub(crate) fn configured() -> Vec<String> {
    #[cfg(unix)]
    if let Ok(Some(hosts)) = x_hosts::Hosts::load() {
        return hosts
            .iter()
            .filter(|host| host.ssh.is_some() || host.transport == x_hosts::Transport::Xsh)
            .map(|host| host.name.clone())
            .collect();
    }
    Vec::new()
}

#[cfg(unix)]
pub(crate) fn run(name: &str) -> io::Result<bool> {
    let hosts = x_hosts::Hosts::load().map_err(io::Error::other)?;
    let host = hosts
        .as_ref()
        .and_then(|hosts| hosts.get(name))
        .ok_or_else(|| io::Error::other("This machine has no entry in hosts.toml"))?;
    let mut command = if host.transport == x_hosts::Transport::Xsh {
        let mut command = Command::new("xsh");
        command.args(["--", &host.name]);
        command
    } else {
        let destination = host
            .ssh
            .as_deref()
            .ok_or_else(|| io::Error::other("This machine has no SSH destination in hosts.toml"))?;
        let mut command = Command::new(x_hosts::ssh::program());
        for (key, value) in &host.ssh_options {
            command.arg("-o").arg(format!("{key}={value}"));
        }
        command.args(["--", destination]);
        command
    };
    Ok(command.status()?.success())
}

#[cfg(not(unix))]
pub(crate) fn run(_: &str) -> io::Result<bool> {
    Err(io::Error::other(
        "Opening a shell is unavailable on this platform",
    ))
}

#[cfg(target_os = "macos")]
pub(crate) fn open(name: &str) -> io::Result<()> {
    use x_hosts::ssh::sh_quote;
    let executable = std::env::current_exe()?;
    let path = executable
        .to_str()
        .ok_or_else(|| io::Error::other("The xxv path is not UTF-8"))?;
    let line = format!("{} shell -- {}", sh_quote(path), sh_quote(name));
    let status = Command::new("/usr/bin/osascript")
        .args([
            "-e",
            "on run argv",
            "-e",
            "tell application \"Terminal\"",
            "-e",
            "do script (item 1 of argv)",
            "-e",
            "activate",
            "-e",
            "end tell",
            "-e",
            "end run",
            "--",
        ])
        .arg(line)
        .status()?;
    if status.success() {
        Ok(())
    } else {
        Err(io::Error::other("Could not open Terminal"))
    }
}

#[cfg(target_os = "linux")]
pub(crate) fn open(name: &str) -> io::Result<()> {
    let argv = xx_desktop::launch::terminal_command(None);
    let (program, args) = argv
        .split_first()
        .ok_or_else(|| io::Error::other("No terminal is configured"))?;
    let mut command = Command::new(program);
    command.args(args);
    match std::path::Path::new(program)
        .file_name()
        .and_then(std::ffi::OsStr::to_str)
    {
        Some("wezterm") if args.first().is_some_and(|arg| arg == "start") => {
            command.arg("--");
        }
        Some("wezterm") => {
            command.args(["start", "--"]);
        }
        Some("gnome-terminal") => {
            command.arg("--");
        }
        _ => {
            command.arg("-e");
        }
    }
    command
        .arg(std::env::current_exe()?)
        .args(["shell", "--", name]);
    xx_desktop::launch::spawn_detached(command)
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
pub(crate) fn open(_: &str) -> io::Result<()> {
    Err(io::Error::other(
        "Opening a shell is unavailable on this platform",
    ))
}
