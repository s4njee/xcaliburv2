//! WIN-O05. Stage regular Windows files without losing Mark of the Web.

#![cfg(windows)]

use std::ffi::{OsStr, OsString};
use std::fs::{self, File, FileTimes, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::os::windows::ffi::OsStringExt;
use std::os::windows::fs::{FileTimesExt, MetadataExt};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, SystemTime};

use xx_ops::windows::{
    Dir,
    copy::{CopyError, MetadataDifference, StagedCopy},
};

const DATA: &[u8] = b"regular staged payload";
const ZONE: &[u8] = b"[ZoneTransfer]\r\nZoneId=3\r\nHostUrl=https://fixture.invalid/sample\r\n";
const NOTE: &[u8] = b"another independent NTFS stream\n";

fn copy(
    source: &Dir,
    source_name: &OsStr,
    target: &Dir,
    name: &OsStr,
) -> Result<StagedCopy, CopyError> {
    let expected = source.open_entry(source_name)?.stamp()?;
    target.copy_regular_from(source, source_name, expected, name, |_| Ok(()))
}

fn path_and_stream(path: &Path, stream: &OsStr) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(":");
    name.push(stream);
    PathBuf::from(name)
}

fn native(program: &str, args: &[&OsStr]) -> io::Result<()> {
    let output = Command::new(program).args(args).output()?;
    if !output.status.success() {
        return Err(io::Error::other(format!(
            "{program} failed: {}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        )));
    }
    Ok(())
}

#[test]
fn copy_retains_raw_named_streams_mark_of_the_web_times_and_attributes()
-> Result<(), Box<dyn std::error::Error>> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let input = root.join("source");
    let stage_dir = root.join(".xxpart-copy");
    let directory = Dir::open_absolute(root)?;
    let stage = directory.create_stage(".xxpart-copy")?;
    let odd_stream = OsString::from_wide(&[0x6e, 0x6f, 0xd800, 0x74, 0x65]);
    fs::write(&input, DATA)?;
    fs::write(path_and_stream(&input, OsStr::new("Zone.Identifier")), ZONE)?;
    fs::write(path_and_stream(&input, &odd_stream), NOTE)?;
    let times = FileTimes::new()
        .set_created(SystemTime::UNIX_EPOCH + Duration::from_secs(1_500_000_000))
        .set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(1_600_000_000))
        .set_accessed(SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000));
    OpenOptions::new()
        .write(true)
        .open(&input)?
        .set_times(times)?;
    native(
        "attrib.exe",
        &[OsStr::new("+H"), OsStr::new("+S"), input.as_os_str()],
    )?;
    let source = fs::metadata(&input)?;

    let result = copy(&directory, OsStr::new("source"), &stage, OsStr::new("item"))?;
    assert_eq!(result.named_streams_copied, 2);
    assert!(result.differences.is_empty(), "{:?}", result.differences);
    let staged = stage_dir.join("item");
    let attrs = fs::metadata(&staged)?;
    assert_eq!(attrs.creation_time(), source.creation_time());
    assert_eq!(attrs.last_access_time(), source.last_access_time());
    assert_eq!(attrs.last_write_time(), source.last_write_time());
    assert_eq!(attrs.file_attributes(), source.file_attributes());
    assert_eq!(fs::read(&staged)?, DATA);
    assert_eq!(
        fs::read(path_and_stream(&staged, OsStr::new("Zone.Identifier")))?,
        ZONE
    );
    assert_eq!(fs::read(path_and_stream(&staged, &odd_stream))?, NOTE);

    let recycled_name = root.join("published");
    fs::write(&recycled_name, b"old unnamed-file fixture")?;
    OpenOptions::new()
        .write(true)
        .open(&recycled_name)?
        .set_times(
            FileTimes::new()
                .set_created(SystemTime::UNIX_EPOCH + Duration::from_secs(1_250_000_000)),
        )?;
    assert_ne!(
        fs::metadata(&recycled_name)?.creation_time(),
        source.creation_time()
    );
    fs::remove_file(&recycled_name)?;
    let published = directory.publish_regular_copy(
        &stage,
        OsStr::new("item"),
        &result,
        OsStr::new("published"),
    )?;
    assert!(published.metadata_error.is_none(), "{published:?}");
    assert!(published.differences.is_empty(), "{published:?}");
    assert_eq!(
        fs::metadata(&recycled_name)?.creation_time(),
        source.creation_time()
    );
    assert_eq!(
        fs::read(path_and_stream(
            &root.join("published"),
            OsStr::new("Zone.Identifier")
        ))?,
        ZONE
    );
    assert!(!staged.exists());
    Ok(())
}

