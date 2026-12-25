//! `--chmod`, `-E` and `-U`: each side applies its own `--chmod`, so a push, a pull and a
//! local copy all end with the modes rsync gives, whichever engine is at the other end.

use std::fs;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::{SystemTime, UNIX_EPOCH};

mod support;

fn xs_rs() -> PathBuf {
    support::xs_rs().to_path_buf()
}

fn fakessh() -> PathBuf {
    support::fakessh().to_path_buf()
}

fn scratch(tag: &str) -> PathBuf {
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
    let root = std::env::temp_dir().join(format!("xs-attributes-{tag}-{}-{nanos}", std::process::id()));
    fs::create_dir_all(&root).unwrap();
    root
}

fn mode(path: &Path) -> u32 {
    fs::symlink_metadata(path).unwrap().permissions().mode() & 0o7777
}

fn set_mode(path: &Path, mode: u32) {
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
}

#[derive(Debug)]
enum Direction {
    Local,
    Ssh(PathBuf, bool),
    Xsh(String, bool),
}

/// Copy `root/src/` to `root/dst/`, the remote side (if any) run by `server`.
fn sync(root: &Path, args: &[&str], direction: &Direction) -> Output {
    let mut command = Command::new(xs_rs());
    // The mode and time assertions compare exact itemized output across different user accounts.
    command.env("XSYNC_CONFIG", "").env("XSYNC_FALLBACK", "0").args(args).args([
        "--no-owner",
        "--no-group",
        "--out-format=%i|%n",
    ]);
    let (src, dst) = (format!("{}/src/", root.display()), format!("{}/dst/", root.display()));
    match direction {
        Direction::Local => {
            command.arg(src).arg(dst);
        }
        Direction::Ssh(server, pull) => {
            command.arg("-e").arg(fakessh()).arg(format!("--rsync-path={}", server.display()));
            if *pull {
                command.arg(format!("fake:{src}")).arg(dst);
            } else {
                command.arg(src).arg(format!("fake:{dst}"));
            }
        }
        Direction::Xsh(peer, pull) => {
            support::xsh_paths(&mut command, peer, &root.join("src"), &root.join("dst"), *pull);
        }
    }
    let output = command.output().unwrap();
    assert!(output.status.success(), "{args:?} {direction:?}: {}", String::from_utf8_lossy(&output.stderr));
    output
}

/// xs at the other end, and the C++ xs when XS_BIN is set.
fn servers() -> Vec<PathBuf> {
    let mut servers = vec![xs_rs()];
    servers.extend(std::env::var_os("XS_BIN").map(PathBuf::from));
    servers
}

fn cases() -> Vec<Direction> {
    let mut cases = vec![Direction::Local];
    for server in servers() {
        cases.extend([Direction::Ssh(server.clone(), false), Direction::Ssh(server, true)]);
    }
    if let Ok(peer) = std::env::var("XS_TEST_XSH_PEER") {
        cases.extend([Direction::Xsh(peer.clone(), false), Direction::Xsh(peer, true)]);
    }
    cases
}

#[test]
fn chmod_rules_apply_once_in_every_direction() {
    for direction in cases() {
        let root = scratch("chmod");
        fs::create_dir_all(root.join("src/sub")).unwrap();
        fs::write(root.join("src/plain"), b"a").unwrap();
        fs::write(root.join("src/tool"), b"b").unwrap();
        fs::write(root.join("src/sub/deep"), b"c").unwrap();
        set_mode(&root.join("src/plain"), 0o600);
        set_mode(&root.join("src/tool"), 0o700);
        set_mode(&root.join("src/sub/deep"), 0o640);
        set_mode(&root.join("src/sub"), 0o700);
        std::os::unix::fs::symlink("plain", root.join("src/link")).unwrap();
        // X is decided by the mode the rules start from, so a-x,a+X keeps a tool executable.
        sync(&root, &["-a", "--chmod=D2775,F664,a-x,a+X"], &direction);
        let label = format!("{direction:?}");
        assert_eq!(mode(&root.join("dst")), 0o2775, "{label}");
        assert_eq!(mode(&root.join("dst/sub")), 0o2775, "{label}");
        assert_eq!(mode(&root.join("dst/plain")), 0o664, "{label}");
        assert_eq!(mode(&root.join("dst/tool")), 0o775, "{label}");
        assert_eq!(mode(&root.join("dst/sub/deep")), 0o664, "{label}");
        assert!(fs::symlink_metadata(root.join("dst/link")).unwrap().file_type().is_symlink(), "{label}");

        // A second run finds nothing to change; a changed destination mode is put back.
        let output = sync(&root, &["-a", "--chmod=D2775,F664,a-x,a+X"], &direction);
        assert!(output.stdout.is_empty(), "{label}: {}", String::from_utf8_lossy(&output.stdout));
        set_mode(&root.join("dst/plain"), 0o600);
        let output = sync(&root, &["-a", "--chmod=D2775,F664,a-x,a+X"], &direction);
        assert_eq!(String::from_utf8_lossy(&output.stdout), ".f...p.....|plain\n", "{label}");
        assert_eq!(mode(&root.join("dst/plain")), 0o664, "{label}");
        let _ = fs::remove_dir_all(&root);
    }
}

