//! The Markdown reader. It draws the blocks that are in view and reads nothing from the network.
use std::{
    cell::RefCell, collections::HashMap, io::Read, path::PathBuf, rc::Rc, sync::Arc, time::Duration,
};

use blackbird::Palette;
use gpui::{
    AnyElement, App, AppContext, Context, Entity, EventEmitter, FocusHandle, Focusable,
    IntoElement, KeyBinding, ListAlignment, ListOffset, ListState, Render, ScrollStrategy,
    TextLayout, UniformListScrollHandle, Window, div, list, prelude::*, px, uniform_list,
};
use mkit::text_field::TextField;
use xview_core::markdown::{Document, MAX_BYTES, Position};

use crate::{button, desktop};

mod blocks;
mod highlight;
mod pictures;
mod text;

/// Keys for the whole reader, and those only for its text, which the find field must not lose.
const CONTEXT: &str = "MarkdownReader";
const TEXT_CONTEXT: &str = "MarkdownText";
const BAR: f32 = 48.;
const SIDEBAR: f32 = 220.;
/// The widest that text gets before zoom, so that lines stay easy to read.
const COLUMN: f32 = 820.;
const MARGIN: f32 = 28.;
/// Blocks this far outside the view are measured too. It is more than a page, so that paging
/// back into blocks that were never drawn moves by a page.
const OVERDRAW: gpui::Pixels = px(1600.);
/// A guess for blocks that were not drawn yet.
const BLOCK_HEIGHT: gpui::Pixels = px(60.);
const HEADING_ROW: f32 = 30.;

gpui::actions!(
    xview_markdown,
    [
        Larger,
        Smaller,
        ActualSize,
        LineUp,
        LineDown,
        PageUp,
        PageDown,
        Top,
        Bottom,
        Contents,
        OpenInEditor,
        Retry
    ]
);

/// The bundled fonts have no italics, so there is a slanted cut of each.
pub fn load_fonts(cx: &mut App) -> gpui::Result<()> {
    const FONTS: [&[u8]; 6] = [
        include_bytes!("../assets/fonts/XcaliburSlantA-Regular.ttf"),
        include_bytes!("../assets/fonts/XcaliburSlantA-SemiBold.ttf"),
        include_bytes!("../assets/fonts/XcaliburSlantB-Regular.ttf"),
        include_bytes!("../assets/fonts/XcaliburSlantB-SemiBold.ttf"),
        include_bytes!("../assets/fonts/XcaliburSlantC-Regular.ttf"),
        include_bytes!("../assets/fonts/XcaliburSlantC-SemiBold.ttf"),
    ];
    cx.text_system()
        .add_fonts(FONTS.into_iter().map(Into::into).collect())
}

pub fn bind(cx: &mut App) {
    text::bind(cx);
    cx.bind_keys([
        KeyBinding::new("ctrl-=", Larger, Some(CONTEXT)),
        KeyBinding::new("ctrl--", Smaller, Some(CONTEXT)),
        KeyBinding::new("ctrl-0", ActualSize, Some(CONTEXT)),
        KeyBinding::new("up", LineUp, Some(TEXT_CONTEXT)),
        KeyBinding::new("down", LineDown, Some(TEXT_CONTEXT)),
        KeyBinding::new("pageup", PageUp, Some(CONTEXT)),
        KeyBinding::new("pagedown", PageDown, Some(CONTEXT)),
        KeyBinding::new("shift-space", PageUp, Some(TEXT_CONTEXT)),
        KeyBinding::new("space", PageDown, Some(TEXT_CONTEXT)),
        KeyBinding::new("home", Top, Some(TEXT_CONTEXT)),
        KeyBinding::new("end", Bottom, Some(TEXT_CONTEXT)),
    ]);
}

/// Where a reader was, for when the file is shown again.
#[derive(Clone)]
pub struct Place {
    top: ListOffset,
    zoom: f32,
    contents: bool,
    /// The heading to go to, from a link in another document.
    pub anchor: Option<String>,
}

impl Default for Place {
    fn default() -> Self {
        Self {
            top: ListOffset::default(),
            zoom: 1.,
            contents: true,
            anchor: None,
        }
    }
}

/// A link to another file that xview can show, and the heading in it.
pub struct OpenFile(pub PathBuf, pub Option<String>);

/// The text drawn in the last frame, by block and cell.
type Layouts = Rc<RefCell<HashMap<(usize, usize), TextLayout>>>;

