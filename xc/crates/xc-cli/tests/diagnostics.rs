use std::fmt::Write as _;
use std::fs::{self, File};
use std::path::Path;
use std::process::{Command, Output, Stdio};

const XC: &str = env!("CARGO_BIN_EXE_xc");

fn command(root: &Path) -> Command {
    let mut cmd = Command::new(XC);
    cmd.current_dir(root)
        .env("LC_ALL", "C")
        .env("NO_COLOR", "1")
        .env("XDG_CACHE_HOME", root.join("cache"));
    cmd
}

fn run(root: &Path, args: &[&str]) -> Output {
    command(root).args(args).output().unwrap()
}

fn ok(root: &Path, args: &[&str]) {
    let output = run(root, args);
    assert!(output.status.success(), "{args:?}: {output:?}");
}

#[test]
fn usability_evidence_stderr() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    fs::create_dir(root.join("p")).unwrap();
    fs::write(root.join("p/a.txt"), "archive contents").unwrap();
    fs::write(root.join("p/b.txt"), "more contents").unwrap();
    fs::write(root.join("loose.txt"), "plain text\n").unwrap();
    ok(root, &["create", "p.tar.gz", "p"]);
    // Only one pre-existing member, so the first conflict is deterministic.
    fs::remove_file(root.join("p/b.txt")).unwrap();
    ok(root, &["compress", "loose.txt", "s.txt.zst"]);
    for name in ["occupied", "progress"] {
        fs::create_dir(root.join(name)).unwrap();
        fs::copy(root.join("p.tar.gz"), root.join(name).join("p.tar.gz")).unwrap();
    }
    fs::write(root.join("occupied/unrelated.txt"), "keep this").unwrap();
    let absolute = root.join("p");
    // The rows assigned to other items pin their current stderr without
    // implementing those features as part of UX-1.
    let cases: &[(&str, &Path, &[&str], i32)] = &[
        ("existing member", root, &["extract", "p.tar.gz"], 6),
        ("plain text", root, &["info", "loose.txt"], 4),
        ("extract raw zstd", root, &["extract", "s.txt.zst"], 0),
        ("list raw zstd", root, &["list", "s.txt.zst"], 0),
        (
            "nonempty destination",
            &root.join("occupied"),
            &["extract", "p.tar.gz"],
            0,
        ),
        (
            "absolute source",
            root,
            &["create", "abs.tar", absolute.to_str().unwrap()],
            0,
        ),
        (
            "compress without output",
            root,
            &["compress", "loose.txt"],
            0,
        ),
        (
            "decompress without output",
            root,
            &["decompress", "p.tar.gz"],
            0,
        ),
        (
            "extract one member",
            root,
            &["extract", "p.tar.gz", "-C", "e", "p/a.txt"],
            0,
        ),
        ("cat by basename", root, &["cat", "p.tar.gz", "a.txt"], 3),
        ("long listing", root, &["list", "-l", "p.tar.gz"], 0),
        ("JSON listing", root, &["list", "--json", "p.tar.gz"], 0),
        (
            "ZIP level",
            root,
            &["create", "p.zip", "p", "--level", "30"],
            if cfg!(feature = "libarchive") { 2 } else { 4 },
        ),
        (
            "extract progress",
            &root.join("progress"),
            &["extract", "p.tar.gz", "--progress", "plain"],
            0,
        ),
        (
            "short alias",
            root,
            &["x", "p.tar.gz", "-C", "from-alias"],
            0,
        ),
        ("create help", root, &["create", "--help"], 0),
        (
            "unknown archive suffix",
            root,
            &["create", "./p.unknown", "p"],
            2,
        ),
        (
            "unknown compression suffix",
            root,
            &["compress", "loose.txt", "./s.unknown"],
            2,
        ),
        (
            "tar level",
            root,
            &["create", "p.tar.zst", "p", "--level", "30"],
            2,
        ),
    ];
    let mut actual = String::new();
    for (name, cwd, args, status) in cases {
        let output = run(cwd, args);
        assert_eq!(output.status.code(), Some(*status), "{name}: {output:?}");
        if *name == "extract one member" {
            assert_eq!(
                fs::read(root.join("e/p/a.txt")).unwrap(),
                b"archive contents"
            );
            assert!(!root.join("e/p/b.txt").exists());
        }
        let stderr = String::from_utf8(output.stderr).unwrap();
        assert!(
            !stderr.contains("failed to fill whole buffer"),
            "{name}: {stderr}"
        );
        if *name == "ZIP level" && !cfg!(feature = "libarchive") {
            assert!(stderr.contains("libarchive feature turned off"), "{stderr}");
            continue;
        }
        if *name == "extract progress" {
            // Keep the header and summary label/count stable. The progress
            // tests cover live rows and formatting without snapshotting time.
            let first = stderr
                .lines()
                .find(|line| line.starts_with("Extracting "))
                .unwrap();
            let last = stderr.lines().last().unwrap();
            let (summary, _) = last.rsplit_once(" in ").unwrap();
            writeln!(actual, "[{name}] exit {status}\n{first}\n{summary}\n").unwrap();
            continue;
        }
        writeln!(actual, "[{name}] exit {status}\n{stderr}").unwrap();
    }
    let expected = include_str!("snapshots/ux1-evidence.stderr");
    let expected = if cfg!(feature = "libarchive") {
        expected.to_owned()
    } else {
        let (before, rest) = expected.split_once("[ZIP level]").unwrap();
        let (_, after) = rest.split_once("[extract progress]").unwrap();
        format!("{before}[extract progress]{after}")
    };
    assert_eq!(actual, expected, "captured stderr:\n{actual}");
}

