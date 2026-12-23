//! Paste from another computer (LAB-12): say what is copied here (`xxplorer --copied`), and ask
//! another computer the same over ssh. The files then come over SFTP, as any copy off a server.

use std::process::{Command, Stdio};

use anyhow::{Context, bail};
use xx_core::copied::{self, Copied};

/// What this computer's clipboard holds. Nothing copied is an empty list, not an error.
pub fn here() -> anyhow::Result<Copied> {
    #[cfg(target_os = "linux")]
    find_wayland();
    let machine = machine_name();
    match crate::clipboard::read() {
        Ok(files) => Ok(Copied {
            machine,
            cut: files.cut,
            paths: files.paths,
        }),
        Err(error) if nothing_copied(&format!("{error:#}")) => Ok(Copied {
            machine,
            cut: false,
            paths: Vec::new(),
        }),
        Err(error) => Err(error),
    }
}

/// The clipboard holds no files ("contains no file list", "no files", an empty selection).
fn nothing_copied(error: &str) -> bool {
    let error = error.to_ascii_lowercase();
    ["no file", "empty", "nothing"]
        .iter()
        .any(|words| error.contains(words))
}

/// Over ssh there is no `WAYLAND_DISPLAY`: the session's socket is in the runtime folder.
#[cfg(target_os = "linux")]
fn find_wayland() {
    if std::env::var_os("WAYLAND_DISPLAY").is_some() {
        return;
    }
    let runtime = std::env::var_os("XDG_RUNTIME_DIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| format!("/run/user/{}", rustix::process::getuid().as_raw()).into());
    let Ok(entries) = std::fs::read_dir(&runtime) else {
        return;
    };
    let mut sockets: Vec<_> = entries
        .filter_map(|e| e.ok()?.file_name().into_string().ok())
        .filter(|name| name.starts_with("wayland-") && !name.ends_with(".lock"))
        .collect();
    sockets.sort();
    if let Some(socket) = sockets.first() {
        // SAFETY: called at the start of `xxplorer --copied`, before any other thread exists.
        unsafe {
            std::env::set_var("XDG_RUNTIME_DIR", &runtime);
            std::env::set_var("WAYLAND_DISPLAY", socket);
        }
    }
}

fn machine_name() -> String {
    #[cfg(target_os = "linux")]
    let name = std::fs::read_to_string("/proc/sys/kernel/hostname").unwrap_or_default();
    #[cfg(target_os = "macos")]
    let name = {
        let mut buffer = [0u8; 256];
        // SAFETY: the buffer is as long as the length passed.
        let ok = unsafe { libc::gethostname(buffer.as_mut_ptr().cast(), buffer.len()) } == 0;
        let end = buffer.iter().position(|&b| b == 0).unwrap_or(0);
        if ok {
            String::from_utf8_lossy(&buffer[..end]).into_owned()
        } else {
            String::new()
        }
    };
    let name = name.trim();
    name.strip_suffix(".local").unwrap_or(name).to_owned()
}

/// Ask `machine` what its xxplorer has copied: a name from `hosts.toml` or the ssh config, run
/// with the user's own ssh, which never asks anything here.
pub fn ask(machine: &str) -> anyhow::Result<Copied> {
    let destination = destination(machine);
    let output = Command::new(x_hosts::ssh::program())
        .args(["-o", "BatchMode=yes", "-o", "ConnectTimeout=10", "--"])
        .arg(&destination)
        .arg(copied::script())
        .stdin(Stdio::null())
        .output()
        .context("ssh can't be run")?;
    let said = String::from_utf8_lossy(&output.stderr);
    let said = said
        .lines()
        .rev()
        .find(|l| !l.trim().is_empty())
        .unwrap_or("");
    match output.status.code() {
        Some(0) => Copied::from_json(&output.stdout).map_err(anyhow::Error::msg),
        Some(127) => bail!("{machine} has no xxplorer that can say what is copied there"),
        Some(255) => bail!("Can't reach {machine} over ssh: {said}"),
        _ => bail!("{machine} couldn't say what is copied: {said}"),
    }
}

/// The ssh destination of `machine`: `hosts.toml`'s for one of its names, else the name.
pub fn destination(machine: &str) -> String {
    let hosts = x_hosts::Hosts::load().ok().flatten();
    (hosts.as_ref())
        .and_then(|hosts| hosts.get(machine))
        .and_then(|host| host.ssh.clone())
        .unwrap_or_else(|| machine.to_owned())
}

/// The computers to offer: `hosts.toml`'s and the ssh config's.
pub fn machines() -> Vec<String> {
    let hosts: Vec<(String, bool)> = x_hosts::Hosts::load()
        .ok()
        .flatten()
        .map(|hosts| {
            (hosts.iter())
                .map(|h| (h.name.clone(), h.is_local()))
                .collect()
        })
        .unwrap_or_default();
    let home = std::env::var_os("HOME").unwrap_or_default();
    let config = std::fs::read_to_string(std::path::Path::new(&home).join(".ssh/config"))
        .unwrap_or_default();
    copied::machines(&hosts, &config)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_empty_clipboard_is_nothing_copied() {
        assert!(nothing_copied("Clipboard contains no file list"));
        assert!(nothing_copied("Clipboard contains no files"));
        assert!(nothing_copied("The clipboard is empty"));
        assert!(!nothing_copied(
            "Couldn't connect to the Wayland compositor"
        ));
    }
}
