//! Journaled recursive permission and ownership changes (plan §6.5 "Chmod/Chown (recursive)").
//!
//! The plan (every entry with the attributes it had when planned) is durable before the first
//! change. Each entry is then changed through a handle pinned beneath the root (no symlinks,
//! no other filesystems) and recorded. After a crash, an entry that already shows the target
//! attributes on the same inode counts as done; an entry that changed in any other way fails
//! and can be retried (re-reading its current state) or skipped.

use std::ffi::OsStr;
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufRead, BufReader, Seek, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

use anyhow::{Context, bail, ensure};
use rustix::fs::OFlags;
use serde::{Deserialize, Serialize};

use crate::mutations::{AttributeEdit, EntryAttributes, open_descendant, plan_attributes};
use crate::tree::Bytes;

const VERSION: u8 = 1;
/// Journal file names start with this, so transfer recovery doesn't try to read them.
pub const PREFIX: &str = "attr-";

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Planned {
    /// Relative to the root; empty for the root itself.
    relative: Bytes,
    before: EntryAttributes,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Plan {
    version: u8,
    root: Bytes,
    edit: AttributeEdit,
    /// Children first (deepest last planned, applied first), the root last.
    entries: Vec<Planned>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "record", rename_all = "snake_case")]
enum Record {
    Plan {
        plan: Plan,
    },
    Done {
        index: usize,
    },
    Failed {
        index: usize,
        error: String,
    },
    Retry {
        index: usize,
        before: EntryAttributes,
    },
    Skipped {
        index: usize,
    },
    Finished,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum State {
    #[default]
    Pending,
    Done,
    Failed,
    Skipped,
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

pub struct AttributeJob {
    /// Before `journal`, so it is unregistered before the descriptor closes.
    _lock: crate::lock::JournalLock,
    journal: File,
    path: PathBuf,
    plan: Plan,
    states: Vec<State>,
    finished: bool,
}

impl AttributeJob {
    /// Plan the change below `root` (which must still match `expected`) and make the plan
    /// durable before touching anything.
    pub fn create(
        job_dir: &Path,
        root: &Path,
        expected: EntryAttributes,
        edit: AttributeEdit,
    ) -> anyhow::Result<Self> {
        edit.validate()?;
        xx_core::shares::refuse_writes(root)?;
        let handle = expected.open_current(root)?;
        ensure!(handle.metadata()?.is_dir(), "Expected a folder");
        let mut entries: Vec<Planned> = plan_attributes(&handle)?
            .into_iter()
            .rev()
            .map(|(relative, before)| Planned {
                relative: Bytes(relative),
                before,
            })
            .collect();
        entries.push(Planned {
            relative: Bytes(PathBuf::new()),
            before: expected,
        });
        let plan = Plan {
            version: VERSION,
            root: Bytes(root.to_path_buf()),
            edit,
            entries,
        };
        fs::DirBuilder::new()
            .mode(0o700)
            .recursive(true)
            .create(job_dir)?;
        let file = tempfile::Builder::new()
            .prefix(PREFIX)
            .suffix(".jsonl")
            .tempfile_in(job_dir)?;
        let lock = crate::lock::JournalLock::acquire(file.as_file())?;
        let (journal, path) = file.keep()?;
        let states = vec![State::Pending; plan.entries.len()];
        let mut job = Self {
            _lock: lock,
            journal,
            path,
            plan: plan.clone(),
            states,
            finished: false,
        };
        job.save(&Record::Plan { plan })?;
        File::open(job_dir)?.sync_all()?;
        Ok(job)
    }

    /// Reopen an interrupted job (a torn last line is dropped).
    pub fn open(path: &Path) -> anyhow::Result<Self> {
        let mut journal = OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(OFlags::NOFOLLOW.bits() as i32)
            .open(path)?;
        let lock = crate::lock::JournalLock::acquire(&journal)?;
        let mut reader = BufReader::new(&journal);
        let mut line = Vec::new();
        ensure!(
            reader.read_until(b'\n', &mut line)? > 0 && line.ends_with(b"\n"),
            "Missing job plan"
        );
        let Record::Plan { mut plan } = serde_json::from_slice(&line)? else {
            bail!("Not an attribute job");
        };
        ensure!(plan.version == VERSION, "Unsupported journal version");
        let mut states = vec![State::Pending; plan.entries.len()];
        let mut finished = false;
        let mut valid = line.len() as u64;
        loop {
            line.clear();
            if reader.read_until(b'\n', &mut line)? == 0 || !line.ends_with(b"\n") {
                break;
            }
            let record: Record = serde_json::from_slice(&line)?;
            let len = states.len();
            let state = |i: usize| -> anyhow::Result<usize> {
                ensure!(i < len, "Invalid journal item");
                Ok(i)
            };
            match record {
                Record::Done { index } => states[state(index)?] = State::Done,
                Record::Failed { index, .. } => states[state(index)?] = State::Failed,
                Record::Skipped { index } => states[state(index)?] = State::Skipped,
                Record::Retry { index, before } => {
                    states[state(index)?] = State::Pending;
                    plan.entries[index].before = before;
                }
                Record::Finished => finished = true,
                Record::Plan { .. } => bail!("Unexpected plan"),
            }
            valid += line.len() as u64;
        }
        if valid != journal.metadata()?.len() {
            journal.set_len(valid)?;
            journal.sync_data()?;
        }
        journal.seek(io::SeekFrom::End(0))?;
        Ok(Self {
            _lock: lock,
            journal,
            path: path.to_path_buf(),
            plan,
            states,
            finished,
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn root(&self) -> &Path {
        &self.plan.root.0
    }

    pub fn item_count(&self) -> usize {
        self.plan.entries.len()
    }

    fn entry_path(&self, index: usize) -> PathBuf {
        let rel = &self.plan.entries[index].relative.0;
        if rel.as_os_str().is_empty() {
            self.plan.root.0.clone()
        } else {
            self.plan.root.0.join(rel)
        }
    }

    fn open_root(&self) -> io::Result<File> {
        use rustix::fs::{CWD, Mode, openat};
        let root = self.plan.entries.last().expect("plan has a root").before;
        let file: File = openat(
            CWD,
            &self.plan.root.0,
            OFlags::PATH | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::DIRECTORY,
            Mode::empty(),
        )?
        .into();
        let now = EntryAttributes::from(&file.metadata()?);
        if (now.identity.0, now.identity.1) != (root.identity.0, root.identity.1) {
            return Err(io::Error::other("The folder was replaced"));
        }
        Ok(file)
    }

    fn open_entry(&self, root: &File, index: usize) -> io::Result<File> {
        let rel = &self.plan.entries[index].relative.0;
        if rel.as_os_str().is_empty() {
            return root.try_clone();
        }
        open_descendant(root, rel).map_err(Into::into)
    }

    /// Apply the remaining entries. `progress(done, total)` may return an error to stop
    /// (cancel); the journal keeps what was done.
    pub fn run(
        &mut self,
        mut progress: impl FnMut(usize, usize) -> io::Result<()>,
    ) -> anyhow::Result<AttributeOutcome> {
        let mut outcome = self.outcome();
        if self.finished {
            return Ok(outcome);
        }
        let root = self.open_root()?;
        let total = self.states.len();
        let edit = self.plan.edit;
        for index in 0..total {
            if self.states[index] != State::Pending {
                continue;
            }
            progress(outcome.updated + outcome.skipped, total)?;
            let before = self.plan.entries[index].before;
            let result = (|| -> io::Result<()> {
                let file = self.open_entry(&root, index)?;
                let now = EntryAttributes::from(&file.metadata()?);
                if edit.applied(before, now) {
                    return Ok(()); // done before an interruption
                }
                if now != before {
                    return Err(io::Error::other("Item changed after planning"));
                }
                edit.apply(&file, before)
            })();
            match result {
                Ok(()) => {
                    self.record(Record::Done { index })?;
                    outcome.updated += 1;
                }
                Err(error) => {
                    let error = error.to_string();
                    self.record(Record::Failed {
                        index,
                        error: error.clone(),
                    })?;
                    outcome.failed.push(AttributeFailure {
                        index,
                        path: self.entry_path(index),
                        error,
                    });
                }
            }
        }
        if outcome.failed.is_empty() {
            self.record(Record::Finished)?;
        }
        Ok(outcome)
    }

    fn outcome(&self) -> AttributeOutcome {
        AttributeOutcome {
            updated: self.states.iter().filter(|s| **s == State::Done).count(),
            skipped: self.states.iter().filter(|s| **s == State::Skipped).count(),
            failed: Vec::new(),
        }
    }

    /// Try a failed entry again with its current attributes (the user saw the failure and
    /// chose to go ahead).
    pub fn retry(&mut self, index: usize) -> anyhow::Result<()> {
        ensure!(
            self.states.get(index) == Some(&State::Failed),
            "Only failed items can be retried"
        );
        let root = self.open_root()?;
        let file = self
            .open_entry(&root, index)
            .with_context(|| format!("Opening {}", self.entry_path(index).display()))?;
        let before = EntryAttributes::from(&file.metadata()?);
        self.record(Record::Retry { index, before })?;
        self.plan.entries[index].before = before;
        Ok(())
    }

    /// Entries that failed in the last run (to retry or skip).
    pub fn failed_indexes(&self) -> Vec<usize> {
        (0..self.states.len())
            .filter(|i| self.states[*i] == State::Failed)
            .collect()
    }

    pub fn skip(&mut self, index: usize) -> anyhow::Result<()> {
        ensure!(
            matches!(self.states.get(index), Some(State::Failed | State::Pending)),
            "Item already finished"
        );
        self.record(Record::Skipped { index })
    }

    /// Stop here: what's done stays done, the rest is left as it is.
    pub fn discard(&mut self) -> anyhow::Result<()> {
        if !self.finished {
            self.record(Record::Finished)?;
        }
        Ok(())
    }

    fn record(&mut self, record: Record) -> anyhow::Result<()> {
        self.save(&record)?;
        match record {
            Record::Done { index } => self.states[index] = State::Done,
            Record::Failed { index, .. } => self.states[index] = State::Failed,
            Record::Skipped { index } => self.states[index] = State::Skipped,
            Record::Retry { index, .. } => self.states[index] = State::Pending,
            Record::Finished => self.finished = true,
            Record::Plan { .. } => {}
        }
        Ok(())
    }

    fn save(&mut self, record: &Record) -> anyhow::Result<()> {
        let mut bytes = serde_json::to_vec(record)?;
        bytes.push(b'\n');
        let start = self.journal.stream_position()?;
        if let Err(e) = self
            .journal
            .write_all(&bytes)
            .and_then(|()| self.journal.sync_data())
        {
            let _ = self.journal.set_len(start);
            let _ = self.journal.seek(io::SeekFrom::Start(start));
            return Err(anyhow::Error::new(e).context("Writing the attribute journal failed"));
        }
        Ok(())
    }
}

/// Unfinished attribute jobs (for "Resume / Discard" after a restart).
pub fn pending_attribute_jobs(job_dir: &Path) -> Vec<PendingAttributeJob> {
    let Ok(rd) = fs::read_dir(job_dir) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for e in rd.flatten() {
        let path = e.path();
        let is_attr = path
            .file_name()
            .is_some_and(|n| n.as_bytes().starts_with(PREFIX.as_bytes()))
            && path.extension() == Some(OsStr::new("jsonl"));
        if is_attr
            && let Ok(job) = AttributeJob::open(&path)
            && !job.finished
        {
            out.push(PendingAttributeJob {
                journal: path,
                root: job.plan.root.0.clone(),
                done: job.outcome().updated,
                items: job.item_count(),
            });
        }
    }
    out.sort_by(|a, b| a.journal.cmp(&b.journal));
    out
}
