//! `-n`/`--dry-run`: the receiver reports what it would do and writes nothing, and the
//! client ends with the C++ summary line. Tests that need the C++ binary return early
//! when XS_BIN is unset.

use std::fs;
use std::os::unix::fs::{symlink, MetadataExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
mod support;
use std::time::{SystemTime, UNIX_EPOCH};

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
        format!("xs-dry-{tag}-{}-{}", std::process::id(), SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos());
    path.push(unique);
    fs::create_dir_all(&path).unwrap();
    path
}

/// Two files (13 bytes), a directory and a symlink.
fn make_tree(root: &Path) {
    fs::create_dir_all(root.join("sub")).unwrap();
    fs::write(root.join("a"), b"first\n").unwrap();
    fs::write(root.join("sub/nested"), b"nested\n").unwrap();
    symlink("a", root.join("link")).unwrap();
}

/// Every entry under `root` with its type, size, mode, mtime and inode: equal
/// snapshots mean nothing was written.
fn snapshot(root: &Path) -> Vec<String> {
    fn walk(dir: &Path, rel: &str, out: &mut Vec<String>) {
        let Ok(entries) = fs::read_dir(dir) else { return };
        for entry in entries.flatten() {
            let name = format!("{rel}{}", entry.file_name().to_string_lossy());
            let m = fs::symlink_metadata(entry.path()).unwrap();
            out.push(format!("{name} {:o} {} {} {}.{} {}", m.mode(), m.size(), m.nlink(), m.mtime(), m.mtime_nsec(), m.ino()));
            if m.is_dir() {
                walk(&entry.path(), &format!("{name}/"), out);
            }
        }
    }
    let mut out = Vec::new();
    if let Ok(m) = fs::symlink_metadata(root) {
        out.push(format!(". {:o} {}.{}", m.mode(), m.mtime(), m.mtime_nsec()));
    }
    walk(root, "", &mut out);
    out.sort();
    out
}

/// Set the mtime of `path` (a file or directory) to `secs` after the epoch.
fn set_mtime(path: &Path, secs: u64) {
    let file = fs::File::open(path).unwrap();
    file.set_modified(UNIX_EPOCH + std::time::Duration::from_secs(secs)).unwrap();
}

fn local(program: &Path, source: &Path, dest: &Path, extra: &[&str]) -> Output {
    Command::new(program)
        .arg("-a")
        .args(extra)
        .arg(format!("{}/", source.display()))
        .arg(format!("{}/", dest.display()))
        .env("XSYNC_CONFIG", "")
        .output()
        .expect("start the transfer")
}

fn remote(program: &Path, server: &Path, source: &Path, dest: &Path, pull: bool, extra: &[&str]) -> Output {
    let mut command = Command::new(program);
    command
        .arg("-a")
        .args(extra)
        .arg("-e")
        .arg(fakessh())
        .arg(format!("--rsync-path={}", server.display()))
        .env("XSYNC_CONFIG", "");
    if pull {
        command.arg(format!("fake:{}/", source.display())).arg(format!("{}/", dest.display()));
    } else {
        command.arg(format!("{}/", source.display())).arg(format!("fake:{}/", dest.display()));
    }
    command.output().expect("start the transfer")
}

fn text(output: &[u8]) -> String {
    String::from_utf8_lossy(output).into_owned()
}

/// The summary line a dry run ends with, or None.
fn summary(output: &Output) -> Option<String> {
    text(&output.stdout).lines().find(|line| line.starts_with("would transfer")).map(str::to_owned)
}

/// stdout without the C++ statistics footer, sorted: the itemized lines and the summary.
fn report(output: &Output) -> Vec<String> {
    let mut lines: Vec<String> = text(&output.stdout)
        .lines()
        .filter(|line| !line.is_empty() && !line.starts_with("sent ") && !line.starts_with("total size"))
        .map(str::to_owned)
        .collect();
    lines.sort();
    lines
}

