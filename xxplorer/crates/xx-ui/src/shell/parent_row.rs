//! The ".." row above the items of the list and icon views: it opens the folder this one is in.
//!
//! It isn't an entry of the listing, so nothing that works on items (selecting, counting,
//! sorting, file operations) can meet it. It stays in place while the items scroll.

use super::*;
use crate::widgets::{FILE_ROWS, row_fill};

/// The row's group, for the hover fill.
const GROUP: &str = "parent-row";

impl Shell {
    /// Not in Trash, search results or at the top of the disk. Column view shows the folder
    /// above beside this one, and Gallery is for its pictures.
    pub(super) fn has_parent_row(&self) -> bool {
        matches!(self.settings.mode, ViewMode::List | ViewMode::Icons)
            && !self.is_searching()
            && !self.is_gallery()
            && !self.listing_blocked()
            && self.can_go_up()
    }

    /// The keyboard is on "..": Enter opens it.
    pub(super) fn on_parent_row(&self) -> bool {
        self.parent_row && self.listing.selection_len() == 0 && self.has_parent_row()
    }

    fn focus_parent_row(&mut self, cx: &mut Context<Self>) {
        self.listing.clear_selection();
        self.after_selection(None, cx);
        self.parent_row = true;
    }

    /// Up from the first row goes to "..", and Down (or Right) from there to the first item.
    /// Whether the move was one of these.
    pub(super) fn move_over_parent_row(
        &mut self,
        m: Move,
        cols: usize,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.on_parent_row() {
            match m {
                Move::Up | Move::Left | Move::PageUp => {}
                Move::Down | Move::Right if !self.listing.is_empty() => {
                    self.listing.go_to(0, false);
                    self.after_selection(Some(0), cx);
                }
                _ => return false,
            }
            return true;
        }
        if !matches!(m, Move::Up) || !self.has_parent_row() {
            return false;
        }
        let first = match (self.listing.cursor_index(), self.lines()) {
            (Some(ix), Some(lines)) => self.row_from_cursor(&lines, -1) == ix,
            (Some(ix), None) => ix < cols,
            (None, _) => self.listing.is_empty(),
        };
        if first {
            self.focus_parent_row(cx);
        }
        first
    }

    /// `view` with the row above it.
    pub(super) fn below_parent_row(
        &self,
        view: AnyElement,
        p: Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        match self.render_parent_row(self.settings.mode == ViewMode::List, p, cx) {
            Some(row) => div()
                .flex()
                .flex_col()
                .flex_1()
                .min_h_0()
                .child(row)
                .child(view)
                .into_any_element(),
            None => view,
        }
    }

    /// The row, as tall as the list's when `in_list`.
    pub(super) fn render_parent_row(
        &self,
        in_list: bool,
        p: Palette,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if !self.has_parent_row() {
            return None;
        }
        let parent = self.location.parent()?.to_path_buf();
        // Icon view zooms its tiles, not this.
        let (height, glyph) = if in_list { self.row_size() } else { (28., 16.) };
        let selected = self.on_parent_row();
        let single = crate::settings::single_click(cx);
        let label = format!("Up to {}", folder_label(&parent));
        let row = div()
            .id("parent-row")
            .debug_selector(|| "parent-row".into())
            .role(FILE_ROWS.1)
            .aria_label(label)
            .aria_selected(selected)
            .flex_none()
            .h(px(height))
            .mx(px(views::LIST_PAD_X))
            .when(!in_list, |d| d.mt(px(views::LIST_PAD_Y)))
            .px(px(12.))
            .flex()
            .items_center()
            .gap(px(8.))
            .group(GROUP)
            .when(single, |d| d.cursor_pointer())
            .when(!single, |d| d.cursor_default())
            .when(p.mac, |d| d.rounded(px(p.row_radius)))
            .when(p.panels, |d| {
                d.relative()
                    .rounded(px(p.row_radius))
                    .text_color(if selected { p.text } else { p.name })
                    .children(row_fill(selected, GROUP, p))
            })
            .when(selected && !p.panels, |d| {
                d.bg(p.item_selected)
                    .when_some(p.item_selected_text, |d, text| d.text_color(text))
            })
            .when(!selected && !p.panels, |d| d.hover(|s| s.bg(p.row_hover)))
            .on_click(cx.listener(move |this, e: &ClickEvent, window, cx| {
                window.focus(&this.list_focus, cx);
                // As a folder opens. In single-click mode a habitual double click goes up once;
                // else each further double click goes up again.
                let opens = if single {
                    e.click_count() == 1
                } else {
                    e.click_count().is_multiple_of(2)
                };
                if opens {
                    this.go_up_selecting(cx);
                } else if !single {
                    this.focus_parent_row(cx);
                }
            }))
            .on_mouse_down(MouseButton::Middle, {
                let parent = parent.clone();
                cx.listener(move |this, _, _, cx| {
                    if this.attached {
                        cx.stop_propagation();
                        cx.emit(PaneEvent::MiddleOpen(parent.clone()));
                    }
                })
            })
            .child(icon("folder", glyph, p.text_muted))
            .child("..");
        let row = Self::spring_target(row, parent.clone(), cx);
        Some(Self::folder_drop(row, parent, cx).into_any_element())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{Modifiers, TestAppContext, VisualTestContext};

    fn open<'a>(
        path: &Path,
        cx: &'a mut TestAppContext,
    ) -> (Entity<Shell>, &'a mut VisualTestContext) {
        cx.executor().allow_parking();
        cx.update(|cx| {
            crate::theme::apply(
                crate::theme::ThemeChoice::Dark,
                gpui::WindowAppearance::Dark,
                cx,
            );
            cx.set_global(crate::Views(xx_core::ViewStore::default()));
            crate::settings::install(Default::default(), cx);
        });
        let path = path.to_path_buf();
        let (shell, visual) = cx.add_window_view(|_, cx| Shell::new(path, cx));
        settle(&shell, visual);
        (shell, visual)
    }

