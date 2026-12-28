//! The terminal panel (F4, plan §6.11), below the files: the user's shell, going along with the
//! folder shown while it waits for a command. `xx_term` runs it; this draws it and gives it
//! keys. Hidden, it keeps running; it ends with its window.

use std::cell::Cell;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui::{
    App, AppContext as _, Bounds, ClipboardItem, Context, ElementInputHandler, EventEmitter,
    FocusHandle, Focusable, FontStyle, FontWeight, Global, Hsla, InteractiveElement as _,
    IntoElement, Keystroke, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent,
    ParentElement as _, Pixels, Render, Role, ScrollDelta, ScrollWheelEvent, ShapedLine,
    StatefulInteractiveElement as _, StrikethroughStyle, Styled as _, Subscription, TextAlign,
    TextRun, UTF16Selection, UnderlineStyle, WeakEntity, Window, div, fill, font, point, size,
};
use xx_term::{Color, CursorShape, Event, Key, Modifiers, Screen, Shell, Size, Style, Terminal};

use crate::scale::px;
use crate::theme::Palette;

/// The panel's height when first opened, and its least.
const HEIGHT: f32 = 240.;
const LEAST: f32 = 80.;
/// The text's size and line, as the console of an extraction.
const TEXT: (f32, f32) = (13., 18.);
/// Between the panel's edge and the text.
const PADDING: f32 = 8.;

pub(crate) enum PanelEvent {
    /// The shell ended (`exit`, Ctrl+D): the panel closes.
    Ended,
}

/// The edge being dragged.
struct Edge;

impl Render for Edge {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        gpui::Empty
    }
}

/// Every window's panel, for questions before quitting.
#[derive(Default)]
struct Panels(Vec<WeakEntity<TerminalPanel>>);
impl Global for Panels {}

pub(crate) struct TerminalPanel {
    focus: FocusHandle,
    /// Or why the shell didn't start.
    terminal: Result<Terminal, String>,
    folder: PathBuf,
    height: f32,
    /// Where the cells are, and how big one is, in the last frame.
    grid: Rc<Cell<(Bounds<Pixels>, gpui::Size<Pixels>)>>,
    /// Text an input method is still composing.
    marked: String,
    selecting: bool,
    /// Wheel movement short of a row.
    scrolled: f32,
    _keys: Subscription,
}

impl EventEmitter<PanelEvent> for TerminalPanel {}

#[cfg(all(test, unix))]
impl TerminalPanel {
    pub fn shell(&self) -> &Terminal {
        self.terminal.as_ref().ok().unwrap()
    }

    /// Its height, and a point on the edge that changes it.
    pub fn edge(&self) -> (f32, gpui::Point<Pixels>) {
        let grid = self.grid.get().0;
        (self.height, grid.origin - point(px(0.), px(PADDING - 1.)))
    }

    pub fn shown(&self) -> String {
        let rows = self.shell().screen().rows;
        rows.iter().map(|row| row.text() + "\n").collect()
    }
}

impl Focusable for TerminalPanel {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl TerminalPanel {
    pub fn new(folder: PathBuf, cx: &mut Context<Self>) -> Self {
        // Tests don't run the developer's own shell setup.
        let shell = if cfg!(test) {
            Shell::new("/bin/sh".into())
        } else {
            Shell::of_user()
        };
        // One waiting "changed" is enough: the panel reads all there is when it draws.
        let (tx, rx) = async_channel::bounded(1);
        let (ended_tx, ended) = async_channel::bounded(1);
        let start = Size {
            columns: 80,
            rows: 12,
            cell: (8, 18),
        };
        let terminal = Terminal::start(shell, &folder, start, move |event| {
            let _ = match event {
                Event::Changed => tx.try_send(()),
                Event::Ended => ended_tx.try_send(()),
            };
        })
        .map_err(|error| {
            tracing::warn!("starting the terminal's shell: {error}");
            error.to_string()
        });
        cx.spawn(async move |this, cx| {
            while rx.recv().await.is_ok() {
                if this.update(cx, |_, cx| cx.notify()).is_err() {
                    return;
                }
                // A program that prints without end needs no more than a screen's refresh.
                cx.background_executor()
                    .timer(Duration::from_millis(8))
                    .await;
            }
        })
        .detach();
        cx.spawn(async move |this, cx| {
            if ended.recv().await.is_ok() {
                let _ = this.update(cx, |_, cx| cx.emit(PanelEvent::Ended));
            }
        })
        .detach();
        let this = cx.weak_entity();
        // Before the window's shortcuts, as Ctrl+W is the shell's here.
        let keys = cx.intercept_keystrokes(move |event, window, cx| {
            let Some(panel) = this.upgrade() else { return };
            if panel.read(cx).focus.is_focused(window)
                && panel.update(cx, |panel, cx| panel.keystroke(&event.keystroke, cx))
            {
                cx.stop_propagation();
            }
        });
        let weak = cx.weak_entity();
        let panels = cx.default_global::<Panels>();
        panels.0.retain(|panel| panel.upgrade().is_some());
        panels.0.push(weak);
        Self {
            focus: cx.focus_handle().tab_stop(true),
            terminal,
            folder,
            height: HEIGHT,
            grid: Rc::default(),
            marked: String::new(),
            selecting: false,
            scrolled: 0.,
            _keys: keys,
        }
    }

