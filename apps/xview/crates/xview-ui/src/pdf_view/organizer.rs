//! Rearrange pages in a grid and save the result as a new PDF.
use std::{ops::Range, os::unix::ffi::OsStrExt, path::PathBuf};

use gpui::{ClickEvent, PathPromptOptions, RenderImage};
use image::imageops;
use xview_core::organize::{
    Arrangement, ImportedPdf, MAX_IMPORTS, OrganizedPage, Select, file_revision,
};

use super::*;

gpui::actions!(
    xview_organizer,
    [
        Toggle,
        MoveBack,
        MoveForward,
        Turn,
        Remove,
        AddPdf,
        Undo,
        Redo,
        SelectAll,
        Left,
        Right,
        Up,
        Down,
        ExtendLeft,
        ExtendRight,
        ExtendUp,
        ExtendDown
    ]
);

const KEYS: &str = "PageOrganizer";
const CELL_WIDTH: f32 = 156.;
const CELL_HEIGHT: f32 = 196.;
const THUMB: [f32; 2] = [128., 148.];

pub(super) fn bind(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("ctrl-shift-o", Toggle, Some(CONTEXT)),
        KeyBinding::new("ctrl-shift-o", Toggle, Some(KEYS)),
        KeyBinding::new("escape", Toggle, Some(KEYS)),
        KeyBinding::new("left", Left, Some(KEYS)),
        KeyBinding::new("right", Right, Some(KEYS)),
        KeyBinding::new("up", Up, Some(KEYS)),
        KeyBinding::new("down", Down, Some(KEYS)),
        KeyBinding::new("shift-left", ExtendLeft, Some(KEYS)),
        KeyBinding::new("shift-right", ExtendRight, Some(KEYS)),
        KeyBinding::new("shift-up", ExtendUp, Some(KEYS)),
        KeyBinding::new("shift-down", ExtendDown, Some(KEYS)),
        KeyBinding::new("ctrl-left", MoveBack, Some(KEYS)),
        KeyBinding::new("ctrl-right", MoveForward, Some(KEYS)),
        KeyBinding::new("ctrl-a", SelectAll, Some(KEYS)),
        KeyBinding::new("ctrl-r", Turn, Some(KEYS)),
        KeyBinding::new("delete", Remove, Some(KEYS)),
        KeyBinding::new("backspace", Remove, Some(KEYS)),
        KeyBinding::new("ctrl-z", Undo, Some(KEYS)),
        KeyBinding::new("ctrl-shift-z", Redo, Some(KEYS)),
        KeyBinding::new("ctrl-shift-s", markup::Save, Some(KEYS)),
    ]);
}

/// The new order and the PDFs it takes pages from. It outlives the reader when the user looks at
/// another file.
pub(super) struct Organized {
    pub pages: Arrangement,
    imports: Vec<Import>,
}

struct Import {
    file: ImportedPdf,
    path: PathBuf,
    pages: Vec<PageSize>,
}

impl Organized {
    /// The order and files for the worker, without the files that no page comes from any more.
    pub fn request(&self) -> (Vec<ImportedPdf>, Vec<OrganizedPage>) {
        let (order, used) = self.pages.compact();
        let imports = used.iter().filter_map(|n| self.imports.get(n - 1));
        (imports.map(|import| import.file.clone()).collect(), order)
    }
}

/// A page as it looks in the grid.
#[derive(Clone, Copy, Eq, Hash, PartialEq)]
struct Thumb {
    page: OrganizedPage,
    raster: [u32; 2],
}

#[derive(Default)]
pub(super) struct Organizer {
    pub visible: bool,
    /// Counts the closings, so that late answers of an earlier grid are dropped.
    generation: u64,
    workers: HashMap<usize, PdfClient>,
    thumbs: HashMap<Thumb, Arc<RenderImage>>,
    failed: HashSet<Thumb>,
    pending: bool,
    adding: bool,
    scroll: UniformListScrollHandle,
}

