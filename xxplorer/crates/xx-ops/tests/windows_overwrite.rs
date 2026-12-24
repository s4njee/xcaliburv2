//! WIN-O03. Real NTFS rename and process-termination checks in disposable directories.

#![cfg(windows)]

use std::ffi::{OsStr, OsString};
use std::fs::{self, FileTimes, OpenOptions};
use std::io::{self, Write};
use std::os::windows::ffi::OsStringExt;
use std::os::windows::fs::FileTimesExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant, SystemTime};
use xx_ops::windows::{
    Dir,
    durability::{Barrier, Limitation},
    overwrite::{
        Checkpoint, Completion, DISPLACED_ITEM, OverwriteJournal, OverwriteOffer, STAGED_ITEM,
    },
};

const JOB: &str = "fixture";
const JOURNAL: &str = "jobs/overwrite-fixture.windows-v2.jsonl";
const STAGE: &str = ".xxpart-overwrite";
const NAME: &str = "destination";
const OLD: &[u8] = b"original confirmed content";
const NEW: &[u8] = b"completed staged content";

fn prepare(root: &Path, name: &OsStr) -> io::Result<()> {
    fs::create_dir(root.join("jobs"))?;
    fs::create_dir(root.join("target"))?;
    let _stage = Dir::open_absolute(&root.join("target"))?.create_stage(STAGE)?;
    fs::write(root.join("target").join(name), OLD)?;
    fs::write(root.join("target").join(STAGE).join(STAGED_ITEM), NEW)
}

fn begin(root: &Path, name: &OsStr) -> io::Result<OverwriteJournal> {
    let target = Dir::open_absolute(&root.join("target"))?;
    let stage = target.open_dir(OsStr::new(STAGE))?;
    let offer = OverwriteOffer::inspect(&target, name)?;
    let ready = stage.open_entry(OsStr::new(STAGED_ITEM))?.stamp()?;
    OverwriteJournal::begin_confirmed(&jobs(root)?, JOB, offer, &stage, STAGE, ready)
}

fn jobs(root: &Path) -> io::Result<Dir> {
    Dir::open_absolute(&root.join("jobs"))
}

fn stage_file(root: &Path, name: &str) -> PathBuf {
    root.join("target").join(STAGE).join(name)
}

fn assert_contents(path: &Path, expected: &[u8]) -> io::Result<()> {
    assert_eq!(fs::read(path)?, expected, "contents at {}", path.display());
    Ok(())
}

fn assert_restored(root: &Path, name: &OsStr) -> io::Result<()> {
    assert_contents(&root.join("target").join(name), OLD)?;
    assert_contents(&stage_file(root, STAGED_ITEM), NEW)?;
    assert!(!stage_file(root, DISPLACED_ITEM).try_exists()?);
    Ok(())
}

fn assert_published(root: &Path, name: &OsStr) -> io::Result<()> {
    assert_contents(&root.join("target").join(name), NEW)?;
    assert_contents(&stage_file(root, DISPLACED_ITEM), OLD)?;
    assert!(!stage_file(root, STAGED_ITEM).try_exists()?);
    Ok(())
}

fn stop_after(checkpoint: Checkpoint) -> impl FnMut(Checkpoint) -> io::Result<()> {
    move |current| {
        if current == checkpoint {
            Err(io::Error::other("deliberate fixture interruption"))
        } else {
            Ok(())
        }
    }
}

#[test]
fn confirmed_offer_cannot_authorize_a_substituted_file() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let path = temp.path();
    let name = OsStr::new(NAME);
    prepare(path, name)?;
    let target = Dir::open_absolute(&path.join("target"))?;
    let stage = target.open_dir(OsStr::new(STAGE))?;
    let original = path.join("target").join(name);
    let saved = path.join("target/shown");
    let offer = OverwriteOffer::inspect(&target, name)?;
    let ready = stage.open_entry(OsStr::new(STAGED_ITEM))?.stamp()?;
    fs::rename(&original, &saved)?;
    fs::write(&original, b"another person's file")?;
    let err = OverwriteJournal::begin_confirmed(&jobs(path)?, JOB, offer, &stage, STAGE, ready)
        .unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::AlreadyExists);
    assert_contents(&original, b"another person's file")?;
    assert_contents(&saved, OLD)?;
    assert_contents(&stage_file(path, STAGED_ITEM), NEW)?;
    assert!(!path.join(JOURNAL).try_exists()?);
    Ok(())
}

