//! Physical CPU topology and process affinity.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use anyhow::{Context, bail};
#[cfg(target_os = "linux")]
use nix::{
    sched::{CpuSet, sched_getaffinity, sched_setaffinity},
    unistd::Pid,
};

/// One physical core: the logical CPUs (SMT threads) it has, and the L3 cache it shares.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Core {
    /// Cores with the same key share an L3 cache (one CCD on Ryzen).
    pub cache: String,
    pub cpus: Vec<usize>,
}

/// Picks `n` cores and returns their logical CPUs, sorted. Cores sharing an L3 cache are taken
/// together, starting from the cache group with the highest CPU numbers, so that the group CPU 0
/// is in (where the system's own work tends to run) is left alone for as long as possible.
/// `None` when there are fewer than `n` cores.
pub fn choose(cores: &[Core], n: usize) -> Option<Vec<usize>> {
    if n == 0 || cores.len() < n {
        return None;
    }
    let mut groups: BTreeMap<usize, Vec<&Core>> = BTreeMap::new();
    let mut first: BTreeMap<&str, usize> = BTreeMap::new();
    for core in cores {
        let low = *core.cpus.iter().min()?;
        first
            .entry(core.cache.as_str())
            .and_modify(|v| *v = (*v).min(low))
            .or_insert(low);
    }
    for core in cores {
        groups
            .entry(first[core.cache.as_str()])
            .or_default()
            .push(core);
    }
    let mut chosen = Vec::new();
    for group in groups.values_mut().rev() {
        group.sort_by_key(|c| c.cpus.iter().min().copied());
        for core in group.iter() {
            if chosen.len() == n {
                break;
            }
            chosen.push(*core);
        }
    }
    let mut cpus: Vec<usize> = chosen.iter().flat_map(|c| c.cpus.iter().copied()).collect();
    cpus.sort_unstable();
    Some(cpus)
}

/// The cores this process may run on now, from `/sys/devices/system/cpu`.
pub fn cores(allowed: &[usize]) -> anyhow::Result<Vec<Core>> {
    let sys = Path::new("/sys/devices/system/cpu");
    let mut by_core: BTreeMap<String, Core> = BTreeMap::new();
    for &cpu in allowed {
        let dir = sys.join(format!("cpu{cpu}"));
        let read = |rel: &str| fs::read_to_string(dir.join(rel)).map(|s| s.trim().to_string());
        let siblings = read("topology/core_cpus_list")
            .or_else(|_| read("topology/thread_siblings_list"))
            .unwrap_or_else(|_| cpu.to_string());
        let package = read("topology/physical_package_id").unwrap_or_default();
        let cache = read("cache/index3/shared_cpu_list")
            .map(|l3| format!("{package}/{l3}"))
            .unwrap_or(package);
        by_core
            .entry(siblings)
            .or_insert_with(|| Core {
                cache,
                cpus: Vec::new(),
            })
            .cpus
            .push(cpu);
    }
    if by_core.is_empty() {
        bail!("no CPUs found in {}", sys.display());
    }
    Ok(by_core.into_values().collect())
}

/// Which part of the processor a program may use, as people write it: `12` cores, `-2` for all but
/// two cores, `leave-threads=4` for all but four threads, `fast` or `slow` for one kind of core,
/// or `all`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Choice {
    All,
    Cores(u32),
    LeaveCores(u32),
    LeaveThreads(u32),
    Fast,
    Slow,
}

impl std::fmt::Display for Choice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::All => f.write_str("all"),
            Self::Cores(n) => write!(f, "{n}"),
            Self::LeaveCores(n) => write!(f, "-{n}"),
            Self::LeaveThreads(n) => write!(f, "leave-threads={n}"),
            Self::Fast => f.write_str("fast"),
            Self::Slow => f.write_str("slow"),
        }
    }
}

impl std::str::FromStr for Choice {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, String> {
        let positive = |n: &str| n.parse::<u32>().ok().filter(|n| *n > 0);
        let choice = match text {
            "all" => Some(Self::All),
            "fast" => Some(Self::Fast),
            "slow" => Some(Self::Slow),
            _ => {
                if let Some(n) = text.strip_prefix("leave-threads=") {
                    positive(n).map(Self::LeaveThreads)
                } else if let Some(n) = text.strip_prefix('-') {
                    positive(n).map(Self::LeaveCores)
                } else {
                    positive(text).map(Self::Cores)
                }
            }
        };
        choice.ok_or_else(|| {
            format!(
                "cores is a number, -N for all but N, leave-threads=N, fast, slow or all, not {text:?}"
            )
        })
    }
}

