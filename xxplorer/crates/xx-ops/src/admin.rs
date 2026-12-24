//! File operations as administrator on Linux (PLAN-ADMIN). A file operation that was refused
//! can be tried again by `xxplorer-admin-helper`, which pkexec runs as root once the owner has
//! typed the password. This module is what the helper may do, and all it may do:
//!
//! - [`AdminRequest`] has the eight changes there are. No program is run, and nothing else is
//!   read from the user, their environment or their settings.
//! - Paths are absolute and plain. `/proc`, `/sys` and `/dev` are refused, and so are changes to
//!   the root folder's own entries (`/usr`, `/etc`) as a whole.
//! - No symbolic link is followed on the way to an item. What was asked for is checked against
//!   the device and inode xxplorer saw, so an item swapped while the password was typed is left.
//! - Nothing is overwritten. Copies and moves go through the same journal and stages as
//!   xxplorer's own, in a folder only root can read.
//! - A copy never carries set-user-ID, set-group-ID or file capabilities to where root owns it,
//!   and a permission change never adds the first two.
//! - Each change is logged before it starts and when it ends. If it can't be logged, it isn't
//!   made.

mod client;
mod helper;

use std::ffi::OsStr;
use std::fs;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Component, Path, PathBuf};

use anyhow::{Context, bail, ensure};
use serde::{Deserialize, Serialize};

pub use client::{admin_available, run_as_admin};
pub use helper::admin_helper_main;

use crate::tree::{Bytes, Elevated};
use crate::{EntryAttributes, ErasePlan, Job, JobControl, Transfer, pending_jobs};

/// Where the helper is installed (`scripts/install-admin-helper.sh`); its polkit action names
/// the same path.
const HELPER: &str = "/usr/lib/xxplorer/xxplorer-admin-helper";
/// The helper won't do what it was asked.
const REFUSED_REQUEST: i32 = 2;
/// What the helper says once polkit has let it start. Its report follows.
const STARTED: &str = "started";
/// The longest request the helper reads.
const REQUEST_MAX: u64 = 4 << 20;

/// An item as xxplorer saw it when the change was asked for.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdminItem {
    path: Bytes,
    device: u64,
    inode: u64,
}

impl AdminItem {
    /// `path` with the links on the way to it resolved, but not a link it is itself.
    pub fn of(path: &Path) -> anyhow::Result<Self> {
        let parent = path.parent().context("The root folder can't be changed")?;
        let name = path.file_name().context("The path has no name")?;
        let path = parent.canonicalize()?.join(name);
        let metadata = fs::symlink_metadata(&path)?;
        Ok(Self {
            path: Bytes(path),
            device: metadata.dev(),
            inode: metadata.ino(),
        })
    }

    /// A folder to put something in, with a link to it resolved.
    pub fn folder(path: &Path) -> anyhow::Result<Self> {
        let path = path.canonicalize()?;
        let metadata = fs::symlink_metadata(&path)?;
        Ok(Self {
            path: Bytes(path),
            device: metadata.dev(),
            inode: metadata.ino(),
        })
    }

    pub fn path(&self) -> &Path {
        &self.path.0
    }