#[test]
fn a_local_dry_run_writes_nothing_and_prints_the_summary() {
    let root = temp_root("local");
    let source = root.join("source");
    let dest = root.join("dest");
    make_tree(&source);

    // A missing destination is not even created.
    let fresh = local(xs_rs(), &source, &dest, &["-n", "-i"]);
    assert!(fresh.status.success(), "{}", text(&fresh.stderr));
    assert!(!dest.exists());
    let stdout = text(&fresh.stdout);
    for line in ["cd+++++++++ ./", ">f+++++++++ a", "cL+++++++++ link -> a", "cd+++++++++ sub/", ">f+++++++++ sub/nested"] {
        assert!(stdout.contains(line), "{line:?} in {stdout:?}");
    }
    assert_eq!(summary(&fresh).as_deref(), Some("would transfer 2 files (13B), delete 0"));

    // An up-to-date destination: one changed file, one retimed, one new.
    assert!(local(xs_rs(), &source, &dest, &[]).status.success());
    fs::write(source.join("a"), b"changed, longer\n").unwrap();
    fs::write(source.join("new"), b"0123456789").unwrap();
    let file = fs::File::options().write(true).open(source.join("sub/nested")).unwrap();
    file.set_modified(SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000)).unwrap();
    let before = snapshot(&dest);
    let update = local(xs_rs(), &source, &dest, &["--dry-run", "-i"]);
    assert!(update.status.success(), "{}", text(&update.stderr));
    assert_eq!(snapshot(&dest), before);
    let stdout = text(&update.stdout);
    assert!(stdout.contains(">f.s"), "{stdout:?}");
    assert!(stdout.contains(">f+++++++++ new"), "{stdout:?}");
    assert!(stdout.contains(">f..t...... sub/nested"), "{stdout:?}");
    assert_eq!(summary(&update).as_deref(), Some("would transfer 3 files (33B), delete 0"));

    // -q leaves nothing on stdout, and the destination is still untouched.
    let quiet = local(xs_rs(), &source, &dest, &["-n", "-q"]);
    assert!(quiet.status.success(), "{}", text(&quiet.stderr));
    assert!(quiet.stdout.is_empty(), "{:?}", text(&quiet.stdout));
    assert_eq!(snapshot(&dest), before);

    // The real run then does what the dry run said.
    assert!(local(xs_rs(), &source, &dest, &[]).status.success());
    assert_eq!(fs::read(dest.join("new")).unwrap(), b"0123456789");
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn a_dry_run_counts_what_is_cleared_for_another_type_and_removes_none_of_it() {
    let root = temp_root("types");
    let source = root.join("source");
    let dest = root.join("dest");
    fs::create_dir_all(source.join("now_dir")).unwrap();
    fs::write(source.join("now_dir/inside"), b"x").unwrap();
    fs::write(source.join("now_file"), b"y").unwrap();
    symlink("now_file", source.join("now_link")).unwrap();
    fs::create_dir_all(dest.join("now_file")).unwrap(); // an empty directory: not a deletion
    fs::write(dest.join("now_dir"), b"a file where a directory goes").unwrap(); // one deletion
    fs::write(dest.join("now_link"), b"overwritten, not deleted").unwrap();
    let before = snapshot(&dest);
    let output = local(xs_rs(), &source, &dest, &["-n"]);
    assert!(output.status.success(), "{}", text(&output.stderr));
    assert_eq!(snapshot(&dest), before);
    assert_eq!(summary(&output).as_deref(), Some("would transfer 2 files (2B), delete 1"));
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn a_dry_run_with_hard_links_links_nothing() {
    let root = temp_root("hlink");
    let source = root.join("source");
    let dest = root.join("dest");
    fs::create_dir_all(&source).unwrap();
    fs::write(source.join("h1"), b"ab").unwrap();
    fs::hard_link(source.join("h1"), source.join("h2")).unwrap();
    let output = local(xs_rs(), &source, &dest, &["-n", "-H", "-i"]);
    assert!(output.status.success(), "{}", text(&output.stderr));
    assert!(!dest.exists());
    let stdout = text(&output.stdout);
    // As in C++: with nothing linked yet, each member is counted as sent.
    assert!(stdout.contains(">f+++++++++ h2"), "{stdout:?}");
    assert!(stdout.contains("hf+++++++++ h1 => h2"), "{stdout:?}");
    assert_eq!(summary(&output).as_deref(), Some("would transfer 2 files (4B), delete 0"));

    // A new member of an existing group would be linked, not sent.
    assert!(local(xs_rs(), &source, &dest, &["-H"]).status.success());
    fs::hard_link(source.join("h1"), source.join("h3")).unwrap();
    let before = snapshot(&dest);
    let output = local(xs_rs(), &source, &dest, &["-n", "-H", "-i"]);
    assert!(output.status.success(), "{}", text(&output.stderr));
    assert_eq!(snapshot(&dest), before);
    assert!(text(&output.stdout).contains("hf+++++++++ h3 => h1"), "{:?}", text(&output.stdout));
    assert_eq!(summary(&output).as_deref(), Some("would transfer 1 files (2B), delete 0"));
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn pushing_and_pulling_dry_runs_between_xs_rs_peers_write_nothing() {
    let root = temp_root("remote");
    let source = root.join("source");
    make_tree(&source);
    let peer = std::env::var("XS_TEST_XSH_PEER").ok();
    let ways = [false, true]
        .into_iter()
        .flat_map(|pull| std::iter::once((pull, None)).chain(peer.as_deref().map(|peer| (pull, Some(peer)))));
    for (pull, xsh) in ways {
        let label = format!("pull={pull} xsh={xsh:?}");
        let dest = root.join(format!("dest-{}-{pull}", if xsh.is_some() { "xsh" } else { "ssh" }));
        fs::create_dir_all(&dest).unwrap();
        fs::write(dest.join("a"), b"stale").unwrap();
        let preview = |args: &[&str]| {
            if let Some(peer) = xsh {
                let mut command = Command::new(xs_rs());
                command.arg("-a").args(args).env("XSYNC_CONFIG", "");
                support::xsh_paths(&mut command, peer, &source, &dest, pull);
                command.output().expect("start the xsh transfer")
            } else {
                remote(xs_rs(), xs_rs(), &source, &dest, pull, args)
            }
        };
        let before = snapshot(&dest);
        let output = preview(&["-n", "-i"]);
        assert!(output.status.success(), "{label}: {}", text(&output.stderr));
        assert_eq!(snapshot(&dest), before, "{label}");
        let stdout = text(&output.stdout);
        let sent = if pull { ">f" } else { "<f" };
        assert!(stdout.contains(&format!("{sent}+++++++++ sub/nested")), "{stdout:?}");
        assert_eq!(summary(&output).as_deref(), Some("would transfer 2 files (13B), delete 0"), "{label}");
        let quiet = preview(&["-n", "-q"]);
        assert!(quiet.status.success() && quiet.stdout.is_empty(), "{label}: {:?}", text(&quiet.stdout));
        assert_eq!(snapshot(&dest), before, "{label}");
    }
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn a_dry_run_reports_as_the_cpp_engine_does() {
    let Some(cpp) = xs_bin() else { return };
    let root = temp_root("cpp-local");
    let source = root.join("source");
    make_tree(&source);
    fs::create_dir_all(source.join("now_dir")).unwrap();
    fs::write(source.join("now_dir/in"), b"z").unwrap();
    // Fixed times, so that no itemized column depends on which second a file was written in.
    for path in ["a", "sub/nested", "now_dir/in", "sub", "now_dir", ""] {
        set_mtime(&source.join(path), 2_000_000_000);
    }
    let setup = |dest: &Path| {
        let _ = fs::remove_dir_all(dest);
        fs::create_dir_all(dest).unwrap();
        fs::write(dest.join("a"), b"old").unwrap();
        fs::write(dest.join("now_dir"), b"in the way").unwrap();
        for path in ["a", "now_dir", ""] {
            set_mtime(&dest.join(path), 1_000_000_000);
        }
    };
    for args in [&["-n"][..], &["-n", "-i"], &["-n", "-v"], &["-n", "-ii"]] {
        let dest = root.join("dest");
        setup(&dest);
        let expected = local(&cpp, &source, &dest, args);
        setup(&dest);
        let before = snapshot(&dest);
        let actual = local(xs_rs(), &source, &dest, args);
        assert!(actual.status.success(), "{}", text(&actual.stderr));
        assert_eq!(snapshot(&dest), before);
        assert_eq!(report(&actual), report(&expected), "{args:?}");
    }
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn dry_runs_interoperate_with_the_cpp_engine() {
    let Some(cpp) = xs_bin() else { return };
    let root = temp_root("cpp-remote");
    let source = root.join("source");
    make_tree(&source);
    let dest = root.join("dest");
    fs::create_dir_all(&dest).unwrap();
    fs::write(dest.join("a"), b"stale").unwrap();
    let before = snapshot(&dest);
    let expected = remote(&cpp, &cpp, &source, &dest, false, &["-n", "-i"]);
    assert!(expected.status.success(), "{}", text(&expected.stderr));
    assert_eq!(snapshot(&dest), before);

    // A C++ client pushing to an xs server, and pulling from one.
    for pull in [false, true] {
        let output = remote(&cpp, xs_rs(), &source, &dest, pull, &["-n", "-i"]);
        assert!(output.status.success(), "pull={pull}: {}", text(&output.stderr));
        assert_eq!(snapshot(&dest), before, "pull={pull}");
        assert_eq!(summary(&output), summary(&expected), "pull={pull}");
    }
    // xs pulling from a C++ server decides the dry run itself.
    let output = remote(xs_rs(), &cpp, &source, &dest, true, &["-n", "-i"]);
    assert!(output.status.success(), "{}", text(&output.stderr));
    assert_eq!(snapshot(&dest), before);
    assert_eq!(summary(&output), summary(&expected));

    // A C++ server honours -n but has no way to say so, and xs 0.1.0 ignored it:
    // xs refuses to push to a receiver that does not confirm.
    let output = remote(xs_rs(), &cpp, &source, &dest, false, &["-n"]);
    assert_eq!(output.status.code(), Some(4), "{}", text(&output.stderr));
    assert!(text(&output.stderr).contains("does not confirm dry-run support"), "{}", text(&output.stderr));
    assert_eq!(snapshot(&dest), before);
    let _ = fs::remove_dir_all(&root);
}
