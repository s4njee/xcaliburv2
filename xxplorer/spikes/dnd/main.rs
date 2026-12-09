//! Spikes 1–3 (plan §9 M0): drag files out of GPUI, drop files into GPUI, and put file lists
//! on the clipboard in the formats Dolphin/GTK apps understand.
//!
//! GUI:      spike-dnd DIR        rows for each file in DIR are draggable (spike 1); the right
//!                                pane is a drop zone (spike 3); buttons copy via GPUI and via
//!                                ext-data-control (spike 2). Events are printed to stdout.
//! Headless: spike-dnd --clip-write copy|cut FILE...   own the clipboard via ext-data-control
//!                                                      (blocks, serving, until replaced)
//!           spike-dnd --clip-read                      print offered MIME types + file payloads

use std::path::{Path, PathBuf};

use gpui::{
    App, AppContext, ClipboardEntry, ClipboardItem, Context, ExternalDragPayload, ExternalPaths,
    FileDragPaths, IntoElement, ParentElement, Pixels, Point, Render, SharedString, Styled, Window,
    div, prelude::*, px,
};
use wl_clipboard_rs::copy::{self, MimeSource, Options, Source};
use wl_clipboard_rs::paste::{self, ClipboardType, Seat};
use xx_ui::assets::Assets;
use xx_ui::theme::palette;
use xx_ui::widgets::icon;

const URI_LIST: &str = "text/uri-list";
const GNOME_COPIED: &str = "x-special/gnome-copied-files";
const KDE_CUT: &str = "application/x-kde-cutselection";

fn uri(p: &Path) -> String {
    url::Url::from_file_path(p)
        .map(|u| u.to_string())
        .unwrap_or_default()
}

/// The MIME set a file manager offers for copy/cut (plan §6.6).
fn file_list_sources(paths: &[PathBuf], cut: bool) -> Vec<MimeSource> {
    let uris: Vec<String> = paths.iter().map(|p| uri(p)).collect();
    let uri_list = uris.iter().map(|u| format!("{u}\r\n")).collect::<String>();
    let gnome = format!("{}\n{}", if cut { "cut" } else { "copy" }, uris.join("\n"));
    let plain = paths
        .iter()
        .map(|p| p.display().to_string())
        .collect::<Vec<_>>()
        .join("\n");
    let mut v = vec![
        (URI_LIST, uri_list.into_bytes()),
        (GNOME_COPIED, gnome.into_bytes()),
        ("text/plain;charset=utf-8", plain.clone().into_bytes()),
        ("text/plain", plain.into_bytes()),
    ];
    if cut {
        v.push((KDE_CUT, b"1".to_vec()));
    }
    v.into_iter()
        .map(|(m, b)| MimeSource {
            source: Source::Bytes(b.into_boxed_slice()),
            mime_type: copy::MimeType::Specific(m.to_string()),
        })
        .collect()
}

fn clip_write(cut: bool, paths: Vec<PathBuf>, foreground: bool) -> anyhow::Result<()> {
    let mut opts = Options::new();
    opts.foreground(foreground);
    opts.copy_multi(file_list_sources(&paths, cut))?;
    Ok(())
}

fn clip_read() -> anyhow::Result<()> {
    let mut types: Vec<_> = paste::get_mime_types(ClipboardType::Regular, Seat::Unspecified)?
        .into_iter()
        .collect();
    types.sort();
    println!("CLIP-TYPES {}", types.join(" "));
    for t in [URI_LIST, GNOME_COPIED, KDE_CUT] {
        if types.iter().any(|x| x == t) {
            let (mut pipe, _) = paste::get_contents(
                ClipboardType::Regular,
                Seat::Unspecified,
                paste::MimeType::Specific(t),
            )?;
            let mut buf = Vec::new();
            std::io::Read::read_to_end(&mut pipe, &mut buf)?;
            println!("CLIP {t}: {:?}", String::from_utf8_lossy(&buf));
        }
    }
    Ok(())
}

#[derive(Clone)]
struct DraggedFiles(Vec<PathBuf>);

struct DragPreview(SharedString);
impl Render for DragPreview {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette(cx);
        div()
            .px(px(8.))
            .py(px(4.))
            .rounded(px(4.))
            .bg(p.elevated_surface)
            .text_color(p.text)
            .child(self.0.clone())
    }
}

struct DndSpike {
    files: Vec<PathBuf>,
    log: Vec<String>,
}

impl DndSpike {
    fn log(&mut self, line: String, cx: &mut Context<Self>) {
        println!("{line}");
        self.log.push(line);
        cx.notify();
    }
}

fn button(id: &'static str, label: &'static str, cx: &App) -> gpui::Stateful<gpui::Div> {
    let p = palette(cx);
    div()
        .id(id)
        .h(px(32.))
        .px(px(12.))
        .rounded(px(6.))
        .bg(p.elevated_surface)
        .flex()
        .items_center()
        .cursor_pointer()
        .hover(|s| s.bg(p.muted))
        .child(label)
}

