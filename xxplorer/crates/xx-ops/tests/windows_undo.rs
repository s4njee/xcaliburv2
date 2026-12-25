//! Undo on Windows, read back from disk each time as after a restart. These use the real Recycle
//! Bin of the account that runs them.
#![cfg(windows)]

use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};

use xx_ops::{Job, OperationKind, Transfer, Trash, UndoHistory};

type Result<T = ()> = std::result::Result<T, Box<dyn std::error::Error>>;

struct Fixture {
    _dir: tempfile::TempDir,
    root: PathBuf,
    jobs: PathBuf,
}

impl Fixture {
    fn new() -> Result<Self> {
        let dir = tempfile::tempdir()?;
        let root = dir.path().join("root");
        fs::create_dir(&root)?;
        Ok(Self {
            jobs: dir.path().join("jobs"),
            root,
            _dir: dir,
        })
    }

    fn history(&self) -> UndoHistory {
        UndoHistory::new(&self.jobs)
    }

    fn undo(&self) -> Result<Option<usize>> {
        Ok(self
            .history()
            .undo(&Trash)
            .map_err(|error| format!("{error:#}"))?)
    }

    fn redo(&self) -> Result<Option<usize>> {
        Ok(self
            .history()
            .redo(&Trash)
            .map_err(|error| format!("{error:#}"))?)
    }

    fn names(&self) -> Result<Vec<String>> {
        let mut names = Vec::new();
        for entry in fs::read_dir(&self.root)? {
            names.push(entry?.file_name().into_string().unwrap());
        }
        names.sort();
        Ok(names)
    }
}

#[test]
fn steps_are_taken_back_newest_first() -> Result {
    let fixture = Fixture::new()?;
    let (root, history) = (&fixture.root, fixture.history());
    assert_eq!(history.last_operation()?, None);
    assert_eq!(fixture.undo()?, None);

    let folder = history.make_folder(root, OsStr::new("Folder"))?;
    let template = root.join("template.txt");
    fs::write(&template, b"form")?;
    let file = history.make_file(&folder, OsStr::new("new.txt"), Some(&template))?;
    assert_eq!(fs::read(&file)?, b"form");
    let sources = [template.clone()];
    let mut job = Job::create(&fixture.jobs, &sources, &folder, Transfer::Move, |_| Ok(()))?;
    assert!(job.run(|_| Ok(()))?.errors.is_empty());
    // While it is held it can't be undone, and hides nothing else.
    assert_eq!(
        history.last_operation()?.unwrap().kind,
        OperationKind::Create
    );
    let journal = job.path().to_owned();
    drop(job);
    let (trashed, errors) = history.trash(&Trash, std::slice::from_ref(&file));
    assert_eq!((trashed, errors.len()), (1, 0), "{errors:?}");
    assert!(!file.try_exists()?);

    let last = history.last_operation()?.unwrap();
    assert_eq!((last.kind, last.count), (OperationKind::Trash, 1));
    assert_eq!(last.name, "new.txt");
    assert!(history.undo_if_latest(&Trash, &journal).is_err());
    assert!(!file.try_exists()?);
    assert_eq!(fixture.undo()?, Some(1));
    assert_eq!(fs::read(&file)?, b"form");
    assert_eq!(history.undo_if_latest(&Trash, &journal)?, Some(1));
    assert_eq!(fs::read(&template)?, b"form");
    assert_eq!(fixture.undo()?, Some(1), "the new file");
    assert!(!file.try_exists()?);
    assert_eq!(fixture.undo()?, Some(1), "the new folder");
    assert_eq!(fixture.names()?, ["template.txt"]);
    assert_eq!(fixture.undo()?, None);
    Ok(())
}

#[test]
fn a_folder_made_for_items_goes_when_they_come_back() -> Result {
    let fixture = Fixture::new()?;
    let (root, history) = (&fixture.root, fixture.history());
    let gather = |name: &str| -> Result<PathBuf> {
        let item = root.join("item");
        fs::write(&item, b"x")?;
        let folder = history.make_folder_for_items(root, OsStr::new(name))?;
        let mut job = Job::create(&fixture.jobs, &[item], &folder, Transfer::Move, |_| Ok(()))?;
        assert!(job.run(|_| Ok(()))?.errors.is_empty());
        Ok(folder)
    };
    gather("New")?;
    assert_eq!(fixture.undo()?, Some(1));
    assert_eq!(fixture.names()?, ["item"], "one step takes back both");
    assert_eq!(fixture.undo()?, None);

    let folder = gather("Newer")?;
    fs::write(folder.join("mine"), b"keep")?;
    assert_eq!(fixture.undo()?, Some(1));
    assert_eq!(fs::read(folder.join("mine"))?, b"keep");
    Ok(())
}

