use std::fs;
use std::io::Write;
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::process::{Command, Output};

const XC: &str = env!("CARGO_BIN_EXE_xc");

fn run(root: &Path, args: &[&str]) -> Output {
    Command::new(XC)
        .current_dir(root)
        .env("LC_ALL", "C")
        .env("TERM", "xterm")
        .arg("--progress=always")
        .env("NO_COLOR", "1")
        .args(args)
        .output()
        .unwrap()
}

fn success(out: Output) -> String {
    assert!(out.status.success(), "{out:?}");
    assert!(out.stdout.is_empty(), "{out:?}");
    String::from_utf8(out.stderr).unwrap()
}

fn tar(root: &Path, data: &[(&str, u64, &[u8])]) {
    let mut archive = tar::Builder::new(fs::File::create(root.join("backup.tar")).unwrap());
    for (path, mtime, bytes) in data {
        let mut header = tar::Header::new_gnu();
        header.set_mode(0o644);
        header.set_size(bytes.len() as u64);
        header.set_mtime(*mtime);
        archive.append_data(&mut header, path, *bytes).unwrap();
    }
    archive.finish().unwrap();
}

fn existing(root: &Path, name: &str, data: &[u8]) {
    let path = root.join("out").join(name);
    fs::write(&path, data).unwrap();
    xc_core::times::set_file_mtime(path, filetime::FileTime::from_unix_time(100, 0)).unwrap();
}

#[test]
fn each_policy_handles_newer_older_and_identical_entries() {
    let fixture: &[(&str, u64, &[u8])] = &[
        ("same.txt", 200, b"match"),
        ("archive-newer.txt", 200, b"fresh"),
        ("disk-newer.txt", 50, b"stale"),
        ("missing.txt", 200, b"fresh"),
    ];
    for flag in [
        "--overwrite",
        "--skip-existing",
        "--keep-newer",
        "--rename",
        "--backup",
    ] {
        for identical in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path();
            fs::create_dir(root.join("out")).unwrap();
            tar(root, fixture);
            existing(root, "same.txt", b"match");
            existing(root, "archive-newer.txt", b"other");
            existing(root, "disk-newer.txt", b"other");
            let same = root.join("out/same.txt");
            let before = fs::metadata(&same).unwrap();
            let mut args = vec!["extract", "backup.tar", "-C", "out", flag];
            args.extend(identical.then_some("--skip-identical"));
            let stderr = success(run(root, &args));
            let read = |name| fs::read(root.join("out").join(name)).unwrap();
            let replaced_newer = matches!(flag, "--overwrite" | "--keep-newer" | "--backup");
            let replaced_older = matches!(flag, "--overwrite" | "--backup");
            assert_eq!(
                read("archive-newer.txt"),
                if replaced_newer { b"fresh" } else { b"other" },
                "{args:?}"
            );
            assert_eq!(
                read("disk-newer.txt"),
                if replaced_older { b"stale" } else { b"other" },
                "{args:?}"
            );
            assert_eq!(read("same.txt"), b"match");
            assert_eq!(read("missing.txt"), b"fresh");
            if flag == "--rename" {
                assert_eq!(read("archive-newer (2).txt"), b"fresh");
                assert_eq!(read("disk-newer (2).txt"), b"stale");
                assert_eq!(root.join("out/same (2).txt").exists(), !identical);
            }
            if flag == "--backup" {
                assert_eq!(read("archive-newer.txt~"), b"other");
                assert_eq!(read("disk-newer.txt~"), b"other");
                assert_eq!(root.join("out/same.txt~").exists(), !identical);
            }
            if identical {
                let after = fs::metadata(same).unwrap();
                assert_eq!(
                    (before.ino(), before.mtime(), before.mtime_nsec()),
                    (after.ino(), after.mtime(), after.mtime_nsec()),
                    "{args:?}"
                );
                assert!(stderr.contains("1 unchanged"), "{stderr}");
            }
            if flag == "--skip-existing" {
                let count = if identical { 2 } else { 3 };
                assert!(
                    stderr.contains(&format!(
                        "skipped {count} existing (use --overwrite to replace)"
                    )),
                    "{stderr}"
                );
            }
            if flag == "--keep-newer" {
                assert!(stderr.contains("skipped 1 existing"), "{stderr}");
            }
        }
    }
}

