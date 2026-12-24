//! ZIPs and 7z archives from a pipe extract as they do from a file (XS-6).

#![cfg_attr(not(feature = "libarchive"), allow(unused_imports))]

use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

const XC: &str = env!("CARGO_BIN_EXE_xc");

fn piped(root: &Path, args: &[&str], input: &[u8]) -> Output {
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
    let _ = child.stdin.take().unwrap().write_all(input);
    child.wait_with_output().unwrap()
}

fn xc(root: &Path, args: &[&str], input: &[u8]) -> Vec<u8> {
    let output = piped(root, args, input);
    assert!(output.status.success(), "{args:?}: {output:?}");
    output.stdout
}

/// Run another archiver. `false` when it is not installed.
fn other(root: &Path, command: &mut Command) -> bool {
    match command.current_dir(root).output() {
        Ok(output) => {
            assert!(output.status.success(), "{command:?}: {output:?}");
            true
        }
        Err(error) => {
            eprintln!("skipped {command:?}: {error}");
            false
        }
    }
}

#[cfg(feature = "libarchive")]
/// Every path below a folder, with its mode, time and contents.
fn tree(folder: &Path) -> BTreeMap<PathBuf, (u32, i64, Vec<u8>)> {
    let mut found = BTreeMap::new();
    let mut folders = vec![folder.to_owned()];
    while let Some(next) = folders.pop() {
        for entry in fs::read_dir(next).unwrap() {
            let path = entry.unwrap().path();
            let metadata = path.symlink_metadata().unwrap();
            let contents = if metadata.is_dir() {
                folders.push(path.clone());
                Vec::new()
            } else if metadata.is_symlink() {
                fs::read_link(&path)
                    .unwrap()
                    .into_os_string()
                    .into_encoded_bytes()
            } else {
                fs::read(&path).unwrap()
            };
            let name = path.strip_prefix(folder).unwrap().to_owned();
            // Links have no time of their own in every format.
            let time = if metadata.is_symlink() {
                0
            } else {
                metadata.mtime()
            };
            found.insert(name, (metadata.mode(), time, contents));
        }
    }
    found
}

#[cfg(feature = "libarchive")]
#[test]
fn a_piped_archive_is_extracted_as_from_a_file() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir_all(root.join("tree/folder")).unwrap();
    fs::write(root.join("tree/text"), "text ".repeat(10_000)).unwrap();
    fs::write(root.join("tree/empty"), "").unwrap();
    fs::write(root.join("tree/folder/run"), "#!/bin/sh\n").unwrap();
    // It looks like a member's header, and is stored as it is.
    fs::write(root.join("tree/inner"), b"PK\x03\x04PK\x07\x08PK\x01\x02").unwrap();
    fs::set_permissions(
        root.join("tree/folder/run"),
        fs::Permissions::from_mode(0o750),
    )
    .unwrap();
    symlink("folder/run", root.join("tree/link")).unwrap();

    let mut archives = Vec::new();
    for name in ["xc.zip", "stored.zip", "xc.7z"] {
        let mut args = vec!["create", name, "tree"];
        if name == "stored.zip" {
            args.push("--level=0");
        }
        xc(root, &args, b"");
        archives.push(name);
    }
    if other(root, Command::new("zip").args(["-qry", "zip.zip", "tree"])) {
        archives.push("zip.zip");
        // Sizes and checksums follow the contents here. zip can't store what does not compress so.
        let script = "zip -q - tree tree/text | cat > streamed.zip";
        other(root, Command::new("sh").args(["-c", script]));
        archives.push("streamed.zip");
    }
    let script = "import sys, zipfile\n\
        class Pipe:\n\
        \x20 def __init__(self, to): self.to = to\n\
        \x20 def write(self, data): return self.to.write(data)\n\
        \x20 def flush(self): self.to.flush()\n\
        with zipfile.ZipFile(Pipe(open('python.zip', 'wb')), 'w') as archive:\n\
        \x20 archive.write('tree')\n\
        \x20 archive.write('tree/text')\n\
        \x20 archive.write('tree/inner')\n";
    if other(root, Command::new("python3").args(["-c", script])) {
        archives.push("python.zip");
    }
    #[cfg(target_os = "macos")]
    {
        // Its __MACOSX folder is left out, also of a pipe.
        fs::write(root.join("marked"), "marked").unwrap();
        other(
            root,
            Command::new("xattr").args(["-w", "user.mark", "1", "marked"]),
        );
        other(
            root,
            Command::new("ditto").args(["-c", "-k", "--sequesterRsrc", "marked", "ditto.zip"]),
        );
        archives.push("ditto.zip");
    }

    for name in archives {
        let archive = fs::read(root.join(name)).unwrap();
        let [from_file, from_pipe] = ["file", "pipe"].map(|kind| format!("{name}.{kind}"));
        xc(root, &["extract", name, "-C", &from_file], b"");
        xc(root, &["extract", "-", "-C", &from_pipe], &archive);
        let expected = tree(&root.join(from_file));
        assert!(!expected.is_empty(), "{name}");
        assert_eq!(tree(&root.join(from_pipe)), expected, "{name}");
        assert_eq!(
            xc(root, &["list", "-"], &archive),
            xc(root, &["list", name], b""),
            "{name}"
        );
        xc(root, &["test", "-"], &archive);

        // What is cut short leaves nothing.
        let cut = piped(
            root,
            &["extract", "-", "-C", "cut"],
            &archive[..archive.len() - 30],
        );
        assert!(!cut.status.success(), "{name}");
        assert!(!root.join("cut").exists(), "{name}");
    }
}

#[test]
fn an_archive_is_read_from_a_named_pipe() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join("file"), "contents").unwrap();
    assert!(other(root, Command::new("mkfifo").arg("pipe")));
    for (name, command) in [
        ("a.zip", "extract"),
        ("a.tar.gz", "extract"),
        ("a.zip", "list"),
        ("a.tar.gz", "test"),
    ] {
        if name.ends_with(".zip") && !cfg!(feature = "libarchive") {
            continue;
        }
        xc(root, &["create", name, "file", "--overwrite"], b"");
        let archive = fs::read(root.join(name)).unwrap();
        let pipe = root.join("pipe");
        let writer = std::thread::spawn(move || {
            // Opening it waits for xc.
            fs::write(pipe, archive).unwrap();
        });
        let into = format!("{name}.d");
        let mut args = vec![command, "pipe"];
        if command == "extract" {
            args.extend(["-C", &into]);
        }
        let output = piped(root, &args, b"");
        assert!(output.status.success(), "{output:?}");
        writer.join().unwrap();
        if command != "extract" {
            continue;
        }
        assert_eq!(fs::read(root.join(into).join("file")).unwrap(), b"contents");
    }
}