pub struct MarkdownReader {
    source: PathBuf,
    document: Arc<Document>,
    list: ListState,
    layouts: Layouts,
    place: Place,
    area: [f32; 2],
    focus: FocusHandle,
    contents: UniformListScrollHandle,
    /// The heading that the contents were last scrolled to.
    current: usize,
    text: text::TextState,
    pictures: pictures::Pictures,
    code: highlight::Colours,
    /// Changes with each load, so that late results are dropped.
    generation: u64,
    is_loading: bool,
    /// Why there is no document.
    error: Option<String>,
    /// Why the last action failed.
    message: Option<String>,
}

impl EventEmitter<OpenFile> for MarkdownReader {}

impl Focusable for MarkdownReader {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl MarkdownReader {
    pub fn new(
        source: PathBuf,
        executable: PathBuf,
        place: Place,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut reader = Self {
            source,
            document: Default::default(),
            list: ListState::new(0, ListAlignment::Top, OVERDRAW),
            layouts: Default::default(),
            place,
            area: [1.; 2],
            focus: cx.focus_handle(),
            contents: UniformListScrollHandle::new(),
            current: 0,
            text: text::TextState::new(cx),
            pictures: pictures::Pictures::new(executable),
            code: Default::default(),
            generation: 0,
            is_loading: false,
            error: None,
            message: None,
        };
        reader.focus.focus(window, cx);
        reader.load(window, cx);
        reader.watch_source(window, cx);
        reader
    }

