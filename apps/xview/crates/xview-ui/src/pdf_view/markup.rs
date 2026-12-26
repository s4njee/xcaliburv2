use gpui::{MouseMoveEvent, PathBuilder, Pixels, Point, canvas, point, rgba};
use xview_core::{
    organize::ImportedPdf,
    pdf::{Annotation, AnnotationKind},
};

use super::*;

gpui::actions!(
    xview_pdf_markup,
    [
        Toggle, Select, Highlight, Ink, Note, AddNote, Undo, Redo, Save
    ]
);

pub(super) fn bind(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("ctrl-shift-m", Toggle, Some(CONTEXT)),
        KeyBinding::new("ctrl-z", Undo, Some(CONTEXT)),
        KeyBinding::new("ctrl-shift-z", Redo, Some(CONTEXT)),
        KeyBinding::new("ctrl-shift-s", Save, Some(CONTEXT)),
    ]);
}

#[derive(Default)]
pub struct Edits {
    pub(super) current: Vec<Annotation>,
    redo: Vec<Annotation>,
    pub(super) organized: Option<organizer::Organized>,
    /// Changed since the last saved copy.
    pub(super) unsaved: bool,
}

impl Edits {
    pub fn is_unsaved(&self) -> bool {
        self.unsaved
    }
}

#[derive(Default, PartialEq)]
enum Tool {
    #[default]
    Select,
    Ink,
    Note,
}

pub(super) struct Markup {
    pub visible: bool,
    pub edits: Edits,
    tool: Tool,
    ink: Option<(u32, Vec<[f32; 2]>)>,
    note: Option<(u32, [f32; 2])>,
    field: Entity<TextField>,
}

impl Markup {
    pub fn new(edits: Edits, cx: &mut Context<PdfReader>) -> Self {
        Self {
            visible: false,
            edits,
            tool: Tool::Select,
            ink: None,
            note: None,
            field: cx.new(|cx| TextField::new(cx).with_placeholder("Note text")),
        }
    }
}

impl PdfReader {
    pub(super) fn bind_markup(
        &self,
        root: gpui::Stateful<gpui::Div>,
        cx: &Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        root.on_action(cx.listener(|this, _: &Toggle, _, cx| {
            if !this.is_word() && !this.pages.is_empty() {
                this.markup.visible = !this.markup.visible;
                this.markup.tool = Tool::Select;
                this.markup.note = None;
                this.markup.ink = None;
                this.resize(this.outer_area);
                cx.notify();
            }
        }))
        .on_action(cx.listener(|this, _: &Select, _, cx| this.change_tool(Tool::Select, cx)))
        .on_action(cx.listener(|this, _: &Ink, _, cx| this.change_tool(Tool::Ink, cx)))
        .on_action(cx.listener(|this, _: &Note, _, cx| this.change_tool(Tool::Note, cx)))
        .on_action(cx.listener(|this, _: &Highlight, _, cx| this.highlight_selection(cx)))
        .on_action(cx.listener(|this, _: &AddNote, window, cx| this.add_note(window, cx)))
        .on_action(cx.listener(|this, _: &Undo, _, cx| {
            if let Some(mark) = this.markup.edits.current.pop() {
                this.markup.edits.redo.push(mark);
                this.markup.edits.unsaved = !this.markup.edits.current.is_empty();
                cx.notify();
            }
        }))
        .on_action(cx.listener(|this, _: &Redo, _, cx| {
            if let Some(mark) = this.markup.edits.redo.pop() {
                this.markup.edits.current.push(mark);
                this.markup.edits.unsaved = true;
                cx.notify();
            }
        }))
        .on_action(cx.listener(|this, _: &Save, window, cx| this.save_marks(window, cx)))
    }

