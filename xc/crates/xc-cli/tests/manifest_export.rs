use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::Path;
use std::process::{Command, Output, Stdio};

fn xc(root: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_xc"))
        .current_dir(root)
        .arg("--no-config")
        .args(args)
        .output()
        .unwrap()
}

fn ok_xc(root: &Path, args: &[&str]) -> Output {
    let result = xc(root, args);
    assert!(result.status.success(), "{args:?}: {result:?}");
    result
}

fn check_stock(root: &Path, tool: &str, args: &[&str], success: bool) -> Option<Output> {
    if cfg!(target_os = "macos") && tool == "mtree" {
        // macOS's mtree reads only names without a folder, one level at a time.
        return None;
    }
    let result = match Command::new(tool).current_dir(root).args(args).output() {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            assert_ne!(
                std::env::var_os("XC_REQUIRE_MANIFEST_EXPORT_TOOLS").as_deref(),
                Some(std::ffi::OsStr::new("1")),
                "the manifest export test needs {tool}"
            );
            return None;
        }
        result => result.unwrap(),
    };
    assert_eq!(
        result.status.success(),
        success,
        "{tool} {args:?}: {result:?}"
    );
    if success && tool == "mtree" {
        assert!(
            result.stdout.is_empty() && result.stderr.is_empty(),
            "{result:?}"
        );
    }
    Some(result)
}

#[test]
fn stock_tools_check_exported_lists_against_an_extracted_tree() {
    let scratch = tempfile::tempdir().unwrap();
    let root = scratch.path();
    let name = "tree/log name#=\\\n.txt";
    fs::create_dir_all(root.join("tree/empty")).unwrap();
    fs::write(root.join(name), b"contents").unwrap();
    fs::set_permissions(root.join(name), fs::Permissions::from_mode(0o640)).unwrap();
    fs::hard_link(root.join(name), root.join("tree/hardlink")).unwrap();
    symlink(&name[5..], root.join("tree/symbolic")).unwrap();
    fs::write(root.join("-"), b"dash").unwrap();
    ok_xc(
        root,
        &[
            "create",
            "input.tar",
            "--hash",
            "blake3,sha256",
            "tree",
            "./-",
        ],
    );
    let restored = root.join("restored");
    fs::create_dir(&restored).unwrap();
    check_stock(root, "tar", &["-xpf", "input.tar", "-C", "restored"], true);
    assert!(restored.join(name).exists());

    for (format, tool, file, args) in [
        ("b3sum", "b3sum", "files.b3sum", ["-c", "../files.b3sum"]),
        (
            "sha256sum",
            "sha256sum",
            "files.sha256",
            ["-c", "../files.sha256"],
        ),
        ("mtree", "mtree", "files.mtree", ["-f", "../files.mtree"]),
    ] {
        let direct = ok_xc(root, &["manifest", "input.tar", "--export", format]).stdout;
        let from_manifest = ok_xc(
            root,
            &["manifest", "input.tar.manifest", "--export", format],
        )
        .stdout;
        assert_eq!(direct, from_manifest, "{format}");
        fs::write(root.join(file), from_manifest).unwrap();
        check_stock(&restored, tool, &args, true);
    }

    let changed = restored.join(name);
    let stamp = xc_core::times::modified(&fs::metadata(&changed).unwrap());
    fs::write(&changed, b"corrupt!").unwrap();
    xc_core::times::set_file_mtime(&changed, stamp).unwrap();
    check_stock(&restored, "b3sum", &["-c", "../files.b3sum"], false);
    check_stock(&restored, "sha256sum", &["-c", "../files.sha256"], false);
    if let Some(result) = check_stock(&restored, "mtree", &["-f", "../files.mtree"], false) {
        let text = [result.stdout, result.stderr].concat();
        assert!(
            String::from_utf8_lossy(&text).contains("sha256"),
            "{text:?}"
        );
    }
}

#[cfg(target_os = "linux")]
#[test]
fn sha256sum_and_mtree_check_unix_names_with_non_utf8_bytes() {
    use std::ffi::OsString;
    use std::os::unix::ffi::OsStringExt;

    let scratch = tempfile::tempdir().unwrap();
    let root = scratch.path();
    let name = OsString::from_vec(b"a\xff-raw\r".to_vec());
    let mut archive = tar::Builder::new(fs::File::create(root.join("raw.tar")).unwrap());
    let mut header = tar::Header::new_ustar();
    header.set_size(3);
    header.set_mode(0o644);
    header.set_mtime(1_230_000_000);
    archive
        .append_data(&mut header, Path::new(&name), &b"raw"[..])
        .unwrap();
    archive.into_inner().unwrap();
    let restored = root.join("restored");
    fs::create_dir(&restored).unwrap();
    check_stock(root, "tar", &["-xpf", "raw.tar", "-C", "restored"], true);
    assert!(restored.join(&name).is_file());
    for (format, tool, file, args) in [
        (
            "sha256sum",
            "sha256sum",
            "raw.sha256",
            ["-c", "../raw.sha256"],
        ),
        ("mtree", "mtree", "raw.mtree", ["-f", "../raw.mtree"]),
    ] {
        let output = ok_xc(root, &["manifest", "raw.tar", "--export", format]);
        fs::write(root.join(file), output.stdout).unwrap();
        check_stock(&restored, tool, &args, true);
    }
}

