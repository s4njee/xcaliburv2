use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
};

use blackbird::{Accent, Choice, Palette};
use gpui::{
    Action, App, AppContext, Bounds, Context, Entity, ExternalPaths, FocusHandle, Focusable,
    InteractiveElement, IntoElement, KeyBinding, MouseButton, ParentElement, PathPromptOptions,
    Pixels, Point, Render, StatefulInteractiveElement, Styled, TitlebarOptions, Window,
    WindowBounds, WindowOptions, div, prelude::*, px, size,
};
use xview_core::{Overview, Viewport, Views};

#[cfg(target_os = "linux")]
mod desktop;
mod image_edit;
mod loader;
#[cfg(target_os = "linux")]
mod markdown_view;
#[cfg(target_os = "linux")]
mod pdf_client;
#[cfg(target_os = "linux")]
mod pdf_view;
mod picture;
mod playback;
#[cfg(target_os = "linux")]
mod printing;
#[cfg(target_os = "linux")]
mod save_copy;

gpui::actions!(
    xview,
    [
        Open, Next, Previous, CloseFile, Fit, Actual, ZoomIn, ZoomOut, Rotate, Fullscreen, Escape,
        PanLeft, PanRight, PanUp, PanDown
    ]
);

const SIDEBAR: f32 = 204.;
const TOOLBAR: f32 = 48.;
const CONTEXT: &str = "Xview";
const IMAGE_KEYS: &str = "ImageViewer";

pub fn open_window(executable: PathBuf, paths: Vec<PathBuf>, cx: &mut App) -> gpui::Result<()> {
    let loader = loader::start(executable.clone())?;
    blackbird::fonts::load(cx)?;
    #[cfg(target_os = "linux")]
    markdown_view::load_fonts(cx)?;
    #[cfg(target_os = "linux")]
    pdf_view::bind(cx);
    #[cfg(target_os = "linux")]
    markdown_view::bind(cx);
    #[cfg(target_os = "linux")]
    cx.bind_keys([KeyBinding::new("ctrl-p", printing::Print, Some(CONTEXT))]);
    cx.bind_keys([
        KeyBinding::new("ctrl-o", Open, Some(CONTEXT)),
        KeyBinding::new("tab", FocusNext, Some(CONTEXT)),
        KeyBinding::new("shift-tab", FocusPrevious, Some(CONTEXT)),
        #[cfg(target_os = "linux")]
        KeyBinding::new("ctrl-shift-r", Reveal, Some(CONTEXT)),
        KeyBinding::new("alt-right", Next, Some(CONTEXT)),
        KeyBinding::new("alt-left", Previous, Some(CONTEXT)),
        KeyBinding::new("ctrl-w", CloseFile, Some(CONTEXT)),
        KeyBinding::new("0", Fit, Some(IMAGE_KEYS)),
        KeyBinding::new("1", Actual, Some(IMAGE_KEYS)),
        KeyBinding::new("=", ZoomIn, Some(IMAGE_KEYS)),
        KeyBinding::new("-", ZoomOut, Some(IMAGE_KEYS)),
        KeyBinding::new("ctrl-r", Rotate, Some(IMAGE_KEYS)),
        KeyBinding::new("ctrl-shift-c", image_edit::Crop, Some(IMAGE_KEYS)),
        KeyBinding::new("ctrl-z", image_edit::Undo, Some(IMAGE_KEYS)),
        KeyBinding::new("ctrl-shift-z", image_edit::Redo, Some(IMAGE_KEYS)),
        KeyBinding::new("ctrl-shift-s", image_edit::SaveImage, Some(IMAGE_KEYS)),
        KeyBinding::new(",", playback::PreviousView, Some(IMAGE_KEYS)),
        KeyBinding::new(".", playback::NextView, Some(IMAGE_KEYS)),
        KeyBinding::new("pageup", playback::PreviousView, Some(IMAGE_KEYS)),
        KeyBinding::new("pagedown", playback::NextView, Some(IMAGE_KEYS)),
        KeyBinding::new("f11", Fullscreen, Some(CONTEXT)),
        KeyBinding::new("escape", Escape, Some(CONTEXT)),
        KeyBinding::new("left", PanLeft, Some(IMAGE_KEYS)),
        KeyBinding::new("right", PanRight, Some(IMAGE_KEYS)),
        KeyBinding::new("up", PanUp, Some(IMAGE_KEYS)),
        KeyBinding::new("down", PanDown, Some(IMAGE_KEYS)),
    ]);
    let options = WindowOptions {
        app_id: Some("dev.xcalibur.xview".into()),
        titlebar: Some(TitlebarOptions {
            title: Some("xview".into()),
            ..Default::default()
        }),
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
            None,
            size(px(1080.), px(740.)),
            cx,
        ))),
        window_min_size: Some(size(px(610.), px(360.))),
        ..Default::default()
    };
    cx.open_window(options, move |window, cx| -> Entity<Viewer> {
        apply_appearance(window, cx);
        window.observe_window_appearance(apply_appearance).detach();
        cx.new(|cx| {
            let focus = cx.focus_handle();
            focus.focus(window, cx);
            let mut viewer = Viewer {
                focus,
                executable,
                loader,
                entries: Vec::new(),
                active: 0,
                request: None,
                picture: None,
                playback: None,
                crop: Default::default(),
                #[cfg(target_os = "linux")]
                pdf: None,
                #[cfg(target_os = "linux")]
                markdown: None,
                #[cfg(target_os = "linux")]
                printing: false,
                status: Status::Empty,
                drag: None,
                show_sidebar: true,
            };
            viewer.open(paths, window, cx);
            #[cfg(target_os = "linux")]
            viewer.ask_before_closing(window, cx);
            viewer
        })
    })?;
    cx.on_window_closed(|cx, _| {
        if cx.windows().is_empty() {
            cx.quit();
        }
    })
    .detach();
    cx.activate(true);
    Ok(())
}

