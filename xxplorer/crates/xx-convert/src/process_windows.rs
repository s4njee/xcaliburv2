//! Running an encoder with pause, cancel and a deadline isn't written for Windows yet.

use std::fs::File;
use std::process::{Command, ExitStatus};
use std::time::Duration;

use anyhow::{Result, bail};
use xx_ops::JobControl;

pub(crate) struct Capture {
    pub status: ExitStatus,
    pub stderr: String,
}

#[derive(Clone, Copy)]
#[allow(dead_code)] // Read by the other systems' version.
pub(crate) enum Deadline {
    Wall(Duration),
    Stall(Duration),
}

pub(crate) fn supervise(
    command: &mut Command,
    control: &JobControl,
    deadline: Deadline,
    low_priority: bool,
    on_line: impl FnMut(&str) -> bool,
) -> Result<Capture> {
    supervise_io(
        command,
        control,
        deadline,
        low_priority,
        None,
        None,
        on_line,
    )
}

pub(crate) fn supervise_io(
    _command: &mut Command,
    _control: &JobControl,
    _deadline: Deadline,
    _low_priority: bool,
    _input: Option<File>,
    _output: Option<File>,
    _on_line: impl FnMut(&str) -> bool,
) -> Result<Capture> {
    bail!("Converting isn't available on Windows yet")
}
