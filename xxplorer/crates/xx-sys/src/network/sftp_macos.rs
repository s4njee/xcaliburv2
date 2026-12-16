//! The built-in SFTP filesystem uses the Linux FUSE backend.

use std::io;
use std::path::{Path, PathBuf};

use super::{Authentication, Credentials, Server};

#[derive(Clone, Debug)]
pub struct HostKey {
    endpoint: String,
    fingerprint: String,
}

impl HostKey {
    pub fn endpoint(&self) -> String {
        self.endpoint.clone()
    }

    pub fn fingerprint(&self) -> String {
        self.fingerprint.clone()
    }
}

pub struct Mount(PathBuf);

impl Mount {
    pub fn path(&self) -> &Path {
        &self.0
    }

    pub fn disconnect(self) -> io::Result<()> {
        Err(io::ErrorKind::Unsupported.into())
    }
}

pub enum Outcome {
    Mounted(Mount),
    Authentication(Authentication),
    ReviewHost(HostKey),
}

pub struct Directories {
    pub home: PathBuf,
    pub data: PathBuf,
    pub runtime: PathBuf,
}

pub fn connect(
    _: &Server,
    _: Directories,
    _: Option<Credentials>,
    _: Option<HostKey>,
) -> anyhow::Result<Outcome> {
    anyhow::bail!(
        "Built-in SFTP mounts are unavailable on macOS. Browse an existing mount instead."
    )
}
