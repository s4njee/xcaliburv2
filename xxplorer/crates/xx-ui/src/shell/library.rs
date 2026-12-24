//! A library on screen (V18): its folders' items in one list, with where each is. The pane's
//! location is the folder new items go to, so making, pasting and dropping work as anywhere;
//! what is shown is a run like a search's, so the folder's own view stays as it is.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;

use gpui::{AppContext, Context};
use mkit::context_menu::MenuItem;
use xx_core::Entry;
use xx_core::libraries::Library;

use super::search::Recents;
use super::{Shell, annotate, network};
use crate::Desktop;

/// The library a pane is in: shown, or searched.
pub(super) struct InLibrary {
    pub library: Library,
    /// Each folder's last reading, so that an older one that ends later is dropped.
    readings: HashMap<PathBuf, u64>,
    /// Folders not read yet since the library was opened.
    waiting: HashSet<PathBuf>,
    /// Folders that couldn't be read, and why.
    missing: HashMap<PathBuf, String>,
}

impl InLibrary {
    fn new(library: Library) -> Self {
        Self {
            library,
            readings: HashMap::new(),
            waiting: HashSet::new(),
            missing: HashMap::new(),
        }
    }
}

impl Shell {
    /// Whether a library's items are on screen, not a search in it.
    pub(super) fn showing_library(&self) -> bool {
        self.library.is_some()
            && (self.searching.as_ref()).is_some_and(|run| run.recent == Some(Recents::Library))
    }

    /// Whether the search field holds a query for results on screen, instead of a filter.
    pub(super) fn field_searches(&self) -> bool {
        self.is_searching() && !self.showing_library()
    }

    pub(super) fn library_name(&self) -> Option<&str> {
        Some(&self.library.as_ref()?.library.name)
    }

    pub(super) fn library_lists(&self, folder: &Path) -> bool {
        self.showing_library()
            && (self.library.as_ref())
                .is_some_and(|shown| shown.library.folders.iter().any(|have| have == folder))
    }

    /// Where a search in this pane looks, when it is in a library.
    pub(super) fn library_roots(&self) -> Option<Vec<PathBuf>> {
        Some(self.library.as_ref()?.library.outermost())
    }

    pub(super) fn show_library(&mut self, name: &str, cx: &mut Context<Self>) {
        let Some(library) = crate::libraries::get(name, cx) else {
            return;
        };
        if self.showing_library() && self.library_name() == Some(name) {
            return;
        }
        let to = library.save_to.clone();
        if self.location == to {
            // Back returns to what was here, as when the folder is another one.
            self.history.leave(self.visit());
        } else {
            self.navigate(to.clone(), cx);
            if self.location != to {
                // On a share that is being connected first.
                return;
            }
        }
        self.open_library(library, Vec::new(), cx);
    }

    /// Show `library` in this pane, which is at its folder for new items.
    pub(super) fn open_library(
        &mut self,
        library: Library,
        select: Vec<PathBuf>,
        cx: &mut Context<Self>,
    ) {
        self.computer = None;
        self.gallery = None;
        self.menu = None;
        self.renaming = None;
        self.file_prompt = None;
        self.clear_problem();
        self.forget_git();
        let (search, sub) = Self::make_search(&library.name, cx);
        self.search = search;
        self.search_mounted.set(false);
        self._search_sub = sub;
        self.begin_run(
            &format!("library:{}", library.name),
            Some(Recents::Library),
            cx,
        );
        self.pending_select = select;
        self.library = Some(InLibrary::new(library));
        self.read_library(cx);
        cx.emit(super::PaneEvent::LocationChanged);
        self.publish(cx);
        cx.notify();
    }

