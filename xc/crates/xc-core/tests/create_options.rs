//! Options of a job that creates an archive: reproducible output (CRT-6) and the `rar` that a user
//! has chosen (PLT-5).

use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::time::{Duration, UNIX_EPOCH};
use xc_core::job::{CreateEncoding, CreateMapped, OverwritePolicy, Request, SourceMapping, run};
use xc_core::progress::Progress;

fn create(archive: &Path, source: &Path, encoding: CreateEncoding) -> xc_core::Result<()> {
    let request = Request::CreateMapped(CreateMapped {
        archive: archive.into(),
        sources: vec![SourceMapping {
            source: source.into(),
            member: "tree".into(),
        }],
        excludes: vec![],
        follow_symlinks: false,
        one_file_system: false,
        encoding,
        overwrite: OverwritePolicy::Refuse,
    });
    run(&request, None, &Progress::default()).map(drop)
}

/// The same files as another call makes, in another order, at another time and with other bits.
fn tree(root: &Path, names: &[&str], mode: u32) -> PathBuf {
    let tree = root.join("source");
    fs::create_dir_all(tree.join("folder")).unwrap();
    for name in names {
        fs::write(tree.join(name), name.repeat(5000)).unwrap();
        fs::set_permissions(tree.join(name), fs::Permissions::from_mode(mode)).unwrap();
        let time = UNIX_EPOCH + Duration::new(1_600_000_000 + u64::from(mode), 5);
        fs::File::open(tree.join(name))
            .unwrap()
            .set_modified(time)
            .unwrap();
    }
    symlink("folder/b", tree.join("link")).unwrap();
    tree
}

#[test]
fn the_same_tree_makes_the_same_archive() {
    let dir = tempfile::tempdir().unwrap();
    let (one, two) = (dir.path().join("1"), dir.path().join("2"));
    let first = tree(&one, &["a", "folder/b", "z"], 0o600);
    let second = tree(&two, &["z", "folder/b", "a"], 0o644);
    for name in ["x.tar", "x.tar.gz", "x.tar.xz", "x.tar.zst", "x.zip"] {
        if name == "x.zip" && cfg!(not(feature = "libarchive")) {
            continue;
        }
        let encoding = || {
            let mut encoding = CreateEncoding::default();
            encoding.reproducible = Some(1_700_000_000);
            encoding
        };
        create(&one.join(name), &first, encoding()).unwrap();
        create(&two.join(name), &second, encoding()).unwrap();
        let bytes = fs::read(one.join(name)).unwrap();
        assert!(bytes == fs::read(two.join(name)).unwrap(), "{name} differs");
        // Without the option they do differ, so that the test has something to find.
        create(&one.join("plain.tar"), &first, CreateEncoding::default()).unwrap();
        create(&two.join("plain.tar"), &second, CreateEncoding::default()).unwrap();
        assert!(
            fs::read(one.join("plain.tar")).unwrap() != fs::read(two.join("plain.tar")).unwrap()
        );
        fs::remove_file(one.join("plain.tar")).unwrap();
        fs::remove_file(two.join("plain.tar")).unwrap();
    }
}

#[test]
fn reproducible_output_is_for_tar_and_zip() {
    let dir = tempfile::tempdir().unwrap();
    let source = tree(dir.path(), &["a"], 0o600);
    for (name, seconds) in [("x.7z", 0), ("x.tar", -1)] {
        let mut encoding = CreateEncoding::default();
        encoding.reproducible = Some(seconds);
        assert!(create(&dir.path().join(name), &source, encoding).is_err());
        assert!(!dir.path().join(name).exists());
    }
}

#[cfg(feature = "rar-create")]
#[test]
fn a_job_uses_the_rar_that_it_names() {
    use xc_core::archive::Format;
    use xc_core::capabilities::{Availability, Build, HelperState};
    use xc_core::error::ErrorKind;

    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("file");
    fs::write(&source, "text").unwrap();
    let with = |program: &Path| {
        let mut encoding = CreateEncoding::default();
        encoding.format = Some(Format::Rar);
        encoding.rar = Some(program.into());
        encoding
    };
    let archive = dir.path().join("a.rar");
    let program = dir.path().join("my rar");
    for _ in 0..2 {
        // First there is no such file, and then one that can't run.
        let error = create(&archive, &source, with(&program)).unwrap_err();
        assert_eq!(error.kind(), &ErrorKind::HelperMissing { helper: "rar" });
        fs::write(&program, "").unwrap();
        let build = Build::compiled().with_rar(&program);
        assert_eq!(build.rar, HelperState::Missing);
        assert!(matches!(
            Format::Rar.support_with(&build).create,
            Availability::HelperMissing { .. }
        ));
    }

    // It says its version, and writes the archive that its arguments name.
    let script = "#!/bin/sh\n[ $# = 0 ] && echo && echo 'RAR 7.01   Copyright' && exit\n\
                  [ \"$1\" = t ] && exit\nwhile [ \"$1\" != -- ]; do shift; done\n\
                  echo made >\"$2\"\n";
    fs::write(&program, script).unwrap();
    fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).unwrap();
    let HelperState::Found(helper) = Build::compiled().with_rar(&program).rar else {
        panic!("not found");
    };
    assert_eq!(helper.version.as_deref(), Some("7.01"));
    assert_eq!(helper.path.as_deref(), Some(&*program));
    create(&archive, &source, with(&program)).unwrap();
    assert_eq!(fs::read(&archive).unwrap(), b"made\n");
    let zip = create(&dir.path().join("a.tar"), &source, {
        let mut encoding = with(&program);
        encoding.format = None;
        encoding
    });
    assert_eq!(zip.unwrap_err().kind(), &ErrorKind::InvalidRequest);
}

