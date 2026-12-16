//! Install the coordinator's systemd user units. Agents remain separate from the client socket.

use std::os::unix::net::UnixStream;
use std::path::Path;
use std::process::Command;

use anyhow::{Context, Result, ensure};
use x_term::exit;

use crate::cli::Env;

#[derive(Debug, clap::Subcommand)]
pub(crate) enum ServiceCommand {
    /// Install and enable socket activation for this user's fleet coordinator.
    Install,
}

pub(crate) fn install(env: &Env) -> Result<i32> {
    let address = std::path::absolute(env.socket())?;
    ensure!(
        UnixStream::connect(&address).is_err(),
        "stop the coordinator already listening on {} before installing its socket unit",
        address.display()
    );
    let executable = std::env::current_exe()?;
    let config = std::path::absolute(&env.config_path)?;
    let database = std::path::absolute(env.database()?)?;
    let (socket, service) = units(&executable, &config, &database, &address)?;
    let user_dir = x_config::Dirs::new()
        .context("cannot find the user configuration folder")?
        .config_home
        .join("systemd/user");
    std::fs::create_dir_all(&user_dir)?;
    for (name, text) in [("xdis2.socket", socket), ("xdis2.service", service)] {
        xdis_pipeline::files::write_atomic(&user_dir.join(name), text.as_bytes())?;
    }
    systemctl(&["daemon-reload"])?;
    systemctl(&["enable", "--now", "xdis2.socket"])?;
    println!("Enabled xdis2.socket at {}", address.display());
    Ok(exit::OK)
}

fn systemctl(args: &[&str]) -> Result<()> {
    let status = Command::new("systemctl")
        .arg("--user")
        .args(args)
        .status()
        .context("start systemctl --user")?;
    ensure!(
        status.success(),
        "systemctl --user {} exited with {status}",
        args.join(" ")
    );
    Ok(())
}

fn unit_path(path: &Path) -> Result<&str> {
    let text = path.to_str().context("systemd unit paths must be UTF-8")?;
    ensure!(
        !text.chars().any(char::is_control),
        "systemd unit paths cannot contain control characters"
    );
    Ok(text)
}

fn command_arg(path: &Path) -> Result<String> {
    let path = unit_path(path)?
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('%', "%%")
        .replace('$', "$$");
    Ok(format!("\"{path}\""))
}

fn units(exe: &Path, config: &Path, db: &Path, address: &Path) -> Result<(String, String)> {
    let listen = unit_path(address)?.replace('%', "%%");
    ensure!(
        listen.trim() == listen,
        "the socket path cannot have leading or trailing spaces"
    );
    let socket = format!(
        "[Unit]\nDescription=xdis2 coordinator socket\n\n[Socket]\nListenStream={listen}\nDirectoryMode=0700\nSocketMode=0600\nRemoveOnStop=yes\n\n[Install]\nWantedBy=sockets.target\n"
    );
    let command = format!(
        "{} --config {} --db {} --socket {} daemon",
        command_arg(exe)?,
        command_arg(config)?,
        command_arg(db)?,
        command_arg(address)?
    );
    let service = format!(
        "[Unit]\nDescription=xdis2 fleet coordinator\nRequires=xdis2.socket\nAfter=xdis2.socket\n\n[Service]\nExecStart={command}\nKillMode=process\nTimeoutStopSec=10s\n"
    );
    Ok((socket, service))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn service_and_socket_use_the_same_private_address() {
        let (socket, service) = units(
            Path::new("/opt/has spaces/xdis2"),
            Path::new("/srv/xdis%.toml"),
            Path::new("/srv/fleet.db"),
            Path::new("/run/user/123/xcalibur/xdis2.sock"),
        )
        .unwrap();
        assert!(socket.contains(
            "ListenStream=/run/user/123/xcalibur/xdis2.sock\nDirectoryMode=0700\nSocketMode=0600"
        ));
        assert!(service.contains(r#"ExecStart="/opt/has spaces/xdis2" --config "/srv/xdis%%.toml" --db "/srv/fleet.db" --socket "/run/user/123/xcalibur/xdis2.sock" daemon"#));
    }
}
