//! `xc sum` (VER-4, CR1.4), against the programs that make the same checksums.

use std::fs;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Output, Stdio};

fn xc(root: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_xc"))
        .current_dir(root)
        .arg("--no-config")
        .args(args)
        .output()
        .unwrap()
}

fn ok(root: &Path, args: &[&str]) -> String {
    let output = xc(root, args);
    assert!(output.status.success(), "{args:?}: {output:?}");
    String::from_utf8(output.stdout).unwrap()
}

fn tree(root: &Path) {
    fs::create_dir_all(root.join("p/sub")).unwrap();
    fs::write(root.join("p/abc"), "abc").unwrap();
    fs::write(root.join("p/empty"), "").unwrap();
    fs::write(root.join("p/sub/large"), vec![7; 3 << 20]).unwrap();
    fs::write(root.join("p/sub/a \\ b\nc"), "odd name").unwrap();
    std::os::unix::fs::symlink("abc", root.join("p/link")).unwrap();
}

/// Whether `tool -c` accepts `sums` for the files below `root`. None without the tool.
fn check(root: &Path, tool: &str, sums: &str) -> Option<bool> {
    let child = Command::new(tool)
        .current_dir(root)
        .args(["-c", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
    let mut child = match child {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            let required = std::env::var_os("XC_REQUIRE_MANIFEST_EXPORT_TOOLS");
            assert!(required.is_none_or(|v| v != "1"), "the test needs {tool}");
            return None;
        }
        child => child.unwrap(),
    };
    let mut input = child.stdin.take().unwrap();
    input.write_all(sums.as_bytes()).unwrap();
    drop(input);
    Some(child.wait().unwrap().success())
}

#[test]
fn other_programs_accept_the_checksums() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    tree(root);
    for archive in ["a.tar.zst", "a.zip"] {
        ok(root, &["create", archive, "p"]);
        for (hash, tool) in [
            ("sha256", "sha256sum"),
            ("sha512", "sha512sum"),
            ("blake3", "b3sum"),
        ] {
            let sums = ok(root, &["sum", archive, "--hash", hash]);
            assert_eq!(sums.lines().count(), 4, "{sums}");
            if check(root, tool, &sums).is_some_and(|accepted| !accepted) {
                panic!("{tool} refuses {sums}");
            }
            let wrong = sums.replacen(&sums[..8], "00000000", 1);
            assert_ne!(check(root, tool, &wrong), Some(true), "{tool}");
        }
    }
}

/// Published values: FIPS 180 and 202, the BLAKE3 test vectors, and the CRC-32 of zlib.
#[test]
fn known_values() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    tree(root);
    ok(root, &["create", "a.tar.gz", "p"]);
    for (hash, start) in [
        (
            "sha256",
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
        ),
        (
            "sha512",
            "ddaf35a193617abacc417349ae20413112e6fa4e89a97ea20a9eeee64b55d39a",
        ),
        (
            "sha3-256",
            "3a985da74fe225b2045c172d6bd390bd855f086e3e9d525b46bfe24511431532",
        ),
        (
            "blake3",
            "6437b3ac38465133ffb63b75273a8db548c558465d79db03fd359c6cd5bd9d85",
        ),
        ("crc32", "352441c2"),
    ] {
        let sum = ok(root, &["sum", "a.tar.gz", "p/abc", "--hash", hash]);
        assert!(
            sum.starts_with(start) && sum.ends_with("  p/abc\n"),
            "{sum}"
        );
    }
    let empty = ok(root, &["sum", "a.tar.gz", "p/empty", "--hash", "crc32"]);
    assert_eq!(empty, "00000000  p/empty\n");
    // The ZIP has the CRC-32 that its writer computed.
    ok(root, &["create", "a.zip", "p"]);
    let list = ok(root, &["list", "a.zip", "--json"]);
    let stored: u32 = u32::from_str_radix("352441c2", 16).unwrap();
    assert!(
        list.contains(&stored.to_string()) || list.contains("352441c2"),
        "{list}"
    );
}

#[test]
fn members_are_chosen_as_in_other_commands() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    tree(root);
    ok(root, &["create", "a.tar.gz", "p"]);
    let count = |args: &[&str]| {
        ok(root, &[&["sum", "a.tar.gz"], args].concat())
            .lines()
            .count()
    };
    assert_eq!(count(&["p/sub"]), 2);
    assert_eq!(count(&["--glob", "*/abc"]), 1);
    assert_eq!(count(&["--exclude", "sub"]), 2);
    assert!(!xc(root, &["sum", "a.tar.gz", "absent"]).status.success());
    // A symbolic link has no contents of its own.
    assert!(!xc(root, &["sum", "a.tar.gz", "p/link"]).status.success());
}

/// Links and replaced members, which a tar can hold and a folder cannot.
#[test]
fn a_hard_link_has_the_contents_of_its_file_and_the_last_member_counts() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let mut tar = tar::Builder::new(fs::File::create(root.join("a.tar")).unwrap());
    let mut add = |kind, name: &str, link: &str, data: &[u8]| {
        let mut header = tar::Header::new_gnu();
        header.set_entry_type(kind);
        header.set_size(data.len() as u64);
        header.set_mode(0o644);
        if !link.is_empty() {
            header.set_link_name(link).unwrap();
        }
        tar.append_data(&mut header, name, data).unwrap();
    };
    add(tar::EntryType::Regular, "file", "", b"old");
    add(tar::EntryType::Regular, "file", "", b"abc");
    add(tar::EntryType::Link, "link", "file", b"");
    add(tar::EntryType::Link, "second", "link", b"");
    drop(add);
    tar.into_inner().unwrap();
    let sums = ok(root, &["sum", "a.tar", "--hash", "crc32"]);
    assert_eq!(sums, "352441c2  file\n352441c2  link\n352441c2  second\n");
    // Its file is read even when only the link was asked for.
    let link = ok(root, &["sum", "a.tar", "second", "--hash", "crc32"]);
    assert_eq!(link, "352441c2  second\n");
}