fn apply_appearance(window: &mut Window, cx: &mut App) {
    let choice = std::env::var("XVIEW_THEME")
        .ok()
        .and_then(|name| Choice::from_token(&name))
        .unwrap_or_default();
    let palette = Palette::new(
        choice.scheme(blackbird::theme::is_dark(window.appearance())),
        Accent::Amber,
    );
    blackbird::theme::apply(palette, cx);
    cx.refresh_windows();
}

struct Entry {
    path: PathBuf,
    view: Viewport,
    /// Each page of a picture has its own edits. An animation's edits are kept under page 0.
    image_edits: HashMap<u32, image_edit::ImageHistory>,
    views: Views,
    /// The page or the frame that is shown.
    view_index: u32,
    paused: bool,
    #[cfg(target_os = "linux")]
    document_position: xview_core::pdf::ReadingPosition,
    #[cfg(target_os = "linux")]
    document_edits: pdf_view::Edits,
    #[cfg(target_os = "linux")]
    markdown_place: markdown_view::Place,
}

impl Entry {
    fn new(path: PathBuf) -> Self {
        Self {
            path,
            view: Viewport::default(),
            image_edits: HashMap::new(),
            views: Views::Single,
            view_index: 0,
            paused: false,
            #[cfg(target_os = "linux")]
            document_position: Default::default(),
            #[cfg(target_os = "linux")]
            document_edits: Default::default(),
            #[cfg(target_os = "linux")]
            markdown_place: Default::default(),
        }
    }

    fn edits(&mut self) -> &mut image_edit::ImageHistory {
        let page = match self.views {
            Views::Pages(_) => self.view_index,
            Views::Single | Views::Animation => 0,
        };
        self.image_edits.entry(page).or_default()
    }

    fn name(&self) -> String {
        self.path
            .file_name()
            .unwrap_or(self.path.as_os_str())
            .to_string_lossy()
            .into_owned()
    }
}

enum Status {
    Empty,
    Loading,
    Ready,
    Error(String),
    Cancelled,
}

struct Viewer {
    focus: FocusHandle,
    executable: PathBuf,
    loader: mpsc::Sender<loader::Job>,
    entries: Vec<Entry>,
    active: usize,
    request: Option<Arc<AtomicBool>>,
    picture: Option<picture::Picture>,
    playback: Option<playback::Playback>,
    crop: image_edit::CropDrag,
    #[cfg(target_os = "linux")]
    pdf: Option<Entity<pdf_view::PdfReader>>,
    #[cfg(target_os = "linux")]
    markdown: Option<Entity<markdown_view::MarkdownReader>>,
    #[cfg(target_os = "linux")]
    printing: bool,
    status: Status,
    drag: Option<Point<Pixels>>,
    show_sidebar: bool,
}

