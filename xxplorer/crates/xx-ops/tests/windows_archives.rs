//! What only Windows has to fear from an archive (WIN-A02), and what its own tools make of ours.

#![cfg(windows)]

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

use xx_ops::archive::{
    self, Action, ArchiveJob, Format, MacMetadata, MemberOutcome, Placement, Progress, ReadOptions,
};
use xx_ops::{JobControl, Trash, UndoHistory};

fn quiet(_: Progress) -> io::Result<()> {
    Ok(())
}

/// A tar whose members have exactly these names.
fn tar(path: &Path, members: &[(&str, tar::EntryType, &str)]) {
    let mut builder = tar::Builder::new(Vec::new());
    for (name, kind, link) in members {
        let data: &[u8] = if kind.is_file() { b"data" } else { b"" };
        let mut header = tar::Header::new_old();
        header.as_old_mut().name[..name.len()].copy_from_slice(name.as_bytes());
        header.as_old_mut().linkname[..link.len()].copy_from_slice(link.as_bytes());
        header.set_entry_type(*kind);
        header.set_size(data.len() as u64);
        header.set_mode(0o644);
        header.set_cksum();
        builder.append(&header, data).unwrap();
    }
    fs::write(path, builder.into_inner().unwrap()).unwrap();
}

fn names(folder: &Path) -> Vec<String> {
    let mut names: Vec<_> = (fs::read_dir(folder).unwrap())
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

#[test]
fn paths_that_leave_the_folder_publish_nothing() {
    let f = tempfile::tempdir().unwrap();
    let outside = f.path().join("outside");
    fs::create_dir(&outside).unwrap();
    let absolute = outside.join("evil").to_str().unwrap().to_owned();
    let verbatim = format!(r"\\?\{absolute}");
    let slashes = absolute.replace('\\', "/");
    for (index, name) in [
        r"..\outside\evil",
        r"a\..\..\outside\evil",
        "a/..\\../outside/evil",
        r"\evil",
        r"C:evil",
        r"\\localhost\C$\evil",
        r"\\.\C:\evil",
        &absolute,
        &verbatim,
        &slashes,
    ]
    .into_iter()
    .enumerate()
    {
        let path = f.path().join(format!("{index}.tar"));
        tar(&path, &[(name, tar::EntryType::Regular, "")]);
        let out = f.path().join(format!("out{index}"));
        let result = archive::extract(&path, &out, &JobControl::default(), quiet);
        assert!(result.is_err(), "{name}");
        assert!(!out.exists(), "{name}: nothing is published");
        assert!(names(&outside).is_empty(), "{name}: nothing is outside");
    }
    assert!(!names(f.path()).iter().any(|n| n.starts_with(".xxpart")));
}

#[test]
fn names_windows_cannot_have_are_changed_and_said() {
    let f = tempfile::tempdir().unwrap();
    let path = f.path().join("names.tar");
    let file = tar::EntryType::Regular;
    tar(
        &path,
        &[
            ("d/note.txt:hidden", file, ""),
            ("d/note.txt::$DATA", file, ""),
            ("d/NUL", file, ""),
            ("d/com1.txt", file, ""),
            ("d/ends.", file, ""),
            ("d/space ", file, ""),
            ("d/why?", file, ""),
            ("d/fine.txt", file, ""),
        ],
    );
    let out = f.path().join("out");
    let mut notes = Vec::new();
    archive::extract(&path, &out, &JobControl::default(), |event| {
        if let Progress::Note(note) = event {
            notes.push(note);
        }
        Ok(())
    })
    .unwrap();
    assert_eq!(
        names(&out.join("d")),
        [
            "_NUL",
            "_com1.txt",
            "ends_",
            "fine.txt",
            "note.txt__$DATA",
            "note.txt_hidden",
            "space_",
            "why_"
        ]
    );
    assert_eq!(notes.len(), 7, "{notes:?}");
    for name in names(&out.join("d")) {
        assert_eq!(fs::read(out.join("d").join(name)).unwrap(), b"data");
    }
}

#[test]
fn two_names_that_are_one_here_publish_nothing() {
    let f = tempfile::tempdir().unwrap();
    let file = tar::EntryType::Regular;
    for (index, second) in ["readme", "README/x"].into_iter().enumerate() {
        let path = f.path().join(format!("{index}.tar"));
        tar(&path, &[("ReadMe", file, ""), (second, file, "")]);
        let out = f.path().join(format!("out{index}"));
        assert!(archive::extract(&path, &out, &JobControl::default(), quiet).is_err());
        assert!(!out.exists());
    }
    // Folders are put together, as they would be by copying one after the other.
    let path = f.path().join("folders.tar");
    tar(&path, &[("Docs/a", file, ""), ("docs/b", file, "")]);
    let out = f.path().join("folders");
    archive::extract(&path, &out, &JobControl::default(), quiet).unwrap();
    assert_eq!(names(&out), ["Docs"]);
    assert_eq!(names(&out.join("Docs")), ["a", "b"]);
}

#[test]
fn nothing_is_written_through_a_link_in_the_archive() {
    let f = tempfile::tempdir().unwrap();
    let outside = f.path().join("outside");
    fs::create_dir(&outside).unwrap();
    let path = f.path().join("links.tar");
    tar(
        &path,
        &[
            ("way", tar::EntryType::Symlink, outside.to_str().unwrap()),
            ("near", tar::EntryType::Symlink, "file"),
            ("file", tar::EntryType::Regular, ""),
        ],
    );
    let out = f.path().join("out");
    let mut skipped = Vec::new();
    archive::extract(&path, &out, &JobControl::default(), |event| {
        if let Progress::Member {
            path,
            outcome: MemberOutcome::Skipped(_),
            ..
        } = event
        {
            skipped.push(path);
        }
        Ok(())
    })
    .unwrap();
    assert_eq!(names(&out), ["file"]);
    assert_eq!(skipped, [PathBuf::from("near"), PathBuf::from("way")]);

    // A member below a link takes the place of the link, and the link is refused with it.
    tar(
        &path,
        &[
            ("way", tar::EntryType::Symlink, outside.to_str().unwrap()),
            ("way/evil", tar::EntryType::Regular, ""),
        ],
    );
    let out = f.path().join("below");
    assert!(archive::extract(&path, &out, &JobControl::default(), quiet).is_err());
    assert!(!out.exists() && names(&outside).is_empty());
}

/// Explorer asks before it starts a program with this mark.
#[test]
fn what_came_from_the_internet_stays_marked() {
    const ZONE: &[u8] = b"[ZoneTransfer]\r\nZoneId=3\r\nHostUrl=https://example.com/a.tar\r\n";
    let marked = |path: &Path| {
        let mut name = path.as_os_str().to_owned();
        name.push(":Zone.Identifier");
        PathBuf::from(name)
    };
    let f = tempfile::tempdir().unwrap();
    let path = f.path().join("a.tar");
    let file = tar::EntryType::Regular;
    tar(&path, &[("run.exe", file, ""), ("d/deep.txt", file, "")]);
    let plain = f.path().join("plain");
    archive::extract(&path, &plain, &JobControl::default(), quiet).unwrap();
    assert!(!marked(&plain.join("run.exe")).exists());

    fs::write(marked(&path), ZONE).unwrap();
    let out = f.path().join("out");
    archive::extract(&path, &out, &JobControl::default(), quiet).unwrap();
    for name in ["run.exe", "d/deep.txt"] {
        assert_eq!(fs::read(marked(&out.join(name))).unwrap(), ZONE, "{name}");
        assert_eq!(fs::read(out.join(name)).unwrap(), b"data");
    }
}

/// Extracted files are found by Windows' search and aren't hidden, though the folder they were
/// staged in was.
#[test]
fn nothing_of_the_staging_stays_on_the_files() {
    use std::os::windows::fs::MetadataExt;
    let f = tempfile::tempdir().unwrap();
    let path = f.path().join("a.tar");
    tar(&path, &[("d/file", tar::EntryType::Regular, "")]);
    let out = f.path().join("out");
    archive::extract(&path, &out, &JobControl::default(), quiet).unwrap();
    let packed = f.path().join("packed.zip");
    let source = [out.join("d")];
    archive::compress(&source, &packed, Format::Zip, &JobControl::default(), quiet).unwrap();
    for path in [&out, &out.join("d"), &out.join("d/file"), &packed] {
        let attributes = fs::metadata(path).unwrap().file_attributes();
        assert_eq!(attributes & (0x2 | 0x2000), 0, "{}", path.display());
    }
}

#[test]
fn an_extraction_is_undone_and_done_again() {
    let f = tempfile::tempdir().unwrap();
    let jobs = f.path().join("jobs");
    let path = f.path().join("a.tar");
    tar(
        &path,
        &[
            ("one", tar::EntryType::Regular, ""),
            ("two", tar::EntryType::Regular, ""),
        ],
    );
    let action = Action::Extract {
        source: path.clone(),
        placement: Placement::Smart,
        only: Vec::new(),
    };
    let out = f.path().join("a");
    let mut job = ArchiveJob::create(&jobs, &action, &out).unwrap();
    let journal = job.path().to_owned();
    assert_eq!(archive::pending_archives(&jobs).len(), 0, "it is running");
    job.run_with(&ReadOptions::default(), &JobControl::default(), quiet)
        .unwrap();
    assert_eq!(job.output_path(), out);
    drop(job);
    assert!(archive::pending_archives(&jobs).is_empty());
    assert_eq!(names(&out), ["one", "two"]);

    let history = UndoHistory::new(&jobs);
    let trash = Trash::system(f.path());
    assert_eq!(history.undo_if_latest(&trash, &journal).unwrap(), Some(1));
    assert!(!out.exists());
    assert!(history.last_operation().unwrap().is_none());
    history.redo(&trash).unwrap();
    assert_eq!(names(&out), ["one", "two"]);
}

fn powershell(script: &str) -> String {
    let output = Command::new("powershell")
        .args(["-NoProfile", "-NonInteractive", "-Command", script])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).into_owned()
}

