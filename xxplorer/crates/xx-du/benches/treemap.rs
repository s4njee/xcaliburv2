//! `cargo bench -p xx-du --bench treemap`: plan-ncdu.md §11's treemap budgets on a synthetic
//! 1M-node tree (imported from a generated ncdu export, sizes heavy-tailed as real disks are):
//! layout ≤ 30 ms at 1600×1000, cushion render ≤ 40 ms at 2× on background threads, hover
//! hit-test ≤ 0.1 ms. Exits 1 if one is over.

use std::time::Instant;

use xx_du::treemap::{LayoutOptions, MapPalette, Rect, Style, layout, render};
use xx_du::{ROOT, SizeMode, ncdu};

/// About `files` files in folders of 2–40 entries, nested; Pareto-ish sizes.
fn export(files: usize) -> String {
    let mut seed = 0x9e37_79b9_7f4a_7c15u64;
    let mut next = move || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    let mut out = String::with_capacity(files * 64);
    out.push_str(r#"[1,2,{"progname":"bench"},"#);
    let mut made = 0usize;
    fn folder(
        out: &mut String,
        depth: u32,
        made: &mut usize,
        files: usize,
        next: &mut dyn FnMut() -> u64,
    ) {
        out.push_str(&format!(r#"[{{"name":"d{}"}}"#, *made));
        let n = 2 + (next() % 39) as usize;
        for i in 0..n {
            if *made >= files {
                break;
            }
            if depth < 6 && next().is_multiple_of(4) {
                out.push(',');
                folder(out, depth + 1, made, files, next);
            } else {
                let u = (next() % 1_000_000) as f64 / 1_000_000.0 + 1e-6;
                let size = (4096.0 * u.powf(-1.0 / 1.2)).min(1e11) as u64;
                out.push_str(&format!(
                    r#",{{"name":"f{i}.bin","asize":{size},"dsize":{size}}}"#
                ));
                *made += 1;
            }
        }
        out.push(']');
    }
    // A root of many folders until the file count is reached.
    out.push_str(r#"[{"name":"/bench"}"#);
    while made < files {
        out.push(',');
        folder(&mut out, 1, &mut made, files, &mut next);
    }
    out.push_str("]]");
    out
}

fn main() {
    let json = export(1_000_000);
    let t = Instant::now();
    let tree = ncdu::import(json.as_bytes()).expect("generated export parses");
    let nodes = tree.items(ROOT) + 1;
    println!(
        "tree: {nodes} nodes imported in {:.0} ms",
        t.elapsed().as_secs_f64() * 1e3
    );
    let area = Rect::new(0.0, 0.0, 1600.0, 1000.0);
    let opts = LayoutOptions::default();
    let mut best_layout = f64::MAX;
    let mut l = layout(&tree, ROOT, area, SizeMode::Apparent, &opts);
    for _ in 0..5 {
        let t = Instant::now();
        l = layout(&tree, ROOT, area, SizeMode::Apparent, &opts);
        best_layout = best_layout.min(t.elapsed().as_secs_f64() * 1e3);
    }
    let style = Style {
        cushions: true,
        palette: MapPalette::new(true, [0x0a, 0x0a, 0x0a]),
    };
    let colours: Vec<_> = l
        .tiles
        .iter()
        .map(|t| style.palette.class(t.class))
        .collect();
    let threads = std::thread::available_parallelism()
        .map_or(8, |n| n.get())
        .min(16);
    let mut best_render = f64::MAX;
    for _ in 0..5 {
        let t = Instant::now();
        let img = render(&l, &colours, &style, 3200, 2000, 2.0, threads);
        best_render = best_render.min(t.elapsed().as_secs_f64() * 1e3);
        std::hint::black_box(img);
    }
    let t = Instant::now();
    let mut hits = 0;
    for i in 0..100_000u32 {
        let (x, y) = (f64::from(i % 1600), f64::from((i * 7) % 1000));
        hits += usize::from(l.hit_index(x, y).is_some());
    }
    let hit_ms = t.elapsed().as_secs_f64() * 1e3 / 100_000.0;
    let ok = best_layout <= 30.0 && best_render <= 40.0 && hit_ms <= 0.1;
    println!(
        "layout: {} tiles in {best_layout:.1} ms (budget 30) · render 3200×2000 on {threads} threads: \
         {best_render:.1} ms (budget 40) · hit-test {:.4} ms ({hits} hits; budget 0.1){}",
        l.tiles.len(),
        hit_ms,
        if ok { "" } else { " · OVER BUDGET" }
    );
    if !ok {
        std::process::exit(1);
    }
}
