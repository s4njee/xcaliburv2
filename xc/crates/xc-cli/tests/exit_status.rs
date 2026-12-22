//! What each exit status of `xc` means (SCR-1). `src/exit.rs` checks the documented table, and
//! `trusted_signers.rs` and `cli.rs` cover the signer statuses and interrupts.

use std::fs;
use std::path::Path;
use std::process::Command;

const XC: &str = env!("CARGO_BIN_EXE_xc");

fn status(root: &Path, args: &[&str]) -> i32 {
    Command::new(XC)
        .current_dir(root)
        .env("LC_ALL", "C")
        .env("XDG_CACHE_HOME", root.join("cache"))
        .args(args)
        .output()
        .unwrap()
        .status
        .code()
        .unwrap()
}

#[test]
fn failures_have_the_documented_status() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    fs::create_dir(root.join("p")).unwrap();
    fs::write(root.join("p/a.txt"), "contents").unwrap();
    fs::write(root.join("text"), "not an archive\n").unwrap();
    for archive in ["p.tar", "p.tar.gz"] {
        assert_eq!(status(root, &["create", archive, "p"]), 0);
    }
    assert_eq!(status(root, &["compress", "text", "-o", "text.zst"]), 0);
    let whole = fs::read(root.join("p.tar.gz")).unwrap();
    fs::write(root.join("cut.tar.gz"), &whole[..whole.len() / 2]).unwrap();
    fs::create_dir(root.join("full")).unwrap();
    assert_eq!(status(root, &["extract", "p.tar.gz", "-C", "full"]), 0);
    std::os::unix::fs::symlink("missing", root.join("p/special")).unwrap();
    let socket = std::os::unix::net::UnixListener::bind(root.join("p/socket"));

    let cases: &[(i32, &[&str])] = &[
        (2, &["create"]),
        (2, &["create", "new.tar", "p", "--level", "99"]),
        (2, &["create", "new.unknown", "p"]),
        (3, &["list", "missing.tar"]),
        (3, &["extract", "missing.tar"]),
        (3, &["info", "missing.tar"]),
        (3, &["test", "missing.tar"]),
        (3, &["test", "p.tar.gz", "p/missing"]),
        (3, &["create", "new.tar", "missing"]),
        (3, &["compress", "missing"]),
        (3, &["convert", "missing.tar", "new.tar"]),
        (3, &["cat", "p.tar.gz", "p/missing"]),
        (3, &["extract", "p.tar.gz", "-C", "out", "p/missing"]),
        (3, &["rm", "p.tar", "p/missing"]),
        (3, &["mv", "p.tar", "p/missing", "q"]),
        (4, &["list", "text"]),
        (4, &["info", "text"]),
        (4, &["decompress", "text", "-o", "new"]),
        (5, &["list", "cut.tar.gz"]),
        (5, &["test", "cut.tar.gz"]),
        (5, &["extract", "cut.tar.gz", "-C", "out"]),
        (6, &["create", "p.tar", "p"]),
        (6, &["compress", "text", "-o", "text.zst"]),
        (6, &["extract", "p.tar.gz", "-C", "full"]),
        (
            6,
            &["extract", "p.tar.gz", "-C", "out", "--max-entries", "1"],
        ),
        (1, &["grep", "absent", "p.tar.gz"]),
    ];
    let wrong: Vec<_> = cases
        .iter()
        .map(|(want, args)| (want, status(root, args), args))
        .filter(|(want, got, _)| **want != *got)
        .collect();
    assert!(wrong.is_empty(), "(want, got, command): {wrong:#?}");
    // Some systems limit a socket's path length, so it may not exist.
    if socket.is_ok() {
        assert_eq!(status(root, &["create", "s.tar", "p", "--strict"]), 7);
    }
}
