//! `--reconnect`: a remote copy goes on after its connection is lost (FEAT-F19).

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

mod support;

const LARGE: usize = 12 << 20;

struct Host {
    root: tempfile::TempDir,
}

impl Host {
    /// A source with a large and a small file, a destination with an older large one, and an
    /// ssh that appends its pid to `pids` and then does what `script` says. `$n` is which
    /// connection this is, from 1; reading the settings (`-G`) is none.
    fn new(script: &str) -> Self {
        let root = tempfile::tempdir().unwrap();
        fs::create_dir(root.path().join("source")).unwrap();
        fs::create_dir(root.path().join("dest")).unwrap();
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
        fs::write(root.path().join("source/large"), large).unwrap();
        fs::write(root.path().join("source/small"), "small").unwrap();
        fs::write(root.path().join("dest/large"), "older").unwrap();
        let ssh = root.path().join("ssh");
        let pids = root.path().join("pids");
        let text = format!(
            "#!/bin/sh\n[ \"$1\" = -G ] && exit 1\necho $$ >> {pids}\nn=$(wc -l < {pids})\n{script}\nexec {fake} \"$@\"\n",
            pids = pids.display(),
            fake = support::fakessh().display()
        );
        fs::write(&ssh, text).unwrap();
        fs::set_permissions(&ssh, fs::Permissions::from_mode(0o755)).unwrap();
        Host { root }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.root.path().join(name)
    }

    fn command(&self, args: &[&str], pull: bool) -> Command {
        let (from, to) = (format!("{}/", self.path("source").display()), format!("{}/", self.path("dest").display()));
        let (from, to) = if pull { (format!("host:{from}"), to) } else { (from, format!("host:{to}")) };
        let mut command = Command::new(support::xs_rs());
        command.arg("-e").arg(self.path("ssh")).arg(format!("--rsync-path={}", support::xs_rs().display()));
        command.args(["-a", "--no-fallback", "--no-auto-compress"]).args(args).args([from, to]);
        command.env("XSYNC_CONFIG", "").stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
        command
    }

    fn connections(&self) -> Vec<String> {
        fs::read_to_string(self.path("pids")).unwrap_or_default().lines().map(String::from).collect()
    }

    /// Cut connection `n` once some of the large file is written: only whole blocks are kept.
    fn cut(&self, n: usize) {
        self.stop(n, "-TERM", 3 << 20);
    }

