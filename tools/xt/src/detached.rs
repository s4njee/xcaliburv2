use std::ffi::{OsStr, OsString};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use anyhow::{Context, Result, anyhow, ensure};
use serde::{Deserialize, Serialize};
use x_time::jiff::Timestamp;

use crate::Runtime;
use crate::cli::Notify;
use crate::clock::{Clock, remaining};
use crate::process::{self, Running, Signals};

#[cfg(target_os = "linux")]
mod systemd;
#[cfg(target_os = "linux")]
use systemd as platform;
#[cfg(target_os = "macos")]
mod launchd;
#[cfg(target_os = "macos")]
use launchd as platform;

const RECORD: &str = "job.json";
const CLAIM: &str = "started";

#[derive(Deserialize, Serialize)]
struct Job {
    target: String,
    argv: Vec<Vec<u8>>,
    cwd: Vec<u8>,
    env: Vec<(Vec<u8>, Vec<u8>)>,
    timeout: Option<Duration>,
    grace: Duration,
    notify: Option<Notify>,
    skip_missed: bool,
}

impl Job {
    fn args(&self) -> Vec<OsString> {
        self.argv.iter().cloned().map(OsString::from_vec).collect()
    }

    fn target(&self) -> Result<Timestamp> {
        self.target.parse().context("read saved timer deadline")
    }
}

pub fn valid_id(id: &str) -> bool {
    id.strip_prefix("xt-").is_some_and(|suffix| {
        suffix.len() == 16 && suffix.bytes().all(|c| c.is_ascii_alphanumeric())
    })
}

/// Service managers know a timer by its ID alone, whatever state folder it came from. `tempfile`
/// seeds its names from the clock, so two timers set at the same instant could get the same one.
fn new_id() -> Result<String> {
    let mut bytes = [0; 8];
    getrandom::fill(&mut bytes).map_err(|error| anyhow!("create a timer ID: {error}"))?;
    Ok(format!("xt-{:016x}", u64::from_ne_bytes(bytes)))
}

fn root() -> Result<PathBuf> {
    Ok(x_config::Dirs::new()
        .context("find xt state directory")?
        .state("xt")
        .join("timers"))
}

fn management_lock(root: &Path) -> Result<File> {
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(root)?;
    let lock = OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .open(root.join(".lock"))?;
    lock.lock()?;
    Ok(lock)
}

pub fn install(target: Timestamp, runtime: &mut Runtime<'_>, multicall: bool) -> Result<i32> {
    let root = root()?;
    let _lock = management_lock(&root)?;
    let slot = tempfile::Builder::new()
        .prefix(&new_id()?)
        .rand_bytes(0)
        .tempdir_in(&root)?;
    let directory = slot.path();
    let id = directory
        .file_name()
        .and_then(OsStr::to_str)
        .context("create timer ID")?;
    let job = Job {
        target: target.to_string(),
        argv: runtime
            .cli
            .cmd()
            .iter()
            .map(|arg| arg.as_bytes().to_vec())
            .collect(),
        cwd: std::env::current_dir()?.into_os_string().into_vec(),
        env: std::env::vars_os()
            .map(|(k, v)| (k.into_vec(), v.into_vec()))
            .collect(),
        timeout: runtime.cli.timeout,
        grace: runtime.cli.grace,
        notify: runtime.cli.notification(),
        skip_missed: runtime.cli.skip_missed,
    };
    let mut record = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(directory.join(RECORD))?;
    serde_json::to_writer(&mut record, &job)?;
    record.flush()?;
    record.sync_all()?;
    sync_dir(directory)?;
    sync_dir(&root)?;

    let exe = std::env::current_exe()?.into_os_string();
    let mut runner = vec![exe];
    if multicall {
        runner.push("xt".into());
    }
    runner.extend(["__run-detached".into(), directory.as_os_str().to_owned()]);
    let note = platform::install(id, directory, &runner, target, runtime.cli.grace)?;
    let id = id.to_owned();
    let _ = slot.keep();
    if let Some(note) = note {
        runtime.status.warning(&note);
    }
    if runtime.cli.progress == crate::cli::Progress::Json {
        runtime.status.emit(
            x_term::event::Kind::Item,
            &[("id", id.into()), ("next", target.to_string().into())],
        );
    } else {
        println!("{id}");
    }
    Ok(0)
}

