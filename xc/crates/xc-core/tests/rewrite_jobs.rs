//! Conversion and editing as jobs (CRT-5, CRT-4): every pair of formats, what is lost, and an
//! original that stays as it is when the job does not end well.

use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use xc_core::archive::Format;
use xc_core::cancel::{self, CancelToken};
use xc_core::codec::Filter;
use xc_core::error::ErrorKind;
use xc_core::job::{
    self, Convert, CreateMapped, Edit, Engine, Extract, JobResult, Limitation, List, Loss,
    MemberKind, Outcome, Renaming, Request, SourceMapping, Status,
};
use xc_core::progress::{Event, Phase, Progress};

fn formats() -> Vec<&'static str> {
    let mut formats = vec!["tar", "tar.gz", "tar.bz2", "tar.xz", "tar.zst"];
    if cfg!(feature = "libarchive") {
        formats.extend(["zip", "7z"]);
    }
    formats
}

fn run(request: Request) -> JobResult {
    let result = Engine::new().run(request);
    assert_eq!(result.status, Status::Succeeded, "{:?}", result.error);
    result
}

/// Archive a folder under its own name.
fn create(archive: &Path, source: &Path) {
    run(Request::CreateMapped(CreateMapped {
        archive: archive.into(),
        sources: vec![SourceMapping {
            source: source.into(),
            member: source.file_name().unwrap().into(),
        }],
        excludes: vec![],
        follow_symlinks: false,
        one_file_system: false,
        encoding: Default::default(),
        overwrite: Default::default(),
    }));
}

fn convert(archive: &Path, output: &Path) -> JobResult {
    run(Request::Convert(Convert {
        rar: None,
        archive: archive.into(),
        output: output.into(),
        format: None,
        level: None,
        overwrite: false,
    }))
}

fn edit(archive: &Path) -> Edit {
    Edit {
        verify: false,
        archive: archive.into(),
        add: vec![],
        add_as: vec![],
        remove: vec![],
        rename: vec![],
        comment: None,
    }
}

type Tree = BTreeMap<PathBuf, (u32, i64, Vec<u8>)>;

/// What an archive holds once it is extracted. Times are left out for links.
fn contents(archive: &Path) -> Tree {
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("out");
    run(Request::Extract(Extract {
        archive: archive.into(),
        destination: out.clone(),
        conflicts: Default::default(),
        strip_components: 0,
        members: vec![],
        keep_going: false,
        limits: Default::default(),
    }));
    let mut found = Tree::new();
    let mut folders = vec![out.clone()];
    while let Some(folder) = folders.pop() {
        for item in fs::read_dir(folder).unwrap() {
            let path = item.unwrap().path();
            let metadata = path.symlink_metadata().unwrap();
            let name = path.strip_prefix(&out).unwrap().to_owned();
            let (time, bytes) = if metadata.is_dir() {
                folders.push(path);
                (metadata.mtime(), vec![])
            } else if metadata.is_symlink() {
                let link = fs::read_link(&path).unwrap();
                (0, link.into_os_string().into_encoded_bytes())
            } else {
                (metadata.mtime(), fs::read(&path).unwrap())
            };
            let mode = if metadata.is_symlink() {
                0
            } else {
                metadata.mode()
            };
            found.insert(name, (mode, time, bytes));
        }
    }
    found
}

fn members(archive: &Path) -> Vec<(PathBuf, MemberKind)> {
    let result = run(Request::List(List {
        archive: archive.into(),
        print_names: false,
    }));
    let Some(Outcome::Listed { members }) = result.outcome else {
        panic!("not a listing");
    };
    members
        .into_iter()
        .map(|member| (member.path, member.kind))
        .collect()
}

fn names(archive: &Path) -> Vec<String> {
    let mut names: Vec<_> = members(archive)
        .iter()
        .map(|(path, _)| {
            let name = path.to_str().unwrap();
            name.trim_end_matches('/').to_owned()
        })
        .collect();
    names.sort();
    names
}

/// `tree` with files, folders, a symlink and a hard link.
fn tree(root: &Path) -> PathBuf {
    let tree = root.join("tree");
    fs::create_dir_all(tree.join("folder/empty")).unwrap();
    fs::write(tree.join("folder/run"), "#!/bin/sh\n").unwrap();
    fs::set_permissions(tree.join("folder/run"), fs::Permissions::from_mode(0o750)).unwrap();
    fs::write(tree.join("large"), b"0123456789abcdef".repeat(20_000)).unwrap();
    fs::write(tree.join("nothing"), "").unwrap();
    fs::write(tree.join("caf\u{e9}"), "name").unwrap();
    fs::hard_link(tree.join("folder/run"), tree.join("same")).unwrap();
    symlink("folder/run", tree.join("link")).unwrap();
    tree
}

