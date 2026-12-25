//! Folders that open in place in List view (PLAN-TREE): the arrows, the keys, and listing and
//! watching what is open. `xx_core::Listing` keeps the items in order.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;

use gpui::{
    AnyElement, App, AppContext, Context, InteractiveElement, IntoElement, MouseButton,
    ParentElement, Role, StatefulInteractiveElement, Styled, div, px,
};
use xx_core::{Entry, Listing, ViewMode};

use super::{Desktop, Shell, WATCH_WAIT, annotate, browsable_folder};
use crate::theme::Palette;
use crate::widgets::icon;

/// The arrow's place before the icon.
const ARROW: f32 = 16.;
/// How much further in each level is.
const INDENT: f32 = 16.;

#[derive(Default)]
pub(super) struct Tree {
    /// Folders being listed. True: something changed in one since, so it's listed once more.
    listing: HashMap<PathBuf, bool>,
    /// Folders to open again once this place is listed again, outermost first.
    pub again: Vec<PathBuf>,
}

impl Shell {
    /// Whether folders can be opened in place here. Search results, the Trash and a draft
    /// aren't the folders on the disk, and groups are about one folder's items.
    pub(super) fn has_tree(&self, cx: &App) -> bool {
        self.settings.mode == ViewMode::List
            && crate::settings::general(cx).expandable_folders
            && self.settings.group.is_none()
            && !self.is_searching()
            && !self.is_trash()
            && !self.drafting(cx)
    }

    /// Close everything open in place if the view no longer has it.
    pub(super) fn sync_tree(&mut self, cx: &App) {
        let busy = !self.tree.listing.is_empty() || !self.tree.again.is_empty();
        if (busy || self.listing.has_open() || self.watches_tree) && !self.has_tree(cx) {
            self.tree = Tree::default();
            self.listing.close_folders();
            self.watch_tree();
        }
    }

    /// What is open here, to open again when this place is listed anew.
    pub(super) fn tree_to_keep(&mut self) -> Vec<PathBuf> {
        let tree = std::mem::take(&mut self.tree);
        let mut keep = tree.again;
        keep.extend(tree.listing.into_keys());
        keep.extend(self.listing.open_folders());
        keep.sort();
        keep.dedup();
        keep
    }

    /// This place is listed: open what was open. Returns whether there is something to wait for.
    pub(super) fn open_again(&mut self, cx: &mut Context<Self>) -> bool {
        if !self.has_tree(cx) {
            self.tree.again.clear();
        }
        let ready: Vec<PathBuf> = (self.tree.again)
            .extract_if(.., |path| self.listing.index_of(path).is_some())
            .collect();
        if ready.is_empty() && self.tree.listing.is_empty() {
            // The rest are gone.
            self.tree.again.clear();
        }
        for folder in ready {
            self.open_in_place(folder, cx);
        }
        !self.tree.listing.is_empty()
    }

