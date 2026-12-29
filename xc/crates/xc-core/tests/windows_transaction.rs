#![cfg(windows)]

use std::fs;
use std::path::Path;
use xc_core::job::{Engine, Extract, Request};
use xc_core::questions::OnConflict;

fn archive(path: &Path, members: &[(&str, &[u8])]) {
    let mut tar = tar::Builder::new(fs::File::create(path).unwrap());
    for &(name, contents) in members {
        let mut header = tar::Header::new_gnu();
        header.set_mode(0o644);
        header.set_mtime(1_700_000_000);
        header.set_size(contents.len() as u64);
        tar.append_data(&mut header, name, contents).unwrap();
    }
    tar.finish().unwrap();
}

fn extract(archive: &Path, destination: &Path) -> Request {
    Request::Extract(Extract {
        archive: archive.into(),
        destination: destination.into(),
        conflicts: OnConflict::Replace,
        strip_components: 0,
        members: Vec::new(),
        keep_going: false,
        limits: Default::default(),
    })
}

#[test]
fn extraction_replaces_an_existing_file_and_retires_its_journal() {
    let temp = tempfile::tempdir().unwrap();
    let destination = temp.path().join("out");
    fs::create_dir(&destination).unwrap();
    fs::write(destination.join("existing"), b"original").unwrap();
    let source = temp.path().join("archive.tar");
    archive(&source, &[("existing", b"replacement"), ("added", b"new")]);

    Engine::new()
        .run(extract(&source, &destination))
        .into_outcome()
        .unwrap();
    assert_eq!(
        fs::read(destination.join("existing")).unwrap(),
        b"replacement"
    );
    assert_eq!(fs::read(destination.join("added")).unwrap(), b"new");
    assert_eq!(fs::read_dir(destination).unwrap().count(), 2);
    assert_eq!(fs::read_dir(temp.path()).unwrap().count(), 2);
}

#[test]
fn keeping_a_backup_preserves_both_the_previous_file_and_an_existing_backup() {
    let temp = tempfile::tempdir().unwrap();
    let destination = temp.path().join("out");
    fs::create_dir(&destination).unwrap();
    fs::write(destination.join("existing"), b"original").unwrap();
    fs::write(destination.join("existing~"), b"another backup").unwrap();
    let source = temp.path().join("archive.tar");
    archive(&source, &[("existing", b"replacement")]);
    let mut request = extract(&source, &destination);
    let Request::Extract(ref mut options) = request else {
        unreachable!()
    };
    options.conflicts = OnConflict::Backup;

    Engine::new().run(request).into_outcome().unwrap();
    assert_eq!(
        fs::read(destination.join("existing")).unwrap(),
        b"replacement"
    );
    assert_eq!(
        fs::read(destination.join("existing~")).unwrap(),
        b"another backup"
    );
    assert_eq!(
        fs::read(destination.join("existing.~1~")).unwrap(),
        b"original"
    );
    assert_eq!(fs::read_dir(destination).unwrap().count(), 3);
}

#[test]
fn an_unsafe_later_member_rolls_back_prior_writes_and_replacements() {
    let temp = tempfile::tempdir().unwrap();
    let destination = temp.path().join("out");
    fs::create_dir(&destination).unwrap();
    fs::write(destination.join("existing"), b"original").unwrap();
    let source = temp.path().join("archive.tar");
    archive(
        &source,
        &[
            ("existing", b"replacement"),
            ("added", b"new"),
            ("NUL.txt", b"unsafe"),
        ],
    );

    assert!(
        Engine::new()
            .run(extract(&source, &destination))
            .into_outcome()
            .is_err()
    );
    assert_eq!(fs::read(destination.join("existing")).unwrap(), b"original");
    assert_eq!(fs::read_dir(destination).unwrap().count(), 1);
    assert_eq!(fs::read_dir(temp.path()).unwrap().count(), 2);
}

#[test]
fn a_locked_target_names_the_destination_and_rolls_back_prior_writes() {
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::{
        Foundation::ERROR_SHARING_VIOLATION, Storage::FileSystem::FILE_SHARE_READ,
    };
    use xc_core::ErrorKind;

    let temp = tempfile::tempdir().unwrap();
    let destination = temp.path().join("out");
    fs::create_dir(&destination).unwrap();
    let first = destination.join("first.txt");
    let locked = destination.join("locked.txt");
    fs::write(&first, b"first original").unwrap();
    fs::write(&locked, b"locked original").unwrap();
    let open = fs::OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .open(&locked)
        .unwrap();
    let source = temp.path().join("archive.tar");
    archive(
        &source,
        &[
            ("first.txt", b"first replacement"),
            ("added.txt", b"new"),
            ("locked.txt", b"locked replacement"),
        ],
    );

    let error = Engine::new()
        .run(extract(&source, &destination))
        .into_outcome()
        .unwrap_err();
    assert_eq!(fs::read(&first).unwrap(), b"first original");
    assert_eq!(fs::read(&locked).unwrap(), b"locked original");
    assert_eq!(fs::read_dir(&destination).unwrap().count(), 2);
    assert_eq!(fs::read_dir(temp.path()).unwrap().count(), 2);
    assert!(
        matches!(error.kind(), ErrorKind::Io { path: Some(path), os_error: Some(code), .. }
            if *code == ERROR_SHARING_VIOLATION as i32 && path.ends_with("out/locked.txt")),
        "{error:#} ({:?})",
        error.kind()
    );

    drop(open);
    Engine::new()
        .run(extract(&source, &destination))
        .into_outcome()
        .unwrap();
    assert_eq!(fs::read(first).unwrap(), b"first replacement");
    assert_eq!(fs::read(locked).unwrap(), b"locked replacement");
    assert_eq!(fs::read(destination.join("added.txt")).unwrap(), b"new");
}

