//! Throwaway: how long each step of a copied file takes.
#![cfg(windows)]
use std::ffi::OsStr;
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::time::Instant;
use xx_winapi::directory::{Directory, Flush};

fn time<T>(what: &str, n: u32, mut work: impl FnMut(u32) -> T) {
    let start = Instant::now();
    for i in 0..n {
        std::hint::black_box(work(i));
    }
    println!("step: {what}: {:.0} us", start.elapsed().as_secs_f64() * 1e6 / f64::from(n));
}

#[test]
#[ignore = "takes long"]
fn steps() {
    let temp = tempfile::tempdir().unwrap();
    let root = xx_core::paths::canonicalize(temp.path()).unwrap();
    let verb = std::path::PathBuf::from(format!(r"\\?\{}", root.display()));
    println!("step: at {}", verb.display());
    for name in ["a", "b", "c", "d", "e", "f"] {
        fs::create_dir(root.join(name)).unwrap();
    }
    let data = vec![7; 8000];
    let n = 300;
    time("write a plain file", n, |i| fs::write(root.join(format!("a/{i}")), &data).unwrap());
    time("write and sync_all", n, |i| {
        let mut file = File::create(root.join(format!("b/{i}"))).unwrap();
        file.write_all(&data).unwrap();
        file.sync_all().unwrap();
    });
    let from = Directory::open_verbatim(&verb.join("a")).unwrap();
    let to = Directory::open_verbatim(&verb.join("c")).unwrap();
    let to2 = Directory::open_verbatim(&verb.join("d")).unwrap();
    time("Directory::stamp", n, |_| from.stamp().unwrap());
    time("volume_path", n, |_| from.volume_path().unwrap());
    time("is_remote", n, |_| from.is_remote().unwrap());
    time("is_fat", n, |_| from.is_fat().unwrap());
    time("open_entry", n, |i| from.open_entry(OsStr::new(&i.to_string())).unwrap());
    time("open_entry and stamp", n, |i| from.open_entry(OsStr::new(&i.to_string())).unwrap().stamp().unwrap());
    time("observe_entry", n, |i| from.observe_entry(OsStr::new(&i.to_string())).unwrap());
    time("staged file, made", n, |i| {
        let name = format!("s{i}");
        drop(to.create_staged_file(OsStr::new(&name)).unwrap());
    });
    time("staged file, finished", n, |i| {
        let name = format!("t{i}");
        let mut file = to.create_staged_file(OsStr::new(&name)).unwrap();
        file.write_all(&data).unwrap();
        file.finish().unwrap();
    });
    for (what, dir, flush) in [("copy, Now", &to, Flush::Now), ("copy, ToDrive", &to2, Flush::ToDrive)] {
        time(what, n, |i| {
            let name = i.to_string();
            let name = OsStr::new(&name);
            let stamp = from.observe_entry(name).unwrap();
            dir.copy_regular_with(&from, name, stamp, name, flush, |_| Ok(())).unwrap()
        });
    }
    time("flush_namespace", n, |_| to.flush_namespace().unwrap());
    time("sync_drive", n, |_| to.sync_drive().unwrap());
    time("open_verbatim", n, |_| Directory::open_verbatim(&verb.join("a")).unwrap());
    let mut log = OpenOptions::new().create(true).append(true).open(root.join("log")).unwrap();
    time("journal line and sync_data", n, |_| {
        log.write_all(&[7; 200]).unwrap();
        log.sync_data().unwrap();
    });
    for threads in [1_u32, 4, 8, 16, 32] {
        for flush in [Flush::Now, Flush::ToDrive] {
            let made = root.join(format!("p {threads} {flush:?}"));
            fs::create_dir(&made).unwrap();
            let into = Directory::open_verbatim(&verb.join(made.file_name().unwrap())).unwrap();
            let next = std::sync::atomic::AtomicU32::new(0);
            let start = Instant::now();
            std::thread::scope(|scope| {
                for _ in 0..threads {
                    scope.spawn(|| {
                        loop {
                            let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                            if i >= n {
                                break;
                            }
                            let name = i.to_string();
                            let name = OsStr::new(&name);
                            let stamp = from.observe_entry(name).unwrap();
                            into.copy_regular_with(&from, name, stamp, name, flush, |_| Ok(()))
                                .unwrap();
                        }
                    });
                }
            });
            let each = start.elapsed().as_secs_f64() * 1e6 / f64::from(n);
            println!("step: {threads} threads, {flush:?}: {each:.0} us a file");
        }
    }
}
