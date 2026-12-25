//! The transfer panel (DL-03.2 to 03.6): a field for links, the folder they go to, and the list.
//! It hangs under the toolbar's button and stays open while the panes behind it move, so its
//! folder can follow them.

use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, App, AppContext, Bounds, ClickEvent, ClipboardItem, Context, Entity, EventEmitter,
    ExternalPaths, FocusHandle, Focusable, FontWeight, InteractiveElement, IntoElement, KeyBinding,
    MouseButton, MouseDownEvent, ParentElement, PathPromptOptions, Pixels, Point, PromptLevel,
    Render, Role, SharedString, StatefulInteractiveElement, Styled, Subscription, Window, actions,
    canvas, div, relative,
};
use mkit::button::{Button, Size, Variant};
use mkit::context_menu::{ContextMenu, ItemSelected, MenuItem, OpenChanged};
use mkit::text_field::{InputChanged, TextField};
use xx_ops::downloads::{Check, Checksum, DownloadId, DownloadRow, DownloadState};

use super::{Batch, Downloads, text};
use crate::scale::px;
use crate::shell::DragFiles;
use crate::theme::{Palette, palette};

actions!(
    xxplorer,
    [AddDownloads, CloseDownloads, DownloadOptionsMenu]
);

const CONTEXT: &str = "DownloadPanel";
pub(super) const WIDTH: f32 = 440.;
/// Cancelling one that has more than this asks first.
const ASK_ABOVE: u64 = 100_000_000;

pub(crate) fn key_bindings() -> Vec<KeyBinding> {
    vec![
        KeyBinding::new("enter", AddDownloads, Some("DownloadLinks")),
        KeyBinding::new("alt-down", DownloadOptionsMenu, Some("DownloadLinks")),
        KeyBinding::new("escape", CloseDownloads, Some(CONTEXT)),
    ]
}

pub(crate) enum PanelEvent {
    Close,
    /// Show this file in the active pane.
    Show(PathBuf),
}

impl EventEmitter<PanelEvent> for DownloadPanel {}

/// The folder links go to, and why it isn't the one in view.
#[derive(Clone, Debug, PartialEq)]
struct Destination {
    folder: PathBuf,
    note: Option<String>,
}

pub(crate) struct DownloadPanel {
    downloads: Entity<Downloads>,
    field: Entity<TextField>,
    /// The active pane's folder.
    active: PathBuf,
    /// The folder the user picked here instead.
    chosen: Option<PathBuf>,
    destination: Destination,
    /// What the field's menu set for the next links.
    streams: Option<usize>,
    paused: bool,
    /// Check against the `.sha256` file next to each.
    beside: bool,
    checksum: Option<Entity<TextField>>,
    name: Option<Entity<TextField>>,
    /// Where the field was last drawn, for its menu.
    field_at: Rc<Cell<Bounds<Pixels>>>,
    /// What went wrong with the last thing asked for.
    message: Option<String>,
    menu: Option<(Entity<ContextMenu>, [Subscription; 2])>,
    _subscriptions: [Subscription; 3],
}

impl DownloadPanel {
    pub(crate) fn new(
        downloads: Entity<Downloads>,
        active: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        // A link just copied is most likely the one to download.
        let copied = cx
            .read_from_clipboard()
            .and_then(|item| item.text())
            .filter(|text| {
                let (links, others) = text::links(text);
                !links.is_empty() && others.is_empty()
            });
        let field = cx.new(|cx| {
            let mut field = TextField::new(cx)
                .with_label("Links to download")
                .with_placeholder("Paste one or more links");
            if let Some(copied) = copied {
                field.set_value(copied.split_whitespace().collect::<Vec<_>>().join(" "), cx);
                field.select_all();
            }
            field
        });
        window.focus(&field.focus_handle(cx), cx);
        downloads.update(cx, |downloads, cx| downloads.panel_opened(cx));
        let subscriptions = [
            cx.observe(&downloads, |_, _, cx| cx.notify()),
            cx.subscribe(&field, |this, _, _: &InputChanged, cx| {
                this.message = None;
                cx.notify();
            }),
            cx.on_release(|this, cx| {
                this.downloads
                    .update(cx, |downloads, _| downloads.panel_closed());
            }),
        ];
        let mut this = Self {
            downloads,
            field,
            destination: Destination {
                folder: active.clone(),
                note: None,
            },
            active,
            chosen: None,
            streams: None,
            paused: false,
            beside: false,
            checksum: None,
            name: None,
            field_at: Rc::default(),
            message: None,
            menu: None,
            _subscriptions: subscriptions,
        };
        this.settle(cx);
        this
    }

