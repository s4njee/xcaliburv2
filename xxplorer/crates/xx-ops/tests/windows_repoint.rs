//! Pointing links and shortcuts elsewhere on Windows (V4), and back with Undo.
#![cfg(windows)]

use std::ffi::OsStr;
use std::fs;
use std::os::windows::fs::symlink_file;
use std::path::{Path, PathBuf};
use std::process::Command;

use xx_ops::{OperationKind, Trash, UndoHistory};
use xx_winapi::shortcut;

struct Fixture {
    dir: tempfile::TempDir,
    root: PathBuf,
    history: UndoHistory,
    trash: Trash,
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let all = xx_core::paths::canonicalize(dir.path()).unwrap();
        let root = all.join("work");
        for folder in ["old", "new"] {
            fs::create_dir_all(root.join(folder)).unwrap();
            fs::write(root.join(folder).join("inside"), folder).unwrap();
        }
        Self {
            history: UndoHistory::new(all.join("jobs")),
            trash: Trash::system(dir.path()),
            root,
            dir,
        }
    }

    fn at(&self, name: &str) -> PathBuf {
        self.root.join(name)
    }

    fn repoint(&self, link: &Path, target: &Path) -> anyhow::Result<()> {
        self.history.repoint_link(&self.trash, link, target)
    }

    fn reopen_history(&self) -> UndoHistory {
        UndoHistory::new(self.root.with_file_name("jobs"))
    }

    /// Nothing of ours is left beside the user's items.
    fn holds(&self, count: usize) {
        assert_eq!(fs::read_dir(&self.root).unwrap().count(), count);
    }

    fn last(&self) -> (OperationKind, usize) {
        let last = self.history.last_operation().unwrap().unwrap();
        (last.kind, last.count)
    }
}

fn target(link: &Path) -> PathBuf {
    let found = shortcut::targets(&[link.to_owned()]).unwrap().remove(0);
    found.unwrap().path
}

fn junction(link: &Path, to: &Path) {
    let made = Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .args([link, to])
        .output()
        .unwrap();
    assert!(made.status.success(), "{made:?}");
}

#[test]
fn a_shortcut_gets_another_target_and_undo_brings_the_first_back() {
    let f = Fixture::new();
    let link = f.at("There.lnk");
    fs::write(&link, shortcut::encode(&f.at("old")).unwrap()).unwrap();
    let before = fs::read(&link).unwrap();
    f.repoint(&link, &f.at("new")).unwrap();
    assert_eq!(target(&link), f.at("new"));
    assert_eq!(f.last(), (OperationKind::Link, 1));
    f.holds(3);
    // What it led to and what it leads to aren't touched.
    assert_eq!(fs::read(f.at("old/inside")).unwrap(), b"old");
    assert_eq!(f.history.undo(&f.trash).unwrap(), Some(1));
    assert_eq!(fs::read(&link).unwrap(), before);
    f.holds(3);

    // Neither a file that is only called a shortcut nor any other is changed.
    for name in ["Not one.lnk", "file.txt"] {
        fs::write(f.at(name), b"keep").unwrap();
        assert!(f.repoint(&f.at(name), &f.at("new")).is_err(), "{name}");
        assert_eq!(fs::read(f.at(name)).unwrap(), b"keep");
    }
    assert!(f.repoint(&link, Path::new("")).is_err());
    assert!(f.repoint(&f.at("missing.lnk"), &f.at("new")).is_err());
    f.holds(5);
}

#[test]
fn a_junction_leads_elsewhere_and_back_and_there_again() {
    let f = Fixture::new();
    let link = f.at("junction");
    let made = Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .args([&link, &f.at("old")])
        .output()
        .unwrap();
    assert!(made.status.success(), "{made:?}");
    let inside = || fs::read_to_string(link.join("inside"));

    f.repoint(&link, &f.at("old/../new")).unwrap();
    assert_eq!(inside().unwrap(), "new");
    assert_eq!(fs::read_link(&link).unwrap(), f.at("new"));
    assert_eq!(f.last(), (OperationKind::Link, 1));
    f.holds(3);
    assert_eq!(f.history.undo(&f.trash).unwrap(), Some(1));
    assert_eq!(inside().unwrap(), "old");
    assert_eq!(f.history.redo(&f.trash).unwrap(), Some(1));
    assert_eq!(inside().unwrap(), "new");
    assert_eq!(f.last(), (OperationKind::Link, 1));

    // A junction leads to a folder that is there, or it is left alone.
    fs::write(f.at("file"), b"x").unwrap();
    for wrong in [f.at("file"), f.at("gone"), PathBuf::from("old")] {
        assert!(f.repoint(&link, &wrong).is_err(), "{}", wrong.display());
        assert_eq!(inside().unwrap(), "new");
    }

    // Back to a folder that has gone since: the link is as it was all the same.
    fs::rename(f.at("old"), f.at("elsewhere")).unwrap();
    assert_eq!(f.history.undo(&f.trash).unwrap(), Some(1));
    assert_eq!(fs::read_link(&link).unwrap(), f.at("old"));
    assert!(inside().is_err());
    for kept in ["new", "elsewhere"] {
        assert_eq!(fs::read_dir(f.at(kept)).unwrap().count(), 1);
    }
    f.holds(4);
}

