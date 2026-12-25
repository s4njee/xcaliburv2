//! PQ1: archives inside age files. Interoperability is checked against Go age (`age`,
//! `age-keygen`) and `rage` when they are installed. Those tests say so and pass without them,
//! unless XC_REQUIRE_AGE is set, as CI does.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

const XC: &str = env!("CARGO_BIN_EXE_xc");

fn xc(root: &Path, args: &[&str]) -> Output {
    Command::new(XC)
        .current_dir(root)
        .env("XDG_CACHE_HOME", root.join("cache"))
        .env("XDG_DATA_HOME", root.join("data"))
        .env("TMPDIR", root.join("tmp"))
        .arg("--no-config")
        .args(args)
        .stdin(Stdio::null())
        .output()
        .unwrap()
}

fn ok(root: &Path, args: &[&str]) -> Output {
    let output = xc(root, args);
    assert!(output.status.success(), "{args:?}: {output:?}");
    output
}

fn fails(root: &Path, args: &[&str], words: &str) -> String {
    let output = xc(root, args);
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    assert!(!output.status.success(), "{args:?} should fail: {output:?}");
    assert!(stderr.contains(words), "{args:?}: {stderr}");
    stderr
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

/// The archive as `age -d` gives it with xc's own keys.
fn decrypted(root: &Path, name: &str) -> Vec<u8> {
    let mut keys = Vec::new();
    for file in fs::read_dir(root.join("data/xcalibur/xc/keys/encryption")).unwrap() {
        let file = file.unwrap().path();
        if file.extension().is_some_and(|end| end == "key") {
            let text = fs::read(file).unwrap();
            keys.extend(xc_core::envelope::parse_identities(&text[..]).unwrap());
        }
    }
    let archive = fs::read(root.join(name)).unwrap();
    let mut reader = age::Decryptor::new_buffered(&archive[..])
        .unwrap()
        .decrypt(keys.iter().map(|key| &**key as &dyn age::Identity))
        .unwrap();
    let mut plain = Vec::new();
    std::io::copy(&mut reader, &mut plain).unwrap();
    plain
}

/// A tree whose file name and contents carry `MARKER`, which must never reach the disk
/// unencrypted outside `src` and an extraction.
const MARKER: &str = "Xyzzy-plaintext-4f1c";

fn tree(root: &Path) {
    fs::create_dir_all(root.join("src/sub")).unwrap();
    fs::create_dir_all(root.join("tmp")).unwrap();
    fs::write(root.join(format!("src/{MARKER}.txt")), MARKER.repeat(100)).unwrap();
    // Incompressible, so the archive is more than one age chunk (64 KiB).
    let mut noise = Vec::with_capacity(200_000);
    let mut state = 0x9e37_79b9_7f4a_7c15_u64;
    while noise.len() < 200_000 {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        noise.extend_from_slice(&state.to_le_bytes());
    }
    fs::write(root.join("src/sub/noise.bin"), noise).unwrap();
}

fn installed(tool: &str) -> bool {
    let found = Command::new(tool)
        .arg("--version")
        .output()
        .is_ok_and(|output| output.status.success());
    if !found {
        assert!(
            std::env::var_os("XC_REQUIRE_AGE").is_none(),
            "{tool} is not installed"
        );
        eprintln!("{tool} is not installed; skipping its interoperability checks");
    }
    found
}

fn go_age() -> bool {
    installed("age")
}

/// PQ2.1 and CR1.4: keys that `xc key new` makes work in the other tools, both ways, around the
/// sizes where age's 64 KiB chunks end, with and without armour.
#[test]
fn keys_and_files_go_both_ways_with_other_age_tools() {
    for tool in ["age", "rage"] {
        if !installed(tool) {
            continue;
        }
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::create_dir(root.join("tmp")).unwrap();
        ok(root, &["key", "new", "pq"]);
        ok(root, &["key", "new", "classic", "--classic"]);
        let other = |args: &[&str]| {
            let output = Command::new(tool)
                .current_dir(root)
                .args(args)
                .output()
                .unwrap();
            assert!(output.status.success(), "{tool} {args:?}: {output:?}");
        };
        for (key, sizes) in [
            (
                "pq",
                &[0, 1, 62_976, 64_000, 65_536, 130_560, 1_000_000][..],
            ),
            ("classic", &[1, 65_536]),
        ] {
            let recipient = stdout(&ok(root, &["key", "show", key]));
            let recipient = recipient.trim();
            let identity = format!("data/xcalibur/xc/keys/encryption/{key}.key");
            for size in sizes {
                let content = vec![b'x'; *size];
                fs::write(root.join("file"), &content).unwrap();
                ok(root, &["create", "plain.tar", "file", "--overwrite"]);
                for armor in [false, true] {
                    let mut create =
                        vec!["create", "ours.tar.age", "file", "--overwrite", "-r", key];
                    let mut seal = vec!["-r", recipient, "-o", "theirs.tar.age", "plain.tar"];
                    if armor {
                        create.push("--armor");
                        seal.insert(0, "-a");
                    }
                    ok(root, &create);
                    other(&["-d", "-i", &identity, "-o", "opened.tar", "ours.tar.age"]);
                    assert_eq!(ok(root, &["cat", "opened.tar", "file"]).stdout, content);
                    other(&seal);
                    assert_eq!(ok(root, &["cat", "theirs.tar.age", "file"]).stdout, content);
                    for left in ["opened.tar", "theirs.tar.age"] {
                        fs::remove_file(root.join(left)).unwrap();
                    }
                }
            }
        }
    }
}

/// A post-quantum key pair from Go age-keygen: (identity file, recipient).
fn keygen(root: &Path, name: &str, post_quantum: bool) -> (PathBuf, String) {
    let file = root.join(name);
    let mut command = Command::new("age-keygen");
    if !post_quantum {
        command.arg("-pq=false");
    }
    let output = command.arg("-o").arg(&file).output().unwrap();
    assert!(output.status.success(), "{output:?}");
    let public = Command::new("age-keygen")
        .arg("-y")
        .arg(&file)
        .output()
        .unwrap();
    assert!(public.status.success(), "{public:?}");
    (
        file,
        String::from_utf8(public.stdout).unwrap().trim().to_owned(),
    )
}

fn age(root: &Path, args: &[&str]) -> Output {
    let output = Command::new("age")
        .current_dir(root)
        .args(args)
        .output()
        .unwrap();
    assert!(output.status.success(), "age {args:?}: {output:?}");
    output
}

#[test]
fn post_quantum_archives_open_in_go_age_and_go_age_archives_open_in_xc() {
    if !go_age() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    tree(root);
    let (key, recipient) = keygen(root, "pq.key", true);
    assert!(recipient.starts_with("age1pq1"), "{recipient}");

    // xc writes, Go age reads.
    ok(root, &["create", "a.tar.zst.age", "src", "-r", &recipient]);
    let sealed = fs::read(root.join("a.tar.zst.age")).unwrap();
    assert!(sealed.starts_with(b"age-encryption.org/v1\n"));
    age(
        root,
        &["-d", "-i", "pq.key", "-o", "a.tar.zst", "a.tar.zst.age"],
    );
    let listed = stdout(&ok(root, &["list", "a.tar.zst"]));
    assert!(listed.contains(&format!("src/{MARKER}.txt")), "{listed}");

    // Go age writes a tar xc made, xc reads it with every command.
    ok(root, &["create", "plain.tar.gz", "src"]);
    age(
        root,
        &["-r", &recipient, "-o", "b.tar.gz.age", "plain.tar.gz"],
    );
    let key = key.to_str().unwrap();
    for archive in ["a.tar.zst.age", "b.tar.gz.age"] {
        let listed = stdout(&ok(root, &["list", archive, "--identity", key]));
        assert!(listed.contains("src/sub/noise.bin"), "{listed}");
        let cat = ok(
            root,
            &[
                "cat",
                archive,
                &format!("src/{MARKER}.txt"),
                "--identity",
                key,
            ],
        );
        assert_eq!(cat.stdout, MARKER.repeat(100).as_bytes());
        ok(root, &["test", archive, "--identity", key]);
        let out = format!("out-{archive}");
        ok(root, &["extract", archive, "--identity", key, "-C", &out]);
        assert_eq!(
            fs::read(root.join(&out).join("src/sub/noise.bin")).unwrap(),
            fs::read(root.join("src/sub/noise.bin")).unwrap()
        );
        let info = stdout(&ok(root, &["info", archive, "--identity", key]));
        assert!(
            info.contains("with age, to 1 post-quantum (ML-KEM-768 + X25519) key"),
            "{info}"
        );
    }

    // Without the key, info still says who can open it, and nothing else.
    let info = stdout(&ok(root, &["info", "a.tar.zst.age"]));
    assert!(info.contains("1 post-quantum"), "{info}");
    assert!(info.contains("--identity"), "{info}");
    assert!(!info.contains(MARKER), "{info}");
    fails(root, &["list", "a.tar.zst.age"], "--identity");
    // Two recipients: each opens the archive alone, from -r and from -R.
    let (second, second_recipient) = keygen(root, "second.key", true);
    fs::write(
        root.join("recipients"),
        format!("# a comment\n{second_recipient}\n"),
    )
    .unwrap();
    ok(
        root,
        &[
            "create",
            "two.tar.zst.age",
            "src",
            "-r",
            &recipient,
            "-R",
            "recipients",
        ],
    );
    for identity in [key, second.to_str().unwrap()] {
        ok(root, &["test", "two.tar.zst.age", "--identity", identity]);
    }
    let info = stdout(&ok(root, &["info", "two.tar.zst.age"]));
    assert!(info.contains("to 2 post-quantum"), "{info}");

    let (other, _) = keygen(root, "other.key", true);
    fails(
        root,
        &[
            "list",
            "a.tar.zst.age",
            "--identity",
            other.to_str().unwrap(),
        ],
        "none of the identities given can open this archive",
    );
}

#[test]
fn a_passphrase_opens_the_archive_and_a_wrong_one_does_not() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    tree(root);
    fs::write(root.join("pass"), "correct horse battery\n").unwrap();
    fs::write(root.join("wrong"), "incorrect horse\n").unwrap();
    ok(
        root,
        &[
            "create",
            "p.tar.age",
            "src",
            "--weak-ok",
            "--password-file",
            "pass",
            "--work-factor",
            "10",
        ],
    );
    let header = fs::read(root.join("p.tar.age")).unwrap();
    assert!(
        header
            .windows(b"\n-> scrypt ".len())
            .any(|w| w == b"\n-> scrypt "),
        "a passphrase file has one scrypt stanza"
    );
    // A descriptor gives the password only once.
    for args in [
        &["list", "p.tar.age"][..],
        &["test", "p.tar.age"],
        &["extract", "p.tar.age", "-C", "by-descriptor"],
    ] {
        let mut command = Command::new(env!("CARGO_BIN_EXE_xc"));
        command.arg("--no-config").args(args);
        command.args(["--password-fd", "0"]).current_dir(root);
        command.stdin(fs::File::open(root.join("pass")).unwrap());
        let output = command.output().unwrap();
        let err = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{args:?}: {err}");
    }
    let listed = stdout(&ok(root, &["list", "p.tar.age", "--password-file", "pass"]));
    assert!(listed.contains("src/sub/noise.bin"), "{listed}");
    fails(
        root,
        &["list", "p.tar.age", "--password-file", "wrong"],
        "the passphrase is wrong",
    );
    fails(root, &["list", "p.tar.age"], "--password-file");
    let info = stdout(&ok(root, &["info", "p.tar.age", "--json"]));
    let info: serde_json::Value = serde_json::from_str(&info).unwrap();
    assert_eq!(info["envelope"]["passphrase"], true);
    assert_eq!(info["envelope"]["post_quantum"], true);
}

