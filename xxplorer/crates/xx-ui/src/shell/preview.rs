//! Preview pane, inspector and Quick Look (plan §6.10).
//!
//! The pane (column view's last column, or F11 in the other views) follows the macOS board's
//! inspector: a text excerpt or thumbnail, name, "Kind · size", details, actions. Quick Look
//! (Space) shows the same item large over the window; arrows move the selection, Esc or Space
//! close it. File contents are read off the UI thread, at most 256 KB, without following FIFOs.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::scale::px;
use gpui::{
    AnyElement, ClickEvent, Context, FocusHandle, FontWeight, InteractiveElement, IntoElement,
    KeyBinding, ParentElement, Role, SharedString, StatefulInteractiveElement, Styled, Window,
    actions, anchored, deferred, div, img, point, prelude::*, uniform_list,
};
use xx_core::fs::format_modified;
use xx_core::{Column, Entry, ViewMode, format_size};

use super::Shell;
use super::look_set::Looking;
use super::rich::{self, Block, Inline, Mark, Rich};
use super::rich_preview::{RichState, Special};
use super::views::GlyphSize;
use crate::theme::Palette;
use crate::widgets::icon;
use pulldown_cmark::Alignment;

actions!(
    xxplorer,
    [
        TogglePreview,
        ToggleQuickLook,
        CloseQuickLook,
        QuickLookZoomIn,
        QuickLookZoomOut,
        QuickLookZoomFit,
        /// From the grid of several items to one, and back.
        QuickLookGrid,
        QuickLookFullScreen,
        QuickLookTurnRight,
        QuickLookTurnLeft,
        /// Space: close, or in full screen play and pause.
        QuickLookPlay,
        /// Play or pause a song or video (the Mac's own view has its buttons for it).
        QuickLookPause,
        Slideshow,
    ]
);

/// Quick Look image zoom range (1 = fit to the window).
const MAX_ZOOM: f32 = 8.;

const QUICK_LOOK_CONTEXT: &str = "QuickLook";
/// Text read for previews (plan §6.10: "first 256 KB").
pub(super) const TEXT_LIMIT: usize = 256 * 1024;
const MAX_LINES: usize = 5_000;
/// Lines of text the inspector card shows.
const PANE_LINES: usize = 18;
/// The long side of the gallery's picture, in points.
const GALLERY_PREVIEW: f32 = 512.;
const GALLERY_LINES: usize = 80;

pub fn key_bindings() -> Vec<KeyBinding> {
    let l = Some(super::LIST_CONTEXT);
    let q = Some(QUICK_LOOK_CONTEXT);
    vec![
        KeyBinding::new("f11", TogglePreview, l),
        KeyBinding::new("escape", CloseQuickLook, q),
        KeyBinding::new("space", QuickLookPlay, q),
        #[cfg(target_os = "linux")]
        KeyBinding::new("k", QuickLookPause, q),
        KeyBinding::new("enter", QuickLookGrid, q),
        KeyBinding::new("f", QuickLookFullScreen, q),
        KeyBinding::new("r", QuickLookTurnRight, q),
        KeyBinding::new("shift-r", QuickLookTurnLeft, q),
        KeyBinding::new("down", super::SelectNext, q),
        KeyBinding::new("up", super::SelectPrevious, q),
        KeyBinding::new("left", super::SelectLeft, q),
        KeyBinding::new("right", super::SelectRight, q),
        KeyBinding::new("=", QuickLookZoomIn, q),
        KeyBinding::new("+", QuickLookZoomIn, q),
        KeyBinding::new("-", QuickLookZoomOut, q),
        KeyBinding::new("0", QuickLookZoomFit, q),
        #[cfg(target_os = "macos")]
        KeyBinding::new("ctrl-c", super::CopyFiles, q),
        #[cfg(target_os = "macos")]
        KeyBinding::new("ctrl-a", super::SelectAll, q),
    ]
}

/// The tallest an image in a document is drawn.
const IMAGE_SIZE: f32 = 480.;

pub(super) struct TextPreview {
    pub lines: Vec<SharedString>,
    /// The file is longer than what was read or shown.
    pub truncated: bool,
}

/// What the loader found for one file version.
pub(super) struct PreviewData {
    key: Version,
    pub created: Option<SystemTime>,
    pub text: Option<Arc<TextPreview>>,
    /// Extra inspector rows: image dimensions, media duration, codecs, tags.
    pub details: Vec<(&'static str, String)>,
    /// Highlighted code or rendered Markdown for the text excerpt.
    pub rich: Option<Arc<Rich>>,
    /// A database, tree, table, hex dump, model, font, archive or explanation.
    pub special: Option<Arc<Special>>,
}

#[derive(Default)]
pub(super) struct PreviewState {
    data: Option<PreviewData>,
    /// The file version being loaded or loaded.
    pub(super) wanted: Option<Version>,
    /// The richer previews' view state (tree folds, table, model angle).
    pub(super) rich: RichState,
    pub inspector: bool,
    pub quick_look: Option<FocusHandle>,
    /// What Quick Look goes through, and how.
    pub(super) looking: Looking,
    #[cfg(target_os = "macos")]
    pub(super) text: super::image_text::ImageText,
    #[cfg(target_os = "linux")]
    pub(super) media: Option<super::media::Media>,
    /// Quick Look image zoom (1 = fit) and pan offset; reset per item.
    zoom: f32,
    pan: gpui::Point<gpui::Pixels>,
    drag_from: Option<gpui::Point<gpui::Pixels>>,
}

/// The file version: its path and date, and whether it was online only.
pub(super) type Version = (PathBuf, i64, bool);

pub(super) fn version(e: &Entry) -> Version {
    let mtime = e
        .modified
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_secs() as i64);
    (e.path.clone(), mtime, e.online_only)
}

/// Decode a text excerpt: valid UTF-8 (lossy at the cut), no NULs.
pub(super) fn text_excerpt(data: &[u8], file_len: u64) -> Option<TextPreview> {
    if data.contains(&0) {
        return None;
    }
    let text = String::from_utf8_lossy(data);
    let mut lines: Vec<SharedString> = text
        .lines()
        .take(MAX_LINES)
        .map(|l| SharedString::from(l.replace('\t', "    ")))
        .collect();
    let all_lines = text.lines().count();
    let truncated = (data.len() as u64) < file_len || all_lines > MAX_LINES;
    if lines.is_empty() {
        lines.push(SharedString::default());
    }
    Some(TextPreview { lines, truncated })
}

impl Shell {
    /// The single item previews describe: the selection, or in column view the folder itself.
    pub(super) fn preview_target(&self) -> Option<Entry> {
        if let Some(item) = self.preview.looking.item() {
            return Some(item.clone());
        }
        if self.settings.mode == ViewMode::Gallery {
            // The strip always shows the whole folder. Look up the one selected path directly.
            if self.listing.selection_len() != 1 {
                return None;
            }
            let path = self.listing.selection().iter().next()?;
            return self
                .listing
                .index_of(path)
                .map(|ix| self.listing.entries()[ix].clone());
        }
        let sel = self.listing.selected_entries();
        match sel.as_slice() {
            [one] => Some((*one).clone()),
            [] if self.settings.mode == ViewMode::Columns => self.columns.here_entry(),
            [] => self
                .listing
                .cursor_index()
                .and_then(|ix| self.listing.entries().get(ix).cloned()),
            _ => None,
        }
    }

