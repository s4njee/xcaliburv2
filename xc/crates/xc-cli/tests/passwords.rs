#![cfg(feature = "libarchive")]
use std::{
    fs,
    path::Path,
    process::{Command, Output},
};
const XC: &str = env!("CARGO_BIN_EXE_xc");
const PASSWORD: &str = "test-only-secret-4321";
fn run(root: &Path, args: &[&str]) -> Output {
    Command::new(XC)
        .current_dir(root)
        .args(args)
        .output()
        .unwrap()
}
fn ok(out: Output) -> Output {
    assert!(out.status.success(), "{out:?}");
    assert!(!String::from_utf8_lossy(&out.stderr).contains(PASSWORD));
    assert!(!String::from_utf8_lossy(&out.stdout).contains(PASSWORD));
    out
}
#[test]
fn aes_round_trip_reads_file_and_descriptor_and_tags_a_wrong_password() {
    use std::os::{fd::AsRawFd, unix::process::CommandExt};
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join("pass"), format!("{PASSWORD}\n")).unwrap();
    fs::write(root.join("wrong"), "incorrect\n").unwrap();
    fs::write(root.join("inside"), "private contents").unwrap();
    ok(run(
        root,
        &[
            "create",
            "sealed.zip",
            "inside",
            "--encrypt",
            "aes",
            "--weak-ok",
            "--password-file",
            "pass",
            "--verify",
            "--manifest",
        ],
    ));
    let sidecar = fs::read(root.join("sealed.zip.manifest")).unwrap();
    assert_eq!(ok(run(root, &["manifest", "sealed.zip"])).stdout, sidecar);
    let mut manifest = xc_core::manifest::Reader::new(sidecar.as_slice()).unwrap();
    assert!(manifest.next_member().unwrap().is_none());
    let ciphertext = fs::read(root.join("sealed.zip")).unwrap();
    assert_eq!(manifest.header().archive.bytes, ciphertext.len() as u64);
    assert_eq!(
        manifest.header().archive.digests[&xc_core::manifest::Algorithm::Blake3],
        blake3::hash(&ciphertext).to_hex().as_str()
    );
    let wrong = run(
        root,
        &[
            "extract",
            "sealed.zip",
            "-C",
            "wrong-out",
            "--password-file",
            "wrong",
        ],
    );
    assert!(!wrong.status.success());
    assert!(
        String::from_utf8_lossy(&wrong.stderr).contains("wrong_password"),
        "{wrong:?}"
    );
    assert!(!String::from_utf8_lossy(&wrong.stderr).contains(PASSWORD));
    assert!(!root.join("wrong-out/inside").exists());
    ok(run(
        root,
        &[
            "extract",
            "sealed.zip",
            "-C",
            "correct",
            "--password-file",
            "pass",
        ],
    ));
    assert_eq!(
        fs::read_to_string(root.join("correct/inside")).unwrap(),
        "private contents"
    );
    let file = fs::File::open(root.join("pass")).unwrap();
    let fd = file.as_raw_fd();
    let mut cat = Command::new(XC);
    cat.current_dir(root)
        .args(["cat", "sealed.zip", "inside", "--password-fd", "99"]);
    unsafe {
        cat.pre_exec(move || {
            if libc::dup2(fd, 99) == -1 {
                Err(std::io::Error::last_os_error())
            } else {
                Ok(())
            }
        });
    }
    assert_eq!(ok(cat.output().unwrap()).stdout, b"private contents");
    let literal = format!("--password={PASSWORD}");
    let leak = run(root, &["extract", "sealed.zip", &literal]);
    assert_eq!(leak.status.code(), Some(2));
    assert!(!String::from_utf8_lossy(&leak.stderr).contains(PASSWORD));
}
#[test]
fn weak_zip_crypto_is_labeled() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join("pass"), PASSWORD).unwrap();
    fs::write(root.join("file"), "payload").unwrap();
    let result = ok(run(
        root,
        &[
            "create",
            "legacy.zip",
            "file",
            "--encrypt",
            "zipcrypto",
            "--weak-ok",
            "--password-file",
            "pass",
        ],
    ));
    assert!(String::from_utf8_lossy(&result.stderr).contains("ZipCrypto is weak"));
    ok(run(
        root,
        &["test", "legacy.zip", "--password-file", "pass"],
    ));
}

