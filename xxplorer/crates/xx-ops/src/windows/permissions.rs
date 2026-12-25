//! Owners, permission bits and the administrator helper belong to Linux and the Mac. Windows has
//! access lists instead, which nothing here changes yet: these say so, under the names the shell
//! uses. What is changed under those names is a file's Windows attributes, by the jobs of
//! [`attributes`].

use std::ffi::OsStr;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use anyhow::{Context, bail};
use std::os::windows::fs::MetadataExt;

use super::Dir;
use super::attributes::{self, AttributeCheckpoint, AttributePatch};
use crate::JobControl;

fn changed() -> io::Error {
    io::Error::other("The item changed after it was opened here")
}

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
    /// Windows' own: read-only, hidden and so on.
    pub attributes: u32,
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
            attributes: meta.file_attributes(),
        }
    }
}

impl EntryAttributes {
    /// Set the attributes in `mask` to `desired` on the item itself, if it still has the ones
    /// known here.
    pub fn set(self, path: &Path, mask: u32, desired: u32) -> io::Result<Self> {
        let (parent, name) = parent_of(path)?;
        let before = self.unchanged(&parent, name)?;
        parent.0.update_attributes(
            name,
            AttributePatch::from_bits(mask, desired)?,
            self.attributes & mask,
            |now| {
                if (now.file_id, now.created) == (before.file_id, before.created) {
                    Ok(())
                } else {
                    Err(changed())
                }
            },
        )?;
        Ok(Self::from(&fs::symlink_metadata(path)?))
    }

    fn unchanged(self, parent: &Dir, name: &OsStr) -> io::Result<xx_winapi::file_identity::Stamp> {
        let stamp = parent.0.observe_attributes(name)?;
        if stamp.attributes != self.attributes {
            return Err(changed());
        }
        Ok(stamp)
    }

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
    Permissions {
        mask: u32,
        mode: u32,
    },
    Ownership {
        uid: Option<u32>,
        gid: Option<u32>,
    },
    /// Of the folder and what is in it: see [`AttributePatch::from_bits`].
    Windows {
        mask: u32,
        desired: u32,
    },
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

pub fn pending_attribute_jobs(job_dir: &Path) -> Vec<PendingAttributeJob> {
    let pending =
        Dir::open_absolute(job_dir).and_then(|jobs| attributes::pending_attribute_jobs(&jobs));
    // One that another window works on, or that is damaged, isn't offered.
    (pending
        .map(|jobs| jobs.pending)
        .unwrap_or_default()
        .into_iter())
    .map(|job| PendingAttributeJob {
        journal: job_dir.join(&job.name),
        root: job.root_hint,
        done: job.outcome.applied + job.outcome.skipped,
        items: job.items,
    })
    .collect()
}

/// The [`attributes::AttributeJob`] of a folder and what is in it, by the paths the shell uses.
pub struct AttributeJob {
    job: attributes::AttributeJob,
    path: PathBuf,
    root: PathBuf,
}

impl AttributeJob {
    pub fn create(
        job_dir: &Path,
        root: &Path,
        expected: EntryAttributes,
        edit: AttributeChange,
    ) -> anyhow::Result<Self> {
        let AttributeChange::Windows { mask, desired } = edit else {
            return Err(unsupported().into());
        };
        let (parent, name) = parent_of(root)?;
        expected.unchanged(&parent, name)?;
        fs::create_dir_all(job_dir)?;
        // An existing name is refused.
        let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH);
        let file = format!(
            "attr-{:x}-{}.jsonl",
            now.unwrap_or_default().as_nanos(),
            std::process::id()
        );
        let job = attributes::AttributeJob::create(
            &Dir::open_absolute(job_dir)?,
            &file,
            &parent,
            name,
            AttributePatch::from_bits(mask, desired)?,
        )?;
        Ok(Self {
            job,
            path: job_dir.join(file),
            root: root.to_owned(),
        })
    }

    pub fn open(path: &Path) -> anyhow::Result<Self> {
        let (jobs, name) = parent_of(path)?;
        let name = name.to_str().context("Not an attribute job")?;
        let job = attributes::AttributeJob::open(&jobs, name)?;
        Ok(Self {
            root: job.root_hint(),
            job,
            path: path.to_owned(),
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn item_count(&self) -> usize {
        self.job.item_count()
    }

    pub fn run(
        &mut self,
        mut progress: impl FnMut(usize, usize) -> io::Result<()>,
    ) -> anyhow::Result<AttributeOutcome> {
        let total = self.job.item_count();
        let outcome = self.job.run(|at| match at {
            AttributeCheckpoint::Before { index } => progress(index, total),
            AttributeCheckpoint::Applied { .. } => Ok(()),
        })?;
        let folder = self.root.parent().unwrap_or(&self.root);
        Ok(AttributeOutcome {
            updated: outcome.applied,
            skipped: outcome.skipped,
            failed: (outcome.failed.into_iter())
                .map(|failure| AttributeFailure {
                    index: failure.index,
                    path: folder.join(failure.path),
                    error: failure.error,
                })
                .collect(),
        })
    }

    pub fn retry(&mut self, index: usize) -> anyhow::Result<()> {
        Ok(self.job.retry(index)?)
    }

    pub fn failed_indexes(&self) -> Vec<usize> {
        let failed = self.job.outcome().failed;
        failed.into_iter().map(|failure| failure.index).collect()
    }

    pub fn skip(&mut self, index: usize) -> anyhow::Result<()> {
        Ok(self.job.skip(index)?)
    }

    pub fn discard(&mut self) -> anyhow::Result<()> {
        if self.job.outcome().finished {
            return Ok(());
        }
        Ok(self.job.discard()?)
    }
}

fn parent_of(path: &Path) -> io::Result<(Dir, &OsStr)> {
    let (Some(parent), Some(name)) = (path.parent(), path.file_name()) else {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "A drive has no attributes of its own",
        ));
    };
    Ok((Dir::open_absolute(parent)?, name))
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
