//! WIN-O12. Exercise Win32 failures in the real staging and restart paths on disposable data.
#![cfg(windows)]

use std::{
    ffi::OsStr,
    fs::{self, OpenOptions},
    io::{self, Write},
    os::windows::fs::MetadataExt,
    path::{Component, Path, PathBuf, Prefix},
    process::Command,
};
use xx_ops::windows::{
    Dir,
    failures::{AccessCheck, Classification, FailureKind, PendingFailures},
    overwrite::{
        Checkpoint, Completion, DISPLACED_ITEM, OverwriteJournal, OverwriteOffer, STAGED_ITEM,
    },
};
use xx_winapi::errors::FileFailure;

const ERROR_ACCESS_DENIED: i32 = 5;
const ERROR_DISK_FULL: i32 = 112;
const ERROR_IO_DEVICE: i32 = 1117;
const PAYLOAD: &[u8] = b"the original data must remain untouched";

fn assert_fault(error: &(dyn std::error::Error + 'static), code: i32, kind: FileFailure) {
    assert_eq!(
        Classification::of(error, AccessCheck::Other),
        Classification {
            kind: FailureKind::Native(kind),
            win32_code: Some(code),
        },
        "{error:?}"
    );
}

#[test]
fn enospc_analogue_leaves_partial_data_private_then_a_fresh_stage_can_publish()
-> Result<(), Box<dyn std::error::Error>> {
    let temp = tempfile::tempdir()?;
    let source_path = temp.path().join("source");
    let target_path = temp.path().join("target");
    fs::create_dir(&source_path)?;
    fs::create_dir(&target_path)?;
    let data = vec![0x9d; 512 * 1024];
    fs::write(source_path.join("data"), &data)?;
    fs::write(target_path.join("other"), b"leave the existing item intact")?;
    let source = Dir::open_absolute(&source_path)?;
    let target = Dir::open_absolute(&target_path)?;
    let name = OsStr::new("data");
    let staging_name = OsStr::new("item");
    let before = source.open_entry(name)?.stamp()?;
    let failed_stage = target.create_stage(".xxpart-full")?;
    let mut written = 0;
    let error = failed_stage
        .copy_regular_from(&source, name, before, staging_name, |bytes| {
            if bytes > 0 {
                written = bytes;
                Err(io::Error::from_raw_os_error(ERROR_DISK_FULL))
            } else {
                Ok(())
            }
        })
        .unwrap_err();
    assert_fault(&error, ERROR_DISK_FULL, FileFailure::OutOfSpace);
    let partial = target_path.join(".xxpart-full/item");
    assert_eq!(fs::metadata(&partial)?.len(), written);
    // On ReFS a copy shares its blocks, which is done in one go.
    let whole = std::env::var_os("XXPLORER_TEST_REFS").is_some();
    assert!(written > 0 && (whole || written < data.len() as u64));
    assert_ne!(
        fs::symlink_metadata(target_path.join(".xxpart-full"))?.file_attributes() & 2,
        0
    );
    assert!(!target_path.join(name).exists());
    assert_eq!(source.open_entry(name)?.stamp()?, before);

    let retry = target.create_stage(".xxpart-retry")?;
    let ready = retry.copy_regular_from(&source, name, before, staging_name, |_| Ok(()))?;
    assert!(
        target
            .publish_regular_copy(&retry, staging_name, &ready, name)?
            .metadata_error
            .is_none()
    );
    assert_eq!(fs::read(target_path.join(name))?, data);
    assert_eq!(fs::read(source_path.join(name))?, data);
    assert_eq!(
        fs::metadata(partial)?.len(),
        written,
        "retry did not adopt the incomplete file"
    );
    assert_eq!(
        fs::read(target_path.join("other"))?,
        b"leave the existing item intact"
    );
    println!("WIN-O12 code 112 after {written} bytes kept the partial file private");
    Ok(())
}

#[test]
fn eio_analogue_after_rename_repairs_a_torn_record_without_republishing() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let target_path = temp.path().join("target");
    let jobs_path = temp.path().join("jobs");
    fs::create_dir(&target_path)?;
    fs::create_dir(&jobs_path)?;
    let target = Dir::open_absolute(&target_path)?;
    let jobs = Dir::open_absolute(&jobs_path)?;
    let name = OsStr::new("document");
    let old = b"retain the confirmed original";
    fs::write(target_path.join(name), old)?;
    let stage_name = ".xxpart-io-error";
    let stage = target.create_stage(stage_name)?;
    let mut writer = stage.create_staged_file(OsStr::new(STAGED_ITEM))?;
    writer.write_all(PAYLOAD)?;
    let ready = writer.finish()?;
    let mut job = OverwriteJournal::begin_confirmed_flushed(
        &jobs,
        "io-error",
        OverwriteOffer::inspect(&target, name)?,
        &stage,
        stage_name,
        &ready,
    )?;
    let error = job
        .recover(|point| {
            if point == Checkpoint::NewMoved {
                Err(io::Error::from_raw_os_error(ERROR_IO_DEVICE))
            } else {
                Ok(())
            }
        })
        .unwrap_err();
    assert_fault(&error, ERROR_IO_DEVICE, FileFailure::DeviceIo);
    let published = target.open_entry(name)?.stamp()?;
    assert_eq!(fs::read(target_path.join(name))?, PAYLOAD);
    assert_eq!(
        fs::read(target_path.join(stage_name).join(DISPLACED_ITEM))?,
        old
    );
    assert!(!target_path.join(stage_name).join(STAGED_ITEM).exists());
    drop(job);

    // Simulate a partially written publication record, not a second complete record.
    let log = jobs_path.join("overwrite-io-error.windows-v2.jsonl");
    OpenOptions::new()
        .append(true)
        .open(&log)?
        .write_all(b"{\"record\":\"published\"")?;
    let mut job = OverwriteJournal::open(&jobs, "io-error")?;
    assert_eq!(
        job.recover(|point| {
            assert_ne!(
                point,
                Checkpoint::NewMoved,
                "already published before the fault"
            );
            Ok(())
        })?,
        Completion::Published
    );
    assert_eq!(target.open_entry(name)?.stamp()?, published);
    assert_eq!(fs::read(target_path.join(name))?, PAYLOAD);
    assert_eq!(
        fs::read(
            job.retained_original()?
                .expect("retained original")
                .path_hint()
        )?,
        old
    );
    drop(job);
    assert!(fs::read(log)?.ends_with(b"\n"));
    println!("WIN-O12 code 1117 after rename recovered the same native file identity");
    Ok(())
}