    fn preview_visible(&self) -> bool {
        self.settings.mode == ViewMode::Columns
            || (self.settings.mode == ViewMode::Gallery && !self.covered())
            || self.preview.inspector
            || self.preview.quick_look.is_some()
    }

    /// Start loading the previewed file's text and creation time if it changed. Called from
    /// render, so it only runs while a preview is on screen.
    pub(super) fn sync_preview(&mut self, cx: &mut Context<Self>) {
        if !self.preview_visible() {
            return;
        }
        let Some(e) = self.preview_target() else {
            return;
        };
        self.sync_opener(&e, cx);
        let key = version(&e);
        if self.preview.wanted.as_ref() == Some(&key) {
            return;
        }
        self.preview.wanted = Some(key.clone());
        self.reset_zoom();
        self.preview.rich.reset();
        let is_text = !e.is_dir
            && e.is_regular_file()
            && e.mime.as_deref().is_some_and(|m| {
                cx.try_global::<crate::Desktop>()
                    .is_some_and(|d| d.mime.ancestry(m).iter().any(|a| a == "text/plain"))
            });
        let (path, len, is_dir) = (e.path.clone(), e.size, e.is_dir);
        let name = e.display_name.clone();
        let markdown = e.mime.as_deref() == Some("text/markdown");
        let mime = cx.try_global::<crate::Desktop>().map(|d| d.mime.clone());
        let dark = crate::theme::palette(cx).dark;
        let media = is_media(e.mime.as_deref());
        let item = super::rich_preview::Item::new(&e, is_text, &crate::theme::palette(cx));
        let task = cx.background_spawn(async move {
            // Looking at something never downloads it.
            let _local = xx_core::cloud::no_downloads();
            let created = std::fs::metadata(&path).and_then(|m| m.created()).ok();
            if !is_dir && xx_core::cloud::online_only(&path) {
                return (
                    created,
                    None,
                    item_details(&path, is_dir, media),
                    None,
                    None,
                );
            }
            let text = is_text
                .then(|| xx_desktop::magic::read_head(&path, TEXT_LIMIT).ok())
                .flatten()
                .and_then(|data| text_excerpt(&data, len))
                .map(Arc::new);
            let details = item_details(&path, is_dir, media);
            let rich = text.as_ref().and_then(|t| {
                if markdown {
                    let source: Vec<&str> = t.lines.iter().map(|l| l.as_ref()).collect();
                    let image = |dest: &str| {
                        let file = rich::image_path(path.parent()?, dest)?;
                        let mut entry = xx_core::fs::stat_entry(&file)?;
                        mime.as_ref()?.annotate(&mut entry);
                        let shows = entry.is_regular_file()
                            && (entry.mime.as_deref()).is_some_and(|m| m.starts_with("image/"));
                        shows.then(|| Arc::new(entry))
                    };
                    Some(Rich::Markdown(rich::markdown(&source.join("\n"), &image)))
                } else {
                    rich::highlight(&t.lines, &name, dark).map(Rich::Code)
                }
            });
            let (special, extra) = super::rich_preview::load(&item);
            let mut details = details;
            details.extend(extra);
            (
                created,
                text,
                details,
                rich.map(Arc::new),
                special.map(Arc::new),
            )
        });
        cx.spawn(async move |this, cx| {
            let (created, text, details, rich, special) = task.await;
            this.update(cx, |this, cx| {
                if this.preview.wanted.as_ref() == Some(&key) {
                    let old = this.preview.data.replace(PreviewData {
                        key,
                        created,
                        text,
                        details,
                        rich,
                        special,
                    });
                    if let Some(old) = old.and_then(|d| d.special) {
                        this.preview.rich.retire(&old);
                    }
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    /// The special preview loaded for `e`, if it's current.
    pub(super) fn preview_special(&self, e: &Entry) -> Option<Arc<Special>> {
        self.preview_data(e).and_then(|d| d.special.clone())
    }

    /// The current item has a text excerpt.
    pub(super) fn preview_has_text(&self) -> bool {
        self.preview.data.as_ref().is_some_and(|d| d.text.is_some())
    }

    /// Loaded data for `e`, if it's current.
    fn preview_data(&self, e: &Entry) -> Option<&PreviewData> {
        self.preview.data.as_ref().filter(|d| d.key == version(e))
    }

    pub(super) fn inspector_shown(&self) -> bool {
        self.preview.inspector
    }

    pub(super) fn toggle_inspector(&mut self, cx: &mut Context<Self>) {
        self.preview.inspector = !self.preview.inspector;
        cx.notify();
    }

    pub(super) fn toggle_quick_look(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.preview.quick_look.is_some() {
            self.close_quick_look(window, cx);
            return;
        }
        #[cfg(target_os = "macos")]
        if Self::system_quick_look(cx) {
            self.toggle_system_panel(window, cx);
            return;
        }
        self.open_our_quick_look(window, cx);
    }

    pub(super) fn open_our_quick_look(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let several = self.look_at_selection();
        let Some(target) = self.preview_target() else {
            return;
        };
        if !several
            && target.is_regular_file()
            && !target.is_symlink
            && xx_ops::archive::Format::from_path(&target.path).is_some()
        {
            self.browse_archive(target.path, window, cx);
            return;
        }
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        self.preview.quick_look = Some(focus);
        self.reset_zoom();
        cx.notify();
    }

    fn reset_zoom(&mut self) {
        self.preview.zoom = 1.;
        self.preview.pan = gpui::Point::default();
        self.preview.drag_from = None;
    }

    fn set_zoom(&mut self, zoom: f32, cx: &mut Context<Self>) {
        let zoom = zoom.clamp(1., MAX_ZOOM);
        if zoom <= 1. {
            self.preview.pan = gpui::Point::default();
        } else {
            // Keep the same spot centred as the image grows or shrinks.
            let k = zoom / self.preview.zoom.max(1.);
            self.preview.pan = gpui::point(self.preview.pan.x * k, self.preview.pan.y * k);
        }
        self.preview.zoom = zoom;
        cx.notify();
    }

    pub(super) fn close_quick_look(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.preview.quick_look.take().is_some() {
            self.end_look(window);
            window.focus(&self.list_focus, cx);
            cx.notify();
        }
    }

    fn text_card(
        &self,
        text: &TextPreview,
        rich: Option<&Rich>,
        lines: usize,
        p: Palette,
    ) -> AnyElement {
        let spans = match rich {
            Some(Rich::Code(spans)) => Some(spans),
            _ => None,
        };
        div()
            .w_full()
            .p(px(16.))
            .bg(p.background)
            .border_1()
            .border_color(p.border)
            .rounded(p.corner(8.))
            .shadow_sm()
            .overflow_hidden()
            .font_family(crate::theme::mono())
            .text_size(px(12.))
            .line_height(px(18.))
            .children(text.lines.iter().take(lines).enumerate().map(|(i, l)| {
                div()
                    .whitespace_nowrap()
                    .overflow_hidden()
                    .child(styled_line(l, spans.and_then(|s| s.get(i))))
            }))
            .when(text.truncated || text.lines.len() > lines, |d| {
                d.child(div().text_color(p.text_muted).child("…"))
            })
            .into_any_element()
    }

    /// The fitted center of Gallery view. The strip owns navigation and file selection.
    pub(super) fn render_gallery_preview(&self, p: Palette, cx: &mut Context<Self>) -> AnyElement {
        let stage = div()
            .id("gallery-stage")
            .role(Role::Group)
            .aria_label("Gallery preview")
            .flex_1()
            .min_w_0()
            .min_h_0()
            .flex()
            .flex_col();
        let actions = self.gallery_actions(cx);
        let Some(entry) = self.preview_target() else {
            let n = self.listing.selection_len();
            return stage
                .items_center()
                .justify_center()
                .text_color(p.text_muted)
                .child(if n > 1 {
                    format!("{n} items selected")
                } else {
                    "Select a file to preview".into()
                })
                .children(actions)
                .into_any_element();
        };
        #[cfg(target_os = "linux")]
        let xview = self
            .xview_button("gallery-xview", &entry, p, cx)
            .map(|button| div().pt(px(8.)).flex().justify_center().child(button));
        #[cfg(not(target_os = "linux"))]
        let xview = None::<AnyElement>;
        // The neighbours are next, whichever way the arrows go (MAC-Q5).
        if let Some(at) = self.listing.index_of(&entry.path) {
            for near in [at + 1, at.wrapping_sub(1), at + 2] {
                if let Some(near) = self.listing.entries().get(near)
                    && crate::thumbnails::shows_contents(near)
                {
                    crate::thumbnails::prefetch(near, GALLERY_PREVIEW, cx);
                }
            }
        }
        let data = self.preview_data(&entry);
        let special = data.and_then(|d| d.special.clone());
        let visual = if let Some(path) = crate::thumbnails::shows_contents(&entry)
            .then(|| {
                // What the strip already drew is there at once, until the large one is.
                crate::thumbnails::get(&entry, GALLERY_PREVIEW, cx)
                    .or_else(|| crate::thumbnails::get(&entry, self.gallery_grid().icon, cx))
            })
            .flatten()
        {
            img(path)
                .size_full()
                .object_fit(gpui::ObjectFit::Contain)
                .into_any_element()
        } else if let Some(pane) = special.as_deref().and_then(|s| self.rich_pane(s, p, cx)) {
            div()
                .id("gallery-rich")
                .size_full()
                .overflow_y_scroll()
                .child(pane)
                .into_any_element()
        } else if let Some(text) = data.and_then(|d| d.text.as_deref()) {
            div()
                .id("gallery-text")
                .size_full()
                .overflow_y_scroll()
                .child(self.text_card(text, data.and_then(|d| d.rich.as_deref()), GALLERY_LINES, p))
                .into_any_element()
        } else {
            self.big_glyph(&entry, GlyphSize::Preview, p, cx)
        };
        stage
            .child(
                div()
                    .flex_1()
                    .w_full()
                    .min_h_0()
                    .overflow_hidden()
                    .p(px(20.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(visual),
            )
            .child(
                div()
                    .w_full()
                    .min_w_0()
                    .flex_none()
                    .pb(px(16.))
                    .px(px(16.))
                    .text_center()
                    .child(
                        div()
                            .text_ellipsis_middle()
                            .whitespace_nowrap()
                            .font_weight(FontWeight::MEDIUM)
                            .child(super::shown_name(&entry, cx)),
                    )
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(p.text_muted)
                            .child(entry.meta()),
                    )
                    .children(actions)
                    .children(xview),
            )
            .into_any_element()
    }

    /// The inspector: column view's last column and the F11 pane.
    pub(super) fn render_inspector(&self, p: Palette, cx: &mut Context<Self>) -> AnyElement {
        let selected = self.listing.selected_entries();
        // Gallery shows the item large already, with Quick Look under it.
        let beside_picture = self.settings.mode == ViewMode::Gallery;
        let pane = div()
            .id("preview")
            .role(Role::Group)
            .aria_label("Preview")
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .px(px(24.))
            .py(px(32.))
            .gap(px(16.))
            .overflow_y_scroll();
        if selected.len() > 1 {
            let bytes = self.listing.selected_bytes();
            return pane
                .children((!beside_picture).then(|| {
                    div()
                        .min_h(px(120.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(self.big_glyph(selected[0], GlyphSize::Preview, p, cx))
                }))
                .child(title_block(
                    format!("{} items", selected.len()),
                    format_size(bytes),
                    p,
                ))
                .into_any_element();
        }
        let Some(e) = self.preview_target() else {
            return pane
                .justify_center()
                .text_color(p.text_muted)
                .child("No selection")
                .into_any_element();
        };
        let data = self.preview_data(&e);
        let kind = e
            .type_name
            .as_deref()
            .map(str::to_string)
            .unwrap_or_else(|| if e.is_dir { "Folder" } else { "File" }.into());
        let meta = if e.is_dir && e.path == self.location {
            let n = self.listing.total_len();
            format!("{n} item{}", if n == 1 { "" } else { "s" })
        } else {
            e.meta()
        };
        let where_ = e
            .path
            .parent()
            .map(|d| d.display().to_string())
            .unwrap_or_else(|| "/".into());
        // S19: the rows Settings ▸ Previews ▸ Preview pane shows.
        let fields = crate::settings::general(cx).preview_fields;
        let shown = |label: &str| {
            xx_core::config::PreviewField::of_label(label).is_none_or(|f| fields.contains(&f))
        };
        let row = |label: &'static str, value: String, mono: bool| {
            div()
                .flex()
                .gap(px(12.))
                .child(
                    div()
                        .w(px(96.))
                        .flex_none()
                        .text_color(p.text_muted)
                        .child(label),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .text_ellipsis()
                        .whitespace_nowrap()
                        .when(mono, |d| d.font_family(crate::theme::mono()))
                        .child(value),
                )
        };
        let special = data.and_then(|d| d.special.clone());
        let visual = match data.and_then(|d| d.text.clone()) {
            _ if let Some(pane) = special.as_deref().and_then(|s| self.rich_pane(s, p, cx)) => pane,
            Some(text) => {
                self.text_card(&text, data.and_then(|d| d.rich.as_deref()), PANE_LINES, p)
            }
            None => div()
                .min_h(px(120.))
                .flex()
                .items_center()
                .justify_center()
                .child(self.big_glyph(&e, GlyphSize::Preview, p, cx))
                .into_any_element(),
        };
        let (path, is_dir) = (e.path.clone(), e.is_dir);
        let term_dir = if is_dir {
            path.clone()
        } else {
            self.location.clone()
        };
        let mut rows: Vec<(&'static str, String, bool)> = vec![
            ("Kind", kind.clone(), false),
            (
                "Size",
                if is_dir {
                    "—".into()
                } else {
                    format_size(e.size)
                },
                true,
            ),
        ];
        if let Some(created) = data.and_then(|d| d.created) {
            rows.push(("Created", format_modified(Some(created)), false));
        }
        rows.push(("Modified", format_modified(e.modified), false));
        rows.extend(super::cloud::detail(&e).map(|(label, value)| (label, value, false)));
        rows.extend(
            data.map(|d| d.details.clone())
                .unwrap_or_default()
                .into_iter()
                .map(|(label, value)| (label, value, false)),
        );
        rows.push(("Where", where_, true));
        let permissions = e.permissions();
        if !permissions.is_empty() {
            rows.push((Column::Permissions.label(), permissions, true));
        }
        rows.retain(|(label, _, _)| shown(label));
        pane.when(!beside_picture, |pane| pane.child(visual))
            .child(title_block(
                e.display_name.clone(),
                format!("{kind} · {meta}"),
                p,
            ))
            .when(!rows.is_empty(), |pane| {
                pane.child(
                    div()
                        .id("preview-rows")
                        .debug_selector(|| "preview-rows".into())
                        .w_full()
                        .flex()
                        .flex_col()
                        .gap(px(8.))
                        .pt(px(16.))
                        .border_t_1()
                        .border_color(p.border)
                        .text_size(px(12.))
                        .line_height(px(16.))
                        .children(
                            rows.into_iter()
                                .map(|(label, value, mono)| row(label, value, mono)),
                        ),
                )
            })
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .justify_center()
                    .gap(px(8.))
                    .child(
                        action_button("preview-open", p, true)
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                if is_dir {
                                    this.navigate(path.clone(), cx);
                                } else {
                                    super::open_file(&path, cx);
                                }
                            }))
                            .child("Open"),
                    )
                    .children(
                        (!beside_picture)
                            .then(|| self.xview_button("preview-xview", &e, p, cx))
                            .flatten(),
                    )
                    .child(
                        action_button("preview-terminal", p, false)
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                this.open_terminal(term_dir.clone(), cx)
                            }))
                            .child(icon("terminal", 14., p.text))
                            .child("Open in terminal"),
                    )
                    .when_some(
                        crate::convert::Kind::from_entry(&e).map(|kind| (kind, e.clone())),
                        |d, (kind, entry)| {
                            d.child(
                                action_button("preview-convert", p, false)
                                    .on_click(cx.listener(
                                        move |this, _: &ClickEvent, window, cx| {
                                            this.show_convert(vec![entry.clone()], kind, window, cx)
                                        },
                                    ))
                                    .child(format!("{}…", kind.title())),
                            )
                        },
                    )
                    .children((!beside_picture).then(|| {
                        action_button("preview-quick-look", p, false)
                            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                                this.toggle_quick_look(window, cx)
                            }))
                            .child("Quick Look")
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(p.text_muted)
                                    .child("Space"),
                            )
                    })),
            )
            .into_any_element()
    }

    /// The F11 pane beside the list, icon and gallery views.
    pub(super) fn render_inspector_pane(&self, p: Palette, cx: &mut Context<Self>) -> AnyElement {
        div()
            .relative()
            .w(px(f32::from(crate::preview_width::get(cx))))
            .flex_none()
            .h_full()
            .border_l_1()
            .border_color(p.border)
            .bg(p.pane)
            .child(self.render_inspector(p, cx))
            .child(Self::preview_resize_handle(p, cx))
            .into_any_element()
    }

    /// Quick Look: the previewed item large, over the whole window.
    pub(super) fn render_quick_look(
        &self,
        p: Palette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let focus = self.preview.quick_look.clone()?;
        let e = self.preview_target()?;
        let viewport = window.viewport_size();
        let looking = &self.preview.looking;
        let (full, playing) = (looking.full, looking.playing());
        let (w, h) = quick_look_card(full, window);
        // A slideshow is the picture alone.
        let body_h = if playing { h } else { h - 57. };
        #[cfg(target_os = "linux")]
        let body_h = match self.has_media_bar() {
            true => body_h - super::media::BAR,
            false => body_h,
        };
        let grid = self.look_grid(w, p, cx);
        let in_grid = grid.is_some();
        let data = self.preview_data(&e);
        let rich = data.and_then(|d| d.rich.clone());
        let special = data.and_then(|d| d.special.clone());
        let can_toggle = special.as_deref().is_some_and(Special::has_source)
            && data.is_some_and(|d| d.text.is_some());
        // A dialog over Quick Look takes the focus. The system's view would cover it.
        #[cfg(target_os = "macos")]
        let native = !in_grid
            && focus.contains_focused(window, cx)
            && super::native_look::wanted(
                &e,
                data.map(|d| (d.text.is_some(), d.special.as_deref())),
                crate::settings::general(cx).play_media,
            );
        #[cfg(target_os = "macos")]
        let native = native.then(|| super::native_look::body(e.path.clone(), p.dark, window, cx));
        #[cfg(target_os = "linux")]
        let native = self.media_picture();
        #[cfg(windows)]
        let native = None::<AnyElement>;
        let body: AnyElement = if let Some(grid) = grid {
            grid
        } else if let Some(native) = native {
            native
        } else if let Some(body) = special
            .as_deref()
            .and_then(|s| self.rich_quick_look(s, quick_look_body(full, window), p, cx))
        {
            body
        } else if let Some(Rich::Markdown(blocks)) = rich.as_deref() {
            render_markdown(blocks, p, cx)
        } else if let Some(text) = data.and_then(|d| d.text.clone()) {
            let lines = text.lines.clone();
            let n = lines.len();
            let truncated = text.truncated;
            let muted = p.text_muted;
            uniform_list(
                "quick-look-text",
                n + usize::from(truncated),
                move |range, _, _| {
                    range
                        .map(|i| {
                            div()
                                .px(px(20.))
                                .h(px(20.))
                                .whitespace_nowrap()
                                .overflow_hidden()
                                .when(i >= n, |d| d.text_color(muted).child("…"))
                                .when(i < n, |d| {
                                    let spans = match rich.as_deref() {
                                        Some(Rich::Code(spans)) => spans.get(i),
                                        _ => None,
                                    };
                                    d.child(styled_line(&lines[i], spans))
                                })
                        })
                        .collect()
                },
            )
            .font_family(crate::theme::mono())
            .text_size(px(13.))
            .line_height(px(20.))
            .py(px(12.))
            .size_full()
            .into_any_element()
        } else if let Some(thumb) = crate::thumbnails::shows_contents(&e)
            .then(|| crate::thumbnails::get(&e, (w - 48.).max(body_h - 48.), cx))
            .flatten()
        {
            // Zoomed in, a sharper render up to 4096 px replaces the thumbnail once ready.
            let zoom = self.preview.zoom.max(1.);
            let source = if zoom > 1.01 {
                crate::thumbnails::full(&e, cx).unwrap_or(thumb)
            } else {
                thumb
            };
            let (bw, bh) = (w - 48., body_h - 48.);
            let (iw, ih) = (bw * zoom, bh * zoom);
            let (mx, my) = ((iw - bw) / 2., (ih - bh) / 2.);
            // The pan follows the pointer (measured); the box sizes are design units.
            let pan_x = crate::scale::units(self.preview.pan.x);
            let pan_y = crate::scale::units(self.preview.pan.y);
            let (px_, py_) = (pan_x.clamp(-mx, mx), pan_y.clamp(-my, my));
            #[cfg(target_os = "macos")]
            let overlay = self.image_text_overlay(&e, (iw, ih), p, cx);
            #[cfg(not(target_os = "macos"))]
            let overlay: Option<AnyElement> = None;
            div()
                .size_full()
                .p(px(24.))
                .flex()
                .items_center()
                .justify_center()
                .child(
                    div()
                        .id("quick-look-image")
                        .relative()
                        .w(px(bw))
                        .h(px(bh))
                        .overflow_hidden()
                        .when(zoom > 1., |d| d.cursor(gpui::CursorStyle::OpenHand))
                        .on_scroll_wheel(cx.listener(|this, ev: &gpui::ScrollWheelEvent, _, cx| {
                            let dy: f32 = ev.delta.pixel_delta(px(20.)).y.into();
                            let z = this.preview.zoom * 1.1_f32.powf(dy / 20.);
                            this.set_zoom(z, cx);
                            cx.stop_propagation();
                        }))
                        // The Mac's trackpad (MAC-A7); nothing else sends these.
                        .on_pinch(cx.listener(|this, ev: &gpui::PinchEvent, _, cx| {
                            let z = this.preview.zoom * (1. + ev.delta);
                            this.set_zoom(z, cx);
                            cx.stop_propagation();
                        }))
                        .on_mouse_down(
                            gpui::MouseButton::Left,
                            cx.listener(|this, ev: &gpui::MouseDownEvent, _, cx| {
                                if ev.click_count == 2 {
                                    let z = if this.preview.zoom > 1. { 1. } else { 2. };
                                    this.set_zoom(z, cx);
                                } else {
                                    this.preview.drag_from = Some(ev.position);
                                }
                            }),
                        )
                        .on_mouse_move(cx.listener(|this, ev: &gpui::MouseMoveEvent, _, cx| {
                            if let Some(from) = this.preview.drag_from
                                && ev.pressed_button == Some(gpui::MouseButton::Left)
                                && this.preview.zoom > 1.
                            {
                                this.preview.pan += ev.position - from;
                                this.preview.drag_from = Some(ev.position);
                                cx.notify();
                            }
                        }))
                        .on_mouse_up(
                            gpui::MouseButton::Left,
                            cx.listener(|this, _, _, _| this.preview.drag_from = None),
                        )
                        .child(
                            img(source)
                                .absolute()
                                .left(px(-mx + px_))
                                .top(px(-my + py_))
                                .w(px(iw))
                                .h(px(ih)),
                        )
                        .children(overlay.map(|overlay| {
                            div()
                                .absolute()
                                .left(px(-mx + px_))
                                .top(px(-my + py_))
                                .w(px(iw))
                                .h(px(ih))
                                .child(overlay)
                        })),
                )
                .into_any_element()
        } else {
            div()
                .size_full()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(16.))
                .child(self.big_glyph(&e, GlyphSize::Preview, p, cx))
                .child(div().text_color(p.text_muted).child(if e.online_only {
                    format!("{} · {}", e.meta(), xx_core::cloud::ONLINE_ONLY)
                } else if e.is_dir {
                    e.meta()
                } else {
                    format!(
                        "{} · {}",
                        e.type_name.as_deref().unwrap_or("File"),
                        e.meta()
                    )
                }))
                .into_any_element()
        };
        #[cfg(not(target_os = "macos"))]
        let copy_text: Option<AnyElement> = None;
        #[cfg(target_os = "macos")]
        let copy_text = self.image_text_button(&e).map(|label| {
            header_button("quick-look-copy-text", label, label, false, p).on_click(cx.listener(
                |this, _: &ClickEvent, _, cx| {
                    this.copy_image_text(true, cx);
                },
            ))
        });
        let place = self.preview.looking.place();
        let card = div()
            .id("quick-look")
            .key_context(QUICK_LOOK_CONTEXT)
            .track_focus(&focus)
            .role(Role::Dialog)
            .aria_label(format!("Quick Look: {}", e.display_name))
            .on_action(cx.listener(|this, _: &QuickLookZoomIn, _, cx| {
                let z = this.preview.zoom * 1.25;
                this.set_zoom(z, cx)
            }))
            .on_action(cx.listener(|this, _: &QuickLookZoomOut, _, cx| {
                let z = this.preview.zoom / 1.25;
                this.set_zoom(z, cx)
            }))
            .on_action(cx.listener(|this, _: &QuickLookZoomFit, _, cx| this.set_zoom(1., cx)))
            .on_action(
                cx.listener(|this, _: &CloseQuickLook, window, cx| {
                    this.close_quick_look(window, cx)
                }),
            )
            .on_action(
                cx.listener(|this, _: &QuickLookPlay, window, cx| this.look_space(window, cx)),
            )
            .map(|card| {
                #[cfg(target_os = "linux")]
                let card = card.on_action(cx.listener(|this, _: &QuickLookPause, _, cx| {
                    this.toggle_media(cx);
                }));
                card
            })
            .on_action(cx.listener(|this, _: &QuickLookGrid, _, cx| this.toggle_look_grid(cx)))
            .on_action(cx.listener(|this, _: &QuickLookFullScreen, window, cx| {
                let full = !this.preview.looking.full;
                this.set_look_full(full, window);
                cx.notify();
            }))
            .on_action(
                cx.listener(|this, _: &QuickLookTurnRight, _, cx| this.turn_looked_at(true, cx)),
            )
            .on_action(
                cx.listener(|this, _: &QuickLookTurnLeft, _, cx| this.turn_looked_at(false, cx)),
            )
            .on_action(
                cx.listener(|this, _: &Slideshow, window, cx| this.start_slideshow(window, cx)),
            )
            .map(|card| {
                #[cfg(target_os = "macos")]
                let card = card
                    .on_action(
                        cx.listener(|this, _: &super::SelectAll, _, cx| this.select_image_text(cx)),
                    )
                    .on_action(cx.listener(|this, _: &super::CopyFiles, _, cx| {
                        if !this.copy_image_text(false, cx) {
                            this.clipboard_copy(this.selected_paths(), false, cx);
                        }
                    }));
                card
            })
            .on_action(cx.listener(|this, _: &super::SelectNext, _, cx| {
                this.look_move(super::Move::Down, cx)
            }))
            .on_action(cx.listener(|this, _: &super::SelectPrevious, _, cx| {
                this.look_move(super::Move::Up, cx)
            }))
            .on_action(cx.listener(|this, _: &super::SelectLeft, _, cx| {
                this.look_move(super::Move::Left, cx)
            }))
            .on_action(cx.listener(|this, _: &super::SelectRight, _, cx| {
                this.look_move(super::Move::Right, cx)
            }))
            .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .w(px(w))
            .h(px(h))
            .flex()
            .flex_col()
            .bg(if playing { gpui::black() } else { p.pane })
            .text_color(if playing { gpui::white() } else { p.text })
            .when(!full, |card| {
                card.border_1()
                    .border_color(p.subtle_border)
                    .rounded(p.corner(10.))
                    .shadow_lg()
            })
            .overflow_hidden()
            .children((!playing).then(|| {
                div()
                    .h(px(56.))
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .px(px(16.))
                    .border_b_1()
                    .border_color(p.border)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .overflow_hidden()
                                    .text_ellipsis_middle()
                                    .whitespace_nowrap()
                                    .child(match place.clone().filter(|_| in_grid) {
                                        Some(count) => SharedString::from(count),
                                        None => e.display_name.clone().into(),
                                    }),
                            )
                            .children((!in_grid).then(|| {
                                let kind = e.type_name.as_deref();
                                let kind = kind.unwrap_or(if e.is_dir { "Folder" } else { "File" });
                                let place = place.iter().map(|place| format!(" · {place}"));
                                div()
                                    .text_size(px(12.))
                                    .line_height(px(16.))
                                    .text_color(p.text_muted)
                                    .child(format!(
                                        "{kind} · {}{}",
                                        e.meta(),
                                        place.collect::<String>()
                                    ))
                            })),
                    )
                    .children(
                        (self.preview.looking.opener().filter(|_| !in_grid)).map(|app| {
                            let label = format!("Open with {}", app.name);
                            header_button("quick-look-open", label.clone(), label, false, p)
                                .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                                    this.open_looked_at(window, cx)
                                }))
                        }),
                    )
                    .children(
                        (!in_grid)
                            .then(|| self.xview_button("quick-look-xview", &e, p, cx))
                            .flatten(),
                    )
                    // Tree, table or explanation ⇄ the file's text.
                    .when(can_toggle && !in_grid, |d| {
                        let source = self.preview.rich.source;
                        let label = if source {
                            "Show preview"
                        } else {
                            "Show source"
                        };
                        d.child(
                            header_button("quick-look-source", "Source", label, source, p)
                                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                    this.toggle_source(cx)
                                })),
                        )
                    })
                    .children(copy_text.filter(|_| !in_grid))
                    .children((!in_grid && self.can_turn(&e)).then(|| {
                        header_button("quick-look-turn", "Rotate", "Rotate right", false, p)
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.turn_looked_at(true, cx)
                            }))
                    }))
                    // Zoom readout for images: "Fit" or a percentage of the fitted size.
                    .when(
                        !in_grid
                            && !e.is_dir
                            && e.mime.as_deref().is_some_and(|m| m.starts_with("image/")),
                        |d| {
                            let z = self.preview.zoom.max(1.);
                            d.child(
                                div()
                                    .id("quick-look-zoom")
                                    .aria_label("Zoom")
                                    .text_size(px(12.))
                                    .text_color(p.text_muted)
                                    .child(if z <= 1. {
                                        "Fit".to_string()
                                    } else {
                                        format!("{:.0}%", z * 100.)
                                    }),
                            )
                        },
                    )
                    .when(place.is_some(), |d| {
                        d.child(
                            header_button("quick-look-grid-button", "Grid", "Grid", in_grid, p)
                                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                    this.toggle_look_grid(cx)
                                })),
                        )
                    })
                    .child(
                        header_button("quick-look-full", "Full screen", "Full screen", full, p)
                            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                                let full = !this.preview.looking.full;
                                this.set_look_full(full, window);
                                cx.notify();
                            })),
                    )
                    .child(
                        div()
                            .id("quick-look-close")
                            .role(Role::Button)
                            .aria_label("Close Quick Look")
                            .size(px(28.))
                            .rounded(p.corner(6.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .hover(|s| s.bg(p.hover))
                            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                                this.close_quick_look(window, cx)
                            }))
                            .child(icon("close", 16., p.text)),
                    )
            }))
            .child(div().flex_1().min_h_0().child(body))
            .map(|card| {
                #[cfg(target_os = "linux")]
                let card = card.children(self.media_bar(p, cx));
                card
            });
        let backdrop = div()
            .id("quick-look-backdrop")
            .w(viewport.width)
            .h(viewport.height)
            .bg(gpui::black().opacity(0.5))
            .occlude()
            .flex()
            .items_center()
            .justify_center()
            .on_mouse_down(
                gpui::MouseButton::Left,
                cx.listener(|this, _, window, cx| this.close_quick_look(window, cx)),
            )
            .child(card);
        Some(
            deferred(
                crate::image_lru::within(cx)
                    .child(anchored().position(point(px(0.), px(0.))).child(backdrop)),
            )
            .with_priority(mkit::core::overlay::layer::POPOVER - 2)
            .into_any_element(),
        )
    }
}

