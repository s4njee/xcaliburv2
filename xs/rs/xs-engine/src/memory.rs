//! One memory budget for each end's buffers (HW-H9.1): `--memory`, or a share of what is free.
//!
//! Every queue shrinks by the same factor, so that none of them starves the others. What a
//! correct copy has to remember (hard-linked names, the times of directories) is not a buffer
//! and is not limited here.

/// With this much or more, every queue has its full size.
const FULL: u64 = 128 << 20;
/// What a transfer takes besides its queues: the program, its threads and their own buffers.
const BASE: u64 = 16 << 20;
/// `--memory` below this could not be kept to.
pub const MIN: u64 = 32 << 20;

/// How large each queue may grow, in bytes unless it says entries.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Sizes {
    /// A sender's listings and data waiting for the connection (`Conn::MAX_Q`, `remote.cpp:254`).
    pub outbox: usize,
    /// What the data streams' queues hold together. Each has a writer of its own, and a queue
    /// only has to cover the time its reader takes to come back with more.
    pub data_queues: usize,
    /// Leave work available for a new lane during the trial. On a slower link a
    /// full 48 MiB queue can keep the first lane busy for the rest of the file.
    pub adaptive_queue: usize,
    /// What the receiver holds queued for its workers (`remote.cpp:2705`).
    pub receive_queue: usize,
    /// Past this much queued data, even the workers that prefer listings write files first
    /// (`q1_soft_limit`, `remote.cpp:2707`).
    pub writes_first: usize,
    /// The walk lists no further while the listings sent and not yet finished hold this many
    /// entries. A listing is finished once its NEED has come back and every file it asked for
    /// has been read, which is when both ends free it: without a bound the walk runs a whole
    /// tree ahead of a slow link or disk, and both ends hold every listing at once. With
    /// nothing listed, one listing goes out whatever its size.
    pub walk_window: usize,
    /// The reader stops taking frames while listings holding more entries than this wait to be
    /// compared (about 11 MB of parsed entries), unless some directory is waiting for files.
    /// The sender walks far faster than a receiver compares, so without a bound a whole tree's
    /// listings sit parsed in memory at once; TCP carries the wait back to the sender. One
    /// listing is always taken whatever its size.
    ///
    /// The exception matters. While files are owed, the DATA that brings them comes through
    /// the same reader, and holding it back keeps every directory that waits for it, each far
    /// larger than its parsed listing: on the Pi stand-in a 400k-file copy peaked at 185-221
    /// MiB with the reader held, against 153-168 without. With nothing owed (a no-op, an
    /// update of a few files) the backlog is all comparing, and the bound took a no-op of the
    /// same tree from 92-107 MiB to 13-14.
    pub listed: usize,
}

impl Sizes {
    const ALL: Self = Self {
        outbox: 48 << 20,
        data_queues: 24 << 20,
        adaptive_queue: 8 << 20,
        receive_queue: 16 << 20,
        writes_first: 4 << 20,
        walk_window: 32 << 10,
        listed: 32 << 10,
    };

    /// For `--memory`'s value; 0 takes a quarter of what is available.
    pub fn of(memory: u64) -> Self {
        match memory {
            0 => available().map_or(Self::ALL, |bytes| Self::within((bytes / 4).max(MIN))),
            memory => Self::within(memory),
        }
    }

    fn within(memory: u64) -> Self {
        let room = memory.clamp(MIN, FULL) - BASE;
        let share = |full: usize| (full as u64 * room / (FULL - BASE)) as usize;
        let all = Self::ALL;
        Self {
            outbox: share(all.outbox),
            data_queues: share(all.data_queues),
            adaptive_queue: share(all.adaptive_queue),
            receive_queue: share(all.receive_queue),
            writes_first: share(all.writes_first),
            walk_window: share(all.walk_window),
            listed: share(all.listed),
        }
    }
}

/// Memory this process can still take without swapping: the system's, or its cgroup's if less.
#[cfg(target_os = "linux")]
fn available() -> Option<u64> {
    let system = mem_available(&std::fs::read_to_string("/proc/meminfo").ok()?)?;
    let groups = std::fs::read_to_string("/proc/self/cgroup").unwrap_or_default();
    let group = cgroup_available(&groups, std::path::Path::new("/sys/fs/cgroup"));
    Some(group.map_or(system, |bytes| bytes.min(system)))
}