    /// The folder an action on `paths` makes its file in: the open one they are all listed
    /// under, else the one on show.
    pub(super) fn folder_of<'a>(&self, paths: impl IntoIterator<Item = &'a Path>) -> PathBuf {
        let mut folders = paths.into_iter().map(|path| self.listing.open_parent(path));
        let first = folders.next().flatten();
        first
            .filter(|first| folders.all(|folder| folder == Some(first)))
            .unwrap_or(&self.location)
            .to_owned()
    }

    /// Whether changes in `folder` are changes to what is listed.
    pub(super) fn lists_folder(&self, folder: &Path) -> bool {
        folder == self.location || self.listing.is_open(folder) || self.library_lists(folder)
    }

    /// Something changed in `folder` while it was being listed. False if it isn't.
    pub(super) fn changed_while_listing(&mut self, folder: &Path) -> bool {
        match self.tree.listing.get_mut(folder) {
            Some(again) => {
                *again = true;
                true
            }
            None => false,
        }
    }

    fn opens_or_open(&self, folder: &Path) -> bool {
        self.listing.is_open(folder) || self.tree.listing.contains_key(folder)
    }

    /// Watch the folder on show and those open in it.
    fn watch_tree(&mut self) {
        let mut folders = self.listing.open_folders();
        folders.extend(self.tree.listing.keys().cloned());
        self.watches_tree = !folders.is_empty();
        folders.push(self.location.clone());
        if let Some(watcher) = &mut self.watcher
            && self.visible
        {
            watcher.set_dirs(folders.iter().map(PathBuf::as_path));
        }
    }

    fn toggle_in_place(&mut self, folder: PathBuf, cx: &mut Context<Self>) {
        if self.opens_or_open(&folder) {
            self.close_in_place(&folder, cx);
        } else {
            self.open_in_place(folder, cx);
        }
    }

    fn close_in_place(&mut self, folder: &Path, cx: &mut Context<Self>) {
        self.tree
            .listing
            .retain(|path, _| !path.starts_with(folder));
        self.tree.again.retain(|path| !path.starts_with(folder));
        self.listing.close_folder(folder);
        self.watch_tree();
        let cursor = self.listing.cursor_index();
        self.after_selection(cursor, cx);
    }

    /// List `folder` under itself; again if it is open already.
    pub(super) fn open_in_place(&mut self, folder: PathBuf, cx: &mut Context<Self>) {
        if let Some(again) = self.tree.listing.get_mut(&folder) {
            *again = true;
            return;
        }
        self.tree.listing.insert(folder.clone(), false);
        // Watched before it's listed, so that nothing falls between the two.
        self.watch_tree();
        cx.notify();
        let generation = self.generation;
        let cancel = self.cancel.clone();
        let opts = self.opts();
        let mime = cx.try_global::<Desktop>().map(|d| d.mime.clone());
        let watching = self.watcher.as_ref().map(xx_watch::DirWatcher::placed);
        let (tx, rx) = async_channel::bounded(1);
        let listed = folder.clone();
        let work = move || {
            if let Some(watching) = watching {
                watching.wait(WATCH_WAIT);
            }
            let mut items: Vec<Entry> = Vec::new();
            let result = xx_core::fs::list_dir_streaming(&listed, &opts, |mut batch| {
                for e in &mut batch {
                    annotate(e, mime.as_deref());
                }
                items.append(&mut batch);
                !cancel.load(Ordering::Relaxed)
            });
            let _ = tx.send_blocking(result.map(|()| items));
        };
        if self.on_share && !cfg!(test) {
            // As in `load`: a hung server keeps a thread of its own, not the shared pool (N9).
            let _ = std::thread::Builder::new()
                .name("xxplorer-share-listing".into())
                .spawn(work);
        } else {
            cx.background_spawn(async move { work() }).detach();
        }
        cx.spawn(async move |this, cx| {
            let Ok(result) = rx.recv().await else { return };
            let _ = this.update(cx, |this, cx| {
                if this.generation == generation {
                    this.opened_in_place(folder, result, cx);
                }
            });
        })
        .detach();
    }

    fn opened_in_place(
        &mut self,
        folder: PathBuf,
        result: std::io::Result<Vec<Entry>>,
        cx: &mut Context<Self>,
    ) {
        // Closed again before it was listed.
        let Some(changed) = self.tree.listing.remove(&folder) else {
            return;
        };
        match result {
            Ok(items) => {
                crate::tags::see(&items, cx);
                if self.listing.open_folder(&folder, items) {
                    self.drop_rename_if_gone(cx);
                    self.measure_children(cx);
                    self.load_media(cx);
                    self.follow_cloud(cx);
                    if changed {
                        self.open_in_place(folder, cx);
                    }
                }
            }
            Err(e) => {
                self.listing.close_folder(&folder);
                let name = folder.file_name().unwrap_or_default().to_string_lossy();
                self.status_notice(format!("Could not open “{name}” · {e}"), cx);
            }
        }
        self.apply_pending_select();
        if !self.open_again(cx) {
            self.pending_select.clear();
        }
        self.watch_tree();
        self.publish(cx);
        cx.notify();
    }

    /// Right opens the folder at the cursor in place, then goes into it. Left closes it, or goes
    /// to the folder the item is under.
    pub(super) fn tree_row_key(&mut self, right: bool, cx: &mut Context<Self>) {
        if !self.has_tree(cx) {
            return;
        }
        let Some(ix) = self.listing.cursor_index() else {
            return;
        };
        let entry = &self.listing.entries()[ix];
        let path = entry.path.clone();
        let open = self.opens_or_open(&path);
        let to = match (right, open) {
            (true, false) => {
                if browsable_folder(entry) {
                    self.open_in_place(path, cx);
                }
                return;
            }
            (true, true) => (self.listing.entries().get(ix + 1))
                .is_some_and(|next| next.path.parent() == Some(&path))
                .then_some(ix + 1),
            (false, true) => return self.close_in_place(&path, cx),
            (false, false) => {
                (self.listing.open_parent(&path)).and_then(|parent| self.listing.index_of(parent))
            }
        };
        if let Some(to) = to {
            self.listing.select_only(to);
            self.after_selection(Some(to), cx);
        }
    }

    /// What comes before a row's icon: how deep it is, and a folder's arrow.
    pub(super) fn tree_arrow(
        &self,
        e: &Entry,
        selected: bool,
        p: Palette,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        if !self.has_tree(cx) {
            return None;
        }
        let place = div()
            .flex_none()
            .ml(px(INDENT * self.listing.depth(&e.path) as f32))
            .w(px(ARROW))
            .h(px(ARROW));
        if !browsable_folder(e) {
            return Some(place.into_any_element());
        }
        let open = self.opens_or_open(&e.path);
        let color = match p.item_selected_detail {
            Some(detail) if selected => detail,
            _ => p.text_muted,
        };
        let path = e.path.clone();
        #[cfg(test)]
        let name = e.display_name.clone();
        let arrow = place
            .id("tree-arrow")
            .role(Role::Button)
            .aria_label(if open { "Close here" } else { "Open here" })
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            // Neither a rubber band nor a click on the item starts here.
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                this.toggle_in_place(path.clone(), cx);
            }))
            .child(icon(
                if open {
                    "chevron-down"
                } else {
                    "chevron-right"
                },
                14.,
                color,
            ));
        #[cfg(test)]
        let arrow = arrow.debug_selector(move || format!("tree-arrow-{name}"));
        Some(arrow.into_any_element())
    }

    /// The selection without what is inside a selected folder, for what acts on files.
    pub(super) fn outermost_selected(&self) -> Vec<PathBuf> {
        let paths = (self.listing.selected_entries().iter())
            .map(|e| e.path.clone())
            .collect();
        if self.listing.has_open() {
            Listing::outermost(paths)
        } else {
            paths
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use gpui::{Entity, Modifiers, TestAppContext, VisualTestContext};
    use xx_core::group::GroupBy;

    use super::super::{Move, Update, stat_changed};
    use super::*;

    /// `a/{sub/deep.txt, x.txt}`, `b/` and `c.txt`, in List view with the arrows on.
    fn open(cx: &mut TestAppContext) -> (tempfile::TempDir, Entity<Shell>, &mut VisualTestContext) {
        cx.executor().allow_parking();
        let dir = tempfile::tempdir().unwrap();
        let at = |path: &str| dir.path().join(path);
        std::fs::create_dir_all(at("a/sub")).unwrap();
        std::fs::create_dir(at("b")).unwrap();
        for file in ["a/sub/deep.txt", "a/x.txt", "c.txt"] {
            std::fs::write(at(file), "x").unwrap();
        }
        cx.update(|cx| {
            crate::theme::apply(
                crate::theme::ThemeChoice::Dark,
                gpui::WindowAppearance::Dark,
                cx,
            );
            cx.set_global(crate::Views(xx_core::ViewStore::default()));
            let mut config = xx_core::config::Config::default();
            config.general.expandable_folders = true;
            crate::settings::install(config, cx);
        });
        let path = dir.path().to_path_buf();
        let (shell, visual) = cx.add_window_view(|_, cx| Shell::new(path, cx));
        settle(&shell, visual);
        shell.update(visual, |s, cx| s.set_view_mode(ViewMode::List, cx));
        settle(&shell, visual);
        (dir, shell, visual)
    }

    fn settle(shell: &Entity<Shell>, cx: &mut VisualTestContext) {
        for _ in 0..400 {
            cx.run_until_parked();
            if shell.read_with(cx, |s, _| !s.listing.loading && s.tree.listing.is_empty()) {
                return;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("still loading");
    }

    fn rows(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> Vec<String> {
        shell.read_with(cx, |s, _| {
            (s.listing.entries().iter())
                .map(|e| ">".repeat(s.listing.depth(&e.path)) + &e.display_name)
                .collect()
        })
    }

    fn press(right: bool, shell: &Entity<Shell>, cx: &mut VisualTestContext) {
        let key = if right { Move::Right } else { Move::Left };
        shell.update(cx, |s, cx| s.move_cursor(key, false, cx));
        settle(shell, cx);
    }

    fn cursor(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> String {
        shell.read_with(cx, |s, _| {
            let ix = s.listing.cursor_index().unwrap();
            s.listing.entries()[ix].display_name.clone()
        })
    }

    #[gpui::test]
    fn a_click_on_the_arrow_opens_and_closes_a_folder(cx: &mut TestAppContext) {
        let (_dir, shell, cx) = open(cx);
        assert_eq!(rows(&shell, cx), ["a", "b", "c.txt"]);
        assert!(
            cx.debug_bounds("tree-arrow-c.txt").is_none(),
            "not a folder"
        );
        let arrow = |name, cx: &mut VisualTestContext| cx.debug_bounds(name).unwrap();
        let a = arrow("tree-arrow-a", cx);
        cx.simulate_click(a.center(), Modifiers::default());
        settle(&shell, cx);
        assert_eq!(rows(&shell, cx), ["a", ">sub", ">x.txt", "b", "c.txt"]);
        shell.read_with(cx, |s, _| {
            assert_eq!(s.listing.selection_len(), 0, "the arrow isn't the item");
            assert!(s.watches_tree);
        });
        let sub = arrow("tree-arrow-sub", cx);
        assert_eq!(sub.left() - a.left(), px(INDENT));
        cx.simulate_click(sub.center(), Modifiers::default());
        settle(&shell, cx);
        assert_eq!(rows(&shell, cx).len(), 6);
        // Closing it closes what is open inside.
        cx.simulate_click(a.center(), Modifiers::default());
        cx.simulate_click(a.center(), Modifiers::default());
        settle(&shell, cx);
        assert_eq!(rows(&shell, cx), ["a", ">sub", ">x.txt", "b", "c.txt"]);
    }

    #[gpui::test]
    fn right_and_left_go_in_and_out(cx: &mut TestAppContext) {
        let (_dir, shell, cx) = open(cx);
        shell.update(cx, |s, cx| s.move_cursor(Move::First, false, cx));
        press(true, &shell, cx);
        assert_eq!(cursor(&shell, cx), "a");
        press(true, &shell, cx);
        assert_eq!(cursor(&shell, cx), "sub");
        press(true, &shell, cx);
        press(true, &shell, cx);
        assert_eq!(cursor(&shell, cx), "deep.txt");
        press(true, &shell, cx);
        assert_eq!(
            cursor(&shell, cx),
            "deep.txt",
            "a file doesn't open in place"
        );
        press(false, &shell, cx);
        assert_eq!(cursor(&shell, cx), "sub");
        press(false, &shell, cx);
        assert_eq!(rows(&shell, cx), ["a", ">sub", ">x.txt", "b", "c.txt"]);
        press(false, &shell, cx);
        press(false, &shell, cx);
        assert_eq!(rows(&shell, cx), ["a", "b", "c.txt"]);
        assert_eq!(cursor(&shell, cx), "a");
    }

    #[gpui::test]
    fn an_open_folder_follows_the_disk_and_a_reload(cx: &mut TestAppContext) {
        let (dir, shell, cx) = open(cx);
        let a = dir.path().join("a");
        shell.update(cx, |s, cx| s.open_in_place(a.clone(), cx));
        settle(&shell, cx);
        shell.update(cx, |s, cx| s.open_in_place(a.join("sub"), cx));
        settle(&shell, cx);

        std::fs::write(a.join("new.txt"), "x").unwrap();
        std::fs::remove_file(a.join("x.txt")).unwrap();
        let updates = |paths: &[PathBuf]| -> Vec<Update> {
            (paths.iter().flat_map(|path| stat_changed(path.clone())))
                .map(|(path, e)| Update::Entry(path, e.map(Box::new)))
                .collect()
        };
        let changed = updates(&[a.join("new.txt"), a.join("x.txt"), a.clone()]);
        shell.update(cx, |s, cx| s.apply_updates(changed, cx));
        let now = ["a", ">sub", ">>deep.txt", ">new.txt", "b", "c.txt"];
        assert_eq!(rows(&shell, cx), now);
        std::fs::write(a.join("third.txt"), "x").unwrap();
        let third = updates(&[a.join("third.txt")]);
        shell.update(cx, |s, cx| s.apply_updates(third, cx));
        settle(&shell, cx);
        shell.read_with(cx, |s, _| {
            assert_eq!(s.listing.entries()[0].child_count, Some(3));
        });
        std::fs::remove_file(a.join("third.txt")).unwrap();
        let gone = updates(&[a.join("third.txt")]);
        shell.update(cx, |s, cx| s.apply_updates(gone, cx));

        // Listed anew: what was open is open, and what was selected is selected.
        shell.update(cx, |s, cx| {
            s.listing.select_path(&a.join("sub/deep.txt"));
            s.load(s.location.clone(), s.selected_paths(), cx);
        });
        settle(&shell, cx);
        assert_eq!(rows(&shell, cx), now);
        assert_eq!(cursor(&shell, cx), "deep.txt");
        shell.read_with(cx, |s, _| assert!(s.pending_select.is_empty()));

        // The folder goes, with everything under it.
        std::fs::remove_dir_all(&a).unwrap();
        let gone = updates(&[a.join("new.txt"), a.clone()]);
        shell.update(cx, |s, cx| s.apply_updates(gone, cx));
        assert_eq!(rows(&shell, cx), ["b", "c.txt"]);
    }

    #[gpui::test]
    fn actions_go_to_the_folder_an_item_is_in(cx: &mut TestAppContext) {
        let (dir, shell, cx) = open(cx);
        let a = dir.path().join("a");
        shell.update(cx, |s, cx| s.open_in_place(a.clone(), cx));
        settle(&shell, cx);
        shell.update(cx, |s, _| {
            let (x, sub, c) = (a.join("x.txt"), a.join("sub"), dir.path().join("c.txt"));
            assert_eq!(s.folder_of([x.as_path(), sub.as_path()]), a);
            assert_eq!(s.folder_of([x.as_path(), c.as_path()]), dir.path());
            assert_eq!(s.folder_of([c.as_path()]), dir.path());
            // Trashing a folder and a file in it is trashing the folder.
            s.listing.select_all();
            let all = ["a", "b", "c.txt"].map(|name| dir.path().join(name));
            assert_eq!(s.selected_paths(), all);
        });
    }

    #[gpui::test]
    fn thumbnails_are_a_view_property(cx: &mut TestAppContext) {
        let (dir, shell, cx) = open(cx);
        let toggle = |shell: &Entity<Shell>, cx: &mut VisualTestContext| {
            shell.update_in(cx, |s, window, cx| {
                s.run_menu_item("view:thumbnails", window, cx);
                s.shows_thumbnails()
            })
        };
        assert!(!toggle(&shell, cx));
        let kept = |path: &Path, cx: &mut VisualTestContext| {
            cx.update(|_, cx| cx.global::<crate::Views>().0.get(path).thumbnails)
        };
        assert!(!kept(dir.path(), cx));
        assert!(kept(&dir.path().join("a"), cx), "only this folder's");
        // Gallery view has nothing else to show.
        shell.update(cx, |s, cx| s.set_view_mode(ViewMode::Gallery, cx));
        assert!(toggle(&shell, cx));
        shell.update(cx, |s, cx| s.set_view_mode(ViewMode::Icons, cx));
        assert!(!shell.read_with(cx, |s, _| s.shows_thumbnails()));
        assert!(toggle(&shell, cx));
        assert!(kept(dir.path(), cx));
    }

    #[gpui::test]
    fn only_the_list_of_a_real_folder_has_arrows(cx: &mut TestAppContext) {
        let (dir, shell, cx) = open(cx);
        let a = dir.path().join("a");
        let leave: [fn(&mut Shell, &mut Context<Shell>); 3] = [
            |s, cx| s.set_view_mode(ViewMode::Icons, cx),
            |s, _| s.settings.group = Some(GroupBy::Kind),
            |_, cx| {
                let mut prefs = crate::settings::general(cx);
                prefs.expandable_folders = false;
                crate::settings::set_general(prefs, cx).detach();
            },
        ];
        for leave in leave {
            shell.update(cx, |s, cx| {
                s.settings.group = None;
                s.set_view_mode(ViewMode::List, cx);
                s.open_in_place(a.clone(), cx);
            });
            settle(&shell, cx);
            assert_eq!(rows(&shell, cx).len(), 5);
            shell.update(cx, |s, cx| {
                leave(s, cx);
                cx.notify();
            });
            settle(&shell, cx);
            assert_eq!(rows(&shell, cx).len(), 3);
            assert!(shell.read_with(cx, |s, _| !s.watches_tree));
        }
    }
}
