//! `xc rekey` (PQ6.1, PQ6.2, PQ6.4) and `xc convert` into age (PQ6.3).

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const XC: &str = env!("CARGO_BIN_EXE_xc");
/// In a member's name and in its contents.
const MARKER: &str = "zanzibar-ledger";

/// Run xc as someone whose keys are under `who`.
fn xc(root: &Path, who: &str, args: &[&str]) -> Output {
    let home = root.join("people").join(who);
    fs::create_dir_all(root.join("tmp")).unwrap();
    Command::new(XC)
        .current_dir(root)
        .env("HOME", &home)
        .env("XDG_DATA_HOME", home.join("data"))
        .env("XDG_CACHE_HOME", home.join("cache"))
        .env("XDG_CONFIG_HOME", home.join("config"))
        .env("TMPDIR", root.join("tmp"))
        .arg("--no-config")
        .args(args)
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap()
}

fn ok(root: &Path, who: &str, args: &[&str]) -> String {
    let output = xc(root, who, args);
    assert!(output.status.success(), "{who}: xc {args:?}: {output:?}");
    String::from_utf8(output.stdout).unwrap()
}

fn fails(root: &Path, who: &str, args: &[&str], words: &str) -> String {
    let output = xc(root, who, args);
    assert!(!output.status.success(), "{who}: xc {args:?} passed");
    let said = String::from_utf8(output.stderr).unwrap();
    assert!(said.contains(words), "{who}: xc {args:?}: {said}");
    said
}

/// A key for `who`, whose public half goes to the file `who.pub`.
fn person(root: &Path, who: &str, classic: bool) {
    let mut args = vec!["key", "new", "me"];
    args.extend(classic.then_some("--classic"));
    ok(root, who, &args);
    fs::write(
        root.join(format!("{who}.pub")),
        ok(root, who, &["key", "show", "me"]),
    )
    .unwrap();
}

fn root() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_owned();
    fs::create_dir(root.join("src")).unwrap();
    let text = format!("{MARKER} and more\n").repeat(100);
    fs::write(root.join(format!("src/{MARKER}.txt")), text).unwrap();
    (dir, root)
}

fn reads(root: &Path, who: &str, archive: &str) -> bool {
    let member = format!("src/{MARKER}.txt");
    let output = xc(root, who, &["cat", archive, &member]);
    let original = fs::read(root.join(&member)).unwrap();
    assert_eq!(output.status.success(), output.stdout == original);
    output.status.success()
}

