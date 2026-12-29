//! WIN-T01 exercises the native Recycle Bin on disposable local fixtures only.
#![cfg(windows)]

use std::{ffi::OsStr, fs, io, path::Path, process::Command};
use xx_ops::{Trash, UndoHistory, windows::Dir};
use xx_winapi::directory::Directory;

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
        .recycle(dir.prepare_trash(name)?)
        .map_err(io::Error::other)?;
    assert!(
        fs::read_dir(path)?.next().is_none(),
        "recycle leaves no staging directory"
    );
    assert_eq!(undo.name(), name);
    let restored = Trash.undo_recycle(&mut undo)?;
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
        Trash.undo_recycle(&mut undo).unwrap_err().kind(),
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
        .recycle(dir.prepare_trash("original.txt".as_ref())?)
        .map_err(io::Error::other)?;
    fs::write(path.join("ORIGINAL.txt"), b"foreign bytes")?;
    assert_eq!(
        Trash.undo_recycle(&mut undo).unwrap_err().kind(),
        io::ErrorKind::AlreadyExists
    );
    assert_eq!(fs::read(path.join("ORIGINAL.txt"))?, b"foreign bytes");
    assert_eq!(fs::read_dir(path)?.count(), 1);
    fs::rename(path.join("ORIGINAL.txt"), path.join("kept.txt"))?;
    let restored = Trash.undo_recycle(&mut undo)?;
    assert!(
        restored.metadata_error.is_none() && restored.cleanup_error.is_none(),
        "{restored:?}"
    );
    assert_eq!(fs::read(path.join("original.txt"))?, b"original payload");
    assert_eq!(fs::read(path.join("kept.txt"))?, b"foreign bytes");
    Ok(())
}

#[test]
fn a_stale_source_fails_before_the_shell_gets_the_item() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let path = temp.path();
    let dir = Dir::open_absolute(path)?;
    item(path, "named.txt")?;
    let observed = dir.prepare_trash("named.txt".as_ref())?;
    fs::rename(path.join("named.txt"), path.join("old.txt"))?;
    fs::write(path.join("named.txt"), b"new data")?;
    let error = Trash.recycle(observed).unwrap_err();
    assert!(!error.check_recycle_bin);
    assert_eq!(fs::read(path.join("named.txt"))?, b"new data");
    assert_eq!(fs::read(path.join("old.txt"))?, b"original payload");
    assert_eq!(fs::read_dir(path)?.count(), 2);
    Ok(())
}

/// Percent signs are in names from the web, and could be taken for a variable.
#[test]
fn names_with_percent_signs_are_recycled_as_they_are() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let folder = temp.path().join("100% %TEMP%");
    fs::create_dir(&folder)?;
    let dir = Dir::open_absolute(&folder)?;
    for name in ["%TEMP%.txt", "%TEMP%", "50% off.pdf", "my%20file.%PATH%"] {
        item(&folder, name)?;
        let mut undo = Trash
            .recycle(dir.prepare_trash(name.as_ref())?)
            .map_err(io::Error::other)?;
        assert_eq!(fs::read_dir(&folder)?.count(), 0, "{name}");
        Trash.undo_recycle(&mut undo)?;
        assert_eq!(fs::read(folder.join(name))?, b"original payload", "{name}");
        fs::remove_file(folder.join(name))?;
    }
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
        .recycle(dir.prepare_trash(name)?)
        .map_err(io::Error::other)?;
    assert!(fs::read_dir(path)?.next().is_none());
    let outcome = Trash.undo_recycle(&mut undo)?;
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

    let failure = Trash.recycle(prepared).unwrap_err();
    assert!(!failure.check_recycle_bin);
    assert!(Dir::prepare_disk_usage_trash(&path, scan.observed()).is_err());
    assert_eq!(fs::read(&path)?, b"foreign replacement");
    assert_eq!(fs::read(&original)?, b"original payload");

    let current = Dir::prepare_disk_usage_path(&path)?;
    let mut recovery = Trash
        .recycle(Dir::prepare_disk_usage_trash(&path, current.observed())?)
        .map_err(io::Error::other)?;
    assert!(!path.exists());
    Trash.undo_recycle(&mut recovery)?;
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
    assert!(!error.check_recycle_bin);
    assert_eq!(entries.len(), 1);
    assert!(!paths[0].exists());
    assert_eq!(fs::read(paths[1].join("bytecode.pyc"))?, b"new file");
    assert_eq!(
        fs::read(paths[2].join("bytecode.pyc"))?,
        b"original payload"
    );
    assert_eq!(fs::read(saved.join("bytecode.pyc"))?, b"original payload");
    Trash.undo_recycle(&mut entries[0])?;
    assert_eq!(
        fs::read(paths[0].join("bytecode.pyc"))?,
        b"original payload"
    );
    Ok(())
}