#[test]
fn x25519_recipients_warn_and_do_not_mix_with_post_quantum_ones() {
    if !go_age() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    tree(root);
    let (classic, classic_recipient) = keygen(root, "x.key", false);
    let (_, pq_recipient) = keygen(root, "pq.key", true);
    let output = ok(
        root,
        &["create", "x.tar.zst.age", "src", "-r", &classic_recipient],
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("quantum computer"), "{stderr}");
    let decrypted = age(
        root,
        &["-d", "-i", classic.to_str().unwrap(), "x.tar.zst.age"],
    );
    assert!(!decrypted.stdout.is_empty());
    let info = stdout(&ok(root, &["info", "x.tar.zst.age", "--json"]));
    assert!(info.contains("\"post_quantum\": false"), "{info}");

    let stderr = fails(
        root,
        &[
            "create",
            "mixed.tar.zst.age",
            "src",
            "-r",
            &classic_recipient,
            "-r",
            &pq_recipient,
        ],
        "can't share an archive",
    );
    assert!(!stderr.contains("warning"), "{stderr}");
    assert!(!root.join("mixed.tar.zst.age").exists());
}

#[test]
fn standard_input_and_output_carry_the_age_file() {
    if !go_age() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    tree(root);
    let (key, recipient) = keygen(root, "pq.key", true);
    let output = ok(
        root,
        &[
            "create",
            "-",
            "src",
            "--encrypt",
            "age",
            "--format",
            "tar.zst",
            "-r",
            &recipient,
        ],
    );
    assert!(output.stdout.starts_with(b"age-encryption.org/v1\n"));
    fs::write(root.join("piped.age"), &output.stdout).unwrap();
    for destination in ["-C", ""] {
        let out = root.join(format!("piped-out{destination}"));
        fs::create_dir_all(&out).unwrap();
        let mut command = Command::new(XC);
        command
            .current_dir(&out)
            .env("XDG_CACHE_HOME", root.join("cache"))
            .args(["--no-config", "extract", "-", "--identity"])
            .arg(&key);
        if !destination.is_empty() {
            command.args([destination, "here"]);
        }
        let status = command
            .stdin(fs::File::open(root.join("piped.age")).unwrap())
            .output()
            .unwrap();
        assert!(status.status.success(), "{status:?}");
        let base = if destination.is_empty() {
            out.clone()
        } else {
            out.join("here")
        };
        assert!(base.join("src/sub/noise.bin").exists(), "{status:?}");
    }
}

