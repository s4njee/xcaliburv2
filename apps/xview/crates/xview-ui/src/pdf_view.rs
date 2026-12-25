use std::{
    collections::{HashMap, HashSet},
    path::Path,
    sync::Arc,
};

use blackbird::Palette;
use gpui::{
    AnyElement, App, AppContext, Context, Entity, FocusHandle, Focusable, IntoElement, KeyBinding,
    MouseButton, Render, RenderImage, ScrollStrategy, UniformListScrollHandle, Window, div,
    prelude::*, px, uniform_list,
};
use mkit::text_field::TextField;
use xview_core::pdf::{
    MAX_RASTER_EDGE, PAGE_GAP, PageLayout, PageSize, ReadingPosition, Region, Reply, Request,
};

use crate::{button, pdf_client::PdfClient, picture};

mod markup;
mod organizer;
mod password;
mod text;
mod word;
pub use markup::Edits;

const CONTEXT: &str = "PdfReader";
const PAGE_BAR: f32 = 48.;
const PAGES_SIDEBAR: f32 = 128.;
const THUMB_ROW: f32 = 112.;
const TILE_EDGE: u32 = 512;
const MAX_TILES: usize = 100;

gpui::actions!(
    xview_pdf,
    [
        PageUp, PageDown, FitWidth, Larger, Smaller, Go, FocusPage, Retry
    ]
);

