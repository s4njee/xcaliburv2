//! Choosing members by name and pattern, the same way in every command and format (backlog SEL-1).
use std::collections::BTreeSet;
use std::fs;
use std::path::Path;
use std::process::{Command, Output};

fn xc(root: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_xc"))
        .current_dir(root)
        .env("XDG_CACHE_HOME", root.join("cache"))
        .arg("--no-config")
        .args(args)
        .output()
        .unwrap()
}

fn ok(root: &Path, args: &[&str]) -> String {
    let output = xc(root, args);
    assert!(output.status.success(), "{args:?}: {output:?}");
    String::from_utf8(output.stdout).unwrap()
}

fn files(dir: &Path, prefix: &str, found: &mut BTreeSet<String>) {
    for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
        let name = format!("{prefix}{}", entry.file_name().to_str().unwrap());
        if entry.path().is_dir() {
            files(&entry.path(), &format!("{name}/"), found);
        } else {
            found.insert(name);
        }
    }
}

const FILES: [&str; 5] = [
    "p/README.md",
    "p/docs/guide.md",
    "p/docs/old/notes.md",
    "p/src/main.rs",
    "p/target/out.bin",
];

fn sources(root: &Path) -> Vec<&'static str> {
    for file in FILES {
        fs::create_dir_all(root.join(file).parent().unwrap()).unwrap();
        fs::write(root.join(file), file).unwrap();
    }
    fs::write(root.join("skip.txt"), "/target\n\nold\n").unwrap();
    let mut archives = vec!["a.tar", "a.tar.gz", "a.tar.zst"];
    if cfg!(feature = "libarchive") {
        archives.extend(["a.zip", "a.7z"]);
    }
    for archive in &archives {
        ok(root, &["create", archive, "p"]);
    }
    archives
}

/// Selecting arguments, and the positions in `FILES` that they choose.
const CASES: [(&[&str], &[usize]); 11] = [
    (&["p/docs"], &[1, 2]),
    (&["./p/docs/", "p/README.md"], &[0, 1, 2]),
    (&["--glob", "**/*.md"], &[0, 1, 2]),
    (
        &["p", "--exclude", "p/docs", "--exclude", "**/*.bin"],
        &[0, 3],
    ),
    // With exclusions alone, everything else.
    (&["--exclude", "p/target/"], &[0, 1, 2, 3]),
    (
        &["--exclude", "**/target", "--exclude", "**/old"],
        &[0, 1, 3],
    ),
    (&["-i", "P/readme.MD", "--glob", "**/*.RS"], &[0, 3]),
    (
        &["-i", "p", "--exclude", "P/DOCS", "--exclude", "**/*.BIN"],
        &[0, 3],
    ),
    (&["p/src", "nothing", "--allow-empty"], &[3]),
    // Without a slash, at any depth; with one in front, only at the top.
    (&["--exclude", "docs", "--exclude", "*.bin"], &[0, 3]),
    (
        &["--exclude", "/docs", "--exclude", "/*/target"],
        &[0, 1, 2, 3],
    ),
];

#[test]
fn every_command_and_format_selects_the_same_members() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    for archive in sources(root) {
        for (at, (select, chosen)) in CASES.iter().enumerate() {
            let expected: BTreeSet<_> = chosen.iter().map(|&at| FILES[at].to_owned()).collect();
            let args =
                |command: &'static str| -> Vec<&str> { [&[command, archive], *select].concat() };
            let context = format!("{archive} {select:?}");

            let out = format!("out-{archive}-{at}");
            ok(root, &[&args("extract")[..], &["-C", &out]].concat());
            let mut found = BTreeSet::new();
            files(&root.join(&out), "", &mut found);
            assert_eq!(found, expected, "{context}");

            let listed: BTreeSet<_> = ok(root, &args("list"))
                .lines()
                .filter(|line| !line.ends_with('/'))
                .map(str::to_owned)
                .collect();
            assert_eq!(listed, expected, "{context}");

            let tested = xc(root, &args("test"));
            assert!(tested.status.success(), "{context}: {tested:?}");
        }
    }
}

#[test]
fn a_name_or_pattern_that_matches_nothing_is_named() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    for archive in sources(root) {
        for command in ["extract", "list", "test"] {
            for (select, message) in [
                (&["p/docs", "p/dcos"][..], "no member named p/dcos"),
                (&["--glob", "*.md"], "no member matches *.md"),
                // Case counts by default.
                (&["P/docs"], "no member named P/docs"),
            ] {
                let mut args = vec![command, archive];
                args.extend(select);
                let output = xc(root, &args);
                let stderr = String::from_utf8_lossy(&output.stderr);
                assert_eq!(output.status.code(), Some(3), "{args:?}: {output:?}");
                assert!(stderr.contains(message), "{args:?}: {stderr}");
            }
        }
        assert!(!root.join("p-extracted").exists());
        let empty = ok(root, &["list", archive, "--glob", "*.md", "--allow-empty"]);
        assert_eq!(empty, "", "{archive}");
    }
}

#[test]
fn listings_in_every_form_show_only_the_selection() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    sources(root);
    let file = ok(root, &["list", "a.tar", "--exclude-from", "skip.txt"]);
    assert!(
        !file.contains("old") && file.contains("p/target/out.bin"),
        "{file}"
    );

    let tree = ok(root, &["list", "a.tar", "--tree", "--glob", "**/*.rs"]);
    assert_eq!(tree, "p/\n  src/\n    main.rs\n");

    let long = ok(root, &["list", "a.tar", "--long", "p/README.md"]);
    assert!(
        long.contains("1 entry, 1 file, 0 directories, 11"),
        "{long}"
    );

    let sorted = ok(root, &["list", "a.tar", "--reverse", "--glob", "**/*.md"]);
    assert_eq!(sorted.lines().count(), 3, "{sorted}");

    let json = ok(
        root,
        &["list", "--json", "a.tar", "a.tar.gz", "--glob", "**/*.rs"],
    );
    let json: serde_json::Value = serde_json::from_str(&json).unwrap();
    for archive in json.as_array().unwrap() {
        assert_eq!(archive["entries"].as_array().unwrap().len(), 1, "{archive}");
    }
    // Two archives without --json: the second one reads as a member.
    let two = xc(root, &["list", "a.tar", "a.tar.gz"]);
    let stderr = String::from_utf8_lossy(&two.stderr);
    assert!(stderr.contains("use xc list --json"), "{stderr}");
}

#[test]
fn the_parent_is_dropped_when_only_the_case_differs() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    sources(root);
    let args = [
        "extract",
        "a.tar",
        "-i",
        "P/DOCS/OLD",
        "--re-root",
        "-C",
        "out",
    ];
    ok(root, &args);
    assert!(root.join("out/old/notes.md").exists());
}
