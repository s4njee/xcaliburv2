//! `xq service install`: systemd user units, or on macOS a launchd agent, so the daemon starts
//! when a client first connects (socket activation) and again after a reboot.

use std::path::PathBuf;
use std::process::Command;

use crate::paths::Paths;
use crate::{Out, Outcome, ServiceAction};
use x_term::exit;

fn unit_dir() -> Result<PathBuf, (String, i32)> {
    let dirs = x_config::Dirs::new().ok_or(("no home folder".to_string(), exit::CONFIG))?;
    Ok(dirs.config_home.join("systemd/user"))
}

pub fn socket_unit() -> String {
    "[Unit]\n\
     Description=xq job queue (socket)\n\
     \n\
     [Socket]\n\
     ListenStream=%t/xcalibur/xq.sock\n\
     SocketMode=0600\n\
     DirectoryMode=0700\n\
     \n\
     [Install]\n\
     WantedBy=sockets.target\n"
        .into()
}

pub fn service_unit(exe: &str) -> String {
    format!(
        "[Unit]\n\
         Description=xq job queue\n\
         Documentation=man:xq(1)\n\
         Requires=xq.socket\n\
         After=xq.socket\n\
         \n\
         [Service]\n\
         ExecStart={exe} daemon\n\
         Environment=XCALIBUR_TOOL=xq\n\
         # Jobs end with the daemon; the next start reports them interrupted (or queues them again).\n\
         KillMode=control-group\n\
         # Each job gets a cgroup of its own below this unit, for its limits and its accounting.\n\
         Delegate=yes\n\
         Restart=on-failure\n\
         \n\
         # Enabled while there are services, so that they start again after a reboot.\n\
         [Install]\n\
         WantedBy=default.target\n"
    )
}

fn systemctl(args: &[&str]) -> Result<(), (String, i32)> {
    let status = Command::new("systemctl")
        .arg("--user")
        .args(args)
        .status()
        .map_err(|e| (format!("systemctl: {e}"), exit::UNAVAILABLE))?;
    if status.success() {
        Ok(())
    } else {
        Err((
            format!("systemctl --user {} failed", args.join(" ")),
            exit::UNAVAILABLE,
        ))
    }
}

pub(crate) fn run(paths: &Paths, action: ServiceAction, out: &Out) -> Outcome {
    if cfg!(target_os = "macos") {
        launchd(paths, action, out)
    } else {
        systemd(paths, action, out)
    }
}

/// Without a login, the user's systemd (and so services) runs only for users who "linger". That is
/// a setting of the system: it is changed only when asked.
fn linger(out: &Out) {
    let user = std::env::var("USER").unwrap_or_default();
    if std::path::Path::new("/var/lib/systemd/linger")
        .join(&user)
        .exists()
    {
        return;
    }
    let command = format!("loginctl enable-linger {user}");
    if crate::apps::confirm(&format!(
        "Start services at boot, without a login? This runs {command}."
    )) {
        let ran = Command::new("loginctl")
            .args(["enable-linger", &user])
            .status();
        if ran.is_ok_and(|status| status.success()) {
            out.say("services start at boot");
            return;
        }
        eprintln!("xq: {command} failed");
    }
    out.say(&format!(
        "services start when you log in; for at boot, without a login: {command}"
    ));
}

/// The unit or agent that `xq service install` wrote for this queue, if there is one.
pub(crate) fn installed(paths: &Paths) -> Option<PathBuf> {
    let (file, socket) = if cfg!(target_os = "macos") {
        let home = PathBuf::from(std::env::var_os("HOME")?);
        let file = home.join(format!("Library/LaunchAgents/{LABEL}.plist"));
        let text = std::fs::read_to_string(&file).ok()?;
        let ours = xml(paths.socket.to_str()?).ok()?;
        let has = text.contains(&format!("<key>SockPathName</key><string>{ours}</string>"));
        (file, has)
    } else {
        let runtime = PathBuf::from(std::env::var_os("XDG_RUNTIME_DIR")?);
        let has = paths.socket == runtime.join("xcalibur/xq.sock");
        (unit_dir().ok()?.join("xq.service"), has)
    };
    (socket && file.exists()).then_some(file)
}

const AT_LOGIN: [&str; 2] = [
    "<key>RunAtLoad</key><false/>",
    "<key>RunAtLoad</key><true/>",
];

/// Has the daemon started with the session, not only on first use, while `wanted` (QD-8).
pub(crate) fn at_boot(paths: &Paths, wanted: bool) -> Result<(), (String, i32)> {
    let Some(file) = installed(paths) else {
        return Ok(());
    };
    let cannot = |e: std::io::Error| (format!("{}: {e}", file.display()), exit::CANT_CREATE);
    if cfg!(target_os = "macos") {
        // launchd reads the file at the next login.
        let text = std::fs::read_to_string(&file).map_err(cannot)?;
        let new = text.replace(AT_LOGIN[!wanted as usize], AT_LOGIN[wanted as usize]);
        if new != text {
            let temporary = file.with_extension("new");
            std::fs::write(&temporary, new).map_err(cannot)?;
            std::fs::rename(&temporary, &file).map_err(cannot)?;
        }
        return Ok(());
    }
    let enabled = file.with_file_name("default.target.wants/xq.service");
    if enabled.is_symlink() == wanted {
        return Ok(());
    }
    systemctl(&[
        if wanted { "enable" } else { "disable" },
        "-q",
        "xq.service",
    ])
}

