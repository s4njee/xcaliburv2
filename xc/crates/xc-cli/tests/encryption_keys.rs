//! PQ2 and PQ3: encryption keys xc keeps, saved recipients, and who archives go to by default.
//! ENC-3 and PQ5.1: what must never show.

use std::fs;
use std::os::fd::AsRawFd;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Command, Output, Stdio};

const XC: &str = env!("CARGO_BIN_EXE_xc");
const STRONG: &str = "mV7qLw2ZtR9xKc4B";

fn command(root: &Path, args: &[&str]) -> Command {
    let mut command = Command::new(XC);
    command
        .current_dir(root)
        .env("XDG_DATA_HOME", root.join("data"))
        .env("XDG_CONFIG_HOME", root.join("config"))
        .env("XDG_CACHE_HOME", root.join("cache"))
        .args(args)
        .stdin(Stdio::null());
    command
}

fn run(root: &Path, args: &[&str]) -> Output {
    command(root, args).output().unwrap()
}

#[track_caller]
fn ok(root: &Path, args: &[&str]) -> String {
    let output = run(root, args);
    assert!(output.status.success(), "{args:?}: {output:?}");
    String::from_utf8(output.stdout).unwrap()
}

/// Run and return what it said on stderr.
#[track_caller]
fn says(root: &Path, args: &[&str]) -> String {
    let output = run(root, args);
    assert!(output.status.success(), "{args:?}: {output:?}");
    String::from_utf8(output.stderr).unwrap()
}

#[track_caller]
fn fails(root: &Path, args: &[&str], words: &str) -> String {
    let output = run(root, args);
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(!output.status.success(), "{args:?} should fail");
    assert!(stderr.contains(words), "{args:?}: {stderr}");
    stderr
}

fn scratch() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir(dir.path().join("src")).unwrap();
    fs::write(dir.path().join("src/note.txt"), "the contents\n").unwrap();
    fs::write(dir.path().join("strong"), STRONG).unwrap();
    dir
}

#[test]
fn a_new_key_is_post_quantum_and_opens_archives_by_itself() {
    let dir = scratch();
    let root = dir.path();
    let made = ok(root, &["key", "new", "laptop"]);
    let fingerprint = made.trim().strip_prefix("laptop  ").unwrap();
    assert!(fingerprint.starts_with("xc:"), "{made}");

    let stored = root.join("data/xcalibur/xc/keys/encryption/laptop.key");
    let mode = fs::metadata(&stored).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);
    let text = fs::read_to_string(&stored).unwrap();
    assert!(
        text.lines()
            .any(|line| line.starts_with("AGE-SECRET-KEY-PQ-1"))
    );

    let public = ok(root, &["key", "show", "laptop"]);
    assert!(public.starts_with("age1pq1") && public.lines().count() == 1);
    let list = ok(root, &["key", "list", "--json"]);
    let list: serde_json::Value = serde_json::from_str(&list).unwrap();
    assert_eq!(list[0]["name"], "laptop");
    assert_eq!(list[0]["kind"], "encryption");
    assert_eq!(list[0]["fingerprint"], fingerprint);
    assert_eq!(list[0]["post_quantum"], true);
    assert_eq!(list[0]["protected"], false);

    assert_eq!(
        says(root, &["create", "a.tar.zst.age", "src", "-r", "laptop"]),
        ""
    );
    assert!(ok(root, &["list", "a.tar.zst.age"]).contains("src/note.txt"));
    assert_eq!(
        ok(root, &["cat", "a.tar.zst.age", "src/note.txt"]),
        "the contents\n"
    );
    ok(root, &["extract", "a.tar.zst.age", "-C", "out"]);
    ok(root, &["test", "a.tar.zst.age", "--identity", "laptop"]);
    // The stored file is an age identity file, so it works by path too.
    ok(
        root,
        &[
            "test",
            "a.tar.zst.age",
            "--identity",
            stored.to_str().unwrap(),
        ],
    );
    // From a pipe, whose header can't be looked at first.
    let piped = command(root, &["list", "-"])
        .stdin(fs::File::open(root.join("a.tar.zst.age")).unwrap())
        .output()
        .unwrap();
    assert!(piped.status.success(), "{piped:?}");

    // A second key of the same kind does not get in the way; without the right one it fails.
    ok(root, &["key", "new", "aaa"]);
    ok(root, &["test", "a.tar.zst.age"]);
    fails(
        root,
        &["test", "a.tar.zst.age", "--identity", "aaa"],
        "none of the identities",
    );
    fails(root, &["key", "new", "laptop"], "exist");
}

