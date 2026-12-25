//! The Trash's age and size limits (S9). They are Dolphin's own, read from `ktrashrc` by the
//! caller; nothing here decides them. Items past a limit are deleted for good, so whatever is in
//! doubt stays: an item whose date can't be read, whose size can't be measured, or that changed
//! since it was listed.

use std::path::{Path, PathBuf};

use jiff::civil::DateTime;

use crate::{JobControl, Trash, TrashEntry};

/// What to do when the items in a Trash take more than its share of the disk.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WhenFull {
    /// Only say so.
    Warn,
    DeleteOldest,
    DeleteLargest,
}

/// One Trash folder's limits. The default has none.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct TrashLimits {
    /// Delete items that have been there for more than this many days.
    pub days: Option<u32>,
    /// The most of the disk the items may take, in percent, and what happens then.
    pub size: Option<(f64, WhenFull)>,
}

#[derive(Debug, Default)]
pub struct Expired {
    /// Items deleted for good.
    pub items: usize,
    pub errors: Vec<anyhow::Error>,
    /// Trash folders that are still over their size limit.
    pub full: Vec<PathBuf>,
}

/// An item this new is never deleted to make room, so that what was just trashed can still be
/// put back.
const KEPT_HOURS: i64 = 24;

/// Apply the limits `of` has for each Trash folder that `trash` lists, as of `now` in local
/// time, which is how a Trash writes its dates.
pub fn expire_trash(
    trash: &Trash,
    of: &dyn Fn(&Path) -> TrashLimits,
    now: DateTime,
    control: &JobControl,
) -> Expired {
    expire_with(trash, of, now, control, &disk_size)
}

fn expire_with(
    trash: &Trash,
    of: &dyn Fn(&Path) -> TrashLimits,
    now: DateTime,
    control: &JobControl,
    disk_size: &dyn Fn(&Path) -> Option<u64>,
) -> Expired {
    let mut done = Expired::default();
    let entries = match trash.entries() {
        Ok(entries) => entries,
        Err(error) => {
            done.errors.push(error);
            return done;
        }
    };
    let mut folders: Vec<(PathBuf, Vec<TrashEntry>)> = Vec::new();
    for entry in entries {
        // The system's Trash on a Mac has no folder here, and no limits.
        let Some(folder) = entry.trash_folder() else {
            continue;
        };
        match folders.iter_mut().find(|(at, _)| at == folder) {
            Some((_, entries)) => entries.push(entry),
            None => folders.push((folder.to_owned(), vec![entry])),
        }
    }
    for (folder, entries) in folders {
        let limits = of(&folder);
        let mut kept = Vec::new();
        for entry in entries {
            if control.check().is_err() {
                return done;
            }
            let hours = age_in_hours(&entry, now);
            let old = (limits.days.zip(hours))
                .is_some_and(|(days, hours)| hours > i64::from(days).saturating_mul(24));
            if old {
                match trash.delete(&entry) {
                    Ok(()) => done.items += 1,
                    Err(error) => done.errors.push(error),
                }
            } else {
                kept.push((entry, hours));
            }
        }
        if let Some((percent, when_full)) = limits.size
            && let Some(disk) = disk_size(&folder)
        {
            let allowed = (disk as f64 * percent.clamp(0., 100.) / 100.) as u64;
            make_room(trash, kept, allowed, when_full, control, &mut done, folder);
        }
    }
    done
}

/// Delete `kept` items until the rest take at most `allowed`.
fn make_room(
    trash: &Trash,
    kept: Vec<(TrashEntry, Option<i64>)>,
    allowed: u64,
    when_full: WhenFull,
    control: &JobControl,
    done: &mut Expired,
    folder: PathBuf,
) {
    let mut used = 0_u64;
    let mut candidates = Vec::new();
    for (entry, hours) in kept {
        if control.check().is_err() {
            return;
        }
        // What can't be measured isn't counted, so it never costs another item its place.
        let Some(size) = size_of(&entry.path, control) else {
            continue;
        };
        used = used.saturating_add(size);
        if hours.is_some_and(|hours| hours >= KEPT_HOURS) {
            candidates.push((entry, size));
        }
    }
    match when_full {
        WhenFull::Warn => candidates.clear(),
        // The dates sort as text; all of these can be read as dates.
        WhenFull::DeleteOldest => {
            candidates.sort_by(|(a, _), (b, _)| a.deletion_date.cmp(&b.deletion_date));
        }
        WhenFull::DeleteLargest => candidates.sort_by_key(|(_, size)| std::cmp::Reverse(*size)),
    }
    for (entry, size) in candidates {
        if used <= allowed || control.check().is_err() {
            break;
        }
        match trash.delete(&entry) {
            Ok(()) => {
                done.items += 1;
                used -= size;
            }
            Err(error) => done.errors.push(error),
        }
    }
    if used > allowed {
        done.full.push(folder);
    }
}

