//! Whether the folder on show is still what the scan saw (plan-ncdu.md §3.6). Only that one
//! folder is watched: a watch on every folder of a scan would be hundreds of thousands. A change
//! doesn't alter the map; it offers a rescan of the folder.

#[cfg(unix)]
use std::collections::HashSet;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::time::Duration;

use gpui::{AppContext, Context, Task};
use xx_du::ScanOptions;
use xx_watch::DirWatcher;

use super::actions::glob_escape;
use super::{DiskUsageView, ScanState};

/// Changes are looked at this long after the first of them, so a download or a build doesn't
/// have the folder compared over and over.
const SETTLE: Duration = Duration::from_secs(1);

#[derive(Default)]
pub(super) struct Current {
    /// The folder on show changed since it was scanned.
    pub(super) changed: bool,
    watcher: Option<(DirWatcher, PathBuf)>,
    /// Reads the watcher's news.
    news: Option<Task<()>>,
    comparing: Option<Task<()>>,
    /// News came during the comparison, which may have missed it.
    again: bool,
}

impl DiskUsageView {
    /// Watch the folder on show and compare it with the scan. Called when either changes.
    pub(super) fn watch_shown(&mut self, cx: &mut Context<Self>) {
        self.current.changed = false;
        self.current.comparing = None;
        self.current.again = false;
        // Changes made on a share by other computers aren't reported, and comparing reads all
        // of the folder over the network (N19). An imported scan may be another computer's.
        let watch =
            self.tree.is_some() && self.share.is_none() && self.state != ScanState::Imported;
        if !watch {
            self.current.watcher = None;
            return;
        }
        let zoom = self.zoom();
        if self.current.watcher.is_none() {
            self.start_watcher(cx);
        }
        if let Some((watcher, folder)) = &mut self.current.watcher
            && *folder != zoom
        {
            watcher.set_dirs([zoom.as_path()]);
            *folder = zoom;
        }
        self.compare_shown(Duration::ZERO, cx);
    }

    fn start_watcher(&mut self, cx: &mut Context<Self>) {
        // News comes on the watcher's own thread, for which GPUI's test scheduler fails the test.
        if cfg!(test) {
            return;
        }
        // One place: more news while some is waiting says nothing new.
        let (tx, rx) = async_channel::bounded::<()>(1);
        let watcher = DirWatcher::new(move |_| {
            let _ = tx.try_send(());
        });
        match watcher {
            Ok(watcher) => self.current.watcher = Some((watcher, PathBuf::new())),
            Err(e) => return tracing::warn!("disk usage watcher not started: {e}"),
        }
        self.current.news = Some(cx.spawn(async move |this, cx| {
            while rx.recv().await.is_ok() {
                let seen = this.update(cx, |v, cx| {
                    if v.current.comparing.is_some() {
                        v.current.again = true;
                    } else if !v.current.changed {
                        v.compare_shown(SETTLE, cx);
                    }
                });
                if seen.is_err() {
                    return;
                }
            }
        }));
    }

    /// Compare the folder on show with the scan, after `wait`.
    fn compare_shown(&mut self, wait: Duration, cx: &mut Context<Self>) {
        let placed = (self.current.watcher.as_ref()).map(|(watcher, _)| watcher.placed());
        let options = self.scan_options(cx);
        let session = self.session_excludes.clone();
        let zoom = self.zoom();
        self.current.comparing = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(wait).await;
            // Taken only now: this view's own changes to it may have come in meanwhile.
            let Ok(Some(tree)) = this.update(cx, |v, _| v.tree.clone()) else {
                return;
            };
            let changed = cx
                .background_spawn(async move {
                    // What changes between the comparison and the watch would never be heard of.
                    if let Some(placed) = placed {
                        placed.wait(Duration::from_secs(2));
                    }
                    let id = tree.find(&zoom)?;
                    let hidden = hidden_items(&zoom, &options);
                    Some(xx_du::verify::contents_changed(&tree, id, |name| {
                        // "Skip in this session's scans" takes an item out of the tree.
                        let path = zoom.join(name);
                        (options.skip_hidden && hidden(name))
                            || session.contains(&glob_escape(&path))
                    }))
                })
                .await
                .unwrap_or(false);
            let _ = this.update(cx, |v, cx| {
                v.current.comparing = None;
                if v.current.changed != changed {
                    v.current.changed = changed;
                    cx.notify();
                }
                if std::mem::take(&mut v.current.again) && !changed {
                    v.compare_shown(SETTLE, cx);
                }
            });
        }));
    }
}

