//! Changing access lists (V20), one item or all below a folder, as one Undo step.
//!
//! What every item has and is to have reaches the disk before the first one changes. After that
//! an item shows by itself which of the two it is at, so nothing more is recorded: Undo after a
//! crash finds some items changed and some not, and puts back the changed ones.

use std::collections::HashSet;

use super::*;
use crate::acl::{self, AclChange, AclLists};
use crate::control::Reservation;
use crate::mutations::{EntryAttributes, open_attributes, open_descendant, plan_attributes};

/// How a change went: how many items have it, and the first that couldn't.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct AclReport {
    pub updated: usize,
    pub failed: usize,
    pub first_error: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct AccessInverse {
    pub(super) root: Bytes,
    items: Vec<AccessItem>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct AccessItem {
    /// Empty for the root itself, which is always the last.
    relative: Bytes,
    /// Device and inode.
    inode: (u64, u64),
    before: AclLists,
    after: AclLists,
}

fn inode(file: &File) -> std::io::Result<(u64, u64)> {
    let meta = file.metadata()?;
    Ok((meta.dev(), meta.ino()))
}

fn open_item(root: &File, relative: &Path) -> std::io::Result<File> {
    if relative.as_os_str().is_empty() {
        root.try_clone()
    } else {
        open_descendant(root, relative).map_err(Into::into)
    }
}

impl AccessItem {
    /// Bring the item from one state to the other. `false` if it is there already.
    fn change(&self, root: &File, from: &AclLists, to: &AclLists) -> anyhow::Result<bool> {
        let file = open_item(root, &self.relative.0)?;
        ensure!(inode(&file)? == self.inode, "it was replaced");
        let now = acl::read(&file)?;
        if now == *to {
            return Ok(false);
        }
        ensure!(now == *from, "its permissions changed since");
        acl::write(&file, &now, to)?;
        Ok(true)
    }
}

impl UndoHistory {
    /// Make `changes` to the access lists of `path`, which must still be as `expected`, and with
    /// `inside` to everything below it on the same disk.
    pub fn change_access(
        &self,
        path: &Path,
        expected: EntryAttributes,
        changes: &[AclChange],
        inside: bool,
    ) -> anyhow::Result<AclReport> {
        xx_core::shares::refuse_writes(path)?;
        let root = expected.open_current(path)?;
        let device = inode(&root)?.0;
        let _queue = Reservation::acquire(HashSet::from([device]), || Ok(()))?;
        let mut report = AclReport::default();
        let fail = |report: &mut AclReport, relative: &Path, error: anyhow::Error| {
            report.failed += 1;
            let at = path.join(relative);
            let name = at.file_name().unwrap_or(at.as_os_str()).to_string_lossy();
            (report.first_error).get_or_insert_with(|| format!("“{name}” · {error}"));
        };

        let mut planned: Vec<PathBuf> = Vec::new();
        if inside && root.metadata()?.is_dir() {
            planned.extend(plan_attributes(&root)?.into_iter().rev().map(|(at, _)| at));
        }
        planned.push(PathBuf::new());
        let mut items = Vec::new();
        for relative in planned {
            let item = (|| -> anyhow::Result<Option<AccessItem>> {
                let file = open_item(&root, &relative)?;
                let before = acl::read(&file)?;
                let mode = file.metadata()?.mode();
                let after = (changes.iter()).fold(before.clone(), |now, c| now.with(c, mode));
                Ok((before != after).then_some(AccessItem {
                    relative: Bytes(relative.clone()),
                    inode: inode(&file)?,
                    before,
                    after,
                }))
            })();
            match item {
                Ok(item) => items.extend(item),
                // Without the root there is nothing to do; its error says why.
                Err(error) if relative.as_os_str().is_empty() => return Err(error),
                Err(error) => fail(&mut report, &relative, error),
            }
        }
        if items.is_empty() {
            return Ok(report);
        }

        let mut held = self.hold()?;
        held.batch.items.push(UndoItem {
            inverse: Inverse::Access(Box::new(AccessInverse {
                root: Bytes(path.to_owned()),
                items: items.clone(),
            })),
            started: false,
            done: false,
            restored: None,
        });
        held.commit()?;
        let planned = items.len();
        let mut changed = Vec::new();
        for item in items {
            match item.change(&root, &item.before, &item.after) {
                Ok(_) => changed.push(item),
                Err(error) => fail(&mut report, &item.relative.0, error),
            }
            if crate::quirks::take(crate::quirks::CRASH_DURING_ACCESS) {
                return Err(crate::quirks::crashed().into());
            }
        }
        report.updated = changed.len();
        // Undo has nothing to put back on the others.
        if changed.is_empty() {
            fs::remove_file(&held.path)?;
            let _ = fs::remove_file(held.path.with_extension("lock"));
        } else if changed.len() < planned {
            let Inverse::Access(inverse) = &mut held.batch.items[0].inverse else {
                unreachable!()
            };
            inverse.items = changed;
            held.commit()?;
        }
        Ok(report)
    }
}

impl AccessInverse {
    /// Items changed since stay as they are, and the rest is put back all the same.
    pub(super) fn undo(&self) -> anyhow::Result<()> {
        let path = &self.root.0;
        xx_core::shares::refuse_writes(path)?;
        let expected = self.items.first().context("Nothing to undo")?.inode.0;
        let root = open_attributes(path, OFlags::empty())
            .with_context(|| format!("“{}” is no longer there", path.display()))?;
        if let Some(own) = self
            .items
            .last()
            .filter(|i| i.relative.0.as_os_str().is_empty())
        {
            ensure!(
                inode(&root)? == own.inode,
                "“{}” was replaced",
                path.display()
            );
        }
        let _queue = Reservation::acquire(HashSet::from([expected]), || Ok(()))?;
        let mut left = Vec::new();
        for item in &self.items {
            if let Err(error) = item.change(&root, &item.after, &item.before) {
                left.push(format!(
                    "“{}” was left as it is: {error}",
                    path.join(&item.relative.0).display()
                ));
            }
        }
        match left.len() {
            0 => Ok(()),
            1 => anyhow::bail!(left.remove(0)),
            more => anyhow::bail!("{}, and {} more", left[0], more - 1),
        }
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use crate::acl::{AclLevel, AclWho, acl_lists};
    use crate::quirks;
    use std::os::unix::fs::PermissionsExt;

    const ANNA: AclWho = AclWho::User(54321);

    struct Place {
        temp: tempfile::TempDir,
        history: UndoHistory,
    }

    impl Place {
        /// None where the disk keeps no access lists.
        fn new() -> Option<Self> {
            quirks::set(0);
            let temp = crate::test_tempdir();
            let place = Self {
                history: UndoHistory::new(temp.path().join("jobs")),
                temp,
            };
            let top = place.top();
            fs::create_dir_all(top.join("sub")).unwrap();
            for (name, mode) in [("a", 0o640), ("sub/tool", 0o755), ("sub/b", 0o600)] {
                fs::write(top.join(name), "x").unwrap();
                fs::set_permissions(top.join(name), fs::Permissions::from_mode(mode)).unwrap();
            }
            std::os::unix::fs::symlink("/etc/passwd", top.join("link")).unwrap();
            fs::set_permissions(&top, fs::Permissions::from_mode(0o750)).unwrap();
            acl_lists(&top).unwrap()?;
            Some(place)
        }

        fn top(&self) -> PathBuf {
            self.temp.path().join("top")
        }

        fn change(
            &self,
            path: &Path,
            level: Option<AclLevel>,
            new_items: &[bool],
            inside: bool,
        ) -> anyhow::Result<AclReport> {
            let expected = EntryAttributes::from(&fs::symlink_metadata(path).unwrap());
            let changes: Vec<AclChange> = (new_items.iter())
                .map(|for_new_items| AclChange {
                    who: ANNA,
                    level,
                    for_new_items: *for_new_items,
                })
                .collect();
            self.history.change_access(path, expected, &changes, inside)
        }

        /// Modes and what Anna has, of every item.
        fn state(&self) -> Vec<(u32, Vec<String>, bool)> {
            ["", "a", "sub", "sub/tool", "sub/b"]
                .map(|name| {
                    let path = self.top().join(name);
                    let meta = fs::metadata(&path).unwrap();
                    let lists = acl_lists(&path).unwrap().unwrap();
                    let entries = lists.access.entries();
                    let rights = entries.iter().map(|e| e.rights(meta.is_dir())).collect();
                    (meta.mode() & 0o7777, rights, lists.default.is_some())
                })
                .to_vec()
        }

        fn undo(&self) -> anyhow::Result<Option<usize>> {
            self.history
                .undo(&Trash::new(&self.temp.path().join("data")))
        }
    }

    #[test]
    fn a_whole_folder_and_back() {
        let Some(place) = Place::new() else { return };
        let before = place.state();
        let report = place
            .change(&place.top(), Some(AclLevel::Read), &[false, true], true)
            .unwrap();
        assert_eq!((report.updated, report.failed), (5, 0), "{report:?}");
        let now = place.state();
        let read = |now: &[(u32, Vec<String>, bool)], i: usize| now[i].1.join(" ");
        assert_eq!(read(&now, 0), "Read only");
        assert_eq!(read(&now, 1), "Read only");
        assert_eq!(read(&now, 3), "Read only, and run");
        assert_eq!(now[4].0, 0o640, "the mode shows the mask");
        assert_eq!(
            now.iter().map(|s| s.2).collect::<Vec<_>>(),
            [true, false, true, false, false]
        );
        // What is made in it now starts with it.
        let new = place.top().join("sub/new");
        fs::write(&new, "").unwrap();
        assert_eq!(acl_lists(&new).unwrap().unwrap().access.entries().len(), 1);
        fs::remove_file(new).unwrap();
        let last = place.history.last_operation().unwrap().unwrap();
        assert_eq!(
            (last.kind, last.name),
            (OperationKind::Permissions, "top".into())
        );

        assert_eq!(place.undo().unwrap(), Some(1));
        assert_eq!(place.state(), before);
        assert_eq!(place.undo().unwrap(), None);
    }

    #[test]
    fn a_crash_after_the_first_item_can_be_undone() {
        let Some(place) = Place::new() else { return };
        let before = place.state();
        quirks::set(quirks::CRASH_DURING_ACCESS);
        place
            .change(&place.top(), Some(AclLevel::ReadWrite), &[false], true)
            .unwrap_err();
        let now = place.state();
        assert_eq!(now.iter().filter(|s| !s.1.is_empty()).count(), 1);
        assert_eq!(place.undo().unwrap(), Some(1));
        assert_eq!(place.state(), before);
    }

    #[test]
    fn what_changed_since_is_left_alone() {
        let Some(place) = Place::new() else { return };
        let before = place.state();
        let top = place.top();
        place
            .change(&top, Some(AclLevel::Read), &[false], true)
            .unwrap();
        fs::set_permissions(top.join("a"), fs::Permissions::from_mode(0o600)).unwrap();
        let error = place.undo().unwrap_err();
        assert!(
            format!("{error:#}").contains("permissions changed since"),
            "{error:#}"
        );
        let now = place.state();
        assert_eq!(now[1].0, 0o600);
        for i in [0, 2, 3, 4] {
            assert_eq!(now[i], before[i]);
        }
        // Set back by hand, the rest of Undo goes through.
        fs::set_permissions(top.join("a"), fs::Permissions::from_mode(0o640)).unwrap();
        assert_eq!(place.undo().unwrap(), Some(1));
        assert_eq!(place.state(), before);
    }

    #[test]
    fn nothing_to_do_and_stale_items_leave_no_step() {
        let Some(place) = Place::new() else { return };
        let file = place.top().join("a");
        let report = place.change(&file, None, &[false, true], false).unwrap();
        assert_eq!(report, AclReport::default());
        let stale = EntryAttributes::from(&fs::metadata(&file).unwrap());
        fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).unwrap();
        let change = AclChange {
            who: ANNA,
            level: Some(AclLevel::Read),
            for_new_items: false,
        };
        assert!(
            place
                .history
                .change_access(&file, stale, &[change], false)
                .is_err()
        );
        assert!(
            place
                .change(
                    &place.top().join("link"),
                    Some(AclLevel::Read),
                    &[false],
                    false
                )
                .is_err(),
            "links have no permissions"
        );
        assert_eq!(place.undo().unwrap(), None);
    }

    #[test]
    fn giving_and_taking_away_leaves_the_mode() {
        let Some(place) = Place::new() else { return };
        let file = place.top().join("a");
        let before = place.state();
        place
            .change(&file, Some(AclLevel::ReadWrite), &[false], false)
            .unwrap();
        assert_eq!(place.state()[1].0, 0o660);
        place.change(&file, None, &[false], false).unwrap();
        assert_eq!(place.state()[1].1.len(), 0);
        assert_eq!(place.undo().unwrap(), Some(1));
        assert_eq!(place.undo().unwrap(), Some(1));
        assert_eq!(place.state(), before);
    }
}
