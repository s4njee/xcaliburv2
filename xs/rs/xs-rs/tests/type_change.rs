//! An entry whose type changed: as `make_way` in the C++ fs.cpp, a directory in the way
//! of a file, symlink or special is replaced only when empty. A non-empty one is kept,
//! reported, and the transfer ends with code 23. Tests that need the C++ binary return
//! early when XS_BIN is unset.

use std::fs;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::{SystemTime, UNIX_EPOCH};

mod support;

fn xs_bin() -> Option<PathBuf> {
    std::env::var_os("XS_BIN").map(PathBuf::from)
}

fn xs_rs() -> &'static Path {
    support::xs_rs()
}

fn fakessh() -> PathBuf {
    support::fakessh().to_path_buf()
}

fn temp_root(tag: &str) -> PathBuf {
    let mut path = std::env::temp_dir();
    let unique =
        format!("xs-rs-type-{tag}-{}-{}", std::process::id(), SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos());
    path.push(unique);
    fs::create_dir_all(&path).unwrap();
    path
}

/// A source with a file, a symlink and a fifo, each where the destination has a
/// non-empty directory, and a file where it has an empty one.
fn setup(root: &Path) -> (PathBuf, PathBuf) {
    let source = root.join("source");
    let dest = root.join("dest");
    let _ = fs::remove_dir_all(&source);
    let _ = fs::remove_dir_all(&dest);
    fs::create_dir_all(&source).unwrap();
    fs::write(source.join("file"), b"a").unwrap();
    symlink("file", source.join("link")).unwrap();
    assert!(Command::new("mkfifo").arg(source.join("fifo")).status().unwrap().success());
    fs::write(source.join("empty"), b"e").unwrap();
    for name in ["file", "link", "fifo"] {
        fs::create_dir_all(dest.join(name).join("sub")).unwrap();
        fs::write(dest.join(name).join("sub/kept"), b"precious").unwrap();
    }
    fs::create_dir_all(dest.join("empty")).unwrap();
    (source, dest)
}

fn run(program: &Path, server: Option<(&Path, bool)>, source: &Path, dest: &Path, extra: &[&str]) -> Output {
    let mut command = Command::new(program);
    command.arg("-a").args(extra).env("XSYNC_CONFIG", "");
    match server {
        None => command.arg(format!("{}/", source.display())).arg(format!("{}/", dest.display())),
        Some((server, pull)) => {
            command.arg("-e").arg(fakessh()).arg(format!("--rsync-path={}", server.display()));
            if pull {
                command.arg(format!("fake:{}/", source.display())).arg(format!("{}/", dest.display()))
            } else {
                command.arg(format!("{}/", source.display())).arg(format!("fake:{}/", dest.display()))
            }
        }
    };
    command.output().expect("start the transfer")
}

fn text(output: &[u8]) -> String {
    String::from_utf8_lossy(output).into_owned()
}

fn assert_kept(output: &Output, dest: &Path, label: &str) {
    assert_eq!(output.status.code(), Some(23), "{label}: {}", text(&output.stderr));
    let stderr = text(&output.stderr);
    for what in ["regular file: file", "symlink: link", "special file: fifo"] {
        assert!(stderr.contains(&format!("could not make way for new {what}")), "{label}: {stderr}");
    }
    for name in ["file", "link", "fifo"] {
        assert_eq!(fs::read(dest.join(name).join("sub/kept")).unwrap(), b"precious", "{label}: {name}");
    }
    // The empty directory was replaced, and the rest of the transfer went ahead.
    assert_eq!(fs::read(dest.join("empty")).unwrap(), b"e", "{label}");
}

fn assert_kept_in_dry_run(output: &Output) {
    assert_eq!(output.status.code(), Some(23), "{}", text(&output.stderr));
    assert!(text(&output.stderr).contains("could not make way for new regular file: file"), "{}", text(&output.stderr));
    assert!(text(&output.stdout).contains("would transfer 1 files (1B), delete 0"), "{}", text(&output.stdout));
}