/// Another program finds nothing wrong with it. It counts only where the program is installed.
fn accepted(archive: &Path) {
    let name = archive.to_str().unwrap();
    let (program, args) = if name.ends_with(".zip") {
        ("unzip", vec!["-tqq", name])
    } else if name.ends_with(".7z") {
        ("7z", vec!["t", name])
    } else {
        ("tar", vec!["-tf", name])
    };
    for (suffix, codec) in [(".zst", "zstd"), (".bz2", "bzip2"), (".xz", "xz")] {
        let there = || {
            Command::new(codec)
                .arg("--version")
                .stdin(Stdio::null())
                .output()
        };
        if name.ends_with(suffix) && there().is_err() {
            return;
        }
    }
    if let Ok(output) = Command::new(program).args(args).output() {
        assert!(output.status.success(), "{output:?}");
    }
}

#[test]
fn every_format_becomes_every_other() {
    let dir = tempfile::tempdir().unwrap();
    let source = tree(dir.path());
    for from in formats() {
        let archive = dir.path().join(format!("from.{from}"));
        create(&archive, &source);
        let expected = contents(&archive);
        for to in formats() {
            let output = dir.path().join(format!("{from}-to.{to}"));
            let result = convert(&archive, &output);
            assert_eq!(contents(&output), expected, "{from} to {to}");
            assert_eq!(names(&output), names(&archive), "{from} to {to}");
            assert_eq!(result.written, std::slice::from_ref(&output));
            assert!(
                matches!(result.outcome, Some(Outcome::Converted { entries, .. })
                    if entries as usize == expected.len()),
                "{:?}",
                result.outcome
            );
            let tar = |name: &str| name.starts_with("tar");
            let hardlinks = Limitation::NotCopied {
                loss: Loss::Hardlinks,
                entries: 1,
            };
            assert_eq!(
                result.limitations.contains(&hardlinks),
                tar(from) && !tar(to),
                "{from} to {to}: {:?}",
                result.limitations
            );
            accepted(&output);
        }
    }
}

/// A tar with something in it that each format loses in its own way.
#[test]
fn a_conversion_says_everything_that_it_loses() {
    let dir = tempfile::tempdir().unwrap();
    let archive = dir.path().join("a.tar");
    let mut tar = tar::Builder::new(fs::File::create(&archive).unwrap());
    let mut header = tar::Header::new_ustar();
    header.set_mode(0o644);
    header.set_uid(1000);
    header.set_gid(1000);
    header.set_username("someone").unwrap();
    header.set_mtime(1_700_000_000);
    header.set_size(4);
    let fields: [(&str, &[u8]); 2] = [
        ("mtime", b"1700000000.5"),
        ("SCHILY.xattr.user.note", b"kept"),
    ];
    tar.append_pax_extensions(fields).unwrap();
    tar.append_data(&mut header, "file", &b"text"[..]).unwrap();
    header.set_size(0);
    header.set_username("").unwrap();
    header.set_entry_type(tar::EntryType::Link);
    tar.append_link(&mut header, "hard", "file").unwrap();
    header.set_entry_type(tar::EntryType::Fifo);
    tar.append_data(&mut header, "pipe", &b""[..]).unwrap();
    tar.finish().unwrap();
    drop(tar);

    let losses = |output: &str| {
        let result = convert(&archive, &dir.path().join(output));
        assert_eq!(result.skipped.len(), 1);
        assert_eq!(result.skipped[0].path, Path::new("pipe"));
        let json = serde_json::to_string(&result).unwrap();
        assert_eq!(serde_json::from_str::<JobResult>(&json).unwrap(), result);
        let mut losses = Vec::new();
        for limitation in result.limitations {
            if let Limitation::NotCopied { loss, entries } = limitation {
                losses.push((loss, entries));
            }
        }
        losses
    };
    assert_eq!(
        losses("a.tar.gz"),
        [(Loss::OwnerNames, 1), (Loss::SpecialFiles, 1)]
    );
    #[cfg(feature = "libarchive")]
    {
        assert_eq!(
            losses("a.zip"),
            [
                (Loss::OwnerNames, 1),
                (Loss::Hardlinks, 1),
                (Loss::ExtendedAttributes, 1),
                (Loss::ExactTimes, 1),
                (Loss::SpecialFiles, 1),
            ]
        );
        let seven = losses("a.7z");
        assert_eq!(seven[0], (Loss::Owner, 3));
        assert!(!seven.iter().any(|(loss, _)| *loss == Loss::ExactTimes));
    }
}