/// A small button beside the name in Quick Look.
pub(super) fn header_button(
    id: &'static str,
    text: impl Into<SharedString>,
    label: impl Into<SharedString>,
    on: bool,
    p: Palette,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .role(Role::Button)
        .aria_label(label)
        .h(px(28.))
        .px(px(10.))
        .flex_none()
        .rounded(p.corner(6.))
        .flex()
        .items_center()
        .text_size(px(12.))
        .cursor_pointer()
        .border_1()
        .border_color(p.border)
        .when(on, |d| d.bg(p.muted))
        .hover(|s| s.bg(p.hover))
        .child(text.into())
}

/// Quick Look's size: a card over the window, or all of it.
fn quick_look_card(full: bool, window: &Window) -> (f32, f32) {
    let viewport = window.viewport_size();
    let (w, h) = (
        crate::scale::units(viewport.width),
        crate::scale::units(viewport.height),
    );
    match full {
        true => (w, h),
        false => ((w * 0.8).min(960.), (h * 0.82).min(720.)),
    }
}

/// The area Quick Look gives a picture (a 3D model), in design units: the card less its header,
/// padding and footer.
pub(super) fn quick_look_body(full: bool, window: &Window) -> (f32, f32) {
    let (w, h) = quick_look_card(full, window);
    ((w - 48.).max(1.), (h - 57. - 48. - 30.).max(1.))
}

