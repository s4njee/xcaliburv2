use std::ffi::OsString;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use anyhow::{Context, Result, ensure};
use x_time::jiff::{Timestamp, tz::TimeZone};

use super::checked;

pub const EARLY_WINDOW: Duration = Duration::from_secs(60);
const LOG: &str = "output.log";

pub fn install(
    id: &str,
    directory: &Path,
    runner: &[OsString],
    target: Timestamp,
    _: Duration,
) -> Result<Option<String>> {
    let path = agent(id)?;
    let parent = path.parent().context("launch agent has no parent")?;
    fs::create_dir_all(parent)?;
    // launchd follows the system zone even when the command author set TZ.
    let zone = fs::read("/etc/localtime")
        .ok()
        .and_then(|data| TimeZone::tzif("local", &data).ok())
        .unwrap_or_else(TimeZone::system);
    let local = target.to_zoned(zone);
    let args = runner
        .iter()
        .map(|arg| xml(arg.to_str()))
        .collect::<Result<Vec<_>>>()?
        .join("");
    let log = xml(directory.join(LOG).to_str())?;
    let plist = format!("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n<plist version=\"1.0\"><dict>
<key>Label</key><string>org.xcalibur.{id}</string>
<key>ProgramArguments</key><array>{args}</array>
<key>RunAtLoad</key><true/>
<key>StartCalendarInterval</key><dict>
<key>Month</key><integer>{}</integer><key>Day</key><integer>{}</integer>
<key>Hour</key><integer>{}</integer><key>Minute</key><integer>{}</integer>
</dict>
<key>StandardOutPath</key>{log}<key>StandardErrorPath</key>{log}
</dict></plist>\n", local.month(), local.day(), local.hour(), local.minute());
    let mut file = tempfile::NamedTempFile::new_in(parent)?;
    file.write_all(plist.as_bytes())?;
    file.as_file().sync_all()?;
    file.persist_noclobber(&path)?;
    let mut cmd = Command::new("launchctl");
    cmd.args(["bootstrap", &domain()]).arg(&path);
    if let Err(error) = checked(cmd, "load launch agent") {
        let _ = fs::remove_file(&path);
        return Err(error);
    }
    Ok(Some(
        "launchd catches up missed timers at the next login".into(),
    ))
}

pub fn cancel(id: &str) -> Result<()> {
    let path = agent(id)?;
    let service = format!("{}/org.xcalibur.{id}", domain());
    let mut lookup = Command::new("launchctl");
    lookup.args(["print", &service]);
    if lookup.output()?.status.success() {
        let mut cmd = Command::new("launchctl");
        cmd.args(["bootout", &service]);
        checked(cmd, "unload launch agent")?;
    }
    if path.try_exists()? {
        fs::remove_file(path)?;
    }
    Ok(())
}

pub fn log(_: &str, directory: &Path) -> Result<()> {
    let mut file = fs::File::open(directory.join(LOG)).context("open timer output")?;
    io::copy(&mut file, &mut io::stdout().lock())?;
    Ok(())
}

fn agent(id: &str) -> Result<PathBuf> {
    let home = std::env::var_os("HOME").context("HOME is required for launch agents")?;
    Ok(PathBuf::from(home)
        .join("Library/LaunchAgents")
        .join(format!("org.xcalibur.{id}.plist")))
}

fn domain() -> String {
    // SAFETY: geteuid has no pointer arguments or side effects.
    format!("gui/{}", unsafe { libc::geteuid() })
}

fn xml(value: Option<&str>) -> Result<String> {
    let value = value.context("launch agent paths must be UTF-8")?;
    ensure!(
        value
            .chars()
            .all(|ch| ch >= ' ' || matches!(ch, '\t' | '\r' | '\n')),
        "launch agent path contains an invalid XML character"
    );
    Ok(format!(
        "<string>{}</string>",
        value
            .replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
            .replace('\r', "&#13;")
    ))
}