    /// Read every folder again, keeping what is listed until each answers.
    pub(super) fn read_library(&mut self, cx: &mut Context<Self>) {
        if let Some(shown) = crate::hidden::shown(&self.location, cx) {
            self.show_hidden = shown;
        }
        self.hidden_rules = crate::hidden::rules(cx);
        self.listing.set_hidden_last(crate::hidden::prefs(cx).last);
        let Some(shown) = &mut self.library else {
            return;
        };
        let folders = shown.library.folders.clone();
        shown.missing.clear();
        shown.waiting = folders.iter().cloned().collect();
        if self.visible
            && let Some(watcher) = &mut self.watcher
        {
            watcher.set_dirs(folders.iter().map(PathBuf::as_path));
        }
        for folder in folders {
            self.read_library_folder(folder, cx);
        }
    }

    pub(super) fn read_library_folder(&mut self, folder: PathBuf, cx: &mut Context<Self>) {
        let Some(shown) = &mut self.library else {
            return;
        };
        let reading = shown.readings.entry(folder.clone()).or_default();
        *reading += 1;
        let reading = *reading;
        let generation = self.generation;
        let opts = self.opts();
        let cancel = self.cancel.clone();
        let mime = cx.try_global::<Desktop>().map(|d| d.mime.clone());
        let watching = self.watcher.as_ref().map(xx_watch::DirWatcher::placed);
        let (tx, rx) = async_channel::bounded::<Result<Vec<Entry>, String>>(1);
        let at = folder.clone();
        let work = move || {
            if let Some(watching) = watching {
                watching.wait(super::WATCH_WAIT);
            }
            let mut entries = Vec::new();
            let result = xx_core::fs::list_dir_streaming(&at, &opts, |mut batch| {
                if cancel.load(Ordering::Relaxed) {
                    return false;
                }
                for entry in &mut batch {
                    annotate(entry, mime.as_deref());
                }
                entries.append(&mut batch);
                true
            });
            let _ = tx.send_blocking(result.map(|()| entries).map_err(|e| e.to_string()));
        };
        // As for one folder (N9): a server that hangs keeps a thread of its own.
        if !cfg!(test) && network::on_network_volume(&folder, cx) {
            let _ = std::thread::Builder::new()
                .name("xxplorer-share-listing".into())
                .spawn(work);
        } else {
            cx.background_spawn(async move { work() }).detach();
        }
        cx.spawn(async move |this, cx| {
            let Ok(result) = rx.recv().await else { return };
            let _ = this.update(cx, |this, cx| {
                let current = (this.library.as_ref())
                    .is_some_and(|shown| shown.readings.get(&folder) == Some(&reading));
                if current && this.generation == generation && this.showing_library() {
                    this.library_folder_read(folder, result, cx);
                }
            });
        })
        .detach();
    }

    fn library_folder_read(
        &mut self,
        folder: PathBuf,
        result: Result<Vec<Entry>, String>,
        cx: &mut Context<Self>,
    ) {
        let entries = result.unwrap_or_else(|why| {
            if let Some(shown) = &mut self.library {
                shown.missing.insert(folder.clone(), why);
            }
            Vec::new()
        });
        crate::tags::see(&entries, cx);
        self.replace_library_folder(&folder, entries);
        self.apply_pending_select();
        let done = self.library.as_mut().is_some_and(|shown| {
            shown.waiting.remove(&folder);
            shown.waiting.is_empty()
        });
        if done {
            // What was asked for has been found, or isn't there.
            self.pending_select.clear();
            self.apply_pending_scroll();
            self.listing.loading = false;
            if let Some(run) = &mut self.searching {
                run.finished = Some((xx_search::Stats::default(), run.started.elapsed()));
            }
            let updates = std::mem::take(&mut self.pending_updates);
            self.apply_updates(updates, cx);
            self.measure_children(cx);
            self.load_media(cx);
            self.follow_cloud(cx);
        }
        self.publish(cx);
        cx.notify();
    }