    pub(super) fn markup_bar(&self, palette: Palette, cx: &Context<Self>) -> AnyElement {
        let toolbar = div()
            .id("markup-bar")
            .flex()
            .items_center()
            .gap_1()
            .px_2()
            .h(px(PAGE_BAR))
            .flex_shrink_0()
            .bg(palette.bg_panel)
            .border_b_1()
            .border_color(palette.border_subtle);
        if self.markup.note.is_some() {
            return toolbar
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, window, cx| {
                            if event.keystroke.key == "enter" {
                                this.add_note(window, cx);
                                cx.stop_propagation();
                            }
                        }))
                        .child(self.markup.field.clone()),
                )
                .child(button("Add Note", AddNote, palette))
                .into_any_element();
        }
        toolbar
            .child(button("Select", Select, palette))
            .child(button("Highlight", Highlight, palette))
            .child(button(
                if self.markup.tool == Tool::Ink {
                    "Drawing"
                } else {
                    "Draw"
                },
                Ink,
                palette,
            ))
            .child(button(
                if self.markup.tool == Tool::Note {
                    "Place Note"
                } else {
                    "Note"
                },
                Note,
                palette,
            ))
            .when(self.outer_area[0] >= 565., |bar| {
                bar.child(button("Undo", Undo, palette))
                    .child(button("Redo", Redo, palette))
            })
            .child(button("Save Copy…", Save, palette))
            .into_any_element()
    }

    pub(super) fn dismiss_markup(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if !self.markup.visible {
            return false;
        }
        if self.markup.note.take().is_none() && self.markup.tool == Tool::Select {
            self.markup.visible = false;
            self.resize(self.outer_area);
        }
        self.change_tool(Tool::Select, cx);
        self.focus.focus(window, cx);
        true
    }

    fn change_tool(&mut self, tool: Tool, cx: &mut Context<Self>) {
        self.markup.tool = tool;
        self.markup.ink = None;
        self.message = None;
        cx.notify();
    }

    fn highlight_selection(&mut self, cx: &mut Context<Self>) {
        if let Some((page, boxes)) = self.selected_boxes()
            && !boxes.is_empty()
            && boxes.len() <= 256
        {
            self.add_mark(
                Annotation {
                    page: page as u32,
                    kind: AnnotationKind::Highlight(boxes),
                },
                cx,
            );
        } else {
            self.message = Some("Select up to 256 characters to highlight".into());
            cx.notify();
        }
    }

    fn add_note(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((page, at)) = self.markup.note else {
            return;
        };
        let text = self.markup.field.read(cx).text().trim().to_owned();
        if text.is_empty() || text.len() > 2048 {
            self.message = Some("Enter a note up to 2,048 bytes long".into());
            cx.notify();
            return;
        }
        self.markup.note = None;
        self.markup.tool = Tool::Select;
        self.add_mark(
            Annotation {
                page,
                kind: AnnotationKind::Note { at, text },
            },
            cx,
        );
        self.focus.focus(window, cx);
    }

    fn add_mark(&mut self, annotation: Annotation, cx: &mut Context<Self>) {
        if self.markup.edits.current.len() >= 32 {
            self.message = Some("Save a copy to continue adding annotations".into());
        } else {
            self.markup.edits.current.push(annotation);
            self.markup.edits.redo.clear();
            self.markup.edits.unsaved = true;
            self.message = None;
        }
        cx.notify();
    }

    pub(super) fn markup_down(
        &mut self,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.markup.tool == Tool::Select {
            return false;
        }
        self.focus.focus(window, cx);
        if let Some((page, at)) = self.page_point(position, window) {
            match self.markup.tool {
                Tool::Ink => self.markup.ink = Some((page, vec![at])),
                Tool::Note => {
                    self.markup.note = Some((page, at));
                    self.markup
                        .field
                        .update(cx, |field, cx| field.set_value("", cx));
                    self.markup
                        .field
                        .read(cx)
                        .focus_handle(cx)
                        .focus(window, cx);
                    // Otherwise this press moves the focus to the page.
                    window.prevent_default();
                }
                Tool::Select => {}
            }
            cx.notify();
        }
        true
    }

    pub(super) fn markup_move(
        &mut self,
        event: &MouseMoveEvent,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.markup.tool == Tool::Select {
            return false;
        }
        if event.pressed_button == Some(MouseButton::Left)
            && let Some((page, at)) = self.page_point(event.position, window)
            && let Some((current, points)) = &mut self.markup.ink
            && page == *current
            && points.len() < 256
            && points.last() != Some(&at)
        {
            points.push(at);
            cx.notify();
        }
        true
    }

    pub(super) fn markup_up(&mut self, cx: &mut Context<Self>) {
        if let Some((page, points)) = self.markup.ink.take()
            && points.len() > 1
        {
            self.add_mark(
                Annotation {
                    page,
                    kind: AnnotationKind::Ink(points),
                },
                cx,
            );
        }
    }

    fn page_point(&self, position: Point<Pixels>, window: &Window) -> Option<(u32, [f32; 2])> {
        let viewport = window.viewport_size();
        let x = f32::from(position.x - viewport.width) + self.area[0];
        let y = f32::from(position.y - viewport.height) + self.area[1] + self.scroll;
        let layout = self.layout();
        let page = layout.page_at(y);
        let [width, height] = layout.dimensions(*self.pages.get(page)?);
        let x = (x - (self.area[0] - width) / 2. - self.horizontal) / width;
        let y = (y - layout.top(page)) / height;
        ((0. ..=1.).contains(&x) && (0. ..=1.).contains(&y)).then_some((page as u32, [x, y]))
    }

    pub(super) fn marks(
        &self,
        page: usize,
        box_: [f32; 4],
        content: &mut Vec<AnyElement>,
        cx: &Context<Self>,
    ) {
        for (index, mark) in self
            .markup
            .edits
            .current
            .iter()
            .enumerate()
            .filter(|(_, item)| item.page as usize == page)
        {
            let [left, top, width, height] = box_;
            match &mark.kind {
                AnnotationKind::Highlight(boxes) => {
                    content.extend(boxes.iter().map(|[x0, y0, x1, y1]| {
                        div()
                            .absolute()
                            .left(px(left + x0 * width))
                            .top(px(top + y0 * height))
                            .w(px((x1 - x0) * width))
                            .h(px((y1 - y0) * height))
                            .bg(rgba(0xffd52d74))
                            .into_any_element()
                    }))
                }
                AnnotationKind::Ink(points) => content.push(stroke(points.clone(), box_)),
                AnnotationKind::Note { at, text } => content.push(note_marker(
                    ("draft-note", index),
                    *at,
                    box_,
                    text.clone(),
                    cx,
                )),
            }
        }
        if let Some(notes) = self.text.notes.get(&page) {
            content.extend(notes.iter().enumerate().map(|(index, note)| {
                note_marker(
                    ("saved-note", page * 128 + index),
                    note.at,
                    box_,
                    note.text.clone(),
                    cx,
                )
            }));
        }
        if let Some((current, points)) = &self.markup.ink
            && *current as usize == page
        {
            content.push(stroke(points.clone(), box_));
        }
    }

    fn save_marks(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_word() || self.pages.is_empty() {
            return;
        }
        let Some(worker) = &self.worker else { return };
        let edits = self.markup.edits.current.clone();
        let mut sources = vec![self.source.clone()];
        let organized = self.markup.edits.organized.as_ref();
        let request = match organized.filter(|_| self.is_reorganized()) {
            Some(organized) => {
                let (imports, order) = organized.request();
                // The copy must not replace a file that it takes pages from.
                sources.extend(imports.iter().map(ImportedPdf::path));
                Request::Organize {
                    imports,
                    order,
                    edits,
                }
            }
            None => Request::Annotate(edits),
        };
        let response = worker.request(request);
        // Edits made while the dialog is open count as unsaved again.
        let was_unsaved = std::mem::take(&mut self.markup.edits.unsaved);
        cx.spawn_in(window, async move |this, cx| {
            let result = async {
                let mut pdf = crate::printing::receive(response).await?;
                crate::save_copy::save_from_sources(&sources, "pdf", cx, move |file| {
                    std::io::copy(&mut pdf, file).map(|_| ())
                })
                .await
            }
            .await;
            let _ = this.update_in(cx, |reader, window, cx| {
                reader.focus.focus(window, cx);
                if !matches!(result, Ok(Some(_))) {
                    reader.markup.edits.unsaved |= was_unsaved;
                }
                if let Err(error) = result {
                    drop(window.prompt(
                        gpui::PromptLevel::Warning,
                        "Could not save the PDF",
                        Some(&error),
                        &["OK"],
                        cx,
                    ));
                }
            });
        })
        .detach();
    }
}