#[test]
fn successful_overwrite_retains_the_original_and_preserves_literal_utf16() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let name = OsString::from_wide(&[0x66, 0xd800]);
    prepare(root, &name)?;
    let mut journal = begin(root, &name)?;
    assert!(OverwriteJournal::open(&jobs(root)?, JOB).is_err());
    assert_eq!(journal.resume()?, Completion::Published);
    let durability = journal.durability().clone();
    drop(journal);
    assert_published(root, &name)?;
    let bytes = fs::read(root.join(JOURNAL))?;
    let mut journal = OverwriteJournal::open(&jobs(root)?, JOB)?;
    assert_eq!(journal.resume()?, Completion::Published);
    assert_eq!(journal.durability(), &durability);
    assert!(journal.rollback(|_| Ok(())).is_err());
    let retained = journal.retained_original()?.expect("committed backup");
    assert_eq!(retained.open()?.stamp()?.len, OLD.len() as u64);
    assert_contents(&retained.path_hint(), OLD)?;
    drop(journal);
    assert_eq!(fs::read(root.join(JOURNAL))?, bytes);
    let backup = stage_file(root, DISPLACED_ITEM);
    fs::rename(&backup, root.join("saved-old"))?;
    fs::write(&backup, b"substituted backup")?;
    assert!(retained.open().is_err());
    assert_contents(&root.join("saved-old"), OLD)?;
    Ok(())
}

#[test]
fn journal_cannot_be_reopened_through_a_hard_link() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let name = OsStr::new(NAME);
    prepare(root, name)?;
    drop(begin(root, name)?);
    let path = root.join(JOURNAL);
    let before = fs::read(&path)?;
    fs::hard_link(&path, root.join("jobs/other-link"))?;
    assert_eq!(
        OverwriteJournal::open(&jobs(root)?, JOB)
            .unwrap_err()
            .kind(),
        io::ErrorKind::InvalidData
    );
    assert_eq!(fs::read(&path)?, before);
    assert_restored(root, name)
}

#[test]
fn staged_and_original_subtrees_are_each_kept_intact() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let name = OsStr::new(NAME);
    prepare(root, name)?;
    let destination = root.join("target").join(name);
    let stage = stage_file(root, STAGED_ITEM);
    for (base, content) in [(&destination, OLD), (&stage, NEW)] {
        fs::remove_file(base)?;
        fs::create_dir_all(base.join("nested"))?;
        fs::write(base.join("nested/file"), content)?;
    }
    let mut journal = begin(root, name)?;
    assert_eq!(journal.resume()?, Completion::Published);
    drop(journal);
    let journal = OverwriteJournal::open(&jobs(root)?, JOB)?;
    assert!(journal.durability().cant_confirm());
    assert!(
        journal
            .durability()
            .limitations()
            .any(|item| item.barrier == Barrier::FileData
                && item.reason == Limitation::TreePayloadNotVerified)
    );
    assert_contents(&destination.join("nested/file"), NEW)?;
    assert_contents(&stage_file(root, DISPLACED_ITEM).join("nested/file"), OLD)
}

#[test]
fn older_journal_does_not_retroactively_claim_durability() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let name = OsStr::new(NAME);
    prepare(root, name)?;
    drop(begin(root, name)?);
    let path = root.join(JOURNAL);
    let mut plan: serde_json::Value = serde_json::from_slice(&fs::read(&path)?)?;
    plan.as_object_mut()
        .expect("plan object")
        .remove("durability");
    fs::write(path, format!("{plan}\n"))?;
    let mut journal = OverwriteJournal::open(&jobs(root)?, JOB)?;
    assert_eq!(journal.resume()?, Completion::Published);
    drop(journal);
    let journal = OverwriteJournal::open(&jobs(root)?, JOB)?;
    assert!(journal.durability().cant_confirm());
    assert!(journal.durability().limitations().any(
        |item| item.barrier == Barrier::PriorJournal && item.reason == Limitation::NotRecorded
    ));
    Ok(())
}

