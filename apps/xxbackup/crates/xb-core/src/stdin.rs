//! Where the input of a backup without files comes from (BAK-8): standard
//! input or a command, whose failure is the failure of the backup.

use crate::backup::Stream;
use crate::job::{Error, JobPath, Result};
use serde::{Deserialize, Serialize};
use std::ffi::OsString;
use std::path::{Component, Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

/// How long a command has to end after it was asked to.
const PATIENCE: Duration = Duration::from_secs(5);
const POLL: Duration = Duration::from_millis(20);

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Input {
    /// The file in the snapshot.
    pub name: JobPath,
    /// The program and its arguments, not run by a shell. Without it the
    /// input is this process's standard input.
    #[serde(default)]
    pub command: Vec<JobPath>,
}

impl Input {
    /// The name in the snapshot, without the slash at the start.
    pub fn tree(&self) -> Result<PathBuf> {
        let name = &self.name.0;
        let name = name.strip_prefix("/").unwrap_or(name);
        let plain = name
            .components()
            .all(|part| matches!(part, Component::Normal(_)));
        if !plain || name.as_os_str().is_empty() {
            return Err(Error::invalid_request(format!(
                "{} is not a name for the file in the snapshot",
                self.name.0.display()
            )));
        }
        Ok(name.components().collect())
    }

    /// Start the command, if there is one. It ends at the latest when the
    /// guard is dropped.
    pub fn open(&self) -> Result<(Stream, Guard)> {
        let name = self.tree()?;
        let Some((program, arguments)) = self.command.split_first() else {
            let stream = Stream {
                name,
                input: Box::new(std::io::stdin()),
                end: Box::new(|_| Ok(())),
            };
            return Ok((stream, Guard(None)));
        };
        let arguments = arguments.iter().map(|argument| OsString::from(&argument.0));
        let mut child = Command::new(&program.0)
            .args(arguments)
            .stdout(Stdio::piped())
            .spawn()
            .map_err(|error| Error::io(error, "run", &program.0))?;
        let input = child.stdout.take().expect("stdout is piped");
        let child = Arc::new(Mutex::new(child));
        let ending = Arc::clone(&child);
        let shown = program.0.clone();
        let stream = Stream {
            name,
            input: Box::new(input),
            end: Box::new(move |cancelled| {
                loop {
                    if let Some(status) = ending.lock().unwrap().try_wait()? {
                        if status.success() {
                            return Ok(());
                        }
                        return Err(failed(&shown, &status.to_string()));
                    }
                    cancelled()?;
                    thread::sleep(POLL);
                }
            }),
        };
        Ok((stream, Guard(Some(child))))
    }
}

fn failed(program: &Path, status: &str) -> Error {
    Error::invalid_request(format!(
        "{} failed ({status}), so there is no snapshot",
        program.display()
    ))
}

/// Ends the command if it still runs.
pub struct Guard(Option<Arc<Mutex<Child>>>);

impl Drop for Guard {
    fn drop(&mut self) {
        let Some(child) = &self.0 else { return };
        let mut child = child.lock().unwrap_or_else(|error| error.into_inner());
        if !matches!(child.try_wait(), Ok(None)) {
            return;
        }
        // It may have something of its own to clean up.
        let pid = i32::try_from(child.id()).ok();
        if let Some(pid) = pid.and_then(rustix::process::Pid::from_raw) {
            let _ = rustix::process::kill_process(pid, rustix::process::Signal::TERM);
        }
        let asked = Instant::now();
        while asked.elapsed() < PATIENCE {
            if !matches!(child.try_wait(), Ok(None)) {
                return;
            }
            thread::sleep(POLL);
        }
        let _ = child.kill();
        let _ = child.wait();
    }
}
