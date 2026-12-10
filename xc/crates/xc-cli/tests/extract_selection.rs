use std::fs;
use std::io::Write;
use std::process::{Command, Stdio};

#[test]
fn extract_accepts_a_subtree_and_a_glob() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    fs::create_dir_all(root.join("nested/branch")).unwrap();
    for (path, data) in [
        ("nested/branch/one", "one"),
        ("nested/two.txt", "two"),
        ("ignored", "three"),
    ] {
        fs::write(root.join(path), data).unwrap();
    }
    let create = Command::new(env!("CARGO_BIN_EXE_xc"))
        .current_dir(root)
        .args(["create", "a.tar.gz", "nested", "ignored"])
        .output()
        .unwrap();
    assert!(
        create.status.success(),
        "{}",
        String::from_utf8_lossy(&create.stderr)
    );

    let extract = Command::new(env!("CARGO_BIN_EXE_xc"))
        .current_dir(root)
        .args([
            "extract",
            "--re-root",
            "--glob",
            "**/*.txt",
            "-C",
            "out",
            "a.tar.gz",
            "nested/branch",
        ])
        .output()
        .unwrap();
    assert!(
        extract.status.success(),
        "{}",
        String::from_utf8_lossy(&extract.stderr)
    );
    assert_eq!(fs::read(root.join("out/branch/one")).unwrap(), b"one");
    assert_eq!(fs::read(root.join("out/nested/two.txt")).unwrap(), b"two");
    assert!(!root.join("out/ignored").exists());

    let mut child = Command::new(env!("CARGO_BIN_EXE_xc"))
        .current_dir(root)
        .args(["extract", "-C", "piped", "-", "nested/two.txt"])
        .stdin(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(&fs::read(root.join("a.tar.gz")).unwrap())
        .unwrap();
    let piped = child.wait_with_output().unwrap();
    assert!(
        piped.status.success(),
        "{}",
        String::from_utf8_lossy(&piped.stderr)
    );
    assert_eq!(fs::read(root.join("piped/nested/two.txt")).unwrap(), b"two");
    assert!(!root.join("piped/nested/branch").exists());
}

#[test]
fn zip_selection_does_not_read_unrelated_payloads() {
    use std::io::Cursor;
    use zip::write::SimpleFileOptions;

    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let options = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
    zip.start_file("wanted.txt", options).unwrap();
    zip.write_all(b"wanted").unwrap();
    zip.start_file("other.txt", options).unwrap();
    zip.write_all(b"unrelated payload").unwrap();
    let mut data = zip.finish().unwrap().into_inner();
    let position = data
        .windows(b"unrelated payload".len())
        .position(|part| part == b"unrelated payload")
        .unwrap();
    // Simulate a damaged block in the other member without altering its metadata.
    data[position] ^= 1;
    fs::write(root.join("a.zip"), data).unwrap();

    let extract = Command::new(env!("CARGO_BIN_EXE_xc"))
        .current_dir(root)
        .args(["extract", "-C", "out", "a.zip", "wanted.txt"])
        .output()
        .unwrap();
    assert!(
        extract.status.success(),
        "{}",
        String::from_utf8_lossy(&extract.stderr)
    );
    assert_eq!(fs::read(root.join("out/wanted.txt")).unwrap(), b"wanted");
    assert!(!root.join("out/other.txt").exists());

    let selected_damage = Command::new(env!("CARGO_BIN_EXE_xc"))
        .current_dir(root)
        .args(["extract", "-C", "out", "a.zip", "other.txt"])
        .output()
        .unwrap();
    assert!(!selected_damage.status.success());
}
