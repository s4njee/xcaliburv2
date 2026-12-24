//! `xc extract --expect`, `--sums` and `--sig`: an archive is extracted only if it is the right one
//! (DD5.1, DD5.2).
use sha2::{Digest, Sha256, Sha512};
use std::fs;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Output, Stdio};
use std::thread::sleep;
use std::time::Duration;

fn xc(root: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_xc"));
    command
        .current_dir(root)
        .env("XDG_CACHE_HOME", root.join("cache"))
        .env("XDG_CONFIG_HOME", root.join("config"))
        .env("XDG_DATA_HOME", root.join("data"))
        .arg("--no-config")
        .stdin(Stdio::null());
    command
}

fn run(root: &Path, args: &[&str]) -> Output {
    xc(root).args(args).output().unwrap()
}

fn piped(root: &Path, args: &[&str], input: &[u8]) -> Output {
    let mut child = xc(root)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // It may stop reading.
    let _ = child.stdin.take().unwrap().write_all(input);
    child.wait_with_output().unwrap()
}

fn status(output: &Output, code: i32) -> String {
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    assert_eq!(output.status.code(), Some(code), "{stderr}");
    stderr
}

fn tar(files: &[(&str, &[u8])]) -> Vec<u8> {
    let mut archive = tar::Builder::new(Vec::new());
    for (name, contents) in files {
        let mut header = tar::Header::new_gnu();
        header.set_mode(0o644);
        header.set_size(contents.len() as u64);
        archive.append_data(&mut header, name, *contents).unwrap();
    }
    archive.into_inner().unwrap()
}

fn sample() -> Vec<u8> {
    tar(&[("top/a", b"a"), ("top/b", &[b'b'; 300_000])])
}

fn sha256(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

fn names(folder: &Path) -> Vec<String> {
    let mut names: Vec<_> = fs::read_dir(folder)
        .into_iter()
        .flatten()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

#[test]
fn only_the_expected_archive_is_extracted_however_it_is_asked() {
    let archive = sample();
    let digests = [
        format!("sha256:{}", sha256(&archive)),
        format!("SHA512:{}", hex::encode_upper(Sha512::digest(&archive))),
        format!("blake3:{}", blake3::hash(&archive).to_hex()),
    ];
    let wrong = format!("sha256:{}", sha256(b"another"));
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join("x.tar"), &archive).unwrap();

    for digest in &digests {
        for source in ["x.tar", "-"] {
            let out = tempfile::tempdir_in(root).unwrap();
            let to = out.path().to_str().unwrap();
            let args = ["extract", source, "-C", to, "--expect", digest];
            status(&piped(root, &args, &archive), 0);
            assert_eq!(names(&out.path().join("top")), ["a", "b"], "{args:?}");
        }
    }
    for options in [
        &[][..],
        &["--keep-partial"],
        &["--salvage"],
        &["--dry-run"],
        &["top/a"],
        &["--re-root", "top/a"],
        &["--no-verify", "--skip-existing"],
    ] {
        for source in ["x.tar", "-"] {
            if source == "-" && matches!(options, ["--salvage" | "--dry-run"]) {
                continue;
            }
            // To an empty folder, one with something in it, and one that xc chooses.
            for place in ["empty", "full", "auto"] {
                let case = tempfile::tempdir_in(root).unwrap();
                let cwd = case.path();
                fs::copy(root.join("x.tar"), cwd.join("x.tar")).unwrap();
                fs::create_dir(cwd.join("full")).unwrap();
                fs::write(cwd.join("full/mine"), "").unwrap();
                fs::create_dir(cwd.join("empty")).unwrap();
                let mut args = vec!["extract", source, "--expect", &wrong];
                if place != "auto" {
                    args.extend(["-C", place]);
                }
                args.extend(options);
                let error = status(&piped(cwd, &args, &archive), 5);
                assert!(error.contains("not the expected one"), "{args:?}: {error}");
                assert!(error.contains(&digests[0]), "{args:?}: {error}");
                assert_eq!(names(cwd), ["empty", "full", "x.tar"], "{args:?}");
                assert_eq!(names(&cwd.join("empty")), [""; 0], "{args:?}");
                assert_eq!(names(&cwd.join("full")), ["mine"], "{args:?}");

                args[3] = &digests[0];
                status(&piped(cwd, &args, &archive), 0);
            }
        }
    }
}

#[test]
fn nothing_shows_before_the_digest_is_known() {
    let mut archive = sample();
    // What follows the end of the archive is part of the download.
    archive.extend([0; 100_000]);
    let digest = format!("sha256:{}", sha256(&archive));
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let mut child = xc(root)
        .args(["extract", "-", "-C", "out", "--expect", &digest])
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    let last = archive.len() - 1;
    input.write_all(&archive[..last]).unwrap();
    sleep(Duration::from_millis(700));
    assert_eq!(child.try_wait().unwrap(), None);
    assert!(!root.join("out/top").exists());
    input.write_all(&archive[last..]).unwrap();
    drop(input);
    assert!(child.wait().unwrap().success());
    assert_eq!(names(&root.join("out/top")), ["a", "b"]);

    // Cut short by one byte.
    let args = ["extract", "-", "-C", "cut", "--expect", &digest];
    status(&piped(root, &args, &archive[..last]), 5);
    assert_eq!(names(&root.join("cut")), [""; 0]);
}

#[test]
fn another_file_is_reported_as_such_and_not_as_damaged() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let digest = format!("sha256:{}", sha256(&sample()));
    let page = b"<!DOCTYPE html><title>404 Not Found</title>".repeat(50);
    fs::write(root.join("x.tar.gz"), &page).unwrap();
    for source in ["x.tar.gz", "-"] {
        for to in [&["-C", "out"][..], &[]] {
            let args = [&["extract", source, "--expect", &digest], to].concat();
            let error = status(&piped(root, &args, &page), 5);
            assert!(error.contains("not the expected one"), "{args:?}: {error}");
        }
    }
    // The right file, which is no archive.
    let right = format!("sha256:{}", sha256(&page));
    let error = run(
        root,
        &["extract", "x.tar.gz", "--expect", &right, "-C", "out"],
    );
    let error = status(&error, 4);
    assert!(!error.contains("expected one"), "{error}");
}