impl Drop for Viewer {
    fn drop(&mut self) {
        self.cancel();
    }
}

#[cfg(target_os = "linux")]
impl Viewer {
    /// Whether an open PDF has notes or a page order that no copy holds.
    fn is_unsaved(&self, index: usize, cx: &App) -> bool {
        if index == self.active
            && let Some(pdf) = &self.pdf
        {
            return pdf.read(cx).has_unsaved_edits();
        }
        self.entries
            .get(index)
            .is_some_and(|entry| entry.document_edits.is_unsaved())
    }

    fn is_any_unsaved(&self, cx: &App) -> bool {
        (0..self.entries.len()).any(|index| self.is_unsaved(index, cx))
    }

    fn ask_before_closing(&self, window: &mut Window, cx: &mut Context<Self>) {
        let viewer = cx.entity().downgrade();
        window.on_window_should_close(cx, move |window, cx| {
            viewer
                .update(cx, |viewer, cx| {
                    if !viewer.is_any_unsaved(cx) {
                        return true;
                    }
                    Self::discard_then(window, cx, |_, window, _| window.remove_window());
                    false
                })
                .unwrap_or(true)
        });
    }

    /// Ask whether to drop the edits, and go on only if so.
    fn discard_then(
        window: &mut Window,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) {
        let answer = window.prompt(
            gpui::PromptLevel::Warning,
            "Discard your changes to the PDF?",
            Some("The original file is not changed."),
            &["Cancel", "Discard"],
            cx,
        );
        cx.spawn_in(window, async move |this, cx| {
            let discard = answer.await.ok() == Some(1);
            let _ = this.update_in(cx, |viewer, window, cx| {
                if discard {
                    then(viewer, window, cx);
                } else {
                    viewer.restore_focus(window, cx);
                }
            });
        })
        .detach();
    }
}

impl Viewer {
    fn open(&mut self, paths: Vec<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        if paths.is_empty() {
            return;
        }
        #[cfg(target_os = "linux")]
        if self.is_any_unsaved(cx) {
            Self::discard_then(window, cx, |viewer, window, cx| {
                viewer.replace_entries(paths, window, cx);
            });
            return;
        }
        self.replace_entries(paths, window, cx);
    }

    fn replace_entries(
        &mut self,
        paths: Vec<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.release_content(false, window, cx);
        self.entries = paths.into_iter().map(Entry::new).collect();
        self.select(0, window, cx);
    }