    /// The window shows `folder` now.
    pub fn follow(&mut self, folder: &Path) {
        if folder != self.folder {
            self.folder = folder.to_owned();
            if let Ok(terminal) = &mut self.terminal {
                terminal.go_to(folder);
            }
        }
    }

    /// Whether a program runs in it.
    pub fn is_busy(&self) -> bool {
        self.terminal.as_ref().is_ok_and(|shell| !shell.is_idle())
    }

    /// What a key does here. False leaves it to the window, or to be typed as text.
    fn keystroke(&mut self, key: &Keystroke, cx: &mut Context<Self>) -> bool {
        if key.is_ime_in_progress() || !self.marked.is_empty() {
            return false;
        }
        let Ok(terminal) = &mut self.terminal else {
            return false;
        };
        let handled = match meaning(key) {
            Meaning::Window => false,
            Meaning::Copy => {
                self.copy(cx);
                true
            }
            Meaning::Paste => {
                if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
                    terminal.paste(&text);
                }
                true
            }
            Meaning::Page { up } => {
                terminal.page(up);
                true
            }
            Meaning::Key(key, held) => terminal.key(key, held),
        };
        if handled {
            cx.notify();
        }
        handled
    }

    fn copy(&self, cx: &mut App) {
        if let Some(text) = self.terminal.as_ref().ok().and_then(Terminal::selected) {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
    }

    fn dropped(&mut self, paths: &[PathBuf], window: &mut Window, cx: &mut Context<Self>) {
        // Those have no path to type.
        if xx_sys::dropped::is_offer(paths) {
            return;
        }
        if let Ok(terminal) = &mut self.terminal {
            terminal.drop_files(paths);
            window.focus(&self.focus, cx);
            cx.notify();
        }
    }

    /// The cell under `at`, and whether it is over the cell's right half.
    fn cell(&self, at: gpui::Point<Pixels>) -> (usize, usize, bool) {
        let (bounds, cell) = self.grid.get();
        let across = f32::from(at.x - bounds.left()).max(0.) / f32::from(cell.width).max(1.);
        let down = f32::from(at.y - bounds.top()).max(0.) / f32::from(cell.height).max(1.);
        (across as usize, down as usize, across.fract() >= 0.5)
    }

    fn wheel(&mut self, event: &ScrollWheelEvent, cx: &mut Context<Self>) {
        let (column, row, _) = self.cell(event.position);
        let rows = match event.delta {
            ScrollDelta::Lines(lines) => lines.y * 3.,
            ScrollDelta::Pixels(moved) => {
                f32::from(moved.y) / f32::from(self.grid.get().1.height).max(1.)
            }
        };
        self.scrolled += rows;
        let whole = self.scrolled.trunc();
        self.scrolled -= whole;
        if let Ok(terminal) = &mut self.terminal
            && whole != 0.
        {
            terminal.wheel(whole as i32, column, row);
            cx.notify();
        }
    }

    /// Make the grid as large as `bounds` holds.
    fn fit(&mut self, bounds: Bounds<Pixels>, cell: gpui::Size<Pixels>) {
        self.grid.set((bounds, cell));
        let count = |room: Pixels, one: Pixels| {
            (f32::from(room) / f32::from(one).max(1.)).clamp(0., 1000.) as u16
        };
        if let Ok(terminal) = &mut self.terminal {
            terminal.resize(Size {
                columns: count(bounds.size.width, cell.width),
                rows: count(bounds.size.height, cell.height),
                cell: (
                    f32::from(cell.width).round() as u16,
                    f32::from(cell.height).round() as u16,
                ),
            });
        }
    }

    fn grid(&self, p: Palette, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let panel = cx.entity();
        let focus = self.focus.clone();
        let marked = self.marked.clone();
        gpui::canvas(
            move |bounds, window, cx| {
                let cell = cell_size(window);
                let screen = panel.update(cx, |panel, _| {
                    panel.fit(bounds, cell);
                    panel.terminal.as_ref().ok().map(Terminal::screen)
                });
                let ansi = p.terminal();
                if let Ok(terminal) = &panel.read(cx).terminal {
                    terminal.set_colors(xx_term::Colors {
                        text: bytes(p.text),
                        background: bytes(p.background),
                        ansi: ansi.map(bytes),
                    });
                }
                let drawn = screen.map(|screen| {
                    let focused = focus.is_focused(window) && window.is_window_active();
                    Drawing::new(&screen, &marked, focused, &ansi, p, bounds, cell, window)
                });
                (panel, focus, drawn)
            },
            move |bounds, (panel, focus, drawn), window, cx| {
                window.handle_input(&focus, ElementInputHandler::new(bounds, panel), cx);
                if let Some(drawn) = drawn {
                    window.with_content_mask(Some(gpui::ContentMask { bounds }), |window| {
                        drawn.paint(window, cx)
                    });
                }
            },
        )
        .size_full()
    }
}

/// What the panel does with a key.
#[derive(Debug, PartialEq)]
enum Meaning {
    Copy,
    Paste,
    /// Look back through what was printed.
    Page {
        up: bool,
    },
    Key(Key, Modifiers),
    /// The window's own shortcut, or text.
    Window,
}

fn meaning(key: &Keystroke) -> Meaning {
    let m = key.modifiers;
    let name = key.key.as_str();
    let mac = cfg!(target_os = "macos");
    // Copy and paste as the desktop's own terminals have them, since Ctrl+C is the program's.
    let clipboard = if mac {
        m.platform && !m.shift && !m.control && !m.alt
    } else {
        m.control && m.shift && !m.alt && !m.platform
    };
    match name {
        "c" if clipboard => return Meaning::Copy,
        "v" if clipboard => return Meaning::Paste,
        "insert" if m.shift && !m.control => return Meaning::Paste,
        "pageup" | "pagedown" if m.shift && !m.control => {
            return Meaning::Page {
                up: name == "pageup",
            };
        }
        // What opens the panel closes it.
        "f4" => return Meaning::Window,
        "tab" if m.control => return Meaning::Window,
        _ if m.platform || (m.control && m.shift) => return Meaning::Window,
        _ => {}
    }
    let held = Modifiers {
        shift: m.shift,
        alt: m.alt,
        control: m.control,
    };
    let key = match name {
        "enter" => Key::Enter,
        "tab" => Key::Tab,
        "escape" => Key::Escape,
        "backspace" => Key::Backspace,
        "delete" => Key::Delete,
        "insert" => Key::Insert,
        "home" => Key::Home,
        "end" => Key::End,
        "pageup" => Key::PageUp,
        "pagedown" => Key::PageDown,
        "up" => Key::Up,
        "down" => Key::Down,
        "left" => Key::Left,
        "right" => Key::Right,
        "space" if m.control => Key::Char(' '),
        _ => {
            let function = name.strip_prefix('f').and_then(|n| n.parse().ok());
            let mut chars = name.chars();
            match (function, chars.next(), chars.next()) {
                (Some(n @ 1..=12), ..) => Key::Function(n),
                // ⌥ types characters on a Mac; elsewhere Alt is the program's.
                (_, Some(c), None) if m.control || (m.alt && !mac) => Key::Char(c),
                _ => return Meaning::Window,
            }
        }
    };
    Meaning::Key(key, held)
}

fn cell_size(window: &Window) -> gpui::Size<Pixels> {
    let text = window.text_system();
    let id = text.resolve_font(&font(crate::theme::mono()));
    let width = (text.advance(id, px(TEXT.0), '0')).map_or(px(TEXT.0 * 0.6), |size| size.width);
    size(width, px(TEXT.1))
}

fn bytes(color: Hsla) -> (u8, u8, u8) {
    let color = gpui::Rgba::from(color);
    let byte = |part: f32| (part * 255.).round() as u8;
    (byte(color.r), byte(color.g), byte(color.b))
}

/// A frame of the screen, in place.
struct Drawing {
    fills: Vec<(Bounds<Pixels>, Hsla)>,
    text: Vec<(gpui::Point<Pixels>, ShapedLine)>,
    outline: Option<(Bounds<Pixels>, Hsla)>,
    line: Pixels,
}

impl Drawing {
    #[allow(clippy::too_many_arguments)]
    fn new(
        screen: &Screen,
        marked: &str,
        focused: bool,
        ansi: &[Hsla; 16],
        p: Palette,
        bounds: Bounds<Pixels>,
        cell: gpui::Size<Pixels>,
        window: &Window,
    ) -> Self {
        let color = |color: Color| match color {
            Color::Text => p.text,
            Color::Background => p.background,
            Color::Theme(n) => ansi[usize::from(n) % 16],
            Color::Rgb(r, g, b) => {
                let part = |v: u8| f32::from(v) / 255.;
                gpui::Rgba {
                    r: part(r),
                    g: part(g),
                    b: part(b),
                    a: 1.,
                }
                .into()
            }
        };
        let at = |column: usize, row: usize| {
            bounds.origin + point(cell.width * column as f32, cell.height * row as f32)
        };
        let area = |column, row, cells: usize| {
            Bounds::new(
                at(column, row),
                size(cell.width * cells as f32, cell.height),
            )
        };
        let shape = |text: String, style: Style, ink: Hsla, cells: usize| {
            let mut face = font(crate::theme::mono());
            if style.bold {
                face.weight = FontWeight::BOLD;
            }
            if style.italic {
                face.style = FontStyle::Italic;
            }
            let run = TextRun {
                len: text.len(),
                font: face,
                color: ink,
                background_color: None,
                underline: style.underline.then_some(UnderlineStyle {
                    thickness: px(1.),
                    color: Some(ink),
                    wavy: false,
                }),
                strikethrough: style.strikeout.then_some(StrikethroughStyle {
                    thickness: px(1.),
                    color: Some(ink),
                }),
            };
            // Letters keep to their cells, whichever font has them.
            let each = (text.chars().count() == cells).then_some(cell.width);
            (window.text_system()).shape_line(text.into(), px(TEXT.0), &[run], each)
        };
        let mut drawing = Self {
            fills: Vec::new(),
            text: Vec::new(),
            outline: None,
            line: cell.height,
        };
        let cursor = screen.cursor;
        for (row, line) in screen.rows.iter().enumerate() {
            for run in &line.runs {
                let mut back = color(run.style.background);
                let mut ink = color(run.style.text);
                if run.style.dim {
                    ink.a *= 0.6;
                }
                if run.style.selected {
                    (ink, back) = (p.accent_text, p.accent);
                }
                if back != p.background {
                    (drawing.fills).push((area(run.column, row, run.cells), back));
                }
                if !run.text.trim().is_empty() || run.style.underline || run.style.strikeout {
                    let shaped = shape(run.text.clone(), run.style, ink, run.cells);
                    drawing.text.push((at(run.column, row), shaped));
                }
            }
        }
        if let Some(cursor) = cursor {
            let mut place = area(cursor.column, cursor.row, cursor.cells);
            if !marked.is_empty() {
                // What an input method composes, over what is there.
                let style = Style {
                    underline: true,
                    ..Style::default()
                };
                let shaped = shape(marked.to_owned(), style, p.text, usize::MAX);
                place.size.width = shaped.width();
                drawing.fills.push((place, p.elevated_surface));
                drawing.text.push((place.origin, shaped));
            } else if !focused {
                drawing.outline = Some((place, p.text_muted));
            } else {
                match cursor.shape {
                    CursorShape::Block => {
                        drawing.fills.push((place, p.text));
                        // The character under it, again, in the background's colour.
                        let under = screen.rows[cursor.row].runs.iter().find_map(|run| {
                            let inside = cursor.column.checked_sub(run.column)?;
                            let one = run.cells == 1 || cursor.cells == 2;
                            match one {
                                true if inside == 0 => Some((run.text.clone(), run.style)),
                                true => None,
                                false => {
                                    Some((run.text.chars().nth(inside)?.to_string(), run.style))
                                }
                            }
                        });
                        if let Some((text, style)) = under.filter(|(t, _)| !t.trim().is_empty()) {
                            let shaped = shape(text, style, p.background, cursor.cells);
                            // After the fill of the cell, which is after its own text.
                            drawing.text.push((place.origin, shaped));
                        }
                    }
                    CursorShape::Underline => {
                        let thin = px(2.);
                        place.origin.y += place.size.height - thin;
                        place.size.height = thin;
                        drawing.fills.push((place, p.text));
                    }
                    CursorShape::Beam => {
                        place.size.width = px(2.);
                        drawing.fills.push((place, p.text));
                    }
                }
            }
        }
        drawing
    }