/// The logical CPUs of `cores` that `choice` means. What it leaves free starts with the core that
/// CPU 0 is on, where the system's own work tends to run. `fast` holds the CPUs of the fast cores
/// on a processor that has two kinds. The error says what the machine has.
pub fn pick(cores: &[Core], choice: Choice, fast: Option<&[usize]>) -> Result<Vec<usize>, String> {
    let kind = |want: bool| {
        let fast = fast.ok_or("its cores are all of one kind")?;
        Ok::<_, String>(
            cores
                .iter()
                .flat_map(|core| core.cpus.iter().copied())
                .filter(|cpu| fast.contains(cpu) == want)
                .collect::<Vec<_>>(),
        )
    };
    let threads: usize = cores.iter().map(|core| core.cpus.len()).sum();
    // The core of CPU 0 first, then its neighbours in the same cache, then the other caches.
    let from_first = || {
        let low = |core: &Core| core.cpus.iter().min().copied();
        let mut caches: BTreeMap<&str, Option<usize>> = BTreeMap::new();
        for core in cores {
            let first = caches.entry(core.cache.as_str()).or_insert(low(core));
            *first = (*first).min(low(core));
        }
        let mut order: Vec<&Core> = cores.iter().collect();
        order.sort_by_key(|core| (caches[core.cache.as_str()], low(core)));
        order
    };
    let mut cpus = match choice {
        Choice::All => cores.iter().flat_map(|c| c.cpus.clone()).collect(),
        Choice::Cores(n) => {
            choose(cores, n as usize).ok_or_else(|| format!("it has {} cores", cores.len()))?
        }
        Choice::LeaveCores(n) => from_first()
            .into_iter()
            .skip(n as usize)
            .flat_map(|core| core.cpus.iter().copied())
            .collect(),
        Choice::LeaveThreads(n) => from_first()
            .into_iter()
            .flat_map(|core| core.cpus.iter().copied())
            .skip(n as usize)
            .collect(),
        Choice::Fast => kind(true)?,
        Choice::Slow => kind(false)?,
    };
    if cpus.is_empty() {
        return Err(format!(
            "it has {} cores and {threads} threads, and at least one must be left to use",
            cores.len()
        ));
    }
    cpus.sort_unstable();
    Ok(cpus)
}

/// The CPUs of the fast cores, on a processor with fast and slow ones: by Intel's two kinds, or by
/// the capacity the kernel gives each CPU.
pub fn fast_cpus(allowed: &[usize]) -> Option<Vec<usize>> {
    let intel = fs::read_to_string("/sys/devices/cpu_core/cpus")
        .ok()
        .and_then(|text| parse_list(&text));
    if let Some(fast) = intel
        && allowed.iter().any(|cpu| !fast.contains(cpu))
    {
        return Some(fast);
    }
    let capacity = |cpu: &usize| {
        let path = format!("/sys/devices/system/cpu/cpu{cpu}/cpu_capacity");
        fs::read_to_string(path).ok()?.trim().parse::<u32>().ok()
    };
    let all: Vec<(usize, u32)> = allowed
        .iter()
        .map(|cpu| Some((*cpu, capacity(cpu)?)))
        .collect::<Option<_>>()?;
    let most = all.iter().map(|(_, n)| *n).max()?;
    let fast: Vec<_> = all
        .iter()
        .filter(|(_, n)| *n == most)
        .map(|(cpu, _)| *cpu)
        .collect();
    (fast.len() < all.len()).then_some(fast)
}

/// The logical CPUs this process may run on.
#[cfg(target_os = "linux")]
pub fn allowed() -> anyhow::Result<Vec<usize>> {
    let set = sched_getaffinity(Pid::from_raw(0)).context("read the CPU affinity")?;
    Ok((0..CpuSet::count())
        .filter(|&i| set.is_set(i).unwrap_or(false))
        .collect())
}

#[cfg(not(target_os = "linux"))]
pub fn allowed() -> anyhow::Result<Vec<usize>> {
    bail!("reading the CPU affinity requires Linux")
}

