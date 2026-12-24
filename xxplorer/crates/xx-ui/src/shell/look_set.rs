//! Quick Look on more than one item (V6): several selected ones as a grid, the whole window and
//! screen for one, and a slideshow. Also the app its header offers to open the item with.

use std::cell::Cell;
use std::path::PathBuf;
use std::time::Duration;

use gpui::prelude::*;
use gpui::{
    AnyElement, ClickEvent, Context, Role, ScrollStrategy, SharedString, Task,
    UniformListScrollHandle, Window, div, uniform_list,
};
use xx_core::Entry;

use super::views::{GlyphSize, image_entry};
use super::{Move, Shell};
use crate::openers::Opener;
use crate::scale::px;
use crate::theme::Palette;

/// How long a slideshow stays on one item.
const SLIDE: Duration = Duration::from_secs(4);
/// The grid's cells and the picture in one, in points.
const CELL: (f32, f32) = (168., 172.);
const PICTURE: f32 = 112.;
const PADDING: f32 = 16.;

#[derive(Default)]
pub(super) struct Looking {
    set: Option<Set>,
    /// Quick Look fills the window, which it took full screen unless it was so before.
    pub(super) full: bool,
    took_screen: bool,
    slides: Option<Task<()>>,
    scroll: UniformListScrollHandle,
    columns: Cell<usize>,
    /// The app the item opens in, and for which item that is.
    opener: Option<(PathBuf, Option<Opener>)>,
}

/// The items Quick Look goes through, when that isn't just the selected one.
struct Set {
    items: Vec<Entry>,
    at: usize,
    grid: bool,
}

impl Looking {
    pub(super) fn item(&self) -> Option<&Entry> {
        let set = self.set.as_ref()?;
        set.items.get(set.at)
    }

    pub(super) fn has_set(&self) -> bool {
        self.set.as_ref().is_some_and(|set| set.items.len() > 1)
    }

    #[cfg(any(target_os = "linux", test))]
    pub(super) fn in_grid(&self) -> bool {
        self.set.as_ref().is_some_and(|set| set.grid)
    }

    pub(super) fn playing(&self) -> bool {
        self.slides.is_some()
    }

    /// "3 of 12", or in the grid how many there are.
    pub(super) fn place(&self) -> Option<String> {
        let set = self.set.as_ref().filter(|_| self.has_set())?;
        Some(match set.grid {
            true => format!("{} items", set.items.len()),
            false => format!("{} of {}", set.at + 1, set.items.len()),
        })
    }

    pub(super) fn opener(&self) -> Option<&Opener> {
        self.opener.as_ref()?.1.as_ref()
    }
}

impl Shell {
    /// Several selected items, for a grid.
    pub(super) fn look_at_selection(&mut self) -> bool {
        let items: Vec<Entry> = (self.listing.selected_entries().into_iter())
            .cloned()
            .collect();
        if items.len() < 2 {
            return false;
        }
        let cursor = (self.listing.cursor_index()).and_then(|ix| self.listing.entries().get(ix));
        let at = cursor
            .and_then(|cursor| items.iter().position(|e| e.path == cursor.path))
            .unwrap_or(0);
        self.preview.looking.set = Some(Set {
            items,
            at,
            grid: true,
        });
        true
    }

    /// From the grid to the item in it, and back.
    pub(super) fn toggle_look_grid(&mut self, cx: &mut Context<Self>) {
        let looking = &mut self.preview.looking;
        if looking.has_set()
            && let Some(set) = &mut looking.set
        {
            set.grid = !set.grid;
            looking.slides = None;
            self.show_in_grid();
            cx.notify();
        }
    }

    fn show_in_grid(&self) {
        let looking = &self.preview.looking;
        if let Some(set) = looking.set.as_ref().filter(|set| set.grid) {
            let row = set.at / looking.columns.get().max(1);
            looking.scroll.scroll_to_item(row, ScrollStrategy::Nearest);
        }
    }

    /// An arrow key: through the set, or else the selection.
    pub(super) fn look_move(&mut self, to: Move, cx: &mut Context<Self>) {
        let looking = &mut self.preview.looking;
        let columns = looking.columns.get().max(1) as isize;
        let Some(set) = &mut looking.set else {
            self.move_cursor(to, false, cx);
            return;
        };
        let step = match to {
            Move::Up if set.grid => -columns,
            Move::Down if set.grid => columns,
            Move::Up | Move::Left => -1,
            _ => 1,
        };
        if let Some(at) = set.at.checked_add_signed(step)
            && at < set.items.len()
        {
            set.at = at;
        }
        self.show_in_grid();
        cx.notify();
    }

    /// Fill the window and the screen, or go back to the card.
    pub(super) fn set_look_full(&mut self, full: bool, window: &mut Window) {
        let looking = &mut self.preview.looking;
        if looking.full == full {
            return;
        }
        looking.full = full;
        if full {
            looking.took_screen = !window.is_fullscreen();
            if looking.took_screen {
                window.toggle_fullscreen();
            }
            return;
        }
        looking.slides = None;
        if std::mem::take(&mut looking.took_screen) && window.is_fullscreen() {
            window.toggle_fullscreen();
        }
    }

