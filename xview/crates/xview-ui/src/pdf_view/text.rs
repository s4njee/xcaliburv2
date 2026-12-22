use std::collections::HashMap;

use gpui::{ClipboardItem, Pixels, Point};
use xview_core::pdf::{self, Glyph, SavedNote};

use super::*;

gpui::actions!(
    xview_pdf_text,
    [Find, Search, NextMatch, PreviousMatch, CloseFind, CopyText]
);

pub(super) fn bind(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("ctrl-f", Find, Some(CONTEXT)),
        KeyBinding::new("ctrl-g", NextMatch, Some(CONTEXT)),
        KeyBinding::new("ctrl-shift-g", PreviousMatch, Some(CONTEXT)),
        KeyBinding::new("ctrl-c", CopyText, Some(CONTEXT)),
        KeyBinding::new("escape", CloseFind, Some(CONTEXT)),
    ]);
}

struct Match {
    page: usize,
    rects: Vec<[f32; 4]>,
}

#[derive(Clone, Copy)]
struct Selection {
    page: usize,
    anchor: usize,
    end: usize,
}
impl Selection {
    fn range(self) -> std::ops::RangeInclusive<usize> {
        self.anchor.min(self.end)..=self.anchor.max(self.end)
    }
}

pub(super) struct TextState {
    field: Entity<TextField>,
    pub visible: bool,
    generation: u64,
    query: String,
    status: String,
    matches: Vec<Match>,
    active: Option<usize>,
    glyphs: HashMap<usize, Vec<Glyph>>,
    pub notes: HashMap<usize, Vec<SavedNote>>,
    pending: Option<usize>,
    selection: Option<Selection>,
    dragging: bool,
}

impl TextState {
    pub fn new(cx: &mut Context<PdfReader>) -> Self {
        Self {
            field: cx.new(|cx| TextField::new(cx).with_placeholder("Find text")),
            visible: false,
            generation: 0,
            query: String::new(),
            status: String::new(),
            matches: Vec::new(),
            active: None,
            glyphs: HashMap::new(),
            notes: HashMap::new(),
            pending: None,
            selection: None,
            dragging: false,
        }
    }
}

impl PdfReader {
    pub(super) fn selected_boxes(&self) -> Option<(usize, Vec<[f32; 4]>)> {
        let selection = self.text.selection?;
        let glyphs = self.text.glyphs.get(&selection.page)?;
        let rectangles = glyphs
            .get(selection.range())?
            .iter()
            .filter_map(|glyph| glyph.bounds)
            .collect();
        Some((selection.page, rectangles))
    }

