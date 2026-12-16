use std::ffi::{OsStr, OsString};
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use anyhow::{Context, Result, ensure};
use x_time::jiff::{Timestamp, tz::TimeZone};

use super::checked;

pub const EARLY_WINDOW: Duration = Duration::from_secs(1);

pub fn install(
    id: &str,
    _: &Path,
    runner: &[OsString],
    target: Timestamp,
    grace: Duration,
) -> Result<Option<String>> {
    let base = units()?;
    fs::create_dir_all(&base)?;
    let service = format!("{id}.service");
    let timer = format!("{id}.timer");
    let timer_contents = format!(
        "[Unit]\nDescription=xt timer {id}\n\n[Timer]\nOnCalendar={}\nAccuracySec=1us\nPersistent=true\nUnit={service}\n\n[Install]\nWantedBy=timers.target\n",
        calendar(target)
    );
    let exec = runner
        .iter()
        .map(|arg| quote(arg))
        .collect::<Vec<_>>()
        .join(" ");
    let kill_wait = grace.as_secs().saturating_add(2);
    let service_contents = format!(
        "[Unit]\nDescription=xt command {id}\n\n[Service]\nType=exec\nExecStart=:{exec}\nKillMode=mixed\nTimeoutStopSec={kill_wait}s\nStandardOutput=journal\nStandardError=journal\n"
    );
    let service_path = base.join(&service);
    let timer_path = base.join(&timer);
    ensure!(
        !service_path.exists() && !timer_path.exists(),
        "systemd timer {id} already exists"
    );
    let result: Result<()> = (|| {
        write_unit(&service_path, &service_contents)?;
        write_unit(&timer_path, &timer_contents)?;
        fs::File::open(&base)?.sync_all()?;
        control(&["enable", "--now", &timer], "enable systemd timer")?;
        // A short delay can elapse during installation, before the first timer activation.
        if target <= Timestamp::now() {
            control(&["start", "--no-block", &service], "start due timer")?;
        }
        Ok(())
    })();
    if result.is_err() {
        let _ = control(&["disable", "--now", &timer], "roll back systemd timer");
        let _ = control(&["stop", &service], "stop systemd timer command");
        let _ = fs::remove_file(service_path);
        let _ = fs::remove_file(timer_path);
        let _ = control(&["daemon-reload"], "reload systemd user configuration");
    }
    result?;
    let mut user = Command::new("loginctl");
    // SAFETY: geteuid takes no pointer arguments and has no side effects.
    let uid = unsafe { libc::geteuid() }.to_string();
    user.args(["show-user", "--property=Linger", "--value", &uid]);
    let linger = user
        .output()
        .is_ok_and(|out| out.status.success() && out.stdout.trim_ascii() == b"yes");
    Ok((!linger).then(|| "systemd user lingering is inactive or unavailable; missed timers catch up when the user manager next starts".into()))
}

fn write_unit(path: &Path, text: &str) -> Result<()> {
    use std::io::Write;
    let mut file = tempfile::NamedTempFile::new_in(path.parent().context("unit has no parent")?)?;
    // The user manager is the only reader of the command file.
    file.write_all(text.as_bytes())?;
    file.as_file().sync_all()?;
    file.persist_noclobber(path)?;
    Ok(())
}

pub fn cancel(id: &str) -> Result<()> {
    let base = units()?;
    let timer = format!("{id}.timer");
    let service = format!("{id}.service");
    let timer_path = base.join(&timer);
    let service_path = base.join(&service);
    if timer_path.try_exists()? {
        control(&["disable", "--now", &timer], "disable systemd timer")?;
        control(
            &["clean", "--what=state", &timer],
            "remove systemd timer timestamp",
        )?;
    }
    if service_path.try_exists()? {
        control(&["stop", &service], "stop systemd timer command")?;
        fs::remove_file(service_path)?;
    }
    if timer_path.try_exists()? {
        fs::remove_file(timer_path)?;
    }
    control(&["daemon-reload"], "reload systemd user configuration")
}

pub fn log(id: &str, _: &Path) -> Result<()> {
    let status = Command::new("journalctl")
        .args(["--user", "--no-pager", "--unit", &format!("{id}.service")])
        .status()
        .context("read systemd journal")?;
    ensure!(status.success(), "journalctl failed with {status}");
    Ok(())
}

fn units() -> Result<PathBuf> {
    Ok(x_config::config_home_in(&x_config::process_env)
        .context("find systemd configuration directory")?
        .join("systemd/user"))
}

fn control(args: &[&str], what: &str) -> Result<()> {
    let mut cmd = Command::new("systemctl");
    cmd.arg("--user").args(args);
    checked(cmd, what)
}

fn calendar(target: Timestamp) -> String {
    // systemd calendar expressions have microsecond resolution. Round up, never early.
    let nanos = target.subsec_nanosecond() as u32;
    let micros = nanos.div_ceil(1_000);
    let rounded = target
        .checked_add(Duration::from_nanos(u64::from(micros * 1_000 - nanos)))
        .unwrap_or(target);
    let utc = rounded.to_zoned(TimeZone::UTC);
    format!(
        "{} {:02}:{:02}:{:02}.{:06} UTC",
        utc.date(),
        utc.hour(),
        utc.minute(),
        utc.second(),
        micros % 1_000_000,
    )
}

fn quote(arg: &OsStr) -> String {
    let mut quoted = String::from("\"");
    for &byte in arg.as_bytes() {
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