fn systemd(paths: &Paths, action: ServiceAction, out: &Out) -> Outcome {
    let dir = unit_dir()?;
    match action {
        ServiceAction::Install { dry_run } => {
            if !paths
                .socket
                .starts_with(std::env::var_os("XDG_RUNTIME_DIR").unwrap_or_default())
                || std::env::var_os("XDG_RUNTIME_DIR").is_none()
            {
                return Err((
                    "socket activation needs XDG_RUNTIME_DIR (and no XCAL_XQ_DIR)".into(),
                    exit::CONFIG,
                ));
            }
            let exe = std::env::current_exe().map_err(|e| (e.to_string(), exit::SOFTWARE))?;
            let exe = exe
                .to_str()
                .ok_or(("the binary's path is not UTF-8".to_string(), exit::CONFIG))?;
            let units = [
                ("xq.socket", socket_unit()),
                ("xq.service", service_unit(exe)),
            ];
            if dry_run {
                for (name, text) in &units {
                    println!("# {}\n{text}", dir.join(name).display());
                }
                return Ok(exit::OK);
            }
            if std::os::unix::net::UnixStream::connect(&paths.socket).is_ok() {
                return Err((
                    "a daemon is running: xq shutdown first, then install".into(),
                    exit::REFUSED,
                ));
            }
            std::fs::create_dir_all(&dir)
                .map_err(|e| (format!("{}: {e}", dir.display()), exit::CANT_CREATE))?;
            for (name, text) in &units {
                let path = dir.join(name);
                std::fs::write(&path, text)
                    .map_err(|e| (format!("{}: {e}", path.display()), exit::CANT_CREATE))?;
                out.say(&format!("wrote {}", path.display()));
            }
            systemctl(&["daemon-reload"])?;
            systemctl(&["enable", "--now", "xq.socket"])?;
            out.say(
                "xq.socket is enabled: the daemon starts when xq is first used, and after a reboot",
            );
            linger(out);
            Ok(exit::OK)
        }
        ServiceAction::Uninstall => {
            let _ = systemctl(&["disable", "--now", "xq.socket", "xq.service"]);
            for name in ["xq.socket", "xq.service"] {
                let path = dir.join(name);
                if std::fs::remove_file(&path).is_ok() {
                    out.say(&format!("removed {}", path.display()));
                }
            }
            let _ = systemctl(&["daemon-reload"]);
            Ok(exit::OK)
        }
    }
}

// ------------------------------------------------------------------------------------------ launchd

const LABEL: &str = "org.xcalibur.xq";

/// An agent starts with launchd's few variables: these say where xq's files are, so it gets the
/// ones set now.
const KEPT: &[&str] = &[
    "XCAL_XQ_DIR",
    "XCAL_XQ_CONFIG",
    "XCAL_XQ_LOG_MAX",
    "XCAL_HOSTS",
    "XCAL_SSH",
    "XDG_CONFIG_HOME",
    "XDG_STATE_HOME",
    "XDG_RUNTIME_DIR",
    "PATH",
];

fn xml(text: &str) -> Result<String, String> {
    if text.chars().any(|c| c < ' ') {
        return Err(format!("{text:?} cannot be written in a launchd agent"));
    }
    Ok(text
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;"))
}

/// The agent's property list. launchd makes the socket and starts the daemon on its first client.
pub fn agent(
    exe: &str,
    socket: &str,
    log: &str,
    env: &[(String, String)],
) -> Result<String, String> {
    let mut variables = String::from("<key>XCALIBUR_TOOL</key><string>xq</string>\n");
    for (name, value) in env {
        variables += &format!(
            "<key>{}</key><string>{}</string>\n",
            xml(name)?,
            xml(value)?
        );
    }
    let (exe, socket, log) = (xml(exe)?, xml(socket)?, xml(log)?);
    // The mode is 0600: property lists have no octal numbers.
    Ok(format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \
         \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
         <plist version=\"1.0\"><dict>\n\
         <key>Label</key><string>{LABEL}</string>\n\
         <key>ProgramArguments</key><array><string>{exe}</string><string>daemon</string></array>\n\
         <key>EnvironmentVariables</key><dict>\n{variables}</dict>\n\
         <key>Sockets</key><dict><key>Listeners</key><dict>\n\
         <key>SockPathName</key><string>{socket}</string>\n\
         <key>SockPathMode</key><integer>{}</integer>\n\
         </dict></dict>\n\
         <key>ThrottleInterval</key><integer>1</integer>\n\
         {}\n\
         <key>StandardOutPath</key><string>{log}</string>\n\
         <key>StandardErrorPath</key><string>{log}</string>\n\
         </dict></plist>\n",
        0o600, AT_LOGIN[0]
    ))
}

