use serde_json::Value;
use std::fs::{self, File, OpenOptions};
use std::os::unix::fs::FileExt as _;
use std::path::Path;
use std::process::{Command, Output};

fn xc(path: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_xc"))
        .current_dir(path)
        .arg("--no-config")
        .args(args)
        .output()
        .unwrap()
}

fn ok(path: &Path, args: &[&str]) -> Output {
    let result = xc(path, args);
    assert!(result.status.success(), "{args:?}: {result:?}");
    result
}

fn report(result: Output, exit: i32) -> Value {
    assert_eq!(result.status.code(), Some(exit), "{result:?}");
    let result: Value = serde_json::from_slice(&result.stdout).unwrap();
    static SCHEMA: std::sync::LazyLock<jsonschema::Validator> = std::sync::LazyLock::new(|| {
        let schema =
            serde_json::from_str(include_str!("../../../docs/verify.schema.json")).unwrap();
        jsonschema::validator_for(&schema).unwrap()
    });
    SCHEMA.validate(&result).unwrap();
    assert_eq!(result["schema_version"], 1);
    assert_eq!(result["ok"], exit == 0);
    result
}

#[test]
fn verify_checks_archive_then_locates_multiple_bad_members_by_path() {
    let root = tempfile::tempdir().unwrap();
    let root = root.path();
    let mut tar = tar::Builder::new(File::create(root.join("test.tar")).unwrap());
    for (name, bytes) in [
        ("duplicate", b"one"),
        ("duplicate", b"two"),
        ("sub/good", b"yes"),
    ] {
        let mut header = tar::Header::new_ustar();
        header.set_mode(0o644);
        header.set_size(3);
        tar.append_data(&mut header, name, bytes.as_slice())
            .unwrap();
    }
    tar.into_inner().unwrap();
    let output = ok(root, &["manifest", "test.tar", "--hash", "sha256,blake3"]);
    fs::write(root.join("test.tar.manifest"), output.stdout).unwrap();
    let result = report(xc(root, &["verify", "--json", "--members", "test.tar"]), 0);
    assert_eq!(result["source"], "manifest");
    assert_eq!(result["archive"]["expected"], result["archive"]["actual"]);
    assert!(result["archive"]["actual"]["blake3"].is_string());
    assert!(result["archive"]["actual"]["sha256"].is_string());
    assert_eq!(result["members"]["checked"], 3);

    let file = OpenOptions::new()
        .write(true)
        .open(root.join("test.tar"))
        .unwrap();
    file.write_at(b"X", 512).unwrap();
    file.write_at(b"Y", 1536).unwrap();
    let fast = report(xc(root, &["verify", "--json", "test.tar"]), 5);
    assert_ne!(fast["archive"]["actual"], fast["archive"]["expected"]);
    assert!(fast["members"].is_null());

    let output = xc(root, &["verify", "--members", "test.tar"]);
    assert_eq!(output.status.code(), Some(5), "{output:?}");
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert_eq!(
        stderr
            .matches("duplicate: member digest did not match")
            .count(),
        2
    );
    let full = report(xc(root, &["verify", "--json", "--members", "test.tar"]), 5);
    assert_eq!(full["members"]["checked"], 3);
    let bad = full["members"]["problems"].as_array().unwrap();
    assert_eq!(bad.len(), 2);
    for (index, problem) in bad.iter().enumerate() {
        assert_eq!(problem["path"], "duplicate");
        assert_eq!(problem["index"], index);
        assert_eq!(problem["code"], "digest_mismatch");
    }
}

