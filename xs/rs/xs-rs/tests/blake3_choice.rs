//! `--checksum-choice=blake3` (K6): `-c`, resumed files and rebuilt files are checked with BLAKE3.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};
use std::time::{Duration, UNIX_EPOCH};

mod support;

struct Lab {
    root: tempfile::TempDir,
}

/// Bytes that do not compress.
fn content(seed: u32, size: usize) -> Vec<u8> {
    (0..size as u32 / 4).flat_map(|n| (n.wrapping_mul(2_654_435_761).wrapping_add(seed) ^ n >> 7).to_le_bytes()).collect()
}

fn contains(stream: &[u8], part: &[u8]) -> bool {
    stream.windows(part.len()).any(|window| window == part)
}

impl Lab {
    fn new() -> Lab {
        let lab = Lab { root: tempfile::tempdir().unwrap() };
        fs::create_dir(lab.path("src")).unwrap();
        fs::create_dir(lab.path("dst")).unwrap();
        // A remote shell that keeps what both ends say.
        let shell = format!(
            "#!/bin/sh
d=$(mktemp -d '{0}/pipeXXXXXX')
mkfifo $d/in
exec 3<&0
tee -a '{0}/up' <&3 >$d/in &
'{1}' \"$@\" <$d/in | tee -a '{0}/down'
kill $! 2>/dev/null
exit 0
",
            lab.root.path().display(),
            support::fakessh().display()
        );
        fs::write(lab.path("shell"), shell).unwrap();
        fs::set_permissions(lab.path("shell"), fs::Permissions::from_mode(0o755)).unwrap();
        lab
    }

    fn path(&self, name: &str) -> PathBuf {
        self.root.path().join(name)
    }

    fn put(&self, name: &str, data: &[u8]) {
        fs::write(self.path(name), data).unwrap();
        fs::File::open(self.path(name)).unwrap().set_modified(UNIX_EPOCH + Duration::from_secs(1_600_000_000)).unwrap();
    }

    fn run(&self, options: &[&str], from: &str, to: &str) -> Output {
        let _ = (fs::remove_file(self.path("up")), fs::remove_file(self.path("down")));
        let mut command = Command::new(support::xs_rs());
        command.args(["-a", "--no-compress", "--stats"]).args(options);
        command.arg(format!("{from}{}/", self.path("src").display())).arg(format!("{to}{}/", self.path("dst").display()));
        command.env("XSYNC_CONFIG", "").env("XSYNC_RSH", self.path("shell")).env("XSYNC_REMOTE_PATH", support::xs_rs());
        command.env("PATH", "/usr/bin:/bin").env("HOME", self.root.path());
        command.stdin(Stdio::null()).output().unwrap()
    }

    /// The bytes sent, from `--stats`, of a run that must succeed.
    fn sent(&self, options: &[&str], from: &str, to: &str) -> u64 {
        let output = self.run(options, from, to);
        let said = String::from_utf8(output.stdout.clone()).unwrap();
        assert!(output.status.success(), "{options:?} {from} {to}: {output:?}");
        let line = said.lines().find(|line| line.starts_with("Literal data:")).unwrap_or_else(|| panic!("{said}"));
        line.chars().filter(char::is_ascii_digit).collect::<String>().parse().unwrap()
    }

    fn stream(&self) -> Vec<u8> {
        [fs::read(self.path("up")).unwrap(), fs::read(self.path("down")).unwrap()].concat()
    }
}

const WAYS: [(&str, &str); 4] = [("", ""), ("", "host:"), ("host:", ""), ("a:", "b:")];
const BLAKE3: &str = "--checksum-choice=blake3";

