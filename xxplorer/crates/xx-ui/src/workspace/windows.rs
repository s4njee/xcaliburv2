//! Tabs that go from one window to another (V5): Duplicate tab, Move to new window, Merge all
//! windows, and a tab dragged out of its window. The panes themselves move, so a tab keeps its
//! history, selection, scroll, search and what it is loading.

use gpui::{Bounds, Pixels, Point, WindowHandle, point};

use super::*;

/// A tab between two windows: what is left of it without its ties to the window it was in.
pub(crate) struct Moving {
    left: Entity<Shell>,
    right: Option<(Entity<Shell>, f32)>,
    right_active: bool,
    page: Option<PageView>,
    pinned: bool,
    in_step: Option<(PathBuf, PathBuf)>,
}

/// Where a tab dropped outside its window goes.
enum Outside {
    /// Into this window, before the tab at the index.
    Window(WindowHandle<Workspace>, usize),
    Alone,
}

impl Workspace {
    /// A window for `tabs`, which came from another window.
    fn with_moved(
        tabs: Vec<Moving>,
        sidebar_visible: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let tabs = (tabs.into_iter())
            .map(|tab| Self::settle(tab, window, cx))
            .collect();
        Self::with_tabs(tabs, 0, sidebar_visible, window, cx)
    }

    /// Tie a moved tab to this window.
    fn settle(tab: Moving, window: &mut Window, cx: &mut Context<Self>) -> Tab {
        let left = Self::adopt_pane(tab.left, window, cx);
        let split = tab.right.map(|(right, ratio)| {
            let right = Self::adopt_pane(right, window, cx);
            Self::make_split(&left, right, ratio, window, cx)
        });
        Tab {
            id: left.id(),
            left,
            split,
            right_active: tab.right_active,
            page: tab.page.map(|view| Self::watch_page(view, window, cx)),
            pinned: tab.pinned,
            in_step: tab.in_step,
        }
    }

    /// Whether the tab can leave: a dialog, or a server being connected, belongs to the window
    /// it was opened in.
    fn can_leave(&self, ix: usize, cx: &App) -> bool {
        !(self.tabs[ix].panes()).any(|pane| pane.browser.read(cx).tied_to_window())
    }

    /// Take a tab out of this window. A window never has no tab: the last one leaves its folder
    /// behind, for the moment until the caller closes the window.
    fn take_tab(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) -> Moving {
        if self.tabs.len() == 1 {
            let state = TabState::single(self.tabs[ix].active().path(cx));
            let stand_in = Self::make_tab(state, false, Vec::new(), window, cx);
            self.tabs.push(stand_in);
        }
        let was_active = ix == self.selected;
        let tab = self.tabs.remove(ix);
        if ix < self.selected {
            self.selected -= 1;
        } else if was_active {
            self.selected = ix.min(self.tabs.len() - 1);
        }
        for pane in tab.panes() {
            pane.browser.update(cx, |shell, cx| shell.leave_window(cx));
        }
        self.sync(window, cx);
        if was_active {
            self.focus_pane(window, cx);
        }
        cx.notify();
        Moving {
            right: (tab.split.as_ref())
                .map(|s| (s.right.browser.clone(), s.divider.read(cx).ratio())),
            left: tab.left.browser.clone(),
            right_active: tab.right_active,
            page: tab.page.as_ref().map(|page| page.view.clone()),
            pinned: tab.pinned,
            in_step: tab.in_step.clone(),
        }
    }