/// Keeps this process, its threads and everything it starts from here on to `n` physical cores.
/// Returns the CPUs chosen.
pub fn limit_to_cores(n: usize) -> anyhow::Result<Vec<usize>> {
    let allowed = allowed()?;
    let cores = cores(&allowed)?;
    let Some(cpus) = choose(&cores, n) else {
        bail!(
            "cores = {n}, but this host has {} cores available to xdis",
            cores.len()
        );
    };
    pin_threads(std::process::id() as i32, &cpus)?;
    Ok(cpus)
}

/// The logical CPUs that are online, from `/sys/devices/system/cpu/online` (`0-31`).
pub fn online() -> anyhow::Result<Vec<usize>> {
    let text =
        fs::read_to_string("/sys/devices/system/cpu/online").context("read the online CPUs")?;
    parse_list(&text).with_context(|| format!("read the online CPUs from {text:?}"))
}

/// The CPUs a list such as `0-3,8` names, sorted and once each; `None` when it is not one.
pub fn parse_list(text: &str) -> Option<Vec<usize>> {
    /// More than any machine has: a typing error must not fill the memory.
    const MOST: usize = 8192;
    let mut cpus = Vec::new();
    for part in text.trim().split(',').filter(|p| !p.is_empty()) {
        let (a, b) = part.split_once('-').unwrap_or((part, part));
        let (a, b): (usize, usize) = (a.trim().parse().ok()?, b.trim().parse().ok()?);
        if a > b || b >= MOST {
            return None;
        }
        cpus.extend(a..=b);
    }
    cpus.sort_unstable();
    cpus.dedup();
    Some(cpus)
}

/// `n` of the machine's physical cores (all of them online, whatever this process's affinity is
/// now), as [`choose`] picks them; and the number of cores there are.
pub fn choose_of_all(n: usize) -> anyhow::Result<(Vec<usize>, usize)> {
    let cores = cores(&online()?)?;
    let total = cores.len();
    let n = n.clamp(1, total);
    Ok((choose(&cores, n).expect("n is at most the cores"), total))
}

/// Moves every thread of this process, and every process it started (and theirs), to `cpus`:
/// what is running now and what starts later.
pub fn pin_tree(cpus: &[usize]) -> anyhow::Result<()> {
    let me = std::process::id() as i32;
    let mut parents: BTreeMap<i32, Vec<i32>> = BTreeMap::new();
    for entry in fs::read_dir("/proc").context("list processes")?.flatten() {
        let Some(pid) = entry
            .file_name()
            .to_str()
            .and_then(|s| s.parse::<i32>().ok())
        else {
            continue;
        };
        // `pid (comm) state ppid …`; comm may hold spaces and parentheses.
        let Ok(stat) = fs::read_to_string(entry.path().join("stat")) else {
            continue;
        };
        let Some(ppid) = stat
            .rsplit_once(')')
            .and_then(|(_, rest)| rest.split_whitespace().nth(1))
            .and_then(|p| p.parse().ok())
        else {
            continue;
        };
        parents.entry(ppid).or_default().push(pid);
    }
    let mut todo = vec![me];
    while let Some(pid) = todo.pop() {
        // A process that ended meanwhile is fine.
        if let Err(e) = pin_threads(pid, cpus)
            && pid == me
        {
            return Err(e);
        }
        todo.extend(parents.get(&pid).into_iter().flatten());
    }
    Ok(())
}

/// The process and thread ids of every process in a session, or an empty list without `/proc`.
/// Tools that a worker starts stay in its session, whoever their parent is.
pub fn session_threads(session: i32) -> Vec<(i32, Vec<i32>)> {
    let ids = |path: std::path::PathBuf| -> Vec<i32> {
        fs::read_dir(path)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|entry| entry.file_name().to_str()?.parse().ok())
            .collect()
    };
    ids("/proc".into())
        .into_iter()
        .filter(|pid| {
            // `pid (comm) state ppid pgrp session …`
            fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|stat| {
                stat.rsplit_once(')')
                    .and_then(|(_, rest)| rest.split_whitespace().nth(3))
                    .and_then(|field| field.parse::<i32>().ok())
                    == Some(session)
            })
        })
        .map(|pid| (pid, ids(format!("/proc/{pid}/task").into())))
        .collect()
}

