//! Spike D0.2 (plan-ncdu.md §13): can GPUI draw a disk-usage treemap smoothly, and how?
//!
//! `--bench`: headless costs of the squarified layout (with the 4×4 px minimum tile), cushion
//! rendering into an RGBA buffer, and grid hit-testing, for trees of 10k–5M files.
//!
//! Default: a window that draws, each frame, one of
//!   quads-N  N flat tiles as GPUI quads (no minimum tile, to find the ceiling), or
//!   image    the cushion-shaded treemap as one `RenderImage`,
//!   updates  the same, replaced by a newly uploaded image every 250 ms (a live scan),
//! with a hover outline that moves every frame, and reports frame intervals and the time spent
//! in the paint closure. Run it on the private headless labwc or on KWin.
//!
//!   spike-du-treemap --bench
//!   spike-du-treemap [--phases quads-10000,quads-100000,quads-1000000,image,updates] [--secs 6]

mod treemap;

use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{
    App, AppContext, Bounds, Context, Corners, IntoElement, Pixels, Render, RenderImage, Window,
    WindowBounds, WindowOptions, canvas, div, point, prelude::*, px, rgb, size,
};
use treemap::{HitGrid, LayoutOptions, Rect, Tile, layout, render_cushions, synthetic};

fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1000.0
}

fn bench() {
    println!(
        "| files | nodes | map | tiles drawn | layout | cushions, 1 thread | cushions, 8 threads | hit-test (avg) | grid build |"
    );
    println!("|---|---|---|---|---|---|---|---|---|");
    for &leaves in &[10_000usize, 100_000, 1_000_000, 5_000_000] {
        let tree = synthetic(leaves, 42);
        for &(w, h, scale) in &[(1600.0, 1000.0, 1.0), (1600.0, 1000.0, 2.0)] {
            let area = Rect {
                x: 0.0,
                y: 0.0,
                w,
                h,
            };
            let t = Instant::now();
            let tiles = layout(&tree, area, &LayoutOptions::default());
            let lay = t.elapsed();
            let t = Instant::now();
            let buf = render_cushions(&tiles, (w * scale) as usize, (h * scale) as usize, scale);
            let ren = t.elapsed();
            std::hint::black_box(&buf);
            let t = Instant::now();
            let par = treemap::render_cushions_parallel(
                &tiles,
                (w * scale) as usize,
                (h * scale) as usize,
                scale,
                8,
            );
            let ren8 = t.elapsed();
            assert!(par == buf, "bands render the same image");
            let t = Instant::now();
            let grid = HitGrid::new(&tiles, area, 16.0);
            let grid_t = t.elapsed();
            let mut rng = treemap::Rng::new(5);
            let n = 100_000;
            let t = Instant::now();
            let mut found = 0;
            for _ in 0..n {
                if grid.hit(&tiles, rng.unit() * w, rng.unit() * h).is_some() {
                    found += 1;
                }
            }
            let hit = t.elapsed().as_secs_f64() * 1e6 / n as f64;
            std::hint::black_box(found);
            println!(
                "| {leaves} | {} | {w}×{h} @{scale}× | {} | {:.1} ms | {:.1} ms | {:.1} ms | {:.2} µs | {:.1} ms |",
                tree.nodes.len(),
                tiles.len(),
                ms(lay),
                ms(ren),
                ms(ren8),
                hit,
                ms(grid_t),
            );
        }
    }
}

#[derive(Clone)]
enum Phase {
    Quads(usize),
    Image,
    /// The image replaced by a newly uploaded one every 250 ms, as during a live scan.
    Updates,
}

impl Phase {
    fn name(&self) -> String {
        match self {
            Phase::Quads(n) => format!("quads-{n}"),
            Phase::Image => "image".into(),
            Phase::Updates => "updates".into(),
        }
    }
}

#[derive(Default)]
struct Stats {
    intervals: Vec<f64>,
    paint: Vec<f64>,
    /// Frames that uploaded a new image (the `updates` phase): paint time and frame interval.
    upload_paint: Vec<f64>,
    upload_intervals: Vec<f64>,
    /// Frames rendered while the window was the active one (KWin throttles others).
    active: usize,
    rendered: usize,
}

fn pct(v: &mut [f64], p: f64) -> f64 {
    if v.is_empty() {
        return 0.0;
    }
    v.sort_by(f64::total_cmp);
    v[((v.len() - 1) as f64 * p) as usize]
}

struct Bench {
    phases: Vec<Phase>,
    phase: usize,
    phase_start: Instant,
    last: Option<Instant>,
    frame: u64,
    secs: f64,
    /// Tiles for the current phase, laid out for the canvas size.
    tiles: Arc<Vec<Tile>>,
    tiles_for: Option<(String, (f32, f32))>,
    image: Option<(Arc<RenderImage>, (f32, f32))>,
    stats: Arc<std::sync::Mutex<Stats>>,
    results: Vec<String>,
    prep_ms: f64,
    /// `updates`: distinct images (same pixels, new ids, so each swap uploads) to cycle through.
    pool: Vec<Arc<RenderImage>>,
    pool_ix: usize,
    last_swap: Instant,
    /// The previous frame uploaded an image, so this frame's interval is the upload frame's.
    prev_uploaded: bool,
    refresh_ms: f64,
}

