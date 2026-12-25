//! rsync's options for the connection and for the delta (P2-7, P2-8).

mod support;

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::{Command, Output};

struct Lab(tempfile::TempDir);

impl Lab {
    /// A program named ssh that notes its arguments, then runs the command here.
    fn new() -> Self {
        let lab = Lab(tempfile::tempdir().unwrap());
        for dir in ["src", "dst", "bin"] {
            fs::create_dir(lab.path(dir)).unwrap();
        }
        let script = format!("#!/bin/sh\nfor a; do case $a in -G) exit 1;; esac; done\necho \"$@\" >> '{}'\nwhile [ \"$1\" != host ]; do shift; done\nshift\nexec sh -c \"$*\"\n", lab.path("asked").display());
        fs::write(lab.path("bin/ssh"), script).unwrap();
        fs::set_permissions(lab.path("bin/ssh"), fs::Permissions::from_mode(0o755)).unwrap();
        lab
    }

    fn path(&self, name: &str) -> PathBuf {
        self.0.path().join(name)
    }

    fn run(&self, args: &[&str], push: bool) -> Output {
        let (src, dst) = (format!("{}/", self.path("src").display()), format!("{}/", self.path("dst").display()));
        let (from, to) = if push { (src, format!("host:{dst}")) } else { (format!("host:{src}"), dst) };
        let mut command = Command::new(support::xs_rs());
        command.env("PATH", format!("{}:{}", self.path("bin").display(), std::env::var("PATH").unwrap()));
        command.env_remove("XSYNC_RSH").env_remove("RSYNC_RSH").env("XSYNC_CONFIG", "").env("XSYNC_FALLBACK", "0");
        command.arg(format!("--rsync-path={}", support::xs_rs().display())).arg("-a").args(args).args([from, to]);
        command.output().unwrap()
    }

    fn asked(&self) -> String {
        fs::read_to_string(self.path("asked")).unwrap()
    }
}

#[test]
fn ssh_gets_the_port_the_address_family_and_the_time_to_wait() {
    let lab = Lab::new();
    fs::write(lab.path("src/file"), "content").unwrap();
    let output = lab.run(&["-4", "--port=2222", "--contimeout", "7"], true);
    assert!(output.status.success(), "{output:?}");
    assert!(lab.path("dst/file").exists());
    assert!(lab.asked().contains("-4 -p2222 -oConnectTimeout=7 "), "{}", lab.asked());
    let output = lab.run(&["--ipv6"], false);
    assert!(output.status.success() && lab.asked().lines().last().unwrap().contains("-6 "), "{output:?} {}", lab.asked());
}

#[test]
fn a_smaller_block_finds_more_of_a_changed_file() {
    let mut old: Vec<u8> = (0..4_000_000u32).flat_map(|n| (n.wrapping_mul(2_654_435_761) ^ n >> 7).to_le_bytes()).collect();
    for push in [true, false] {
        let sent = ["--block-size=1K", "-B256K"].map(|size| {
            let lab = Lab::new();
            fs::write(lab.path("dst/file"), &old).unwrap();
            for at in (0..old.len()).step_by(1 << 20) {
                old[at] ^= 1;
            }
            fs::write(lab.path("src/file"), &old).unwrap();
            let output = lab.run(
                &["--stats", "--ignore-times", "--no-whole-file", "--no-compress", "--checksum-choice=xxh3,xxh128", size],
                push,
            );
            assert!(output.status.success(), "{output:?}");
            assert!(fs::read(lab.path("dst/file")).unwrap() == old);
            let said = String::from_utf8(output.stdout).unwrap();
            let line = said.lines().find(|line| line.starts_with("Literal data:")).unwrap_or_else(|| panic!("{said}"));
            line.chars().filter(char::is_ascii_digit).collect::<String>().parse::<u64>().unwrap()
        });
        assert!(sent[0] * 20 < sent[1], "push {push}: {sent:?}");
    }
}

