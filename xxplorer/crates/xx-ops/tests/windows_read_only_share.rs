//! Nothing is written to a share that is only read (N17, WIN-N05), whoever asks. A folder stands
//! in for the share. By itself in this file: which shares those are holds for the whole process.
#![cfg(windows)]

use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use xx_core::shares::{is_read_only_share, set_chosen};
use xx_ops::{
    AttributeChange, AttributeJob, EntryAttributes, ErasePlan, Job, Transfer, Trash, UndoHistory,
};

#[test]
fn nothing_is_written_to_a_share_that_is_only_read() {
    let root = tempfile::tempdir().unwrap();
    let base = xx_core::paths::canonicalize(root.path()).unwrap();
    let [share, local, jobs] = ["share", "local", "jobs"].map(|name| base.join(name));
    for folder in [&share, &local, &jobs] {
        fs::create_dir(folder).unwrap();
    }
    fs::write(share.join("there.txt"), b"there").unwrap();
    fs::write(local.join("mine.txt"), b"mine").unwrap();
    let locked = Arc::new(AtomicBool::new(false));
    let (now, at) = (locked.clone(), share.clone());
    // Undo knows folders by their full names.
    set_chosen(Some(Arc::new(move |path: &Path| {
        now.load(Ordering::Relaxed)
            && xx_core::windows_path::ordinary(path.to_owned()).starts_with(&at)
    })));

    let history = UndoHistory::new(&jobs);
    let trash = Trash::system(Path::new(""));
    let job = |sources: &[PathBuf], to: &Path, operation| {
        Job::create(&jobs, sources, to, operation, |_| Ok(()))
    };
    // Things to undo later, from when it could be written to.
    let mut copy = job(&[local.join("mine.txt")], &share, Transfer::Copy).unwrap();
    assert!(copy.run(|_| Ok(())).unwrap().errors.is_empty());
    drop(copy);

    locked.store(true, Ordering::Relaxed);
    let there = share.join("there.txt");
    let known = EntryAttributes::from(&fs::symlink_metadata(&there).unwrap());
    let hidden = AttributeChange::Windows {
        mask: 2,
        desired: 2,
    };
    let refused = |what: &str, result: anyhow::Result<()>| {
        let error = result.err().unwrap_or_else(|| panic!("{what} was allowed"));
        assert!(is_read_only_share(&error), "{what}: {error:#}");
    };
    let mine = [local.join("mine.txt")];
    let name = OsStr::new("new.txt");
    let theirs = std::slice::from_ref(&there);
    refused("copy", job(&mine, &share, Transfer::Copy).map(drop));
    refused("move onto", job(&mine, &share, Transfer::Move).map(drop));
    refused("move off", job(theirs, &local, Transfer::Move).map(drop));
    let names = [(there.clone(), name.to_owned())];
    refused(
        "rename",
        Job::rename(&jobs, &share, &names, |_| Ok(())).map(drop),
    );
    refused("folder", history.make_folder(&share, name).map(drop));
    refused("file", history.make_file(&share, name, None).map(drop));
    refused("link", history.make_link(&share, name, &mine[0]).map(drop));
    refused("links", history.make_aliases(&share, &mine).map(drop));
    refused(
        "address",
        history
            .make_url_link(&share, name, "https://example.com")
            .map(drop),
    );
    refused("recycle", trash.put(&there).map(drop));
    let (done, mut errors) = history.trash(&trash, theirs);
    assert_eq!(done, 0);
    refused("recycle with Undo", Err(errors.remove(0)));
    refused("delete", ErasePlan::prepare(&there).map(drop));
    refused(
        "attributes",
        known.set(&there, 2, 2).map(drop).map_err(Into::into),
    );
    refused(
        "attributes of a folder",
        AttributeJob::create(&jobs, &there, known, hidden).map(drop),
    );
    refused("undo", history.undo(&trash).map(drop));

    let mut names: Vec<_> = (fs::read_dir(&share).unwrap())
        .map(|entry| entry.unwrap().file_name())
        .collect();
    names.sort();
    assert_eq!(names, ["mine.txt", "there.txt"]);
    assert_eq!(fs::read(&there).unwrap(), b"there");
    // Reading is no matter.
    let mut off = job(theirs, &local, Transfer::Copy).unwrap();
    assert!(off.run(|_| Ok(())).unwrap().errors.is_empty());
    assert_eq!(fs::read(local.join("there.txt")).unwrap(), b"there");
    drop(off);

    locked.store(false, Ordering::Relaxed);
    // The copy off the share, then the one onto it.
    assert_eq!(history.undo(&trash).unwrap(), Some(1));
    assert_eq!(history.undo(&trash).unwrap(), Some(1));
    assert!(!share.join("mine.txt").exists());
}