#[test]
fn a_single_compressed_file_is_checked_too() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let packed = zstd::encode_all(&b"text"[..], 3).unwrap();
    fs::write(root.join("notes.zst"), &packed).unwrap();
    let wrong = format!("sha256:{}", sha256(b""));
    let right = format!("sha256:{}", sha256(&packed));
    for to in [&["-C", "out"][..], &[]] {
        let args = |digest| [&["extract", "notes.zst", "--expect", digest], to].concat();
        status(&run(root, &args(&wrong)), 5);
        let place = if to.is_empty() { "notes" } else { "out/notes" };
        assert!(!root.join(place).exists());
        status(&run(root, &args(&right)), 0);
        assert_eq!(fs::read(root.join(place)).unwrap(), b"text");
    }
}

#[test]
fn a_sums_file_says_what_to_expect() {
    let archive = sample();
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir(root.join("dl")).unwrap();
    fs::write(root.join("dl/x.tar"), &archive).unwrap();
    let extract = |sums: &str| {
        fs::write(root.join("SHA256SUMS"), sums).unwrap();
        let _ = fs::remove_dir_all(root.join("out"));
        let args = ["extract", "dl/x.tar", "--sums", "SHA256SUMS", "-C", "out"];
        run(root, &args)
    };
    let (good, bad) = (sha256(&archive), sha256(b""));
    status(&extract(&format!("{bad}  y.tar\n{good}  x.tar\n")), 0);
    let blake = blake3::hash(&archive).to_hex();
    status(&extract(&format!("{blake}  x.tar\n")), 0);
    // Every line for it must be right.
    status(&extract(&format!("{good}  x.tar\n{bad}  x.tar\n")), 5);
    let missing = status(&extract(&format!("{good}  y.tar\n")), 3);
    assert!(missing.contains("no line for x.tar"), "{missing}");
    assert!(!root.join("out").exists());

    let args = ["extract", "-", "--sums", "SHA256SUMS", "-C", "out"];
    let error = status(&piped(root, &args, &archive), 2);
    assert!(error.contains("--expect"), "{error}");
    let error = run(root, &["extract", "dl/x.tar", "--expect", &good]);
    let error = status(&error, 2);
    assert!(error.contains("sha256:"), "{error}");
}

/// A key, and a minisign signature of `contents` by it.
fn minisig(contents: &[u8], comment: &str) -> (minisign::PublicKey, String) {
    let keys = minisign::KeyPair::generate_unencrypted_keypair().unwrap();
    let sign = minisign::sign(None, &keys.sk, contents, Some(comment), None);
    (keys.pk, sign.unwrap().into_string())
}