/// Every kind of thing a folder can hold goes to the Recycle Bin with it and comes back.
#[test]
fn a_folder_is_recycled_whatever_is_in_it() -> io::Result<()> {
    use std::os::windows::fs::OpenOptionsExt;
    let attributes = |path: &Path, attributes: u32| {
        let mut file = fs::OpenOptions::new();
        file.write(true).create_new(true).attributes(attributes);
        file.open(path).map(drop)
    };
    type Fill<'a> = &'a dyn Fn(&Path) -> io::Result<()>;
    let cases: [(&str, Fill); 8] = [
        ("nothing", &|_| Ok(())),
        ("an empty folder", &|dir| fs::create_dir(dir.join("empty"))),
        ("a large file", &|dir| {
            fs::write(dir.join("b.bin"), vec![7; 300_000])
        }),
        ("a name of its own", &|dir| {
            fs::write(dir.join("Été 雪"), b"x")
        }),
        ("another stream", &|dir| {
            fs::write(dir.join("a.txt"), b"x")?;
            fs::write(dir.join("a.txt:Zone.Identifier"), b"[ZoneTransfer]")
        }),
        ("a hidden file", &|dir| attributes(&dir.join("hidden"), 2)),
        ("a system file", &|dir| attributes(&dir.join("system"), 4)),
        ("a read-only file", &|dir| {
            attributes(&dir.join("locked"), 1)
        }),
    ];
    let mut refused = Vec::new();
    for (what, fill) in cases {
        let temp = tempfile::tempdir()?;
        let dir = Dir::open_absolute(temp.path())?;
        let folder = temp.path().join("Folder");
        fs::create_dir(&folder)?;
        fill(&folder)?;
        let count = fs::read_dir(&folder)?.count();
        match Trash.recycle(dir.prepare_trash(OsStr::new("Folder"))?) {
            Ok(mut entry) => {
                Trash.undo_recycle(&mut entry)?;
                assert_eq!(fs::read_dir(&folder)?.count(), count, "{what}");
            }
            Err(error) => refused.push(format!("{what}: {error}")),
        }
    }
    assert!(refused.is_empty(), "{refused:#?}");
    Ok(())
}

/// Explorer's own Restore, on an item that xxplorer recycled (WIN-T05).
#[test]
fn explorer_puts_an_item_back_where_it_was() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let folder = temp.path().canonicalize()?.join("Där den var");
    fs::create_dir(&folder)?;
    item(&folder, "from xxplorer 7f3a.txt")?;
    let dir = Dir::open_absolute(&folder)?;
    let origin = Directory::open_verbatim(&folder)?.recycle_display_folder()?;
    Trash
        .recycle(dir.prepare_trash("from xxplorer 7f3a.txt".as_ref())?)
        .map_err(io::Error::other)?;
    drop(dir);
    assert_eq!(fs::read_dir(&folder)?.count(), 0);
    let script = r#"
        $shell = New-Object -ComObject Shell.Application
        $found = @($shell.NameSpace(10).Items() | Where-Object {
            $_.ExtendedProperty('System.Recycle.DeletedFrom') -ieq $env:XXPLORER_TEST_TRASH_ORIGIN
        })
        if ($found.Count -ne 1) { throw 'expected one item from the fixture folder' }
        $found[0].InvokeVerb('undelete')
        Start-Sleep -Seconds 2
    "#;
    let output = Command::new("powershell")
        .args(["-NoProfile", "-NonInteractive", "-Command", script])
        .env("XXPLORER_TEST_TRASH_ORIGIN", origin)
        .output()?;
    assert!(output.status.success(), "{output:?}");
    let back = fs::read_dir(&folder)?.collect::<io::Result<Vec<_>>>()?;
    assert_eq!(back.len(), 1, "{output:?}");
    assert_eq!(fs::read(back[0].path())?, b"original payload");
    assert_eq!(back[0].file_name(), "from xxplorer 7f3a.txt");
    Ok(())
}

#[test]
fn an_undo_that_was_cut_off_goes_on() -> io::Result<()> {
    let fixture = tempfile::tempdir()?;
    let (work, jobs) = (fixture.path().join("work"), fixture.path().join("jobs"));
    fs::create_dir(&work)?;
    let files: Vec<_> = (0..12).map(|i| work.join(format!("{i}.txt"))).collect();
    for file in &files {
        fs::write(file, b"original")?;
    }
    let (history, trash) = (UndoHistory::new(&jobs), Trash);
    let (count, errors) = history.trash(&trash, &files);
    assert_eq!(count, files.len(), "{errors:?}");
    assert!(errors.is_empty(), "{errors:?}");
    let journal = fs::read_dir(&jobs)?
        .map(|entry| entry.unwrap().path())
        .find(|path| path.extension().is_some_and(|ext| ext == "windows-undo"))
        .unwrap();
    let mut cut = fs::read(&journal)?;
    // A collision stops the first Undo after five items have been restored.
    fs::write(&files[6], b"another")?;
    assert!(history.undo(&trash).is_err());
    assert!(!files[5].exists() && files[7].exists());
    assert_eq!(fs::read(&files[6])?, b"another");
    fs::remove_file(&files[6])?;
    // Two complete lines reached disk before power loss cut off the third.
    cut.extend(b"\ndone 11;\ndone 10;\ndone 9");
    fs::write(&journal, cut)?;
    let reopened = UndoHistory::new(&jobs);
    assert_eq!(reopened.last_operation().unwrap().unwrap().count, 10);
    assert_eq!(reopened.undo(&trash).unwrap(), Some(10));
    for file in &files {
        assert_eq!(fs::read(file)?, b"original");
    }
    assert_eq!(fs::read_dir(&work)?.count(), files.len());
    assert!(reopened.last_operation().unwrap().is_none());
    Ok(())
}

#[test]
fn a_different_file_with_identical_bytes_does_not_count_as_restoration() -> io::Result<()> {
    let fixture = tempfile::tempdir()?;
    let path = fixture.path();
    let name = "original.txt";
    item(path, name)?;
    let dir = Dir::open_absolute(path)?;
    let mut receipt = Trash
        .recycle(dir.prepare_trash(OsStr::new(name))?)
        .map_err(io::Error::other)?;
    item(path, name)?;
    let error = Trash.undo_recycle(&mut receipt).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
    fs::rename(path.join(name), path.join("replacement"))?;
    Trash.undo_recycle(&mut receipt)?;
    assert_eq!(fs::read(path.join(name))?, b"original payload");
    assert_eq!(fs::read(path.join("replacement"))?, b"original payload");
    Ok(())
}