#[test]
fn a_change_that_keeps_size_and_time_is_found_with_blake3() {
    for (from, to) in WAYS {
        let lab = Lab::new();
        let (old, new) = (content(1, 300_000), content(2, 300_000));
        lab.put("src/changed", &new);
        lab.put("src/same", &old);
        lab.put("dst/changed", &old);
        lab.put("dst/same", &old);
        assert_eq!(lab.sent(&[], from, to), 0, "{from} {to}: size and time are the same");
        assert_eq!(lab.sent(&["-c", "-W", BLAKE3], from, to), 300_000, "{from} {to}");
        assert!(fs::read(lab.path("dst/changed")).unwrap() == new);
        if !(from.is_empty() && to.is_empty()) {
            assert!(contains(&lab.stream(), blake3::hash(&new).as_bytes()), "{from} {to}: the BLAKE3 is not sent");
        }
        assert_eq!(lab.sent(&["-c", BLAKE3], from, to), 0, "{from} {to}");
        if !(from.is_empty() && to.is_empty()) {
            lab.sent(&["-c"], from, to);
            assert!(!contains(&lab.stream(), blake3::hash(&new).as_bytes()), "only when it is asked for");
        }
    }
}

#[test]
fn a_file_is_rebuilt_and_checked_with_blake3() {
    for (from, to) in &WAYS[1..] {
        let lab = Lab::new();
        let old = content(1, 4_000_000);
        let mut new = old.clone();
        new[2_000_000] ^= 1;
        lab.put("src/file", &new);
        fs::write(lab.path("dst/file"), &old).unwrap();
        let sent = lab.sent(&["--no-whole-file", BLAKE3], from, to);
        assert!(sent > 0 && sent < 400_000, "{from} {to}: {sent}");
        assert!(fs::read(lab.path("dst/file")).unwrap() == new);
        assert!(contains(&lab.stream(), blake3::hash(&new).as_bytes()), "{from} {to}");
    }
}

#[test]
fn a_file_goes_on_where_it_stopped_with_blake3() {
    for (from, to) in &WAYS[1..] {
        for same in [true, false] {
            let lab = Lab::new();
            let data = content(1, 4_000_000);
            lab.put("src/file", &data);
            fs::create_dir(lab.path("dst/.part")).unwrap();
            let mut part = data[..3_000_000].to_vec();
            part[1_000_000] ^= u8::from(!same);
            fs::write(lab.path("dst/.part/file"), part).unwrap();
            let sent = lab.sent(&["--partial-dir=.part", BLAKE3], from, to);
            assert!(fs::read(lab.path("dst/file")).unwrap() == data, "{from} {to}");
            if same {
                assert_eq!(sent, 1_000_000, "{from} {to}");
            } else {
                assert!(sent > 1_000_000, "{from} {to}: the part differs");
            }
        }
    }
}

#[test]
fn the_format_shows_the_blake3() {
    let lab = Lab::new();
    let data = content(3, 5000);
    lab.put("src/file", &data);
    let output = lab.run(&[BLAKE3, "--out-format=%C %n"], "host:", "");
    let said = String::from_utf8(output.stdout).unwrap();
    assert!(said.contains(&format!("{} file\n", blake3::hash(&data).to_hex())), "{said}");
}

#[test]
fn it_is_never_swapped_for_a_weaker_checksum() {
    let lab = Lab::new();
    lab.put("src/file", b"data");
    let mut command = Command::new(support::xs_rs());
    let output = command.args(["-a", BLAKE3]).arg(lab.path("src")).arg("s3://bucket/x").output().unwrap();
    let said = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success() && said.contains("--checksum-choice=blake3 does not work with an s3://"), "{said}");

    // No rsync for a host without xs.
    let mut command = Command::new(support::xs_rs());
    command.args(["-a", BLAKE3]).arg(lab.path("src")).arg(format!("host:{}/", lab.path("dst").display()));
    command.env("XSYNC_CONFIG", "").env("XSYNC_RSH", support::fakessh()).env("XSYNC_REMOTE_PATH", "/nowhere/xs");
    let output = command.env("PATH", "/usr/bin:/bin").env("HOME", lab.root.path()).output().unwrap();
    let said = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success() && !said.contains("falling back"), "{said}");
    assert_eq!(fs::read_dir(lab.path("dst")).unwrap().count(), 0);
}
