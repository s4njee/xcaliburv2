//! Richer previews (`docs/research.md` idea 21) in the inspector and Quick Look: SQLite tables,
//! JSON/YAML/TOML trees, CSV tables, hex for binaries, archive contents, font waterfalls, 3D
//! models that turn with the mouse, and `.desktop`/systemd files explained. Reading and parsing
//! are `xx-preview`'s (and `xx-thumb`'s for fonts); this module loads them off the UI thread and
//! draws them.

use std::borrow::Cow;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::scale::px;
use gpui::{
    AnyElement, Context, FontWeight, InteractiveElement, IntoElement, MouseButton, ParentElement,
    Pixels, Point, RenderImage, Role, SharedString, StatefulInteractiveElement, Styled, Window,
    div, img, prelude::*, uniform_list,
};
use xx_core::format_size;
use xx_preview::{Kind, csv, explain, hex, model, sqlite, tree};

use super::Shell;
use crate::theme::Palette;
use crate::widgets::icon;

/// Bytes of a binary file the hex view reads (Quick Look); the pane shows the first lines.
const HEX_LIMIT: usize = 1024 * 1024;
/// Hex lines in the pane.
const PANE_HEX_LINES: usize = 16;
/// Rows the pane shows of a tree, a table or a database's tables.
const PANE_ROWS: usize = 14;
/// Rows Quick Look reads of a database table.
const DB_ROWS: usize = 1000;
/// The pane's content width (the 300 px inspector less its padding).
const PANE_WIDTH: f32 = 252.;
/// The model's starting angle: from the front-right, a little above.
const ORBIT: (f32, f32) = (-0.6, 0.45);
/// Archives larger than this aren't listed in the pane (listing reads all of a compressed tar).
const ARCHIVE_LIMIT: u64 = 1 << 30;

/// What a file shows beyond its text excerpt or thumbnail.
pub(super) enum Special {
    Database(Arc<sqlite::Database>),
    Tree(Arc<tree::Tree>),
    Table(Arc<csv::Table>),
    Hex {
        bytes: Arc<Vec<u8>>,
        file_len: u64,
    },
    Explained(Arc<explain::Explanation>),
    Model {
        mesh: Arc<model::Mesh>,
        pane: Arc<RenderImage>,
    },
    Font {
        pane: Arc<RenderImage>,
        full: Arc<RenderImage>,
        /// The full waterfall's size in design units (it's drawn at twice that).
        full_size: (f32, f32),
    },
    Archive(Arc<ArchiveSummary>),
    /// It looked like one of these but couldn't be read as it.
    Unreadable(String),
}

impl Special {
    fn images(&self) -> Vec<Arc<RenderImage>> {
        match self {
            Special::Model { pane, .. } => vec![pane.clone()],
            Special::Font { pane, full, .. } => vec![pane.clone(), full.clone()],
            _ => Vec::new(),
        }
    }

    /// There's a source view to switch to (the file is text).
    pub(super) fn has_source(&self) -> bool {
        matches!(
            self,
            Special::Tree(..) | Special::Table(_) | Special::Explained(_)
        )
    }
}

pub(super) struct ArchiveSummary {
    pub items: usize,
    pub files: usize,
    pub bytes: u64,
    /// Top-level names, folders first; `true` for a folder.
    pub top: Vec<(String, bool)>,
}

/// A rendered model view: size in device pixels, yaw and pitch in thousandths of a radian.
type ModelKey = (u32, u32, i32, i32);

/// Quick Look's and the pane's interactive state for the current item.
#[derive(Default)]
pub(super) struct RichState {
    pub tree_open: HashSet<u32>,
    pub db_table: usize,
    db_rows: Option<(usize, Result<Arc<sqlite::Rows>, String>)>,
    db_loading: Option<usize>,
    orbit: Option<(f32, f32)>,
    orbit_from: Option<Point<Pixels>>,
    /// The rendered view and what it shows.
    model_image: Option<(ModelKey, Arc<RenderImage>)>,
    model_busy: bool,
    /// Show the file's text instead (Tree, Table, Explained); kept between items.
    pub source: bool,
    /// Images replaced since the last frame, released from the GPU on the next one.
    pub(super) retired: Vec<Arc<RenderImage>>,
}

impl RichState {
    /// A new item: forget the last one's view, keep the source toggle.
    pub(super) fn reset(&mut self) {
        let source = self.source;
        let mut retired = std::mem::take(&mut self.retired);
        retired.extend(self.model_image.take().map(|(_, i)| i));
        *self = RichState {
            source,
            retired,
            ..RichState::default()
        };
    }

    pub(super) fn retire(&mut self, special: &Special) {
        self.retired.extend(special.images());
    }

    fn orbit(&self) -> (f32, f32) {
        self.orbit.unwrap_or(ORBIT)
    }
}

/// RGBA pixels as a GPUI image (which wants BGRA).
fn image(w: u32, h: u32, mut rgba: Vec<u8>) -> Option<Arc<RenderImage>> {
    for p in rgba.as_chunks_mut::<4>().0 {
        p.swap(0, 2);
    }
    image::RgbaImage::from_raw(w, h, rgba)
        .map(|img| Arc::new(RenderImage::new(vec![image::Frame::new(img)])))
}

