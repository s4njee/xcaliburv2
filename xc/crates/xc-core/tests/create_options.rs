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
