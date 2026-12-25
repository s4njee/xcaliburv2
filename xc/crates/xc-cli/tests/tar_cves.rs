//! The two faults that distributions patched in GNU tar 1.35 (XC-N4): neither program here has them.

use std::fs;
use std::path::Path;
use std::process::{Command, Output};

const XC: &str = env!("CARGO_BIN_EXE_xc");
const XCT: &str = env!("CARGO_BIN_EXE_xct");

fn run(root: &Path, program: &str, args: &[&str]) -> Output {
    Command::new(program)
        .current_dir(root)
        .args(args)
        .output()
        .unwrap()
}

/// A header with any size, which the tar crate wouldn't write for a link.
fn header(name: &str, kind: u8, size: usize, target: &str) -> Vec<u8> {
    let mut block = vec![0; 512];
    let mut put = |at: usize, text: &str| {
        block[at..at + text.len()].copy_from_slice(text.as_bytes());
    };
    put(0, name);
    put(100, if kind == b'5' { "0000755" } else { "0000644" });
    put(108, "0000000");
    put(116, "0000000");
    put(124, &format!("{size:011o}"));
    put(136, "00000000000");
    put(148, "        ");
    put(157, target);
    put(257, "ustar\u{0}00");
    block[156] = kind;
    let sum: u32 = block.iter().map(|&byte| u32::from(byte)).sum();
    block[148..155].copy_from_slice(format!("{sum:06o}\0").as_bytes());
    block
}

fn file(name: &str, data: &str) -> Vec<u8> {
    let mut out = header(name, b'0', data.len(), "");
    out.extend(data.as_bytes());
    out.resize(out.len().next_multiple_of(512), 0);
    out
}

fn archive(root: &Path, name: &str, parts: &[Vec<u8>]) {
    fs::write(root.join(name), [&parts.concat()[..], &[0; 1024]].concat()).unwrap();
}

/// CVE-2026-5704: tar -t skipped the data of a link, device or pipe, and tar -x read it as entries.
#[test]
fn an_entry_hidden_in_the_data_of_a_link_is_neither_listed_nor_extracted() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    for kind in *b"123456" {
        let target = match kind {
            b'1' => "first",
            b'2' => "nowhere",
            _ => "",
        };
        let carrier = if kind == b'5' { "carrier/" } else { "carrier" };
        archive(
            root,
            "a.tar",
            &[
                file("first", "one"),
                header(carrier, kind, 1024, target),
                file("hidden", "injected"),
                file("marker", "two"),
            ],
        );
        for (program, list, extract) in [
            (XC, &["list", "a.tar"][..], &["extract", "a.tar", "-C"][..]),
            (XCT, &["-tf", "a.tar"], &["-xf", "a.tar", "-C"]),
        ] {
            let listed = run(root, program, list);
            assert!(listed.status.success(), "{listed:?}");
            assert_eq!(
                String::from_utf8_lossy(&listed.stdout),
                format!("first\n{carrier}\nmarker\n")
            );
            let out = tempfile::tempdir_in(root).unwrap();
            let out_name = out.path().to_str().unwrap();
            let done = run(root, program, &[extract, &[out_name]].concat());
            // Devices and pipes are refused as a whole.
            assert_eq!(
                done.status.success(),
                matches!(kind, b'1' | b'2' | b'5'),
                "{done:?}"
            );
            assert!(!out.path().join("hidden").exists(), "{}", kind as char);
            assert_eq!(
                out.path().join("marker").exists(),
                done.status.success(),
                "{}",
                kind as char
            );
        }
    }
}

/// CVE-2025-45582: the first archive leaves a link that the second one writes through.
#[test]
fn a_second_archive_does_not_write_through_a_link_that_leads_outside() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    archive(root, "one.tar", &[header("x", b'2', 0, "../outside")]);
    archive(root, "two.tar", &[file("x/file", "changed")]);
    fs::create_dir(root.join("outside")).unwrap();
    fs::write(root.join("outside/file"), "kept").unwrap();
    let plain: &[&str] = &[];
    for (program, first, options) in [
        (XC, "extract", &["--overwrite"][..]),
        (XCT, "-xf", plain),
        (XCT, "-xf", &["--overwrite"]),
        (XCT, "-xf", &["--unlink-first"]),
        (XCT, "-xf", &["--keep-directory-symlink"]),
        (XCT, "-xf", &["--one-top-level=top"]),
    ] {
        // Once with the first archive, and once where something else has made the link.
        for made in [false, true] {
            let out = tempfile::tempdir_in(root).unwrap();
            let out_name = out.path().to_str().unwrap();
            let refused = run(
                root,
                program,
                &[&[first, "one.tar", "-C", out_name], options].concat(),
            );
            assert!(!refused.status.success(), "{options:?}: {refused:?}");
            if made {
                let base = match options {
                    ["--one-top-level=top"] => out.path().join("top"),
                    _ => out.path().to_owned(),
                };
                fs::create_dir_all(&base).unwrap();
                std::os::unix::fs::symlink(root.join("outside"), base.join("x")).unwrap();
            }
            run(
                root,
                program,
                &[&[first, "two.tar", "-C", out_name], options].concat(),
            );
            let kept = fs::read_to_string(root.join("outside/file")).unwrap();
            assert_eq!(kept, "kept", "{options:?}, made: {made}");
        }
    }
}