pub fn list() -> Result<i32> {
    let root = root()?;
    if !root.try_exists()? {
        return Ok(0);
    }
    let lock = management_lock(&root)?;
    let mut rows = Vec::new();
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        let id = entry.file_name().to_string_lossy().into_owned();
        if !valid_id(&id) {
            continue;
        }
        let directory = entry.path();
        let job = match load(&directory) {
            Ok(job) => job,
            Err(e)
                if e.downcast_ref::<io::Error>()
                    .is_some_and(|e| e.kind() == io::ErrorKind::NotFound) =>
            {
                continue;
            }
            Err(e) => return Err(e),
        };
        if !directory.join(CLAIM).try_exists()? {
            rows.push((job.target()?, id, job.args()));
        }
    }
    drop(lock);
    rows.sort_unstable_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)));
    for (target, id, args) in rows {
        println!(
            "{id}\t{}\t{}",
            target.to_zoned(x_time::now().time_zone().clone()),
            crate::describe(&args)
        );
    }
    Ok(0)
}

pub fn cancel(id: &str) -> Result<i32> {
    let root = root()?;
    let _lock = management_lock(&root)?;
    let directory = root.join(id);
    ensure!(directory.join(RECORD).is_file(), "no saved timer {id}");
    platform::cancel(id)?;
    fs::remove_dir_all(directory)?;
    Ok(0)
}

pub fn log(id: &str) -> Result<i32> {
    platform::log(id, &root()?.join(id))?;
    Ok(0)
}

fn sync_dir(path: &Path) -> io::Result<()> {
    let result = File::open(path)?.sync_all();
    #[cfg(target_os = "macos")]
    if result
        .as_ref()
        .is_err_and(|e| matches!(e.raw_os_error(), Some(libc::EINVAL | libc::ENOTSUP)))
    {
        return Ok(());
    }
    result
}

fn load(directory: &Path) -> Result<Job> {
    let file = File::open(directory.join(RECORD))?;
    serde_json::from_reader(file).context("read saved timer")
}

pub fn run(directory: &Path) -> Result<i32> {
    ensure!(
        directory.is_absolute()
            && directory
                .file_name()
                .and_then(OsStr::to_str)
                .is_some_and(valid_id),
        "invalid detached timer directory"
    );
    let job = load(directory)?;
    let target = job.target()?;
    let signals = Signals::new()?;
    let mut delay = remaining(target);
    // launchd fires on a minute boundary. systemd may also start a fraction of a second early.
    if delay > platform::EARLY_WINDOW {
        return Ok(0);
    }
    while !delay.is_zero() && signals.received().is_none() {
        std::thread::sleep(delay.min(crate::clock::FRAME));
        delay = remaining(target);
    }
    if signals.received().is_some() {
        return Ok(20);
    }
    match OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(directory.join(CLAIM))
    {
        Ok(claim) => {
            claim.sync_all()?;
            sync_dir(directory)?;
        }
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => return Ok(0),
        Err(e) => return Err(e.into()),
    }
    let late = target.duration_until(Timestamp::now());
    if late.unsigned_abs() > Duration::from_secs(1) && !late.is_negative() {
        if job.skip_missed {
            eprintln!("xt: skipped a missed timer scheduled for {target}");
            return Ok(0);
        }
        eprintln!(
            "xt: timer scheduled for {target} is {} late",
            x_time::format_short(late.unsigned_abs())
        );
    }

    let args = job.args();
    ensure!(!args.is_empty(), "saved timer has no command");
    let mut command = process::command(&args);
    command
        .current_dir(PathBuf::from(OsString::from_vec(job.cwd)))
        .env_clear()
        .envs(
            job.env
                .iter()
                .map(|(k, v)| (OsStr::from_bytes(k), OsStr::from_bytes(v))),
        );
    let clock = Clock::Elapsed;
    let process = Running::spawn(command, clock, job.timeout, false, false)?;
    let outcome = process::wait(process, clock, job.grace, &signals)?;
    if let Some(notify) = job.notify {
        let url = job
            .env
            .iter()
            .find(|(key, _)| key == b"XCAL_XT_NTFY_URL")
            .and_then(|(_, value)| std::str::from_utf8(value).ok());
        let title = "xt timer completed";
        if let Err(error) = crate::notification::send(
            &notify,
            title,
            &crate::notification::result(&outcome),
            &signals,
            url,
        ) {
            eprintln!("xt: {error:#}");
        }
    }
    Ok(outcome.code)
}

fn checked(mut command: Command, what: &str) -> Result<()> {
    let output = command
        .output()
        .with_context(|| format!("{what}: launch {:?}", command.get_program()))?;
    ensure!(
        output.status.success(),
        "{what}: {}",
        String::from_utf8_lossy(&output.stderr).trim()
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_id_is_valid_and_names_the_folder() {
        let id = new_id().unwrap();
        assert!(valid_id(&id), "{id}");
        assert_ne!(id, new_id().unwrap());
        let root = tempfile::tempdir().unwrap();
        let slot = tempfile::Builder::new()
            .prefix(&id)
            .rand_bytes(0)
            .tempdir_in(root.path())
            .unwrap();
        assert_eq!(slot.path().file_name(), Some(OsStr::new(&id)));
    }
}