    fn current(&self) -> anyhow::Result<fs::Metadata> {
        // Opened without following any link, so this can't be another item with the same path.
        let parent = self.path().parent().unwrap_or(self.path());
        crate::tree::Dir::open_absolute(parent)?;
        let metadata = fs::symlink_metadata(self.path())
            .with_context(|| format!("Opening {}", self.path().display()))?;
        ensure!(
            (metadata.dev(), metadata.ino()) == (self.device, self.inode),
            "{} changed since it was asked for",
            self.path().display()
        );
        Ok(metadata)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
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
    /// For good: root's Trash would be out of reach.
    Delete {
        items: Vec<AdminItem>,
    },
    NewFolder {
        within: AdminItem,
        name: AdminName,
    },
    /// `mask` has the bits to change, so everything inside keeps its others.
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

/// One file name, in bytes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdminName(Bytes);

impl AdminName {
    pub fn new(name: &OsStr) -> Self {
        Self(Bytes(name.into()))
    }

    fn checked(&self) -> anyhow::Result<&OsStr> {
        let name = self.0.0.as_os_str();
        let bytes = name.as_bytes();
        ensure!(
            !bytes.is_empty()
                && bytes.len() <= 255
                && !matches!(bytes, b"." | b"..")
                && !bytes.iter().any(|b| matches!(b, 0 | b'/')),
            "{name:?} isn't a file name"
        );
        Ok(name)
    }
}

/// What came of a request. Answered as JSON on the helper's output.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdminReport {
    pub done: usize,
    pub errors: Vec<String>,
}

const REFUSED: [&str; 3] = ["/proc", "/sys", "/dev"];

fn plain(path: &Path) -> anyhow::Result<()> {
    let bytes = path.as_os_str().as_bytes();
    ensure!(
        path.is_absolute() && !bytes.contains(&0),
        "{path:?} isn't a full path"
    );
    ensure!(
        path.components()
            .all(|part| matches!(part, Component::RootDir | Component::Normal(_)))
            // `components` tidies away `//`, a last `/` and `/./`.
            && path.components().collect::<PathBuf>().as_os_str() == path.as_os_str(),
        "{path:?} isn't a plain path"
    );
    for refused in REFUSED {
        ensure!(
            !path.starts_with(refused),
            "Nothing in {refused} is touched as administrator"
        );
    }
    Ok(())
}

/// An item that is changed itself, not only read or written into.
fn changeable(path: &Path) -> anyhow::Result<()> {
    plain(path)?;
    ensure!(
        path.components().count() > 2,
        "{} belongs to the system and isn't changed as a whole",
        path.display()
    );
    Ok(())
}

impl AdminRequest {
    /// Refuse what the helper never does, before anything is looked at.
    pub fn check(&self) -> anyhow::Result<()> {
        let some = |items: &[AdminItem]| {
            ensure!(!items.is_empty(), "There is nothing to do");
            Ok(())
        };
        match self {
            Self::Copy { items, to } => {
                some(items)?;
                items.iter().try_for_each(|item| plain(item.path()))?;
                plain(to.path())
            }
            Self::Move { items, to } => {
                some(items)?;
                items.iter().try_for_each(|item| changeable(item.path()))?;
                plain(to.path())
            }
            Self::Rename { item, name } => {
                changeable(item.path())?;
                name.checked().map(drop)
            }
            Self::Delete { items } => {
                some(items)?;
                items.iter().try_for_each(|item| changeable(item.path()))
            }
            Self::NewFolder { within, name } => {
                plain(within.path())?;
                plain(&within.path().join(name.checked()?))
            }
            Self::Permissions {
                item, mask, mode, ..
            } => {
                changeable(item.path())?;
                ensure!(
                    mask & !0o7777 == 0 && mode & mask & 0o6000 == 0,
                    "A program can't be made to run as another user"
                );
                Ok(())
            }
            Self::Owner { item, uid, gid, .. } => {
                changeable(item.path())?;
                ensure!(
                    (uid.is_some() || gid.is_some())
                        && *uid != Some(u32::MAX)
                        && *gid != Some(u32::MAX),
                    "Invalid owner or group"
                );
                Ok(())
            }
        }
    }

    /// For the log, a line for each item. `Debug` writes line breaks in names as `\n`.
    fn describe(&self) -> Vec<String> {
        let each = |items: &[AdminItem], text: &dyn Fn(&Path) -> String| {
            items.iter().map(|item| text(item.path())).collect()
        };
        let all = |inside: &bool| {
            if *inside {
                " and everything inside"
            } else {
                ""
            }
        };
        match self {
            Self::Copy { items, to } => {
                each(items, &|item| format!("copy {item:?} into {:?}", to.path()))
            }
            Self::Move { items, to } => {
                each(items, &|item| format!("move {item:?} into {:?}", to.path()))
            }
            Self::Rename { item, name } => {
                vec![format!("rename {:?} to {:?}", item.path(), name.0.0)]
            }
            Self::Delete { items } => each(items, &|item| format!("delete {item:?}")),
            Self::NewFolder { within, name } => {
                vec![format!("make folder {:?} in {:?}", name.0.0, within.path())]
            }
            Self::Permissions {
                item,
                mask,
                mode,
                inside,
            } => vec![format!(
                "set permissions {:04o} (of {mask:04o}) on {:?}{}",
                mode & mask,
                item.path(),
                all(inside)
            )],
            Self::Owner {
                item,
                uid,
                gid,
                inside,
            } => {
                let id = |id: &Option<u32>| id.map_or("unchanged".into(), |id| id.to_string());
                vec![format!(
                    "set owner {} and group {} on {:?}{}",
                    id(uid),
                    id(gid),
                    item.path(),
                    all(inside)
                )]
            }
        }
    }

