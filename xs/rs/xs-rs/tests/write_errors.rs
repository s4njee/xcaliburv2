//! A receiver whose writes fail partway (a full disk; here a file-size limit, `ulimit -f`
//! with SIGXFSZ ignored, so a write past it fails with EFBIG) ends the transfer: one message
//! naming the file, rsync's exit code 11, and no temporary file left. It used to hang: a
//! failed range write was never counted as returned, and the cleanup waited for it forever.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

fn xs_rs() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_xs-rs"))
}

fn fakessh() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fakessh.sh")
}

/// Writes stop being possible past this, in the shell's 1 KiB blocks: 4 MiB.
const LIMIT: &str = "4096";

struct Lab {
    root: PathBuf,
}

impl Lab {
    fn new(tag: &str) -> Lab {
        let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
        let root = std::env::temp_dir().join(format!("xs-rs-write-errors-{tag}-{}-{nanos}", std::process::id()));
        fs::create_dir_all(root.join("src")).unwrap();
        // Large enough to go out in ranges, written through the receiver's write pool.
        let mut big = Vec::with_capacity(40 << 20);
        let mut x: u64 = 0x2545_f491_4f6c_dd1d;
        while big.len() < 40 << 20 {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            big.extend_from_slice(&x.to_le_bytes());
        }
        fs::write(root.join("src/big"), &big).unwrap();
        for i in 0..20 {
            fs::write(root.join(format!("src/f{i}")), format!("{i}\n")).unwrap();
        }
        // The "remote" xs-rs, with the limit.
        let limited = root.join("limited");
        fs::write(&limited, format!("#!/bin/sh\nulimit -f {LIMIT}\ntrap '' XFSZ\nexec '{}' \"$@\"\n", xs_rs().display()))
            .unwrap();
        fs::set_permissions(&limited, fs::Permissions::from_mode(0o755)).unwrap();
        Lab { root }
    }

    /// Run `command` to its end or for 30 seconds, then kill it: (exit code, stderr).
    fn finish(&self, mut command: Command) -> (Option<i32>, String) {
        let stderr = self.root.join("stderr");
        command
            .env("XSYNC_CONFIG", "")
            .env("XSYNC_FALLBACK", "0")
            .env("XDG_CACHE_HOME", self.root.join("cache"))
            .env("SSH_CONNECTION", "127.0.0.1 40000 127.0.0.1 22")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(fs::File::create(&stderr).unwrap());
        let mut child = command.spawn().unwrap();
        let deadline = Instant::now() + Duration::from_secs(30);
        let status = loop {
            if let Some(status) = child.try_wait().unwrap() {
                break Some(status);
            }
            if Instant::now() > deadline {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
            std::thread::sleep(Duration::from_millis(50));
        };
        let text = fs::read_to_string(stderr).unwrap_or_default();
        let Some(status) = status else {
            // Whatever is left of the far side goes too, before the assertion.
            let _ = Command::new("pkill").arg("-f").arg(self.root.to_string_lossy().as_ref()).status();
            panic!("the transfer hung after the write failed:\n{text}");
        };
        (status.code(), text)
    }

    fn push(&self, args: &[&str]) -> (Option<i32>, String) {
        let mut command = Command::new(xs_rs());
        command
            .arg("-a")
            .args(args)
            .arg("-e")
            .arg(fakessh())
            .arg(format!("--rsync-path={}", self.root.join("limited").display()))
            .arg(format!("{}/", self.root.join("src").display()))
            .arg(format!("fake:{}/", self.root.join("dst").display()));
        self.finish(command)
    }

    /// The client is the receiver, so the limit is on it.
    fn pull(&self, args: &[&str]) -> (Option<i32>, String) {
        let mut command = Command::new("/bin/sh");
        command
            .arg("-c")
            .arg(format!("ulimit -f {LIMIT}; trap '' XFSZ; exec \"$@\""))
            .arg("sh")
            .arg(xs_rs())
            .arg("-a")
            .args(args)
            .arg("-e")
            .arg(fakessh())
            .arg(format!("--rsync-path={}", xs_rs().display()))
            .arg(format!("fake:{}/", self.root.join("src").display()))
            .arg(format!("{}/", self.root.join("dst").display()));
        self.finish(command)
    }

    fn check(&self, (code, stderr): (Option<i32>, String)) {
        assert_eq!(code, Some(11), "{stderr}");
        let lines: Vec<&str> = stderr.lines().collect();
        let expected = format!("xs-rs: write failed on \"{}\": File too large (27)", self.root.join("dst/big").display());
        assert_eq!(lines, [expected.as_str()], "one message, naming the file");
        let left: Vec<String> = fs::read_dir(self.root.join("dst"))
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|name| name.starts_with('.'))
            .collect();
        assert!(left.is_empty(), "temporary files left: {left:?}");
    }
}

impl Drop for Lab {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

#[test]
fn a_push_whose_receiver_cannot_write_ends_with_its_error() {
    let lab = Lab::new("push");
    lab.check(lab.push(&[]));
}

#[test]
fn a_pull_that_cannot_write_ends_with_its_error() {
    let lab = Lab::new("pull");
    lab.check(lab.pull(&[]));
}

#[test]
fn a_direct_push_whose_receiver_cannot_write_ends_with_its_error() {
    let lab = Lab::new("direct");
    lab.check(lab.push(&["--direct", "-j4"]));
}

#[test]
fn a_single_worker_push_ends_the_same_way() {
    let lab = Lab::new("j1");
    lab.check(lab.push(&["-j1"]));
}
