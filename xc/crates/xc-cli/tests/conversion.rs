use std::fs;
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
fn converts_every_built_archive_pair_without_changing_contents() {
    let work = tempfile::tempdir().unwrap();
    let root = work.path();
    fs::write(root.join("sample.txt"), b"conversion sample\n").unwrap();
    let mut formats = vec!["tar", "tar.gz", "tar.bz2", "tar.xz", "tar.zst"];
    if cfg!(feature = "experimental-bzip3") {
        formats.push("tar.bz3");
    }
    if cfg!(feature = "libarchive") {
        formats.extend(["zip", "7z"]);
    }
    if cfg!(all(feature = "libarchive", feature = "rar-create"))
        && Command::new("rar").output().is_ok()
    {
        formats.push("rar");
    }
    for source in &formats {
        let from = format!("input.{source}");
        run(root, &["create", &from, "sample.txt"]);
        for target in &formats {
            let to = format!("output.{target}");
            run(root, &["convert", &from, &to, "--overwrite"]);
            let sample = run(root, &["cat", &to, "sample.txt"]);
            assert_eq!(
                sample.stdout, b"conversion sample\n",
                "{source} to {target}"
            );
        }
    }
}
#[cfg(feature = "libarchive")]
#[test]
fn reports_a_hard_link_as_a_copy_in_zip_and_keeps_recompressed_input() {
    let work = tempfile::tempdir().unwrap();
    let root = work.path();
    fs::write(root.join("a"), b"shared bytes").unwrap();
    fs::hard_link(root.join("a"), root.join("b")).unwrap();
    run(root, &["create", "input.tar.gz", "a", "b"]);
    let before = fs::read(root.join("input.tar.gz")).unwrap();
    let out = run(root, &["convert", "input.tar.gz", "output.zip"]);
    assert!(
        String::from_utf8_lossy(&out.stderr)
            .contains("hard-linked members were written as independent files")
    );
    assert_eq!(
        run(root, &["cat", "output.zip", "b"]).stdout,
        b"shared bytes"
    );
    let out = run(
        root,
        &[
            "recompress",
            "--progress=always",
            "input.tar.gz",
            "--format",
            "tar.zst",
            "--level",
            "19",
        ],
    );
    assert!(String::from_utf8_lossy(&out.stderr).contains("verified 2 entries"));
    assert!(String::from_utf8_lossy(&out.stderr).contains('→'));
    assert_eq!(fs::read(root.join("input.tar.gz")).unwrap(), before);
    assert_eq!(
        run(root, &["cat", "input.tar.zst", "b"]).stdout,
        b"shared bytes"
    );
}
