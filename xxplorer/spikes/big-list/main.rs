//! Spike 4 (plan §9 M0): can a GPUI `uniform_list` show 100k entries with live inserts at the
//! monitor's refresh rate, in list layout (the real `Shell`) and in an icon-grid layout?
//!
//! Usage:
//!   spike-big-list                 # GUI benchmark, prints frame-interval stats, then quits
//!   spike-big-list --list-dir DIR  # time xx_core::fs::list_dir on a real directory
//!
//! Each GUI phase runs ~8 s: the view scrolls 3 rows per frame and 200 new entries are
//! inserted at their sorted positions every 12 frames.

use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime};

use gpui::{
    App, AppContext, Context, Entity, FontWeight, IntoElement, ParentElement, Render,
    ScrollStrategy, Styled, UniformListScrollHandle, Window, div, prelude::*, px, uniform_list,
};
use xx_core::Entry;
use xx_ui::assets::Assets;
use xx_ui::shell::Shell;
use xx_ui::theme::palette;
use xx_ui::widgets::icon;

const N: usize = 100_000;
const PHASE: Duration = Duration::from_secs(8);

fn synthetic(n: usize, salt: usize) -> Vec<Entry> {
    let exts = ["rs", "toml", "md", "png", "mp4", "zst", "txt", "json"];
    (0..n)
        .map(|i| {
            let k = i.wrapping_mul(2_654_435_761).wrapping_add(salt) % 1_000_003;
            let is_dir = k % 17 == 0;
            let name = if is_dir {
                format!("folder-{k}")
            } else {
                format!("file-{k}.{}", exts[k % exts.len()])
            };
            Entry::new(
                PathBuf::from("/bench").join(name),
                is_dir,
                (k * 37) as u64,
                Some(SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000 + k as u64)),
            )
        })
        .collect()
}

#[derive(Default)]
struct Stats {
    intervals_ms: Vec<f64>,
}

impl Stats {
    fn report(&self, name: &str, refresh_ms: f64) -> String {
        let mut v = self.intervals_ms.clone();
        v.sort_by(f64::total_cmp);
        let pct = |p: f64| v[((v.len() as f64 - 1.0) * p).round() as usize];
        let over = v.iter().filter(|&&x| x > refresh_ms * 1.5).count();
        format!(
            "{name}: frames={} fps={:.1} p50={:.2}ms p95={:.2}ms p99={:.2}ms max={:.2}ms dropped(>1.5x vsync)={} ({:.2}%)",
            v.len(),
            1000.0 / (v.iter().sum::<f64>() / v.len() as f64),
            pct(0.50),
            pct(0.95),
            pct(0.99),
            v.last().copied().unwrap_or(0.0),
            over,
            100.0 * over as f64 / v.len() as f64,
        )
    }
}

/// Icon-view stand-in: rows of fixed-width tiles in a `uniform_list` (plan §3.2 icon view).
struct Grid {
    entries: Vec<Entry>,
    cols: usize,
    scroll: UniformListScrollHandle,
}

impl Render for Grid {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette(cx);
        let width = f32::from(window.viewport_size().width) - 220.0 - 32.0;
        self.cols = ((width / 120.0).floor() as usize).max(1);
        let cols = self.cols;
        let rows = self.entries.len().div_ceil(cols);
        let list = uniform_list(
            "grid",
            rows,
            cx.processor(move |this, range: std::ops::Range<usize>, _, _| {
                range
                    .map(|r| {
                        let start = r * cols;
                        let end = (start + cols).min(this.entries.len());
                        div()
                            .id(r)
                            .w_full()
                            .h(px(120.))
                            .flex()
                            .gap(px(8.))
                            .children(this.entries[start..end].iter().map(|e| {
                                div()
                                    .w(px(112.))
                                    .flex()
                                    .flex_col()
                                    .items_center()
                                    .gap(px(4.))
                                    .py(px(10.))
                                    .child(if e.is_dir {
                                        icon("folder-filled", 60., p.folder_fill)
                                    } else {
                                        icon("file", 48., p.text_muted)
                                    })
                                    .child(
                                        div()
                                            .max_w_full()
                                            .overflow_hidden()
                                            .text_ellipsis()
                                            .whitespace_nowrap()
                                            .child(e.display_name.clone()),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(12.))
                                            .text_color(p.text_muted)
                                            .child(xx_core::format_size(e.size)),
                                    )
                            }))
                    })
                    .collect::<Vec<_>>()
            }),
        )
        .track_scroll(&self.scroll)
        .size_full()
        .p(px(16.));
        div()
            .size_full()
            .flex()
            .bg(p.background)
            .text_color(p.text)
            .font_family(xx_ui::assets::SANS)
            .text_size(px(14.))
            .child(
                div()
                    .w(px(220.))
                    .h_full()
                    .bg(p.surface)
                    .font_weight(FontWeight::SEMIBOLD)
                    .p(px(12.))
                    .child("Grid phase"),
            )
            .child(list)
    }
}