#[test]
fn names_that_are_not_encrypted_list_without_a_password() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join("pass"), PASSWORD).unwrap();
    fs::write(root.join("one"), "payload").unwrap();
    fs::write(root.join("two"), "payload").unwrap();
    ok(run(
        root,
        &[
            "create",
            "sealed.zip",
            "one",
            "two",
            "--encrypt",
            "aes",
            "--weak-ok",
            "--password-file",
            "pass",
        ],
    ));
    for args in [
        &["list", "sealed.zip"][..],
        &["list", "sealed.zip", "--password-file", "pass"],
    ] {
        assert_eq!(ok(run(root, args)).stdout, b"one\ntwo\n", "{args:?}");
    }
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("../xc-core/tests/fixtures");
    let headers = fixtures.join("locked-headers.7z");
    let headers = headers.to_str().unwrap();
    fs::write(root.join("fixture"), "fixture password").unwrap();
    for extra in [&[][..], &["-l"], &["--json"]] {
        let mut args = vec!["list", headers, "--password-file", "fixture"];
        args.extend(extra);
        let listed = ok(run(root, &args));
        assert!(
            String::from_utf8_lossy(&listed.stdout).contains("inside"),
            "{args:?}: {listed:?}"
        );
        args[3] = "pass";
        let refused = run(root, &args);
        assert!(
            String::from_utf8_lossy(&refused.stderr).contains("wrong_password"),
            "{args:?}: {refused:?}"
        );
    }
}

/// ENC-2, PQ8.1: xc and 7-Zip read each other's encrypted 7z archives.
#[test]
fn an_encrypted_7z_hides_its_names_and_goes_both_ways_with_7zip() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join("pass"), format!("{PASSWORD}\n")).unwrap();
    fs::create_dir_all(root.join("in/folder")).unwrap();
    fs::write(root.join("in/a"), "private contents\n".repeat(9000)).unwrap();
    fs::write(root.join("in/empty"), "").unwrap();
    std::os::unix::fs::symlink("../a", root.join("in/folder/link")).unwrap();
    fs::write(root.join("in/z"), "the last one").unwrap();
    let pass = ["--password-file", "pass"];
    let create = [
        "create",
        "sealed.7z",
        "in",
        "--encrypt",
        "aes",
        "--weak-ok",
        "--verify",
        "--manifest",
    ];
    let made = ok(run(root, &[&create[..], &pass].concat()));
    // The advice about names is for ZIP.
    assert!(!String::from_utf8_lossy(&made.stderr).contains("stay readable"));
    let sidecar = fs::read(root.join("sealed.7z.manifest")).unwrap();
    let mut manifest = xc_core::manifest::Reader::new(sidecar.as_slice()).unwrap();
    assert!(manifest.next_member().unwrap().is_none());

    let list = run(root, &["list", "sealed.7z"]);
    assert!(!list.status.success());
    let said = String::from_utf8_lossy(&list.stderr).into_owned();
    assert!(said.contains("encrypted headers"), "{said}");
    let info = ok(run(root, &[&["info", "sealed.7z"][..], &pass].concat()));
    assert!(String::from_utf8_lossy(&info.stdout).contains("and the list of entries"));

    let check = |out: &str| {
        for name in ["a", "empty", "z"] {
            assert!(
                fs::read(root.join(out).join("in").join(name)).unwrap()
                    == fs::read(root.join("in").join(name)).unwrap(),
                "{out} {name}"
            );
        }
        let link = fs::read_link(root.join(out).join("in/folder/link")).unwrap();
        assert_eq!(link, Path::new("../a"), "{out}");
    };
    let extract = |archive: &str, out: &str| {
        ok(run(
            root,
            &[&["extract", archive, "-C", out][..], &pass].concat(),
        ));
        check(out);
    };
    extract("sealed.7z", "ours");

    let edited = run(root, &[&["rm", "sealed.7z", "in/a"][..], &pass].concat());
    assert!(
        !edited.status.success(),
        "the new one would not be encrypted"
    );
    let zipcrypto = ["create", "x.7z", "in", "--encrypt", "zipcrypto"];
    let refused = run(root, &[&zipcrypto[..], &pass].concat());
    assert!(String::from_utf8_lossy(&refused.stderr).contains("--encrypt aes"));
    let tar = ["create", "x.tar.gz", "in", "--encrypt", "aes"];
    let refused = run(root, &[&tar[..], &pass].concat());
    assert!(String::from_utf8_lossy(&refused.stderr).contains(".tar.zst.age"));

    if Command::new("7z").arg("i").output().is_err() {
        eprintln!("without 7z, only xc has read the archive");
        return;
    }
    let seven = |args: &[&str]| {
        let out = Command::new("7z").current_dir(root).args(args).output();
        let out = out.unwrap();
        assert!(out.status.success(), "{args:?}: {out:?}");
    };
    let password = format!("-p{PASSWORD}");
    seven(&["t", &password, "sealed.7z"]);
    seven(&["x", "-snld", &password, "-otheirs", "sealed.7z"]);
    check("theirs");
    ok(run(root, &["create", "open.7z", "in"]));
    seven(&["t", "open.7z"]);
    ok(run(root, &["create", "stored.7z", "in", "--level", "0"]));
    seven(&["t", "stored.7z"]);
    for (archive, headers) in [("names.7z", "-mhe=off"), ("hidden.7z", "-mhe=on")] {
        seven(&["a", "-snl", headers, &password, archive, "in"]);
        extract(archive, archive.strip_suffix(".7z").unwrap());
    }
}