#[test]
fn sparse_copy_preserves_holes_and_logical_contents() -> Result<(), Box<dyn std::error::Error>> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let input = root.join("sparse.dat");
    let end = 16 * 1024 * 1024;
    fs::write(&input, [])?;
    native(
        "fsutil.exe",
        &[
            OsStr::new("sparse"),
            OsStr::new("setflag"),
            input.as_os_str(),
        ],
    )?;
    let mut file = OpenOptions::new().write(true).open(&input)?;
    file.set_len(end)?;
    file.write_all(b"begin")?;
    file.seek(SeekFrom::Start(end - 3))?;
    file.write_all(b"end")?;
    drop(file);

    let from = Dir::open_absolute(root)?;
    let stage = from.create_stage(".xxpart-sparse")?;
    let name = OsStr::new("sparse.dat");
    let stamp = from.open_entry(name)?.stamp()?;
    let mut transferred = 0;
    let result = stage.copy_regular_from(&from, name, stamp, OsStr::new("item"), |bytes| {
        transferred = bytes;
        Ok(())
    })?;
    assert!(
        !result
            .differences
            .contains(&MetadataDifference::SparseAllocation)
    );
    // On ReFS it shares all of its blocks, with the holes.
    let whole = std::env::var_os("XXPLORER_TEST_REFS").is_some();
    assert!(
        transferred > 0 && (whole || transferred < end / 2),
        "copied {transferred} physical bytes"
    );
    let mut copy = File::open(root.join(".xxpart-sparse/item"))?;
    let meta = copy.metadata()?;
    assert_eq!(meta.len(), end);
    assert_ne!(meta.file_attributes() & 0x200, 0);
    let mut start = [0; 5];
    copy.read_exact(&mut start)?;
    assert_eq!(&start, b"begin");
    copy.seek(SeekFrom::Start(end / 2))?;
    copy.read_exact(&mut start)?;
    assert_eq!(start, [0; 5]);
    copy.seek(SeekFrom::Start(end - 3))?;
    copy.read_exact(&mut start[..3])?;
    assert_eq!(&start[..3], b"end");
    Ok(())
}

fn acl_contains(path: &Path, sid: &str, inherited: bool) -> io::Result<bool> {
    let output = Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-Command", "$ErrorActionPreference='Stop'; if ((Get-Acl -LiteralPath $env:XX_COPY_PATH).GetAccessRules($true,$true,[System.Security.Principal.SecurityIdentifier]) | Where-Object { $_.IdentityReference.Value -eq $env:XX_COPY_SID -and $_.IsInherited -eq ($env:XX_COPY_INHERITED -eq 'true') }) { 'present' } else { 'absent' }"])
        // Windows PowerShell loads its own Security module, even when cargo was run under pwsh.
        .env_remove("PSModulePath")
        .env("XX_COPY_PATH", path)
        .env("XX_COPY_SID", sid)
        .env("XX_COPY_INHERITED", if inherited { "true" } else { "false" })
        .output()?;
    if !output.status.success() {
        return Err(io::Error::other(
            String::from_utf8_lossy(&output.stderr).into_owned(),
        ));
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim() == "present")
}

