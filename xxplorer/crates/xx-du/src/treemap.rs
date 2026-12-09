//! The treemap (plan-ncdu.md §5): a squarified layout of a [`Tree`] below a node, bounded by
//! pixels rather than node count, with folder header strips; a uniform-grid hit test; and a
//! renderer into a BGRA buffer, cushion-shaded (van Wijk & van de Wetering) or flat, on
//! background threads. Headless; `xx-ui/src/diskusage/` draws the result.
//!
//! Ported from spike D0 (`spikes/du-treemap`), which measured these on a 1M-node tree.

use crate::classes::Class;
use crate::tree::{NodeId, SizeMode, Tree};

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

impl Rect {
    pub fn new(x: f64, y: f64, w: f64, h: f64) -> Self {
        Self { x, y, w, h }
    }

    pub fn contains(&self, x: f64, y: f64) -> bool {
        x >= self.x && x < self.x + self.w && y >= self.y && y < self.y + self.h
    }

    pub fn area(&self) -> f64 {
        self.w.max(0.0) * self.h.max(0.0)
    }
}

/// One drawn rectangle, in paint order (a folder before its children).
#[derive(Clone, Copy, Debug)]
pub struct Tile {
    pub node: NodeId,
    pub rect: Rect,
    /// Levels below the layout's root (the root is 0).
    pub depth: u16,
    pub is_dir: bool,
    pub class: Class,
    /// Modified time (a folder: its newest item), seconds since the epoch; 0 if unknown.
    pub mtime: i64,
    /// A folder with a header strip (its name, drawn by the UI) across its top.
    pub header: bool,
    /// The cushion's coefficients over the tile: x², x, y², y (§5.4).
    pub surface: [f32; 4],
}

#[derive(Clone, Copy, Debug)]
pub struct LayoutOptions {
    /// Tiles smaller than this (px²) merge into their folder (§5.1: 4×4 px).
    pub min_area: f64,
    /// Folders at least this wide and tall get a 1 px inset so nesting reads.
    pub inset_min: f64,
    /// Header strips on folders at least this wide, `header_h` tall (0 turns them off).
    pub header_min_w: f64,
    pub header_h: f64,
    /// Cushion height and its decay per level (van Wijk: h, f).
    pub cushion_h: f64,
    pub cushion_f: f64,
}

