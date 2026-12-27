//! How long a folder of 100,000 files takes to list (plan.md §8.1; B-LIST in WIN-L01), without the
//! window: `cargo test --release -p xx-core --test listing_speed -- --ignored --nocapture`.

use std::time::{Duration, Instant};
use std::{fs, io, thread};

use xx_core::fs::{ListOptions, list_dir_streaming};
use xx_core::listing::Listing;

const FILES: usize = 100_000;

#[test]
#[ignore = "makes 100,000 files and measures"]
fn a_large_folder_is_listed_in_time() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let kinds = ["txt", "jpg", "rs", "pdf", "zip"];
    thread::scope(|scope| {
        for part in 0..4 {
            let dir = dir.path();
            scope.spawn(move || {
                for i in (part..FILES).step_by(4) {
                    fs::write(dir.join(format!("item {i}.{}", kinds[i % 5])), b"").unwrap();
                }
            });
        }
    });
    let mut best = (Duration::MAX, Duration::MAX);
    for _ in 0..5 {
        let start = Instant::now();
        let mut first = None;
        let mut listing = Listing::default();
        list_dir_streaming(dir.path(), &ListOptions::default(), |batch| {
            listing.add_batch(batch);
            first.get_or_insert_with(|| start.elapsed());
            true
        })?;
        let all = start.elapsed();
        assert_eq!(listing.len(), FILES);
        let first = first.unwrap();
        println!("first ones {first:.1?}, all in order {all:.1?}");
        best = (best.0.min(first), best.1.min(all));
    }
    // The window's budgets; it still has to draw.
    if !cfg!(debug_assertions) {
        assert!(best.0 < Duration::from_millis(100), "first ones {best:?}");
        assert!(best.1 < Duration::from_millis(800), "all {best:?}");
    }
    Ok(())
}