    /// `folder`'s items are `entries` now. The others, the selection and the scroll stay.
    fn replace_library_folder(&mut self, folder: &Path, entries: Vec<Entry>) {
        let mut changes: HashMap<PathBuf, Option<Entry>> = HashMap::new();
        self.listing.update_entries(|entry| {
            if entry.path.parent() == Some(folder) {
                changes.insert(entry.path.clone(), None);
            }
            false
        });
        for entry in entries {
            changes.insert(entry.path.clone(), Some(entry));
        }
        self.listing
            .apply(folder, changes.into_iter().collect(), |entry, old| {
                if let Some(old) = old {
                    entry.cloud = old.cloud.clone();
                    entry.media = old.media.clone().filter(|_| old.modified == entry.modified);
                }
            });
    }

    /// The list of libraries changed: follow the one shown here.
    pub(super) fn observe_libraries(cx: &mut Context<Self>) {
        cx.observe_global::<crate::libraries::Shared>(|this, cx| {
            let Some(shown) = &this.library else { return };
            let before = shown.library.clone();
            match crate::libraries::get(&before.name, cx) {
                Some(now) if now == before => {}
                Some(now) if now.save_to == before.save_to && this.showing_library() => {
                    for gone in before.folders.iter().filter(|f| !now.folders.contains(f)) {
                        this.replace_library_folder(gone, Vec::new());
                    }
                    if let Some(shown) = &mut this.library {
                        shown.library = now;
                    }
                    this.read_library(cx);
                }
                Some(now) if this.showing_library() => {
                    // The pane sits in the folder for new items.
                    let keep = this.selected_paths();
                    let to = now.save_to.clone();
                    this.library = None;
                    this.load(to, Vec::new(), cx);
                    this.open_library(now, keep, cx);
                }
                Some(now) => {
                    if let Some(shown) = &mut this.library {
                        shown.library = now;
                    }
                }
                None => {
                    this.library = None;
                    this.load(this.location.clone(), Vec::new(), cx);
                }
            }
        })
        .detach();
    }

    pub(super) fn library_status(&self) -> Option<String> {
        let shown = self.library.as_ref()?;
        if self.listing.loading {
            return Some(format!("Reading “{}”…", shown.library.name));
        }
        let folders = shown.library.folders.len();
        let n = self.listing.len();
        let mut text = format!(
            "{} {} in {folders} {}",
            xx_core::format_count(n as u64),
            if n == 1 { "item" } else { "items" },
            if folders == 1 { "folder" } else { "folders" },
        );
        let mut missing: Vec<_> = shown.missing.iter().collect();
        missing.sort();
        match missing.as_slice() {
            [] => {}
            [(folder, why)] => {
                text.push_str(&format!(
                    " · {} can't be read: {why}",
                    super::computer::tilde(folder)
                ));
            }
            more => text.push_str(&format!(" · {} folders can't be read", more.len())),
        }
        Some(text)
    }

    /// A folder's "Libraries" menu: the ones it is in are checked.
    pub(super) fn libraries_menu(folder: &Path, cx: &gpui::App) -> MenuItem {
        let mut items: Vec<MenuItem> = (crate::libraries::list(cx).into_iter().enumerate())
            .map(|(i, library)| {
                let inside = library.folders.iter().any(|have| have == folder);
                MenuItem::new(format!("library:{i}"), library.name).checked(inside)
            })
            .collect();
        if !items.is_empty() {
            items.push(MenuItem::separator());
        }
        items.push(MenuItem::new("library:new", "New library…"));
        MenuItem::new("libraries", "Libraries")
            .icon("icons/folder-tree.svg")
            .submenu(items)
    }

    /// Put `folder` in the library picked in its menu, or take it out.
    pub(super) fn toggle_in_library(&mut self, ix: usize, folder: &Path, cx: &mut Context<Self>) {
        let Some(library) = crate::libraries::list(cx).into_iter().nth(ix) else {
            return;
        };
        if library.folders.iter().any(|have| have == folder) {
            self.change_libraries(cx, |all| all.take_out(&library.name, folder));
        } else {
            self.add_to_library(&library.name, folder, cx);
        }
    }

    pub(super) fn add_to_library(&mut self, name: &str, folder: &Path, cx: &mut Context<Self>) {
        if name.trim().is_empty() {
            return;
        }
        if let Some(name) = self.change_libraries(cx, |all| all.add(name, folder)) {
            self.status_notice(format!("Added to the library “{name}”"), cx);
        }
    }