/// Moves every process of a session to `cpus`. A process or thread that starts meanwhile takes
/// its parent's CPUs, old or new, so this looks again until nothing needs to move.
#[cfg(target_os = "linux")]
pub fn pin_session(session: i32, cpus: &[usize]) -> anyhow::Result<()> {
    let mut wanted = CpuSet::new();
    for &cpu in cpus {
        wanted.set(cpu).context("build the CPU set")?;
    }
    // What the kernel made of it: without CPUs that are offline or that this user may not use.
    let mut settled = None;
    for _ in 0..50 {
        let mut moved = false;
        for (_, threads) in session_threads(session) {
            for tid in threads {
                let tid = Pid::from_raw(tid);
                match sched_getaffinity(tid) {
                    Ok(now) if now == wanted || settled == Some(now) => continue,
                    Err(nix::errno::Errno::ESRCH) => continue,
                    _ => {}
                }
                match sched_setaffinity(tid, &wanted) {
                    Ok(()) => {
                        moved = true;
                        settled = sched_getaffinity(tid).ok();
                    }
                    Err(nix::errno::Errno::ESRCH) => {}
                    Err(e) => {
                        return Err(e).context(format!("pin thread {tid} to CPUs {}", list(cpus)));
                    }
                }
            }
        }
        if !moved {
            return Ok(());
        }
    }
    bail!("CPUs {} are not all available", list(cpus))
}

#[cfg(not(target_os = "linux"))]
pub fn pin_session(_: i32, _: &[usize]) -> anyhow::Result<()> {
    bail!("setting the CPU affinity requires Linux")
}

/// Affinity is per thread: sets it on every thread of `pid` that exists already; new threads and
/// child processes inherit it.
#[cfg(target_os = "linux")]
fn pin_threads(pid: i32, cpus: &[usize]) -> anyhow::Result<()> {
    let mut set = CpuSet::new();
    for &cpu in cpus {
        set.set(cpu).context("build the CPU set")?;
    }
    let tasks: Vec<i32> = fs::read_dir(format!("/proc/{pid}/task"))
        .with_context(|| format!("list the threads of process {pid}"))?
        .flatten()
        .filter_map(|e| e.file_name().to_str()?.parse().ok())
        .collect();
    for tid in tasks {
        match sched_setaffinity(Pid::from_raw(tid), &set) {
            Ok(()) | Err(nix::errno::Errno::ESRCH) => {}
            Err(e) => return Err(e).context(format!("pin thread {tid} to CPUs {}", list(cpus))),
        }
    }
    Ok(())
}

#[cfg(not(target_os = "linux"))]
fn pin_threads(_: i32, _: &[usize]) -> anyhow::Result<()> {
    bail!("setting the CPU affinity requires Linux")
}

