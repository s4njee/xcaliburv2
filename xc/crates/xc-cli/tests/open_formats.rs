use std::{
    fs,
    path::Path,
    process::{Command, Output},
};
const XC: &str = env!("CARGO_BIN_EXE_xc");
fn run(root: &Path, binary: &str, args: &[&str]) -> Output {
    let result = Command::new(binary)
        .current_dir(root)
        .args(args)
        .output()
        .unwrap();
    assert!(result.status.success(), "{args:?}: {result:?}");
    result
}
#[test]
fn lists_one_entry_with_both_sizes_for_raw_codecs() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join("sample.txt"), b"abcdef").unwrap();
    let mut codecs = vec!["gz", "bz2", "xz", "zst"];
    if cfg!(feature = "experimental-bzip3") {
        codecs.push("bz3");
    }
    for codec in codecs {
        let name = format!("sample.txt.{codec}");
        run(root, XC, &["compress", "sample.txt", &name]);
        let plain = run(root, XC, &["list", &name]);
        assert!(String::from_utf8_lossy(&plain.stdout).contains("sample.txt  6 bytes"));
        let json: serde_json::Value =
            serde_json::from_slice(&run(root, XC, &["list", "--json", &name]).stdout).unwrap();
        assert_eq!(json[0]["entries"][0]["size"], 6);
        assert_eq!(
            json[0]["entries"][0]["packed_size"],
            fs::metadata(root.join(&name)).unwrap().len()
        );
        fs::remove_file(root.join("sample.txt")).unwrap();
        run(root, XC, &["extract", &name]);
        assert_eq!(fs::read(root.join("sample.txt")).unwrap(), b"abcdef");
    }
}

#[cfg(feature = "libarchive")]
#[test]
fn lists_and_extracts_cabinet_rpm_and_lha_fixtures() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let common = b"                          file 1 contents\nhello\nhello\nhello\n";
    for (name, bytes, entry, expected) in [
        (
            "interchange.cab",
            &include_bytes!("fixtures/interchange.cab")[..],
            "dir1/file1",
            &common[..],
        ),
        (
            "interchange.rpm",
            &include_bytes!("fixtures/interchange.rpm")[..],
            "etc/file1",
            &b"hello\n"[..],
        ),
        (
            "interchange.lzh",
            &include_bytes!("fixtures/interchange.lzh")[..],
            "file1",
            &common[..],
        ),
    ] {
        fs::write(root.join(name), bytes).unwrap();
        let listing = run(root, XC, &["list", name]);
        assert!(
            String::from_utf8_lossy(&listing.stdout)
                .lines()
                .any(|line| line.strip_prefix("./").unwrap_or(line) == entry)
        );
        let out = format!("{name}-out");
        run(root, XC, &["extract", name, "-C", &out]);
        assert_eq!(fs::read(root.join(out).join(entry)).unwrap(), expected);
    }
}
#[cfg(feature = "libarchive")]
#[test]
fn reads_interchange_archives_and_a_debian_style_nested_package() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join("sample.txt"), b"interchange data").unwrap();
    if Command::new("ar").arg("--version").output().is_ok() {
        // No symbol table: macOS's ar keeps nothing but object files beside one.
        run(root, "ar", &["rcS", "bundle.ar", "sample.txt"]);
        assert_eq!(
            run(root, XC, &["list", "bundle.ar"]).stdout,
            b"sample.txt\n"
        );
        run(root, XC, &["extract", "bundle.ar", "-C", "ar-out"]);
        assert_eq!(
            fs::read(root.join("ar-out/sample.txt")).unwrap(),
            b"interchange data"
        );
        run(root, XC, &["create", "data.tar.zst", "sample.txt"]);
        fs::write(root.join("debian-binary"), b"2.0\n").unwrap();
        run(
            root,
            "ar",
            &["rcS", "package.deb", "debian-binary", "data.tar.zst"],
        );
        assert!(
            String::from_utf8_lossy(&run(root, XC, &["info", "package.deb"]).stdout)
                .contains("Debian package (ar), containing data.tar.zst")
        );
        let index = xc_core::browse::ArchiveIndex::open(root.join("package.deb")).unwrap();
        let id = index
            .entries()
            .find(|e| e.name == "data.tar.zst")
            .unwrap()
            .id;
        let inner = index
            .open_member(
                id,
                &xc_core::browse::TempArea::default(),
                &xc_core::browse::OpenOptions::new(),
            )
            .unwrap();
        assert_eq!(inner.entries().next().unwrap().name, "sample.txt");
    }
    if Command::new("bsdtar").arg("--version").output().is_ok() {
        for (file, opts) in [
            ("archive.cpio", &["--format", "newc"][..]),
            ("archive.xar", &["--format", "xar"]),
            ("archive.iso", &["--format", "iso9660"]),
            ("archive.tar.lz4", &["--lz4"]),
            ("archive.tar.lz", &["--lzip"]),
        ] {
            let mut args = vec!["-cf", file];
            args.extend(opts);
            args.push("sample.txt");
            let generated = Command::new("bsdtar")
                .current_dir(root)
                .args(&args)
                .output()
                .unwrap();
            if !generated.status.success() {
                continue;
            } // The fixture writer is optional.
            let listed = run(root, XC, &["list", file]);
            assert!(
                String::from_utf8_lossy(&listed.stdout).contains("sample.txt"),
                "{file}: {listed:?}"
            );
            let output = format!("{file}-out");
            run(root, XC, &["extract", file, "-C", &output]);
            assert_eq!(
                fs::read(root.join(output).join("sample.txt")).unwrap(),
                b"interchange data"
            );
        }
    }
    run(root, XC, &["create", "app.zip", "sample.txt"]);
    for extension in [
        "jar", "war", "apk", "whl", "cbz", "epub", "docx", "xpi", "vsix", "nupkg",
    ] {
        let archive = format!("app.{extension}");
        fs::copy(root.join("app.zip"), root.join(&archive)).unwrap();
        assert_eq!(run(root, XC, &["list", &archive]).stdout, b"sample.txt\n");
        run(root, XC, &["extract", &archive, "-C", extension]);
        assert_eq!(
            fs::read(root.join(extension).join("sample.txt")).unwrap(),
            b"interchange data"
        );
    }
}
