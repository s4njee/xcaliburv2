//! WIN-O09 native Windows policy and undo. Only disposable fixtures are touched.
#![cfg(windows)]

use std::os::windows::fs::{symlink_dir, symlink_file};
use std::{ffi::OsStr, fs, io, path::Path, process::Command};
use xx_ops::windows::{
    Dir,
    links::{LinkKind, LinkUndo},
};

fn target_of_shortcut(shortcut: &Path) -> io::Result<String> {
    let result = Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-Command",
            "$ErrorActionPreference = 'Stop'; [Console]::OutputEncoding = [System.Text.Encoding]::UTF8; (New-Object -ComObject WScript.Shell).CreateShortcut($env:XXPLORER_TEST_SHORTCUT).TargetPath"])
        .env("XXPLORER_TEST_SHORTCUT", shortcut)
        .output()?;
    assert!(
        result.status.success(),
        "reading fixture Shell Link: {}",
        String::from_utf8_lossy(&result.stderr)
    );
    String::from_utf8(result.stdout)
        .map_err(io::Error::other)
        .map(|path| path.trim_end().to_owned())
}

fn probe_kind(path: &Path, link: &Path, directory: bool) -> io::Result<LinkKind> {
    match if directory {
        symlink_dir(path, link)
    } else {
        symlink_file(path, link)
    } {
        Ok(()) => {
            if directory {
                fs::remove_dir(link)?
            } else {
                fs::remove_file(link)?
            }
            Ok(LinkKind::Symbolic)
        }
        Err(error) if matches!(error.raw_os_error(), Some(1314 | 50 | 1)) => Ok(LinkKind::Shortcut),
        Err(error) => Err(error),
    }
}

#[test]
fn policy_matches_native_symlink_availability_and_undo_round_trips() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let from = temp.path().join("sources");
    let to = temp.path().join("destination");
    fs::create_dir_all(from.join("folder"))?;
    fs::create_dir(&to)?;
    fs::write(from.join("file.txt"), b"unchanged")?;
    fs::write(from.join("folder/marker"), b"outside")?;
    let source = Dir::open_absolute(&from)?;
    let target = Dir::open_absolute(&to)?;
    for (dir, original) in [(false, "file.txt"), (true, "folder")] {
        let expected = probe_kind(&from.join(original), &to.join("probe"), dir)?;
        let made = target.create_link(
            &source,
            OsStr::new(original),
            OsStr::new("alias"),
            ".xxpart-link",
        )?;
        assert_eq!(made.kind, expected);
        assert!(made.cleanup_error.is_none(), "{:?}", made.cleanup_error);
        assert!(!to.join(".xxpart-link").exists());
        let on_disk = to.join(&made.name);
        match made.kind {
            LinkKind::Symbolic if dir => assert_eq!(fs::read(on_disk.join("marker"))?, b"outside"),
            LinkKind::Symbolic => assert_eq!(fs::read(&on_disk)?, b"unchanged"),
            LinkKind::Shortcut => {
                assert_eq!(made.name, "alias.lnk");
                let actual = target_of_shortcut(&on_disk)?;
                let expected = fs::canonicalize(from.join(original))?;
                assert_eq!(fs::canonicalize(actual)?, expected);
            }
        }
        println!(
            "WIN-O09 native {original} availability produced {:?}",
            made.kind
        );
        let saved = serde_json::to_vec(&made.undo?).map_err(io::Error::other)?;
        let reopened: LinkUndo = serde_json::from_slice(&saved).map_err(io::Error::other)?;
        reopened.undo()?;
        assert!(fs::symlink_metadata(&on_disk).is_err());
        assert_eq!(fs::read(from.join("file.txt"))?, b"unchanged");
        assert_eq!(fs::read(from.join("folder/marker"))?, b"outside");
    }
    Ok(())
}

#[test]
fn link_publication_never_replaces_either_candidate_name() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let parent = Dir::open_absolute(temp.path())?;
    for (name, contents) in [
        ("source", b"source"),
        ("taken", b"normal"),
        ("taken.lnk", b"hidden"),
    ] {
        fs::write(temp.path().join(name), contents)?;
    }
    let failure = parent
        .create_link(
            &parent,
            OsStr::new("source"),
            OsStr::new("taken"),
            ".xxpart-taken",
        )
        .unwrap_err();
    assert_eq!(failure.kind(), io::ErrorKind::AlreadyExists, "{failure:?}");
    assert_eq!(fs::read(temp.path().join("taken"))?, b"normal");
    assert_eq!(fs::read(temp.path().join("taken.lnk"))?, b"hidden");
    assert!(!temp.path().join(".xxpart-taken").exists());
    Ok(())
}

#[test]
fn undo_refuses_a_replacement_directory_and_its_contents() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    fs::write(temp.path().join("source"), b"original")?;
    let parent = Dir::open_absolute(temp.path())?;
    let created = parent.create_link(
        &parent,
        OsStr::new("source"),
        OsStr::new("link"),
        ".xxpart-undo",
    )?;
    let actual = temp.path().join(&created.name);
    fs::rename(&actual, temp.path().join("moved-aside"))?;
    fs::create_dir(&actual)?;
    fs::write(actual.join("sentinel"), b"do not delete")?;
    assert!(created.undo?.undo().is_err());
    assert_eq!(fs::read(actual.join("sentinel"))?, b"do not delete");
    assert_eq!(fs::read(temp.path().join("source"))?, b"original");
    Ok(())
}
