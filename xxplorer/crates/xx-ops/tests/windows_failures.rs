//! WIN-O07 / T-LOCK-01. Only lock or rename disposable test data.
#![cfg(windows)]

use std::ffi::OsStr;
use std::fs::{self, File, OpenOptions};
use std::io;
use std::os::windows::fs::OpenOptionsExt;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};
use xx_ops::windows::{
    Dir,
    failures::{AccessCheck, Classification, FailureKind, HolderLookup, PendingFailures},
};
use xx_winapi::{directory::copy::CopyError, errors::FileFailure, file_identity::RecheckError};

const LOCK_FIXTURE: &str = "XXPLORER_O07_LOCK_FIXTURE";
const SOURCE: &str = "source";
const TARGET: &str = "target";
const PAYLOAD: &[u8] = b"preserve the original bytes";

fn hold_without_share_delete(path: &Path) -> io::Result<File> {
    const SHARE_READ_AND_WRITE: u32 = 3;
    OpenOptions::new()
        .read(true)
        .share_mode(SHARE_READ_AND_WRITE)
        .open(path)
}

struct TestChild(Child);

impl Drop for TestChild {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
fn t_lock_01_reports_the_actual_process_without_closing_it_or_publishing() -> io::Result<()> {
    if let Some(path) = std::env::var_os(LOCK_FIXTURE) {
        let path = Path::new(&path);
        let _lock = hold_without_share_delete(&path.join(SOURCE))?;
        fs::write(path.join("held"), [])?;
        loop {
            std::thread::park();
        }
    }

    let temp = tempfile::tempdir()?;
    let root = Dir::open_absolute(temp.path())?;
    let name = OsStr::new(SOURCE);
    let target = OsStr::new(TARGET);
    let path = temp.path().join(SOURCE);
    fs::write(&path, PAYLOAD)?;
    let expected = root.open_entry(name)?.stamp()?;

    let mut child = TestChild(
        Command::new(std::env::current_exe()?)
            .args([
                "--exact",
                "t_lock_01_reports_the_actual_process_without_closing_it_or_publishing",
            ])
            .env(LOCK_FIXTURE, temp.path())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .spawn()?,
    );
    let start = Instant::now();
    while !temp.path().join("held").exists() {
        assert!(child.0.try_wait()?.is_none(), "lock holder exited early");
        assert!(
            start.elapsed() < Duration::from_secs(15),
            "fixture never acquired the lock"
        );
        std::thread::sleep(Duration::from_millis(10));
    }

    let error = root
        .publish_from(&root, name, expected, target)
        .unwrap_err();
    let diagnosis = root.diagnose_file_failure(name, expected, &error, AccessCheck::Other);
    assert_eq!(
        diagnosis.classification,
        Classification {
            kind: FailureKind::Native(FileFailure::SharingViolation),
            win32_code: Some(32),
        }
    );
    let HolderLookup::Reported(holders) = diagnosis.holders else {
        panic!(
            "Restart Manager did not report holders: {:?}",
            diagnosis.holders
        );
    };
    let holder = holders
        .iter()
        .find(|holder| holder.process_id == child.0.id())
        .unwrap_or_else(|| panic!("fixture holder not in {holders:?}"));
    assert!(holder.application.is_some(), "{holder:?}");
    println!("T-LOCK-01 Windows reported {holder:?}");
    assert!(
        child.0.try_wait()?.is_none(),
        "diagnosis must not close the holder"
    );
    assert_eq!(fs::read(&path)?, PAYLOAD);
    assert!(!temp.path().join(TARGET).exists());
    drop(child);

    root.publish_from(&root, name, expected, target)?;
    assert!(!path.exists());
    assert_eq!(fs::read(temp.path().join(TARGET))?, PAYLOAD);
    Ok(())
}

#[test]
fn retries_a_transient_sharing_lock_before_no_replace_publication() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = Dir::open_absolute(temp.path())?;
    let name = OsStr::new(SOURCE);
    let path = temp.path().join(SOURCE);
    fs::write(&path, PAYLOAD)?;
    let expected = root.open_entry(name)?.stamp()?;
    let lock = hold_without_share_delete(&path)?;
    let release = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(35));
        drop(lock);
    });
    let publish = root.publish_from(&root, name, expected, OsStr::new(TARGET));
    release.join().expect("fixture release");
    publish?;
    assert!(!path.exists());
    assert_eq!(fs::read(temp.path().join(TARGET))?, PAYLOAD);
    Ok(())
}

