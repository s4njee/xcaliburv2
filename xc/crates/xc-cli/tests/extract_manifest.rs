use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::os::unix::fs::{FileExt, MetadataExt};
use std::path::Path;
use std::process::{Command, Output, Stdio};

fn command(root: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_xc"));
    command.current_dir(root).arg("--no-config");
    command
}

fn xc(root: &Path, args: &[&str]) -> Output {
    command(root).args(args).output().unwrap()
}

fn ok(root: &Path, args: &[&str]) -> Output {
    let output = xc(root, args);
    assert!(output.status.success(), "{args:?}: {output:?}");
    output
}

fn failed(output: Output, expected: &str) {
    assert!(!output.status.success(), "{output:?}");
    assert!(
        String::from_utf8_lossy(&output.stderr).contains(expected),
        "{output:?}"
    );
}

fn tar(root: &Path, members: &[(&str, &[u8], Option<&str>)]) {
    let mut tar = tar::Builder::new(File::create(root.join("test.tar")).unwrap());
    for (name, bytes, target) in members {
        let mut header = tar::Header::new_ustar();
        header.set_mode(0o644);
        header.set_size(bytes.len() as u64);
        if let Some(target) = target {
            header.set_entry_type(tar::EntryType::Link);
            tar.append_link(&mut header, name, target).unwrap();
        } else {
            tar.append_data(&mut header, name, *bytes).unwrap();
        }
    }
    tar.into_inner().unwrap();
    let output = ok(root, &["manifest", "test.tar", "--hash", "sha256,blake3"]);
    fs::write(root.join("test.tar.manifest"), output.stdout).unwrap();
}

#[test]
fn checks_each_file_before_publishing_and_preserves_replacements() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    tar(root, &[("good", b"yes", None), ("bad", b"valid", None)]);
    OpenOptions::new()
        .write(true)
        .open(root.join("test.tar"))
        .unwrap()
        .write_all_at(b"X", 1536)
        .unwrap();

    failed(
        xc(root, &["extract", "test.tar", "-C", "fresh"]),
        "digest mismatch for bad",
    );
    assert!(!root.join("fresh").exists());
    failed(
        xc(
            root,
            &["extract", "test.tar", "-C", "fresh", "--keep-partial"],
        ),
        "digest mismatch for bad",
    );
    assert_eq!(fs::read(root.join("fresh/good")).unwrap(), b"yes");
    assert_eq!(fs::read_dir(root.join("fresh")).unwrap().count(), 1);

    fs::create_dir(root.join("replace")).unwrap();
    fs::write(root.join("replace/bad"), b"previous").unwrap();
    failed(
        xc(
            root,
            &["extract", "test.tar", "-C", "replace", "--overwrite"],
        ),
        "digest mismatch for bad",
    );
    assert_eq!(fs::read(root.join("replace/bad")).unwrap(), b"previous");
    assert_eq!(fs::read_dir(root.join("replace")).unwrap().count(), 1);

    fs::create_dir(root.join("same")).unwrap();
    fs::write(root.join("same/bad"), b"Xalid").unwrap();
    failed(
        xc(
            root,
            &["extract", "test.tar", "-C", "same", "--skip-identical"],
        ),
        "digest mismatch for bad",
    );
    ok(
        root,
        &[
            "extract",
            "test.tar",
            "-C",
            "replace",
            "--overwrite",
            "--no-verify",
        ],
    );
    assert_eq!(fs::read(root.join("replace/bad")).unwrap(), b"Xalid");
}

#[test]
fn selected_extraction_checks_the_original_record_before_re_rooting() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    tar(root, &[("a/file", b"one", None), ("b/file", b"two", None)]);
    let sidecar = root.join("test.tar.manifest");
    let mut manifest = fs::read_to_string(&sidecar).unwrap();
    let sha = manifest.rfind("\"sha256\":\"").unwrap() + "\"sha256\":\"".len();
    manifest.replace_range(sha..sha + 64, &"0".repeat(64));
    fs::write(sidecar, manifest).unwrap();

    let args = [
        "extract",
        "test.tar",
        "-C",
        "out",
        "--strip-components",
        "1",
    ];
    ok(root, &[&args[..], &["a/file"]].concat());
    assert_eq!(fs::read(root.join("out/file")).unwrap(), b"one");
    failed(
        xc(root, &[&args[..], &["--overwrite", "b/file"]].concat()),
        "Sha256 manifest digest mismatch for b/file",
    );
    assert_eq!(fs::read(root.join("out/file")).unwrap(), b"one");
}

