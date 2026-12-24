//! The permissions of the files xc writes (XS-2).

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::Command;

const XC: &str = env!("CARGO_BIN_EXE_xc");

fn xc(root: &Path, umask: libc::mode_t, args: &[&str]) {
    let mut command = Command::new(XC);
    command
        .current_dir(root)
        .env("XDG_CACHE_HOME", root.join("cache"))
        .args(args);
    // SAFETY: umask only changes the child, and is safe between fork and exec.
    unsafe {
        command.pre_exec(move || {
            libc::umask(umask);
            Ok(())
        });
    }
    let output = command.output().unwrap();
    assert!(output.status.success(), "{args:?}: {output:?}");
}

fn mode(path: &Path) -> u32 {
    fs::metadata(path).unwrap().permissions().mode() & 0o7777
}

fn set_mode(path: &Path, mode: u32) {
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
}

#[test]
fn a_new_archive_and_its_sidecars_follow_the_umask() {
    for (umask, expected) in [(0o022, 0o644), (0o027, 0o640), (0o077, 0o600)] {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        fs::write(root.join("a"), "data").unwrap();
        // The archive follows the umask, not its members' permissions.
        set_mode(&root.join("a"), 0o600);
        let mut names = vec!["o.tar", "o.tar.gz", "o.tar.zst"];
        if cfg!(feature = "libarchive") {
            names.extend(["o.zip", "o.7z"]);
        }
        for name in names {
            xc(
                root,
                umask,
                &["create", name, "a", "--checksum", "--manifest"],
            );
            for suffix in ["", ".sha256", ".manifest"] {
                let path = root.join(format!("{name}{suffix}"));
                assert_eq!(mode(&path), expected, "{umask:o} {}", path.display());
            }
        }
        xc(root, umask, &["create", "s.tar", "a", "--split-size", "1M"]);
        assert_eq!(mode(&root.join("s-000.tar")), expected);
    }
}

#[test]
fn replacing_an_archive_keeps_its_permissions() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    fs::write(root.join("a"), "data").unwrap();
    xc(root, 0o022, &["create", "o.tar.zst", "a"]);
    let archive = root.join("o.tar.zst");
    for kept in [0o600, 0o664] {
        set_mode(&archive, kept);
        xc(root, 0o022, &["create", "--overwrite", "o.tar.zst", "a"]);
        assert_eq!(mode(&archive), kept);
        xc(root, 0o022, &["add", "o.tar.zst", "a"]);
        assert_eq!(mode(&archive), kept);
    }
}

#[test]
fn output_made_from_one_private_file_stays_private() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    fs::write(root.join("a"), "data").unwrap();
    for (source, expected) in [
        (0o600, 0o600),
        (0o644, 0o644),
        (0o444, 0o644),
        (0o755, 0o644),
    ] {
        set_mode(&root.join("a"), source);
        xc(root, 0o022, &["compress", "a", "-o", "a.zst"]);
        assert_eq!(mode(&root.join("a.zst")), expected, "{source:o}");
        set_mode(&root.join("a.zst"), source);
        xc(root, 0o022, &["decompress", "a.zst", "-o", "b"]);
        assert_eq!(mode(&root.join("b")), expected, "{source:o}");
        xc(root, 0o022, &["create", "o.tar", "a"]);
        set_mode(&root.join("o.tar"), source);
        xc(root, 0o022, &["convert", "o.tar", "o.tar.gz"]);
        assert_eq!(mode(&root.join("o.tar.gz")), expected, "{source:o}");
        for name in ["a.zst", "b", "o.tar", "o.tar.gz"] {
            fs::remove_file(root.join(name)).unwrap();
        }
    }
}
