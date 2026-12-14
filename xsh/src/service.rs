use std::ffi::OsStr;
use std::fs::{self, File, OpenOptions};
use std::io::{self, IsTerminal, Write};
use std::net::SocketAddr;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use anyhow::{Context, Result, ensure};

use crate::identity;
use crate::settings::{Paths, Settings};

mod activation;
mod firewall;
pub(crate) use activation::inherited_listeners;

const UNIT: &str = "xsh.service";
const SOCKET: &str = "xsh.socket";
const LEGACY: &str = "xshd.service";
const HEADER: &str = "# Installed by xsh install\n";

pub(crate) fn install(paths: &Paths, dry_run: bool) -> Result<()> {
    let units = units()?;
    let path = units.join(UNIT);
    let socket_path = units.join(SOCKET);
    let legacy_path = units.join(LEGACY);
    let daemon = daemon_exe()?;
    let settings = Settings::load(&paths.config)?;
    let address = SocketAddr::new(settings.net.bind, settings.net.port);
    ensure!(address.port() != 0, "xsh install needs a fixed [net] port");
    let unit = format!(
        "{HEADER}[Unit]\nDescription=xcalibur peer daemon\n\n[Service]\nType=notify\nNotifyAccess=main\nWatchdogSec=30s\nSockets={SOCKET}\nExecStart=:{} serve\nEnvironment={}\nWorkingDirectory=%h\nRestart=on-failure\n",
        unit_arg(daemon.as_os_str()),
        unit_arg(&config_environment(&paths.config)),
    );
    let socket = format!(
        "{HEADER}[Unit]\nDescription=xcalibur peer sockets\n\n[Socket]\nListenDatagram={address}\nListenStream={address}\nBindIPv6Only=ipv6-only\n\n[Install]\nWantedBy=sockets.target\n"
    );
    if dry_run {
        print!(
            "# {}\n{unit}\n# {}\n{socket}",
            path.display(),
            socket_path.display()
        );
        return Ok(());
    }
    let _lock = lock(&units)?;
    let linger = units.join(".xsh-enabled-linger");
    let firewall = units.join(".xsh-firewall.json");
    let old_unit = existing_unit(&path, UNIT)?;
    let old_socket = existing_unit(&socket_path, SOCKET)?;
    let legacy = read_unit(&legacy_path)?;
    let changed_unit = old_unit.as_deref() != Some(&unit);
    let changed_socket = old_socket.as_deref() != Some(&socket);
    let changed = changed_unit || changed_socket;
    let legacy_active = legacy.is_some() && systemctl_is("is-active", LEGACY);
    let legacy_enabled = legacy.is_some() && systemctl_is("is-enabled", LEGACY);
    let was_enabled = old_socket.is_some() && systemctl_is("is-enabled", SOCKET);
    let socket_active = old_socket.is_some() && systemctl_is("is-active", SOCKET);
    let service_active = old_unit.is_some() && systemctl_is("is-active", UNIT);
    let uid = user_id();
    let (_, public) = identity::load(paths)?;
    let mut linger_enabled = false;
    let installed = (|| -> Result<()> {
        if legacy.is_some() {
            systemctl(&["disable", "--now", LEGACY])?;
        }
        if changed && (socket_active || service_active) {
            systemctl(&["stop", SOCKET, UNIT])?;
        }
        if changed_unit {
            write_file(&path, unit.as_bytes(), old_unit.is_some())?;
        }
        if changed_socket {
            write_file(&socket_path, socket.as_bytes(), old_socket.is_some())?;
        }
        systemctl(&["daemon-reload"])?;
        systemctl(&["enable", "--now", SOCKET])?;
        systemctl(&["start", UNIT])?;
        if legacy.is_some() {
            fs::remove_file(&legacy_path)?;
            systemctl(&["daemon-reload"])?;
        }
        if let Some(false) = has_linger(&uid)
            && confirm("Enable systemd lingering so xshd starts before login?")?
        {
            loginctl("enable-linger", &uid)?;
            if let Err(error) = write_file(&linger, uid.as_bytes(), false) {
                let _ = loginctl("disable-linger", &uid);
                return Err(error);
            }
            linger_enabled = true;
        }
        firewall::install(&firewall, address.port(), &uid)?;
        Ok(())
    })();
    if installed.is_err() {
        if linger_enabled && loginctl("disable-linger", &uid).is_ok() {
            let _ = fs::remove_file(&linger);
        }
        if changed || !socket_active || !service_active {
            let _ = systemctl(&["stop", SOCKET, UNIT]);
        }
        if !was_enabled {
            let _ = systemctl(&["disable", SOCKET]);
        }
        if changed_unit {
            restore(&path, old_unit.as_deref());
        }
        if changed_socket {
            restore(&socket_path, old_socket.as_deref());
        }
        if let Some(legacy) = legacy.as_deref()
            && matches!(legacy_path.try_exists(), Ok(false))
        {
            restore(&legacy_path, Some(legacy));
        }
        let _ = systemctl(&["daemon-reload"]);
        if socket_active {
            let _ = systemctl(&["start", SOCKET]);
        }
        if service_active {
            let _ = systemctl(&["start", UNIT]);
        }
        if legacy_enabled {
            let _ = systemctl(&["enable", LEGACY]);
        }
        if legacy_active {
            let _ = systemctl(&["start", LEGACY]);
        }
        return installed;
    }
    println!("{UNIT} is serving as {}", public.fingerprint);
    println!("Pair your fleet with xsh pair --ssh @all");
    Ok(())
}