/// One line of code with its highlight runs, if any.
fn styled_line(line: &SharedString, spans: Option<&rich::Spans>) -> gpui::StyledText {
    let text = gpui::StyledText::new(line.clone());
    match spans {
        Some(s) if !s.is_empty() => text.with_highlights(s.iter().cloned()),
        _ => text,
    }
}

fn inline_text(inline: &Inline, p: Palette) -> gpui::StyledText {
    let marks = inline.marks.iter().map(|(r, m)| {
        let style = match m {
            Mark::Bold => gpui::HighlightStyle {
                font_weight: Some(FontWeight::BOLD),
                ..Default::default()
            },
            Mark::Italic => gpui::HighlightStyle {
                font_style: Some(gpui::FontStyle::Italic),
                ..Default::default()
            },
            Mark::Code => gpui::HighlightStyle {
                background_color: Some(p.muted),
                ..Default::default()
            },
            Mark::Link => gpui::HighlightStyle {
                color: Some(p.folder),
                underline: Some(gpui::UnderlineStyle {
                    thickness: px(1.),
                    color: Some(p.folder),
                    wavy: false,
                }),
                ..Default::default()
            },
        };
        (r.clone(), style)
    });
    gpui::StyledText::new(inline.text.clone()).with_highlights(marks)
}

