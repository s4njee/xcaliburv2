//! Owners, permission bits and the administrator helper belong to Linux and the Mac. Windows has
//! access lists instead, which nothing here changes yet: these say so, under the names the shell
//! uses. A file's Windows attributes are in [`attributes`](super::attributes).

use std::ffi::OsStr;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use anyhow::bail;

use crate::JobControl;

fn unsupported() -> io::Error {
    io::Error::new(
        io::ErrorKind::Unsupported,
        "Permissions can't be changed on Windows yet",
    )
}

/// What Properties shows of an item. The bits are only what Windows itself says: whether it may
/// be written.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EntryAttributes {
    pub mode: u32,
    pub uid: u32,
    pub gid: u32,
}

impl From<&fs::Metadata> for EntryAttributes {
    fn from(meta: &fs::Metadata) -> Self {
        // The kind of item is part of the mode, as on Unix.
        let kind = match meta.file_type() {
            kind if kind.is_symlink() => 0o120000,
            kind if kind.is_dir() => 0o040000,
            _ => 0o100000,
        };
        let access = if meta.permissions().readonly() {
            0o444
        } else {
            0o666
        };
        Self {
            mode: kind | access,
            uid: 0,
            gid: 0,
        }
    }
}

impl EntryAttributes {
    pub fn chmod(self, _path: &Path, _mode: u32) -> io::Result<Self> {
        Err(unsupported())
    }

    pub fn chown(self, _path: &Path, _uid: Option<u32>, _gid: Option<u32>) -> io::Result<Self> {
        Err(unsupported())
    }

    pub fn permission_edit(self, mode: u32) -> AttributeChange {
        AttributeChange::Permissions { mask: 0, mode }
    }

    pub fn chmod_recursive(self, _path: &Path, _mode: u32) -> io::Result<AttributeReport> {
        Err(unsupported())
    }

    pub fn chown_recursive(
        self,
        _path: &Path,
        _uid: Option<u32>,
        _gid: Option<u32>,
    ) -> io::Result<AttributeReport> {
        Err(unsupported())
    }
}

#[derive(Clone, Debug)]
pub struct AttributeReport {
    pub root: EntryAttributes,
    pub updated: usize,
    pub failed: usize,
    pub first_error: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AttributeChange {
    Permissions { mask: u32, mode: u32 },
    Ownership { uid: Option<u32>, gid: Option<u32> },
}

#[derive(Debug, Clone)]
pub struct AttributeFailure {
    pub index: usize,
    pub path: PathBuf,
    pub error: String,
}

#[derive(Debug, Default)]
pub struct AttributeOutcome {
    pub updated: usize,
    pub skipped: usize,
    pub failed: Vec<AttributeFailure>,
}

#[derive(Debug, Clone)]
pub struct PendingAttributeJob {
    pub journal: PathBuf,
    pub root: PathBuf,
    pub done: usize,
    pub items: usize,
}

pub fn pending_attribute_jobs(_job_dir: &Path) -> Vec<PendingAttributeJob> {
    Vec::new()
}

/// There is none of these.
pub enum AttributeJob {}

impl AttributeJob {
    pub fn create(
        _job_dir: &Path,
        _root: &Path,
        _expected: EntryAttributes,
        _edit: AttributeChange,
    ) -> anyhow::Result<Self> {
        Err(unsupported().into())
    }

    pub fn open(_path: &Path) -> anyhow::Result<Self> {
        Err(unsupported().into())
    }

    pub fn path(&self) -> &Path {
        match *self {}
    }

    pub fn root(&self) -> &Path {
        match *self {}
    }

    pub fn item_count(&self) -> usize {
        match *self {}
    }

    pub fn run(
        &mut self,
        _progress: impl FnMut(usize, usize) -> io::Result<()>,
    ) -> anyhow::Result<AttributeOutcome> {
        match *self {}
    }

    pub fn retry(&mut self, _index: usize) -> anyhow::Result<()> {
        match *self {}
    }

    pub fn failed_indexes(&self) -> Vec<usize> {
        match *self {}
    }

    pub fn skip(&mut self, _index: usize) -> anyhow::Result<()> {
        match *self {}
    }

    pub fn discard(&mut self) -> anyhow::Result<()> {
        match *self {}
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AdminItem(PathBuf);

impl AdminItem {
    pub fn of(path: &Path) -> anyhow::Result<Self> {
        Ok(Self(path.to_owned()))
    }

    pub fn folder(path: &Path) -> anyhow::Result<Self> {
        Ok(Self(path.to_owned()))
    }

    pub fn path(&self) -> &Path {
        &self.0
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AdminName;

impl AdminName {
    pub fn new(_name: &OsStr) -> Self {
        Self
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AdminRequest {
    Copy {
        items: Vec<AdminItem>,
        to: AdminItem,
    },
    Move {
        items: Vec<AdminItem>,
        to: AdminItem,
    },
    Rename {
        item: AdminItem,
        name: AdminName,
    },
    Delete {
        items: Vec<AdminItem>,
    },
    NewFolder {
        within: AdminItem,
        name: AdminName,
    },
    Permissions {
        item: AdminItem,
        mask: u32,
        mode: u32,
        inside: bool,
    },
    Owner {
        item: AdminItem,
        uid: Option<u32>,
        gid: Option<u32>,
        inside: bool,
    },
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AdminReport {
    pub done: usize,
    pub errors: Vec<String>,
}

/// Never: nothing is offered as administrator on Windows.
pub fn admin_available() -> bool {
    false
}

pub fn run_as_admin(
    _request: &AdminRequest,
    _control: &JobControl,
    _started: impl FnOnce(),
) -> anyhow::Result<Option<AdminReport>> {
    bail!("Trying again as administrator isn't available on Windows")
}