fn set_creation(path: &Path, seconds: u64) -> io::Result<()> {
    let times = FileTimes::new().set_created(SystemTime::UNIX_EPOCH + Duration::from_secs(seconds));
    OpenOptions::new().write(true).open(path)?.set_times(times)
}

#[test]
fn recovery_recognizes_the_new_object_even_if_ntfs_tunnels_the_old_creation_time() -> io::Result<()>
{
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let name = OsStr::new(NAME);
    prepare(root, name)?;
    set_creation(&root.join("target").join(name), 1_300_000_000)?;
    set_creation(&stage_file(root, STAGED_ITEM), 1_600_000_000)?;
    let target = Dir::open_absolute(&root.join("target"))?;
    let stage = target.open_dir(OsStr::new(STAGE))?;
    let old = target.open_entry(name)?.stamp()?;
    let new = stage.open_entry(OsStr::new(STAGED_ITEM))?.stamp()?;
    assert_ne!(old.created, new.created);
    let mut journal = begin(root, name)?;
    let interrupted = journal
        .recover(stop_after(Checkpoint::NewMoved))
        .unwrap_err();
    assert_eq!(interrupted.to_string(), "deliberate fixture interruption");
    drop(journal);
    let published = target.open_entry(name)?.stamp()?;
    assert_eq!(published.file_id, new.file_id);
    assert!(published.created == old.created || published.created == new.created);
    println!(
        "NTFS retained the removed name's creation time: {}",
        published.created == old.created
    );
    assert_eq!(
        OverwriteJournal::open(&jobs(root)?, JOB)?.resume()?,
        Completion::Published
    );
    assert_published(root, name)
}

#[test]
fn conflicts_never_remove_an_intervening_entry_and_allow_explicit_rollback() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let name = OsStr::new(NAME);
    prepare(root, name)?;
    let mut journal = begin(root, name)?;
    assert!(journal.recover(stop_after(Checkpoint::OldMoved)).is_err());
    drop(journal);
    let destination = root.join("target").join(name);
    fs::write(&destination, b"intervening content")?;
    let mut journal = OverwriteJournal::open(&jobs(root)?, JOB)?;
    assert_eq!(
        journal.resume().unwrap_err().kind(),
        io::ErrorKind::AlreadyExists
    );
    assert_eq!(
        journal.rollback(|_| Ok(())).unwrap_err().kind(),
        io::ErrorKind::AlreadyExists
    );
    assert_contents(&destination, b"intervening content")?;
    assert_contents(&stage_file(root, DISPLACED_ITEM), OLD)?;
    assert_contents(&stage_file(root, STAGED_ITEM), NEW)?;
    fs::rename(&destination, root.join("target/intervening-saved"))?;
    assert_eq!(journal.rollback(|_| Ok(()))?, Completion::Restored);
    assert_restored(root, name)
}

#[test]
fn recovery_does_not_use_a_replaced_staging_directory() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let name = OsStr::new(NAME);
    prepare(root, name)?;
    let mut journal = begin(root, name)?;
    assert!(
        journal
            .recover(stop_after(Checkpoint::QuarantineRecorded))
            .is_err()
    );
    drop(journal);
    let original_stage = root.join("target/hidden-original");
    let stage_path = root.join("target").join(STAGE);
    fs::rename(&stage_path, &original_stage)?;
    fs::create_dir(&stage_path)?;
    fs::write(stage_path.join(STAGED_ITEM), b"unrelated staging bytes")?;
    let mut journal = OverwriteJournal::open(&jobs(root)?, JOB)?;
    assert_eq!(
        journal.resume().unwrap_err().kind(),
        io::ErrorKind::AlreadyExists
    );
    assert_contents(&stage_path.join(STAGED_ITEM), b"unrelated staging bytes")?;
    assert_contents(&original_stage.join(DISPLACED_ITEM), OLD)?;
    assert_contents(&original_stage.join(STAGED_ITEM), NEW)?;
    assert!(!root.join("target").join(name).try_exists()?);
    Ok(())
}