#[test]
fn copy_inherits_its_creation_parent_and_same_volume_rename_keeps_acl()
-> Result<(), Box<dyn std::error::Error>> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let input = root.join("source");
    let creation = root.join("creation-parent");
    let other = root.join("other-parent");
    fs::create_dir(&creation)?;
    fs::create_dir(&other)?;
    fs::write(&input, DATA)?;
    let everyone = "S-1-1-0";
    let guests = "S-1-5-32-546";
    native(
        "icacls.exe",
        &[
            input.as_os_str(),
            OsStr::new("/grant"),
            OsStr::new("*S-1-1-0:(R)"),
        ],
    )?;
    native(
        "icacls.exe",
        &[
            creation.as_os_str(),
            OsStr::new("/grant"),
            OsStr::new("*S-1-5-32-546:(OI)(CI)(R)"),
        ],
    )?;
    assert!(acl_contains(&input, everyone, false)?);
    let root_handle = Dir::open_absolute(root)?;
    let create_handle = Dir::open_absolute(&creation)?;
    let result = copy(
        &root_handle,
        OsStr::new("source"),
        &create_handle,
        OsStr::new("item"),
    )?;
    assert!(acl_contains(&creation.join("item"), guests, true)?);
    assert!(!acl_contains(&creation.join("item"), everyone, false)?);
    Dir::open_absolute(&other)?.publish_from(
        &create_handle,
        OsStr::new("item"),
        result.file.stamp(),
        OsStr::new("moved"),
    )?;
    assert!(acl_contains(&other.join("moved"), guests, true)?);
    assert!(!acl_contains(&other.join("moved"), everyone, false)?);
    assert_eq!(fs::read(other.join("moved"))?, DATA);
    Ok(())
}

#[test]
fn copy_does_not_adopt_an_existing_staging_file_or_a_stale_source()
-> Result<(), Box<dyn std::error::Error>> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let from = Dir::open_absolute(root)?;
    let source = OsStr::new("source");
    fs::write(root.join(source), DATA)?;
    let expected = from.open_entry(source)?.stamp()?;
    let stage = from.create_stage(".xxpart-existing")?;
    let obstruction = root.join(".xxpart-existing/item");
    fs::write(&obstruction, b"never overwrite")?;
    assert!(
        stage
            .copy_regular_from(&from, source, expected, OsStr::new("item"), |_| Ok(()))
            .is_err()
    );
    assert_eq!(fs::read(&obstruction)?, b"never overwrite");
    fs::rename(root.join(source), root.join("retained"))?;
    fs::write(root.join(source), b"substituted source")?;
    assert!(
        stage
            .copy_regular_from(&from, source, expected, OsStr::new("new"), |_| Ok(()))
            .is_err()
    );
    assert!(!root.join(".xxpart-existing/new").exists());
    assert_eq!(fs::read(root.join("retained"))?, DATA);
    Ok(())
}

#[test]
fn cancelled_copy_has_no_publishable_result() -> Result<(), Box<dyn std::error::Error>> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let source = OsStr::new("source");
    let data = vec![27u8; 512 * 1024];
    fs::write(root.join(source), &data)?;
    let from = Dir::open_absolute(root)?;
    let expected = from.open_entry(source)?.stamp()?;
    let stage = from.create_stage(".xxpart-cancelled")?;
    let result = stage.copy_regular_from(&from, source, expected, OsStr::new("item"), |bytes| {
        if bytes > 0 {
            Err(io::Error::from(io::ErrorKind::Interrupted))
        } else {
            Ok(())
        }
    });
    assert!(
        matches!(result, Err(CopyError::Io(error)) if error.kind() == io::ErrorKind::Interrupted)
    );
    let partial = root.join(".xxpart-cancelled/item");
    // A copy that shares its blocks is made in one go.
    let whole = std::env::var_os("XXPLORER_TEST_REFS").is_some();
    assert!(whole || fs::metadata(partial)?.len() < data.len() as u64);
    assert_eq!(fs::read(root.join(source))?, data);
    Ok(())
}

