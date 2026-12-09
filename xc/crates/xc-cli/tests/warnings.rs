use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{Command, Output};

const XC: &str = env!("CARGO_BIN_EXE_xc");
fn run(root: &Path, args: &[&str]) -> Output {
    Command::new(XC)
        .current_dir(root)
        .env("TERM", "xterm")
        .env_remove("CI")
        .env_remove("GITHUB_ACTIONS")
        .args(args)
        .output()
        .unwrap()
}

#[test]
fn warning_log_keeps_all_unreadable_inputs_but_stderr_stays_short() {
    // Root can read files with no permission bits set.
    if unsafe { libc::geteuid() } == 0 {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir(root.join("source")).unwrap();
    fs::write(root.join("source/good"), b"keep").unwrap();
    for i in 0..1_000 {
        let path = root.join(format!("source/locked-{i:04}"));
        fs::write(&path, b"no").unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o000)).unwrap();
    }
    let output = run(
        root,
        &[
            "create",
            "backup.tar",
            "source",
            "--warnings-file",
            "source/warnings.log",
        ],
    );
    assert!(output.status.success(), "{output:?}");
    let log = String::from_utf8(output.stderr).unwrap();
    assert!(log.contains("skipped 1000 unreadable inputs"), "{log}");
    assert!(log.lines().count() <= 5, "{log}");
    let warnings = fs::read_to_string(root.join("source/warnings.log")).unwrap();
    assert_eq!(warnings.lines().count(), 1_000);
    assert!(warnings.contains("locked-0000") && warnings.contains("locked-0999"));
    assert_eq!(
        run(root, &["list", "backup.tar"]).stdout,
        b"source/\nsource/good\n"
    );
    let existing = fs::read(root.join("backup.tar")).unwrap();
    let strict = run(
        root,
        &[
            "-q",
            "--strict",
            "create",
            "backup.tar",
            "source",
            "--overwrite",
            "--warnings-file",
            "strict.log",
        ],
    );
    assert_eq!(strict.status.code(), Some(1), "{strict:?}");
    let log = String::from_utf8(strict.stderr).unwrap();
    assert!(log.contains("skipped 1000 unreadable inputs"), "{log}");
    assert!(!log.contains("locked-"), "{log}");
    assert!(log.contains("--strict"), "{log}");
    assert_eq!(fs::read(root.join("backup.tar")).unwrap(), existing);
    assert_eq!(
        fs::read_to_string(root.join("strict.log"))
            .unwrap()
            .lines()
            .count(),
        1_000
    );
}

#[test]
fn warning_log_never_overwrites_an_existing_file_or_becomes_the_archive() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join("input"), b"original").unwrap();
    let existing = run(
        root,
        &["create", "out.tar", "input", "--warnings-file", "input"],
    );
    assert_eq!(existing.status.code(), Some(1));
    assert_eq!(fs::read(root.join("input")).unwrap(), b"original");
    let collision = run(
        root,
        &["create", "out.tar", "input", "--warnings-file", "out.tar"],
    );
    assert_eq!(collision.status.code(), Some(1));
    assert!(!root.join("out.tar").exists());
}
