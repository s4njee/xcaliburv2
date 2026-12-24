//! Native Windows tests, with all operations confined to disposable fixtures.

#![cfg(windows)]

use std::ffi::OsString;
use std::fs::{self, File, FileTimes};
use std::io;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::Path;
use std::process::Command;
use std::time::Duration;
use xx_winapi::file_identity::{MetadataHandle, RecheckError, Reliability};

#[test]
fn substituted_file_with_the_same_length_and_mtime_is_refused() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    let path = root.join("destination.txt");
    let displaced = root.join("displaced.txt");
    fs::write(&path, b"original")?;
    let original = MetadataHandle::open(&path)?;
    let before = original.stamp()?;
    assert_eq!(
        before.reliability,
        Reliability::Strong,
        "this test needs a stable local volume"
    );
    assert!(MetadataHandle::reopen_unchanged(&path, before).is_ok());

    let modified = fs::metadata(&path)?.modified()?;
    fs::rename(&path, &displaced)?;
    fs::write(&path, b"not-same")?;
    File::options()
        .write(true)
        .open(&path)?
        .set_times(FileTimes::new().set_modified(modified))?;
    let replacement = MetadataHandle::open(&path)?.stamp()?;
    assert_eq!(replacement.modified, before.modified);
    assert_eq!(replacement.len, before.len);
    assert_ne!(replacement.file_id, before.file_id);
    assert!(matches!(
        MetadataHandle::reopen_unchanged(&path, before),
        Err(RecheckError::Changed)
    ));
    assert_eq!(original.stamp()?.file_id, before.file_id);
    assert_eq!(
        MetadataHandle::open(&displaced)?.stamp()?.file_id,
        before.file_id
    );
    assert_eq!(fs::read(&path)?, b"not-same");
    assert_eq!(fs::read(&displaced)?, b"original");
    Ok(())
}

#[test]
fn volume_guid_alias_reopens_a_long_literal_path() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    let long = root.join("a".repeat(150)).join("b".repeat(150));
    fs::create_dir_all(&long)?;
    let leaf = OsString::from_wide(&[0x66, 0xd800, 0x2e]);
    let path = long.join(&leaf);
    fs::write(&path, b"fixture")?;
    let original = MetadataHandle::open(&path)?;
    let stamp = original.stamp()?;
    let alias = original.volume_path()?;
    assert!(alias.as_os_str().encode_wide().count() > 260);
    assert!(
        alias
            .file_name()
            .expect("leaf")
            .encode_wide()
            .eq(leaf.encode_wide())
    );
    assert!(MetadataHandle::reopen_unchanged(&alias, stamp).is_ok());
    assert_eq!(fs::read(alias)?, b"fixture");
    Ok(())
}

#[test]
fn change_time_catches_an_in_place_edit_even_if_mtime_is_restored() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let path = temp.path().canonicalize()?.join("edit.txt");
    fs::write(&path, b"original")?;
    let before = MetadataHandle::open(&path)?.stamp()?;
    let mtime = fs::metadata(&path)?.modified()?;
    // NTFS records change time from the system clock. Give it two timer ticks before editing.
    std::thread::sleep(Duration::from_millis(50));
    fs::write(&path, b"modified")?;
    File::options()
        .write(true)
        .open(&path)?
        .set_times(FileTimes::new().set_modified(mtime))?;
    let after = MetadataHandle::open(&path)?.stamp()?;
    assert_eq!(after.file_id, before.file_id);
    assert_eq!(after.len, before.len);
    assert_eq!(after.modified, before.modified);
    assert_ne!(after.changed, before.changed);
    assert!(matches!(
        MetadataHandle::reopen_unchanged(&path, before),
        Err(RecheckError::Changed)
    ));
    Ok(())
}

#[test]
fn final_junction_is_opaque_and_not_confirmed() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    let target = root.join("target");
    let junction = root.join("junction");
    fs::create_dir(&target)?;
    fs::write(target.join("untouched"), b"untouched")?;
    let command = Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-Command",
            "$ErrorActionPreference = 'Stop'; New-Item -ItemType Junction -Path $env:XXPLORER_TEST_JUNCTION -Target $env:XXPLORER_TEST_JUNCTION_TARGET | Out-Null"])
        .env("XXPLORER_TEST_JUNCTION", temp.path().join("junction"))
        .env("XXPLORER_TEST_JUNCTION_TARGET", temp.path().join("target"))
        .output()?;
    assert!(
        command.status.success(),
        "creating a temporary test junction: {}",
        String::from_utf8_lossy(&command.stderr)
    );
    let handle = MetadataHandle::open(&junction)?;
    let stamp = handle.stamp()?;
    let destination = MetadataHandle::open(&target)?.stamp()?;
    assert!(stamp.is_reparse_point());
    assert_ne!(stamp.file_id, destination.file_id);
    assert!(matches!(
        MetadataHandle::reopen_unchanged(&junction, stamp),
        Err(RecheckError::ReparsePoint)
    ));
    drop(handle);
    fs::remove_dir(&junction)?;
    assert_eq!(fs::read(target.join("untouched"))?, b"untouched");
    Ok(())
}

#[test]
fn malformed_and_non_filesystem_inputs_fail_before_open() {
    for invalid in [
        r"C:relative",
        r"C:\ordinary",
        r"\\.\C:\device",
        r"\\?\GLOBALROOT\Device\HarddiskVolume1\foo",
        r"\\?\C:\base\..\outside",
        r"\\?\C:\base\name:stream",
        r"\\?\Volume{11111111-1111-1111-1111-111111111111}",
        "\\\\?\\C:\\nul\0in-name",
    ] {
        assert_eq!(
            MetadataHandle::open(Path::new(invalid)).unwrap_err().kind(),
            io::ErrorKind::InvalidInput,
            "{invalid:?}"
        );
    }
}
