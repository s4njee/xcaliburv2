//! Listings in parts (OPT-M10): a directory with more entries than one part is sent as
//! several DIR frames, each compared and asked for on its own. `XS_RS_LISTING_PART` makes
//! the parts three entries long, so a directory of a few dozen entries has a dozen parts,
//! with its subdirectories, hard links and a large file spread over them.

use std::collections::BTreeSet;
use std::fs;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const PART: &str = "3";

fn xs_rs() -> &'static Path {
    Path::new(env!("CARGO_BIN_EXE_xs"))
}

fn fakessh() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fakessh.sh")
}

/// The C++ xs, when `XS_BIN` names one.
fn cpp_xs() -> Option<PathBuf> {
    std::env::var_os("XS_BIN").map(PathBuf::from)
}

fn temp_root(tag: &str) -> PathBuf {
    let unique =
        format!("xs-parts-{tag}-{}-{}", std::process::id(), SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos());
    let path = std::env::temp_dir().join(unique);
    fs::create_dir_all(&path).unwrap();
    path
}

fn chmod(path: &Path, mode: u32) {
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
}

fn set_mtime(path: &Path, seconds: u64) {
    let at = UNIX_EPOCH + Duration::from_secs(seconds);
    fs::File::open(path).unwrap().set_times(fs::FileTimes::new().set_accessed(at).set_modified(at)).unwrap();
}

/// Each entry below `root`: its path, kind, mode and what it holds (a file's bytes, a link's
/// target), and a directory's mtime, which shows a final applied too early.
fn tree(root: &Path) -> BTreeSet<(PathBuf, char, u32, Vec<u8>, i64)> {
    let mut found = BTreeSet::new();
    let mut pending = vec![root.to_path_buf()];
    while let Some(dir) = pending.pop() {
        for entry in fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            let metadata = fs::symlink_metadata(&path).unwrap();
            let rel = path.strip_prefix(root).unwrap().to_path_buf();
            let mode = metadata.mode() & 0o7777;
            if metadata.is_dir() {
                found.insert((rel, 'd', mode, Vec::new(), metadata.mtime()));
                pending.push(path);
            } else if metadata.is_symlink() {
                found.insert((rel, 'l', 0, fs::read_link(&path).unwrap().into_os_string().into_encoded_bytes(), 0));
            } else {
                found.insert((rel, 'f', mode, fs::read(&path).unwrap(), metadata.mtime()));
            }
        }
    }
    found.insert((
        PathBuf::new(),
        'd',
        fs::metadata(root).unwrap().mode() & 0o7777,
        Vec::new(),
        fs::metadata(root).unwrap().mtime(),
    ));
    found
}

/// Open every directory up, so the tree can be changed or removed.
fn unlock(root: &Path) {
    if !root.exists() {
        return;
    }
    let mut pending = vec![root.to_path_buf()];
    while let Some(dir) = pending.pop() {
        chmod(&dir, 0o755);
        for entry in fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            if fs::symlink_metadata(&path).unwrap().is_dir() {
                pending.push(path);
            }
        }
    }
}

/// `big` has 40 entries: files, four subdirectories spread through it (each with files of
/// its own), a symlink, two hard links to files in other parts, and a large file that goes
/// in chunks. Read-only directories with old times show a final applied before its part's files.
fn make_source(source: &Path) {
    let big = source.join("big");
    for dir in ["d05", "d17", "d17/inner", "d29", "d38"] {
        fs::create_dir_all(big.join(dir)).unwrap();
    }
    for index in 0..33 {
        let name = format!(
            "f{:02}",
            [
                0, 1, 2, 3, 4, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 18, 19, 20, 21, 22, 23, 24, 25, 26, 27, 28, 30, 31, 32,
                33, 34, 35
            ][index]
        );
        fs::write(big.join(&name), format!("{name}\n")).unwrap();
    }
    for dir in ["d05", "d17", "d17/inner", "d29", "d38"] {
        for index in 0..4 {
            fs::write(big.join(dir).join(format!("s{index}")), format!("{dir} {index}\n")).unwrap();
        }
    }
    fs::write(big.join("f36-large"), vec![5u8; 3 << 20]).unwrap();
    std::os::unix::fs::symlink("f01", big.join("f37-link")).unwrap();
    fs::hard_link(big.join("f02"), big.join("f39-hard")).unwrap();
    fs::hard_link(big.join("f30"), big.join("d05/hard-f30")).unwrap();
    fs::create_dir_all(source.join("small")).unwrap();
    fs::write(source.join("small/one"), b"one\n").unwrap();
    close(source);
}