impl Default for LayoutOptions {
    fn default() -> Self {
        Self {
            min_area: 16.0,
            inset_min: 12.0,
            header_min_w: 80.0,
            header_h: 18.0,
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

fn unix(t: Option<std::time::SystemTime>) -> i64 {
    t.and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_secs() as i64)
}

/// A laid-out map: tiles in paint order and an index for finding the one under a point.
pub struct Layout {
    pub area: Rect,
    pub root: NodeId,
    pub mode: SizeMode,
    pub tiles: Vec<Tile>,
    /// The header strip's height ([`Tile::header`]).
    pub header_h: f64,
    grid: HitGrid,
}

impl Layout {
    /// The deepest tile under (x, y).
    pub fn hit(&self, x: f64, y: f64) -> Option<&Tile> {
        self.hit_index(x, y).map(|i| &self.tiles[i])
    }

    /// The index in [`Layout::tiles`] of the deepest tile under (x, y).
    pub fn hit_index(&self, x: f64, y: f64) -> Option<usize> {
        self.grid.hit(&self.tiles, x, y)
    }

    /// The tile drawn for `node`, if it was big enough to get one.
    pub fn tile_of(&self, node: NodeId) -> Option<&Tile> {
        self.tiles.iter().find(|t| t.node == node)
    }
}

/// Squarified layout of everything below `root` into `area`, measured in `mode`.
pub fn layout(
    tree: &Tree,
    root: NodeId,
    area: Rect,
    mode: SizeMode,
    opts: &LayoutOptions,
) -> Layout {
    let mut tiles = Vec::new();
    let mut stack = vec![(root, area, 0u16, [0f32; 4], opts.cushion_h)];
    let mut areas: Vec<f64> = Vec::new();
    let mut rects: Vec<Rect> = Vec::new();
    while let Some((node, rect, depth, mut surface, h)) = stack.pop() {
        let is_dir = tree.is_dir(node);
        add_ridge(&mut surface, &rect, h);
        let size = tree.size(node, mode) as f64;
        // The root has the breadcrumb; folders below get a strip when there's room for it
        // and for something under it.
        let header = is_dir
            && depth > 0
            && opts.header_h > 0.0
            && rect.w >= opts.header_min_w
            && rect.h >= opts.header_h * 3.0;
        tiles.push(Tile {
            node,
            rect,
            depth,
            is_dir,
            class: tree.class(node),
            mtime: unix(if is_dir {
                tree.newest(node)
            } else {
                tree.mtime(node)
            }),
            header,
            surface,
        });
        if !is_dir || size <= 0.0 {
            continue;
        }
        let mut inner = if rect.w >= opts.inset_min && rect.h >= opts.inset_min {
            Rect::new(rect.x + 1.0, rect.y + 1.0, rect.w - 2.0, rect.h - 2.0)
        } else {
            rect
        };
        if header {
            inner.y += opts.header_h;
            inner.h -= opts.header_h;
        }
        // Too small for any child to get a tile: skip sorting its children.
        if inner.area() < opts.min_area {
            continue;
        }
        let scale = inner.area() / size;
        // Only children big enough for a tile are sorted (a big folder's long tail of small
        // files would cost most of the layout's time otherwise).
        let mut children: Vec<(u64, NodeId)> = tree
            .children(node)
            .map(|c| (tree.size(c, mode), c))
            .filter(|&(s, _)| s as f64 * scale >= opts.min_area)
            .collect();
        children.sort_by(|a, b| {
            b.0.cmp(&a.0)
                .then_with(|| tree.name(a.1).cmp(tree.name(b.1)))
        });
        areas.clear();
        areas.extend(children.iter().map(|&(s, _)| s as f64 * scale));
        let children: Vec<NodeId> = children.into_iter().map(|(_, c)| c).collect();
        if areas.is_empty() {
            continue;
        }
        // Lay out only the children that are drawn, in the share of the area they take.
        let frac = (areas.iter().sum::<f64>() / inner.area()).min(1.0);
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
            stack.push((children[i], *r, depth + 1, surface, h * opts.cushion_f));
        }
    }
    let grid = HitGrid::new(&tiles, area, 16.0);
    Layout {
        area,
        root,
        mode,
        tiles,
        header_h: opts.header_h,
        grid,
    }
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
                out.push(Rect::new(r.x, y, cw, h));
                y += h;
            }
            r.x += cw;
            r.w -= cw;
        } else {
            let rh = if r.w > 0.0 { sum / r.w } else { 0.0 };
            let mut x = r.x;
            for &a in &areas[i..end] {
                let w = if rh > 0.0 { a / rh } else { 0.0 };
                out.push(Rect::new(x, r.y, w, rh));
                x += w;
            }
            r.y += rh;
            r.h -= rh;
        }
        i = end;
    }
}

/// The map's colours for one theme (§5.3): data colours, not chrome. Classes come in two
/// sets, for dark and light map backgrounds, each at least 3:1 against its background and
/// told apart from each other (checked in `tests/palette.rs`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MapPalette {
    pub background: [u8; 3],
    /// A folder's area its drawn children don't cover (small files merged into it).
    pub folder: [u8; 3],
    pub header: [u8; 3],
    pub classes: [[u8; 3]; Class::COUNT],
    pub dark: bool,
}

impl MapPalette {
    /// The palette over `background`, dark or light.
    pub fn new(dark: bool, background: [u8; 3]) -> Self {
        let mut classes = [[0; 3]; Class::COUNT];
        for c in Class::ALL {
            classes[c as usize] = if dark { c.rgb() } else { c.rgb_light() };
        }
        Self {
            background,
            folder: if dark {
                [0x3a, 0x3a, 0x3f]
            } else {
                [0xb4, 0xb5, 0xbc]
            },
            header: if dark {
                [0x26, 0x26, 0x2a]
            } else {
                [0xc8, 0xc9, 0xcf]
            },
            classes,
            dark,
        }
    }

