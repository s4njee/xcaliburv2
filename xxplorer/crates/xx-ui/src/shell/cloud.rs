//! How the items of a cloud folder stand with their provider (MAC-C2): a badge in every view, a
//! column, and a row in the preview, the tooltip and Get Info.
//!
//! macOS answers one item at a time and says nothing when an upload starts or ends, so this
//! asks again while the folder is shown: what is on screen first, then the rest. Outside cloud
//! folders it asks once, about the folder, and stops. Windows is asked the same way (WIN-P06).

use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::path::PathBuf;
use std::time::Duration;

use gpui::{
    AnyElement, App, AppContext, Context, InteractiveElement, IntoElement, ParentElement, Role,
    StatefulInteractiveElement, Styled, Task, div,
};
use mkit::context_menu::MenuItem;
use xx_core::cloud::{CloudState, CloudStatus};
use xx_core::{Column, Entry, SortKey};

use super::Shell;
use crate::operations::CloudAction;
use crate::theme::Palette;
use crate::widgets::badge_icon;

/// Items asked about at once: a tenth of a second, so what scrolls into view isn't kept waiting.
const BATCH: usize = 128;
/// How often to look for new items, and to ask again about those still on their way.
const TICK: Duration = Duration::from_secs(1);
/// Ticks between asking again about what is on screen when nothing is on its way.
const IDLE_TICKS: usize = 5;

#[derive(Default)]
pub(super) struct CloudWatch {
    task: Option<Task<()>>,
    /// The folder last found to have something in the cloud: its list shows the badge column.
    column: Option<PathBuf>,
    /// The items drawn last.
    pub on_screen: Range<usize>,
    /// Answered, also if the answer was "not in the cloud".
    asked: HashSet<PathBuf>,
    /// Where to go on among the items on their way, when there are many.
    turn: usize,
}

/// A path's status, and whether its contents are missing here.
type Answers = HashMap<PathBuf, (Option<CloudStatus>, bool)>;

fn ask(paths: Vec<PathBuf>) -> Answers {
    if paths.is_empty() {
        return Answers::new();
    }
    let answer = |paths: &[PathBuf]| -> Vec<_> {
        paths
            .iter()
            .map(|path| {
                let status = xx_sys::cloud::status(path);
                (path.clone(), (status, xx_core::cloud::online_only(path)))
            })
            .collect()
    };
    std::thread::scope(|scope| {
        let readers: Vec<_> = paths
            .chunks(paths.len().div_ceil(xx_sys::cloud::READERS))
            .map(|part| scope.spawn(move || answer(part)))
            .collect();
        readers
            .into_iter()
            .flat_map(|reader| reader.join().unwrap_or_default())
            .collect()
    })
}

impl Shell {
    /// ⌘⇧I, as in Finder.
    pub(super) fn go_cloud_drive(&mut self, cx: &mut Context<Self>) {
        let drive = crate::volumes::cloud_places(cx)
            .into_iter()
            .find(|place| place.name == xx_sys::cloud::ICLOUD_DRIVE);
        match drive {
            Some(place) => self.navigate(place.path, cx),
            None => self.status_notice("iCloud Drive isn't set up here".to_owned(), cx),
        }
    }

    /// The selected items that a provider has. Files left out of syncing exist only here.
    fn selected_cloud_items(&self) -> Vec<&Entry> {
        (self.listing.selected_entries().into_iter())
            .filter(|e| e.online_only || e.cloud.is_some())
            .filter(|e| e.cloud_state() != Some(CloudState::NotSynced))
            .collect()
    }