fn close(source: &Path) {
    let modes =
        [("big/d17/inner", 0o555), ("big/d17", 0o500), ("big/d05", 0o555), ("big/d29", 0o700), ("big", 0o555), ("small", 0o755)];
    for (index, (dir, mode)) in modes.iter().enumerate() {
        set_mtime(&source.join(dir), 1_000_000_000 + index as u64 * 1000);
        chmod(&source.join(dir), *mode);
    }
}

/// Copy `source/` to `dest/` with `-a` and `extra`, `local`, `push` or `pull`, with `server`
/// at the other end; the itemized changes come back.
fn copy_with(how: &str, server: &Path, source: &Path, dest: &Path, extra: &[&str], part: Option<&str>) -> String {
    let mut command = Command::new(xs_rs());
    command.env("XSYNC_CONFIG", "").arg("-a").args(extra);
    match part {
        Some(part) => command.env("XS_RS_LISTING_PART", part),
        None => command.env_remove("XS_RS_LISTING_PART"),
    };
    let (from, to) = (format!("{}/", source.display()), format!("{}/", dest.display()));
    let remote = |command: &mut Command| {
        command.arg("-e").arg(fakessh()).arg(format!("--rsync-path={}", server.display()));
    };
    match how {
        "local" => command.arg(from).arg(to),
        "push" => {
            remote(&mut command);
            command.arg(from).arg(format!("fake:{to}"))
        }
        "pull" => {
            remote(&mut command);
            command.arg(format!("fake:{from}")).arg(to)
        }
        _ => unreachable!(),
    };
    let output = command.output().unwrap();
    assert!(output.status.success(), "{how} {extra:?}: {}", String::from_utf8_lossy(&output.stderr));
    String::from_utf8(output.stdout).unwrap()
}

fn copy(how: &str, source: &Path, dest: &Path, extra: &[&str]) -> String {
    copy_with(how, xs_rs(), source, dest, extra, Some(PART))
}

/// Itemized lines in order, less the one that names the destination itself, and what a dry run
/// says is free on its disk, which other programs change.
fn sorted_lines(text: &str) -> Vec<&str> {
    let lines = text.lines().filter(|line| !line.starts_with("created directory "));
    let mut lines: Vec<&str> = lines.map(|line| line.split(" more, and ").next().unwrap_or(line)).collect();
    lines.sort();
    lines
}