#[test]
fn a_case_alias_cannot_replace_the_archive_being_read() {
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("archive.tar");
    archive(&source, &[("ARCHIVE.TAR", b"replacement")]);
    let original = fs::read(&source).unwrap();

    assert!(
        Engine::new()
            .run(extract(&source, temp.path()))
            .into_outcome()
            .is_err()
    );
    assert_eq!(fs::read(&source).unwrap(), original);
    assert_eq!(fs::read_dir(temp.path()).unwrap().count(), 1);
}

#[test]
fn an_existing_junction_cannot_redirect_extraction() {
    let temp = tempfile::tempdir().unwrap();
    let outside = temp.path().join("outside");
    let destination = temp.path().join("out");
    fs::create_dir(&outside).unwrap();
    fs::create_dir(&destination).unwrap();
    fs::write(outside.join("existing"), b"outside").unwrap();
    let fixture = std::process::Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-Command",
            "$ErrorActionPreference = 'Stop'; New-Item -ItemType Junction -Path $env:XC_TEST_LINK -Target $env:XC_TEST_LINK_TARGET | Out-Null"])
        .env("XC_TEST_LINK", destination.join("link"))
        .env("XC_TEST_LINK_TARGET", &outside)
        .output()
        .unwrap();
    assert!(
        fixture.status.success(),
        "creating junction fixture: {}",
        String::from_utf8_lossy(&fixture.stderr)
    );
    let source = temp.path().join("archive.tar");
    archive(
        &source,
        &[("link/existing", b"replacement"), ("link/new", b"unwanted")],
    );

    assert!(
        Engine::new()
            .run(extract(&source, &destination))
            .into_outcome()
            .is_err()
    );
    assert_eq!(fs::read(outside.join("existing")).unwrap(), b"outside");
    assert_eq!(fs::read_dir(outside).unwrap().count(), 1);
    assert!(
        fs::symlink_metadata(destination.join("link"))
            .unwrap()
            .file_type()
            .is_symlink()
    );
    assert_eq!(fs::read_dir(destination).unwrap().count(), 1);
}

#[test]
fn tar_hard_links_publish_as_links_to_the_confined_file() {
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("linked.tar");
    let destination = temp.path().join("out");
    let mut tar = tar::Builder::new(fs::File::create(&source).unwrap());
    let mut file = tar::Header::new_gnu();
    file.set_size(4);
    file.set_mode(0o644);
    tar.append_data(&mut file, "target", &b"data"[..]).unwrap();
    let mut link = tar::Header::new_gnu();
    link.set_entry_type(tar::EntryType::Link);
    link.set_size(0);
    link.set_mode(0o644);
    tar.append_link(&mut link, "alias", "target").unwrap();
    tar.into_inner().unwrap().sync_all().unwrap();

    Engine::new()
        .run(extract(&source, &destination))
        .into_outcome()
        .unwrap();
    fs::write(destination.join("alias"), b"edit").unwrap();
    assert_eq!(fs::read(destination.join("target")).unwrap(), b"edit");
}

#[test]
fn a_nested_staged_tree_keeps_the_downloaded_mark() {
    use xc_core::archive::Format;
    use xc_core::codec::Filter;
    use xc_core::job::Create;

    fn stream(path: &Path) -> std::path::PathBuf {
        let mut name = path.as_os_str().to_owned();
        name.push(":Zone.Identifier");
        name.into()
    }

    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("nested archive.tar");
    let folder = temp.path().join("source");
    fs::create_dir_all(folder.join("nested")).unwrap();
    fs::write(folder.join("nested/member"), b"nested contents").unwrap();
    Engine::new()
        .run(Request::Create(Create {
            archive: source.clone(),
            sources: vec![folder],
            format: Some(Format::Tar(Filter::None)),
            level: None,
            overwrite: false,
        }))
        .into_outcome()
        .unwrap();
    let mark = b"[ZoneTransfer]\r\nZoneId=3\r\n";
    fs::write(stream(&source), mark).unwrap();
    let destination = temp.path().join("out");
    Engine::new()
        .run(extract(&source, &destination))
        .into_outcome()
        .unwrap();
    let member = destination.join("source/nested/member");
    assert_eq!(fs::read(&member).unwrap(), b"nested contents");
    assert_eq!(fs::read(stream(&member)).unwrap(), mark);
}