fn launchctl(args: &[&str]) -> Result<(), (String, i32)> {
    let out = Command::new("launchctl")
        .args(args)
        .output()
        .map_err(|e| (format!("launchctl: {e}"), exit::UNAVAILABLE))?;
    if out.status.success() {
        Ok(())
    } else {
        let why = String::from_utf8_lossy(&out.stderr).trim().to_string();
        Err((
            format!("launchctl {} failed: {why}", args.join(" ")),
            exit::UNAVAILABLE,
        ))
    }
}

/// Takes the agent out of whichever of the user's domains it is in.
fn unload(domains: &[String; 2]) -> bool {
    domains
        .iter()
        .any(|domain| launchctl(&["bootout", &format!("{domain}/{LABEL}")]).is_ok())
}

fn launchd(paths: &Paths, action: ServiceAction, out: &Out) -> Outcome {
    let home = std::env::var_os("HOME").ok_or(("no home folder".to_string(), exit::CONFIG))?;
    let dir = PathBuf::from(home).join("Library/LaunchAgents");
    let file = dir.join(format!("{LABEL}.plist"));
    // SAFETY: a plain system call.
    let uid = unsafe { libc::geteuid() };
    // `gui` is the login session's; without one (over ssh) there is only `user`.
    let domains = [format!("gui/{uid}"), format!("user/{uid}")];
    let ServiceAction::Install { dry_run } = action else {
        unload(&domains);
        if std::fs::remove_file(&file).is_ok() {
            out.say(&format!("removed {}", file.display()));
        }
        return Ok(exit::OK);
    };
    paths.check_socket().map_err(|e| (e, exit::CONFIG))?;
    let text = |path: &std::path::Path| {
        path.to_str()
            .map(String::from)
            .ok_or((format!("{} is not UTF-8", path.display()), exit::CONFIG))
    };
    let exe = std::env::current_exe().map_err(|e| (e.to_string(), exit::SOFTWARE))?;
    let env: Vec<(String, String)> = KEPT
        .iter()
        .filter_map(|name| Some((name.to_string(), std::env::var(name).ok()?)))
        .collect();
    let plist = agent(
        &text(&exe)?,
        &text(&paths.socket)?,
        &text(&paths.daemon_log())?,
        &env,
    )
    .map_err(|e| (e, exit::CONFIG))?;
    if dry_run {
        println!("<!-- {} -->\n{plist}", file.display());
        return Ok(exit::OK);
    }
    // An agent already there makes the socket answer: connecting would start its daemon.
    let installed = domains
        .iter()
        .any(|domain| launchctl(&["print", &format!("{domain}/{LABEL}")]).is_ok());
    if installed {
        return Err((
            "the agent is installed already: xq service uninstall first".into(),
            exit::REFUSED,
        ));
    }
    if std::os::unix::net::UnixStream::connect(&paths.socket).is_ok() {
        return Err((
            "a daemon is running: xq shutdown first, then install".into(),
            exit::REFUSED,
        ));
    }
    let cannot = |path: &std::path::Path, e: std::io::Error| {
        (format!("{}: {e}", path.display()), exit::CANT_CREATE)
    };
    crate::logs::private_dir(&paths.state).map_err(|e| cannot(&paths.state, e))?;
    if let Some(parent) = paths.socket.parent() {
        crate::logs::private_dir(parent).map_err(|e| cannot(parent, e))?;
    }
    std::fs::create_dir_all(&dir).map_err(|e| cannot(&dir, e))?;
    // The log is made here, for its mode: launchd would make it readable by others.
    crate::logs::private_append(&paths.daemon_log()).map_err(|e| cannot(&paths.daemon_log(), e))?;
    std::fs::write(&file, plist).map_err(|e| cannot(&file, e))?;
    let name = text(&file)?;
    let loaded = launchctl(&["bootstrap", &domains[0], &name])
        .or_else(|e| launchctl(&["bootstrap", &domains[1], &name]).map_err(|_| e));
    if let Err(e) = loaded {
        let _ = std::fs::remove_file(&file);
        return Err(e);
    }
    out.say(&format!("wrote {}", file.display()));
    out.say("the agent is loaded: the daemon starts when xq is first used, and after a login");
    Ok(exit::OK)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_agent_names_its_socket_and_escapes_what_it_holds() {
        let env = [("PATH".to_string(), "/a&b:/usr/bin".to_string())];
        let text = agent("/opt/x <y>/xq", "/s/xq.sock", "/s/daemon.log", &env).unwrap();
        assert!(text.contains("<string>/opt/x &lt;y&gt;/xq</string><string>daemon</string>"));
        assert!(text.contains("<key>PATH</key><string>/a&amp;b:/usr/bin</string>"));
        assert!(text.contains("<key>SockPathMode</key><integer>384</integer>"));
        assert!(text.contains("<key>Listeners</key>"));
        assert!(agent("/a\nb", "", "", &[]).is_err());
    }
}
