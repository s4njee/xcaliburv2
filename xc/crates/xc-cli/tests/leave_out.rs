//! What `xc create` leaves out, and that it says so (backlog SEL-2).
use std::collections::BTreeSet;
use std::fs;
use std::path::Path;
use std::process::{Command, Output};

fn xc(root: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_xc"))
        .current_dir(root)
        .env("XDG_CACHE_HOME", root.join("cache"))
        .arg("--no-config")
        .args(args)
        .output()
        .unwrap()
}

fn write(root: &Path, files: &[(&str, &str)]) {
    for (name, text) in files {
        let path = root.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }
}

/// Create an archive and give the files in it, and what xc said.
fn create(root: &Path, args: &[&str]) -> (BTreeSet<String>, String) {
    let args = [&["create", "out.tar", "--overwrite"], args].concat();
    let output = xc(root, &args);
    assert!(output.status.success(), "{args:?}: {output:?}");
    let listed = xc(root, &["list", "out.tar"]);
    let names = String::from_utf8(listed.stdout)
        .unwrap()
        .lines()
        .filter(|name| !name.ends_with('/'))
        .map(str::to_owned)
        .collect();
    (names, String::from_utf8(output.stderr).unwrap())
}

fn names<const N: usize>(names: [&str; N]) -> BTreeSet<String> {
    names.map(str::to_owned).into()
}

#[test]
fn names_and_globs_are_left_out_and_counted() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    write(
        root,
        &[
            ("p/a.txt", ""),
            ("p/a.tmp", ""),
            ("p/target/x", ""),
            ("p/sub/target/y", ""),
            ("p/sub/b.txt", ""),
            ("list", "*.tmp\n\n/p/target\n"),
        ],
    );
    let (found, said) = create(root, &["p"]);
    assert_eq!(found.len(), 5);
    assert!(!said.contains("left out"), "{said}");

    let (found, said) = create(root, &["p", "--exclude", "target"]);
    assert_eq!(found, names(["p/a.txt", "p/a.tmp", "p/sub/b.txt"]));
    assert!(
        said.contains("left out 2 files and folders, by --exclude"),
        "{said}"
    );
    let (found, _) = create(root, &["p", "--exclude-from", "list"]);
    assert_eq!(found, names(["p/a.txt", "p/sub/target/y", "p/sub/b.txt"]));

    let quiet = create(root, &["p", "--exclude", "target", "--quiet"]).1;
    assert_eq!(quiet, "");
    let args = ["create", "none.tar", "p", "--exclude", "p"];
    let nothing = xc(root, &args);
    assert_eq!(nothing.status.code(), Some(2), "{nothing:?}");
    assert!(!root.join("none.tar").exists());
}

#[test]
fn version_control_files_are_left_out() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    write(
        root,
        &[
            ("p/.git/HEAD", ""),
            ("p/.gitignore", "a.txt\n"),
            ("p/sub/.svn/entries", ""),
            ("p/a.txt", ""),
        ],
    );
    let (found, said) = create(root, &["p", "--exclude-vcs"]);
    assert_eq!(found, names(["p/a.txt"]));
    assert!(said.contains("left out 3 files and folders, by --exclude-vcs"));
    // The ignore file alone changes nothing.
    assert_eq!(create(root, &["p"]).0.len(), 4);
}