fn rgb(c: gpui::Hsla) -> [u8; 3] {
    let c = gpui::Rgba::from(c);
    [c.r, c.g, c.b].map(|v| (v * 255.).round() as u8)
}

/// The model's surface colour: a neutral grey that reads on the theme's background.
fn surface(p: &Palette) -> [u8; 3] {
    if p.dark {
        [196, 200, 208]
    } else {
        [150, 156, 168]
    }
}

/// What the loader needs to know about the item.
pub(super) struct Item {
    pub path: PathBuf,
    pub mime: Option<String>,
    pub is_text: bool,
    pub len: u64,
    pub regular: bool,
    pub ink: [u8; 3],
    pub surface: [u8; 3],
}

impl Item {
    pub(super) fn new(e: &xx_core::Entry, is_text: bool, p: &Palette) -> Self {
        Item {
            path: e.path.clone(),
            mime: e.mime.as_deref().map(str::to_owned),
            is_text,
            len: e.size,
            regular: !e.is_dir && e.is_regular_file(),
            ink: rgb(p.text),
            surface: surface(p),
        }
    }
}

fn is_font(mime: &str) -> bool {
    mime.starts_with("font/")
        || matches!(
            mime,
            "application/x-font-ttf" | "application/x-font-otf" | "application/vnd.ms-opentype"
        )
}

/// Not text and nothing else shows it: images, audio, video, documents and archives have
/// thumbnails or players of their own.
fn wants_hex(item: &Item) -> bool {
    let m = item.mime.as_deref().unwrap_or("application/octet-stream");
    !item.is_text
        && item.len > 0
        && !["image/", "audio/", "video/", "font/", "text/", "inode/"]
            .iter()
            .any(|p| m.starts_with(p))
        && !m.contains("pdf")
        && !m.contains("opendocument")
        && !m.contains("officedocument")
        && !m.contains("epub")
        && xx_ops::archive::Format::from_path(&item.path).is_none()
}