#[cfg(feature = "libarchive")]
#[test]
fn a_zip_gets_a_comment_and_keeps_it() {
    use xc_core::browse::ArchiveIndex;
    use xc_core::job::{Convert, Edit, Limitation, Loss};

    let dir = tempfile::tempdir().unwrap();
    let source = tree(dir.path(), &["a"], 0o600);
    let comment = |path: &Path| ArchiveIndex::open(path).unwrap().info().comment;
    let with = |text: &str, reproducible| {
        let mut encoding = CreateEncoding::default();
        encoding.comment = Some(text.into());
        encoding.reproducible = reproducible;
        encoding
    };
    let text = "Made for J\u{f6}rg\nin two lines";
    let archive = dir.path().join("a.zip");
    create(&archive, &source, with(text, None)).unwrap();
    assert_eq!(comment(&archive).as_deref(), Some(text));
    create(&dir.path().join("b.zip"), &source, with(text, Some(0))).unwrap();
    assert_eq!(comment(&dir.path().join("b.zip")).as_deref(), Some(text));
    if let Ok(output) = std::process::Command::new("unzip")
        .arg("-z")
        .arg(&archive)
        .output()
    {
        assert!(output.status.success(), "{output:?}");
        assert!(String::from_utf8_lossy(&output.stdout).contains("in two lines"));
    }

    // Changing members leaves it, and an edit can change it too.
    let edit = |remove: &[&str], comment: Option<&str>| {
        let request = Request::Edit(Edit {
            verify: false,
            archive: archive.clone(),
            add: vec![],
            add_as: vec![],
            remove: remove.iter().map(PathBuf::from).collect(),
            rename: vec![],
            comment: comment.map(Into::into),
        });
        run(&request, None, &Progress::default()).unwrap();
    };
    edit(&["tree/link"], None);
    assert_eq!(comment(&archive).as_deref(), Some(text));
    let convert = |output: &str| {
        xc_core::job::Engine::new().run(Request::Convert(Convert {
            archive: archive.clone(),
            output: dir.path().join(output),
            format: None,
            level: None,
            overwrite: false,
            rar: None,
        }))
    };
    let lost = Limitation::NotCopied {
        loss: Loss::Comments,
        entries: 1,
    };
    assert!(convert("c.tar").limitations.contains(&lost));
    assert!(!convert("c.zip").limitations.contains(&lost));
    assert_eq!(comment(&dir.path().join("c.zip")).as_deref(), Some(text));
    edit(&[], Some("other"));
    assert_eq!(comment(&archive).as_deref(), Some("other"));
    edit(&[], Some(""));
    assert_eq!(comment(&archive), None);

    let tar = dir.path().join("x.tar");
    assert!(create(&tar, &source, with(text, None)).is_err());
    let long = "x".repeat(70_000);
    assert!(create(&dir.path().join("l.zip"), &source, with(&long, None)).is_err());
}

#[test]
fn a_listing_has_modification_times() {
    use xc_core::job::{List, Outcome};
    let dir = tempfile::tempdir().unwrap();
    let source = tree(dir.path(), &["a"], 0o600);
    let archive = dir.path().join("a.tar");
    create(&archive, &source, CreateEncoding::default()).unwrap();
    let request = Request::List(List {
        archive,
        print_names: false,
    });
    let Outcome::Listed { members } = run(&request, None, &Progress::default()).unwrap() else {
        panic!("not a listing");
    };
    let file = members
        .iter()
        .find(|member| member.path == Path::new("tree/a"));
    let modified = file.unwrap().modified.unwrap();
    assert_eq!(modified.seconds, 1_600_000_000 + 0o600);
}