    fn choose(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let choose = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some("Open in xview".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let response = choose.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.restore_focus(window, cx);
                match response {
                    Ok(Ok(Some(paths))) => this.open(paths, window, cx),
                    Ok(Err(error)) => drop(window.prompt(
                        gpui::PromptLevel::Warning,
                        "Could not open the file chooser",
                        Some(&error.to_string()),
                        &["OK"],
                        cx,
                    )),
                    _ => {}
                }
            });
        })
        .detach();
    }

    fn restore_focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        #[cfg(target_os = "linux")]
        if let Some(pdf) = &self.pdf {
            pdf.read(cx).focus_handle().focus(window, cx);
            return;
        }
        #[cfg(target_os = "linux")]
        if let Some(markdown) = &self.markdown {
            markdown.read(cx).focus_handle(cx).focus(window, cx);
            return;
        }
        self.focus.focus(window, cx);
    }

    fn cancel(&mut self) {
        if let Some(cancelled) = self.request.take() {
            cancelled.store(true, Ordering::Relaxed);
        }
    }

    fn release_content(&mut self, remember: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.cancel();
        self.playback = None;
        if let Some(picture) = self.picture.take() {
            picture.release(window);
        }
        #[cfg(target_os = "linux")]
        if let Some(pdf) = self.pdf.take() {
            if remember && let Some(entry) = self.entries.get_mut(self.active) {
                entry.document_position = pdf.read(cx).position();
                entry.document_edits = pdf.update(cx, |pdf, _| pdf.take_edits());
            }
            pdf.update(cx, |pdf, _| pdf.release(window));
        }
        #[cfg(target_os = "linux")]
        if let Some(markdown) = self.markdown.take() {
            if remember && let Some(entry) = self.entries.get_mut(self.active) {
                entry.markdown_place = markdown.read(cx).place();
            }
            markdown.update(cx, |markdown, _| markdown.release(window));
        }
        #[cfg(not(target_os = "linux"))]
        let _ = (remember, cx);
    }

    fn select(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.release_content(true, window, cx);
        self.drag = None;
        self.crop = Default::default();
        self.active = index;
        let Some(entry) = self.entries.get_mut(index) else {
            self.status = Status::Empty;
            window.set_window_title("xview");
            cx.notify();
            return;
        };
        window.set_window_title(&format!("{} — xview", entry.name()));
        #[cfg(target_os = "linux")]
        if let Some(kind) = xview_core::document::DocumentKind::from_path(&entry.path) {
            self.status = Status::Ready;
            cx.notify();
            if kind == xview_core::document::DocumentKind::Markdown {
                let path = entry.path.clone();
                let place = std::mem::take(&mut entry.markdown_place);
                let executable = self.executable.clone();
                let reader = cx.new(|cx| {
                    markdown_view::MarkdownReader::new(path, executable, place, window, cx)
                });
                cx.subscribe_in(&reader, window, |this, _, link, window, cx| {
                    this.open_linked(link, window, cx);
                })
                .detach();
                self.markdown = Some(reader);
                return;
            }
            self.pdf = Some(cx.new(|cx| {
                pdf_view::PdfReader::new(
                    &entry.path,
                    kind,
                    entry.document_position,
                    std::mem::take(&mut entry.document_edits),
                    window,
                    cx,
                )
            }));
            return;
        }
        self.focus.focus(window, cx);
        let (result, receiver) = async_channel::bounded(2);
        let cancelled = Arc::new(AtomicBool::new(false));
        self.request = Some(cancelled.clone());
        self.status = Status::Loading;
        if self
            .loader
            .send(loader::Job {
                path: entry.path.clone(),
                edit: entry.edits().current,
                view: entry.view_index,
                cancelled: cancelled.clone(),
                result,
            })
            .is_err()
        {
            self.request = None;
            self.status = Status::Error("Image loader stopped".into());
        } else {
            cx.spawn_in(window, async move |this, cx| {
                while let Ok(update) = receiver.recv().await {
                    if cancelled.load(Ordering::Relaxed) {
                        break;
                    }
                    let _ = this.update_in(cx, |this, window, cx| {
                        match update {
                            loader::Update::Overview(overview) => {
                                this.entries[this.active].views = overview.views;
                                this.picture = Some(picture::Picture::new(overview));
                            }
                            loader::Update::Finished(Ok(image)) => {
                                if let Some(picture) = &mut this.picture {
                                    picture.detail = Some(Arc::new(image));
                                }
                                this.request = None;
                                this.status = Status::Ready;
                                this.start_playback(window, cx);
                            }
                            loader::Update::Finished(Err(error)) => {
                                this.release_content(false, window, cx);
                                this.status = Status::Error(error);
                            }
                        }
                        cx.notify();
                    });
                }
            })
            .detach();
        }
        cx.notify();
    }

    /// Show a file that a document links to. The document stays in the list, one step back.
    #[cfg(target_os = "linux")]
    fn open_linked(
        &mut self,
        markdown_view::OpenFile(path, anchor): &markdown_view::OpenFile,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let known = self.entries.iter().position(|entry| entry.path == *path);
        let index = known.unwrap_or_else(|| {
            let next = (self.active + 1).min(self.entries.len());
            self.entries.insert(next, Entry::new(path.clone()));
            next
        });
        self.entries[index].markdown_place.anchor = anchor.clone();
        self.select(index, window, cx);
    }

    fn step(&mut self, delta: isize, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(index) = self.active.checked_add_signed(delta)
            && index < self.entries.len()
        {
            self.select(index, window, cx);
        }
    }

    fn remove(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.entries.is_empty() {
            return;
        }
        #[cfg(target_os = "linux")]
        if self.is_unsaved(self.active, cx) {
            Self::discard_then(window, cx, Self::remove_active);
            return;
        }
        self.remove_active(window, cx);
    }

    fn remove_active(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.release_content(false, window, cx);
        self.entries.remove(self.active);
        self.select(
            self.active.min(self.entries.len().saturating_sub(1)),
            window,
            cx,
        );
    }

    fn sidebar_width(&self) -> f32 {
        if self.show_sidebar && self.entries.len() > 1 {
            SIDEBAR
        } else {
            0.
        }
    }

    fn canvas_size(&self, window: &Window) -> [f32; 2] {
        let viewport = window.viewport_size();
        [
            (f32::from(viewport.width) - self.sidebar_width()).max(1.),
            (f32::from(viewport.height) - TOOLBAR - self.view_bar_height()).max(1.),
        ]
    }

    fn zoom(
        &mut self,
        factor: Option<f32>,
        anchor: Option<Point<Pixels>>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let Some(picture) = &self.picture else { return };
        let canvas = self.canvas_size(window);
        let center = anchor.map_or([0.; 2], |pos| {
            [
                f32::from(pos.x) - self.sidebar_width() - canvas[0] / 2.,
                f32::from(pos.y - window.viewport_size().height) + canvas[1] / 2.,
            ]
        });
        let view = &mut self.entries[self.active].view;
        let scale = view.scale(canvas, picture.dimensions());
        let actual = 1. / window.scale_factor();
        let next = factor.map_or(actual, |factor| (scale * factor).clamp(0.005, 32.));
        view.center_on_zoom(scale, next, center);
        cx.notify();
    }

    fn pan(&mut self, x: f32, y: f32, cx: &mut Context<Self>) {
        if self.picture.is_some() {
            let view = &mut self.entries[self.active].view;
            view.offset[0] += x;
            view.offset[1] += y;
            cx.notify();
        }
    }

    #[cfg(target_os = "linux")]
    fn reveal(&self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(entry) = self.entries.get(self.active) else {
            return;
        };
        let path = entry.path.clone();
        let task = cx.background_spawn(async move { desktop::reveal(&path) });
        cx.spawn_in(window, async move |this, cx| {
            if let Err(error) = task.await {
                let _ = this.update_in(cx, |_, window, cx| {
                    drop(window.prompt(
                        gpui::PromptLevel::Warning,
                        "Could not show the file in its folder",
                        Some(&error.to_string()),
                        &["OK"],
                        cx,
                    ));
                });
            }
        })
        .detach();
    }

    fn toolbar(&self, width: f32, palette: Palette) -> impl IntoElement {
        let title = self
            .entries
            .get(self.active)
            .map_or_else(|| "xview".into(), Entry::name);
        let details = self.picture.as_ref().map(|p| image_details(&p.info));
        div()
            .flex()
            .items_center()
            .gap(px(6.))
            .px(px(10.))
            .h(px(TOOLBAR))
            .flex_shrink_0()
            .bg(palette.bg_toolbar)
            .border_b_1()
            .border_color(palette.border_subtle)
            .child(button("Open…", Open, palette))
            .when(self.entries.len() > 1, |d| {
                d.child(button("Files", ToggleFiles, palette))
                    .when(self.active > 0, |d| d.child(button("‹", Previous, palette)))
                    .when(self.active + 1 < self.entries.len(), |d| {
                        d.child(button("›", Next, palette))
                    })
            })
            .child(div().flex_1().min_w_0().truncate().child(title))
            .map(|d| {
                #[cfg(target_os = "linux")]
                let d = d.when(!self.entries.is_empty(), |d| {
                    d.when(width >= 700. || self.picture.is_none(), |d| {
                        d.child(button("Show in Folder", Reveal, palette))
                    })
                    // There is no print layout for Markdown yet.
                    .when(width >= 690. && self.markdown.is_none(), |d| {
                        d.child(button("Print…", printing::Print, palette))
                    })
                });
                d
            })
            .children(
                details
                    .filter(|_| width >= 1080.)
                    .map(|text| div().text_xs().text_color(palette.text_muted).child(text)),
            )
            .when(self.picture.is_some(), |d| {
                d.child(button("−", ZoomOut, palette))
                    .child(button("+", ZoomIn, palette))
                    .child(button("Fit", Fit, palette))
                    .child(button("100%", Actual, palette))
                    .child(button("Rotate", Rotate, palette))
                    .child(button(
                        if self.crop.active {
                            "Cancel Crop"
                        } else {
                            "Crop"
                        },
                        image_edit::Crop,
                        palette,
                    ))
                    .when(width >= 780., |d| {
                        d.child(button("Save Copy…", image_edit::SaveImage, palette))
                    })
                    .child(button("Fullscreen", Fullscreen, palette))
            })
    }

    fn sidebar(&self, palette: Palette, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .id("files")
            .role(gpui::Role::List)
            .aria_label("Files")
            .w(px(SIDEBAR))
            .flex_shrink_0()
            .h_full()
            .overflow_y_scroll()
            .bg(palette.bg_sidebar)
            .border_r_1()
            .border_color(palette.border_subtle)
            .p_2()
            .child(
                div()
                    .text_xs()
                    .text_color(palette.text_muted)
                    .px_2()
                    .pb_2()
                    .child("Files"),
            )
            .children(self.entries.iter().enumerate().map(|(index, entry)| {
                div()
                    .id(("file", index))
                    .tab_index(0)
                    .role(gpui::Role::Button)
                    .aria_label(entry.name())
                    .aria_selected(index == self.active)
                    .border_1()
                    .border_color(gpui::transparent_black())
                    .focus_visible(|style| style.border_color(palette.focus))
                    .on_key_down(cx.listener(move |this, event, window, cx| {
                        if activates(event) && index != this.active {
                            this.select(index, window, cx);
                            cx.stop_propagation();
                        }
                    }))
                    .px_2()
                    .py_1()
                    .truncate()
                    .cursor_pointer()
                    .rounded_sm()
                    .when(index == self.active, |d| d.bg(palette.bg_control_selected))
                    .hover(|d| d.bg(palette.bg_control_active))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if index != this.active {
                            this.select(index, window, cx);
                        }
                    }))
                    .child(entry.name())
            }))
    }

    fn canvas(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        palette: Palette,
    ) -> impl IntoElement {
        let canvas = self.canvas_size(window);
        let mut element = div()
            .id("viewer-canvas")
            .relative()
            .flex_1()
            .h_full()
            .overflow_hidden()
            .bg(palette.bg_canvas)
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap_3()
            .on_scroll_wheel(
                cx.listener(|this, event: &gpui::ScrollWheelEvent, window, cx| {
                    let delta = f32::from(event.delta.pixel_delta(px(24.)).y);
                    this.zoom(
                        Some(1.12_f32.powf(delta / 24.)),
                        Some(event.position),
                        window,
                        cx,
                    );
                }),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &gpui::MouseDownEvent, window, cx| {
                    this.focus.focus(window, cx);
                    if this.crop.active {
                        this.start_crop(event.position, window, cx);
                    } else {
                        this.drag = Some(event.position);
                    }
                }),
            )
            .on_mouse_move(
                cx.listener(|this, event: &gpui::MouseMoveEvent, window, cx| {
                    if event.pressed_button != Some(MouseButton::Left) {
                        this.drag = None;
                    } else if this.crop.active {
                        this.move_crop(event.position, window, cx);
                    } else if let Some(from) = this.drag {
                        this.drag = Some(event.position);
                        let delta = event.position - from;
                        this.pan(delta.x.into(), delta.y.into(), cx);
                    }
                }),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, event: &gpui::MouseUpEvent, window, cx| {
                    this.drag = None;
                    if this.crop.active {
                        this.move_crop(event.position, window, cx);
                        this.finish_crop(window, cx);
                    }
                }),
            );
        if let Some(picture) = &mut self.picture {
            let view = &mut self.entries[self.active].view;
            view.clamp_pan(canvas, picture.dimensions());
            element = element
                .cursor(if self.crop.active {
                    gpui::CursorStyle::Crosshair
                } else {
                    gpui::CursorStyle::OpenHand
                })
                .children(picture.render(canvas, *view, window, palette))
                .children(
                    self.crop
                        .overlay(picture.geometry(canvas, *view, window).0, palette),
                );
        } else {
            let (message, action) = match &self.status {
                Status::Empty => (
                    "Drop a file here or open one".to_owned(),
                    Some(("Open…", Open.boxed_clone())),
                ),
                Status::Loading => (
                    "Loading image…".into(),
                    Some(("Cancel", Escape.boxed_clone())),
                ),
                Status::Error(error) => (error.clone(), Some(("Retry", Retry.boxed_clone()))),
                Status::Cancelled => (
                    "Loading cancelled".into(),
                    Some(("Retry", Retry.boxed_clone())),
                ),
                Status::Ready => (String::new(), None),
            };
            element = element.child(
                div()
                    .px_4()
                    .text_color(palette.text_secondary)
                    .child(message),
            );
            if let Some((text, action)) = action {
                element = element.child(action_button(text, action, palette));
            }
        }
        element
    }
}