/// Load the item's special preview and its extra inspector rows. Blocking: call it off the UI
/// thread.
pub(super) fn load(item: &Item) -> (Option<Special>, Vec<(&'static str, String)>) {
    if !item.regular {
        return (None, Vec::new());
    }
    let name = item
        .path
        .file_name()
        .map(|n| n.as_encoded_bytes())
        .unwrap_or_default();
    let mut details = Vec::new();
    let read_text = || -> Result<String, String> {
        match xx_preview::read_limited(&item.path) {
            Ok(Some(d)) => (xx_preview::text(&d).map(Cow::into_owned))
                .ok_or_else(|| "It isn't text".to_owned()),
            Ok(None) => Err("Too large to show as a tree or table".into()),
            Err(e) => Err(e.to_string()),
        }
    };
    let special = match xx_preview::detect(name, item.mime.as_deref()) {
        Some(Kind::Sqlite) => Some(match sqlite::open(&item.path) {
            Ok(db) => {
                let tables = db.tables.iter().filter(|t| !t.view).count();
                let views = db.tables.len() - tables;
                details.push((
                    "Tables",
                    if views > 0 {
                        format!("{tables} (and {views} views)")
                    } else {
                        tables.to_string()
                    },
                ));
                Special::Database(Arc::new(db))
            }
            Err(e) => Special::Unreadable(e),
        }),
        Some(Kind::Tree(format)) => Some(match read_text().and_then(|t| tree::parse(&t, format)) {
            Ok(t) => {
                details.push(("Contents", format!("{} {}", format.label(), t.summary())));
                Special::Tree(Arc::new(t))
            }
            Err(e) => Special::Unreadable(format!("Not valid {}: {e}", format.label())),
        }),
        Some(Kind::Table(d)) => Some(match read_text() {
            Ok(t) => {
                let table = csv::parse(&t, (d == b'\t').then_some(d));
                details.push((
                    "Table",
                    format!(
                        "{}{} rows × {} columns",
                        table.rows.len().saturating_sub(1),
                        if table.truncated { "+" } else { "" },
                        table.columns
                    ),
                ));
                Special::Table(Arc::new(table))
            }
            Err(e) => Special::Unreadable(e),
        }),
        Some(Kind::DesktopEntry) => read_text()
            .ok()
            .map(|t| Special::Explained(Arc::new(explain::desktop(&t, &item.path)))),
        Some(Kind::SystemdUnit) => read_text()
            .ok()
            .map(|t| Special::Explained(Arc::new(explain::unit(&t, &item.path)))),
        Some(Kind::Model(format)) => Some(match model::load(&item.path, format) {
            Ok(mesh) => {
                details.push((
                    "Triangles",
                    xx_core::format_count(mesh.triangles.len() as u64),
                ));
                if let Some((lo, hi)) = mesh.bounds() {
                    details.push((
                        "Extent",
                        format!(
                            "{} × {} × {}",
                            short(hi[0] - lo[0]),
                            short(hi[1] - lo[1]),
                            short(hi[2] - lo[2])
                        ),
                    ));
                }
                let (w, h) = ((PANE_WIDTH * 2.) as usize, (PANE_WIDTH * 1.5) as usize);
                let style = model::Style {
                    background: [0, 0, 0, 0],
                    surface: item.surface,
                };
                let pixels = model::render(&mesh, ORBIT.0, ORBIT.1, w, h, style);
                match image(w as u32, h as u32, pixels) {
                    Some(pane) => Special::Model {
                        mesh: Arc::new(mesh),
                        pane,
                    },
                    None => Special::Unreadable("Couldn't draw the model".into()),
                }
            }
            Err(e) => Special::Unreadable(e),
        }),
        None if item.mime.as_deref().is_some_and(is_font) => {
            std::fs::read(&item.path).ok().and_then(|data| {
                let (full, info) =
                    xx_thumb::generate::font_waterfall(data.clone(), false, item.ink).ok()?;
                let (pane, _) = xx_thumb::generate::font_waterfall(data, true, item.ink).ok()?;
                details.extend(info);
                let full_size = (full.width() as f32 / 2., full.height() as f32 / 2.);
                Some(Special::Font {
                    pane: image(pane.width(), pane.height(), pane.into_raw())?,
                    full: image(full.width(), full.height(), full.into_raw())?,
                    full_size,
                })
            })
        }
        None if xx_ops::archive::Format::from_path(&item.path).is_some()
            && item.len <= ARCHIVE_LIMIT =>
        {
            archive(&item.path).map(|s| {
                details.push((
                    "Contains",
                    format!(
                        "{} file{}, {}",
                        s.files,
                        if s.files == 1 { "" } else { "s" },
                        format_size(s.bytes)
                    ),
                ));
                Special::Archive(Arc::new(s))
            })
        }
        None if wants_hex(item) => xx_desktop::magic::read_head(&item.path, HEX_LIMIT)
            .ok()
            .map(|bytes| Special::Hex {
                bytes: Arc::new(bytes),
                file_len: item.len,
            }),
        None => None,
    };
    (special, details)
}

/// A length to three significant figures.
fn short(v: f32) -> String {
    let v = f64::from(v);
    if v == 0. {
        return "0".into();
    }
    let digits = (2 - v.abs().log10().floor() as i32).max(0) as usize;
    format!("{v:.digits$}")
}

/// An archive's top level and totals, read within a few seconds.
fn archive(path: &Path) -> Option<ArchiveSummary> {
    let control = xx_ops::JobControl::default();
    let timer = control.clone();
    let (done_tx, done_rx) = std::sync::mpsc::channel::<()>();
    std::thread::spawn(move || {
        if done_rx.recv_timeout(std::time::Duration::from_secs(3))
            == Err(std::sync::mpsc::RecvTimeoutError::Timeout)
        {
            timer.cancel();
        }
    });
    let entries = xx_ops::archive::list(path, &control).ok();
    let _ = done_tx.send(());
    let entries = entries?;
    let mut top: Vec<(String, bool)> = Vec::new();
    let mut seen = HashSet::new();
    let (mut files, mut bytes) = (0, 0);
    for e in &entries {
        if e.kind != xx_ops::archive::EntryKind::Directory {
            files += 1;
            bytes += e.size;
        }
        let mut parts = e.path.components();
        let Some(first) = parts.next() else { continue };
        let name = first.as_os_str().to_string_lossy().into_owned();
        let is_dir = parts.next().is_some() || e.kind == xx_ops::archive::EntryKind::Directory;
        if seen.insert(name.clone()) {
            top.push((name, is_dir));
        } else if is_dir && let Some(t) = top.iter_mut().find(|t| t.0 == name) {
            t.1 = true;
        }
    }
    top.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| xx_core::natural_cmp(&a.0, &b.0)));
    Some(ArchiveSummary {
        items: entries.len(),
        files,
        bytes,
        top,
    })
}

/// Column widths for a grid from its header and first rows (design units).
fn widths(header: &[String], rows: &[Vec<String>], columns: usize) -> Vec<f32> {
    (0..columns)
        .map(|c| {
            let chars = std::iter::once(header.get(c))
                .chain(rows.iter().take(200).map(|r| r.get(c)))
                .flatten()
                .map(|s| s.chars().count())
                .max()
                .unwrap_or(0);
            (chars as f32 * 7.5 + 20.).clamp(56., 280.)
        })
        .collect()
}

fn card(p: Palette) -> gpui::Div {
    div()
        .w_full()
        .p(px(12.))
        .bg(p.background)
        .border_1()
        .border_color(p.border)
        .rounded(p.corner(8.))
        .shadow_sm()
        .overflow_hidden()
        .text_size(px(12.))
        .line_height(px(18.))
}

fn kind_colour(kind: tree::NodeKind, p: Palette) -> gpui::Hsla {
    match kind {
        tree::NodeKind::String => p.text,
        tree::NodeKind::Number => p.accent,
        tree::NodeKind::Bool | tree::NodeKind::Null => p.warning,
        _ => p.text_muted,
    }
}