#[test]
fn rollback_can_restore_the_original_even_when_staged_data_is_unavailable() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let name = OsStr::new(NAME);
    prepare(root, name)?;
    let mut journal = begin(root, name)?;
    assert!(
        journal
            .recover(stop_after(Checkpoint::QuarantineRecorded))
            .is_err()
    );
    drop(journal);
    let staged = stage_file(root, STAGED_ITEM);
    fs::rename(&staged, root.join("staged-saved-elsewhere"))?;
    let mut journal = OverwriteJournal::open(&jobs(root)?, JOB)?;
    assert_eq!(
        journal.resume().unwrap_err().kind(),
        io::ErrorKind::AlreadyExists
    );
    assert_eq!(journal.rollback(|_| Ok(()))?, Completion::Restored);
    assert_contents(&root.join("target").join(name), OLD)?;
    assert_contents(&root.join("staged-saved-elsewhere"), NEW)?;
    assert!(!staged.try_exists()?);
    assert!(!stage_file(root, DISPLACED_ITEM).try_exists()?);
    Ok(())
}

#[test]
fn unknown_headers_and_complete_corrupt_records_are_never_repaired() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let name = OsStr::new(NAME);
    prepare(root, name)?;
    drop(begin(root, name)?);
    let path = root.join(JOURNAL);
    let valid = fs::read(&path)?;
    let mut other: serde_json::Value = serde_json::from_slice(&valid)?;
    other["platform"] = "linux".into();
    other["target"] = "invalid if decoded".into();
    let foreign = format!("{other}\n").into_bytes();
    other["platform"] = "windows".into();
    other["version"] = 67.into();
    let future = format!("{other}\n").into_bytes();
    let corrupt = [valid.as_slice(), b"{not-json}\n{\"record\":\"torn"].concat();
    let out_of_order = [valid.as_slice(), b"{\"record\":\"published\"}\n"].concat();
    for bytes in [foreign, future, corrupt, out_of_order] {
        fs::write(&path, &bytes)?;
        assert_eq!(
            OverwriteJournal::open(&jobs(root)?, JOB)
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidData
        );
        assert_eq!(fs::read(&path)?, bytes);
        assert_restored(root, name)?;
    }
    Ok(())
}

#[test]
fn torn_suffix_is_ignored_only_after_a_valid_complete_prefix() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let name = OsStr::new(NAME);
    prepare(root, name)?;
    let mut journal = begin(root, name)?;
    assert!(journal.recover(stop_after(Checkpoint::NewMoved)).is_err());
    drop(journal);
    let path = root.join(JOURNAL);
    OpenOptions::new()
        .append(true)
        .open(&path)?
        .write_all(b"{\"record\":\"publis")?;
    let torn = fs::read(&path)?;
    drop(OverwriteJournal::open(&jobs(root)?, JOB)?);
    assert_eq!(fs::read(&path)?, torn);
    assert_eq!(
        OverwriteJournal::open(&jobs(root)?, JOB)?.resume()?,
        Completion::Published
    );
    assert_eq!(fs::read(&path)?.iter().filter(|&&b| b == b'\n').count(), 3);
    assert_published(root, name)
}

