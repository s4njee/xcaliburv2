//! Threads and memory the codecs may use.
//!
//! The seekable tar.zst writer, large BLAKE3 member hashes and the extraction of small files (at
//! most four threads) use threads. Without limits the writer
//! takes one thread per processor that the process may run on (which
//! already follows a cgroup CPU quota and the CPU affinity mask), and a
//! memory budget of 2 GiB or half the memory limit, whichever is smaller.
//! The memory limit is the cgroup's, or the machine's physical memory
//! when there is no cgroup limit. A frontend that takes `--threads` or
//! `--memory-limit` calls [`set`] before it starts a job.
//!
//! ```
//! use xc_core::resources::{self, Resources};
//! let limits = Resources { threads: Some(2), memory_limit: Some(256 << 20), ..Resources::default() };
//! resources::set(limits);
//! let plan = resources::zstd_plan(19);
//! assert!(plan.threads <= 2);
//! assert!(plan.memory <= 256 << 20);
//! ```

use std::cell::Cell;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

/// Limits on threads and memory. `None` means "decide from the machine".
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Resources {
    /// Compression and hashing workers at most. `Some(0)` is treated like `None`.
    pub threads: Option<usize>,
    /// Bytes the compressor may use across all its threads.
    pub memory_limit: Option<u64>,
    /// How a `.tar.zst` is divided.
    pub frames: Frames,
}

/// How a `.tar.zst` is divided into parts that a reader can decode by themselves.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Frames {
    /// Into frames of a size that suits the level.
    #[default]
    ByLevel,
    /// Into frames of this many bytes, up to 1 GiB. A memory limit can make them smaller.
    Size(usize),
    /// Not at all: one stream, compressed on one thread.
    Whole,
    /// Not at all: one stream, in which zstd looks for repetitions up to 128 MiB back. It is the
    /// smallest, and it can be read only from the start.
    Long,
}

static CURRENT: Mutex<Resources> = Mutex::new(Resources {
    threads: None,
    memory_limit: None,
    frames: Frames::ByLevel,
});

/// Set the limits for jobs started from now on, in this process.
pub fn set(resources: Resources) {
    *CURRENT.lock().unwrap_or_else(|e| e.into_inner()) = resources;
}

thread_local! {
    static SCOPED: Cell<Option<Resources>> = const { Cell::new(None) };
}

/// Run `f` with limits of its own: those of `resources` that are set, and for the others what
/// [`set`] says. They hold for what `f` starts on this thread. Scopes nest.
///
/// # Example
///
/// ```
/// use xc_core::resources::{self, Frames, Resources};
///
/// let gentle = Resources { threads: Some(1), ..Resources::default() };
/// resources::scope(gentle, || {
///     // A job that runs here takes one thread. A scope inside changes only what it sets.
///     let whole = Resources { frames: Frames::Whole, ..Resources::default() };
///     resources::scope(whole, || assert_eq!(resources::get().threads, Some(1)));
/// });
/// assert_eq!(resources::get().threads, None);
/// ```
pub fn scope<T>(resources: Resources, f: impl FnOnce() -> T) -> T {
    struct Restore(Option<Resources>);
    impl Drop for Restore {
        fn drop(&mut self) {
            SCOPED.set(self.0);
        }
    }
    let outside = get();
    let inside = Resources {
        threads: resources.threads.filter(|&n| n > 0).or(outside.threads),
        memory_limit: resources.memory_limit.or(outside.memory_limit),
        frames: match resources.frames {
            Frames::ByLevel => outside.frames,
            frames => frames,
        },
    };
    let _restore = Restore(SCOPED.replace(Some(inside)));
    f()
}

/// The limits of the [`scope`] around this call, else those that [`set`] last set.
pub fn get() -> Resources {
    if let Some(scoped) = SCOPED.get() {
        return scoped;
    }
    *CURRENT.lock().unwrap_or_else(|e| e.into_inner())
}

/// What the machine allows, as [`detect`] found it.
///
/// # Example
///
/// ```
/// use xc_core::resources;
///
/// let machine = resources::detect();
/// println!("{} processors", machine.processors);
/// if let Some(memory) = machine.memory() {
///     println!("{} ({})", resources::binary_size(memory), machine.memory_source());
/// }
/// ```
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Machine {
    /// Processors this process may run on.
    pub processors: usize,
    /// The tightest cgroup memory limit over this process, if any.
    pub cgroup_memory: Option<u64>,
    /// Physical memory, if known.
    pub physical_memory: Option<u64>,
}