    fn paint(self, window: &mut Window, cx: &mut App) {
        for (bounds, color) in self.fills {
            window.paint_quad(fill(bounds, color));
        }
        for (origin, line) in self.text {
            let _ = line.paint(origin, self.line, TextAlign::Left, None, window, cx);
        }
        if let Some((bounds, color)) = self.outline {
            window.paint_quad(gpui::outline(bounds, color, gpui::BorderStyle::Solid));
        }
    }
}

impl Render for TerminalPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = crate::theme::palette(cx);
        let most = crate::scale::units(window.viewport_size().height) * 0.7;
        self.height = self.height.min(most).max(LEAST);
        let failed = self.terminal.as_ref().err().cloned();
        div()
            .id("terminal-panel")
            .role(Role::Terminal)
            .aria_label("Terminal")
            .key_context("Terminal")
            .track_focus(&self.focus)
            .relative()
            .flex_none()
            .w_full()
            .h(px(self.height))
            .p(px(PADDING))
            .bg(p.background)
            .border_t_1()
            .border_color(if self.focus.is_focused(window) {
                p.focus
            } else {
                p.border
            })
            .cursor_text()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, window, cx| {
                    window.focus(&this.focus, cx);
                    let (column, row, right) = this.cell(event.position);
                    if let Ok(terminal) = &mut this.terminal {
                        terminal.select(column, row, right, event.click_count);
                        this.selecting = true;
                    }
                    cx.notify();
                }),
            )
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _, cx| {
                if !this.selecting || event.pressed_button != Some(MouseButton::Left) {
                    return;
                }
                let (column, row, right) = this.cell(event.position);
                if let Ok(terminal) = &mut this.terminal {
                    terminal.select_to(column, row, right);
                }
                cx.notify();
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _: &MouseUpEvent, _, _| this.selecting = false),
            )
            .on_drop(
                cx.listener(|this, drag: &crate::shell::DragFiles, window, cx| {
                    this.dropped(&drag.paths(), window, cx)
                }),
            )
            .on_drop(
                cx.listener(|this, paths: &gpui::ExternalPaths, window, cx| {
                    this.dropped(&paths.0, window, cx)
                }),
            )
            .on_drag_move(
                cx.listener(|this, event: &gpui::DragMoveEvent<Edge>, _, cx| {
                    let height = event.bounds.bottom() - event.event.position.y;
                    this.height = crate::scale::units(height);
                    cx.notify();
                }),
            )
            .on_scroll_wheel(cx.listener(|this, event, _, cx| this.wheel(event, cx)))
            .child(match failed {
                Some(why) => div()
                    .text_color(p.danger)
                    .child(format!("The shell didn't start: {why}"))
                    .into_any_element(),
                None => self.grid(p, cx).into_any_element(),
            })
            .child(
                div()
                    .id("terminal-edge")
                    .absolute()
                    .top_0()
                    .left_0()
                    .w_full()
                    .h(px(5.))
                    .cursor_row_resize()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_drag(Edge, |_, _, _, cx| cx.new(|_| Edge)),
            )
    }
}

