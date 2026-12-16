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