#[test]
fn executability_follows_the_source_without_perms() {
    for direction in cases() {
        let root = scratch("exec");
        fs::create_dir_all(root.join("src")).unwrap();
        fs::create_dir_all(root.join("dst")).unwrap();
        for (name, source, destination) in [("on", 0o755, 0o640), ("off", 0o644, 0o751)] {
            fs::write(root.join("src").join(name), b"new").unwrap();
            fs::write(root.join("dst").join(name), b"old").unwrap();
            set_mode(&root.join("src").join(name), source);
            set_mode(&root.join("dst").join(name), destination);
        }
        sync(&root, &["-rtE"], &direction);
        let label = format!("{direction:?}");
        assert_eq!(mode(&root.join("dst/on")), 0o750, "{label}");
        assert_eq!(mode(&root.join("dst/off")), 0o640, "{label}");
        let _ = fs::remove_dir_all(&root);
    }
}

#[test]
fn atimes_are_kept_and_itemized() {
    for direction in cases() {
        let root = scratch("atime");
        fs::create_dir_all(root.join("src")).unwrap();
        fs::write(root.join("src/file"), b"data").unwrap();
        let when = filetime(1_600_000_000);
        fs::File::options().write(true).open(root.join("src/file")).unwrap().set_times(when).unwrap();
        sync(&root, &["-aU"], &direction);
        let label = format!("{direction:?}");
        assert_eq!(fs::metadata(root.join("dst/file")).unwrap().atime(), 1_600_000_000, "{label}");

        // Only the access time differs: `u` in the ninth column.
        let later = fs::FileTimes::new().set_accessed(UNIX_EPOCH + std::time::Duration::from_secs(1_650_000_000));
        fs::File::options().write(true).open(root.join("src/file")).unwrap().set_times(later).unwrap();
        let output = sync(&root, &["-aU"], &direction);
        assert_eq!(String::from_utf8_lossy(&output.stdout), ".f......u..|file\n", "{label}");
        assert_eq!(fs::metadata(root.join("dst/file")).unwrap().atime(), 1_650_000_000, "{label}");
        let _ = fs::remove_dir_all(&root);
    }
}

fn filetime(seconds: u64) -> fs::FileTimes {
    let at = UNIX_EPOCH + std::time::Duration::from_secs(seconds);
    fs::FileTimes::new().set_accessed(at).set_modified(at)
}

#[test]
fn bad_rules_and_crtimes_are_refused_before_any_write() {
    let root = scratch("refuse");
    fs::create_dir_all(root.join("src")).unwrap();
    fs::write(root.join("src/file"), b"x").unwrap();
    let refused = [
        (&["-a", "--chmod=u+q"][..], "Invalid argument passed to --chmod (u+q)"),
        (&["-aN"][..], "-N/--crtimes is not supported on this platform"),
        (&["-a", "--fileflags"], "--fileflags is not supported on this platform"),
    ];
    // Only a Mac keeps creation times that can be set (`mac.rs`).
    for (args, message) in refused.into_iter().take(if cfg!(target_os = "macos") { 1 } else { 3 }) {
        let output = Command::new(xs_rs())
            .env("XSYNC_CONFIG", "")
            .env("XSYNC_FALLBACK", "0")
            .args(args)
            .arg(root.join("src/"))
            .arg(root.join("dst/"))
            .output()
            .unwrap();
        assert!(!output.status.success(), "{args:?}");
        assert!(
            String::from_utf8_lossy(&output.stderr).contains(message),
            "{args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(!root.join("dst").exists(), "{args:?}");
    }
    let _ = fs::remove_dir_all(&root);
}
