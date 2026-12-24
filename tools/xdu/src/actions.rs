//! What changes the disk: trash, delete and undo. Each runs on its own thread, so the browser
//! keeps drawing; one at a time.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::sync::mpsc;
use std::thread;

use anyhow::{Context, Result, bail};
use xx_du::{NodeId, ScanOptions, Tree, flags, verify};
use xx_ops::{ErasePlan, Trash, UndoHistory};

/// Something running, and where its result will arrive.
pub struct Job {
    /// Shown while it runs.
    pub label: String,
    /// It is changing the disk: leaving now would stop it half way.
    pub changing: bool,
    pub result: mpsc::Receiver<Done>,
}

pub enum Done {
    Rescanned {
        dir: PathBuf,
        tree: Box<Tree>,
    },
    Trashed {
        id: NodeId,
        result: Result<()>,
    },
    Planned {
        id: NodeId,
        plan: Result<Box<ErasePlan>>,
    },
    Erased {
        id: NodeId,
        result: Result<()>,
    },
    Undone {
        parent: PathBuf,
        result: Result<()>,
    },
}

impl Job {
    fn start(label: String, work: impl FnOnce() -> Done + Send + 'static) -> Job {
        let (send, result) = mpsc::channel();
        thread::spawn(move || send.send(work()));
        Job {
            label,
            changing: false,
            result,
        }
    }

    fn changing(self) -> Job {
        Job {
            changing: true,
            ..self
        }
    }

    pub fn rescan(dir: PathBuf, options: &ScanOptions) -> Job {
        let options = options.clone();
        Job::start("Scanning the folder again…".into(), move || {
            let cancel = Arc::new(AtomicBool::new(false));
            let tree = Box::new(xx_du::scan_path(&dir, &options, &cancel, |_, _| {}));
            Done::Rescanned { dir, tree }
        })
    }

    pub fn trash(id: NodeId, path: PathBuf, history: UndoHistory) -> Job {
        Job::start("Moving to the Trash…".into(), move || {
            let result = trash().and_then(|trash| {
                let (_, mut errors) = history.trash(&trash, &[path]);
                errors.pop().map_or(Ok(()), Err)
            });
            Done::Trashed { id, result }
        })
        .changing()
    }

    pub fn plan(id: NodeId, path: PathBuf) -> Job {
        Job::start("Looking at what would go…".into(), move || {
            Done::Planned {
                id,
                plan: ErasePlan::prepare(&path).map(Box::new),
            }
        })
    }

    pub fn erase(id: NodeId, plan: ErasePlan) -> Job {
        Job::start("Deleting…".into(), move || {
            // The question said how many items are locked. Ones locked since stay.
            let plan = match plan.locked() {
                0 => plan,
                _ => plan.unlocking(),
            };
            Done::Erased {
                id,
                result: plan.run(),
            }
        })
        .changing()
    }

    pub fn undo(parent: PathBuf, history: UndoHistory) -> Job {
        Job::start("Putting it back…".into(), move || {
            let result = trash().and_then(|trash| match history.undo(&trash)? {
                Some(_) => Ok(()),
                None => bail!("there is nothing to put back"),
            });
            Done::Undone { parent, result }
        })
        .changing()
    }
}

/// The system's Trash. The tests set `XCAL_XDU_TRASH` to a data folder of their own: on the Mac
/// the system's Trash does not follow `$HOME`.
fn trash() -> Result<Trash> {
    if let Some(own) = std::env::var_os("XCAL_XDU_TRASH").filter(|dir| !dir.is_empty()) {
        return Ok(Trash::new(Path::new(&own)));
    }
    let home = x_config::data_home_in(&x_config::process_env).context("$HOME is not set")?;
    Ok(Trash::system(&home))
}

/// Whether `id` may be trashed or deleted: it was scanned, and is still what the scan saw.
pub fn check(tree: &Tree, id: NodeId) -> Result<()> {
    if tree.flags(id) & flags::SKIPPED != 0 {
        bail!("it was not scanned, so what is in it is unknown; open it and press r first");
    }
    verify::check(tree, id).context("press r to scan this folder again")
}

/// The folder's modified time on disk now, after we took something out of it.
pub fn modified(dir: &Path) -> Option<i64> {
    use std::os::unix::fs::MetadataExt;
    Some(std::fs::symlink_metadata(dir).ok()?.mtime())
}