struct ReadDenied {
    path: PathBuf,
    sid: String,
}

impl ReadDenied {
    fn install(path: &Path) -> io::Result<Self> {
        let who = Command::new("whoami.exe")
            .args(["/user", "/fo", "csv", "/nh"])
            .output()?;
        if !who.status.success() {
            return Err(io::Error::other(
                "Could not identify the Windows fixture user",
            ));
        }
        let csv = String::from_utf8_lossy(&who.stdout);
        let sid = csv
            .split('"')
            .find(|value| {
                value.starts_with("S-1-")
                    && value
                        .bytes()
                        .skip(4)
                        .all(|c| c.is_ascii_digit() || c == b'-')
            })
            .ok_or_else(|| io::Error::other("The Windows fixture user has no SID"))?;
        let scoped = Self {
            path: path.to_owned(),
            sid: format!("*{sid}"),
        };
        let output = Command::new("icacls.exe")
            .arg(path)
            .arg("/deny")
            .arg(format!("{}:(RD)", scoped.sid))
            .output()?;
        assert!(
            output.status.success(),
            "setting test-file ACL: {:?}",
            output
        );
        Ok(scoped)
    }
}

impl Drop for ReadDenied {
    fn drop(&mut self) {
        // Remove only the test account's explicit deny on the exact disposable file.
        let _ = Command::new("icacls.exe")
            .arg(&self.path)
            .args(["/remove:d", &self.sid])
            .output();
    }
}

