//! WIN-T02. Only exact items created by these tests are confirmed for purge.
#![cfg(windows)]

use std::{ffi::OsStr, fs, io, path::Path, process::Command};
use xx_ops::{
    Trash,
    windows::{
        Dir,
        trash::bin::{BinItem, EmptyPlan},
    },
};
use xx_winapi::directory::{Directory, trash::Recycled};

fn shell_put(path: &Path, name: &OsStr) -> io::Result<(Recycled, std::path::PathBuf)> {
    // Use a disposable ordinary folder directly, as Explorer does, so no session
    // undo record is needed for the view to know its original path.
    let mut native = std::ffi::OsString::from(r"\\?\");
    native.push(path);
    let dir = Directory::open_verbatim(Path::new(&native))?;
    let observed = dir.inspect_rename(name)?;
    Ok((
        dir.recycle_checked(name, observed)?,
        dir.recycle_display_folder()?,
    ))
}

fn by_location(rows: &[BinItem], folder: &Path, name: &OsStr) -> io::Result<BinItem> {
    rows.iter()
        .find(|item| item.original_folder.as_deref() == Some(folder) && item.name == name)
        .cloned()
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                "Test item is missing from the Recycle Bin",
            )
        })
}

#[test]
fn native_bin_columns_distinguish_identical_names_and_restore_exact_extensions() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let left = root.path().join("First");
    let right = root.path().join("Second");
    fs::create_dir(&left)?;
    fs::create_dir(&right)?;
    let name = OsStr::new("État.tar.gz");
    fs::write(left.join(name), b"first fixture")?;
    fs::write(right.join(name), b"second fixture")?;
    let (_, left_location) = shell_put(&left, name)?;
    let (_, right_location) = shell_put(&right, name)?;
    let listed = Trash.list_bin(&[])?;
    let first = by_location(&listed, &left_location, name)?;
    let second = by_location(&listed, &right_location, name)?;
    for row in [&first, &second] {
        assert!(row.can_restore() && row.can_empty());
        assert!(row.deleted.is_some_and(|ticks| ticks > 0));
        assert!(
            row.date_label
                .as_ref()
                .is_some_and(|label| !label.is_empty())
        );
    }

    let mut restore = first.prepare_restore()?;
    let report = Trash.undo_recycle(&mut restore)?;
    assert!(report.metadata_error.is_none() && report.cleanup_error.is_none());
    assert_eq!(fs::read(left.join(name))?, b"first fixture");
    assert!(!right.join(name).exists());
    let after = Trash.list_bin(&[])?;
    assert!(by_location(&after, &left_location, name).is_err());
    Trash.undo_recycle(&mut second.prepare_restore()?)?;
    assert_eq!(fs::read(right.join(name))?, b"second fixture");
    Ok(())
}