#[test]
fn members_are_removed_renamed_and_added_in_every_format() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let source = tree(root);
    let new = root.join("new");
    fs::create_dir(&new).unwrap();
    fs::write(new.join("large"), "small now").unwrap();
    fs::write(new.join("deep"), "deep").unwrap();
    for format in formats() {
        let archive = root.join(format!("edit.{format}"));
        create(&archive, &source);
        fs::set_permissions(&archive, fs::Permissions::from_mode(0o600)).unwrap();
        let before = contents(&archive);
        let result = run(Request::Edit(Edit {
            // The hard link's file goes, so the link becomes the file.
            remove: vec!["tree/folder/run".into(), "tree/link".into()],
            rename: vec![Renaming {
                from: "tree/folder".into(),
                to: "moved/here".into(),
            }],
            add: vec![new.clone()],
            add_as: vec![
                SourceMapping {
                    source: new.join("large"),
                    member: "tree/large".into(),
                },
                SourceMapping {
                    source: new.join("deep"),
                    member: "moved/deep".into(),
                },
            ],
            ..edit(&archive)
        }));
        let after = contents(&archive);
        for (name, bytes) in [
            ("tree/same", &b"#!/bin/sh\n"[..]),
            ("tree/large", b"small now"),
            ("tree/caf\u{e9}", b"name"),
            ("moved/deep", b"deep"),
        ] {
            assert_eq!(after[Path::new(name)].2, bytes, "{format}: {name}");
        }
        // Under its own path, as when an archive is created.
        assert!(after.contains_key(&new.strip_prefix("/").unwrap().join("deep")));
        assert!(after.contains_key(Path::new("moved/here/empty")));
        for gone in ["tree/folder", "tree/link"] {
            assert!(!after.contains_key(Path::new(gone)), "{format}: {gone}");
        }
        // What was not touched is as it was.
        for name in ["tree/same", "tree/caf\u{e9}", "tree/nothing", "tree"] {
            let name = Path::new(name);
            assert_eq!(after[name], before[name], "{format}: {}", name.display());
        }
        let count = names(&archive).len() as u64;
        assert!(
            matches!(result.outcome, Some(Outcome::Edited { entries, .. }) if entries == count)
        );
        assert_eq!(archive.metadata().unwrap().mode() & 0o777, 0o600);
        accepted(&archive);
        fs::remove_file(&archive).unwrap();
    }
}

#[test]
fn an_edit_that_cannot_be_done_changes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let source = tree(root);
    let archive = root.join("a.tar.gz");
    create(&archive, &source);
    let bytes = fs::read(&archive).unwrap();
    let inode = archive.metadata().unwrap().ino();
    let files = fs::read_dir(root).unwrap().count();
    let rename = |from: &str, to: &str| {
        vec![Renaming {
            from: from.into(),
            to: to.into(),
        }]
    };
    let member = |member: &str| {
        vec![SourceMapping {
            source: source.join("large"),
            member: member.into(),
        }]
    };
    for (change, kind) in [
        (
            Edit {
                remove: vec!["tree/none".into()],
                ..edit(&archive)
            },
            "invalid_request",
        ),
        (
            Edit {
                rename: rename("tree/none", "x"),
                ..edit(&archive)
            },
            "invalid_request",
        ),
        (
            Edit {
                rename: rename("tree/large", "tree/link"),
                ..edit(&archive)
            },
            "invalid_request",
        ),
        (
            Edit {
                rename: rename("tree", "tree/inside"),
                ..edit(&archive)
            },
            "invalid_request",
        ),
        (
            Edit {
                rename: rename("tree/large", "../out"),
                ..edit(&archive)
            },
            "unsafe_path",
        ),
        (
            Edit {
                add_as: [member("x"), member("./x")].concat(),
                ..edit(&archive)
            },
            "invalid_request",
        ),
        (
            Edit {
                add: vec![root.join("missing")],
                ..edit(&archive)
            },
            "io",
        ),
    ] {
        let error = job::run(&Request::Edit(change.clone()), None, &Progress::default());
        assert_eq!(error.unwrap_err().code(), kind, "{change:?}");
    }

    // Cancelled while it writes.
    let token = CancelToken::new();
    let stop = token.clone();
    let progress = Progress::new(Arc::new(move |event| {
        if matches!(event, Event::Phase(Phase::FinishingCompression)) {
            stop.cancel();
        }
    }));
    let request = Request::Edit(Edit {
        remove: vec!["tree/large".into()],
        ..edit(&archive)
    });
    let cancelled = cancel::scope(&token, || job::run(&request, None, &progress));
    assert_eq!(cancelled.unwrap_err().kind(), &ErrorKind::Cancelled);

    fs::write(root.join("a.tar.gz.manifest"), "a manifest").unwrap();
    let refused = job::run(&request, None, &Progress::default()).unwrap_err();
    assert_eq!(refused.kind(), &ErrorKind::UnsupportedFormat);
    fs::remove_file(root.join("a.tar.gz.manifest")).unwrap();

    assert_eq!(fs::read(&archive).unwrap(), bytes);
    assert_eq!(archive.metadata().unwrap().ino(), inode);
    assert_eq!(fs::read_dir(root).unwrap().count(), files);
}