impl Render for DndSpike {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette(cx);
        let rows = self.files.iter().enumerate().map(|(i, f)| {
            let name: SharedString = f.file_name().unwrap().to_string_lossy().into_owned().into();
            let dragged = DraggedFiles(vec![f.clone()]);
            div()
                .id(("file", i))
                .h(px(40.))
                .px(px(12.))
                .flex()
                .items_center()
                .gap(px(8.))
                .rounded(px(4.))
                .hover(|s| s.bg(p.muted))
                .child(icon("file", 16., p.text_muted))
                .child(name.clone())
                .on_drag(dragged, move |_, _: Point<Pixels>, _, cx| {
                    cx.new(|_| DragPreview(name.clone()))
                })
                .external_drag_payload(|d: &DraggedFiles, _, _| {
                    println!("DRAG-OUT promoted to native drag: {:?}", d.0);
                    Some(ExternalDragPayload::Files(FileDragPaths::new(
                        d.0.iter().map(|p| (p.clone(), p.is_dir())),
                    )))
                })
        });
        let files = self.files.clone();
        let files2 = self.files.clone();
        let files3 = self.files.clone();
        div()
            .size_full()
            .flex()
            .flex_col()
            .gap(px(12.))
            .p(px(16.))
            .bg(p.background)
            .text_color(p.text)
            .font_family(xx_ui::assets::SANS)
            .text_size(px(14.))
            .child(
                div()
                    .flex()
                    .gap(px(8.))
                    .child(
                        button("gpui-copy", "Copy (GPUI)", cx).on_click(move |_, _, cx| {
                            cx.write_to_clipboard(ClipboardItem {
                                entries: vec![ClipboardEntry::ExternalPaths(ExternalPaths(
                                    files.iter().cloned().collect(),
                                ))],
                            });
                            println!("GPUI-COPY written");
                        }),
                    )
                    .child(
                        button("dc-copy", "Copy (data-control)", cx).on_click(cx.listener(
                            move |this, _, _, cx| {
                                let r = clip_write(false, files2.clone(), false);
                                this.log(format!("DC-COPY {r:?}"), cx);
                            },
                        )),
                    )
                    .child(
                        button("dc-cut", "Cut (data-control)", cx).on_click(cx.listener(
                            move |this, _, _, cx| {
                                let r = clip_write(true, files3.clone(), false);
                                this.log(format!("DC-CUT {r:?}"), cx);
                            },
                        )),
                    )
                    .child(button("gpui-read", "Read (GPUI)", cx).on_click(cx.listener(
                        |this, _, _, cx| {
                            let item = cx.read_from_clipboard();
                            this.log(format!("GPUI-READ {item:?}"), cx);
                        },
                    ))),
            )
            .child(
                div()
                    .flex_1()
                    .flex()
                    .gap(px(16.))
                    .child(
                        div()
                            .id("sources")
                            .w(px(320.))
                            .flex()
                            .flex_col()
                            .border_1()
                            .border_color(p.border)
                            .rounded(px(8.))
                            .p(px(4.))
                            .children(rows),
                    )
                    .child(
                        div()
                            .id("drop-zone")
                            .flex_1()
                            .border_2()
                            .border_dashed()
                            .border_color(p.border)
                            .rounded(px(8.))
                            .flex()
                            .flex_col()
                            .items_center()
                            .justify_center()
                            .gap(px(8.))
                            .drag_over::<ExternalPaths>(|s, _, _, cx| s.bg(palette(cx).muted))
                            .on_drop(cx.listener(|this, paths: &ExternalPaths, _, cx| {
                                this.log(format!("DROP-IN {:?}", paths.paths()), cx);
                            }))
                            .child("Drop files here")
                            .children(self.log.iter().rev().take(8).map(|l| {
                                div()
                                    .text_size(px(12.))
                                    .text_color(p.text_muted)
                                    .child(l.clone())
                            })),
                    ),
            )
    }
}

fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("--clip-write") => {
            let cut = args.get(1).map(String::as_str) == Some("cut");
            let paths = args[2..].iter().map(PathBuf::from).collect();
            return clip_write(cut, paths, true);
        }
        Some("--clip-read") => return clip_read(),
        _ => {}
    }
    let dir = PathBuf::from(args.first().expect("spike-dnd DIR"));
    let mut files: Vec<PathBuf> = std::fs::read_dir(&dir)?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.is_file())
        .collect();
    files.sort();

    gpui_platform::application()
        .with_assets(Assets)
        .run(move |cx: &mut App| {
            xx_ui::init(cx);
            let mut opts = xx_ui::window_options(cx);
            opts.window_decorations = None;
            opts.titlebar = Some(gpui::TitlebarOptions {
                title: Some("spike-dnd".into()),
                ..Default::default()
            });
            opts.window_bounds = Some(gpui::WindowBounds::Windowed(gpui::Bounds::centered(
                None,
                gpui::size(px(900.), px(520.)),
                cx,
            )));
            cx.open_window(opts, move |window, cx| {
                xx_ui::theme::apply(
                    xx_ui::theme::ThemeChoice::ShadcnDark,
                    window.appearance(),
                    cx,
                );
                cx.new(|_| DndSpike {
                    files,
                    log: Vec::new(),
                })
            })
            .expect("window");
            cx.activate(true);
        });
    Ok(())
}
