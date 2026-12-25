//! Install a per-user sign-in service. Installation never starts a server in this login.

use crate::{cli::AgentAction, config::Paths};
use anyhow::Result;

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
pub fn run(_paths: &Paths, _action: AgentAction) -> Result<()> {
    anyhow::bail!("start at sign-in is unavailable on this platform")
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
pub fn run(paths: &Paths, action: AgentAction) -> Result<()> {
    use anyhow::{Context, ensure};
    let home = directories::BaseDirs::new().context("cannot find this user's home directory")?;
    let path = agent_path(&home);
    let existing = match std::fs::read_to_string(&path) {
        Ok(text) => {
            ensure!(
                text.contains(MARKER),
                "another service already uses {}",
                path.display()
            );
            Some(text)
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => return Err(error).with_context(|| format!("read {}", path.display())),
    };
    let installed = match action {
        AgentAction::Status { .. } => existing.is_some() && enabled()?,
        AgentAction::Install => {
            let executable = std::env::current_exe()?;
            let root = std::path::absolute(&paths.root)?;
            let content = service(&executable, &root)?;
            if existing.as_ref() != Some(&content) {
                std::fs::create_dir_all(path.parent().context("agent path has no parent")?)?;
                crate::config::write_private(&path, content.as_bytes())?;
            }
            if let Err(error) = enable(true) {
                if existing.is_none() {
                    let _ = std::fs::remove_file(&path);
                } else if let Some(previous) = existing {
                    let _ = crate::config::write_private(&path, previous.as_bytes());
                }
                return Err(error);
            }
            true
        }
        AgentAction::Uninstall => {
            if existing.is_some() {
                enable(false)?;
                std::fs::remove_file(&path)?;
            }
            false
        }
    };
    if matches!(action, AgentAction::Status { json: true }) {
        println!("{}", serde_json::json!({ "installed": installed }));
    } else {
        println!(
            "{}",
            if installed {
                "Starts at sign-in."
            } else {
                "Does not start at sign-in."
            }
        );
    }
    Ok(())
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
const MARKER: &str = "Managed by xv server agent";

#[cfg(target_os = "linux")]
const UNIT: &str = "xv-server.service";

#[cfg(target_os = "linux")]
fn agent_path(base: &directories::BaseDirs) -> std::path::PathBuf {
    base.config_dir().join("systemd/user").join(UNIT)
}

#[cfg(target_os = "macos")]
fn agent_path(base: &directories::BaseDirs) -> std::path::PathBuf {
    base.home_dir()
        .join("Library/LaunchAgents/dev.xcalibur.xv.server.plist")
}

#[cfg(target_os = "linux")]
fn enabled() -> Result<bool> {
    let output = std::process::Command::new("systemctl")
        .args(["--user", "is-enabled", UNIT])
        .output()?;
    Ok(output.status.success() && String::from_utf8_lossy(&output.stdout).trim() == "enabled")
}

#[cfg(target_os = "linux")]
fn enable(value: bool) -> Result<()> {
    let action = if value { "enable" } else { "disable" };
    let output = std::process::Command::new("systemctl")
        .args(["--user", "--no-reload", action, UNIT])
        .output()?;
    anyhow::ensure!(
        output.status.success(),
        "systemctl {action}: {}",
        String::from_utf8_lossy(&output.stderr).trim()
    );
    Ok(())
}

#[cfg(target_os = "macos")]
fn enabled() -> Result<bool> {
    Ok(true) // launchd loads a user's RunAtLoad agents at sign-in.
}

#[cfg(target_os = "macos")]
fn enable(_value: bool) -> Result<()> {
    Ok(())
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn argument(path: &std::path::Path) -> Result<&str> {
    let text = path
        .to_str()
        .ok_or_else(|| anyhow::anyhow!("agent paths must be UTF-8"))?;
    anyhow::ensure!(
        !text.chars().any(char::is_control),
        "invalid character in agent path"
    );
    Ok(text)
}

#[cfg(target_os = "linux")]
fn service(executable: &std::path::Path, root: &std::path::Path) -> Result<String> {
    fn quote(path: &std::path::Path) -> Result<String> {
        let value = argument(path)?
            .replace('\\', "\\\\")
            .replace('"', "\\\"")
            .replace('%', "%%")
            .replace('$', "$$");
        Ok(format!("\"{value}\""))
    }
    Ok(format!(
        "# {MARKER}\n[Unit]\nDescription=xv desktop sharing\nPartOf=graphical-session.target\n\n[Service]\nExecStart={} --config-dir {} server\n\n[Install]\nWantedBy=graphical-session.target\n",
        quote(executable)?,
        quote(root)?
    ))
}

#[cfg(target_os = "macos")]
fn service(executable: &std::path::Path, root: &std::path::Path) -> Result<String> {
    fn xml(path: &std::path::Path) -> Result<String> {
        Ok(argument(path)?
            .replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;"))
    }
    Ok(format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!-- {MARKER} -->
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>Label</key><string>dev.xcalibur.xv.server</string>
<key>ProgramArguments</key><array>
<string>{}</string><string>--config-dir</string><string>{}</string><string>server</string>
</array>
<key>RunAtLoad</key><true/>
<key>LimitLoadToSessionType</key><string>Aqua</string>
</dict></plist>
"#,
        xml(executable)?,
        xml(root)?
    ))
}

#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn sign_in_job_uses_explicit_paths_and_stays_in_the_user_session() {
        let file = service(Path::new("/opt/xv build/xv"), Path::new("/tmp/xv & test")).unwrap();
        assert!(file.contains(MARKER));
        assert!(file.contains("xv build/xv"));
        assert!(file.contains("--config-dir"));
        assert!(service(Path::new("/opt/xv\nsecond"), Path::new("/tmp/xv")).is_err());
        #[cfg(target_os = "macos")]
        assert!(file.contains("<string>/tmp/xv &amp; test</string>"));
        #[cfg(target_os = "linux")]
        assert!(file.contains("WantedBy=graphical-session.target"));
    }
}
