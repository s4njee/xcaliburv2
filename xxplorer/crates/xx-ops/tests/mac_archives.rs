//! Mac metadata in zips (MAC-Z2) and the quarantine mark (MAC-Z3), checked against what macOS's
//! own `ditto` writes and reads, and against `codesign` for an extracted app.
#![cfg(target_os = "macos")]

use std::fs;
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use xx_ops::JobControl;
use xx_ops::archive::{self, Format, MacMetadata, Progress, ReadOptions};

fn quiet(_: Progress) -> io::Result<()> {
    Ok(())
}

fn run(command: &mut Command) -> String {
    let out = command.output().unwrap();
    assert!(
        out.status.success(),
        "{command:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

/// The attribute `name` of `path` in hex, or None.
fn attribute(path: &Path, name: &str) -> Option<String> {
    let out = Command::new("xattr")
        .args(["-s", "-p", "-x", name])
        .arg(path)
        .output()
        .unwrap();
    out.status.success().then(|| {
        String::from_utf8_lossy(&out.stdout)
            .split_whitespace()
            .collect::<String>()
            .to_lowercase()
    })
}

fn set(path: &Path, name: &str, hex: &str) {
    run(Command::new("xattr")
        .args(["-s", "-w", "-x", name, hex])
        .arg(path));
}

const NOTE: &str = "com.example.note";
const NOTE_HEX: &str = "68656c6c6f00ff";
const TAGS: &str = "com.apple.metadata:_kMDItemUserTags";
// A real resource fork's minimum: macOS rejects shorter ones.
fn fork_hex() -> String {
    let mut fork = vec![0u8; 286];
    fork[3] = 0x10;
    fork[7] = 0x10;
    fork.iter().map(|b| format!("{b:02x}")).collect()
}

/// `src/` with attributes on a file, a read-only file, a folder and a link, a resource fork,
/// and Finder files.
fn tree(root: &Path) -> PathBuf {
    let src = root.join("src");
    fs::create_dir_all(src.join("folder")).unwrap();
    fs::write(src.join("note.txt"), b"note").unwrap();
    fs::write(src.join("folder/locked.txt"), b"locked").unwrap();
    std::os::unix::fs::symlink("note.txt", src.join("link")).unwrap();
    set(&src.join("note.txt"), NOTE, NOTE_HEX);
    set(&src.join("note.txt"), "com.apple.ResourceFork", &fork_hex());
    set(&src.join("folder"), TAGS, "62706c6973743030");
    set(&src.join("folder/locked.txt"), NOTE, NOTE_HEX);
    fs::set_permissions(
        src.join("folder/locked.txt"),
        fs::Permissions::from_mode(0o444),
    )
    .unwrap();
    src
}

fn check_tree(src: &Path) {
    assert_eq!(
        attribute(&src.join("note.txt"), NOTE).as_deref(),
        Some(NOTE_HEX)
    );
    assert_eq!(
        attribute(&src.join("note.txt"), "com.apple.ResourceFork"),
        Some(fork_hex())
    );
    assert_eq!(
        attribute(&src.join("folder"), TAGS).as_deref(),
        Some("62706c6973743030")
    );
    assert_eq!(
        attribute(&src.join("folder/locked.txt"), NOTE).as_deref(),
        Some(NOTE_HEX)
    );
    let mode = fs::metadata(src.join("folder/locked.txt"))
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o444, "the read-only file stays read-only");
}

/// Names in a zip, as `zipinfo -1` lists them.
fn names(zip: &Path) -> Vec<String> {
    run(Command::new("zipinfo").arg("-1").arg(zip))
        .lines()
        .map(str::to_owned)
        .collect()
}

#[test]
fn finders_zip_extracts_with_its_metadata_and_no_macosx_folder() {
    let dir = tempfile::tempdir().unwrap();
    let src = tree(dir.path());
    let zip = dir.path().join("finder.zip");
    // What Finder's Compress runs.
    run(Command::new("ditto")
        .args(["-c", "-k", "--sequesterRsrc", "--keepParent"])
        .arg(&src)
        .arg(&zip));
    assert!(names(&zip).iter().any(|n| n.starts_with("__MACOSX/")));
    let out = dir.path().join("out");
    archive::extract(&zip, &out, &JobControl::default(), quiet).unwrap();
    assert!(!out.join("__MACOSX").exists());
    check_tree(&out.join("src"));
    assert!(!out.join("src/._note.txt").exists());

    // Extract Selected brings a chosen item's metadata with it.
    let some = dir.path().join("some");
    let options = ReadOptions {
        only: vec![PathBuf::from("src/note.txt")],
        ..ReadOptions::default()
    };
    archive::extract_with(&zip, &some, &options, &JobControl::default(), quiet).unwrap();
    assert!(!some.join("__MACOSX").exists());
    assert_eq!(
        attribute(&some.join("src/note.txt"), NOTE).as_deref(),
        Some(NOTE_HEX)
    );
}

#[test]
fn a_zip_that_keeps_mac_metadata_reads_back_in_ditto() {
    let dir = tempfile::tempdir().unwrap();
    let src = tree(dir.path());
    let zip = dir.path().join("kept.zip");
    archive::compress_with(
        std::slice::from_ref(&src),
        &zip,
        Format::Zip,
        MacMetadata::Keep,
        &JobControl::default(),
        quiet,
    )
    .unwrap();
    let listed = names(&zip);
    assert!(
        listed.contains(&"__MACOSX/src/._note.txt".to_owned()),
        "{listed:?}"
    );
    assert!(
        listed.contains(&"__MACOSX/src/._folder".to_owned()),
        "{listed:?}"
    );
    let out = dir.path().join("ditto");
    run(Command::new("ditto").args(["-x", "-k"]).arg(&zip).arg(&out));
    check_tree(&out.join("src"));
    // And through xxplorer's own extraction.
    let ours = dir.path().join("ours");
    archive::extract(&zip, &ours, &JobControl::default(), quiet).unwrap();
    check_tree(&ours.join("src"));
}

#[test]
fn a_zip_for_other_systems_has_no_mac_files() {
    let dir = tempfile::tempdir().unwrap();
    let src = tree(dir.path());
    fs::write(src.join(".DS_Store"), b"Bud1").unwrap();
    // A `._` file on disk, as macOS writes beside items on an exFAT drive.
    let raw = dir.path().join("raw.zip");
    run(Command::new("ditto")
        .args(["-c", "-k", "--sequesterRsrc"])
        .arg(src.join("note.txt"))
        .arg(&raw));
    let unpacked = dir.path().join("unpacked");
    run(Command::new("unzip")
        .arg("-q")
        .arg(&raw)
        .arg("-d")
        .arg(&unpacked));
    fs::copy(unpacked.join("__MACOSX/._note.txt"), src.join("._note.txt")).unwrap();
    // A file that only looks like one by name is a file.
    fs::write(src.join("._plain"), b"not metadata").unwrap();
    let zip = dir.path().join("clean.zip");
    archive::compress_with(
        std::slice::from_ref(&src),
        &zip,
        Format::Zip,
        MacMetadata::Clean,
        &JobControl::default(),
        quiet,
    )
    .unwrap();
    let listed = names(&zip);
    assert!(
        !listed.iter().any(|n| n.contains("__MACOSX")
            || n.ends_with(".DS_Store")
            || n.ends_with("._note.txt")),
        "{listed:?}"
    );
    assert!(listed.contains(&"src/._plain".to_owned()), "{listed:?}");
    assert!(listed.contains(&"src/note.txt".to_owned()), "{listed:?}");
}

#[test]
fn everything_extracted_from_a_downloaded_archive_is_marked_downloaded() {
    let dir = tempfile::tempdir().unwrap();
    let src = tree(dir.path());
    let zip = dir.path().join("download.zip");
    run(Command::new("ditto")
        .args(["-c", "-k", "--sequesterRsrc", "--keepParent"])
        .arg(&src)
        .arg(&zip));
    let mark = "0083;6760b0a5;Safari;8C3B2B2E-6A1E-4C51-9D0C-0F5F8D7A1B11";
    run(Command::new("xattr")
        .args(["-w", "com.apple.quarantine", mark])
        .arg(&zip));
    let out = dir.path().join("out");
    archive::extract(&zip, &out, &JobControl::default(), quiet).unwrap();
    let hex: String = mark.bytes().map(|b| format!("{b:02x}")).collect();
    for item in [
        "",
        "src",
        "src/note.txt",
        "src/folder",
        "src/folder/locked.txt",
    ] {
        assert_eq!(
            attribute(&out.join(item), "com.apple.quarantine").as_deref(),
            Some(hex.as_str()),
            "{item}"
        );
    }
    // The folded-back metadata is there too.
    check_tree(&out.join("src"));

    // A .gz holds one file, which is marked as well.
    let gz = dir.path().join("note.txt.gz");
    run(Command::new("sh").arg("-c").arg(format!(
        "gzip -c '{}' > '{}'",
        src.join("note.txt").display(),
        gz.display()
    )));
    run(Command::new("xattr")
        .args(["-w", "com.apple.quarantine", mark])
        .arg(&gz));
    let single = dir.path().join("single.txt");
    archive::extract(&gz, &single, &JobControl::default(), quiet).unwrap();
    assert_eq!(
        attribute(&single, "com.apple.quarantine").as_deref(),
        Some(hex.as_str())
    );

    // An archive that wasn't downloaded marks nothing.
    run(Command::new("xattr")
        .args(["-d", "com.apple.quarantine"])
        .arg(&zip));
    let plain = dir.path().join("plain");
    archive::extract(&zip, &plain, &JobControl::default(), quiet).unwrap();
    assert_eq!(
        attribute(&plain.join("src/note.txt"), "com.apple.quarantine"),
        None
    );
}

#[test]
fn an_app_zipped_by_finder_extracts_with_a_valid_signature() {
    // An app of our own, signed ad hoc: system apps verify only where they're installed.
    let dir = tempfile::tempdir().unwrap();
    let app = dir.path().join("Tiny.app");
    let contents = app.join("Contents");
    fs::create_dir_all(contents.join("MacOS")).unwrap();
    fs::create_dir_all(contents.join("Resources")).unwrap();
    fs::write(
        contents.join("Info.plist"),
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleExecutable</key><string>Tiny</string>
<key>CFBundleIdentifier</key><string>org.xxplorer.test.tiny</string>
<key>CFBundlePackageType</key><string>APPL</string>
</dict></plist>
"#,
    )
    .unwrap();
    fs::copy("/usr/bin/true", contents.join("MacOS/Tiny")).unwrap();
    fs::write(contents.join("Resources/words.txt"), b"words").unwrap();
    std::os::unix::fs::symlink("words.txt", contents.join("Resources/link.txt")).unwrap();
    set(&contents.join("Resources/words.txt"), NOTE, NOTE_HEX);
    run(Command::new("codesign")
        .args(["--force", "--sign", "-", "--deep"])
        .arg(&app));
    let zip = dir.path().join("Tiny.zip");
    run(Command::new("ditto")
        .args(["-c", "-k", "--sequesterRsrc", "--keepParent"])
        .arg(&app)
        .arg(&zip));
    let out = dir.path().join("out");
    archive::extract(&zip, &out, &JobControl::default(), quiet).unwrap();
    run(Command::new("codesign")
        .args(["--verify", "--deep", "--strict"])
        .arg(out.join("Tiny.app")));
    let mode = fs::metadata(out.join("Tiny.app/Contents/MacOS/Tiny"))
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o111, 0o111, "the program stays executable");
}

