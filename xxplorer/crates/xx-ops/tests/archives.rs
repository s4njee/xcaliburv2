#[cfg(target_os = "linux")]
use std::ffi::OsStr;
use std::fs::{self, File};
use std::io::{self, Cursor};
#[cfg(target_os = "linux")]
use std::os::unix::ffi::OsStrExt;
#[cfg(unix)]
use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
use std::path::{Path, PathBuf};

use xx_ops::JobControl;
use xx_ops::archive::{self, EntryKind, Format, Progress};

/// Only the archives have links on Windows: none is made there.
#[cfg(windows)]
use std::os::windows::fs::symlink_file as symlink;

/// "The disk is full".
#[cfg(unix)]
const NO_SPACE: i32 = 28;
#[cfg(windows)]
const NO_SPACE: i32 = 112;

fn quiet(_: Progress) -> io::Result<()> {
    Ok(())
}

#[test]
fn all_writable_formats_roundtrip_and_preserve_internal_links() {
    let f = tempfile::tempdir().unwrap();
    let source = f.path().join("source");
    fs::create_dir_all(source.join("empty")).unwrap();
    fs::write(source.join("hello"), b"hello world").unwrap();
    #[cfg(unix)]
    fs::set_permissions(source.join("hello"), fs::Permissions::from_mode(0o751)).unwrap();
    let has_link = match symlink("hello", source.join("link")) {
        Ok(()) => true,
        #[cfg(windows)]
        Err(error) if error.raw_os_error() == Some(1314) => false,
        Err(error) => panic!("could not create the fixture symlink: {error}"),
    };
    let control = JobControl::default();
    for format in Format::WRITABLE {
        let file = f.path().join(format!("bundle.{}", format.extension()));
        let output = f.path().join(format!("expanded-{}", format.extension()));
        archive::compress(
            std::slice::from_ref(&source),
            &file,
            format,
            &control,
            quiet,
        )
        .unwrap();
        let entries = archive::list(&file, &control).unwrap();
        assert!(
            entries
                .iter()
                .any(|entry| entry.path == Path::new("source/empty")
                    && entry.kind == EntryKind::Directory)
        );
        assert_eq!(
            entries
                .iter()
                .any(|entry| entry.path == Path::new("source/link")
                    && entry.kind == EntryKind::Symlink),
            has_link,
            "{format:?} reports the source symlink when present"
        );
        archive::extract(&file, &output, &control, quiet).unwrap();
        assert_eq!(
            fs::read(output.join("source/hello")).unwrap(),
            b"hello world"
        );
        #[cfg(unix)]
        {
            assert_eq!(
                fs::read_link(output.join("source/link")).unwrap(),
                Path::new("hello")
            );
            assert_eq!(
                fs::metadata(output.join("source/hello")).unwrap().mode() & 0o777,
                0o751
            );
        }
        #[cfg(windows)]
        assert!(fs::symlink_metadata(output.join("source/link")).is_err());
        assert!(output.join("source/empty").is_dir());
    }
}

#[cfg(target_os = "linux")]
#[test]
fn tar_keeps_byte_names_and_zip_does_not_silently_rename_them() {
    let f = tempfile::tempdir().unwrap();
    let input = f.path().join(OsStr::from_bytes(b"data-\xff"));
    fs::write(&input, b"raw").unwrap();
    let control = JobControl::default();
    let output = f.path().join("bundle.tar");
    archive::compress(
        std::slice::from_ref(&input),
        &output,
        Format::Tar,
        &control,
        quiet,
    )
    .unwrap();
    let target = f.path().join("expanded");
    archive::extract(&output, &target, &control, quiet).unwrap();
    assert_eq!(
        fs::read(target.join(input.file_name().unwrap())).unwrap(),
        b"raw"
    );
    let zip = f.path().join("bundle.zip");
    assert!(archive::compress(&[input], &zip, Format::Zip, &control, quiet).is_err());
    assert!(!zip.exists());
}

#[test]
fn seven_zip_can_list_and_extract_solid_entries() {
    let f = tempfile::tempdir().unwrap();
    let path = f.path().join("solid.7z");
    let mut writer = sevenz_rust2::ArchiveWriter::new(File::create(&path).unwrap()).unwrap();
    writer
        .push_archive_entries(
            ["doc/a.txt", "doc/b.txt"]
                .into_iter()
                .map(sevenz_rust2::ArchiveEntry::new_file)
                .collect(),
            [b"first".as_slice(), b"second".as_slice()]
                .into_iter()
                .map(|bytes| sevenz_rust2::SourceReader::new(Cursor::new(bytes)))
                .collect(),
        )
        .unwrap();
    writer.finish().unwrap().sync_all().unwrap();
    let control = JobControl::default();
    let entries = archive::list(&path, &control).unwrap();
    assert_eq!(entries.len(), 3);
    let output = f.path().join("expanded");
    archive::extract(&path, &output, &control, quiet).unwrap();
    assert_eq!(fs::read(output.join("doc/b.txt")).unwrap(), b"second");
}