    pub(super) fn change_libraries<R>(
        &mut self,
        cx: &mut Context<Self>,
        change: impl FnOnce(&mut xx_core::libraries::Libraries) -> R,
    ) -> Option<R> {
        match crate::libraries::change(cx, change) {
            Ok(result) => Some(result),
            Err(error) => {
                self.status_notice(format!("Couldn't change the libraries · {error}"), cx);
                None
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{Entity, TestAppContext, VisualTestContext};

    fn names(shell: &Shell) -> Vec<String> {
        let names = shell.listing.entries().iter();
        names.map(|e| e.display_name.to_string()).collect()
    }

    /// A pane in `start`, and the library "Music" over `a` and `b`.
    fn open<'a>(
        dir: &Path,
        cx: &'a mut TestAppContext,
    ) -> (Entity<Shell>, &'a mut VisualTestContext) {
        cx.executor().allow_parking();
        for (folder, file) in [("a", "one.mp3"), ("b", "two.mp3"), ("start", "x")] {
            std::fs::create_dir_all(dir.join(folder)).unwrap();
            std::fs::write(dir.join(folder).join(file), "x").unwrap();
        }
        std::fs::create_dir(dir.join("b/deep")).unwrap();
        std::fs::write(dir.join("b/deep/three.mp3"), "x").unwrap();
        let file = dir.join("libraries.toml");
        cx.update(|cx| {
            crate::settings::install(Default::default(), cx);
            crate::theme::apply(
                crate::theme::ThemeChoice::Dark,
                gpui::WindowAppearance::Dark,
                cx,
            );
            crate::libraries::install(file, cx);
            crate::libraries::change(cx, |all| {
                all.add("Music", &dir.join("a"));
                all.add("Music", &dir.join("b"));
            })
            .unwrap();
        });
        let start = dir.join("start");
        let (shell, cx) = cx.add_window_view(|_, cx| Shell::new(start, cx));
        cx.run_until_parked();
        shell.update(cx, |shell, cx| shell.show_library("Music", cx));
        cx.run_until_parked();
        (shell, cx)
    }

    #[gpui::test]
    fn shows_its_folders_as_one_and_makes_items_in_the_chosen_one(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (a, b) = (dir.path().join("a"), dir.path().join("b"));
        let (shell, cx) = open(dir.path(), cx);
        shell.update(cx, |shell, cx| {
            assert_eq!(names(shell), ["deep", "one.mp3", "two.mp3"]);
            assert_eq!(shell.location(), a, "new items go here");
            assert_eq!(shell.tab_title(), "Music");
            assert_eq!(shell.status_text(), "3 items in 2 folders");
            assert!(!shell.can_go_up());
            // What was just made there is selected, and what was selected before stays put.
            std::fs::write(a.join("made.mp3"), "x").unwrap();
            shell.load(a.clone(), vec![a.join("made.mp3")], cx);
            assert_eq!(shell.listing.len(), 3, "listed until the folders answer");
        });
        cx.run_until_parked();
        shell.update(cx, |shell, cx| {
            assert_eq!(names(shell), ["deep", "made.mp3", "one.mp3", "two.mp3"]);
            assert_eq!(shell.selected_paths(), [a.join("made.mp3")]);
            // News from either folder.
            let entry = xx_core::fs::stat_entry(&b.join("two.mp3")).unwrap();
            let updates = vec![
                super::super::Update::Entry(a.join("one.mp3"), None),
                super::super::Update::Entry(b.join("two.mp3"), Some(Box::new(entry))),
                super::super::Update::Entry(b.join("deep"), None),
            ];
            shell.apply_updates(updates, cx);
            assert_eq!(names(shell), ["made.mp3", "two.mp3"]);
            assert_eq!(shell.selected_paths(), [a.join("made.mp3")]);
        });
    }

    #[gpui::test]
    fn back_returns_to_it_and_its_folder_opens_alone(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (a, b) = (dir.path().join("a"), dir.path().join("b"));
        let (shell, cx) = open(dir.path(), cx);
        shell.update(cx, |shell, cx| shell.navigate(b.join("deep"), cx));
        cx.run_until_parked();
        cx.update(|window, cx| {
            shell.update(cx, |shell, cx| {
                assert_eq!(names(shell), ["three.mp3"]);
                assert!(shell.library.is_none());
                shell.go_back(&super::super::GoBack, window, cx);
            })
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            shell.update(cx, |shell, cx| {
                assert!(shell.showing_library());
                assert_eq!(shell.selected_paths(), [b.join("deep")]);
                shell.go_back(&super::super::GoBack, window, cx);
            })
        });
        cx.run_until_parked();
        shell.update(cx, |shell, cx| {
            assert_eq!(shell.location(), dir.path().join("start"));
            assert!(shell.library.is_none());
            shell.show_library("Music", cx);
        });
        cx.run_until_parked();
        // The folder it sits in, from the sidebar: just that folder, and Back to the library.
        shell.update(cx, |shell, cx| shell.navigate(a.clone(), cx));
        cx.run_until_parked();
        cx.update(|window, cx| {
            shell.update(cx, |shell, cx| {
                assert_eq!(names(shell), ["one.mp3"]);
                assert!(!shell.is_searching());
                shell.go_back(&super::super::GoBack, window, cx);
            })
        });
        cx.run_until_parked();
        shell.read_with(cx, |shell, _| assert_eq!(shell.listing.len(), 3));
    }

    #[gpui::test]
    fn the_field_filters_it_and_a_search_looks_in_every_folder(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (shell, cx) = open(dir.path(), cx);
        let field = shell.read_with(cx, |shell, _| shell.search.clone());
        let write = |text: &'static str, cx: &mut VisualTestContext| {
            field.update(cx, |_, cx| {
                cx.emit(super::super::SearchChanged { query: text.into() })
            });
            cx.run_until_parked();
        };
        write("two", cx);
        shell.update(cx, |shell, cx| {
            assert!(shell.showing_library());
            assert_eq!(names(shell), ["two.mp3"]);
            shell.start_search("three", cx);
        });
        cx.run_until_parked();
        shell.read_with(cx, |shell, _| {
            assert!(shell.field_searches());
            assert_eq!(names(shell), ["three.mp3"]);
        });
        write("", cx);
        shell.read_with(cx, |shell, _| {
            assert!(shell.showing_library());
            assert_eq!(shell.listing.len(), 3);
        });
    }

    #[gpui::test]
    fn follows_the_list_of_libraries(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (a, b) = (dir.path().join("a"), dir.path().join("b"));
        let (shell, cx) = open(dir.path(), cx);
        let gone = dir.path().join("gone");
        shell.update(cx, |shell, cx| {
            shell.change_libraries(cx, |all| {
                all.add("Music", &gone);
                all.save_to("Music", &b);
            });
        });
        cx.run_until_parked();
        shell.update(cx, |shell, cx| {
            assert_eq!(shell.location(), b);
            assert_eq!(shell.listing.len(), 3);
            assert!(shell.status_text().contains("can't be read"));
            shell.change_libraries(cx, |all| {
                all.take_out("Music", &gone);
                all.take_out("Music", &a);
            });
        });
        cx.run_until_parked();
        shell.update(cx, |shell, cx| {
            assert_eq!(names(shell), ["deep", "two.mp3"]);
            assert_eq!(shell.status_text(), "2 items in 1 folder");
            shell.change_libraries(cx, |all| all.remove("Music"));
        });
        cx.run_until_parked();
        shell.read_with(cx, |shell, _| {
            assert!(shell.library.is_none() && !shell.is_searching());
            assert_eq!(names(shell), ["deep", "two.mp3"], "the folder itself");
        });
        assert!(a.join("one.mp3").exists());
    }
}