#[test]
fn taxonomy_preserves_raw_codes_and_distinguishes_read_only_from_acl() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let path = temp.path().join(SOURCE);
    fs::write(&path, PAYLOAD)?;
    let root = Dir::open_absolute(temp.path())?;
    let name = OsStr::new(SOURCE);
    let initial = root.open_entry(name)?.stamp()?;
    let denied = io::Error::from_raw_os_error(5);
    let plain = FailureKind::Native(FileFailure::AccessDenied);
    assert_eq!(
        Classification::of(&denied, AccessCheck::RequiresWritableFile(initial)).kind,
        plain
    );
    let mut perms = fs::metadata(&path)?.permissions();
    perms.set_readonly(true);
    fs::set_permissions(&path, perms)?;
    let readonly = root.open_entry(name)?.stamp()?;
    assert_eq!(Classification::of(&denied, AccessCheck::Other).kind, plain);
    assert_eq!(
        Classification::of(&denied, AccessCheck::RequiresWritableFile(readonly)),
        Classification {
            kind: FailureKind::PossiblyReadOnlyFile,
            win32_code: Some(5),
        }
    );
    let denied = root.diagnose_file_failure(name, readonly, &denied, AccessCheck::Other);
    assert!(matches!(denied.holders, HolderLookup::NotRequested));
    for (code, expected) in [
        (19, FileFailure::WriteProtectedVolume),
        (32, FileFailure::SharingViolation),
        (33, FileFailure::RangeLocked),
        (80, FileFailure::AlreadyExists),
        (112, FileFailure::OutOfSpace),
        (183, FileFailure::AlreadyExists),
        (995, FileFailure::Cancelled),
        (1295, FileFailure::DiskQuota),
        (6009, FileFailure::ReadOnlyFile),
        (12345, FileFailure::Other(12345)),
    ] {
        let wrapped = io::Error::other(CopyError::Io(io::Error::other(RecheckError::Io(
            io::Error::from_raw_os_error(code),
        ))));
        assert_eq!(
            Classification::of(&wrapped, AccessCheck::Other),
            Classification {
                kind: FailureKind::Native(expected),
                win32_code: Some(code),
            }
        );
    }
    for (error, expected) in [
        (
            CopyError::NeedsEncryptionSupport,
            FailureKind::NeedsEncryptionSupport,
        ),
        (
            CopyError::CannotPreserveMarkOfTheWeb,
            FailureKind::CannotPreserveMarkOfTheWeb,
        ),
    ] {
        assert_eq!(
            Classification::of(&io::Error::other(error), AccessCheck::Other).kind,
            expected
        );
    }
    assert_eq!(
        Classification::of(&io::Error::other(RecheckError::Changed), AccessCheck::Other).kind,
        FailureKind::EntryChanged
    );
    Ok(())
}

#[test]
fn skip_all_consumes_only_current_failures_in_the_same_group() {
    let mut queue = PendingFailures::default();
    for (id, kind) in [
        (1, FailureKind::Native(FileFailure::SharingViolation)),
        (2, FailureKind::Native(FileFailure::AccessDenied)),
        (3, FailureKind::Native(FileFailure::SharingViolation)),
        (4, FailureKind::PossiblyReadOnlyFile),
        (5, FailureKind::Native(FileFailure::Other(12345))),
        (6, FailureKind::Native(FileFailure::Other(12346))),
        (7, FailureKind::Unclassified),
        (8, FailureKind::Unclassified),
        (9, FailureKind::Native(FileFailure::RangeLocked)),
    ] {
        queue.record(id, kind);
    }
    assert_eq!(queue.count_like(&1), 2);
    assert_eq!(queue.skip_all_like(&1), [1, 3]);
    assert_eq!(queue.count_like(&1), 0);
    assert!(queue.skip_all_like(&1).is_empty());
    assert_eq!(queue.skip_all_like(&2), [2]);
    assert_eq!(queue.skip_all_like(&4), [4]);
    assert_eq!(queue.skip_all_like(&5), [5]);
    assert_eq!(queue.skip_all_like(&6), [6]);
    assert_eq!(queue.skip_all_like(&7), [7]);
    assert_eq!(queue.skip_all_like(&8), [8]);
    assert_eq!(queue.skip_all_like(&9), [9]);
}