#[test]
fn encrypted_archives_refuse_what_would_leave_plaintext_beside_them() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    tree(root);
    fs::write(root.join("pass"), "correct horse battery\n").unwrap();
    let pass = [
        "--weak-ok",
        "--password-file",
        "pass",
        "--work-factor",
        "10",
    ];
    for (extra, words) in [
        (&["--split-size", "1M"][..], "--split-size is not available"),
        (&["--manifest", "--outboard"][..], "--outboard"),
    ] {
        let mut args = vec!["create", "r.tar.zst.age", "src"];
        args.extend_from_slice(extra);
        args.extend_from_slice(&pass);
        fails(root, &args, words);
    }
    for (name, extra, words) in [
        ("r.7z.age", &[][..], "no 7z or RAR"),
        ("r.zip.age", &["--reproducible"][..], "--reproducible"),
    ] {
        let mut args = vec!["create", name, "src"];
        args.extend_from_slice(extra);
        args.extend_from_slice(&pass);
        fails(root, &args, words);
        assert!(!root.join(name).exists());
    }
    fails(
        root,
        &["create", "plain.tar.zst", "src", "-r", "age1pq1x"],
        "for age-encrypted archives",
    );
    fails(
        root,
        &["create", "bad.tar.zst.age", "src", "-r", "ssh-ed25519 AAAA"],
        "SSH",
    );
    assert!(!root.join("r.tar.zst.age").exists());
}

