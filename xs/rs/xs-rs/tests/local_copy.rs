//! Large files of a local copy, which the receiver clones or copies itself (OPT-B1), and
//! `--no-clone` and `--no-atomic` (XS-N3).

use std::fs;
use std::os::unix::fs::{symlink, MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::{Duration, UNIX_EPOCH};

mod support;

const LARGE: usize = 3 << 20;

struct Trees {
    _root: tempfile::TempDir,
    source: PathBuf,
    dest: PathBuf,
}

fn contents(seed: usize, size: usize) -> Vec<u8> {
    (0..size).map(|n| (n / 5 + n * seed % 253) as u8).collect()
}

fn trees() -> Trees {
    let root = tempfile::tempdir().unwrap();
    let (source, dest) = (root.path().join("source"), root.path().join("dest"));
    fs::create_dir_all(source.join("sub")).unwrap();
    for (seed, (name, mode)) in [("large", 0o640), ("sub/read-only", 0o444), ("small", 0o600)].into_iter().enumerate() {
        let path = source.join(name);
        fs::write(&path, contents(seed + 1, if name == "small" { 900 } else { LARGE + seed })).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(mode)).unwrap();
        fs::File::open(&path).unwrap().set_modified(UNIX_EPOCH + Duration::new(1_600_000_000 + seed as u64, 5000)).unwrap();
    }
    Trees { _root: root, source, dest }
}

fn xs(args: &[&str], source: &Path, dest: &Path) -> Output {
    Command::new(support::xs_rs())
        .args(args)
        .arg(format!("{}/", source.display()))
        .arg(format!("{}/", dest.display()))
        .env("XSYNC_CONFIG", "")
        .output()
        .unwrap()
}

fn copies(args: &[&str], trees: &Trees) -> Output {
    let output = xs(args, &trees.source, &trees.dest);
    assert!(output.status.success(), "{args:?}: {output:?}");
    output
}

fn same(trees: &Trees, name: &str) {
    let (from, to) = (trees.source.join(name), trees.dest.join(name));
    assert!(fs::read(&from).unwrap() == fs::read(&to).unwrap(), "{name} differs");
    let (from, to) = (fs::metadata(from).unwrap(), fs::metadata(to).unwrap());
    assert_eq!((from.mode(), from.mtime(), from.mtime_nsec()), (to.mode(), to.mtime(), to.mtime_nsec()), "{name}");
    assert_ne!((from.dev(), from.ino()), (to.dev(), to.ino()), "{name} is the source itself");
}

/// Every name under `dir`, so that a temporary file left behind shows.
fn names(dir: &Path) -> Vec<String> {
    let mut found = Vec::new();
    for entry in fs::read_dir(dir).unwrap().flatten() {
        let name = entry.file_name().into_string().unwrap();
        if entry.file_type().unwrap().is_dir() {
            found.extend(names(&entry.path()).into_iter().map(|inner| format!("{name}/{inner}")));
        } else {
            found.push(name);
        }
    }
    found.sort();
    found
}

#[test]
fn large_files_arrive_whole_with_every_way_to_write_them() {
    for args in [
        &["-a"][..],
        &["-a", "--no-clone"],
        &["-a", "--no-atomic", "--no-clone"],
        &["-a", "--no-atomic"],
        &["-a", "--fsync"],
        &["-a", "--sparse"],
        &["-a", "--delay-updates"],
        &["-aP"],
        &["-az", "-j1"],
    ] {
        let trees = trees();
        // Fresh, then over older files, then with nothing to do.
        for round in 0..3 {
            if round == 1 {
                fs::write(trees.source.join("large"), contents(9, LARGE + 77)).unwrap();
            }
            let output = copies(&[args, &["-i"]].concat(), &trees);
            for name in ["large", "sub/read-only", "small"] {
                same(&trees, name);
            }
            assert_eq!(names(&trees.dest), ["large", "small", "sub/read-only"], "{args:?}");
            let said = String::from_utf8_lossy(&output.stdout);
            assert_eq!(said.contains("large"), round < 2, "{args:?} round {round}: {said}");
        }
    }
}