fn note_marker(
    id: (&'static str, usize),
    [x, y]: [f32; 2],
    [left, top, width, height]: [f32; 4],
    text: String,
    cx: &Context<PdfReader>,
) -> AnyElement {
    let focus = cx.global::<Palette>().focus;
    let keyboard_text = text.clone();
    div()
        .id(id)
        .absolute()
        .left(px(left + x * width - 9.))
        .top(px(top + y * height - 9.))
        .w(px(18.))
        .h(px(18.))
        .rounded_sm()
        .bg(rgba(0xffd52dff))
        .text_color(gpui::black())
        .text_xs()
        .flex()
        .justify_center()
        .items_center()
        .role(gpui::Role::Button)
        .aria_label("Read note")
        .tab_index(0)
        .border_1()
        .border_color(gpui::transparent_black())
        .focus_visible(|style| style.border_color(focus))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(move |_, window, cx| {
            drop(window.prompt(gpui::PromptLevel::Info, "Note", Some(&text), &["OK"], cx));
        })
        .on_key_down(move |event, window, cx| {
            if crate::activates(event) {
                drop(window.prompt(
                    gpui::PromptLevel::Info,
                    "Note",
                    Some(&keyboard_text),
                    &["OK"],
                    cx,
                ));
                cx.stop_propagation();
            }
        })
        .child("!".to_owned())
        .into_any_element()
}

fn stroke(points: Vec<[f32; 2]>, [left, top, width, height]: [f32; 4]) -> AnyElement {
    canvas(
        |_, _, _| {},
        move |bounds, (), window, _| {
            let mut path = PathBuilder::stroke(px(2.5));
            for (n, [x, y]) in points.into_iter().enumerate() {
                let position = bounds.origin + point(px(x * width), px(y * height));
                if n == 0 {
                    path.move_to(position);
                } else {
                    path.line_to(position);
                }
            }
            if let Ok(path) = path.build() {
                window.paint_path(path, rgba(0x2563ebff));
            }
        },
    )
    .absolute()
    .left(px(left))
    .top(px(top))
    .w(px(width))
    .h(px(height))
    .into_any_element()
}
