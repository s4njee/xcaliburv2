//! `--immutable` (LIB-5): what has a name at the destination stays, and a new file that is named
//! after its BLAKE3 is held against it.

use std::fs;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

mod support;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Way {
    Push,
    Pull,
    Local,
}

const WAYS: [Way; 3] = [Way::Push, Way::Pull, Way::Local];

struct Lab {
    root: tempfile::TempDir,
}

/// Bytes that do not compress.
fn content(seed: u32, size: usize) -> Vec<u8> {
    (0..size as u32 / 4).flat_map(|n| (n.wrapping_mul(2_654_435_761).wrapping_add(seed) ^ n >> 7).to_le_bytes()).collect()
}

fn name(data: &[u8]) -> String {
    format!("{}.tar", blake3::hash(data).to_hex())
}

impl Lab {
    fn new() -> Lab {
        let lab = Lab { root: tempfile::tempdir().unwrap() };
        fs::create_dir(lab.path("src")).unwrap();
        fs::create_dir(lab.path("dst")).unwrap();
        lab
    }

    fn path(&self, name: &str) -> PathBuf {
        self.root.path().join(name)
    }

    fn put(&self, name: &str, data: &[u8]) {
        let path = self.path(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, data).unwrap();
    }

    fn command(&self, options: &[&str], way: Way) -> Command {
        let (mut src, mut dst) = (format!("{}/", self.path("src").display()), format!("{}/", self.path("dst").display()));
        match way {
            Way::Push => dst.insert_str(0, "host:"),
            Way::Pull => src.insert_str(0, "host:"),
            Way::Local => {}
        }
        let mut command = Command::new(support::xs_rs());
        command.args(["-a", "--no-compress", "--stats", "--immutable"]).args(options).args([src, dst]);
        command.env("XSYNC_CONFIG", "").env("XSYNC_RSH", support::fakessh()).env("XSYNC_REMOTE_PATH", support::xs_rs());
        command.env("PATH", "/usr/bin:/bin").env("HOME", self.root.path()).stdin(Stdio::null());
        command
    }

    fn run(&self, options: &[&str], way: Way) -> Output {
        self.command(options, way).output().unwrap()
    }

    /// The bytes sent, from `--stats`.
    fn sent(&self, options: &[&str], way: Way) -> u64 {
        let output = self.run(options, way);
        let said = String::from_utf8(output.stdout.clone()).unwrap();
        assert!(output.status.success(), "{way:?} {options:?}: {output:?}");
        let line = said.lines().find(|line| line.starts_with("Literal data:")).unwrap_or_else(|| panic!("{said}"));
        line.chars().filter(char::is_ascii_digit).collect::<String>().parse().unwrap()
    }
}

#[test]
fn a_name_that_is_there_is_skipped_whatever_the_file_is() {
    for way in WAYS {
        let lab = Lab::new();
        let (small, large) = (content(1, 1000), content(2, 3_000_000));
        lab.put(&format!("src/parts/{}", name(&small)), &small);
        lab.put(&format!("src/parts/{}", name(&large)), &large);
        lab.put("src/config.json", b"{}");
        assert_eq!(lab.sent(&[], way), 3_001_002, "{way:?}");
        assert!(fs::read(lab.path(&format!("dst/parts/{}", name(&large)))).unwrap() == large);

        // Another size and time: xs would send both again.
        lab.put("src/config.json", b"{ \"new\": 1 }");
        lab.put(&format!("dst/parts/{}", name(&small)), b"cut");
        let more = content(3, 2000);
        lab.put(&format!("src/parts/{}", name(&more)), &more);
        assert_eq!(lab.sent(&[], way), 2000, "{way:?}: only the new one");
        assert_eq!(fs::read(lab.path("dst/config.json")).unwrap(), b"{}");
        assert_eq!(fs::read(lab.path(&format!("dst/parts/{}", name(&small)))).unwrap(), b"cut");
    }
}