    /// The active pane shows `folder` now. Links already typed keep where they were going.
    pub(crate) fn follow(&mut self, folder: PathBuf, cx: &mut Context<Self>) {
        if self.active != folder && self.field.read(cx).text().trim().is_empty() {
            self.active = folder;
            self.chosen = None;
            self.settle(cx);
        }
    }

    fn choose(&mut self, folder: PathBuf, cx: &mut Context<Self>) {
        self.chosen = Some(folder);
        self.settle(cx);
    }

    /// Works out the destination. A folder on a share can take a while to answer, so it is
    /// looked at off the UI thread; until then it is taken to be fine, and the queue checks again.
    fn settle(&mut self, cx: &mut Context<Self>) {
        let wanted = self.chosen.clone().unwrap_or_else(|| self.active.clone());
        self.destination = Destination {
            folder: wanted.clone(),
            note: None,
        };
        cx.notify();
        let look = wanted.clone();
        let fallback = super::downloads_folder(&crate::settings::downloads(cx));
        let task = cx.background_spawn(async move { destination(&look, fallback) });
        cx.spawn(async move |this, cx| {
            let found = task.await;
            let _ = this.update(cx, |this, cx| {
                if this.destination.folder == wanted && this.destination != found {
                    this.destination = found;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn add(&mut self, cx: &mut Context<Self>) {
        let (links, others) = text::links(self.field.read(cx).text());
        self.message = text::skipped(&others);
        if !links.is_empty() {
            let folder = self.destination.folder.clone();
            let added = self.batch(links.len(), cx).and_then(|batch| {
                self.downloads
                    .update(cx, |downloads, cx| downloads.add(links, &folder, batch, cx))
            });
            match added {
                // What wasn't a link stays, to be put right. The options were for these links.
                Ok(()) => {
                    self.field
                        .update(cx, |field, cx| field.set_value(others.join(" "), cx));
                    (self.streams, self.paused, self.beside) = (None, false, false);
                    (self.checksum, self.name) = (None, None);
                }
                Err(problem) => self.message = Some(problem),
            }
        }
        cx.notify();
    }

    /// The options for `count` links, or what is wrong with them.
    fn batch(&self, count: usize, cx: &App) -> Result<Batch, String> {
        let typed = |field: &Option<Entity<TextField>>| {
            let text = field.as_ref()?.read(cx).text().trim().to_owned();
            (!text.is_empty()).then_some(text)
        };
        let (name, digest) = (typed(&self.name), typed(&self.checksum));
        if count > 1 && (name.is_some() || digest.is_some()) {
            return Err(
                "A name or a checksum is for one link. Add the links one at a time.".into(),
            );
        }
        // Asked for and left empty, it must not mean unchecked.
        if self.checksum.is_some() && digest.is_none() {
            return Err("Type the checksum, or turn it off in the field's menu.".into());
        }
        let check = match digest {
            Some(digest) => Some(Check::Digest(checksum(&digest)?)),
            None => self.beside.then_some(Check::Beside),
        };
        Ok(Batch {
            streams: self.streams,
            paused: self.paused,
            name: name.map(Into::into),
            check,
        })
    }

    /// The field's own menu (DL-03.7).
    fn open_options(
        &mut self,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let one = text::links(self.field.read(cx).text()).0.len() <= 1;
        let streams = std::iter::once(None)
            .chain([1, 2, 3, 4, 6, 8, 12, 16].map(Some))
            .map(|count| {
                let (id, label) = match count {
                    Some(count) => (format!("streams:{count}"), count.to_string()),
                    None => ("streams:".into(), "As in Settings".into()),
                };
                MenuItem::new(id, label).checked(self.streams == count)
            })
            .collect();
        let items = vec![
            MenuItem::new("streams", "Streams").submenu(streams),
            MenuItem::new("paused", "Start Paused").checked(self.paused),
            MenuItem::new("name", "Name the File")
                .checked(self.name.is_some())
                .disabled(!one && self.name.is_none()),
            MenuItem::separator(),
            MenuItem::new("checksum", "Check Against a Checksum")
                .checked(self.checksum.is_some())
                .disabled(!one && self.checksum.is_none()),
            MenuItem::new("beside", "Check Against the Site\u{2019}s .sha256 File")
                .checked(self.beside),
        ];
        self.show_menu(items, position, window, cx, |this, command, window, cx| {
            this.set_option(command, window, cx)
        });
    }

    fn set_option(&mut self, option: &str, window: &mut Window, cx: &mut Context<Self>) {
        let mut field = |label: &str, hint: &str, cx: &mut Context<Self>| {
            let field = cx.new(|cx| TextField::new(cx).with_label(label).with_placeholder(hint));
            window.focus(&field.focus_handle(cx), cx);
            Some(field)
        };
        self.message = None;
        match option {
            "paused" => self.paused = !self.paused,
            "name" if self.name.is_some() => self.name = None,
            "name" => self.name = field("File name", "File name", cx),
            "checksum" if self.checksum.is_some() => self.checksum = None,
            "checksum" => {
                self.beside = false;
                self.checksum = field("Checksum", "SHA-256, or sha512:… or blake3:…", cx);
            }
            "beside" => {
                self.beside = !self.beside;
                self.checksum = None;
            }
            _ => {
                if let Some(count) = option.strip_prefix("streams:") {
                    self.streams = count.parse().ok();
                }
            }
        }
        cx.notify();
    }

    /// The options set that have no field of their own to show them.
    fn options_line(&self) -> Option<String> {
        let mut parts = Vec::new();
        match self.streams {
            Some(1) => parts.push("1 stream".to_owned()),
            Some(count) => parts.push(format!("{count} streams")),
            None => {}
        }
        if self.paused {
            parts.push("starts paused".into());
        }
        if self.beside {
            parts.push("checked against its .sha256 file".into());
        }
        (!parts.is_empty()).then(|| parts.join(" · "))
    }

    fn change_folder(&mut self, cx: &mut Context<Self>) {
        let pick = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Download here".into()),
        });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = pick.await
                && let Some(folder) = paths.into_iter().next()
            {
                let _ = this.update(cx, |this, cx| this.choose(folder, cx));
            }
        })
        .detach();
    }

    /// Downloads links dropped on `folder` into it. If it can't take them, they wait in the
    /// field with the reason and the folder they would go to instead.
    pub(crate) fn take(&mut self, links: Vec<String>, folder: PathBuf, cx: &mut Context<Self>) {
        let fallback = super::downloads_folder(&crate::settings::downloads(cx));
        // Off the UI thread, as in `settle`.
        let look = folder.clone();
        let task = cx.background_spawn(async move { destination(&look, fallback) });
        cx.spawn(async move |this, cx| {
            let found = task.await;
            let _ = this.update(cx, |this, cx| {
                let text = links.join(" ");
                if found.note.is_some() {
                    this.field.update(cx, |field, cx| field.set_value(text, cx));
                    this.choose(folder, cx);
                    return;
                }
                let (links, others) = text::links(&text);
                this.message = text::skipped(&others);
                if !links.is_empty() {
                    let added = this.downloads.update(cx, |downloads, cx| {
                        downloads.add(links, &found.folder, Batch::default(), cx)
                    });
                    if let Err(problem) = added {
                        this.message = Some(problem);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn dropped(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        cx.stop_propagation();
        if let Some(links) = xx_sys::link_dnd::from_paths(&paths) {
            self.take(links, self.destination.folder.clone(), cx);
            return;
        }
        if let [folder] = &paths[..] {
            self.choose(folder.clone(), cx);
        }
    }

    fn act(
        &mut self,
        cx: &mut Context<Self>,
        act: impl FnOnce(&xx_ops::downloads::DownloadQueue) -> anyhow::Result<()>,
    ) {
        self.message = self
            .downloads
            .update(cx, |downloads, cx| downloads.with(cx, act))
            .err();
        cx.notify();
    }

    fn row(&self, id: DownloadId, cx: &App) -> Option<DownloadRow> {
        let rows = &self.downloads.read(cx).rows;
        rows.iter().find(|row| row.id == id).cloned()
    }

    /// Takes a download off the list, asking first when that throws much away.
    fn remove(&mut self, id: DownloadId, window: &mut Window, cx: &mut Context<Self>) {
        let Some(row) = self.row(id, cx) else { return };
        if row.state == DownloadState::Done || row.done <= ASK_ABOVE {
            self.act(cx, |queue| queue.remove(id));
            return;
        }
        let answer = window.prompt(
            PromptLevel::Warning,
            &format!("Cancel “{}”?", row.name.to_string_lossy()),
            Some(&format!(
                "The {} downloaded so far will be deleted.",
                xx_core::format_size(row.done)
            )),
            &["Cancel Download", "Keep Downloading"],
            cx,
        );
        cx.spawn(async move |this, cx| {
            if answer.await == Ok(0) {
                let _ = this.update(cx, |this, cx| this.act(cx, |queue| queue.remove(id)));
            }
        })
        .detach();
    }

    fn clear(&mut self, cx: &mut Context<Self>) {
        let done: Vec<_> = (self.downloads.read(cx).rows.iter())
            .filter(|row| row.state == DownloadState::Done)
            .map(|row| row.id)
            .collect();
        self.act(cx, |queue| {
            done.into_iter().try_for_each(|id| queue.remove(id))
        });
    }

    fn command(
        &mut self,
        command: &str,
        id: DownloadId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(row) = self.row(id, cx) else { return };
        match command {
            "pause" => self.act(cx, |queue| queue.pause(id)),
            "resume" => self.act(cx, |queue| queue.resume(id)),
            "remove" => self.remove(id, window, cx),
            "show" => cx.emit(PanelEvent::Show(row.path())),
            "open" => crate::shell::open_file(&row.path(), cx),
            "copy" => cx.write_to_clipboard(ClipboardItem::new_string(row.url)),
            _ => {}
        }
    }

    fn open_menu(
        &mut self,
        id: DownloadId,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(row) = self.row(id, cx) else { return };
        let mut items: Vec<_> = commands(&row.state)
            .iter()
            .map(|&(command, label, _)| MenuItem::new(command, label))
            .collect();
        items.insert(items.len() - 1, MenuItem::new("copy", "Copy Link"));
        self.show_menu(
            items,
            position,
            window,
            cx,
            move |this, command, window, cx| this.command(command, id, window, cx),
        );
    }

    fn show_menu(
        &mut self,
        items: Vec<MenuItem>,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
        run: impl Fn(&mut Self, &str, &mut Window, &mut Context<Self>) + 'static,
    ) {
        let focus = self.field.focus_handle(cx);
        let menu = cx.new(|_| {
            ContextMenu::controlled(items, true)
                .min_width(180.)
                .anchor_at(position)
                .return_focus_to(&focus)
        });
        let picked = cx.subscribe_in(
            &menu,
            window,
            move |this, _, event: &ItemSelected, window, cx| {
                this.close_menu(window, cx);
                run(this, &event.0, window, cx);
            },
        );
        let closed = cx.subscribe_in(&menu, window, |this, _, event: &OpenChanged, window, cx| {
            if !event.0 {
                this.close_menu(window, cx);
            }
        });
        // As the pane's menus do: mkit's focus handle is live after the first frame.
        let for_focus = menu.clone();
        window.on_next_frame(move |window, _| {
            window.on_next_frame(move |window, cx| {
                let handle = for_focus.read(cx).focus_handle(cx);
                window.focus(&handle, cx);
            });
        });
        self.menu = Some((menu, [picked, closed]));
        cx.notify();
    }

    fn close_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.menu.take().is_some() {
            window.focus(&self.field.focus_handle(cx), cx);
            cx.notify();
        }
    }

    fn render_add(&self, p: Palette, cx: &Context<Self>) -> impl IntoElement + use<> {
        let count = text::links(self.field.read(cx).text()).0.len();
        let field_at = self.field_at.clone();
        let folder = &self.destination.folder;
        let name = folder.file_name().map_or_else(
            || folder.to_string_lossy().into_owned(),
            |name| name.to_string_lossy().into_owned(),
        );
        let to = if count > 1 {
            format!("{count} links to")
        } else {
            "To".to_owned()
        };
        div()
            .px(px(16.))
            .pt(px(12.))
            .pb(px(14.))
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        div()
                            .key_context("DownloadLinks")
                            .relative()
                            .flex_1()
                            .min_w_0()
                            .on_action(cx.listener(|this, _: &DownloadOptionsMenu, window, cx| {
                                let at = this.field_at.get().bottom_left();
                                this.open_options(at, window, cx)
                            }))
                            .on_mouse_down(
                                MouseButton::Right,
                                cx.listener(|this, event: &MouseDownEvent, window, cx| {
                                    cx.stop_propagation();
                                    this.open_options(event.position, window, cx)
                                }),
                            )
                            .child(
                                canvas(move |bounds, _, _| field_at.set(bounds), |_, _, _, _| {})
                                    .absolute()
                                    .size_full(),
                            )
                            .child(self.field.clone()),
                    )
                    .child(
                        Button::new("Download")
                            .id(1)
                            .disabled(count == 0)
                            .on_click(cx.listener(|this, _, _, cx| this.add(cx))),
                    ),
            )
            .child(
                div()
                    .id("download-destination")
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .px(px(2.))
                    .rounded(p.corner(4.))
                    .text_size(px(12.))
                    .text_color(p.text_muted)
                    .drag_over::<ExternalPaths>(move |style, _, _, _| style.bg(p.muted))
                    .drag_over::<DragFiles>(move |style, _, _, _| style.bg(p.muted))
                    .on_drop(cx.listener(|this, paths: &ExternalPaths, _, cx| {
                        this.dropped(paths.0.to_vec(), cx)
                    }))
                    .on_drop(
                        cx.listener(|this, drag: &DragFiles, _, cx| this.dropped(drag.paths(), cx)),
                    )
                    .child(crate::widgets::icon("folder-line", 13., p.text_muted))
                    .child(div().flex_none().child(to))
                    .child(crate::widgets::tip(
                        folder.display().to_string(),
                        div()
                            .id("download-folder")
                            .min_w_0()
                            .truncate()
                            .text_color(p.text)
                            .child(name),
                    ))
                    .child("·")
                    .child(
                        Button::new("Change")
                            .id(2)
                            .size(Size::Small)
                            .variant(Variant::Link)
                            .on_click(cx.listener(|this, _, _, cx| this.change_folder(cx))),
                    ),
            )
            .children(
                [&self.name, &self.checksum]
                    .into_iter()
                    .flatten()
                    .map(|field| div().key_context("DownloadLinks").child(field.clone())),
            )
            .children(self.options_line().map(|line| {
                div()
                    .text_size(px(12.))
                    .text_color(p.text_muted)
                    .child(line)
            }))
            .children(self.destination.note.clone().map(|note| {
                div()
                    .text_size(px(12.))
                    .text_color(p.text_muted)
                    .child(note)
            }))
            .children(self.message.clone().map(|message| {
                div()
                    .id("download-message")
                    .role(Role::Alert)
                    .aria_label(message.clone())
                    .text_size(px(12.))
                    .text_color(p.danger)
                    .child(message)
            }))
    }

    fn render_row(&self, row: &DownloadRow, p: Palette, cx: &Context<Self>) -> AnyElement {
        let id = row.id;
        let number = id.number();
        let speed = (self.downloads.read(cx).speeds.get(&id)).and_then(super::Speed::get);
        let line = text::line(row, speed);
        let name = row.name.to_string_lossy().into_owned();
        let group: SharedString = format!("download-{number}").into();
        let failed = matches!(row.state, DownloadState::Failed(_));
        let quiet = matches!(row.state, DownloadState::Paused);
        let percent = row
            .total
            .filter(|&total| total > 0)
            .map(|total| format!(", {} percent", row.done.min(total) * 100 / total))
            .unwrap_or_default();
        let host = url::Url::parse(&row.url)
            .ok()
            .and_then(|url| url.host_str().map(str::to_owned))
            .unwrap_or_default();
        div()
            .id(("download", number))
            .debug_selector(move || format!("download-{number}"))
            .group(group.clone())
            .role(Role::ListItem)
            .aria_label(format!("{name}, {line}{percent}"))
            .flex()
            .flex_none()
            .flex_col()
            .gap(px(if row.state == DownloadState::Done {
                3.
            } else {
                7.
            }))
            .p(px(10.))
            .rounded(p.corner(8.))
            .hover(|style| style.bg(p.row_hover))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    this.open_menu(id, event.position, window, cx);
                }),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .child(
                        div().flex_1().min_w_0().child(crate::widgets::tip(
                            format!("{name}\nfrom {host}"),
                            div()
                                .id(("download-name", number))
                                .truncate()
                                .text_size(px(13.))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(if quiet { p.text_muted } else { p.text })
                                .child(name),
                        )),
                    )
                    .children(commands(&row.state).iter().map(|&(command, label, stays)| {
                        self.action(id, command, label, stays, group.clone(), p, cx)
                    })),
            )
            .children(bar(row, p))
            .child(
                div()
                    .text_size(px(12.))
                    .text_color(if failed { p.danger } else { p.text_muted })
                    .child(line),
            )
            .into_any_element()
    }

    /// A small button on a row's first line: shown on hover and keyboard focus, or always.
    #[allow(clippy::too_many_arguments)]
    fn action(
        &self,
        id: DownloadId,
        command: &'static str,
        label: &'static str,
        stays: bool,
        group: SharedString,
        p: Palette,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let glyph = match command {
            "pause" => "pause",
            "resume" if label == "Resume" => "play",
            "resume" => "retry",
            "show" => "folder-line",
            "open" => "link",
            _ => "close",
        };
        crate::widgets::tip(
            label,
            div()
                .id((command, id.number()))
                .debug_selector(move || format!("download-{command}-{}", id.number()))
                .flex()
                .flex_none()
                .size(px(20.))
                .items_center()
                .justify_center()
                .rounded(p.corner(4.))
                .cursor_pointer()
                .role(Role::Button)
                .aria_label(label)
                .focusable()
                .tab_index(0)
                .when(!stays, |button| {
                    button
                        .opacity(0.)
                        .group_hover(group, |style| style.opacity(1.))
                })
                .focus_visible(move |style| style.opacity(1.).border_1().border_color(p.focus))
                .hover(|style| style.bg(p.hover))
                .on_mouse_down(MouseButton::Left, crate::widgets::stop)
                .child(crate::widgets::icon(glyph, 14., p.text_muted))
                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                    this.command(command, id, window, cx);
                })),
        )
    }
}