impl Machine {
    /// The memory the process may use: the cgroup limit, else physical
    /// memory.
    pub fn memory(&self) -> Option<u64> {
        match (self.cgroup_memory, self.physical_memory) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        }
    }

    /// Where the memory figure comes from, for people: "cgroup limit" or
    /// "physical memory".
    pub fn memory_source(&self) -> &'static str {
        match (self.cgroup_memory, self.physical_memory) {
            (Some(cgroup), Some(physical)) if cgroup >= physical => "physical memory",
            (Some(_), _) => "cgroup limit",
            (None, Some(_)) => "physical memory",
            (None, None) => "no limit found",
        }
    }
}

/// The processors and memory available to this process. Read once.
pub fn detect() -> &'static Machine {
    static MACHINE: OnceLock<Machine> = OnceLock::new();
    MACHINE.get_or_init(|| Machine {
        processors: std::thread::available_parallelism().map_or(1, usize::from),
        cgroup_memory: cgroup_memory(Path::new("/proc/self/cgroup"), Path::new("/sys/fs/cgroup")),
        physical_memory: physical_memory(),
    })
}

#[doc(hidden)]
/// The budget when no `memory_limit` is set: 2 GiB, or half of what the
/// process may use when that is smaller.
pub const DEFAULT_BUDGET: u64 = 2 << 30;

#[doc(hidden)]
/// The default budget on `machine`.
pub fn default_budget(machine: &Machine) -> u64 {
    machine
        .memory()
        .map_or(DEFAULT_BUDGET, |memory| (memory / 2).min(DEFAULT_BUDGET))
}

/// How the seekable zstd writer will run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Plan {
    /// Compression threads.
    pub threads: usize,
    /// Input bytes per frame.
    pub frame_size: usize,
    /// The memory budget the plan was made for.
    pub budget: u64,
    /// The memory the plan expects to use, at most `budget` unless one
    /// thread with the smallest frame needs more.
    pub memory: u64,
}

/// The smallest frame a memory limit can shrink frames to.
const MIN_FRAME: usize = 1 << 20;

/// Memory one zstd compressor holds at `level` for `frame_size` frames:
/// its window and match tables, plus allocator slack. Fitted to peak RSS
/// on incompressible input, the worst case (docs/performance.md). Levels
/// 20 and up size their tables to the window, which a frame bounds.
fn compressor_memory(level: u32, frame_size: usize) -> u64 {
    let window = (frame_size as u64).next_power_of_two();
    let mib = |n: u64| n << 20;
    match level {
        0..=12 => mib(24),
        13..=18 => mib(48).min(12 * window).max(mib(24)),
        19 => mib(64).min(12 * window).max(mib(24)),
        20 => (5 * window / 2).max(mib(24)),
        21 => (5 * window).max(mib(24)),
        _ => (10 * window).max(mib(24)),
    }
}

/// Peak memory of the seekable writer. On one thread it holds the frame
/// it fills, the compressed frame, the compressor, and the rest of xc.
/// With more, frames queue for the threads and wait to be written in
/// order: about four frames, plus for each thread the frame it
/// compresses, its output, and its compressor.
fn memory_for(level: u32, frame_size: usize, threads: usize) -> u64 {
    let frame = frame_size as u64;
    let compressor = compressor_memory(level, frame_size);
    if threads <= 1 {
        2 * frame + compressor + (24 << 20)
    } else {
        4 * frame + threads as u64 * (2 * frame + compressor)
    }
}

/// The plan for a seekable tar.zst at `level` under the limits from
/// [`set`] on this machine.
pub fn zstd_plan(level: u32) -> Plan {
    plan(level, get(), detect())
}

/// Threads that a job may use now.
pub(crate) fn threads() -> usize {
    thread_budget(get(), detect())
}

fn memory_budget(limits: Resources, machine: &Machine) -> u64 {
    limits
        .memory_limit
        .unwrap_or_else(|| default_budget(machine))
}

/// The memory that compression may use.
#[cfg(feature = "experimental-bzip3")]
pub(crate) fn budget() -> u64 {
    memory_budget(get(), detect())
}

/// The memory that reading something may need: the limit if one is set, and all there is if not.
/// Whoever made it chose, so this isn't as strict as the budget.
#[cfg(feature = "experimental-bzip3")]
pub(crate) fn most_memory() -> u64 {
    get()
        .memory_limit
        .or_else(|| detect().memory())
        .unwrap_or(u64::MAX)
}

/// Whether `bytes` are within the memory budget.
pub(crate) fn fits(bytes: u64) -> bool {
    bytes <= memory_budget(get(), detect())
}

