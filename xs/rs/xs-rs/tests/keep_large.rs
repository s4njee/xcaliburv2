//! A large file whose copy stops is kept without being asked for, and the next run goes on with
//! it (UX-U30).

use std::fs;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

mod support;

const LARGE: usize = 72 << 20;
const WAYS: [&str; 4] = ["push", "pull", "local", "between"];

struct Trees(tempfile::TempDir);

impl Trees {
    fn new() -> Self {
        Self::with(LARGE)
    }

    /// A source with one file of `size` bytes, and an empty destination.
    fn with(size: usize) -> Self {
        let root = tempfile::tempdir().unwrap();
        for dir in ["source/sub", "dest/sub"] {
            fs::create_dir_all(root.path().join(dir)).unwrap();
        }
        let mut state = 7u64;
        let mut bytes = Vec::with_capacity(size + 8);
        while bytes.len() < size {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            bytes.extend_from_slice(&state.to_le_bytes());
        }
        bytes.truncate(size);
        fs::write(root.path().join("source/sub/large"), bytes).unwrap();
        fs::write(root.path().join("source/small"), "small").unwrap();
        Trees(root)
    }

    fn path(&self, name: &str) -> PathBuf {
        self.0.path().join(name)
    }

    fn run_as(&self, program: &Path, way: &str, args: &[&str]) -> Command {
        let (mut from, mut to) = (format!("{}/", self.path("source").display()), format!("{}/", self.path("dest").display()));
        if matches!(way, "push" | "between") {
            to.insert_str(0, "host:");
        }
        if matches!(way, "pull" | "between") {
            from.insert_str(0, "host:");
        }
        let mut command = Command::new(program);
        command.arg("-e").arg(support::fakessh()).arg(format!("--rsync-path={}", support::xs_rs().display()));
        // Not cloned, which would take no time.
        command.args(["-a", "--no-fallback", "--no-auto-compress", "--no-clone"]).args(args).args([from, to]);
        command.env("XSYNC_CONFIG", "").stdin(Stdio::null());
        command
    }

