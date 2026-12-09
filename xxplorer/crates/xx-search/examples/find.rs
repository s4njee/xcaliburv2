//! Time a search: `cargo run --release -p xx-search --example find -- ROOT QUERY...`
//! Prints the first hits, then how many matched out of how many visited, and how long it took.

use std::sync::Mutex;
use std::sync::atomic::AtomicBool;
use std::time::Instant;

fn main() -> anyhow::Result<()> {
    let mut args = std::env::args_os().skip(1);
    let root = std::path::PathBuf::from(args.next().unwrap_or_else(|| ".".into()));
    let text: Vec<String> = args.map(|a| a.to_string_lossy().into_owned()).collect();
    let query = xx_search::Query::parse(&text.join(" "), &xx_search::now())?;
    let shown = Mutex::new(0usize);
    let start = Instant::now();
    let first = Mutex::new(None);
    let stats = xx_search::search(
        &root,
        &query,
        &xx_search::Options::default(),
        &AtomicBool::new(false),
        &|batch| {
            first.lock().unwrap().get_or_insert(start.elapsed());
            let mut shown = shown.lock().unwrap();
            for hit in batch.iter().take(10usize.saturating_sub(*shown)) {
                println!("{}", hit.path.display());
            }
            *shown += batch.len();
        },
    )?;
    println!(
        "{} matched of {} visited ({} unreadable) in {:.2?}; first batch after {:.2?}",
        stats.matched,
        stats.visited,
        stats.errors,
        start.elapsed(),
        first.into_inner().unwrap().unwrap_or_default()
    );
    Ok(())
}