    /// Finder's commands for cloud items (MAC-C3). A folder can hold both kinds, so it gets both.
    pub(super) fn cloud_menu(&self) -> Vec<MenuItem> {
        #[cfg(target_os = "linux")]
        if let Some(menu) = self.sync_client_menu() {
            return menu;
        }
        let items = self.selected_cloud_items();
        if items.is_empty() {
            return Vec::new();
        }
        // Looking at the marks of a huge selection would keep the menu waiting.
        let some = &items[..items.len().min(200)];
        let kept: Vec<bool> = (some.iter())
            .map(|e| xx_sys::downloads::is_kept(&e.path))
            .collect();
        let all_kept = kept.iter().all(|kept| *kept);
        let mut menu = Vec::new();
        if items.iter().any(|e| e.online_only || e.is_dir) {
            menu.push(
                MenuItem::new(
                    "cloud-get",
                    crate::words::on_windows("Download now", "Download Now"),
                )
                .icon("icons/cloud-download.svg"),
            );
        }
        if some
            .iter()
            .zip(&kept)
            .any(|(e, kept)| !e.online_only && !kept)
        {
            menu.push(
                MenuItem::new(
                    "cloud-remove",
                    crate::words::on_windows("Free up space", "Remove Download"),
                )
                .icon("icons/cloud.svg"),
            );
        }
        menu.push(
            MenuItem::new(
                if all_kept {
                    "cloud-let-go"
                } else {
                    "cloud-keep"
                },
                crate::words::on_windows("Always keep on this device", "Keep Downloaded"),
            )
            .checked(all_kept),
        );
        let shared = (items.iter()).any(|e| e.cloud.as_ref().is_some_and(|status| status.shared));
        // "Share…" is there for every item; this one says who already has it.
        if shared {
            menu.push(MenuItem::new("share-files", "Manage Sharing…").icon("icons/users.svg"));
        }
        menu
    }

    /// What Nextcloud or ownCloud offers for the selection, under the client's name as in Dolphin
    /// (V19). None if no client has it.
    #[cfg(target_os = "linux")]
    fn sync_client_menu(&self) -> Option<Vec<MenuItem>> {
        let clients = xx_sys::sync_clients::session();
        let paths = self.selected_paths();
        clients.name_of(paths.first()?)?;
        let menu = clients.menu(&paths).map(|menu| {
            let rows = (menu.actions.iter()).map(|action| {
                MenuItem::new(format!("cloud-client:{}", action.command), &action.label)
                    .disabled(!action.enabled)
            });
            MenuItem::new("cloud-client", menu.title)
                .icon("icons/cloud.svg")
                .submenu(rows.collect::<Vec<_>>())
        });
        Some(menu.into_iter().collect())
    }

    #[cfg(target_os = "linux")]
    fn run_sync_client_item(&mut self, command: &str, cx: &mut Context<Self>) {
        let paths = self.selected_paths();
        for path in &paths {
            self.cloud_item_changed(path);
        }
        let command = command.to_owned();
        let task = cx
            .background_spawn(async move { xx_sys::sync_clients::session().run(&command, &paths) });
        cx.spawn(async move |this, cx| {
            if let Err(error) = task.await {
                let _ = this.update(cx, |this, cx| {
                    this.status_notice(format!("The sync client didn't take it · {error}"), cx);
                });
            }
        })
        .detach();
    }

    pub(super) fn run_cloud_item(&mut self, id: &str, cx: &mut Context<Self>) {
        #[cfg(target_os = "linux")]
        if let Some(command) = id.strip_prefix("cloud-client:") {
            return self.run_sync_client_item(command, cx);
        }
        let action = match id {
            "cloud-get" => CloudAction::Download,
            "cloud-remove" => CloudAction::Remove,
            "cloud-keep" => CloudAction::Keep,
            "cloud-let-go" => CloudAction::LetGo,
            _ => return,
        };
        let paths: Vec<PathBuf> = (self.selected_cloud_items().into_iter())
            // What isn't here has no download to remove.
            .filter(|e| action != CloudAction::Remove || !e.online_only)
            .map(|e| e.path.clone())
            .collect();
        for path in &paths {
            self.cloud_item_changed(path);
        }
        crate::operations::enqueue_cloud(action, paths, cx);
    }

    /// The listing was replaced: forget what was asked about the last one.
    pub(super) fn forget_cloud(&mut self) {
        // The column stays while the same folder is read again, so it doesn't flicker.
        self.cloud = CloudWatch {
            column: self.cloud.column.take(),
            ..CloudWatch::default()
        };
    }