/// The share of a table's width for each column, by its longest text. A short column keeps room
/// for a word, and a long one wraps.
fn column_shares(rows: &[Vec<Inline>]) -> Vec<f32> {
    let columns = rows.first().map_or(0, Vec::len);
    let longest: Vec<f32> = (0..columns)
        .map(|c| {
            let texts = rows.iter().filter_map(|r| r.get(c));
            let longest = texts.map(|t| t.text.chars().count()).max().unwrap_or(0);
            longest.clamp(6, 48) as f32
        })
        .collect();
    let all: f32 = longest.iter().sum();
    longest.iter().map(|n| n / all).collect()
}

fn render_table(align: &[Alignment], rows: &[Vec<Inline>], p: Palette) -> AnyElement {
    let shares = column_shares(rows);
    div()
        .flex_none()
        .border_1()
        .border_color(p.border)
        .rounded(p.corner(6.))
        .overflow_hidden()
        .text_size(px(13.))
        .line_height(px(20.))
        .children(rows.iter().enumerate().map(|(i, row)| {
            div()
                .flex()
                .when(i == 0, |d| d.bg(p.muted).font_weight(FontWeight::SEMIBOLD))
                .when(i > 0, |d| d.border_t_1().border_color(p.border))
                .children(
                    row.iter()
                        .zip(&shares)
                        .enumerate()
                        .map(|(c, (cell, share))| {
                            div()
                                .w(gpui::relative(*share))
                                .min_w_0()
                                .px(px(10.))
                                .py(px(6.))
                                .map(|d| match align.get(c) {
                                    Some(Alignment::Right) => d.text_right(),
                                    Some(Alignment::Center) => d.text_center(),
                                    _ => d,
                                })
                                .child(inline_text(cell, p))
                        }),
                )
        }))
        .into_any_element()
}