/// None for a date that can't be read, or that is still to come.
fn age_in_hours(entry: &TrashEntry, now: DateTime) -> Option<i64> {
    let deleted: DateTime = entry.deletion_date.parse().ok()?;
    let age = now.duration_since(deleted);
    (!age.is_negative()).then(|| age.as_hours())
}

/// What `path` takes on the disk, with everything in it. None if any of it can't be read.
fn size_of(path: &Path, control: &JobControl) -> Option<u64> {
    let mut total = 0_u64;
    let mut waiting = vec![path.to_owned()];
    while let Some(path) = waiting.pop() {
        control.check().ok()?;
        let metadata = path.symlink_metadata().ok()?;
        total = total.saturating_add(on_disk(&metadata));
        if metadata.is_dir() {
            for entry in std::fs::read_dir(&path).ok()? {
                waiting.push(entry.ok()?.path());
            }
        }
    }
    Some(total)
}

#[cfg(unix)]
fn on_disk(metadata: &std::fs::Metadata) -> u64 {
    use std::os::unix::fs::MetadataExt;
    metadata.blocks().saturating_mul(512)
}

#[cfg(windows)]
fn on_disk(metadata: &std::fs::Metadata) -> u64 {
    metadata.len()
}

/// Windows limits its Recycle Bin itself.
#[cfg(windows)]
fn disk_size(_folder: &Path) -> Option<u64> {
    None
}

#[cfg(unix)]
fn disk_size(folder: &Path) -> Option<u64> {
    let disk = rustix::fs::statvfs(folder).ok()?;
    Some(disk.f_blocks.saturating_mul(disk.f_frsize))
}

#[cfg(all(test, unix))]
mod tests {
    use std::fs;

    use jiff::civil::datetime;

    use super::*;

    const NOW: DateTime = datetime(2026, 12, 24, 12, 0, 0, 0);

    /// A Trash holding `items`: a name, its deletion date and its size in KiB.
    fn trash(root: &Path, items: &[(&str, &str, usize)]) -> Trash {
        let trash = Trash::new(root);
        for (name, date, size) in items {
            let file = root.join(name);
            fs::write(&file, vec![1; size * 1024]).unwrap();
            let at = trash.put(&file).unwrap();
            let marker = root.join(format!(
                "Trash/info/{}.trashinfo",
                at.file_name().unwrap().to_str().unwrap()
            ));
            let text = fs::read_to_string(&marker).unwrap();
            let kept = text.split("DeletionDate=").next().unwrap();
            fs::write(&marker, format!("{kept}DeletionDate={date}\n")).unwrap();
        }
        trash
    }

    /// The names left, looking only at the Trash of the test.
    fn left(trash: &Trash, root: &Path) -> Vec<String> {
        let mut names: Vec<_> = (trash.entries().unwrap().iter())
            .filter(|entry| entry.path.starts_with(root))
            .map(|entry| entry.original.as_ref().unwrap())
            .map(|path| path.file_name().unwrap().to_str().unwrap().to_owned())
            .collect();
        names.sort();
        names
    }

    fn run(trash: &Trash, root: &Path, limits: TrashLimits, disk: u64) -> Expired {
        // The computer running the test has Trash folders too: they get no limits.
        let of = |folder: &Path| {
            if folder == root.join("Trash") {
                limits
            } else {
                TrashLimits::default()
            }
        };
        expire_with(trash, &of, NOW, &JobControl::default(), &|_| Some(disk))
    }