gpui::actions!(xview, [ToggleFiles, Retry, FocusNext, FocusPrevious]);
#[cfg(target_os = "linux")]
gpui::actions!(xview, [Reveal]);

impl Render for Viewer {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = *cx.global::<Palette>();
        #[cfg(target_os = "linux")]
        let pdf = self.pdf.as_ref().map(|reader| {
            let area = self.canvas_size(window);
            reader.update(cx, |reader, _| reader.resize(area));
            reader.clone()
        });
        #[cfg(target_os = "linux")]
        let markdown = self.markdown.as_ref().map(|reader| {
            let area = self.canvas_size(window);
            reader.update(cx, |reader, _| reader.resize(area));
            reader.clone()
        });
        #[cfg(target_os = "linux")]
        let keys = if pdf.is_some() || markdown.is_some() {
            CONTEXT
        } else {
            "Xview ImageViewer"
        };
        #[cfg(not(target_os = "linux"))]
        let keys = "Xview ImageViewer";
        div()
            .id("xview")
            .size_full()
            .flex()
            .flex_col()
            .bg(palette.bg_app)
            .font_family(palette.font)
            .text_sm()
            .text_color(palette.text_primary)
            .key_context(keys)
            .tab_group()
            .track_focus(&self.focus)
            .on_drop(cx.listener(|this, paths: &ExternalPaths, window, cx| {
                this.open(paths.paths().to_vec(), window, cx);
            }))
            .map(|d| {
                #[cfg(target_os = "linux")]
                let d = d
                    .on_action(cx.listener(|this, _: &Reveal, window, cx| this.reveal(window, cx)))
                    .on_action(
                        cx.listener(|this, _: &printing::Print, window, cx| this.print(window, cx)),
                    )
                    .on_action(cx.listener(|this, _: &image_edit::SaveImage, window, cx| {
                        this.save_image(window, cx)
                    }));
                d
            })
            .on_action(cx.listener(|_, _: &FocusNext, window, cx| window.focus_next(cx)))
            .on_action(cx.listener(|_, _: &FocusPrevious, window, cx| window.focus_prev(cx)))
            .on_action(cx.listener(|this, _: &Open, window, cx| this.choose(window, cx)))
            .on_action(cx.listener(|this, _: &Retry, window, cx| {
                // The file may have changed and have fewer pages now.
                if let Some(entry) = this.entries.get_mut(this.active) {
                    entry.view_index = 0;
                }
                this.select(this.active, window, cx);
            }))
            .on_action(cx.listener(|this, _: &Next, window, cx| this.step(1, window, cx)))
            .on_action(cx.listener(|this, _: &Previous, window, cx| this.step(-1, window, cx)))
            .on_action(cx.listener(|this, _: &CloseFile, window, cx| this.remove(window, cx)))
            .on_action(cx.listener(|this, _: &ToggleFiles, _, cx| {
                this.show_sidebar = !this.show_sidebar;
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &Fit, _, cx| {
                if let Some(entry) = this.entries.get_mut(this.active) {
                    entry.view.zoom = None;
                    entry.view.offset = [0.; 2];
                    cx.notify();
                }
            }))
            .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, window, cx| {
                // A focused button gets Space first.
                if event.keystroke.key == "space" && !event.is_held {
                    this.toggle_play(window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &playback::TogglePlay, window, cx| {
                this.toggle_play(window, cx)
            }))
            .on_action(
                cx.listener(|this, _: &playback::NextView, window, cx| {
                    this.step_view(1, window, cx)
                }),
            )
            .on_action(cx.listener(|this, _: &playback::PreviousView, window, cx| {
                this.step_view(-1, window, cx)
            }))
            .on_action(cx.listener(|this, _: &Rotate, window, cx| this.rotate_image(window, cx)))
            .on_action(cx.listener(|this, _: &image_edit::Crop, _, cx| this.toggle_crop(cx)))
            .on_action(cx.listener(|this, _: &image_edit::Undo, window, cx| {
                this.image_history(true, window, cx)
            }))
            .on_action(cx.listener(|this, _: &image_edit::Redo, window, cx| {
                this.image_history(false, window, cx)
            }))
            .on_action(
                cx.listener(|this, _: &Actual, window, cx| this.zoom(None, None, window, cx)),
            )
            .on_action(
                cx.listener(|this, _: &ZoomIn, window, cx| this.zoom(Some(1.25), None, window, cx)),
            )
            .on_action(
                cx.listener(|this, _: &ZoomOut, window, cx| this.zoom(Some(0.8), None, window, cx)),
            )
            .on_action(cx.listener(|this, _: &PanLeft, _, cx| this.pan(48., 0., cx)))
            .on_action(cx.listener(|this, _: &PanRight, _, cx| this.pan(-48., 0., cx)))
            .on_action(cx.listener(|this, _: &PanUp, _, cx| this.pan(0., 48., cx)))
            .on_action(cx.listener(|this, _: &PanDown, _, cx| this.pan(0., -48., cx)))
            .on_action(cx.listener(|_, _: &Fullscreen, window, _| window.toggle_fullscreen()))
            .on_action(cx.listener(|this, _: &Escape, window, cx| {
                if this.crop.active {
                    this.toggle_crop(cx);
                } else if window.is_fullscreen() {
                    window.toggle_fullscreen();
                } else if matches!(this.status, Status::Loading) {
                    this.release_content(false, window, cx);
                    this.status = Status::Cancelled;
                    cx.notify();
                }
            }))
            .child(self.toolbar(window.viewport_size().width.into(), palette))
            .children(self.view_bar(palette))
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .when(self.sidebar_width() > 0., |d| {
                        d.child(self.sidebar(palette, cx))
                    })
                    .map(|pane| {
                        #[cfg(target_os = "linux")]
                        if let Some(pdf) = pdf {
                            return pane.child(div().flex_1().min_w_0().h_full().child(pdf));
                        }
                        #[cfg(target_os = "linux")]
                        if let Some(markdown) = markdown {
                            return pane.child(div().flex_1().min_w_0().h_full().child(markdown));
                        }
                        pane.child(self.canvas(window, cx, palette))
                    }),
            )
    }
}