/// Quick Look's rendered Markdown: headings, paragraphs, lists, quotes, code, tables, images,
/// rules. Images are drawn by the thumbnail helper, like any other file's.
fn render_markdown(blocks: &[Block], p: Palette, cx: &gpui::App) -> AnyElement {
    div()
        .id("quick-look-markdown")
        .size_full()
        .overflow_y_scroll()
        .px(px(32.))
        .py(px(24.))
        .flex()
        .flex_col()
        .gap(px(10.))
        .children(blocks.iter().enumerate().map(|(i, b)| {
            match b {
                Block::Heading(level, t) => {
                    let size = match level {
                        1 => 24.,
                        2 => 20.,
                        3 => 17.,
                        _ => 15.,
                    };
                    div()
                        .pt(px(if *level <= 2 { 8. } else { 4. }))
                        .text_size(px(size))
                        .line_height(px(size * 1.35))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(inline_text(t, p))
                        .into_any_element()
                }
                Block::Paragraph(t) => div()
                    .line_height(px(22.))
                    .child(inline_text(t, p))
                    .into_any_element(),
                Block::Item {
                    depth,
                    marker,
                    text,
                } => div()
                    .flex()
                    .gap(px(8.))
                    .pl(px(*depth as f32 * 20.))
                    .line_height(px(22.))
                    .child(
                        div()
                            .w(px(18.))
                            .flex_none()
                            .text_color(p.text_muted)
                            .child(marker.clone()),
                    )
                    .child(div().flex_1().min_w_0().child(inline_text(text, p)))
                    .into_any_element(),
                Block::Quote(t) => div()
                    .pl(px(12.))
                    .border_l_2()
                    .border_color(p.border)
                    .text_color(p.text_muted)
                    .line_height(px(22.))
                    .child(inline_text(t, p))
                    .into_any_element(),
                Block::Code(lines) => div()
                    .p(px(12.))
                    .bg(p.background)
                    .border_1()
                    .border_color(p.border)
                    .rounded(p.corner(6.))
                    .font_family(crate::theme::mono())
                    .text_size(px(13.))
                    .line_height(px(20.))
                    .overflow_hidden()
                    .children(
                        lines
                            .iter()
                            .map(|l| div().whitespace_nowrap().child(l.clone())),
                    )
                    .into_any_element(),
                Block::Table { align, rows } => render_table(align, rows, p),
                Block::Image(picture) => {
                    match crate::thumbnails::get(&picture.entry, IMAGE_SIZE, cx) {
                        Some(file) => div()
                            .id(("quick-look-markdown-image", i))
                            .flex_none()
                            .flex()
                            .role(Role::Image)
                            .aria_label(picture.alt.clone())
                            .child(img(file).max_w_full().max_h(px(IMAGE_SIZE)))
                            .into_any_element(),
                        None => div()
                            .text_color(p.text_muted)
                            .child(if picture.alt.is_empty() {
                                picture.entry.display_name.clone().into()
                            } else {
                                picture.alt.clone()
                            })
                            .into_any_element(),
                    }
                }
                Block::Rule => div().h(px(1.)).my(px(6.)).bg(p.border).into_any_element(),
            }
        }))
        .into_any_element()
}