#[test]
fn a_new_file_is_compared_with_one_of_a_similar_name() {
    let old: Vec<u8> = (0..1_000_000u32).flat_map(|n| (n.wrapping_mul(2_654_435_761) ^ n >> 7).to_le_bytes()).collect();
    let mut new = old.clone();
    new.extend(b"one more line\n");
    for push in [true, false] {
        for (option, most) in [("-y", 100_000), ("--no-fuzzy", u64::MAX)] {
            let lab = Lab::new();
            fs::write(lab.path("dst/log-2026-11.txt"), &old).unwrap();
            fs::write(lab.path("dst/other"), b"x".repeat(5000)).unwrap();
            fs::write(lab.path("src/log-2026-12.txt"), &new).unwrap();
            let output = lab.run(&["--stats", "-i", "--no-compress", option], push);
            assert!(output.status.success(), "{output:?}");
            assert!(fs::read(lab.path("dst/log-2026-12.txt")).unwrap() == new);
            assert!(fs::read(lab.path("dst/log-2026-11.txt")).unwrap() == old);
            let said = String::from_utf8(output.stdout).unwrap();
            let line = said.lines().find(|line| line.starts_with("Literal data:")).unwrap_or_else(|| panic!("{said}"));
            let sent: u64 = line.chars().filter(char::is_ascii_digit).collect::<String>().parse().unwrap();
            assert!(sent < most && (option == "-y" || sent >= new.len() as u64), "push {push} {option}: {said}");
            assert!(said.contains("+++++++++ log-2026-12.txt"), "{said}");
        }
    }
}

#[test]
fn groups_are_mapped_by_name_and_number() {
    use std::os::unix::fs::MetadataExt;
    let words = |arg: &str| -> Vec<String> {
        let output = Command::new("id").arg(arg).output().unwrap();
        String::from_utf8(output.stdout).unwrap().split_whitespace().map(String::from).collect()
    };
    let lab = Lab::new();
    fs::write(lab.path("src/file"), "content").unwrap();
    let own = fs::metadata(lab.path("src/file")).unwrap().gid();
    let Some(other) = words("-G").into_iter().find(|gid| *gid != own.to_string()) else {
        eprintln!("skipped: this user is in one group only");
        return;
    };
    let other: u32 = other.parse().unwrap();
    for push in [true, false] {
        for (map, options, wanted) in [
            (format!("{own}:{other}"), &[][..], other),
            (format!("0-{own}:{other},*:{own}"), &["--numeric-ids"], other),
            (format!("*:{other}"), &[], other),
            (format!("no-such-*:{other}"), &[], own),
            // Without names every id has an empty one.
            (format!(":{other}"), &["--numeric-ids"], other),
        ] {
            let _ = fs::remove_file(lab.path("dst/file"));
            let map = format!("--groupmap={map}");
            let args: Vec<&str> = std::iter::once(map.as_str()).chain(options.iter().copied()).collect();
            let output = lab.run(&args, push);
            assert!(output.status.success(), "{output:?}");
            assert_eq!(fs::metadata(lab.path("dst/file")).unwrap().gid(), wanted, "push {push} {args:?}");
            // Nothing is left to do.
            let output = lab.run(&[&args[..], &["-i"]].concat(), push);
            assert_eq!(String::from_utf8(output.stdout).unwrap(), "", "push {push} {args:?}");
        }
    }
}

#[test]
fn super_tries_what_only_root_may() {
    // SAFETY: geteuid has no arguments and cannot fail.
    if unsafe { libc::geteuid() } == 0 {
        return;
    }
    for push in [true, false] {
        let lab = Lab::new();
        fs::write(lab.path("src/file"), "content").unwrap();
        let output = lab.run(&["--usermap=*:1", "--super"], push);
        let said = String::from_utf8(output.stderr).unwrap();
        assert!(output.status.code() == Some(23) && said.contains("chown"), "push {push}: {said}");
        let output = lab.run(&["--usermap=*:1", "--no-super"], push);
        assert!(output.status.success(), "push {push}: {output:?}");
    }
}

