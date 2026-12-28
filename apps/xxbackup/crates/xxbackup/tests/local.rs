//! The commands against repositories on disk.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use xb_format::ExposeSecret;

struct Place {
    dir: tempfile::TempDir,
    root: PathBuf,
}

impl Place {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        fs::write(root.join("password"), "correct horse\n").unwrap();
        let src = root.join("src");
        fs::create_dir_all(src.join("docs/deep")).unwrap();
        fs::create_dir(src.join(".cache")).unwrap();
        fs::write(src.join(".cache/junk"), "junk").unwrap();
        fs::write(src.join("docs/a.txt"), "alpha").unwrap();
        fs::write(src.join("docs/deep/b.txt"), "beta").unwrap();
        fs::write(src.join("large"), noise(12 << 20)).unwrap();
        symlink("docs/a.txt", src.join("link")).unwrap();
        fs::hard_link(src.join("docs/a.txt"), src.join("hard")).unwrap();
        Self { dir, root }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.root.join(name)
    }

    fn cli(&self) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_xxbackup"));
        command
            .current_dir(&self.root)
            .env("XXB_REPO", self.path("repo"))
            .env("XXB_CACHE_DIR", self.path("cache"))
            .env("XXB_PASSWORD_FILE", self.path("password"))
            .env_remove("CREDENTIALS_DIRECTORY")
            .stdin(Stdio::null());
        command
    }

    fn run(&self, args: &[&str], code: i32) -> Output {
        let out = self.cli().args(args).output().unwrap();
        assert_eq!(out.status.code(), Some(code), "{args:?}: {out:?}");
        out
    }

    fn text(&self, args: &[&str]) -> String {
        String::from_utf8(self.run(args, 0).stdout).unwrap()
    }

    fn json(&self, args: &[&str]) -> serde_json::Value {
        serde_json::from_slice(&self.run(args, 0).stdout).unwrap()
    }

    /// Where a source goes below a target.
    fn below(&self, target: &str, path: &str) -> PathBuf {
        let source = self.path(path);
        self.path(target).join(source.strip_prefix("/").unwrap())
    }
}

fn noise(len: usize) -> Vec<u8> {
    let mut x = 0x9E37_79B9_7F4A_7C15u64;
    (0..len)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            (x >> 32) as u8
        })
        .collect()
}

fn files(root: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut out = BTreeMap::new();
    let mut stack = vec![root.to_owned()];
    while let Some(dir) = stack.pop() {
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            let meta = path.symlink_metadata().unwrap();
            let content = if meta.is_dir() {
                stack.push(path.clone());
                Vec::new()
            } else if meta.is_symlink() {
                fs::read_link(&path)
                    .unwrap()
                    .into_os_string()
                    .into_encoded_bytes()
            } else {
                fs::read(&path).unwrap()
            };
            out.insert(path.strip_prefix(root).unwrap().to_owned(), content);
        }
    }
    out
}

#[test]
fn a_backup_goes_in_and_comes_out() {
    let place = Place::new();
    assert!(place.text(&["init"]).contains("Created the repository"));
    assert_eq!(
        fs::metadata(place.path("repo")).unwrap().mode() & 0o777,
        0o700
    );
    // There is one already.
    place.run(&["init"], 1);

    let out = place.text(&["backup", "src", "--tag", "one,two", "--host", "box"]);
    assert!(out.contains("Saved snapshot "), "{out}");
    let listed = place.json(&["snapshots", "--json"]);
    assert_eq!(listed[0]["host"], "box");
    assert_eq!(listed[0]["tags"], serde_json::json!(["one", "two"]));
    let first = listed[0]["id"].as_str().unwrap().to_owned();

    fs::write(place.path("src/docs/new"), "new").unwrap();
    place.run(
        &[
            "backup",
            "src",
            "--host",
            "box",
            "--exclude-preset",
            "caches",
        ],
        0,
    );
    let listed = place.json(&["snapshots", "--json"]);
    assert_eq!(listed.as_array().unwrap().len(), 2);
    assert_eq!(listed[1]["parent"], first.as_str());

    place.run(&["check", "--read-data"], 0);
    place.run(&["restore", "latest", "--target", "out", "--verify"], 0);
    let mut expected = files(&place.path("src"));
    expected.remove(Path::new(".cache/junk")).unwrap();
    assert_eq!(files(&place.below("out", "src")), expected);
    let links = fs::metadata(place.below("out", "src/hard"))
        .unwrap()
        .nlink();
    assert_eq!(links, 2);

    // A path of the older one, by the short ID that the list shows.
    let short = first.split_once('-').unwrap().1[..8].to_owned();
    assert!(place.text(&["snapshots", "--compact"]).contains(&short));
    let part = format!("{short}:{}", place.path("src/docs").display());
    place.run(
        &["restore", &part, "--target", "part", "--exclude", "a.txt"],
        0,
    );
    let found: Vec<_> = files(&place.path("part")).into_keys().collect();
    assert_eq!(found, [Path::new("deep"), Path::new("deep/b.txt")]);

    let grouped = place.json(&["snapshots", "--group-by", "host", "--latest", "1", "--json"]);
    assert_eq!(grouped[0]["group"]["host"], "box");
    assert_eq!(grouped[0]["snapshots"].as_array().unwrap().len(), 1);
    assert!(
        place
            .text(&["snapshots", "--tag", "nine"])
            .starts_with("0 snapshots")
    );
    assert!(place.text(&["unlock"]).contains("no lock"));
}

#[test]
fn dry_runs_and_mistakes_store_nothing() {
    let place = Place::new();
    place.run(&["init", "--encryption", "off", "--compression", "off"], 0);
    let before = files(&place.path("repo"));
    let shown = place.text(&["backup", "-n", "src"]);
    assert!(shown.contains("Would back up 5 files, 12.0 MiB"), "{shown}");
    assert!(shown.contains("about 12.0 MiB"), "{shown}");
    place.run(&["backup", "missing"], 1);
    place.run(&["backup"], 1);
    place.run(&["backup", "src", "--exclude", "re:("], 1);
    place.run(&["backup", "src", "--files-cache", "magic"], 1);
    place.run(&["backup", "src", "--exclude-larger-than", "lots"], 1);
    place.run(&["restore", "latest", "--target", "out"], 1);
    place.run(&["check", "--read-data-subset", "8/7"], 1);
    let mut after = files(&place.path("repo"));
    after.retain(|path, _| !path.starts_with("locks"));
    let mut before = before;
    before.retain(|path, _| !path.starts_with("locks"));
    assert_eq!(after, before);
    assert!(!place.path("out").exists());
    let out = place
        .cli()
        .env_remove("XXB_REPO")
        .arg("snapshots")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).contains("--repo"));
}

#[test]
fn unreadable_files_make_a_partial_backup() {
    let place = Place::new();
    let secret = place.path("src/docs/a.txt");
    fs::remove_file(place.path("src/hard")).unwrap();
    fs::set_permissions(&secret, fs::Permissions::from_mode(0o000)).unwrap();
    if fs::read(&secret).is_ok() {
        return; // root reads everything
    }
    place.run(&["init"], 0);
    let out = place.run(&["backup", "src"], 3);
    let errors = String::from_utf8_lossy(&out.stderr);
    assert!(
        errors.contains("a.txt") && errors.contains("1 entries failed"),
        "{errors}"
    );
    assert_eq!(
        place
            .json(&["snapshots", "--json"])
            .as_array()
            .unwrap()
            .len(),
        1
    );
}

#[test]
fn lists_of_files_come_from_standard_input() {
    let place = Place::new();
    place.run(&["init", "--encryption", "off"], 0);
    fs::write(place.path("list"), b"src/docs/a.txt\0src/docs/deep\0").unwrap();
    let out = place
        .cli()
        .args(["backup", "--files-from-raw", "-"])
        .stdin(fs::File::open(place.path("list")).unwrap())
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    place.run(&["restore", "latest", "-t", "out"], 0);
    let found: Vec<_> = files(&place.below("out", "src")).into_keys().collect();
    assert_eq!(
        found,
        ["docs", "docs/a.txt", "docs/deep", "docs/deep/b.txt"].map(PathBuf::from)
    );
}

/// SEC-6: the password is in no output, no argument, no environment and no file.
#[test]
fn the_password_shows_up_nowhere() {
    const CANARY: &str = "canary-8d1f5b";
    let place = Place::new();
    fs::remove_file(place.path("password")).unwrap();
    // What the command can see of the processes around it.
    let command = format!(
        "(cat /proc/$PPID/cmdline /proc/$PPID/environ || ps -ww -o command= -p $PPID; env) \
         >> {}/seen 2>/dev/null; cat ./hidden",
        place.root.display()
    );
    fs::write(place.path("hidden"), format!("{CANARY}\n")).unwrap();
    let mut output = Vec::new();
    for args in [
        &["init"][..],
        &["backup", "src", "--json", "-vv"],
        &["snapshots"],
        &["check", "--read-data", "-vv"],
        &["restore", "latest", "--target", "out", "-vv"],
        &["restore", "nothing-like-it", "--target", "out", "-vv"],
    ] {
        let run = place
            .cli()
            .env_remove("XXB_PASSWORD_FILE")
            .env("RUST_LOG", "trace")
            .env("RUST_BACKTRACE", "full")
            .args(["--password-command", &command])
            .args(args)
            .output()
            .unwrap();
        assert_eq!(
            run.status.success(),
            !args.contains(&"nothing-like-it"),
            "{run:?}"
        );
        output.extend(run.stdout);
        output.extend(run.stderr);
    }
    // A wrong one is not repeated in the message.
    fs::write(place.path("wrong"), format!("{CANARY}-wrong")).unwrap();
    let run = place
        .cli()
        .args(["--password-file", "wrong", "snapshots"])
        .output()
        .unwrap();
    assert_eq!(run.status.code(), Some(1));
    let message = String::from_utf8_lossy(&run.stderr).into_owned();
    assert!(message.contains("password"), "{message}");
    output.extend(run.stderr);

    let has = |bytes: &[u8]| {
        bytes
            .windows(CANARY.len())
            .any(|window| window == CANARY.as_bytes())
    };
    assert!(!has(&output));
    let seen = fs::read(place.path("seen")).unwrap();
    assert!(String::from_utf8_lossy(&seen).contains("--password-command"));
    assert!(!has(&seen));
    for (path, content) in files(place.dir.path()) {
        let own = path == Path::new("hidden") || path == Path::new("wrong");
        assert!(own || !has(&content), "{}", path.display());
    }
}

