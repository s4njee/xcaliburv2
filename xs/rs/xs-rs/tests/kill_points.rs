//! Either side, or both, are killed at a random moment, and the next run of the same command must finish
//! the copy: everything as in the source, and nothing left behind (Q-07). As with rsync, a receiver
//! that is killed cannot remove the temporary file it was writing, `.NAME.XXXXXX`, and a later run
//! removes that only with `--delete`: xs does not guess that such a name is its own.
//!
//! `XS_KILL_ROUNDS` sets how many times (200 for the story's count) and `XS_KILL_SEED` where the
//! random numbers start; a failure names its round.

use std::collections::BTreeMap;
use std::fs::{self, Permissions};
use std::hash::Hasher;
use std::os::unix::fs::{symlink, MetadataExt, PermissionsExt};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant, SystemTime};

mod support;

/// xorshift, so a round can be repeated.
struct Random(u64);

impl Random {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn below(&mut self, limit: u64) -> u64 {
        self.next() % limit
    }

    fn bytes(&mut self, size: usize) -> Vec<u8> {
        (0..size.div_ceil(8)).flat_map(|_| self.next().to_le_bytes()).take(size).collect()
    }
}

/// Files are from an earlier day: a file cut short in the second its source was made would be
/// taken as unchanged, with rsync too.
fn write(path: &Path, bytes: &[u8]) {
    write_at(path, bytes, 1_700_000_000);
}

fn write_at(path: &Path, bytes: &[u8], seconds: u64) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, bytes).unwrap();
    let time = SystemTime::UNIX_EPOCH + Duration::from_secs(seconds);
    fs::File::options().write(true).open(path).unwrap().set_modified(time).unwrap();
}

/// A source, and a destination that has some of it, some of it older, and what must go.
fn trees(root: &Path, random: &mut Random) {
    let (source, dest) = (root.join("source"), root.join("dest"));
    for folder in 0..6 {
        for file in 0..20 {
            let name = format!("d{folder}/s{}/f{file}", file % 3);
            let bytes = {
                let size = random.below(6000) as usize;
                random.bytes(size)
            };
            write(&source.join(&name), &bytes);
            match random.below(4) {
                0 => write(&dest.join(&name), &bytes),
                1 => write_at(&dest.join(&name), b"older", 1_600_000_000),
                _ => {}
            }
        }
        write(&dest.join(format!("gone{folder}/deep/file")), b"goes");
    }
    let mut large = random.bytes(5 << 20);
    write(&source.join("large"), &large);
    write(&source.join("changed"), &large);
    large[1 << 20] ^= 1;
    large.truncate(4 << 20);
    write_at(&dest.join("changed"), &large, 1_600_000_000);
    fs::hard_link(source.join("large"), source.join("linked")).unwrap();
    symlink("large", source.join("link")).unwrap();
    // A folder becomes a file, and a file a folder.
    write(&source.join("was-folder"), b"now a file");
    write(&dest.join("was-folder/inside"), b"old");
    write(&source.join("was-file/inside"), b"new");
    write(&dest.join("was-file"), b"old");
    fs::set_permissions(source.join("d1/s1"), Permissions::from_mode(0o555)).unwrap();
}

