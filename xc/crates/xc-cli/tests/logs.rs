use std::{
    fs,
    path::Path,
    process::{Command, Output},
};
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
fn append_keeps_earlier_frames_and_cat_seeks_to_the_tail() {
    let root = tempfile::tempdir().unwrap();
    let root = root.path();
    fs::write(root.join("large"), vec![b'x'; 21 * 1024 * 1024]).unwrap();
    fs::write(root.join("new.log"), b"line1\nERROR line2\nend\n").unwrap();
    run(root, &["create", "logs.tar.zst", "large"]);
    let before = fs::read(root.join("logs.tar.zst")).unwrap();
    run(root, &["append", "logs.tar.zst", "new.log"]);
    let after = fs::read(root.join("logs.tar.zst")).unwrap();
    let table = before
        .windows(4)
        .rposition(|x| x == [0x5e, 0x2a, 0x4d, 0x18])
        .unwrap();
    let first = u32::from_le_bytes(before[table + 8..table + 12].try_into().unwrap()) as usize;
    assert_eq!(&before[..first], &after[..first]);
    assert_eq!(
        run(root, &["cat", "--tail", "4", "logs.tar.zst", "new.log"]).stdout,
        b"end\n"
    );
    assert_eq!(
        run(root, &["cat", "--range", "6-10", "logs.tar.zst", "new.log"]).stdout,
        b"ERROR"
    );
    assert_eq!(
        run(
            root,
            &["grep", "-in", "error", "logs.tar.zst", "--member", "*.log"]
        )
        .stdout,
        b"logs.tar.zst:new.log:2:ERROR line2\n"
    );
    run(root, &["test", "logs.tar.zst"]);
    run(root, &["create", "plain.tar.gz", "large"]);
    let before = fs::read(root.join("plain.tar.gz")).unwrap();
    let failure = Command::new(XC)
        .current_dir(root)
        .args(["append", "plain.tar.gz", "new.log"])
        .output()
        .unwrap();
    assert!(!failure.status.success());
    assert_eq!(fs::read(root.join("plain.tar.gz")).unwrap(), before);
}

/// What describes an archive still does after an append, so that `verify` doesn't call it damaged.
#[test]
fn append_brings_the_manifest_and_the_checksum_up_to_date() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    for name in ["one", "two", "three"] {
        fs::write(root.join(name), name).unwrap();
    }
    let members = |archive: &str| {
        let manifest = run(root, &["manifest", archive]).stdout;
        // The header is a line too.
        String::from_utf8(manifest).unwrap().lines().count() - 1
    };
    let checksum = || {
        let bytes = fs::read(root.join("a.tar.zst")).unwrap();
        let line = fs::read_to_string(root.join("a.tar.zst.sha256")).unwrap();
        let digest = <sha2::Sha256 as sha2::Digest>::digest(&bytes);
        assert!(line.starts_with(&hex::encode(digest)));
    };
    run(
        root,
        &["create", "a.tar.zst", "one", "--manifest", "--checksum"],
    );
    run(root, &["append", "a.tar.zst", "two"]);
    run(root, &["verify", "a.tar.zst"]);
    assert_eq!(members("a.tar.zst"), 2);
    checksum();

    // The manifest inside is enough.
    fs::remove_file(root.join("a.tar.zst.manifest")).unwrap();
    run(root, &["append", "a.tar.zst", "three"]);
    run(root, &["verify", "a.tar.zst"]);
    assert_eq!(members("a.tar.zst"), 3);
    checksum();

    // Without either, nothing appears beside the archive.
    run(root, &["create", "b.tar.zst", "one"]);
    run(root, &["append", "b.tar.zst", "two"]);
    assert!(!root.join("b.tar.zst.manifest").exists());
    assert!(!root.join("b.tar.zst.sha256").exists());
}