    #[test]
    fn only_items_past_the_age_limit_go() {
        let temp = crate::test_tempdir();
        let root = temp.path();
        let trash = trash(
            root,
            &[
                ("old", "2026-12-17T10:59:00", 1),
                ("just", "2026-12-17T12:30:00", 1),
                ("future", "2027-12-17T10:00:00", 1),
                ("odd", "yesterday", 1),
            ],
        );
        let none = run(&trash, root, TrashLimits::default(), 1);
        assert_eq!((none.items, none.errors.len(), none.full.len()), (0, 0, 0));
        let week = TrashLimits {
            days: Some(7),
            size: None,
        };
        let done = run(&trash, root, week, 1);
        assert_eq!((done.items, done.errors.len()), (1, 0));
        assert_eq!(left(&trash, root), ["future", "just", "odd"]);
        assert!(!root.join("Trash/info/old.trashinfo").exists());
    }

    #[test]
    fn a_full_trash_loses_its_oldest_or_largest_and_never_todays() {
        for (when, gone, kept) in [
            (WhenFull::Warn, 0, &["a", "b", "big", "today"][..]),
            (WhenFull::DeleteOldest, 2, &["big", "today"]),
            (WhenFull::DeleteLargest, 1, &["a", "b", "today"]),
        ] {
            let temp = crate::test_tempdir();
            let root = temp.path();
            let trash = trash(
                root,
                &[
                    ("a", "2026-12-01T10:00:00", 64),
                    ("b", "2026-12-02T10:00:00", 64),
                    ("big", "2026-12-03T10:00:00", 256),
                    ("today", "2026-12-24T10:00:00", 64),
                ],
            );
            // 448 KiB in all, and 10 % of the disk is 330.
            let limits = TrashLimits {
                days: None,
                size: Some((10., when)),
            };
            let done = run(&trash, root, limits, 3300 * 1024);
            assert_eq!((done.items, done.errors.len()), (gone, 0), "{when:?}");
            assert_eq!(left(&trash, root), kept, "{when:?}");
            assert_eq!(done.full.is_empty(), when != WhenFull::Warn);
            // Even with no room at all, today's stays and the Trash is said to be full.
            let limits = TrashLimits {
                size: Some((0., WhenFull::DeleteOldest)),
                ..limits
            };
            let done = run(&trash, root, limits, 1024);
            assert_eq!(left(&trash, root), ["today"]);
            assert_eq!(done.full, [root.join("Trash")]);
        }
    }

    #[test]
    fn an_item_that_cannot_be_deleted_keeps_its_record_and_the_others_go() {
        use std::os::unix::fs::PermissionsExt;
        if rustix::process::geteuid().is_root() {
            return;
        }
        let temp = crate::test_tempdir();
        let root = temp.path();
        let trash = trash(root, &[("a", "2026-01-01T10:00:00", 1)]);
        let folder = root.join("locked");
        fs::create_dir(&folder).unwrap();
        fs::write(folder.join("inside"), b"x").unwrap();
        let at = trash.put(&folder).unwrap();
        let marker = root.join("Trash/info/locked.trashinfo");
        let text = fs::read_to_string(&marker).unwrap();
        let kept = text.split("DeletionDate=").next().unwrap();
        fs::write(&marker, format!("{kept}DeletionDate=2026-01-01T10:00:00\n")).unwrap();
        fs::set_permissions(&at, fs::Permissions::from_mode(0o500)).unwrap();
        let limits = TrashLimits {
            days: Some(7),
            size: None,
        };
        let done = run(&trash, root, limits, 1);
        fs::set_permissions(&at, fs::Permissions::from_mode(0o700)).unwrap();
        assert_eq!((done.items, done.errors.len()), (1, 1));
        assert_eq!(left(&trash, root), ["locked"]);
        assert_eq!(fs::read(at.join("inside")).unwrap(), b"x");
    }

    #[test]
    fn a_stopped_run_deletes_nothing_more() {
        let temp = crate::test_tempdir();
        let root = temp.path();
        let trash = trash(root, &[("a", "2026-01-01T10:00:00", 1)]);
        let control = JobControl::default();
        control.cancel();
        let limits = TrashLimits {
            days: Some(1),
            size: Some((0., WhenFull::DeleteOldest)),
        };
        let done = expire_with(&trash, &|_| limits, NOW, &control, &|_| Some(0));
        assert_eq!(done.items, 0);
        assert_eq!(left(&trash, root), ["a"]);
    }
}
