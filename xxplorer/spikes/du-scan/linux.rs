//! Spike D0.1 (plan-ncdu.md §13): how fast can a disk-usage scan walk the owner's filesystems,
//! and what does a node cost in memory?
//!
//! Compares two per-directory readers on a shared work-stealing pool:
//! - `std`: `std::fs::read_dir` + `DirEntry::metadata` (lstat-like),
//! - `raw`: `openat(O_DIRECTORY|O_NOFOLLOW)` + `getdents64` (rustix `RawDir`) + `statx` with
//!   `AT_STATX_DONT_SYNC` and only the fields a scan needs,
//!
//! at several thread counts. Every run builds the real node arena from plan-ncdu.md §4 (48-byte
//! nodes, names in one byte arena, children contiguous), stays on one filesystem, counts hard
//! links once, and aggregates directory totals bottom-up, so memory per node is measured, not
//! estimated. `--max-secs` caps each run; a capped run reports its rate.
//!
//!   spike-du-scan ROOT [--methods std,raw] [--threads 1,2,4,8,16] [--max-secs 60] [--no-warmup]

use std::collections::HashSet;
use std::ffi::OsStr;
use std::mem::MaybeUninit;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, mpsc};
use std::time::{Duration, Instant};

use rustix::fs::{AtFlags, FileType, Mode, OFlags, RawDir, StatxFlags};

/// plan-ncdu.md §4's node, laid out to 48 bytes.
#[derive(Clone, Copy, Default)]
#[allow(dead_code)] // fields are written to measure the layout; queries come in D1
struct Node {
    name_off: u32,
    parent: u32,
    first_child: u32,
    child_count: u32,
    apparent: u64,
    allocated: u64,
    items: u32,
    mtime: u32,
    name_len: u16,
    class: u16,
    flags: u16,
    kind: u8,
    _pad: u8,
}

const KIND_FILE: u8 = 0;
const KIND_DIR: u8 = 1;
const KIND_LINK: u8 = 2;
const KIND_OTHER: u8 = 3;
const FLAG_MOUNT: u16 = 1;
const FLAG_UNREADABLE: u16 = 2;
const FLAG_HARDLINK_DUP: u16 = 4;

/// One child as a worker read it.
struct Child {
    name: Vec<u8>,
    kind: u8,
    apparent: u64,
    allocated: u64,
    mtime: i64,
    dev: u64,
    ino: u64,
    nlink: u64,
}

/// A directory's children, already given contiguous node indices `base..base + n`.
struct Batch {
    parent: u32,
    base: u32,
    children: Vec<Child>,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Method {
    Std,
    Raw,
}

struct Job {
    path: PathBuf,
    node: u32,
}

/// A LIFO job stack shared by the workers; `pending` counts jobs queued or running.
struct Pool {
    jobs: Mutex<Vec<Job>>,
    ready: Condvar,
    pending: AtomicUsize,
    stop: AtomicBool,
}

#[derive(Default)]
struct Report {
    files: u64,
    dirs: u64,
    errors: u64,
    mounts_skipped: u64,
    apparent: u64,
    allocated: u64,
    secs: f64,
    capped: bool,
    nodes: usize,
    arena_bytes: usize,
    names_bytes: usize,
    aggregate_ms: f64,
    rss_delta: i64,
}

fn rss_kib() -> i64 {
    std::fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|s| {
            s.lines()
                .find(|l| l.starts_with("VmRSS:"))
                .and_then(|l| l.split_whitespace().nth(1)?.parse().ok())
        })
        .unwrap_or(0)
}

fn read_std(dir: &Path, root_dev: u64) -> Result<Vec<Child>, ()> {
    let rd = std::fs::read_dir(dir).map_err(|_| ())?;
    let mut out = Vec::new();
    for e in rd.flatten() {
        let Ok(m) = e.metadata() else { continue };
        let ft = m.file_type();
        let kind = if ft.is_dir() {
            KIND_DIR
        } else if ft.is_file() {
            KIND_FILE
        } else if ft.is_symlink() {
            KIND_LINK
        } else {
            KIND_OTHER
        };
        let _ = root_dev;
        out.push(Child {
            name: e.file_name().as_bytes().to_vec(),
            kind,
            apparent: m.len(),
            allocated: m.blocks() * 512,
            mtime: m.mtime(),
            dev: m.dev(),
            ino: m.ino(),
            nlink: m.nlink(),
        });
    }
    Ok(out)
}