enum Phase {
    List,
    Grid(Entity<Grid>),
}

struct Bench {
    shell: Entity<Shell>,
    phase: Phase,
    phase_start: Instant,
    last: Option<Instant>,
    frame: usize,
    salt: usize,
    stats: Stats,
    results: Vec<String>,
    refresh_ms: f64,
}

impl Bench {
    fn tick(&mut self, cx: &mut Context<Self>) {
        self.frame += 1;
        let insert = std::env::var_os("NO_INSERT").is_none() && self.frame.is_multiple_of(12);
        if insert {
            self.salt += 1;
        }
        let new = insert.then(|| synthetic(200, self.salt * 7_919));
        let row = self.frame * 3;
        match &self.phase {
            Phase::List => self.shell.update(cx, |s, cx| {
                let n = s.entries().len();
                s.scroll_to(row % n, cx);
                if let Some(new) = new {
                    s.insert_entries(new, cx);
                }
            }),
            Phase::Grid(grid) => grid.update(cx, |g, cx| {
                let rows = g.entries.len().div_ceil(g.cols);
                g.scroll.scroll_to_item(row % rows, ScrollStrategy::Top);
                if let Some(new) = new {
                    xx_core::fs::merge_sorted(&mut g.entries, new);
                }
                cx.notify();
            }),
        }
    }
}

impl Render for Bench {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let now = Instant::now();
        // Skip the first second of each phase (shader compile, glyph atlas warm-up).
        if let Some(last) = self.last
            && now.duration_since(self.phase_start) > Duration::from_secs(1)
        {
            self.stats
                .intervals_ms
                .push(now.duration_since(last).as_secs_f64() * 1000.0);
        }
        self.last = Some(now);

        if now.duration_since(self.phase_start) > PHASE {
            let name = match self.phase {
                Phase::List => "list (real Shell, 100k + inserts)",
                Phase::Grid(_) => "icon grid (100k + inserts)",
            };
            self.results.push(self.stats.report(name, self.refresh_ms));
            self.stats = Stats::default();
            self.phase_start = now;
            self.last = None;
            self.frame = 0;
            match self.phase {
                Phase::List => {
                    let entries = self.shell.read(cx).entries().to_vec();
                    self.phase = Phase::Grid(cx.new(|_| Grid {
                        entries,
                        cols: 1,
                        scroll: UniformListScrollHandle::new(),
                    }));
                }
                Phase::Grid(_) => {
                    for r in &self.results {
                        println!("{r}");
                    }
                    cx.quit();
                }
            }
        }
        self.tick(cx);
        window.request_animation_frame();
        match &self.phase {
            Phase::List => self.shell.clone().into_any_element(),
            Phase::Grid(g) => g.clone().into_any_element(),
        }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).map(String::as_str) == Some("--list-dir") {
        let dir = PathBuf::from(args.get(2).expect("--list-dir DIR"));
        for run in 0..3 {
            let t = Instant::now();
            let v = xx_core::fs::list_dir(&dir, &Default::default()).expect("list");
            println!(
                "list_dir run {run}: {} entries in {:?}",
                v.len(),
                t.elapsed()
            );
        }
        return;
    }

    let t = Instant::now();
    let mut entries = synthetic(N, 0);
    let gen_time = t.elapsed();
    let t = Instant::now();
    xx_core::fs::sort_entries(&mut entries);
    println!(
        "generate {N}: {gen_time:?}, natural sort: {:?}",
        t.elapsed()
    );

    let refresh_ms: f64 = std::env::var("REFRESH_HZ")
        .ok()
        .and_then(|s| s.parse::<f64>().ok())
        .map_or(1000.0 / 144.0, |hz| 1000.0 / hz);

    gpui_platform::application()
        .with_assets(Assets)
        .run(move |cx: &mut App| {
            xx_ui::init(cx);
            let mut opts = xx_ui::window_options(cx);
            opts.titlebar = Some(gpui::TitlebarOptions {
                title: Some("spike-big-list".into()),
                ..Default::default()
            });
            cx.open_window(opts, move |window, cx| {
                xx_ui::theme::apply(
                    xx_ui::theme::ThemeChoice::ShadcnDark,
                    window.appearance(),
                    cx,
                );
                let shell = cx.new(|cx| {
                    let mut s = Shell::new("/".into(), cx);
                    s.set_entries(entries, cx);
                    s
                });
                cx.new(|_| Bench {
                    shell,
                    phase: Phase::List,
                    phase_start: Instant::now(),
                    last: None,
                    frame: 0,
                    salt: 0,
                    stats: Stats::default(),
                    results: Vec::new(),
                    refresh_ms,
                })
            })
            .expect("window");
            cx.activate(true);
        });
}
