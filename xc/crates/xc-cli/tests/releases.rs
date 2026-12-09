use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Command;

const XC: &str = env!("CARGO_BIN_EXE_xc");
fn fixture(root: &Path, second: bool) {
    fs::create_dir(root.join("project")).unwrap();
    fs::write(root.join("project/readme"), b"release notes").unwrap();
    fs::write(root.join("project/tool"), b"executable").unwrap();
    fs::set_permissions(
        root.join("project/readme"),
        fs::Permissions::from_mode(if second { 0o600 } else { 0o644 }),
    )
    .unwrap();
    fs::set_permissions(
        root.join("project/tool"),
        fs::Permissions::from_mode(if second { 0o700 } else { 0o755 }),
    )
    .unwrap();
    for name in ["readme", "tool"] {
        let seconds = if second { 1234567 } else { 2000000 };
        fs::File::open(root.join("project").join(name))
            .unwrap()
            .set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(seconds))
            .unwrap();
    }
}
#[test]
fn archives_from_different_worktrees_have_the_same_bytes() {
    use std::os::unix::process::CommandExt;
    let first = tempfile::tempdir().unwrap();
    let second = tempfile::tempdir().unwrap();
    fixture(first.path(), false);
    fixture(second.path(), true);
    let mut formats = vec!["tar.gz", "tar.zst"];
    if cfg!(feature = "libarchive") {
        formats.push("zip");
    }
    for ext in formats {
        let name = format!("release.{ext}");
        for (root, tz, mask) in [
            (first.path(), "UTC", 0o022),
            (second.path(), "Pacific/Honolulu", 0o077),
        ] {
            let mut cmd = Command::new(XC);
            cmd.current_dir(root)
                .env("SOURCE_DATE_EPOCH", "1700000000")
                .env("TZ", tz)
                .args([
                    "create",
                    &name,
                    "project",
                    "--reproducible",
                    "--prefix",
                    "demo-1.0/",
                    "--verify",
                    "--checksum",
                ]);
            unsafe {
                cmd.pre_exec(move || {
                    libc::umask(mask);
                    Ok(())
                });
            }
            let out = cmd.output().unwrap();
            assert!(out.status.success(), "{out:?}");
        }
        assert_eq!(
            fs::read(first.path().join(&name)).unwrap(),
            fs::read(second.path().join(&name)).unwrap(),
            "{ext}"
        );
    }
}
#[test]
fn git_release_contains_only_tracked_files_and_uses_the_prefix() {
    if Command::new("git").arg("--version").output().is_err() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    for args in [&["init", "-q"][..], &["add", "--", "tracked"][..]] {
        if args[0] == "add" {
            fs::write(root.join("tracked"), b"yes").unwrap();
            fs::write(root.join("not-tracked"), b"no").unwrap();
        }
        assert!(
            Command::new("git")
                .current_dir(root)
                .args(args)
                .status()
                .unwrap()
                .success()
        );
    }
    let create = Command::new(XC)
        .current_dir(root)
        .args([
            "create",
            "release.tar.gz",
            "--git",
            "--prefix",
            "release",
            "--reproducible",
        ])
        .output()
        .unwrap();
    assert!(create.status.success(), "{create:?}");
    let listed = Command::new(XC)
        .current_dir(root)
        .args(["list", "release.tar.gz"])
        .output()
        .unwrap();
    assert!(listed.status.success(), "{listed:?}");
    assert_eq!(listed.stdout, b"release/tracked\n");
}
