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

#[test]
fn converts_a_manifested_tar_preserving_member_lines() {
    let work = tempfile::tempdir().unwrap();
    let root = work.path();
    let mut tar = tar::Builder::new(Vec::new());
    tar.append_pax_extensions([
        ("mtime", b"1570000000.125".as_slice()),
        ("atime", b"1570000001.5".as_slice()),
        ("ctime", b"1570000002.25".as_slice()),
    ])
    .unwrap();
    let mut header = tar::Header::new_ustar();
    header.set_size(5);
    header.set_uid(1032);
    header.set_gid(1033);
    header.set_username("operator").unwrap();
    header.set_groupname("backup").unwrap();
    header.set_mode(0o640);
    tar.append_data(&mut header, "member", &b"hello"[..])
        .unwrap();
    tar.finish().unwrap();
    fs::write(root.join("from.tar"), tar.into_inner().unwrap()).unwrap();
    let source = run(root, &["manifest", "from.tar"]).stdout;
    fs::write(root.join("from.tar.manifest"), &source).unwrap();
    run(root, &["--strict", "convert", "from.tar", "to.tar.zst"]);
    let dest = fs::read(root.join("to.tar.zst.manifest")).unwrap();
    assert_eq!(run(root, &["manifest", "to.tar.zst"]).stdout, dest);
    assert_eq!(members(&source), members(&dest));
    assert_ne!(source, dest);

    fs::remove_file(root.join("to.tar.zst.manifest")).unwrap();
    run(root, &["convert", "to.tar.zst", "again.tar.gz"]);
    let again = fs::read(root.join("again.tar.gz.manifest")).unwrap();
    assert_eq!(members(&source), members(&again));
    assert_eq!(run(root, &["manifest", "again.tar.gz"]).stdout, again);
}

fn members(manifest: &[u8]) -> &[u8] {
    manifest.splitn(2, |&byte| byte == b'\n').nth(1).unwrap()
}

#[test]
fn refuses_to_replace_the_input_or_its_sidecar_during_conversion() {
    let work = tempfile::tempdir().unwrap();
    let root = work.path();
    fs::write(root.join("member"), b"archive bytes").unwrap();
    run(root, &["create", "input.tar", "member", "--manifest"]);
    let sidecar = root.join("input.tar.manifest");
    let old_manifest = fs::read(&sidecar).unwrap();
    let convert_overwrite = |input, output| {
        let failed = Command::new(XC)
            .current_dir(root)
            .args(["convert", input, output, "--format", "tar", "--overwrite"])
            .output()
            .unwrap();
        assert!(!failed.status.success(), "{failed:?}");
        assert!(String::from_utf8_lossy(&failed.stderr).contains("keep the original archive"));
    };
    convert_overwrite("input.tar", "input.tar.manifest");
    assert_eq!(fs::read(sidecar).unwrap(), old_manifest);

    let source = root.join("other.tar.manifest");
    fs::rename(root.join("input.tar"), &source).unwrap();
    let old_archive = fs::read(&source).unwrap();
    convert_overwrite("other.tar.manifest", "other.tar");
    assert_eq!(fs::read(source).unwrap(), old_archive);
    assert!(!root.join("other.tar").exists());
}

#[cfg(feature = "libarchive")]
#[test]
fn converts_a_manifested_zip_to_tar_and_refuses_a_lossy_manifest_conversion() {
    let work = tempfile::tempdir().unwrap();
    let root = work.path();
    fs::write(root.join("a"), b"shared bytes").unwrap();
    run(root, &["create", "plain.zip", "a", "--manifest"]);
    run(root, &["convert", "plain.zip", "converted.tar.zst"]);
    let source = fs::read(root.join("plain.zip.manifest")).unwrap();
    let dest = fs::read(root.join("converted.tar.zst.manifest")).unwrap();
    assert_eq!(members(&source), members(&dest));
    run(root, &["convert", "converted.tar.zst", "roundtrip.zip"]);
    let roundtrip = fs::read(root.join("roundtrip.zip.manifest")).unwrap();
    assert_eq!(members(&source), members(&roundtrip));

    fs::hard_link(root.join("a"), root.join("b")).unwrap();
    run(root, &["create", "linked.tar", "a", "b", "--manifest"]);
    let original = fs::read(root.join("plain.zip")).unwrap();
    let failed = Command::new(XC)
        .current_dir(root)
        .args(["convert", "linked.tar", "plain.zip", "--overwrite"])
        .output()
        .unwrap();
    assert!(!failed.status.success(), "{failed:?}");
    assert!(
        String::from_utf8_lossy(&failed.stderr).contains("output format changes a manifest member")
    );
    assert_eq!(fs::read(root.join("plain.zip")).unwrap(), original);
    assert_eq!(fs::read(root.join("plain.zip.manifest")).unwrap(), source);
}

#[cfg(feature = "libarchive")]
#[test]
fn converts_a_legacy_zip_manifest_with_unspecified_owners() {
    use xc_core::manifest::{Reader, write_header, write_member};

    let work = tempfile::tempdir().unwrap();
    let root = work.path();
    fs::write(root.join("member"), b"legacy archive").unwrap();
    run(root, &["create", "old.zip", "member", "--manifest"]);
    let source = fs::read(root.join("old.zip.manifest")).unwrap();
    let mut reader = Reader::new(source.as_slice()).unwrap();
    let mut legacy = Vec::new();
    write_header(&mut legacy, reader.header()).unwrap();
    let mut member = reader.next_member().unwrap().unwrap();
    member.uid = None;
    member.gid = None;
    write_member(&mut legacy, &member, &reader.header().algorithms).unwrap();
    fs::write(root.join("old.zip.manifest"), &legacy).unwrap();
    run(root, &["convert", "old.zip", "new.tar"]);
    let output = fs::read(root.join("new.tar.manifest")).unwrap();
    assert_eq!(members(&legacy), members(&output));
}