    /// Put a moved tab before the one at `ix`, or as near as pinned tabs being first allows.
    /// Returns where it is.
    fn insert_moved(
        &mut self,
        tab: Moving,
        ix: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> usize {
        let pinned = self.pinned_count();
        let ix = if tab.pinned {
            ix.min(pinned)
        } else {
            ix.clamp(pinned, self.tabs.len())
        };
        let tab = Self::settle(tab, window, cx);
        self.tabs.insert(ix, tab);
        if ix <= self.selected {
            self.selected += 1;
        }
        self.sync(window, cx);
        cx.notify();
        ix
    }

    /// Duplicate tab: the same folders, view and history, beside it and in front.
    pub(super) fn duplicate_tab(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let tab = &self.tabs[ix];
        let view = tab.page.as_ref().map(|page| &page.view);
        if let Some(PageView::Flash(_)) = view {
            // One view of a write is enough: the copy starts from nothing.
            self.add_flash_tab(crate::imager::Start::default(), window, cx);
            return;
        }
        let histories: Vec<_> = (tab.panes())
            .map(|pane| pane.browser.read(cx).history().clone())
            .collect();
        let in_step = tab.in_step.clone();
        let root = match view {
            Some(PageView::DiskUsage(du)) => Some(du.read(cx).root().to_path_buf()),
            _ => None,
        };
        // Its page is made below: a copy may scan, a restored tab doesn't by itself.
        let state = TabState {
            disk_usage: false,
            ..tab.save(cx)
        };
        let mut copy = Self::make_tab(state, true, Vec::new(), window, cx);
        for (pane, history) in copy.panes().zip(histories) {
            pane.browser
                .update(cx, |shell, _| shell.set_history(history));
        }
        copy.in_step = in_step;
        copy.page = root.map(|root| {
            let view = cx.new(|cx| crate::diskusage::DiskUsageView::new(root, cx));
            Self::watch_page(PageView::DiskUsage(view), window, cx)
        });
        self.tabs.insert(ix + 1, copy);
        if ix < self.selected {
            self.selected += 1;
        }
        self.activate(ix + 1, true, window, cx);
    }

    /// Move to new window. `at` is where on the display its corner goes, if it was dragged.
    pub(super) fn tab_to_new_window(
        &mut self,
        ix: usize,
        at: Option<Point<Pixels>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.tabs.len() < 2 {
            return;
        }
        if !self.can_leave(ix, cx) {
            self.stays(ix, cx);
            return;
        }
        // As big as this one, a little below and beside it.
        let geometry = Self::geometry(window, cx);
        let step = gpui::px(28.);
        let at = at.unwrap_or(window.bounds().origin + point(step, step));
        let geometry = Geometry {
            x: f32::from(at.x).round() as i32,
            y: f32::from(at.y).round() as i32,
            mode: WindowMode::Normal,
            ..geometry
        };
        let sidebar = self.sidebar_visible;
        let tab = self.take_tab(ix, window, cx);
        // Kept until the window is there: if it can't be opened, the tab comes back.
        let kept = std::rc::Rc::new(std::cell::RefCell::new(Some(tab)));
        let given = kept.clone();
        let opened = crate::open_window_with(Some(geometry), None, cx, move |window, cx| {
            let tab = given.borrow_mut().take();
            Self::with_moved(tab.into_iter().collect(), sidebar, window, cx)
        });
        if let Err(error) = opened {
            tracing::warn!("opening a window for a tab: {error:#}");
            if let Some(tab) = kept.borrow_mut().take() {
                let ix = self.insert_moved(tab, ix, window, cx);
                self.activate(ix, true, window, cx);
            }
        }
    }

    fn stays(&self, ix: usize, cx: &mut Context<Self>) {
        self.tabs[ix].active().browser.update(cx, |pane, cx| {
            pane.status_notice("Close this tab's dialog before you move it".into(), cx)
        });
    }

    /// Merge all windows: every other window's tabs come here, after these, and those windows
    /// close. A tab with a dialog open stays, with its window.
    pub(super) fn merge_windows(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let here = window.window_handle().window_id();
        let mut others: Vec<_> = (cx.windows().into_iter())
            .filter(|other| other.window_id() != here)
            .filter_map(|other| other.downcast::<Workspace>())
            .collect();
        others.sort_by_key(|other| other.window_id().as_u64());
        for other in others {
            let taken = other.update(cx, |workspace, window, cx| workspace.give_all(window, cx));
            let Ok((tabs, closed)) = taken else {
                continue; // It closed meanwhile.
            };
            for tab in tabs {
                self.insert_moved(tab, self.tabs.len(), window, cx);
            }
            // Reopen closed tab goes on with that window's, and then with this one's.
            self.closed_tabs.extend(closed);
        }
        let excess = self.closed_tabs.len().saturating_sub(CLOSED_TABS);
        self.closed_tabs.drain(..excess);
        self.focus_pane(window, cx);
    }

    /// Every tab that can leave, and the closed ones if the window goes too.
    fn give_all(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> (Vec<Moving>, Vec<(usize, TabState)>) {
        let leaving: Vec<bool> = (0..self.tabs.len())
            .map(|ix| self.can_leave(ix, cx))
            .collect();
        let all = leaving.iter().all(|leaves| *leaves);
        let mut taken = Vec::new();
        for ix in (0..leaving.len()).rev().filter(|ix| leaving[*ix]) {
            taken.push(self.take_tab(ix, window, cx));
        }
        taken.reverse();
        let closed = if all {
            window.remove_window();
            std::mem::take(&mut self.closed_tabs)
        } else {
            Vec::new()
        };
        (taken, closed)
    }

    /// A dragged tab was let go at `position`, outside this window (in its coordinates).
    pub(super) fn tab_dropped_outside(
        &mut self,
        id: EntityId,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(ix) = self.tabs.iter().position(|tab| tab.id == id) else {
            return;
        };
        let at = window.bounds().origin + position;
        match self.outside(at, window, cx) {
            Outside::Window(target, before) => {
                if !self.can_leave(ix, cx) {
                    self.stays(ix, cx);
                    return;
                }
                let last = self.tabs.len() == 1;
                let mut tab = Some(self.take_tab(ix, window, cx));
                let moved = target.update(cx, |workspace, window, cx| {
                    if let Some(tab) = tab.take() {
                        let ix = workspace.insert_moved(tab, before, window, cx);
                        workspace.activate(ix, true, window, cx);
                        window.activate_window();
                    }
                });
                if moved.is_ok() && last {
                    window.remove_window();
                } else if let Some(tab) = tab.take() {
                    let ix = self.insert_moved(tab, ix, window, cx);
                    self.activate(ix, true, window, cx);
                }
            }
            // The pointer holds the new window near its top left corner, as it held the tab.
            Outside::Alone => {
                let grip = point(gpui::px(90.), gpui::px(20.));
                self.tab_to_new_window(ix, Some(at - grip), window, cx)
            }
        }
    }

    /// What is at `at` on this window's display. Only macOS says where windows are and which is
    /// in front; Wayland tells no one, so there a tab always gets a window of its own.
    fn outside(&self, at: Point<Pixels>, window: &Window, cx: &mut Context<Self>) -> Outside {
        if !cfg!(target_os = "macos") {
            return Outside::Alone;
        }
        let here = window.window_handle().window_id();
        let display = window.display(cx).map(|display| display.id());
        for other in cx.window_stack().unwrap_or_default() {
            if other.window_id() == here {
                continue; // The drop was outside it.
            }
            let there = other.update(cx, |_, window, cx| {
                window.display(cx).map(|display| display.id()) == display
                    && window.bounds().contains(&at)
            });
            if !there.unwrap_or(false) {
                continue;
            }
            // The one in front decides, whatever is behind it.
            let Some(target) = other.downcast::<Workspace>() else {
                return Outside::Alone;
            };
            let before = target.update(cx, |workspace, window, _| {
                workspace.tab_place(at - window.bounds().origin)
            });
            return match before {
                Ok(Some(before)) => Outside::Window(target, before),
                _ => Outside::Alone,
            };
        }
        Outside::Alone
    }

    /// Where among the tabs a tab dropped at `position` goes: anywhere above the files counts,
    /// since a window with one tab may show no tabs. `None` lower down.
    fn tab_place(&self, position: Point<Pixels>) -> Option<usize> {
        let files = self.panel_bounds.get();
        if position.y >= files.top() {
            return None;
        }
        if self.tabs.len() == 1 {
            return Some(1);
        }
        let tabs = (0..self.tabs.len()).filter_map(|ix| self.tabs_scroll.bounds_for_item(ix));
        Some(place_among(tabs, self.tabs_scroll.offset().x, position.x))
    }

    /// Watch for a dragged tab let go outside the window: no element there hears of it.
    pub(super) fn watch_tab_drag(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let this = cx.weak_entity();
        let dragged = self.tab_dragged.clone();
        gpui::canvas(
            |_, _, _| {},
            move |_, _, window, _| {
                window.on_mouse_event(move |event: &gpui::MouseUpEvent, phase, window, cx| {
                    if phase != gpui::DispatchPhase::Capture {
                        return;
                    }
                    let Some(id) = dragged.take() else { return };
                    let inside = Bounds::new(Point::default(), window.viewport_size());
                    // A drag stopped with Escape is over by now.
                    if !cx.has_active_drag() || inside.contains(&event.position) {
                        return;
                    }
                    cx.stop_active_drag(window);
                    let _ = this.update(cx, |this, cx| {
                        this.tab_dropped_outside(id, event.position, window, cx)
                    });
                });
            },
        )
        .absolute()
        .size_0()
    }
}

/// How many of `tabs`, scrolled by `offset`, have their middle left of `x`.
fn place_among(tabs: impl Iterator<Item = Bounds<Pixels>>, offset: Pixels, x: Pixels) -> usize {
    tabs.take_while(|tab| tab.center().x + offset < x).count()
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{TestAppContext, VisualTestContext, px, size};

    fn prepare(cx: &mut TestAppContext) {
        cx.update(|cx| {
            crate::theme::apply(
                crate::theme::ThemeChoice::Dark,
                gpui::WindowAppearance::Dark,
                cx,
            );
            cx.set_global(crate::Views(xx_core::ViewStore::default()));
            crate::settings::install(Default::default(), cx);
        });
    }

    fn folders(names: &[&str]) -> (tempfile::TempDir, Vec<PathBuf>) {
        let dir = tempfile::tempdir().unwrap();
        let paths: Vec<_> = names.iter().map(|name| dir.path().join(name)).collect();
        for path in &paths {
            std::fs::create_dir(path).unwrap();
            for file in ["1", "2", "3"] {
                std::fs::write(path.join(file), file).unwrap();
            }
        }
        (dir, paths)
    }

    fn state(paths: &[PathBuf]) -> WindowState {
        let mut state = WindowState::single(paths[0].clone());
        let more = paths[1..].iter().cloned().map(TabState::single);
        state.tabs.extend(more);
        state
    }

    fn paths(w: &Workspace, cx: &App) -> Vec<PathBuf> {
        w.tabs.iter().map(|tab| tab.active().path(cx)).collect()
    }

    fn workspaces(cx: &mut VisualTestContext) -> Vec<WindowHandle<Workspace>> {
        let mut all: Vec<_> = (cx.windows().into_iter())
            .filter_map(|window| window.downcast::<Workspace>())
            .collect();
        all.sort_by_key(|window| window.window_id().as_u64());
        all
    }

    #[gpui::test]
    fn a_tab_moves_out_with_its_history_and_selection_and_comes_back(cx: &mut TestAppContext) {
        prepare(cx);
        let (_dir, at) = folders(&["a", "b", "c"]);
        let first = state(&at[..2]);
        let (workspace, visual) =
            cx.add_window_view(|window, cx| Workspace::new(first, Vec::new(), window, cx));
        visual.run_until_parked();
        // b goes to c, with one of its files selected.
        let pane = workspace.update(visual, |w, _| w.tabs[1].left.browser.clone());
        pane.update(visual, |pane, cx| pane.navigate(at[2].clone(), cx));
        visual.run_until_parked();
        let two = at[2].join("2");
        pane.update(visual, |pane, _| pane.select_for_test(&two));

        workspace.update_in(visual, |w, window, cx| {
            w.tab_to_new_window(1, None, window, cx);
            assert_eq!(paths(w, cx), [at[0].clone()]);
        });
        visual.run_until_parked();
        let all = workspaces(visual);
        assert_eq!(all.len(), 2);
        all[1]
            .update(visual, |w, _, cx| {
                assert_eq!(paths(w, cx), [at[2].clone()]);
                let moved = w.tabs[0].left.browser.read(cx);
                assert_eq!(moved.selected_paths(), std::slice::from_ref(&two));
                let back: Vec<_> = (moved.history().back_visits())
                    .map(|visit| visit.path.clone())
                    .collect();
                assert_eq!(back, [at[1].clone()]);
                // What the new window hears from the pane now is its own business.
                assert_eq!(w.tabs[0].id, pane.entity_id());
            })
            .unwrap();
        // The only tab of a window has nowhere better to go.
        all[1]
            .update(visual, |w, window, cx| {
                w.tab_to_new_window(0, None, window, cx)
            })
            .unwrap();
        visual.run_until_parked();
        assert_eq!(workspaces(visual).len(), 2);

        // Merged, the other window is gone and the tab in front stays there.
        workspace.update_in(visual, |w, window, cx| {
            w.merge_windows(window, cx);
            assert_eq!(paths(w, cx), [at[0].clone(), at[2].clone()]);
            assert_eq!(w.selected, 0);
        });
        visual.run_until_parked();
        assert_eq!(workspaces(visual).len(), 1);
        // The pane still works in its new window: Back goes to b.
        pane.update_in(visual, |pane, window, cx| pane.back_for_test(window, cx));
        visual.run_until_parked();
        workspace.update(visual, |w, cx| assert_eq!(paths(w, cx)[1], at[1]));
    }

    #[gpui::test]
    fn a_tab_let_go_outside_the_window_gets_its_own(cx: &mut TestAppContext) {
        prepare(cx);
        let (_dir, at) = folders(&["a", "b"]);
        let both = state(&at);
        let (workspace, visual) =
            cx.add_window_view(|window, cx| Workspace::new(both, Vec::new(), window, cx));
        visual.run_until_parked();
        let drag = |to: Point<Pixels>, visual: &mut VisualTestContext| {
            let tab = workspace
                .update(visual, |w, _| w.tabs_scroll.bounds_for_item(1))
                .expect("the tab is drawn");
            let none = gpui::Modifiers::default();
            let left = MouseButton::Left;
            visual.simulate_mouse_down(tab.center(), left, none);
            let near = tab.center() + point(px(8.), px(8.));
            visual.simulate_mouse_move(near, left, none);
            visual.simulate_mouse_move(to, left, none);
            visual.simulate_mouse_up(to, left, none);
            visual.run_until_parked();
        };
        // Let go on the other tab, it only changes places.
        let first = workspace
            .update(visual, |w, _| w.tabs_scroll.bounds_for_item(0))
            .unwrap();
        drag(first.center(), visual);
        assert_eq!(workspaces(visual).len(), 1);
        workspace.update(visual, |w, cx| assert_eq!(paths(w, cx)[0], at[1]));
        // Outside, it leaves.
        drag(point(px(-300.), px(-300.)), visual);
        assert_eq!(workspaces(visual).len(), 2);
        workspace.update(visual, |w, cx| assert_eq!(paths(w, cx), [at[1].clone()]));
    }

    #[gpui::test]
    fn merging_keeps_pinned_tabs_first_and_tabs_with_dialogs_at_home(cx: &mut TestAppContext) {
        prepare(cx);
        let (_dir, at) = folders(&["a", "b", "c", "d"]);
        let (other, visual) = cx
            .add_window_view(|window, cx| Workspace::new(state(&at[..3]), Vec::new(), window, cx));
        visual.run_until_parked();
        other.update_in(visual, |w, window, cx| {
            w.set_pinned(1, true, window, cx);
            // Order is now b (pinned), a, c; c is asking something.
            w.tabs[2]
                .left
                .browser
                .update(cx, |pane, _| pane.tie_for_test());
        });
        let (here, visual) = cx
            .add_window_view(|window, cx| Workspace::new(state(&at[3..]), Vec::new(), window, cx));
        here.update_in(visual, |w, window, cx| {
            w.merge_windows(window, cx);
            assert_eq!(
                paths(w, cx),
                [at[1].clone(), at[3].clone(), at[0].clone()],
                "the pinned tab goes first"
            );
            assert!(w.tabs[0].pinned);
            assert_eq!(w.tabs[w.selected].active().path(cx), at[3]);
        });
        visual.run_until_parked();
        other.update(visual, |w, cx| {
            assert_eq!(paths(w, cx), [at[2].clone()], "its dialog is there")
        });
        assert_eq!(workspaces(visual).len(), 2);
    }

    #[gpui::test]
    fn a_duplicate_has_the_same_view_and_history(cx: &mut TestAppContext) {
        prepare(cx);
        let (_dir, at) = folders(&["a", "b", "c"]);
        let mut both = state(&at[..2]);
        both.tabs[0].right = Some(at[2].clone());
        let (workspace, visual) =
            cx.add_window_view(|window, cx| Workspace::new(both, Vec::new(), window, cx));
        visual.run_until_parked();
        let pane = workspace.update(visual, |w, _| w.tabs[0].left.browser.clone());
        pane.update(visual, |pane, cx| pane.navigate(at[1].clone(), cx));
        visual.run_until_parked();
        workspace.update_in(visual, |w, window, cx| {
            w.duplicate_tab(0, window, cx);
            assert_eq!(w.tabs.len(), 3);
            assert_eq!(w.selected, 1);
            let copy = &w.tabs[1];
            assert_ne!(copy.id, w.tabs[0].id);
            assert_eq!(copy.left.path(cx), at[1]);
            assert_eq!(copy.split.as_ref().unwrap().right.path(cx), at[2]);
            assert!(copy.left.browser.read(cx).history().can_go_back());
        });
    }

    #[test]
    fn a_dropped_tab_goes_where_the_pointer_is() {
        let tab = |x: f32| Bounds::new(point(px(x), px(0.)), size(px(100.), px(28.)));
        let place = |x: f32, offset: f32| {
            place_among([0., 100., 200.].map(tab).into_iter(), px(offset), px(x))
        };
        assert_eq!(place(10., 0.), 0);
        assert_eq!(place(60., 0.), 1);
        assert_eq!(place(999., 0.), 3);
        assert_eq!(place(60., -100.), 2, "scrolled by a tab");
    }
}
