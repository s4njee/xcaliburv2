use std::path::Path;
use std::process::Command;

const XC: &str = env!("CARGO_BIN_EXE_xc");

fn run(path: &Path, flags: &[&str]) -> String {
    let output = Command::new(XC)
        .arg("info")
        .args(flags)
        .arg(path)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    String::from_utf8(output.stdout).unwrap()
}

fn add(
    builder: &mut tar::Builder<Vec<u8>>,
    name: &[u8],
    data: &[u8],
    kind: tar::EntryType,
    target: Option<&str>,
) {
    let mut header = tar::Header::new_ustar();
    header.as_ustar_mut().unwrap().name[..name.len()].copy_from_slice(name);
    header.set_entry_type(kind);
    header.set_size(data.len() as u64);
    header.set_mode(0o644);
    if let Some(target) = target {
        header.set_link_name(target).unwrap();
    }
    header.set_cksum();
    builder.append(&header, data).unwrap();
}

#[test]
fn info_checks_unsafe_paths_links_and_expansion() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("unsafe.tar.gz");
    let mut archive = tar::Builder::new(Vec::new());
    add(
        &mut archive,
        b"/absolute",
        &[],
        tar::EntryType::Regular,
        None,
    );
    add(
        &mut archive,
        b"a/../parent",
        &[],
        tar::EntryType::Regular,
        None,
    );
    add(
        &mut archive,
        b"leaf",
        &[],
        tar::EntryType::Symlink,
        Some("../outside"),
    );
    add(
        &mut archive,
        b"inside/leaf",
        &[],
        tar::EntryType::Symlink,
        Some("../ok"),
    );
    add(
        &mut archive,
        b"zeros.BIN",
        &vec![0; 1024 * 1024],
        tar::EntryType::Regular,
        None,
    );
    let tar = archive.into_inner().unwrap();
    let mut gzip = flate2::write::GzEncoder::new(
        std::fs::File::create(&path).unwrap(),
        flate2::Compression::default(),
    );
    std::io::Write::write_all(&mut gzip, &tar).unwrap();
    gzip.finish().unwrap();
    let human = run(&path, &[]);
    for message in [
        "absolute paths",
        "parent paths (..)",
        "links outside the destination",
        "high expansion ratio",
    ] {
        assert!(human.contains(message), "{human}");
    }
    let report: serde_json::Value = serde_json::from_str(&run(&path, &["--json"])).unwrap();
    for key in ["absolute_paths", "parent_paths", "outside_links"] {
        assert_eq!(report["safety"][key]["count"], 1);
    }
    assert_eq!(report["safety"]["high_expansion"], true);
    assert_eq!(report["extraction"]["layout"], "unsafe_paths");
    assert_eq!(report["largest_members"][0]["name"], "zeros.BIN");
    assert_eq!(report["size_by_file_type"][".bin"]["bytes"], 1024 * 1024);
}

#[test]
fn clean_archive_reports_layout_and_tar_dialect_without_warnings() {
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/listing.tar");
    let human = run(&fixture, &[]);
    assert!(!human.contains("Warning:"), "{human}");
    assert!(
        human.contains("keeps the top-level folder")
            || human.contains("keep top-level entries together"),
        "{human}"
    );
    let report: serde_json::Value = serde_json::from_str(&run(&fixture, &["--json"])).unwrap();
    assert_eq!(report["tar_dialect"], "ustar");
    assert_eq!(report["safety"]["absolute_paths"]["count"], 0);
    assert_eq!(report["extraction"]["would_spill_without_wrapper"], true);
}
