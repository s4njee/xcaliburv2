//! Properties' folder total against a one-thread walk on real folders:
//! `cargo run --release -p xx-du --example total -- DIR…`. Each folder is walked three times:
//! parallel (warming the cache), one thread, then parallel again.
//! The one-thread walk uses the reference implementation on Unix and the native scanner on Windows.

use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::time::Instant;

fn main() {
    let no = AtomicBool::new(false);
    for dir in std::env::args_os().skip(1).map(PathBuf::from) {
        let t = Instant::now();
        let first = xx_du::total_size(std::slice::from_ref(&dir), 0, &no, |_| {});
        let first_time = t.elapsed();
        let t = Instant::now();
        #[cfg(unix)]
        let single = xx_core::info::dir_size(&dir, &no, |_| {});
        #[cfg(windows)]
        let single = xx_du::total_size(std::slice::from_ref(&dir), 1, &no, |_| {});
        let one = t.elapsed();
        let t = Instant::now();
        let ours = xx_du::total_size(std::slice::from_ref(&dir), 0, &no, |_| {});
        let parallel = t.elapsed();
        let items = ours.files + ours.dirs;
        let same = (ours.files, ours.dirs, ours.bytes) == (single.files, single.dirs, single.bytes);
        #[cfg(windows)]
        let same = same && ours.allocated == single.allocated;
        println!(
            "{}: {items} items, {} · first {first_time:.2?} · one thread {one:.2?} ({:.0} k/s) · \
             parallel {parallel:.2?} ({:.0} k/s) · {:.1}× · same totals as one thread: {same}{}",
            dir.display(),
            xx_core::format_size(ours.bytes),
            items as f64 / one.as_secs_f64() / 1000.,
            items as f64 / parallel.as_secs_f64() / 1000.,
            one.as_secs_f64() / parallel.as_secs_f64(),
            if first.other_fs > 0 {
                format!(" · {} other filesystems skipped", first.other_fs)
            } else {
                String::new()
            },
        );
    }
}
