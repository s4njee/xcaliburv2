//! A copy whose machine or process stops without a chance to clean up goes on in the next run
//! (FEAT-F19).

use std::fs;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

mod support;

const LARGE: usize = 40 << 20;

struct Trees(tempfile::TempDir);

impl Trees {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        for dir in ["source/sub", "dest/sub"] {
            fs::create_dir_all(root.path().join(dir)).unwrap();
        }
        // Bytes that do not compress or repeat.
        let mut state = 7u64;
        let large: Vec<u8> = std::iter::repeat_with(|| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state as u8
        })
        .take(LARGE)
        .collect();
        fs::write(root.path().join("source/sub/large"), large).unwrap();
        fs::write(root.path().join("source/small"), "small").unwrap();
        Trees(root)
    }

    fn path(&self, name: &str) -> PathBuf {
        self.0.path().join(name)
    }

    fn command(&self, way: &str, args: &[&str]) -> Command {
        let (mut from, mut to) = (format!("{}/", self.path("source").display()), format!("{}/", self.path("dest").display()));
        match way {
            "push" => to.insert_str(0, "host:"),
            "pull" => from.insert_str(0, "host:"),
            _ => {}
        }
        let mut command = Command::new(support::xs_rs());
        command.arg("-e").arg(support::fakessh()).arg(format!("--rsync-path={}", support::xs_rs().display()));
        command.args(["-a", "--no-fallback", "--no-auto-compress"]).args(args).args([from, to]);
        command.env("XSYNC_CONFIG", "").stdin(Stdio::null());
        command
    }

    /// Start a copy and kill every process of it, both ends', once `size` bytes are written.
    fn kill(&self, way: &str, args: &[&str], size: u64) {
        let mut command = self.command(way, args);
        command.args(["--bwlimit=20m"]).stdout(Stdio::null()).stderr(Stdio::null()).process_group(0);
        let mut child = command.spawn().unwrap();
        let limit = Instant::now() + Duration::from_secs(20);
        while written(&self.path("dest")) < size {
            assert!(Instant::now() < limit, "{way}: nothing arrived");
            std::thread::sleep(Duration::from_millis(10));
        }
        let group = format!("-{}", child.id());
        assert!(Command::new("kill").args(["-9", "--", &group]).status().unwrap().success());
        child.wait().unwrap();
        // The other end is not this process's child.
        std::thread::sleep(Duration::from_millis(100));
    }

    /// Run to the end, and return how many bytes of files were sent.
    fn finish(&self, way: &str, args: &[&str]) -> u64 {
        let output = self.command(way, args).arg("--stats").output().unwrap();
        let text = String::from_utf8_lossy(&output.stdout).into_owned();
        assert!(output.status.success(), "{way}: {output:?}");
        for name in ["sub/large", "small"] {
            assert!(
                fs::read(self.path("source").join(name)).unwrap() == fs::read(self.path("dest").join(name)).unwrap(),
                "{name}"
            );
        }
        assert_eq!(names(&self.path("dest")), ["small", "sub"], "{way}");
        assert_eq!(names(&self.path("dest/sub")), ["large"], "{way}: something is left behind");
        let times = |tree: &str| fs::metadata(self.path(tree).join("sub")).unwrap().modified().unwrap();
        assert_eq!(times("source"), times("dest"), "{way}: the directory's time");
        let line = text
            .lines()
            .find(|line| line.starts_with("Total bytes ") && line.contains(if way == "pull" { "received" } else { "sent" }));
        let number: String = line.unwrap_or_else(|| panic!("{text}")).chars().filter(char::is_ascii_digit).collect();
        number.parse().unwrap()
    }
}

fn names(dir: &Path) -> Vec<String> {
    let mut names: Vec<_> = fs::read_dir(dir).unwrap().map(|item| item.unwrap().file_name().into_string().unwrap()).collect();
    names.sort();
    names
}

/// The largest file under `dir`, whatever its temporary name.
fn written(dir: &Path) -> u64 {
    let Ok(items) = fs::read_dir(dir) else { return 0 };
    let size = |path: PathBuf| if path.is_dir() { written(&path) } else { fs::metadata(path).map_or(0, |meta| meta.len()) };
    items.flatten().map(|item| size(item.path())).max().unwrap_or(0)
}

#[test]
fn a_killed_copy_goes_on_in_the_next_run() {
    for way in ["push", "pull", "local"] {
        // --delete must not take what is kept before it is used.
        for args in [&["--partial"][..], &["--partial-dir=.part"], &["--partial-dir=.part", "--delete"]] {
            let trees = Trees::new();
            trees.kill(way, args, 28 << 20);
            let sent = trees.finish(way, args);
            assert!(sent < (LARGE as u64) - (10 << 20), "{way} {args:?}: {sent} bytes were sent again");
        }
    }
}

#[test]
fn it_goes_on_after_being_killed_again() {
    let trees = Trees::new();
    let args = ["--partial-dir=.part"];
    trees.kill("push", &args, 14 << 20);
    trees.kill("push", &args, 30 << 20);
    let sent = trees.finish("push", &args);
    assert!(sent < 22 << 20, "{sent} bytes were sent again");
}

#[test]
fn an_older_whole_file_outlives_the_crash() {
    for args in [["--partial"], ["--partial-dir=.part"]] {
        let trees = Trees::new();
        fs::write(trees.path("dest/sub/large"), "older").unwrap();
        trees.kill("push", &args, 28 << 20);
        assert_eq!(fs::read(trees.path("dest/sub/large")).unwrap(), b"older", "{args:?}");
        trees.finish("push", &args);
    }
}

#[test]
fn a_source_that_changed_is_sent_whole() {
    let trees = Trees::new();
    trees.kill("push", &["--partial-dir=.part"], 28 << 20);
    let mut bytes = fs::read(trees.path("source/sub/large")).unwrap();
    bytes[1000] ^= 1;
    fs::write(trees.path("source/sub/large"), bytes).unwrap();
    assert!(trees.finish("push", &["--partial-dir=.part"]) >= LARGE as u64);
}

#[test]
fn a_dry_run_changes_nothing() {
    let trees = Trees::new();
    trees.kill("push", &["--partial"], 28 << 20);
    let before = names(&trees.path("dest/sub"));
    assert!(trees.command("push", &["--partial", "--dry-run"]).output().unwrap().status.success());
    assert_eq!(names(&trees.path("dest/sub")), before);
}