impl Organizer {
    pub fn release(&mut self, window: &mut Window) {
        self.generation += 1;
        self.visible = false;
        self.pending = false;
        self.workers.clear();
        self.failed.clear();
        for (_, image) in self.thumbs.drain() {
            let _ = window.drop_image(image);
        }
    }
}

struct DraggedPages(String);

impl Render for DraggedPages {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = *cx.global::<Palette>();
        div()
            .px_2()
            .py_1()
            .rounded_sm()
            .bg(palette.bg_control_selected)
            .text_color(palette.text_primary)
            .child(self.0.clone())
    }
}

impl PdfReader {
    pub(super) fn bind_organizer(
        &self,
        root: gpui::Stateful<gpui::Div>,
        cx: &Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let step = |this: &mut Self, rows: isize, columns: isize, how, cx: &mut Context<Self>| {
            let delta = rows * this.grid_columns() as isize + columns;
            this.organize(cx, |pages| {
                pages.move_cursor(delta, how);
                true
            });
        };
        root.on_action(cx.listener(|this, _: &Toggle, window, cx| {
            this.toggle_organizer(window, cx);
        }))
        .on_action(cx.listener(|this, _: &MoveBack, _, cx| {
            this.organize(cx, |pages| pages.shift(false));
        }))
        .on_action(cx.listener(|this, _: &MoveForward, _, cx| {
            this.organize(cx, |pages| pages.shift(true));
        }))
        .on_action(cx.listener(|this, _: &Turn, _, cx| {
            this.organize(cx, Arrangement::rotate);
        }))
        .on_action(cx.listener(|this, _: &Remove, _, cx| {
            if !this.organize(cx, Arrangement::remove) {
                this.message = Some("A PDF needs at least one page".into());
            }
        }))
        .on_action(cx.listener(|this, _: &AddPdf, window, cx| this.choose_imports(window, cx)))
        .on_action(cx.listener(|this, _: &Undo, _, cx| {
            this.organize(cx, |pages| pages.step_history(true));
        }))
        .on_action(cx.listener(|this, _: &Redo, _, cx| {
            this.organize(cx, |pages| pages.step_history(false));
        }))
        .on_action(cx.listener(|this, _: &SelectAll, _, cx| {
            this.organize(cx, |pages| {
                pages.select_all();
                true
            });
        }))
        .on_action(cx.listener(move |this, _: &Left, _, cx| step(this, 0, -1, Select::Only, cx)))
        .on_action(cx.listener(move |this, _: &Right, _, cx| step(this, 0, 1, Select::Only, cx)))
        .on_action(cx.listener(move |this, _: &Up, _, cx| step(this, -1, 0, Select::Only, cx)))
        .on_action(cx.listener(move |this, _: &Down, _, cx| step(this, 1, 0, Select::Only, cx)))
        .on_action(cx.listener(move |this, _: &ExtendLeft, _, cx| {
            step(this, 0, -1, Select::Range, cx);
        }))
        .on_action(cx.listener(move |this, _: &ExtendRight, _, cx| {
            step(this, 0, 1, Select::Range, cx);
        }))
        .on_action(cx.listener(move |this, _: &ExtendUp, _, cx| {
            step(this, -1, 0, Select::Range, cx);
        }))
        .on_action(cx.listener(move |this, _: &ExtendDown, _, cx| {
            step(this, 1, 0, Select::Range, cx);
        }))
    }

