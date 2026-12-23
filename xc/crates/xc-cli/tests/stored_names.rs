//! The names `xc create` stores its inputs under (SEL-3).

use std::fs;
use std::path::Path;
use std::process::{Command, Output};

const XC: &str = env!("CARGO_BIN_EXE_xc");

fn xc(cwd: &Path, args: &[&str]) -> Output {
    Command::new(XC)
        .current_dir(cwd)
        .env("LC_ALL", "C")
        .env("XDG_CACHE_HOME", cwd.join(".cache"))
        .args(args)
        .output()
        .unwrap()
}

/// Create `out.tar` in `cwd` with `args`, and return its member names in sorted order.
fn stored(cwd: &Path, args: &[&str]) -> Vec<String> {
    let mut create = vec!["create", "--overwrite", "out.tar"];
    create.extend(args);
    let output = xc(cwd, &create);
    assert!(output.status.success(), "{args:?}: {output:?}");
    let listed = xc(cwd, &["list", "out.tar"]);
    assert!(listed.status.success(), "{listed:?}");
    let mut names: Vec<_> = String::from_utf8(listed.stdout)
        .unwrap()
        .lines()
        .map(|name| name.trim_end_matches('/').to_owned())
        .collect();
    names.sort();
    names
}

fn refused(cwd: &Path, args: &[&str], message: &str) {
    let mut create = vec!["create", "refused.tar"];
    create.extend(args);
    let output = xc(cwd, &create);
    assert_eq!(output.status.code(), Some(2), "{args:?}: {output:?}");
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(stderr.contains(message), "{args:?}: {stderr}");
    assert!(!cwd.join("refused.tar").exists());
}

/// `srv/data/p/a.txt`, `srv/other/p/b.txt` and an empty `work` directory to run in.
fn tree() -> tempfile::TempDir {
    let temp = tempfile::tempdir().unwrap();
    for (dir, file) in [("srv/data/p", "a.txt"), ("srv/other/p", "b.txt")] {
        fs::create_dir_all(temp.path().join(dir)).unwrap();
        fs::write(temp.path().join(dir).join(file), file).unwrap();
    }
    fs::create_dir(temp.path().join("work")).unwrap();
    temp
}

#[test]
fn absolute_inputs_are_named_by_their_last_component() {
    let temp = tree();
    let work = temp.path().join("work");
    let data = temp.path().join("srv/data/p");
    let data = data.to_str().unwrap();
    assert_eq!(stored(&work, &[data]), ["p", "p/a.txt"]);
    assert_eq!(stored(&work, &[&format!("{data}/")]), ["p", "p/a.txt"]);
    assert_eq!(stored(&work, &[&format!("{data}/a.txt")]), ["a.txt"]);
    let dotted = temp.path().join("srv/other/../data/p");
    assert_eq!(stored(&work, &[dotted.to_str().unwrap()]), ["p", "p/a.txt"]);
    let whole = data.trim_start_matches('/');
    assert_eq!(
        stored(&work, &["--absolute-names", data]),
        [whole.to_owned(), format!("{whole}/a.txt")]
    );
    assert_eq!(
        stored(&work, &["--absolute-names", "--prefix", "v1", data]),
        [format!("v1/{whole}"), format!("v1/{whole}/a.txt")]
    );
}

#[test]
fn relative_inputs_keep_their_path_and_cannot_climb() {
    let temp = tree();
    assert_eq!(
        stored(temp.path(), &["srv/data/p"]),
        ["srv/data/p", "srv/data/p/a.txt"]
    );
    let work = temp.path().join("work");
    refused(&work, &["../srv/data/p"], "--as SRC=DST");
    assert_eq!(
        stored(&work, &["--as", "../srv/data/p=p"]),
        ["p", "p/a.txt"]
    );
}

