use serde_json::Value;
use std::fs::{self, File};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn command(root: &Path, data: &str, args: &[&str]) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_xc"));
    command
        .current_dir(root)
        .env("XDG_DATA_HOME", root.join(data))
        .arg("--no-config")
        .args(args);
    command
}

fn run(root: &Path, args: &[&str]) -> Output {
    command(root, "data", args).output().unwrap()
}

fn success(output: Output) -> Vec<u8> {
    assert!(output.status.success(), "{output:?}");
    output.stdout
}

fn failure(output: Output, expected: &str) {
    assert!(!output.status.success(), "{output:?}");
    assert!(
        String::from_utf8_lossy(&output.stderr).contains(expected),
        "{output:?}"
    );
}

fn paths(root: &Path, name: &str) -> (PathBuf, PathBuf) {
    let directory = root.join("data/xcalibur/xc/keys/signing");
    (
        directory.join(format!("{name}.key")),
        directory.join(format!("{name}.pub")),
    )
}

fn archive(root: &Path, name: &str) {
    fs::write(root.join("note"), b"signed contents").unwrap();
    success(run(root, &["create", name, "note", "--manifest"]));
}

#[test]
fn named_keys_publish_both_public_halves_and_sign_by_name() {
    let scratch = tempfile::tempdir().unwrap();
    let root = scratch.path();
    let new = ["key", "new", "--sign", "release", "--json"];
    let info: Value = serde_json::from_slice(&success(run(root, &new))).unwrap();
    assert_eq!(info["kind"], "signing");
    assert_eq!(info["name"], "release");
    assert_eq!(info["protected"], false);
    assert!(info["fingerprint"].as_str().unwrap().starts_with("xc:"));
    let (private, public) = paths(root, "release");
    assert_eq!(
        fs::metadata(private.parent().unwrap())
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o700
    );
    assert_eq!(
        fs::metadata(&private).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert_eq!(
        fs::read(&public).unwrap(),
        info["public_key"].as_str().unwrap().as_bytes()
    );
    failure(run(root, &new), "already exists");
    failure(
        run(root, &["key", "new", "--sign", "../outside"]),
        "key names must",
    );

    let listed: Value =
        serde_json::from_slice(&success(run(root, &["key", "list", "--sign", "--json"]))).unwrap();
    assert_eq!(listed, serde_json::json!([info]));
    let bundle = success(run(root, &["key", "show", "--sign", "release"]));
    fs::write(root.join("published-key"), &bundle).unwrap();
    assert_eq!(bundle, fs::read(public).unwrap());

    archive(root, "note.tar.zst");
    success(run(root, &["sign", "note.tar.zst", "--key", "release"]));
    success(run(root, &["verify", "note.tar.zst", "--key", "release"]));
    success(
        command(
            root,
            "recipient",
            &["verify", "note.tar.zst", "--key", "./published-key"],
        )
        .output()
        .unwrap(),
    );
    if Command::new("minisign").arg("-v").output().is_ok() {
        success(
            Command::new("minisign")
                .current_dir(root)
                .args(["-V", "-m", "note.tar.zst.manifest", "-p", "published-key"])
                .output()
                .unwrap(),
        );
    }
}

#[test]
fn protected_keys_unlock_with_file_or_descriptor_and_recover_from_paper() {
    let scratch = tempfile::tempdir().unwrap();
    let root = scratch.path();
    fs::write(root.join("passphrase"), b"test vault passphrase\n").unwrap();
    fs::write(root.join("wrong"), b"incorrect").unwrap();
    success(run(
        root,
        &[
            "key",
            "new",
            "--sign",
            "release",
            "--protect",
            "--weak-ok",
            "--password-file",
            "passphrase",
        ],
    ));
    let (key, _) = paths(root, "release");
    let protected = fs::read(&key).unwrap();
    assert!(protected.starts_with(b"age-encryption.org/v1\n"));
    assert!(
        !protected
            .windows(b"BEGIN XC SIGNING KEY".len())
            .any(|window| window == b"BEGIN XC SIGNING KEY")
    );
    let public = success(run(root, &["key", "show", "--sign", "release"]));

    archive(root, "note.tar.zst");
    failure(
        run(
            root,
            &[
                "sign",
                "note.tar.zst",
                "--key",
                "release",
                "--password-file",
                "wrong",
            ],
        ),
        "could not unlock",
    );
    assert!(!root.join("note.tar.zst.manifest.sig").exists());
    let sign = [
        "sign",
        "note.tar.zst",
        "--key",
        "release",
        "--password-fd",
        "0",
    ];
    success(
        command(root, "data", &sign)
            .stdin(File::open(root.join("passphrase")).unwrap())
            .output()
            .unwrap(),
    );
    success(run(root, &["verify", "note.tar.zst", "--key", "release"]));

    let paper = success(run(
        root,
        &[
            "key",
            "export",
            "--sign",
            "release",
            "--paper",
            "--password-file",
            "passphrase",
        ],
    ));
    let printable = String::from_utf8(paper.clone()).unwrap();
    assert!(printable.contains("-----BEGIN XC SIGNING KEY V1-----"));
    assert!(printable.contains('█'));
    let mut damaged = paper.clone();
    let index = damaged.windows(4).position(|line| line == b"001 ").unwrap() + 4;
    damaged[index] = if damaged[index] == b'A' { b'B' } else { b'A' };
    fs::write(root.join("damaged.txt"), damaged).unwrap();
    failure(
        run(
            root,
            &[
                "key",
                "import",
                "--sign",
                "broken",
                "--paper",
                "--input",
                "damaged.txt",
            ],
        ),
        "paper key line 1",
    );
    assert!(!paths(root, "broken").0.exists());

    fs::write(root.join("paper.txt"), paper).unwrap();
    success(
        command(root, "recovered", &["key", "import", "--sign", "--paper"])
            .stdin(File::open(root.join("paper.txt")).unwrap())
            .output()
            .unwrap(),
    );
    assert_eq!(
        success(
            command(root, "recovered", &["key", "show", "--sign", "release"])
                .output()
                .unwrap()
        ),
        public
    );
    success(run(
        root,
        &[
            "key",
            "import",
            "--sign",
            "spare",
            "--paper",
            "--input",
            "paper.txt",
        ],
    ));
    let (spare, _) = paths(root, "spare");
    assert!(
        fs::read(&spare)
            .unwrap()
            .starts_with(b"-----BEGIN XC SIGNING KEY")
    );
    success(run(
        root,
        &[
            "key",
            "protect",
            "--sign",
            "spare",
            "--weak-ok",
            "--password-file",
            "passphrase",
        ],
    ));
    assert!(
        fs::read(spare)
            .unwrap()
            .starts_with(b"age-encryption.org/v1\n")
    );
    assert_eq!(
        success(run(root, &["key", "show", "--sign", "spare"])),
        public
    );
    assert_eq!(fs::read(key).unwrap(), protected);
}

#[cfg(target_os = "linux")]
#[test]
fn secret_service_unlocks_the_key_in_the_next_process() {
    if std::env::var_os("XC_TEST_KEYRING").is_none() {
        return;
    }
    let scratch = tempfile::tempdir().unwrap();
    let root = scratch.path();
    fs::write(root.join("passphrase"), b"test vault passphrase\n").unwrap();
    success(run(root, &["key", "new", "--sign", "release"]));
    let enroll = [
        "key",
        "protect",
        "--sign",
        "release",
        "--keyring",
        "--weak-ok",
        "--password-file",
        "passphrase",
    ];
    let private = paths(root, "release").0;
    let original = fs::read(&private).unwrap();
    failure(
        command(root, "data", &enroll)
            .env(
                "DBUS_SESSION_BUS_ADDRESS",
                format!("unix:path={}", root.join("absent-bus").display()),
            )
            .output()
            .unwrap(),
        "could not save passphrase in the system keyring",
    );
    assert_eq!(fs::read(&private).unwrap(), original);
    success(run(root, &enroll));
    assert!(
        fs::read(paths(root, "release").0)
            .unwrap()
            .starts_with(b"age-encryption.org/v1\n")
    );
    // An encryption key's passphrase is kept the same way (PQ3.4).
    success(run(root, &["key", "new", "vault"]));
    let enroll = ["key", "protect", "vault", "--keyring", "--weak-ok"];
    success(run(
        root,
        &[&enroll[..], &["--password-file", "passphrase"]].concat(),
    ));
    fs::remove_file(root.join("passphrase")).unwrap();
    archive(root, "note.tar.zst");
    success(run(
        root,
        &["create", "v.tar.age", "note.tar.zst", "-r", "vault"],
    ));
    success(run(root, &["test", "v.tar.age"]));
    success(run(root, &["sign", "note.tar.zst", "--key", "release"]));
    success(run(root, &["verify", "note.tar.zst", "--key", "release"]));
}
