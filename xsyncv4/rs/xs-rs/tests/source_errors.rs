//! A source that cannot be read is reported, and the transfer ends with rsync's code 23,
//! rather than being skipped with exit 0. Root reads through mode 000, so these tests do
//! nothing when run as root.

use std::fs;
use std::os::unix::fs::{symlink, MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::{SystemTime, UNIX_EPOCH};

fn xs_bin() -> Option<PathBuf> {
    std::env::var_os("XS_BIN").map(PathBuf::from)
}

fn xs_rs() -> &'static Path {
    Path::new(env!("CARGO_BIN_EXE_xs-rs"))
}

fn fakessh() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fakessh.sh")
}

fn is_root() -> bool {
    fs::metadata("/proc/self").map(|m| m.uid() == 0).unwrap_or(false)
}

fn temp_root(tag: &str) -> PathBuf {
    let mut path = std::env::temp_dir();
    let unique =
        format!("xs-rs-srcerr-{tag}-{}-{}", std::process::id(), SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos());
    path.push(unique);
    fs::create_dir_all(&path).unwrap();
    path
}

fn chmod(path: &Path, mode: u32) {
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
}

/// A readable file, an unreadable small file, an unreadable large file (sent in ranges)
/// and an unreadable directory.
fn make_source(source: &Path) {
    fs::create_dir_all(source.join("sub")).unwrap();
    fs::create_dir_all(source.join("locked")).unwrap();
    fs::write(source.join("ok"), b"fine").unwrap();
    fs::write(source.join("sub/small"), b"secret").unwrap();
    fs::write(source.join("sub/large"), vec![7u8; 3_000_000]).unwrap();
    fs::write(source.join("locked/inside"), b"x").unwrap();
    chmod(&source.join("sub/small"), 0);
    chmod(&source.join("sub/large"), 0);
    chmod(&source.join("locked"), 0);
}

fn unlock(source: &Path) {
    chmod(&source.join("locked"), 0o755);
    chmod(&source.join("sub/small"), 0o644);
    chmod(&source.join("sub/large"), 0o644);
}

fn transfer(program: &Path, server: Option<(&Path, bool)>, source: &Path, dest: &Path, extra: &[&str]) -> Output {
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

fn check(output: &Output, dest: &Path, label: &str) {
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(23), "{label}: {stderr}");
    assert!(stderr.contains("send_files failed to open") && stderr.contains("sub/small"), "{label}: {stderr}");
    assert!(stderr.contains("sub/large"), "{label}: {stderr}");
    assert!(stderr.contains("opendir") && stderr.contains("locked"), "{label}: {stderr}");
    // Everything readable still arrives, and the unreadable directory is made, empty: the
    // receiver makes a new directory only when its own listing arrives, so the sender must
    // send one for a directory it cannot read.
    assert_eq!(fs::read(dest.join("ok")).unwrap(), b"fine", "{label}");
    assert!(dest.join("locked").is_dir(), "{label}: the unreadable directory was not made");
    assert!(!dest.join("sub/small").exists() && !dest.join("sub/large").exists(), "{label}");
}

#[test]
fn unreadable_sources_end_with_code_23_in_every_direction() {
    if is_root() {
        return;
    }
    let root = temp_root("dirs");
    let source = root.join("source");
    make_source(&source);
    let runs: [(&str, Option<(&Path, bool)>); 3] =
        [("local", None), ("push", Some((xs_rs(), false))), ("pull", Some((xs_rs(), true)))];
    for (label, server) in runs {
        let dest = root.join(label);
        let output = transfer(xs_rs(), server, &source, &dest, &[]);
        check(&output, &dest, label);
        chmod(&dest.join("locked"), 0o755);
    }
    if let Some(cpp) = xs_bin() {
        // A C++ client pulling from an xs-rs server gets the code through DATA_END and DONE.
        let dest = root.join("cpp-pull");
        let output = transfer(&cpp, Some((xs_rs(), true)), &source, &dest, &[]);
        assert_eq!(output.status.code(), Some(23), "{}", String::from_utf8_lossy(&output.stderr));
        chmod(&dest.join("locked"), 0o755);
        // A C++ sender pushing to an xs-rs receiver: the same directory must still be made.
        let dest = root.join("cpp-push");
        let output = transfer(&cpp, Some((xs_rs(), false)), &source, &dest, &[]);
        assert_eq!(output.status.code(), Some(23), "{}", String::from_utf8_lossy(&output.stderr));
        assert!(dest.join("locked").is_dir(), "cpp-push: the unreadable directory was not made");
        chmod(&dest.join("locked"), 0o755);
    }
    unlock(&source);
    let clean = transfer(xs_rs(), None, &source, &root.join("clean"), &[]);
    assert!(clean.status.success(), "{}", String::from_utf8_lossy(&clean.stderr));
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn a_dangling_symlink_under_copy_links_is_reported() {
    let root = temp_root("dangling");
    let source = root.join("source");
    fs::create_dir_all(&source).unwrap();
    fs::write(source.join("ok"), b"fine").unwrap();
    symlink("nowhere", source.join("dangling")).unwrap();
    let dest = root.join("dest");
    let output = transfer(xs_rs(), None, &source, &dest, &["-L"]);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(23), "{stderr}");
    assert!(stderr.contains("symlink has no referent") && stderr.contains("dangling"), "{stderr}");
    assert_eq!(fs::read(dest.join("ok")).unwrap(), b"fine");
    let _ = fs::remove_dir_all(&root);
}