#[test]
fn a_conversion_reads_a_pipe_and_refuses_an_empty_archive() {
    let dir = tempfile::tempdir().unwrap();
    let empty = dir.path().join("empty.tar");
    fs::write(&empty, [0; 1024]).unwrap();
    let request = Request::Convert(Convert {
        rar: None,
        archive: empty,
        output: dir.path().join("out.tar.gz"),
        format: Some(Format::Tar(Filter::Gzip)),
        level: None,
        overwrite: false,
    });
    let error = job::run(&request, None, &Progress::default()).unwrap_err();
    assert_eq!(error.kind(), &ErrorKind::InvalidRequest, "{error:#}");
    assert!(!dir.path().join("out.tar.gz").exists());

    let source = tree(dir.path());
    let archive = dir.path().join("a.tar");
    create(&archive, &source);
    let pipe = dir.path().join("pipe");
    let made = Command::new("mkfifo").arg(&pipe).status().unwrap();
    assert!(made.success());
    let bytes = fs::read(&archive).unwrap();
    let writer = std::thread::spawn({
        let pipe = pipe.clone();
        move || fs::write(pipe, bytes).unwrap()
    });
    let output = dir.path().join("piped.tar.gz");
    convert(&pipe, &output);
    writer.join().unwrap();
    assert_eq!(contents(&output), contents(&archive));
}

#[test]
fn an_edit_does_not_drop_a_special_file() {
    let dir = tempfile::tempdir().unwrap();
    let special = dir.path().join("a.tar");
    let mut tar = tar::Builder::new(fs::File::create(&special).unwrap());
    let mut header = tar::Header::new_ustar();
    header.set_mode(0o644);
    header.set_size(0);
    header.set_entry_type(tar::EntryType::Fifo);
    tar.append_data(&mut header, "pipe", &b""[..]).unwrap();
    header.set_entry_type(tar::EntryType::Regular);
    tar.append_data(&mut header, "file", &b""[..]).unwrap();
    tar.finish().unwrap();
    drop(tar);
    let before = fs::read(&special).unwrap();
    let remove = |name: &str| {
        Request::Edit(Edit {
            remove: vec![name.into()],
            ..edit(&special)
        })
    };
    let error = job::run(&remove("file"), None, &Progress::default()).unwrap_err();
    assert_eq!(error.kind(), &ErrorKind::UnsupportedFormat, "{error:#}");
    assert_eq!(fs::read(&special).unwrap(), before);
    run(remove("pipe"));
    assert_eq!(names(&special), ["file"]);
}

/// When the file goes that hard links name, they stay links to one file, with its contents.
#[test]
fn links_to_a_removed_file_stay_linked() {
    let scratch = tempfile::tempdir().unwrap();
    let root = scratch.path();
    let archive = root.join("a.tar");
    let mut tar = tar::Builder::new(fs::File::create(&archive).unwrap());
    let mut add = |kind, name: &str, link: &str, data: &[u8]| {
        let mut header = tar::Header::new_gnu();
        header.set_entry_type(kind);
        header.set_size(data.len() as u64);
        header.set_mode(0o644);
        if link.is_empty() {
            tar.append_data(&mut header, name, data).unwrap();
        } else {
            tar.append_link(&mut header, name, link).unwrap();
        }
    };
    let (file, link) = (tar::EntryType::Regular, tar::EntryType::Link);
    add(file, "file", "", b"first");
    add(link, "a", "file", b"");
    add(link, "b", "file", b"");
    // Another file with the name, which later links mean.
    add(file, "file", "", b"second");
    add(link, "c", "file", b"");
    add(link, "d", "file", b"");
    // A member that takes the name of a link that became the file.
    add(file, "c", "", b"third");
    add(link, "e", "file", b"");
    drop(add);
    tar.into_inner().unwrap();
    let mut change = edit(&archive);
    change.remove = vec!["file".into()];
    change.rename = vec![Renaming {
        from: "a".into(),
        to: "moved/a".into(),
    }];
    run(Request::Edit(change));
    let hard = |target: &str| MemberKind::Hardlink {
        target: target.into(),
    };
    let expected = [
        ("moved/a", MemberKind::File),
        ("b", hard("moved/a")),
        ("c", MemberKind::File),
        ("d", hard("c")),
        ("c", MemberKind::File),
        ("e", MemberKind::File),
    ];
    let expected = expected.map(|(path, kind)| (PathBuf::from(path), kind));
    assert_eq!(members(&archive), expected);
    let index = xc_core::browse::ArchiveIndex::open(&archive).unwrap();
    let data = index.entries().map(|entry| {
        let mut data = String::new();
        std::io::Read::read_to_string(&mut index.read(entry.id).unwrap(), &mut data).unwrap();
        data
    });
    let expected = ["first", "first", "second", "second", "third", "second"];
    assert_eq!(data.collect::<Vec<_>>(), expected);
}

