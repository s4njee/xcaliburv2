//! WIN-O08. All mutations, including the injected races, stay inside disposable fixtures.
#![cfg(windows)]

use std::{
    ffi::{OsStr, OsString},
    fs, io,
    os::windows::{ffi::OsStringExt, fs::OpenOptionsExt},
    path::Path,
    process::Command,
};
use xx_ops::windows::{
    Dir,
    delete::ReadOnlyPolicy,
    failures::{AccessCheck, Classification, FailureKind},
};
use xx_winapi::errors::FileFailure;

fn junction(link: &Path, target: &Path) -> io::Result<()> {
    let output = Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-Command",
            "$ErrorActionPreference = 'Stop'; New-Item -ItemType Junction -Path $env:XXPLORER_TEST_LINK -Target $env:XXPLORER_TEST_TARGET | Out-Null"])
        .env("XXPLORER_TEST_LINK", link)
        .env("XXPLORER_TEST_TARGET", target)
        .output()?;
    assert!(
        output.status.success(),
        "creating fixture junction: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(())
}

fn readonly(path: &Path, value: bool) -> io::Result<()> {
    let mut permissions = fs::metadata(path)?.permissions();
    permissions.set_readonly(value);
    fs::set_permissions(path, permissions)
}

#[test]
fn t_reparse_01_removes_the_junctions_not_their_targets_or_loop()
-> Result<(), Box<dyn std::error::Error>> {
    let temp = tempfile::tempdir()?;
    let tree = temp.path().join("tree");
    let outside = temp.path().join("outside");
    fs::create_dir_all(tree.join("child"))?;
    fs::create_dir(&outside)?;
    fs::write(outside.join("sentinel"), b"outside bytes")?;
    fs::write(tree.join("child/data"), b"inside bytes")?;
    junction(&tree.join("outside-link"), &outside)?;
    junction(&tree.join("child/back-to-tree"), &tree)?;
    junction(&temp.path().join("selected-link"), &outside)?;
    let parent = Dir::open_absolute(temp.path())?;

    let link = parent.prepare_permanent_delete(OsStr::new("selected-link"))?;
    assert!(link.observed().is_reparse_point());
    assert_eq!(
        link.confirm(ReadOnlyPolicy::Keep, |_, _| Ok(()))?.removed,
        1
    );
    assert!(!temp.path().join("selected-link").exists());
    let tree_delete = parent.prepare_permanent_delete(OsStr::new("tree"))?;
    assert_eq!(
        tree_delete
            .confirm(ReadOnlyPolicy::Keep, |_, _| Ok(()))?
            .removed,
        5
    );
    assert!(!tree.exists());
    assert_eq!(fs::read(outside.join("sentinel"))?, b"outside bytes");
    println!(
        "T-REPARSE-01 preserved bytes beyond both the selected junction and the junction loop"
    );
    Ok(())
}

#[test]
fn readonly_requires_its_own_confirmation_and_does_not_change_another_hardlink()
-> Result<(), Box<dyn std::error::Error>> {
    let temp = tempfile::tempdir()?;
    let name = OsStr::new("selected");
    let selected = temp.path().join(name);
    let alias = temp.path().join("unselected-alias");
    fs::write(&selected, b"leave the alias alone")?;
    fs::hard_link(&selected, &alias)?;
    readonly(&selected, true)?;
    let parent = Dir::open_absolute(temp.path())?;
    let preview = parent.prepare_permanent_delete(name)?;
    assert!(preview.observed().is_read_only_file());
    assert_eq!(preview.name(), name);
    assert!(selected.exists());
    let failure = preview
        .confirm(ReadOnlyPolicy::Keep, |_, _| Ok(()))
        .unwrap_err();
    assert_eq!(failure.progress.removed, 0);
    assert_eq!(
        Classification::of(&failure, AccessCheck::Other).kind,
        FailureKind::ReadOnlyNeedsConfirmation
    );
    assert!(selected.exists());
    assert!(fs::metadata(&alias)?.permissions().readonly());

    let preview = parent.prepare_permanent_delete(name)?;
    assert_eq!(
        preview
            .confirm(ReadOnlyPolicy::DeleteConfirmed, |_, _| Ok(()))?
            .removed,
        1
    );
    assert!(!selected.exists());
    assert_eq!(fs::read(&alias)?, b"leave the alias alone");
    assert!(fs::metadata(&alias)?.permissions().readonly());
    readonly(&alias, false)?;
    Ok(())
}

#[test]
fn a_swapped_root_is_refused_even_after_confirmation() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let src = temp.path().join("selected");
    fs::write(&src, b"first")?;
    let parent = Dir::open_absolute(temp.path())?;
    let preview = parent.prepare_permanent_delete(OsStr::new("selected"))?;
    fs::rename(&src, temp.path().join("moved-aside"))?;
    fs::write(&src, b"newer")?;
    let failure = preview
        .confirm(ReadOnlyPolicy::DeleteConfirmed, |_, _| Ok(()))
        .unwrap_err();
    assert_eq!(failure.progress.removed, 0);
    assert_eq!(
        Classification::of(&failure, AccessCheck::Other).kind,
        FailureKind::EntryChanged
    );
    assert_eq!(fs::read(&src)?, b"newer");
    assert_eq!(fs::read(temp.path().join("moved-aside"))?, b"first");
    Ok(())
}

