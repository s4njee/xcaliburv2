//! `xc create --files-from`: an archive of exactly the names in a list (XS-4).

use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::fs;
use std::io::Write;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::process::{Command, Output, Stdio};

const XC: &str = env!("CARGO_BIN_EXE_xc");

fn run(root: &Path, args: &[&str], input: &[u8]) -> Output {
    let mut child = Command::new(XC)
        .current_dir(root)
        .env("XDG_CACHE_HOME", root.join("cache"))
        .arg("--no-config")
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // It may end without reading the list.
    let _ = child.stdin.take().unwrap().write_all(input);
    child.wait_with_output().unwrap()
}

fn xc(root: &Path, args: &[&str], input: &[u8]) -> Output {
    let output = run(root, args, input);
    assert!(output.status.success(), "{args:?}: {output:?}");
    output
}

/// The names in an archive, without the / at the end of a folder's.
fn members(root: &Path, archive: &str) -> Vec<Vec<u8>> {
    xc_core::browse::ArchiveIndex::open(root.join(archive))
        .unwrap()
        .entries()
        .map(|entry| {
            let name = entry.raw_name.as_slice();
            name.strip_suffix(b"/").unwrap_or(name).to_vec()
        })
        .collect()
}

fn formats() -> &'static [&'static str] {
    if cfg!(feature = "libarchive") {
        &["a.tar", "a.tar.zst", "a.zip", "a.7z"]
    } else {
        &["a.tar", "a.tar.zst"]
    }
}

#[test]
fn a_list_of_ten_thousand_names_gives_exactly_those() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let mut wanted = BTreeSet::new();
    let mut list = Vec::new();
    for n in 0..10_000 {
        let folder = format!("-d{}", n % 50);
        let name = match n % 4 {
            0 => format!("-{n}"),
            1 => format!("{folder}/two\nlines {n}"),
            2 => format!("{folder}/--{n}"),
            _ => format!("{folder}/plain {n} "),
        };
        fs::create_dir_all(root.join(&folder)).unwrap();
        fs::write(root.join(&name), "").unwrap();
        wanted.insert(name.clone().into_bytes());
        list.extend(name.as_bytes());
        list.push(0);
    }
    // One folder of the fifty, and files that nobody asked for.
    wanted.insert(b"-d1".to_vec());
    list.extend(b"-d1\0");
    fs::write(root.join("-d1/other"), "").unwrap();
    fs::write(root.join("-d1/.DS_Store"), "").unwrap();
    for archive in formats() {
        let options = ["--files-from", "-", "--null", "--no-recursion"];
        xc(root, &[&["create", archive], &options[..]].concat(), &list);
        let found = members(root, archive);
        assert_eq!(found.len(), wanted.len(), "{archive}");
        assert_eq!(found.into_iter().collect::<BTreeSet<_>>(), wanted);
    }
    // The list comes in while the archive goes out.
    let options = ["--files-from", "-", "-0", "--no-recursion"];
    let piped = xc(root, &[&["create", "-"], &options[..]].concat(), &list);
    assert_eq!(piped.stdout, fs::read(root.join("a.tar")).unwrap());
}

#[test]
fn a_list_has_a_name_on_each_line() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    fs::create_dir_all(root.join("in/folder")).unwrap();
    for name in ["folder/a", "folder/b", "c", ".DS_Store"] {
        fs::write(root.join("in").join(name), name).unwrap();
    }
    // Folders with what is in them, as find lists them: each file still goes in once.
    fs::write(root.join("list"), "folder\nfolder/a\n\nfolder/b\n.DS_Store").unwrap();
    for archive in formats() {
        let args = ["create", archive, "c", "-C", "in", "--files-from", "list"];
        xc(root, &args, b"");
        let mut found = members(root, archive);
        found.sort();
        let wanted: [&[u8]; 5] = [b".DS_Store", b"c", b"folder", b"folder/a", b"folder/b"];
        assert_eq!(found, wanted, "{archive}");
    }
    // More likely a mistake than a wish for an empty archive.
    let none = run(root, &["create", "none.tar", "--files-from", "-"], b"\n");
    assert_eq!(none.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&none.stderr).contains("--files-from lists no names"));
    assert!(!root.join("none.tar").exists());
}

#[test]
fn lists_that_make_no_sense_are_refused() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    for name in ["a", "b"] {
        fs::create_dir(root.join(name)).unwrap();
        fs::write(root.join(name).join("same"), name).unwrap();
    }
    let absolute = |name: &str| root.join(name).join("same").into_os_string();
    let both = [absolute("a"), absolute("b")].join(OsStr::new("\n"));
    for (input, options, message) in [
        (&b"a\0b\0"[..], &[][..], "add --null"),
        (b"a/../b", &[], "under a name with .."),
        (both.as_bytes(), &[], "would both be stored as same"),
    ] {
        let args = [&["create", "a.tar", "--files-from", "-"], options].concat();
        let output = run(root, &args, input);
        assert_eq!(output.status.code(), Some(2), "{output:?}");
        let said = String::from_utf8_lossy(&output.stderr);
        assert!(said.contains(message), "{said}");
        assert!(!root.join("a.tar").exists());
    }
    let args = ["create", "a.tar", "--files-from", "-", "--absolute-names"];
    xc(root, &args, both.as_bytes());
    assert_eq!(members(root, "a.tar").len(), 2);
}