    pub(super) fn keys(&self) -> &'static str {
        if self.organizer.visible {
            KEYS
        } else {
            CONTEXT
        }
    }

    fn toggle_organizer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.message = None;
        if self.organizer.visible {
            self.organizer.release(window);
            // An untouched order needs no memory of its own.
            if !self.is_reorganized() {
                self.markup.edits.organized = None;
            }
        } else {
            if self.is_word() || self.pages.is_empty() {
                return;
            }
            let count = self.pages.len();
            if count > xview_core::organize::MAX_ORGANIZED_PAGES {
                self.message = Some("This PDF has too many pages to organize".into());
                cx.notify();
                return;
            }
            // The file can have changed since its pages were arranged.
            let is_stale = |organized: &Organized| {
                let own = |page: &OrganizedPage| page.source == 0 && page.page as usize >= count;
                organized.pages.pages().iter().any(own)
            };
            if self.markup.edits.organized.as_ref().is_none_or(is_stale) {
                let mut pages = Arrangement::new(count);
                pages.select(self.position.page, Select::Only);
                self.markup.edits.organized = Some(Organized {
                    pages,
                    imports: Vec::new(),
                });
            }
            self.organizer.visible = true;
            self.show_cursor();
        }
        self.focus.focus(window, cx);
        cx.notify();
    }

    /// Whether saving a copy would change the pages' order.
    pub(super) fn is_reorganized(&self) -> bool {
        let organized = self.markup.edits.organized.as_ref();
        organized.is_some_and(|organized| organized.pages.is_changed(self.pages.len()))
    }

    /// Change the arrangement and show the result. Returns the change's own answer.
    fn organize(
        &mut self,
        cx: &mut Context<Self>,
        change: impl FnOnce(&mut Arrangement) -> bool,
    ) -> bool {
        let Some(organized) = &mut self.markup.edits.organized else {
            return false;
        };
        let before = organized.pages.pages().to_vec();
        let changed = change(&mut organized.pages);
        if organized.pages.pages() != before {
            self.markup.edits.unsaved = true;
        }
        self.message = None;
        self.show_cursor();
        cx.notify();
        changed
    }

    fn show_cursor(&self) {
        if let Some(organized) = &self.markup.edits.organized {
            let row = organized.pages.cursor() / self.grid_columns();
            let scroll = &self.organizer.scroll;
            scroll.scroll_to_item(row, ScrollStrategy::Nearest);
        }
    }

    fn grid_columns(&self) -> usize {
        ((self.outer_area[0] - 24.) / CELL_WIDTH).max(1.) as usize
    }

    fn choose_imports(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.organizer.adding {
            return;
        }
        self.organizer.adding = true;
        let choose = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some("Add PDF".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let paths = match choose.await {
                Ok(Ok(Some(paths))) => Ok(paths),
                Ok(Err(error)) => Err(error.to_string()),
                _ => Ok(Vec::new()),
            };
            let mut failure = paths.as_ref().err().cloned();
            for path in paths.unwrap_or_default() {
                let opened = open_import(&path, cx).await;
                let added = this.update_in(cx, |reader, _, cx| {
                    opened.and_then(|(import, worker)| reader.add_import(import, worker, cx))
                });
                match added {
                    Ok(Ok(())) => {}
                    Ok(Err(error)) => {
                        let name = path.file_name().unwrap_or_default().to_string_lossy();
                        failure = Some(format!("{name}: {error}"));
                    }
                    Err(_) => return,
                }
            }
            let _ = this.update_in(cx, |reader, window, cx| {
                reader.organizer.adding = false;
                if failure.is_some() {
                    reader.message = failure;
                }
                reader.focus.focus(window, cx);
                cx.notify();
            });
        })
        .detach();
    }

    fn add_import(
        &mut self,
        import: Import,
        worker: PdfClient,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let Some(organized) = &mut self.markup.edits.organized else {
            return Ok(());
        };
        if organized.pages.compact().1.len() >= MAX_IMPORTS {
            return Err(format!("Combine up to {MAX_IMPORTS} added PDFs at a time"));
        }
        let count = import.pages.len();
        organized.imports.push(import);
        let source = organized.imports.len();
        if !self.organize(cx, |pages| pages.add(source, count)) {
            return Err("The copy would have too many pages".into());
        }
        if self.organizer.visible {
            self.organizer.workers.insert(source, worker);
        }
        Ok(())
    }

    fn page_size(&self, page: OrganizedPage) -> Option<PageSize> {
        let pages = match page.source {
            0 => &self.pages,
            source => {
                let organized = self.markup.edits.organized.as_ref()?;
                &organized.imports.get(source - 1)?.pages
            }
        };
        pages.get(page.page as usize).copied()
    }

    /// The page's picture, sized for its cell before it is turned.
    fn grid_thumb(&self, page: OrganizedPage, device_scale: f32) -> Option<Thumb> {
        let PageSize { width, height } = self.page_size(page)?;
        let shown = if page.quarter_turns % 2 == 1 {
            [height, width]
        } else {
            [width, height]
        };
        let scale = (THUMB[0] / shown[0]).min(THUMB[1] / shown[1]) * device_scale;
        Some(Thumb {
            page,
            raster: [width, height].map(|side| ((side * scale).round() as u32).max(1)),
        })
    }

    fn request_thumbs(&mut self, wanted: &[Thumb], window: &mut Window, cx: &mut Context<Self>) {
        let keep: HashSet<_> = wanted.iter().copied().collect();
        // The rows just outside the window stay, so that scrolling back is instant.
        if self.organizer.thumbs.len() > keep.len() + 200 {
            self.organizer.thumbs.retain(|key, image| {
                let kept = keep.contains(key);
                if !kept {
                    let _ = window.drop_image(image.clone());
                }
                kept
            });
        }
        if self.organizer.pending {
            return;
        }
        let missing = wanted.iter().find(|key| {
            !self.organizer.thumbs.contains_key(key) && !self.organizer.failed.contains(key)
        });
        let Some(&key) = missing else { return };
        let Some(recv) = self.render_thumb(key) else {
            self.organizer.failed.insert(key);
            return;
        };
        self.organizer.pending = true;
        let generation = self.organizer.generation;
        cx.spawn(async move |this, cx| {
            let result = recv.recv().await;
            let _ = this.update(cx, |this, cx| {
                if this.organizer.generation != generation {
                    return;
                }
                this.organizer.pending = false;
                let image = result.ok().and_then(Result::ok).and_then(|r| r.image);
                if let Some(image) = image {
                    let image = match key.page.quarter_turns {
                        1 => imageops::rotate90(&image),
                        2 => imageops::rotate180(&image),
                        3 => imageops::rotate270(&image),
                        _ => image,
                    };
                    let image = picture::render_image(image);
                    this.organizer.thumbs.insert(key, image);
                } else {
                    this.organizer.failed.insert(key);
                    // An added file's worker that has stopped is started again when needed.
                    this.organizer.workers.remove(&key.page.source);
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn render_thumb(
        &mut self,
        key: Thumb,
    ) -> Option<async_channel::Receiver<std::io::Result<crate::pdf_client::Response>>> {
        let source = key.page.source;
        let worker = if source == 0 {
            self.worker.as_ref()?
        } else {
            let organized = self.markup.edits.organized.as_ref()?;
            let import = organized.imports.get(source - 1)?;
            match self.organizer.workers.entry(source) {
                std::collections::hash_map::Entry::Occupied(worker) => worker.into_mut(),
                std::collections::hash_map::Entry::Vacant(entry) => {
                    let worker = PdfClient::new(&import.path).ok()?;
                    // Its answer isn't needed. A page that fails to render says enough.
                    drop(worker.request(Request::Open { password: None }));
                    entry.insert(worker)
                }
            }
        };
        let [width, height] = key.raster;
        Some(worker.request(Request::Render(Region {
            page: key.page.page,
            page_width: width,
            page_height: height,
            x: 0,
            y: 0,
            width,
            height,
        })))
    }

    pub(super) fn organizer_bar(&self, palette: Palette) -> AnyElement {
        let width = self.outer_area[0];
        let pages = self.markup.edits.organized.as_ref().map(|o| &o.pages);
        let count = pages.map_or(0, |pages| pages.pages().len());
        let selected = pages.map_or(0, Arrangement::selected_count);
        div()
            .id("organizer-bar")
            .flex()
            .items_center()
            .gap_1()
            .px_2()
            .h(px(PAGE_BAR))
            .flex_shrink_0()
            .bg(palette.bg_panel)
            .border_b_1()
            .border_color(palette.border_subtle)
            // Without these, dragging and Ctrl+Left and Right still move pages.
            .when(width >= 700., |bar| {
                bar.child(button("Move Back", MoveBack, palette))
                    .child(button("Move Forward", MoveForward, palette))
            })
            .child(button("Rotate", Turn, palette))
            .child(button("Remove", Remove, palette))
            .child(button("Add PDF…", AddPdf, palette))
            .when(width >= 790., |bar| {
                bar.child(button("Undo", Undo, palette))
                    .child(button("Redo", Redo, palette))
            })
            .child(button("Save Copy…", markup::Save, palette))
            .child(div().flex_1().min_w_0().truncate().px_2().map(|status| {
                match &self.message {
                    Some(message) => status
                        .text_color(palette.status_error)
                        .child(message.clone()),
                    None => status
                        .text_color(palette.text_muted)
                        .child(format!("{count} pages, {selected} selected")),
                }
            }))
            .child(button("Done", Toggle, palette))
            .into_any_element()
    }

    pub(super) fn organizer_grid(&self, palette: Palette, cx: &Context<Self>) -> AnyElement {
        let organized = self.markup.edits.organized.as_ref();
        let count = organized.map_or(0, |organized| organized.pages.pages().len());
        let columns = self.grid_columns();
        let reader = cx.entity().downgrade();
        let rows = count.div_ceil(columns);
        let grid = uniform_list("organizer-rows", rows, move |rows, window, cx| {
            let Some(reader) = reader.upgrade() else {
                return Vec::new();
            };
            reader.update(cx, |this, cx| {
                this.grid_rows(rows, columns, palette, window, cx)
            })
        });
        div()
            .id("organizer")
            .role(gpui::Role::List)
            .aria_label("Pages in their new order")
            .flex_1()
            .min_h_0()
            .p_3()
            .bg(palette.bg_canvas)
            .child(grid.track_scroll(&self.organizer.scroll).size_full())
            .into_any_element()
    }

    fn grid_rows(
        &mut self,
        rows: Range<usize>,
        columns: usize,
        palette: Palette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let Some(organized) = &self.markup.edits.organized else {
            return Vec::new();
        };
        let pages = organized.pages.pages();
        let count = pages.len();
        let cells = rows.start * columns..(rows.end * columns).min(count);
        let scale = window.scale_factor();
        let visible = pages.get(cells).unwrap_or_default();
        let wanted: Vec<_> = visible
            .iter()
            .filter_map(|page| self.grid_thumb(*page, scale))
            .collect();
        self.request_thumbs(&wanted, window, cx);
        rows.map(|row| {
            div()
                .flex()
                .h(px(CELL_HEIGHT))
                .children(
                    (row * columns..((row + 1) * columns).min(count))
                        .filter_map(|index| self.grid_cell(index, scale, palette, cx)),
                )
                .into_any_element()
        })
        .collect()
    }

    fn grid_cell(
        &self,
        index: usize,
        scale: f32,
        palette: Palette,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let organized = self.markup.edits.organized.as_ref()?;
        let page = *organized.pages.pages().get(index)?;
        let is_selected = organized.pages.is_selected(index);
        let import = page.source.checked_sub(1);
        let origin = import.and_then(|n| organized.imports.get(n)).map(|import| {
            let name = import.path.file_name().unwrap_or_default();
            name.to_string_lossy().into_owned()
        });
        let original = page.page + 1;
        let name = match &origin {
            Some(file) => format!("Page {}, page {original} of {file}", index + 1),
            None => format!("Page {}, page {original} before", index + 1),
        };
        let thumb = self.grid_thumb(page, scale);
        let picture = thumb.and_then(|key| {
            let image = self.organizer.thumbs.get(&key)?;
            let [mut width, mut height] = key.raster.map(|side| side as f32 / scale);
            if page.quarter_turns % 2 == 1 {
                std::mem::swap(&mut width, &mut height);
            }
            Some(gpui::img(image.clone()).w(px(width)).h(px(height)))
        });
        let dragged = if is_selected && organized.pages.selected_count() > 1 {
            format!("{} pages", organized.pages.selected_count())
        } else {
            format!("Page {}", index + 1)
        };
        Some(
            div()
                .id(("organizer-page", index))
                .role(gpui::Role::ListItem)
                .aria_label(name)
                .aria_selected(is_selected)
                .w(px(CELL_WIDTH - 8.))
                .h(px(CELL_HEIGHT - 8.))
                .mr(px(8.))
                .flex()
                .flex_col()
                .items_center()
                .justify_between()
                .p_1()
                .rounded_sm()
                .border_2()
                .border_color(gpui::transparent_black())
                .when(is_selected, |cell| cell.bg(palette.bg_control_selected))
                .when(index == organized.pages.cursor(), |cell| {
                    cell.border_color(palette.focus)
                })
                .cursor_pointer()
                .child(
                    div()
                        .flex_1()
                        .flex()
                        .items_center()
                        .justify_center()
                        .children(picture),
                )
                .child(
                    div()
                        .w_full()
                        .text_xs()
                        .text_center()
                        .truncate()
                        .child(match origin {
                            Some(file) => format!("{} · {file}", index + 1),
                            None => format!("{}", index + 1),
                        }),
                )
                .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                    let modifiers = event.modifiers();
                    let how = if modifiers.shift {
                        Select::Range
                    } else if modifiers.control {
                        Select::Toggle
                    } else {
                        Select::Only
                    };
                    this.focus.focus(window, cx);
                    this.organize(cx, |pages| {
                        pages.select(index, how);
                        true
                    });
                }))
                .on_drag(index, move |_, _, _, cx| {
                    let label = dragged.clone();
                    cx.new(|_| DraggedPages(label))
                })
                .drag_over::<usize>(move |cell, _, _, _| cell.border_color(palette.focus))
                .on_drop(cx.listener(move |this, from: &usize, _, cx| {
                    this.organize(cx, |pages| {
                        if !pages.is_selected(*from) {
                            pages.select(*from, Select::Only);
                        }
                        // Dropped on one of the dragged pages, they stay where they are.
                        !pages.is_selected(index) && pages.move_to(index)
                    });
                }))
                .into_any_element(),
        )
    }
}

async fn open_import(
    path: &Path,
    cx: &mut gpui::AsyncWindowContext,
) -> Result<(Import, PdfClient), String> {
    let kind = xview_core::document::DocumentKind::from_path(path);
    if kind != Some(xview_core::document::DocumentKind::Pdf) {
        return Err("Choose a PDF file".into());
    }
    let wanted = path.to_owned();
    let metadata = cx
        .background_executor()
        .spawn(async move { std::fs::metadata(wanted) })
        .await
        .map_err(|error| error.to_string())?;
    let worker = PdfClient::new(path).map_err(|error| error.to_string())?;
    let answer = worker
        .request(Request::Open { password: None })
        .recv()
        .await;
    let response = answer
        .map_err(|_| "The PDF worker stopped".to_owned())?
        .map_err(|error| error.to_string())?;
    match response.reply {
        Reply::Pages(pages) => Ok((
            Import {
                file: ImportedPdf {
                    path: path.as_os_str().as_bytes().to_vec(),
                    item: file_revision(&metadata),
                },
                path: path.to_owned(),
                pages,
            },
            worker,
        )),
        Reply::PasswordRequired => Err("Protected PDFs cannot be combined".into()),
        Reply::Error(error) => Err(error),
        _ => Err("Unexpected response from the PDF worker".into()),
    }
}
