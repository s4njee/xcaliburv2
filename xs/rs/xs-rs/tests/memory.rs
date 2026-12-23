//! `--memory`: one budget for the buffers of both ends (HW-H9.1).

use std::fs;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::Duration;

mod support;

const LARGE: usize = 24 << 20;

/// Bytes that do not compress.
fn noise(seed: u64, size: usize) -> Vec<u8> {
    let mut state = seed;
    let mut bytes = Vec::with_capacity(size + 8);
    while bytes.len() < size {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        bytes.extend_from_slice(&state.to_le_bytes());
    }
    bytes.truncate(size);
    bytes
}

/// Runs the program its second argument names and writes that program's peak memory to the
/// first. A small program has to start it: Linux counts what the starting process held, and
/// this test holds whole files.
const MEASURED: &str = "import resource, subprocess, sys
code = subprocess.call(sys.argv[2:])
with open(sys.argv[1], 'w') as report:
    report.write(str(resource.getrusage(resource.RUSAGE_CHILDREN).ru_maxrss))
sys.exit(code)
";

/// Copy through the stand-in for ssh and check the copy. Returns the sender's peak memory, in
/// bytes: the client's, or with `pull` the far end's.
fn peak(args: &[&str], source: &Path, dest: &Path, pull: bool) -> u64 {
    let (from, to) = (format!("{}/", source.display()), format!("{}/", dest.display()));
    let (from, to) = if pull { (format!("host:{from}"), to) } else { (from, format!("host:{to}")) };
    let (script, report) = (dest.with_extension("py"), dest.with_extension("peak"));
    fs::write(&script, MEASURED).unwrap();
    let xs = support::xs_rs().display();
    let measured = format!("python3 {} {} {xs}", script.display(), report.display());
    let (mut command, far) = if pull {
        (Command::new(support::xs_rs()), measured)
    } else {
        let mut command = Command::new("python3");
        command.arg(&script).arg(&report).arg(support::xs_rs());
        (command, xs.to_string())
    };
    command.arg("-a").arg("-e").arg(support::fakessh()).arg(format!("--rsync-path={far}"));
    command.args(["--no-fallback", "--no-auto-compress"]).args(args).args([from, to]);
    let status = command.env("XSYNC_CONFIG", "").stdin(Stdio::null()).status().unwrap();
    assert!(status.success(), "{args:?}, pull {pull}: {status}");
    for entry in fs::read_dir(source).unwrap().flatten() {
        let copy = dest.join(entry.file_name());
        assert!(fs::read(entry.path()).unwrap() == fs::read(&copy).unwrap(), "{} differs", copy.display());
    }
    reported(&report) * if cfg!(target_os = "macos") { 1 } else { 1024 }
}

/// The client is done when the far end says so, a little before that one exits and reports.
fn reported(report: &Path) -> u64 {
    for _ in 0..200 {
        if let Some(peak) = fs::read_to_string(report).ok().and_then(|text| text.parse().ok()) {
            return peak;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    panic!("nothing was reported");
}

/// Over a slow link the sender's queue fills, whichever end sends.
#[test]
fn a_smaller_budget_holds_less_at_either_end() {
    let root = tempfile::tempdir().unwrap();
    let source = root.path().join("source");
    fs::create_dir(&source).unwrap();
    for n in 0..3 {
        fs::write(source.join(format!("large-{n}")), noise(n + 1, LARGE)).unwrap();
    }
    for n in 0..300 {
        fs::write(source.join(format!("small-{n}")), noise(n + 9, 2000)).unwrap();
    }
    std::thread::scope(|scope| {
        for pull in [false, true] {
            let (root, source) = (root.path(), &source);
            scope.spawn(move || {
                let run = |name: &str, memory: &str| {
                    peak(&["--bwlimit=20m", memory], source, &root.join(format!("{name}-{pull}")), pull)
                };
                let (most, least) = (run("most", "--memory=1G"), run("least", "--memory=32M"));
                assert!(least + (20 << 20) < most, "pull {pull}: {least} bytes with 32M, {most} with 1G");
            });
        }
    });
}

#[test]
fn a_budget_too_small_to_keep_is_refused() {
    for value in ["0", "31M", "lots"] {
        let output = Command::new(support::xs_rs()).args([&format!("--memory={value}"), "a", "b"]).output().unwrap();
        assert_eq!(output.status.code(), Some(1), "{value}: {output:?}");
        assert!(String::from_utf8_lossy(&output.stderr).contains("--memory"), "{value}: {output:?}");
    }
}