impl Bench {
    fn prepare(&mut self, w: f32, h: f32, scale: f32) {
        let phase = &self.phases[self.phase];
        let key = (phase.name(), (w, h));
        if self.tiles_for.as_ref() == Some(&key) {
            return;
        }
        let area = Rect {
            x: 0.0,
            y: 0.0,
            w: f64::from(w),
            h: f64::from(h),
        };
        let t = Instant::now();
        match phase {
            Phase::Quads(n) => {
                // No minimum tile: about n leaves drawn, to find GPUI's ceiling.
                let tree = synthetic(*n, 42);
                let opts = LayoutOptions {
                    min_area: 0.0,
                    ..LayoutOptions::default()
                };
                let mut tiles = layout(&tree, area, &opts);
                tiles.retain(|t| !t.is_dir);
                self.tiles = Arc::new(tiles);
                self.image = None;
            }
            Phase::Image | Phase::Updates => {
                let tree = synthetic(1_000_000, 42);
                let tiles = layout(&tree, area, &LayoutOptions::default());
                // IMG_SCALE < 1 renders a lower-resolution image (profiling knob).
                let res: f32 = std::env::var("IMG_SCALE")
                    .ok()
                    .and_then(|v| v.parse().ok())
                    .unwrap_or(1.0);
                let (pw, ph) = ((w * scale * res) as u32, (h * scale * res) as u32);
                let buf = treemap::render_cushions_parallel(
                    &tiles,
                    pw as usize,
                    ph as usize,
                    f64::from(scale * res),
                    8,
                );
                let make = |buf: Vec<u8>| {
                    let img = image::RgbaImage::from_raw(pw, ph, buf).expect("buffer size");
                    Arc::new(RenderImage::new(vec![image::Frame::new(img)]))
                };
                self.pool = (0..4).map(|_| make(buf.clone())).collect();
                self.pool_ix = 0;
                self.image = Some((make(buf), (w, h)));
                self.tiles = Arc::new(tiles);
            }
        }
        self.prep_ms = ms(t.elapsed());
        self.tiles_for = Some(key);
    }
}

impl Render for Bench {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let now = Instant::now();
        if let Some(last) = self.last
            && now.duration_since(self.phase_start) > Duration::from_secs(1)
        {
            let mut st = self.stats.lock().unwrap();
            if self.prev_uploaded {
                st.upload_intervals.push(ms(now - last));
            } else {
                st.intervals.push(ms(now - last));
            }
        }
        self.prev_uploaded = false;
        {
            let mut st = self.stats.lock().unwrap();
            st.rendered += 1;
            if window.is_window_active() {
                st.active += 1;
            }
        }
        self.last = Some(now);
        if now.duration_since(self.phase_start).as_secs_f64() > self.secs {
            let mut st = std::mem::take(&mut *self.stats.lock().unwrap());
            let frames = st.intervals.len();
            let slow = 1.5 * self.refresh_ms;
            let dropped = st.intervals.iter().filter(|&&i| i > slow).count()
                + st.upload_intervals.iter().filter(|&&i| i > slow).count();
            let frames = frames + st.upload_intervals.len();
            let fps = frames as f64 / (self.secs - 1.0);
            let uploads = if st.upload_intervals.is_empty() {
                String::new()
            } else {
                format!(
                    " uploads: {} frames, interval p50 {:.2} max {:.2} ms, paint p50 {:.2} max {:.2} ms |",
                    st.upload_intervals.len(),
                    pct(&mut st.upload_intervals, 0.5),
                    pct(&mut st.upload_intervals, 1.0),
                    pct(&mut st.upload_paint, 0.5),
                    pct(&mut st.upload_paint, 1.0),
                )
            };
            let active = 100.0 * st.active as f64 / st.rendered.max(1) as f64;
            let line = format!(
                "| {} | {} | {:.0} ms | {frames} | {fps:.1} | {active:.0}% | {dropped} | {:.2} | {:.2} | {:.2} | {:.2} | {:.2} | {:.2} |{uploads}",
                self.phases[self.phase].name(),
                self.tiles.len(),
                self.prep_ms,
                pct(&mut st.intervals, 0.5),
                pct(&mut st.intervals, 0.95),
                pct(&mut st.intervals, 0.99),
                pct(&mut st.paint, 0.5),
                pct(&mut st.paint, 0.95),
                pct(&mut st.paint, 0.99),
            );
            println!("{line}");
            self.results.push(line);
            self.phase += 1;
            self.phase_start = now;
            self.last = None;
            self.tiles_for = None;
            if self.phase == self.phases.len() {
                cx.quit();
                return div().into_any_element();
            }
        }
        self.frame += 1;
        let viewport = window.viewport_size();
        let scale = window.scale_factor();
        self.prepare(f32::from(viewport.width), f32::from(viewport.height), scale);
        window.request_animation_frame();
        let mut uploading = false;
        if matches!(self.phases[self.phase], Phase::Updates)
            && now.duration_since(self.last_swap) >= Duration::from_millis(250)
            && !self.pool.is_empty()
        {
            // A new image (new id): this frame uploads it. Drop the old one from the atlas.
            self.last_swap = now;
            self.pool_ix = (self.pool_ix + 1) % self.pool.len();
            let next = self.pool[self.pool_ix].clone();
            if let Some((old, at)) = self.image.replace((next, (0.0, 0.0))) {
                let _ = window.drop_image(old);
                if let Some(image) = self.image.as_mut() {
                    image.1 = at;
                }
            }
            uploading = true;
            self.prev_uploaded = true;
        }