/// What the tightest memory limit above a process leaves it: `groups` is its `/proc/self/cgroup`,
/// and `root` where cgroups are mounted. In a container the path can be one of the host's, which
/// is not there; its own limit is then at the root of what it sees.
#[cfg(any(target_os = "linux", test))]
fn cgroup_available(groups: &str, root: &std::path::Path) -> Option<u64> {
    groups
        .lines()
        .filter_map(|line| {
            let mut fields = line.splitn(3, ':').skip(1);
            let (controllers, path) = (fields.next()?, fields.next()?.trim_start_matches('/'));
            // Version 2 has one line, `0::/path`. Past `memory.high` the kernel slows a group down.
            // Version 1 has a tree for memory; "no limit" there is a number near 2^63.
            let (root, limits, used, cache): (_, &[&str], _, _) = if controllers.is_empty() {
                (root.to_path_buf(), &["memory.max", "memory.high"], "memory.current", "inactive_file ")
            } else if controllers.split(',').any(|name| name == "memory") {
                (root.join("memory"), &["memory.limit_in_bytes"], "memory.usage_in_bytes", "total_inactive_file ")
            } else {
                return None;
            };
            let left = |dir: &std::path::Path| {
                let read = |name: &str| std::fs::read_to_string(dir.join(name)).ok()?.trim().parse::<u64>().ok();
                let limit = limits.iter().filter_map(|name| read(name)).min().filter(|&bytes| bytes < 1 << 60)?;
                // The page cache counts as used, but the kernel gives it back.
                let stat = std::fs::read_to_string(dir.join("memory.stat")).unwrap_or_default();
                Some(limit.saturating_sub(read(used)?.saturating_sub(stat_value(&stat, cache).unwrap_or(0))))
            };
            // A limit on any group above applies too.
            root.join(path).ancestors().take_while(|dir| dir.starts_with(&root)).filter_map(left).min()
        })
        .min()
}

/// macOS compresses and gives back memory on demand, so only its size says much.
#[cfg(target_os = "macos")]
fn available() -> Option<u64> {
    let mut bytes = 0u64;
    let mut size = std::mem::size_of::<u64>();
    let read = unsafe { libc::sysctlbyname(c"hw.memsize".as_ptr(), (&raw mut bytes).cast(), &mut size, std::ptr::null_mut(), 0) };
    (read == 0).then_some(bytes / 2)
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn available() -> Option<u64> {
    None
}

#[cfg(any(target_os = "linux", test))]
fn mem_available(meminfo: &str) -> Option<u64> {
    let line = meminfo.lines().find_map(|line| line.strip_prefix("MemAvailable:"))?;
    line.trim().strip_suffix("kB")?.trim().parse::<u64>().ok().map(|kib| kib << 10)
}

#[cfg(any(target_os = "linux", test))]
fn stat_value(stat: &str, name: &str) -> Option<u64> {
    stat.lines().find_map(|line| line.strip_prefix(name))?.trim().parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn queues_shrink_together_and_never_vanish() {
        assert_eq!(Sizes::of(FULL), Sizes::ALL);
        assert_eq!(Sizes::of(u64::MAX), Sizes::ALL);
        let half = Sizes::of(BASE + (FULL - BASE) / 2);
        assert_eq!((half.outbox, half.receive_queue, half.walk_window), (24 << 20, 8 << 20, 16 << 10));
        let least = Sizes::of(1);
        assert_eq!(least, Sizes::of(MIN));
        assert!(least.outbox > 4 << 20 && least.receive_queue > 2 << 20 && least.listed > 4 << 10);
    }

    #[test]
    fn the_system_files_are_read() {
        assert_eq!(mem_available("MemTotal:  8 kB\nMemAvailable:     409600 kB\nBuffers: 1 kB\n"), Some(400 << 20));
        assert_eq!(mem_available("MemTotal:  8 kB\n"), None);
        assert_eq!(stat_value("anon 5\nactive_file 6\ninactive_file 4096\n", "inactive_file "), Some(4096));
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        assert!(available().unwrap() > 0);
    }

    #[test]
    fn a_containers_limit_is_what_is_left_of_it() {
        const MIB: u64 = 1 << 20;
        let lab = tempfile::tempdir().unwrap();
        let put = |name: &str, value: String| {
            let path = lab.path().join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, value).unwrap();
        };
        let left = |groups: &str| cgroup_available(groups, lab.path());

        // Version 2: a limit on the slice above, and 100 of the 300 MiB in use are cache.
        put("a.slice/memory.max", format!("{}\n", 400 * MIB));
        put("a.slice/memory.high", "max\n".into());
        put("a.slice/memory.current", format!("{}\n", 300 * MIB));
        put("a.slice/memory.stat", format!("anon 1\ninactive_file {}\n", 100 * MIB));
        put("a.slice/b.scope/memory.max", "max\n".into());
        put("a.slice/b.scope/memory.current", format!("{}\n", 50 * MIB));
        assert_eq!(left("0::/a.slice/b.scope\n"), Some(200 * MIB));
        assert_eq!(left("0::/\n"), None);
        put("a.slice/b.scope/memory.high", format!("{}\n", 150 * MIB));
        assert_eq!(left("0::/a.slice/b.scope\n"), Some(100 * MIB));

        // Version 1 in a container: the path is the host's, and the limit is at the root.
        put("memory/memory.limit_in_bytes", format!("{}\n", 400 * MIB));
        put("memory/memory.usage_in_bytes", format!("{}\n", 390 * MIB));
        put("memory/memory.stat", format!("inactive_file 1\ntotal_inactive_file {}\n", 40 * MIB));
        assert_eq!(left("5:cpu,cpuacct:/docker/c\n4:memory:/docker/c\n0::/\n"), Some(50 * MIB));
        put("memory/memory.limit_in_bytes", "9223372036854771712\n".into());
        assert_eq!(left("4:memory:/docker/c\n"), None);
    }
}