/// `0-3,8-11` style, as in /proc/self/status.
pub fn list(cpus: &[usize]) -> String {
    let mut out: Vec<String> = Vec::new();
    let mut i = 0;
    while i < cpus.len() {
        let start = cpus[i];
        let mut end = start;
        while i + 1 < cpus.len() && cpus[i + 1] == end + 1 {
            i += 1;
            end = cpus[i];
        }
        out.push(if start == end {
            start.to_string()
        } else {
            format!("{start}-{end}")
        });
        i += 1;
    }
    out.join(",")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A 7950X: two CCDs of 8 cores, SMT siblings n and n+16.
    fn zen4_16() -> Vec<Core> {
        (0..16)
            .map(|c| Core {
                cache: if c < 8 { "0/0-7,16-23" } else { "0/8-15,24-31" }.into(),
                cpus: vec![c, c + 16],
            })
            .collect()
    }

    #[test]
    fn eight_cores_of_a_7950x_are_the_second_ccd() {
        let cpus = choose(&zen4_16(), 8).unwrap();
        assert_eq!(list(&cpus), "8-15,24-31");
    }

    #[test]
    fn more_than_one_ccd_fills_the_last_one_first() {
        let cpus = choose(&zen4_16(), 10).unwrap();
        assert_eq!(list(&cpus), "0-1,8-17,24-31");
    }

    #[test]
    fn too_many_cores_is_none() {
        assert_eq!(choose(&zen4_16(), 17), None);
        assert_eq!(choose(&zen4_16(), 0), None);
        assert_eq!(choose(&zen4_16(), 16).unwrap().len(), 32);
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn this_host_has_cores() {
        let allowed = allowed().unwrap();
        let cores = cores(&allowed).unwrap();
        assert!(!cores.is_empty());
        let total: usize = cores.iter().map(|c| c.cpus.len()).sum();
        assert_eq!(total, allowed.len());
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn this_host_has_online_cpus_and_cores_to_choose() {
        let online = online().unwrap();
        assert!(!online.is_empty());
        let (cpus, total) = choose_of_all(1).unwrap();
        assert!(total >= 1 && !cpus.is_empty() && cpus.iter().all(|c| online.contains(c)));
        // More than there are is all of them.
        let (all, _) = choose_of_all(10_000).unwrap();
        assert_eq!(all, online);
    }

    #[test]
    fn what_is_left_free_starts_with_the_first_core() {
        let pick = |choice: &str| pick(&zen4_16(), choice.parse().unwrap(), None);
        assert_eq!(list(&pick("-2").unwrap()), "2-15,18-31");
        assert_eq!(list(&pick("leave-threads=3").unwrap()), "2-15,17-31");
        assert_eq!(list(&pick("8").unwrap()), "8-15,24-31");
        assert_eq!(pick("all").unwrap().len(), 32);
        assert!(pick("17").unwrap_err().contains("16 cores"));
        assert!(pick("-16").unwrap_err().contains("16 cores and 32 threads"));
        assert!(pick("fast").is_err());
    }

    #[test]
    fn fast_and_slow_cores_are_picked_by_kind() {
        let cores: Vec<_> = (0..4)
            .map(|c| Core {
                cache: "0".into(),
                cpus: vec![c],
            })
            .collect();
        assert_eq!(pick(&cores, Choice::Fast, Some(&[0, 1])).unwrap(), [0, 1]);
        assert_eq!(pick(&cores, Choice::Slow, Some(&[0, 1])).unwrap(), [2, 3]);
    }

    #[test]
    fn a_choice_reads_as_it_is_written() {
        for text in ["12", "-2", "leave-threads=4", "fast", "slow", "all"] {
            assert_eq!(text.parse::<Choice>().unwrap().to_string(), text);
        }
        for wrong in ["0", "-0", "", "some", "leave-threads=", "1.5"] {
            assert!(wrong.parse::<Choice>().is_err(), "{wrong}");
        }
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn a_running_session_moves_with_its_children() {
        use std::os::unix::process::CommandExt;
        let allowed = allowed().unwrap();
        let mut child = std::process::Command::new("setsid")
            .args(["--wait", "sh", "-c", "sleep 30 & sleep 30 & wait"])
            .process_group(0)
            .spawn()
            .unwrap();
        // `setsid` forks when it leads its group, so the session is its child's.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        let session = loop {
            assert!(std::time::Instant::now() < deadline);
            let children = fs::read_to_string(format!("/proc/{0}/task/{0}/children", child.id()))
                .unwrap_or_default();
            if let Some(pid) = children.split_whitespace().next() {
                let pid: i32 = pid.parse().unwrap();
                if session_threads(pid).len() == 3 {
                    break pid;
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        };
        let one = [*allowed.last().unwrap()];
        pin_session(session, &one).unwrap();
        for (pid, _) in session_threads(session) {
            let set = sched_getaffinity(Pid::from_raw(pid)).unwrap();
            assert!((0..CpuSet::count()).all(|i| set.is_set(i).unwrap() == (i == one[0])));
        }
        pin_session(session, &allowed).unwrap();
        for (pid, _) in session_threads(session) {
            let _ = nix::sys::signal::kill(Pid::from_raw(pid), nix::sys::signal::Signal::SIGKILL);
        }
        let _ = child.wait();
    }

    #[test]
    fn lists_read_like_proc() {
        assert_eq!(list(&[0, 1, 2, 5, 7, 8]), "0-2,5,7-8");
        assert_eq!(list(&[]), "");
        assert_eq!(parse_list("0-2,5,7-8,5\n"), Some(vec![0, 1, 2, 5, 7, 8]));
        assert_eq!(parse_list("3-1"), None);
        assert_eq!(parse_list("0-99999999999"), None);
        assert_eq!(parse_list("a"), None);
    }
}