#[test]
fn a_non_empty_directory_is_not_replaced_by_another_type() {
    let root = temp_root("local");
    let (source, dest) = setup(&root);
    let output = run(xs_rs(), None, &source, &dest, &["-i"]);
    assert_kept(&output, &dest, "local");
    let stdout = text(&output.stdout);
    assert!(stdout.contains(">f+++++++++ empty"), "{stdout:?}");
    assert!(stdout.contains("cannot delete non-empty directory: file\n"), "{stdout:?}");
    let itemized = |name: &str| {
        stdout.lines().any(|line| line.starts_with(['>', 'c']) && !line.starts_with("cannot") && line.contains(name))
    };
    assert!(!itemized(" file") && !itemized("link ->"), "skipped entries are not itemized: {stdout:?}");

    // A dry run finds the same in the way, as rsync's does, and deletes nothing.
    let (source, dest) = setup(&root);
    let output = run(xs_rs(), None, &source, &dest, &["-n"]);
    assert_kept_in_dry_run(&output);
    assert!(dest.join("empty").is_dir());
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn a_remote_receiver_keeps_a_non_empty_directory_too() {
    let root = temp_root("remote");
    let peer = std::env::var("XS_TEST_XSH_PEER").ok();
    for pull in [false, true] {
        let (source, dest) = setup(&root);
        let output = run(xs_rs(), Some((xs_rs(), pull)), &source, &dest, &[]);
        let direction = if pull { "pull" } else { "push" };
        assert_kept(&output, &dest, &format!("ssh {direction}"));
        if let Some(peer) = &peer {
            let (source, dest) = setup(&root);
            let mut command = Command::new(xs_rs());
            command.arg("-a").env("XSYNC_CONFIG", "").env("XSYNC_FALLBACK", "0");
            support::xsh_paths(&mut command, peer, &source, &dest, pull);
            let output = command.output().expect("start the xsh transfer");
            assert_kept(&output, &dest, &format!("xsh {direction}"));
        }
    }
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn directory_replacement_matches_the_cpp_engine() {
    let Some(cpp) = xs_bin() else { return };
    let root = temp_root("cpp");
    let listing = |dest: &Path| {
        let output = Command::new("find").arg(dest).arg("-printf").arg("%P %y\n").output().unwrap();
        let mut lines: Vec<String> = text(&output.stdout).lines().map(str::to_owned).collect();
        lines.sort();
        lines
    };
    let itemized = |output: &Output| {
        let mut lines: Vec<String> =
            text(&output.stdout).lines().filter(|line| line.len() > 12 && line.as_bytes()[11] == b' ').map(str::to_owned).collect();
        lines.sort();
        lines
    };
    for extra in [&["-i"][..], &["-n", "-i"]] {
        let (source, dest) = setup(&root);
        let expected = run(&cpp, None, &source, &dest, extra);
        let expected_tree = listing(&dest);
        let (source, dest) = setup(&root);
        let actual = run(xs_rs(), None, &source, &dest, extra);
        assert_eq!(actual.status.code(), expected.status.code(), "{extra:?}: {}", text(&actual.stderr));
        assert_eq!(listing(&dest), expected_tree, "{extra:?}");
        assert_eq!(itemized(&actual), itemized(&expected), "{extra:?}");
    }
    // A C++ client pushing to an xs-rs server, and xs-rs pulling from a C++ one.
    let (source, dest) = setup(&root);
    assert_kept(&run(&cpp, Some((xs_rs(), false)), &source, &dest, &[]), &dest, "cpp push");
    let (source, dest) = setup(&root);
    assert_kept(&run(xs_rs(), Some((&cpp, true)), &source, &dest, &[]), &dest, "cpp pull");
    let _ = fs::remove_dir_all(&root);
}
