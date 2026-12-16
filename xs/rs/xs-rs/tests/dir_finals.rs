//! Directory finals applied as subtrees finish (R3): a directory's mode and times are set
//! once everything inside it is in place, while the transfer goes on elsewhere. Read-only
//! directories show any that come too early: a file written into one after its final mode
//! fails, and one written after its final time moves it.

use std::fs;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

fn xs_rs() -> &'static Path {
    Path::new(env!("CARGO_BIN_EXE_xs-rs"))
}

fn fakessh() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fakessh.sh")
}

fn temp_root(tag: &str) -> PathBuf {
    let unique =
        format!("xs-rs-finals-{tag}-{}-{}", std::process::id(), SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos());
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

/// Every directory under `root`, deepest first, so modes can be opened up or closed in turn.
fn dirs(root: &Path) -> Vec<PathBuf> {
    let mut found = vec![root.to_path_buf()];
    let mut index = 0;
    while index < found.len() {
        let dir = found[index].clone();
        let mut children: Vec<PathBuf> = fs::read_dir(&dir)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| fs::symlink_metadata(path).unwrap().is_dir())
            .collect();
        children.sort();
        found.extend(children);
        index += 1;
    }
    found.reverse();
    found
}

/// Open every directory up, so the tree can be changed or removed.
fn unlock(root: &Path) {
    if root.exists() {
        for dir in dirs(root).iter().rev() {
            chmod(dir, 0o755);
        }
    }
}

/// Each directory's mode and mtime, by path below `root`.
fn finals(root: &Path) -> Vec<(PathBuf, u32, i64)> {
    let mut all: Vec<_> = dirs(root)
        .into_iter()
        .map(|dir| {
            let metadata = fs::metadata(&dir).unwrap();
            (dir.strip_prefix(root).unwrap().to_path_buf(), metadata.mode() & 0o7777, metadata.mtime())
        })
        .collect();
    all.sort();
    all
}

/// Read-only directories three deep, each holding small files, one large file (written in
/// chunks, not whole), and subdirectories of their own; then every directory's mode and time.
fn make_source(source: &Path) {
    for dir in ["a/b/c", "a/b/d", "a/g/h", "e"] {
        fs::create_dir_all(source.join(dir)).unwrap();
    }
    for dir in ["a/b/c", "a/b/d", "a/g/h", "a/b", "a", "e"] {
        for index in 0..20 {
            fs::write(source.join(dir).join(format!("small{index}")), format!("{dir} {index}\n")).unwrap();
        }
    }
    fs::write(source.join("a/b/c/large"), vec![7u8; 3 << 20]).unwrap();
    fs::write(source.join("a/large"), vec![9u8; 2 << 20]).unwrap();
    close(source);
}

/// Give the source's directories their final modes and distinct old times, deepest first.
fn close(source: &Path) {
    let modes =
        [("a/b/c", 0o555), ("a/b/d", 0o500), ("a/g/h", 0o555), ("a/b", 0o500), ("a/g", 0o755), ("a", 0o555), ("e", 0o700)];
    for (index, (dir, mode)) in modes.iter().enumerate() {
        set_mtime(&source.join(dir), 1_000_000_000 + index as u64 * 1000);
        chmod(&source.join(dir), *mode);
    }
}

fn copy(how: &str, source: &Path, dest: &Path, extra: &[&str]) {
    let mut command = Command::new(xs_rs());
    command.env("XSYNC_CONFIG", "").arg("-a").args(extra);
    let (from, to) = (format!("{}/", source.display()), format!("{}/", dest.display()));
    match how {
        "local" => command.arg(from).arg(to),
        "push" => command
            .arg("-e")
            .arg(fakessh())
            .arg(format!("--rsync-path={}", xs_rs().display()))
            .arg(from)
            .arg(format!("fake:{to}")),
        "pull" => command
            .arg("-e")
            .arg(fakessh())
            .arg(format!("--rsync-path={}", xs_rs().display()))
            .arg(format!("fake:{from}"))
            .arg(to),
        _ => unreachable!(),
    };
    let output = command.output().unwrap();
    assert!(output.status.success(), "{how} {extra:?}: {}", String::from_utf8_lossy(&output.stderr));
}

#[test]
fn read_only_directories_get_their_mode_and_time_after_everything_inside() {
    let root = temp_root("read-only");
    let source = root.join("source");
    make_source(&source);
    for how in ["local", "push", "pull"] {
        let dest = root.join(how);
        copy(how, &source, &dest, &[]);
        assert_eq!(finals(&dest), finals(&source), "{how}: a fresh copy");
        assert_eq!(fs::read(dest.join("a/b/c/large")).unwrap().len(), 3 << 20);

        // An update: existing read-only directories are opened up to write in, then closed.
        unlock(&source);
        fs::write(source.join("a/b/c/small3"), b"changed, and longer than before\n").unwrap();
        fs::write(source.join("a/b/c/large"), vec![8u8; 3 << 20]).unwrap();
        close(&source);
        copy(how, &source, &dest, &[]);
        assert_eq!(finals(&dest), finals(&source), "{how}: an update");
        assert_eq!(fs::read(dest.join("a/b/c/small3")).unwrap(), b"changed, and longer than before\n");
        unlock(&dest);
    }
    unlock(&source);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn delete_extras_in_read_only_directories_go_before_their_finals() {
    let root = temp_root("delete");
    let source = root.join("source");
    make_source(&source);
    for how in ["local", "push", "pull"] {
        let dest = root.join(how);
        copy(how, &source, &dest, &[]);
        unlock(&dest);
        fs::write(dest.join("a/b/c/extra"), b"not in the source\n").unwrap();
        fs::create_dir_all(dest.join("a/b/d/extra-dir/inner")).unwrap();
        fs::write(dest.join("a/b/d/extra-dir/inner/file"), b"nor this\n").unwrap();
        fs::write(dest.join("e/extra"), b"nor this\n").unwrap();
        copy(how, &source, &dest, &["--delete"]);
        assert!(!dest.join("a/b/c/extra").exists(), "{how}");
        assert!(!dest.join("a/b/d/extra-dir").exists(), "{how}");
        assert!(!dest.join("e/extra").exists(), "{how}");
        assert_eq!(finals(&dest), finals(&source), "{how}: after --delete");
        unlock(&dest);
    }
    unlock(&source);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn hard_links_across_read_only_directories_are_made_before_their_finals() {
    let root = temp_root("links");
    let source = root.join("source");
    make_source(&source);
    unlock(&source);
    fs::hard_link(source.join("a/b/c/small1"), source.join("a/g/h/link1")).unwrap();
    fs::hard_link(source.join("a/b/c/large"), source.join("e/large-link")).unwrap();
    close(&source);
    for how in ["local", "push", "pull"] {
        let dest = root.join(how);
        copy(how, &source, &dest, &["-H"]);
        let inode = |path: &str| fs::metadata(dest.join(path)).unwrap().ino();
        assert_eq!(inode("a/b/c/small1"), inode("a/g/h/link1"), "{how}");
        assert_eq!(inode("a/b/c/large"), inode("e/large-link"), "{how}");
        assert_eq!(finals(&dest), finals(&source), "{how}: with -H");
        unlock(&dest);
    }
    unlock(&source);
    let _ = fs::remove_dir_all(&root);
}