fn read_raw(dir: &Path, buf: &mut [MaybeUninit<u8>]) -> Result<Vec<Child>, ()> {
    let fd = rustix::fs::openat(
        rustix::fs::CWD,
        dir,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(|_| ())?;
    let mut raw = RawDir::new(&fd, buf);
    let mut names: Vec<(Vec<u8>, FileType)> = Vec::new();
    while let Some(entry) = raw.next() {
        let Ok(entry) = entry else { return Err(()) };
        let name = entry.file_name().to_bytes();
        if name == b"." || name == b".." {
            continue;
        }
        names.push((name.to_vec(), entry.file_type()));
    }
    let mask = StatxFlags::TYPE
        | StatxFlags::SIZE
        | StatxFlags::BLOCKS
        | StatxFlags::INO
        | StatxFlags::NLINK
        | StatxFlags::MTIME;
    let mut out = Vec::with_capacity(names.len());
    for (name, _dtype) in names {
        let Ok(st) = rustix::fs::statx(
            &fd,
            OsStr::from_bytes(&name),
            AtFlags::SYMLINK_NOFOLLOW | AtFlags::STATX_DONT_SYNC,
            mask,
        ) else {
            continue;
        };
        let kind = match FileType::from_raw_mode(u32::from(st.stx_mode)) {
            FileType::Directory => KIND_DIR,
            FileType::RegularFile => KIND_FILE,
            FileType::Symlink => KIND_LINK,
            _ => KIND_OTHER,
        };
        out.push(Child {
            name,
            kind,
            apparent: st.stx_size,
            allocated: st.stx_blocks * 512,
            mtime: st.stx_mtime.tv_sec,
            dev: rustix::fs::makedev(st.stx_dev_major, st.stx_dev_minor),
            ino: st.stx_ino,
            nlink: u64::from(st.stx_nlink),
        });
    }
    Ok(out)
}

fn scan(root: &Path, method: Method, threads: usize, cap: Duration) -> Report {
    let rss_before = rss_kib();
    let root_meta = std::fs::symlink_metadata(root).expect("stat root");
    let root_dev = root_meta.dev();
    let start = Instant::now();
    let next_index = Arc::new(AtomicU32::new(1)); // node 0 is the root
    let pool = Arc::new(Pool {
        jobs: Mutex::new(vec![Job {
            path: root.to_path_buf(),
            node: 0,
        }]),
        ready: Condvar::new(),
        pending: AtomicUsize::new(1),
        stop: AtomicBool::new(false),
    });
    let (tx, rx) = mpsc::sync_channel::<Result<Batch, u32>>(1024);
    let mut handles = Vec::new();
    for _ in 0..threads {
        let pool = pool.clone();
        let tx = tx.clone();
        let next_index = next_index.clone();
        handles.push(std::thread::spawn(move || {
            let mut buf = vec![MaybeUninit::<u8>::uninit(); 64 * 1024];
            loop {
                let job = {
                    let mut jobs = pool.jobs.lock().unwrap();
                    loop {
                        if pool.stop.load(Ordering::Relaxed) {
                            return;
                        }
                        if let Some(job) = jobs.pop() {
                            break job;
                        }
                        if pool.pending.load(Ordering::Acquire) == 0 {
                            pool.ready.notify_all();
                            return;
                        }
                        jobs = pool.ready.wait(jobs).unwrap();
                    }
                };
                if start.elapsed() > cap {
                    pool.stop.store(true, Ordering::Relaxed);
                    pool.ready.notify_all();
                    return;
                }
                let read = match method {
                    Method::Std => read_std(&job.path, root_dev),
                    Method::Raw => read_raw(&job.path, &mut buf),
                };
                match read {
                    Ok(children) => {
                        let n = children.len() as u32;
                        let base = next_index.fetch_add(n, Ordering::Relaxed);
                        let mut new_jobs = Vec::new();
                        for (i, c) in children.iter().enumerate() {
                            if c.kind == KIND_DIR && c.dev == root_dev {
                                new_jobs.push(Job {
                                    path: job.path.join(OsStr::from_bytes(&c.name)),
                                    node: base + i as u32,
                                });
                            }
                        }
                        // Send this directory's batch before queueing its subfolders: the
                        // channel is FIFO, so a parent always reaches the aggregator before
                        // any of its children (found by a panic on the HDD pool).
                        let _ = tx.send(Ok(Batch {
                            parent: job.node,
                            base,
                            children,
                        }));
                        if !new_jobs.is_empty() {
                            pool.pending.fetch_add(new_jobs.len(), Ordering::AcqRel);
                            let mut jobs = pool.jobs.lock().unwrap();
                            jobs.extend(new_jobs);
                            pool.ready.notify_all();
                        }
                    }
                    Err(()) => {
                        let _ = tx.send(Err(job.node));
                    }
                }
                if pool.pending.fetch_sub(1, Ordering::AcqRel) == 1 {
                    pool.ready.notify_all();
                }
            }
        }));
    }
    drop(tx);

    // The aggregator: owns the arena.
    let mut nodes: Vec<Node> = vec![Node {
        kind: KIND_DIR,
        parent: u32::MAX,
        ..Node::default()
    }];
    let mut names: Vec<u8> = Vec::new();
    let mut links: HashSet<(u64, u64)> = HashSet::new();
    let mut r = Report::default();
    for msg in rx {
        match msg {
            Ok(batch) => {
                let end = (batch.base as usize) + batch.children.len();
                if nodes.len() < end {
                    nodes.resize(end, Node::default());
                }
                let p = batch.parent as usize;
                nodes[p].first_child = batch.base;
                nodes[p].child_count = batch.children.len() as u32;
                for (i, c) in batch.children.into_iter().enumerate() {
                    let mut flags = 0;
                    let (mut apparent, mut allocated) = (c.apparent, c.allocated);
                    if c.kind == KIND_DIR && c.dev != root_dev {
                        flags |= FLAG_MOUNT;
                        r.mounts_skipped += 1;
                    }
                    if c.kind != KIND_DIR && c.nlink > 1 && !links.insert((c.dev, c.ino)) {
                        // Counted once, in both sizes, as du and ncdu do.
                        flags |= FLAG_HARDLINK_DUP;
                        apparent = 0;
                        allocated = 0;
                    }
                    match c.kind {
                        KIND_DIR => r.dirs += 1,
                        _ => r.files += 1,
                    }
                    let off = names.len() as u32;
                    names.extend_from_slice(&c.name);
                    nodes[batch.base as usize + i] = Node {
                        name_off: off,
                        name_len: c.name.len().min(u16::MAX as usize) as u16,
                        parent: batch.parent,
                        apparent,
                        allocated,
                        items: 1,
                        mtime: (c.mtime - 946_684_800).clamp(0, i64::from(u32::MAX)) as u32,
                        kind: c.kind,
                        flags,
                        ..Node::default()
                    };
                }
            }
            Err(node) => {
                r.errors += 1;
                if let Some(n) = nodes.get_mut(node as usize) {
                    n.flags |= FLAG_UNREADABLE;
                }
            }
        }
    }
    for h in handles {
        let _ = h.join();
    }
    r.secs = start.elapsed().as_secs_f64();
    r.capped = pool.stop.load(Ordering::Relaxed);

    // Bottom-up totals: children always have higher indices than their parent.
    let t = Instant::now();
    for i in (1..nodes.len()).rev() {
        let n = nodes[i];
        if n.parent == u32::MAX || (n.parent as usize) >= nodes.len() {
            continue;
        }
        let p = &mut nodes[n.parent as usize];
        p.apparent += n.apparent;
        p.allocated += n.allocated;
        p.items += n.items;
        p.mtime = p.mtime.max(n.mtime);
    }
    r.aggregate_ms = t.elapsed().as_secs_f64() * 1000.0;
    r.apparent = nodes[0].apparent;
    r.allocated = nodes[0].allocated;
    r.nodes = nodes.len();
    // Used bytes: D1 sizes the arena exactly after a scan (Vec growth can double capacity).
    r.arena_bytes = nodes.len() * std::mem::size_of::<Node>();
    r.names_bytes = names.len();
    r.rss_delta = rss_kib() - rss_before;
    drop(nodes);
    drop(names);
    r
}

fn gib(b: u64) -> f64 {
    b as f64 / (1u64 << 30) as f64
}

pub(super) fn main() {
    let mut args = std::env::args().skip(1);
    let mut root = None;
    let mut methods = vec![Method::Std, Method::Raw];
    let mut threads = vec![1, 2, 4, 8, 16];
    let mut cap = Duration::from_secs(60);
    let mut warmup = true;
    while let Some(a) = args.next() {
        match a.as_str() {
            "--methods" => {
                methods = args
                    .next()
                    .unwrap()
                    .split(',')
                    .map(|m| if m == "std" { Method::Std } else { Method::Raw })
                    .collect()
            }
            "--threads" => {
                threads = args
                    .next()
                    .unwrap()
                    .split(',')
                    .map(|t| t.parse().unwrap())
                    .collect()
            }
            "--max-secs" => cap = Duration::from_secs(args.next().unwrap().parse().unwrap()),
            "--no-warmup" => warmup = false,
            _ => root = Some(PathBuf::from(a)),
        }
    }
    let root = root.expect("ROOT");
    println!(
        "root {} · node {} B · cap {}s",
        root.display(),
        std::mem::size_of::<Node>(),
        cap.as_secs()
    );
    if warmup {
        let r = scan(&root, Method::Raw, 16, cap);
        println!(
            "warm-up (raw ×16, first pass; cache state unknown): {} items in {:.2}s{} = {:.0} items/s",
            r.files + r.dirs,
            r.secs,
            if r.capped { " (capped)" } else { "" },
            (r.files + r.dirs) as f64 / r.secs
        );
    }
    println!(
        "| method | threads | items | dirs | errors | mounts skipped | time | items/s | allocated | apparent | B/node (arena+names) | RSS Δ | aggregate |"
    );
    println!("|---|---|---|---|---|---|---|---|---|---|---|---|---|");
    for &m in &methods {
        for &t in &threads {
            let r = scan(&root, m, t, cap);
            let items = r.files + r.dirs;
            println!(
                "| {:?} | {t} | {items} | {} | {} | {} | {:.2}s{} | {:.0} | {:.1} GiB | {:.1} GiB | {:.1} | {:.0} MiB | {:.1} ms |",
                m,
                r.dirs,
                r.errors,
                r.mounts_skipped,
                r.secs,
                if r.capped { " (cap)" } else { "" },
                items as f64 / r.secs,
                gib(r.allocated),
                gib(r.apparent),
                (r.arena_bytes + r.names_bytes) as f64 / r.nodes.max(1) as f64,
                r.rss_delta as f64 / 1024.0,
                r.aggregate_ms,
            );
        }
    }
}
