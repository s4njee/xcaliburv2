//! Undo on Windows, read back from disk each time as after a restart. These use the real Recycle
//! Bin of the account that runs them.
#![cfg(windows)]

use std::ffi::OsStr;
use std::fs;
use std::path::PathBuf;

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
