//! Time a Gallery scan: `cargo run --release -p xx-gallery --example scan -- CACHE ROOT...`
//! (run twice: the second run reads the cache).
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;

fn main() {
    let mut args = std::env::args_os().skip(1).map(PathBuf::from);
    let cache_file = args.next().expect("cache file");
    let roots: Vec<PathBuf> = args.collect();
    let tz = jiff::tz::TimeZone::system();
    let start = std::time::Instant::now();
    let cache = xx_gallery::Cache::load(&cache_file);
    let cached = cache.items(&roots).len();
    let loaded = start.elapsed();
    let items = xx_gallery::scan(&roots, &cache, &tz, &AtomicBool::new(false), &|_| {});
    let scanned = start.elapsed();
    xx_gallery::Cache::save(&cache_file, &items).expect("save");
    let dated = items.iter().filter(|i| i.dated).count();
    let videos = items.iter().filter(|i| i.video).count();
    let albums = roots
        .first()
        .map_or(0, |r| xx_gallery::albums(&items, r).len());
    println!(
        "{} items ({dated} dated by EXIF, {videos} videos, {albums} albums); cache {cached} items in {loaded:?}; scan {scanned:?}",
        items.len()
    );
}
