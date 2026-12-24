//! `xs diff A B` (UX-U19).

mod support;

use std::fs;
use std::os::unix::fs::{symlink, PermissionsExt};
use std::path::PathBuf;
use std::process::{Command, Output};

struct Lab(tempfile::TempDir);

impl Lab {
    /// Two folders that are the same.
    fn new() -> Self {
        let lab = Lab(tempfile::tempdir().unwrap());
        fs::create_dir_all(lab.path("a/sub")).unwrap();
        for name in ["same", "size", "bytes", "time", "mode", "sub/deep"] {
            fs::write(lab.path("a").join(name), format!("this is {name}")).unwrap();
        }
        symlink("same", lab.path("a/link")).unwrap();
        let copy = Command::new("cp").args(["-Rp"]).arg(lab.path("a")).arg(lab.path("b")).status().unwrap();
        assert!(copy.success());
        lab
    }

    fn path(&self, name: &str) -> PathBuf {
        self.0.path().join(name)
    }

    /// Change `b/name` without changing its time.
    fn rewrite(&self, name: &str, text: &str) {
        let path = self.path("b").join(name);
        let time = fs::metadata(&path).unwrap().modified().unwrap();
        fs::write(&path, text).unwrap();
        fs::File::options().write(true).open(&path).unwrap().set_modified(time).unwrap();
    }

    fn diff(&self, args: &[&str]) -> Output {
        Command::new(support::xs_rs()).current_dir(self.0.path()).env("XSYNC_CONFIG", "").arg("diff").args(args).output().unwrap()
    }
}

fn text(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

#[test]
fn folders_that_are_the_same_have_no_differences() {
    let lab = Lab::new();
    for sides in [["a", "b"], ["a/", "b"], ["a", "b/"]] {
        let output = lab.diff(&sides);
        assert!(output.status.success() && text(&output) == "No differences.\n", "{output:?}");
    }
    assert!(lab.diff(&["-c", "a", "b"]).status.success());
    let json = lab.diff(&["--json", "a", "b"]);
    assert!(json.status.success() && text(&json).starts_with("{\"same\":true,\"complete\":true,"), "{json:?}");
}

#[test]
fn each_difference_is_named_in_words() {
    let lab = Lab::new();
    fs::write(lab.path("a/new"), "x").unwrap();
    fs::create_dir(lab.path("b/gone")).unwrap();
    fs::write(lab.path("b/gone/file"), "x").unwrap();
    lab.rewrite("size", "longer than it was before");
    lab.rewrite("bytes", "THIS IS BYTES");
    fs::File::options().write(true).open(lab.path("b/time")).unwrap().set_modified(std::time::UNIX_EPOCH).unwrap();
    fs::set_permissions(lab.path("b/mode"), fs::Permissions::from_mode(0o600)).unwrap();
    fs::remove_file(lab.path("b/link")).unwrap();
    symlink("size", lab.path("b/link")).unwrap();
    fs::remove_dir_all(lab.path("b/sub")).unwrap();
    fs::write(lab.path("b/sub"), "a file").unwrap();
    let before = Command::new("ls").arg("-lR").arg(lab.0.path()).output().unwrap().stdout;

    let output = lab.diff(&["a", "b"]);
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    let said = text(&output);
    let section = |title: &str| -> Vec<String> {
        said.lines()
            .skip_while(|line| !line.starts_with(title))
            .skip(1)
            .take_while(|line| line.starts_with("  "))
            .map(|line| line.trim().to_string())
            .collect()
    };
    assert_eq!(section("content differs (2)"), ["link", "size"], "{said}");
    assert_eq!(section("of another kind"), ["sub"], "{said}");
    assert_eq!(section("same size, another time"), ["time"], "{said}");
    assert!(section("only in B (2)").contains(&"gone/file".to_string()), "{said}");
    assert!(section("only in A").contains(&"new".to_string()), "{said}");
    assert!(section("metadata differs").contains(&"mode  (permissions)".to_string()), "{said}");
    // The same size and time: only `-c` sees it, and it knows that `time` holds the same.
    assert!(!said.contains("  bytes"));
    let checked = text(&lab.diff(&["-c", "a", "b"]));
    assert!(
        checked.contains("content differs (3)\n  bytes\n  link\n  size\n") && checked.contains("  time  (time)"),
        "{checked}"
    );
    let json = text(&lab.diff(&["--json", "a", "b"]));
    assert!(
        json.contains("\"content_differs\":[\"link\",\"size\"]")
            && json.contains("{\"path\":\"mode\",\"differs\":[\"permissions\"]}"),
        "{json}"
    );
    let after = Command::new("ls").arg("-lR").arg(lab.0.path()).output().unwrap().stdout;
    assert!(before == after, "a comparison changed something");
}

#[test]
fn long_lists_are_cut_unless_asked_for() {
    let lab = Lab::new();
    for n in 0..30 {
        fs::write(lab.path(&format!("a/new{n:02}")), "x").unwrap();
    }
    let short = text(&lab.diff(&["a", "b"]));
    assert!(short.contains("only in A (30)") && short.contains("  and 10 more") && !short.contains("new29"), "{short}");
    assert!(text(&lab.diff(&["-v", "a", "b"])).contains("  new29\n"));
}

#[test]
fn it_works_over_ssh_and_between_two_files() {
    let lab = Lab::new();
    lab.rewrite("size", "longer than it was before");
    let ssh = format!("--rsh={}", support::fakessh().display());
    let program = format!("--rsync-path={}", support::xs_rs().display());
    let there = |name: &str| format!("host:{}", lab.path(name).display());
    for sides in [["a".to_string(), there("b")], [there("a"), "b".to_string()]] {
        let output = lab.diff(&[&ssh, &program, &sides[0], &sides[1]]);
        assert!(output.status.code() == Some(1) && text(&output) == "content differs (1)\n  size\n", "{output:?}");
    }
    let output = lab.diff(&[&ssh, &program, "a", &there("missing")]);
    assert!(output.status.code() == Some(2) && String::from_utf8_lossy(&output.stderr).contains("is not there"), "{output:?}");
    assert!(lab.diff(&["a/same", "b/same"]).status.success());
    let output = lab.diff(&["a/size", "b/size"]);
    assert!(output.status.code() == Some(1) && text(&output).contains("content differs (1)"), "{output:?}");
}

#[test]
fn trouble_is_not_a_difference() {
    let lab = Lab::new();
    for args in [
        &["a", "missing"][..],
        &["missing", "a"],
        &["a", "b/same"],
        &["a"],
        &["-u", "a", "b"],
        &["--then=true", "a", "b"],
        &["--no-such", "a", "b"],
    ] {
        let output = lab.diff(args);
        assert!(output.status.code() == Some(2) && !output.stderr.is_empty(), "{args:?}: {output:?}");
    }
    fs::set_permissions(lab.path("a/sub"), fs::Permissions::from_mode(0o000)).unwrap();
    let output = lab.diff(&["a", "b"]);
    fs::set_permissions(lab.path("a/sub"), fs::Permissions::from_mode(0o755)).unwrap();
    assert!(output.status.code() == Some(23) && !text(&output).contains("No differences"), "{output:?}");
}