/// One tree row: disclosure, key, and a value or the container's size.
fn tree_row(t: &tree::Tree, i: u32, open: bool, p: Palette) -> gpui::Div {
    let n = &t.nodes[i as usize];
    let key = if t
        .nodes
        .get(n.parent as usize)
        .is_some_and(|parent| parent.kind == tree::NodeKind::List)
    {
        format!("[{}]", n.key)
    } else {
        n.key.clone()
    };
    let value: SharedString = match n.kind {
        tree::NodeKind::Map => format!("{{{}}}", n.children).into(),
        tree::NodeKind::List => format!("[{}]", n.children).into(),
        tree::NodeKind::String => format!("\"{}\"", n.value).into(),
        _ => n.value.clone().into(),
    };
    div()
        .flex()
        .items_center()
        .gap(px(4.))
        .pl(px(f32::from(n.depth.saturating_sub(1)) * 14.))
        .whitespace_nowrap()
        .overflow_hidden()
        .child(div().w(px(12.)).flex_none().text_color(p.text_muted).child(
            match (n.kind.is_container(), open) {
                (false, _) => "",
                (true, false) => "▸",
                (true, true) => "▾",
            },
        ))
        .child(div().flex_none().child(format!("{key}:")))
        .child(
            div()
                .min_w_0()
                .overflow_hidden()
                .text_ellipsis()
                .text_color(if n.kind.is_container() {
                    p.text_muted
                } else {
                    kind_colour(n.kind, p)
                })
                .child(value),
        )
}

/// A table with a header row, virtualized rows, and a horizontal scroll when it's wide.
fn grid(
    id: &'static str,
    header: Arc<Vec<String>>,
    rows: Arc<Vec<Vec<String>>>,
    p: Palette,
) -> AnyElement {
    let columns = header
        .len()
        .max(rows.iter().map(Vec::len).max().unwrap_or(0));
    let w = Arc::new(widths(&header, &rows, columns));
    let total: f32 = w.iter().sum::<f32>() + 56.;
    let cells = |values: &[String], w: &[f32], muted: gpui::Hsla| {
        (0..w.len())
            .map(|c| {
                div()
                    .w(px(w[c]))
                    .flex_none()
                    .px(px(8.))
                    .overflow_hidden()
                    .text_ellipsis()
                    .whitespace_nowrap()
                    .when(values.get(c).is_some_and(|v| v == "NULL"), |d| {
                        d.text_color(muted)
                    })
                    .child(values.get(c).cloned().unwrap_or_default())
            })
            .collect::<Vec<_>>()
    };
    let head = div()
        .h(px(28.))
        .flex_none()
        .flex()
        .items_center()
        .bg(p.surface)
        .border_b_1()
        .border_color(p.border)
        .font_weight(FontWeight::SEMIBOLD)
        .child(div().w(px(48.)).flex_none())
        .children(cells(&header, &w, p.text_muted));
    let n = rows.len();
    let list = uniform_list(id, n, {
        let (rows, w) = (rows.clone(), w.clone());
        move |range, _, _| {
            range
                .map(|i| {
                    div()
                        .h(px(26.))
                        .flex()
                        .items_center()
                        .border_b_1()
                        .border_color(p.border.opacity(0.5))
                        .child(
                            div()
                                .w(px(48.))
                                .flex_none()
                                .pr(px(8.))
                                .text_right()
                                .text_color(p.text_muted)
                                .child((i + 1).to_string()),
                        )
                        .children(cells(&rows[i], &w, p.text_muted))
                })
                .collect()
        }
    })
    .flex_1();
    div()
        .id(SharedString::from(format!("{id}-scroll")))
        .size_full()
        .overflow_x_scroll()
        .text_size(px(13.))
        .child(
            div()
                .w(px(total))
                .h_full()
                .flex()
                .flex_col()
                .child(head)
                .child(list),
        )
        .into_any_element()
}

impl Shell {
    /// Per frame, with the window: release replaced images, render the model at Quick Look's
    /// size and angle, and load the chosen table's rows.
    pub(super) fn sync_rich(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        for old in std::mem::take(&mut self.preview.rich.retired) {
            let _ = window.drop_image(old);
        }
        if self.preview.quick_look.is_none() || self.preview.rich.source {
            return;
        }
        let Some(e) = self.preview_target() else {
            return;
        };
        let Some(special) = self.preview_special(&e) else {
            return;
        };
        match &*special {
            Special::Model { mesh, .. } => {
                let (w, h) = super::preview::quick_look_body(self.preview.looking.full, window);
                let scale = crate::scale::of(1.) * window.scale_factor();
                let (pw, ph) = ((w * scale) as u32, (h * scale) as u32);
                let (yaw, pitch) = self.preview.rich.orbit();
                let key = (
                    pw,
                    ph,
                    (yaw * 1000.).round() as i32,
                    (pitch * 1000.).round() as i32,
                );
                let rich = &mut self.preview.rich;
                if rich.model_busy || rich.model_image.as_ref().is_some_and(|(k, _)| *k == key) {
                    return;
                }
                rich.model_busy = true;
                let mesh = mesh.clone();
                let style = model::Style {
                    background: [0, 0, 0, 0],
                    surface: surface(&crate::theme::palette(cx)),
                };
                let version = self.preview.wanted.clone();
                let task = cx.background_spawn(async move {
                    let px = model::render(&mesh, yaw, pitch, pw as usize, ph as usize, style);
                    image(pw, ph, px)
                });
                cx.spawn(async move |this, cx| {
                    let img = task.await;
                    this.update(cx, |this, cx| {
                        let rich = &mut this.preview.rich;
                        rich.model_busy = false;
                        if this.preview.wanted == version
                            && let Some(img) = img
                            && let Some((_, old)) = rich.model_image.replace((key, img))
                        {
                            rich.retired.push(old);
                        }
                        cx.notify();
                    })
                    .ok();
                })
                .detach();
            }
            Special::Database(db) => {
                let i = self.preview.rich.db_table;
                let rich = &mut self.preview.rich;
                if rich.db_loading == Some(i) || rich.db_rows.as_ref().is_some_and(|r| r.0 == i) {
                    return;
                }
                let Some(table) = db.tables.get(i).map(|t| t.name.clone()) else {
                    return;
                };
                rich.db_loading = Some(i);
                let path = e.path.clone();
                let task = cx.background_spawn(async move { sqlite::rows(&path, &table, DB_ROWS) });
                let version = self.preview.wanted.clone();
                cx.spawn(async move |this, cx| {
                    let rows = task.await;
                    this.update(cx, |this, cx| {
                        let rich = &mut this.preview.rich;
                        if this.preview.wanted == version && rich.db_loading == Some(i) {
                            rich.db_loading = None;
                            rich.db_rows = Some((i, rows.map(Arc::new)));
                            cx.notify();
                        }
                    })
                    .ok();
                })
                .detach();
            }
            _ => {}
        }
    }