/// What can be done with a download as it stands: the command, its label, and whether its
/// button stays when the pointer is elsewhere. The last one takes it off the list.
fn commands(state: &DownloadState) -> &'static [(&'static str, &'static str, bool)] {
    match state {
        DownloadState::Waiting
        | DownloadState::Connecting
        | DownloadState::Downloading
        | DownloadState::Copying => &[("pause", "Pause", false), ("remove", "Cancel", false)],
        DownloadState::Paused => &[("resume", "Resume", true), ("remove", "Cancel", false)],
        DownloadState::NoSpace { .. } => {
            &[("resume", "Try Again", false), ("remove", "Cancel", false)]
        }
        DownloadState::Failed(_) => &[
            ("resume", "Retry", true),
            ("remove", "Remove from List", false),
        ],
        DownloadState::Done => &[
            ("open", "Open", false),
            ("show", "Show in Folder", false),
            ("remove", "Remove from List", false),
        ],
    }
}

/// The thin bar: a segment for each piece of the file, as wide as its share of it. One segment
/// while the pieces aren't known, and none where there is nothing to show.
fn bar(row: &DownloadRow, p: Palette) -> Option<impl IntoElement + use<>> {
    let segment = |share: f32, done: f32, color| {
        div()
            .flex_basis(px(0.))
            .flex_grow(share)
            .min_w(px(2.))
            .h_full()
            .rounded(px(2.))
            .overflow_hidden()
            .bg(p.border)
            .child(div().h_full().w(relative(done.clamp(0., 1.))).bg(color))
    };
    let part = |done: u64, of: u64| {
        if of == 0 {
            0.
        } else {
            (done as f64 / of as f64) as f32
        }
    };
    let segments = match row.state {
        DownloadState::Downloading => {
            let total = row.total?;
            let mut pieces = row.streams.clone();
            pieces.sort_by_key(|piece| piece.first);
            pieces
                .iter()
                .map(|piece| {
                    let len = piece.len.unwrap_or(total);
                    let color = if piece.state == xx_ops::downloads::StreamState::Retrying {
                        p.warning
                    } else {
                        p.text
                    };
                    segment(part(len, total).max(0.001), part(piece.done, len), color)
                })
                .collect::<Vec<_>>()
        }
        DownloadState::Paused if row.done > 0 => {
            vec![segment(1., part(row.done, row.total?), p.text_muted)]
        }
        DownloadState::Waiting | DownloadState::Connecting | DownloadState::Copying
            if row.done > 0 =>
        {
            vec![segment(1., part(row.done, row.total?), p.text)]
        }
        _ => return None,
    };
    Some(
        div()
            .flex()
            .w_full()
            .h(px(4.))
            .gap(px(if segments.len() > 16 { 1. } else { 2. }))
            .children(segments),
    )
}