#[test]
fn undo_never_takes_a_name_that_is_used_again() -> Result {
    let fixture = Fixture::new()?;
    let history = fixture.history();
    let file = fixture.root.join("a.txt");
    fs::write(&file, b"first")?;
    assert_eq!(history.trash(&Trash, std::slice::from_ref(&file)).0, 1);
    fs::write(&file, b"second")?;
    assert!(fixture.undo().is_err());
    assert_eq!(fs::read(&file)?, b"second");
    fs::rename(&file, fixture.root.join("b.txt"))?;
    assert_eq!(fixture.undo()?, Some(1), "it can be tried again");
    assert_eq!(fs::read(&file)?, b"first");

    let made = history.make_file(&fixture.root, OsStr::new("made.txt"), None)?;
    fs::remove_file(&made)?;
    fs::write(&made, b"someone else's")?;
    assert!(fixture.undo().is_err());
    assert_eq!(fs::read(&made)?, b"someone else's");
    Ok(())
}

#[test]
fn a_new_item_never_replaces_one() -> Result {
    let fixture = Fixture::new()?;
    let (root, history) = (&fixture.root, fixture.history());
    fs::write(root.join("Taken"), b"kept")?;
    fs::write(root.join("Page.url"), b"kept")?;
    fs::write(root.join("form"), b"form")?;
    let name = OsStr::new("taken");
    assert!(history.make_folder(root, name).is_err());
    assert!(history.make_file(root, name, None).is_err());
    assert!(
        history
            .make_file(root, name, Some(&root.join("form")))
            .is_err()
    );
    let page = OsStr::new("Page");
    assert!(
        history
            .make_url_link(root, page, "https://a.example/")
            .is_err()
    );
    assert_eq!(fs::read(root.join("Taken"))?, b"kept");
    assert_eq!(fs::read(root.join("Page.url"))?, b"kept");
    assert_eq!(fixture.names()?, ["Page.url", "Taken", "form"]);
    let made = history.make_url_link(root, OsStr::new("Other"), "https://a.example/")?;
    assert_eq!(
        fs::read_to_string(made)?,
        "[InternetShortcut]\r\nURL=https://a.example/\r\n"
    );
    let link = history.make_link(root, OsStr::new("Link"), &root.join("form"))?;
    assert!(link.symlink_metadata().is_ok());
    assert_eq!(
        history.last_operation()?.unwrap().name,
        link.file_name().unwrap()
    );
    Ok(())
}

#[test]
fn a_file_from_a_windows_template_can_be_taken_back() -> Result {
    let fixture = Fixture::new()?;
    let history = fixture.history();
    let catalog = xx_ops::windows::templates::discover_templates();
    let text = (catalog.entries.iter())
        .find(|entry| {
            !entry.requires_explorer()
                && Path::new(entry.suggested_name()).extension() == Some(OsStr::new("txt"))
        })
        .ok_or("no text file")?;
    let make = |name: &str| history.make_from_template(&fixture.root, OsStr::new(name), text);
    assert_eq!(make("notes.txt")?, fixture.root.join("notes.txt"));
    assert_eq!(make("notes.txt")?, fixture.root.join("notes (2).txt"));
    assert_eq!(fixture.undo()?, Some(1));
    assert_eq!(fixture.names()?, ["notes.txt"]);
    assert!(make("a:b").is_err());
    Ok(())
}