#[test]
fn classic_keys_warn_and_can_be_refused() {
    let dir = scratch();
    let root = dir.path();
    assert!(says(root, &["key", "new", "old", "--classic"]).contains("quantum"));
    ok(root, &["key", "new", "new"]);
    let create = ["create", "a.tar.age", "src", "-r", "old", "--overwrite"];
    assert!(says(root, &create).contains("--classic-ok"));
    assert_eq!(says(root, &[&create[..], &["--classic-ok"]].concat()), "");
    ok(root, &["test", "a.tar.age"]);
    fails(
        root,
        &[&create[..], &["-r", "new"]].concat(),
        "post-quantum",
    );

    let refused = command(root, &[&create[..], &["--classic-ok"]].concat())
        .env("XC_ENCRYPT_REQUIRE_PQ", "true")
        .output()
        .unwrap();
    assert!(!refused.status.success());
    assert!(String::from_utf8_lossy(&refused.stderr).contains("require-pq"));
}

#[test]
fn a_protected_key_unlocks_with_its_passphrase() {
    let dir = scratch();
    let root = dir.path();
    let protect = ["--protect", "--password-file", "strong"];
    ok(root, &[&["key", "new", "vault"][..], &protect].concat());
    let stored = root.join("data/xcalibur/xc/keys/encryption/vault.key");
    assert!(
        fs::read(&stored)
            .unwrap()
            .starts_with(b"age-encryption.org/v1\n-> scrypt ")
    );
    ok(root, &["create", "a.tar.age", "src", "-r", "vault"]);
    fails(root, &["test", "a.tar.age"], "vault is protected");
    ok(root, &["test", "a.tar.age", "--password-file", "strong"]);
    fs::write(root.join("wrong"), "no").unwrap();
    fails(
        root,
        &["test", "a.tar.age", "--password-file", "wrong"],
        "does not unlock the key vault",
    );
    // An encrypted identity file from elsewhere unlocks the same way.
    let stored = stored.to_str().unwrap();
    let elsewhere = root.join("copy.age");
    fs::copy(stored, &elsewhere).unwrap();
    ok(
        root,
        &[
            "test",
            "a.tar.age",
            "--identity",
            "copy.age",
            "--password-file",
            "strong",
        ],
    );
    // An unprotected key that fits is used before anyone is asked for a passphrase.
    ok(root, &["key", "new", "zebra"]);
    ok(root, &["create", "b.tar.age", "src", "-r", "zebra"]);
    ok(root, &["test", "b.tar.age"]);
    // Protecting a key later keeps it the same key.
    ok(
        root,
        &["key", "protect", "zebra", "--password-file", "strong"],
    );
    fails(root, &["test", "b.tar.age"], "protected");
    ok(root, &["test", "b.tar.age", "--password-file", "strong"]);
}

