//! QA-3: the program is killed at any moment. What it had reported stays, and
//! the next command works.
//!
//! `XXB_KILL_RUNS` sets the number of runs.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

struct Random(u64);

impl Random {
    fn below(&mut self, limit: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 16) % limit
    }
    fn bytes(&mut self, len: usize) -> Vec<u8> {
        (0..len).map(|_| self.below(256) as u8).collect()
    }
}

fn program(root: &Path, args: &[&str]) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_xxbackup"));
    command
        .args(args)
        .current_dir(root)
        .env("XXB_REPO", root.join("repo"))
        .env("XXB_CACHE_DIR", root.join("cache"))
        .stdin(Stdio::null());
    command
}

fn text(root: &Path, args: &[&str]) -> String {
    let out = program(root, args).output().unwrap();
    assert!(out.status.success(), "{args:?}: {out:?}");
    String::from_utf8(out.stdout).unwrap()
}

/// Their times, by which they stay the same when prune packs them again. If it
/// is killed then, there are two versions until the next prune.
fn snapshots(root: &Path) -> BTreeSet<String> {
    let all: serde_json::Value =
        serde_json::from_str(&text(root, &["snapshots", "--json"])).unwrap();
    let all = all.as_array().unwrap().iter();
    all.map(|one| one["time"].as_str().unwrap().to_owned())
        .collect()
}

fn tree(directory: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let files = fs::read_dir(directory).unwrap().map(|entry| {
        let path = entry.unwrap().path();
        (path.file_name().unwrap().into(), fs::read(&path).unwrap())
    });
    files.collect()
}

#[test]
fn a_killed_program_leaves_a_whole_repository() {
    let runs = std::env::var("XXB_KILL_RUNS").map_or(24, |text| text.parse().unwrap());
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let src = root.join("src");
    fs::create_dir(&src).unwrap();
    text(&root, &["init", "--encryption", "off", "-q"]);
    let mut random = Random(0x9E37_79B9_7F4A_7C15);
    // How long each command takes when nobody stops it.
    let mut usual = [Duration::from_millis(400); 3];
    let mut trees: BTreeMap<String, BTreeMap<PathBuf, Vec<u8>>> = BTreeMap::new();
    let (mut killed, mut finished) = (0, 0);
    for run in 0..runs {
        let what = match random.below(5) {
            0..3 => 0,
            other => other as usize - 2,
        };
        if what == 0 {
            // Two backups in one second would have the same time.
            let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
            thread::sleep(Duration::from_secs(1) - Duration::from_nanos(now.subsec_nanos().into()));
            for _ in 0..3 {
                let name = src.join(format!("f{}", random.below(9)));
                let len = random.below(400_000) as usize;
                fs::write(name, random.bytes(len)).unwrap();
            }
        }
        let args: &[&str] = [
            &["backup", "src", "-q"][..],
            &["forget", "--keep-last", "2", "-q"],
            &["prune", "--grace", "0s", "--max-unused", "5%", "-q"],
        ][what];
        let before = snapshots(&root);
        let started = Instant::now();
        let mut child = program(&root, args)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let limit = usual[what].as_micros() as u64 * 5 / 4;
        thread::sleep(Duration::from_micros(random.below(limit)));
        let done = child.try_wait().unwrap();
        child.kill().unwrap();
        let status = done.unwrap_or(child.wait().unwrap());
        if done.is_some() {
            assert!(status.success(), "{args:?} {status}");
            usual[what] = started.elapsed();
            finished += 1;
        } else {
            killed += 1;
        }

        // The lock of a process that is gone from this computer is no obstacle.
        text(&root, &["unlock"]);
        text(&root, &["check", "--read-data"]);
        let after = snapshots(&root);
        let new: Vec<_> = after.difference(&before).collect();
        match what {
            0 => {
                assert!(before.is_subset(&after), "run {run}");
                assert!(new.len() <= 1 && (new.len() == 1 || done.is_none()));
                for time in new {
                    trees.insert(time.clone(), tree(&src));
                }
            }
            1 => assert!(new.is_empty() && after.len() >= before.len().min(2)),
            _ => assert_eq!(after, before, "run {run}"),
        }
        let latest = after.iter().next_back();
        if let Some(expected) = latest.and_then(|time| trees.get(time)) {
            let out = root.join("out");
            let _ = fs::remove_dir_all(&out);
            text(&root, &["restore", "latest", "--target", "out", "-q"]);
            let restored = tree(&out.join(src.strip_prefix("/").unwrap()));
            assert!(restored == *expected, "run {run}: other files came back");
        }
    }
    println!("{killed} runs were killed and {finished} finished");
    assert!(killed > 0);
}
