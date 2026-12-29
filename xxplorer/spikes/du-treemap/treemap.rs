//! The headless half of the treemap spike: a synthetic size-sorted tree, the squarified layout
//! with a minimum tile area, van Wijk cushion shading into an RGBA buffer, and a uniform-grid
//! hit test. These are the pieces plan-ncdu.md §5 moves into `xx-du` in D1.

/// A node of a synthetic tree: children are contiguous and sorted by size, largest first.
#[derive(Clone, Copy, Default)]
pub struct TNode {
    pub size: f64,
    pub first_child: u32,
    pub child_count: u32,
}

pub struct Tree {
    pub nodes: Vec<TNode>,
}

pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Self {
        Rng(seed.max(1))
    }
    pub fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }
    pub fn unit(&mut self) -> f64 {
        (self.next() >> 11) as f64 / (1u64 << 53) as f64
    }
    pub fn range(&mut self, lo: usize, hi: usize) -> usize {
        lo + (self.next() as usize) % (hi - lo + 1)
    }
}

/// A tree with about `leaves` files in nested folders, sizes heavy-tailed (Pareto α 1.2 on
/// 4 KiB), as real disks are: a few huge files, a swarm of small ones.
pub fn synthetic(leaves: usize, seed: u64) -> Tree {
    let mut rng = Rng::new(seed);
    let mut nodes = vec![TNode::default()];
    let mut budget = vec![leaves];
    let mut i = 0;
    while i < nodes.len() {
        // A child's budget is always smaller than its parent's, so this ends.
        let l = budget[i];
        if l <= 1 && i != 0 {
            i += 1;
            continue;
        }
        let (files, mut parts) = if l <= 8 {
            (l, Vec::new())
        } else {
            let mut files = rng.range(0, 8.min(l - 2));
            let mut rest = l - files;
            let dirs = rng.range(1, 12.min(rest / 2).max(1));
            if dirs == 1 && files == 0 {
                // One folder holding everything would never shrink.
                files = 1;
                rest -= 1;
            }
            // Each folder gets at least 1; the rest is spread by random weights.
            let weights: Vec<f64> = (0..dirs).map(|_| rng.unit() + 0.05).collect();
            let sum: f64 = weights.iter().sum();
            let extra = rest - dirs;
            let mut parts: Vec<usize> = weights
                .iter()
                .map(|w| 1 + (extra as f64 * w / sum) as usize)
                .collect();
            let given: usize = parts.iter().sum();
            parts[0] += rest - given;
            (files, parts)
        };
        let first = nodes.len() as u32;
        nodes[i].first_child = first;
        nodes[i].child_count = (files + parts.len()) as u32;
        for _ in 0..files {
            let size = 4096.0 * (1.0 - rng.unit()).powf(-1.0 / 1.2);
            nodes.push(TNode {
                size: size.min(1e12),
                ..TNode::default()
            });
            budget.push(1);
        }
        for part in parts.drain(..) {
            // A part of 1 is a file; anything bigger is a folder to split further.
            let size = if part == 1 {
                (4096.0 * (1.0 - rng.unit()).powf(-1.0 / 1.2)).min(1e12)
            } else {
                0.0
            };
            nodes.push(TNode {
                size,
                ..TNode::default()
            });
            budget.push(part);
        }
        i += 1;
    }
    // Sizes bottom-up (children always come after their parent), then sort each folder's
    // children by size, largest first.
    for i in (0..nodes.len()).rev() {
        let n = nodes[i];
        if n.child_count > 0 {
            let s: f64 = (n.first_child..n.first_child + n.child_count)
                .map(|c| nodes[c as usize].size)
                .sum();
            nodes[i].size = s;
        }
    }
    for i in 0..nodes.len() {
        let n = nodes[i];
        if n.child_count > 1 {
            let (a, b) = (
                n.first_child as usize,
                (n.first_child + n.child_count) as usize,
            );
            nodes[a..b].sort_by(|x, y| y.size.total_cmp(&x.size));
        }
    }
    Tree { nodes }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

/// One drawn rectangle; `surface` holds the cushion's coefficients (x², x, y², y).
#[derive(Clone, Copy)]
pub struct Tile {
    pub node: u32,
    pub rect: Rect,
    #[allow(dead_code)] // the UI uses it for header strips in D3
    pub depth: u16,
    pub is_dir: bool,
    pub surface: [f32; 4],
}

pub struct LayoutOptions {
    /// Tiles smaller than this (px²) merge into their folder.
    pub min_area: f64,
    /// Folders at least this wide and tall get a 1 px inset so nesting reads.
    pub inset_min: f64,
    /// Cushion height and its decay per level (van Wijk: h, f).
    pub cushion_h: f64,
    pub cushion_f: f64,
}

impl Default for LayoutOptions {
    fn default() -> Self {
        Self {
            min_area: 16.0,
            inset_min: 12.0,
            cushion_h: 0.5,
            cushion_f: 0.75,
        }
    }
}

fn add_ridge(s: &mut [f32; 4], r: &Rect, h: f64) {
    // Parabolic ridges in x and y over the tile (van Wijk & van de Wetering 1999).
    let (x1, x2, y1, y2) = (r.x, r.x + r.w, r.y, r.y + r.h);
    if r.w > 0.0 {
        s[0] += (-4.0 * h / r.w) as f32;
        s[1] += (4.0 * h * (x2 + x1) / r.w) as f32;
    }
    if r.h > 0.0 {
        s[2] += (-4.0 * h / r.h) as f32;
        s[3] += (4.0 * h * (y2 + y1) / r.h) as f32;
    }
}

/// Squarified layout of the whole tree into `area`, in paint order (parents before children).
pub fn layout(tree: &Tree, area: Rect, opts: &LayoutOptions) -> Vec<Tile> {
    let mut out = Vec::new();
    let mut stack = vec![(0u32, area, 0u16, [0f32; 4], opts.cushion_h)];
    let mut areas: Vec<f64> = Vec::new();
    let mut rects: Vec<Rect> = Vec::new();
    while let Some((node, rect, depth, mut surface, h)) = stack.pop() {
        let n = tree.nodes[node as usize];
        add_ridge(&mut surface, &rect, h);
        out.push(Tile {
            node,
            rect,
            depth,
            is_dir: n.child_count > 0,
            surface,
        });
        if n.child_count == 0 || n.size <= 0.0 {
            continue;
        }
        let mut inner = rect;
        if rect.w >= opts.inset_min && rect.h >= opts.inset_min {
            inner = Rect {
                x: rect.x + 1.0,
                y: rect.y + 1.0,
                w: rect.w - 2.0,
                h: rect.h - 2.0,
            };
        }
        let scale = inner.w * inner.h / n.size;
        areas.clear();
        let first = n.first_child as usize;
        for child in &tree.nodes[first..first + n.child_count as usize] {
            let a = child.size * scale;
            // Sorted largest first: once one is too small, so is the rest.
            if a < opts.min_area {
                break;
            }
            areas.push(a);
        }
        if areas.is_empty() {
            continue;
        }
        // Lay out only the children that are drawn, in the area they'd take of the whole.
        let shown: f64 = areas.iter().sum();
        let frac = shown / (inner.w * inner.h);
        let region = if inner.w >= inner.h {
            Rect {
                w: inner.w * frac,
                ..inner
            }
        } else {
            Rect {
                h: inner.h * frac,
                ..inner
            }
        };
        rects.clear();
        squarify(&areas, region, &mut rects);
        for (i, r) in rects.iter().enumerate().rev() {
            stack.push((
                (first + i) as u32,
                *r,
                depth + 1,
                surface,
                h * opts.cushion_f,
            ));
        }
    }
    out
}

fn worst(row: &[f64], sum: f64, short: f64) -> f64 {
    let (max, min) = (row[0], row[row.len() - 1]);
    let s2 = sum * sum;
    let w2 = short * short;
    (w2 * max / s2).max(s2 / (w2 * min))
}

/// Bruls, Huizing & van Wijk's squarified layout of `areas` (sorted, largest first) in `r`.
pub fn squarify(areas: &[f64], mut r: Rect, out: &mut Vec<Rect>) {
    let mut i = 0;
    while i < areas.len() {
        let short = r.w.min(r.h).max(1e-9);
        let mut end = i + 1;
        let mut sum = areas[i];
        let mut cur = worst(&areas[i..end], sum, short);
        while end < areas.len() {
            let next_sum = sum + areas[end];
            let next = worst(&areas[i..=end], next_sum, short);
            if next > cur {
                break;
            }
            cur = next;
            sum = next_sum;
            end += 1;
        }
        if r.w >= r.h {
            let cw = if r.h > 0.0 { sum / r.h } else { 0.0 };
            let mut y = r.y;
            for &a in &areas[i..end] {
                let h = if cw > 0.0 { a / cw } else { 0.0 };
                out.push(Rect {
                    x: r.x,
                    y,
                    w: cw,
                    h,
                });
                y += h;
            }
            r.x += cw;
            r.w -= cw;
        } else {
            let rh = if r.w > 0.0 { sum / r.w } else { 0.0 };
            let mut x = r.x;
            for &a in &areas[i..end] {
                let w = if rh > 0.0 { a / rh } else { 0.0 };
                out.push(Rect {
                    x,
                    y: r.y,
                    w,
                    h: rh,
                });
                x += w;
            }
            r.y += rh;
            r.h -= rh;
        }
        i = end;
    }
}

/// Twelve hues for file-type classes (the spike colours by node index).
pub const PALETTE: [[u8; 3]; 12] = [
    [0x4e, 0x79, 0xa7],
    [0xf2, 0x8e, 0x2b],
    [0x59, 0xa1, 0x4f],
    [0xb0, 0x7a, 0xa1],
    [0xed, 0xc9, 0x48],
    [0x76, 0xb7, 0xb2],
    [0xff, 0x9d, 0xa7],
    [0x9c, 0x75, 0x5f],
    [0xba, 0xb0, 0xac],
    [0x5f, 0x8f, 0xd6],
    [0xd3, 0x72, 0x95],
    [0x8c, 0xd1, 0x7d],
];

pub fn colour(tile: &Tile) -> [u8; 3] {
    if tile.is_dir {
        [0x9a, 0x9a, 0xa0]
    } else {
        PALETTE[tile.node as usize % PALETTE.len()]
    }
}

/// Cushion-shade `tiles` into a `w × h` BGRA buffer (GPUI's `RenderImage` order) at `scale`
/// device pixels per layout unit. Tiles paint in order, so children overwrite their folder.
pub fn render_cushions(tiles: &[Tile], w: usize, h: usize, scale: f64) -> Vec<u8> {
    let mut buf = vec![0u8; w * h * 4];
    render_band(tiles, &mut buf, w, h, 0, scale);
    buf
}

/// [`render_cushions`] split into horizontal bands rendered on `threads` threads. Each band
/// walks every tile but writes only its own rows, so no locking is needed.
pub fn render_cushions_parallel(
    tiles: &[Tile],
    w: usize,
    h: usize,
    scale: f64,
    threads: usize,
) -> Vec<u8> {
    let mut buf = vec![0u8; w * h * 4];
    let rows = h.div_ceil(threads.max(1));
    std::thread::scope(|scope| {
        for (i, band) in buf.chunks_mut(rows * w * 4).enumerate() {
            let band_h = band.len() / (w * 4);
            scope.spawn(move || render_band(tiles, band, w, band_h, i * rows, scale));
        }
    });
    buf
}

/// Shade the rows `y_off .. y_off + h` of a `w`-wide image into `buf`.
fn render_band(tiles: &[Tile], buf: &mut [u8], w: usize, h: usize, y_off: usize, scale: f64) {
    let (band_top, band_bottom) = (y_off, y_off + h);
    // Light from the top left, as WinDirStat.
    let (lx, ly, lz) = {
        let (x, y, z) = (-1.0f32, -1.0f32, 10.0f32);
        let n = (x * x + y * y + z * z).sqrt();
        (x / n, y / n, z / n)
    };
    let (ambient, diffuse) = (0.25f32, 0.75f32);
    let s = scale as f32;
    for t in tiles {
        let x0 = (t.rect.x * scale).round().max(0.0) as usize;
        let y0 = ((t.rect.y * scale).round().max(0.0) as usize).max(band_top);
        let x1 = (((t.rect.x + t.rect.w) * scale).round() as usize).min(w);
        let y1 = (((t.rect.y + t.rect.h) * scale).round() as usize).min(band_bottom);
        if x0 >= x1 || y0 >= y1 {
            continue;
        }
        let [r, g, b] = colour(t);
        let [a2, a1, b2, b1] = t.surface;
        for py in y0..y1 {
            let y = (py as f32 + 0.5) / s;
            let ny = -(2.0 * b2 * y + b1);
            let row = (py - band_top) * w * 4;
            for px in x0..x1 {
                let x = (px as f32 + 0.5) / s;
                let nx = -(2.0 * a2 * x + a1);
                let cos = (nx * lx + ny * ly + lz) / (nx * nx + ny * ny + 1.0).sqrt();
                let i = ambient + diffuse * cos.max(0.0);
                let o = row + px * 4;
                buf[o] = (f32::from(b) * i).min(255.0) as u8;
                buf[o + 1] = (f32::from(g) * i).min(255.0) as u8;
                buf[o + 2] = (f32::from(r) * i).min(255.0) as u8;
                buf[o + 3] = 255;
            }
        }
    }
}

/// A uniform grid of tile indices for hit-testing: deepest tiles last in each cell.
pub struct HitGrid {
    cell: f64,
    cols: usize,
    rows: usize,
    cells: Vec<Vec<u32>>,
}

impl HitGrid {
    pub fn new(tiles: &[Tile], area: Rect, cell: f64) -> Self {
        let cols = (area.w / cell).ceil() as usize + 1;
        let rows = (area.h / cell).ceil() as usize + 1;
        let mut cells = vec![Vec::new(); cols * rows];
        for (i, t) in tiles.iter().enumerate() {
            let c0 = (t.rect.x / cell) as usize;
            let r0 = (t.rect.y / cell) as usize;
            let c1 = (((t.rect.x + t.rect.w) / cell) as usize).min(cols - 1);
            let r1 = (((t.rect.y + t.rect.h) / cell) as usize).min(rows - 1);
            for r in r0..=r1 {
                for c in c0..=c1 {
                    cells[r * cols + c].push(i as u32);
                }
            }
        }
        Self {
            cell,
            cols,
            rows,
            cells,
        }
    }

    /// The deepest tile under (x, y).
    pub fn hit(&self, tiles: &[Tile], x: f64, y: f64) -> Option<u32> {
        let c = (x / self.cell) as usize;
        let r = (y / self.cell) as usize;
        if c >= self.cols || r >= self.rows {
            return None;
        }
        self.cells[r * self.cols + c]
            .iter()
            .rev()
            .copied()
            .find(|&i| {
                let t = &tiles[i as usize].rect;
                x >= t.x && x < t.x + t.w && y >= t.y && y < t.y + t.h
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn squarify_fills_the_rect_without_overlap() {
        let mut rng = Rng::new(7);
        for _ in 0..200 {
            let n = rng.range(1, 60);
            let mut areas: Vec<f64> = (0..n).map(|_| rng.unit() * 100.0 + 0.01).collect();
            areas.sort_by(|a, b| b.total_cmp(a));
            let total: f64 = areas.iter().sum();
            let w = rng.unit() * 500.0 + 1.0;
            let r = Rect {
                x: 3.0,
                y: 5.0,
                w,
                h: total / w,
            };
            let mut out = Vec::new();
            squarify(&areas, r, &mut out);
            let covered: f64 = out.iter().map(|q| q.w * q.h).sum();
            assert!((covered - total).abs() / total < 1e-9);
            for (a, q) in areas.iter().zip(&out) {
                assert!((q.w * q.h - a).abs() / a < 1e-6);
                assert!(q.x >= r.x - 1e-6 && q.x + q.w <= r.x + r.w + 1e-6);
                assert!(q.y >= r.y - 1e-6 && q.y + q.h <= r.y + r.h + 1e-6);
            }
            for i in 0..out.len() {
                for j in i + 1..out.len() {
                    let (a, b) = (out[i], out[j]);
                    let ox = (a.x + a.w).min(b.x + b.w) - a.x.max(b.x);
                    let oy = (a.y + a.h).min(b.y + b.h) - a.y.max(b.y);
                    assert!(ox <= 1e-6 || oy <= 1e-6, "tiles {i} and {j} overlap");
                }
            }
        }
    }

    #[test]
    fn hit_test_matches_brute_force() {
        let tree = synthetic(5_000, 3);
        let area = Rect {
            x: 0.0,
            y: 0.0,
            w: 800.0,
            h: 500.0,
        };
        let tiles = layout(&tree, area, &LayoutOptions::default());
        let grid = HitGrid::new(&tiles, area, 16.0);
        let mut rng = Rng::new(11);
        for _ in 0..2_000 {
            let (x, y) = (rng.unit() * 800.0, rng.unit() * 500.0);
            let brute = tiles.iter().enumerate().rev().find(|(_, t)| {
                x >= t.rect.x && x < t.rect.x + t.rect.w && y >= t.rect.y && y < t.rect.y + t.rect.h
            });
            let deepest = brute.map(|(i, _)| i as u32);
            let got = grid.hit(&tiles, x, y);
            // Same tile, or the same depth (siblings sharing an edge).
            assert_eq!(
                got.map(|i| tiles[i as usize].depth),
                deepest.map(|i| tiles[i as usize].depth)
            );
        }
    }
}
