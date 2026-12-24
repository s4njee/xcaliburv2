//! Files that change while they are copied, and files past 4 GiB (Q-09).

use std::fs;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

mod support;

fn command(root: &Path, way: &str, options: &[&str]) -> Command {
    let mut command = Command::new(support::xs_rs());
    let host = |on: bool| if on { "host:" } else { "" };
    command.arg("-e").arg(support::fakessh()).arg(format!("--rsync-path={}", support::xs_rs().display()));
    command.args(["-a", "--no-fallback", "--no-clone", "--no-auto-compress", "--no-progress"]).args(options);
    command.arg(format!("{}{}/source/", host(way == "pull"), root.display()));
    command.arg(format!("{}{}/dest/", host(way == "push"), root.display()));
    command.env("XSYNC_CONFIG", "").stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::piped());
    command
}

fn trees() -> tempfile::TempDir {
    let root = tempfile::tempdir().unwrap();
    for name in ["source", "dest"] {
        fs::create_dir(root.path().join(name)).unwrap();
    }
    root
}

/// The largest file in `dest`, but for `file` itself: what a copy writes to.
fn arriving(dest: &Path) -> u64 {
    let entries = fs::read_dir(dest).unwrap().filter_map(Result::ok).filter(|entry| entry.file_name() != "file");
    entries.filter_map(|entry| entry.metadata().ok()).filter(|meta| meta.is_file()).map(|meta| meta.len()).max().unwrap_or(0)
}

/// Copy `file`, call `change` once some of it has arrived, and return how the copy ended.
fn copy_and_change(root: &Path, way: &str, options: &[&str], change: impl Fn(&Path)) -> (Option<i32>, String) {
    // Slow, and with little on its way, so that most is still to be read.
    let options = [&["--bwlimit=40000", "--memory=32M"], options].concat();
    let mut child = command(root, way, &options).spawn().unwrap();
    let end = Instant::now() + Duration::from_secs(60);
    while arriving(&root.join("dest")) == 0 && child.try_wait().unwrap().is_none() {
        assert!(Instant::now() < end, "nothing arrived");
        std::thread::sleep(Duration::from_millis(5));
    }
    change(&root.join("source/file"));
    let done = child.wait_with_output().unwrap();
    (done.status.code(), String::from_utf8_lossy(&done.stderr).into_owned())
}

const SIZE: u64 = 120 << 20;

#[test]
fn a_file_that_becomes_shorter_is_named_and_left_out() {
    let cases: [(&str, &[&str], bool); 5] =
        [("local", &[], false), ("push", &[], false), ("pull", &[], false), ("push", &["-j4"], false), ("push", &[], true)];
    for (way, options, older) in cases {
        let root = trees();
        let (source, dest) = (root.path().join("source/file"), root.path().join("dest/file"));
        fs::File::create(&source).unwrap().set_len(SIZE).unwrap();
        if older {
            // Sent as a delta: nothing of it is in the older one.
            fs::write(&dest, vec![1; 2 << 20]).unwrap();
        }
        let label = format!("{way} {options:?} {older}");
        let (code, error) = copy_and_change(root.path(), way, options, |source| {
            fs::File::options().write(true).open(source).unwrap().set_len(1 << 20).unwrap();
        });
        assert_eq!(code, Some(23), "{label}: {error}");
        assert!(error.contains("source/file") && error.contains("became shorter"), "{label}: {error}");
        assert_eq!(error.matches("became shorter").count(), 1, "{label}: {error}");
        // What was there stays, and a part is not taken for the file.
        let left = fs::read(&dest).ok();
        assert_eq!(left.map(|bytes| bytes == vec![1; 2 << 20]), older.then_some(true), "{label}");

        let again = command(root.path(), way, options).output().unwrap();
        assert!(again.status.success(), "{label}: {}", String::from_utf8_lossy(&again.stderr));
        assert_eq!(fs::read(&source).unwrap(), fs::read(&dest).unwrap(), "{label}");
    }
}