    pub(super) fn show_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.pages.is_empty() {
            return;
        }
        self.text.visible = true;
        self.resize(self.outer_area);
        self.text.field.read(cx).focus_handle(cx).focus(window, cx);
        cx.notify();
    }

    pub(super) fn close_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.loading || self.password.visible {
            self.cancel_open(window, cx);
            return;
        }
        if self.dismiss_markup(window, cx) {
            return;
        }
        if !self.text.visible {
            if window.is_fullscreen() {
                window.toggle_fullscreen();
            }
            return;
        }
        self.text.visible = false;
        self.text.generation = self.text.generation.wrapping_add(1);
        self.text.matches.clear();
        self.text.active = None;
        self.text.query.clear();
        self.text.status.clear();
        self.resize(self.outer_area);
        self.focus.focus(window, cx);
        cx.notify();
    }

    pub(super) fn search(&mut self, cx: &mut Context<Self>) {
        const MAX_MATCHES: usize = 20_000;
        const MAX_HIGHLIGHTS: usize = 80_000;
        let query = self.text.field.read(cx).text().trim().to_owned();
        if self.text.query == query && !self.text.matches.is_empty() {
            self.step_match(1, cx);
            return;
        }
        self.text.generation = self.text.generation.wrapping_add(1);
        self.text.query = query.clone();
        self.text.active = None;
        self.text.matches.clear();
        self.text.status.clear();
        cx.notify();
        if query.is_empty() {
            return;
        }
        if query.len() > 4096 {
            self.text.status = "Search text is too long".into();
            return;
        }
        self.text.status = "Searching…".into();
        let generation = self.text.generation;
        let document_generation = self.open_generation;
        let count = self.pages.len();
        cx.spawn(async move |this, cx| {
            let mut found = Vec::new();
            let mut highlights = 0;
            let mut searchable = false;
            let mut skipped = false;
            let mut limited = false;
            'pages: for page in 0..count {
                let Ok(Some(recv)) = this.update(cx, |reader, _| {
                    if generation != reader.text.generation
                        || document_generation != reader.open_generation
                    {
                        return None;
                    }
                    reader
                        .worker
                        .as_ref()
                        .map(|worker| worker.request(Request::Text { page: page as u32 }))
                }) else {
                    return;
                };
                let reply = recv.recv().await;
                let Ok(Ok(response)) = reply else {
                    skipped = true;
                    break;
                };
                let Reply::Text { glyphs, .. } = response.reply else {
                    skipped = true;
                    continue;
                };
                searchable |= glyphs.iter().any(|glyph| !glyph.character.is_whitespace());
                for range in pdf::find(&glyphs, &query) {
                    let rects: Vec<_> = glyphs[range]
                        .iter()
                        .filter_map(|glyph| glyph.bounds)
                        .collect();
                    highlights += rects.len();
                    if found.len() >= MAX_MATCHES || highlights > MAX_HIGHLIGHTS {
                        limited = true;
                        break 'pages;
                    }
                    found.push(Match { page, rects });
                }
            }
            let _ = this.update(cx, |reader, cx| {
                if generation != reader.text.generation
                    || document_generation != reader.open_generation
                {
                    return;
                }
                reader.text.status = match (found.is_empty(), searchable, skipped, limited) {
                    (_, _, true, _) => "Some pages could not be searched".into(),
                    (_, _, _, true) => "Match limit reached".into(),
                    (true, true, _, _) => "No matches".into(),
                    (true, false, _, _) => "This PDF has no searchable text".into(),
                    _ => String::new(),
                };
                reader.text.matches = found;
                if !reader.text.matches.is_empty() {
                    reader.step_match(1, cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn step_match(&mut self, step: isize, cx: &mut Context<Self>) {
        let count = self.text.matches.len();
        if count == 0 {
            return;
        }
        let index = self.text.active.map_or_else(
            || {
                if step > 0 {
                    self.text
                        .matches
                        .partition_point(|m| m.page < self.position.page)
                        % count
                } else {
                    count - 1
                }
            },
            |at| (at as isize + step).rem_euclid(count as isize) as usize,
        );
        self.text.active = Some(index);
        let hit = &self.text.matches[index];
        let page = hit.page;
        let fraction = hit.rects.first().map_or(0., |rect| rect[1]);
        self.jump(page, cx);
        let layout = self.layout();
        let y = layout.top(page) + fraction * layout.dimensions(self.pages[page])[1];
        if y > self.scroll + self.area[1] - 60. {
            self.scroll_by(y - self.scroll - self.area[1] * 0.45, cx);
        }
    }

    pub(super) fn request_text(&mut self, cx: &mut Context<Self>) {
        let page = self.position.page;
        self.text.glyphs.retain(|&index, _| {
            index.abs_diff(page) <= 1 || self.text.selection.is_some_and(|s| s.page == index)
        });
        if self.text.pending.is_some() || self.text.glyphs.contains_key(&page) {
            return;
        }
        let Some(worker) = &self.worker else { return };
        self.text.pending = Some(page);
        let generation = self.open_generation;
        let recv = worker.request(Request::Text { page: page as u32 });
        cx.spawn(async move |this, cx| {
            let (glyphs, notes) = match recv.recv().await {
                Ok(Ok(response)) => match response.reply {
                    Reply::Text { glyphs, notes } => (glyphs, notes),
                    _ => (Vec::new(), Vec::new()),
                },
                _ => (Vec::new(), Vec::new()),
            };
            let _ = this.update(cx, |reader, cx| {
                if generation != reader.open_generation {
                    return;
                }
                reader.text.pending = None;
                reader.text.glyphs.insert(page, glyphs);
                reader.text.notes.insert(page, notes);
                cx.notify();
            });
        })
        .detach();
    }

    fn hit(&self, position: Point<Pixels>, window: &Window) -> Option<(usize, usize)> {
        let viewport = window.viewport_size();
        let x = f32::from(position.x - viewport.width) + self.area[0];
        let y = f32::from(position.y - viewport.height) + self.area[1] + self.scroll;
        let layout = self.layout();
        let page = layout.page_at(y);
        let [width, height] = layout.dimensions(*self.pages.get(page)?);
        let x = (x - (self.area[0] - width) / 2. - self.horizontal) / width;
        let y = (y - layout.top(page)) / height;
        self.text
            .glyphs
            .get(&page)?
            .iter()
            .enumerate()
            .filter_map(|(index, glyph)| {
                let [x0, y0, x1, y1] = glyph.bounds?;
                let distance = ((x0 - x).max(0.).max(x - x1) * width)
                    .hypot((y0 - y).max(0.).max(y - y1) * height);
                (distance <= 21.).then_some((index, distance))
            })
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(index, _)| (page, index))
    }

    pub(super) fn begin_selection(
        &mut self,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.focus.focus(window, cx);
        self.text.selection = self.hit(position, window).map(|(page, index)| Selection {
            page,
            anchor: index,
            end: index,
        });
        self.text.dragging = self.text.selection.is_some();
        cx.notify();
    }

    pub(super) fn drag_selection(
        &mut self,
        event: &gpui::MouseMoveEvent,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if !self.text.dragging || event.pressed_button != Some(MouseButton::Left) {
            return;
        }
        if let Some((page, end)) = self.hit(event.position, window)
            && let Some(selection) = &mut self.text.selection
            && page == selection.page
        {
            selection.end = end;
            cx.notify();
        }
    }

    pub(super) fn end_selection(&mut self) {
        self.text.dragging = false;
    }

    pub(super) fn copy_text(&self, cx: &mut Context<Self>) {
        if let Some(selection) = self.text.selection
            && let Some(text) = self.text.glyphs.get(&selection.page)
        {
            let text: String = text[selection.range()]
                .iter()
                .map(|glyph| glyph.character)
                .collect();
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
    }

    pub(super) fn highlights(
        &self,
        page: usize,
        area: [f32; 4],
        palette: Palette,
        out: &mut Vec<AnyElement>,
    ) {
        let [left, top, width, height] = area;
        let element = |[x0, y0, x1, y1]: [f32; 4], color| {
            div()
                .absolute()
                .left(px(left + width * x0))
                .top(px(top + height * y0))
                .w(px(width * (x1 - x0)))
                .h(px(height * (y1 - y0)))
                .bg(color)
                .into_any_element()
        };
        let start = self.text.matches.partition_point(|m| m.page < page);
        for (offset, hit) in self.text.matches[start..]
            .iter()
            .take_while(|m| m.page == page)
            .enumerate()
        {
            let mut color = palette.accent;
            color.a = if self.text.active == Some(start + offset) {
                0.55
            } else {
                0.25
            };
            out.extend(hit.rects.iter().map(|&rect| element(rect, color)));
        }
        if let Some(selection) = self.text.selection.filter(|sel| sel.page == page)
            && let Some(glyphs) = self.text.glyphs.get(&page)
        {
            let mut color = palette.focus;
            color.a = 0.4;
            out.extend(
                glyphs[selection.range()]
                    .iter()
                    .filter_map(|glyph| glyph.bounds)
                    .map(|rect| element(rect, color)),
            );
        }
    }

    pub(super) fn find_bar(&self, p: Palette, cx: &mut Context<Self>) -> AnyElement {
        let active = self.text.active.map_or_else(String::new, |index| {
            format!("{} of {}", index + 1, self.text.matches.len())
        });
        div()
            .id("pdf-find")
            .flex()
            .items_center()
            .gap_2()
            .px_3()
            .h(px(PAGE_BAR))
            .flex_shrink_0()
            .bg(p.bg_panel)
            .border_b_1()
            .border_color(p.border_subtle)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .max_w(px(220.))
                    .on_key_down(cx.listener(|this, e: &gpui::KeyDownEvent, _, cx| {
                        if e.keystroke.key == "enter" {
                            if e.keystroke.modifiers.shift {
                                this.step_match(-1, cx);
                            } else {
                                this.search(cx);
                            }
                            cx.stop_propagation();
                        }
                    }))
                    .child(self.text.field.clone()),
            )
            .child(button("Find", Search, p))
            .child(button("Previous", PreviousMatch, p))
            .child(button("Next", NextMatch, p))
            .child(div().flex_1().truncate().child(active))
            .child(div().truncate().child(self.text.status.clone()))
            .child(button("Close Find", CloseFind, p))
            .into_any_element()
    }
}
