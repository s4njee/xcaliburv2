//! `--dedup` (FEAT-F22): of large files that are the same one is sent, and the others are made
//! from it at the destination, each with its own metadata.

use std::fs;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};
use std::sync::OnceLock;
use std::time::{Duration, UNIX_EPOCH};

mod support;

const SIZE: u64 = 3_000_000;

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

/// Bytes that do not compress; the two kinds differ from the first block on.
fn content(kind: usize) -> &'static [u8] {
    static BOTH: OnceLock<[Vec<u8>; 2]> = OnceLock::new();
    &BOTH.get_or_init(|| {
        [0, 1].map(|seed| {
            (0..SIZE as u32 / 4).flat_map(|n| (n.wrapping_mul(2_654_435_761).wrapping_add(seed) ^ n >> 7).to_le_bytes()).collect()
        })
    })[kind]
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

    fn put(&self, name: &str, data: &[u8], time: u64, mode: u32) {
        let path = self.path(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, data).unwrap();
        fs::File::open(&path).unwrap().set_modified(UNIX_EPOCH + Duration::from_secs(time)).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(mode)).unwrap();
    }

    fn run(&self, options: &[&str], way: Way) -> Output {
        let (mut src, mut dst) = (format!("{}/", self.path("src").display()), format!("{}/", self.path("dst").display()));
        match way {
            Way::Push => dst.insert_str(0, "host:"),
            Way::Pull => src.insert_str(0, "host:"),
            Way::Local => {}
        }
        let mut command = Command::new(support::xs_rs());
        command.args(["-a", "--no-compress", "--stats", "--dedup"]).args(options).args([src, dst]);
        command.env("XSYNC_CONFIG", "").env("XSYNC_RSH", support::fakessh()).env("XSYNC_REMOTE_PATH", support::xs_rs());
        command.env("PATH", "/usr/bin:/bin").env("HOME", self.root.path());
        command.stdin(Stdio::null()).output().unwrap()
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
fn files_that_are_the_same_are_sent_once() {
    for way in WAYS {
        for jobs in ["-j1", "-j8"] {
            let lab = Lab::new();
            for n in 0..12 {
                lab.put(&format!("src/{}/{n}", n % 5), content(0), 1_600_000_000 + n, 0o640 | (n as u32 % 8));
            }
            lab.put("src/alone", content(1), 1_600_000_000, 0o644);
            assert_eq!(lab.sent(&[jobs], way), 2 * SIZE, "{way:?} {jobs}");
            for n in 0..12 {
                let path = lab.path(&format!("dst/{}/{n}", n % 5));
                assert!(fs::read(&path).unwrap() == content(0), "{way:?} {n}");
                let meta = path.metadata().unwrap();
                assert_eq!((meta.mtime(), meta.mode() & 0o777), (1_600_000_000 + n as i64, 0o640 | (n as u32 % 8)));
                assert_eq!(meta.nlink(), 1, "each is a file of its own");
            }
            assert!(fs::read(lab.path("dst/alone")).unwrap() == content(1));
            assert_eq!(lab.sent(&[jobs], way), 0, "nothing is left to do");
            assert_eq!(lab.sent(&["--no-dedup", "--ignore-times", "--whole-file", jobs], way), 13 * SIZE);
        }
    }
}

/// Where a file's bytes are on the disk.
#[cfg(target_os = "macos")]
fn on_disk(path: &std::path::Path) -> i64 {
    use std::os::fd::AsRawFd;
    let file = fs::File::open(path).unwrap();
    file.sync_all().unwrap();
    let mut at = libc::log2phys { l2p_flags: 0, l2p_contigbytes: 4096, l2p_devoffset: 0 };
    // SAFETY: the descriptor is open, and `at` is what this command reads and fills in.
    assert_eq!(unsafe { libc::fcntl(file.as_raw_fd(), libc::F_LOG2PHYS_EXT, &mut at) }, 0);
    at.l2p_devoffset
}

#[cfg(target_os = "macos")]
#[test]
fn the_copies_share_their_storage() {
    for way in WAYS {
        let lab = Lab::new();
        lab.put("src/a", content(0), 1_600_000_000, 0o644);
        lab.put("src/b", content(0), 1_600_000_000, 0o600);
        lab.sent(&[], way);
        assert_eq!(on_disk(&lab.path("dst/a")), on_disk(&lab.path("dst/b")), "{way:?}");
    }
}

/// The same size, start, middle and end, which is all that is looked at before the whole.
#[test]
fn files_that_only_look_the_same_are_each_sent() {
    for way in WAYS {
        let lab = Lab::new();
        let mut other = content(0).to_vec();
        other[1_000_000] ^= 1;
        lab.put("src/a", content(0), 1_600_000_000, 0o644);
        lab.put("src/b", &other, 1_600_000_000, 0o644);
        lab.put("src/c", content(0), 1_600_000_000, 0o644);
        lab.put("src/d", &other[..other.len() - 1], 1_600_000_000, 0o644);
        lab.sent(&["-j4"], way);
        assert!(fs::read(lab.path("dst/a")).unwrap() == content(0) && fs::read(lab.path("dst/c")).unwrap() == content(0));
        assert!(
            fs::read(lab.path("dst/b")).unwrap() == other && fs::read(lab.path("dst/d")).unwrap() == other[..other.len() - 1]
        );
    }
}

#[test]
fn when_the_first_cannot_be_written_the_next_is_sent() {
    // SAFETY: a system call without arguments.
    if unsafe { libc::geteuid() } == 0 {
        return;
    }
    for way in WAYS {
        let lab = Lab::new();
        lab.put("src/a/1", content(0), 1_600_000_000, 0o644);
        lab.put("src/b/2", content(0), 1_600_000_000, 0o644);
        lab.put("src/c/3", content(0), 1_600_000_000, 0o644);
        // Without -p it stays as it is.
        fs::create_dir(lab.path("dst/a")).unwrap();
        fs::set_permissions(lab.path("dst/a"), fs::Permissions::from_mode(0o555)).unwrap();
        let output = lab.run(&["--no-perms", "-j1"], way);
        fs::set_permissions(lab.path("dst/a"), fs::Permissions::from_mode(0o755)).unwrap();
        assert!(matches!(output.status.code(), Some(0 | 23)), "{way:?}: {output:?}");
        assert!(fs::read(lab.path("dst/b/2")).unwrap() == content(0) && fs::read(lab.path("dst/c/3")).unwrap() == content(0));
    }
}

#[test]
fn other_options_keep_their_meaning() {
    for way in WAYS {
        // Hard links stay links, and a file that is there already is replaced.
        let lab = Lab::new();
        lab.put("src/a", content(0), 1_600_000_000, 0o644);
        fs::hard_link(lab.path("src/a"), lab.path("src/link")).unwrap();
        lab.put("src/b", content(0), 1_600_000_000, 0o644);
        lab.put("dst/b", b"old", 1_500_000_000, 0o600);
        lab.sent(&["-H", "-b", "--partial", "--fsync"], way);
        let ino = |name: &str| lab.path(name).metadata().unwrap().ino();
        assert!(ino("dst/a") == ino("dst/link") && ino("dst/a") != ino("dst/b"));
        assert!(fs::read(lab.path("dst/b")).unwrap() == content(0));
        assert_eq!(fs::read(lab.path("dst/b~")).unwrap(), b"old");

        // The first may leave the source before the next is compared with it.
        let lab = Lab::new();
        for name in ["a", "b", "c"] {
            lab.put(&format!("src/{name}"), content(0), 1_600_000_000, 0o644);
        }
        lab.sent(&["--remove-source-files"], way);
        for name in ["a", "b", "c"] {
            assert!(fs::read(lab.path(&format!("dst/{name}"))).unwrap() == content(0));
            assert!(!lab.path(&format!("src/{name}")).exists());
        }

        let lab = Lab::new();
        lab.put("src/a", content(0), 1_600_000_000, 0o644);
        lab.put("src/b", content(0), 1_600_000_000, 0o644);
        assert!(lab.run(&["-n"], way).status.success());
        assert_eq!(fs::read_dir(lab.path("dst")).unwrap().count(), 0);
        for option in ["--inplace", "--sparse", "--delay-updates", "--no-clone", "--append"] {
            let output = lab.run(&[option], way);
            let said = String::from_utf8_lossy(&output.stderr);
            assert!(!output.status.success() && said.contains("--dedup does not work with"), "{option}: {said}");
        }
    }
}
