//! The commands that xs runs to pack and unpack archives (XS-9, docs/used-by-xs.md). If one of these
//! tests fails, xs breaks: keep the old spelling, or change xs first.

use std::ffi::OsStr;
use std::fs;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Output, Stdio};

const XC: &str = env!("CARGO_BIN_EXE_xc");
const XCT: &str = env!("CARGO_BIN_EXE_xct");
/// What xs packs: names that start with - and files in a folder.
const NAMES: [&str; 3] = ["--file", "-C", "folder"];

fn run(program: &str, folder: &Path, args: &[&OsStr], input: &[u8]) -> Output {
    run_in(program, folder, args, input, None)
}

fn run_in(
    program: &str,
    folder: &Path,
    args: &[&OsStr],
    input: &[u8],
    temporary: Option<&Path>,
) -> Output {
    let mut child = Command::new(program)
        .envs(temporary.map(|folder| ("TMPDIR", folder)))
        .current_dir(folder)
        .env("XDG_CACHE_HOME", folder.join("../cache"))
        .env("XDG_CONFIG_HOME", folder.join("../config"))
        .env("XDG_DATA_HOME", folder.join("../data"))
        .env_remove("TAR_OPTIONS")
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let input = input.to_vec();
    let feed = std::thread::spawn(move || drop(stdin.write_all(&input)));
    let output = child.wait_with_output().unwrap();
    feed.join().unwrap();
    assert!(output.status.success(), "{program} {args:?}: {output:?}");
    output
}

fn args<'a>(parts: &[&[&'a str]]) -> Vec<&'a OsStr> {
    parts.concat().into_iter().map(OsStr::new).collect()
}

fn source(root: &Path) {
    fs::create_dir_all(root.join("src/folder/empty")).unwrap();
    for name in ["--file", "-C", "folder/plain", "folder/--directory"] {
        fs::write(root.join("src").join(name), name).unwrap();
    }
}

/// `out` has what xs packed. `kept` is a file that was there before.
fn check(out: &Path, kept: Option<&str>) {
    for name in ["--file", "-C", "folder/plain", "folder/--directory"] {
        let wanted = if kept == Some(name) { "before" } else { name };
        assert_eq!(
            fs::read_to_string(out.join(name)).unwrap(),
            wanted,
            "{name}"
        );
    }
    assert!(out.join("folder/empty").is_dir());
}

#[test]
fn xct_packs_and_unpacks_tars() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    source(root);
    let src = root.join("src");
    for codec in [
        &[][..],
        &["--gzip"],
        &["--bzip2"],
        &["--xz"],
        &["--zstd"],
        &["--zstd", "--xattrs", "--acls"],
    ] {
        let pack = |file| {
            args(&[
                &["--force-local"],
                codec,
                &["--create", "--format=posix", "--sparse", "--file", file],
                &["--"],
                &NAMES,
            ])
        };
        run(XCT, &src, &pack("../host:a.tar"), b"");
        let piped = run(XCT, &src, &pack("-"), b"").stdout;
        let stored = fs::read(root.join("host:a.tar")).unwrap();
        for (file, input) in [("../host:a.tar", &b""[..]), ("-", &piped), ("-", &stored)] {
            for keep in [&[][..], &["--skip-old-files"]] {
                let out = root.join("out");
                fs::create_dir(&out).unwrap();
                fs::write(out.join("-C"), "before").unwrap();
                let unpack = args(&[
                    &["--force-local"],
                    codec,
                    &["--extract", "--file", file],
                    keep,
                    &["--directory", "../out"],
                ]);
                run(XCT, &src, &unpack, input);
                check(&out, (!keep.is_empty()).then_some("-C"));
                fs::remove_dir_all(&out).unwrap();
            }
        }
    }
}

/// ZIP and 7z go through xc. So do tars inside age, which xct doesn't write.
#[test]
fn xc_packs_and_unpacks_the_others() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    source(root);
    let src = root.join("src");
    let formats: &[&str] = if cfg!(feature = "libarchive") {
        &["zip", "7z", "tar.zst"]
    } else {
        &["tar.zst"]
    };
    for format in formats {
        for progress in ["auto", "never", "json"] {
            let pack = |file| {
                args(&[
                    &["--progress", progress, "create", "--format", format],
                    &["--overwrite", file, "--"],
                    &NAMES,
                ])
            };
            let unpack = |options: &[&'static str], file| {
                let start = ["--progress", progress, "extract"];
                args(&[&start, options, &["--directory", "../out", file]])
            };
            let file = "../host:archive";
            run(XC, &src, &pack(file), b"");
            // Again, over the first.
            run(XC, &src, &pack(file), b"");
            let out = root.join("out");
            for (options, kept) in [
                (&["--overwrite"][..], None),
                (&["--skip-existing"], Some("-C")),
            ] {
                fs::create_dir(&out).unwrap();
                fs::write(out.join("-C"), "before").unwrap();
                run(XC, &src, &unpack(options, file), b"");
                check(&out, kept);
                fs::remove_dir_all(&out).unwrap();
            }
            let piped = run(XC, &src, &pack("-"), b"").stdout;
            // 7z has its index at the end.
            if *format == "tar.zst" {
                run(XC, &src, &unpack(&["--overwrite"], "-"), &piped);
                check(&out, None);
                fs::remove_dir_all(&out).unwrap();
            } else {
                assert!(piped.starts_with(if *format == "zip" { b"PK" } else { b"7z" }));
            }
        }
    }
}