fn title_block(title: impl Into<SharedString>, subtitle: String, p: Palette) -> impl IntoElement {
    div()
        .w_full()
        .flex()
        .flex_col()
        .items_center()
        .child(
            div()
                .max_w_full()
                .text_size(px(16.))
                .line_height(px(24.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_center()
                .child(title.into()),
        )
        .child(
            div()
                .text_size(px(12.))
                .text_color(p.text_muted)
                .child(subtitle),
        )
}

pub(super) fn action_button(
    id: &'static str,
    p: Palette,
    primary: bool,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .role(Role::Button)
        .h(px(32.))
        .px(px(12.))
        .rounded(p.corner(6.))
        .flex()
        .items_center()
        .gap(px(6.))
        .font_weight(FontWeight::MEDIUM)
        .cursor_pointer()
        .when(primary, |d| {
            d.bg(p.accent).text_color(p.accent_text).shadow_sm()
        })
        .when(!primary, |d| d.bg(p.elevated_surface))
}

/// The inspector's extra rows for an item, also shown in its hover tooltip (B15): image
/// dimensions from the thumbnail cache, media duration and codecs from `ffprobe`. Blocking:
/// call it off the UI thread.
pub(super) fn item_details(
    path: &std::path::Path,
    is_dir: bool,
    media: bool,
) -> Vec<(&'static str, String)> {
    let mut details = own_details(path, is_dir, media);
    let comment = xx_core::notes::comment(path);
    if !comment.is_empty() {
        details.push(("Comment", comment));
    }
    match xx_core::notes::rating(path) {
        0 => {}
        rating => details.push(("Rating", xx_core::notes::stars(rating))),
    }
    details
}

fn own_details(path: &std::path::Path, is_dir: bool, media: bool) -> Vec<(&'static str, String)> {
    let mut details = Vec::new();
    if !is_dir && let Some((w, h)) = thumbnail_dimensions(path) {
        details.push(("Dimensions", format!("{w} × {h}")));
    }
    if xx_core::cloud::online_only(path) {
        details.push(("Contents", xx_core::cloud::ONLINE_ONLY.into()));
        return details;
    }
    if !is_dir && let Some(rows) = known_details(path) {
        return rows;
    }
    if media {
        details.extend(media_details(path));
    }
    details
}

/// The same rows without `ffprobe`: what a photo or a document says of itself, and on a Mac
/// what the system knows of a film or a song. `None`: nothing is known this way.
fn known_details(path: &std::path::Path) -> Option<Vec<(&'static str, String)>> {
    use xx_meta::Format;
    let _local = xx_core::cloud::no_downloads();
    let format = xx_meta::format(&path.file_name()?.to_string_lossy(), None)?;
    let (media, codecs) = match format {
        #[cfg(not(target_os = "macos"))]
        Format::Video | Format::Audio => return None,
        #[cfg(target_os = "macos")]
        Format::Video | Format::Audio => {
            let clip = xx_sys::media::clip(path)?;
            (std::sync::Arc::new(clip.media), clip.codecs)
        }
        _ => (
            xx_meta::Cache::global().get(path, format)?,
            Vec::<String>::new(),
        ),
    };
    let text = |text: &Option<Box<str>>| text.as_deref().map(String::from);
    let rows = [
        (
            "Duration",
            media.duration_ms.map(xx_core::media::format_duration),
        ),
        (
            "Dimensions",
            media.dimensions.map(|(w, h)| format!("{w} × {h}")),
        ),
        ("Codecs", (!codecs.is_empty()).then(|| codecs.join(", "))),
        (
            "Taken",
            (media.taken).map(|_| format_modified(media.taken_time())),
        ),
        ("Camera", text(&media.camera)),
        ("Pages", media.pages.map(|pages| pages.to_string())),
        ("Title", text(&media.title)),
        ("Artist", text(&media.artist)),
        ("Album", text(&media.album)),
        ("Track", media.track.map(|n| n.to_string())),
        ("Authors", text(&media.authors)),
    ];
    let rows: Vec<_> = (rows.into_iter())
        .filter_map(|(label, value)| Some((label, value?)))
        .collect();
    (!rows.is_empty()).then_some(rows)
}

/// Whether `mime` is audio or video, which `ffprobe` describes.
pub(super) fn is_media(mime: Option<&str>) -> bool {
    mime.is_some_and(|m| m.starts_with("audio/") || m.starts_with("video/"))
}

/// The original image size recorded in a current cache thumbnail (no decoding here).
fn thumbnail_dimensions(path: &std::path::Path) -> Option<(u32, u32)> {
    let root = xx_thumb::cache::cache_root();
    let src = xx_thumb::Source::of(path).ok()?;
    match xx_thumb::cache::lookup(&root, xx_thumb::Flavor::Normal, &src) {
        xx_thumb::Lookup::Fresh(thumb) => xx_thumb::cache::image_dimensions(&thumb),
        _ => None,
    }
}

/// Duration, resolution, codecs and tags from `ffprobe` (a separate process: media parsing
/// stays out of the UI process), killed after 5 s.
fn media_details(path: &std::path::Path) -> Vec<(&'static str, String)> {
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};
    let _local = xx_core::cloud::no_downloads();
    let mut command = Command::new("ffprobe");
    command
        .args(["-v", "error", "-of", "json", "-show_entries"])
        .arg(
            "format=duration:format_tags=title,artist,album:\
             stream=codec_type,codec_name,width,height,sample_rate,channels",
        )
        .arg(path)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    xx_core::paths::no_window(&mut command);
    let Ok(mut child) = xx_core::cloud::pass_on(&mut command).spawn() else {
        return Vec::new();
    };
    let start = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if start.elapsed() < Duration::from_secs(5) => {
                std::thread::sleep(Duration::from_millis(20))
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return Vec::new();
            }
        }
    }
    let mut out = String::new();
    if let Some(stdout) = child.stdout.take() {
        use std::io::Read;
        let _ = stdout.take(256 * 1024).read_to_string(&mut out);
    }
    parse_ffprobe(&out)
}