/// Threads for work that takes `each` bytes on every thread and `shared` bytes once: as many as the
/// job may use and the memory budget holds, and at least one.
pub(crate) fn threads_for(each: u64, shared: u64) -> usize {
    let room = memory_budget(get(), detect()).saturating_sub(shared) / each.max(1);
    threads()
        .min(usize::try_from(room).unwrap_or(usize::MAX))
        .max(1)
}

fn thread_budget(limits: Resources, machine: &Machine) -> usize {
    limits
        .threads
        .filter(|&n| n > 0)
        .unwrap_or(machine.processors)
        .max(1)
}

const MANIFEST_WORKERS: usize = 4;
// Two working buffers, worker stacks, and room for the tree jobs.
const MANIFEST_RESERVE: u64 = 8 << 20;

#[doc(hidden)]
/// Workers available when member hashing runs without a concurrent compressor.
pub fn manifest_hash_threads() -> usize {
    manifest_threads(get(), detect())
}

fn manifest_threads(limits: Resources, machine: &Machine) -> usize {
    if limits
        .memory_limit
        .unwrap_or_else(|| default_budget(machine))
        < 32 << 20
    {
        return 1;
    }
    thread_budget(limits, machine).min(MANIFEST_WORKERS)
}

#[doc(hidden)]
/// Divide the worker and memory budgets between seekable zstd and member hashes.
pub fn zstd_manifest_plan(level: u32) -> (Plan, usize) {
    manifest_plan(level, get(), detect())
}

fn manifest_plan(level: u32, limits: Resources, machine: &Machine) -> (Plan, usize) {
    let unshared = plan(level, limits, machine);
    let budget = thread_budget(limits, machine);
    let hashing = manifest_threads(limits, machine).min((budget / 2).max(2));
    if hashing < 2 {
        return (unshared, 1);
    }
    let compression = budget.saturating_sub(hashing).max(1).min(unshared.threads);
    let shared = plan(
        level,
        Resources {
            threads: Some(compression),
            memory_limit: Some(unshared.budget.saturating_sub(MANIFEST_RESERVE)),
            ..limits
        },
        machine,
    );
    if shared.frame_size != unshared.frame_size || shared.memory > shared.budget {
        (unshared, 1)
    } else {
        // A one-thread compressor runs on the caller after each synchronous hash update.
        (shared, hashing)
    }
}

#[doc(hidden)]
/// The plan for `level` under `limits` on `machine`.
pub fn plan(level: u32, limits: Resources, machine: &Machine) -> Plan {
    let processors = thread_budget(limits, machine);
    let budget = limits
        .memory_limit
        .unwrap_or_else(|| default_budget(machine));
    let mut frame_size = match limits.frames {
        Frames::Size(size) => size.clamp(1, crate::codec::seekable::MAX_FRAME_SIZE),
        Frames::ByLevel | Frames::Whole | Frames::Long => {
            crate::codec::seekable::frame_size_for(level)
        }
    };
    // Shrink frames, halving, until one thread fits the budget.
    while frame_size > MIN_FRAME && memory_for(level, frame_size, 1) > budget {
        frame_size /= 2;
    }
    let mut threads = processors;
    while threads > 1 && memory_for(level, frame_size, threads) > budget {
        threads -= 1;
    }
    Plan {
        threads,
        frame_size,
        budget,
        memory: memory_for(level, frame_size, threads),
    }
}

impl std::fmt::Display for Plan {
    /// "8 threads, 32 MiB frames, 1.5 GiB budget".
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{} {}, {} frames, {} budget",
            self.threads,
            if self.threads == 1 {
                "thread"
            } else {
                "threads"
            },
            binary_size(self.frame_size as u64),
            binary_size(self.budget)
        )
    }
}