#[test]
fn a_backup_and_a_copied_link_get_the_right_file() {
    let trees = trees();
    symlink("large", trees.source.join("link")).unwrap();
    copies(&["-aL"], &trees);
    assert!(fs::symlink_metadata(trees.dest.join("link")).unwrap().is_file());
    assert!(fs::read(trees.dest.join("link")).unwrap() == fs::read(trees.source.join("large")).unwrap());

    let old = fs::read(trees.dest.join("large")).unwrap();
    fs::write(trees.source.join("large"), contents(4, LARGE)).unwrap();
    copies(&["-a", "--backup"], &trees);
    same(&trees, "large");
    assert!(fs::read(trees.dest.join("large~")).unwrap() == old);
}

#[test]
fn an_unreadable_source_fails_alone() {
    // SAFETY: geteuid has no preconditions.
    if unsafe { libc::geteuid() } == 0 {
        return;
    }
    let trees = trees();
    fs::set_permissions(trees.source.join("large"), fs::Permissions::from_mode(0o000)).unwrap();
    let output = xs(&["-a"], &trees.source, &trees.dest);
    assert_eq!(output.status.code(), Some(23), "{output:?}");
    assert!(String::from_utf8_lossy(&output.stderr).contains("large"), "{output:?}");
    assert_eq!(names(&trees.dest), ["small", "sub/read-only"]);
}

