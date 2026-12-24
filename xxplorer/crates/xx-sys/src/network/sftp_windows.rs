//! Nothing shows an SFTP folder as files on Windows yet: this has the types, and refuses.

use std::convert::Infallible;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use super::{Authentication, Credentials, Server, xs};

#[derive(Clone, Debug)]
pub struct HostKey(Infallible);

impl HostKey {
    pub fn endpoint(&self) -> String {
        match self.0 {}
    }

    pub fn fingerprint(&self) -> String {
        match self.0 {}
    }
}

pub struct Mount(Infallible);

impl Mount {
    pub fn path(&self) -> &Path {
        match self.0 {}
    }

    pub fn disconnect(self) -> io::Result<()> {
        match self.0 {}
    }
}

pub enum Outcome {
    Mounted(Mount, xs::Probe),
    Authentication(Authentication),
    ReviewHost(HostKey),
}

pub struct Directories {
    pub home: PathBuf,
    pub data: PathBuf,
    pub runtime: PathBuf,
}

/// Without SFTP a host typed alone means SMB.
pub fn answers(_server: &Server, _home: &Path, _within: Duration) -> bool {
    false
}

pub fn connect(
    _server: &Server,
    _directories: Directories,
    _credentials: Option<Credentials>,
    _accepted: Option<HostKey>,
) -> anyhow::Result<Outcome> {
    anyhow::bail!("SFTP folders aren't available on Windows yet")
}
