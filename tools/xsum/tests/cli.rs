use std::ffi::OsString;
use std::fs::{self, File, FileTimes, OpenOptions};
use std::os::unix::{
    ffi::OsStringExt,
    fs::{PermissionsExt, symlink},
};
use std::path::Path;
use std::process::{Command, Output, Stdio};
use std::time::{Duration, SystemTime};

const XSUM: &str = env!("CARGO_BIN_EXE_xsum");

fn command(dir: &Path) -> Command {
    let mut cmd = Command::new(XSUM);
    cmd.current_dir(dir).env("RAYON_NUM_THREADS", "2");
    cmd
}

fn run(dir: &Path, args: &[&str]) -> Output {
    command(dir).args(args).output().unwrap()
}

fn okay(output: Output) -> Output {
    assert!(output.status.success(), "{output:?}");
    output
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

#[test]
fn writes_sorted_b3sum_records_and_reports_every_difference() {
    let dir = tempfile::tempdir().unwrap();
    let dir = dir.path();
    fs::create_dir_all(dir.join("tree/inside")).unwrap();
    fs::write(dir.join("tree/empty"), "").unwrap();
    fs::write(dir.join("tree/inside/back\\slash\nline\r"), "before").unwrap();
    symlink("../empty", dir.join("tree/link")).unwrap();
    let built = okay(run(dir, &["-r", "tree"]));
    let text = stdout(&built);
    assert!(
        text.starts_with(
            "af1349b9f5f9a1a6a0404dea36dcc9499bcb25c9adc112b7cc9a93cae41f3262  empty\n"
        ),
        "{text}"
    );
    assert!(text.lines().nth(1).unwrap().starts_with('\\'), "{text}");
    assert!(
        text.ends_with("  inside/back\\\\slash\\nline\\r\n"),
        "{text}"
    );
    assert_eq!(text.lines().count(), 2);
    fs::write(dir.join("files.b3"), built.stdout).unwrap();
    okay(run(dir, &["-c", "files.b3", "--root", "tree"]));
    fs::remove_file(dir.join("tree/empty")).unwrap();
    fs::write(dir.join("tree/inside/back\\slash\nline\r"), "after").unwrap();
    fs::write(dir.join("tree/extra"), "extra").unwrap();
    let checked = run(dir, &["-c", "files.b3", "--root", "tree"]);
    assert_eq!(checked.status.code(), Some(1));
    let text = stdout(&checked);
    assert!(
        text.contains("MISSING \"empty\"")
            && text.contains("CHANGED \"inside/")
            && text.contains("EXTRA \"extra\""),
        "{text}"
    );
    let listed = run(dir, &["-c", "files.b3", "--root", "tree", "--listed-only"]);
    assert_eq!(listed.status.code(), Some(1));
    assert!(!stdout(&listed).contains("EXTRA"));
}

#[test]
fn redirects_inside_a_tree_and_excludes_the_manifest_from_a_check() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("data"), "known").unwrap();
    let manifest = dir.path().join("manifest.b3");
    let generated = command(dir.path())
        .args(["-r", "."])
        .stdout(File::create(&manifest).unwrap())
        .output()
        .unwrap();
    okay(generated);
    okay(run(dir.path(), &["-c", "manifest.b3"]));
    assert_eq!(fs::read_to_string(manifest).unwrap().lines().count(), 1);
}

#[cfg(target_os = "linux")]
#[test]
fn non_utf8_filename_bytes_round_trip() {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir(dir.path().join("tree")).unwrap();
    let name = OsString::from_vec(b"bad\xffname".to_vec());
    fs::write(dir.path().join("tree").join(name), "bytes").unwrap();
    let result = okay(run(dir.path(), &["-r", "tree"]));
    assert!(result.stdout.ends_with(b"  bad\xffname\n"));
    fs::write(dir.path().join("files.b3"), result.stdout).unwrap();
    okay(run(dir.path(), &["-c", "files.b3", "--root", "tree"]));
}