    fn toggle_tree(&mut self, i: u32, cx: &mut Context<Self>) {
        let open = &mut self.preview.rich.tree_open;
        if !open.remove(&i) {
            open.insert(i);
        }
        cx.notify();
    }

    pub(super) fn toggle_source(&mut self, cx: &mut Context<Self>) {
        self.preview.rich.source = !self.preview.rich.source;
        cx.notify();
    }

    /// The inspector's picture for a special preview.
    pub(super) fn rich_pane(
        &self,
        special: &Special,
        p: Palette,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        Some(match special {
            Special::Database(db) => {
                let more = db.tables.len().saturating_sub(PANE_ROWS);
                card(p)
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(div().text_color(p.text_muted).pb(px(4.)).child(format!(
                        "SQLite · {} table{}",
                        db.tables.len(),
                        if db.tables.len() == 1 { "" } else { "s" }
                    )))
                    .children(db.tables.iter().take(PANE_ROWS).map(|t| {
                        div()
                            .flex()
                            .gap(px(8.))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .text_ellipsis()
                                    .whitespace_nowrap()
                                    .font_family(crate::theme::mono())
                                    .child(t.name.clone()),
                            )
                            .child(div().flex_none().text_color(p.text_muted).child(
                                match (t.view, t.rows) {
                                    (true, _) => "view".to_owned(),
                                    (false, Some(n)) => xx_core::format_count(n),
                                    (false, None) => "many".to_owned(),
                                },
                            ))
                    }))
                    .when(more > 0, |d| {
                        d.child(
                            div()
                                .text_color(p.text_muted)
                                .child(format!("{more} more…")),
                        )
                    })
                    .into_any_element()
            }
            Special::Tree(t) => {
                let open = &self.preview.rich.tree_open;
                let rows = t.visible(open);
                let more = rows.len().saturating_sub(PANE_ROWS);
                card(p)
                    .font_family(crate::theme::mono())
                    .children(rows.into_iter().take(PANE_ROWS).map(|i| {
                        let container = t.nodes[i as usize].kind.is_container();
                        tree_row(t, i, open.contains(&i), p)
                            .id(("pane-tree", i as usize))
                            .when(container, |d| {
                                d.cursor_pointer().on_click(
                                    cx.listener(move |this, _, _, cx| this.toggle_tree(i, cx)),
                                )
                            })
                    }))
                    .when(more > 0 || t.truncated, |d| {
                        d.child(div().text_color(p.text_muted).child("…"))
                    })
                    .into_any_element()
            }
            Special::Table(t) => {
                let cols = t.columns.min(3);
                card(p)
                    .p(px(0.))
                    .children(t.rows.iter().take(PANE_ROWS).enumerate().map(|(r, row)| {
                        div()
                            .flex()
                            .px(px(8.))
                            .py(px(2.))
                            .when(r == 0, |d| {
                                d.font_weight(FontWeight::SEMIBOLD)
                                    .bg(p.surface)
                                    .border_b_1()
                                    .border_color(p.border)
                            })
                            .children((0..cols).map(|c| {
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .pr(px(6.))
                                    .overflow_hidden()
                                    .text_ellipsis()
                                    .whitespace_nowrap()
                                    .child(row.get(c).cloned().unwrap_or_default())
                            }))
                    }))
                    .when(t.rows.len() > PANE_ROWS || t.columns > cols, |d| {
                        d.child(div().px(px(8.)).text_color(p.text_muted).child("…"))
                    })
                    .into_any_element()
            }
            Special::Hex { bytes, file_len } => card(p)
                .font_family(crate::theme::mono())
                .text_size(px(11.))
                .line_height(px(16.))
                .children(
                    bytes
                        .chunks(8)
                        .take(PANE_HEX_LINES)
                        .enumerate()
                        .map(|(i, c)| {
                            let hexes: Vec<String> = c.iter().map(|b| format!("{b:02x}")).collect();
                            div()
                                .flex()
                                .gap(px(10.))
                                .whitespace_nowrap()
                                .child(
                                    div()
                                        .text_color(p.text_muted)
                                        .child(format!("{:04x}", i * 8)),
                                )
                                .child(hexes.join(" "))
                        }),
                )
                .when(*file_len > (PANE_HEX_LINES * 8) as u64, |d| {
                    d.child(div().text_color(p.text_muted).child("…"))
                })
                .into_any_element(),
            Special::Explained(e) => card(p)
                .flex()
                .flex_col()
                .gap(px(4.))
                .child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(e.title.clone()),
                )
                .children(
                    e.lines
                        .iter()
                        .take(PANE_ROWS)
                        .map(|l| div().text_color(p.text).child(l.clone())),
                )
                .into_any_element(),
            Special::Model { pane, .. } => div()
                .w(px(PANE_WIDTH))
                .h(px(PANE_WIDTH * 0.75))
                .child(img(pane.clone()).size_full())
                .into_any_element(),
            Special::Font { pane, .. } => {
                let s = pane.size(0);
                let (w, h) = (s.width.0 as f32 / 2., s.height.0 as f32 / 2.);
                let k = (PANE_WIDTH / w).min(1.);
                card(p)
                    .child(img(pane.clone()).w(px(w * k)).h(px(h * k)))
                    .into_any_element()
            }
            Special::Archive(a) => {
                let more = a.top.len().saturating_sub(PANE_ROWS);
                card(p)
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(div().text_color(p.text_muted).pb(px(4.)).child(format!(
                        "{} item{} · {}",
                        xx_core::format_count(a.items as u64),
                        if a.items == 1 { "" } else { "s" },
                        format_size(a.bytes)
                    )))
                    .children(a.top.iter().take(PANE_ROWS).map(|(name, dir)| {
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .child(icon(
                                if *dir { "folder" } else { "file" },
                                14.,
                                if *dir { p.folder } else { p.text_muted },
                            ))
                            .child(
                                div()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .text_ellipsis()
                                    .whitespace_nowrap()
                                    .child(name.clone()),
                            )
                    }))
                    .when(more > 0, |d| {
                        d.child(
                            div()
                                .text_color(p.text_muted)
                                .child(format!("{more} more…")),
                        )
                    })
                    .into_any_element()
            }
            Special::Unreadable(_) => return None,
        })
    }

    /// Quick Look's body for a special preview (`None`: show the usual one).
    pub(super) fn rich_quick_look(
        &self,
        special: &Special,
        (w, h): (f32, f32),
        p: Palette,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if self.preview.rich.source && special.has_source() {
            return None;
        }
        Some(match special {
            Special::Database(db) => {
                let selected = self.preview.rich.db_table;
                let tables =
                    div()
                        .id("quick-look-tables")
                        .w(px(200.))
                        .flex_none()
                        .h_full()
                        .overflow_y_scroll()
                        .border_r_1()
                        .border_color(p.border)
                        .py(px(8.))
                        .text_size(px(13.))
                        .children(db.tables.iter().enumerate().map(|(i, t)| {
                            div()
                                .id(("quick-look-table", i))
                                .role(Role::Tab)
                                .flex()
                                .gap(px(8.))
                                .px(px(12.))
                                .py(px(4.))
                                .cursor_pointer()
                                .when(i == selected, |d| {
                                    d.bg(p.selected).font_weight(FontWeight::MEDIUM)
                                })
                                .when(i != selected, |d| d.hover(|s| s.bg(p.hover)))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.preview.rich.db_table = i;
                                    cx.notify();
                                }))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .overflow_hidden()
                                        .text_ellipsis()
                                        .whitespace_nowrap()
                                        .child(t.name.clone()),
                                )
                                .child(div().text_color(p.text_muted).child(
                                    match (t.view, t.rows) {
                                        (true, _) => "view".to_owned(),
                                        (false, Some(n)) => xx_core::format_count_short(n),
                                        (false, None) => "…".to_owned(),
                                    },
                                ))
                        }));
                let body: AnyElement = match &self.preview.rich.db_rows {
                    Some((i, Ok(rows))) if *i == selected => {
                        let more = rows.more;
                        div()
                            .size_full()
                            .flex()
                            .flex_col()
                            .child(div().flex_1().min_h_0().child(grid(
                                "quick-look-db",
                                Arc::new(rows.columns.clone()),
                                Arc::new(rows.rows.clone()),
                                p,
                            )))
                            .when(more, |d| {
                                d.child(
                                    div()
                                        .px(px(12.))
                                        .py(px(6.))
                                        .text_size(px(12.))
                                        .text_color(p.text_muted)
                                        .border_t_1()
                                        .border_color(p.border)
                                        .child(format!("The first {DB_ROWS} rows")),
                                )
                            })
                            .into_any_element()
                    }
                    Some((i, Err(e))) if *i == selected => message(e.clone(), p),
                    _ if db.tables.is_empty() => message("No tables".into(), p),
                    _ => message("Reading…".into(), p),
                };
                div()
                    .size_full()
                    .flex()
                    .child(tables)
                    .child(div().flex_1().min_w_0().h_full().child(body))
                    .into_any_element()
            }
            Special::Tree(t) => {
                let rows = Arc::new(t.visible(&self.preview.rich.tree_open));
                let open = self.preview.rich.tree_open.clone();
                let t = t.clone();
                let truncated = t.truncated;
                let n = rows.len();
                div()
                    .size_full()
                    .flex()
                    .flex_col()
                    .child(
                        uniform_list(
                            "quick-look-tree",
                            n,
                            cx.processor(move |_, range: std::ops::Range<usize>, _, cx| {
                                range
                                    .map(|k| {
                                        let i = rows[k];
                                        let container = t.nodes[i as usize].kind.is_container();
                                        tree_row(&t, i, open.contains(&i), p)
                                            .id(("quick-look-node", k))
                                            .h(px(22.))
                                            .px(px(16.))
                                            .when(container, |d| {
                                                d.cursor_pointer()
                                                    .hover(|s| s.bg(p.hover))
                                                    .on_click(cx.listener(move |this, _, _, cx| {
                                                        this.toggle_tree(i, cx)
                                                    }))
                                            })
                                    })
                                    .collect()
                            }),
                        )
                        .font_family(crate::theme::mono())
                        .text_size(px(13.))
                        .py(px(10.))
                        .flex_1(),
                    )
                    .when(truncated, |d| {
                        d.child(footer(
                            format!("Showing the first {} values", tree::MAX_NODES),
                            p,
                        ))
                    })
                    .into_any_element()
            }
            Special::Table(t) => {
                let mut rows = t.rows.clone();
                let header = if rows.is_empty() {
                    Vec::new()
                } else {
                    rows.remove(0)
                };
                div()
                    .size_full()
                    .flex()
                    .flex_col()
                    .child(div().flex_1().min_h_0().child(grid(
                        "quick-look-csv",
                        Arc::new(header),
                        Arc::new(rows),
                        p,
                    )))
                    .when(t.truncated, |d| {
                        d.child(footer(
                            format!(
                                "Showing the first {} rows and {} columns",
                                csv::MAX_ROWS,
                                csv::MAX_COLUMNS
                            ),
                            p,
                        ))
                    })
                    .into_any_element()
            }
            Special::Hex { bytes, file_len } => {
                let bytes = bytes.clone();
                let n = bytes.len().div_ceil(hex::WIDTH);
                let shown = bytes.len() as u64;
                let more = *file_len > shown;
                div()
                    .size_full()
                    .flex()
                    .flex_col()
                    .child(
                        uniform_list("quick-look-hex", n, move |range, _, _| {
                            range
                                .map(|i| {
                                    let at = i * hex::WIDTH;
                                    let end = (at + hex::WIDTH).min(bytes.len());
                                    div()
                                        .h(px(20.))
                                        .px(px(20.))
                                        .whitespace_nowrap()
                                        .child(hex::line(at, &bytes[at..end]))
                                })
                                .collect()
                        })
                        .font_family(crate::theme::mono())
                        .text_size(px(13.))
                        .py(px(12.))
                        .flex_1(),
                    )
                    .when(more, |d| {
                        d.child(footer(
                            format!(
                                "Showing the first {} of {}",
                                format_size(shown),
                                format_size(*file_len)
                            ),
                            p,
                        ))
                    })
                    .into_any_element()
            }
            Special::Explained(e) => div()
                .id("quick-look-explained")
                .size_full()
                .overflow_y_scroll()
                .px(px(32.))
                .py(px(24.))
                .flex()
                .flex_col()
                .gap(px(10.))
                .child(
                    div()
                        .text_size(px(20.))
                        .line_height(px(28.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(e.title.clone()),
                )
                .children(e.lines.iter().map(|l| {
                    div()
                        .flex()
                        .gap(px(10.))
                        .line_height(px(22.))
                        .child(div().text_color(p.text_muted).child("•"))
                        .child(div().flex_1().min_w_0().child(l.clone()))
                }))
                .into_any_element(),
            Special::Model { pane, .. } => {
                let shown = self
                    .preview
                    .rich
                    .model_image
                    .as_ref()
                    .map_or_else(|| pane.clone(), |(_, i)| i.clone());
                div()
                    .size_full()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .id("quick-look-model")
                            .flex_1()
                            .min_h_0()
                            .p(px(24.))
                            .cursor(gpui::CursorStyle::OpenHand)
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, ev: &gpui::MouseDownEvent, _, cx| {
                                    if ev.click_count == 2 {
                                        this.preview.rich.orbit = None;
                                        cx.notify();
                                    } else {
                                        this.preview.rich.orbit_from = Some(ev.position);
                                    }
                                }),
                            )
                            .on_mouse_move(cx.listener(|this, ev: &gpui::MouseMoveEvent, _, cx| {
                                let rich = &mut this.preview.rich;
                                if let Some(from) = rich.orbit_from
                                    && ev.pressed_button == Some(MouseButton::Left)
                                {
                                    let d = ev.position - from;
                                    let (yaw, pitch) = rich.orbit();
                                    rich.orbit = Some((
                                        yaw + crate::scale::units(d.x) * 0.01,
                                        (pitch + crate::scale::units(d.y) * 0.01)
                                            .clamp(-1.55, 1.55),
                                    ));
                                    rich.orbit_from = Some(ev.position);
                                    cx.notify();
                                }
                            }))
                            .on_mouse_up(
                                MouseButton::Left,
                                cx.listener(|this, _, _, _| this.preview.rich.orbit_from = None),
                            )
                            .child(img(shown).w(px(w)).h(px(h))),
                    )
                    .child(footer("Drag to turn · double-click to reset".to_owned(), p))
                    .into_any_element()
            }
            Special::Font {
                full, full_size, ..
            } => {
                let k = ((w - 16.) / full_size.0).min(1.);
                div()
                    .id("quick-look-font")
                    .size_full()
                    .overflow_y_scroll()
                    .p(px(24.))
                    .child(
                        img(full.clone())
                            .w(px(full_size.0 * k))
                            .h(px(full_size.1 * k)),
                    )
                    .into_any_element()
            }
            // Space on an archive opens the archive browser, never Quick Look.
            Special::Archive(_) => return None,
            Special::Unreadable(e) => {
                if self.preview_has_text() {
                    return None;
                }
                message(e.clone(), p)
            }
        })
    }
}