#[test]
fn a_file_that_is_not_what_its_name_says_is_left_out_and_the_rest_copied() {
    for way in WAYS {
        for options in [&["-j1"][..], &["-j4"], &["-S"]] {
            let lab = Lab::new();
            let (small, large) = (content(1, 1000), content(2, 3_000_000));
            // Zeros at the end, which -S does not write.
            let mut holes = content(4, 1_000_000);
            holes.resize(4_000_000, 0);
            for data in [&small, &large, &holes] {
                let mut wrong = data.clone();
                wrong[500] ^= 1;
                lab.put(&format!("src/bad/{}", name(data)), &wrong);
                lab.put(&format!("src/good/{}", name(data)), data);
            }
            let output = lab.run(options, way);
            let said = String::from_utf8_lossy(&output.stderr);
            assert_eq!(output.status.code(), Some(23), "{way:?} {options:?}: {said}");
            assert_eq!(said.matches("is not what its name says").count(), 3, "{said}");
            assert_eq!(fs::read_dir(lab.path("dst/bad")).unwrap().count(), 0, "nothing is left of them");
            for data in [&small, &large, &holes] {
                assert!(&fs::read(lab.path(&format!("dst/good/{}", name(data)))).unwrap() == data, "{way:?} {options:?}");
            }

            // Once the source is right, the next run copies them.
            for data in [&small, &large, &holes] {
                lab.put(&format!("src/bad/{}", name(data)), data);
            }
            assert!(lab.run(options, way).status.success());
            assert_eq!(fs::read_dir(lab.path("dst/bad")).unwrap().count(), 3);
        }
    }
}

#[test]
fn a_run_that_is_cut_off_leaves_nothing_under_a_final_name() {
    for way in [Way::Push, Way::Pull] {
        let lab = Lab::new();
        let data = content(5, 8_000_000);
        lab.put(&format!("src/{}", name(&data)), &data);
        // About 8 seconds' worth.
        let mut run =
            lab.command(&["--partial", "--bwlimit=1000"], way).stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap();
        let begun = Instant::now();
        let started = || walk(&lab.path("dst")).iter().any(|(_, size)| *size > 500_000);
        while !started() {
            assert!(begun.elapsed() < Duration::from_secs(60) && run.try_wait().unwrap().is_none());
            std::thread::sleep(Duration::from_millis(20));
        }
        let killed = Command::new("/bin/kill").args(["-TERM", &run.id().to_string()]).status().unwrap();
        assert!(killed.success());
        assert!(!run.wait().unwrap().success());
        let done = lab.path(&format!("dst/{}", name(&data)));
        assert!(!done.exists(), "{way:?}: a part of the file has its name");
        assert!(lab.run(&["--partial"], way).status.success());
        assert!(fs::read(done).unwrap() == data);
    }
}

fn walk(dir: &std::path::Path) -> Vec<(PathBuf, u64)> {
    let mut all = Vec::new();
    for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
        match entry.metadata() {
            Ok(m) if m.is_dir() => all.extend(walk(&entry.path())),
            Ok(m) => all.push((entry.path(), m.len())),
            Err(_) => {}
        }
    }
    all
}

#[test]
fn what_could_leave_a_part_of_a_file_or_check_nothing_is_refused() {
    let lab = Lab::new();
    lab.put("src/a", b"a");
    let options =
        ["--inplace", "--append", "--no-atomic", "--dedup", "--link-dest=/tmp", "--existing", "--checksum", "--write-devices"];
    for option in options {
        let output = lab.run(&[option], Way::Push);
        let said = String::from_utf8_lossy(&output.stderr);
        assert!(!output.status.success() && said.contains("--immutable does not work with"), "{option}: {said}");
    }
    assert_eq!(fs::read_dir(lab.path("dst")).unwrap().count(), 0);

    let mut command = Command::new(support::xs_rs());
    let output = command.args(["-a", "--immutable"]).arg(lab.path("src")).arg("s3://bucket/x").output().unwrap();
    let said = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success() && said.contains("--immutable does not work with an s3://"), "{said}");

    // Nor does a host without xs get plain rsync, which checks nothing.
    let output = lab.command(&[], Way::Push).env("XSYNC_REMOTE_PATH", "/nowhere/xs").output().unwrap();
    let said = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success() && !said.contains("falling back"), "{said}");
}