    /// Whether the list shows a column for the badges, beside the names as in Finder.
    pub(super) fn has_cloud_column(&self) -> bool {
        self.cloud.column.as_ref() == Some(&self.location)
    }

    /// The item changed on disk, so ask about it again.
    pub(super) fn cloud_item_changed(&mut self, path: &std::path::Path) {
        self.cloud.asked.remove(path);
    }

    /// Ask about the listed items, and keep asking while they are shown.
    pub(super) fn follow_cloud(&mut self, cx: &mut Context<Self>) {
        self.cloud.task = None;
        if !xx_sys::cloud::available() || !self.visible || self.is_trash() {
            return;
        }
        let folder = self.location.clone();
        self.cloud.task = Some(cx.spawn(async move |this, cx| {
            let whole_folder = cx
                .background_spawn(async move { xx_sys::cloud::is_cloud_folder(&folder) })
                .await;
            let mut idle = 0;
            loop {
                let Ok(next) = this.update(cx, |this, cx| {
                    let column = this.has_cloud_column();
                    let next = this.cloud_items(whole_folder, idle);
                    if this.has_cloud_column() != column {
                        cx.notify();
                    }
                    next
                }) else {
                    return;
                };
                let Some(paths) = next else { return };
                let pause = paths.len() < BATCH;
                let found = !paths.is_empty();
                if found {
                    let answers = cx.background_spawn(async move { ask(paths) }).await;
                    if this
                        .update(cx, |this, cx| this.cloud_answered(answers, cx))
                        .is_err()
                    {
                        return;
                    }
                }
                idle = if found { 1 } else { idle + 1 };
                if pause {
                    cx.background_executor().timer(TICK).await;
                }
            }
        }));
    }

    /// What to ask about next. None: nothing here is in the cloud.
    fn cloud_items(&mut self, whole_folder: bool, idle: usize) -> Option<Vec<PathBuf>> {
        let entries = self.listing.entries();
        let in_cloud = |e: &&Entry| whole_folder || xx_sys::cloud::below_a_root(&e.path);
        // A search or Recents can find cloud files from anywhere.
        let some = whole_folder || (self.is_searching() && entries.iter().any(|e| in_cloud(&e)));
        self.cloud.column = some.then(|| self.location.clone());
        if !some {
            return None;
        }
        if self.covered() || self.listing.loading {
            return Some(Vec::new());
        }
        let shown = self.cloud.on_screen.clone();
        let shown = &entries[shown.start.min(entries.len())..shown.end.min(entries.len())];
        let asked = &self.cloud.asked;
        let new = |e: &&Entry| in_cloud(e) && !asked.contains(&e.path);
        let mut next: Vec<PathBuf> = (shown.iter().filter(new))
            .take(BATCH)
            .map(|e| e.path.clone())
            .collect();
        if next.is_empty() && (asked.len() < entries.len()) {
            next = (entries.iter().filter(new))
                .take(BATCH)
                .map(|e| e.path.clone())
                .collect();
        }
        if !next.is_empty() {
            return Some(next);
        }
        let on_its_way: Vec<&Entry> = entries
            .iter()
            .filter(|e| e.cloud_state().is_some_and(CloudState::is_unsettled))
            .collect();
        if on_its_way.is_empty() && idle < IDLE_TICKS {
            return Some(next);
        }
        // Fewer than a batch, which would be asked about without a pause.
        let room = BATCH - 1;
        next.extend(
            (shown.iter().filter(in_cloud))
                .take(room)
                .map(|e| e.path.clone()),
        );
        let seen: HashSet<PathBuf> = next.iter().cloned().collect();
        let n = on_its_way.len();
        let from = self.cloud.turn % n.max(1);
        let more: Vec<PathBuf> = (0..n)
            .map(|i| &on_its_way[(from + i) % n].path)
            .filter(|path| !seen.contains(*path))
            .take(room - next.len())
            .cloned()
            .collect();
        self.cloud.turn = from + more.len();
        next.extend(more);
        Some(next)
    }

