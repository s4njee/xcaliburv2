//! WIN-T01 exercises the native Recycle Bin on disposable local fixtures only.
#![cfg(windows)]

use std::{ffi::OsStr, fs, io, path::Path, process::Command};
use xx_ops::{Trash, windows::Dir};

fn item(dir: &Path, name: &str) -> io::Result<()> {
    fs::write(dir.join(name), b"original payload")
}

fn saved_dacl(item: &Path, output: &Path) -> io::Result<Vec<u8>> {
    let result = Command::new("icacls")
        .arg(item)
        .arg("/save")
        .arg(output)
        .output()?;
    assert!(result.status.success(), "{result:?}");
    fs::read(output)
}

#[test]
fn recycle_and_undo_recovers_the_original_name_identity_data_and_creation_time() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let path = &temp.path().join("files");
    fs::create_dir(path)?;
    // Permissions of the folder's own, which its files inherit.
    let result = Command::new("icacls")
        .arg(path)
        .args(["/inheritance:r", "/grant:r"])
        .arg(format!("{}:(OI)(CI)F", std::env::var("USERNAME").unwrap()))
        .arg("*S-1-5-32-545:(OI)(CI)RX")
        .output()?;
    assert!(result.status.success(), "{result:?}");
    let dir = Dir::open_absolute(path)?;
    let name = OsStr::new("Example.Txt");
    item(path, "Example.Txt")?;
    let dacl = saved_dacl(&path.join(name), &temp.path().join("before.acl"))?;
    fs::write(path.join("Example.Txt:xx-test"), b"alternate stream")?;
    let before = dir.inspect_rename(name)?.stamp;
    let mut undo = Trash
        .put(dir.prepare_trash(name)?)
        .map_err(io::Error::other)?;
    assert!(
        fs::read_dir(path)?.next().is_none(),
        "recycle leaves no staging directory"
    );
    assert_eq!(undo.name(), name);
    let restored = Trash.restore(&mut undo)?;
    assert!(
        restored.metadata_error.is_none() && restored.cleanup_error.is_none(),
        "{restored:?}"
    );
    let after = dir.inspect_rename(name)?.stamp;
    assert_eq!(after.file_id, before.file_id);
    assert_eq!(after.created, before.created);
    assert_eq!(
        saved_dacl(&path.join(name), &temp.path().join("after.acl"))?,
        dacl
    );
    assert_eq!(fs::read(path.join(name))?, b"original payload");
    assert_eq!(
        fs::read(path.join("Example.Txt:xx-test"))?,
        b"alternate stream"
    );
    assert_eq!(fs::read_dir(path)?.count(), 1);
    assert_eq!(
        Trash.restore(&mut undo).unwrap_err().kind(),
        io::ErrorKind::NotFound
    );
    Ok(())
}

#[test]
fn a_collision_does_not_overwrite_and_can_be_resolved_before_retry() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let path = temp.path();
    let dir = Dir::open_absolute(path)?;
    item(path, "original.txt")?;
    let mut undo = Trash
        .put(dir.prepare_trash("original.txt".as_ref())?)
        .map_err(io::Error::other)?;
    fs::write(path.join("ORIGINAL.txt"), b"foreign bytes")?;
    assert_eq!(
        Trash.restore(&mut undo).unwrap_err().kind(),
        io::ErrorKind::AlreadyExists
    );
    assert_eq!(fs::read(path.join("ORIGINAL.txt"))?, b"foreign bytes");
    assert_eq!(fs::read_dir(path)?.count(), 1);
    fs::rename(path.join("ORIGINAL.txt"), path.join("kept.txt"))?;
    let restored = Trash.restore(&mut undo)?;
    assert!(
        restored.metadata_error.is_none() && restored.cleanup_error.is_none(),
        "{restored:?}"
    );
    assert_eq!(fs::read(path.join("original.txt"))?, b"original payload");
    assert_eq!(fs::read(path.join("kept.txt"))?, b"foreign bytes");
    Ok(())
}