#[test]
fn rejects_escaping_and_duplicate_names_and_never_follows_links() {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir(dir.path().join("tree")).unwrap();
    fs::create_dir(dir.path().join("outside")).unwrap();
    fs::write(dir.path().join("outside/file"), b"").unwrap();
    symlink("../outside", dir.path().join("tree/link")).unwrap();
    let manifest = dir.path().join("files.b3");
    let empty = "af1349b9f5f9a1a6a0404dea36dcc9499bcb25c9adc112b7cc9a93cae41f3262";
    for record in [
        format!("{empty}  ../outside/file\n"),
        format!("{empty}  /etc/passwd\n"),
        format!("{empty}  file\n{empty}  ./file\n"),
    ] {
        fs::write(&manifest, record).unwrap();
        let result = run(
            dir.path(),
            &["-c", "files.b3", "--root", "tree", "--listed-only"],
        );
        assert_eq!(result.status.code(), Some(65));
        assert!(result.stdout.is_empty(), "{result:?}");
        assert!(String::from_utf8_lossy(&result.stderr).contains("manifest line"));
    }
    fs::write(&manifest, format!("{empty}  link/file\n")).unwrap();
    let result = run(
        dir.path(),
        &["-c", "files.b3", "--root", "tree", "--listed-only"],
    );
    assert_eq!(result.status.code(), Some(1));
    assert!(
        stdout(&result).contains("MISSING \"link/file\""),
        "{result:?}"
    );
}

#[test]
fn algorithm_headers_are_unambiguous_and_extended_digests_work() {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir(dir.path().join("tree")).unwrap();
    fs::write(dir.path().join("tree/empty"), "").unwrap();
    for (algorithm, known) in [
        (
            "sha256",
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
        ),
        (
            "sha512",
            "cf83e1357eefb8bdf1542850d66d8007d620e4050b5715dc83f4a921d36ce9ce47d0d13c5d85f2b0ff8318d2877eec2f63b931bd47417a81a538327af927da3e",
        ),
        (
            "sha3-512",
            "a69f73cca23a9ac5c8b567dc185a756e97c982164fe25859e0d1dcc1475c80a615b2123af1f5f94c11e3e9402c3ac558f500199d95b6d3e301758586281dcd26",
        ),
        (
            "shake256-512",
            "46b9dd2b0ba88d13233b3feb743eeb243fcd52ea62b81b82b50c27646ed5762fd75dc4ddd8c0f200cb05019d67b592f6fc821c49479ab48640292eacb3b7c4be",
        ),
        ("xxh3", "99aa06d3014798d86001c324468d497f"),
    ] {
        let built = okay(run(dir.path(), &["--algo", algorithm, "-r", "tree"]));
        assert_eq!(
            stdout(&built),
            format!("# xsum v1 {algorithm}\n{known}  empty\n")
        );
        fs::write(dir.path().join("files.sum"), built.stdout).unwrap();
        okay(run(dir.path(), &["--root", "tree", "-c", "files.sum"]));
        assert_eq!(
            run(
                dir.path(),
                &["--algo", "blake3", "--root", "tree", "-c", "files.sum"]
            )
            .status
            .code(),
            Some(65)
        );
    }
}

fn stamp(path: &Path, seconds: u64) {
    OpenOptions::new()
        .read(true)
        .open(path)
        .unwrap()
        .set_times(
            FileTimes::new().set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(seconds)),
        )
        .unwrap();
}

#[test]
fn compares_local_trees_and_quick_only_hashes_candidates() {
    let dir = tempfile::tempdir().unwrap();
    for tree in ["left", "right"] {
        fs::create_dir(dir.path().join(tree)).unwrap();
        fs::write(
            dir.path().join(tree).join("metadata-match"),
            &tree.as_bytes()[..4],
        )
        .unwrap();
        stamp(&dir.path().join(tree).join("metadata-match"), 1_700_000_000);
        fs::write(dir.path().join(tree).join("equal-by-hash"), "same").unwrap();
    }
    stamp(&dir.path().join("left/equal-by-hash"), 1_700_000_100);
    stamp(&dir.path().join("right/equal-by-hash"), 1_700_000_200);
    let exact = run(dir.path(), &["diff", "left", "right"]);
    assert_eq!(exact.status.code(), Some(1));
    assert_eq!(stdout(&exact), "CHANGED \"metadata-match\"\n");
    let quick = okay(run(dir.path(), &["diff", "--quick", "-v", "left", "right"]));
    let summary = String::from_utf8(quick.stderr).unwrap();
    assert!(
        summary.contains("1 hash comparisons, 1 metadata matches"),
        "{summary}"
    );

    fs::write(dir.path().join("left/only-left"), "left").unwrap();
    fs::write(dir.path().join("right/only-right"), "right").unwrap();
    let differences = run(dir.path(), &["diff", "--quick", "left", "right"]);
    assert_eq!(differences.status.code(), Some(1));
    assert_eq!(
        stdout(&differences),
        "ONLY LEFT \"only-left\"\nONLY RIGHT \"only-right\"\n"
    );
    let json = run(dir.path(), &["diff", "--quick", "--json", "left", "right"]);
    assert_eq!(json.status.code(), Some(1));
    assert_eq!(
        stdout(&json),
        "{\"differences\":[{\"change\":\"only_left\",\"path\":\"only-left\"},\
         {\"change\":\"only_right\",\"path\":\"only-right\"}],\"same\":false}\n"
    );
}

