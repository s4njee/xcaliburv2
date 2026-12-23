//! `xc test` on damaged archives (backlog VER-1).
#![cfg(feature = "libarchive")]
use std::fs;
use std::path::Path;
use std::process::{Command, Output};

fn xc(root: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_xc"))
        .current_dir(root)
        .env("XDG_CACHE_HOME", root.join("cache"))
        .arg("--no-config")
        .args(args)
        .output()
        .unwrap()
}

/// Files that compress, or that ZIP keeps as they are.
fn sources(root: &Path, compressible: bool) {
    fs::create_dir(root.join("t")).unwrap();
    let mut state = 1u32;
    for n in 0..6 {
        let data: Vec<u8> = (0..20_000u32)
            .map(|at| {
                state = state.wrapping_mul(1_103_515_245).wrapping_add(12_345);
                if compressible {
                    b'a' + ((at / 7 + n) % 23) as u8 + (state >> 30) as u8
                } else {
                    (state >> 16) as u8
                }
            })
            .collect();
        fs::write(root.join(format!("t/m{n}")), data).unwrap();
    }
}

/// Overwrite a few bytes shortly after the first copy of `name`, which is in its local header.
fn damage(root: &Path, archive: &str, name: &str, by: usize) {
    let path = root.join(archive);
    let mut bytes = fs::read(&path).unwrap();
    let at = bytes
        .windows(name.len())
        .position(|window| window == name.as_bytes())
        .unwrap();
    for byte in &mut bytes[at + by..at + by + 8] {
        *byte ^= 0xff;
    }
    fs::write(path, bytes).unwrap();
}

fn check_two_damaged(root: &Path, archive: &str) {
    let result = xc(root, &["test", archive]);
    let stderr = String::from_utf8_lossy(&result.stderr);
    assert_eq!(result.status.code(), Some(5), "{result:?}");
    let named: Vec<_> = (0..6)
        .filter(|n| stderr.contains(&format!("archive member t/m{n}:")))
        .collect();
    assert_eq!(named, [1, 4], "{stderr}");
    assert!(
        stderr.contains(&format!("xc: {archive}: 2 members are damaged\n")),
        "{stderr}"
    );
    // Only what was asked for counts.
    let good = xc(root, &["test", archive, "t/m2", "t/m5"]);
    assert!(good.status.success(), "{good:?}");
    let one = xc(root, &["test", archive, "t/m4", "t/m5"]);
    assert_eq!(one.status.code(), Some(5));
    let stderr = String::from_utf8_lossy(&one.stderr);
    assert!(
        stderr.contains("archive member t/m4") && !stderr.contains("members are damaged"),
        "{stderr}"
    );
}

#[test]
fn a_damaged_zip_names_every_damaged_member() {
    // Damaged compressed data ends libarchive's visit. A wrong checksum does not.
    for compressible in [true, false] {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        sources(root, compressible);
        assert!(xc(root, &["create", "a.zip", "t"]).status.success());
        assert!(xc(root, &["test", "a.zip"]).status.success());
        for name in ["t/m1", "t/m4"] {
            damage(root, "a.zip", name, 60);
        }
        check_two_damaged(root, "a.zip");
    }
}

#[test]
fn a_broken_stream_says_that_the_rest_was_not_checked() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    sources(root, false);
    assert!(xc(root, &["create", "a.tar.gz", "t"]).status.success());
    let bytes = fs::read(root.join("a.tar.gz")).unwrap();
    fs::write(root.join("cut.tar.gz"), &bytes[..bytes.len() / 2]).unwrap();
    let result = xc(root, &["test", "cut.tar.gz"]);
    assert_eq!(result.status.code(), Some(5), "{result:?}");
    assert_eq!(
        String::from_utf8_lossy(&result.stderr)
            .matches("archive member t/m")
            .count(),
        1,
        "{result:?}"
    );
    assert!(
        String::from_utf8_lossy(&result.stderr)
            .contains("the members after this one could not be checked"),
        "{result:?}"
    );
}
