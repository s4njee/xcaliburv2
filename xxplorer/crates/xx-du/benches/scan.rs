//! `cargo bench -p xx-du`: scan speed and memory per node against plan-ncdu.md §11's budgets.
//!
//! Scans a synthetic tree of 200k files built in a temporary folder, then, if
//! `XX_DU_BENCH_ROOT` is set, that real folder too (e.g. `/usr` or a big data disk). Prints
//! items/s and bytes per node; exits 1 if memory per node is over budget.

use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Instant;

use xx_du::{ROOT, ScanOptions, SizeMode, Tree, scan_path};

/// plan-ncdu.md §11: at most 80 bytes per node, names included. Checked from 1M items up: a
/// small tree is dominated by each arena's first chunk (a few MB in all), which the budget
/// isn't about.
const BYTES_PER_NODE: f64 = 80.0;
const BUDGET_FROM: u64 = 1_000_000;

fn measure(label: &str, root: &std::path::Path) -> bool {
    let start = Instant::now();
    let tree: Tree = scan_path(
        root,
        &ScanOptions::default(),
        &Arc::new(AtomicBool::new(false)),
        |_, _| {},
    );
    let secs = start.elapsed().as_secs_f64();
    let items = tree.items(ROOT) + 1;
    let per_node = tree.memory() as f64 / items as f64;
    let ok = per_node <= BYTES_PER_NODE || items < BUDGET_FROM;
    println!(
        "{label}: {items} items in {secs:.2} s = {:.0} items/s · {:.1} GiB allocated · {per_node:.1} B/node{}",
        items as f64 / secs,
        tree.size(ROOT, SizeMode::Allocated) as f64 / (1u64 << 30) as f64,
        if items < BUDGET_FROM {
            " (fixed chunk overhead; budget checked from 1M items)"
        } else if ok {
            ""
        } else {
            " (over the 80 B/node budget)"
        }
    );
    ok
}

fn main() {
    let dir = tempfile::tempdir().expect("a temporary folder");
    // 200 folders × 1000 files with short names, like a source tree or a cache.
    for i in 0..200 {
        let d = dir.path().join(format!("dir{i:03}"));
        std::fs::create_dir(&d).unwrap();
        for j in 0..1000 {
            std::fs::write(d.join(format!("file{j:04}.dat")), b"x").unwrap();
        }
    }
    let mut ok = measure("synthetic 200k (warm)", dir.path());
    if let Some(root) = std::env::var_os("XX_DU_BENCH_ROOT") {
        ok &= measure(&format!("{}", root.to_string_lossy()), root.as_ref());
    }
    if !ok {
        std::process::exit(1);
    }
}