/// WIN-A04: Explorer's own zip folders read ours, and we read theirs.
#[test]
fn explorer_reads_our_zip_and_we_read_its_own() {
    let f = tempfile::tempdir().unwrap();
    // Explorer has no use for a short name such as `RUNNER~1`.
    let root = xx_core::paths::canonicalize(f.path()).unwrap();
    let source = root.join("Sömmar 日本");
    fs::create_dir_all(source.join("deep")).unwrap();
    fs::write(source.join("deep/håll.txt"), b"hello").unwrap();
    fs::write(source.join("big.bin"), vec![7; 300_000]).unwrap();
    let ours = root.join("ours.zip");
    let control = JobControl::default();
    let sources = [source.clone()];
    archive::compress(&sources, &ours, Format::Zip, &control, quiet).unwrap();

    // CopyHere returns before it is done. 0x14: no dialogs, yes to all.
    let copy = |from: &Path, to: &Path, last: &str| {
        let said = powershell(&format!(
            "$ErrorActionPreference = 'Stop'
             $shell = New-Object -ComObject Shell.Application
             $from = {from}
             @($from | ForEach-Object {{ if ($_.Path) {{ $_.Path }} else {{ $_ }} }})
             $shell.NameSpace('{to}').CopyHere($from, 0x14)
             $end = (Get-Date).AddSeconds(40)
             while (-not ({last}) -and (Get-Date) -lt $end) {{ Start-Sleep -Milliseconds 200 }}
             Start-Sleep -Milliseconds 500",
            from = if from.extension().is_some_and(|e| e == "zip") {
                format!("$shell.NameSpace('{}').Items()", from.display())
            } else {
                format!("'{}'", from.display())
            },
            to = to.display(),
        ));
        println!("{said}");
    };
    let theirs = root.join("expanded");
    fs::create_dir(&theirs).unwrap();
    copy(
        &ours,
        &theirs,
        &format!(
            "@(Get-ChildItem -Recurse -File '{}').Count -ge 2",
            theirs.display()
        ),
    );
    let expanded = theirs.join("Sömmar 日本");
    assert_eq!(fs::read(expanded.join("deep/håll.txt")).unwrap(), b"hello");
    assert_eq!(fs::read(expanded.join("big.bin")).unwrap(), [7; 300_000]);

    // What it does with a name outside the computer's code page is up to its version.
    for (index, name) in ["Plain", "S\u{f6}mmar"].into_iter().enumerate() {
        let source = root.join(name);
        fs::create_dir_all(source.join("deep")).unwrap();
        fs::write(source.join("deep/one.txt"), b"hello").unwrap();
        fs::write(source.join("big.bin"), vec![7; 300_000]).unwrap();
        let made = root.join(format!("theirs {index}.zip"));
        // An empty zip is a folder to Explorer.
        let mut empty = b"PK\x05\x06".to_vec();
        empty.resize(22, 0);
        fs::write(&made, empty).unwrap();
        copy(
            &source,
            &made,
            &format!("(Get-Item '{}').Length -gt 200", made.display()),
        );
        println!("{name}: {} bytes", fs::metadata(&made).unwrap().len());
        let out = root.join(format!("read {index}"));
        archive::extract(&made, &out, &control, quiet).unwrap();
        let read = out.join(name);
        assert_eq!(fs::read(read.join("deep/one.txt")).unwrap(), b"hello");
        assert_eq!(fs::read(read.join("big.bin")).unwrap(), [7; 300_000]);
    }
}

/// The job records what it does, and leaves no journal another program can read half of.
#[test]
fn compressing_is_a_job_too() {
    let f = tempfile::tempdir().unwrap();
    let source = f.path().join("file.txt");
    fs::write(&source, b"text").unwrap();
    let out = f.path().join("file.zip");
    let action = Action::Compress {
        sources: vec![source],
        format: Format::Zip,
        mac: MacMetadata::Leave,
    };
    let jobs = f.path().join("jobs");
    let journal = {
        let job = ArchiveJob::create(&jobs, &action, &out).unwrap();
        job.path().to_owned()
    };
    // It never ran, as after a crash.
    let pending = archive::pending_archives(&jobs);
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].output, out);
    let mut job = ArchiveJob::open(&journal).unwrap();
    job.run_with(&ReadOptions::default(), &JobControl::default(), quiet)
        .unwrap();
    drop(job);
    let entries = archive::list(&out, &JobControl::default()).unwrap();
    assert_eq!(entries[0].path, Path::new("file.txt"));
    let last = UndoHistory::new(&jobs).last_operation().unwrap().unwrap();
    assert_eq!(last.name, "file.zip");
}
