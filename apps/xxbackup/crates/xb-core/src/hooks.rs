//! Commands to run around a backup (BAK-9). `before` can prevent the backup,
//! `after` always follows it, and `on_error` tells of a failure.

use crate::job::{Error, ErrorKind, Event, Reporter, Result, Warning, is_default};
use crate::process;
use serde::{Deserialize, Serialize};
use std::ffi::OsStr;
use std::os::fd::AsFd;
use std::process::Command;
use std::time::Duration;

const TIMEOUT: u64 = 600;

/// Each command goes to `sh -c`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Hooks {
    /// If it fails there is no backup.
    #[serde(skip_serializing_if = "is_default")]
    pub before: Option<String>,
    /// Runs after a backup, a failure and a cancelled job, if `before` was
    /// started.
    #[serde(skip_serializing_if = "is_default")]
    pub after: Option<String>,
    /// Runs when there is no snapshot because of an error.
    #[serde(skip_serializing_if = "is_default")]
    pub on_error: Option<String>,
    /// Seconds for each command. Ten minutes unless given.
    #[serde(skip_serializing_if = "is_default")]
    pub timeout: Option<u64>,
}

impl Hooks {
    fn run(
        &self,
        which: &str,
        command: Option<&String>,
        repo: &OsStr,
        more: &[(&str, &str)],
        cancelled: &dyn Fn() -> Result<()>,
    ) -> Result<()> {
        let Some(command) = command else {
            return Ok(());
        };
        let name = format!("the command {which}");
        // Standard output belongs to the events and to whoever reads them.
        let output = std::io::stderr().as_fd().try_clone_to_owned()?;
        let status = process::run(
            Command::new("sh")
                .arg("-c")
                .arg(command)
                .env("XXB_HOOK", which.split(' ').next().unwrap_or_default())
                .env("XXB_REPO", repo)
                .envs(more.iter().copied())
                .stdout(output),
            &name,
            Duration::from_secs(self.timeout.unwrap_or(TIMEOUT)),
            cancelled,
        )?;
        if status.success() {
            return Ok(());
        }
        Err(Error::invalid_request(format!("{name} failed ({status})")))
    }

    /// Do `work` between the commands. It gives the ID of the snapshot.
    pub(crate) fn around<R: Reporter>(
        &self,
        repo: &OsStr,
        reporter: &mut R,
        work: impl FnOnce(&mut R) -> Result<String>,
    ) -> Result<()> {
        let result = self
            .run(
                "before the backup",
                self.before.as_ref(),
                repo,
                &[],
                &|| reporter.cancelled(),
            )
            .and_then(|()| work(reporter));
        let message;
        let (status, more) = match &result {
            Ok(id) => ("success", ("XXB_SNAPSHOT_ID", id.as_str())),
            Err(error) => {
                message = error.to_string();
                let cancelled = *error.kind() == ErrorKind::Cancelled;
                let status = if cancelled { "cancelled" } else { "failed" };
                (status, ("XXB_ERROR", message.as_str()))
            }
        };
        let more = [("XXB_STATUS", status), more];
        // These have to run even now that the job is cancelled.
        let go_on = || Ok(());
        let mut ran = vec![self.run("after the backup", self.after.as_ref(), repo, &more, &go_on)];
        if status == "failed" {
            ran.push(self.run(
                "error of the backup",
                self.on_error.as_ref(),
                repo,
                &more,
                &go_on,
            ));
        }
        for error in ran.into_iter().filter_map(Result::err) {
            // The snapshot is there, or its own error counts more.
            reporter.incomplete();
            let _ = reporter.report(Event::Warning(Warning {
                path: None,
                message: error.to_string(),
            }));
        }
        result.map(drop)
    }
}