/// PQ4.4: what is inside age can be any archive that xc reads.
#[cfg(feature = "libarchive")]
#[test]
fn every_format_opens_inside_age() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    tree(root);
    std::os::unix::fs::symlink("sub/noise.bin", root.join("src/link")).unwrap();
    fs::write(root.join("src/caf\u{e9}.txt"), "accent").unwrap();
    ok(root, &["key", "new", "me"]);
    let noise = fs::read(root.join("src/sub/noise.bin")).unwrap();
    // `age` makes any of them. xc makes the tars and the ZIP itself.
    let age = |name: &str| {
        let recipient = stdout(&ok(root, &["key", "show", "me"]));
        let recipient = recipient
            .lines()
            .find(|line| line.starts_with("age1"))
            .expect("a public key");
        let recipient = xc_core::envelope::parse_recipient(recipient).unwrap();
        let seal = xc_core::envelope::Seal::Recipients(vec![recipient]);
        let mut sealed = seal
            .wrap(fs::File::create(root.join(format!("{name}.age"))).unwrap())
            .unwrap();
        let mut plain = fs::File::open(root.join(name)).unwrap();
        std::io::copy(&mut plain, &mut sealed).unwrap();
        sealed.finish().unwrap();
    };
    for format in ["tar", "tar.zst", "tar.gz", "zip", "7z"] {
        let name = format!("a.{format}.age");
        if format == "7z" {
            ok(root, &["create", "a.7z", "src"]);
            age("a.7z");
        } else {
            ok(root, &["create", &name, "src", "-r", "me"]);
        }
        let listed = stdout(&ok(root, &["list", &name]));
        assert!(listed.contains("src/caf\u{e9}.txt"), "{listed}");
        let cat = ok(root, &["cat", &name, "src/sub/noise.bin"]);
        assert!(cat.stdout == noise, "{format}");
        ok(root, &["test", &name]);
        ok(root, &["test", &name, "src/sub"]);
        let all = format!("all.{format}");
        ok(root, &["extract", &name, "-C", &all]);
        assert!(fs::read(root.join(&all).join("src/sub/noise.bin")).unwrap() == noise);
        assert_eq!(
            fs::read_link(root.join(&all).join("src/link")).unwrap(),
            Path::new("sub/noise.bin")
        );
        let some = format!("some.{format}");
        ok(root, &["extract", &name, "-C", &some, "src/caf\u{e9}.txt"]);
        let some = root.join(some).join("src");
        assert_eq!(fs::read(some.join("caf\u{e9}.txt")).unwrap(), b"accent");
        assert!(!some.join("sub").exists(), "{format}");

        // One changed byte in the middle is noticed, whoever reads it.
        let mut damaged = fs::read(root.join(&name)).unwrap();
        let middle = damaged.len() / 2;
        damaged[middle] ^= 1;
        let changed = format!("changed.{format}.age");
        fs::write(root.join(&changed), damaged).unwrap();
        fails(root, &["test", &changed], "encrypted data is damaged");
        let into = format!("changed.{format}");
        fails(root, &["extract", &changed, "-C", &into], "encrypted data");
    }
    let archive = fs::File::open(root.join("a.zip.age")).unwrap();
    let piped = Command::new(XC)
        .current_dir(root)
        .env("XDG_DATA_HOME", root.join("data"))
        .args(["--no-config", "extract", "-", "-C", "piped"])
        .stdin(archive)
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&piped.stderr);
    assert!(
        !piped.status.success() && stderr.contains("needs an archive file"),
        "{stderr}"
    );
}

