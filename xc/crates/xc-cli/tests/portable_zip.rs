#![cfg(feature = "libarchive")]
use std::fs::{self, File};
use std::io::Write;
use std::path::Path;
use std::process::{Command, Output};

const XC: &str = env!("CARGO_BIN_EXE_xc");
fn run(root: &Path, args: &[&str]) -> Output {
    let result = Command::new(XC)
        .current_dir(root)
        .args(args)
        .output()
        .unwrap();
    assert!(result.status.success(), "{args:?}: {result:?}");
    result
}

#[test]
fn reads_upstream_macos_metadata_and_dos_zip_fixtures() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(
        root.join("mac.zip"),
        include_bytes!("fixtures/zip-mac-metadata.zip"),
    )
    .unwrap();
    fs::write(
        root.join("dos.zip"),
        include_bytes!("fixtures/zip-msdos.zip"),
    )
    .unwrap();
    run(root, &["extract", "mac.zip", "-C", "mac"]);
    assert_eq!(fs::read(root.join("mac/file3")).unwrap(), b"abcdefg\n");
    assert!(!root.join("mac/__MACOSX").exists());
    run(root, &["extract", "dos.zip", "-C", "dos"]);
    assert!(root.join("dos/ghi").is_dir());
    assert_eq!(fs::read(root.join("dos/def/foo")).unwrap(), b"");
}
#[test]
fn macos_zip_metadata_is_opt_in_and_does_not_change_the_default_layout() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let mut writer = zip::ZipWriter::new(File::create(root.join("desktop.zip")).unwrap());
    for entry in [
        "project/readme",
        "__MACOSX/project/._readme",
        "project/._readme",
        "project/.DS_Store",
    ] {
        writer
            .start_file(entry, zip::write::SimpleFileOptions::default())
            .unwrap();
        writer.write_all(b"data").unwrap();
    }
    writer.finish().unwrap();
    run(root, &["extract", "desktop.zip"]);
    assert!(root.join("project/readme").exists());
    assert!(!root.join("desktop").exists());
    assert!(!root.join("__MACOSX").exists());
    assert!(!root.join("project/._readme").exists());
    assert!(!root.join("project/.DS_Store").exists());
    run(
        root,
        &[
            "extract",
            "desktop.zip",
            "--keep-mac-metadata",
            "-C",
            "full",
        ],
    );
    assert!(root.join("full/__MACOSX/project/._readme").exists());
    assert!(root.join("full/project/.DS_Store").exists());
}
#[test]
fn windows_zip_names_are_unique_safe_and_utf8() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir(root.join("src")).unwrap();
    for name in [
        "CON",
        "con.",
        "café.txt",
        "a:b",
        "trail.",
        ".DS_Store",
        "LPT2.txt",
    ] {
        fs::write(root.join("src").join(name), name).unwrap();
    }
    let nested = root.join("src").join("x".repeat(140)).join("y".repeat(140));
    fs::create_dir_all(&nested).unwrap();
    fs::write(nested.join("long.txt"), b"data").unwrap();
    let output = run(
        root,
        &["create", "win.zip", "src", "--for", "windows", "--verify"],
    );
    assert!(String::from_utf8_lossy(&output.stderr).contains("exceed 260"));
    let mut archive = zip::ZipArchive::new(File::open(root.join("win.zip")).unwrap()).unwrap();
    let mut names = std::collections::HashSet::new();
    for i in 0..archive.len() {
        let f = archive.by_index(i).unwrap();
        let full_name = f.name().unwrap();
        let name = full_name.trim_end_matches('/');
        assert!(std::str::from_utf8(f.name_raw()).is_ok());
        assert!(f.extra_data().is_none_or(|data| data.is_empty()));
        assert!(names.insert(name.to_ascii_lowercase()), "collision: {name}");
        for part in name.split('/') {
            let stem = part.split('.').next().unwrap().to_ascii_uppercase();
            assert!(!matches!(stem.as_str(), "CON" | "LPT2"));
            assert!(!part.contains(':') && !part.ends_with(['.', ' ']));
            assert_ne!(part, ".DS_Store");
        }
    }
    for expected in ["src/café.txt", "src/a_b", "src/_lpt2.txt"] {
        assert!(names.contains(expected), "{names:?}");
    }
    let bytes = fs::read(root.join("win.zip")).unwrap();
    assert!(
        bytes
            .windows(46)
            .any(|header| header.starts_with(b"PK\x01\x02") && header[9] & 8 != 0)
    );
    run(root, &["create", "ordinary.zip", "src"]);
    assert!(
        !String::from_utf8_lossy(&run(root, &["list", "ordinary.zip"]).stdout)
            .contains(".DS_Store")
    );
    run(root, &["create", "all.zip", "src", "--keep-mac-metadata"]);
    assert!(String::from_utf8_lossy(&run(root, &["list", "all.zip"]).stdout).contains(".DS_Store"));
}

/// `ditto` is what Finder's Compress uses, with these options.
#[cfg(target_os = "macos")]
#[test]
fn zips_from_finder_and_for_the_mac_open_cleanly() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let run = |program: &str, args: &[&str]| {
        let output = std::process::Command::new(program)
            .args(args)
            .current_dir(root)
            .output()
            .unwrap();
        let err = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{program} {args:?}: {err}");
    };
    let names = |folder: &str| {
        let mut names: Vec<_> = std::fs::read_dir(root.join(folder))
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    };
    std::fs::create_dir_all(root.join("Photos")).unwrap();
    for name in ["a.txt", "ü 日本.txt", ".DS_Store"] {
        std::fs::write(root.join("Photos").join(name), name).unwrap();
    }
    run(
        "xattr",
        &["-w", "user.note", "kept by Finder", "Photos/a.txt"],
    );
    let xc = env!("CARGO_BIN_EXE_xc");

    run(
        "ditto",
        &[
            "-c",
            "-k",
            "--sequesterRsrc",
            "--keepParent",
            "Photos",
            "finder.zip",
        ],
    );
    run(xc, &["extract", "finder.zip", "-C", "out"]);
    assert_eq!(names("out"), ["Photos"]);
    assert_eq!(names("out/Photos").len(), 2, "{:?}", names("out/Photos"));

    for target in ["mac", "windows"] {
        let (zip, out) = (format!("{target}.zip"), format!("from-{target}"));
        run(xc, &["create", &zip, "Photos", "--for", target]);
        run("ditto", &["-x", "-k", &zip, &out]);
        assert_eq!(names(&out), ["Photos"]);
        assert_eq!(names(&format!("{out}/Photos")).len(), 2);
    }
}