    /// Start a copy, and send every process of it, both ends', `signal` once `size` bytes are
    /// written.
    fn stop_as(&self, program: &Path, signal: &str, way: &str, args: &[&str], size: u64) {
        let mut command = self.run_as(program, way, args);
        command.args(["--bwlimit=40m"]).stdout(Stdio::null()).stderr(Stdio::null()).process_group(0);
        let mut child = command.spawn().unwrap();
        let limit = Instant::now() + Duration::from_secs(30);
        while written(&self.path("dest")) < size {
            assert!(Instant::now() < limit, "{way}: nothing arrived");
            std::thread::sleep(Duration::from_millis(10));
        }
        let group = format!("-{}", child.id());
        assert!(Command::new("kill").args([signal, "--", &group]).status().unwrap().success());
        child.wait().unwrap();
        // The other end is not this process's child, and may still be saving what it has.
        let running = || Command::new("kill").args(["-0", "--", &group]).stderr(Stdio::null()).status().unwrap().success();
        while running() {
            assert!(Instant::now() < limit, "{way}: the other end does not stop");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn stop(&self, signal: &str, way: &str, args: &[&str], size: u64) {
        self.stop_as(&support::xs_rs(), signal, way, args, size);
    }

    fn copy(&self, way: &str, args: &[&str]) -> Output {
        let output = self.run_as(&support::xs_rs(), way, args).output().unwrap();
        assert!(output.status.success(), "{way}: {output:?}");
        output
    }

    /// Run to the end: the trees are then the same, with nothing left over. Returns what the run
    /// said on stderr.
    fn finish(&self, way: &str, args: &[&str]) -> String {
        let output = self.copy(way, args);
        let large = |tree: &str| fs::read(self.path(tree).join("sub/large")).unwrap();
        assert!(large("source") == large("dest"), "{way}: the copy differs");
        assert_eq!(names(&self.path("dest")), ["small", "sub"], "{way}");
        assert_eq!(names(&self.path("dest/sub")), ["large"], "{way}: something is left behind");
        let time = |tree: &str| fs::metadata(self.path(tree).join("sub")).unwrap().modified().unwrap();
        assert_eq!(time("source"), time("dest"), "{way}: the directory's time");
        String::from_utf8(output.stderr).unwrap()
    }

    fn kept(&self) -> PathBuf {
        self.path("dest/sub/.xs-partial/large")
    }

    /// As an earlier run leaves it: the first half of the file.
    fn keep_half(&self) {
        fs::create_dir(self.path("dest/sub/.xs-partial")).unwrap();
        let bytes = fs::read(self.path("source/sub/large")).unwrap();
        fs::write(self.kept(), &bytes[..bytes.len() / 2]).unwrap();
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
fn a_plain_copy_goes_on_after_being_stopped() {
    for way in WAYS {
        for signal in ["-TERM", "-KILL"] {
            let trees = Trees::new();
            trees.stop(signal, way, &[], 40 << 20);
            assert!(!trees.path("dest/sub/large").exists(), "{way}: a file that is not whole has its name");
            if signal == "-TERM" {
                let kept = fs::metadata(trees.kept()).unwrap().len();
                assert!(kept >= 8 << 20 && kept < LARGE as u64, "{way}: {kept} bytes");
            }
            // --delete must not take it before it is used.
            let said = trees.finish(way, &["--delete"]);
            // Between two hosts, neither end has the terminal.
            let expected = if way == "between" { "" } else { "xs: resuming sub/large (" };
            assert!(said.contains(expected), "{way} {signal}: {said}");
        }
    }
}

#[test]
fn the_start_is_used_and_not_copied_again() {
    let trees = Trees::new();
    trees.keep_half();
    // Stopped soon after it went on: there is still one file, and more of it than before.
    trees.stop("-KILL", "push", &[], (LARGE as u64 / 2) + (12 << 20));
    assert!(!trees.kept().exists(), "the disk held the start twice");
    let said = trees.finish("push", &["--stats"]);
    assert!(said.contains("xs: resuming sub/large ("), "{said}");
}

#[test]
fn a_quiet_run_says_nothing() {
    let trees = Trees::new();
    trees.keep_half();
    assert_eq!(trees.finish("push", &["-q"]), "");
}

#[test]
fn a_small_file_or_a_run_that_says_no_leaves_nothing() {
    for (size, args) in [(40 << 20, &[][..]), (LARGE, &["--no-partial"]), (LARGE, &["--whole-file"])] {
        let trees = Trees::with(size);
        trees.stop("-TERM", "push", args, 24 << 20);
        assert_eq!(names(&trees.path("dest/sub")), [""; 0], "{args:?}");
    }
}

#[test]
fn as_rsync_it_leaves_nothing() {
    let trees = Trees::new();
    let program = trees.path("rsync");
    std::os::unix::fs::symlink(support::xs_rs(), &program).unwrap();
    trees.stop_as(&program, "-TERM", "push", &[], 24 << 20);
    assert_eq!(names(&trees.path("dest/sub")), [""; 0]);
}

#[test]
fn an_older_version_stays_and_only_changes_are_sent() {
    let trees = Trees::new();
    let mut older = fs::read(trees.path("source/sub/large")).unwrap();
    older.truncate(LARGE - 1000);
    older[LARGE / 2] ^= 1;
    fs::write(trees.path("dest/sub/large"), &older).unwrap();
    trees.keep_half();
    // Its blocks are the better start, so what an earlier run kept goes.
    let output = trees.copy("push", &["--stats"]);
    let text = String::from_utf8(output.stdout).unwrap();
    let sent = text.lines().find(|line| line.starts_with("Total bytes sent")).unwrap();
    let sent: u64 = sent.chars().filter(char::is_ascii_digit).collect::<String>().parse().unwrap();
    assert!(sent < 8 << 20, "{sent} bytes were sent");
    assert_eq!(trees.finish("push", &[]), "");
}

#[test]
fn a_source_that_changed_is_sent_whole() {
    for way in ["push", "local"] {
        let trees = Trees::new();
        trees.keep_half();
        let mut bytes = fs::read(trees.path("source/sub/large")).unwrap();
        bytes[1000] ^= 1;
        fs::write(trees.path("source/sub/large"), bytes).unwrap();
        assert_eq!(trees.finish(way, &[]), "", "{way}");
    }
}

#[test]
fn what_is_of_no_use_goes() {
    let trees = Trees::new();
    trees.copy("push", &[]);
    // The file is in place already.
    trees.keep_half();
    trees.copy("push", &["--dry-run"]);
    assert!(trees.kept().exists(), "a dry run changed something");
    trees.finish("push", &[]);

    // The source has none of that name: another run may, so only --delete takes it.
    trees.keep_half();
    let other = trees.path("dest/sub/.xs-partial/other");
    fs::rename(trees.kept(), &other).unwrap();
    trees.copy("push", &[]);
    assert!(other.exists());
    trees.finish("push", &["--delete"]);
}

#[test]
fn delete_takes_a_directory_with_a_start_in_it() {
    let trees = Trees::new();
    trees.keep_half();
    fs::rename(trees.path("dest/sub"), trees.path("dest/gone")).unwrap();
    trees.finish("push", &["--delete"]);
}

#[test]
fn a_mirror_that_was_stopped_at_first_goes_on() {
    let trees = Trees::new();
    // All the destination has is the start of a file.
    fs::create_dir(trees.path("dest/.xs-partial")).unwrap();
    fs::remove_dir(trees.path("dest/sub")).unwrap();
    let bytes = fs::read(trees.path("source/sub/large")).unwrap();
    fs::write(trees.path("dest/.xs-partial/small"), &bytes[..9 << 20]).unwrap();
    let output = Command::new(support::xs_rs())
        .args(["mirror", &format!("{}/", trees.path("source").display()), &format!("{}/", trees.path("dest").display())])
        .env("XSYNC_CONFIG", "")
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(names(&trees.path("dest")), ["small", "sub"]);
}

#[test]
fn a_start_in_the_source_is_not_copied() {
    for way in WAYS {
        let trees = Trees::with(1000);
        fs::create_dir(trees.path("source/sub/.xs-partial")).unwrap();
        fs::write(trees.path("source/sub/.xs-partial/x"), "x").unwrap();
        trees.finish(way, &[]);
    }
}
