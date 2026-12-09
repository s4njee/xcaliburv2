use std::fs;
use std::path::Path;
use std::process::{Command, Output};

const XC: &str = env!("CARGO_BIN_EXE_xc");
const XCT: &str = env!("CARGO_BIN_EXE_xct");

fn run(root: &Path, binary: &str, args: &[&str]) -> Output {
    Command::new(binary)
        .current_dir(root)
        .env_remove("TAR_OPTIONS")
        .args(args)
        .output()
        .unwrap()
}
fn ok(root: &Path, binary: &str, args: &[&str]) -> Output {
    let output = run(root, binary, args);
    assert!(output.status.success(), "{args:?}: {output:?}");
    output
}
#[test]
fn documented_full_backup_and_restore_drill() {
    let root = tempfile::tempdir().unwrap();
    let root = root.path();
    fs::create_dir(root.join("project")).unwrap();
    fs::write(root.join("project/note"), b"backup data").unwrap();
    let created = ok(
        root,
        XC,
        &[
            "create",
            "backup-{date}-{time}-{host}.tar.zst",
            "project",
            "--progress=always",
            "--verify",
            "--checksum",
            "--strict",
        ],
    );
    assert!(String::from_utf8_lossy(&created.stderr).contains("verified 2 entries"));
    let archive = fs::read_dir(root)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .find(|name| name.starts_with("backup-") && name.ends_with(".tar.zst"))
        .unwrap();
    assert!(!archive.contains('{'));
    assert!(root.join(format!("{archive}.sha256")).exists());
    ok(root, XC, &["verify", &archive]);
    ok(root, XC, &["test", &archive]);
    ok(root, XC, &["extract", &archive, "-C", "restore-drill"]);
    assert_eq!(
        fs::read(root.join("restore-drill/project/note")).unwrap(),
        b"backup data"
    );
    let path = root.join(&archive);
    let mut damaged = fs::read(&path).unwrap();
    damaged[12] ^= 1;
    fs::write(path, damaged).unwrap();
    assert!(!run(root, XC, &["verify", &archive]).status.success());
}
#[test]
fn documented_incremental_restore() {
    let root = tempfile::tempdir().unwrap();
    let root = root.path();
    fs::create_dir(root.join("project")).unwrap();
    fs::write(root.join("project/note"), b"first").unwrap();
    ok(
        root,
        XCT,
        &["-c", "-f", "full.tar", "-g", "project.snar", "project"],
    );
    fs::write(root.join("project/second"), b"second").unwrap();
    ok(
        root,
        XCT,
        &[
            "-c",
            "-f",
            "incremental.tar",
            "-g",
            "project.snar",
            "project",
        ],
    );
    fs::create_dir(root.join("restored-incremental")).unwrap();
    for archive in ["full.tar", "incremental.tar"] {
        ok(
            root,
            XCT,
            &[
                "-x",
                "-f",
                archive,
                "-g",
                "/dev/null",
                "-C",
                "restored-incremental",
            ],
        );
    }
    for (name, expected) in [("note", &b"first"[..]), ("second", &b"second"[..])] {
        assert_eq!(
            fs::read(root.join("restored-incremental/project").join(name)).unwrap(),
            expected
        );
    }
}
#[test]
fn permission_failures_group_unless_strict() {
    use std::os::unix::fs::PermissionsExt;
    // Root can legitimately read mode-000 files.
    if unsafe { libc::geteuid() } == 0 {
        return;
    }
    let root = tempfile::tempdir().unwrap();
    let root = root.path();
    fs::create_dir(root.join("source")).unwrap();
    for name in ["a", "b"] {
        let path = root.join("source").join(name);
        fs::write(&path, b"unreadable").unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o000)).unwrap();
    }
    fs::write(root.join("source/readable"), b"keep").unwrap();
    let result = ok(root, XC, &["create", "a.tar", "source"]);
    assert!(String::from_utf8_lossy(&result.stderr).contains("skipped 2 unreadable inputs"));
    assert!(
        !run(root, XC, &["create", "b.tar", "source", "--strict"])
            .status
            .success()
    );
    assert!(!root.join("b.tar").exists());
    assert_eq!(
        ok(root, XC, &["list", "a.tar"]).stdout,
        b"source/\nsource/readable\n"
    );
}