pub(super) fn parse_ffprobe(json: &str) -> Vec<(&'static str, String)> {
    let Ok(v) = serde_json::from_str::<serde_json::Value>(json) else {
        return Vec::new();
    };
    let mut rows = Vec::new();
    if let Some(d) = v["format"]["duration"]
        .as_str()
        .and_then(|d| d.parse::<f64>().ok())
    {
        let secs = d.round() as u64;
        let (h, m, s) = (secs / 3600, secs / 60 % 60, secs % 60);
        rows.push((
            "Duration",
            if h > 0 {
                format!("{h}:{m:02}:{s:02}")
            } else {
                format!("{m}:{s:02}")
            },
        ));
    }
    let streams = v["streams"].as_array().cloned().unwrap_or_default();
    if let Some(video) = streams.iter().find(|s| s["codec_type"] == "video")
        && let (Some(w), Some(h)) = (video["width"].as_u64(), video["height"].as_u64())
    {
        rows.push(("Dimensions", format!("{w} × {h}")));
    }
    let codecs: Vec<String> = streams
        .iter()
        .filter_map(|s| s["codec_name"].as_str().map(str::to_string))
        .collect();
    if !codecs.is_empty() {
        rows.push(("Codecs", codecs.join(", ")));
    }
    if let Some(audio) = streams.iter().find(|s| s["codec_type"] == "audio")
        && let Some(rate) = audio["sample_rate"].as_str()
    {
        let ch = audio["channels"].as_u64().unwrap_or(0);
        rows.push(("Audio", format!("{rate} Hz, {ch} ch")));
    }
    for (key, label) in [("title", "Title"), ("artist", "Artist"), ("album", "Album")] {
        if let Some(t) = v["format"]["tags"][key].as_str().filter(|t| !t.is_empty()) {
            rows.push((label, t.to_string()));
        }
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_photo_says_when_and_with_what_it_was_taken() {
        // A TIFF header with two texts: the camera's model and the date.
        let (model, date) = (b"PhotoBox 3000\0", b"2024:05:06 07:08:09\0");
        let mut tiff = b"II*\0\x08\0\0\0\x02\0".to_vec();
        let mut at = 10 + 2 * 12 + 4;
        for (tag, text) in [(0x0110u16, &model[..]), (0x0132, &date[..])] {
            tiff.extend(tag.to_le_bytes());
            tiff.extend(2u16.to_le_bytes()); // ASCII
            tiff.extend((text.len() as u32).to_le_bytes());
            tiff.extend((at as u32).to_le_bytes());
            at += text.len();
        }
        tiff.extend([0; 4]);
        tiff.extend(model);
        tiff.extend(date);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("photo.tif");
        std::fs::write(&path, tiff).unwrap();
        let rows = item_details(&path, false, false);
        let row = |label| rows.iter().find(|r| r.0 == label).map(|r| r.1.as_str());
        assert_eq!(row("Camera"), Some("PhotoBox 3000"), "{rows:?}");
        assert!(row("Taken").is_some_and(|t| t.contains("2024")), "{rows:?}");
        // Text says nothing of the kind.
        let text = dir.path().join("a.txt");
        std::fs::write(&text, "x").unwrap();
        assert!(item_details(&text, false, false).is_empty());
    }

    #[test]
    fn ffprobe_rows() {
        let json = r#"{"streams":[{"codec_name":"h264","codec_type":"video","width":1920,"height":1080},
            {"codec_name":"aac","codec_type":"audio","sample_rate":"48000","channels":2}],
            "format":{"duration":"3725.4","tags":{"title":"Demo"}}}"#;
        let rows = parse_ffprobe(json);
        assert_eq!(
            rows,
            [
                ("Duration", "1:02:05".to_string()),
                ("Dimensions", "1920 × 1080".into()),
                ("Codecs", "h264, aac".into()),
                ("Audio", "48000 Hz, 2 ch".into()),
                ("Title", "Demo".into()),
            ]
        );
        assert!(parse_ffprobe("not json").is_empty());
        assert_eq!(
            parse_ffprobe(r#"{"format":{"duration":"65"}}"#),
            [("Duration", "1:05".to_string())]
        );
    }

    #[test]
    fn text_excerpts() {
        let t = text_excerpt(b"a\tb\nsecond\n", 11).unwrap();
        assert_eq!(t.lines, ["a    b", "second"]);
        assert!(!t.truncated);
        assert!(text_excerpt(b"bin\0ary", 7).is_none());
        let cut = text_excerpt("héllo".as_bytes(), 100).unwrap();
        assert!(cut.truncated, "file longer than what was read");
        let many = "x\n".repeat(MAX_LINES + 5);
        let t = text_excerpt(many.as_bytes(), many.len() as u64).unwrap();
        assert_eq!(t.lines.len(), MAX_LINES);
        assert!(t.truncated);
        assert_eq!(text_excerpt(b"", 0).unwrap().lines.len(), 1);
    }
}
