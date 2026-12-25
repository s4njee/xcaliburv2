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
    let mut codecs = vec!["gz", "bz2", "xz", "zst", "lz4"];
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
        (
            "interchange.tar.lz",
            &include_bytes!("fixtures/interchange.tar.lz")[..],
            "sample.txt",
            &b"interchange data"[..],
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
            ("archive.tar.lzma", &["--lzma"]),
            ("archive.tar.Z", &["-Z"]),
            ("archive.tar.lzo", &["--lzop"]),
            ("archive.tar.lrz", &["--lrzip"]),
            ("archive.tar.grz", &["--grzip"]),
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

/// The data of each member comes from another program: zlib, bzip2, liblzma, xz and zstd.
#[cfg(feature = "libarchive")]
#[test]
fn reads_every_method_of_a_zip() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join("a.zip"), include_bytes!("fixtures/methods.zip")).unwrap();
    let names = [
        "stored",
        "deflate",
        "deflate64",
        "bzip2",
        "lzma",
        "zstd",
        "xz",
    ];
    run(root, XC, &["test", "a.zip"]);
    run(root, XC, &["extract", "a.zip", "-C", "out"]);
    for name in names.map(|name| format!("{name}.txt")) {
        let expected = b"interchange data\n".repeat(20);
        assert_eq!(fs::read(root.join("out").join(&name)).unwrap(), expected);
        assert_eq!(run(root, XC, &["cat", "a.zip", &name]).stdout, expected);
    }

    // The LZMA data in there ends with a marker, which other writers leave out. Without its last
    // bytes the marker is gone and the contents are all there.
    let mut zip = include_bytes!("fixtures/methods.zip").to_vec();
    let name = b"lzma.txt";
    let places: Vec<usize> = (0..zip.len() - name.len())
        .filter(|&at| zip[at..].starts_with(name))
        .collect();
    assert_eq!(places.len(), 2);
    // Where the packed size is before the name, in the local header and in the central one.
    for (at, back) in places.into_iter().zip([12, 26]) {
        assert_eq!(zip[at - back], 41);
        zip[at - back] -= 4;
    }
    fs::write(root.join("b.zip"), zip).unwrap();
    let read = run(root, XC, &["cat", "b.zip", "lzma.txt"]).stdout;
    assert_eq!(read, b"interchange data\n".repeat(20));
}

#[test]
fn lz4_goes_both_ways_with_the_lz4_program() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let data: Vec<u8> = (0..9_000_000u32)
        .map(|n| (n / 7) as u8 ^ (n >> 9) as u8)
        .collect();
    fs::create_dir(root.join("in")).unwrap();
    fs::write(root.join("in/data"), &data).unwrap();
    fs::write(root.join("in/small"), b"small").unwrap();
    run(root, XC, &["create", "a.tar.lz4", "in"]);
    run(root, XC, &["test", "a.tar.lz4"]);
    run(root, XC, &["extract", "a.tar.lz4", "-C", "out"]);
    assert!(fs::read(root.join("out/in/data")).unwrap() == data);
    let info = run(root, XC, &["info", "a.tar.lz4"]).stdout;
    assert!(String::from_utf8_lossy(&info).contains("tar.lz4"));
    let level = Command::new(XC)
        .current_dir(root)
        .args(["create", "b.tar.lz4", "in", "--level", "3"])
        .output()
        .unwrap();
    assert!(!level.status.success());
    assert!(!root.join("b.tar.lz4").exists());
    // A file that was cut off is noticed, even where a block ends.
    let whole = fs::read(root.join("a.tar.lz4")).unwrap();
    fs::write(root.join("cut.tar.lz4"), &whole[..whole.len() - 4]).unwrap();
    let cut = Command::new(XC)
        .current_dir(root)
        .args(["test", "cut.tar.lz4"])
        .output()
        .unwrap();
    assert!(!cut.status.success(), "{cut:?}");

    if Command::new("lz4").arg("--version").output().is_err() {
        eprintln!("skipped: no lz4 here");
        return;
    }
    run(root, "lz4", &["-t", "a.tar.lz4"]);
    run(root, "lz4", &["-d", "a.tar.lz4", "a.tar"]);
    assert_eq!(
        run(root, XC, &["list", "a.tar"]).stdout,
        run(root, XC, &["list", "a.tar.lz4"]).stdout
    );
    for (name, options) in [
        ("plain", &[][..]),
        ("linked", &["-9", "-BD", "-B4", "--content-size"]),
        ("checked", &["-BX", "-B5"]),
        ("legacy", &["-l"]),
    ] {
        let output = format!("{name}.lz4");
        run(root, "lz4", &[options, &["in/data", &output]].concat());
        run(root, XC, &["decompress", &output, name]);
        assert!(fs::read(root.join(name)).unwrap() == data, "{name}");
    }
}

