//! Copies through xs need a mounted server folder, and Windows has none yet: this has the types.

use std::convert::Infallible;
use std::path::{Path, PathBuf};

pub struct Probe(Infallible);

impl Probe {
    pub fn run(self) -> bool {
        match self.0 {}
    }
}

/// Where a mount's files are on the other machine.
#[derive(Clone, Debug)]
pub struct Remote {
    pub mount: PathBuf,
    pub root: PathBuf,
    pub label: String,
    pub read_only: bool,
    never: Infallible,
}

impl Remote {
    pub fn remote_path(&self, _local: &Path) -> Option<PathBuf> {
        match self.never {}
    }
}

pub fn remote_of(_path: &Path) -> Option<Remote> {
    None
}

pub mod copy {
    use std::ffi::OsString;
    use std::path::{Path, PathBuf};

    use super::Remote;

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Direction {
        Push,
        Pull,
    }

    #[derive(Clone, Debug)]
    pub struct Plan {
        pub direction: Direction,
        pub remote: Remote,
        pub names: Vec<OsString>,
        pub paths: Vec<PathBuf>,
        pub folder: PathBuf,
    }

    impl Plan {
        pub fn engine_can(&self) -> bool {
            match self.remote.never {}
        }

        pub fn leave_to_engine(&self) -> bool {
            match self.remote.never {}
        }
    }

    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    pub struct Progress {
        pub files: u64,
        pub files_total: u64,
        pub bytes: u64,
        pub bytes_total: u64,
        pub scanning: bool,
    }

    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    pub struct Copied {
        pub files: u64,
        pub bytes: u64,
    }

    pub fn refused(
        _sources: &[PathBuf],
        _destination: &Path,
        _moves: bool,
    ) -> Option<&'static str> {
        None
    }

    /// The job engine does every copy.
    pub fn plan(_sources: &[PathBuf], _destination: &Path) -> Option<Result<Plan, String>> {
        None
    }

    pub fn program() -> Option<PathBuf> {
        None
    }

    pub fn run(
        plan: &Plan,
        _program: &Path,
        _cancelled: &dyn Fn() -> bool,
        _progress: &mut dyn FnMut(Progress),
    ) -> anyhow::Result<Option<Copied>> {
        match plan.remote.never {}
    }
}