#[test]
fn a_descendant_swap_after_enumeration_is_refused() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let tree = temp.path().join("tree");
    let item = tree.join("item");
    let moved = temp.path().join("moved");
    fs::create_dir(&tree)?;
    fs::write(&item, b"initial")?;
    let parent = Dir::open_absolute(temp.path())?;
    let preview = parent.prepare_permanent_delete(OsStr::new("tree"))?;
    let mut changed = false;
    let failure = preview
        .confirm(ReadOnlyPolicy::Keep, |entry, _| {
            if !changed && entry == Path::new("tree/item") {
                fs::rename(&item, &moved)?;
                fs::write(&item, b"substitute")?;
                changed = true;
            }
            Ok(())
        })
        .unwrap_err();
    assert!(changed, "{failure:?}");
    assert_eq!(failure.progress.removed, 0);
    assert_eq!(
        Classification::of(&failure, AccessCheck::Other).kind,
        FailureKind::EntryChanged
    );
    assert_eq!(fs::read(&item)?, b"substitute");
    assert_eq!(fs::read(&moved)?, b"initial");
    Ok(())
}

#[test]
fn a_late_arrival_is_not_deleted_and_partial_progress_is_reported() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let tree = temp.path().join("tree");
    fs::create_dir(&tree)?;
    fs::write(tree.join("first"), b"old file")?;
    let parent = Dir::open_absolute(temp.path())?;
    let preview = parent.prepare_permanent_delete(OsStr::new("tree"))?;
    let mut created = false;
    let failure = preview
        .confirm(ReadOnlyPolicy::Keep, |entry, _| {
            if !created && entry == Path::new("tree/first") {
                fs::write(tree.join("late"), b"new file")?;
                created = true;
            }
            Ok(())
        })
        .unwrap_err();
    assert!(created, "{failure:?}");
    assert_eq!(failure.progress.removed, 1);
    assert_eq!(failure.entry, Path::new("tree"));
    assert_eq!(
        Classification::of(&failure, AccessCheck::Other).kind,
        FailureKind::Native(FileFailure::DirectoryNotEmpty)
    );
    assert!(!tree.join("first").exists());
    assert_eq!(fs::read(tree.join("late"))?, b"new file");
    Ok(())
}

#[test]
fn cancellation_stops_before_the_next_mutation() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let tree = temp.path().join("tree");
    fs::create_dir(&tree)?;
    fs::write(tree.join("first"), b"first")?;
    fs::write(tree.join("second"), b"second")?;
    let parent = Dir::open_absolute(temp.path())?;
    let preview = parent.prepare_permanent_delete(OsStr::new("tree"))?;
    let cancelled = preview
        .confirm(ReadOnlyPolicy::Keep, |_, status| {
            if status.removed == 1 {
                return Err(io::ErrorKind::Interrupted.into());
            }
            Ok(())
        })
        .unwrap_err();
    assert_eq!(cancelled.progress.removed, 1, "{cancelled:?}");
    assert_eq!(cancelled.source.kind(), io::ErrorKind::Interrupted);
    assert_eq!(fs::read_dir(&tree)?.count(), 1);
    Ok(())
}

#[test]
fn a_lock_is_not_bypassed_even_with_readonly_confirmation() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let path = temp.path().join("item");
    fs::write(&path, b"original bytes")?;
    let _held = fs::OpenOptions::new()
        .read(true)
        .share_mode(3)
        .open(&path)?;
    let parent = Dir::open_absolute(temp.path())?;
    let preview = parent.prepare_permanent_delete(OsStr::new("item"))?;
    let failure = preview
        .confirm(ReadOnlyPolicy::DeleteConfirmed, |_, _| Ok(()))
        .unwrap_err();
    assert_eq!(failure.progress.removed, 0);
    assert_eq!(
        Classification::of(&failure, AccessCheck::Other).kind,
        FailureKind::Native(FileFailure::SharingViolation)
    );
    assert_eq!(fs::read(&path)?, b"original bytes");
    Ok(())
}

#[test]
fn deletes_multiple_enumeration_batches_and_literal_utf16_existing_names()
-> Result<(), Box<dyn std::error::Error>> {
    let temp = tempfile::tempdir()?;
    let tree = temp.path().join("tree");
    fs::create_dir(&tree)?;
    let literal = xx_core::windows_path::resolve_folder_argument(&tree)?;
    for index in 0..150 {
        fs::write(
            literal.join(format!("{index:03}{}", "a".repeat(225))),
            b"one",
        )?;
    }
    fs::write(literal.join("old."), b"trailing dot")?;
    fs::write(
        literal.join(OsString::from_wide(&[120, 0xd800])),
        b"raw name",
    )?;
    let parent = Dir::open_absolute(temp.path())?;
    let preview = parent.prepare_permanent_delete(OsStr::new("tree"))?;
    assert_eq!(
        preview
            .confirm(ReadOnlyPolicy::Keep, |_, _| Ok(()))?
            .removed,
        153
    );
    assert!(!tree.exists());
    Ok(())
}