#[test]
fn resumes_after_process_termination_at_every_commit_and_rollback_checkpoint() -> io::Result<()> {
    const CHILD: &str = "XXPLORER_TEST_OVERWRITE_CHECKPOINT";
    const ROOT: &str = "XXPLORER_TEST_OVERWRITE_ROOT";
    let name = OsStr::new(NAME);
    let checkpoints = [
        ("prepared", None, false),
        ("old-moved", Some(Checkpoint::OldMoved), false),
        (
            "quarantine-recorded",
            Some(Checkpoint::QuarantineRecorded),
            false,
        ),
        ("new-moved", Some(Checkpoint::NewMoved), false),
        (
            "publication-recorded",
            Some(Checkpoint::PublicationRecorded),
            false,
        ),
        (
            "rollback-recorded",
            Some(Checkpoint::RollbackRecorded),
            true,
        ),
        ("old-restored", Some(Checkpoint::OldRestored), true),
        (
            "restoration-recorded",
            Some(Checkpoint::RestorationRecorded),
            true,
        ),
    ];
    if let Ok(id) = std::env::var(CHILD) {
        let root = PathBuf::from(std::env::var_os(ROOT).expect("child fixture root"));
        let (_, checkpoint, abort) = checkpoints
            .iter()
            .find(|(key, _, _)| *key == id)
            .expect("known checkpoint");
        let signal = || -> io::Result<()> {
            fs::write(root.join("checkpoint"), [])?;
            loop {
                std::thread::park();
            }
        };
        if checkpoint.is_none() {
            let _journal = begin(&root, name)?;
            return signal();
        }
        let mut journal = OverwriteJournal::open(&jobs(&root)?, JOB)?;
        let observe = |hit| {
            if Some(hit) == *checkpoint {
                signal()
            } else {
                Ok(())
            }
        };
        if *abort {
            journal.rollback(observe)?;
        } else {
            journal.recover(observe)?;
        }
        panic!("checkpoint was not reached: {id}");
    }

    struct Reap(Child);
    impl Drop for Reap {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    for (id, checkpoint, abort) in checkpoints {
        let temp = tempfile::tempdir()?;
        let root = temp.path();
        prepare(root, name)?;
        set_creation(&root.join("target").join(name), 1_300_000_000)?;
        set_creation(&stage_file(root, STAGED_ITEM), 1_600_000_000)?;
        if checkpoint.is_some() {
            let mut journal = begin(root, name)?;
            if abort {
                assert!(
                    journal
                        .recover(stop_after(Checkpoint::QuarantineRecorded))
                        .is_err()
                );
            }
        }
        let mut child = Reap(
            Command::new(std::env::current_exe()?)
                .args([
                    "--exact",
                    "resumes_after_process_termination_at_every_commit_and_rollback_checkpoint",
                ])
                .env(CHILD, id)
                .env(ROOT, root)
                .stdout(Stdio::null())
                .spawn()?,
        );
        let deadline = Instant::now() + Duration::from_secs(30);
        while !root.join("checkpoint").try_exists()? {
            if let Some(status) = child.0.try_wait()? {
                panic!("worker exited before {id}: {status}");
            }
            assert!(Instant::now() < deadline, "worker did not reach {id}");
            std::thread::sleep(Duration::from_millis(25));
        }
        child.0.kill()?;
        assert!(!child.0.wait()?.success());
        let old_aside = matches!(
            id,
            "old-moved"
                | "quarantine-recorded"
                | "new-moved"
                | "publication-recorded"
                | "rollback-recorded"
        );
        let new_published = matches!(id, "new-moved" | "publication-recorded");
        let destination = root.join("target").join(name);
        let old = if old_aside {
            stage_file(root, DISPLACED_ITEM)
        } else {
            destination.clone()
        };
        let new = if new_published {
            destination
        } else {
            stage_file(root, STAGED_ITEM)
        };
        assert_contents(&old, OLD)?;
        assert_contents(&new, NEW)?;
        let mut reopened = OverwriteJournal::open(&jobs(root)?, JOB)?;
        let outcome = reopened
            .resume()
            .unwrap_or_else(|error| panic!("recovery at {id}: {error}"));
        if abort {
            assert_eq!(outcome, Completion::Restored, "{id}");
            assert_restored(root, name)?;
        } else {
            assert_eq!(outcome, Completion::Published, "{id}");
            assert_published(root, name)?;
        }
    }
    Ok(())
}