    fn cloud_answered(&mut self, mut answers: Answers, cx: &mut Context<Self>) {
        let resort = self.listing.sort().key == SortKey::Column(Column::CloudStatus);
        self.cloud.asked.extend(answers.keys().cloned());
        let mut changed = false;
        self.listing.update_entries(|e| {
            let Some((status, online_only)) = answers.remove(&e.path) else {
                return false;
            };
            if e.cloud == status && e.online_only == online_only {
                return false;
            }
            (e.cloud, e.online_only) = (status, online_only);
            changed = true;
            resort
        });
        if changed {
            cx.notify();
        }
    }
}

pub(super) fn has_badge(e: &Entry) -> bool {
    e.cloud_state()
        .is_some_and(|state| state != CloudState::Downloaded)
}

/// The badge for an item that isn't simply here, as in Finder: None for the rest.
pub(super) fn badge(e: &Entry, p: Palette, cx: &App) -> Option<AnyElement> {
    let state = e.cloud_state()?;
    let name = match state {
        CloudState::Downloaded => return None,
        CloudState::Problem => "cloud-alert",
        CloudState::WaitingToUpload | CloudState::WaitingToDownload | CloudState::Syncing => {
            "cloud-waiting"
        }
        CloudState::Uploading => "cloud-upload",
        CloudState::Downloading => "cloud-download",
        CloudState::OnlineOnly => "cloud",
        CloudState::NotSynced => "cloud-off",
    };
    Some(
        div()
            .id("cloud-badge")
            .role(Role::Image)
            .aria_label(state.label())
            .flex_none()
            .child(badge_icon(name, 18., 14., p.dark, cx))
            .into_any_element(),
    )
}

