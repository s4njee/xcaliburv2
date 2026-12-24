//! The commands against repositories on disk.

use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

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
    place.run(&["backup", "-n", "src"], 0);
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