#[test]
fn conflict_hints_point_to_working_options() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    fs::create_dir(root.join("p")).unwrap();
    fs::write(root.join("p/a"), "from the archive").unwrap();
    fs::write(root.join("p/b"), "another member").unwrap();
    ok(root, &["create", "p.tar.gz", "p"]);
    fs::write(root.join("p/a"), "existing").unwrap();
    fs::remove_file(root.join("p/b")).unwrap();
    ok(root, &["extract", "p.tar.gz", "--skip-existing"]);
    assert_eq!(fs::read(root.join("p/a")).unwrap(), b"existing");
    assert_eq!(fs::read(root.join("p/b")).unwrap(), b"another member");
    ok(root, &["extract", "p.tar.gz", "-C", "another/dir"]);
    assert_eq!(
        fs::read(root.join("another/dir/p/a")).unwrap(),
        b"from the archive"
    );
    ok(root, &["extract", "p.tar.gz", "--overwrite"]);
    assert_eq!(fs::read(root.join("p/a")).unwrap(), b"from the archive");
}

#[test]
fn detection_distinguishes_a_raw_stream_from_a_damaged_archive() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    fs::write(root.join("text"), "hello\n").unwrap();
    fs::write(root.join("empty"), "").unwrap();
    for input in ["text", "empty"] {
        ok(root, &["compress", input, "raw.tar.zst", "--overwrite"]);
        for args in [
            &["info", "./raw.tar.zst"][..],
            &["cat", "./raw.tar.zst", "anything"],
        ] {
            let output = run(root, args);
            assert_eq!(output.status.code(), Some(4));
            assert_eq!(
                String::from_utf8(output.stderr).unwrap(),
                concat!(
                    "xc: ./raw.tar.zst is a zstd stream with no tar inside\n",
                    "xc: hint: Use xc decompress INPUT to unpack the stream.\n",
                )
            );
        }
        let output = command(root)
            .args(["list", "-"])
            .stdin(Stdio::from(File::open(root.join("raw.tar.zst")).unwrap()))
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(4));
        assert!(
            String::from_utf8_lossy(&output.stderr)
                .starts_with("xc: standard input is a zstd stream with no tar inside\n")
        );
    }
    ok(root, &["create", "good.tar.gz", "text"]);
    let bytes = fs::read(root.join("good.tar.gz")).unwrap();
    fs::write(root.join("damaged.tar.gz"), &bytes[..bytes.len() / 2]).unwrap();
    let output = run(root, &["list", "./damaged.tar.gz"]);
    assert_eq!(output.status.code(), Some(5));
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(
        stderr.starts_with("xc: ./damaged.tar.gz:") && stderr.contains("The archive is damaged."),
        "{stderr}"
    );
    assert!(!stderr.contains("failed to fill whole buffer"));
}

#[test]
fn member_suggestions_are_ranked_and_use_listed_spelling() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    fs::create_dir_all(root.join("p/docs")).unwrap();
    fs::write(root.join("p/docs/café.txt"), "matches").unwrap();
    fs::write(root.join("p/docs/zebra.txt"), "unrelated").unwrap();
    ok(root, &["create", "p.tar.gz", "p"]);
    for (member, expected) in [
        ("café.txt", "p/docs/café.txt"),
        ("p/docs/cafe.txt", "p/docs/café.txt"),
        ("p/doks/", "p/docs/"),
    ] {
        let output = run(root, &["cat", "./p.tar.gz", member]);
        assert_eq!(output.status.code(), Some(3));
        let stderr = String::from_utf8(output.stderr).unwrap();
        assert!(
            stderr.starts_with("xc: ./p.tar.gz: no member named "),
            "{stderr}"
        );
        assert!(
            stderr.contains(&format!("Did you mean `{expected}`?")),
            "{stderr}"
        );
    }
    let output = run(root, &["cat", "p.tar.gz", "unrelated-long-name"]);
    assert_eq!(output.status.code(), Some(3));
    assert!(
        String::from_utf8_lossy(&output.stderr)
            .ends_with("xc: hint: Use xc list to see the archive's member names.\n")
    );
}
