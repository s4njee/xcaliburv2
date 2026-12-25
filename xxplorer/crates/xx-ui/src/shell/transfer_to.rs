//! The item menu's Copy to ▸ and Move to ▸ (V2): the other pane, Home, the places, the folders
//! picked last and Choose Folder…. Both make an ordinary job, with its card and Undo.

use std::path::{Path, PathBuf};

use gpui::{AppContext, Context, PathPromptOptions, Window};
use mkit::context_menu::MenuItem;
use xx_core::destinations;
use xx_desktop::places::PlaceTarget;
use xx_ops::Transfer;

use super::Shell;

/// A folder the two submenus list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Destination {
    pub path: PathBuf,
    pub label: String,
    /// From the folders picked last, not Home or a place.
    pub recent: bool,
}

/// Home, `places` and then `recent`, each folder once. Left out: where the items already are, the
/// items themselves and what is inside them, and what `refused` says can't be written to.
/// Nothing here asks the disk, which could be a server that no longer answers.
fn destinations(
    home: &Path,
    places: impl IntoIterator<Item = (String, PathBuf)>,
    recent: Vec<PathBuf>,
    items: &[PathBuf],
    refused: impl Fn(&Path) -> bool,
) -> Vec<Destination> {
    let mut out: Vec<Destination> = Vec::new();
    let mut add = |path: PathBuf, label: String, recent: bool| {
        let there = !items.is_empty() && items.iter().all(|i| i.parent() == Some(&path));
        let inside = items.iter().any(|i| path.starts_with(i));
        if !there && !inside && !refused(&path) && !out.iter().any(|d| d.path == path) {
            out.push(Destination {
                path,
                label,
                recent,
            });
        }
    };
    add(home.to_owned(), "Home".into(), false);
    for (title, path) in places {
        add(path, title, false);
    }
    for path in recent {
        let name = path.file_name().unwrap_or(path.as_os_str());
        let label = name.to_string_lossy().into_owned();
        add(path, label, true);
    }
    // Two folders of one name are told apart by the folder they are in.
    let labels: Vec<String> = out.iter().map(|d| d.label.clone()).collect();
    for destination in &mut out {
        if labels.iter().filter(|l| **l == destination.label).count() > 1
            && let Some(parent) = destination.path.parent()
        {
            let parent = parent.file_name().unwrap_or(parent.as_os_str());
            destination.label = format!("{} — {}", destination.label, parent.to_string_lossy());
        }
    }
    out
}

fn recent_file() -> PathBuf {
    xx_desktop::xdg::state_home().join("xxplorer/destinations")
}

impl Shell {
    /// Copy to ▸ and Move to ▸ for `items`; none in the Trash. Remembers the folders, so that
    /// `copy-to:N` and `move-to:N` go to the one shown.
    pub(super) fn transfer_menus(
        &mut self,
        items: &[PathBuf],
        cx: &mut Context<Self>,
    ) -> Vec<MenuItem> {
        self.transfer_targets.clear();
        if self.is_trash() || items.is_empty() {
            return Vec::new();
        }
        let places = crate::places::get(cx);
        let places = places.places.iter().filter(|place| !place.hidden);
        let places = places.filter_map(|place| match &place.target {
            PlaceTarget::Path(path) => Some((place.title.clone(), path.clone())),
            _ => None,
        });
        // Tests don't read or change the user's own list.
        let recent = if cfg!(test) {
            Vec::new()
        } else {
            destinations::load(&recent_file())
        };
        let volumes = crate::volumes::list(cx);
        let trash = xx_desktop::places::trash_files_dir();
        self.transfer_targets =
            destinations(&xx_desktop::xdg::home(), places, recent, items, |path| {
                path == trash
                    || xx_core::shares::read_only_share(path)
                    || crate::volumes::containing(&volumes, path).is_some_and(|v| v.read_only)
            });
        [("copy", "Copy to", "F5"), ("move", "Move to", "F6")]
            .into_iter()
            .map(|(verb, label, key)| {
                let mut children = Vec::new();
                if self.in_split {
                    children.push(
                        MenuItem::new(format!("{verb}-other-pane"), "Other pane")
                            .icon("icons/columns.svg")
                            .shortcut(key),
                    );
                    children.push(MenuItem::separator());
                }
                let mut before = None;
                for (i, to) in self.transfer_targets.iter().enumerate() {
                    if before == Some(!to.recent) {
                        children.push(MenuItem::separator());
                    }
                    before = Some(to.recent);
                    let icon = if to.recent {
                        "icons/clock.svg"
                    } else {
                        "icons/folder.svg"
                    };
                    children.push(MenuItem::new(format!("{verb}-to:{i}"), &to.label).icon(icon));
                }
                if before.is_some() {
                    children.push(MenuItem::separator());
                }
                children.push(MenuItem::new(format!("{verb}-to-folder"), "Choose Folder…"));
                MenuItem::new(format!("{verb}-to"), label)
                    .icon("icons/folder.svg")
                    .submenu(children)
            })
            .collect()
    }