#[test]
fn stale_source_and_unsupported_name_fail_before_the_shell_gets_the_item() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let path = temp.path();
    let dir = Dir::open_absolute(path)?;
    item(path, "named.txt")?;
    let observed = dir.prepare_trash("named.txt".as_ref())?;
    fs::rename(path.join("named.txt"), path.join("old.txt"))?;
    fs::write(path.join("named.txt"), b"new data")?;
    let error = Trash.put(observed).unwrap_err();
    assert!(!error.check_recycle_bin);
    assert!(error.staged.is_none());
    assert_eq!(fs::read(path.join("named.txt"))?, b"new data");
    assert_eq!(fs::read(path.join("old.txt"))?, b"original payload");
    assert_eq!(fs::read_dir(path)?.count(), 2);
    item(path, "%TEMP%.txt")?;
    assert!(dir.prepare_trash("%TEMP%.txt".as_ref()).is_err());
    assert_eq!(fs::read(path.join("%TEMP%.txt"))?, b"original payload");
    Ok(())
}

#[test]
fn recycle_and_restore_a_native_folder_tree() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let path = temp.path();
    let dir = Dir::open_absolute(path)?;
    let name = OsStr::new("Folder");
    let folder = path.join(name);
    fs::create_dir_all(folder.join("child"))?;
    item(&folder.join("child"), "nested.txt")?;
    let before = dir.inspect_rename(name)?.stamp.file_id;
    let mut undo = Trash
        .put(dir.prepare_trash(name)?)
        .map_err(io::Error::other)?;
    assert!(fs::read_dir(path)?.next().is_none());
    let outcome = Trash.restore(&mut undo)?;
    assert!(
        outcome.metadata_error.is_none() && outcome.cleanup_error.is_none(),
        "{outcome:?}"
    );
    assert_eq!(dir.inspect_rename(name)?.stamp.file_id, before);
    assert_eq!(
        fs::read(folder.join("child/nested.txt"))?,
        b"original payload"
    );
    Ok(())
}

#[test]
fn disk_usage_recycle_preserves_a_replacement_and_can_undo_the_verified_item() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let folder = temp.path();
    let name = OsStr::new("disk-usage.txt");
    let path = folder.join(name);
    let original = folder.join("moved-original.txt");
    item(folder, "disk-usage.txt")?;
    let scan = Dir::prepare_disk_usage_path(&path)?;
    let prepared = Dir::prepare_disk_usage_trash(&path, scan.observed())?;
    fs::rename(&path, &original)?;
    fs::write(&path, b"foreign replacement")?;

    let failure = Trash.put(prepared).unwrap_err();
    assert!(!failure.check_recycle_bin && failure.staged.is_none());
    assert!(Dir::prepare_disk_usage_trash(&path, scan.observed()).is_err());
    assert_eq!(fs::read(&path)?, b"foreign replacement");
    assert_eq!(fs::read(&original)?, b"original payload");

    let current = Dir::prepare_disk_usage_path(&path)?;
    let mut recovery = Trash
        .put(Dir::prepare_disk_usage_trash(&path, current.observed())?)
        .map_err(io::Error::other)?;
    assert!(!path.exists());
    Trash.restore(&mut recovery)?;
    assert_eq!(fs::read(path)?, b"foreign replacement");
    assert_eq!(fs::read(original)?, b"original payload");
    Ok(())
}

#[test]
fn cleanup_batch_keeps_a_later_replacement_and_returns_completed_undo() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let paths = ["a", "b", "c"].map(|name| root.join(name));
    for path in &paths {
        fs::create_dir(path)?;
        item(path, "bytecode.pyc")?;
    }
    let originals = paths
        .iter()
        .map(|path| {
            let seen = Dir::prepare_disk_usage_path(path)?.observed();
            Dir::prepare_disk_usage_trash(path, seen)
        })
        .collect::<io::Result<Vec<_>>>()?;
    let saved = root.join("original-b");
    fs::rename(&paths[1], &saved)?;
    fs::create_dir(&paths[1])?;
    fs::write(paths[1].join("bytecode.pyc"), b"new file")?;

    let (mut entries, error) = Trash.put_batch(originals);
    let error = error.expect("batch stops on changed item");
    assert!(error.staged.is_none() && !error.check_recycle_bin);
    assert_eq!(entries.len(), 1);
    assert!(!paths[0].exists());
    assert_eq!(fs::read(paths[1].join("bytecode.pyc"))?, b"new file");
    assert_eq!(
        fs::read(paths[2].join("bytecode.pyc"))?,
        b"original payload"
    );
    assert_eq!(fs::read(saved.join("bytecode.pyc"))?, b"original payload");
    Trash.restore(&mut entries[0])?;
    assert_eq!(
        fs::read(paths[0].join("bytecode.pyc"))?,
        b"original payload"
    );
    Ok(())
}