/// PQ5.2: archives of about the same size are of the same size, and any tool still reads them.
#[test]
fn padding_hides_the_size_and_leaves_the_archive_readable() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    tree(root);
    fs::create_dir(root.join("more")).unwrap();
    fs::copy(root.join("src/sub/noise.bin"), root.join("more/noise.bin")).unwrap();
    ok(root, &["key", "new", "me"]);
    let size = |name: &str| fs::metadata(root.join(name)).unwrap().len();
    for format in ["tar", "tar.zst", "tar.gz", "tar.xz"] {
        let [name, other, bare] = ["a", "b", "c"].map(|name| format!("{name}.{format}.age"));
        ok(root, &["create", &name, "src", "-r", "me"]);
        ok(root, &["create", &other, "more", "-r", "me", "--pad"]);
        ok(root, &["create", &bare, "src", "-r", "me", "--no-pad"]);
        // age puts a stanza of random length in the header.
        let apart = size(&name).abs_diff(size(&other));
        assert!(apart < 1024, "{format}: {apart}");
        assert!(size(&bare) < size(&name), "{format}");
        assert!(size(&name) <= size(&bare) * 6 / 5, "{format}");
        assert!(stdout(&ok(root, &["list", &name])).contains("noise.bin"));
        ok(root, &["test", &name]);
        ok(root, &["cat", &name, "src/sub/noise.bin"]);

        // The archive as `age -d` gives it. Tools read it from a pipe without complaint.
        let plain = format!("plain.{format}");
        fs::write(root.join(&plain), decrypted(root, &name)).unwrap();
        assert_eq!(size(&plain), xc_core::envelope::padded_size(size(&plain)));
        let tool = match format {
            "tar" => "cat",
            "tar.zst" => "zstd -dc",
            "tar.gz" => "gzip -dc",
            _ => "xz -dc",
        };
        if !installed(tool.split(' ').next().unwrap()) && tool != "cat" {
            println!("skipped {tool}: not installed");
            continue;
        }
        let out = root.join(format!("out.{format}"));
        fs::create_dir(&out).unwrap();
        let command = format!("set -e; {tool} < ../{plain} > all; tar -xf - < all; rm all");
        let output = Command::new("sh")
            .current_dir(&out)
            .args(["-c", &command])
            .output()
            .unwrap();
        assert!(output.status.success(), "{format}: {output:?}");
        assert!(output.stderr.is_empty(), "{format}: {output:?}");
        assert_eq!(
            fs::read(out.join("src/sub/noise.bin")).unwrap(),
            fs::read(root.join("src/sub/noise.bin")).unwrap()
        );
    }
    let refused = ["create", "d.tar.bz2.age", "src", "-r", "me"];
    ok(root, &refused);
    fails(
        root,
        &[&refused[..], &["--overwrite", "--pad"]].concat(),
        "--pad is for",
    );
    fails(root, &["create", "e.tar.zst", "src", "--pad"], "--pad");
}