#[test]
fn recipients_come_and_go_in_the_header_alone() {
    let (_dir, root) = root();
    let root = root.as_path();
    for who in ["ann", "bob", "cat"] {
        person(root, who, false);
    }
    let a = "a.tar.zst.age";
    ok(
        root,
        "ann",
        &["create", a, "src", "-R", "ann.pub", "-R", "bob.pub"],
    );
    let tail = |name: &str| {
        let bytes = fs::read(root.join(name)).unwrap();
        bytes[bytes.len() - 500..].to_vec()
    };
    let before = tail(a);
    // A checksum beside the archive follows it.
    fs::write(root.join("a.tar.zst.age.sha256"), "old\n").unwrap();

    // Whose stanza is whose can't be seen, so it takes the key to take one away.
    fails(
        root,
        "ann",
        &["rekey", a, "--remove", "bob.pub"],
        "identity",
    );
    let key = fs::read_dir(root.join("people/bob/data/xcalibur/xc/keys/encryption"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| path.extension().is_some_and(|end| end == "key"))
        .unwrap();
    let key = key.to_str().unwrap();
    let said = ok(
        root,
        "ann",
        &["rekey", a, "--add", "-R", "cat.pub", "--remove", key],
    );
    assert!(
        said.contains("changed only the header, to 2 post-quantum"),
        "{said}"
    );
    assert!(reads(root, "ann", a) && reads(root, "cat", a) && !reads(root, "bob", a));
    assert!(tail(a) == before);
    let sum = fs::read_to_string(root.join("a.tar.zst.age.sha256")).unwrap();
    assert!(sum.len() > 64 && sum.contains(a), "{sum}");

    // A list replaces everyone.
    ok(root, "cat", &["rekey", a, "-R", "bob.pub"]);
    assert!(reads(root, "bob", a) && !reads(root, "ann", a) && !reads(root, "cat", a));
    assert!(tail(a) == before);
    let said = ok(root, "bob", &["rekey", a, "-R", "bob.pub", "--fresh-key"]);
    assert!(said.contains("encrypted again under a new key"), "{said}");
    assert!(reads(root, "bob", a) && tail(a) != before);

    let bytes = fs::read(root.join(a)).unwrap();
    fails(
        root,
        "ann",
        &["rekey", a, "-R", "ann.pub"],
        "none of the identities",
    );
    fails(root, "bob", &["rekey", a, "--remove", "me"], "nobody");
    fails(root, "bob", &["rekey", a, "--add"], "--add needs");
    fails(
        root,
        "bob",
        &["rekey", a, "--remove", "me", "-R", "ann.pub"],
        "--remove keeps",
    );
    fails(root, "bob", &["rekey", "src"], "is a directory");
    fails(
        root,
        "bob",
        &["rekey", "ann.pub", "-R", "ann.pub"],
        "not encrypted with age",
    );
    assert!(fs::read(root.join(a)).unwrap() == bytes);
}

#[test]
fn classical_archives_become_post_quantum_with_a_new_key() {
    let (_dir, root) = root();
    let root = root.as_path();
    person(root, "old", true);
    person(root, "new", false);
    let make = |name: &str| {
        ok(
            root,
            "old",
            &["create", name, "src", "-R", "old.pub", "--classic-ok"],
        );
    };
    make("a.tar.gz.age");
    let said = ok(root, "old", &["rekey", "a.tar.gz.age", "-R", "new.pub"]);
    assert!(
        said.contains("encrypted again under a new key, to 1 post-quantum"),
        "{said}"
    );
    assert!(reads(root, "new", "a.tar.gz.age") && !reads(root, "old", "a.tar.gz.age"));

    make("b.tar.age");
    let output = xc(
        root,
        "old",
        &["rekey", "b.tar.age", "-R", "new.pub", "--header-only"],
    );
    assert!(String::from_utf8_lossy(&output.stdout).contains("changed only the header"));
    assert!(String::from_utf8_lossy(&output.stderr).contains("--fresh-key"));
    assert!(reads(root, "new", "b.tar.age"));

    make("c.tar.age");
    let mixed = ["rekey", "c.tar.age", "--add", "-R", "new.pub"];
    fails(root, "old", &mixed, "can't share");
}

#[test]
fn a_passphrase_is_changed() {
    let (_dir, root) = root();
    let root = root.as_path();
    fs::write(root.join("one"), "correct horse battery staple\n").unwrap();
    fs::write(root.join("two"), "seventeen purple otters sing\n").unwrap();
    let a = "a.tar.zst.age";
    let make = [
        "create",
        a,
        "src",
        "--password-file",
        "one",
        "--work-factor",
        "10",
    ];
    ok(root, "ann", &make);
    let both = [
        "--password-file",
        "one",
        "--new-password-file",
        "two",
        "--work-factor",
        "10",
    ];
    ok(root, "ann", &[&["rekey", a][..], &both].concat());
    ok(root, "ann", &["test", a, "--password-file", "two"]);
    fails(
        root,
        "ann",
        &["test", a, "--password-file", "one"],
        "passphrase is wrong",
    );
}

#[test]
fn a_folder_is_changed_as_a_whole() {
    let (_dir, root) = root();
    let root = root.as_path();
    for who in ["ann", "bob"] {
        person(root, who, false);
    }
    fs::create_dir_all(root.join("backups/deep")).unwrap();
    let make = |name: &str, who: &str| {
        ok(
            root,
            who,
            &["create", name, "src", "-R", &format!("{who}.pub")],
        );
    };
    make("backups/1.tar.zst.age", "ann");
    make("backups/2.tar.age", "bob");
    make("backups/deep/3.zip.age", "ann");
    // This is no archive, so nothing touches it.
    fs::write(root.join("backups/secret.age"), "age-encryption.org/v1\n").unwrap();

    let all = [
        "rekey",
        "backups",
        "--recursive",
        "-R",
        "ann.pub",
        "-R",
        "bob.pub",
    ];
    fails(
        root,
        "ann",
        &all,
        "backups/2.tar.age: none of the identities",
    );
    assert!(reads(root, "bob", "backups/1.tar.zst.age"));
    assert!(!reads(root, "bob", "backups/deep/3.zip.age"));
    let said = fails(
        root,
        "ann",
        &[&all[..], &["--keep-going"]].concat(),
        "1 of 3 archives",
    );
    assert!(said.contains("backups/2.tar.age"), "{said}");
    assert!(reads(root, "bob", "backups/deep/3.zip.age"));
    let said = ok(root, "bob", &all);
    assert_eq!(said.lines().count(), 3, "{said}");
    assert!(reads(root, "ann", "backups/2.tar.age"));
}

#[test]
fn password_archives_move_into_age_without_plaintext_on_disk() {
    let (_dir, root) = root();
    let root = root.as_path();
    person(root, "ann", false);
    fs::write(root.join("pass"), "correct horse battery staple\n").unwrap();
    let password = ["--password-file", "pass"];
    let make = ["create", "s.zip", "src", "--encrypt", "aes"];
    ok(root, "ann", &[&make[..], &password].concat());
    fs::write(root.join("fixture"), "fixture password\n").unwrap();
    for name in ["locked-data.7z", "locked-headers.7z"] {
        let from = Path::new(env!("CARGO_MANIFEST_DIR")).join("../xc-core/tests/fixtures");
        fs::copy(from.join(name), root.join(name)).unwrap();
    }
    for (n, (input, pass)) in [
        ("s.zip", "pass"),
        ("locked-data.7z", "fixture"),
        ("locked-headers.7z", "fixture"),
    ]
    .into_iter()
    .enumerate()
    {
        for format in ["tar.zst", "zip"] {
            let output = format!("{n}.{format}.age");
            let convert = ["convert", input, &output, "-R", "ann.pub"];
            fails(root, "ann", &convert, "password");
            assert!(!root.join(&output).exists());
            let password = ["--password-file", pass];
            ok(root, "ann", &[&convert[..], &password].concat());
            if input == "s.zip" {
                assert!(reads(root, "ann", &output));
            } else {
                let said = ok(root, "ann", &["cat", &output, "inside"]);
                assert_eq!(said, "private contents");
            }
        }
    }

    // And out again, when that is what was asked.
    ok(root, "ann", &["convert", "0.tar.zst.age", "plain.tar.gz"]);
    assert!(reads(root, "ann", "plain.tar.gz"));
    fails(
        root,
        "ann",
        &["convert", "plain.tar.gz", "p.tar", "-R", "ann.pub"],
        "age-encrypted",
    );
    fails(
        root,
        "ann",
        &["convert", "plain.tar.gz", "p.7z.age", "-R", "ann.pub"],
        "no 7z",
    );
    let named = ["recompress", "plain.tar.gz", "-o", "p.tar.gz.age"];
    fails(root, "ann", &named, "would not be encrypted");
    ok(
        root,
        "ann",
        &[
            "convert",
            "plain.tar.gz",
            "q.tar.xz.age",
            "-R",
            "ann.pub",
            "--armor",
        ],
    );
    assert!(reads(root, "ann", "q.tar.xz.age"));

    for entry in fs::read_dir(root).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_some_and(|end| end == "age") {
            let bytes = fs::read(&path).unwrap();
            assert!(
                !bytes
                    .windows(MARKER.len())
                    .any(|part| part == MARKER.as_bytes())
            );
        }
    }
    assert_eq!(fs::read_dir(root.join("tmp")).unwrap().count(), 0);
}
