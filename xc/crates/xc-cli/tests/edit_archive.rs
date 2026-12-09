use std::{
    fs,
    path::Path,
    process::{Command, Output},
};
const XC: &str = env!("CARGO_BIN_EXE_xc");
fn run(root: &Path, args: &[&str]) -> Output {
    let result = Command::new(XC)
        .current_dir(root)
        .args(args)
        .output()
        .unwrap();
    assert!(result.status.success(), "{args:?}: {result:?}");
    result
}
#[test]
fn atomically_adds_removes_and_renames_members() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir(root.join("old")).unwrap();
    fs::write(root.join("old/keep.txt"), b"keep").unwrap();
    fs::write(root.join("old/delete.tmp"), b"delete").unwrap();
    fs::write(root.join("extra"), b"new contents").unwrap();
    let mut formats = vec!["tar", "tar.zst"];
    if cfg!(feature = "libarchive") {
        formats.extend(["zip", "7z"]);
    }
    for ext in formats {
        let archive = format!("archive.{ext}");
        run(root, &["create", &archive, "old"]);
        let before = fs::read(root.join(&archive)).unwrap();
        let plan = run(root, &["rm", &archive, "**/*.tmp", "--dry-run"]);
        assert!(String::from_utf8_lossy(&plan.stdout).contains("Would remove old/delete.tmp"));
        assert_eq!(fs::read(root.join(&archive)).unwrap(), before);
        assert!(
            !Command::new(XC)
                .current_dir(root)
                .args(["mv", &archive, "old", "old/inside"])
                .status()
                .unwrap()
                .success()
        );
        assert_eq!(fs::read(root.join(&archive)).unwrap(), before);
        run(root, &["rm", &archive, "**/*.tmp"]);
        run(root, &["mv", &archive, "old", "renamed"]);
        run(root, &["add", &archive, "extra"]);
        let listed = run(root, &["list", &archive]);
        let listed = String::from_utf8(listed.stdout).unwrap();
        assert!(listed.contains("renamed/keep.txt") && listed.contains("extra"));
        assert!(!listed.contains("old/") && !listed.contains(".tmp"));
        assert_eq!(
            run(root, &["cat", &archive, "renamed/keep.txt"]).stdout,
            b"keep"
        );
        assert_eq!(
            run(root, &["cat", &archive, "extra"]).stdout,
            b"new contents"
        );
    }
}

#[cfg(unix)]
#[test]
fn interrupted_write_leaves_original_archive_intact() {
    use std::io::{BufRead, BufReader};
    use std::process::Stdio;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join("small"), b"original data").unwrap();
    run(root, &["create", "archive.tar", "small"]);
    let before = fs::read(root.join("archive.tar")).unwrap();
    fs::File::create(root.join("large"))
        .unwrap()
        .set_len(256 * 1024 * 1024)
        .unwrap();
    let mut child = Command::new(XC)
        .current_dir(root)
        .args(["add", "archive.tar", "large", "--progress=always"])
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut status = BufReader::new(child.stderr.take().unwrap());
    let mut line = String::new();
    let _ = status.read_line(&mut line).unwrap();
    // SAFETY: the child is the process started above, and remains ours until wait.
    let _ = unsafe { libc::kill(child.id() as i32, libc::SIGINT) };
    assert!(!child.wait().unwrap().success(), "{line}");
    assert_eq!(fs::read(root.join("archive.tar")).unwrap(), before);
}
