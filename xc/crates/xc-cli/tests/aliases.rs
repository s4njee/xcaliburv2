use std::fs;
use std::path::Path;
use std::process::{Command, Output};

const XC: &str = env!("CARGO_BIN_EXE_xc");

fn run(root: &Path, args: &[&str]) -> Output {
    Command::new(XC)
        .current_dir(root)
        // xc prints plain progress on stderr under CI; these checks expect a quiet stderr.
        .env_remove("CI")
        .env_remove("GITHUB_ACTIONS")
        .args(args)
        .output()
        .unwrap()
}

fn ok(root: &Path, args: &[&str]) -> Output {
    let out = run(root, args);
    assert!(out.status.success(), "{args:?}: {out:?}");
    out
}

#[test]
fn visible_aliases_dispatch_to_the_same_commands() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let help = String::from_utf8(ok(root, &["--help"]).stdout).unwrap();
    fs::write(root.join("file"), b"payload").unwrap();
    ok(root, &["c", "a.tar.gz", "file"]);
    assert_eq!(ok(root, &["l", "a.tar.gz"]).stdout, b"file\n");
    assert_eq!(ok(root, &["ls", "a.tar.gz"]).stdout, b"file\n");
    assert_eq!(
        ok(root, &["i", "a.tar.gz", "--json"]).stdout,
        ok(root, &["info", "a.tar.gz", "--json"]).stdout
    );
    ok(root, &["x", "a.tar.gz", "-C", "out"]);
    assert_eq!(fs::read(root.join("out/file")).unwrap(), b"payload");
    for command in ["t", "test"] {
        assert!(ok(root, &[command, "a.tar.gz"]).stderr.is_empty());
        let tested = ok(root, &[command, "a.tar.gz", "--progress=plain"]);
        assert!(String::from_utf8_lossy(&tested.stderr).contains("Tested a.tar.gz (1 entry)"));
    }
    for (verb, aliases) in [
        ("create", "c"),
        ("extract", "x"),
        ("list", "l, ls"),
        ("info", "i"),
        ("test", "t"),
    ] {
        let line = help
            .lines()
            .find(|line| line.trim_start().starts_with(&format!("{verb} ")))
            .unwrap();
        assert!(line.ends_with(&format!(" {aliases}]")), "{line}");
    }
    assert_eq!(
        ok(root, &["help", "ls"]).stdout,
        ok(root, &["list", "--help"]).stdout
    );
}

#[test]
fn test_reports_a_damaged_archive_without_extracting_it() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    fs::write(root.join("data"), b"payload").unwrap();
    ok(root, &["c", "a.tar.gz", "data"]);
    fs::remove_file(root.join("data")).unwrap();
    let mut bytes = fs::read(root.join("a.tar.gz")).unwrap();
    let checksum = bytes.len() - 8;
    bytes[checksum] ^= 1;
    fs::write(root.join("damaged.tar.gz"), &bytes).unwrap();
    let out = run(root, &["test", "damaged.tar.gz"]);
    assert!(!out.status.success(), "{out:?}");
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("damaged.tar.gz"),
        "{out:?}"
    );
    assert!(!root.join("data").exists());
}

#[test]
fn test_accepts_member_paths_and_globs() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    fs::create_dir(root.join("data")).unwrap();
    fs::write(root.join("data/first.txt"), b"first").unwrap();
    fs::write(root.join("data/second.txt"), b"second").unwrap();
    ok(root, &["create", "a.tar.gz", "data"]);
    fs::remove_dir_all(root.join("data")).unwrap();

    let result = ok(
        root,
        &[
            "test",
            "a.tar.gz",
            "data/first.txt",
            "--glob",
            "**/first.txt",
            "--progress",
            "plain",
        ],
    );
    assert!(result.stdout.is_empty());
    assert!(String::from_utf8_lossy(&result.stderr).contains("Tested a.tar.gz (1 entry)"));
    assert!(!root.join("data").exists());
    assert!(!run(root, &["test", "a.tar.gz", "missing"]).status.success());
}

#[test]
fn tar_bundles_suggest_both_xc_and_xct() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    for (flag, xc, xct) in [
        ("-xf", "xc extract a.tgz", "xct -xf a.tgz"),
        ("-zxf", "xc extract a.tgz", "xct -zxf a.tgz"),
        ("-czf", "xc create a.tgz PATH...", "xct -czf a.tgz PATH..."),
        ("xvf", "xc extract a.tgz", "xct xvf a.tgz"),
        ("cvf", "xc create a.tgz PATH...", "xct cvf a.tgz PATH..."),
        ("tf", "xc list a.tgz", "xct tf a.tgz"),
    ] {
        let out = run(root, &[flag, "a.tgz"]);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(2));
        assert!(stderr.contains(xc) && stderr.contains(xct), "{stderr}");
        assert!(out.stdout.is_empty());
    }
    assert!(!root.join("a.tgz").exists());
    for not_a_bundle in ["unzip", "untar", "--xzf"] {
        let out = run(root, &[not_a_bundle, "a.tgz"]);
        assert!(!out.status.success());
        assert!(!String::from_utf8_lossy(&out.stderr).contains("tar-style"));
    }
}
