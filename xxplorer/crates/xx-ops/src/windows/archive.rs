//! Archives aren't read or written on Windows yet: this has the shared types, and refuses.

use std::convert::Infallible;
use std::io;
use std::path::{Path, PathBuf};

use anyhow::bail;

use crate::JobControl;

#[path = "../archive/types.rs"]
mod types;
pub use types::*;

const UNAVAILABLE: &str = "Archives aren't available on Windows yet";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Family {
    Zip,
    Other,
}

impl Progress {
    pub fn for_password(_: &anyhow::Error) -> Option<Progress> {
        None
    }
}

pub fn list(_: &Path, _: &JobControl) -> anyhow::Result<Vec<Entry>> {
    bail!(UNAVAILABLE)
}

pub fn list_with(_: &Path, _: &ReadOptions, _: &JobControl) -> anyhow::Result<Vec<Entry>> {
    bail!(UNAVAILABLE)
}

pub fn test(
    _: &Path,
    _: &ReadOptions,
    _: &JobControl,
    _: impl FnMut(Progress) -> io::Result<()>,
) -> anyhow::Result<TestSummary> {
    bail!(UNAVAILABLE)
}

pub fn probe(_: &Path) -> anyhow::Result<Probe> {
    bail!(UNAVAILABLE)
}

pub fn seven_zip_installed() -> bool {
    false
}

/// Nothing is offered for extraction.
pub fn is_extractable_name(_: &Path) -> bool {
    false
}

pub fn pending_archives(_: &Path) -> Vec<PendingArchive> {
    Vec::new()
}

/// Never made.
pub struct ArchiveJob(Infallible);

impl ArchiveJob {
    pub fn create(_: &Path, _: &Action, _: &Path) -> anyhow::Result<Self> {
        bail!(UNAVAILABLE)
    }

    pub fn open(_: &Path) -> anyhow::Result<Self> {
        bail!(UNAVAILABLE)
    }

    pub fn path(&self) -> &Path {
        match self.0 {}
    }

    pub fn output_path(&self) -> PathBuf {
        match self.0 {}
    }

    pub fn run_with(
        &mut self,
        _: &ReadOptions,
        _: &JobControl,
        _: impl FnMut(Progress) -> io::Result<()>,
    ) -> anyhow::Result<()> {
        match self.0 {}
    }

    pub fn discard(&mut self) -> anyhow::Result<bool> {
        match self.0 {}
    }

    pub fn hand_over(&mut self) -> anyhow::Result<()> {
        match self.0 {}
    }
}
