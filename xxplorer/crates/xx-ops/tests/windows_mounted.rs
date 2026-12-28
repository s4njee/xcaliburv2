//! Drives that are mounted in a folder instead of having a letter, and links to folders.
//! `XXPLORER_TEST_MOUNTED` names an empty folder with an empty NTFS disk made for the test in it.
#![cfg(windows)]

use std::ffi::OsStr;
use std::fs;
use std::os::windows::fs::symlink_dir;
use std::path::{Path, PathBuf};
use std::process::Command;

use xx_core::folder_tree::{has_subfolders, list_subfolders};
use xx_core::fs::{ListOptions, list_dir, stat_entry};
use xx_ops::windows::Dir;
use xx_ops::windows::delete::ReadOnlyPolicy;
use xx_ops::{ErasePlan, Job, OperationKind, Transfer, Trash, UndoHistory};
use xx_winapi::volumes::{free_space, root_of};

type Result<T = ()> = std::result::Result<T, Box<dyn std::error::Error>>;

#[test]
#[ignore = "needs a disk mounted in a folder"]
fn a_mounted_drive_is_a_folder_with_a_volume_of_its_own() -> Result {
    let at = std::env::var_os("XXPLORER_TEST_MOUNTED").expect("XXPLORER_TEST_MOUNTED names it");
    let at = PathBuf::from(at);
    let (parent, name) = (at.parent().unwrap(), at.file_name().unwrap());
    fs::create_dir(at.join("inside"))?;
    fs::write(at.join("kept"), b"kept")?;

    // It is marked, and is no link, in a listing, by itself and in the tree.
    let options = ListOptions::default();
    let listed = list_dir(parent, &options)?;
    let entry = listed.iter().find(|entry| entry.path == at).unwrap();
    for entry in [entry, &stat_entry(&at).unwrap()] {
        assert!(entry.mount_point && entry.is_dir && !entry.is_symlink);
        assert_eq!(entry.attributes & 0x400, 0);
    }
    let folders = list_subfolders(parent, &options)?;
    let folder = folders.iter().find(|folder| folder.path == at).unwrap();
    assert!(folder.mount_point && !folder.link);
    assert!(has_subfolders(&at, &options));

    // What is in it is on its volume, whose size the status bar shows.
    let root = root_of(&at.join("inside"))?;
    assert_eq!(root, root_of(&at)?);
    assert_ne!(root, root_of(parent)?);
    assert!(root.ends_with(name), "{root:?}");
    let (_, total) = free_space(&at.join("inside"))?;
    assert!(total < 1 << 30, "{total}");
    assert!(free_space(parent)?.1 > total);

    // A link to it leads to the volume too, but is a link.
    let temp = tempfile::tempdir()?;
    let link = temp.path().join("link");
    symlink_dir(&at, &link)?;
    let entry = stat_entry(&link).unwrap();
    assert!(entry.is_symlink && !entry.mount_point);
    assert_eq!(root_of(&link)?, root);

    // Jobs work in it as elsewhere.
    works_in(&at.join("inside"))?;
    works_in(&link.join("inside"))?;

    // Deleting the folder takes the drive out of it and leaves what is on the drive.
    let volume = fs::read_link(&at)?;
    let delete = Dir::open_absolute(parent)?.prepare_permanent_delete(name)?;
    let deleted = delete.confirm(ReadOnlyPolicy::Keep, |_, _| Ok(()));
    assert_eq!(deleted?.removed, 1);
    assert!(fs::symlink_metadata(&at).is_err());
    assert_eq!(fs::read(volume.join("kept"))?, b"kept");
    assert!(volume.join("inside").is_dir());
    Ok(())
}

