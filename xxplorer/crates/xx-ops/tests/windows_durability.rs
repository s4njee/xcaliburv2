//! WIN-O04. Native flushes and a disposable-volume detach/reattach check.

#![cfg(windows)]

use std::ffi::OsStr;
use std::fs;
use std::io::{self, Write};
use std::path::PathBuf;

use xx_ops::windows::{
    Dir,
    durability::{Barrier, FlushLimit, FlushStatus},
    overwrite::{Completion, DISPLACED_ITEM, OverwriteJournal, OverwriteOffer, STAGED_ITEM},
};

#[test]
fn local_file_and_directory_report_the_native_flush_outcomes() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let folder = temp.path().join("held");
    fs::create_dir(&folder)?;
    let payload = vec![0xab; 128 * 1024];
    let name = OsStr::new("data");
    let held = Dir::open_absolute(&folder)?;
    let mut writer = held.create_staged_file(name)?;
    writer.write_all(&payload)?;
    let finished = writer.finish()?;
    assert_eq!(finished.flush_status(), FlushStatus::Acknowledged);
    assert_eq!(finished.stamp(), held.open_entry(name)?.stamp()?);

    let moved = temp.path().join("moved");
    fs::rename(&folder, &moved)?;
    fs::create_dir(&folder)?;
    fs::write(folder.join(name), b"different data")?;
    let namespace = held.flush_namespace()?;
    println!("NTFS namespace flush on the retained, renamed directory: {namespace:?}");
    assert!(matches!(
        namespace,
        FlushStatus::Acknowledged
            | FlushStatus::Unconfirmed(FlushLimit::Unsupported(_) | FlushLimit::AccessDenied)
    ));
    assert_eq!(fs::read(moved.join(name))?, payload);
    assert_eq!(fs::read(folder.join(name))?, b"different data");

    assert!(held.create_staged_file(name).is_err());
    assert_eq!(fs::read(moved.join(name))?, payload);
    Ok(())
}

fn check_volume(root_variable: &str, limit: FlushLimit) -> io::Result<()> {
    let path = PathBuf::from(std::env::var_os(root_variable).expect("disposable volume path"));
    let dir = Dir::open_absolute(&path)?;
    assert_eq!(dir.flush_namespace()?, FlushStatus::Unconfirmed(limit));
    Ok(())
}

#[test]
#[ignore = "requires an explicit disposable FAT or exFAT volume"]
fn fat_volume_cannot_confirm_durability() -> io::Result<()> {
    check_volume("XXPLORER_TEST_DUR_FAT", FlushLimit::FatOrExfat)
}

#[test]
#[ignore = "requires an explicit disposable SMB share"]
fn smb_volume_cannot_confirm_durability() -> io::Result<()> {
    check_volume("XXPLORER_TEST_DUR_SMB", FlushLimit::Remote)
}

const OLD: &[u8] = b"previous content retained for recovery";
const STAGE: &str = ".xxpart-durability";
const NAME: &str = "published";

fn media_path() -> PathBuf {
    PathBuf::from(std::env::var_os("XXPLORER_TEST_DUR_VOLUME").expect("explicit test VHDX root"))
        .join("xxplorer-durability-fixture")
}

fn payload() -> Vec<u8> {
    (0..2 * 1024 * 1024)
        .map(|index| ((index * 17 + index / 63) % 251) as u8)
        .collect()
}

#[test]
#[ignore = "phase one for a fresh disposable NTFS VHDX"]
fn detach_fixture_publish() -> io::Result<()> {
    let root = media_path();
    // Never adopt an existing test name, even when a drive was labelled incorrectly.
    fs::create_dir(&root)?;
    fs::create_dir(root.join("jobs"))?;
    fs::create_dir(root.join("target"))?;
    let jobs = Dir::open_absolute(&root.join("jobs"))?;
    let target = Dir::open_absolute(&root.join("target"))?;
    let stage = target.create_stage(STAGE)?;
    let name = OsStr::new(NAME);
    fs::write(root.join("target").join(name), OLD)?;
    let mut writer = stage.create_staged_file(OsStr::new(STAGED_ITEM))?;
    writer.write_all(&payload())?;
    let ready = writer.finish()?;
    let mut journal = OverwriteJournal::begin_confirmed_flushed(
        &jobs,
        "detach",
        OverwriteOffer::inspect(&target, name)?,
        &stage,
        STAGE,
        &ready,
    )?;
    assert_eq!(journal.resume()?, Completion::Published);
    println!("before detach: {:?}", journal.durability());
    assert_eq!(
        journal
            .durability()
            .limitations()
            .any(|limit| limit.barrier == Barrier::FileData),
        ready.flush_status() != FlushStatus::Acknowledged
    );
    assert!(journal.retained_original()?.is_some());
    Ok(())
}

#[test]
#[ignore = "phase two after removing and reattaching the same test VHDX"]
fn detach_fixture_verify() -> io::Result<()> {
    let root = media_path();
    let jobs = Dir::open_absolute(&root.join("jobs"))?;
    let mut journal = OverwriteJournal::open(&jobs, "detach")?;
    assert_eq!(journal.resume()?, Completion::Published);
    println!("after reattach: {:?}", journal.durability());
    assert_eq!(fs::read(root.join("target").join(NAME))?, payload());
    assert_eq!(
        fs::read(root.join("target").join(STAGE).join(DISPLACED_ITEM))?,
        OLD
    );
    assert!(journal.retained_original()?.is_some());
    assert!(
        !root
            .join("target")
            .join(STAGE)
            .join(STAGED_ITEM)
            .try_exists()?
    );
    Ok(())
}