#[test]
fn eacces_analogue_uses_a_real_deny_acl_and_leaves_other_items_usable()
-> Result<(), Box<dyn std::error::Error>> {
    let temp = tempfile::tempdir()?;
    let source_path = temp.path().join("source");
    let target_path = temp.path().join("target");
    fs::create_dir(&source_path)?;
    fs::create_dir(&target_path)?;
    let denied_path = source_path.join("denied");
    fs::write(&denied_path, PAYLOAD)?;
    fs::write(source_path.join("allowed"), b"another item")?;
    let acl = ReadDenied::install(&denied_path)?;
    let source = Dir::open_absolute(&source_path)?;
    let target = Dir::open_absolute(&target_path)?;
    let stage = target.create_stage(".xxpart-permission")?;
    let mut decisions = PendingFailures::default();
    let denied = OsStr::new("denied");
    let before = source.open_entry(denied)?.stamp()?;
    let error = stage
        .copy_regular_from(&source, denied, before, denied, |_| {
            panic!("real deny-read ACL must block data open before copying");
        })
        .unwrap_err();
    assert_fault(&error, ERROR_ACCESS_DENIED, FileFailure::AccessDenied);
    decisions.record(
        "denied",
        Classification::of(&error, AccessCheck::Other).kind,
    );
    assert!(!target_path.join("denied").exists());
    assert!(!target_path.join(".xxpart-permission/denied").exists());

    let allowed = OsStr::new("allowed");
    let before = source.open_entry(allowed)?.stamp()?;
    let ready = stage.copy_regular_from(&source, allowed, before, allowed, |_| Ok(()))?;
    assert!(
        target
            .publish_regular_copy(&stage, allowed, &ready, allowed)?
            .metadata_error
            .is_none()
    );
    assert_eq!(fs::read(target_path.join(allowed))?, b"another item");
    assert_eq!(decisions.skip_all_like(&"denied"), ["denied"]);
    drop(acl);
    assert_eq!(fs::read(denied_path)?, PAYLOAD);
    println!("WIN-O12 native code 5 on the denied file did not prevent another publication");
    Ok(())
}

#[test]
#[ignore = "requires a clone of the prepared disposable NTFS volume labelled XXO04NTF"]
fn native_disk_full_on_disposable_ntfs_leaves_partial_stage_only()
-> Result<(), Box<dyn std::error::Error>> {
    let path = PathBuf::from(
        std::env::var_os("XXPLORER_TEST_FAULT_VOLUME").expect("explicit disposable drive"),
    );
    let parts: Vec<_> = path.components().collect();
    let [Component::Prefix(prefix), Component::RootDir] = parts.as_slice() else {
        return Err(io::Error::other("Expected a disposable drive root").into());
    };
    let Prefix::Disk(letter) = prefix.kind() else {
        return Err(io::Error::other("Expected a disposable local drive letter").into());
    };
    let validation = Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-Command",
            r#"$ErrorActionPreference = 'Stop'; $d = $env:XXPLORER_O12_DISK; $v = Get-Volume -DriveLetter $d; if (($d + ':') -ieq $env:SystemDrive -or $v.FileSystemLabel -cne 'XXO04NTF' -or $v.FileSystem -ne 'NTFS' -or $v.Size -gt 128MB -or $v.SizeRemaining -lt 8MB) { throw 'Not the dedicated disposable NTFS volume' }; "Label $($v.FileSystemLabel), $($v.Size) bytes, $($v.SizeRemaining) available""#])
        .env("XXPLORER_O12_DISK", char::from(letter.to_ascii_uppercase()).to_string())
        .output()?;
    assert!(
        validation.status.success(),
        "disposable volume verification: {:?}",
        validation
    );
    println!("{}", String::from_utf8_lossy(&validation.stdout).trim());

    let target_disk = tempfile::Builder::new()
        .prefix("xxplorer-o12-fault-")
        .tempdir_in(path)?;
    let source_disk = tempfile::tempdir()?;
    let source_path = source_disk.path().join("large");
    let mut source_file = fs::File::create(&source_path)?;
    let mut state = 0x6384_acd1_u32;
    let block: Vec<_> = (0..128 * 1024)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            state as u8
        })
        .collect();
    for _ in 0..1088 {
        source_file.write_all(&block)?;
    }
    drop(source_file);
    let source = Dir::open_absolute(source_disk.path())?;
    let target = Dir::open_absolute(target_disk.path())?;
    let stage = target.create_stage(".xxpart-real-full")?;
    let name = OsStr::new("large");
    let initial = source.open_entry(name)?.stamp()?;
    let error = stage
        .copy_regular_from(&source, name, initial, name, |_| Ok(()))
        .unwrap_err();
    let failure = Classification::of(&error, AccessCheck::Other);
    assert_eq!(
        failure.kind,
        FailureKind::Native(FileFailure::OutOfSpace),
        "{failure:?}"
    );
    let length = fs::metadata(target_disk.path().join(".xxpart-real-full").join(name))?.len();
    assert!(length > 0 && length < initial.len);
    assert!(!target_disk.path().join(name).try_exists()?);
    assert_eq!(source.open_entry(name)?.stamp()?, initial);
    println!(
        "WIN-O12 real NTFS disk-full code {:?}, {length} unpublished bytes",
        failure.win32_code
    );
    Ok(())
}
