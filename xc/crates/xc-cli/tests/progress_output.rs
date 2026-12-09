use std::fs;
use std::path::Path;
use std::process::{Command, Output};

const XC: &str = env!("CARGO_BIN_EXE_xc");
const PAYLOAD: &[u8] = b"data with an independently checked output\n";

fn run(root: &Path, args: &[&str]) -> Output {
    Command::new(XC)
        .current_dir(root)
        .env("LC_ALL", "C")
        .env("TERM", "xterm")
        .env_remove("CI")
        .env_remove("GITHUB_ACTIONS")
        .env("NO_COLOR", "1")
        .env("XDG_CACHE_HOME", root.join("cache"))
        .args(args)
        .output()
        .unwrap()
}

fn ok(root: &Path, args: &[&str]) -> Output {
    let output = run(root, args);
    assert!(output.status.success(), "{args:?}: {output:?}");
    output
}

#[test]
fn always_reports_each_file_command_without_changing_stdout() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join("file"), PAYLOAD).unwrap();

    let cases: &[(&[&str], &str, &str)] = &[
        (
            &["create", "backup.tar.gz", "file"],
            "Creating backup.tar.gz from file",
            "Created backup.tar.gz",
        ),
        (
            &["compress", "file", "file.gz"],
            "Compressing file.gz from file",
            "Compressed file.gz",
        ),
        (
            &["list", "backup.tar.gz"],
            "Listing backup.tar.gz",
            "Listed backup.tar.gz | 1 entry",
        ),
        (
            &["extract", "backup.tar.gz", "-C", "restored/"],
            "Extracting backup.tar.gz into restored/",
            "Extracted 1 entry (42 B) into restored/",
        ),
        (
            &["info", "--json", "backup.tar.gz"],
            "Inspecting backup.tar.gz",
            "Inspected backup.tar.gz | 1 entry",
        ),
        (
            &["cat", "backup.tar.gz", "file"],
            "Reading members from backup.tar.gz",
            "Read members from backup.tar.gz | 1 member",
        ),
        (
            &["decompress", "file.gz", "-"],
            "Decompressing file.gz into standard output",
            "Decompressed file.gz into standard output",
        ),
    ];
    for (args, header, summary) in cases {
        let args = args
            .iter()
            .copied()
            .chain(["--progress=always"])
            .collect::<Vec<_>>();
        let output = ok(root, &args);
        let log = std::str::from_utf8(&output.stderr).unwrap();
        assert_eq!(log.lines().next(), Some(*header));
        assert!(log.lines().any(|line| line.starts_with("File ")), "{log}");
        assert!(log.lines().any(|line| line.starts_with("Total ")), "{log}");
        assert!(log.lines().last().unwrap().starts_with(summary), "{log}");
        assert_eq!(
            log.lines().filter(|line| line.starts_with(summary)).count(),
            1,
            "{log}"
        );
        assert!(!log.contains('\x1b'), "{log}");
        if !matches!(args[0], "create" | "compress") {
            assert!(!log.contains("ratio"), "{log}");
        }
        match args[0] {
            "list" => assert_eq!(output.stdout, b"file\n"),
            "info" => {
                let info: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
                assert_eq!(info["entries"], 1);
            }
            "cat" | "decompress" => assert_eq!(output.stdout, PAYLOAD),
            _ => assert!(output.stdout.is_empty(), "{output:?}"),
        }
    }
    assert_eq!(fs::read(root.join("restored/file")).unwrap(), PAYLOAD);
}

#[test]
fn progress_modes_and_rejections_do_not_interfere_with_data_or_errors() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join("file"), PAYLOAD).unwrap();
    ok(root, &["create", "backup.tar", "file"]);

    let output = ok(root, &["--progress=always", "list", "backup.tar"]);
    assert!(output.stderr.starts_with(b"Listing backup.tar\n"));
    for mode in ["auto", "never"] {
        let output = ok(
            root,
            &[
                "--progress=always",
                "list",
                "backup.tar",
                "--progress",
                mode,
            ],
        );
        assert_eq!(output.stdout, b"file\n");
        assert!(output.stderr.is_empty());
    }

    let failed = run(
        root,
        &["cat", "backup.tar", "file", "missing", "--progress=always"],
    );
    let stderr = String::from_utf8(failed.stderr).unwrap();
    assert_eq!(failed.status.code(), Some(1));
    assert_eq!(failed.stdout, PAYLOAD);
    assert!(stderr.contains("no member named missing"), "{stderr}");
    assert!(!stderr.contains("Read members from"), "{stderr}");

    for command in ["worker", "help"] {
        for args in [
            [command, "--progress=always"],
            ["--progress=always", command],
        ] {
            let output = run(root, &args);
            assert_eq!(output.status.code(), Some(2), "{output:?}");
            assert!(output.stdout.is_empty());
            assert!(String::from_utf8_lossy(&output.stderr).contains("--progress"));
        }
        assert!(
            !String::from_utf8_lossy(&ok(root, &[command, "--help"]).stdout).contains("--progress")
        );
    }
}