#[test]
fn later_byte_differences_are_restored_and_an_identical_only_run_is_a_noop() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir(root.join("out")).unwrap();
    let mut bytes = vec![0; 192 * 1024];
    existing(root, "binary", &bytes);
    *bytes.last_mut().unwrap() = 5;
    tar(root, &[("binary", 200, &bytes)]);
    let out = run(
        root,
        &["extract", "backup.tar", "-C", "out", "--skip-identical"],
    );
    assert_eq!(out.status.code(), Some(1));
    assert!(!String::from_utf8_lossy(&out.stderr).contains("[o]verwrite"));
    success(run(
        root,
        &[
            "extract",
            "backup.tar",
            "-C",
            "out",
            "--skip-identical",
            "--overwrite",
        ],
    ));
    assert_eq!(fs::read(root.join("out/binary")).unwrap(), bytes);
    let stderr = success(run(
        root,
        &["extract", "backup.tar", "-C", "out", "--skip-identical"],
    ));
    assert!(
        stderr.contains("Extracted 0 entries (0 B) into out")
            && stderr.contains("\n  1 unchanged\n"),
        "{stderr}"
    );
    assert_eq!(
        run(
            root,
            &["extract", "backup.tar", "-C", "out", "--rename", "--backup"]
        )
        .status
        .code(),
        Some(2)
    );
}

#[test]
fn existing_backup_and_rename_candidates_are_not_replaced() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir(root.join("out")).unwrap();
    tar(root, &[("file.txt", 200, b"new")]);
    existing(root, "file.txt", b"old");
    existing(root, "file (2).txt", b"unrelated");
    existing(root, "file.txt~", b"older backup");
    let renamed = success(run(
        root,
        &["extract", "backup.tar", "-C", "out", "--rename"],
    ));
    assert!(renamed.contains("renamed 1"), "{renamed}");
    assert_eq!(
        fs::read(root.join("out/file (2).txt")).unwrap(),
        b"unrelated"
    );
    assert_eq!(fs::read(root.join("out/file (3).txt")).unwrap(), b"new");
    let backup = success(run(
        root,
        &["extract", "backup.tar", "-C", "out", "--backup"],
    ));
    assert!(backup.contains("backed up 1"), "{backup}");
    assert_eq!(
        fs::read(root.join("out/file.txt~")).unwrap(),
        b"older backup"
    );
    assert_eq!(fs::read(root.join("out/file.txt.~1~")).unwrap(), b"old");
}

#[test]
fn raw_files_use_the_same_conflict_options() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let mut gzip = flate2::write::GzEncoder::new(
        fs::File::create(root.join("file.txt.gz")).unwrap(),
        flate2::Compression::default(),
    );
    gzip.write_all(b"new").unwrap();
    gzip.finish().unwrap();
    fs::write(root.join("file.txt"), b"old").unwrap();
    success(run(root, &["extract", "file.txt.gz", "--keep-newer"]));
    assert_eq!(fs::read(root.join("file.txt")).unwrap(), b"old");
    success(run(root, &["extract", "file.txt.gz", "--rename"]));
    assert_eq!(fs::read(root.join("file (2).txt")).unwrap(), b"new");
    success(run(root, &["extract", "file.txt.gz", "--backup"]));
    assert_eq!(fs::read(root.join("file.txt~")).unwrap(), b"old");
    let unchanged = success(run(root, &["extract", "file.txt.gz", "--skip-identical"]));
    assert!(unchanged.contains("1 unchanged"), "{unchanged}");
}

#[test]
fn directory_conflicts_skip_the_subtree_or_restore_it_at_the_chosen_path() {
    for flag in ["--skip-existing", "--rename", "--backup", "--overwrite"] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::create_dir(root.join("out")).unwrap();
        existing(root, "branch", b"old file");
        let mut archive = tar::Builder::new(fs::File::create(root.join("backup.tar")).unwrap());
        let mut header = tar::Header::new_gnu();
        header.set_entry_type(tar::EntryType::Directory);
        header.set_size(0);
        header.set_mode(0o755);
        archive.append_data(&mut header, "branch", &[][..]).unwrap();
        for path in ["branch/child", "later"] {
            let mut header = tar::Header::new_gnu();
            header.set_mode(0o644);
            header.set_size(3);
            archive.append_data(&mut header, path, &b"new"[..]).unwrap();
        }
        archive.into_inner().unwrap();
        let message = success(run(root, &["extract", "backup.tar", "-C", "out", flag]));
        assert_eq!(fs::read(root.join("out/later")).unwrap(), b"new");
        match flag {
            "--skip-existing" => {
                assert_eq!(fs::read(root.join("out/branch")).unwrap(), b"old file");
                assert!(message.contains("skipped 2 existing"), "{message}");
            }
            "--rename" => {
                assert_eq!(fs::read(root.join("out/branch")).unwrap(), b"old file");
                assert_eq!(fs::read(root.join("out/branch (2)/child")).unwrap(), b"new");
            }
            "--backup" => {
                assert_eq!(fs::read(root.join("out/branch~")).unwrap(), b"old file");
                assert_eq!(fs::read(root.join("out/branch/child")).unwrap(), b"new");
            }
            _ => assert_eq!(fs::read(root.join("out/branch/child")).unwrap(), b"new"),
        }
    }
}