fn image_details(preview: &Overview) -> String {
    let (w, h) = preview.dimensions;
    format!(
        "{} · {w} × {h} · {:.1} KiB",
        preview.kind,
        preview.file_bytes as f64 / 1024.
    )
}

fn activates(event: &gpui::KeyDownEvent) -> bool {
    !event.is_held && matches!(event.keystroke.key.as_str(), "enter" | "space")
}

fn button(label: &'static str, action: impl gpui::Action, palette: Palette) -> impl IntoElement {
    action_button(label, action.boxed_clone(), palette)
}

fn action_button(
    label: &'static str,
    action: Box<dyn Action>,
    palette: Palette,
) -> impl IntoElement {
    let for_keyboard = action.boxed_clone();
    control(label, palette)
        .on_click(move |_, window, cx| window.dispatch_action(action.boxed_clone(), cx))
        .on_key_down(move |event, window, cx| {
            if activates(event) {
                window.dispatch_action(for_keyboard.boxed_clone(), cx);
                cx.stop_propagation();
            }
        })
}

fn control(label: &'static str, palette: Palette) -> gpui::Stateful<gpui::Div> {
    let name = match label {
        "‹" => "Previous file",
        "›" => "Next file",
        "−" => "Zoom out",
        "+" => "Zoom in",
        "100%" => "Actual pixels",
        other => other,
    };
    div()
        .id(label)
        .tab_index(0)
        .role(gpui::Role::Button)
        .aria_label(name)
        .px_2()
        .py_1()
        .flex_shrink_0()
        .rounded_sm()
        .border_1()
        .border_color(gpui::transparent_black())
        .focus_visible(|style| style.border_color(palette.focus))
        .bg(palette.bg_control)
        .hover(|style| style.bg(palette.bg_control_active))
        .cursor_pointer()
        .child(label)
}