/// 1 is "they differ". What could not be compared has another code (LLM-G2).
#[test]
fn an_error_is_not_a_difference() {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir(dir.path().join("tree")).unwrap();
    for (args, code) in [
        (&["diff", "tree", "nowhere"][..], 66),
        (&["-r", "nowhere"], 66),
        (&["-c", "nowhere"], 66),
        (&["diff", "tree"], 2),
    ] {
        let result = run(dir.path(), args);
        assert_eq!(result.status.code(), Some(code), "{args:?}: {result:?}");
        assert!(result.stdout.is_empty(), "{result:?}");
    }
}

#[test]
fn remote_quick_comparison_sends_only_metadata_and_selected_digests() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let right = "right ' tree; space";
    for tree in ["left", right] {
        fs::create_dir(root.join(tree)).unwrap();
    }
    for tree in ["left", right] {
        fs::write(root.join(tree).join("skip"), "same").unwrap();
        stamp(&root.join(tree).join("skip"), 1_700_000_000);
        fs::write(
            root.join(tree).join("selected"),
            "large-payload-marker-which-never-goes-on-the-wire",
        )
        .unwrap();
    }
    stamp(&root.join("left/selected"), 1_700_000_100);
    stamp(&root.join(right).join("selected"), 1_700_000_200);
    let hosts = root.join("hosts.toml");
    fs::write(
        &hosts,
        "[[host]]\nname = \"apollo\"\nssh = \"test-user@ssh-test\"\n",
    )
    .unwrap();
    let ssh = root.join("ssh");
    fs::write(&ssh, "#!/bin/sh\n[ \"$5\" = test-user@ssh-test ] || exit 77\ntee \"$XSUM_TEST_REQUESTS\" | \"$XSUM_TEST_EXE\" __peer | tee \"$XSUM_TEST_REPLIES\"\n").unwrap();
    fs::set_permissions(&ssh, fs::Permissions::from_mode(0o700)).unwrap();
    let capture = root.join("requests");
    let replies = root.join("replies");
    let result = command(root)
        .env("XCAL_HOSTS", &hosts)
        .env("XCAL_SSH", &ssh)
        .env("XDG_RUNTIME_DIR", root)
        .env("XSUM_TEST_EXE", XSUM)
        .env("XSUM_TEST_REQUESTS", &capture)
        .env("XSUM_TEST_REPLIES", &replies)
        .args([
            "diff",
            "--quick",
            "-v",
            "--algo",
            "sha3-512",
            "left",
            &format!("apollo:{right}"),
        ])
        .output()
        .unwrap();
    let result = okay(result);
    assert!(
        String::from_utf8_lossy(&result.stderr).contains("1 hash comparisons, 1 metadata matches")
    );
    use xs_wire::xsum::Message;
    let mut requests = File::open(capture).unwrap();
    assert_eq!(
        Message::receive(&mut requests).unwrap(),
        Message::Open {
            path: right.as_bytes().to_vec(),
            algorithm: "sha3-512".into(),
        }
    );
    assert_eq!(
        Message::receive(&mut requests).unwrap(),
        Message::Need(vec![0])
    );
    assert_eq!(Message::receive(&mut requests).unwrap(), Message::Done);
    let replies = fs::read(replies).unwrap();
    assert!(!replies.windows(19).any(|w| w == b"large-payload-marke"));
    let mut stream = replies.as_slice();
    assert!(matches!(
        Message::receive(&mut stream).unwrap(),
        Message::File { .. }
    ));
    assert!(matches!(
        Message::receive(&mut stream).unwrap(),
        Message::File { .. }
    ));
    assert_eq!(Message::receive(&mut stream).unwrap(), Message::ListEnd);
    let Message::Hash(hashes) = Message::receive(&mut stream).unwrap() else {
        panic!("expected hashes")
    };
    assert_eq!(hashes.len(), 1);
    assert_eq!(hashes[0].len(), 64);
    assert_eq!(Message::receive(&mut stream).unwrap(), Message::Done);
    assert!(stream.is_empty());
}

