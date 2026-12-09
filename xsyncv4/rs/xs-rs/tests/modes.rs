//! Permissions without -p, as rsync and the C++ engine set them: a new file or directory gets
//! the source's permission bits less the umask, with no set-id or sticky bits; an existing
//! one keeps its own mode. With -p the source's mode is copied whole.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

fn xs_rs() -> &'static Path {
    Path::new(env!("CARGO_BIN_EXE_xs-rs"))
}

fn fakessh() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fakessh.sh")
}

fn temp_root(tag: &str) -> PathBuf {
    let mut path = std::env::temp_dir();
    let unique =
        format!("xs-rs-modes-{tag}-{}-{}", std::process::id(), SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos());
    path.push(unique);
    fs::create_dir_all(&path).unwrap();
    path
}

fn mode(path: &Path) -> u32 {
    fs::symlink_metadata(path).unwrap().permissions().mode() & 0o7777
}

fn chmod(path: &Path, mode: u32) {
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
}

/// Run xs-rs under umask 027, so that the mask visibly applies.
fn run(args: &[String]) {
    let quoted: Vec<String> = args.iter().map(|arg| format!("'{arg}'")).collect();
    let script = format!("umask 027 && exec '{}' {}", xs_rs().display(), quoted.join(" "));
    let output = Command::new("sh").arg("-c").arg(script).env("XSYNC_CONFIG", "").output().unwrap();
    assert!(output.status.success(), "{args:?}: {}", String::from_utf8_lossy(&output.stderr));
}

fn make_source(source: &Path) {
    fs::create_dir_all(source.join("ro_dir")).unwrap();
    fs::create_dir_all(source.join("sticky")).unwrap();
    for (name, bits) in [("plain", 0o644), ("exec.sh", 0o755), ("private", 0o600), ("setuid", 0o4755), ("ro_dir/inside", 0o444)] {
        fs::write(source.join(name), name.as_bytes()).unwrap();
        chmod(&source.join(name), bits);
    }
    // A large file goes through the chunked path rather than the small-file one.
    fs::write(source.join("large"), vec![1u8; 3 << 20]).unwrap();
    chmod(&source.join("large"), 0o755);
    chmod(&source.join("sticky"), 0o1777);
    chmod(&source.join("ro_dir"), 0o555);
}

#[test]
fn without_perms_new_entries_take_the_umask_and_existing_ones_keep_their_mode() {
    let root = temp_root("noperms");
    let source = root.join("source");
    make_source(&source);
    for (label, remote) in [("local", false), ("push", true)] {
        let dest = root.join(label);
        fs::create_dir_all(&dest).unwrap();
        // An existing file with a mode of its own, which -r without -p leaves alone.
        fs::write(dest.join("private"), b"older").unwrap();
        chmod(&dest.join("private"), 0o640);
        let mut args = vec!["-rt".to_string()];
        if remote {
            args.push("-e".into());
            args.push(fakessh().display().to_string());
            args.push(format!("--rsync-path={}", xs_rs().display()));
            args.push(format!("{}/", source.display()));
            args.push(format!("fake:{}/", dest.display()));
        } else {
            args.push(format!("{}/", source.display()));
            args.push(format!("{}/", dest.display()));
        }
        run(&args);
        assert_eq!(mode(&dest.join("plain")), 0o640, "{label}: 0644 & ~027");
        assert_eq!(mode(&dest.join("exec.sh")), 0o750, "{label}: the execute bit survives");
        assert_eq!(mode(&dest.join("large")), 0o750, "{label}");
        assert_eq!(mode(&dest.join("setuid")), 0o750, "{label}: no set-id bit without -p");
        assert_eq!(mode(&dest.join("private")), 0o640, "{label}: an existing file keeps its mode");
        assert_eq!(fs::read(dest.join("private")).unwrap(), b"private", "{label}");
        assert_eq!(mode(&dest.join("ro_dir")), 0o550, "{label}: 0555 & ~027");
        assert_eq!(mode(&dest.join("ro_dir/inside")), 0o440, "{label}");
        assert_eq!(mode(&dest.join("sticky")), 0o750, "{label}: no sticky bit without -p");
        chmod(&dest.join("ro_dir"), 0o755);
    }
    chmod(&source.join("ro_dir"), 0o755);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn with_perms_the_source_mode_is_copied_whole() {
    let root = temp_root("perms");
    let source = root.join("source");
    make_source(&source);
    let dest = root.join("dest");
    run(&["-a".into(), format!("{}/", source.display()), format!("{}/", dest.display())]);
    assert_eq!(mode(&dest.join("plain")), 0o644);
    assert_eq!(mode(&dest.join("setuid")), 0o4755);
    assert_eq!(mode(&dest.join("sticky")), 0o1777);
    assert_eq!(mode(&dest.join("ro_dir")), 0o555);
    chmod(&dest.join("ro_dir"), 0o755);
    chmod(&source.join("ro_dir"), 0o755);
    let _ = fs::remove_dir_all(&root);
}