/// DD3.1: an archive inside age stays there, for the same readers, with what describes it inside.
#[test]
fn an_archive_inside_age_is_changed_with_its_key_or_its_passphrase() {
    use xc_core::envelope::{self, Seal, generate_identity, parse_identities, with_identities};
    use xc_core::questions::Secret;
    let root = tempfile::tempdir().unwrap();
    let root = root.path();
    let source = root.join("source");
    fs::create_dir(&source).unwrap();
    fs::write(source.join("a"), "first").unwrap();
    fs::write(source.join("b"), "second").unwrap();
    let (key, recipient) = generate_identity(false);
    let keys = || {
        use age_core::secrecy::ExposeSecret;
        parse_identities(key.expose_secret().as_bytes()).unwrap()
    };
    let seals = [
        Seal::Recipients(vec![recipient]),
        Seal::Passphrase("correct horse".to_owned().into(), Some(2)),
    ];
    let edit = |archive: &Path, verify| {
        Request::Edit(Edit {
            archive: archive.into(),
            add: vec![],
            add_as: vec![SourceMapping {
                source: source.join("b"),
                member: "added".into(),
            }],
            remove: vec!["source/a".into()],
            rename: vec![Renaming {
                from: "source/b".into(),
                to: "c".into(),
            }],
            comment: None,
            verify,
        })
    };
    let engine = Engine::new();
    for format in formats() {
        let plain = root.join(format!("a.{format}"));
        create(&plain, &source);
        for (seal, passphrase) in seals.iter().zip([false, true]) {
            let archive = root.join(format!("a.{format}.age"));
            let mut sealed = seal.wrap(fs::File::create(&archive).unwrap()).unwrap();
            std::io::copy(&mut fs::File::open(&plain).unwrap(), &mut sealed).unwrap();
            sealed.finish().unwrap();
            let before = fs::read(&archive).unwrap();

            let refused = engine.run(edit(&archive, false));
            let kind = refused.error.expect("there is no key").kind;
            assert_eq!(kind.code(), ErrorKind::PasswordRequired.code());
            let wrong = engine.run_with_password(edit(&archive, false), Secret::new("wrong"));
            let kind = wrong.error.expect("the passphrase is wrong").kind;
            assert_eq!(kind.code(), ErrorKind::WrongPassword.code());
            assert_eq!(fs::read(&archive).unwrap(), before);

            let go = |request: Request| {
                let result = if passphrase {
                    engine.run_with_password(request, Secret::new("correct horse"))
                } else {
                    with_identities(keys(), || engine.run(request))
                };
                assert_eq!(
                    result.status,
                    Status::Succeeded,
                    "{format} {:?}",
                    result.error
                );
                result
            };
            if format == "7z" {
                // Its writer needs a file, which would not be encrypted.
                let refused = with_identities(keys(), || engine.run(edit(&archive, false)));
                assert!(passphrase || refused.error.unwrap().message.contains("no 7z"));
                assert_eq!(fs::read(&archive).unwrap(), before);
                continue;
            }
            go(edit(&archive, true));
            let after = fs::read(&archive).unwrap();
            assert!(envelope::is_age(&after) && after != before);
            let listed = go(Request::List(List {
                archive: archive.clone(),
                print_names: false,
            }));
            let Some(Outcome::Listed { members, .. }) = listed.outcome else {
                panic!("{:?}", listed.outcome);
            };
            let mut names: Vec<_> = (members.iter())
                .filter(|member| member.kind == MemberKind::File)
                .map(|member| member.path.to_string_lossy().into_owned())
                .collect();
            names.sort();
            assert_eq!(names, ["added", "c"], "{format}");
        }
    }
}