#[test]
fn a_listing_in_parts_copies_updates_and_finishes_as_one_listing() {
    let root = temp_root("copy");
    let source = root.join("source");
    make_source(&source);
    for how in ["local", "push", "pull"] {
        let dest = root.join(how);
        copy(how, &source, &dest, &["-H"]);
        assert_eq!(tree(&dest), tree(&source), "{how}: a fresh copy");
        let inode = |path: &str| fs::metadata(dest.join(path)).unwrap().ino();
        assert_eq!(inode("big/f02"), inode("big/f39-hard"), "{how}");
        assert_eq!(inode("big/f30"), inode("big/d05/hard-f30"), "{how}");

        let again = copy(how, &source, &dest, &["-H", "-i"]);
        assert_eq!(again, "", "{how}: nothing to do the second time");

        // An update in a late part, and one in a subdirectory of an early one.
        unlock(&source);
        fs::write(source.join("big/f34"), b"changed, and longer\n").unwrap();
        fs::write(source.join("big/d05/s1"), b"changed too\n").unwrap();
        close(&source);
        let changed = copy(how, &source, &dest, &["-H", "-i"]);
        let mut sent: Vec<&str> = sorted_lines(&changed)
            .into_iter()
            .filter(|line| line.starts_with(">f") || line.starts_with("<f"))
            .map(|line| &line[12..])
            .collect();
        // By name: whether an update also changes a file's time depends on the clock's second.
        sent.sort();
        assert_eq!(sent, ["big/d05/s1", "big/f34"], "{how}: {changed}");
        assert_eq!(tree(&dest), tree(&source), "{how}: an update");
        unlock(&source);
        fs::write(source.join("big/f34"), b"f34\n").unwrap();
        fs::write(source.join("big/d05/s1"), b"d05 1\n").unwrap();
        close(&source);
        unlock(&dest);
    }
    unlock(&source);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn delete_in_a_listing_in_parts_removes_only_what_no_part_names() {
    let root = temp_root("delete");
    let source = root.join("source");
    make_source(&source);
    for how in ["local", "push", "pull"] {
        let dest = root.join(how);
        copy(how, &source, &dest, &[]);
        unlock(&dest);
        // Extras before, between and after the source's names, and in a subdirectory.
        for name in ["a-extra", "f05", "f17x", "f29", "zz-extra"] {
            fs::write(dest.join("big").join(name), b"not in the source\n").unwrap();
        }
        fs::create_dir_all(dest.join("big/d06-extra/inner")).unwrap();
        fs::write(dest.join("big/d06-extra/inner/file"), b"nor this\n").unwrap();
        fs::write(dest.join("big/d17/extra"), b"nor this\n").unwrap();
        fs::write(dest.join("big/keep-me"), b"protected\n").unwrap();
        copy(how, &source, &dest, &["--delete", "--filter=protect keep-me"]);
        let mut expected = tree(&source);
        let kept = tree(&dest).into_iter().find(|entry| entry.0 == Path::new("big/keep-me")).unwrap();
        expected.insert(kept);
        // keep-me changed big's time after the source's was set: compare all but that.
        let without_big = |set: BTreeSet<(PathBuf, char, u32, Vec<u8>, i64)>| -> BTreeSet<_> {
            set.into_iter().filter(|entry| entry.0 != Path::new("big")).collect()
        };
        assert_eq!(without_big(tree(&dest)), without_big(expected), "{how}: after --delete");
        unlock(&dest);
        fs::remove_file(dest.join("big/keep-me")).unwrap();
        copy(how, &source, &dest, &["--delete"]);
        assert_eq!(tree(&dest), tree(&source), "{how}: --delete, nothing protected");
        unlock(&dest);
    }
    unlock(&source);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn a_directory_in_parts_that_is_not_made_is_skipped_in_every_part() {
    let root = temp_root("existing");
    let source = root.join("source");
    make_source(&source);
    let dest = root.join("dest");
    fs::create_dir_all(dest.join("small")).unwrap();
    fs::write(dest.join("small/one"), b"older\n").unwrap();
    copy("push", &source, &dest, &["--existing"]);
    assert!(!dest.join("big").exists());
    assert_eq!(fs::read(dest.join("small/one")).unwrap(), b"one\n");
    unlock(&source);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn a_dry_run_in_parts_reports_what_one_listing_would() {
    let root = temp_root("dry-run");
    let source = root.join("source");
    make_source(&source);
    for how in ["local", "push", "pull"] {
        let dest = root.join(how);
        let whole = copy_with(how, xs_rs(), &source, &dest, &["-n", "-i", "-H"], None);
        let parts = copy(how, &source, &dest, &["-n", "-i", "-H"]);
        assert_eq!(sorted_lines(&parts), sorted_lines(&whole), "{how}");
        assert!(whole.lines().count() > 40, "{how}: {whole}");
        assert!(!dest.exists(), "{how}");
    }
    unlock(&source);
    let _ = fs::remove_dir_all(&root);
}

/// `--dest-index` lists a directory in parts again for its index: each run reports what
/// the same runs report without parts.
#[test]
fn a_destination_index_sees_a_directory_in_parts_change() {
    let root = temp_root("index");
    let source = root.join("source");
    make_source(&source);
    let (whole, parts) = (root.join("whole"), root.join("parts"));
    let run = |dest: &Path, part: Option<&str>| copy_with("push", xs_rs(), &source, dest, &["--dest-index", "-i"], part);
    for step in 0..3 {
        if step == 2 {
            for dest in [&whole, &parts] {
                unlock(dest);
                fs::remove_file(dest.join("big/f20")).unwrap();
            }
        }
        let (expected, got) = (run(&whole, None), run(&parts, Some(PART)));
        assert_eq!(sorted_lines(&got), sorted_lines(&expected), "run {step}");
        if step == 2 {
            assert_eq!(got.lines().filter(|line| line.ends_with("big/f20")).count(), 1, "{got}");
        }
        assert_eq!(tree(&parts), tree(&source), "run {step}");
    }
    unlock(&whole);
    unlock(&parts);
    unlock(&source);
    let _ = fs::remove_dir_all(&root);
}

/// The C++ xs knows nothing of parts: against it, the listing goes whole.
#[test]
fn the_cpp_peer_gets_whole_listings() {
    let Some(cpp) = cpp_xs() else {
        return;
    };
    let root = temp_root("cpp");
    let source = root.join("source");
    make_source(&source);
    for how in ["push", "pull"] {
        let dest = root.join(how);
        copy_with(how, &cpp, &source, &dest, &[], Some(PART));
        assert_eq!(tree(&dest), tree(&source), "{how}");
        unlock(&dest);
    }
    unlock(&source);
    let _ = fs::remove_dir_all(&root);
}
