use filetime::FileTime;
use serde_json::Value;
use std::ffi::{OsStr, OsString};
use std::fs::{self, File};
use std::os::unix::ffi::OsStringExt;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::Path;
use std::process::{Command, Output};
use std::sync::LazyLock;
use xc_core::manifest::{self, Reader};

fn xc(root: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_xc"))
        .current_dir(root)
        .arg("--no-config")
        .args(args)
        .output()
        .unwrap()
}

fn ok_xc(root: &Path, args: &[&str]) -> Output {
    let output = xc(root, args);
    assert!(output.status.success(), "{args:?}: {output:?}");
    output
}

fn stock_tar(root: &Path, args: &[&str]) -> bool {
    match Command::new("tar").current_dir(root).args(args).output() {
        Ok(output) => assert!(output.status.success(), "{args:?}: {output:?}"),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return false,
        Err(error) => panic!("{error}"),
    }
    true
}

fn report(result: Output, status: i32) -> Value {
    assert_eq!(result.status.code(), Some(status), "{result:?}");
    let report = serde_json::from_slice::<Value>(&result.stdout).unwrap();
    static SCHEMA: LazyLock<jsonschema::Validator> = LazyLock::new(|| {
        let schema =
            serde_json::from_str(include_str!("../../../docs/verify-tree.schema.json")).unwrap();
        jsonschema::validator_for(&schema).unwrap()
    });
    SCHEMA.validate(&report).unwrap();
    assert_eq!(report["ok"], status == 0);
    report
}

fn has(report: &Value, path: &str, code: &str) -> bool {
    report["problems"]
        .as_array()
        .unwrap()
        .iter()
        .any(|item| item["path"] == path && item["code"] == code)
}

#[test]
fn verifies_a_stock_tar_restore_and_reports_changes_without_the_archive() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let source = root.join("project");
    fs::create_dir_all(source.join("empty")).unwrap();
    let stamp = FileTime::from_unix_time(1_230_000_000, 345_678_901);
    for name in ["data", "missing", "changed", "shorter", "mode", "time"] {
        let path = source.join(name);
        fs::write(&path, b"same contents").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
        xc_core::times::set_file_mtime(&path, stamp).unwrap();
    }
    fs::hard_link(source.join("data"), source.join("alias")).unwrap();
    symlink("data", source.join("sym")).unwrap();
    xc_core::times::set_symlink_file_times(source.join("sym"), stamp, stamp).unwrap();
    xc_core::times::set_file_mtime(&source, stamp).unwrap();
    if !stock_tar(root, &["--format=pax", "-cf", "source.tar", "project"]) {
        return;
    }
    let manifest = ok_xc(root, &["manifest", "source.tar", "--hash", "blake3,sha256"]);
    fs::write(root.join("tree.manifest"), manifest.stdout).unwrap();
    fs::create_dir(root.join("restored")).unwrap();
    assert!(stock_tar(root, &["-xpf", "source.tar", "-C", "restored"]));
    fs::remove_file(root.join("source.tar")).unwrap();

    let check = |extra: &[&str], status| {
        let mut args = vec!["verify", "--tree", "restored", "tree.manifest", "--json"];
        args.extend(extra);
        report(xc(root, &args), status)
    };
    let clean = check(&[], 0);
    assert_eq!(clean["checked"], 10);
    assert_eq!(clean["problems"], serde_json::json!([]));

    let restored = root.join("restored/project");
    fs::set_permissions(restored.join("mode"), fs::Permissions::from_mode(0o600)).unwrap();
    xc_core::times::set_file_mtime(
        restored.join("time"),
        FileTime::from_unix_time(1_240_000_000, 0),
    )
    .unwrap();
    fs::remove_file(restored.join("alias")).unwrap();
    fs::copy(restored.join("data"), restored.join("alias")).unwrap();
    xc_core::times::set_file_mtime(restored.join("alias"), stamp).unwrap();
    let changed = check(&[], 5);
    assert!(has(&changed, "project/mode", "mode_mismatch"));
    assert!(has(&changed, "project/time", "mtime_mismatch"));
    let records = changed["problems"].as_array().unwrap();
    assert!(
        records
            .iter()
            .any(|problem| problem["code"] == "hardlink_mismatch")
    );
    check(&["--content-only"], 0);

    fs::remove_file(restored.join("missing")).unwrap();
    fs::write(restored.join("changed"), b"new contents!").unwrap();
    fs::write(restored.join("shorter"), b"x").unwrap();
    fs::create_dir_all(restored.join("extra")).unwrap();
    fs::write(restored.join("extra/file"), b"extra").unwrap();
    fs::remove_file(restored.join("sym")).unwrap();
    symlink("changed", restored.join("sym")).unwrap();
    let changed = check(&["--content-only"], 5);
    assert!(has(&changed, "project/missing", "missing"));
    assert!(has(&changed, "project/changed", "digest_mismatch"));
    assert!(has(&changed, "project/shorter", "size_mismatch"));
    assert!(has(&changed, "project/sym", "symlink_mismatch"));
    assert!(has(&changed, "project/extra", "extra"));
    assert!(has(&changed, "project/extra/file", "extra"));
    assert_eq!(changed["problems"].as_array().unwrap().len(), 6);
    let human = xc(
        root,
        &[
            "verify",
            "--tree",
            "restored",
            "tree.manifest",
            "--content-only",
        ],
    );
    assert_eq!(human.status.code(), Some(5));
    let messages = String::from_utf8_lossy(&human.stderr);
    assert!(messages.contains("project/changed: file contents differ"));
    assert!(messages.contains("project/missing: missing path"));
}

