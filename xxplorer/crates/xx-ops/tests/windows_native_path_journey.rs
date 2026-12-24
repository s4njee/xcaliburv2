//! T-NAME-01. Take one actual NTFS name across a store, listing, checked rename,
//! staged copy and a journal-based restore. No user data or global settings.
#![cfg(windows)]

use std::{
    ffi::{OsStr, OsString},
    fs, io,
    os::windows::ffi::{OsStrExt, OsStringExt},
    path::Path,
};
use xx_core::{tags::TagStore, windows_listing::read_folder};
use xx_ops::windows::{
    Dir,
    overwrite::{
        Checkpoint, Completion, DISPLACED_ITEM, OverwriteJournal, OverwriteOffer, STAGED_ITEM,
    },
    rename::{RenameCheckpoint, RenameChoice, RenameJob},
};

fn assert_listed(dir: &Path, name: &OsStr) -> io::Result<()> {
    assert!(
        read_folder(dir)?
            .iter()
            .any(|row| row.name.encode_wide().eq(name.encode_wide()))
    );
    Ok(())
}

fn stop() -> io::Error {
    io::Error::new(io::ErrorKind::Interrupted, "fixture checkpoint")
}

#[test]
fn native_name_survives_a_store_read_rename_recovery_copy_and_rollback()
-> Result<(), Box<dyn std::error::Error>> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    let files = root.join("files");
    let jobs = root.join("jobs");
    fs::create_dir(&files)?;
    fs::create_dir(&jobs)?;
    let dir = Dir::open_absolute(&files)?;
    let journals = Dir::open_absolute(&jobs)?;
    let original = OsString::from_wide(&[0xd800, 0xd83d, 0xdc31, 0x2e, 0x20]);
    let renamed = OsString::from_wide(&[0xdc00, 0xd83d, 0xdc31, 0x2d, 0x61]);
    let copied = OsString::from_wide(&[0xdc00, 0xd83d, 0xdc31, 0x2d, 0x62]);
    const DATA: &[u8] = b"original raw name";
    const NEIGHBOR: &[u8] = b"not selected";
    const REPLACEMENT: &[u8] = b"pending replacement";
    let path = files.join(&original);
    fs::write(&path, DATA)?;
    fs::write(files.join("neighbor"), NEIGHBOR)?;
    let mut tags = TagStore::open_in(&root)?;
    assert!(tags.note(&path, "fixture", true));
    tags.save()?;
    let tags = TagStore::open_in(&root)?;
    let selected = tags.find("fixture").unwrap().paths.first().unwrap();
    let name = selected.file_name().unwrap();
    assert!(name.encode_wide().eq(original.encode_wide()));
    assert_listed(&files, name)?;

    let observed = dir.inspect_rename(name)?;
    let mut job = RenameJob::begin(
        &journals,
        "raw-name",
        &dir,
        &[RenameChoice {
            source: name.to_owned(),
            target: renamed.clone(),
            observed,
        }],
    )?;
    let incomplete = job.resume(|step| {
        if step == RenameCheckpoint::ParkedItem(0) {
            Err(stop())
        } else {
            Ok(())
        }
    });
    assert_eq!(incomplete.unwrap_err().kind(), io::ErrorKind::Interrupted);
    drop(job);
    assert!(!path.try_exists()?);
    assert!(!files.join(&renamed).try_exists()?);
    assert_eq!(
        RenameJob::open(&journals, "raw-name")?
            .resume(|_| Ok(()))?
            .renamed,
        1
    );
    assert_listed(&files, &renamed)?;
    assert_eq!(fs::read(files.join(&renamed))?, DATA);
    let source = dir.open_entry(&renamed)?.stamp()?;
    assert_eq!(source.file_id, observed.stamp.file_id);

    let stage = dir.create_stage(".xxpart-native-copy")?;
    let file = OsStr::new("ready");
    let ready = stage.copy_regular_from(&dir, &renamed, source, file, |_| Ok(()))?;
    dir.publish_regular_copy(&stage, file, &ready, &copied)?;
    assert_listed(&files, &copied)?;
    assert_eq!(fs::read(files.join(&copied))?, DATA);

    let replacement_dir = dir.create_stage(".xxpart-native-undo")?;
    let replacement = files.join(".xxpart-native-undo");
    fs::write(replacement.join(STAGED_ITEM), REPLACEMENT)?;
    let offer = OverwriteOffer::inspect(&dir, &renamed)?;
    let ready = replacement_dir
        .open_entry(OsStr::new(STAGED_ITEM))?
        .stamp()?;
    let mut undo = OverwriteJournal::begin_confirmed(
        &journals,
        "raw-undo",
        offer,
        &replacement_dir,
        ".xxpart-native-undo",
        ready,
    )?;
    let stopped = undo.recover(|step| {
        if step == Checkpoint::OldMoved {
            Err(stop())
        } else {
            Ok(())
        }
    });
    assert_eq!(stopped.unwrap_err().kind(), io::ErrorKind::Interrupted);
    drop(undo);
    assert!(!files.join(&renamed).try_exists()?);
    assert_eq!(fs::read(replacement.join(DISPLACED_ITEM))?, DATA);
    let mut undo = OverwriteJournal::open(&journals, "raw-undo")?;
    assert_eq!(undo.rollback(|_| Ok(()))?, Completion::Restored);
    assert_listed(&files, &renamed)?;
    assert_eq!(dir.open_entry(&renamed)?.stamp()?.file_id, source.file_id);
    assert_eq!(fs::read(files.join(&renamed))?, DATA);
    assert_eq!(fs::read(files.join(&copied))?, DATA);
    assert_eq!(fs::read(files.join("neighbor"))?, NEIGHBOR);
    assert_eq!(fs::read(replacement.join(STAGED_ITEM))?, REPLACEMENT);
    assert!(!replacement.join(DISPLACED_ITEM).try_exists()?);
    Ok(())
}