pub(crate) fn uninstall() -> Result<()> {
    let units = units()?;
    let _lock = lock(&units)?;
    let path = units.join(UNIT);
    let socket = units.join(SOCKET);
    let legacy = units.join(LEGACY);
    let linger = units.join(".xsh-enabled-linger");
    let owned_service = read_unit(&path)?.is_some();
    let owned_socket = read_unit(&socket)?.is_some();
    let owned_legacy = read_unit(&legacy)?.is_some();
    if owned_socket {
        systemctl(&["disable", "--now", SOCKET])?;
    }
    if owned_service {
        systemctl(&["stop", UNIT])?;
        fs::remove_file(&path)?;
    }
    if owned_socket {
        fs::remove_file(&socket)?;
    }
    if owned_legacy {
        systemctl(&["disable", "--now", LEGACY])?;
        fs::remove_file(&legacy)?;
    }
    if owned_service || owned_socket || owned_legacy {
        systemctl(&["daemon-reload"])?;
    }
    if let Some(owner) = read_optional(&linger)? {
        let uid = user_id();
        ensure!(
            owner == uid,
            "the lingering record belongs to another account"
        );
        loginctl("disable-linger", &uid)?;
        fs::remove_file(linger)?;
    }
    firewall::uninstall(&units.join(".xsh-firewall.json"), &user_id())?;
    Ok(())
}

fn daemon_exe() -> Result<PathBuf> {
    let exe = std::env::current_exe()?;
    let daemon = exe.with_file_name("xshd");
    if daemon.is_file() {
        return Ok(daemon);
    }
    let from_path = std::env::var_os("PATH").and_then(|path| {
        std::env::split_paths(&path)
            .map(|dir| dir.join("xshd"))
            .find(|path| path.is_file())
    });
    from_path
        .context("install xshd beside xsh or on PATH")?
        .canonicalize()
        .context("resolve xshd")
}

fn config_environment(path: &Path) -> std::ffi::OsString {
    let mut name = std::ffi::OsString::from("XCAL_XSH_CONFIG=");
    name.push(path);
    name
}

fn units() -> Result<PathBuf> {
    Ok(x_config::Dirs::new()
        .context("find systemd configuration directory")?
        .config_home
        .join("systemd/user"))
}

fn lock(units: &Path) -> Result<File> {
    fs::create_dir_all(units)?;
    let lock = OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(units.join(".xsh-service.lock"))?;
    lock.lock()?;
    Ok(lock)
}

fn write_file(path: &Path, contents: &[u8], replace: bool) -> Result<()> {
    let dir = path.parent().context("unit has no parent")?;
    let mut file = tempfile::NamedTempFile::new_in(dir)?;
    file.write_all(contents)?;
    file.as_file().sync_all()?;
    if replace {
        file.persist(path)?;
    } else {
        file.persist_noclobber(path)?;
    }
    File::open(dir)?.sync_all()?;
    Ok(())
}

fn restore(path: &Path, contents: Option<&str>) {
    let result = match contents {
        Some(contents) => write_file(path, contents.as_bytes(), true),
        None => read_unit(path).and_then(|existing| {
            if existing.is_some() {
                fs::remove_file(path)?;
            }
            Ok(())
        }),
    };
    if let Err(error) = result {
        eprintln!("xsh: could not restore {}: {error:#}", path.display());
    }
}