/// `--no-atomic`: a large new file grows under its own name, and goes if the copy is stopped.
#[test]
fn no_atomic_writes_under_the_final_name() {
    for (args, direct) in [
        (&["-a", "--bwlimit=500", "--no-auto-compress"][..], false),
        (&["-a", "--bwlimit=500", "--no-auto-compress", "--no-atomic"], true),
    ] {
        let trees = trees();
        let mut child = Command::new(support::xs_rs())
            .args(args)
            .arg(format!("{}/", trees.source.display()))
            .arg(format!("{}/", trees.dest.display()))
            .env("XSYNC_CONFIG", "")
            .spawn()
            .unwrap();
        let large = |name: &String| name.contains("large") || name.contains("read-only");
        let started = std::time::Instant::now();
        let seen = loop {
            // At the top level only: `sub` may come once `large` is whole.
            let seen: Vec<_> = fs::read_dir(&trees.dest)
                .into_iter()
                .flatten()
                .map(|entry| entry.unwrap().file_name().into_string().unwrap())
                .filter(large)
                .collect();
            // `sub/read-only` may go first, which takes 7 seconds, or more on a busy computer.
            if !seen.is_empty() || started.elapsed() > Duration::from_secs(60) {
                break seen;
            }
            std::thread::sleep(Duration::from_millis(10));
        };
        assert!(Command::new("kill").arg(child.id().to_string()).status().unwrap().success());
        child.wait().unwrap();
        assert!(!seen.is_empty(), "{args:?}: nothing was written");
        assert_eq!(seen == ["large"], direct, "{args:?}: {seen:?}");
        // The receiver ends after the client does. `read-only` may have been whole by then.
        let mut left = Vec::new();
        for _ in 0..200 {
            left = names(&trees.dest).into_iter().filter(|name| name.contains("large")).collect();
            if left.is_empty() {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(left.is_empty(), "{args:?}: {left:?}");
    }
}

/// What `--progress=json` says of a file is its digest, however it was written.
#[test]
fn digests_do_not_depend_on_the_way_a_file_was_written() {
    let digests = |args: &[&str]| {
        let trees = trees();
        let output = copies(&[&["-a", "-i", "--progress=json"], args].concat(), &trees);
        let mut found: Vec<_> = String::from_utf8_lossy(&output.stderr)
            .lines()
            .filter(|line| line.contains("\"type\":\"item\""))
            .filter_map(|line| line.split("xxh3").nth(1).map(|rest| rest[..40].to_string()))
            .collect();
        found.sort();
        found
    };
    let cloned = digests(&[]);
    assert_eq!(cloned.len(), 3, "{cloned:?}");
    assert_eq!(cloned, digests(&["--no-clone"]));
}

#[cfg(target_os = "macos")]
mod apfs {
    use super::*;
    use std::ffi::CString;
    use std::os::macos::fs::MetadataExt as _;
    use std::os::unix::ffi::OsStrExt;

    fn run(program: &str, args: &[&str], path: &Path) -> String {
        let output = Command::new(program).args(args).arg(path).output().unwrap();
        assert!(output.status.success(), "{program}: {output:?}");
        String::from_utf8(output.stdout).unwrap()
    }

    /// Bytes only this file holds: APFS counts a clone's shared blocks to neither.
    fn private_size(path: &Path) -> i64 {
        #[repr(C, packed(4))]
        struct Reply {
            length: u32,
            size: i64,
        }
        let mut wanted: libc::attrlist = unsafe { std::mem::zeroed() };
        wanted.bitmapcount = libc::ATTR_BIT_MAP_COUNT;
        wanted.forkattr = 0x8; // ATTR_CMNEXT_PRIVATESIZE
        let mut reply = Reply { length: 0, size: -1 };
        let path = CString::new(path.as_os_str().as_bytes()).unwrap();
        // SAFETY: the path is NUL-terminated, and the reply is as large as it is said to be.
        let code = unsafe {
            libc::getattrlist(
                path.as_ptr(),
                (&raw mut wanted).cast(),
                (&raw mut reply).cast(),
                size_of::<Reply>(),
                0x20, // FSOPT_ATTR_CMN_EXTENDED
            )
        };
        assert_eq!(code, 0, "{}", std::io::Error::last_os_error());
        reply.size
    }

    #[test]
    fn a_large_file_is_cloned_unless_told_not_to() {
        let trees = trees();
        copies(&["-a"], &trees);
        assert!(private_size(&trees.dest.join("large")) < LARGE as i64 / 2);
        fs::remove_dir_all(&trees.dest).unwrap();
        copies(&["-a", "--no-clone"], &trees);
        assert!(private_size(&trees.dest.join("large")) >= LARGE as i64);
    }

    /// A clone brings the source's attributes and flags: they stay only when asked for.
    #[test]
    fn a_clone_keeps_no_attribute_that_was_not_asked_for() {
        let trees = trees();
        let source = trees.source.join("large");
        run("xattr", &["-w", "user.note", "kept"], &source);
        run("chmod", &["+a", "everyone deny delete"], &source);
        run("chflags", &["hidden"], &source);
        copies(&["-a"], &trees);
        same(&trees, "large");
        let copy = trees.dest.join("large");
        assert!(!run("xattr", &[], &copy).contains("user.note"));
        assert!(!run("ls", &["-le"], &copy).contains("everyone"));
        assert_eq!(fs::metadata(&copy).unwrap().st_flags(), 0);
        fs::remove_dir_all(&trees.dest).unwrap();
        copies(&["-aX"], &trees);
        assert_eq!(run("xattr", &["-p", "user.note"], &copy).trim(), "kept");
        run("chmod", &["-N"], &source);
    }

    /// A protected file is copied, and the copy is not protected.
    #[test]
    fn an_immutable_file_is_copied_by_its_bytes() {
        let trees = trees();
        let source = trees.source.join("large");
        run("chflags", &["uchg"], &source);
        let output = xs(&["-a"], &trees.source, &trees.dest);
        run("chflags", &["nouchg"], &source);
        assert!(output.status.success(), "{output:?}");
        same(&trees, "large");
        assert_eq!(fs::metadata(trees.dest.join("large")).unwrap().st_flags(), 0);
    }
}