#[test]
fn post_quantum_signatures_authenticate_exact_manifest_bytes_with_trusted_keys() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir(root.join("tree")).unwrap();
    fs::write(root.join("tree/data"), "archive data").unwrap();
    let manifest = okay(run(root, &["--algo", "sha3-512", "-r", "tree"])).stdout;
    fs::write(root.join("files.sha3"), &manifest).unwrap();
    for algorithm in ["ml-dsa-44", "ml-dsa-65", "ml-dsa-87", "slh-dsa-sha2-192f"] {
        let key = format!("{algorithm}.key");
        let public = format!("{key}.pub");
        let signature = format!("{algorithm}.sig");
        okay(run(
            root,
            &["keygen", "--sig-algo", algorithm, "--out", &key],
        ));
        assert_eq!(
            fs::metadata(root.join(&key)).unwrap().permissions().mode() & 0o777,
            0o600
        );
        okay(run(
            root,
            &["sign", "files.sha3", "--key", &key, "--out", &signature],
        ));
        okay(run(
            root,
            &[
                "verify-signature",
                "files.sha3",
                "--key",
                &public,
                "--signature",
                &signature,
            ],
        ));
        okay(run(
            root,
            &[
                "-c",
                "files.sha3",
                "--root",
                "tree",
                "--public-key",
                &public,
                "--signature",
                &signature,
            ],
        ));
        let mut tampered = manifest.clone();
        tampered.pop(); // Still a valid manifest, with a different byte string.
        fs::write(root.join("tampered.sha3"), tampered).unwrap();
        let checked = run(
            root,
            &[
                "-c",
                "tampered.sha3",
                "--root",
                "nonexistent-tree",
                "--public-key",
                &public,
                "--signature",
                &signature,
            ],
        );
        assert_eq!(checked.status.code(), Some(1), "{checked:?}");
        assert!(
            String::from_utf8_lossy(&checked.stderr).contains("signature verification failed"),
            "{checked:?}"
        );
        assert_eq!(run(root, &["keygen", "--out", &key]).status.code(), Some(3));
        okay(run(
            root,
            &[
                "verify-signature",
                "files.sha3",
                "--key",
                &public,
                "--signature",
                &signature,
            ],
        ));
    }

    let other = "other.key";
    okay(run(
        root,
        &["keygen", "--sig-algo", "ml-dsa-65", "--out", other],
    ));
    let wrong_key = run(
        root,
        &[
            "verify-signature",
            "files.sha3",
            "--key",
            "other.key.pub",
            "--signature",
            "ml-dsa-65.sig",
        ],
    );
    assert_eq!(wrong_key.status.code(), Some(1));
}

#[test]
fn accepts_stock_b3sum_tagged_and_stdin_checksums() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("empty"), "").unwrap();
    let record =
        b"BLAKE3 (./empty) = af1349b9f5f9a1a6a0404dea36dcc9499bcb25c9adc112b7cc9a93cae41f3262\n";
    let mut child = command(dir.path())
        .args(["-c", "-", "--listed-only"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    use std::io::Write;
    child.stdin.take().unwrap().write_all(record).unwrap();
    let result = okay(child.wait_with_output().unwrap());
    assert_eq!(stdout(&result), "OK \"empty\"\n");
}

#[test]
fn json_progress_stays_on_stderr() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("file"), "test").unwrap();
    let result = okay(run(dir.path(), &["-r", ".", "--progress=json", "-v"]));
    assert!(result.stdout.ends_with(b"  file\n"));
    let stderr = String::from_utf8(result.stderr).unwrap();
    let rows: Vec<_> = stderr.lines().collect();
    assert!(rows[0].contains("\"type\":\"start\""), "{stderr}");
    assert!(
        rows.iter()
            .any(|line| line.contains("\"type\":\"progress\"") && line.contains("\"files\":1")),
        "{stderr}"
    );
    assert!(
        rows.last().unwrap().contains("\"type\":\"done\""),
        "{stderr}"
    );
}

#[test]
fn help_llm_prints_the_page_and_names_the_index() {
    let output = Command::new(XSUM).arg("--help-llm").output().unwrap();
    assert!(output.status.success(), "{output:?}");
    let page = String::from_utf8(output.stdout).unwrap();
    assert!(page.starts_with("# xsum: "), "{page}");
    assert!(page.trim_end().ends_with("/docs/llm/index.md"), "{page}");
}