    /// Space: close Quick Look, or in full screen play and pause.
    pub(super) fn look_space(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.preview.looking.full {
            self.close_quick_look(window, cx);
        } else if self.preview.looking.slides.take().is_some() {
            cx.notify();
        } else {
            #[cfg(target_os = "linux")]
            if self.toggle_media(cx) {
                return;
            }
            self.play_slides(cx);
        }
    }

    /// Slideshow, from the files: what is selected if that is several, or the folder's pictures.
    pub(super) fn start_slideshow(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.preview.quick_look.is_none() {
            let any =
                self.listing.selection_len() > 1 || self.listing.entries().iter().any(is_picture);
            if !any {
                self.status_notice("There are no pictures here to show".into(), cx);
                return;
            }
            self.open_our_quick_look(window, cx);
        }
        self.set_look_full(true, window);
        self.play_slides(cx);
    }

    fn play_slides(&mut self, cx: &mut Context<Self>) {
        if self.preview.looking.set.is_none() {
            // The folder's pictures, from the one shown.
            let shown = self.preview_target().map(|e| e.path);
            let items: Vec<Entry> = (self.listing.entries().iter())
                .filter(|e| is_picture(e))
                .cloned()
                .collect();
            if items.is_empty() {
                return;
            }
            let at = items.iter().position(|e| Some(&e.path) == shown.as_ref());
            self.preview.looking.set = Some(Set {
                items,
                at: at.unwrap_or(0),
                grid: false,
            });
        }
        if let Some(set) = &mut self.preview.looking.set {
            set.grid = false;
        }
        self.preview.looking.slides = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(SLIDE).await;
                let next = this.update(cx, |this, cx| {
                    if let Some(set) = &mut this.preview.looking.set {
                        set.at = (set.at + 1) % set.items.len();
                    }
                    cx.notify();
                });
                if next.is_err() {
                    return;
                }
            }
        }));
        cx.notify();
    }

    /// Quick Look closes: everything of it goes, and the window leaves full screen.
    pub(super) fn end_look(&mut self, window: &mut Window) {
        self.set_look_full(false, window);
        self.preview.looking = Looking::default();
    }

    /// Find out which app the item shown opens in, once for each.
    pub(super) fn sync_opener(&mut self, e: &Entry, cx: &mut Context<Self>) {
        if self.preview.quick_look.is_none()
            || (self.preview.looking.opener.as_ref()).is_some_and(|(path, _)| *path == e.path)
        {
            return;
        }
        let opens = !e.is_dir && !self.is_trash() && self.attached;
        let mime = e.mime.as_deref().unwrap_or_default();
        let app = opens
            .then(|| crate::openers::default(&e.path, mime, cx))
            .flatten();
        self.preview.looking.opener = Some((e.path.clone(), app));
    }

    /// These files changed: the set has its own copy of their dates, which pictures go by.
    pub(super) fn looked_at_changed(&mut self, paths: &[PathBuf]) {
        for e in (self.preview.looking.set.iter_mut()).flat_map(|set| &mut set.items) {
            if paths.contains(&e.path)
                && let Ok(meta) = std::fs::metadata(&e.path)
            {
                e.modified = meta.modified().ok();
                e.size = meta.len();
            }
        }
    }

    pub(super) fn open_looked_at(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some((path, Some(app))) = self.preview.looking.opener.clone() {
            self.close_quick_look(window, cx);
            self.open_with(&app.id, vec![path], cx);
        }
    }

    /// The grid, `width` points wide.
    pub(super) fn look_grid(
        &self,
        width: f32,
        p: Palette,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let looking = &self.preview.looking;
        let set = looking.set.as_ref().filter(|set| set.grid)?;
        let columns = (((width - 2. * PADDING) / CELL.0) as usize).max(1);
        looking.columns.set(columns);
        let rows = set.items.len().div_ceil(columns);
        let side = (width - columns as f32 * CELL.0) / 2.;
        let list = uniform_list(
            "quick-look-grid",
            rows,
            cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
                range
                    .map(|row| {
                        let cells = (row * columns..(row + 1) * columns)
                            .filter_map(|ix| this.look_cell(ix, p, cx))
                            .collect::<Vec<_>>();
                        div().flex().px(px(side)).children(cells)
                    })
                    .collect()
            }),
        )
        .track_scroll(&looking.scroll)
        .size_full()
        .py(px(PADDING));
        Some(list.into_any_element())
    }

    fn look_cell(&self, ix: usize, p: Palette, cx: &mut Context<Self>) -> Option<AnyElement> {
        let set = self.preview.looking.set.as_ref()?;
        let e = set.items.get(ix)?;
        let on = ix == set.at;
        let cell = div()
            .id(("quick-look-cell", ix))
            .debug_selector(move || format!("quick-look-cell-{ix}"))
            .role(Role::Button)
            .aria_label(e.display_name.clone())
            .w(px(CELL.0))
            .h(px(CELL.1))
            .p(px(8.))
            .flex()
            .flex_col()
            .items_center()
            .justify_end()
            .gap(px(8.))
            .rounded(p.corner(8.))
            .cursor_pointer()
            .hover(|s| s.bg(p.hover))
            .border_1()
            .border_color(if on {
                p.focus
            } else {
                gpui::transparent_black()
            })
            .when(on, |d| d.bg(p.muted))
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                if let Some(set) = &mut this.preview.looking.set {
                    set.at = ix;
                }
                this.toggle_look_grid(cx);
            }))
            .child(self.big_glyph(e, GlyphSize::Tile(PICTURE), p, cx))
            .child(
                div()
                    .max_w_full()
                    .text_size(px(12.))
                    .line_height(px(16.))
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis_middle()
                    .child(SharedString::from(e.display_name.clone())),
            );
        Some(cell.into_any_element())
    }
}