    /// Send `signal` to connection `n` once `size` bytes of the large file are written.
    fn stop(&self, n: usize, signal: &str, size: u64) {
        let limit = Instant::now() + Duration::from_secs(20);
        while self.connections().len() < n || written(&self.path("dest")) < size {
            assert!(Instant::now() < limit, "nothing arrived");
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(Command::new("kill").arg(signal).arg(&self.connections()[n - 1]).status().unwrap().success());
    }

    fn assert_copied(&self) {
        for name in ["large", "small"] {
            assert!(
                fs::read(self.path("source").join(name)).unwrap() == fs::read(self.path("dest").join(name)).unwrap(),
                "{name}"
            );
        }
        assert_eq!(fs::read_dir(self.path("dest")).unwrap().count(), 2, "something is left behind");
    }
}

/// The largest file under `dir`, whatever its temporary name.
fn written(dir: &Path) -> u64 {
    fs::read_dir(dir)
        .unwrap()
        .flatten()
        .map(|entry| {
            let path = entry.path();
            if path.is_dir() {
                written(&path)
            } else {
                fs::metadata(path).map_or(0, |meta| meta.len())
            }
        })
        .max()
        .unwrap_or(0)
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

#[test]
fn a_copy_goes_on_where_its_connection_was_lost() {
    for pull in [false, true] {
        let host = Host::new("");
        let child = host.command(&["--reconnect", "--bwlimit=4m"], pull).spawn().unwrap();
        host.cut(1);
        // Between the runs: the older file is whole, and the new one's start is kept aside.
        let limit = Instant::now() + Duration::from_secs(5);
        while !host.path("dest/.xs-partial/large").exists() {
            assert!(Instant::now() < limit, "pull {pull}: no start is kept");
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(fs::read(host.path("dest/large")).unwrap(), b"older", "pull {pull}");
        let output = child.wait_with_output().unwrap();
        assert!(output.status.success(), "pull {pull}: {output:?}");
        assert!(stderr(&output).contains("connection lost; trying again in 2 s (1 of 12)"), "pull {pull}: {output:?}");
        assert_eq!(host.connections().len(), 2, "pull {pull}");
        host.assert_copied();
    }
}

#[test]
fn a_copy_goes_on_after_the_receiving_end_was_killed() {
    // No chance to keep anything itself: the next connection finds what it left.
    let host = Host::new("");
    let child = host.command(&["--reconnect", "--bwlimit=6m", "--stats"], false).spawn().unwrap();
    host.stop(1, "-KILL", 10 << 20);
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(host.connections().len(), 2);
    host.assert_copied();
    let text = String::from_utf8_lossy(&output.stdout);
    let sent = text.lines().find(|line| line.starts_with("Total bytes sent")).unwrap();
    let sent: usize = sent.chars().filter(char::is_ascii_digit).collect::<String>().parse().unwrap();
    assert!(sent < 5 << 20, "{sent} bytes were sent again");
}

#[test]
fn a_host_that_stays_away_is_given_up() {
    // The first connection works; after that nothing answers.
    let host = Host::new("[ $n -gt 1 ] && exit 255");
    let child = host.command(&["--reconnect=2", "--bwlimit=4m"], false).spawn().unwrap();
    host.cut(1);
    let output = child.wait_with_output().unwrap();
    assert_eq!(output.status.code(), Some(255), "{output:?}");
    assert!(stderr(&output).contains("giving up after trying to reconnect 2 times"), "{output:?}");
    assert_eq!(host.connections().len(), 3);
    assert_eq!(fs::read(host.path("dest/large")).unwrap(), b"older");
}

#[test]
fn what_would_only_fail_again_is_not_tried_again() {
    // Refused by ssh, and no xs on the other side.
    for (script, args) in [("exit 255", &["--reconnect"][..]), ("", &["--reconnect", "--rsync-path=/nonexistent/xs"])] {
        let host = Host::new(script);
        let output = host.command(args, false).output().unwrap();
        assert!(!output.status.success(), "{output:?}");
        assert_eq!(host.connections().len(), 1, "{args:?}: {output:?}");
        assert!(!stderr(&output).contains("trying again"), "{output:?}");
    }
}

#[test]
fn a_signal_between_runs_stops_the_copy() {
    let host = Host::new("[ $n -gt 1 ] && exit 255");
    let child = host.command(&["--reconnect", "--bwlimit=4m"], false).spawn().unwrap();
    host.cut(1);
    std::thread::sleep(Duration::from_millis(1000));
    assert!(Command::new("kill").arg(child.id().to_string()).status().unwrap().success());
    assert_eq!(child.wait_with_output().unwrap().status.code(), Some(20));
    assert_eq!(host.connections().len(), 1);
}

#[test]
fn uses_that_cannot_work_are_refused() {
    let host = Host::new("");
    for (args, why) in [
        (&["--reconnect", "--files-from=-"][..], "--files-from=-"),
        (&["--reconnect", "--progress=json"], "--progress=json"),
        (&["--reconnect=0"], "from 1 to 1000"),
    ] {
        let output = host.command(args, false).output().unwrap();
        assert_eq!(output.status.code(), Some(1), "{args:?}: {output:?}");
        assert!(stderr(&output).contains(why), "{args:?}: {output:?}");
    }
    let local = Command::new(support::xs_rs()).args(["--reconnect", "-a", "here", "there"]).output().unwrap();
    assert!(stderr(&local).contains("needs a remote"), "{local:?}");
    assert!(host.connections().is_empty());
}