/// Every name with its type, mode, time, link target, contents and the names sharing its inode.
fn snapshot(root: &Path) -> BTreeMap<PathBuf, String> {
    fn walk(root: &Path, dir: &Path, found: &mut BTreeMap<PathBuf, String>, inodes: &mut BTreeMap<u64, PathBuf>) {
        let mut entries: Vec<PathBuf> = fs::read_dir(dir).unwrap().map(|entry| entry.unwrap().path()).collect();
        entries.sort();
        for path in entries {
            let meta = fs::symlink_metadata(&path).unwrap();
            let rel = path.strip_prefix(root).unwrap().to_path_buf();
            let first = inodes.entry(meta.ino()).or_insert_with(|| rel.clone()).clone();
            let what = if meta.is_symlink() {
                format!("link to {}", fs::read_link(&path).unwrap().display())
            } else if meta.is_dir() {
                format!("folder {:o} {}", meta.mode() & 0o7777, meta.mtime())
            } else {
                let mut sum = std::hash::DefaultHasher::new();
                sum.write(&fs::read(&path).unwrap());
                let sum = sum.finish();
                format!(
                    "file {:o} {}.{} {} {sum:x} as {}",
                    meta.mode() & 0o7777,
                    meta.mtime(),
                    meta.mtime_nsec(),
                    meta.len(),
                    first.display()
                )
            };
            found.insert(rel, what);
            if meta.is_dir() {
                walk(root, &path, found, inodes);
            }
        }
    }
    let mut found = BTreeMap::new();
    walk(root, root, &mut found, &mut BTreeMap::new());
    found
}

/// What the destination has that is not as in the source, but for the names it had `before`.
fn differences(root: &Path, before: &BTreeMap<PathBuf, String>) -> String {
    let (want, got) = (snapshot(&root.join("source")), snapshot(&root.join("dest")));
    let extra = got.keys().filter(|name| !want.contains_key(*name) && !before.contains_key(*name));
    let differ = want.keys().chain(extra).filter(|name| want.get(*name) != got.get(*name));
    differ.map(|name| format!("  {}: {:?}, not {:?}\n", name.display(), got.get(name), want.get(name))).collect()
}

fn command(root: &Path, way: &str, options: &[&str]) -> Command {
    let mut command = Command::new(support::xs_rs());
    let host = |on: bool| if on { "host:" } else { "" };
    command.arg("-e").arg(support::fakessh()).arg(format!("--rsync-path={}", support::xs_rs().display()));
    command.args(["-aH", "--no-fallback", "--no-clone", "--no-progress"]).args(options);
    command.arg(format!("{}{}/source/", host(way == "pull"), root.display()));
    command.arg(format!("{}{}/dest/", host(way == "push"), root.display()));
    command.env("XSYNC_CONFIG", "").stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::piped());
    command
}

/// The running xs programs in the client's process group: the client first.
fn programs(group: u32) -> Vec<i32> {
    let list = Command::new("ps").args(["-A", "-o", "pid=,pgid=,command="]).output().unwrap();
    let mut found = Vec::new();
    for line in String::from_utf8_lossy(&list.stdout).lines() {
        let mut words = line.split_whitespace();
        let (Some(pid), Some(of)) = (words.next(), words.next()) else { continue };
        let program = words.next().unwrap_or("");
        if of == group.to_string() && program == support::xs_rs().to_str().unwrap() {
            found.push(pid.parse().unwrap());
        }
    }
    found.sort_by_key(|&pid: &i32| pid != group as i32);
    found
}

fn signal(pid: i32, signal: i32) {
    // A program that has ended is no error.
    unsafe { libc::kill(pid, signal) };
}

/// Whether a line of `differences` is a temporary file of xs's: `.NAME.` and six letters or digits.
fn is_temporary(line: &str) -> bool {
    let name = line.trim().split(": ").next().unwrap().rsplit('/').next().unwrap();
    let end = name.strip_prefix('.').and_then(|name| name.rsplit_once('.'));
    line.ends_with("not None")
        && end.is_some_and(|(_, end)| end.len() == 6 && end.bytes().all(|byte| byte.is_ascii_alphanumeric()))
}