#[test]
#[ignore = "requires an explicitly provided disposable FAT or exFAT directory"]
fn stream_incapable_destination_reports_what_it_leaves_out()
-> Result<(), Box<dyn std::error::Error>> {
    let fat = PathBuf::from(
        std::env::var_os("XXPLORER_TEST_COPY_FAT").expect("disposable destination root"),
    );
    let output = tempfile::tempdir_in(fat)?;
    let local = tempfile::tempdir()?;
    let source_name = OsStr::new("source");
    let input = local.path().join(source_name);
    fs::write(&input, DATA)?;
    fs::write(path_and_stream(&input, OsStr::new("annotation")), NOTE)?;
    let source = Dir::open_absolute(local.path())?;
    let target = Dir::open_absolute(output.path())?;
    let report = copy(&source, source_name, &target, OsStr::new("unmarked"))?;
    assert_eq!(fs::read(output.path().join("unmarked"))?, DATA);
    assert_eq!(report.named_streams_copied, 0);
    assert!(
        report
            .differences
            .contains(&MetadataDifference::NamedStream("annotation".into())),
        "{:?}",
        report.differences
    );
    println!(
        "stream-incapable volume differences: {:?}",
        report.differences
    );
    fs::write(path_and_stream(&input, OsStr::new("Zone.Identifier")), ZONE)?;
    let report = copy(&source, source_name, &target, OsStr::new("marked"))?;
    assert!(
        report
            .differences
            .contains(&MetadataDifference::NamedStream("Zone.Identifier".into())),
        "{:?}",
        report.differences
    );
    assert_eq!(fs::read(output.path().join("marked"))?, DATA);
    assert_eq!(
        fs::read(path_and_stream(&input, OsStr::new("Zone.Identifier")))?,
        ZONE
    );
    Ok(())
}

#[test]
#[ignore = "needs the Windows job's disposable EFS fixture from a separate account"]
fn efs_copy_refuses_before_creating_unencrypted_data() -> Result<(), Box<dyn std::error::Error>> {
    const ENCRYPTED: u32 = 0x4000;
    let encrypted = PathBuf::from(
        std::env::var_os("XXPLORER_TEST_EFS_COPY").expect("disposable encrypted file"),
    );
    let source = Dir::open_absolute(encrypted.parent().expect("encrypted file's parent"))?;
    let name = encrypted.file_name().expect("encrypted file's name");
    let expected = source.open_entry(name)?.stamp()?;
    assert_ne!(expected.attributes & ENCRYPTED, 0);

    let destination = tempfile::tempdir()?;
    let target = Dir::open_absolute(destination.path())?;
    let stage = target.create_stage(".xxpart-efs")?;
    let error = stage
        .copy_regular_from(&source, name, expected, name, |_| {
            panic!("no EFS data should reach the copy loop")
        })
        .unwrap_err();
    assert!(
        matches!(error, CopyError::NeedsEncryptionSupport),
        "{error}"
    );
    assert!(
        fs::read_dir(destination.path().join(".xxpart-efs"))?
            .next()
            .is_none()
    );
    assert_eq!(source.open_entry(name)?.stamp()?, expected);
    Ok(())
}

