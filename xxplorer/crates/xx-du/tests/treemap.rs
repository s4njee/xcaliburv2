//! The treemap layout (plan-ncdu.md §5.1) on real scanned trees: areas add up, siblings don't
//! overlap, every tile sits inside its folder, small items merge, and the hit grid agrees with
//! a brute-force search.

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use xx_du::treemap::{LayoutOptions, MapPalette, Rect, Style, layout, render};
use xx_du::{ROOT, ScanOptions, SizeMode, Tree, scan_path};

fn write(path: &Path, bytes: usize) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, vec![b'x'; bytes]).unwrap();
}

/// A tree with a spread of sizes: big files, many small ones, nested folders, an empty folder.
fn fixture(root: &Path) -> Tree {
    let mut seed = 7u64;
    let mut next = || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    for d in 0..6 {
        for f in 0..(5 + d * 7) {
            let size = 4096 * (1 + (next() % 64) as usize) * if f == 0 { 40 } else { 1 };
            write(&root.join(format!("d{d}/sub{}/f{f}.bin", f % 3)), size);
        }
    }
    write(&root.join("big.iso"), 4 << 20);
    std::fs::create_dir_all(root.join("empty")).unwrap();
    scan_path(
        root,
        &ScanOptions::default(),
        &Arc::new(AtomicBool::new(false)),
        |_, _| {},
    )
}

#[test]
fn tiles_fill_nest_and_never_overlap() {
    let d = tempfile::tempdir().unwrap();
    let tree = fixture(d.path());
    for mode in [SizeMode::Allocated, SizeMode::Apparent] {
        for area in [
            Rect::new(0.0, 0.0, 1200.0, 800.0),
            Rect::new(10.0, 20.0, 300.0, 700.0),
        ] {
            let l = layout(&tree, ROOT, area, mode, &LayoutOptions::default());
            assert_eq!(l.tiles[0].node, ROOT);
            assert_eq!(l.tiles[0].rect, area);
            // Each tile's parent tile comes earlier and contains it.
            let mut at = std::collections::HashMap::new();
            for (i, t) in l.tiles.iter().enumerate() {
                at.insert(t.node, i);
                if t.node == ROOT {
                    continue;
                }
                let p = &l.tiles[at[&tree.parent(t.node).unwrap()]];
                let (r, q) = (t.rect, p.rect);
                let e = 1e-6;
                assert!(
                    r.x >= q.x - e
                        && r.y >= q.y - e
                        && r.x + r.w <= q.x + q.w + e
                        && r.y + r.h <= q.y + q.h + e,
                    "{:?} outside its folder {:?}",
                    r,
                    q
                );
                assert!(
                    r.area() >= LayoutOptions::default().min_area - e,
                    "tiny tile drawn"
                );
            }
            // Siblings: areas proportional to size, no overlaps.
            for (i, p) in l.tiles.iter().enumerate() {
                let kids: Vec<_> = l.tiles[i + 1..]
                    .iter()
                    .filter(|t| tree.parent(t.node) == Some(p.node))
                    .collect();
                for (a, k) in kids.iter().enumerate() {
                    for k2 in &kids[a + 1..] {
                        let (r, s) = (k.rect, k2.rect);
                        let ox = (r.x + r.w).min(s.x + s.w) - r.x.max(s.x);
                        let oy = (r.y + r.h).min(s.y + s.h) - r.y.max(s.y);
                        assert!(ox <= 1e-6 || oy <= 1e-6, "{r:?} overlaps {s:?}");
                    }
                }
                if kids.len() >= 2 {
                    let ratio =
                        |t: &&xx_du::treemap::Tile| t.rect.area() / tree.size(t.node, mode) as f64;
                    let r0 = ratio(&kids[0]);
                    for k in &kids {
                        assert!(
                            (ratio(k) / r0 - 1.0).abs() < 1e-3,
                            "area not proportional to size"
                        );
                    }
                }
            }
            // The hit grid agrees with a brute-force search (deepest tile wins).
            for py in (0..area.h as usize).step_by(7) {
                for px in (0..area.w as usize).step_by(11) {
                    let (x, y) = (area.x + px as f64 + 0.5, area.y + py as f64 + 0.5);
                    let brute = l.tiles.iter().rposition(|t| t.rect.contains(x, y));
                    let hit = l.hit(x, y).map(|t| t as *const _);
                    assert_eq!(hit, brute.map(|i| &l.tiles[i] as *const _), "at ({x}, {y})");
                }
            }
            assert!(l.hit(area.x - 1.0, area.y).is_none());
        }
    }
}

#[test]
fn small_items_merge_and_a_zero_size_root_is_one_tile() {
    let d = tempfile::tempdir().unwrap();
    let tree = fixture(d.path());
    let small = layout(
        &tree,
        ROOT,
        Rect::new(0.0, 0.0, 40.0, 30.0),
        SizeMode::Allocated,
        &LayoutOptions::default(),
    );
    let big = layout(
        &tree,
        ROOT,
        Rect::new(0.0, 0.0, 1600.0, 1000.0),
        SizeMode::Allocated,
        &LayoutOptions::default(),
    );
    assert!(small.tiles.len() < big.tiles.len());
    assert!(small.tiles.len() <= (40 * 30 / 16) + 1, "bounded by pixels");
    let empty = tree
        .find(&d.path().canonicalize().unwrap().join("empty"))
        .unwrap();
    let l = layout(
        &tree,
        empty,
        Rect::new(0.0, 0.0, 100.0, 100.0),
        SizeMode::Apparent,
        &LayoutOptions::default(),
    );
    assert_eq!(l.tiles.len(), 1);
    // The flat image has the map's size and every pixel opaque.
    let style = Style {
        cushions: true,
        palette: MapPalette::new(true, [0x0a, 0x0a, 0x0a]),
    };
    let colours: Vec<_> = big
        .tiles
        .iter()
        .map(|t| style.palette.class(t.class))
        .collect();
    let img = render(&big, &colours, &style, 1600, 1000, 1.0, 8);
    assert_eq!(img.len(), 1600 * 1000 * 4);
    assert!(img.as_chunks::<4>().0.iter().all(|p| p[3] == 0xff));
}
