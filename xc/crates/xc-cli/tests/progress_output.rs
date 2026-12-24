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
    assert_eq!(failed.status.code(), Some(3));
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
    let archive = String::from_utf8_lossy(&grouped.stdout);
    assert!(archive.contains("source/0") && !archive.contains("::group::"));
}

/// `--progress=json`: the suite's events (docs/events.md) on stderr, and stdout unchanged.
#[test]
fn json_progress_writes_the_suites_events() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join("file"), PAYLOAD).unwrap();
    let events = |output: &Output| -> Vec<serde_json::Value> {
        String::from_utf8(output.stderr.clone())
            .unwrap()
            .lines()
            .map(|line| {
                serde_json::from_str(line).unwrap_or_else(|_| panic!("not an event: {line}"))
            })
            .collect()
    };
    let kinds = |events: &[serde_json::Value]| -> Vec<String> {
        events
            .iter()
            .map(|event| event["type"].as_str().unwrap().to_owned())
            .collect()
    };

    let created = events(&ok(
        root,
        &["create", "--progress=json", "backup.tar.gz", "file"],
    ));
    let names = kinds(&created);
    assert_eq!(
        names.first().map(String::as_str),
        Some("start"),
        "{names:?}"
    );
    assert_eq!(names.last().map(String::as_str), Some("done"), "{names:?}");
    assert!(names.iter().any(|name| name == "progress"), "{names:?}");
    let job = &created[0]["job"];
    for event in &created {
        assert_eq!(event["tool"], "xc");
        assert_eq!(&event["job"], job);
        assert!(event["ts"].as_str().unwrap().ends_with('Z'), "{event}");
    }
    assert_eq!(created[0]["command"], "create");
    let item = created
        .iter()
        .find(|event| event["type"] == "item")
        .unwrap();
    assert_eq!(item["path"], "file");
    assert_eq!(item["outcome"], "done");
    let done = created.last().unwrap();
    assert_eq!(done["exit_code"], 0);
    assert_eq!(done["success"], true);
    assert_eq!(done["entries"], 1);
    assert_eq!(done["input_bytes"], PAYLOAD.len());

    // Listing: the listing on stdout as ever, the events on stderr; the global flag works too.
    let listed = ok(root, &["--progress", "json", "list", "backup.tar.gz"]);
    assert_eq!(String::from_utf8_lossy(&listed.stdout), "file\n");
    assert_eq!(
        kinds(&events(&listed)).last().map(String::as_str),
        Some("done")
    );

    // A failure: an error event with xc's stable code, then done with the exit code.
    let failed = run(root, &["extract", "--progress=json", "missing.zip"]);
    assert_eq!(failed.status.code(), Some(3));
    let failed = events(&failed);
    let error = failed
        .iter()
        .find(|event| event["type"] == "error")
        .unwrap();
    assert_eq!(error["code"], "io");
    assert!(
        error["message"].as_str().unwrap().contains("missing.zip"),
        "{error}"
    );
    assert_eq!(failed.last().unwrap()["exit_code"], 3);

    // Set in the environment, it applies unless the command line picks another mode.
    let output = Command::new(XC)
        .current_dir(root)
        .env("XC_PROGRESS", "json")
        .env("XDG_CACHE_HOME", root.join("cache"))
        .args(["list", "backup.tar.gz"])
        .output()
        .unwrap();
    assert_eq!(
        kinds(&events(&output)).first().map(String::as_str),
        Some("start")
    );
    let output = Command::new(XC)
        .current_dir(root)
        .env("XC_PROGRESS", "json")
        .env("XDG_CACHE_HOME", root.join("cache"))
        .args(["list", "--progress=never", "backup.tar.gz"])
        .output()
        .unwrap();
    assert!(
        output.stderr.is_empty(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

/// xct's `--progress=json`, its one option beyond GNU tar's: start, progress from the record
/// counter, each diagnostic as a warning, an error for a failure, and done.
#[test]
fn xct_progress_json_writes_the_suites_events() {
    const XCT: &str = env!("CARGO_BIN_EXE_xct");
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join("file"), PAYLOAD).unwrap();
    let xct = |args: &[&str]| {
        Command::new(XCT)
            .current_dir(root)
            .env_remove("TAR_OPTIONS")
            .args(args)
            .output()
            .unwrap()
    };
    let events = |output: &Output| -> Vec<serde_json::Value> {
        String::from_utf8(output.stderr.clone())
            .unwrap()
            .lines()
            .map(|line| {
                serde_json::from_str(line).unwrap_or_else(|_| panic!("not an event: {line}"))
            })
            .collect()
    };

    let created = xct(&["--progress=json", "-cf", "a.tar", "file"]);
    assert!(created.status.success(), "{created:?}");
    let created = events(&created);
    assert_eq!(created[0]["type"], "start");
    assert_eq!(created[0]["tool"], "xct");
    assert_eq!(created[0]["command"], "create");
    let progress = created
        .iter()
        .rev()
        .find(|event| event["type"] == "progress")
        .unwrap();
    assert_eq!(progress["bytes_written"], 10240);
    let done = created.last().unwrap();
    assert_eq!(
        (done["type"].as_str(), done["exit_code"].as_i64()),
        (Some("done"), Some(0))
    );

    // A member that is not there: GNU tar's message as a warning, then the error and exit 2.
    let listed = xct(&["-tf", "a.tar", "--progress=json", "missing"]);
    assert_eq!(listed.status.code(), Some(2));
    assert_eq!(String::from_utf8_lossy(&listed.stdout), "");
    let listed = events(&listed);
    assert!(
        listed
            .iter()
            .any(|e| e["type"] == "warning" && e["message"] == "missing: Not found in archive")
    );
    let error = listed
        .iter()
        .find(|event| event["type"] == "error")
        .unwrap();
    assert_eq!(error["message"], "missing: Not found in archive");
    assert_eq!(listed.last().unwrap()["exit_code"], 2);

    // Without json, nothing changes.
    let plain = xct(&["-tf", "a.tar", "--progress=never"]);
    assert_eq!(String::from_utf8_lossy(&plain.stdout), "file\n");
    assert!(plain.stderr.is_empty());
}