#[test]
fn tars_with_mac_metadata_extract_with_it() {
    let dir = tempfile::tempdir().unwrap();
    let src = tree(dir.path());
    // macOS's tar keeps attributes in pax headers; with --mac-metadata, as AppleDouble there.
    for (name, flags) in [("pax.tar", &[][..]), ("mac.tar", &["--mac-metadata"][..])] {
        let tar = dir.path().join(name);
        run(Command::new("/usr/bin/tar")
            .args(flags)
            .arg("-cf")
            .arg(&tar)
            .arg("-C")
            .arg(dir.path())
            .arg("src"));
        let out = dir.path().join(format!("out-{name}"));
        archive::extract(&tar, &out, &JobControl::default(), quiet).unwrap();
        check_tree(&out.join("src"));
    }

    // Older tools put a "._" member just before the item.
    let raw = dir.path().join("raw.zip");
    run(Command::new("ditto")
        .args(["-c", "-k", "--sequesterRsrc"])
        .arg(src.join("note.txt"))
        .arg(&raw));
    let unpacked = dir.path().join("unpacked");
    run(Command::new("unzip")
        .arg("-q")
        .arg(&raw)
        .arg("-d")
        .arg(&unpacked));
    let sidecar = fs::read(unpacked.join("__MACOSX/._note.txt")).unwrap();
    let tar = dir.path().join("beside.tar");
    let mut builder = tar::Builder::new(fs::File::create(&tar).unwrap());
    for (path, data) in [
        ("src/._note.txt", &sidecar[..]),
        ("src/note.txt", &b"note"[..]),
        ("src/._plain", &b"not metadata"[..]),
    ] {
        let mut header = tar::Header::new_ustar();
        header.set_size(data.len() as u64);
        header.set_mode(0o644);
        header.set_cksum();
        builder.append_data(&mut header, path, data).unwrap();
    }
    builder.finish().unwrap();
    drop(builder);
    let out = dir.path().join("out-beside");
    archive::extract(&tar, &out, &JobControl::default(), quiet).unwrap();
    assert_eq!(
        attribute(&out.join("src/note.txt"), NOTE).as_deref(),
        Some(NOTE_HEX)
    );
    assert!(!out.join("src/._note.txt").exists());
    assert_eq!(fs::read(out.join("src/._plain")).unwrap(), b"not metadata");

    // `zip` run on an exFAT drive, where macOS keeps attributes in "._" files beside items.
    let zip_path = dir.path().join("beside.zip");
    let mut zip = zip::ZipWriter::new(fs::File::create(&zip_path).unwrap());
    for (path, data) in [
        ("src/note.txt", &b"note"[..]),
        ("src/._note.txt", &sidecar[..]),
        ("src/._plain", &b"not metadata"[..]),
    ] {
        zip.start_file(path, zip::write::SimpleFileOptions::default())
            .unwrap();
        io::Write::write_all(&mut zip, data).unwrap();
    }
    zip.finish().unwrap();
    let out = dir.path().join("out-beside-zip");
    archive::extract(&zip_path, &out, &JobControl::default(), quiet).unwrap();
    assert_eq!(
        attribute(&out.join("src/note.txt"), NOTE).as_deref(),
        Some(NOTE_HEX)
    );
    assert!(!out.join("src/._note.txt").exists());
    assert_eq!(fs::read(out.join("src/._plain")).unwrap(), b"not metadata");
}