#[test]
fn a_file_that_grows_arrives_as_it_was_and_the_next_run_brings_the_rest() {
    for way in ["local", "push", "pull"] {
        let root = trees();
        let (source, dest) = (root.path().join("source/file"), root.path().join("dest/file"));
        fs::File::create(&source).unwrap().set_len(SIZE).unwrap();
        let (code, error) = copy_and_change(root.path(), way, &[], |source| {
            fs::File::options().append(true).open(source).unwrap().write_all(&[7; 3 << 20]).unwrap();
        });
        assert_eq!((code, fs::metadata(&dest).map(|meta| meta.len()).ok()), (Some(0), Some(SIZE)), "{way}: {error}");
        let again = command(root.path(), way, &[]).output().unwrap();
        assert!(again.status.success(), "{way}: {}", String::from_utf8_lossy(&again.stderr));
        assert!(fs::read(&source).unwrap() == fs::read(&dest).unwrap(), "{way}");
    }
}

/// Where the test writes something in a file that is otherwise a hole.
const PLACES: [u64; 5] = [0, (1 << 31) - 5, (1 << 32) - 5, (1 << 32) + (9 << 20), (1 << 32) + (40 << 20) - 11];
const PAST: u64 = (1 << 32) + (40 << 20);

fn mark(path: &Path, seed: u8) {
    let mut file = fs::File::options().create(true).write(true).truncate(false).open(path).unwrap();
    file.set_len(PAST).unwrap();
    for (index, place) in PLACES.iter().enumerate() {
        file.seek(SeekFrom::Start(*place)).unwrap();
        file.write_all(&[seed + index as u8; 11]).unwrap();
    }
}

fn same(left: &PathBuf, right: &PathBuf) -> bool {
    let (mut left, mut right) = (fs::File::open(left).unwrap(), fs::File::open(right).unwrap());
    let (mut one, mut other) = (vec![0; 8 << 20], vec![0; 8 << 20]);
    if left.metadata().unwrap().len() != right.metadata().unwrap().len() {
        return false;
    }
    loop {
        let size = left.read(&mut one).unwrap();
        if size == 0 {
            return true;
        }
        right.read_exact(&mut other[..size]).unwrap();
        if one[..size] != other[..size] {
            return false;
        }
    }
}

/// Only what comes after 4 GiB is sent, so this is quick.
#[test]
fn an_append_past_4_gib_is_right() {
    for way in ["local", "push", "pull"] {
        let root = trees();
        let (source, dest) = (root.path().join("source/file"), root.path().join("dest/file"));
        for path in [&source, &dest] {
            mark(path, 1);
        }
        fs::File::options().write(true).open(&dest).unwrap().set_len((1 << 32) + (8 << 20)).unwrap();
        let done = command(root.path(), way, &["--append"]).output().unwrap();
        assert!(done.status.success(), "{way}: {}", String::from_utf8_lossy(&done.stderr));
        let end = |path: &Path| {
            let mut file = fs::File::open(path).unwrap();
            file.seek(SeekFrom::Start(1 << 32)).unwrap();
            let mut bytes = Vec::new();
            file.read_to_end(&mut bytes).unwrap();
            bytes
        };
        let (want, got) = (end(&source), end(&dest));
        assert!(want == got && want.len() == 40 << 20, "{way}: {} bytes past 4 GiB", got.len());
    }
}

/// A file of 4 GiB and 40 MiB: whole, then changed. Slow without `--release`.
#[test]
#[ignore = "reads and compares 4 GiB several times"]
fn offsets_past_4_gib_are_right() {
    for (way, options) in [("push", &["--sparse"][..]), ("pull", &["--sparse", "-j4"])] {
        let root = trees();
        let (source, dest) = (root.path().join("source/file"), root.path().join("dest/file"));
        for (step, seed) in [("whole", 1), ("delta", 100)] {
            mark(&source, seed);
            let done = command(root.path(), way, options).output().unwrap();
            assert!(done.status.success(), "{way} {step}: {}", String::from_utf8_lossy(&done.stderr));
            assert!(same(&source, &dest), "{way} {step}");
        }
    }
}