#[test]
fn undo_leaves_what_took_the_place_of_the_link() {
    let f = Fixture::new();
    let link = f.at("junction");
    let junction = |to: &Path| {
        let mut command = Command::new("cmd");
        command.args(["/C", "mklink", "/J"]).args([&link, to]);
        assert!(command.output().unwrap().status.success());
    };
    junction(&f.at("old"));
    f.repoint(&link, &f.at("new")).unwrap();
    fs::remove_dir(&link).unwrap();
    fs::create_dir(&link).unwrap();
    fs::write(link.join("mine"), b"mine").unwrap();
    assert!(f.history.undo(&f.trash).is_err());
    assert_eq!(fs::read(link.join("mine")).unwrap(), b"mine");
    fs::remove_dir_all(&link).unwrap();
    // A link that is only gone comes back.
    assert_eq!(f.history.undo(&f.trash).unwrap(), Some(1));
    assert_eq!(fs::read_link(&link).unwrap(), f.at("old"));
    f.holds(3);
}

#[test]
fn undo_and_redo_refuse_a_different_junction_with_the_same_target() {
    for redo in [false, true] {
        let f = Fixture::new();
        let link = f.at("junction");
        junction(&link, &f.at("old"));
        f.repoint(&link, &f.at("new")).unwrap();
        let destination = if redo {
            f.history.undo(&f.trash).unwrap();
            f.at("old")
        } else {
            f.at("new")
        };
        fs::rename(&link, f.at("the original junction")).unwrap();
        junction(&link, &destination);
        let reopened = f.reopen_history();
        let outcome = if redo {
            reopened.redo(&f.trash)
        } else {
            reopened.undo(&f.trash)
        };
        assert!(outcome.is_err());
        assert_eq!(fs::read_link(&link).unwrap(), destination);
        assert_eq!(
            fs::read_link(f.at("the original junction")).unwrap(),
            destination
        );
    }
}

#[test]
fn repeated_junction_edits_can_be_undone_from_reopened_journals() {
    let f = Fixture::new();
    let link = f.at("junction");
    let third = f.at("third");
    fs::create_dir(&third).unwrap();
    junction(&link, &f.at("old"));
    f.repoint(&link, &f.at("new")).unwrap();
    f.repoint(&link, &third).unwrap();

    assert_eq!(f.reopen_history().undo(&f.trash).unwrap(), Some(1));
    assert_eq!(fs::read_link(&link).unwrap(), f.at("new"));
    assert_eq!(f.reopen_history().undo(&f.trash).unwrap(), Some(1));
    assert_eq!(fs::read_link(&link).unwrap(), f.at("old"));
    f.holds(4);
}

#[test]
fn a_symbolic_link_leads_elsewhere_and_back() {
    let f = Fixture::new();
    let link = f.at("link");
    if symlink_file("gone", &link).is_err() {
        println!("skipped: this account can't make symbolic links");
        return;
    }
    // As it is written, on from its own folder.
    f.repoint(&link, Path::new(r"new\inside")).unwrap();
    assert_eq!(fs::read_link(&link).unwrap(), Path::new(r"new\inside"));
    assert_eq!(fs::read(&link).unwrap(), b"new");
    // To a folder, though it was one to a file.
    f.repoint(&link, &f.at("old")).unwrap();
    assert_eq!(fs::read(link.join("inside")).unwrap(), b"old");
    assert_eq!(f.history.undo(&f.trash).unwrap(), Some(1));
    assert_eq!(fs::read(&link).unwrap(), b"new");
    assert_eq!(f.history.undo(&f.trash).unwrap(), Some(1));
    assert_eq!(fs::read_link(&link).unwrap(), Path::new("gone"));
    assert_eq!(link.file_name(), Some(OsStr::new("link")));
    f.holds(3);
    drop(f.dir);
}