/// PQ1.6: list, info, cat and test keep the plaintext in memory. Creating writes only
/// ciphertext beside the archive, and reading caches no index of an encrypted archive.
#[test]
fn reading_and_writing_an_encrypted_archive_leaves_no_plaintext_on_disk() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    tree(root);
    fs::write(root.join("pass"), "correct horse battery\n").unwrap();
    ok(
        root,
        &[
            "create",
            "s.tar.age",
            "src",
            "--weak-ok",
            "--password-file",
            "pass",
            "--work-factor",
            "10",
        ],
    );
    let name = format!("src/{MARKER}.txt");
    for args in [
        &["list", "s.tar.age"][..],
        &["info", "s.tar.age"],
        &["cat", "s.tar.age", &name],
        &["test", "s.tar.age"],
    ] {
        let mut args = args.to_vec();
        args.extend_from_slice(&["--password-file", "pass"]);
        ok(root, &args);
    }
    // Changing it, too.
    let password = ["--password-file", "pass"];
    let extra = root.join("src/sub");
    let extra = extra.to_str().unwrap();
    ok(
        root,
        &[&["add", "s.tar.age", extra], &password[..]].concat(),
    );
    ok(
        root,
        &[&["mv", "s.tar.age", &name, "other"], &password[..]].concat(),
    );
    let listed = ok(root, &[&["list", "s.tar.age"], &password[..]].concat());
    assert!(stdout(&listed).contains("other"));
    fails(root, &["rm", "s.tar.age", "other"], "--password-file");
    // And through a pipe, which xc spools: the spool holds ciphertext.
    let piped = Command::new(XC)
        .current_dir(root)
        .env("XDG_CACHE_HOME", root.join("cache"))
        .env("TMPDIR", root.join("tmp"))
        .args(["--no-config", "list", "-", "--password-file", "pass"])
        .stdin(fs::File::open(root.join("s.tar.age")).unwrap())
        .output()
        .unwrap();
    assert!(piped.status.success(), "{piped:?}");

    let mut leaks = Vec::new();
    find_marker(root, &root.join("src"), &mut leaks);
    assert!(leaks.is_empty(), "plaintext found in {leaks:?}");
}