/// A typed checksum: `ALGORITHM:HEX`, or bare hexadecimal digits, whose length tells.
fn checksum(typed: &str) -> Result<Checksum, String> {
    let named = if typed.contains([':', '=']) {
        typed.to_owned()
    } else if typed.len() == 128 {
        format!("sha512:{typed}")
    } else {
        format!("sha256:{typed}")
    };
    Checksum::parse(&named).map_err(|_| {
        "That isn't a checksum. Use SHA-256 (64 digits), SHA-512 (128), or blake3: and 64 digits."
            .into()
    })
}

/// Where links go when `folder` was asked for: there, or to Downloads with the reason why.
fn destination(folder: &Path, fallback: PathBuf) -> Destination {
    #[cfg(unix)]
    let writable = {
        use rustix::fs::{Access, access};
        access(folder, Access::WRITE_OK | Access::EXEC_OK).is_ok()
    };
    // Windows says so only when it is tried.
    #[cfg(windows)]
    let writable = true;
    let name = folder.file_name().unwrap_or(folder.as_os_str());
    let name = name.to_string_lossy();
    let why = if !folder.is_dir() {
        "isn't a folder on this computer"
    } else if !writable {
        "can't be written to"
    } else {
        return Destination {
            folder: folder.to_path_buf(),
            note: None,
        };
    };
    let to = fallback.file_name().unwrap_or(fallback.as_os_str());
    Destination {
        note: Some(format!(
            "“{name}” {why}, so files go to {}.",
            to.to_string_lossy()
        )),
        folder: fallback,
    }
}