#[test]
fn backups_can_run_at_the_same_time() {
    let place = Place::new();
    place.run(&["init", "--encryption", "off"], 0);
    let children: Vec<_> = (0..4)
        .map(|n| {
            let path = place.path(&format!("many{n}"));
            fs::create_dir(&path).unwrap();
            for i in 0..300 {
                fs::write(path.join(i.to_string()), format!("{n} {}", i % 200)).unwrap();
            }
            let mut command = place.cli();
            command.args(["backup", "src"]).arg(&path).arg("--json");
            command.stdout(Stdio::piped()).stderr(Stdio::piped());
            command.spawn().unwrap()
        })
        .collect();
    for child in children {
        let out = child.wait_with_output().unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
    assert_eq!(
        place
            .json(&["snapshots", "--json"])
            .as_array()
            .unwrap()
            .len(),
        4
    );
    place.run(&["check", "--read-data"], 0);
}

/// The same against a server. `scripts/test-s3.sh` and `scripts/test-sftp.sh`
/// start one and set the address of an unused place.
#[test]
#[ignore = "needs a server"]
fn a_backup_goes_to_a_server_and_comes_back() {
    let place = Place::new();
    let address = std::env::var("XXB_TEST_REPO").expect("XXB_TEST_REPO names the repository");
    let run = |args: &[&str], code: i32| {
        let out = place
            .cli()
            .env("XXB_REPO", &address)
            .args(args)
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(code), "{args:?}: {out:?}");
        String::from_utf8(out.stdout).unwrap()
    };
    // Nothing is there yet.
    run(&["snapshots"], 1);
    run(&["init"], 0);
    run(&["init"], 1);
    run(&["backup", "src"], 0);
    fs::write(place.path("src/docs/new"), "new").unwrap();
    run(&["backup", "src"], 0);
    let listed: serde_json::Value =
        serde_json::from_str(&run(&["snapshots", "--json"], 0)).unwrap();
    assert_eq!(listed.as_array().unwrap().len(), 2);
    run(&["check", "--read-data"], 0);
    // Another computer has no caches.
    fs::remove_dir_all(place.path("cache")).unwrap();
    run(&["restore", "latest", "--target", "out", "--verify"], 0);
    assert_eq!(files(&place.below("out", "src")), files(&place.path("src")));
    fs::write(place.path("src/large"), noise(20 << 20)).unwrap();
    run(&["backup", "src"], 0);
    let shown = run(
        &[
            "forget",
            "-l",
            "1",
            "--prune",
            "--grace",
            "0s",
            "--max-unused",
            "0%",
        ],
        0,
    );
    assert!(shown.contains("Deleted 2 snapshots and "), "{shown}");
    assert!(shown.contains("1 snapshot in "), "{shown}");
    let shown = run(&["prune", "--grace", "0s"], 0);
    assert!(shown.contains("Deleted 0 snapshots and 0 parts"), "{shown}");
    run(&["check", "--read-data"], 0);
    run(&["restore", "latest", "--target", "again"], 0);
    assert_eq!(
        files(&place.below("again", "src")),
        files(&place.path("src"))
    );
    run(&["unlock", "--remove-all"], 0);
}