/// Such a file is no archive, and has nothing in it that says so.
#[cfg(feature = "libarchive")]
#[test]
fn a_compressed_file_is_not_taken_for_a_list_of_files() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join("text"), "name mode=0644\n".repeat(200)).unwrap();
    let made = Command::new("xz")
        .current_dir(root)
        .args(["--format=lzma", "-k", "text"])
        .status();
    if !made.is_ok_and(|status| status.success()) {
        eprintln!("skipped: no xz here");
        return;
    }
    let output = Command::new(XC)
        .current_dir(root)
        .args(["list", "text.lzma"])
        .output()
        .unwrap();
    let error = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success());
    assert!(error.contains("there is no archive in it"), "{error}");
    assert!(!error.contains("damaged"), "{error}");
}

/// What 7-Zip's `-sfx` makes: a program, sometimes a configuration, and the archive.
#[cfg(feature = "libarchive")]
#[test]
fn a_self_extracting_7z_file_opens() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join("sample.txt"), b"interchange data").unwrap();
    run(root, XC, &["create", "a.7z", "sample.txt"]);
    let archive = fs::read(root.join("a.7z")).unwrap();
    // The program knows the signature that it looks for.
    let mut program = b"MZ".to_vec();
    program.resize(300_000, 0x90);
    program.extend(b"7z\xbc\xaf\x27\x1c\0\x04");
    program.resize(700_001, 0x90);
    program.extend(b";!@Install@!UTF-8!\n;!@InstallEnd@!");
    program.extend(&archive);
    fs::write(root.join("setup.exe"), &program).unwrap();
    assert_eq!(
        run(root, XC, &["list", "setup.exe"]).stdout,
        b"sample.txt\n"
    );
    run(root, XC, &["test", "setup.exe"]);
    let info = run(root, XC, &["info", "setup.exe"]).stdout;
    assert!(String::from_utf8_lossy(&info).contains("7z"));
    assert_eq!(
        run(root, XC, &["cat", "setup.exe", "sample.txt"]).stdout,
        b"interchange data"
    );
    run(root, XC, &["extract", "setup.exe", "-C", "out"]);
    run(
        root,
        XC,
        &["extract", "setup.exe", "sample.txt", "-C", "one"],
    );
    for out in ["out", "one"] {
        let written = fs::read(root.join(out).join("sample.txt")).unwrap();
        assert_eq!(written, b"interchange data");
    }
    let manifest = run(root, XC, &["manifest", "setup.exe"]).stdout;
    assert!(String::from_utf8_lossy(&manifest).contains("sample.txt"));

    // Programs of this system, and of macOS for one processor and for two.
    run(root, XC, &["create", "a.zip", "sample.txt"]);
    let own = fs::read("/bin/ls").unwrap();
    for start in [&own[..], b"\xcf\xfa\xed\xfe", b"\xca\xfe\xba\xbe"] {
        for archive in ["a.7z", "a.zip"] {
            let mut program = start.to_vec();
            program.resize(program.len().max(5000), 0x90);
            program.extend(fs::read(root.join(archive)).unwrap());
            fs::write(root.join("setup"), &program).unwrap();
            assert_eq!(run(root, XC, &["list", "setup"]).stdout, b"sample.txt\n");
            run(root, XC, &["test", "setup"]);
        }
    }

    // 7-Zip's own, where it is installed with a program for it.
    let made = Command::new("7z")
        .current_dir(root)
        .args(["a", "-sfx", "real.exe", "sample.txt"])
        .output();
    if made.is_ok_and(|made| made.status.success()) {
        assert_eq!(run(root, XC, &["list", "real.exe"]).stdout, b"sample.txt\n");
        run(root, XC, &["test", "real.exe"]);
    } else {
        eprintln!("skipped: no 7z with -sfx here");
    }
}

#[test]
fn a_disk_image_is_refused_by_its_name() {
    let dir = tempfile::tempdir().unwrap();
    let mut image = vec![7; 10_000];
    image.extend(b"koly");
    image.resize(10_512, 0);
    fs::write(dir.path().join("app.dmg"), image).unwrap();
    for command in ["list", "extract", "test", "info"] {
        let output = Command::new(XC)
            .current_dir(dir.path())
            .args([command, "app.dmg"])
            .output()
            .unwrap();
        let error = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.code(), Some(4), "{error}");
        assert!(
            error.contains("app.dmg is an Apple disk image, which xc cannot open"),
            "{error}"
        );
        assert!(error.contains("hdiutil attach"), "{error}");
    }
}