#[test]
fn a_moved_folder_is_not_sent_again() {
    let content = |seed: u32| -> Vec<u8> {
        (0..400_000u32).flat_map(|n| (n.wrapping_mul(2_654_435_761).wrapping_add(seed) ^ n >> 7).to_le_bytes()).collect()
    };
    for push in [true, false] {
        for (option, most) in [("--detect-renames", 100_000), ("--no-detect-renames", u64::MAX)] {
            let lab = Lab::new();
            fs::create_dir_all(lab.path("src/holiday/2025")).unwrap();
            // Of one size and one time, so that only the names tell them apart.
            let time = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000);
            for n in 0..10 {
                let path = lab.path(&format!("src/holiday/2025/{n}.jpg"));
                fs::write(&path, content(n)).unwrap();
                fs::File::options().write(true).open(&path).unwrap().set_modified(time).unwrap();
            }
            assert!(lab.run(&[], push).status.success());
            fs::create_dir(lab.path("src/photos")).unwrap();
            fs::rename(lab.path("src/holiday/2025"), lab.path("src/photos/summer")).unwrap();
            let output = lab.run(&["--delete", "--stats", "--no-compress", option], push);
            assert!(output.status.success(), "{output:?}");
            for n in 0..10 {
                assert!(fs::read(lab.path(&format!("dst/photos/summer/{n}.jpg"))).unwrap() == content(n));
            }
            assert!(!lab.path("dst/holiday/2025").exists());
            let said = String::from_utf8(output.stdout).unwrap();
            let line = said.lines().find(|line| line.starts_with("Literal data:")).unwrap_or_else(|| panic!("{said}"));
            let sent: u64 = line.chars().filter(char::is_ascii_digit).collect::<String>().parse().unwrap();
            assert!(sent < most && (most < u64::MAX || sent == 16_000_000), "push {push} {option}: {said}");
        }
    }
}

/// Where on the disk the block at `offset` is.
#[cfg(target_os = "macos")]
fn on_disk(path: &std::path::Path, offset: i64) -> i64 {
    use std::os::fd::AsRawFd;
    let file = fs::File::open(path).unwrap();
    file.sync_all().unwrap();
    let mut at = libc::log2phys { l2p_flags: 0, l2p_contigbytes: 4096, l2p_devoffset: offset };
    // SAFETY: the descriptor is open, and `at` is what this command reads and fills in.
    assert_eq!(unsafe { libc::fcntl(file.as_raw_fd(), libc::F_LOG2PHYS_EXT, &mut at) }, 0);
    at.l2p_devoffset
}

/// A file like another in size and time is started from it, and where they differ the content
/// is the sender's and the other keeps its own.
#[test]
fn a_moved_file_shares_its_storage_and_a_changed_one_is_right() {
    let content: Vec<u8> = (0..1_000_000u32).flat_map(|n| (n.wrapping_mul(2_654_435_761) ^ n >> 7).to_le_bytes()).collect();
    let mut changed = content.clone();
    changed[1_500_000..1_600_000].fill(0);
    let time = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000);
    let write = |path: &std::path::Path, content: &[u8]| {
        fs::write(path, content).unwrap();
        fs::File::options().write(true).open(path).unwrap().set_modified(time).unwrap();
    };
    for push in [true, false] {
        for options in [&["--detect-renames"][..], &["--detect-renames", "--sparse"], &["--detect-renames", "--partial"]] {
            let lab = Lab::new();
            write(&lab.path("src/film"), &content);
            assert!(lab.run(&[], push).status.success());
            fs::rename(lab.path("src/film"), lab.path("src/same")).unwrap();
            write(&lab.path("src/other"), &changed);
            let output = lab.run(options, push);
            assert!(output.status.success(), "{options:?}: {output:?}");
            for (name, content) in [("film", &content), ("same", &content), ("other", &changed)] {
                assert!(fs::read(lab.path(&format!("dst/{name}"))).unwrap() == *content, "push {push} {options:?}: {name}");
            }
            let names = fs::read_dir(lab.path("dst")).unwrap().count();
            assert_eq!(names, 3, "nothing is left over");
            #[cfg(target_os = "macos")]
            {
                let shared = |name: &str, offset| {
                    on_disk(&lab.path("dst/film"), offset) == on_disk(&lab.path(&format!("dst/{name}")), offset)
                };
                let clones = !options.contains(&"--sparse");
                assert_eq!((shared("same", 0), shared("other", 0)), (clones, clones), "push {push} {options:?}");
                assert!(!shared("other", 1_540_096));
            }
        }
    }
}