fn find_marker(dir: &Path, skip: &Path, leaks: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(dir).unwrap().flatten() {
        let path = entry.path();
        if path == skip {
            continue;
        }
        if path.to_string_lossy().contains(MARKER) {
            leaks.push(path.clone());
        }
        if entry.file_type().unwrap().is_dir() {
            find_marker(&path, skip, leaks);
        } else if fs::read(&path)
            .unwrap()
            .windows(MARKER.len())
            .any(|w| w == MARKER.as_bytes())
        {
            leaks.push(path);
        }
    }
}

mod terminal {
    //! Go age asks for a passphrase on the terminal only; so does xc without a password file.

    use super::{MARKER, XC, go_age, ok, tree};
    use std::fs::{self, File};
    use std::io::{self, Read, Write};
    use std::os::fd::{AsRawFd, FromRawFd};
    use std::path::Path;
    use std::process::{Command, ExitStatus, Stdio};
    use std::time::{Duration, Instant};

    fn pty() -> (File, File) {
        let (mut master, mut slave) = (-1, -1);
        // SAFETY: openpty initializes the two descriptors; no name, mode or size is asked for.
        let result = unsafe {
            libc::openpty(
                &mut master,
                &mut slave,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        };
        assert_eq!(result, 0, "openpty: {}", io::Error::last_os_error());
        // SAFETY: openpty succeeded, and each descriptor is owned by one File.
        unsafe { (File::from_raw_fd(master), File::from_raw_fd(slave)) }
    }

    /// Run `program` in `root` on a new terminal, typing `answer` after each prompt that ends
    /// in `prompt`.
    fn run(root: &Path, program: &str, args: &[&str], prompt: &str, answer: &[u8]) -> ExitStatus {
        use std::os::unix::process::CommandExt;
        let (mut master, slave) = pty();
        let fd = slave.as_raw_fd();
        let mut command = Command::new(program);
        // SAFETY: only system calls run before exec, and the slave stays open meanwhile.
        unsafe {
            command.pre_exec(move || {
                if libc::setsid() == -1 || libc::ioctl(fd, libc::TIOCSCTTY as _, 0) == -1 {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let mut child = command
            .current_dir(root)
            .env("LC_ALL", "C.UTF-8")
            .env("NO_COLOR", "1")
            .env("XDG_CACHE_HOME", root.join("cache"))
            .args(args)
            .stdin(Stdio::from(slave.try_clone().unwrap()))
            .stderr(Stdio::from(slave))
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        drop(command);
        let deadline = Instant::now() + Duration::from_secs(30);
        let mut text = Vec::new();
        let mut answered = 0;
        loop {
            if let Some(status) = child.try_wait().unwrap() {
                return status;
            }
            assert!(
                Instant::now() < deadline,
                "{}",
                String::from_utf8_lossy(&text)
            );
            let mut poll = libc::pollfd {
                fd: master.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            };
            // SAFETY: poll points to one initialized descriptor record.
            if unsafe { libc::poll(&mut poll, 1, 50) } > 0 {
                let mut data = [0; 4096];
                match master.read(&mut data) {
                    Ok(count) => text.extend_from_slice(&data[..count]),
                    Err(_) => continue,
                }
                let asked = String::from_utf8_lossy(&text).matches(prompt).count();
                if asked > answered {
                    answered = asked;
                    master.write_all(answer).unwrap();
                }
            }
        }
    }

    #[test]
    fn passphrase_archives_open_in_go_age_and_go_age_passphrase_archives_open_in_xc() {
        if !go_age() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        tree(root);
        let passphrase = b"correct horse battery\n";

        // xc asks twice on the terminal, Go age once.
        let status = run(
            root,
            XC,
            &[
                "--no-config",
                "create",
                "t.tar.zst.age",
                "src",
                "--weak-ok",
                "--work-factor",
                "10",
            ],
            ": ",
            passphrase,
        );
        assert!(status.success());
        let status = run(
            root,
            "age",
            &["-d", "-o", "t.tar.zst", "t.tar.zst.age"],
            ": ",
            passphrase,
        );
        assert!(status.success());
        let listed = ok(root, &["list", "t.tar.zst"]);
        assert!(String::from_utf8_lossy(&listed.stdout).contains(MARKER));

        // A key that xc protects with a passphrase opens in Go age (PQ3.2).
        fs::write(root.join("vault"), passphrase).unwrap();
        let protect = ["--protect", "--weak-ok", "--password-file", "vault"];
        ok(root, &[&["key", "new", "vault"][..], &protect].concat());
        ok(root, &["create", "v.tar.age", "src", "-r", "vault"]);
        let key = "data/xcalibur/xc/keys/encryption/vault.key";
        let status = run(
            root,
            "age",
            &["-d", "-i", key, "-o", "v.tar", "v.tar.age"],
            ": ",
            passphrase,
        );
        assert!(status.success());
        ok(root, &["test", "v.tar"]);

        // Go age asks twice to encrypt; xc reads the passphrase from a file.
        ok(root, &["create", "plain.tar", "src"]);
        let status = run(
            root,
            "age",
            &["-p", "-o", "g.tar.age", "plain.tar"],
            ": ",
            passphrase,
        );
        assert!(status.success());
        fs::write(root.join("pass"), passphrase).unwrap();
        let cat = ok(
            root,
            &[
                "cat",
                "g.tar.age",
                &format!("src/{MARKER}.txt"),
                "--password-file",
                "pass",
            ],
        );
        assert_eq!(cat.stdout, MARKER.repeat(100).as_bytes());
    }
}

/// MF5: an archive that another tool decrypted still works, and a passphrase opens the manifest.
#[test]
fn a_manifest_inside_outlives_the_encryption() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    tree(root);
    ok(root, &["key", "new", "me"]);
    for (flag, pad) in [
        ("--manifest", "--pad"),
        ("--plain-hashes", "--pad"),
        ("--plain-hashes", "--no-pad"),
    ] {
        let made = [
            "create",
            "a.tar.zst.age",
            "src",
            "-r",
            "me",
            flag,
            pad,
            "--overwrite",
        ];
        ok(root, &made);
        ok(root, &["verify", "a.tar.zst.age", "--members"]);
        let mut plain = decrypted(root, "a.tar.zst.age");
        fs::write(root.join("p.tar.zst"), &plain).unwrap();
        ok(root, &["test", "p.tar.zst"]);
        ok(root, &["extract", "p.tar.zst", "-C", "out", "--overwrite"]);
        if installed("zstd") {
            let output = Command::new("zstd")
                .current_dir(root)
                .args(["-tq", "p.tar.zst"])
                .output();
            assert!(output.unwrap().status.success());
        }
        if flag == "--manifest" {
            fails(
                root,
                &["verify", "p.tar.zst"],
                "only the key of that archive",
            );
            continue;
        }
        ok(root, &["verify", "p.tar.zst", "--members"]);
        if pad == "--pad" {
            // No digest covers the padding, so nothing may hide in it.
            let table = u32::from_le_bytes(plain[plain.len() - 9..][..4].try_into().unwrap());
            let last = plain.len() - 9 - 8 * table as usize - 8 - 1;
            assert_eq!(plain[last], 0);
            plain[last] = 1;
            fs::write(root.join("p.tar.zst"), &plain).unwrap();
            fails(root, &["verify", "p.tar.zst"], "padding");
        }
    }
    fs::write(root.join("words"), "correct horse battery staple gun\n").unwrap();
    let word = ["--password-file", "words"];
    let made = [
        "create",
        "w.tar.zst.age",
        "src",
        "--manifest",
        "--verify",
        "--work-factor",
        "12",
    ];
    ok(root, &[&made[..], &word].concat());
    ok(
        root,
        &[&["verify", "w.tar.zst.age", "--members"][..], &word].concat(),
    );
    ok(
        root,
        &[&["extract", "w.tar.zst.age", "-C", "w"][..], &word].concat(),
    );
    // Whoever has no passphrase can still check the file.
    ok(root, &["verify", "w.tar.zst.age"]);
}