/// WIN-O05: on ReFS a copy shares its blocks with the original until one of the two is changed.
#[test]
#[ignore = "requires an explicitly provided disposable ReFS directory"]
fn a_copy_on_refs_shares_its_blocks() -> Result<(), Box<dyn std::error::Error>> {
    let refs =
        PathBuf::from(std::env::var_os("XXPLORER_TEST_REFS").expect("disposable ReFS directory"));
    let temp = tempfile::tempdir_in(refs)?;
    let root = temp.path();
    let from = Dir::open_absolute(root)?;
    let stage = from.create_stage(".xxpart-shared")?;
    let staged = root.join(".xxpart-shared");
    // Not a whole number of blocks, and not flushed before it is copied.
    let data: Vec<u8> = (0..9 * 1024 * 1024 + 777u32)
        .map(|n| (n.wrapping_mul(2_654_435_761) >> 13) as u8)
        .collect();
    let name = OsStr::new("large");
    fs::write(root.join(name), &data)?;
    let stamp = from.open_entry(name)?.stamp()?;
    let mut transferred = 0;
    let report = stage.copy_regular_from(&from, name, stamp, name, |bytes| {
        transferred = bytes;
        Ok(())
    })?;
    assert_eq!(report.shared, data.len() as u64);
    assert_eq!(transferred, data.len() as u64);
    assert!(fs::read(staged.join(name))? == data);

    // Each keeps its own contents from then on.
    let mut original = OpenOptions::new().write(true).open(root.join(name))?;
    original.write_all(b"changed")?;
    original.sync_all()?;
    drop(original);
    assert!(fs::read(staged.join(name))? == data);
    fs::remove_file(root.join(name))?;
    assert!(fs::read(staged.join(name))? == data);

    // One with holes keeps them, and shares the rest.
    let name = OsStr::new("holes");
    let end = 64 * 1024 * 1024 + 5;
    let mut file = File::create(root.join(name))?;
    native(
        "fsutil.exe",
        &[
            OsStr::new("sparse"),
            OsStr::new("setflag"),
            root.join(name).as_os_str(),
        ],
    )?;
    file.write_all(&data[..1024 * 1024])?;
    file.set_len(end)?;
    file.seek(SeekFrom::Start(end - 3))?;
    file.write_all(b"end")?;
    drop(file);
    let report = copy(&from, name, &stage, name)?;
    assert!(fs::read(staged.join(name))? == fs::read(root.join(name))?);
    assert_eq!(report.shared, end);
    let physical = |path: &Path| -> io::Result<u64> {
        let said = Command::new("fsutil.exe")
            .args(["sparse", "queryrange"])
            .arg(path)
            .output()?;
        let said = String::from_utf8_lossy(&said.stdout).into_owned();
        println!("{said}");
        Ok(said
            .split("Length: 0x")
            .skip(1)
            .filter_map(|rest| u64::from_str_radix(rest.split_whitespace().next()?, 16).ok())
            .sum())
    };
    assert!(
        physical(&staged.join(name))? < end / 2,
        "the holes were filled"
    );
    assert!(
        !report
            .differences
            .contains(&MetadataDifference::SparseAllocation)
    );

    // The same onto a drive that can't share them.
    let elsewhere = tempfile::tempdir_in(std::env::var_os("USERPROFILE").expect("a home"))?;
    let other = Dir::open_absolute(elsewhere.path())?;
    let there = other.create_stage(".xxpart-other")?;
    let report = copy(&from, name, &there, name)?;
    assert_eq!(report.shared, 0);
    let away = elsewhere.path().join(".xxpart-other").join(name);
    assert!(fs::read(&away)? == fs::read(root.join(name))?);
    assert!(physical(&away)? < end / 2, "the holes were filled");

    // One with checksums can't share blocks with one that has none. It is copied as anywhere.
    let name = OsStr::new("checksums");
    fs::write(root.join(name), [])?;
    let path = root.join(name);
    let script = format!(
        "Set-FileIntegrity -Enable $true -FileName '{}' -ErrorAction Stop",
        path.display()
    );
    // Without the module path of a newer PowerShell, which this one can't use.
    let done = Command::new("powershell.exe")
        .args(["-NoProfile", "-Command", &script])
        .env_remove("PSModulePath")
        .output()?;
    assert!(
        done.status.success(),
        "{}",
        String::from_utf8_lossy(&done.stderr)
    );
    fs::write(&path, &data)?;
    let report = copy(&from, name, &stage, name)?;
    assert_eq!(report.shared, 0);
    assert!(fs::read(staged.join(name))? == data);
    Ok(())
}