/// `xs pack` and `xs unpack` as they are.
#[test]
fn xs_pack_and_unpack() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    source(root);
    let src = root.join("src");
    let list = b"--file\0-C\0folder\0folder/plain\0folder/--directory\0folder/empty";
    let start = ["--no-config", "--color", "never"];
    let warnings = root.join("warnings");
    for level in [&[][..], &["--level", "1"]] {
        let pack = args(&[
            &["create"],
            &start,
            &["--progress", "never", "--format", "tar.zst"],
            &[
                "--files-from",
                "-",
                "--null",
                "--no-recursion",
                "--no-xcignore",
            ],
            level,
            &["--warnings-file", "../warnings", "-"],
        ]);
        let piped = run(XC, &src, &pack, list).stdout;
        assert_eq!(fs::read(&warnings).unwrap_or_default(), b"");
        let _ = fs::remove_file(&warnings);
        for policy in [
            &[][..],
            &["--overwrite"],
            &["--skip-existing"],
            &["--keep-newer"],
        ] {
            let unpack = args(&[
                &["extract"],
                &start,
                policy,
                &[
                    "--no-input",
                    "--directory",
                    "../out",
                    "--progress",
                    "never",
                    "-",
                ],
            ]);
            run(XC, &src, &unpack, &piped);
        }
        check(&root.join("out"), None);
        // In the way: nothing is changed.
        fs::write(root.join("a.tar.zst"), &piped).unwrap();
        fs::remove_file(root.join("out/--file")).unwrap();
        let again = Command::new(XC)
            .current_dir(root)
            .args([
                "extract",
                "--no-config",
                "--no-input",
                "--directory",
                "out",
                "a.tar.zst",
            ])
            .output()
            .unwrap();
        assert_eq!(again.status.code(), Some(6), "{again:?}");
        assert!(!root.join("out/--file").exists());
        fs::remove_dir_all(root.join("out")).unwrap();
    }
    // One that is gone by now: the others are packed, and it is said.
    let pack = args(&[
        &["create", "--format", "tar", "--files-from", "-", "--null"],
        &["--no-recursion", "--warnings-file", "../warnings", "-"],
    ]);
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(src.join("-C"), fs::Permissions::from_mode(0o000)).unwrap();
    if fs::read(src.join("-C")).is_err() {
        run(XC, &src, &pack, list);
        assert_ne!(fs::read(&warnings).unwrap(), b"");
    }
}

/// xs decides what goes in, and may encrypt it before it leaves the machine.
#[test]
fn xc_packs_a_list_and_encrypts_on_the_way() {
    let temp = tempfile::tempdir().unwrap();
    // xc's sandbox leaves the folder for temporary files in reach, where people don't keep their keys.
    let own = temp.path().join("tmp");
    fs::create_dir(&own).unwrap();
    let root = &temp.path().join("home");
    source(root);
    let src = root.join("src");
    let run = |program, folder: &Path, args: &[&OsStr], input: &[u8]| {
        run_in(program, folder, args, input, Some(&own))
    };
    run(XC, &src, &args(&[&["key", "new", "backup"]]), b"");
    let list = b"--file\0-C\0folder\0folder/plain\0folder/--directory\0folder/empty\0";
    for encrypt in [&[][..], &["--encrypt", "age", "-r", "backup"]] {
        let pack = args(&[
            &["create", "-", "--format", "tar.zst"],
            &["--files-from", "-", "--null", "--no-recursion"],
            encrypt,
        ]);
        let piped = run(XC, &src, &pack, list).stdout;
        assert_eq!(
            piped.starts_with(b"age-encryption.org/v1"),
            !encrypt.is_empty()
        );
        let unpack = args(&[&["extract", "-", "--directory", "../out"]]);
        for key in [&[][..], &["--identity", "backup"]] {
            if encrypt.is_empty() && !key.is_empty() {
                continue;
            }
            run(XC, &src, &[&unpack[..], &args(&[key])].concat(), &piped);
            check(&root.join("out"), None);
            fs::remove_dir_all(root.join("out")).unwrap();
        }
    }
}