fn message(text: String, p: Palette) -> AnyElement {
    div()
        .size_full()
        .flex()
        .items_center()
        .justify_center()
        .p(px(24.))
        .text_color(p.text_muted)
        .child(text)
        .into_any_element()
}

fn footer(text: String, p: Palette) -> gpui::Div {
    div()
        .flex_none()
        .px(px(16.))
        .py(px(6.))
        .text_size(px(12.))
        .text_color(p.text_muted)
        .border_t_1()
        .border_color(p.border)
        .child(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_is_for_unknown_binaries_only() {
        let item = |name: &str, mime: &str, text: bool| Item {
            path: PathBuf::from(format!("/x/{name}")),
            mime: Some(mime.into()),
            is_text: text,
            len: 10,
            regular: true,
            ink: [0; 3],
            surface: [0; 3],
        };
        assert!(wants_hex(&item("a.bin", "application/octet-stream", false)));
        assert!(wants_hex(&item("a.so", "application/x-sharedlib", false)));
        assert!(!wants_hex(&item("a.txt", "text/plain", true)));
        assert!(!wants_hex(&item("a.png", "image/png", false)));
        assert!(!wants_hex(&item("a.pdf", "application/pdf", false)));
        assert!(!wants_hex(&item("a.zip", "application/zip", false)));
        let mut empty = item("e.bin", "application/octet-stream", false);
        empty.len = 0;
        assert!(!wants_hex(&empty));
    }

    #[test]
    fn short_lengths() {
        assert_eq!(short(12.3456), "12.3");
        assert_eq!(short(0.012345), "0.0123");
        assert_eq!(short(1234.6), "1235");
        assert_eq!(short(0.), "0");
    }

    #[test]
    fn grid_widths_fit_content() {
        let w = widths(
            &["id".into(), "a long column name".into()],
            &[vec!["1".into()], vec!["2".into(), "x".repeat(500)]],
            3,
        );
        assert_eq!(w.len(), 3);
        assert_eq!(w[0], 56.);
        assert_eq!(w[1], 280.);
        assert_eq!(w[2], 56.);
    }

    /// Loading picks the preview by name and type, off real files.
    #[test]
    fn loads_by_kind() {
        let d = tempfile::tempdir().unwrap();
        let item = |name: &str, mime: &str, body: &[u8], text: bool| {
            let path = d.path().join(name);
            std::fs::write(&path, body).unwrap();
            Item {
                path,
                mime: Some(mime.into()),
                is_text: text,
                len: body.len() as u64,
                regular: true,
                ink: [0; 3],
                surface: [128; 3],
            }
        };
        let (s, details) = load(&item(
            "a.json",
            "application/json",
            b"{\"a\": [1, 2]}",
            true,
        ));
        assert!(matches!(s, Some(Special::Tree(..))));
        assert_eq!(details, [("Contents", "JSON 1 key".to_owned())]);
        let (s, _) = load(&item("b.json", "application/json", b"{oops", true));
        assert!(matches!(s, Some(Special::Unreadable(e)) if e.starts_with("Not valid JSON")));
        let (s, details) = load(&item("c.csv", "text/csv", b"h1,h2\n1,2\n3,4\n", true));
        assert!(matches!(s, Some(Special::Table(_))));
        assert_eq!(details, [("Table", "2 rows × 2 columns".to_owned())]);
        let (s, _) = load(&item(
            "d.bin",
            "application/octet-stream",
            &[0, 1, 2, 255],
            false,
        ));
        assert!(matches!(s, Some(Special::Hex { file_len: 4, .. })));
        let (s, details) = load(&item(
            "e.obj",
            "model/obj",
            b"v 0 0 0\nv 1 0 0\nv 0 2 0\nf 1 2 3\n",
            true,
        ));
        assert!(matches!(s, Some(Special::Model { .. })));
        assert_eq!(details[0], ("Triangles", "1".to_owned()));
        assert_eq!(details[1], ("Extent", "1.00 × 2.00 × 0".to_owned()));
        let (s, _) = load(&item(
            "f.service",
            "text/plain",
            b"[Service]\nExecStart=/bin/true\n",
            true,
        ));
        assert!(matches!(s, Some(Special::Explained(_))));
        let (s, _) = load(&item("g.txt", "text/plain", b"hello", true));
        assert!(s.is_none());
    }
}