/// Text from the keyboard and from input methods.
impl gpui::EntityInputHandler for TerminalPanel {
    fn text_for_range(
        &mut self,
        _: Range<usize>,
        _: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        None
    }

    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        // The line belongs to the shell. An empty one tells input methods text can go here.
        Some(UTF16Selection {
            range: 0..0,
            reversed: false,
        })
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        (!self.marked.is_empty()).then(|| 0..self.marked.encode_utf16().count())
    }

    fn unmark_text(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.marked.clear();
        cx.notify();
    }

    fn replace_text_in_range(
        &mut self,
        _: Option<Range<usize>>,
        text: &str,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.marked.clear();
        if let Ok(terminal) = &mut self.terminal {
            terminal.text(text);
        }
        cx.notify();
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        _: Option<Range<usize>>,
        text: &str,
        _: Option<Range<usize>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.marked = text.to_owned();
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        _: Range<usize>,
        bounds: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        // Where an input method's list goes: at the cursor.
        let cursor = self.terminal.as_ref().ok()?.screen().cursor?;
        let cell = self.grid.get().1;
        let at = point(
            cell.width * cursor.column as f32,
            cell.height * cursor.row as f32,
        );
        Some(Bounds::new(bounds.origin + at, cell))
    }

    fn character_index_for_point(
        &mut self,
        _: gpui::Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        None
    }
}