#[test]
fn a_minisign_signature_is_checked_before_anything_shows() {
    let archive = sample();
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join("x.tar"), &archive).unwrap();
    let (key, signature) = minisig(&archive, "timestamp:1 file:x.tar");
    let (other, _) = minisig(b"", "");
    fs::write(root.join("x.tar.minisig"), &signature).unwrap();
    let text = key.to_box().unwrap().into_string();
    fs::write(root.join("their.pub"), text).unwrap();
    let (key, other) = (key.to_base64(), other.to_base64());

    let signed = ["--sig", "x.tar.minisig", "--by"];
    for source in ["x.tar", "-"] {
        for place in [&["-C", "out"][..], &["-C", "full"], &[]] {
            let extract = |options: &[&str], input: &[u8]| {
                let _ = fs::remove_dir_all(root.join("out"));
                let _ = fs::remove_dir_all(root.join("top"));
                fs::create_dir_all(root.join("full")).unwrap();
                let _ = fs::remove_dir_all(root.join("full/top"));
                fs::write(root.join("full/mine"), "").unwrap();
                fs::write(root.join("x.tar"), input).unwrap();
                let args = [&["extract", source], place, options].concat();
                piped(root, &args, input)
            };
            let nothing = || {
                assert!(!root.join("out/top").exists() && !root.join("top").exists());
                assert_eq!(names(&root.join("full")), ["mine"]);
            };
            let digest = format!("sha256:{}", sha256(&archive));
            for by in ["their.pub", &key] {
                status(&extract(&[&signed[..], &[by]].concat(), &archive), 0);
                let both = [&signed[..], &[by, "--expect", &digest]].concat();
                status(&extract(&both, &archive), 0);
            }
            // By another key, of another archive, and no signature.
            let error = status(&extract(&[&signed[..], &[&other]].concat(), &archive), 10);
            assert!(error.contains("signature"), "{error}");
            nothing();
            let mut changed = archive.clone();
            changed[600] ^= 1;
            let error = status(&extract(&[&signed[..], &[&key]].concat(), &changed), 10);
            assert!(error.contains("signature is not good"), "{error}");
            nothing();
            let none = ["--sig", "none.minisig", "--by", &key];
            let error = status(&extract(&none, &archive), 10);
            assert!(error.contains("missing"), "{error}");
            nothing();
            // A wrong digest is told apart.
            let both = [&signed[..], &[&key, "--expect", &digest]].concat();
            status(&extract(&both, &changed), 5);
            nothing();
            // Nobody is trusted yet.
            status(&extract(&signed[..2], &archive), 8);
            nothing();
        }
    }
    fs::write(root.join("x.tar.minisig"), "garbage").unwrap();
    let args = ["extract", "x.tar", "--sig", "x.tar.minisig", "--by", &key];
    status(&run(root, &args), 10);
    fs::write(root.join("x.tar.minisig"), &signature).unwrap();
    let args = ["extract", "x.tar", "--sig", "x.tar.minisig", "--by", "who"];
    let error = status(&run(root, &args), 2);
    assert!(error.contains("no trusted signer"), "{error}");
}

#[test]
fn a_release_signed_by_xc_is_checked_through_its_manifest() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir(root.join("top")).unwrap();
    fs::write(root.join("top/a"), "a").unwrap();
    for args in [
        &["key", "new", "--sign", "release"][..],
        &["key", "new", "--sign", "other"],
        &["create", "x.tar.zst", "top", "--sign", "release"],
    ] {
        status(&run(root, args), 0);
    }
    let extract = |options: &[&str]| {
        let _ = fs::remove_dir_all(root.join("out"));
        run(
            root,
            &[&["extract", "x.tar.zst", "-C", "out", "--sig"], options].concat(),
        )
    };
    let hybrid = "x.tar.zst.manifest.sig";
    status(&extract(&[hybrid, "--by", "release"]), 0);
    assert_eq!(names(&root.join("out/top")), ["a"]);
    status(&extract(&[hybrid]), 8);
    status(&extract(&[hybrid, "--by", "other"]), 10);
    assert!(!root.join("out").exists());
    let error = status(
        &extract(&["x.tar.zst.manifest.minisig", "--by", "release"]),
        2,
    );
    assert!(error.contains(".manifest.sig"), "{error}");

    let mut bytes = fs::read(root.join("x.tar.zst")).unwrap();
    bytes.push(0);
    fs::write(root.join("x.tar.zst"), bytes).unwrap();
    let error = status(&extract(&[hybrid, "--by", "release"]), 10);
    assert!(error.contains("not the one"), "{error}");
    assert!(!root.join("out").exists());
}