pub fn bind(cx: &mut App) {
    text::bind(cx);
    markup::bind(cx);
    organizer::bind(cx);
    cx.bind_keys(mkit::text_field::default_key_bindings());
    cx.bind_keys([
        KeyBinding::new("pageup", PageUp, Some(CONTEXT)),
        KeyBinding::new("pagedown", PageDown, Some(CONTEXT)),
        KeyBinding::new("ctrl-0", FitWidth, Some(CONTEXT)),
        KeyBinding::new("ctrl-=", Larger, Some(CONTEXT)),
        KeyBinding::new("ctrl--", Smaller, Some(CONTEXT)),
        KeyBinding::new("ctrl-l", FocusPage, Some(CONTEXT)),
    ]);
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
struct Key {
    page: usize,
    raster: [u32; 2],
    corner: [u32; 2],
    size: [u32; 2],
}
impl Key {
    fn request(self) -> Request {
        Request::Render(Region {
            page: self.page as u32,
            page_width: self.raster[0],
            page_height: self.raster[1],
            x: self.corner[0],
            y: self.corner[1],
            width: self.size[0],
            height: self.size[1],
        })
    }
}

pub struct PdfReader {
    source: std::path::PathBuf,
    kind: xview_core::document::DocumentKind,
    worker: Option<PdfClient>,
    pages: Vec<PageSize>,
    area: [f32; 2],
    outer_area: [f32; 2],
    text: text::TextState,
    markup: markup::Markup,
    organizer: organizer::Organizer,
    position: ReadingPosition,
    scroll: f32,
    horizontal: f32,
    focus: FocusHandle,
    field: Entity<TextField>,
    thumbs: UniformListScrollHandle,
    pending: Option<Key>,
    tiles: HashMap<Key, Arc<RenderImage>>,
    wanted: HashSet<Key>,
    failed: HashSet<Key>,
    loading: bool,
    open_generation: u64,
    password: password::Password,
    message: Option<String>,
}

impl PdfReader {
    pub fn new(
        source: &Path,
        kind: xview_core::document::DocumentKind,
        position: ReadingPosition,
        edits: Edits,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut state = Self {
            source: source.to_owned(),
            kind,
            worker: None,
            pages: Vec::new(),
            area: [1.; 2],
            outer_area: [1.; 2],
            text: text::TextState::new(cx),
            markup: markup::Markup::new(edits, cx),
            organizer: Default::default(),
            position,
            scroll: 0.,
            horizontal: 0.,
            focus: cx.focus_handle(),
            field: cx.new(|cx| TextField::new(cx).with_placeholder("Page")),
            thumbs: UniformListScrollHandle::new(),
            pending: None,
            tiles: HashMap::new(),
            wanted: HashSet::new(),
            failed: HashSet::new(),
            loading: false,
            open_generation: 0,
            password: password::Password::new(cx),
            message: None,
        };
        state.focus.focus(window, cx);
        state.open(cx);
        if state.is_word() {
            state.watch_source(window, cx);
        }
        state
    }

    fn open(&mut self, cx: &mut Context<Self>) {
        self.message = None;
        self.loading = true;
        self.worker = None;
        self.password.clear();
        self.password.visible = false;
        let client = match PdfClient::new(&self.source) {
            Ok(client) => client,
            Err(error) => {
                self.message = Some(error.to_string());
                self.loading = false;
                return;
            }
        };
        let recv = client.request(Request::Open { password: None });
        self.worker = Some(client);
        self.await_open(recv, false, cx);
    }

    fn await_open(
        &mut self,
        recv: async_channel::Receiver<std::io::Result<crate::pdf_client::Response>>,
        attempted: bool,
        cx: &mut Context<Self>,
    ) {
        self.loading = true;
        self.password.visible = false;
        self.open_generation = self.open_generation.wrapping_add(1);
        let generation = self.open_generation;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = recv.recv().await;
            let _ = this.update(cx, |this, cx| {
                if generation != this.open_generation {
                    return;
                }
                this.loading = false;
                match result {
                    Ok(Ok(response)) => match response.reply {
                        Reply::Pages(pages) if !pages.is_empty() => {
                            this.message = None;
                            this.password.clear();
                            this.pages = pages;
                            this.reflow();
                            this.thumbs
                                .scroll_to_item_strict(this.position.page, ScrollStrategy::Top);
                        }
                        Reply::PasswordRequired => {
                            this.password.visible = true;
                            this.password.activate = true;
                            this.message = Some(
                                if attempted {
                                    "Incorrect PDF password"
                                } else {
                                    "This PDF is password protected"
                                }
                                .into(),
                            );
                        }
                        Reply::Error(error) => this.message = Some(error),
                        _ => this.message = Some("Unexpected response from the PDF worker".into()),
                    },
                    Ok(Err(error)) => this.message = Some(error.to_string()),
                    Err(_) => this.message = Some("PDF worker stopped".into()),
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn focus_handle(&self) -> FocusHandle {
        self.focus.clone()
    }

    pub fn position(&self) -> ReadingPosition {
        self.position
    }

    pub fn take_edits(&mut self) -> Edits {
        std::mem::take(&mut self.markup.edits)
    }

    pub fn has_unsaved_edits(&self) -> bool {
        self.markup.edits.is_unsaved()
    }

    pub fn print_request(
        &self,
        plan: xview_core::print::PrintPlan,
    ) -> Option<async_channel::Receiver<std::io::Result<crate::pdf_client::Response>>> {
        if self.pages.is_empty() {
            return None;
        }
        Some(self.worker.as_ref()?.request(Request::Print(plan)))
    }

    pub fn resize(&mut self, area: [f32; 2]) {
        self.outer_area = area;
        let area = [
            (area[0] - PAGES_SIDEBAR).max(1.),
            (area[1]
                - PAGE_BAR
                    * (1 + usize::from(self.text.visible) + usize::from(self.markup.visible))
                        as f32)
                .max(1.),
        ];
        if self.area != area {
            self.area = area;
            self.reflow();
        }
    }

    pub fn release(&mut self, window: &mut Window) {
        self.worker = None;
        self.organizer.release(window);
        for image in self.tiles.drain().map(|(_, image)| image) {
            let _ = window.drop_image(image);
        }
    }

    fn layout(&self) -> PageLayout {
        PageLayout::new(&self.pages, self.area[0], self.position.zoom)
    }

    fn reflow(&mut self) {
        if self.pages.is_empty() {
            return;
        }
        self.position.page = self.position.page.min(self.pages.len() - 1);
        let layout = self.layout();
        self.scroll = layout
            .scroll_to(&self.pages, self.position)
            .clamp(0., layout.max_scroll(self.area[1]));
        self.clamp_horizontal();
    }

    fn clamp_horizontal(&mut self) {
        let limit = (((self.area[0] - 2. * PAGE_GAP).max(1.) * self.position.zoom - self.area[0])
            .max(0.))
            * 0.5;
        self.horizontal = self.horizontal.clamp(-limit, limit);
    }

    fn scroll_by(&mut self, delta: f32, cx: &mut Context<Self>) {
        if self.pages.is_empty() {
            return;
        }
        let layout = self.layout();
        self.scroll = (self.scroll + delta).clamp(0., layout.max_scroll(self.area[1]));
        let before = self.position.page;
        self.position =
            layout.position(&self.pages, self.scroll + PAGE_GAP + 1., self.position.zoom);
        if before != self.position.page {
            self.thumbs
                .scroll_to_item(self.position.page, ScrollStrategy::Center);
        }
        cx.notify();
    }

    fn jump(&mut self, page: usize, cx: &mut Context<Self>) {
        if page >= self.pages.len() {
            return;
        }
        self.position.page = page;
        self.position.fraction = 0.;
        self.reflow();
        self.thumbs.scroll_to_item(page, ScrollStrategy::Center);
        cx.notify();
    }

    fn zoom(&mut self, factor: Option<f32>, cx: &mut Context<Self>) {
        self.position.zoom =
            factor.map_or(1., |factor| (self.position.zoom * factor).clamp(0.3, 8.));
        self.reflow();
        cx.notify();
    }

    fn submit_page(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(page) = self
            .field
            .read(cx)
            .text()
            .trim()
            .parse::<usize>()
            .ok()
            .and_then(|n| n.checked_sub(1))
        {
            self.jump(page, cx);
        }
        self.field.update(cx, |field, cx| field.set_value("", cx));
        self.focus.focus(window, cx);
    }

    fn thumb_key(&self, index: usize) -> Key {
        let page = self.pages[index];
        let scale = (92. / page.width).min(80. / page.height);
        let raster = [
            (page.width * scale).round().max(1.) as u32,
            (page.height * scale).round().max(1.) as u32,
        ];
        Key {
            page: index,
            raster,
            corner: [0, 0],
            size: raster,
        }
    }

    fn queue(&mut self, desired: Vec<Key>, window: &mut Window, cx: &mut Context<Self>) {
        self.wanted = desired.iter().copied().collect();
        self.tiles.retain(|key, image| {
            if self.wanted.contains(key) {
                return true;
            }
            let _ = window.drop_image(image.clone());
            false
        });
        self.failed.retain(|key| self.wanted.contains(key));
        if self.pending.is_some() {
            return;
        }
        let Some(worker) = &self.worker else { return };
        let Some(key) = desired
            .into_iter()
            .find(|key| !self.tiles.contains_key(key) && !self.failed.contains(key))
        else {
            return;
        };
        let recv = worker.request(key.request());
        self.pending = Some(key);
        let generation = self.open_generation;
        cx.spawn(async move |this, cx| {
            let result = recv.recv().await;
            let _ = this.update(cx, |this, cx| {
                if generation != this.open_generation {
                    return;
                }
                this.pending = None;
                match result {
                    Ok(Ok(response)) => {
                        if let Some(image) = response.image {
                            if this.wanted.contains(&key)
                                && image.dimensions() == (key.size[0], key.size[1])
                            {
                                this.tiles.insert(key, picture::render_image(image));
                            }
                        } else {
                            this.failed.insert(key);
                            if let Reply::Error(error) = response.reply {
                                this.message = Some(error);
                            }
                        }
                    }
                    Ok(Err(error)) => {
                        this.message = Some(error.to_string());
                        this.worker = None;
                    }
                    Err(_) => {
                        this.message = Some("PDF worker stopped".into());
                        this.worker = None;
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn document(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        palette: Palette,
    ) -> AnyElement {
        let layout = self.layout();
        let first = layout.page_at(self.scroll);
        let end = (layout.page_at(self.scroll + self.area[1]) + 1).min(self.pages.len());
        let mut desired = Vec::new();
        let mut content = Vec::new();
        for index in first..end {
            let [width, height] = layout.dimensions(self.pages[index]);
            let left = (self.area[0] - width) * 0.5 + self.horizontal;
            let top = layout.top(index) - self.scroll;
            let bg = div()
                .absolute()
                .left(px(left))
                .top(px(top))
                .w(px(width))
                .h(px(height))
                .bg(gpui::white());
            content.push(bg.into_any_element());
            let device_scale = window.scale_factor();
            let viewport_pixels = self.area[0] * self.area[1] * device_scale * device_scale;
            let budget_scale = (18_000_000. / viewport_pixels).sqrt().min(1.);
            let scale =
                (device_scale * budget_scale).min(MAX_RASTER_EDGE as f32 / width.max(height));
            let raster = [
                (width * scale).ceil() as u32,
                (height * scale).ceil() as u32,
            ];
            let start_tile = |offset: f32| ((-offset * scale).max(0.) as u32) / TILE_EDGE;
            let end_tile = |offset: f32, available: f32, pixels| {
                (((available - offset) * scale).ceil() as u32)
                    .min(pixels)
                    .div_ceil(TILE_EDGE)
            };
            for y in start_tile(top)..end_tile(top, self.area[1], raster[1]) {
                for x in start_tile(left)..end_tile(left, self.area[0], raster[0]) {
                    if desired.len() >= MAX_TILES {
                        break;
                    }
                    let corner = [x * TILE_EDGE, y * TILE_EDGE];
                    let size = [
                        (raster[0] - corner[0]).min(TILE_EDGE),
                        (raster[1] - corner[1]).min(TILE_EDGE),
                    ];
                    let key = Key {
                        page: index,
                        raster,
                        corner,
                        size,
                    };
                    desired.push(key);
                    if let Some(image) = self.tiles.get(&key) {
                        content.push(picture::placed(
                            image.clone(),
                            left + corner[0] as f32 / scale,
                            top + corner[1] as f32 / scale,
                            size[0] as f32 / scale,
                            size[1] as f32 / scale,
                        ));
                    }
                }
            }
            self.highlights(index, [left, top, width, height], palette, &mut content);
            self.marks(index, [left, top, width, height], &mut content, cx);
        }
        let thumb_first = {
            let scroll = self.thumbs.0.borrow();
            if scroll.deferred_scroll_to_item.is_some() {
                self.position.page.saturating_sub(2)
            } else {
                (-f32::from(scroll.base_handle.offset().y) / THUMB_ROW).max(0.) as usize
            }
        };
        let thumb_last =
            (thumb_first + (self.area[1] / THUMB_ROW).ceil() as usize + 3).min(self.pages.len());
        desired.extend((thumb_first..thumb_last).map(|index| self.thumb_key(index)));
        self.queue(desired, window, cx);
        self.request_text(cx);
        div()
            .id("pdf-canvas")
            .relative()
            .flex_1()
            .min_w_0()
            .size_full()
            .overflow_hidden()
            .bg(palette.bg_canvas)
            .on_scroll_wheel(cx.listener(|this, event: &gpui::ScrollWheelEvent, _, cx| {
                let delta = event.delta.pixel_delta(px(42.));
                if event.modifiers.control {
                    this.zoom(Some(1.12_f32.powf(f32::from(delta.y) / 42.)), cx);
                } else {
                    this.horizontal += f32::from(delta.x);
                    this.clamp_horizontal();
                    this.scroll_by(-f32::from(delta.y), cx);
                }
                cx.stop_propagation();
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &gpui::MouseDownEvent, window, cx| {
                    if !this.markup_down(event.position, window, cx) {
                        this.begin_selection(event.position, window, cx);
                    }
                }),
            )
            .on_mouse_move(
                cx.listener(|this, event: &gpui::MouseMoveEvent, window, cx| {
                    if !this.markup_move(event, window, cx) {
                        this.drag_selection(event, window, cx);
                    }
                }),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.end_selection();
                    this.markup_up(cx);
                }),
            )
            .children(content)
            .into_any_element()
    }

    fn sidebar(&self, palette: Palette, cx: &Context<Self>) -> AnyElement {
        let reader = cx.entity().downgrade();
        uniform_list("pdf-pages", self.pages.len(), move |range, _, cx| {
            let Some(reader) = reader.upgrade() else {
                return Vec::new();
            };
            reader.update(cx, |this, cx| {
                range
                    .map(|index| {
                        let key = this.thumb_key(index);
                        let preview = this.tiles.get(&key).map(|image| {
                            gpui::img(image.clone())
                                .w(px(key.size[0] as f32))
                                .h(px(key.size[1] as f32))
                        });
                        div()
                            .id(("pdf-thumb", index))
                            .w_full()
                            .tab_index(0)
                            .role(gpui::Role::Button)
                            .aria_label(format!("Page {}", index + 1))
                            .aria_selected(index == this.position.page)
                            .border_1()
                            .border_color(gpui::transparent_black())
                            .focus_visible(|style| style.border_color(palette.focus))
                            .on_key_down(cx.listener(move |this, event, _, cx| {
                                if crate::activates(event) {
                                    this.jump(index, cx);
                                    cx.stop_propagation();
                                }
                            }))
                            .h(px(THUMB_ROW))
                            .flex()
                            .flex_col()
                            .items_center()
                            .justify_center()
                            .gap_1()
                            .rounded_sm()
                            .when(index == this.position.page, |d| {
                                d.bg(palette.bg_control_selected)
                            })
                            .hover(|d| d.bg(palette.bg_control_active))
                            .cursor_pointer()
                            .child(
                                div()
                                    .h(px(80.))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .children(preview),
                            )
                            .child(format!("{}", index + 1))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.focus.focus(window, cx);
                                this.jump(index, cx);
                            }))
                    })
                    .collect()
            })
        })
        .track_scroll(&self.thumbs)
        .w_full()
        .flex_1()
        .min_h_0()
        .into_any_element()
    }

    fn controls(&self, palette: Palette, cx: &mut Context<Self>) -> AnyElement {
        div()
            .id("pdf-controls")
            .flex()
            .items_center()
            .gap_2()
            .px_3()
            .h(px(PAGE_BAR))
            .flex_shrink_0()
            .bg(palette.bg_panel)
            .border_b_1()
            .border_color(palette.border_subtle)
            .when(self.is_word(), |d| {
                let label = if self.outer_area[0] < 725. {
                    "Editor…"
                } else {
                    "Open in Editor…"
                };
                d.child(button(label, word::OpenInEditor, palette)).when(
                    self.outer_area[0] >= 790.,
                    |d| {
                        d.child(
                            div()
                                .text_xs()
                                .text_color(palette.text_muted)
                                .child("Read-only preview · Layout may vary"),
                        )
                    },
                )
            })
            .child(button("Find…", text::Find, palette))
            .when(!self.is_word() && self.outer_area[0] >= 560., |d| {
                d.child(button("Markup", markup::Toggle, palette))
            })
            .when(!self.is_word() && self.outer_area[0] >= 640., |d| {
                d.child(button("Organize", organizer::Toggle, palette))
            })
            .child(button("Fit Width", FitWidth, palette))
            .when(self.outer_area[0] >= 530., |d| {
                d.child(button("−", Smaller, palette))
                    .child(button("+", Larger, palette))
            })
            .child(div().flex_1().min_w_0())
            .children(self.message.clone().map(|message| {
                div()
                    .text_color(palette.status_error)
                    .truncate()
                    .child(message)
            }))
            .child(format!(
                "Page {} of {}",
                self.position.page + 1,
                self.pages.len()
            ))
            .child(
                div()
                    .w(px(if self.outer_area[0] < 530. { 60. } else { 88. }))
                    .on_key_down(cx.listener(|this, e: &gpui::KeyDownEvent, window, cx| {
                        if e.keystroke.key == "enter" {
                            this.submit_page(window, cx);
                            cx.stop_propagation();
                        }
                    }))
                    .child(self.field.clone()),
            )
            .child(button("Go", Go, palette))
            .into_any_element()
    }
}

impl Render for PdfReader {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = *cx.global::<Palette>();
        let mut root = div()
            .id("pdf-reader")
            .key_context(self.keys())
            .track_focus(&self.focus)
            .size_full()
            .min_w_0()
            .min_h_0()
            .flex()
            .flex_col()
            .bg(palette.bg_canvas)
            .on_action(cx.listener(|this, _: &FitWidth, _, cx| this.zoom(None, cx)))
            .on_action(cx.listener(|this, _: &Larger, _, cx| this.zoom(Some(1.25), cx)))
            .on_action(cx.listener(|this, _: &Smaller, _, cx| this.zoom(Some(0.8), cx)))
            .on_action(
                cx.listener(|this, _: &PageUp, _, cx| this.scroll_by(-this.area[1] * 0.9, cx)),
            )
            .on_action(
                cx.listener(|this, _: &PageDown, _, cx| this.scroll_by(this.area[1] * 0.9, cx)),
            )
            .on_action(cx.listener(|this, _: &Go, window, cx| this.submit_page(window, cx)))
            .on_action(cx.listener(|this, _: &FocusPage, window, cx| {
                this.field.read(cx).focus_handle(cx).focus(window, cx)
            }))
            .on_action(cx.listener(|this, _: &text::Find, window, cx| this.show_find(window, cx)))
            .on_action(cx.listener(|this, _: &text::Search, _, cx| this.search(cx)))
            .on_action(
                cx.listener(|this, _: &text::CloseFind, window, cx| this.close_find(window, cx)),
            )
            .on_action(cx.listener(|this, _: &text::CopyText, _, cx| this.copy_text(cx)))
            .on_action(cx.listener(|this, _: &text::NextMatch, _, cx| this.step_match(1, cx)))
            .on_action(cx.listener(|this, _: &text::PreviousMatch, _, cx| this.step_match(-1, cx)))
            .on_action(cx.listener(|this, _: &password::Unlock, _, cx| this.unlock(cx)))
            .on_action(
                cx.listener(|this, _: &password::Cancel, window, cx| this.cancel_open(window, cx)),
            )
            .on_action(
                cx.listener(|this, _: &word::OpenInEditor, window, cx| {
                    this.open_editor(window, cx)
                }),
            )
            .on_action(cx.listener(|this, _: &Retry, _, cx| this.open(cx)));
        root = self.bind_markup(root, cx);
        root = self.bind_organizer(root, cx);
        if self.pages.is_empty() {
            let message = if self.loading {
                if self.is_word() {
                    "Preparing Word preview…".into()
                } else {
                    "Loading PDF…".into()
                }
            } else {
                self.message.clone().unwrap_or_default()
            };
            return root
                .items_center()
                .justify_center()
                .gap_3()
                .child(message)
                .when(self.password.visible, |d| {
                    d.child(self.password_controls(palette, window, cx))
                })
                .when(self.loading, |d| {
                    d.child(button("Cancel", password::Cancel, palette))
                })
                .when(self.is_word() && !self.loading, |d| {
                    d.child(button("Open in Editor…", word::OpenInEditor, palette))
                })
                .when(!self.loading && !self.password.visible, |d| {
                    d.child(button("Retry", Retry, palette))
                });
        }
        if self.organizer.visible {
            return root
                .child(self.organizer_bar(palette))
                .child(self.organizer_grid(palette, cx));
        }
        root = root
            .child(self.controls(palette, cx))
            .when(self.text.visible, |d| d.child(self.find_bar(palette, cx)))
            .when(self.markup.visible, |d| {
                d.child(self.markup_bar(palette, cx))
            })
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .child(
                        div()
                            .id("pdf-sidebar")
                            .w(px(PAGES_SIDEBAR))
                            .h_full()
                            .flex_shrink_0()
                            .flex()
                            .flex_col()
                            .bg(palette.bg_sidebar)
                            .border_r_1()
                            .border_color(palette.border_subtle)
                            .role(gpui::Role::List)
                            .aria_label("Pages")
                            .child(
                                div()
                                    .px_3()
                                    .py_2()
                                    .text_xs()
                                    .text_color(palette.text_muted)
                                    .child("Pages"),
                            )
                            .on_scroll_wheel(
                                cx.listener(|_, _: &gpui::ScrollWheelEvent, _, cx| cx.notify()),
                            )
                            .child(self.sidebar(palette, cx)),
                    )
                    .child(self.document(window, cx, palette)),
            );
        root
    }
}