fn panels(cx: &App) -> Vec<gpui::Entity<TerminalPanel>> {
    let panels = cx.try_global::<Panels>();
    panels.map_or_else(Vec::new, |all| {
        all.0.iter().filter_map(WeakEntity::upgrade).collect()
    })
}

/// How many windows' terminals run a program.
pub(crate) fn running(cx: &App) -> usize {
    let panels = panels(cx);
    panels.iter().filter(|p| p.read(cx).is_busy()).count()
}

/// Shells on their way out of drives that are about to go.
pub(crate) struct Leaving(Vec<i32>, Vec<PathBuf>);

/// Take waiting shells home from `mounts`, which they would keep busy.
pub(crate) fn leave(mounts: &[PathBuf], cx: &mut App) -> Leaving {
    let mut leaving = Vec::new();
    for panel in panels(cx) {
        panel.update(cx, |panel, _| {
            let Ok(terminal) = &mut panel.terminal else {
                return;
            };
            let inside = terminal
                .folder()
                .is_some_and(|at| mounts.iter().any(|mount| at.starts_with(mount)));
            // Already told to go elsewhere, or sent home now.
            let away = !mounts.iter().any(|mount| panel.folder.starts_with(mount));
            if inside && (terminal.go_to(&xx_desktop::xdg::home()) || away) {
                leaving.push(terminal.process());
            }
        });
    }
    Leaving(leaving, mounts.to_vec())
}