#[test]
fn a_run_after_a_kill_finishes_the_copy() {
    let setting = |name: &str, or: u64| std::env::var(name).ok().map_or(or, |value| value.parse().unwrap());
    let (rounds, seed) = (setting("XS_KILL_ROUNDS", 24), setting("XS_KILL_SEED", 1));
    let ways = ["local", "push", "pull"];
    let sets: [&[&str]; 8] = [
        &["--force"],
        &["--force", "--partial-dir=.kept"],
        &["--delete"],
        &["--delete", "--partial"],
        &["--delete", "--inplace"],
        &["--delete", "--delay-updates"],
        &["--delete", "--no-atomic"],
        &["--delete", "-j1", "-z"],
    ];
    let mut killed = [0; 3];
    let mut temporary = 0;
    let mut took: BTreeMap<(usize, usize), Duration> = BTreeMap::new();
    let mut failures = Vec::new();
    for round in seed..seed + rounds {
        let (way, set) = ((round % 3) as usize, (round / 3 % 8) as usize);
        let mut random = Random(round.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1);
        // How long a whole run takes, so that the kills fall all over it.
        let whole = *took.entry((way, set)).or_insert_with(|| {
            let root = tempfile::tempdir().unwrap();
            trees(root.path(), &mut Random(5));
            let before = snapshot(&root.path().join("dest"));
            let start = Instant::now();
            let done = command(root.path(), ways[way], sets[set]).output().unwrap();
            assert!(done.status.success(), "{}", String::from_utf8_lossy(&done.stderr));
            let took = start.elapsed();
            assert_eq!(differences(root.path(), &before), "");
            took
        });
        let root = tempfile::tempdir().unwrap();
        trees(root.path(), &mut random);
        let before = if sets[set].contains(&"--delete") { BTreeMap::new() } else { snapshot(&root.path().join("dest")) };
        let label = format!("round {round}, {} {:?}", ways[way], sets[set]);
        let mut child = command(root.path(), ways[way], sets[set]).process_group(0).spawn().unwrap();
        std::thread::sleep(whole.mul_f64(random.below(1000) as f64 / 1000.0));
        // Stopped first, as finding the programs takes a while.
        let group = -(child.id() as i32);
        signal(group, libc::SIGSTOP);
        let running = programs(child.id());
        let hit = random.below(3);
        match (hit, &running[..]) {
            (0, [client, ..]) => {
                signal(*client, libc::SIGKILL);
                killed[0] += 1;
            }
            (1, [_, others @ ..]) if !others.is_empty() => {
                others.iter().for_each(|&other| signal(other, libc::SIGKILL));
                killed[1] += 1;
            }
            (_, [_, ..]) => {
                signal(group, libc::SIGKILL);
                killed[2] += 1;
            }
            _ => {}
        }
        signal(group, libc::SIGCONT);
        // The side that is left notices, and ends.
        let end = Instant::now() + Duration::from_secs(30);
        child.wait().unwrap();
        while !programs(child.id()).is_empty() {
            assert!(Instant::now() < end, "{label}: the other side is still running");
            std::thread::sleep(Duration::from_millis(20));
        }
        let again = command(root.path(), ways[way], sets[set]).output().unwrap();
        let error = String::from_utf8_lossy(&again.stderr).into_owned();
        let receiver_killed = if ways[way] == "pull" { hit != 1 } else { hit != 0 };
        let stays = |line: &&str| receiver_killed && !before.is_empty() && is_temporary(line);
        let differ = differences(root.path(), &before);
        let left = differ.lines().filter(stays).count();
        let differ: Vec<&str> = differ.lines().filter(|line| !stays(line)).collect();
        temporary += left;
        if !again.status.success() || !differ.is_empty() {
            failures.push(format!("{label}: exit {:?} {error}\n{}", again.status.code(), differ.join("\n")));
        }
        // tempfile cannot empty a folder it may not write to.
        for tree in ["source", "dest"] {
            let _ = fs::set_permissions(root.path().join(tree).join("d1/s1"), Permissions::from_mode(0o755));
        }
    }
    eprintln!("{temporary} temporary files stayed, without --delete");
    eprintln!("killed the client {} times, the other side {} times and both {} times", killed[0], killed[1], killed[2]);
    assert!(failures.is_empty(), "{} of {rounds} rounds:\n{}", failures.len(), failures.join("\n"));
}
