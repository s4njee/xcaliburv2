//! WIN-O01 native directory and staging checks in disposable local NTFS fixtures.

#![cfg(windows)]

use std::ffi::{OsStr, OsString};
use std::fs;
use std::io;
use std::os::windows::ffi::OsStringExt;
use std::os::windows::fs::MetadataExt;
use std::process::Command;
use std::sync::Barrier;
use xx_ops::windows::{Dir, PinnedDir};

#[test]
fn a_replaced_parent_cannot_redirect_a_held_directory() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let destination = temp.path().join("destination");
    let original = temp.path().join("original");
    fs::create_dir(&destination)?;
    let leaf = OsStr::new("marker.txt");
    fs::write(destination.join(leaf), b"old data")?;
    let held = Dir::open_absolute(&destination)?;
    let pin = held.pin()?;
    let old_id = held.open_entry(leaf)?.stamp()?.file_id;

    fs::rename(&destination, &original)?;
    fs::create_dir(&destination)?;
    fs::write(destination.join(leaf), b"new data")?;
    assert!(pin.open().is_err());
    assert_ne!(
        Dir::open_absolute(&destination)?
            .open_entry(leaf)?
            .stamp()?
            .file_id,
        old_id
    );
    assert_eq!(held.open_entry(leaf)?.stamp()?.file_id, old_id);

    let stage = held.create_stage(".xxpart-parent-swap")?;
    assert!(original.join(".xxpart-parent-swap").is_dir());
    assert!(!destination.join(".xxpart-parent-swap").exists());
    assert_eq!(fs::read(destination.join(leaf))?, b"new data");
    assert_eq!(fs::read(original.join(leaf))?, b"old data");
    drop(stage);
    Ok(())
}

#[test]
fn all_components_refuse_junctions_and_stage_create_does_not_adopt_one() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let parent = temp.path().join("destination");
    let outside = temp.path().join("outside");
    let link = parent.join(".xxpart-existing-link");
    fs::create_dir(&parent)?;
    fs::create_dir_all(outside.join("nested"))?;
    fs::write(outside.join("sentinel"), b"untouched")?;
    let output = Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-Command",
            "$ErrorActionPreference = 'Stop'; New-Item -ItemType Junction -Path $env:XXPLORER_TEST_LINK -Target $env:XXPLORER_TEST_TARGET | Out-Null"])
        .env("XXPLORER_TEST_LINK", &link)
        .env("XXPLORER_TEST_TARGET", &outside)
        .output()?;
    assert!(
        output.status.success(),
        "creating disposable junction: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let held = Dir::open_absolute(&parent)?;
    assert!(
        held.open_entry(OsStr::new(".xxpart-existing-link"))
            .is_err()
    );
    assert!(held.open_dir(OsStr::new(".xxpart-existing-link")).is_err());
    assert!(Dir::open_absolute(&link.join("nested")).is_err());
    assert!(held.create_stage(".xxpart-existing-link").is_err());
    assert_eq!(fs::read(outside.join("sentinel"))?, b"untouched");
    fs::remove_dir(&link)?;
    Ok(())
}

#[test]
fn simultaneous_stage_creates_have_one_winner_and_set_both_attributes() -> io::Result<()> {
    use std::thread;

    // FILE_ATTRIBUTE_HIDDEN | FILE_ATTRIBUTE_NOT_CONTENT_INDEXED.
    const PRIVATE_STAGE: u32 = 0x0002 | 0x2000;
    let temp = tempfile::tempdir()?;
    let held = Dir::open_absolute(temp.path())?;
    let gate = Barrier::new(2);
    let create = || {
        gate.wait();
        held.create_stage(".xxpart-contended")
    };
    let (first, second) = thread::scope(|scope| {
        let worker = scope.spawn(create);
        (create(), worker.join().expect("create worker"))
    });
    let (winner, collision) = match (first, second) {
        (Ok(stage), Err(error)) | (Err(error), Ok(stage)) => (stage, error),
        pair => panic!("expected one native create and one collision: {pair:?}"),
    };
    assert_eq!(collision.kind(), io::ErrorKind::AlreadyExists);
    assert_eq!(winner.stamp()?.attributes & PRIVATE_STAGE, PRIVATE_STAGE);
    let stage_path = temp.path().join(".xxpart-contended");
    assert_eq!(
        fs::symlink_metadata(&stage_path)?.file_attributes() & PRIVATE_STAGE,
        PRIVATE_STAGE
    );
    fs::write(stage_path.join("sentinel"), b"first creator")?;
    assert_eq!(
        held.create_stage(".xxpart-contended").unwrap_err().kind(),
        io::ErrorKind::AlreadyExists
    );
    assert_eq!(fs::read(stage_path.join("sentinel"))?, b"first creator");
    Ok(())
}

#[test]
fn serialized_pin_keeps_literal_utf16_and_rechecks_on_reopen()
-> Result<(), Box<dyn std::error::Error>> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    let leaf = OsString::from_wide(&[0x66, 0xd800, 0x2e]);
    let path = root.join(&leaf);
    fs::create_dir(&path)?;
    let before = Dir::open_absolute(&path)?.stamp()?;
    let pin = PinnedDir::resolve(&path)?;
    let json = serde_json::to_value(&pin)?;
    assert!(json["path"].as_str().unwrap().starts_with("xxp:"));
    let after: PinnedDir = serde_json::from_value(json.clone())?;
    assert_eq!(after, pin);
    fs::write(path.join("legitimate change"), b"file")?;
    assert_eq!(after.open()?.stamp()?.file_id, before.file_id);

    let mut malformed = json;
    malformed["path"] = serde_json::Value::String(xx_core::path_codec::encode_text(OsStr::new(
        r"\\?\UNC\unused-server\share\dir",
    ))?);
    assert!(serde_json::from_value::<PinnedDir>(malformed).is_err());
    for name in ["..", r"nested\child", "name:stream", "bad\0name"] {
        assert_eq!(
            after
                .open()?
                .open_entry(OsStr::new(name))
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidInput
        );
    }
    Ok(())
}