        let tiles = self.tiles.clone();
        let image = self.image.clone();
        let stats = self.stats.clone();
        let hover = (self.frame.wrapping_mul(7919) as usize) % tiles.len().max(1);
        canvas(
            |_, _, _| {},
            move |bounds: Bounds<Pixels>, _, window: &mut Window, _: &mut App| {
                let t = Instant::now();
                let at = |r: &Rect| {
                    Bounds::new(
                        point(
                            bounds.origin.x + px(r.x as f32),
                            bounds.origin.y + px(r.y as f32),
                        ),
                        size(px(r.w as f32), px(r.h as f32)),
                    )
                };
                match &image {
                    Some((img, _)) => {
                        // DRAW_SCALE < 1 draws the image into a smaller box (profiling knob).
                        let draw: f32 = std::env::var("DRAW_SCALE")
                            .ok()
                            .and_then(|v| v.parse().ok())
                            .unwrap_or(1.0);
                        let target = Bounds::new(
                            bounds.origin,
                            size(bounds.size.width * draw, bounds.size.height * draw),
                        );
                        if let Err(e) = window.paint_image(
                            target,
                            target,
                            Corners::default(),
                            img.clone(),
                            0,
                            false,
                        ) {
                            eprintln!("paint_image failed: {e:#}");
                        }
                    }
                    None => {
                        for tile in tiles.iter() {
                            let [r, g, b] = treemap::colour(tile);
                            let c = (u32::from(r) << 16) | (u32::from(g) << 8) | u32::from(b);
                            window.paint_quad(gpui::fill(at(&tile.rect), rgb(c)));
                        }
                    }
                }
                if let Some(tile) = tiles.get(hover) {
                    window.paint_quad(gpui::outline(
                        at(&tile.rect),
                        rgb(0xffffff),
                        gpui::BorderStyle::Solid,
                    ));
                }
                let mut st = stats.lock().unwrap();
                if uploading {
                    st.upload_paint.push(ms(t.elapsed()));
                } else {
                    st.paint.push(ms(t.elapsed()));
                }
            },
        )
        .size_full()
        .into_any_element()
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|a| a == "--bench") {
        bench();
        return;
    }
    let mut phases = vec![
        Phase::Quads(10_000),
        Phase::Quads(100_000),
        Phase::Quads(1_000_000),
        Phase::Image,
        Phase::Updates,
    ];
    let mut secs = 6.0;
    let mut it = args.iter().skip(1);
    while let Some(a) = it.next() {
        match a.as_str() {
            "--phases" => {
                phases = it
                    .next()
                    .unwrap()
                    .split(',')
                    .map(|p| match p.strip_prefix("quads-") {
                        Some(n) => Phase::Quads(n.parse().unwrap()),
                        None if p == "updates" => Phase::Updates,
                        None => Phase::Image,
                    })
                    .collect()
            }
            "--secs" => secs = it.next().unwrap().parse().unwrap(),
            _ => {}
        }
    }
    println!(
        "| phase | tiles | prepare | frames | fps | active | dropped (>1.5 vsync) | interval p50 | p95 | p99 | paint p50 | p95 | p99 |"
    );
    println!("|---|---|---|---|---|---|---|---|---|---|---|---|---|");
    let refresh_ms = std::env::var("REFRESH_HZ")
        .ok()
        .and_then(|s| s.parse::<f64>().ok())
        .map_or(1000.0 / 144.0, |hz| 1000.0 / hz);
    gpui_platform::application().run(move |cx: &mut App| {
        let bounds = Bounds::centered(None, size(px(1600.), px(1000.)), cx);
        let opts = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            app_id: Some("dev.xxplorer.SpikeTreemap".into()),
            ..WindowOptions::default()
        };
        cx.open_window(opts, move |_, cx| {
            cx.new(|_| Bench {
                phases: phases.clone(),
                phase: 0,
                phase_start: Instant::now(),
                last: None,
                frame: 0,
                secs,
                tiles: Arc::new(Vec::new()),
                tiles_for: None,
                image: None,
                stats: Arc::default(),
                results: Vec::new(),
                prep_ms: 0.0,
                pool: Vec::new(),
                pool_ix: 0,
                last_swap: Instant::now(),
                prev_uploaded: false,
                refresh_ms,
            })
        })
        .expect("window");
        cx.activate(true);
    });
}