    /// Run `copy-to:N`, `move-to:N` and their Choose Folder…. False for any other id.
    pub(super) fn run_transfer_item(
        &mut self,
        id: &str,
        items: &[PathBuf],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let (transfer, rest) = if let Some(rest) = id.strip_prefix("copy-to") {
            (Transfer::Copy, rest)
        } else if let Some(rest) = id.strip_prefix("move-to") {
            (Transfer::Move, rest)
        } else {
            return false;
        };
        if rest == "-folder" {
            self.choose_transfer_folder(transfer, items.to_vec(), window, cx);
            return true;
        }
        let Some(index) = rest.strip_prefix(':').and_then(|i| i.parse::<usize>().ok()) else {
            return false;
        };
        if let Some(to) = self.transfer_targets.get(index) {
            self.transfer_to(transfer, items.to_vec(), to.path.clone(), window, cx);
        }
        true
    }

    fn choose_transfer_folder(
        &mut self,
        transfer: Transfer,
        items: Vec<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let verb = if transfer == Transfer::Move {
            "Move"
        } else {
            "Copy"
        };
        let pick = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(verb.into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let picked = pick.await;
            let _ = this.update_in(cx, |this, window, cx| match picked {
                Ok(Ok(Some(paths))) => {
                    if let Some(folder) = paths.into_iter().next() {
                        this.transfer_to(transfer, items, folder, window, cx);
                    }
                }
                Ok(Err(error)) => {
                    this.status_notice(format!("Couldn't choose a folder: {error:#}"), cx)
                }
                Ok(Ok(None)) | Err(_) => {}
            });
        })
        .detach();
    }

    /// Copy or move `items` into `folder` and put it first among the folders picked last. A
    /// folder that is gone is said so and forgotten; it is never made.
    fn transfer_to(
        &mut self,
        transfer: Transfer,
        items: Vec<PathBuf>,
        folder: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if folder == xx_desktop::places::trash_files_dir() {
            self.status_notice(crate::words::bin("Use Move to Trash for the Trash"), cx);
            return;
        }
        if let Some(reason) = crate::volumes::read_only_reason(&folder, cx) {
            self.status_notice(reason, cx);
            return;
        }
        let asked = folder.clone();
        let task = cx.background_spawn(async move {
            let there = asked.is_dir();
            if !cfg!(test) {
                let file = recent_file();
                let saved = if there {
                    destinations::remember(&file, &asked)
                } else {
                    destinations::forget(&file, &asked)
                };
                if let Err(error) = saved {
                    tracing::debug!("can't save the folders copied to last: {error}");
                }
            }
            there
        });
        cx.spawn_in(window, async move |this, cx| {
            let there = task.await;
            let _ = this.update_in(cx, |this, window, cx| {
                if !there {
                    let gone = format!("“{}” isn't there any more", folder.display());
                    this.status_notice(gone, cx);
                } else if transfer == Transfer::Move {
                    this.move_files(items, folder, window, cx);
                } else {
                    crate::operations::enqueue(items, folder, transfer, cx);
                }
            });
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn labels(list: &[Destination]) -> Vec<&str> {
        list.iter().map(|d| d.label.as_str()).collect()
    }

    #[test]
    fn each_folder_is_listed_once_and_only_where_the_items_can_go() {
        let place = |title: &str, path: &str| (title.to_owned(), PathBuf::from(path));
        let places = || {
            [
                place("Me", "/home/me"),
                place("Documents", "/home/me/Documents"),
                place("Photos", "/home/me/Photos"),
                place("Disc", "/media/disc"),
            ]
        };
        let recent = || {
            [
                "/home/me/Photos",
                "/srv/a/notes",
                "/srv/b/notes",
                "/home/me/Documents/work/old",
            ]
            .map(PathBuf::from)
            .to_vec()
        };
        let home = Path::new("/home/me");
        let disc = |path: &Path| path.starts_with("/media/disc");
        let items = ["/home/me/Documents/work", "/home/me/Documents/a.txt"].map(PathBuf::from);
        let list = destinations(home, places(), recent(), &items, disc);
        // Not Documents, where they are; not a folder inside one of them; not the read-only disc.
        assert_eq!(labels(&list), ["Home", "Photos", "notes — a", "notes — b"]);
        assert!(!list[1].recent && list[2].recent);

        // Search results from several folders can all go to one of those folders.
        let items = ["/home/me/Documents/a.txt", "/home/me/b.txt"].map(PathBuf::from);
        let list = destinations(home, places(), Vec::new(), &items, disc);
        assert_eq!(labels(&list), ["Home", "Documents", "Photos"]);
    }

    #[gpui::test]
    fn the_menus_copy_and_move(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let (from, to) = (root.join("from"), root.join("to"));
        std::fs::create_dir_all(&from).unwrap();
        std::fs::create_dir_all(&to).unwrap();
        std::fs::write(from.join("a.txt"), b"x").unwrap();
        let jobs = root.join("jobs");
        cx.update(|cx| {
            crate::operations::init_in(jobs, cx);
            cx.set_global(crate::Desktop {
                mime: std::sync::Arc::new(xx_desktop::mime::MimeDb::load()),
                apps: std::sync::Arc::new(xx_desktop::apps::AppIndex::load_from(&[], &[], "C")),
            });
            crate::theme::apply(
                crate::theme::ThemeChoice::Dark,
                gpui::WindowAppearance::Dark,
                cx,
            );
            cx.set_global(crate::Views(xx_core::ViewStore::default()));
        });
        let (shell, visual) = cx.add_window_view(|_, cx| Shell::new(from.clone(), cx));
        visual.run_until_parked();
        let items = [from.join("a.txt")];
        visual.update(|window, cx| {
            shell.update(cx, |s, cx| {
                let ids = |menus: &[MenuItem], menu: usize| -> Vec<String> {
                    let shown = menus[menu].children.iter().filter(|i| !i.separator);
                    shown.map(|i| i.id.clone()).collect()
                };
                let menus = s.transfer_menus(&items, cx);
                assert_eq!([&menus[0].id, &menus[1].id], ["copy-to", "move-to"]);
                assert_eq!(ids(&menus, 0).last().unwrap(), "copy-to-folder");
                assert!(!ids(&menus, 0).contains(&"copy-other-pane".to_owned()));
                s.in_split = true;
                let menus = s.transfer_menus(&items, cx);
                assert_eq!(ids(&menus, 0)[0], "copy-other-pane");
                assert_eq!(ids(&menus, 1)[0], "move-other-pane");
                s.in_split = false;
                assert!(s.transfer_menus(&[], cx).is_empty());

                assert!(!s.run_transfer_item("copy-files", &items, window, cx));
                // A folder that is gone isn't made.
                let gone = root.join("gone");
                s.transfer_to(Transfer::Copy, items.to_vec(), gone, window, cx);
            })
        });
        visual.run_until_parked();
        assert!(!root.join("gone").exists());

        // The whole item menu has both.
        visual.update(|window, cx| {
            shell.update(cx, |s, cx| {
                s.listing.select_path(&items[0]).expect("listed");
                let at = s.listing.cursor_index();
                s.open_menu(at, gpui::Point::default(), window, cx);
                assert!(!s.transfer_targets.is_empty());
                s.close_menu(window, cx);
            })
        });

        let mut pick = |id: &str| {
            visual.update(|window, cx| {
                shell.update(cx, |s, cx| {
                    s.transfer_targets = vec![Destination {
                        path: to.clone(),
                        label: "to".into(),
                        recent: false,
                    }];
                    assert!(s.run_transfer_item(id, &items, window, cx));
                })
            });
            visual.run_until_parked();
        };
        pick("copy-to:0");
        assert_eq!(std::fs::read(to.join("a.txt")).unwrap(), b"x");
        assert!(items[0].exists());
        std::fs::remove_file(to.join("a.txt")).unwrap();
        pick("move-to:0");
        assert_eq!(std::fs::read(to.join("a.txt")).unwrap(), b"x");
        assert!(!items[0].exists());
    }
}