    pub fn class(&self, class: Class) -> [u8; 3] {
        self.classes[class as usize]
    }

    /// The age scheme (§5.3): a blue → teal → amber ramp, `t` 0 for the oldest and 1 for the
    /// newest. Through teal rather than straight across, so the middle isn't a muddy grey;
    /// every stop is at least 3:1 against the background.
    pub fn age(&self, t: f32) -> [u8; 3] {
        let stops: [[u8; 3]; 3] = if self.dark {
            [[0x4a, 0x6f, 0xb0], [0x3f, 0xa3, 0x9b], [0xf2, 0xc1, 0x4e]]
        } else {
            [[0x2c, 0x45, 0x7a], [0x1f, 0x7a, 0x70], [0xa8, 0x60, 0x00]]
        };
        let t = t.clamp(0.0, 1.0) * 2.0;
        let (a, b, f) = if t <= 1.0 {
            (stops[0], stops[1], t)
        } else {
            (stops[1], stops[2], t - 1.0)
        };
        [0, 1, 2].map(|i| (f32::from(a[i]) + (f32::from(b[i]) - f32::from(a[i])) * f).round() as u8)
    }
}

/// How to paint: cushion-shaded or flat (high contrast, §5.4).
#[derive(Clone, Copy, Debug)]
pub struct Style {
    pub cushions: bool,
    pub palette: MapPalette,
}

/// Fade a colour three quarters of the way to the background (tiles outside the legend's
/// highlighted class).
pub fn dim(c: [u8; 3], background: [u8; 3]) -> [u8; 3] {
    [0, 1, 2].map(|i| ((u16::from(c[i]) + 3 * u16::from(background[i])) / 4) as u8)
}

/// Paint `layout` into a `w × h` BGRA buffer at `scale` device pixels per layout unit, tile
/// `i` in `colours[i]` (the caller picks the scheme and dimming), on `threads` threads in
/// horizontal bands. Each band walks every tile but writes only its own rows (§5.4).
#[allow(clippy::too_many_arguments)]
pub fn render(
    layout: &Layout,
    colours: &[[u8; 3]],
    style: &Style,
    w: usize,
    h: usize,
    scale: f64,
    threads: usize,
) -> Vec<u8> {
    let mut buf = vec![0u8; w * h * 4];
    if w == 0 || h == 0 {
        return buf;
    }
    let rows = h.div_ceil(threads.max(1)).max(1);
    std::thread::scope(|scope| {
        for (i, band) in buf.chunks_mut(rows * w * 4).enumerate() {
            let band_h = band.len() / (w * 4);
            scope.spawn(move || {
                render_band(layout, colours, style, band, w, band_h, i * rows, scale)
            });
        }
    });
    buf
}