fn fixture_archive(root: &Path) -> (PathBuf, PathBuf, JobControl) {
    let source = root.join("data");
    fs::write(&source, vec![0xc5; 256 * 1024]).unwrap();
    let output = root.join("bundle.tar.gz");
    let control = JobControl::default();
    archive::compress(
        std::slice::from_ref(&source),
        &output,
        Format::TarGzip,
        &control,
        quiet,
    )
    .unwrap();
    (source, output, control)
}

#[test]
fn late_conflicts_and_failures_leave_sources_and_destinations_intact() {
    let f = tempfile::tempdir().unwrap();
    let (source, archive, control) = fixture_archive(f.path());
    let output = f.path().join("collision");
    let error = archive::extract(&archive, &output, &control, |event| {
        if matches!(event, Progress::Publishing) {
            fs::write(&output, b"other writer")?;
        }
        Ok(())
    })
    .unwrap_err();
    assert_eq!(
        error.downcast_ref::<io::Error>().unwrap().kind(),
        io::ErrorKind::AlreadyExists
    );
    assert_eq!(fs::read(&output).unwrap(), b"other writer");
    let second = f.path().join("cannot-finish.tar");
    assert!(
        archive::compress(
            std::slice::from_ref(&source),
            &second,
            Format::Tar,
            &control,
            |event| {
                if matches!(event, Progress::Transferring { done, .. } if done > 0) {
                    return Err(io::Error::from_raw_os_error(NO_SPACE));
                }
                Ok(())
            }
        )
        .is_err()
    );
    assert!(!second.exists());
    assert_eq!(fs::metadata(source).unwrap().len(), 256 * 1024);
    assert!(!fs::read_dir(f.path()).unwrap().flatten().any(|entry| {
        entry
            .file_name()
            .as_encoded_bytes()
            .starts_with(b".xxpart-archive-")
    }));
}

#[test]
fn truncation_and_cancellation_never_publish_partial_members() {
    let f = tempfile::tempdir().unwrap();
    let (_, file, control) = fixture_archive(f.path());
    let output = f.path().join("cancelled");
    assert!(
        archive::extract(&file, &output, &control, |event| {
            // A .tar.gz streams in one pass, so its progress is `Reading`.
            if matches!(event, Progress::Transferring { done, .. } if done > 0)
                || matches!(event, Progress::Reading { unpacked, .. } if unpacked > 0)
            {
                control.cancel();
            }
            control.check()
        })
        .is_err()
    );
    assert!(!output.exists());
    fs::OpenOptions::new()
        .write(true)
        .open(&file)
        .unwrap()
        .set_len(fs::metadata(&file).unwrap().len() - 4)
        .unwrap();
    assert!(archive::extract(&file, &output, &JobControl::default(), quiet).is_err());
    assert!(!output.exists());
}

#[test]
fn tar_hardlinks_preserve_the_same_inode() {
    let f = tempfile::tempdir().unwrap();
    let file = f.path().join("links.tar");
    let mut writer = tar::Builder::new(File::create(&file).unwrap());
    let mut link = tar::Header::new_gnu();
    link.set_entry_type(tar::EntryType::Link);
    link.set_size(0);
    link.set_mode(0o644);
    writer.append_link(&mut link, "alias", "contents").unwrap();
    let mut header = tar::Header::new_gnu();
    header.set_entry_type(tar::EntryType::Regular);
    header.set_size(4);
    header.set_mode(0o644);
    writer
        .append_data(&mut header, "contents", b"data".as_slice())
        .unwrap();
    header.set_mode(0o000);
    writer
        .append_data(&mut header, "private", b"data".as_slice())
        .unwrap();
    writer.into_inner().unwrap();
    let output = f.path().join("expanded");
    archive::extract(&file, &output, &JobControl::default(), quiet).unwrap();
    assert_eq!(fs::read(output.join("alias")).unwrap(), b"data");
    #[cfg(unix)]
    assert_eq!(
        fs::metadata(output.join("private")).unwrap().mode() & 0o777,
        0
    );
    #[cfg(unix)]
    assert_eq!(
        fs::metadata(output.join("alias")).unwrap().ino(),
        fs::metadata(output.join("contents")).unwrap().ino()
    );
    // What is written to one is in the other.
    fs::write(output.join("alias"), b"both").unwrap();
    assert_eq!(fs::read(output.join("contents")).unwrap(), b"both");
}