#[test]
fn a_link_to_a_folder_is_listed_without_a_look_at_what_it_leads_to() -> Result {
    let temp = tempfile::tempdir()?;
    // No such computer: a look would wait for it, or send it the user's sign-in.
    let away = Path::new(r"\\xxplorer-test.invalid\share");
    symlink_dir(away, temp.path().join("away"))?;
    fs::create_dir(temp.path().join("folder"))?;
    fs::write(temp.path().join("file"), b"")?;
    let options = ListOptions::default();
    let started = std::time::Instant::now();
    let folders = list_subfolders(temp.path(), &options)?;
    let names: Vec<_> = (folders.iter())
        .map(|folder| (folder.path.file_name().unwrap(), folder.link))
        .collect();
    assert_eq!(
        names,
        [(OsStr::new("away"), true), (OsStr::new("folder"), false)]
    );
    assert!(folders.iter().all(|folder| !folder.mount_point));
    assert!(has_subfolders(temp.path(), &options));
    assert!(has_subfolders(&temp.path().join("away"), &options));
    assert!(!has_subfolders(&temp.path().join("folder"), &options));
    assert!(started.elapsed() < std::time::Duration::from_secs(1));
    Ok(())
}

/// Make, copy in and out, move, rename, recycle and delete in `folder`, and undo.
fn works_in(folder: &Path) -> Result {
    let temp = tempfile::tempdir()?;
    let jobs = temp.path().join("jobs");
    let history = UndoHistory::new(&jobs);
    let undo = || -> Result { Ok(history.undo(&Trash).map(drop)?) };
    let transfer = |from: &Path, to: &Path, how| -> Result {
        let mut job = Job::create(&jobs, &[from.to_owned()], to, how, |_| Ok(()))?;
        let outcome = job.run(|_| Ok(()))?;
        match outcome.errors.first() {
            Some(error) => Err(format!("{:#}", error.error).into()),
            None => Ok(()),
        }
    };

    let made = history.make_folder(folder, OsStr::new("made"))?;
    assert_eq!(made, folder.join("made"));
    let file = history.make_file(&made, OsStr::new("new.txt"), None)?;
    fs::write(&file, b"text")?;
    let outside = temp.path().join("outside");
    fs::create_dir(&outside)?;
    transfer(&file, &outside, Transfer::Copy)?;
    assert_eq!(fs::read(outside.join("new.txt"))?, b"text");
    fs::write(outside.join("other.txt"), b"other")?;
    transfer(&outside.join("other.txt"), &made, Transfer::Move)?;
    assert_eq!(fs::read(made.join("other.txt"))?, b"other");
    assert!(!outside.join("other.txt").exists());
    undo()?;
    assert!(outside.join("other.txt").exists() && !made.join("other.txt").exists());

    let (recycled, errors) = history.trash(&Trash, std::slice::from_ref(&file));
    assert!(recycled == 1 && errors.is_empty(), "{errors:?}");
    assert!(!file.exists());
    assert_eq!(
        history.last_operation()?.map(|last| last.kind),
        Some(OperationKind::Trash)
    );
    undo()?;
    assert_eq!(fs::read(&file)?, b"text");
    let erased = ErasePlan::prepare(&made)?;
    drop(erased);
    let (parent, name) = (made.parent().unwrap(), made.file_name().unwrap());
    let delete = Dir::open_shown(parent)?.prepare_permanent_delete(name)?;
    assert_eq!(
        delete.confirm(ReadOnlyPolicy::Keep, |_, _| Ok(()))?.removed,
        2
    );
    assert_eq!(fs::read_dir(folder)?.count(), 0);
    Ok(())
}

#[test]
fn jobs_work_in_a_folder_reached_through_a_link() -> Result {
    let temp = tempfile::tempdir()?;
    let real = temp.path().join("real");
    fs::create_dir_all(real.join("inside"))?;
    let link = temp.path().join("link");
    symlink_dir("real", &link)?;
    let junction = temp.path().join("junction");
    let made = Command::new("cmd")
        .args(["/d", "/c", "mklink", "/J"])
        .args([&junction, &real])
        .output()?;
    assert!(made.status.success(), "{made:?}");
    for way in [&link, &junction] {
        assert!(Dir::open_absolute(&way.join("inside")).is_err());
        works_in(way.join("inside").as_path())?;
        works_in(&real.join("inside"))?;
    }
    // The links are still links.
    assert!(fs::symlink_metadata(&link)?.is_symlink());
    assert!(fs::symlink_metadata(&junction)?.is_symlink());
    Ok(())
}