/// MAC-Z4: Apple Archive and installer packages go to macOS's own tools.
#[test]
fn apple_archives_and_packages_extract_with_macos_tools() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("src");
    fs::create_dir_all(src.join("inner")).unwrap();
    fs::write(src.join("inner/a.txt"), b"apple").unwrap();
    let notes = |archive: &Path, out: &Path| {
        let mut lines = Vec::new();
        let result = archive::extract(archive, out, &JobControl::default(), |p| {
            lines.push(format!("{p:?}"));
            Ok(())
        });
        (result, lines.join("\n"))
    };

    let aar = dir.path().join("t.aar");
    run(Command::new("aa")
        .args(["archive", "-d"])
        .arg(&src)
        .arg("-o")
        .arg(&aar));
    let out = dir.path().join("aar");
    let (result, lines) = notes(&aar, &out);
    result.unwrap();
    assert_eq!(
        fs::read(out.join("inner/a.txt")).unwrap(),
        b"apple",
        "{lines}"
    );
    assert!(lines.contains("Apple Archive"), "{lines}");

    let pkg = dir.path().join("t.pkg");
    run(Command::new("pkgbuild")
        .arg("--root")
        .arg(&src)
        .args(["--identifier", "org.xxplorer.test.z4", "--version", "1"])
        .arg(&pkg));
    let out = dir.path().join("pkg");
    let (result, lines) = notes(&pkg, &out);
    result.unwrap();
    // The payload is unpacked, not left as a compressed member.
    assert_eq!(
        fs::read(out.join("Payload/inner/a.txt")).unwrap(),
        b"apple",
        "{lines}"
    );
    assert!(lines.contains("isn't signed"), "{lines}");

    // A damaged package publishes nothing.
    let bytes = fs::read(&pkg).unwrap();
    let broken = dir.path().join("broken.pkg");
    fs::write(&broken, &bytes[..bytes.len() / 3]).unwrap();
    let out = dir.path().join("broken");
    let (result, lines) = notes(&broken, &out);
    assert!(result.is_err(), "{lines}");
    assert!(!out.exists());
}