#[test]
fn an_identity_comes_from_a_descriptor() {
    let dir = scratch();
    let root = dir.path();
    ok(root, &["key", "new", "me"]);
    ok(root, &["create", "a.tar.age", "src", "-r", "me"]);
    let key = root.join("data/xcalibur/xc/keys/encryption/me.key");
    let moved = root.join("moved");
    fs::rename(&key, &moved).unwrap();
    fs::remove_file(key.with_extension("pub")).unwrap();
    fails(root, &["test", "a.tar.age"], "--identity");
    let file = fs::File::open(&moved).unwrap();
    let fd = file.as_raw_fd();
    let mut test = command(root, &["test", "a.tar.age", "--identity-fd", "200"]);
    // Far above what the other tests of this process have open. The copy outlives the exec.
    // SAFETY: fcntl is async-signal-safe.
    unsafe {
        test.pre_exec(move || {
            if libc::fcntl(fd, libc::F_DUPFD, 200) != 200 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let output = test.output().unwrap();
    assert!(output.status.success(), "{output:?}");
}

#[test]
fn recipients_have_names_and_defaults() {
    let dir = scratch();
    let root = dir.path();
    for name in ["ann", "bob", "me"] {
        ok(root, &["key", "new", name]);
    }
    let (ann, bob) = (
        ok(root, &["key", "show", "ann"]),
        ok(root, &["key", "show", "bob"]),
    );
    let info = ok(root, &["key", "show", "ann", "--json"]);
    let info: serde_json::Value = serde_json::from_str(&info).unwrap();
    let fingerprint = info["fingerprint"].as_str().unwrap();

    // One person, with the fingerprint they read out; it is the one their own key list shows.
    let add = [
        "key",
        "add-recipient",
        "friend",
        ann.trim(),
        "--fingerprint",
    ];
    fails(
        root,
        &[&add[..], &["xc:0000-0000-0000-0000"]].concat(),
        "nothing was saved",
    );
    let added = ok(root, &[&add[..], &[fingerprint]].concat());
    assert_eq!(added, format!("friend  {fingerprint}\n"));
    fails(
        root,
        &["key", "add-recipient", "friend", bob.trim()],
        "--replace",
    );
    fails(
        root,
        &["key", "add-recipient", "me", bob.trim()],
        "your own",
    );
    fails(root, &["key", "new", "friend"], "saved recipients");

    // A group, from a file, with a name in it too.
    fs::write(root.join("keys"), format!("# the team\n{ann}{bob}")).unwrap();
    ok(root, &["key", "add-recipient", "team", "--file", "keys"]);
    assert_eq!(ok(root, &["key", "show", "team"]), format!("{ann}{bob}"));
    assert!(ok(root, &["key", "list"]).contains("  recipient  2 keys"));
    ok(root, &["create", "a.tar.age", "src", "-r", "team"]);
    for name in ["ann", "bob"] {
        ok(root, &["test", "a.tar.age", "--identity", name]);
    }
    fails(root, &["test", "a.tar.age", "--identity", "me"], "none of");
    fails(
        root,
        &["create", "x.tar.age", "src", "-r", "nobody"],
        "called nobody",
    );

    // The setting, then the folder's file, which wins, and -r, which beats both.
    fs::create_dir_all(root.join("config/xc")).unwrap();
    fs::write(
        root.join("config/xc/config.toml"),
        "[encrypt]\nrecipients = [\"me\", \"friend\"]\n",
    )
    .unwrap();
    let said = says(root, &["create", "b.tar.age", "src"]);
    assert!(
        said.contains("from encrypt.recipients") && said.contains(fingerprint),
        "{said}"
    );
    ok(root, &["test", "b.tar.age", "--identity", "me"]);
    ok(root, &["test", "b.tar.age", "--identity", "ann"]);
    fs::write(root.join(".xc-recipients"), "# below here\nbob\n").unwrap();
    let said = says(root, &["create", "c.tar.age", "src"]);
    assert!(said.contains(".xc-recipients"), "{said}");
    ok(root, &["test", "c.tar.age", "--identity", "bob"]);
    fails(root, &["test", "c.tar.age", "--identity", "me"], "none of");
    assert_eq!(says(root, &["create", "d.tar.age", "src", "-r", "me"]), "");
    ok(root, &["test", "d.tar.age", "--identity", "me"]);
    // A passphrase that is given is used, whatever the defaults say.
    ok(
        root,
        &["create", "e.tar.age", "src", "--password-file", "strong"],
    );
    ok(root, &["test", "e.tar.age", "--password-file", "strong"]);
    // Two folders that disagree are a mistake to ask about.
    fs::create_dir(root.join("other")).unwrap();
    fs::write(root.join("other/.xc-recipients"), "me\n").unwrap();
    fails(root, &["create", "f.tar.age", "src", "other"], "different");
}

#[test]
fn a_key_comes_back_from_paper() {
    let dir = scratch();
    let root = dir.path();
    ok(root, &["key", "new", "offline"]);
    ok(root, &["create", "a.tar.age", "src", "-r", "offline"]);
    let paper = ok(root, &["key", "export", "offline", "--paper"]);
    assert!(paper.contains("BEGIN XC ENCRYPTION KEY V1") && paper.contains("age -d -i"));
    let folder = root.join("data/xcalibur/xc/keys/encryption");
    for file in ["offline.key", "offline.pub"] {
        fs::rename(folder.join(file), root.join(file)).unwrap();
    }
    fails(root, &["test", "a.tar.age"], "--identity");
    fs::write(root.join("paper"), &paper).unwrap();
    ok(root, &["key", "import", "--paper", "--input", "paper"]);
    ok(root, &["test", "a.tar.age"]);
    assert_eq!(
        fs::read(folder.join("offline.key")).unwrap(),
        fs::read(root.join("offline.key")).unwrap()
    );
    // One wrong character on a line is found.
    let line = paper
        .lines()
        .find(|line| line.starts_with("01 "))
        .unwrap_or_else(|| {
            paper
                .lines()
                .skip_while(|line| !line.contains("BEGIN"))
                .nth(2)
                .unwrap()
        });
    let changed: String = line
        .char_indices()
        .map(|(i, c)| match (i, c) {
            (8, 'A') => 'B',
            (8, _) => 'A',
            _ => c,
        })
        .collect();
    fs::write(root.join("bad"), paper.replacen(line, &changed, 1)).unwrap();
    fails(
        root,
        &["key", "import", "again", "--paper", "--input", "bad"],
        "checksum",
    );
}

#[test]
fn armoured_archives_are_text_and_open_the_same() {
    let dir = scratch();
    let root = dir.path();
    ok(root, &["key", "new", "me"]);
    ok(
        root,
        &["create", "a.tar.zst.age", "src", "-r", "me", "--armor"],
    );
    let text = fs::read_to_string(root.join("a.tar.zst.age")).unwrap();
    assert!(text.starts_with("-----BEGIN AGE ENCRYPTED FILE-----\n"));
    assert!(
        text.trim_end()
            .ends_with("-----END AGE ENCRYPTED FILE-----")
    );
    assert_eq!(
        ok(root, &["cat", "a.tar.zst.age", "src/note.txt"]),
        "the contents\n"
    );
    ok(root, &["extract", "a.tar.zst.age", "-C", "out"]);
    let piped = ok(
        root,
        &[
            "create",
            "-",
            "src",
            "--encrypt",
            "age",
            "-r",
            "me",
            "--armor",
        ],
    );
    assert!(piped.starts_with("-----BEGIN AGE"));

    // More than 16 MiB is refused, and no part of it is published.
    let mut noise = vec![0u8; 17 << 20];
    let mut state = 0x9e37_79b9_7f4a_7c15_u64;
    for bytes in noise.as_chunks_mut::<8>().0 {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        *bytes = state.to_le_bytes();
    }
    fs::write(root.join("noise"), noise).unwrap();
    fails(
        root,
        &["create", "big.tar.age", "noise", "-r", "me", "--armor"],
        "16 MiB",
    );
    assert!(!root.join("big.tar.age").exists());
}

#[test]
fn weak_passwords_are_refused_for_every_kind_of_archive_and_key() {
    let dir = scratch();
    let root = dir.path();
    fs::write(root.join("weak"), "Summer2026!").unwrap();
    let weak = ["--password-file", "weak"];
    for args in [
        &["create", "a.tar.age", "src"][..],
        &["create", "a.zip", "src", "--encrypt", "aes"],
        &["key", "new", "k", "--protect"],
        &["key", "new", "k", "--sign", "--protect"],
    ] {
        let said = fails(root, &[args, &weak].concat(), "easy to guess");
        assert!(!said.contains("Summer"), "{said}");
        ok(root, &[args, &weak, &["--weak-ok"]].concat());
    }
    let phrase = ok(root, &["key", "passphrase"]);
    fs::write(root.join("weak"), phrase).unwrap();
    ok(
        root,
        &["create", "b.tar.age", "src", "--password-file", "weak"],
    );
}

#[test]
fn an_encrypted_zip_says_what_stays_readable() {
    let dir = scratch();
    let root = dir.path();
    let create = [
        "create",
        "a.zip",
        "src",
        "--encrypt",
        "aes",
        "--password-file",
        "strong",
        "--overwrite",
    ];
    let said = says(root, &create);
    assert_eq!(said.matches("names, sizes and dates").count(), 1, "{said}");
    assert!(!says(root, &[&["--quiet"][..], &create].concat()).contains("names, sizes"));
    let silenced = command(root, &create)
        .env("XC_ENCRYPT_ZIP_NOTE", "false")
        .output()
        .unwrap();
    assert!(!String::from_utf8_lossy(&silenced.stderr).contains("names, sizes"));
}

/// PQ5.1: outside the age header, whose only fields are recipient stanzas, an encrypted archive
/// is noise: no name, size or time, in any form tar or zstd writes them.
#[test]
fn an_encrypted_archive_has_nothing_in_the_clear() {
    let dir = scratch();
    let root = dir.path();
    const NAME: &str = "Quarterly-Plan-Xyzzy";
    let contents = "a recognizable line of text\n".repeat(4391);
    let path = root.join("src").join(NAME);
    fs::write(&path, &contents).unwrap();
    let time = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_234_567_890);
    fs::File::open(&path).unwrap().set_modified(time).unwrap();
    ok(root, &["key", "new", "me"]);
    for name in ["a.tar.age", "a.tar.zst.age"] {
        ok(root, &["create", name, "src", "-r", "me"]);
        let bytes = fs::read(root.join(name)).unwrap();
        let end = bytes.windows(5).position(|w| w == b"\n--- ").unwrap() + 1;
        let header = std::str::from_utf8(&bytes[..end]).unwrap();
        let stanzas = header
            .lines()
            .filter(|line| line.starts_with("-> "))
            .count();
        assert!(header.starts_with("age-encryption.org/v1\n-> "));
        assert!(stanzas >= 1);
        let size = contents.len() as u64;
        let secrets: [&[u8]; 8] = [
            NAME.as_bytes(),
            b"recognizable",
            b"note.txt",
            b"ustar",
            format!("{size:o}").as_bytes(),
            format!("{:o}", 1_234_567_890).as_bytes(),
            b"1234567890",
            &[0x28, 0xb5, 0x2f, 0xfd],
        ]
        .map(|secret| -> &[u8] { Box::leak(secret.to_vec().into_boxed_slice()) });
        for secret in secrets {
            assert!(
                !bytes.windows(secret.len()).any(|window| window == secret),
                "{name} holds {:?}",
                String::from_utf8_lossy(secret)
            );
        }
    }
}

/// ENC-3: a password or an identity shows in no output, event, receipt, manifest, cache or
/// message, whether the command works or not.
#[test]
fn secrets_never_show() {
    let dir = scratch();
    let root = dir.path();
    const WRONG: &str = "wrong-Zq8Lr3Vn6Tb1";
    fs::write(root.join("wrong"), WRONG).unwrap();
    ok(root, &["key", "new", "me"]);
    let key = fs::read_to_string(root.join("data/xcalibur/xc/keys/encryption/me.key")).unwrap();
    let secret = key.lines().last().unwrap().to_owned();
    fs::write(root.join("typo"), format!("{secret}X\n")).unwrap();
    let mut outputs = Vec::new();
    for global in [&[][..], &["--progress=json"], &["-vv"]] {
        for args in [
            &[
                "create",
                "a.zip",
                "src",
                "--encrypt",
                "aes",
                "--password-file",
                "strong",
            ][..],
            &["create", "b.tar.age", "src", "--password-file", "strong"],
            &["create", "c.tar.zst.age", "src", "-r", "me"],
            // An identity where a public key belongs.
            &["create", "d.tar.age", "src", "-r", &secret],
            &["key", "add-recipient", "x", &secret],
            &["list", "a.zip", "--password-file", "strong"],
            &[
                "extract",
                "a.zip",
                "-C",
                "o1",
                "--password-file",
                "strong",
                "--on-conflict",
                "skip",
            ],
            &["extract", "a.zip", "-C", "o2", "--password-file", "wrong"],
            &["test", "a.zip", "--password-file", "wrong"],
            &["test", "b.tar.age", "--password-file", "strong"],
            &["test", "b.tar.age", "--password-file", "wrong"],
            &["info", "b.tar.age", "--json"],
            &["test", "c.tar.zst.age"],
            &["test", "c.tar.zst.age", "--identity", "typo"],
            &["key", "list", "--json"],
            &["key", "show", "me", "--json"],
        ] {
            let output = run(root, &[global, args].concat());
            outputs.push((format!("{global:?} {}", args[0]), output.stdout));
            outputs.push((format!("{global:?} {}", args[0]), output.stderr));
        }
    }
    // Every file the commands left, but for the ones that are the secrets.
    let mut left = vec![root.to_path_buf()];
    while let Some(folder) = left.pop() {
        for entry in fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                left.push(path);
            } else if !["strong", "wrong", "typo", "me.key"]
                .contains(&path.file_name().unwrap().to_str().unwrap())
            {
                outputs.push((path.display().to_string(), fs::read(&path).unwrap()));
            }
        }
    }
    for (what, bytes) in &outputs {
        for secret in [STRONG, WRONG, &secret] {
            for form in [secret.to_owned(), hex::encode(secret)] {
                assert!(
                    !bytes
                        .windows(form.len())
                        .any(|window| window == form.as_bytes()),
                    "{what} shows a secret"
                );
            }
        }
    }
    assert!(outputs.len() > 90);
}

#[test]
fn an_encrypted_archive_is_not_changed_into_a_plain_one() {
    let dir = scratch();
    let root = dir.path();
    ok(root, &["key", "new", "me"]);
    ok(root, &["create", "a.tar.zst.age", "src", "-r", "me"]);
    ok(root, &["list", "a.tar.zst.age"]);
    let before = fs::read(root.join("a.tar.zst.age")).unwrap();
    for change in [
        &["rm", "a.tar.zst.age", "src"][..],
        &["mv", "a.tar.zst.age", "src", "other"],
        &["add", "a.tar.zst.age", "src"],
    ] {
        fails(root, change, "would not be encrypted");
    }
    assert_eq!(fs::read(root.join("a.tar.zst.age")).unwrap(), before);
    if cfg!(feature = "libarchive") {
        ok(
            root,
            &[
                "create",
                "a.zip",
                "src",
                "--encrypt=aes",
                "--password-file=strong",
            ],
        );
        fails(
            root,
            &["rm", "a.zip", "src/note.txt"],
            "would not be encrypted",
        );
    }
}