#[test]
fn links_to_several_items_are_one_step() -> Result {
    let fixture = Fixture::new()?;
    let (root, history) = (&fixture.root, fixture.history());
    fs::write(root.join("a.txt"), b"a")?;
    fs::create_dir(root.join("v1.2"))?;
    fs::create_dir(root.join("to"))?;
    let targets = [root.join("a.txt"), root.join("gone"), root.join("v1.2")];
    // Symbolic links, or shortcuts where Windows allows none.
    let names = |made: &[PathBuf]| -> Vec<String> {
        made.iter()
            .map(|path| path.file_name().unwrap().to_string_lossy().into_owned())
            .map(|name| name.strip_suffix(".lnk").unwrap_or(&name).to_owned())
            .collect()
    };

    let (made, errors) = history.make_aliases(&root.join("to"), &targets)?;
    assert_eq!(names(&made), ["a.txt", "v1.2"]);
    assert_eq!(errors.len(), 1);
    assert_eq!(fixture.undo()?, Some(2));
    assert_eq!(fs::read_dir(root.join("to"))?.count(), 0);

    // Next to the originals, twice.
    let (made, _) = history.make_aliases(root, &targets)?;
    assert_eq!(names(&made), ["a - Shortcut.txt", "v1.2 - Shortcut"]);
    let (made, _) = history.make_aliases(root, &targets[..1])?;
    assert_eq!(names(&made), ["a - Shortcut (2).txt"]);
    // What took its place isn't taken for the link.
    fs::remove_file(&made[0])?;
    fs::write(&made[0], b"mine")?;
    assert!(fixture.undo().is_err());
    assert_eq!(fs::read(&made[0])?, b"mine");
    assert_eq!(fs::read(root.join("a.txt"))?, b"a");
    Ok(())
}

#[test]
fn what_undo_took_back_can_be_done_again() -> Result {
    let fixture = Fixture::new()?;
    let (root, history) = (&fixture.root, fixture.history());
    assert_eq!(fixture.redo()?, None);

    // A new file, there and back twice.
    let file = history.make_file(root, OsStr::new("a.txt"), None)?;
    fs::write(&file, b"text")?;
    for _ in 0..2 {
        assert_eq!(fixture.undo()?, Some(1));
        assert!(!file.try_exists()?);
        let again = history.redo_operation()?.unwrap();
        assert_eq!((again.kind, again.count), (OperationKind::Create, 1));
        assert_eq!(again.name, "a.txt");
        assert_eq!(fixture.redo()?, Some(1));
        assert_eq!(fs::read(&file)?, b"text");
        assert_eq!(history.redo_operation()?, None);
        assert_eq!(fixture.redo()?, None);
    }

    // The Recycle Bin.
    let other = root.join("b");
    fs::create_dir(&other)?;
    fs::write(other.join("inside"), b"inside")?;
    let paths = [file.clone(), other.clone()];
    assert_eq!(history.trash(&Trash, &paths).0, 2);
    for _ in 0..2 {
        assert_eq!(fixture.undo()?, Some(2));
        assert_eq!(fs::read(other.join("inside"))?, b"inside");
        assert_eq!(fixture.redo()?, Some(2));
        assert_eq!(fixture.names()?, [""; 0]);
        let last = history.last_operation()?.unwrap();
        assert_eq!((last.kind, last.count), (OperationKind::Trash, 2));
    }
    assert_eq!(fixture.undo()?, Some(2));

    // A copy, and a move.
    let there = history.make_folder(root, OsStr::new("there"))?;
    for operation in [Transfer::Copy, Transfer::Move] {
        let mut job = Job::create(&fixture.jobs, &paths, &there, operation, |_| Ok(()))?;
        assert!(job.run(|_| Ok(()))?.errors.is_empty());
        drop(job);
        for _ in 0..2 {
            assert_eq!(fixture.undo()?, Some(2));
            assert_eq!(fs::read_dir(&there)?.count(), 0);
            assert_eq!(fixture.names()?, ["a.txt", "b", "there"]);
            assert_eq!(fixture.redo()?, Some(2));
            assert_eq!(fs::read(there.join("a.txt"))?, b"text");
            assert_eq!(fs::read(there.join("b").join("inside"))?, b"inside");
            assert_eq!(file.try_exists()?, operation == Transfer::Copy);
        }
        assert_eq!(fixture.undo()?, Some(2));
    }
    Ok(())
}

#[test]
fn redo_makes_the_folder_for_the_items_again() -> Result {
    let fixture = Fixture::new()?;
    let (root, history) = (&fixture.root, fixture.history());
    let item = root.join("item");
    fs::write(&item, b"x")?;
    let folder = history.make_folder_for_items(root, OsStr::new("New"))?;
    let mut job = Job::create(&fixture.jobs, &[item], &folder, Transfer::Move, |_| Ok(()))?;
    assert!(job.run(|_| Ok(()))?.errors.is_empty());
    drop(job);
    for _ in 0..2 {
        assert_eq!(fixture.undo()?, Some(1));
        assert_eq!(fixture.names()?, ["item"]);
        assert_eq!(fixture.redo()?, Some(1));
        assert_eq!(fixture.names()?, ["New"]);
        assert_eq!(fs::read(folder.join("item"))?, b"x");
    }
    assert_eq!(fixture.undo()?, Some(1));
    // Someone else's folder of that name isn't used.
    fs::create_dir(&folder)?;
    let error = fixture.redo().unwrap_err().to_string();
    assert!(error.contains("is now in"), "{error}");
    assert_eq!(fixture.names()?, ["New", "item"]);
    Ok(())
}