#[test]
fn directory_resolves_inputs_but_not_the_archive() {
    let temp = tree();
    let work = temp.path().join("work");
    assert_eq!(stored(&work, &["-C", "../srv/data", "p"]), ["p", "p/a.txt"]);
    assert!(work.join("out.tar").exists());
    assert_eq!(stored(&work, &["-C", "../srv/data/p", "a.txt"]), ["a.txt"]);
    assert_eq!(
        stored(&work, &["-C", "../srv/data", "--prefix", "v1", "p"]),
        ["v1/p", "v1/p/a.txt"]
    );
    // An absolute input ignores -C, as a path does after cd.
    let other = temp.path().join("srv/other/p");
    assert_eq!(
        stored(&work, &["-C", "../srv/data", other.to_str().unwrap()]),
        ["p", "p/b.txt"]
    );
}

#[test]
fn as_renames_an_input_whether_or_not_it_is_also_listed() {
    let temp = tree();
    let root = temp.path();
    let renamed = ["app-1.2", "app-1.2/a.txt"];
    assert_eq!(stored(root, &["--as", "srv/data/p=app-1.2"]), renamed);
    assert_eq!(
        stored(root, &["srv/data/p", "--as", "srv/data/p/=app-1.2/"]),
        renamed
    );
    assert_eq!(
        stored(
            root,
            &[
                "-C",
                "srv",
                "--prefix",
                "v1",
                "--as",
                "data/p/a.txt=docs/b",
                "--as",
                "other/p=p"
            ]
        ),
        ["v1/docs/b", "v1/p", "v1/p/b.txt"]
    );
    // The last = separates the names, so a source can hold one.
    fs::write(root.join("k=v"), "x").unwrap();
    assert_eq!(stored(root, &["--as", "k=v=plain"]), ["plain"]);
    // A directory's contents at the top of the archive.
    let top = stored(root, &["--as", "srv/data/p=."]);
    assert!(top.iter().any(|name| name.ends_with("a.txt")), "{top:?}");
    assert!(top.iter().all(|name| !name.contains("srv")), "{top:?}");

    refused(root, &["--as", "srv/data/p"], "use SRC=DST");
    refused(
        root,
        &["--as", "srv/data/p=../up"],
        "relative path without ..",
    );
    refused(
        root,
        &["--as", "srv/data/p=/abs"],
        "relative path without ..",
    );
    refused(root, &["--as", "srv/data/p/a.txt=docs/"], "not one");
}

#[test]
fn inputs_that_would_share_a_name_are_refused() {
    let temp = tree();
    let work = temp.path().join("work");
    let data = temp.path().join("srv/data/p");
    let other = temp.path().join("srv/other/p");
    let (data, other) = (data.to_str().unwrap(), other.to_str().unwrap());
    refused(&work, &[data, other], "would both be stored as p");
    assert_eq!(
        stored(&work, &[data, "--as", &format!("{other}=q")]),
        ["p", "p/a.txt", "q", "q/b.txt"]
    );
    // One input's file inside another's tree.
    refused(
        &work,
        &[data, "--as", &format!("{other}/b.txt=p/a.txt")],
        "would both be stored as p/a.txt",
    );
    // The same input twice is what it was before: no conflict.
    let twice = xc(
        temp.path(),
        &["create", "twice.tar", "srv/data/p", "./srv/data/p"],
    );
    assert!(twice.status.success(), "{twice:?}");
}

#[test]
fn git_reads_the_repository_in_the_directory() {
    let temp = tree();
    let git = |args: &[&str]| {
        Command::new("git")
            .current_dir(temp.path().join("srv/data"))
            .args(args)
            .status()
    };
    if git(&["init", "-q"]).is_err() {
        return;
    }
    assert!(git(&["add", "p/a.txt"]).unwrap().success());
    fs::write(temp.path().join("srv/data/p/untracked"), "x").unwrap();
    let work = temp.path().join("work");
    assert_eq!(
        stored(&work, &["--git", "-C", "../srv/data", "--prefix", "v1"]),
        ["v1/p/a.txt"]
    );
}