fn existing_unit(path: &Path, name: &str) -> Result<Option<String>> {
    let existing = read_unit(path)?;
    if existing.is_none() {
        let fragment = Command::new("systemctl")
            .args(["--user", "show", "--property=FragmentPath", "--value", name])
            .output()
            .with_context(|| format!("inspect systemd unit {name}"))?;
        ensure!(
            fragment.status.success(),
            "cannot inspect {name}: {}",
            String::from_utf8_lossy(&fragment.stderr).trim()
        );
        ensure!(
            fragment.stdout.trim_ascii().is_empty(),
            "{name} is already provided by another installation"
        );
    }
    Ok(existing)
}

fn read_unit(path: &Path) -> Result<Option<String>> {
    let Some(text) = read_optional(path)? else {
        return Ok(None);
    };
    ensure!(
        text.starts_with(HEADER),
        "{} belongs to another installation",
        path.display()
    );
    Ok(Some(text))
}

fn read_optional(path: &Path) -> Result<Option<String>> {
    match fs::symlink_metadata(path) {
        Ok(meta) => ensure!(meta.is_file(), "{} must be a regular file", path.display()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    }
    Ok(Some(fs::read_to_string(path)?))
}

fn unit_arg(value: &OsStr) -> String {
    let mut quoted = String::from("\"");
    for &byte in value.as_bytes() {
        match byte {
            b'%' => quoted.push_str("%%"),
            b'"' => quoted.push_str("\\\""),
            b'\\' => quoted.push_str("\\\\"),
            b' '..=b'~' => quoted.push(char::from(byte)),
            _ => quoted.push_str(&format!("\\x{byte:02x}")),
        }
    }
    quoted.push('"');
    quoted
}

fn user_id() -> String {
    // SAFETY: geteuid has no arguments and reads the process credentials.
    unsafe { libc::geteuid() }.to_string()
}

fn systemctl(args: &[&str]) -> Result<()> {
    checked(Command::new("systemctl").arg("--user").args(args))
}

fn systemctl_is(query: &str, unit: &str) -> bool {
    Command::new("systemctl")
        .args(["--user", "--quiet", query, unit])
        .status()
        .is_ok_and(|status| status.success())
}

fn loginctl(action: &str, uid: &str) -> Result<()> {
    checked(Command::new("loginctl").args([action, uid]))
}

fn has_linger(uid: &str) -> Option<bool> {
    let output = Command::new("loginctl")
        .args(["show-user", "--property=Linger", "--value", uid])
        .output()
        .ok()?;
    output
        .status
        .success()
        .then(|| output.stdout.trim_ascii() == b"yes")
}

fn checked(command: &mut Command) -> Result<()> {
    let status = command
        .status()
        .with_context(|| format!("launch {:?}", command.get_program()))?;
    ensure!(status.success(), "{command:?} exited with {status}");
    Ok(())
}

fn confirm(question: &str) -> Result<bool> {
    if !io::stdin().is_terminal() {
        return Ok(false);
    }
    eprint!("{question} [y/N] ");
    io::stderr().flush()?;
    let mut answer = String::new();
    io::stdin().read_line(&mut answer)?;
    Ok(matches!(
        answer.trim().to_ascii_lowercase().as_str(),
        "y" | "yes"
    ))
}

pub(crate) fn ready() -> Result<()> {
    notify(b"READY=1")
}

pub(crate) async fn watchdog() -> Result<()> {
    let pid = std::process::id().to_string();
    let timeout = std::env::var("WATCHDOG_USEC")
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
        .filter(|&usec| usec > 0);
    if let Some(timeout) = timeout
        && std::env::var_os("WATCHDOG_PID").is_none_or(|value| value == pid.as_str())
    {
        let period = Duration::from_micros((timeout / 2).clamp(1, 10_000_000));
        let mut interval = tokio::time::interval_at(tokio::time::Instant::now() + period, period);
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            interval.tick().await;
            notify(b"WATCHDOG=1").context("notify systemd watchdog")?;
        }
    }
    std::future::pending().await
}

fn notify(message: &[u8]) -> Result<()> {
    use std::os::linux::net::SocketAddrExt;
    use std::os::unix::net::{SocketAddr, UnixDatagram};

    let Some(path) = std::env::var_os("NOTIFY_SOCKET") else {
        return Ok(());
    };
    let address = match path.as_bytes().strip_prefix(b"@") {
        Some(name) => SocketAddr::from_abstract_name(name)?,
        None => SocketAddr::from_pathname(path)?,
    };
    UnixDatagram::unbound()?.send_to_addr(message, &address)?;
    Ok(())
}