#[test]
fn exporter_rejects_missing_hashes_and_unrepresentable_b3sum_paths_before_writing() {
    let scratch = tempfile::tempdir().unwrap();
    let root = scratch.path();
    fs::write(root.join("ordinary"), b"first").unwrap();
    fs::write(root.join("replacement-\u{fffd}"), b"second").unwrap();
    ok_xc(
        root,
        &[
            "create",
            "input.tar",
            "--manifest",
            "ordinary",
            "replacement-\u{fffd}",
        ],
    );
    let invalid_name = xc(root, &["manifest", "input.tar", "--export", "b3sum"]);
    assert!(
        !invalid_name.status.success() && invalid_name.stdout.is_empty(),
        "{invalid_name:?}"
    );
    assert!(
        String::from_utf8_lossy(&invalid_name.stderr).contains("b3sum cannot check the filename")
    );
    for format in ["sha256sum", "mtree"] {
        let missing = xc(
            root,
            &["manifest", "input.tar.manifest", "--export", format],
        );
        assert!(
            !missing.status.success() && missing.stdout.is_empty(),
            "{missing:?}"
        );
        assert!(
            String::from_utf8_lossy(&missing.stderr).contains("missing the sha256 member digest")
        );
        assert!(
            !ok_xc(root, &["manifest", "input.tar", "--export", format])
                .stdout
                .is_empty()
        );
    }
    let conflict = xc(
        root,
        &["manifest", "input.tar", "--export", "mtree", "--outboard"],
    );
    assert_eq!(conflict.status.code(), Some(2), "{conflict:?}");
}

#[test]
fn mtree_export_refuses_paths_the_stock_checker_treats_as_patterns() {
    let scratch = tempfile::tempdir().unwrap();
    let root = scratch.path();
    fs::create_dir(root.join("before[pattern]")).unwrap();
    fs::write(root.join("before[pattern]/literal"), b"payload").unwrap();
    ok_xc(root, &["create", "input.tar", "before[pattern]"]);
    let mtree = xc(root, &["manifest", "input.tar", "--export", "mtree"]);
    assert!(
        !mtree.status.success() && mtree.stdout.is_empty(),
        "{mtree:?}"
    );
    assert!(String::from_utf8_lossy(&mtree.stderr).contains("as a wildcard"));
    let sha = ok_xc(root, &["manifest", "input.tar", "--export", "sha256sum"]);
    assert!(String::from_utf8_lossy(&sha.stdout).contains("./before[pattern]/literal"));
}

#[test]
fn archive_input_accepts_stdin_and_mtree_represents_an_empty_tree() {
    let scratch = tempfile::tempdir().unwrap();
    let root = scratch.path();
    fs::write(root.join("stdin-member"), b"contents").unwrap();
    ok_xc(root, &["create", "stdin.tar", "stdin-member"]);
    let expected = ok_xc(root, &["manifest", "stdin.tar", "--export", "sha256sum"]).stdout;
    let piped = Command::new(env!("CARGO_BIN_EXE_xc"))
        .current_dir(root)
        .args(["--no-config", "manifest", "--export", "sha256sum", "-"])
        .stdin(Stdio::from(fs::File::open(root.join("stdin.tar")).unwrap()))
        .output()
        .unwrap();
    assert!(piped.status.success(), "{piped:?}");
    assert_eq!(piped.stdout, expected);

    // A tar with only the two end-of-archive blocks has an empty inventory.
    fs::write(root.join("empty.tar"), [0u8; 1024]).unwrap();
    let output = ok_xc(root, &["manifest", "empty.tar", "--export", "mtree"]);
    assert_eq!(output.stdout, b"#mtree\n. type=dir\n");
    let empty_sum = xc(root, &["manifest", "empty.tar", "--export", "sha256sum"]);
    assert!(
        !empty_sum.status.success() && empty_sum.stdout.is_empty(),
        "{empty_sum:?}"
    );
}