/// "512 MiB", "1.5 GiB", "64 KiB": the shortest exact-enough form.
pub fn binary_size(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KiB", "MiB", "GiB", "TiB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit + 1 < UNITS.len() {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 || value.fract() == 0.0 {
        format!("{value:.0} {}", UNITS[unit])
    } else {
        let text = format!("{value:.1}");
        format!("{} {}", text.trim_end_matches(".0"), UNITS[unit])
    }
}

/// Parse "512M", "1.5G", "2GiB", "1048576" or "64k" into bytes. Units
/// are powers of 1024.
///
/// # Example
///
/// ```
/// use xc_core::resources::{binary_size, parse_size};
///
/// assert_eq!(parse_size("1.5G"), Some(3 << 29));
/// assert_eq!(binary_size(3 << 29), "1.5 GiB");
/// assert_eq!(parse_size("many"), None);
/// ```
pub fn parse_size(text: &str) -> Option<u64> {
    let text = text.trim();
    let split = text
        .find(|c: char| !(c.is_ascii_digit() || c == '.'))
        .unwrap_or(text.len());
    let (number, unit) = text.split_at(split);
    let unit = unit.trim().to_ascii_lowercase();
    let unit = unit
        .strip_suffix("ib")
        .or_else(|| unit.strip_suffix('b'))
        .unwrap_or(&unit);
    let scale: u64 = match unit {
        "" => 1,
        "k" => 1 << 10,
        "m" => 1 << 20,
        "g" => 1 << 30,
        "t" => 1 << 40,
        _ => return None,
    };
    if number.is_empty() {
        return None;
    }
    if let Ok(whole) = number.parse::<u64>() {
        return whole.checked_mul(scale);
    }
    let value: f64 = number.parse().ok()?;
    let bytes = value * scale as f64;
    (bytes.is_finite() && bytes >= 0.0 && bytes < u64::MAX as f64).then_some(bytes as u64)
}

/// The tightest `memory.max` or `memory.high` (cgroup v2), or
/// `memory.limit_in_bytes` (v1), from this process's cgroup up to the
/// root of the hierarchy.
fn cgroup_memory(proc_cgroup: &Path, root: &Path) -> Option<u64> {
    let membership = fs::read_to_string(proc_cgroup).ok()?;
    let mut tightest: Option<u64> = None;
    let mut consider = |limit: Option<u64>| {
        if let Some(limit) = limit {
            tightest = Some(tightest.map_or(limit, |t| t.min(limit)));
        }
    };
    for line in membership.lines() {
        let mut fields = line.splitn(3, ':');
        let (Some(id), Some(controllers), Some(path)) =
            (fields.next(), fields.next(), fields.next())
        else {
            continue;
        };
        let relative = path.trim_start_matches('/');
        if id == "0" && controllers.is_empty() {
            for dir in ancestors(&root.join(relative), root) {
                consider(read_limit(&dir.join("memory.max")));
                consider(read_limit(&dir.join("memory.high")));
            }
        } else if controllers.split(',').any(|c| c == "memory") {
            let v1 = root.join("memory");
            for dir in ancestors(&v1.join(relative), &v1) {
                consider(read_limit(&dir.join("memory.limit_in_bytes")));
            }
        }
    }
    tightest
}

/// `dir` and its parents, up to and including `root`.
fn ancestors(dir: &Path, root: &Path) -> Vec<PathBuf> {
    dir.ancestors()
        .take_while(|path| path.starts_with(root))
        .map(Path::to_path_buf)
        .collect()
}

/// A limit file's value; "max" and v1's "no limit" (near 2^63) are none.
fn read_limit(path: &Path) -> Option<u64> {
    let text = fs::read_to_string(path).ok()?;
    let value: u64 = text.trim().parse().ok()?;
    (value < 1 << 60).then_some(value)
}

fn physical_memory() -> Option<u64> {
    let meminfo = fs::read_to_string("/proc/meminfo").ok()?;
    let line = meminfo.lines().find(|line| line.starts_with("MemTotal:"))?;
    let kib: u64 = line.split_whitespace().nth(1)?.parse().ok()?;
    kib.checked_mul(1024)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn machine(processors: usize, memory: Option<u64>) -> Machine {
        Machine {
            processors,
            cgroup_memory: memory,
            physical_memory: Some(64 << 30),
        }
    }

    #[test]
    fn manifests_share_the_compressor_limits() {
        let machine = machine(8, Some(8 << 30));
        let limits = |threads| Resources {
            threads: Some(threads),
            memory_limit: Some(256 << 20),
            ..Resources::default()
        };
        let (encoder, hashing) = manifest_plan(3, limits(4), &machine);
        assert_eq!((encoder.threads, hashing), (2, 2));
        assert!(encoder.memory + MANIFEST_RESERVE <= 256 << 20);
        assert_eq!(encoder.frame_size, plan(3, limits(4), &machine).frame_size);
        let (encoder, hashing) = manifest_plan(3, limits(2), &machine);
        assert_eq!((encoder.threads, hashing), (1, 2));
        let (encoder, hashing) = manifest_plan(3, limits(1), &machine);
        assert_eq!((encoder.threads, hashing), (1, 1));
        let tight = Resources {
            memory_limit: Some(32 << 20),
            ..limits(4)
        };
        assert_eq!(
            manifest_plan(3, tight, &machine),
            (plan(3, tight, &machine), 1)
        );
    }

    #[test]
    fn a_workstation_keeps_every_core_and_the_full_frames() {
        let plan = plan(3, Resources::default(), &machine(16, None));
        assert_eq!(plan.budget, 2 << 30);
        assert_eq!(plan.frame_size, 16 << 20);
        assert_eq!(plan.threads, 16);
        assert!(plan.memory <= plan.budget);
    }

    #[test]
    fn a_small_container_gets_fewer_threads_within_half_its_limit() {
        for level in [1, 3, 9, 19, 22] {
            let plan = plan(level, Resources::default(), &machine(8, Some(512 << 20)));
            assert_eq!(plan.budget, 256 << 20, "level {level}");
            assert!(plan.memory <= plan.budget, "level {level}: {plan:?}");
            assert!(plan.threads >= 1);
        }
    }

    #[test]
    fn a_tight_limit_shrinks_frames_to_fit() {
        let plan = plan(
            19,
            Resources {
                threads: None,
                memory_limit: Some(64 << 20),
                ..Resources::default()
            },
            &machine(8, None),
        );
        assert!(plan.frame_size < 64 << 20, "{plan:?}");
        assert!(plan.memory <= 64 << 20, "{plan:?}");
    }

    #[test]
    fn explicit_threads_cap_the_processors() {
        let limits = Resources {
            threads: Some(2),
            memory_limit: None,
            ..Resources::default()
        };
        assert_eq!(plan(3, limits, &machine(16, None)).threads, 2);
        let zero = Resources {
            threads: Some(0),
            memory_limit: None,
            ..Resources::default()
        };
        assert_eq!(plan(3, zero, &machine(16, None)).threads, 16);
    }

    #[test]
    fn the_plan_reads_like_the_backlog_example() {
        let plan = Plan {
            threads: 8,
            frame_size: 32 << 20,
            budget: 3 << 29,
            memory: 0,
        };
        assert_eq!(plan.to_string(), "8 threads, 32 MiB frames, 1.5 GiB budget");
    }

    #[test]
    fn sizes_parse_in_powers_of_1024() {
        assert_eq!(parse_size("512M"), Some(512 << 20));
        assert_eq!(parse_size("512MiB"), Some(512 << 20));
        assert_eq!(parse_size("1.5G"), Some(3 << 29));
        assert_eq!(parse_size("64k"), Some(64 << 10));
        assert_eq!(parse_size("4096"), Some(4096));
        assert_eq!(parse_size(" 2 GB "), Some(2 << 30));
        assert_eq!(parse_size("lots"), None);
        assert_eq!(parse_size("12X"), None);
        assert_eq!(parse_size(""), None);
    }

    #[test]
    fn cgroup_limits_are_read_up_the_hierarchy() {
        let root = tempfile::tempdir().unwrap();
        let leaf = root.path().join("a/b");
        fs::create_dir_all(&leaf).unwrap();
        fs::write(root.path().join("a/memory.max"), "536870912\n").unwrap();
        fs::write(leaf.join("memory.max"), "max\n").unwrap();
        fs::write(leaf.join("memory.high"), "max\n").unwrap();
        let proc = root.path().join("cgroup");
        fs::write(&proc, "0::/a/b\n").unwrap();
        assert_eq!(cgroup_memory(&proc, root.path()), Some(512 << 20));

        fs::write(&proc, "0::/\n").unwrap();
        assert_eq!(cgroup_memory(&proc, root.path()), None);

        let v1 = root.path().join("memory/docker/x");
        fs::create_dir_all(&v1).unwrap();
        fs::write(v1.join("memory.limit_in_bytes"), "268435456\n").unwrap();
        fs::write(
            root.path().join("memory/memory.limit_in_bytes"),
            "9223372036854771712\n",
        )
        .unwrap();
        fs::write(&proc, "12:memory:/docker/x\n3:cpu,cpuacct:/docker/x\n").unwrap();
        assert_eq!(cgroup_memory(&proc, root.path()), Some(256 << 20));
    }

    #[test]
    fn frames_have_the_size_that_was_asked_for() {
        let machine = Machine {
            processors: 4,
            cgroup_memory: None,
            physical_memory: Some(16 << 30),
        };
        let with = |size, memory_limit| {
            let limits = Resources {
                memory_limit,
                frames: Frames::Size(size),
                ..Resources::default()
            };
            plan(19, limits, &machine).frame_size
        };
        assert_eq!(with(4 << 20, None), 4 << 20);
        assert_eq!(with(256 << 20, None), 256 << 20);
        assert_eq!(with(256 << 20, Some(256 << 20)), 64 << 20);
        assert_eq!(with(usize::MAX, Some(8 << 30)), 1 << 30);
    }
}