#[test]
fn redo_changes_nothing_if_something_else_changed() -> Result {
    let fixture = Fixture::new()?;
    let (root, history) = (&fixture.root, fixture.history());
    let (one, two) = (root.join("one"), root.join("two"));
    fs::write(&one, b"1")?;
    fs::write(&two, b"2")?;
    let paths = [one.clone(), two.clone()];

    // To the Recycle Bin again: one of them was written to.
    assert_eq!(history.trash(&Trash, &paths).0, 2);
    assert_eq!(fixture.undo()?, Some(2));
    fs::write(&one, b"changed")?;
    let error = fixture.redo().unwrap_err().to_string();
    assert!(error.contains("changed or moved"), "{error}");
    assert_eq!(fixture.names()?, ["one", "two"]);

    // Copied again: one name is taken by now.
    let there = root.join("there");
    fs::create_dir(&there)?;
    for operation in [Transfer::Copy, Transfer::Move] {
        let mut job = Job::create(&fixture.jobs, &paths, &there, operation, |_| Ok(()))?;
        assert!(job.run(|_| Ok(()))?.errors.is_empty());
        drop(job);
        assert_eq!(fixture.undo()?, Some(2));
        fs::write(there.join("two"), b"mine")?;
        let error = fixture.redo().unwrap_err().to_string();
        assert!(error.contains("is now in"), "{error}");
        assert!(!there.join("one").try_exists()?);
        assert_eq!(fs::read(there.join("two"))?, b"mine");
        // With the name free again it goes on.
        fs::remove_file(there.join("two"))?;
        assert_eq!(fixture.redo()?, Some(2));
        assert_eq!(fs::read(there.join("two"))?, b"2");
        assert_eq!(fixture.undo()?, Some(2));
    }

    // Something newer ends it.
    history.make_folder(root, OsStr::new("newer"))?;
    assert_eq!(history.redo_operation()?, None);
    assert_eq!(fixture.redo()?, None);
    Ok(())
}

#[test]
fn a_copy_that_was_redone_and_then_changed_stays() -> Result {
    let fixture = Fixture::new()?;
    let (from, there) = (fixture.root.join("a"), fixture.root.join("there"));
    fs::write(&from, b"a")?;
    fs::create_dir(&there)?;
    let mut job = Job::create(&fixture.jobs, &[from], &there, Transfer::Copy, |_| Ok(()))?;
    assert!(job.run(|_| Ok(()))?.errors.is_empty());
    drop(job);
    assert_eq!(fixture.undo()?, Some(1));
    assert_eq!(fixture.redo()?, Some(1));
    fs::write(there.join("a"), b"worked on")?;
    assert!(fixture.undo().is_err());
    assert_eq!(fs::read(there.join("a"))?, b"worked on");
    Ok(())
}

#[test]
fn redo_goes_on_after_an_error_halfway() -> Result {
    use std::os::windows::fs::OpenOptionsExt;
    let fixture = Fixture::new()?;
    let (one, two) = (fixture.root.join("one"), fixture.root.join("two"));
    fs::write(&one, b"1")?;
    fs::write(&two, b"2")?;
    let paths = [one, two.clone()];
    assert_eq!(fixture.history().trash(&Trash, &paths).0, 2);
    assert_eq!(fixture.undo()?, Some(2));
    // A program that has it open and won't let it go.
    let held = fs::OpenOptions::new().read(true).share_mode(3).open(&two)?;
    assert!(fixture.redo().is_err());
    assert_eq!(fixture.names()?, ["two"]);
    drop(held);
    assert_eq!(fixture.history().redo_operation()?.unwrap().count, 1);
    assert_eq!(fixture.redo()?, Some(1));
    assert_eq!(fixture.names()?, [""; 0]);
    // Two steps for Undo, and nothing is lost.
    assert_eq!(fixture.undo()?, Some(1));
    assert_eq!(fixture.undo()?, Some(1));
    assert_eq!(fixture.names()?, ["one", "two"]);
    Ok(())
}