    /// Make the change. `jobs` is a folder only the helper's user can use, for the journals.
    pub fn run(
        &self,
        jobs: &Path,
        control: &JobControl,
        log: &mut dyn FnMut(&str) -> io::Result<()>,
    ) -> AdminReport {
        let what = self.describe();
        let refused = |error: anyhow::Error| AdminReport {
            done: 0,
            errors: vec![format!("{error:#}")],
        };
        if let Err(error) = self.check() {
            for line in &what {
                let _ = log(&format!("refused: {line}"));
            }
            return refused(error);
        }
        let logged = (what.iter()).try_for_each(|line| log(&format!("starting: {line}")));
        if let Err(error) = logged {
            return refused(
                anyhow::Error::from(error)
                    .context("The change couldn't be logged, so nothing was done"),
            );
        }
        let report = self.change(jobs, control).unwrap_or_else(refused);
        for error in &report.errors {
            let _ = log(&format!("failed: {error:?}"));
        }
        let _ = log(&format!(
            "finished: {} done, {} failed",
            report.done,
            report.errors.len()
        ));
        report
    }

    fn change(&self, jobs: &Path, control: &JobControl) -> anyhow::Result<AdminReport> {
        let mode = match self {
            Self::Copy { .. } => Elevated::Copy,
            _ => Elevated::Move,
        };
        let _as_root = mode.begin();
        match self {
            Self::Copy { items, to } | Self::Move { items, to } => {
                to.current()?;
                let paths = current_paths(items)?;
                let transfer = match self {
                    Self::Copy { .. } => Transfer::Copy,
                    _ => Transfer::Move,
                };
                transfer_all(
                    Job::create(jobs, &paths, to.path(), transfer, |_| check(control))?,
                    control,
                )
            }
            Self::Rename { item, name } => {
                item.current()?;
                let parent = item.path().parent().context("Missing parent folder")?;
                let names = [(item.path().to_owned(), name.checked()?.to_owned())];
                transfer_all(
                    Job::rename(jobs, parent, &names, |_| check(control))?,
                    control,
                )
            }
            Self::Delete { items } => {
                let mut report = AdminReport::default();
                for item in items {
                    let deleted = check(control).map_err(Into::into).and_then(|()| {
                        item.current()?;
                        ErasePlan::prepare_with(item.path(), control)?.run_with(control, &mut || {})
                    });
                    match deleted {
                        Ok(()) => report.done += 1,
                        Err(error) => report
                            .errors
                            .push(format!("{}: {error:#}", item.path().display())),
                    }
                }
                Ok(report)
            }
            Self::NewFolder { within, name } => {
                within.current()?;
                crate::make_folder(within.path(), name.checked()?)?;
                Ok(AdminReport {
                    done: 1,
                    errors: Vec::new(),
                })
            }
            Self::Permissions {
                item,
                mask,
                mode,
                inside,
            } => {
                let now = EntryAttributes::from(&item.current()?);
                let mode = (now.mode & !mask & 0o7777) | (mode & mask);
                if *inside {
                    changed(now.chmod_recursive(item.path(), mode)?)
                } else {
                    now.chmod(item.path(), mode)?;
                    Ok(AdminReport {
                        done: 1,
                        errors: Vec::new(),
                    })
                }
            }
            Self::Owner {
                item,
                uid,
                gid,
                inside,
            } => {
                let now = EntryAttributes::from(&item.current()?);
                if *inside {
                    changed(now.chown_recursive(item.path(), *uid, *gid)?)
                } else {
                    now.chown(item.path(), *uid, *gid)?;
                    Ok(AdminReport {
                        done: 1,
                        errors: Vec::new(),
                    })
                }
            }
        }
    }
}

fn check(control: &JobControl) -> io::Result<()> {
    control.check()
}

fn current_paths(items: &[AdminItem]) -> anyhow::Result<Vec<PathBuf>> {
    (items.iter())
        .map(|item| item.current().map(|_| item.path().to_owned()))
        .collect()
}

fn changed(report: crate::AttributeReport) -> anyhow::Result<AdminReport> {
    let mut errors: Vec<_> = report.first_error.into_iter().collect();
    if report.failed > 1 {
        errors.push(format!("{} more failed", report.failed - 1));
    }
    Ok(AdminReport {
        done: report.updated,
        errors,
    })
}

/// Run `job`, and leave nothing half done: there is nobody to ask about a taken name, and no
/// later Retry, so what didn't finish is taken back.
fn transfer_all(mut job: Job, control: &JobControl) -> anyhow::Result<AdminReport> {
    let journal = job.path().to_owned();
    let outcome = job.run(|_| check(control));
    let mut report = AdminReport::default();
    match outcome {
        Ok(outcome) => {
            report.done = outcome.completed;
            report
                .errors
                .extend(outcome.errors.into_iter().map(|error| {
                    let at = error.destination.display();
                    if error.conflict {
                        format!("{at}: something is already there")
                    } else {
                        format!("{at}: {:#}", error.error)
                    }
                }));
        }
        Err(error) => report.errors.push(format!("{error:#}")),
    }
    settle(job, &mut report.errors);
    // Kept when it is still needed to put something right.
    if report.errors.is_empty() || !is_pending(&journal) {
        let _ = fs::remove_file(&journal);
    }
    Ok(report)
}

/// Take back what a job left unfinished, or finish it where the source is already going.
fn settle(mut job: Job, errors: &mut Vec<String>) {
    if job.discard().is_err()
        && let Err(error) = job.run(|_| Ok(()))
    {
        errors.push(format!("Recovering: {error:#}"));
    }
}

fn is_pending(journal: &Path) -> bool {
    let folder = journal.parent().unwrap_or(journal);
    pending_jobs(folder)
        .iter()
        .any(|job| job.journal == journal)
}

/// Put right what a helper that was stopped left behind, before anything new.
fn recover(jobs: &Path) -> anyhow::Result<()> {
    let _as_root = Elevated::Move.begin();
    let mut errors = Vec::new();
    for pending in pending_jobs(jobs) {
        settle(Job::open(&pending.journal)?, &mut errors);
        if !is_pending(&pending.journal) {
            let _ = fs::remove_file(&pending.journal);
        }
    }
    if let Some(error) = errors.first() {
        bail!("{error}");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::{PermissionsExt, symlink};

    use super::*;

    struct Fixture {
        _temp: tempfile::TempDir,
        root: PathBuf,
        jobs: PathBuf,
        log: Vec<String>,
    }

    fn fixture() -> Fixture {
        let temp = crate::test_tempdir();
        let root = temp.path().join("root");
        let jobs = temp.path().join("jobs");
        fs::create_dir(&root).unwrap();
        fs::create_dir(&jobs).unwrap();
        fs::create_dir(root.join("to")).unwrap();
        Fixture {
            _temp: temp,
            root,
            jobs,
            log: Vec::new(),
        }
    }

    impl Fixture {
        fn file(&self, name: &str, mode: u32) -> PathBuf {
            let path = self.root.join(name);
            fs::write(&path, name).unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(mode)).unwrap();
            path
        }

        fn item(&self, name: &str) -> AdminItem {
            AdminItem::of(&self.root.join(name)).unwrap()
        }

        fn run(&mut self, request: &AdminRequest) -> AdminReport {
            // As it arrives at the helper.
            let sent = serde_json::to_vec(request).unwrap();
            let request: AdminRequest = serde_json::from_slice(&sent).unwrap();
            let log = &mut self.log;
            let report = request.run(&self.jobs, &JobControl::default(), &mut |line| {
                log.push(line.to_owned());
                Ok(())
            });
            assert!(pending_jobs(&self.jobs).is_empty());
            report
        }

        fn names(&self, folder: &str) -> Vec<String> {
            let mut names: Vec<_> = fs::read_dir(self.root.join(folder))
                .unwrap()
                .map(|entry| entry.unwrap().file_name().into_string().unwrap())
                .collect();
            names.sort();
            names
        }
    }

    fn mode(path: &Path) -> u32 {
        fs::symlink_metadata(path).unwrap().mode() & 0o7777
    }

    fn ok(done: usize) -> AdminReport {
        AdminReport {
            done,
            errors: Vec::new(),
        }
    }

    #[test]
    fn each_change_is_made_and_logged() {
        let mut f = fixture();
        f.file("a", 0o640);
        f.file("b", 0o600);
        let request = AdminRequest::Copy {
            items: vec![f.item("a"), f.item("b")],
            to: AdminItem::folder(&f.root.join("to")).unwrap(),
        };
        assert_eq!(f.run(&request), ok(2));
        assert_eq!(f.names("to"), ["a", "b"]);
        assert_eq!(mode(&f.root.join("to/a")), 0o640);
        let request = AdminRequest::Rename {
            item: f.item("to/a"),
            name: AdminName::new(OsStr::new("c")),
        };
        assert_eq!(f.run(&request), ok(1));
        let request = AdminRequest::NewFolder {
            within: f.item("to"),
            name: AdminName::new(OsStr::new("new")),
        };
        assert_eq!(f.run(&request), ok(1));
        let request = AdminRequest::Move {
            items: vec![f.item("to/c")],
            to: f.item("to/new"),
        };
        assert_eq!(f.run(&request), ok(1));
        assert_eq!(f.names("to/new"), ["c"]);
        let request = AdminRequest::Permissions {
            item: f.item("to"),
            mask: 0o007,
            mode: 0o000,
            inside: true,
        };
        assert_eq!(f.run(&request), ok(4));
        let owner = fs::metadata(&f.root).unwrap();
        let request = AdminRequest::Owner {
            item: f.item("to/b"),
            uid: None,
            gid: Some(owner.gid()),
            inside: false,
        };
        assert_eq!(f.run(&request), ok(1));
        let request = AdminRequest::Delete {
            items: vec![f.item("to/new"), f.item("to/b")],
        };
        assert_eq!(f.run(&request), ok(2));
        assert!(f.names("to").is_empty());
        assert_eq!(f.log.len(), 16, "{:?}", f.log);
        assert!(f.log[0].starts_with("starting: copy "), "{}", f.log[0]);
        assert_eq!(f.log[15], "finished: 2 done, 0 failed");
        assert_eq!(fs::read_dir(&f.jobs).unwrap().count(), 0);
    }

    #[test]
    fn a_taken_name_is_left_and_the_copy_is_cleaned_up() {
        let mut f = fixture();
        f.file("a", 0o644);
        fs::write(f.root.join("to/a"), b"mine").unwrap();
        for copy in [true, false] {
            let (items, to) = (vec![f.item("a")], f.item("to"));
            let request = if copy {
                AdminRequest::Copy { items, to }
            } else {
                AdminRequest::Move { items, to }
            };
            let report = f.run(&request);
            assert_eq!((report.done, report.errors.len()), (0, 1), "{report:?}");
            assert!(report.errors[0].ends_with("something is already there"));
            assert_eq!(f.names("to"), ["a"]);
            assert_eq!(fs::read(f.root.join("to/a")).unwrap(), b"mine");
            assert_eq!(fs::read(f.root.join("a")).unwrap(), b"a");
        }
    }

    #[test]
    fn a_copy_loses_the_bits_that_run_a_program_as_its_owner() {
        let mut f = fixture();
        let program = f.file("program", 0o4755);
        let request = AdminRequest::Copy {
            items: vec![f.item("program")],
            to: f.item("to"),
        };
        assert_eq!(f.run(&request), ok(1));
        assert_eq!(mode(&f.root.join("to/program")), 0o755);
        assert_eq!(mode(&program), 0o4755);
        for mode in [0o4755, 0o2755] {
            let request = AdminRequest::Permissions {
                item: f.item("to/program"),
                mask: 0o7777,
                mode,
                inside: false,
            };
            assert_eq!(f.run(&request).done, 0);
        }
        // Outside the helper a copy keeps them.
        Job::create(&f.jobs, &[program], &f.root, Transfer::Copy, |_| Ok(())).unwrap();
        assert_eq!(mode(&f.root.join("to/program")), 0o755);
    }

    #[test]
    fn an_item_swapped_since_it_was_asked_for_is_left() {
        let mut f = fixture();
        f.file("a", 0o644);
        f.file("victim", 0o644);
        let request = AdminRequest::Delete {
            items: vec![f.item("a")],
        };
        fs::rename(f.root.join("victim"), f.root.join("a")).unwrap();
        let report = f.run(&request);
        assert_eq!((report.done, report.errors.len()), (0, 1));
        assert!(f.root.join("a").exists());

        // A folder on the way replaced by a link: the same inode, but not by this path.
        fs::create_dir(f.root.join("way")).unwrap();
        f.file("way/x", 0o644);
        let item = f.item("way/x");
        fs::rename(f.root.join("way"), f.root.join("elsewhere")).unwrap();
        symlink("elsewhere", f.root.join("way")).unwrap();
        for request in [
            AdminRequest::Delete {
                items: vec![item.clone()],
            },
            AdminRequest::Rename {
                item: item.clone(),
                name: AdminName::new(OsStr::new("y")),
            },
            AdminRequest::Permissions {
                item: item.clone(),
                mask: 0o777,
                mode: 0,
                inside: false,
            },
        ] {
            let report = f.run(&request);
            assert_eq!((report.done, report.errors.len()), (0, 1), "{request:?}");
        }
        assert_eq!(mode(&f.root.join("elsewhere/x")), 0o644);
        // The engine itself follows no link then either, should one appear after the check.
        let _as_root = Elevated::Move.begin();
        assert!(ErasePlan::prepare(&f.root.join("way/x")).is_err());
        assert!(crate::make_folder(&f.root.join("way"), OsStr::new("n")).is_err());
    }

    #[test]
    fn system_paths_and_odd_ones_are_refused() {
        let item = |path: &str| AdminItem {
            path: Bytes(path.into()),
            device: 0,
            inode: 0,
        };
        let delete = |path: &str| AdminRequest::Delete {
            items: vec![item(path)],
        };
        for path in [
            "/",
            "/usr",
            "/etc",
            "/proc/1",
            "/sys/power",
            "/dev/sda",
            "/dev",
            "etc/a",
            "/etc/../a",
            "/etc//a",
            "/etc/a/",
            "/etc/./a",
            "",
        ] {
            assert!(delete(path).check().is_err(), "{path}");
        }
        assert!(delete("/etc/fstab.old").check().is_ok());
        assert!(delete("/devices/a").check().is_ok());
        for to in ["/proc", "/dev/shm", "/sys"] {
            let request = AdminRequest::Copy {
                items: vec![item("/etc/a")],
                to: item(to),
            };
            assert!(request.check().is_err(), "{to}");
        }
        assert!(AdminRequest::Delete { items: Vec::new() }.check().is_err());
        for name in ["", ".", "..", "a/b"] {
            let request = AdminRequest::NewFolder {
                within: item("/etc"),
                name: AdminName::new(OsStr::new(name)),
            };
            assert!(request.check().is_err(), "{name}");
        }
        let dev = AdminRequest::NewFolder {
            within: item("/"),
            name: AdminName::new(OsStr::new("dev")),
        };
        assert!(dev.check().is_err());
    }

    #[test]
    fn nothing_is_done_unlogged_and_a_stopped_copy_leaves_nothing() {
        let f = fixture();
        f.file("a", 0o644);
        let delete = AdminRequest::Delete {
            items: vec![f.item("a")],
        };
        let report = delete.run(&f.jobs, &JobControl::default(), &mut |_| {
            Err(io::Error::from(io::ErrorKind::NotFound))
        });
        assert_eq!((report.done, report.errors.len()), (0, 1));
        assert!(f.root.join("a").exists());

        let control = JobControl::default();
        control.cancel();
        let copy = AdminRequest::Copy {
            items: vec![f.item("a")],
            to: f.item("to"),
        };
        for request in [&delete, &copy] {
            let report = request.run(&f.jobs, &control, &mut |_| Ok(()));
            assert_eq!((report.done, report.errors.len()), (0, 1), "{request:?}");
        }
        assert!(f.root.join("a").exists() && f.names("to").is_empty());
    }

    #[test]
    fn what_a_killed_helper_left_is_taken_back() {
        let f = fixture();
        f.file("a", 0o644);
        // Stopped before anything was published, with its journal and stage still there.
        let mut job = Job::create(
            &f.jobs,
            &[f.root.join("a")],
            &f.root.join("to"),
            Transfer::Copy,
            |_| Ok(()),
        )
        .unwrap();
        let _ = job.run(|progress| match progress {
            crate::JobProgress::Ready { .. } => Err(io::Error::from(io::ErrorKind::Interrupted)),
            _ => Ok(()),
        });
        drop(job);
        assert_eq!(pending_jobs(&f.jobs).len(), 1);
        recover(&f.jobs).unwrap();
        assert!(pending_jobs(&f.jobs).is_empty());
        assert!(f.names("to").is_empty() && f.root.join("a").exists());
    }

    #[test]
    fn a_log_line_is_one_line() {
        let request = AdminRequest::Rename {
            item: AdminItem {
                path: Bytes("/etc/a\nb".into()),
                device: 0,
                inode: 0,
            },
            name: AdminName::new(OsStr::from_bytes(b"c\n\xff")),
        };
        assert_eq!(request.describe(), [r#"rename "/etc/a\nb" to "c\n\xFF""#]);
    }
}