#[test]
fn an_app_recycled_item_uses_its_session_origin_and_survives_a_conflict() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    // The Recycle Bin has the folder's long name, and %TEMP% may be a short one.
    let folder = fs::canonicalize(root.path())?;
    let folder = Path::new(folder.to_str().unwrap().trim_start_matches(r"\\?\"));
    let dir = Dir::open_absolute(root.path())?;
    let name = OsStr::new("Original.txt");
    fs::write(root.path().join(name), b"app fixture")?;
    let undo = Trash
        .recycle(dir.prepare_trash(name)?)
        .map_err(io::Error::other)?;
    let rows = Trash.list_bin(std::slice::from_ref(&undo))?;
    let row = rows.iter().find(|row| row.matches_undo(&undo)).unwrap();
    assert_eq!(row.name, name);
    assert_eq!(row.original_folder.as_deref(), Some(folder));
    let mut record = row.prepare_restore()?;
    fs::write(root.path().join("ORIGINAL.TXT"), b"other data")?;
    assert_eq!(
        Trash.undo_recycle(&mut record).unwrap_err().kind(),
        io::ErrorKind::AlreadyExists
    );
    fs::rename(
        root.path().join("ORIGINAL.TXT"),
        root.path().join("other.txt"),
    )?;
    Trash.undo_recycle(&mut record)?;
    assert_eq!(fs::read(root.path().join(name))?, b"app fixture");
    assert_eq!(fs::read(root.path().join("other.txt"))?, b"other data");
    Ok(())
}

#[test]
fn empty_confirmation_removes_only_the_reviewed_items_not_new_arrivals() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let removed = OsStr::new("Purge-this-tree");
    let future = OsStr::new("Still-here.txt");
    let reviewed_file = OsStr::new("Purge-this-file.txt");
    fs::create_dir(root.path().join(removed))?;
    let outside = root.path().join("not-recycled");
    fs::create_dir(&outside)?;
    fs::write(outside.join("protected"), b"never delete this fixture")?;
    fs::write(
        root.path().join(removed).join("owned-test-child"),
        b"only this fixture",
    )?;
    let junction = Command::new("cmd")
        .args(["/d", "/c", "mklink", "/j"])
        .arg(root.path().join(removed).join("outside-link"))
        .arg(&outside)
        .output()?;
    assert!(junction.status.success(), "{junction:?}");
    let (_, location) = shell_put(root.path(), removed)?;
    fs::write(root.path().join(reviewed_file), b"reviewed file")?;
    shell_put(root.path(), reviewed_file)?;
    let rows = Trash.list_bin(&[])?;
    let row = by_location(&rows, &location, removed)?;
    let file = by_location(&rows, &location, reviewed_file)?;
    let canceled = EmptyPlan::from_displayed(std::slice::from_ref(&row));
    assert_eq!(canceled.count(), 1);
    drop(canceled);
    assert!(by_location(&Trash.list_bin(&[])?, &location, removed).is_ok());

    let confirmed = EmptyPlan::from_displayed(&[row, file]);
    fs::write(root.path().join(future), b"arrived later")?;
    shell_put(root.path(), future)?;
    let result = confirmed.confirm()?;
    assert_eq!(
        (result.removed(), result.missing, result.failed),
        (2, 0, 0),
        "{:?}",
        result.first_error
    );
    assert_eq!(
        fs::read(outside.join("protected"))?,
        b"never delete this fixture"
    );
    let after = Trash.list_bin(&[])?;
    assert!(by_location(&after, &location, removed).is_err());
    assert!(by_location(&after, &location, reviewed_file).is_err());
    let other = by_location(&after, &location, future)?;
    Trash.undo_recycle(&mut other.prepare_restore()?)?;
    assert_eq!(fs::read(root.path().join(future))?, b"arrived later");
    Ok(())
}

#[test]
fn a_retired_snapshot_cannot_remove_a_new_recycled_file_at_the_same_display_path() -> io::Result<()>
{
    let root = tempfile::tempdir()?;
    let name = OsStr::new("Same.txt");
    fs::write(root.path().join(name), b"old fixture")?;
    let (_, location) = shell_put(root.path(), name)?;
    let old = by_location(&Trash.list_bin(&[])?, &location, name)?;
    let plan = EmptyPlan::from_displayed(std::slice::from_ref(&old));
    Trash.undo_recycle(&mut old.prepare_restore()?)?;
    fs::write(root.path().join(name), b"new fixture")?;
    shell_put(root.path(), name)?;

    let outcome = plan.confirm()?;
    assert_eq!(
        (outcome.removed(), outcome.missing, outcome.failed),
        (0, 1, 0)
    );
    let new = by_location(&Trash.list_bin(&[])?, &location, name)?;
    Trash.undo_recycle(&mut new.prepare_restore()?)?;
    assert_eq!(fs::read(root.path().join(name))?, b"new fixture");
    Ok(())
}

/// Windows makes a drive's Recycle Bin with the first item in it. `XXPLORER_TEST_NEW_BIN` is the
/// root of a drive made for tests, whose bin is removed.
#[test]
#[ignore = "needs a drive made for tests"]
fn a_drive_without_a_bin_yet_takes_several_items_at_once() -> io::Result<()> {
    let drive = std::env::var("XXPLORER_TEST_NEW_BIN").expect("XXPLORER_TEST_NEW_BIN names it");
    let mut failed = Vec::new();
    for _ in 0..20 {
        let bin = format!("{drive}$Recycle.Bin");
        if Path::new(&bin).exists() {
            let status = Command::new("cmd")
                .args(["/c", "rd", "/s", "/q", &bin])
                .status()?;
            assert!(status.success() && !Path::new(&bin).exists());
        }
        let root = tempfile::tempdir_in(&drive)?;
        let start = std::sync::Barrier::new(8);
        std::thread::scope(|scope| {
            let threads: Vec<_> = (0..8)
                .map(|number| {
                    let (root, start) = (root.path(), &start);
                    scope.spawn(move || {
                        let file = root.join(format!("{number}.txt"));
                        fs::write(&file, b"x")?;
                        start.wait();
                        Trash.put(&file).map_err(io::Error::other)?;
                        assert!(!file.exists());
                        io::Result::Ok(())
                    })
                })
                .collect();
            for thread in threads {
                failed.extend(thread.join().unwrap().err());
            }
        });
    }
    assert!(failed.is_empty(), "{} of 160: {failed:#?}", failed.len());
    Ok(())
}