#[test]
fn gitignore_files_leave_out_what_git_would() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    write(
        root,
        &[
            // Outside the repository, so it does not count.
            (".gitignore", "main.rs\n"),
            (
                "r/.gitignore",
                "# built\n/target/\n*.log\n!keep.log\nbuild/\n",
            ),
            ("r/target/x", ""),
            ("r/src/main.rs", ""),
            ("r/src/target/y", ""),
            ("r/src/a.log", ""),
            ("r/src/keep.log", ""),
            // A folder pattern does not match a file.
            ("r/src/build", ""),
            ("r/sub/.gitignore", "/only-here\n!b.log\n"),
            ("r/sub/only-here", ""),
            ("r/sub/b.log", ""),
            ("r/sub/deep/only-here", ""),
            ("r/other/only-here", ""),
        ],
    );
    let git = |args: &[&str]| {
        let output = Command::new("git")
            .current_dir(root.join("r"))
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        String::from_utf8(output.stdout).unwrap()
    };
    git(&["init", "-q"]);
    let wanted: BTreeSet<_> = git(&["ls-files", "--others", "--exclude-standard"])
        .lines()
        .map(|name| format!("r/{name}"))
        .collect();
    assert!(wanted.contains("r/src/keep.log") && !wanted.contains("r/target/x"));

    let (found, said) = create(root, &["r", "--gitignore", "--exclude-vcs"]);
    let wanted_files: BTreeSet<_> = wanted
        .iter()
        .filter(|name| !name.ends_with(".gitignore"))
        .cloned()
        .collect();
    assert_eq!(found, wanted_files);
    assert!(said.contains("3 by .gitignore"), "{said}");

    // The rules above the input count too, wherever xc runs.
    let sub = |found: BTreeSet<String>| -> BTreeSet<String> {
        found
            .into_iter()
            .filter(|name| name.contains("src/"))
            .collect()
    };
    let expected = sub(wanted.clone());
    let (found, _) = create(root, &["r/src", "--gitignore"]);
    assert_eq!(found, expected);
    let (found, _) = create(root, &["-C", "r/src", ".", "--gitignore"]);
    assert_eq!(found.len(), expected.len(), "{found:?}");
    // A file that is named goes in.
    let (found, _) = create(root, &["r/src/a.log", "--gitignore"]);
    assert_eq!(found, names(["r/src/a.log"]));
}

#[test]
fn an_ignore_file_that_cannot_be_read_stops_the_archive() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    write(root, &[("p/.xcignore", "x"), ("p/a.txt", "")]);
    let file = root.join("p/.xcignore");
    fs::set_permissions(&file, fs::Permissions::from_mode(0o000)).unwrap();
    if fs::read(&file).is_ok() {
        return; // root reads everything
    }
    let output = xc(root, &["create", "out.tar", "p"]);
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    assert!(String::from_utf8_lossy(&output.stderr).contains("cannot read p/.xcignore"));
    assert!(!root.join("out.tar").exists());

    // A folder that cannot be entered is still only a warning.
    fs::set_permissions(&file, fs::Permissions::from_mode(0o644)).unwrap();
    write(root, &[("p/shut/b.txt", "")]);
    let shut = root.join("p/shut");
    fs::set_permissions(&shut, fs::Permissions::from_mode(0o000)).unwrap();
    let output = xc(root, &["create", "out.tar", "p"]);
    fs::set_permissions(&shut, fs::Permissions::from_mode(0o755)).unwrap();
    assert!(root.join("out.tar").exists(), "{output:?}");
    assert!(String::from_utf8_lossy(&output.stderr).contains("unreadable"));
}

#[test]
fn an_xcignore_file_counts_without_an_option() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    write(
        root,
        &[
            ("p/.xcignore", "cache\n!*.log\n"),
            ("p/.gitignore", "*.log\n*.tmp\n"),
            ("p/cache/x", ""),
            ("p/a.log", ""),
            ("p/a.tmp", ""),
        ],
    );
    let (found, said) = create(root, &["p"]);
    let own = ["p/.xcignore", "p/.gitignore", "p/a.log", "p/a.tmp"];
    assert_eq!(found, names(own));
    assert!(said.contains("left out 1 file or folder, by .xcignore"));

    let (found, _) = create(root, &["p", "--gitignore"]);
    assert_eq!(found, names(["p/.xcignore", "p/.gitignore", "p/a.log"]));

    assert_eq!(create(root, &["p", "--no-xcignore"]).0.len(), 5);
}