#[allow(clippy::too_many_arguments)]
fn render_band(
    layout: &Layout,
    colours: &[[u8; 3]],
    style: &Style,
    buf: &mut [u8],
    w: usize,
    h: usize,
    y_off: usize,
    scale: f64,
) {
    let [br, bg, bb] = style.palette.background;
    for px in buf.as_chunks_mut::<4>().0 {
        *px = [bb, bg, br, 0xff];
    }
    let (band_top, band_bottom) = (y_off, y_off + h);
    // Light from the top left, as WinDirStat.
    let (lx, ly, lz) = {
        let (x, y, z) = (-1.0f32, -1.0f32, 10.0f32);
        let n = (x * x + y * y + z * z).sqrt();
        (x / n, y / n, z / n)
    };
    let (ambient, diffuse) = (0.25f32, 0.75f32);
    let s = scale as f32;
    let to = |v: f64| (v * scale).round().max(0.0) as usize;
    let (ax, ay) = (layout.area.x, layout.area.y);
    let [hr, hg, hb] = style.palette.header;
    for (ti, t) in layout.tiles.iter().enumerate() {
        let x0 = to(t.rect.x - ax);
        let x1 = to(t.rect.x + t.rect.w - ax).min(w);
        let y0 = to(t.rect.y - ay);
        let y1 = to(t.rect.y + t.rect.h - ay);
        if x0 >= x1 || y0 >= y1 {
            continue;
        }
        // Flat mode keeps a 1 px gap right and below file tiles so neighbours read apart.
        let gap = !style.cushions && !t.is_dir && x1 - x0 > 3 && y1 - y0 > 3;
        let (fx1, fy1) = if gap { (x1 - 1, y1 - 1) } else { (x1, y1) };
        let (py0, py1) = (y0.max(band_top), fy1.min(band_bottom));
        if py0 >= py1 {
            continue;
        }
        let [r, g, b] = colours.get(ti).copied().unwrap_or(style.palette.folder);
        let header_end = if t.header {
            to(t.rect.y + 1.0 + layout.header_h - ay)
        } else {
            0
        };
        let [a2, a1, b2, b1] = t.surface;
        for py in py0..py1 {
            let row = (py - band_top) * w * 4;
            if py < header_end {
                for px in x0..fx1 {
                    let o = row + px * 4;
                    buf[o..o + 4].copy_from_slice(&[hb, hg, hr, 0xff]);
                }
                continue;
            }
            if !style.cushions {
                for px in x0..fx1 {
                    let o = row + px * 4;
                    buf[o..o + 4].copy_from_slice(&[b, g, r, 0xff]);
                }
                continue;
            }
            let y = (py as f32 + 0.5) / s + ay as f32;
            let ny = -(2.0 * b2 * y + b1);
            for px in x0..fx1 {
                let x = (px as f32 + 0.5) / s + ax as f32;
                let nx = -(2.0 * a2 * x + a1);
                let cos = (nx * lx + ny * ly + lz) / (nx * nx + ny * ny + 1.0).sqrt();
                let i = ambient + diffuse * cos.max(0.0);
                let o = row + px * 4;
                buf[o] = (f32::from(b) * i).min(255.0) as u8;
                buf[o + 1] = (f32::from(g) * i).min(255.0) as u8;
                buf[o + 2] = (f32::from(r) * i).min(255.0) as u8;
                buf[o + 3] = 0xff;
            }
        }
    }
}

/// A uniform grid of tile indices for hit-testing: deeper tiles later in each cell.
struct HitGrid {
    area: Rect,
    cell: f64,
    cols: usize,
    rows: usize,
    cells: Vec<Vec<u32>>,
}

impl HitGrid {
    fn new(tiles: &[Tile], area: Rect, cell: f64) -> Self {
        let cols = (area.w / cell).ceil().max(0.0) as usize + 1;
        let rows = (area.h / cell).ceil().max(0.0) as usize + 1;
        let mut cells = vec![Vec::new(); cols * rows];
        let at = |v: f64, max: usize| ((v / cell).max(0.0) as usize).min(max - 1);
        for (i, t) in tiles.iter().enumerate() {
            let (c0, r0) = (at(t.rect.x - area.x, cols), at(t.rect.y - area.y, rows));
            let c1 = at(t.rect.x + t.rect.w - area.x, cols);
            let r1 = at(t.rect.y + t.rect.h - area.y, rows);
            for r in r0..=r1 {
                for c in c0..=c1 {
                    cells[r * cols + c].push(i as u32);
                }
            }
        }
        Self {
            area,
            cell,
            cols,
            rows,
            cells,
        }
    }

    fn hit(&self, tiles: &[Tile], x: f64, y: f64) -> Option<usize> {
        if !self.area.contains(x, y) {
            return None;
        }
        let c = ((x - self.area.x) / self.cell) as usize;
        let r = ((y - self.area.y) / self.cell) as usize;
        if c >= self.cols || r >= self.rows {
            return None;
        }
        self.cells[r * self.cols + c]
            .iter()
            .rev()
            .map(|&i| i as usize)
            .find(|&i| tiles[i].rect.contains(x, y))
    }
}
