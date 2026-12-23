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
    let meminfo = std::fs::read_to_string("/proc/meminfo").ok()?;
    let system = mem_available(&meminfo)?;
    let groups = std::fs::read_to_string("/proc/self/cgroup").unwrap_or_default();
    // Version 2's one line is `0::/path`. A limit on any group above applies too.
    let path = groups.lines().find_map(|line| line.strip_prefix("0::/")).unwrap_or_default();
    let mut dir = std::path::Path::new("/sys/fs/cgroup").join(path);
    let mut least = system;
    while dir.starts_with("/sys/fs/cgroup") {
        let read = |name: &str| std::fs::read_to_string(dir.join(name)).ok()?.trim().parse::<u64>().ok();
        if let (Some(max), Some(used)) = (read("memory.max"), read("memory.current")) {
            // The page cache counts as used, but the kernel gives it back.
            let cache = std::fs::read_to_string(dir.join("memory.stat")).ok().and_then(|stat| inactive_file(&stat));
            least = least.min(max.saturating_sub(used.saturating_sub(cache.unwrap_or(0))));
        }
        dir.pop();
    }
    Some(least)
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
fn inactive_file(stat: &str) -> Option<u64> {
    stat.lines().find_map(|line| line.strip_prefix("inactive_file "))?.trim().parse().ok()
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
        assert_eq!(inactive_file("anon 5\nactive_file 6\ninactive_file 4096\n"), Some(4096));
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        assert!(available().unwrap() > 0);
    }
}