/// What a slideshow of a folder shows.
fn is_picture(e: &Entry) -> bool {
    !e.is_dir && !e.online_only && image_entry(e)
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::TestAppContext;

    #[gpui::test]
    fn several_items_are_a_grid_and_a_slideshow(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        for name in ["a.png", "b.png", "c.png", "notes.txt"] {
            std::fs::write(dir.path().join(name), "x").unwrap();
        }
        let path = |name: &str| dir.path().join(name);
        cx.executor().allow_parking();
        cx.update(|cx| {
            crate::settings::install(Default::default(), cx);
            crate::theme::apply(
                crate::theme::ThemeChoice::Dark,
                gpui::WindowAppearance::Dark,
                cx,
            );
            cx.bind_keys(super::super::preview::key_bindings());
        });
        let (shell, cx) = cx.add_window_view(|_, cx| Shell::new(dir.path().to_path_buf(), cx));
        cx.run_until_parked();
        let shown = |cx: &mut gpui::VisualTestContext| {
            cx.run_until_parked();
            shell.read_with(cx, |shell, _| {
                let looking = &shell.preview.looking;
                let name = shell.preview_target().map(|e| e.display_name);
                let grid = looking.in_grid();
                shell.preview.quick_look.as_ref()?;
                Some((name.unwrap(), grid, looking.full, looking.playing()))
            })
        };
        let see = |name: &str, grid, full, playing| Some((name.to_owned(), grid, full, playing));
        cx.update(|window, cx| {
            shell.update(cx, |shell, cx| {
                // As the MIME database would have it.
                shell.listing.update_entries(|e| {
                    let png = e.path.extension().is_some_and(|ext| ext == "png");
                    e.mime = Some(if png { "image/png" } else { "text/plain" }.into());
                    true
                });
                shell.listing.select_all();
                let c = shell.listing.index_of(&path("c.png")).unwrap();
                shell.listing.toggle(c);
                shell.toggle_quick_look(window, cx);
            })
        });
        let first = shown(cx).unwrap();
        assert!(first.1, "a grid: {first:?}");
        shell.update(cx, |shell, _| {
            shell.preview.looking.set.as_mut().unwrap().at = 0
        });
        cx.simulate_keystrokes("right enter");
        assert_eq!(shown(cx), see("b.png", false, false, false));
        cx.simulate_keystrokes("right right");
        assert_eq!(shown(cx), see("notes.txt", false, false, false));
        cx.simulate_keystrokes("enter");
        assert_eq!(shown(cx), see("notes.txt", true, false, false));
        shell.read_with(cx, |shell, _| {
            assert_eq!(shell.listing.selection_len(), 3, "the selection stays");
        });
        cx.simulate_keystrokes("space");
        assert_eq!(shown(cx), None);

        // One picture: F fills the screen, Space plays the folder's pictures and stops, and
        // Escape closes it all.
        cx.update(|window, cx| {
            shell.update(cx, |shell, cx| {
                shell.listing.select_path(&path("c.png"));
                shell.toggle_quick_look(window, cx);
            })
        });
        assert_eq!(shown(cx), see("c.png", false, false, false));
        cx.simulate_keystrokes("f space");
        assert_eq!(shown(cx), see("c.png", false, true, true));
        cx.executor().advance_clock(SLIDE);
        assert_eq!(shown(cx), see("a.png", false, true, true));
        cx.simulate_keystrokes("space");
        cx.executor().advance_clock(SLIDE);
        assert_eq!(shown(cx), see("a.png", false, true, false));
        cx.simulate_keystrokes("escape");
        assert_eq!(shown(cx), None);

        cx.update(|window, cx| shell.update(cx, |shell, cx| shell.start_slideshow(window, cx)));
        assert_eq!(shown(cx), see("c.png", false, true, true));
    }
}