impl Focusable for DownloadPanel {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.field.focus_handle(cx)
    }
}

impl Render for DownloadPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette(cx);
        let downloads = self.downloads.read(cx);
        let rows = downloads.rows.clone();
        let problem = downloads.problem.clone();
        let top = downloads
            .anchor(window.window_handle().window_id())
            .map_or(px(56.), |button| button.bottom());
        let finished = rows.iter().any(|row| row.state == DownloadState::Done);
        div()
            .id("downloads-panel")
            .debug_selector(|| "downloads-panel".into())
            .role(Role::Dialog)
            .aria_label("Downloads")
            .key_context(CONTEXT)
            .on_action(cx.listener(|this, _: &AddDownloads, _, cx| this.add(cx)))
            .on_action(cx.listener(|_, _: &CloseDownloads, _, cx| cx.emit(PanelEvent::Close)))
            .occlude()
            .on_drop(cx.listener(|this, paths: &ExternalPaths, _, cx| {
                // Files belong on the destination line, which has its own.
                if xx_sys::link_dnd::from_paths(paths.paths()).is_some() {
                    this.dropped(paths.paths().to_vec(), cx);
                }
            }))
            .w(px(WIDTH))
            // Up to 24 px above the window's bottom. The list scrolls; the rest stays.
            .max_h((window.viewport_size().height - top - px(8. + 24.)).max(px(200.)))
            .flex()
            .flex_col()
            .overflow_hidden()
            .rounded(p.corner(12.))
            .bg(p.elevated_surface)
            .border_1()
            .border_color(p.border)
            .shadow_lg()
            .font_family(p.font)
            .text_color(p.text)
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_between()
                    .min_h(px(24.))
                    .mt(px(12.))
                    .px(px(16.))
                    .child(
                        div()
                            .text_size(px(15.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("Downloads"),
                    )
                    .when(finished, |header| {
                        header.child(
                            Button::new("Clear")
                                .id(3)
                                .size(Size::Small)
                                .variant(Variant::Ghost)
                                .aria_label("Clear finished downloads")
                                .on_click(cx.listener(|this, _, _, cx| this.clear(cx))),
                        )
                    }),
            )
            .child(self.render_add(p, cx))
            .children(problem.map(|problem| {
                div()
                    .px(px(16.))
                    .pb(px(14.))
                    .text_size(px(12.))
                    .text_color(p.text_muted)
                    .child(problem)
            }))
            .when(!rows.is_empty(), |panel| {
                panel.child(
                    div()
                        .id("downloads-list")
                        .role(Role::List)
                        .aria_label("Downloads")
                        .flex()
                        .flex_col()
                        .min_h_0()
                        .overflow_y_scroll()
                        .p(px(6.))
                        .border_t_1()
                        .border_color(p.border)
                        .children(rows.iter().map(|row| self.render_row(row, p, cx))),
                )
            })
            .children(self.menu.as_ref().map(|(menu, _)| menu.clone()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use xx_ops::downloads::{DownloadOptions, DownloadQueue};

    /// Typed links are listed on Enter, for the folder in view; what isn't a link stays.
    #[gpui::test]
    fn typed_links_join_the_list(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let queue =
            DownloadQueue::open(&dir.path().join("state.sqlite"), DownloadOptions::default())
                .unwrap();
        let downloads = cx.update(|cx| {
            crate::theme::apply(
                crate::theme::ThemeChoice::Dark,
                gpui::WindowAppearance::Dark,
                cx,
            );
            cx.bind_keys(key_bindings());
            super::super::install(Ok(queue), cx)
        });
        let folder = dir.path().to_path_buf();
        let shown = downloads.clone();
        let (panel, cx) =
            cx.add_window_view(|window, cx| DownloadPanel::new(shown, folder, window, cx));
        cx.run_until_parked();
        // Nobody listens there, so nothing is fetched.
        cx.simulate_input("http://127.0.0.1:9/a.iso nonsense http://127.0.0.1:9/b.iso");
        // The panes move on, but these links still go where they were going.
        panel.update(cx, |panel, cx| panel.follow("/".into(), cx));
        cx.simulate_keystrokes("enter");
        let names = downloads.read_with(cx, |downloads, _| {
            let rows = downloads.rows.iter();
            rows.map(|row| (row.name.clone(), row.folder.clone()))
                .collect::<Vec<_>>()
        });
        let at = |name: &str| (name.into(), dir.path().to_path_buf());
        assert_eq!(names, [at("a.iso"), at("b.iso")]);
        panel.read_with(cx, |panel, cx| {
            assert_eq!(panel.field.read(cx).text(), "nonsense");
            assert!(panel.message.is_some());
        });
    }

    /// DL-03.7: the field's menu is for the links added next, and only those.
    #[gpui::test]
    fn options_are_for_one_batch(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let queue =
            DownloadQueue::open(&dir.path().join("state.sqlite"), DownloadOptions::default())
                .unwrap();
        let downloads = cx.update(|cx| {
            crate::theme::apply(
                crate::theme::ThemeChoice::Dark,
                gpui::WindowAppearance::Dark,
                cx,
            );
            cx.bind_keys(key_bindings());
            super::super::install(Ok(queue), cx)
        });
        let folder = dir.path().to_path_buf();
        let shown = downloads.clone();
        let (panel, cx) =
            cx.add_window_view(|window, cx| DownloadPanel::new(shown, folder, window, cx));
        cx.run_until_parked();
        cx.simulate_input("http://127.0.0.1:9/a.iso http://127.0.0.1:9/b.iso");
        cx.simulate_keystrokes("alt-down");
        assert!(panel.read_with(cx, |panel, _| panel.menu.is_some()));
        let set = |option: &str, cx: &mut gpui::VisualTestContext| {
            cx.update(|window, cx| {
                panel.update(cx, |panel, cx| {
                    panel.close_menu(window, cx);
                    panel.set_option(option, window, cx)
                })
            });
            cx.run_until_parked();
        };
        let rows = |cx: &mut gpui::VisualTestContext| {
            downloads.read_with(cx, |downloads, _| {
                let rows = downloads.rows.iter();
                rows.map(|row| (row.name.clone(), row.state == DownloadState::Paused))
                    .collect::<Vec<_>>()
            })
        };
        // A name can't be for two links, and nothing is added without it.
        set("paused", cx);
        set("streams:8", cx);
        set("name", cx);
        cx.simulate_input("mine.iso");
        cx.simulate_keystrokes("enter");
        assert!(rows(cx).is_empty());
        assert!(panel.read_with(cx, |panel, _| panel.message.is_some()));
        // Nor is a file whose checksum was asked for and not given.
        set("name", cx);
        set("checksum", cx);
        cx.simulate_keystrokes("enter");
        assert!(rows(cx).is_empty());
        set("checksum", cx);
        panel.read_with(cx, |panel, _| {
            assert_eq!(panel.options_line().unwrap(), "8 streams · starts paused");
        });
        panel.update(cx, |panel, cx| panel.add(cx));
        assert_eq!(rows(cx), [("a.iso".into(), true), ("b.iso".into(), true)]);
        assert_eq!(panel.read_with(cx, |panel, _| panel.options_line()), None);
    }

    #[test]
    fn a_checksum_can_be_typed_without_its_kind() {
        let (short, long) = ("a".repeat(64), "b".repeat(128));
        let read = |typed: &str| checksum(typed).map(|sum| sum.to_string());
        assert_eq!(read(&short).unwrap(), format!("sha256:{short}"));
        assert_eq!(read(&long).unwrap(), format!("sha512:{long}"));
        let blake = format!("blake3:{short}");
        assert_eq!(read(&blake).unwrap(), blake);
        assert!(read("abc").is_err() && read(&format!("md5:{short}")).is_err());
    }

    /// Links dropped on a folder go there at once; where that can't be, they wait.
    #[gpui::test]
    fn dropped_links_go_to_the_folder_they_were_dropped_on(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let queue =
            DownloadQueue::open(&dir.path().join("state.sqlite"), DownloadOptions::default())
                .unwrap();
        let downloads = cx.update(|cx| {
            crate::theme::apply(
                crate::theme::ThemeChoice::Dark,
                gpui::WindowAppearance::Dark,
                cx,
            );
            super::super::install(Ok(queue), cx)
        });
        let folder = dir.path().join("in view");
        let target = dir.path().join("target");
        std::fs::create_dir(&folder).unwrap();
        std::fs::create_dir(&target).unwrap();
        let shown = downloads.clone();
        let (panel, cx) =
            cx.add_window_view(|window, cx| DownloadPanel::new(shown, folder, window, cx));
        let drop = |to: &Path, cx: &mut gpui::VisualTestContext| {
            let links = vec!["http://127.0.0.1:9/a.iso".to_owned()];
            panel.update(cx, |panel, cx| panel.take(links, to.to_path_buf(), cx));
            cx.run_until_parked();
        };
        drop(&dir.path().join("gone"), cx);
        assert!(downloads.read_with(cx, |downloads, _| downloads.rows.is_empty()));
        panel.read_with(cx, |panel, cx| {
            assert_eq!(panel.field.read(cx).text(), "http://127.0.0.1:9/a.iso");
            assert!(panel.destination.note.is_some());
        });
        drop(&target, cx);
        downloads.read_with(cx, |downloads, _| {
            let rows: Vec<_> = downloads.rows.iter().map(|r| r.folder.clone()).collect();
            assert_eq!(rows, [target]);
        });
    }
}
