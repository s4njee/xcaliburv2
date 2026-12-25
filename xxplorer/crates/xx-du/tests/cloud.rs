//! Scans and totals turn downloads off on every thread that reads (MAC-C1): the setting isn't
//! passed on to threads, so each worker needs its own.
#![cfg(unix)]

use std::io;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use xx_core::cloud::downloads_off;
use xx_du::fs::{Fs, RealFs, Stat};
use xx_du::mounts::MountTable;

/// The real filesystem, which counts reads made while downloads were on and off.
#[derive(Default)]
struct Watched {
    on: AtomicUsize,
    off: AtomicUsize,
}

impl Watched {
    fn note(&self) {
        let reads = if downloads_off() { &self.off } else { &self.on };
        reads.fetch_add(1, Ordering::Relaxed);
    }

    fn check(&self) {
        assert_eq!(self.on.load(Ordering::Relaxed), 0, "read with downloads on");
        assert!(self.off.load(Ordering::Relaxed) > 20);
    }
}

impl Fs for Watched {
    type Dir = <RealFs as Fs>::Dir;

    fn stat_path(&self, path: &Path) -> io::Result<Stat> {
        RealFs.stat_path(path)
    }

    fn open_dir(&self, path: &Path) -> io::Result<Self::Dir> {
        self.note();
        RealFs.open_dir(path)
    }

    fn dir_id(&self, dir: &Self::Dir) -> io::Result<(u64, u64)> {
        RealFs.dir_id(dir)
    }

    fn read_names(&self, dir: &mut Self::Dir) -> io::Result<Vec<Vec<u8>>> {
        self.note();
        RealFs.read_names(dir)
    }

    fn stat_at(&self, dir: &Self::Dir, name: &[u8]) -> io::Result<Stat> {
        RealFs.stat_at(dir, name)
    }

    fn read_at(&self, dir: &Self::Dir, name: &[u8], limit: usize) -> io::Result<Vec<u8>> {
        self.note();
        RealFs.read_at(dir, name, limit)
    }
}

#[test]
fn every_worker_reads_with_downloads_off() {
    let root = tempfile::tempdir().unwrap();
    for n in 0..20 {
        std::fs::create_dir(root.path().join(n.to_string())).unwrap();
    }
    let never = Arc::new(AtomicBool::new(false));

    let fs = Arc::new(Watched::default());
    xx_du::scan(
        fs.clone(),
        root.path(),
        &Default::default(),
        MountTable::current(),
        &never,
        |_, _| {},
    );
    fs.check();

    let fs = Arc::new(Watched::default());
    let roots = [root.path().to_owned()];
    xx_du::total::total_with(fs.clone(), MountTable::current(), &roots, 4, &never, |_| {});
    fs.check();
}
