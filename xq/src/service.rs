//! `xq service install`: systemd user units, so the daemon starts when a client first connects
//! (socket activation) and again after a reboot.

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
         Restart=on-failure\n"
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