/// STO-5: a script in the place of ssh starts the server on this computer.
#[test]
fn a_served_repository_only_grows_for_an_append_only_client() {
    let place = Place::new();
    let ssh = |name: &str, options: &str| {
        let path = place.path(name);
        let program = env!("CARGO_BIN_EXE_xxbackup");
        let root = place.root.display();
        fs::write(
            &path,
            format!("#!/bin/sh\nexec '{program}' serve --restrict-to-path '{root}' {options}\n"),
        )
        .unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        path
    };
    let client = ssh("client", "--append-only");
    let trusted = ssh("trusted", "");
    let auditor = ssh("auditor", "--read-only");
    let address = format!("ssh://server{}", place.path("served").display());
    let run = |ssh: &Path, args: &[&str], code: i32| {
        let out = place
            .cli()
            .env("XXB_SSH", ssh)
            .env("XXB_REPO", &address)
            .args(args)
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(code), "{args:?}: {out:?}");
        String::from_utf8([out.stdout, out.stderr].concat()).unwrap()
    };
    run(&client, &["snapshots"], 1);
    run(&client, &["init"], 0);
    run(&client, &["backup", "src"], 0);
    fs::write(place.path("src/docs/new"), "new").unwrap();
    run(&client, &["backup", "src"], 0);
    let before = files(&place.path("served"));
    for args in [
        &["forget", "-l", "1"][..],
        &["forget", "-l", "1", "--prune", "--grace", "0s"],
        &["prune", "--grace", "0s"],
    ] {
        let shown = run(&client, args, 1);
        assert!(shown.contains("append-only"), "{args:?}: {shown}");
    }
    let after = files(&place.path("served"));
    assert!(before.iter().all(|(name, data)| after[name] == *data));

    run(&client, &["check", "--read-data"], 0);
    run(&auditor, &["check", "--read-data", "--no-lock"], 0);
    // A replica in both directions, where the server lets nobody delete.
    run(&client, &["replicate", "replica"], 0);
    let second = address.replace("served", "second");
    let back = ["--repo", "replica", "replicate", &second];
    let shown = run(&client, &back, 0);
    assert!(shown.contains("Copied 2 snapshots"), "{shown}");
    assert_eq!(
        parts_in(&place.path("second")),
        parts_in(&place.path("served"))
    );
    let shown = run(&auditor, &["backup", "src"], 1);
    assert!(shown.contains("read-only"), "{shown}");
    fs::remove_dir_all(place.path("cache")).unwrap();
    run(
        &auditor,
        &["restore", "latest", "--target", "out", "--no-lock"],
        0,
    );
    assert_eq!(files(&place.below("out", "src")), files(&place.path("src")));

    let shown = run(
        &trusted,
        &["forget", "-l", "1", "--prune", "--grace", "0s"],
        0,
    );
    assert!(shown.contains("Deleted 1 snapshot"), "{shown}");
    run(&client, &["check", "--read-data"], 0);

    let out = place
        .cli()
        .env("XXB_SSH", &client)
        .args(["--repo", "ssh://server/etc", "snapshots"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    let shown = String::from_utf8_lossy(&out.stderr);
    assert!(shown.contains("does not allow this path"), "{shown}");
}

#[test]
fn forget_follows_rules_and_names() {
    let place = Place::new();
    place.run(&["init", "-q"], 0);
    fs::remove_file(place.path("src/large")).unwrap();
    for (time, tag) in [
        ("2026-01-05T10:00:00Z", "a"),
        ("2026-01-06T10:00:00Z", "a"),
        ("2026-01-06T12:00:00Z", "b"),
        ("2026-01-07T10:00:00Z", "b"),
    ] {
        place.run(&["backup", "src", "--time", time, "--tag", tag, "-q"], 0);
    }
    let ids = || -> Vec<String> {
        let listed = place.json(&["snapshots", "--json"]);
        let listed = listed.as_array().unwrap().iter();
        listed
            .map(|snapshot| snapshot["id"].as_str().unwrap().to_owned())
            .collect()
    };
    let all = ids();
    // No rule, rules that keep nothing, and mixtures are refused.
    for args in [
        &["forget"][..],
        &["forget", "--keep-last", "0"],
        &["forget", "--keep-tag", "none"],
        &["forget", "--unsafe-allow-remove-all"],
        &["forget", &all[0], "--keep-last", "1"],
        &["forget", "ffff"],
    ] {
        place.run(args, 1);
    }
    let shown = place.text(&["forget", "--keep-last", "2", "-n"]);
    assert!(shown.contains("2 snapshots would be forgotten"), "{shown}");
    assert!(shown.contains("last snapshot"), "{shown}");
    assert_eq!(ids(), all);

    let plan = place.json(&["forget", "-l", "1", "--keep-tag", "a", "--json"]);
    let group = &plan["groups"][0];
    assert_eq!(group["keep"].as_array().unwrap().len(), 3);
    assert_eq!(group["keep"][0]["reasons"][0], "has tags a");
    assert_eq!(group["remove"][0]["id"], all[2].as_str());
    let left = [all[0].clone(), all[1].clone(), all[3].clone()];
    assert_eq!(ids(), left);
    // What was forgotten cannot be named any more, and the rest still works.
    place.run(&["restore", &all[2], "-t", "out"], 1);
    place.run(&["check", "-q"], 0);
    let random = all[0].split_once('-').unwrap().1;
    let shown = place.text(&["forget", &random[..8]]);
    assert!(shown.contains("Forgot 1 snapshot."), "{shown}");
    assert_eq!(ids(), left[1..]);
    place.run(
        &["forget", "--tag", "a", "--unsafe-allow-remove-all", "-q"],
        0,
    );
    assert_eq!(ids(), left[2..]);
    place.run(&["restore", "latest", "-t", "out", "-q"], 0);
}

#[test]
fn prune_frees_the_space_of_forgotten_snapshots() {
    let place = Place::new();
    place.run(&["init", "-q"], 0);
    let only = place.path("src/only-once");
    fs::write(&only, noise(40 << 20)).unwrap();
    place.run(&["backup", "src", "-q"], 0);
    fs::remove_file(only).unwrap();
    place.run(&["backup", "src", "-q"], 0);
    let size = || -> u64 {
        let all = files(&place.path("repo"));
        all.values().map(|content| content.len() as u64).sum()
    };
    let before = size();
    let shown = place.text(&["forget", "--keep-last", "1", "--prune"]);
    assert!(shown.contains("Forgot 1 snapshot."), "{shown}");
    assert!(shown.contains("Deleted 0 snapshots and 0 parts"), "{shown}");
    assert!(shown.contains("can go when prune runs after"), "{shown}");
    assert!(size() >= before);
    let shown = place.text(&["prune", "--grace", "0s", "-n"]);
    assert!(shown.contains("Would delete 1 snapshot and "), "{shown}");
    assert!(size() >= before);
    let events = place.text(&["prune", "--grace", "0s", "--max-unused", "0%", "--json"]);
    let report = events
        .lines()
        .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
        .find(|event| event["event"] == "pruned")
        .unwrap();
    assert_eq!(report["data"]["deleted_snapshots"], 1);
    assert!(size() < before - (20 << 20), "{} of {before}", size());
    place.run(&["check", "--read-data", "-q"], 0);
    place.run(&["restore", "latest", "-t", "out", "-q"], 0);
    assert_eq!(files(&place.below("out", "src")), files(&place.path("src")));
    place.run(&["prune", "--max-unused", "100%"], 1);
}

#[test]
fn files_are_listed_found_and_compared() {
    let place = Place::new();
    place.run(&["init", "-q"], 0);
    place.run(&["backup", "src", "--time", "2026-01-05", "-q"], 0);
    fs::write(place.path("src/docs/a.txt"), "alpha and more").unwrap();
    fs::remove_file(place.path("src/docs/deep/b.txt")).unwrap();
    fs::write(place.path("src/docs/bad\x1bname"), "x").unwrap();
    place.run(&["backup", "src", "--time", "2026-01-06", "-q"], 0);

    let src = place.path("src");
    let src = src.to_str().unwrap();
    let docs = format!("{src}/docs");
    let shown = place.text(&["ls", "latest", &docs]);
    let expected = format!("{docs}/a.txt\n{docs}/bad\\u{{1b}}name\n{docs}/deep\n");
    assert_eq!(shown, expected);
    let shown = place.text(&["ls", "latest", src, "-R", "-l"]);
    assert!(shown.contains("/link -> docs/a.txt\n"), "{shown}");
    assert!(shown.contains("12.0 MiB"), "{shown}");
    let all = place.json(&["ls", "20260105T", "-R", "--json"]);
    let names = |list: &serde_json::Value| -> Vec<String> {
        let list = list.as_array().unwrap().iter();
        list.map(|node| node["path"].as_str().unwrap_or("?").to_owned())
            .collect()
    };
    assert!(names(&all).contains(&format!("{docs}/deep/b.txt")));
    let error = place.run(&["ls", "latest", "/not/there"], 1).stderr;
    assert!(String::from_utf8_lossy(&error).contains("no /not/there"));

    // Both versions, each with its snapshots, and one that did not change.
    let found = place.json(&["find", "a.txt", "--json"]);
    assert_eq!(
        names(&found),
        [format!("{docs}/a.txt"), format!("{docs}/a.txt")]
    );
    assert_eq!(found[0]["snapshots"].as_array().unwrap().len(), 1);
    let found = place.json(&["find", "--min-size", "10M", "--json"]);
    assert_eq!(names(&found), [format!("{src}/large")]);
    assert_eq!(found[0]["snapshots"].as_array().unwrap().len(), 2);
    let digest = found[0]["b3"].as_str().unwrap();
    assert_eq!(place.json(&["find", "--hash", digest, "--json"]), found);
    assert!(
        place
            .text(&["find", "LARGE", "-i"])
            .contains("in 2 snapshots")
    );
    place.run(&["find"], 1);
    place.run(&["find", "--hash", "abc"], 1);

    let shown = place.text(&["diff", "20260105T", "latest", src]);
    for line in [
        format!("M {docs}/a.txt (5 B to 14 B)\n"),
        format!("M {src}/hard (5 B to 14 B)\n"),
        format!("- {docs}/deep/b.txt (4 B)\n"),
        "1 added, 1 removed, 2 with other content, 0 of another type\n".into(),
    ] {
        assert!(shown.contains(&line), "{line} in {shown}");
    }
    let stats = place.json(&["stats", "--json"]);
    assert_eq!(stats["total"]["snapshots"], 2);
    assert_eq!(stats["history"].as_array().unwrap().len(), 2);
    let shown = place.text(&["stats", "--by", "snapshot"]);
    assert!(
        shown.contains("2 snapshots would restore to 24.0 MiB"),
        "{shown}"
    );
    let shown = place.text(&["stats", "latest", "--by", "host"]);
    assert!(shown.contains("1 snapshot would restore"), "{shown}");
    let differences = place.json(&["diff", "20260105T", "latest", "--json"]);
    assert_eq!(differences["summary"]["content"], 2);
    let same = place.json(&["diff", "latest", "latest", "--json"]);
    assert_eq!(same["changes"].as_array().unwrap().len(), 0);

    // The reader may stop at any time.
    let mut child = place
        .cli()
        .args(["ls", "latest", "-R"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    drop(child.stdout.take());
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success() && out.stderr.is_empty(), "{out:?}");
}

#[test]
fn dump_streams_a_file_or_an_archive() {
    let place = Place::new();
    place.run(&["init", "-q"], 0);
    place.run(&["backup", "src", "-q"], 0);
    let src = place.path("src");
    let at = |name: &str| src.join(name).to_str().unwrap().to_owned();
    // In one piece, in chunks, and by a second name.
    for name in ["docs/a.txt", "large", "hard"] {
        let out = place.run(&["dump", "latest", &at(name)], 0).stdout;
        assert!(out == fs::read(src.join(name)).unwrap(), "{name}");
    }
    let below = |out: Vec<u8>, name: &str| {
        let target = place.path(name);
        fs::create_dir(&target).unwrap();
        let mut tar = Command::new("tar")
            .args(["-xf", "-", "-C"])
            .arg(&target)
            .stdin(Stdio::piped())
            .spawn()
            .unwrap();
        std::io::Write::write_all(&mut tar.stdin.take().unwrap(), &out).unwrap();
        assert!(tar.wait().unwrap().success());
        target
    };
    let out = place.run(&["dump", "latest", &at("")], 0).stdout;
    let target = below(out, "from-tar");
    assert_eq!(files(&target), files(&src));
    let inode = |name| fs::metadata(target.join(name)).unwrap().ino();
    assert_eq!(inode("hard"), inode("docs/a.txt"));
    let args = ["dump", "latest", &at("docs"), "--archive", "tar.zst"];
    let out = zstd::decode_all(&*place.run(&args, 0).stdout).unwrap();
    assert_eq!(files(&below(out, "from-zst")), files(&src.join("docs")));

    let error = |args: &[&str]| {
        let out = place.run(args, 1);
        assert!(out.stdout.is_empty());
        String::from_utf8(out.stderr).unwrap()
    };
    assert!(error(&["dump", "latest", "/none"]).contains("no /none"));
    assert!(error(&["dump", "latest", &at("link")]).contains("not a file"));
    if cfg!(feature = "zip") {
        for format in ["zip", "7z"] {
            let args = ["dump", "latest", &at("docs"), "--archive", format];
            let archive = place.path(&format!("docs.{format}"));
            fs::write(&archive, place.run(&args, 0).stdout).unwrap();
            let target = place.path(format);
            fs::create_dir(&target).unwrap();
            // bsdtar, which knows both. It is `tar` on the Mac.
            let tar = if cfg!(target_os = "macos") {
                "/usr/bin/tar"
            } else {
                "bsdtar"
            };
            let done = Command::new(tar)
                .arg("-xf")
                .arg(&archive)
                .arg("-C")
                .arg(&target)
                .status()
                .unwrap();
            assert!(done.success());
            assert_eq!(files(&target), files(&src.join("docs")));
        }
    } else {
        let text = error(&["dump", "latest", &at("docs"), "--archive", "zip"]);
        assert!(text.contains("without ZIP"), "{text}");
    }
}

/// Times are whole seconds, and these backups are faster.
#[test]
fn latest_is_the_last_of_quick_backups() {
    let place = Place::new();
    place.run(&["init", "-q"], 0);
    for number in 0..5 {
        let text = number.to_string();
        fs::write(place.path("src/docs/a.txt"), &text).unwrap();
        place.run(&["backup", "src/docs", "-q", "--description", &text], 0);
        let listed = place.json(&["snapshots", "--json"]);
        let last = listed.as_array().unwrap().last().unwrap();
        assert_eq!(last["description"], *text, "{listed}");
    }
}

#[test]
fn the_output_of_a_command_is_backed_up() {
    let place = Place::new();
    place.run(&["init", "-q"], 0);
    let snapshots = || {
        let listed = place.json(&["snapshots", "--json"]);
        listed.as_array().unwrap().clone()
    };
    // Large enough for chunks, which are the same as those of the file.
    let args = ["backup", "src", "-q"];
    place.run(&args, 0);
    let args = [
        "backup",
        "--json",
        "--stdin-filename",
        "db/dump.sql",
        "--stdin-from-command",
        "--",
        "cat",
        "src/large",
    ];
    let out = place.text(&args);
    let last = snapshots().pop().unwrap();
    assert_eq!(last["paths"], serde_json::json!(["/db/dump.sql"]));
    assert_eq!(last["bytes"], 12 << 20);
    let bytes = out.lines().rev().find(|line| line.contains("\"bytes\""));
    let event: serde_json::Value = serde_json::from_str(bytes.unwrap()).unwrap();
    assert_eq!(event["data"]["output"], 0, "{event}");
    let content = place.run(&["dump", "latest", "/db/dump.sql"], 0).stdout;
    assert!(content == fs::read(place.path("src/large")).unwrap());
    place.run(&["restore", "latest", "-t", "out", "--verify", "-q"], 0);
    let made = fs::metadata(place.path("out/db/dump.sql")).unwrap();
    assert_eq!(made.mode() & 0o7777, 0o600);

    // From standard input, with less than a chunk and with nothing.
    for text in ["a few words", ""] {
        let mut child = place
            .cli()
            .args(["backup", "--stdin", "-q"])
            .stdin(Stdio::piped())
            .spawn()
            .unwrap();
        std::io::Write::write_all(&mut child.stdin.take().unwrap(), text.as_bytes()).unwrap();
        assert!(child.wait().unwrap().success());
        assert_eq!(place.text(&["dump", "latest", "/stdin"]), text);
    }
    place.run(&["check", "--read-data", "-q"], 0);

    // A command that fails, also late, makes no snapshot.
    let before = snapshots().len();
    for script in ["exit 7", "cat src/large; exit 7", "kill -9 $$"] {
        let args = ["backup", "--stdin-from-command", "--", "sh", "-c", script];
        let error = String::from_utf8(place.run(&args, 1).stderr).unwrap();
        assert!(error.contains("sh failed ("), "{error}");
    }
    let args = ["backup", "--stdin-from-command", "--", "no-such-program"];
    let error = String::from_utf8(place.run(&args, 1).stderr).unwrap();
    assert!(error.contains("no-such-program"), "{error}");
    for args in [
        &["backup", "--stdin", "src"][..],
        &["backup", "--stdin-from-command"],
        &["backup", "--stdin", "--stdin-filename", "../up"],
    ] {
        place.run(args, 1);
    }
    assert_eq!(snapshots().len(), before);
}

#[test]
fn a_cancelled_backup_ends_its_command() {
    let place = Place::new();
    place.run(&["init", "-q"], 0);
    let script = "echo $$ > pid.new; mv pid.new pid; exec sleep 300";
    let mut child = place
        .cli()
        .args(["backup", "--stdin-from-command", "--", "sh", "-c", script])
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let started = std::time::Instant::now();
    while !place.path("pid").exists() {
        assert!(started.elapsed().as_secs() < 60);
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    let signal = |name: &str, pid: &str| {
        let done = Command::new("kill")
            .args([name, pid])
            .stderr(Stdio::null())
            .status();
        done.unwrap().success()
    };
    assert!(signal("-INT", &child.id().to_string()));
    assert_eq!(child.wait().unwrap().code(), Some(1));
    assert!(started.elapsed().as_secs() < 60);
    let pid = fs::read_to_string(place.path("pid")).unwrap();
    assert!(!signal("-0", pid.trim()), "the command still runs");
    // Nothing is left behind: no snapshot and no lock.
    assert_eq!(place.json(&["snapshots", "--json"]), serde_json::json!([]));
    let unlocked = place.text(&["unlock"]);
    assert!(unlocked.contains("no lock"), "{unlocked}");
}

#[test]
fn storage_is_checked_without_a_password() {
    let place = Place::new();
    place.run(&["init", "-q"], 0);
    place.run(&["backup", "src", "-q"], 0);
    fs::remove_file(place.path("password")).unwrap();
    place.run(&["check"], 1);
    place.run(&["check", "--storage"], 0);
    let part = files(&place.path("repo"))
        .into_keys()
        .find(|path| path.starts_with("parts") && path.to_str().unwrap().contains(".tar"))
        .unwrap();
    let part = place.path("repo").join(part);
    fs::remove_file(&part).unwrap();
    let error = String::from_utf8(place.run(&["check", "--storage"], 1).stderr).unwrap();
    assert!(error.contains("the object is missing"), "{error}");
}

/// SEC-1: neither names nor content nor plain digests are in an encrypted
/// repository. The same search finds all of them in one without encryption.
#[test]
fn an_encrypted_repository_reveals_nothing() {
    let text = "a private sentence that is long enough to look for";
    let find = |encryption: &str| {
        let place = Place::new();
        fs::create_dir(place.path("src/secret-folder")).unwrap();
        fs::write(place.path("src/secret-folder/diary-2026.txt"), text).unwrap();
        symlink("the-hidden-target", place.path("src/pointer")).unwrap();
        // Without compression content would be there as it is.
        let off = ["--compression", "off", "--encryption", encryption];
        place.run(&[&["init", "-q"][..], &off].concat(), 0);
        for round in 0..2 {
            let args = ["backup", "src", "-q", "--tag", "tagged-word"];
            place.run(&args, 0);
            fs::write(place.path("src/more"), noise(3 << 20 | round)).unwrap();
        }
        let large = fs::read(place.path("src/large")).unwrap();
        let digests = [
            blake3::hash(text.as_bytes()),
            blake3::hash(b"alpha"),
            blake3::hash(&large),
        ];
        let mut wanted: Vec<(String, Vec<u8>)> = [
            text,
            "secret-folder",
            "diary-2026",
            "the-hidden-target",
            "tagged-word",
        ]
        .iter()
        .map(|&word| (word.to_owned(), word.into()))
        .collect();
        wanted.push(("content".into(), large[5 << 20..][..64].to_vec()));
        for digest in digests {
            wanted.push((
                format!("hex of {digest}"),
                digest.to_hex().as_bytes().into(),
            ));
        }
        let search = |bytes: &[u8]| {
            let hex: String = bytes.iter().map(|byte| format!("\\x{byte:02x}")).collect();
            regex::bytes::Regex::new(&format!("(?s-u){hex}")).unwrap()
        };
        let wanted: Vec<_> = wanted
            .iter()
            .map(|(what, bytes)| (what, search(bytes)))
            .collect();
        let raw = digests.map(|digest| search(digest.as_bytes()));
        let mut found = BTreeSet::new();
        for (path, content) in files(&place.path("repo")) {
            for (what, search) in &wanted {
                if search.is_match(path.as_os_str().as_encoded_bytes()) || search.is_match(&content)
                {
                    found.insert((*what).clone());
                }
            }
            assert!(!raw.iter().any(|raw| raw.is_match(&content)), "{path:?}");
        }
        (found.len(), wanted.len(), found)
    };
    let (found, wanted, what) = find("off");
    assert_eq!(found, wanted, "{what:?}");
    let (found, _, what) = find("age");
    assert_eq!(found, 0, "{what:?}");
}

#[test]
fn snapshots_are_signed_with_the_key_of_the_host() {
    let place = Place::new();
    place.run(&["init", "-q"], 0);
    let public = place.text(&["key", "signing", "host.key"]);
    assert_eq!(public.lines().count(), 2, "{public}");
    assert_eq!(place.text(&["key", "signing", "host.key"]), public);
    let mode = fs::metadata(place.path("host.key")).unwrap().mode();
    assert_eq!(mode & 0o7777, 0o600);
    fs::write(place.path("trusted"), &public).unwrap();
    let other = place.text(&["key", "signing", "other.key"]);
    fs::write(place.path("others"), other).unwrap();

    place.run(&["backup", "src", "-q", "--sign", "host.key"], 0);
    let mut backup = place.cli();
    backup.env("XXB_SIGNING_KEY", "host.key");
    let done = backup.args(["backup", "src", "-q"]).status().unwrap();
    assert!(done.success());
    place.run(&["check", "--signatures", "trusted", "-q"], 0);
    let error = place.run(&["check", "--signatures", "others", "-q"], 1);
    let error = String::from_utf8(error.stderr).unwrap();
    assert!(error.contains("not trusted"), "{error}");
    // One without a signature.
    place.run(&["backup", "src", "-q"], 0);
    let error = place.run(&["check", "--signatures", "trusted", "-q"], 1);
    let error = String::from_utf8(error.stderr).unwrap();
    assert!(error.contains("not signed"), "{error}");

    fs::set_permissions(place.path("host.key"), fs::Permissions::from_mode(0o644)).unwrap();
    let error = place.run(&["backup", "src", "--sign", "host.key"], 1);
    let error = String::from_utf8(error.stderr).unwrap();
    assert!(error.contains("other users"), "{error}");
}

/// SEC-2: people come and go, and the paper key stays.
#[test]
fn keys_are_added_changed_removed_and_printed() {
    let place = Place::new();
    let kit = place.text(&["init", "--recovery-kit", "kit.html"]);
    assert!(kit.contains("Print it"), "{kit}");
    let page = fs::read_to_string(place.path("kit.html")).unwrap();
    let mode = fs::metadata(place.path("kit.html")).unwrap().mode();
    assert_eq!(mode & 0o7777, 0o600);
    let repo = place.path("repo");
    assert!(page.contains(repo.to_str().unwrap()));
    let key = page.split_once("<pre id=\"key\">").unwrap().1;
    let key = key.split_once('<').unwrap().0;
    fs::write(place.path("paper"), format!("{key}\n")).unwrap();

    let with = |file: &str, args: &[&str], code: i32| {
        fs::remove_file(place.path("password")).ok();
        let out = place.run(&[&["--identity", file], args].concat(), code);
        fs::write(place.path("password"), "correct horse\n").unwrap();
        String::from_utf8(out.stderr).unwrap()
    };
    // Nothing shows yet whether the key is the right one.
    let error = with("paper", &["snapshots"], 1);
    assert!(error.contains("is empty"), "{error}");
    place.run(&["backup", "src", "-q"], 0);
    with("paper", &["check", "--read-data", "-q"], 0);
    with("paper", &["backup", "src", "-q"], 0);

    // The key of a person, and one of somebody else.
    let person = |name: &str| {
        let (secret, public) = xc_core::envelope::generate_identity(true);
        let secret = format!("# {name}\n{}\n", secret.expose_secret());
        fs::write(place.path(name), secret).unwrap();
        public.text
    };
    let anna = person("anna");
    person("other");
    with("anna", &["snapshots"], 1);
    place.run(&["key", "add", "--recipient", &anna], 0);
    with("anna", &["check", "-q"], 0);
    let error = with("other", &["snapshots"], 1);
    assert!(error.contains("no key in the identity file"), "{error}");

    fs::write(place.path("second"), "battery staple\n").unwrap();
    place.run(&["key", "add", "--new-password-file", "second"], 0);
    place.run(&["--password-file", "second", "snapshots"], 0);
    let keys = place.json(&["key", "list", "--json"]);
    let kinds: Vec<_> = keys
        .as_array()
        .unwrap()
        .iter()
        .map(|key| &key["kind"])
        .collect();
    assert_eq!(kinds.len(), 3, "{keys}");
    assert_eq!(
        kinds.iter().filter(|kind| **kind == "a passphrase").count(),
        2
    );

    // Only the key of the old password goes.
    fs::write(place.path("third"), "another one\n").unwrap();
    place.run(&["key", "passwd", "--new-password-file", "third"], 0);
    place.run(&["snapshots"], 1);
    for password in ["second", "third"] {
        place.run(&["--password-file", password, "snapshots"], 0);
    }
    with("anna", &["snapshots"], 0);

    let ids = || -> Vec<String> {
        let keys = place
            .cli()
            .args(["--password-file", "third", "key", "list", "--json"])
            .output();
        let keys: serde_json::Value = serde_json::from_slice(&keys.unwrap().stdout).unwrap();
        let first = keys.as_array().unwrap().iter();
        first
            .map(|key| key["id"].as_str().unwrap().to_owned())
            .collect()
    };
    place.run(&["--password-file", "third", "key", "remove", ""], 1);
    for id in ids().into_iter().skip(1) {
        with("paper", &["key", "remove", &id[..12]], 0);
    }
    let left = files(&repo.join("keys")).into_keys().next().unwrap();
    let error = with(
        "paper",
        &[
            "key",
            "remove",
            left.to_str().unwrap().trim_end_matches(".age"),
        ],
        1,
    );
    assert!(error.contains("only key"), "{error}");
    with("paper", &["key", "export", "kit.html"], 1);
    with("paper", &["key", "export", "again.html"], 0);
    assert!(
        fs::read_to_string(place.path("again.html"))
            .unwrap()
            .contains(key)
    );
}

#[test]
fn a_snapshot_goes_out_for_tar_and_a_tar_comes_in() {
    let place = Place::new();
    place.run(&["init"], 0);
    place.run(&["backup", "src", "--host", "box", "--tag", "kept"], 0);
    let expected = files(&place.path("src"));

    // An archive that needs neither a password nor xxbackup.
    let out = ["export", "latest", "cold", "--standalone"];
    let bare = ["--encryption", "off", "--compression", "off"];
    place.run(&[&out[..], &bare[..]].concat(), 0);
    let listed = place.json(&["--repo", "cold", "snapshots", "--json"]);
    assert_eq!(listed[0]["standalone"], true);
    assert_eq!(listed[0]["host"], "box");
    assert_eq!(listed[0]["tags"], serde_json::json!(["kept"]));
    fs::create_dir(place.path("tar")).unwrap();
    for (name, _) in files(&place.path("cold/parts")) {
        if name.extension().is_some_and(|ext| ext == "tar") {
            let tar = Command::new("tar")
                .arg("-xpf")
                .arg(place.path("cold/parts").join(name))
                .arg("-C")
                .arg(place.path("tar"))
                .status();
            assert!(tar.unwrap().success());
        }
    }
    assert_eq!(files(&place.below("tar", "src")), expected);

    // The other repository has a password of its own.
    fs::write(place.path("other"), "battery staple\n").unwrap();
    let safe = ["export", "latest", "safe"];
    place.run(&safe, 1);
    assert!(!place.path("safe").exists());
    let safe = [&safe[..], &["--dest-password-file", "other"]].concat();
    place.run(&safe, 0);
    place.run(&safe, 0);
    place.run(&["--repo", "safe", "snapshots"], 1);
    let listed = place.json(&[
        "--repo",
        "safe",
        "--password-file",
        "other",
        "snapshots",
        "--json",
    ]);
    assert_eq!(listed.as_array().unwrap().len(), 2);

    // A backup can be like that from the start.
    place.run(&["backup", "src", "--standalone", "--host", "alone"], 0);
    let alone = place.json(&["snapshots", "--host", "alone", "--json"]);
    assert_eq!(alone[0]["standalone"], true);
    place.run(&["check", "--read-data"], 0);

    let dumped = place.run(&["dump", "latest", "/", "--archive", "tar"], 0);
    fs::write(place.path("in.tar"), &dumped.stdout).unwrap();
    let imported = place.run(&["import-tar", "in.tar", "--host", "from-file"], 0);
    let said = String::from_utf8_lossy(&imported.stdout);
    assert!(said.contains(" processed, "), "{said}");
    assert!(!said.contains(" 0 B in"), "{said}");
    let mut pipe = place.cli();
    pipe.args(["import-tar", "-", "--host", "from-pipe"]);
    pipe.stdin(fs::File::open(place.path("in.tar")).unwrap());
    assert!(pipe.status().unwrap().success());
    for host in ["from-file", "from-pipe"] {
        place.run(&["restore", "latest", "--host", host, "--target", host], 0);
        assert_eq!(files(&place.below(host, "src")), expected);
        assert_eq!(
            fs::metadata(place.below(host, "src/hard")).unwrap().ino(),
            fs::metadata(place.below(host, "src/docs/a.txt"))
                .unwrap()
                .ino()
        );
    }
    fs::write(place.path("cut.tar"), &dumped.stdout[..5000]).unwrap();
    place.run(&["import-tar", "cut.tar"], 1);
}

/// `scripts/test-s3.sh` makes one bucket with Object Lock and one without.
#[test]
#[ignore = "needs an S3 server with Object Lock"]
fn a_locked_repository_keeps_what_is_deleted() {
    let place = Place::new();
    let [locked, unlocked] = ["XXB_TEST_LOCKED", "XXB_TEST_UNLOCKED"]
        .map(|name| std::env::var(name).unwrap_or_else(|_| panic!("{name} is not set")));
    let run = |repo: &str, args: &[&str], code: i32| {
        let out = place.cli().env("XXB_REPO", repo).args(args).output();
        let out = out.unwrap();
        assert_eq!(out.status.code(), Some(code), "{args:?}: {out:?}");
        String::from_utf8(out.stdout).unwrap()
    };
    let init = ["init", "--object-lock", "governance", "--retain", "30d"];
    run(&unlocked, &init, 1);
    run(&unlocked, &["snapshots"], 1);
    run(&locked, &init, 0);
    run(&locked, &["backup", "src"], 0);
    fs::write(place.path("src/docs/new"), "new").unwrap();
    run(&locked, &["backup", "src"], 0);
    let prune = ["forget", "-l", "1", "--prune", "--grace", "0s"];
    let shown = run(&locked, &prune, 0);
    assert!(shown.contains("Deleted 0 snapshots and 0 parts"), "{shown}");
    assert!(shown.contains("does not let go yet"), "{shown}");
    // It stays that way, and nothing that is there breaks.
    let shown = run(&locked, &["prune", "--grace", "0s"], 0);
    assert!(shown.contains("does not let go yet"), "{shown}");
    let listed = run(&locked, &["snapshots", "--json"], 0);
    let listed: serde_json::Value = serde_json::from_str(&listed).unwrap();
    assert_eq!(listed.as_array().unwrap().len(), 1);
    run(&locked, &["check", "--read-data"], 0);
    run(&locked, &["restore", "latest", "--target", "out"], 0);
    assert_eq!(files(&place.below("out", "src")), files(&place.path("src")));
}

#[test]
fn commands_run_around_a_backup() {
    let place = Place::new();
    place.run(&["init", "-q"], 0);
    let log = |name: &str| {
        format!(
            "echo \"$XXB_HOOK $XXB_STATUS $XXB_SNAPSHOT_ID $XXB_ERROR\" >> {name}; echo printed"
        )
    };
    let (before, after, error) = (log("log"), log("log"), log("log"));
    let run = |more: &[&str], code: i32| {
        let _ = fs::remove_file(place.path("log"));
        let mut args = vec!["backup", "src", "--json", "--run-after", &after];
        args.extend(["--run-on-error", &error]);
        args.extend(more);
        let out = place.run(&args, code);
        // Standard output is for the events.
        assert!(!String::from_utf8_lossy(&out.stdout).contains("printed"));
        let log = fs::read_to_string(place.path("log")).unwrap_or_default();
        log.lines().map(str::to_owned).collect::<Vec<_>>()
    };

    let lines = run(&["--run-before", &before], 0);
    let id = place.json(&["snapshots", "--json"])[0]["id"].clone();
    assert_eq!(lines.len(), 2, "{lines:?}");
    assert_eq!(lines[0].trim(), "before");
    assert_eq!(
        lines[1].trim(),
        format!("after success {}", id.as_str().unwrap())
    );

    // A dry run has no side effects.
    assert!(run(&["--run-before", &before, "--dry-run"], 0).is_empty());

    // The first command can prevent the backup, and the others learn of it.
    let lines = run(&["--run-before", "exit 3"], 1);
    assert_eq!(lines.len(), 2, "{lines:?}");
    assert!(lines[0].starts_with("after failed"), "{lines:?}");
    assert!(lines[1].starts_with("error failed"), "{lines:?}");
    assert!(
        lines[1].contains("the command before the backup failed"),
        "{lines:?}"
    );
    let started = std::time::Instant::now();
    let slow = ["--run-before", "sleep 300 & wait", "--hook-timeout", "1s"];
    assert!(run(&slow, 1)[1].contains("took longer than 1 s"));
    assert!(started.elapsed().as_secs() < 60);
    assert_eq!(
        place
            .json(&["snapshots", "--json"])
            .as_array()
            .unwrap()
            .len(),
        1
    );

    // The snapshot is there even if a later command fails.
    let out = place.run(&["backup", "src", "--run-after", "exit 4"], 3);
    let shown = String::from_utf8_lossy(&out.stderr).into_owned();
    assert!(
        shown.contains("the command after the backup failed"),
        "{shown}"
    );
    assert_eq!(
        place
            .json(&["snapshots", "--json"])
            .as_array()
            .unwrap()
            .len(),
        2
    );
}

/// Objects of parts, `tar` or `idx`.
fn parts(place: &Place, kind: &str) -> BTreeSet<PathBuf> {
    let repo = place.path("repo");
    files(&repo)
        .into_keys()
        .filter(|path| path.starts_with("parts") && path.to_str().unwrap().contains(kind))
        .map(|path| repo.join(path))
        .collect()
}

/// Two backups. Returns the part that only the second has. It holds two
/// files, an empty one, a link and two directories.
fn two_backups(place: &Place, init: &[&str]) -> PathBuf {
    place.run(&[&["init", "-q"], init].concat(), 0);
    place.run(&["backup", "src", "-q", "--time", "2026-01-05"], 0);
    let before = parts(place, ".tar");
    fs::create_dir_all(place.path("src/later/inner")).unwrap();
    fs::write(place.path("src/later/inner/small"), "a new sentence").unwrap();
    fs::write(place.path("src/later/large"), &noise(24 << 20)[12 << 20..]).unwrap();
    fs::write(place.path("src/later/empty"), "").unwrap();
    symlink("inner/small", place.path("src/later/link")).unwrap();
    place.run(&["backup", "src", "-q", "--time", "2026-01-06"], 0);
    let after = parts(place, ".tar");
    let mut new = after.difference(&before);
    let part = new.next().unwrap().clone();
    assert!(new.next().is_none());
    part
}

fn stdout(out: Output) -> String {
    String::from_utf8(out.stdout).unwrap()
}

/// RET-4: without one part and all indexes only the files of that part are
/// lost, and the repair names them.
#[test]
fn a_repair_saves_what_a_lost_part_did_not_have() {
    for init in [&["--encryption", "off"][..], &[]] {
        let place = Place::new();
        let lost = two_backups(&place, init);
        fs::remove_file(lost).unwrap();
        for index in parts(&place, ".idx") {
            fs::remove_file(index).unwrap();
        }
        place.run(&["check", "-q"], 1);
        // One index has no part any more.
        let shown = stdout(place.run(&["repair", "index"], 3));
        let encrypted = init.is_empty();
        assert_eq!(
            shown.contains("Made the index of 1 part again"),
            !encrypted,
            "{shown}"
        );

        let stored = files(&place.path("repo"));
        let shown = stdout(place.run(&["repair", "snapshots", "-n"], 3));
        assert!(shown.contains("Would replace 1 snapshot\n"), "{shown}");
        let same = |now: BTreeMap<PathBuf, Vec<u8>>| {
            let objects = |all: &BTreeMap<PathBuf, Vec<u8>>| -> BTreeSet<PathBuf> {
                let kept = |path: &&PathBuf| !path.starts_with("locks");
                all.keys().filter(kept).cloned().collect()
            };
            objects(&now) == objects(&stored)
        };
        assert!(
            same(files(&place.path("repo"))),
            "a dry run wrote something"
        );

        let shown = stdout(place.run(&["repair", "snapshots"], 3));
        let gone: Vec<_> = shown
            .lines()
            .filter(|line| line.starts_with("lost "))
            .collect();
        assert_eq!(gone.len(), 2, "{shown}");
        assert!(gone[0].ends_with("src/later/inner/small"), "{shown}");
        assert!(gone[1].ends_with("src/later/large"), "{shown}");
        assert!(shown.contains("Lost 2 files, 12.0 MiB"), "{shown}");
        // What was there stays as it was.
        let now = files(&place.path("repo"));
        for (path, content) in stored.iter().filter(|(path, _)| !path.starts_with("locks")) {
            assert_eq!(now.get(path), Some(content), "{path:?}");
        }
        // A second time there is nothing to do.
        let again = stdout(place.run(&["repair", "snapshots"], 0));
        assert!(!again.contains("Replaced"), "{again}");

        // `latest` is the new one, and it has everything else.
        place.run(&["restore", "latest", "-t", "out", "-q"], 0);
        let mut expected = files(&place.path("src"));
        expected.remove(Path::new("later/inner/small")).unwrap();
        expected.remove(Path::new("later/large")).unwrap();
        let out = place.below("out", "src");
        assert_eq!(files(&out), expected);
        assert!(out.join("later/inner").is_dir());
        assert_eq!(
            fs::read_link(out.join("later/link")).unwrap(),
            Path::new("inner/small")
        );

        // Once the damaged one is forgotten, everything works again.
        place.run(&["backup", "src", "-q"], 1);
        let shown = stdout(place.run(&["repair", "snapshots", "--forget"], 0));
        assert!(shown.contains("Forgot 1 damaged snapshot"), "{shown}");
        place.run(&["backup", "src", "-q"], 0);
        place.run(&["restore", "latest", "-t", "all", "-q"], 0);
        assert_eq!(files(&place.below("all", "src")), files(&place.path("src")));
        place.run(&["prune", "--grace", "0s", "-q"], 0);
        place.run(&["prune", "--grace", "0s", "-q"], 0);
        place.run(&["check", "--read-data", "-q"], 0);
    }
}

/// Change one byte in the middle of a file that is read-only.
fn flip(path: &Path) {
    let mut bytes = fs::read(path).unwrap();
    let middle = bytes.len() / 2;
    bytes[middle] ^= 1;
    fs::remove_file(path).unwrap();
    fs::write(path, bytes).unwrap();
}

#[test]
fn a_repair_keeps_the_good_files_of_a_damaged_part() {
    for init in [&["--encryption", "off"][..], &[]] {
        let place = Place::new();
        let part = two_backups(&place, init);
        // In the middle of the large file.
        flip(&part);
        // Only reading shows it.
        let shown = stdout(place.run(&["repair", "snapshots"], 0));
        assert_eq!(shown, "There is nothing to repair\n");
        let args = ["repair", "snapshots", "--read-data", "--forget"];
        let shown = stdout(place.run(&args, 3));
        let gone: Vec<_> = shown
            .lines()
            .filter(|line| line.starts_with("lost "))
            .collect();
        assert_eq!(gone.len(), 1, "{shown}");
        assert!(gone[0].ends_with("src/later/large"), "{shown}");
        place.run(&["restore", "latest", "-t", "out", "-q"], 0);
        let mut expected = files(&place.path("src"));
        expected.remove(Path::new("later/large")).unwrap();
        assert_eq!(files(&place.below("out", "src")), expected);
        place.run(&["prune", "--grace", "0s", "-q"], 0);
        place.run(&["prune", "--grace", "0s", "-q"], 0);
        place.run(&["check", "--read-data", "-q"], 0);
    }
}

#[test]
fn a_repair_finds_the_same_content_elsewhere() {
    let place = Place::new();
    let lost = two_backups(&place, &["--encryption", "off"]);
    // A standalone snapshot has parts of its own with everything.
    let args = [
        "backup",
        "src",
        "-q",
        "--standalone",
        "--time",
        "2026-01-04",
    ];
    place.run(&args, 0);
    let own = parts(&place, ".tar");
    fs::remove_file(&lost).unwrap();
    let shown = stdout(place.run(&["repair", "snapshots", "--forget"], 3));
    // The small file is in it as it is. The large one is not in chunks there.
    assert!(shown.contains("Lost 1 file, "), "{shown}");
    assert!(shown.contains("src/later/large"), "{shown}");
    assert!(own.len() >= 3);
    place.run(&["prune", "--grace", "0s", "-q"], 0);
    place.run(&["prune", "--grace", "0s", "-q"], 0);
    place.run(&["check", "--read-data", "-q"], 0);
}

#[test]
fn a_repair_makes_new_lists_and_signs_only_what_was_signed() {
    let place = Place::new();
    place.run(&["init", "-q", "--encryption", "off"], 0);
    let key = stdout(place.run(&["key", "signing", "key"], 0));
    fs::write(place.path("trusted"), key).unwrap();
    place.run(&["key", "signing", "other"], 0);
    place.run(&["backup", "src", "-q", "--sign", "key"], 0);
    let repo = place.path("repo");
    let kit = files(&repo)
        .into_keys()
        .find(|path| path.ends_with("restore-kit.tar"))
        .unwrap();
    fs::remove_file(repo.join(kit)).unwrap();
    place.run(&["check", "-q"], 1);
    let refused = |args: &[&str], why: &str| {
        let error = String::from_utf8(place.run(args, 3).stderr).unwrap();
        assert!(error.contains(why), "{error}");
    };
    refused(&["repair", "snapshots"], "it is signed");
    refused(
        &["repair", "snapshots", "--sign", "other"],
        "cannot be signed again",
    );
    let args = ["repair", "snapshots", "--sign", "key", "--forget"];
    let shown = stdout(place.run(&args, 0));
    assert!(shown.contains("No file is lost"), "{shown}");
    place.run(&["prune", "--grace", "0s", "-q"], 0);
    place.run(&["prune", "--grace", "0s", "-q"], 0);
    place.run(
        &["check", "--read-data", "--signatures", "trusted", "-q"],
        0,
    );
    place.run(&["restore", "latest", "-t", "out", "-q"], 0);
    assert_eq!(files(&place.below("out", "src")), files(&place.path("src")));
}

#[test]
fn a_damaged_index_does_not_stop_a_restore() {
    let place = Place::new();
    two_backups(&place, &["--encryption", "off"]);
    let index = parts(&place, ".idx").pop_first().unwrap();
    flip(&index);
    place.run(&["restore", "latest", "-t", "out", "-q"], 0);
    assert_eq!(files(&place.below("out", "src")), files(&place.path("src")));
    let error = String::from_utf8(place.run(&["repair", "index"], 3).stderr).unwrap();
    assert!(error.contains("Delete this object"), "{error}");
    fs::remove_file(&index).unwrap();
    place.run(&["repair", "index"], 0);
    assert!(index.exists());
    place.run(&["check", "--read-data", "-q"], 0);
}

/// RET-5: the copy has other keys and other names for everything, and the
/// same files.
#[test]
fn snapshots_are_copied_into_another_repository() {
    let place = Place::new();
    two_backups(&place, &["--encryption", "off"]);
    fs::write(place.path("second"), "another password\n").unwrap();
    let args = ["copy", "there", "--dest-password-file", "second", "-q"];
    // Only one, and then the rest.
    place.run(&[&args[..], &["latest"]].concat(), 0);
    let error = String::from_utf8(place.run(&args[..4], 0).stderr).unwrap();
    assert!(error.contains("1 snapshots were there already"), "{error}");
    let there = |args: &[&str], code| {
        let other = ["--repo", "there", "--password-file", "second"];
        place.run(&[args, &other].concat(), code)
    };
    let listed: serde_json::Value =
        serde_json::from_slice(&there(&["snapshots", "--json"], 0).stdout).unwrap();
    let listed = listed.as_array().unwrap();
    let origin = place.json(&["snapshots", "--json"]);
    let times = |all: &[serde_json::Value]| -> Vec<String> {
        let time = |snapshot: &serde_json::Value| snapshot["time"].to_string();
        all.iter().map(time).collect()
    };
    assert_eq!(times(listed), times(origin.as_array().unwrap()));

    there(&["check", "--read-data", "-q"], 0);
    // Both have the first large file, and it is there once.
    let size = |name: &str| -> usize { files(&place.path(name)).values().map(Vec::len).sum() };
    assert!(size("there") < 25 << 20, "{}", size("there"));
    there(&["restore", "latest", "-t", "out", "-q"], 0);
    assert_eq!(files(&place.below("out", "src")), files(&place.path("src")));
    let links = |path: &str| place.below("out", path).metadata().unwrap().nlink();
    assert_eq!(links("src/hard"), 2);

    // Again there is nothing to do.
    let before = parts_in(&place.path("there"));
    place.run(&args, 0);
    assert_eq!(parts_in(&place.path("there")), before);
    // A backup into the other one goes on from there.
    there(&["backup", "src", "-q"], 0);
    assert!(size("there") < 25 << 20, "{}", size("there"));
    let error = place.run(&["replicate", "there"], 1).stderr;
    assert!(
        String::from_utf8(error)
            .unwrap()
            .contains("another repository")
    );
}

fn parts_in(repo: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut all = files(repo);
    all.retain(|path, _| path.starts_with("parts") || path.starts_with("snapshots"));
    all
}

#[test]
fn a_repository_is_replicated_without_its_password() {
    let place = Place::new();
    let part = two_backups(&place, &[]);
    fs::rename(place.path("password"), place.path("hidden")).unwrap();
    let shown = stdout(place.run(&["replicate", "second", "-n"], 0));
    assert!(shown.starts_with("Would copy 2 snapshots, "), "{shown}");
    assert!(!place.path("second").exists());

    // A damaged part keeps its snapshot out, and the other one goes.
    let good = fs::read(&part).unwrap();
    flip(&part);
    let out = place.run(&["replicate", "second"], 3);
    let error = String::from_utf8(out.stderr).unwrap();
    assert!(
        error.contains("does not have the digest in its name"),
        "{error}"
    );
    let shown = String::from_utf8(out.stdout).unwrap();
    assert!(shown.starts_with("Copied 1 snapshot, "), "{shown}");
    let name = part.strip_prefix(place.path("repo")).unwrap();
    assert!(!place.path("second").join(name).exists());

    // What is there already does not go again.
    fs::remove_file(&part).unwrap();
    fs::write(&part, good).unwrap();
    let shown = stdout(place.run(&["replicate", "second"], 0));
    assert!(shown.starts_with("Copied 1 snapshot, 12."), "{shown}");
    let shown = stdout(place.run(&["replicate", "second"], 0));
    assert_eq!(shown, "Copied 0 snapshots, 0 B in 0 objects\n");
    assert_eq!(
        parts_in(&place.path("second")),
        parts_in(&place.path("repo"))
    );

    fs::rename(place.path("hidden"), place.path("password")).unwrap();
    let second = ["--repo", "second"];
    place.run(&[&["check", "--read-data", "-q"][..], &second].concat(), 0);
    place.run(
        &[&["restore", "latest", "-t", "out", "-q"][..], &second].concat(),
        0,
    );
    assert_eq!(files(&place.below("out", "src")), files(&place.path("src")));

    // A new password goes along, and the old one stays until it is removed.
    fs::write(place.path("new"), "a new password\n").unwrap();
    place.run(&["key", "passwd", "--new-password-file", "new", "-q"], 0);
    let error = String::from_utf8(place.run(&["replicate", "second"], 0).stderr).unwrap();
    assert!(error.contains("the copy has 1 keys"), "{error}");
    let with_new = [&second[..], &["--password-file", "new"]].concat();
    place.run(&[&["check", "-q"][..], &with_new].concat(), 0);

    // Nothing is written over what is something else.
    fs::create_dir(place.path("photos")).unwrap();
    fs::write(place.path("photos/one"), "1").unwrap();
    place.run(&["replicate", "photos"], 1);
    assert_eq!(files(&place.path("photos")).len(), 1);
}

#[test]
fn a_replica_follows_until_it_is_stopped() {
    let place = Place::new();
    two_backups(&place, &["--encryption", "off"]);
    let mut following = place
        .cli()
        .args(["replicate", "second", "--every", "1s", "-q"])
        .spawn()
        .unwrap();
    let commits = || {
        // Temporary files come and go beside them.
        let Ok(all) = fs::read_dir(place.path("second/snapshots")) else {
            return 0;
        };
        all.filter(|entry| {
            entry
                .as_ref()
                .unwrap()
                .path()
                .join("snapshot.json")
                .exists()
        })
        .count()
    };
    let wait = |count| {
        let start = std::time::Instant::now();
        while commits() < count {
            assert!(start.elapsed().as_secs() < 60, "nothing came");
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
    };
    wait(2);
    assert!(following.try_wait().unwrap().is_none());
    place.run(&["backup", "src", "-q"], 0);
    wait(3);
    Command::new("kill")
        .args(["-INT", &following.id().to_string()])
        .status()
        .unwrap();
    assert!(!following.wait().unwrap().success());
    // It leaves no lock.
    place.run(&["prune", "-q", "--retry-lock", "0s"], 0);
    place.run(&["check", "--read-data", "-q", "--repo", "second"], 0);
}

/// RET-7: what was saved by accident is gone from every part, and its other
/// names and copies are not.
#[test]
fn a_rewrite_takes_files_out_of_all_snapshots() {
    let place = Place::new();
    let secret = place.path("src/docs/secret");
    fs::create_dir_all(&secret).unwrap();
    fs::write(secret.join("password"), "correct horse battery staple").unwrap();
    fs::write(secret.join("large"), &noise(20 << 20)[7 << 20..]).unwrap();
    // The first of three names goes, and of two names one.
    fs::write(secret.join("shared"), "three names").unwrap();
    fs::hard_link(secret.join("shared"), place.path("src/z1")).unwrap();
    fs::hard_link(secret.join("shared"), place.path("src/z2")).unwrap();
    fs::write(place.path("src/pair"), "two names").unwrap();
    fs::hard_link(place.path("src/pair"), secret.join("pair")).unwrap();
    two_backups(&place, &["--encryption", "off"]);
    let digests: Vec<String> = ["password", "large"]
        .iter()
        .map(|name| blake3::hash(&fs::read(secret.join(name)).unwrap()).to_string())
        .collect();
    let ids = |place: &Place| -> Vec<String> {
        let listed = place.json(&["snapshots", "--json"]);
        let listed = listed.as_array().unwrap().iter();
        listed
            .map(|snapshot| snapshot["id"].as_str().unwrap().to_owned())
            .collect()
    };
    let old = ids(&place);

    place.run(&["rewrite"], 1);
    let shown = stdout(place.run(&["rewrite", "-e", "nothing-like-this"], 0));
    assert_eq!(shown, "No snapshot has such files\n");
    place.run(&["rewrite", "latest", "-e", "/**"], 3);
    let shown = stdout(place.run(&["rewrite", "-e", "docs/secret", "-n"], 0));
    assert!(
        shown.contains("Would replace 2 snapshots, without 8 files"),
        "{shown}"
    );
    assert_eq!(ids(&place), old);

    place.run(&["rewrite", "-e", "docs/secret", "--forget"], 0);
    let new = ids(&place);
    assert_eq!(new.len(), 2);
    assert!(new.iter().all(|id| !old.contains(id)));
    place.run(&["prune", "--max-unused", "0%", "--grace", "0s", "-q"], 0);
    place.run(&["check", "--read-data", "-q"], 0);
    for file in files(&place.path("repo")).into_values() {
        let there = |what: &[u8]| file.windows(what.len()).any(|bytes| bytes == what);
        assert!(!there(b"correct horse"));
        // The parts are compressed, and their indexes are not.
        assert!(!digests.iter().any(|digest| there(digest.as_bytes())));
    }
    let mut left = 0;
    for part in parts(&place, ".tar") {
        let data = fs::read(part).unwrap();
        let data = zstd::decode_all(&data[..]).unwrap_or(data);
        let there = |what: &[u8]| data.windows(what.len()).any(|bytes| bytes == what);
        assert!(!there(b"correct horse") && !there(b"secret/password"));
        left += usize::from(there(b"three names"));
    }
    assert_eq!(left, 1);

    place.run(&["restore", "latest", "-t", "out", "-q"], 0);
    fs::remove_dir_all(&secret).unwrap();
    let out = place.below("out", "src");
    assert_eq!(files(&out), files(&place.path("src")));
    let links = |path: &str| out.join(path).metadata().unwrap().nlink();
    assert_eq!([links("z1"), links("z2"), links("pair")], [2, 2, 1]);
}

#[test]
fn a_rewrite_signs_only_what_was_signed() {
    let place = Place::new();
    place.run(&["init", "-q"], 0);
    let key = stdout(place.run(&["key", "signing", "key"], 0));
    fs::write(place.path("trusted"), key).unwrap();
    place.run(&["backup", "src", "-q", "--sign", "key"], 0);
    let args = ["rewrite", "latest", "-e", "large", "--forget"];
    let error = String::from_utf8(place.run(&args, 3).stderr).unwrap();
    assert!(error.contains("it is signed"), "{error}");
    place.run(&[&args[..], &["--sign", "key"]].concat(), 0);
    place.run(&["check", "--signatures", "trusted", "-q"], 0);
    place.run(&["restore", "latest", "-t", "out", "-q"], 0);
    assert!(!place.below("out", "src/large").exists());
}

/// What stock `age` would do with a key: the objects that it opens.
fn opened_by(repo: &Path, line: &str) -> Vec<String> {
    let identity = xb_format::RepositoryIdentity::from_key(&line.to_owned().into()).unwrap();
    files(repo)
        .into_iter()
        .filter(|(path, _)| path.extension().is_some_and(|it| it == "age"))
        .filter(|(_, bytes)| identity.opens(Box::new(std::io::Cursor::new(bytes.clone()))))
        .map(|(path, _)| path.to_str().unwrap().to_owned())
        .collect()
}

fn kit_key(place: &Place, name: &str) -> String {
    place.run(&["key", "export", name, "-q"], 0);
    let page = fs::read_to_string(place.path(name)).unwrap();
    let key = page.split_once("<pre id=\"key\">").unwrap().1;
    key.split_once('<').unwrap().0.to_owned()
}

/// SEC-7: old backups stay, and the old key does not open anything new.
#[test]
fn a_new_key_takes_over() {
    let place = Place::new();
    let repo = place.path("repo");
    place.run(&["init", "-q"], 0);
    fs::write(place.path("src/huge"), noise(20 << 20)).unwrap();
    place.run(&["backup", "src", "-q"], 0);
    place.run(&["backup", "src/docs", "src/hard", "--standalone", "-q"], 0);
    let sign = stdout(place.run(&["key", "signing", "sign"], 0));
    fs::write(place.path("trusted"), sign).unwrap();
    place.run(&["backup", "src/docs", "-q", "--sign", "sign"], 0);
    let old = kit_key(&place, "old.html");
    let before = opened_by(&repo, &old);
    assert!(before.len() > 10);

    // Others would lose their way in.
    fs::write(place.path("second"), "battery staple\n").unwrap();
    place.run(&["key", "add", "--new-password-file", "second"], 0);
    let rotate = ["key", "rotate", "--new-password-file", "third"];
    fs::write(place.path("third"), "another one\n").unwrap();
    let error = place.run(&rotate, 1);
    let error = String::from_utf8(error.stderr).unwrap();
    assert!(error.contains("has 2 keys"), "{error}");
    assert_eq!(files(&repo.join("keys")).len(), 2);

    place.run(&[&rotate[..], &["--remove-others"]].concat(), 0);
    place.run(&["snapshots"], 1);
    place.run(&["--password-file", "second", "snapshots"], 1);
    fs::write(place.path("password"), "another one\n").unwrap();
    place.run(&["check", "--read-data", "-q"], 0);
    let new = kit_key(&place, "new.html");
    let page = fs::read_to_string(place.path("new.html")).unwrap();
    assert!(new != old && page.contains(&old));

    // A changed file is new, and the others stay where they are.
    fs::write(place.path("src/docs/a.txt"), "changed").unwrap();
    place.run(&["backup", "src", "-q"], 0);
    assert_eq!(opened_by(&repo, &old), before);
    place.run(&["check", "--read-data", "-q"], 0);
    let whole = files(&place.path("src"));
    let restored = |target: &str| {
        place.run(&["restore", "latest", "-t", target, "-q"], 0);
        files(&place.below(target, "src"))
    };
    assert_eq!(restored("mixed"), whole);

    // An old kit is not enough any more, and a new one is.
    fs::write(place.path("old"), format!("{old}\n")).unwrap();
    fs::write(place.path("new"), format!("{new}\n")).unwrap();
    let error = place.run(&["--identity", "old", "snapshots"], 1);
    let error = String::from_utf8(error.stderr).unwrap();
    assert!(error.contains("this key was replaced"), "{error}");
    place.run(&["--identity", "new", "check", "--read-data", "-q"], 0);

    // Prune can pack old and new parts together.
    place.run(
        &["forget", "--keep-last", "1", "--group-by", "host", "-q"],
        0,
    );
    place.run(&["prune", "--max-unused", "0%", "-q"], 0);
    place.run(&["check", "--read-data", "-q"], 0);
    assert_eq!(restored("packed"), whole);

    let keys = place.json(&["key", "list", "--json"]);
    let earlier = keys.as_array().unwrap().iter();
    let earlier: Vec<_> = earlier.filter(|key| key["internal"] == true).collect();
    assert_eq!(earlier.len(), 2, "{keys}");
    let id = earlier[0]["id"].as_str().unwrap();
    let error = place.run(&["key", "remove", id], 1);
    assert!(String::from_utf8_lossy(&error.stderr).contains("older snapshots"));
}

#[test]
fn what_is_stored_already_moves_to_the_new_key() {
    let place = Place::new();
    let repo = place.path("repo");
    place.run(&["init", "-q"], 0);
    fs::write(place.path("src/huge"), noise(20 << 20)).unwrap();
    place.run(&["backup", "src", "-q"], 0);
    fs::write(place.path("src/docs/a.txt"), "changed").unwrap();
    place.run(&["backup", "src", "-q"], 0);
    place.run(&["backup", "src", "--standalone", "-q"], 0);
    let sign = stdout(place.run(&["key", "signing", "sign"], 0));
    fs::write(place.path("trusted"), sign).unwrap();
    place.run(&["backup", "src/docs", "-q", "--sign", "sign"], 0);
    let old = kit_key(&place, "old.html");
    let ids = || -> Vec<String> {
        let listed = place.json(&["snapshots", "--json"]);
        let listed = listed.as_array().unwrap().iter();
        listed
            .map(|it| it["id"].as_str().unwrap().to_owned())
            .collect()
    };
    let before = ids();
    let content = |target: &str| -> Vec<_> {
        ids()
            .iter()
            .enumerate()
            .map(|(number, id)| {
                let target = format!("{target}{number}");
                place.run(&["restore", id, "-t", &target, "-q"], 0);
                files(&place.path(&target))
            })
            .collect()
    };
    let contents = content("before");

    // The signed one needs its key.
    place.run(&["key", "rotate", "-q"], 0);
    let shown = place.text(&["key", "rewrite", "-n", "--sign", "sign"]);
    assert!(shown.contains("Would encrypt again 4 snapshots"), "{shown}");
    place.run(&["key", "rewrite", "-q"], 3);
    let shown = place.text(&["key", "rewrite", "--sign", "sign"]);
    assert!(shown.contains("Encrypted again 1 snapshot:"), "{shown}");
    let shown = place.text(&["key", "rewrite"]);
    assert!(shown.contains("encrypts all snapshots"), "{shown}");

    let after = ids();
    assert_eq!(after.len(), 4);
    assert!(after.iter().all(|id| !before.contains(id)));
    place.run(&["check", "--read-data", "-q"], 0);
    assert_eq!(content("after"), contents);
    let standalone = place.json(&["snapshots", "--json", &after[2]]);
    assert_eq!(standalone[0]["standalone"], true, "{standalone}");

    // The replaced snapshots are still there, but an old kit does not pass for a new one.
    fs::write(place.path("old"), format!("{old}\n")).unwrap();
    let error = place.run(&["--identity", "old", "snapshots"], 1);
    let error = String::from_utf8(error.stderr).unwrap();
    assert!(error.contains("this key was replaced"), "{error}");

    // Nothing is stored twice, and nothing is left for the old key.
    place.run(&["prune", "--grace", "0s", "-q"], 0);
    place.run(&["prune", "--grace", "0s", "-q"], 0);
    let left = opened_by(&repo, &old);
    assert!(left.is_empty(), "{left:?}");
    place.run(&["check", "--read-data", "-q"], 0);
    let out = place.text(&["backup", "src", "-n", "--json"]);
    let estimate = out
        .lines()
        .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
        .find(|event| event["event"] == "estimated")
        .unwrap();
    assert_eq!(estimate["data"]["new_bytes"], 0, "{estimate}");
    place.run(&["forget", &after[0], &after[1], &after[2], "-q"], 0);
    place.run(&["prune", "--grace", "0s", "-q"], 0);
    place.run(&["check", "--signatures", "trusted", "-q"], 0);
}

/// What was done before a power cut is not done again, and no way in is lost.
#[test]
fn a_new_key_survives_interruptions() {
    let place = Place::new();
    let repo = place.path("repo");
    place.run(&["init", "-q"], 0);
    place.run(&["backup", "src", "-q"], 0);
    fs::write(place.path("src/docs/a.txt"), "changed").unwrap();
    place.run(&["backup", "src", "-q"], 0);
    let copy = |from: &Path, to: &Path| {
        for (path, bytes) in files(from) {
            if !from.join(&path).is_file() {
                continue;
            }
            let to = to.join(path);
            fs::create_dir_all(to.parent().unwrap()).unwrap();
            fs::write(to, bytes).unwrap();
        }
    };
    let old_keys = place.path("old keys");
    copy(&repo.join("keys"), &old_keys);

    // The old way in is still there, for a client that comes by.
    place.run(&["key", "rotate", "-q"], 0);
    copy(&old_keys, &repo.join("keys"));
    place.run(&["backup", "src", "-q"], 0);
    place.run(&["check", "--read-data", "-q"], 0);
    let listed = place.json(&["snapshots", "--json"]);
    assert_eq!(listed.as_array().unwrap().len(), 3);

    let before = place.path("before");
    copy(&repo, &before);
    place.run(&["key", "rewrite", "-q"], 0);
    // As if only the first snapshot had been done.
    let new: BTreeSet<_> = fs::read_dir(repo.join("snapshots"))
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .filter(|name| !before.join("snapshots").join(name).exists())
        .collect();
    assert_eq!(new.len(), 3);
    for name in new.iter().skip(1) {
        fs::remove_dir_all(repo.join("snapshots").join(name)).unwrap();
    }
    for (path, _) in files(&repo) {
        if path.starts_with("pending-deletes") && repo.join(&path).is_file() {
            fs::remove_file(repo.join(path)).unwrap();
        }
    }
    let parts = || {
        files(&repo.join("parts"))
            .keys()
            .filter(|it| it.extension().is_some())
            .count()
    };
    let count = parts();
    fs::remove_dir_all(place.path("cache")).unwrap();
    let shown = place.text(&["key", "rewrite"]);
    assert!(shown.contains("Encrypted again 2 snapshots:"), "{shown}");
    assert!(parts() <= count + 2, "{} parts, {count} before", parts());
    let listed = place.json(&["snapshots", "--json"]);
    assert_eq!(listed.as_array().unwrap().len(), 3, "{listed}");
    place.run(&["check", "--read-data", "-q"], 0);
    place.run(&["restore", "latest", "-t", "out", "-q"], 0);
    assert_eq!(files(&place.below("out", "src")), files(&place.path("src")));
}

/// An age key leads to the repository, and is not mistaken for its key.
#[test]
fn a_new_key_for_people() {
    let place = Place::new();
    place.run(&["init", "-q"], 0);
    let (secret, public) = xc_core::envelope::generate_identity(true);
    fs::write(place.path("anna"), secret.expose_secret()).unwrap();
    place.run(&["key", "rotate", "--recipient", &public.text, "-q"], 0);
    place.run(&["snapshots"], 1);
    let part = |args: &[&str]| place.run(&[&["--identity", "anna"], args].concat(), 0);
    part(&["backup", "src", "-q"]);
    let opened = opened_by(&place.path("repo"), secret.expose_secret().trim());
    assert_eq!(opened.len(), 1, "{opened:?}");
    assert!(opened[0].starts_with("keys/"));
    part(&[
        "key",
        "rotate",
        "--rewrite",
        "--recipient",
        &public.text,
        "-q",
    ]);
    part(&["check", "--read-data", "-q"]);
    let keys = stdout(part(&["key", "list", "--json"]));
    let keys: serde_json::Value = serde_json::from_str(&keys).unwrap();
    // Two generations before this one, two for themselves, and hers.
    assert_eq!(keys.as_array().unwrap().len(), 5, "{keys}");
}

#[test]
fn a_drill_restores_compares_and_cleans_up() {
    for init in [&["--encryption", "off"][..], &[]] {
        let place = Place::new();
        let part = two_backups(&place, init);
        fs::create_dir(place.path("scratch")).unwrap();
        let empty = || {
            fs::read_dir(place.path("scratch"))
                .unwrap()
                .next()
                .is_none()
        };
        let full = ["drill", "--full", "--scratch", "scratch"];
        let shown = place.text(&full);
        assert!(shown.starts_with("Restored the whole snapshot "), "{shown}");
        assert!(empty());

        // The command sees what a restore would bring, and decides.
        let source = place.path("src");
        let command = format!(
            "test . -ef \"$XXB_DRILL_DIR\" && cmp '.{0}/docs/a.txt' '{0}/docs/a.txt' && \
             echo \"$XXB_SNAPSHOT_ID\" > '{0}/../seen'",
            source.display()
        );
        place.run(&[&full[..], &["--command", &command]].concat(), 0);
        let seen = fs::read_to_string(place.path("seen")).unwrap();
        let listed = place.json(&["snapshots", "--json", "latest"]);
        assert_eq!(listed[0]["id"], seen.trim());
        let out = place.run(&[&full[..], &["--command", "exit 7"]].concat(), 1);
        assert!(
            String::from_utf8_lossy(&out.stderr).contains("command of the drill failed"),
            "{out:?}"
        );
        place.run(
            &[&full[..], &["--command", "sleep 60", "--timeout", "1s"]].concat(),
            1,
        );
        assert!(empty());

        // A sample stays in its limits.
        let out = place.text(&["drill", "--size", "1k", "--files", "2", "--json"]);
        let drilled = out
            .lines()
            .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
            .find(|event| event["event"] == "drilled")
            .unwrap();
        let report = &drilled["data"];
        assert_eq!(report["files"], 2, "{report}");
        assert!(report["bytes"].as_u64().unwrap() < 1024, "{report}");
        assert!(report["total_files"].as_u64().unwrap() > 2, "{report}");

        // In the middle of the large file.
        flip(&part);
        let out = place.run(&full, 1);
        assert!(
            String::from_utf8_lossy(&out.stderr).contains("did not come back"),
            "{out:?}"
        );
        assert!(empty());
        fs::remove_file(&part).unwrap();
        place.run(&full, 1);
        assert!(empty());
    }
}

#[test]
fn a_database_that_is_written_to_comes_back_whole() {
    let place = Place::new();
    place.run(&["init", "-q"], 0);
    let file = place.path("app.db");
    let db = rusqlite::Connection::open(&file).unwrap();
    db.execute_batch(
        "PRAGMA journal_mode = WAL; PRAGMA wal_autocheckpoint = 0;
         CREATE TABLE t(a INTEGER PRIMARY KEY, b BLOB);
         WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 3000)
         INSERT INTO t SELECT i, randomblob(1000) FROM n;",
    )
    .unwrap();
    // These two rows belong together, and the last ones are only in the log.
    db.execute_batch("CREATE TABLE pair(a, b); INSERT INTO pair VALUES (0, 0);")
        .unwrap();
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let writer = std::thread::spawn({
        let stop = stop.clone();
        move || {
            let mut i = 0;
            while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                i += 1;
                db.execute_batch(&format!(
                    "BEGIN; UPDATE pair SET a = {i}; UPDATE t SET b = randomblob(1000) \
                     WHERE a = {i} % 3000; UPDATE pair SET b = {i}; COMMIT;"
                ))
                .unwrap();
            }
            i
        }
    });
    let app = format!("sqlite,file={}", file.display());
    place.run(&["backup", "src", "--app", &app, "-q"], 0);
    stop.store(true, std::sync::atomic::Ordering::Relaxed);
    assert!(writer.join().unwrap() > 0);

    let listed = place.json(&["snapshots", "--json"]);
    let paths = listed[0]["paths"].as_array().unwrap();
    assert_eq!(paths.len(), 2, "{paths:?}");
    assert!(paths.contains(&"/xxbackup-apps/sqlite".into()));
    place.run(&["restore", "latest", "-t", "out", "--verify", "-q"], 0);
    let copy = place
        .path("out/xxbackup-apps/sqlite")
        .join(file.strip_prefix("/").unwrap());
    assert_eq!(fs::metadata(&copy).unwrap().mode() & 0o7777, 0o600);
    let copy = rusqlite::Connection::open(copy).unwrap();
    let ask = |sql: &str| -> String {
        copy.query_row(sql, [], |row| row.get::<_, rusqlite::types::Value>(0))
            .map(|value| format!("{value:?}"))
            .unwrap()
    };
    assert_eq!(ask("PRAGMA integrity_check"), "Text(\"ok\")");
    assert_eq!(ask("SELECT count(*) FROM t"), "Integer(3000)");
    assert_eq!(ask("SELECT a = b FROM pair"), "Integer(1)");
    // The files are there, too.
    assert!(
        place
            .path("out")
            .join(place.path("src").strip_prefix("/").unwrap())
            .exists()
    );

    // Without a database there is no snapshot, and none is made in its place.
    let args = ["backup", "src", "--app", "sqlite,file=/no/such.db", "-q"];
    place.run(&args, 1);
    fs::write(place.path("text.db"), "not a database at all").unwrap();
    let app = format!("sqlite,file={}", place.path("text.db").display());
    place.run(&["backup", "--app", &app, "-q"], 1);
    assert_eq!(
        place
            .json(&["snapshots", "--json"])
            .as_array()
            .unwrap()
            .len(),
        1
    );
    place.run(&["check", "--read-data", "-q"], 0);
}

/// The stand-in writes down what it is asked to do.
#[test]
fn a_container_goes_on_whatever_happens() {
    let place = Place::new();
    place.run(&["init", "-q"], 0);
    fs::create_dir_all(place.path("bin")).unwrap();
    fs::create_dir_all(place.path("vol/data/deep")).unwrap();
    fs::create_dir_all(place.path("vol/logs")).unwrap();
    fs::write(place.path("vol/data/deep/file"), "content").unwrap();
    fs::hard_link(
        place.path("vol/data/deep/file"),
        place.path("vol/data/link"),
    )
    .unwrap();
    fs::write(place.path("vol/logs/log"), "a line").unwrap();
    let engine = place.path("bin/docker");
    let script = r#"#!/bin/sh
here=$(dirname "$0")/..
echo "$1" >> "$here/calls"
case "$*" in
*Mounts*) echo '[{"Type":"volume","Destination":"/srv/data"},{"Type":"bind","Destination":"/host"},{"Type":"volume","Destination":"/logs"}]' ;;
*Running*) echo "true false" ;;
pause*) [ ! -e "$here/no-pause" ] ;;
unpause*) ;;
cp*) [ ! -e "$here/broken" ] || { echo "no space" >&2; exit 3; }
    [ ! -e "$here/slow" ] || { : > "$here/copying"; sleep 300; }
    COPYFILE_DISABLE=1 tar -C "$here/vol" -cf - "$(basename "${2#*:}")" ;;
esac
"#;
    fs::write(&engine, script).unwrap();
    fs::set_permissions(&engine, fs::Permissions::from_mode(0o755)).unwrap();
    let path = format!(
        "{}:{}",
        place.path("bin").display(),
        std::env::var("PATH").unwrap()
    );
    let backup = || {
        let mut command = place.cli();
        command.env("PATH", &path).args([
            "backup",
            "src",
            "--app",
            "container,container=web",
            "-q",
        ]);
        command
    };
    let calls = || {
        let calls = fs::read_to_string(place.path("calls")).unwrap();
        fs::remove_file(place.path("calls")).unwrap();
        calls
            .split_whitespace()
            .map(str::to_owned)
            .collect::<Vec<_>>()
    };
    let out = backup().output().unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        calls(),
        ["inspect", "inspect", "pause", "cp", "cp", "unpause"]
    );
    place.run(&["restore", "latest", "-t", "out", "--verify", "-q"], 0);
    let top = place.path("out/xxbackup-apps/web");
    let first = fs::metadata(top.join("srv/data/deep/file")).unwrap();
    assert_eq!(
        fs::read(top.join("srv/data/deep/file")).unwrap(),
        b"content"
    );
    let link = fs::metadata(top.join("srv/data/link")).unwrap();
    assert_eq!(first.ino(), link.ino());
    assert_eq!(fs::read(top.join("logs/log")).unwrap(), b"a line");
    place.run(&["check", "--read-data", "-q"], 0);

    fs::write(place.path("broken"), "").unwrap();
    let out = backup().output().unwrap();
    assert_eq!(out.status.code(), Some(1));
    let error = String::from_utf8_lossy(&out.stderr).into_owned();
    assert!(error.contains("no space"), "{error}");
    assert_eq!(calls().last().unwrap(), "unpause");
    fs::remove_file(place.path("broken")).unwrap();

    fs::write(place.path("no-pause"), "").unwrap();
    assert_eq!(backup().status().unwrap().code(), Some(1));
    assert!(!calls().contains(&"cp".to_owned()));
    fs::remove_file(place.path("no-pause")).unwrap();

    fs::write(place.path("slow"), "").unwrap();
    let mut child = backup().spawn().unwrap();
    let started = std::time::Instant::now();
    while !place.path("copying").exists() {
        assert!(started.elapsed().as_secs() < 60);
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    let id = child.id().to_string();
    assert!(
        Command::new("kill")
            .args(["-INT", &id])
            .status()
            .unwrap()
            .success()
    );
    assert_eq!(child.wait().unwrap().code(), Some(1));
    assert!(started.elapsed().as_secs() < 60);
    assert_eq!(calls().last().unwrap(), "unpause");

    // A dry run stops nothing.
    let mut dry = backup();
    assert!(dry.arg("-n").status().unwrap().success());
    assert!(!place.path("calls").exists());
    assert_eq!(
        place
            .json(&["snapshots", "--json"])
            .as_array()
            .unwrap()
            .len(),
        1
    );
}