#[test]
fn quiet_verbose_and_decisions_keep_data_on_stdout() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join("file"), PAYLOAD).unwrap();
    fs::write(root.join(".DS_Store"), b"metadata").unwrap();
    let quiet = ok(
        root,
        &["-q", "create", "backup.tar", "file", "--progress=always"],
    );
    assert!(quiet.stderr.is_empty());
    for (index, level) in ["-q", "-v", "-vv"].into_iter().enumerate() {
        let dest = format!("dest{index}");
        let output = ok(
            root,
            &[
                "extract",
                "backup.tar",
                "-C",
                &dest,
                level,
                "--progress=never",
            ],
        );
        assert_eq!(output.stdout, b"");
        assert_eq!(
            output.stderr,
            if index == 0 {
                &b""[..]
            } else {
                b"Extracting file\n"
            }
        );
        assert_eq!(fs::read(root.join(&dest).join("file")).unwrap(), PAYLOAD);
    }
    let skipped = ok(
        root,
        &[
            "extract",
            "backup.tar",
            "-C",
            "dest2",
            "-vv",
            "--skip-existing",
            "--progress=never",
        ],
    );
    let log = String::from_utf8_lossy(&skipped.stderr);
    assert!(log.starts_with("file: skipped because "), "{log}");
    assert!(!log.contains("Extracting file"));
    let archive = ok(root, &["create", "-", "file", "-v", "--progress=never"]);
    assert_eq!(archive.stderr, b"Creating file\n");
    assert_eq!(archive.stdout, fs::read(root.join("backup.tar")).unwrap());
    let conflict = run(root, &["-q", "create", "another.tar", "file", "-v"]);
    assert_eq!(conflict.status.code(), Some(2));
}

#[cfg(feature = "libarchive")]
#[test]
fn double_verbose_explains_create_exclusions() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join("file"), PAYLOAD).unwrap();
    fs::write(root.join(".DS_Store"), b"metadata").unwrap();
    for (level, expected) in [
        ("-q", ""),
        ("-v", "Creating file\n"),
        (
            "-vv",
            ".DS_Store: excluded as Finder metadata\nCreating file\n",
        ),
    ] {
        let output = ok(
            root,
            &[
                "create",
                "backup.zip",
                "file",
                ".DS_Store",
                "--overwrite",
                "--progress=never",
                level,
            ],
        );
        assert_eq!(output.stderr, expected.as_bytes());
    }
}

#[test]
fn plain_dumb_and_ci_progress_use_complete_lines_without_redraws() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir(root.join("source")).unwrap();
    for n in 0..1_000 {
        fs::write(root.join(format!("source/{n}")), PAYLOAD).unwrap();
    }
    for (term, ci, options) in [
        ("xterm", "false", &["--progress=plain"][..]),
        ("dumb", "false", &["--progress=always"][..]),
        ("xterm", "true", &[][..]),
    ] {
        let output = Command::new(XC)
            .current_dir(root)
            .env("TERM", term)
            .env("LC_ALL", "C.UTF-8")
            .env("CI", ci)
            .env_remove("GITHUB_ACTIONS")
            .args(["create", "out.tar", "source", "--overwrite"])
            .args(options)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        assert!(output.stdout.is_empty());
        let log = String::from_utf8(output.stderr).unwrap();
        assert!(!log.contains(['\x1b', '\r']), "{log}");
        assert!(log.starts_with("Creating out.tar: scanning.\n"), "{log}");
        assert!(
            log.lines().last().unwrap().starts_with("✓ Created out.tar"),
            "{log}"
        );
        assert!(log.lines().count() < 100);
    }
    let grouped = Command::new(XC)
        .current_dir(root)
        .env("GITHUB_ACTIONS", "true")
        .args(["create", "-v", "-", "source/0"])
        .output()
        .unwrap();
    assert!(grouped.status.success(), "{grouped:?}");
    let log = String::from_utf8(grouped.stderr).unwrap();
    assert!(
        log.contains("::group::xc verbose output\nCreating source/0\n::endgroup::\n"),
        "{log}"
    );
    assert!(grouped.stdout.starts_with(b"source/0"));
}