/// Whether an item of `folder` is one the scan passes over as hidden.
#[cfg(unix)]
fn hidden_items(folder: &Path, options: &ScanOptions) -> impl Fn(&OsStr) -> bool {
    let rules = options.hidden.clone();
    let listed = match options.skip_hidden && rules.reads_hidden_file() {
        true => hidden_names(folder),
        false => HashSet::new(),
    };
    move |name| rules.is_hidden(&name.to_string_lossy(), &listed)
}

#[cfg(windows)]
fn hidden_items(folder: &Path, _: &ScanOptions) -> impl Fn(&OsStr) -> bool {
    let folder = folder.to_owned();
    move |name| {
        let path = folder.join(name);
        (std::fs::symlink_metadata(&path))
            .is_ok_and(|meta| xx_core::fs::platform_hidden(&path, &meta))
    }
}

/// The names in `folder`'s `.hidden` file, as the scan reads them.
#[cfg(unix)]
fn hidden_names(folder: &Path) -> HashSet<String> {
    let bytes = std::fs::read(folder.join(".hidden")).unwrap_or_default();
    (String::from_utf8_lossy(&bytes).lines())
        .map(|line| line.trim().to_owned())
        .filter(|line| !line.is_empty())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{Entity, TestAppContext, VisualTestContext};
    use std::sync::Arc;
    use std::sync::atomic::AtomicBool;

    fn scanned(root: &Path) -> xx_du::Tree {
        let cancel = Arc::new(AtomicBool::new(false));
        xx_du::scan_path(root, &xx_du::ScanOptions::default(), &cancel, |_, _| {})
    }

    /// Settings with no file behind them, asking before the Trash.
    fn set_up(cx: &mut TestAppContext) {
        cx.update(|cx| {
            let mut config = xx_core::config::Config::default();
            config.general.confirm_trash = true;
            config.disk_usage.cache_scans = false;
            crate::settings::install(config, cx);
            let (dark, theme) = (
                gpui::WindowAppearance::Dark,
                crate::theme::ThemeChoice::Dark,
            );
            crate::theme::apply(theme, dark, cx);
        });
    }

    /// A view of a finished scan of `root`.
    fn view<'a>(
        root: &Path,
        cx: &'a mut TestAppContext,
    ) -> (Entity<DiskUsageView>, &'a mut VisualTestContext) {
        set_up(cx);
        let tree = scanned(root);
        let (view, cx) = cx.add_window_view(|_, cx| {
            DiskUsageView::with(root.to_owned(), Default::default(), Some(tree), cx)
        });
        view.update(cx, |v, _| v.state = ScanState::Done);
        (view, cx)
    }

    #[cfg(windows)]
    #[gpui::test]
    fn windows_installation_row_disables_both_removal_actions(cx: &mut TestAppContext) {
        let windows = xx_core::windows_path::resolve_folder_argument(
            &xx_winapi::known_folders::KnownFolder::Windows
                .path()
                .unwrap(),
        )
        .unwrap();
        let drive = windows.ancestors().last().unwrap().to_owned();
        let tree = xx_du::scan_path(
            &drive,
            &xx_du::ScanOptions {
                exclude: vec!["*".into()],
                ..Default::default()
            },
            &AtomicBool::new(false).into(),
            |_, _| {},
        );
        assert!(tree.find(&windows).is_some());
        set_up(cx);
        let (view, cx) = cx.add_window_view(|_, cx| {
            DiskUsageView::with(drive, Default::default(), Some(tree), cx)
        });
        view.read_with(cx, |view, _| {
            let [trash, delete] = view.removal_items(std::slice::from_ref(&windows));
            assert_eq!(trash.id, "trash");
            assert_eq!(delete.id, "delete");
            assert!(trash.disabled && delete.disabled);
        });
    }

    #[gpui::test]
    fn a_change_in_the_folder_on_show_is_noticed(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let root = xx_core::paths::canonicalize(dir.path()).unwrap();
        std::fs::create_dir(root.join("sub")).unwrap();
        std::fs::write(root.join("a"), b"1234").unwrap();
        let (view, cx) = view(&root, cx);
        let mut changed = |zoom: &Path| {
            view.update(cx, |v, cx| {
                v.zoom_to(zoom.to_owned(), cx);
                v.watch_shown(cx);
            });
            cx.run_until_parked();
            view.read_with(cx, |v, _| v.current.changed)
        };
        assert!(!changed(&root));
        std::fs::write(root.join("a"), b"123456").unwrap();
        assert!(changed(&root));
        // The other folder is as it was.
        assert!(!changed(&root.join("sub")));
        // Skipped in this session: taken out of the map, and no news.
        view.update(cx, |v, cx| v.exclude(vec![root.join("a")], cx));
        cx.run_until_parked();
        assert!(!view.read_with(cx, |v, _| v.current.changed));
    }

    /// §5.6: zooming in and out grows and shrinks, and what a scan adds fades in.
    #[gpui::test]
    fn the_map_moves_from_one_view_to_the_next(cx: &mut TestAppContext) {
        use super::super::{Change, model};
        let dir = tempfile::tempdir().unwrap();
        let root = xx_core::paths::canonicalize(dir.path()).unwrap();
        std::fs::create_dir_all(root.join("sub/deep")).unwrap();
        std::fs::write(root.join("sub/deep/a.mkv"), vec![1; 50_000]).unwrap();
        std::fs::write(root.join("b.txt"), vec![1; 50_000]).unwrap();
        let (view, cx) = view(&root, cx);
        cx.run_until_parked();
        let tile = |v: &super::super::DiskUsageView, name: &str| {
            let s = v.snapshot.as_ref().unwrap();
            s.tiles[s.tile_for(&root.join(name)).unwrap()].rect
        };
        view.update(cx, |v, cx| {
            v.end_anim();
            let sub = tile(v, "sub");
            v.zoom_in(root.join("sub"), cx);
            assert_eq!(v.anim.as_ref().unwrap().change, Change::In(sub));
        });
        cx.run_until_parked();
        view.update(cx, |v, cx| {
            v.zoom_out(cx);
            assert_eq!(v.zoomed_out_of.as_deref(), Some(&*root.join("sub")));
        });
        cx.run_until_parked();
        view.update(cx, |v, cx| {
            let sub = tile(v, "sub");
            assert_eq!(v.anim.as_ref().unwrap().change, Change::Out(sub));
            assert_eq!(v.zoomed_out_of, None);
            v.end_anim();
            // The same view again, while a scan runs and after it.
            let again = |v: &super::super::DiskUsageView, tree| {
                model::build(tree, &v.request.lock().unwrap().clone())
            };
            let tree = v.tree.clone().unwrap();
            let snap = again(v, &tree);
            v.set_snapshot(snap, cx);
            assert!(v.anim.is_none());
            v.tree = None;
            let snap = again(v, &tree);
            v.set_snapshot(snap, cx);
            assert_eq!(v.anim.as_ref().unwrap().change, Change::Fade);
            let retired = v.retired.len();
            v.end_anim();
            assert_eq!(v.retired.len(), retired + 1, "the old image goes once");
        });
    }

    #[gpui::test]
    fn the_map_and_the_legend_have_keys(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let root = xx_core::paths::canonicalize(dir.path()).unwrap();
        std::fs::write(root.join("a.mkv"), vec![1; 50_000]).unwrap();
        std::fs::write(root.join("b.txt"), vec![1; 50_000]).unwrap();
        let (view, cx) = view(&root, cx);
        cx.update(|_, cx| cx.bind_keys(super::super::key_bindings()));
        cx.run_until_parked();
        let selected = |cx: &mut gpui::VisualTestContext| {
            view.read_with(cx, |v, _| {
                v.selected
                    .clone()
                    .map(|p| p.file_name().unwrap().to_owned())
            })
        };
        view.update_in(cx, |v, window, cx| window.focus(&v.map_focus, cx));
        cx.simulate_keystrokes("right");
        assert_eq!(selected(cx).unwrap(), "a.mkv", "the first one");
        cx.simulate_keystrokes("right down");
        assert_eq!(selected(cx).unwrap(), "b.txt");
        // The list's keys work here too.
        cx.simulate_keystrokes("n n");
        let sort = view.read_with(cx, |v, _| v.request.lock().unwrap().sort);
        assert!(sort.descending && sort.by == super::super::model::SortBy::Name);

        view.update_in(cx, |v, window, cx| window.focus(&v.legend_focus, cx));
        cx.simulate_keystrokes("down");
        cx.run_until_parked();
        let lit = |cx: &mut gpui::VisualTestContext| {
            view.read_with(cx, |v, _| {
                let r = v.request.lock().unwrap();
                (r.highlight, r.filter, r.legend_open)
            })
        };
        let class = lit(cx).0.expect("lit as under the pointer");
        cx.simulate_keystrokes("enter right");
        assert_eq!(lit(cx), (Some(class), Some(class), Some(class)));
        view.update_in(cx, |v, window, cx| window.focus(&v.map_focus, cx));
        cx.run_until_parked();
        assert_eq!(lit(cx).0, None, "the keyboard left");
        assert_eq!(lit(cx).1, Some(class));
    }

    /// A Mac's own folder for temporary files is one it won't clean.
    fn scratch() -> std::io::Result<tempfile::TempDir> {
        if cfg!(windows) {
            tempfile::tempdir()
        } else {
            tempfile::tempdir_in("/tmp")
        }
    }

    #[gpui::test]
    fn a_delete_from_the_map_is_a_job(cx: &mut TestAppContext) {
        let dir = scratch().unwrap();
        let root = xx_core::paths::canonicalize(dir.path()).unwrap();
        std::fs::create_dir(root.join("sub")).unwrap();
        std::fs::write(root.join("sub/a"), b"1234").unwrap();
        let (view, cx) = view(&root, cx);
        let jobs = tempfile::tempdir().unwrap();
        cx.update(|_, cx| crate::operations::init_in(jobs.path().to_owned(), cx));
        let cards = |cx: &mut gpui::VisualTestContext| {
            cx.update(|_, cx| {
                let operations = crate::operations::view(cx).unwrap();
                operations.read(cx).cards()
            })
        };
        let delete = |path: PathBuf, cx: &mut gpui::VisualTestContext| {
            view.update(cx, |v, cx| {
                let selection = v.checked(std::slice::from_ref(&path), cx).unwrap();
                v.delete(vec![path], selection, false, cx);
            });
            cx.run_until_parked();
            view.read_with(cx, |v, _| v.notice.clone().unwrap())
        };
        let said = delete(root.join("sub"), cx);
        assert!(said.starts_with("Deleted 1 item"), "{said}");
        assert!(!root.join("sub").exists());
        let gone = view.read_with(cx, |v, _| {
            v.tree.as_ref().unwrap().find(&root.join("sub")).is_none()
        });
        assert!(gone);
        assert!(cards(cx).is_empty(), "the map said it");
    }

    #[gpui::test]
    fn trash_from_the_map_asks_when_the_setting_is_on(cx: &mut TestAppContext) {
        let dir = scratch().unwrap();
        let root = xx_core::paths::canonicalize(dir.path()).unwrap();
        let file = root.join("a");
        std::fs::write(&file, b"1234").unwrap();
        let (view, cx) = view(&root, cx);
        view.update_in(cx, |v, window, cx| v.trash(vec![file.clone()], window, cx));
        cx.run_until_parked();
        view.read_with(cx, |v, _| assert!(v.confirm.is_some(), "{:?}", v.notice));
        assert!(file.exists());
    }

    #[gpui::test]
    fn a_tab_from_the_last_session_does_not_scan_by_itself(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        set_up(cx);
        let view = cx.new(|cx| DiskUsageView::restored(dir.path().to_owned(), cx));
        cx.run_until_parked();
        assert_eq!(view.read_with(cx, |v, _| v.state), ScanState::AskFirst);
        assert!(view.read_with(cx, |v, _| v.tree.is_none()));
    }
}