/// The "Cloud" row of the preview and the tooltip. An online-only item has a row of its own
/// that says how to get it.
pub(super) fn detail(e: &Entry) -> Option<(&'static str, String)> {
    let status = e.cloud.as_ref()?;
    (status.state != CloudState::OnlineOnly).then(|| ("Cloud", status.text()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{Entity, TestAppContext, VisualTestContext};
    use xx_core::ViewMode;
    use xx_core::cloud::pretend_status;

    fn open<'a>(
        folder: &std::path::Path,
        cx: &'a mut TestAppContext,
    ) -> (Entity<Shell>, &'a mut VisualTestContext) {
        cx.update(|cx| {
            crate::theme::apply(
                crate::theme::ThemeChoice::Dark,
                gpui::WindowAppearance::Dark,
                cx,
            );
            cx.set_global(crate::Views(xx_core::ViewStore::default()));
        });
        let folder = folder.to_path_buf();
        let (shell, cx) = cx.add_window_view(|_, cx| Shell::new(folder, cx));
        settle(cx);
        (shell, cx)
    }

    fn settle(cx: &mut VisualTestContext) {
        cx.run_until_parked();
        cx.executor().advance_clock(TICK * (IDLE_TICKS as u32 + 2));
        cx.run_until_parked();
    }

    fn states(
        shell: &Entity<Shell>,
        cx: &mut VisualTestContext,
    ) -> Vec<(String, Option<CloudState>)> {
        cx.update(|_, cx| {
            let entries = shell.read(cx).listing.entries();
            (entries.iter())
                .map(|e| (e.display_name.clone(), e.cloud_state()))
                .collect()
        })
    }

    #[gpui::test]
    fn badges_follow_uploads_and_downloads_in_every_view(cx: &mut TestAppContext) {
        use CloudState::*;
        let temp = tempfile::tempdir().unwrap();
        let path = |name: &str| temp.path().join(name);
        for name in ["a", "b", "c", "d"] {
            std::fs::write(path(name), name).unwrap();
        }
        let set = |name: &str, state: CloudState| pretend_status(&path(name), Some(state.into()));
        set("a", Downloaded);
        set("b", Uploading);
        set("c", OnlineOnly);
        let (shell, cx) = open(temp.path(), cx);
        let expect = |list: &[(&str, Option<CloudState>)]| -> Vec<_> {
            list.iter().map(|(n, s)| (n.to_string(), *s)).collect()
        };
        assert_eq!(
            states(&shell, cx),
            expect(&[
                ("a", Some(Downloaded)),
                ("b", Some(Uploading)),
                ("c", Some(OnlineOnly)),
                ("d", None),
            ])
        );
        assert!(cx.update(|_, cx| shell.read(cx).has_cloud_column()));
        assert!(cx.debug_bounds("cloud-column").is_some());
        // Nothing changes on disk here, so only asking again can tell.
        set("b", Downloaded);
        pretend_status(
            &path("a"),
            Some(CloudStatus {
                state: Problem,
                problem: Some("Full".into()),
                shared: false,
            }),
        );
        settle(cx);
        for mode in [ViewMode::Icons, ViewMode::Columns, ViewMode::List] {
            cx.update(|_, cx| shell.update(cx, |shell, cx| shell.set_view_mode(mode, cx)));
            settle(cx);
            assert_eq!(states(&shell, cx)[1].1, Some(Downloaded), "{mode:?}");
            let shown = cx.update(|_, cx| shell.read(cx).cloud.on_screen.clone());
            assert_eq!(shown.start, 0, "{mode:?}");
            assert!(shown.end >= 4, "{mode:?}: {shown:?}");
        }
        let detail = cx.update(|_, cx| detail(&shell.read(cx).listing.entries()[0]));
        assert_eq!(detail, Some(("Cloud", "Problem: Full".into())));

        // Sorted by the column, a change moves the item.
        cx.update(|_, cx| {
            shell.update(cx, |shell, cx| {
                shell.toggle_column(Column::CloudStatus, cx);
                shell.set_sort_key(SortKey::Column(Column::CloudStatus), cx);
            })
        });
        set("b", WaitingToUpload);
        settle(cx);
        let names: Vec<_> = states(&shell, cx).into_iter().map(|(n, _)| n).collect();
        assert_eq!(names, ["a", "b", "c", "d"]);
        set("c", Problem);
        set("a", Downloaded);
        settle(cx);
        let names: Vec<_> = states(&shell, cx).into_iter().map(|(n, _)| n).collect();
        assert_eq!(names, ["c", "b", "a", "d"]);

        // A hidden tab asks nothing.
        cx.update(|_, cx| shell.update(cx, |shell, cx| shell.set_visible(false, cx)));
        assert!(cx.update(|_, cx| shell.read(cx).cloud.task.is_none()));
        for name in ["a", "b", "c"] {
            pretend_status(&path(name), None);
        }
    }

    #[gpui::test]
    fn a_big_folder_is_read_whole_and_what_is_on_screen_first(cx: &mut TestAppContext) {
        let temp = tempfile::tempdir().unwrap();
        let count = 3 * BATCH + 7;
        for n in 0..count {
            std::fs::write(temp.path().join(format!("{n:04}")), "").unwrap();
        }
        let last = temp.path().join(format!("{:04}", count - 1));
        pretend_status(&last, Some(CloudState::OnlineOnly.into()));
        let (shell, cx) = open(temp.path(), cx);
        cx.update(|_, cx| {
            shell.update(cx, |shell, cx| {
                assert_eq!(shell.cloud.asked.len(), count);
                assert_eq!(
                    shell.listing.entries()[count - 1].cloud_state(),
                    Some(CloudState::OnlineOnly)
                );
                // Scrolled to the end, with nothing asked yet.
                shell.forget_cloud();
                shell.cloud.on_screen = count - 5..count;
                let next = shell.cloud_items(true, 0).unwrap();
                assert_eq!((next.len(), next.last()), (5, Some(&last)));
                shell.cloud.asked.extend(next);
                assert_eq!(shell.cloud_items(true, 0).unwrap().len(), BATCH);
                let _ = cx;
            })
        });
        pretend_status(&last, None);
    }

    #[cfg(unix)]
    #[gpui::test]
    fn cloud_items_have_finders_commands(cx: &mut TestAppContext) {
        use CloudState::*;
        // The mark for kept items needs a disk with attributes, which /tmp may not be.
        let temp = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR")).unwrap();
        let root = temp.path().canonicalize().unwrap();
        for name in ["gone", "here", "kept", "local", "own"] {
            std::fs::write(root.join(name), name).unwrap();
        }
        let _pretend = xx_core::cloud::pretend_online_only(&root.join("gone"));
        let states = [
            ("gone", OnlineOnly),
            ("here", Downloaded),
            ("kept", Downloaded),
            ("local", NotSynced),
        ];
        for (name, state) in states {
            pretend_status(&root.join(name), Some(state.into()));
        }
        xx_sys::downloads::set_kept(&root.join("kept"), true).unwrap();
        let (shell, cx) = open(&root, cx);
        let mut menu = |names: &[&str]| -> Vec<(String, bool)> {
            cx.update(|_, cx| {
                shell.update(cx, |shell, _| {
                    let all: Vec<_> = (shell.listing.entries().iter())
                        .map(|e| e.display_name.clone())
                        .collect();
                    shell.listing.clear_selection();
                    for name in names {
                        let at = all.iter().position(|n| n == name).unwrap();
                        shell.listing.toggle(at);
                    }
                    (shell.cloud_menu().iter())
                        .map(|item| (item.id.to_string(), item.checked == Some(true)))
                        .collect()
                })
            })
        };
        let item = |id: &str| (id.to_owned(), false);
        assert_eq!(menu(&["gone"]), [item("cloud-get"), item("cloud-keep")]);
        assert_eq!(menu(&["here"]), [item("cloud-remove"), item("cloud-keep")]);
        assert_eq!(menu(&["kept"]), [("cloud-let-go".to_owned(), true)]);
        assert_eq!(menu(&["local"]), []);
        assert_eq!(menu(&["own"]), []);
        assert_eq!(
            menu(&["gone", "here", "kept", "own"]),
            [item("cloud-get"), item("cloud-remove"), item("cloud-keep"),]
        );
        for (name, _) in states {
            pretend_status(&root.join(name), None);
        }
    }

    #[gpui::test]
    fn the_sidebar_opens_icloud_drive(cx: &mut TestAppContext) {
        let temp = tempfile::tempdir().unwrap();
        let drive = temp.path().join("drive");
        std::fs::create_dir(&drive).unwrap();
        let (shell, cx) = open(temp.path(), cx);
        cx.update(|_, cx| shell.update(cx, |shell, cx| shell.go_cloud_drive(cx)));
        assert!(
            cx.update(|_, cx| shell.read(cx).notice.is_some()),
            "there is none yet"
        );
        cx.update(|_, cx| {
            cx.set_global(crate::volumes::CloudPlaces(vec![
                xx_sys::cloud::CloudPlace {
                    name: xx_sys::cloud::ICLOUD_DRIVE.into(),
                    path: drive.clone(),
                },
            ]));
            shell.update(cx, |shell, cx| shell.go_cloud_drive(cx));
        });
        settle(cx);
        assert_eq!(cx.update(|_, cx| shell.read(cx).location.clone()), drive);
    }

    #[gpui::test]
    fn an_ordinary_folder_is_asked_about_once(cx: &mut TestAppContext) {
        let temp = tempfile::tempdir().unwrap();
        std::fs::write(temp.path().join("a"), "").unwrap();
        let (shell, cx) = open(temp.path(), cx);
        cx.update(|_, cx| {
            shell.update(cx, |shell, _| {
                assert!(shell.cloud.asked.is_empty());
                assert_eq!(shell.cloud_items(false, 0), None);
                assert!(!shell.has_cloud_column());
            })
        });
        assert!(cx.debug_bounds("cloud-column").is_none());
    }
}