#[test]
fn normalized_paths_preserve_filename_bytes_and_confine_tree_reads() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let raw = if cfg!(target_os = "macos") {
        // APFS filenames use Unicode. Exercise a non-ASCII name on this platform.
        OsString::from("packet-λ")
    } else {
        OsString::from_vec(b"packet-\xff".to_vec())
    };
    let mut tar = tar::Builder::new(File::create(root.join("input.tar")).unwrap());
    let mut header = tar::Header::new_ustar();
    header.set_mode(0o644);
    header.set_size(3);
    let member = Path::new("./implicit").join(&raw);
    tar.append_data(&mut header, &member, &b"abc"[..]).unwrap();
    tar.into_inner().unwrap();
    let sidecar = ok_xc(root, &["manifest", "input.tar"]).stdout;
    fs::write(root.join("tree.manifest"), &sidecar).unwrap();
    fs::create_dir(root.join("restore")).unwrap();
    ok_xc(root, &["extract", "input.tar", "-C", "restore"]);
    let args = [
        "verify",
        "--tree",
        "restore",
        "tree.manifest",
        "--content-only",
        "--json",
    ];
    assert_eq!(report(xc(root, &args), 0)["checked"], 1);

    // Keep the desired contents present elsewhere and replace the actual parent with a link.
    fs::rename(root.join("restore/implicit"), root.join("outside")).unwrap();
    symlink("../outside", root.join("restore/implicit")).unwrap();
    let escaped = report(xc(root, &args), 5);
    assert!(has(&escaped, "implicit", "type_mismatch"));
    let encoded = manifest::encode_path(Path::new("implicit").join(&raw).as_os_str());
    assert!(has(&escaped, &encoded, "missing"));

    let mut reader = Reader::new(sidecar.as_slice()).unwrap();
    let mut member = reader.next_member().unwrap().unwrap();
    for unsafe_path in ["../outside/packet", "/outside/packet"] {
        member.set_path(Path::new(unsafe_path));
        let mut forged = Vec::new();
        manifest::write_header(&mut forged, reader.header()).unwrap();
        manifest::write_member(&mut forged, &member, &reader.header().algorithms).unwrap();
        fs::write(root.join("tree.manifest"), forged).unwrap();
        let output = xc(root, &args);
        assert!(!output.status.success(), "{output:?}");
        assert!(String::from_utf8_lossy(&output.stderr).contains("unsafe archive path"));
        assert!(output.stdout.is_empty());
    }
}

#[test]
fn verifies_the_inode_referenced_at_the_time_of_each_hardlink() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let mut tar = tar::Builder::new(File::create(root.join("ordered.tar")).unwrap());
    for (name, ty, bytes) in [
        ("data", tar::EntryType::Regular, &b"old"[..]),
        ("linked", tar::EntryType::Link, &b""[..]),
        ("data", tar::EntryType::Regular, &b"new"[..]),
    ] {
        let mut header = tar::Header::new_ustar();
        header.set_entry_type(ty);
        header.set_mode(0o644);
        header.set_mtime(1_230_000_000);
        header.set_size(bytes.len() as u64);
        if ty == tar::EntryType::Link {
            header.set_link_name(OsStr::new("data")).unwrap();
        }
        tar.append_data(&mut header, name, bytes).unwrap();
    }
    tar.into_inner().unwrap();
    fs::write(
        root.join("tree.manifest"),
        ok_xc(root, &["manifest", "ordered.tar"]).stdout,
    )
    .unwrap();
    fs::create_dir(root.join("restored")).unwrap();
    if !stock_tar(root, &["-xpf", "ordered.tar", "-C", "restored"]) {
        return;
    }
    assert_eq!(fs::read(root.join("restored/linked")).unwrap(), b"old");
    assert_eq!(fs::read(root.join("restored/data")).unwrap(), b"new");
    let args = [
        "verify",
        "--tree",
        "restored",
        "tree.manifest",
        "--json",
        "--content-only",
    ];
    assert_eq!(report(xc(root, &args), 0)["checked"], 2);
    fs::write(root.join("restored/linked"), b"new").unwrap();
    assert!(has(
        &report(xc(root, &args), 5),
        "linked",
        "digest_mismatch"
    ));
}