#[test]
fn verify_recovers_after_a_bad_seekable_zstd_frame() {
    let root = tempfile::tempdir().unwrap();
    let root = root.path();
    // Multiple codec frames within one member plus a later intact member.
    let file = File::create(root.join("large")).unwrap();
    file.set_len(33 << 20).unwrap();
    // Dense logical bytes keep this archive from turning into a sparse tar.
    let mut file = file;
    use std::io::Write as _;
    let block = vec![b'L'; 1 << 20];
    for _ in 0..33 {
        file.write_all(&block).unwrap();
    }
    fs::write(root.join("later"), b"intact").unwrap();
    ok(
        root,
        &[
            "create",
            "test.tar.zst",
            "large",
            "later",
            "--manifest",
            "--threads",
            "1",
        ],
    );
    fs::remove_file(root.join("test.tar.zst.manifest")).unwrap();

    let result = report(
        xc(root, &["verify", "--json", "--members", "test.tar.zst"]),
        0,
    );
    assert_eq!(result["members"]["checked"], 2);
    let mut archive = fs::read(root.join("test.tar.zst")).unwrap();
    let count = u32::from_le_bytes(
        archive[archive.len() - 9..archive.len() - 5]
            .try_into()
            .unwrap(),
    ) as usize;
    assert!(count > 4, "{count} frames");
    let entries = archive.len() - 9 - count * 8;
    let first = u32::from_le_bytes(archive[entries..entries + 4].try_into().unwrap()) as usize;
    let second =
        u32::from_le_bytes(archive[entries + 8..entries + 12].try_into().unwrap()) as usize;
    archive[first + second - 1] ^= 1; // Zstandard checksum of frame 1.
    fs::write(root.join("test.tar.zst"), &archive).unwrap();

    let bad = report(
        xc(root, &["verify", "--json", "--members", "test.tar.zst"]),
        5,
    );
    assert_eq!(bad["members"]["expected"], 2);
    assert_eq!(bad["members"]["checked"], 2);
    assert_eq!(bad["members"]["frames"].as_array().unwrap().len(), 1);
    assert_eq!(bad["members"]["frames"][0]["frame"], 1);
    assert_eq!(bad["members"]["frames"][0]["compressed"]["start"], first);
    assert_eq!(
        bad["members"]["frames"][0]["compressed"]["end"],
        first + second
    );
    assert_eq!(bad["members"]["problems"].as_array().unwrap().len(), 1);
    assert_eq!(bad["members"]["problems"][0]["path"], "large");
    assert_eq!(bad["members"]["problems"][0]["code"], "damaged_frame");

    archive[first + second - 1] ^= 1;
    archive[first - 1] ^= 1;
    fs::write(root.join("test.tar.zst"), archive).unwrap();
    let missing_header = report(
        xc(root, &["verify", "--json", "--members", "test.tar.zst"]),
        5,
    );
    assert_eq!(missing_header["members"]["checked"], 1);
    assert_eq!(missing_header["members"]["frames"][0]["frame"], 0);
    assert_eq!(
        missing_header["members"]["problems"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(missing_header["members"]["problems"][0]["path"], "large");
    assert_eq!(
        missing_header["members"]["problems"][0]["code"],
        "unreadable"
    );
}

#[test]
fn verify_falls_back_to_sha256_and_keeps_script_exit_codes() {
    let root = tempfile::tempdir().unwrap();
    let root = root.path();
    fs::write(root.join("input"), b"contents").unwrap();
    ok(root, &["create", "fallback.tar.gz", "input", "--checksum"]);
    let result = report(xc(root, &["verify", "--json", "fallback.tar.gz"]), 0);
    assert_eq!(result["source"], "sha256");
    assert!(result["members"].is_null());
    assert_eq!(
        xc(root, &["verify", "--members", "fallback.tar.gz"])
            .status
            .code(),
        Some(2)
    );
    assert_eq!(xc(root, &["verify", "missing.tar"]).status.code(), Some(3));

    assert_eq!(
        xc(
            root,
            &["verify", "fallback.tar.gz", "--warnings-file", "input"]
        )
        .status
        .code(),
        Some(6)
    );

    fs::write(
        root.join("fallback.tar.gz.sha256"),
        format!("{}  fallback.tar.gz\n", "0".repeat(64)),
    )
    .unwrap();
    let bad = report(xc(root, &["verify", "--json", "fallback.tar.gz"]), 5);
    assert_ne!(bad["archive"]["actual"], bad["archive"]["expected"]);

    // A stale or damaged manifest must win over an otherwise valid checksum.
    ok(
        root,
        &[
            "create",
            "fallback.tar.gz",
            "input",
            "--checksum",
            "--overwrite",
        ],
    );
    fs::write(root.join("fallback.tar.gz.manifest"), b"malformed\n").unwrap();
    let invalid = xc(root, &["verify", "fallback.tar.gz"]);
    assert_eq!(invalid.status.code(), Some(5), "{invalid:?}");

    let fresh = ok(root, &["manifest", "fallback.tar.gz"]).stdout;
    let unsupported = String::from_utf8(fresh)
        .unwrap()
        .replace("\"version\":1", "\"version\":42");
    fs::write(root.join("fallback.tar.gz.manifest"), unsupported).unwrap();
    assert_eq!(
        xc(root, &["verify", "fallback.tar.gz"]).status.code(),
        Some(4)
    );
}

#[cfg(feature = "libarchive")]
#[test]
fn verify_zip_keeps_checking_after_a_member_crc_failure() {
    use std::io::Write as _;
    use zip::write::SimpleFileOptions;

    let root = tempfile::tempdir().unwrap();
    let root = root.path();
    let path = root.join("test.zip");
    let mut zip = zip::ZipWriter::new(File::create(&path).unwrap());
    let options = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
    for (name, bytes) in [
        ("broken", b"unique bytes in first"),
        ("later", b"unique bytes in later"),
    ] {
        zip.start_file(name, options).unwrap();
        zip.write_all(bytes).unwrap();
    }
    zip.finish().unwrap();
    fs::write(
        root.join("test.zip.manifest"),
        ok(root, &["manifest", "test.zip"]).stdout,
    )
    .unwrap();
    assert_eq!(
        report(xc(root, &["verify", "--members", "--json", "test.zip"]), 0)["members"]["checked"],
        2
    );
    let mut archive = fs::read(&path).unwrap();
    let position = archive
        .windows(b"unique bytes in first".len())
        .position(|window| window == b"unique bytes in first")
        .unwrap();
    archive[position] ^= 1;
    fs::write(path, archive).unwrap();

    let report = report(xc(root, &["verify", "--members", "--json", "test.zip"]), 5);
    let members = &report["members"];
    assert_eq!(members["checked"], 1, "{report}");
    assert_eq!(members["problems"].as_array().unwrap().len(), 1, "{report}");
    assert_eq!(members["problems"][0]["path"], "broken");
    assert_eq!(members["problems"][0]["code"], "unreadable");
}