    fn settle(shell: &Entity<Shell>, cx: &mut VisualTestContext) {
        for _ in 0..200 {
            cx.run_until_parked();
            if !shell.read_with(cx, |s, _| s.listing.loading) {
                return;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("still loading");
    }

    fn click(count: usize, cx: &mut VisualTestContext) {
        let at = cx.debug_bounds("parent-row").expect("the row").center();
        for click_count in 1..=count {
            cx.simulate_event(MouseDownEvent {
                position: at,
                modifiers: Modifiers::default(),
                button: MouseButton::Left,
                click_count,
                first_mouse: false,
            });
            cx.simulate_event(gpui::MouseUpEvent {
                position: at,
                modifiers: Modifiers::default(),
                button: MouseButton::Left,
                click_count,
            });
        }
    }

    #[gpui::test]
    fn a_double_click_opens_the_folder_above_and_selects_this_one(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let inner = dir.path().join("inner");
        std::fs::create_dir(&inner).unwrap();
        for mode in [ViewMode::List, ViewMode::Icons] {
            // Empty: the row is there too.
            let (shell, cx) = open(&inner, cx);
            shell.update(cx, |s, cx| s.set_view_mode(mode, cx));
            settle(&shell, cx);
            click(1, cx);
            shell.read_with(cx, |s, _| {
                assert!(s.on_parent_row(), "{mode:?}");
                assert_eq!(s.location, inner);
                assert!(s.listing.is_empty(), "it isn't an item");
            });
            click(2, cx);
            settle(&shell, cx);
            shell.read_with(cx, |s, _| {
                assert_eq!(s.location, dir.path(), "{mode:?}");
                assert_eq!(s.selected_paths(), std::slice::from_ref(&inner));
                assert!(!s.on_parent_row());
            });
        }
    }

    #[gpui::test]
    fn the_arrows_reach_it_and_nothing_selects_it(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let inner = dir.path().join("inner");
        std::fs::create_dir(&inner).unwrap();
        std::fs::write(inner.join("a"), "").unwrap();
        std::fs::write(inner.join("b"), "").unwrap();
        let (shell, cx) = open(&inner, cx);
        shell.update_in(cx, |s, window, cx| {
            s.set_view_mode(ViewMode::List, cx);
            s.move_cursor(Move::First, false, cx);
            s.move_cursor(Move::Up, true, cx);
            assert!(
                !s.on_parent_row(),
                "extending a selection stays in the items"
            );
            s.move_cursor(Move::Up, false, cx);
            assert!(s.on_parent_row());
            assert!(s.selected_paths().is_empty());
            s.move_cursor(Move::Up, false, cx);
            assert!(s.on_parent_row());
            s.move_cursor(Move::Down, false, cx);
            assert_eq!(s.selected_paths(), [inner.join("a")]);
            assert!(!s.on_parent_row());

            s.move_cursor(Move::Up, false, cx);
            s.listing.select_all();
            s.after_selection(None, cx);
            assert_eq!(s.selected_paths().len(), 2);
            assert!(!s.on_parent_row());

            s.move_cursor(Move::First, false, cx);
            s.move_cursor(Move::Up, false, cx);
            s.open_selected(&OpenSelected, window, cx);
        });
        settle(&shell, cx);
        shell.read_with(cx, |s, _| assert_eq!(s.location, dir.path()));
    }

    #[gpui::test]
    fn there_is_none_at_the_top_or_in_columns(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (shell, cx) = open(dir.path(), cx);
        shell.update(cx, |s, cx| {
            assert!(s.has_parent_row());
            s.set_view_mode(ViewMode::Columns, cx);
            assert!(!s.has_parent_row());
            s.set_view_mode(ViewMode::List, cx);
            s.location = PathBuf::from("/");
            assert!(!s.has_parent_row());
        });
    }
}