#[test]
fn embedded_manifest_checks_seekable_and_piped_zstd_inputs() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join("payload"), b"byte stream").unwrap();
    ok(root, &["create", "test.tar.zst", "payload", "--manifest"]);
    let sidecar = root.join("test.tar.zst.manifest");
    let correct = fs::read(&sidecar).unwrap();
    fs::remove_file(&sidecar).unwrap();
    ok(root, &["extract", "test.tar.zst", "-C", "good"]);

    let archive = root.join("test.tar.zst");
    let mut bytes = fs::read(&archive).unwrap();
    let field = b"\"digests\":{\"blake3\":\"";
    let digit = bytes
        .windows(field.len())
        .rposition(|bytes| bytes == field)
        .unwrap()
        + field.len();
    bytes[digit] = if bytes[digit] == b'0' { b'1' } else { b'0' };
    fs::write(&archive, bytes).unwrap();

    failed(
        xc(root, &["extract", "test.tar.zst", "-C", "bad"]),
        "digest mismatch for payload",
    );
    let mut pipe = command(root)
        .args(["extract", "-", "-C", "pipe"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    pipe.stdin
        .take()
        .unwrap()
        .write_all(&fs::read(&archive).unwrap())
        .unwrap();
    failed(
        pipe.wait_with_output().unwrap(),
        "digest mismatch for payload",
    );
    assert!(!root.join("bad/payload").exists());
    assert!(!root.join("pipe/payload").exists());

    fs::write(&sidecar, correct).unwrap();
    ok(root, &["extract", "test.tar.zst", "-C", "detached"]);
    assert_eq!(
        fs::read(root.join("detached/payload")).unwrap(),
        b"byte stream"
    );
}

#[test]
fn verified_sparse_files_keep_their_holes() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let source = File::create(root.join("sparse")).unwrap();
    source.set_len(16 << 20).unwrap();
    source.write_all_at(b"marker", 8 << 20).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_xct"))
        .current_dir(root)
        .args([
            "-cSf",
            "test.tar",
            "--format=gnu",
            "--hole-detection=raw",
            "sparse",
        ])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let output = ok(root, &["manifest", "test.tar", "--hash", "blake3,sha256"]);
    fs::write(root.join("test.tar.manifest"), output.stdout).unwrap();
    ok(root, &["extract", "test.tar", "-C", "out"]);
    let restored = File::open(root.join("out/sparse")).unwrap();
    assert_eq!(restored.metadata().unwrap().len(), 16 << 20);
    let mut marker = [0; 6];
    restored.read_exact_at(&mut marker, 8 << 20).unwrap();
    assert_eq!(&marker, b"marker");
    // APFS fills holes in when a file is closed, so compare closed files.
    drop((source, restored));
    let blocks = |name| fs::metadata(root.join(name)).unwrap().blocks();
    if blocks("sparse") < 512 {
        assert!(blocks("out/sparse") < 512);
    }
}

#[test]
fn aliases_are_checked_against_the_referenced_member() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    tar(
        root,
        &[
            ("early", b"", Some("data")),
            ("data", b"one", None),
            ("alias", b"", Some("data")),
            ("data", b"two", None),
        ],
    );
    ok(root, &["extract", "test.tar", "-C", "out", "--overwrite"]);
    let early = fs::metadata(root.join("out/early")).unwrap();
    let alias = fs::metadata(root.join("out/alias")).unwrap();
    assert_eq!(early.ino(), alias.ino());
    assert_eq!(fs::read(root.join("out/early")).unwrap(), b"one");
    assert_eq!(fs::read(root.join("out/data")).unwrap(), b"two");
    ok(root, &["extract", "test.tar", "-C", "selected", "alias"]);
    assert_eq!(fs::read(root.join("selected/alias")).unwrap(), b"one");

    fs::create_dir(root.join("wrong")).unwrap();
    fs::write(root.join("wrong/data"), b"bad").unwrap();
    failed(
        xc(
            root,
            &["extract", "test.tar", "-C", "wrong", "--skip-existing"],
        ),
        "digest mismatch for early",
    );
    assert!(!root.join("wrong/early").exists());
    assert_eq!(fs::read_dir(root.join("wrong")).unwrap().count(), 1);
}

#[test]
fn a_manifest_prevents_falling_back_to_raw_decompression() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    tar(root, &[("path", b"tar content", None)]);
    fs::write(root.join("payload"), b"raw compressed stream").unwrap();
    ok(root, &["compress", "payload", "-o", "raw.gz"]);
    fs::rename(root.join("test.tar.manifest"), root.join("raw.gz.manifest")).unwrap();
    for args in [
        &["extract", "raw.gz"][..],
        &["extract", "raw.gz", "-C", "explicit"][..],
    ] {
        failed(xc(root, args), "manifest describes an archive");
    }
    ok(
        root,
        &["extract", "raw.gz", "-C", "explicit", "--no-verify"],
    );
    assert_eq!(
        fs::read(root.join("explicit/raw")).unwrap(),
        b"raw compressed stream"
    );
}

#[cfg(feature = "libarchive")]
#[test]
fn zip_files_are_checked_with_native_and_indexed_extraction() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir(root.join("folder")).unwrap();
    fs::write(root.join("folder/雪"), b"zip bytes").unwrap();
    ok(root, &["create", "archive.zip", "folder", "--manifest"]);
    ok(root, &["extract", "archive.zip", "-C", "native"]);
    ok(
        root,
        &["extract", "archive.zip", "-C", "indexed", "folder/雪"],
    );
    for destination in ["native", "indexed"] {
        assert_eq!(
            fs::read(root.join(destination).join("folder/雪")).unwrap(),
            b"zip bytes"
        );
    }
    let sidecar = root.join("archive.zip.manifest");
    let mut manifest = fs::read_to_string(&sidecar).unwrap();
    let hash = manifest.rfind("\"blake3\":\"").unwrap() + "\"blake3\":\"".len();
    manifest.replace_range(hash..hash + 64, &"0".repeat(64));
    fs::write(sidecar, manifest).unwrap();
    failed(
        xc(root, &["extract", "archive.zip", "-C", "bad", "folder/雪"]),
        "digest mismatch for folder/雪",
    );
    assert!(!root.join("bad/folder/雪").exists());
}