impl Leaving {
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Wait for them, for a second at most. Not on the main thread.
    pub fn wait(self) {
        let end = Instant::now() + Duration::from_secs(1);
        let inside = |process: &i32| {
            xx_term::folder_of(*process)
                .is_some_and(|at| self.1.iter().any(|mount| at.starts_with(mount)))
        };
        while self.0.iter().any(inside) && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_go_to_the_shell_but_for_the_windows_own() {
        let mean = |key: &str| meaning(&Keystroke::parse(key).unwrap());
        let control = |key| Meaning::Key(key, Modifiers::CONTROL);
        let plain = |key| Meaning::Key(key, Modifiers::default());
        assert_eq!(mean("ctrl-c"), control(Key::Char('c')));
        assert_eq!(mean("ctrl-w"), control(Key::Char('w')));
        assert_eq!(mean("ctrl-left"), control(Key::Left));
        assert_eq!(mean("enter"), plain(Key::Enter));
        assert_eq!(mean("f5"), plain(Key::Function(5)));
        assert_eq!(mean("f"), Meaning::Window, "that is text");
        assert_eq!(mean("shift-pageup"), Meaning::Page { up: true });
        assert_eq!(mean("shift-insert"), Meaning::Paste);
        for ours in ["f4", "ctrl-tab", "ctrl-shift-t", "ctrl-shift-f4", "cmd-t"] {
            assert_eq!(mean(ours), Meaning::Window, "{ours}");
        }
        let (copy, paste) = if cfg!(target_os = "macos") {
            ("cmd-c", "cmd-v")
        } else {
            ("ctrl-shift-c", "ctrl-shift-v")
        };
        assert_eq!(mean(copy), Meaning::Copy);
        assert_eq!(mean(paste), Meaning::Paste);
    }
}