    fn load(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.generation += 1;
        let generation = self.generation;
        self.is_loading = true;
        let path = self.source.clone();
        let document = cx.background_spawn(async move { read(&path) });
        let pictures = self.pictures.changed(cx);
        cx.spawn_in(window, async move |this, cx| {
            let document = document.await;
            let changed = pictures.await;
            let _ = this.update_in(cx, |reader, window, cx| {
                if generation != reader.generation {
                    return;
                }
                reader.is_loading = false;
                reader.pictures.forget(&changed, window);
                match document {
                    Ok(document) => reader.show(document, cx),
                    Err(error) => reader.error = Some(error.to_string()),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn show(&mut self, document: Document, cx: &mut Context<Self>) {
        // The list is empty the first time.
        if self.list.item_count() > 0 {
            self.place.top = self.list.logical_scroll_top();
        }
        self.document = Arc::new(document);
        self.error = None;
        self.message = self
            .document
            .is_cut
            .then(|| "Only the first part of this long file is shown".into());
        self.list
            .reset_with_uniform_height(self.document.blocks.len(), BLOCK_HEIGHT);
        self.list.scroll_to(self.place.top);
        self.code = Default::default();
        self.document_changed(cx);
        if let Some(anchor) = self.place.anchor.take() {
            self.go_to_anchor(&anchor, cx);
        }
    }

    /// Follow the file while it is edited elsewhere.
    fn watch_source(&self, window: &mut Window, cx: &mut Context<Self>) {
        let path = self.source.clone();
        cx.spawn_in(window, async move |this, cx| {
            let mut before = desktop::source_revision(path.clone(), cx).await;
            loop {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                let now = desktop::source_revision(path.clone(), cx).await;
                // An editor may take the file away for a moment while it saves.
                if now.is_none() || now == before {
                    if this.upgrade().is_none() {
                        return;
                    }
                    continue;
                }
                before = now;
                if this.update_in(cx, Self::load).is_err() {
                    return;
                }
            }
        })
        .detach();
    }

    pub fn place(&self) -> Place {
        Place {
            top: if self.list.item_count() > 0 {
                self.list.logical_scroll_top()
            } else {
                self.place.top
            },
            ..self.place.clone()
        }
    }

    pub fn resize(&mut self, area: [f32; 2]) {
        self.area = area;
    }

    pub fn release(&mut self, window: &mut Window) {
        self.generation += 1;
        self.pictures.release(window);
    }

    fn has_sidebar(&self) -> bool {
        self.place.contents && self.document.headings.len() > 1 && self.area[0] >= 720.
    }

    /// The width that text and pictures can use.
    fn column(&self) -> f32 {
        let sidebar = if self.has_sidebar() { SIDEBAR } else { 0. };
        (self.area[0] - sidebar - 2. * MARGIN).clamp(80., COLUMN * self.place.zoom.max(1.))
    }

    fn zoom(&mut self, factor: Option<f32>, cx: &mut Context<Self>) {
        self.place.zoom = factor.map_or(1., |factor| (self.place.zoom * factor).clamp(0.5, 4.));
        self.list.remeasure();
        cx.notify();
    }

    fn scroll(&mut self, distance: f32, cx: &mut Context<Self>) {
        self.list.scroll_by(px(distance));
        cx.notify();
    }

    fn page(&self) -> f32 {
        f32::from(self.list.viewport_bounds().size.height) * 0.9
    }

    fn go_to_block(&mut self, block: usize, cx: &mut Context<Self>) {
        self.list.scroll_to(ListOffset {
            item_ix: block,
            offset_in_item: px(0.),
        });
        cx.notify();
    }

    fn go_to_anchor(&mut self, anchor: &str, cx: &mut Context<Self>) {
        match self.document.anchor(anchor) {
            Some(block) => self.go_to_block(block, cx),
            None => self.message = Some("This document has no such section".into()),
        }
    }

    fn controls(&self, palette: Palette) -> AnyElement {
        let is_wide = self.area[0] >= 725.;
        div()
            .id("markdown-controls")
            .flex()
            .items_center()
            .gap_2()
            .px_3()
            .h(px(BAR))
            .flex_shrink_0()
            .bg(palette.bg_panel)
            .border_b_1()
            .border_color(palette.border_subtle)
            .when(is_wide && self.document.headings.len() > 1, |d| {
                d.child(button("Contents", Contents, palette))
            })
            .child(button("Find…", text::Find, palette))
            .child(button("−", Smaller, palette))
            .child(button("+", Larger, palette))
            .child(button("Reset Zoom", ActualSize, palette))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_color(palette.status_error)
                    .children(self.message.clone()),
            )
            .child(button(
                if is_wide {
                    "Open in Editor…"
                } else {
                    "Editor…"
                },
                OpenInEditor,
                palette,
            ))
            .into_any_element()
    }

    fn sidebar(&mut self, palette: Palette, cx: &mut Context<Self>) -> AnyElement {
        let headings = &self.document.headings;
        let top = self.list.logical_scroll_top().item_ix;
        let current = headings
            .partition_point(|heading| heading.block <= top)
            .saturating_sub(1);
        let least = headings.iter().map(|h| h.level).min().unwrap_or(1);
        if current != self.current {
            self.current = current;
            self.contents
                .scroll_to_item(current, ScrollStrategy::Center);
        }
        let rows = uniform_list(
            "markdown-headings",
            headings.len(),
            cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
                range
                    .map(|index| this.heading_row(index, least, palette, cx))
                    .collect()
            }),
        );
        div()
            .id("markdown-contents")
            .w(px(SIDEBAR))
            .h_full()
            .flex_shrink_0()
            .flex()
            .flex_col()
            .p_2()
            .bg(palette.bg_sidebar)
            .border_r_1()
            .border_color(palette.border_subtle)
            .role(gpui::Role::List)
            .aria_label("Contents")
            .child(
                div()
                    .px_2()
                    .pb_2()
                    .text_xs()
                    .text_color(palette.text_muted)
                    .child("Contents"),
            )
            .child(
                rows.track_scroll(&self.contents)
                    .w_full()
                    .flex_1()
                    .min_h_0(),
            )
            .into_any_element()
    }

    fn heading_row(
        &self,
        index: usize,
        least: u8,
        palette: Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let heading = &self.document.headings[index];
        let block = heading.block;
        let is_current = index == self.current;
        div()
            .id(("heading", index))
            .tab_index(0)
            .role(gpui::Role::Button)
            .aria_label(heading.text.clone())
            .aria_selected(is_current)
            .w_full()
            .h(px(HEADING_ROW))
            .flex()
            .items_center()
            .border_1()
            .border_color(gpui::transparent_black())
            .focus_visible(|style| style.border_color(palette.focus))
            .pl(px(8. + 12. * f32::from(heading.level - least)))
            .pr_2()
            .rounded_sm()
            .cursor_pointer()
            .when(is_current, |d| d.bg(palette.bg_control_selected))
            .hover(|d| d.bg(palette.bg_control_active))
            .on_key_down(cx.listener(move |this, event, _, cx| {
                if crate::activates(event) {
                    this.go_to_block(block, cx);
                    cx.stop_propagation();
                }
            }))
            .on_click(cx.listener(move |this, _, window, cx| {
                this.focus.focus(window, cx);
                this.go_to_block(block, cx);
            }))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .child(heading.text.clone()),
            )
            .into_any_element()
    }
}

fn read(path: &std::path::Path) -> std::io::Result<Document> {
    use rustix::fs::{Mode, OFlags};
    // Without NONBLOCK, opening a named pipe would wait for its writer.
    let flags = OFlags::RDONLY | OFlags::NONBLOCK | OFlags::NOCTTY | OFlags::CLOEXEC;
    let file = std::fs::File::from(rustix::fs::open(path, flags, Mode::empty())?);
    let metadata = file.metadata()?;
    if !metadata.is_file() || metadata.len() > MAX_BYTES {
        return Err(std::io::Error::other(format!(
            "Choose a regular file no larger than {} MiB",
            MAX_BYTES >> 20
        )));
    }
    let mut bytes = Vec::with_capacity(metadata.len() as usize);
    // The file may grow meanwhile.
    file.take(MAX_BYTES).read_to_end(&mut bytes)?;
    Ok(Document::from_bytes(&bytes))
}

impl Render for MarkdownReader {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = *cx.global::<Palette>();
        self.finish_reveal(window);
        self.layouts.borrow_mut().clear();
        self.pictures.begin_frame();
        self.colour_code(palette.dark, cx);
        let root = div()
            .id("markdown-reader")
            .key_context(CONTEXT)
            .size_full()
            .min_w_0()
            .min_h_0()
            .flex()
            .flex_col()
            .bg(palette.bg_panel)
            .on_action(cx.listener(|this, _: &Larger, _, cx| this.zoom(Some(1.1), cx)))
            .on_action(cx.listener(|this, _: &Smaller, _, cx| this.zoom(Some(1. / 1.1), cx)))
            .on_action(cx.listener(|this, _: &ActualSize, _, cx| this.zoom(None, cx)))
            .on_action(cx.listener(|this, _: &LineUp, _, cx| this.scroll(-48., cx)))
            .on_action(cx.listener(|this, _: &LineDown, _, cx| this.scroll(48., cx)))
            .on_action(cx.listener(|this, _: &PageUp, _, cx| this.scroll(-this.page(), cx)))
            .on_action(cx.listener(|this, _: &PageDown, _, cx| this.scroll(this.page(), cx)))
            .on_action(cx.listener(|this, _: &Top, _, cx| this.go_to_block(0, cx)))
            .on_action(cx.listener(|this, _: &Bottom, _, cx| {
                this.list.scroll_to_end();
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &Contents, _, cx| {
                this.place.contents = !this.place.contents;
                this.list.remeasure();
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &OpenInEditor, window, cx| {
                desktop::open_with(this.source.clone(), window, cx);
            }))
            .on_action(cx.listener(|this, _: &Retry, window, cx| {
                this.load(window, cx);
                cx.notify();
            }));
        let root = self.bind_text(root, cx);
        let is_empty = self.document.blocks.is_empty();
        if self.error.is_some() || is_empty {
            let message = match &self.error {
                _ if self.is_loading => "Loading…".into(),
                Some(error) => error.clone(),
                None => "This file is empty".into(),
            };
            return root
                .track_focus(&self.focus)
                .items_center()
                .justify_center()
                .gap_3()
                .child(message)
                .when(self.error.is_some(), |d| {
                    d.child(button("Retry", Retry, palette))
                });
        }
        let rows = list(
            self.list.clone(),
            cx.processor(move |this, index, window, cx| this.block(index, palette, window, cx)),
        );
        root.child(self.controls(palette))
            .when(self.text.is_visible, |d| {
                d.child(self.find_bar(palette, cx))
            })
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .when(self.has_sidebar(), |d| d.child(self.sidebar(palette, cx)))
                    .child(self.text_pane(rows.size_full(), palette, cx)),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_regular_files_of_a_sane_size_are_read() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("a.md");
        std::fs::write(&path, "# Hello").unwrap();
        assert_eq!(read(&path).unwrap().headings[0].text, "Hello");
        std::fs::File::create(&path)
            .unwrap()
            .set_len(MAX_BYTES + 1)
            .unwrap();
        assert!(read(&path).is_err());
        let pipe = folder.path().join("pipe.md");
        let status = std::process::Command::new("mkfifo").arg(&pipe).status();
        assert!(status.unwrap().success());
        // Nobody writes to it, and this must still return.
        assert!(read(&pipe).is_err());
        assert!(read(folder.path()).is_err());
    }
}
