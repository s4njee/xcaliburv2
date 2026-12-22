//! Present matching KDE service actions in the file context menu.

use std::path::PathBuf;

use gpui::{App, AppContext, Context, Global};
use mkit::context_menu::MenuItem;
use xx_desktop::servicemenus::{Priority, ServiceMenu, load};

use super::Shell;

struct Services(Vec<ServiceMenu>);
impl Global for Services {}

/// A service menu action as Settings lists it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ServiceAction {
    pub name: String,
    pub label: String,
    pub submenu: Option<String>,
}

pub(crate) fn init(cx: &mut App) {
    let task = cx.background_spawn(async { load() });
    cx.spawn(async move |cx| {
        let menus = task.await;
        cx.update(|cx| cx.set_global(Services(menus)));
    })
    .detach();
}

/// An installed service menu sets a file of this type as the wallpaper (V16: then ours isn't
/// shown, so there are no two rows for it).
#[cfg(target_os = "linux")]
pub(super) fn sets_wallpaper(mime: &str, cx: &App) -> bool {
    let Some(services) = cx.try_global::<Services>() else {
        return false;
    };
    let db = &cx.global::<crate::Desktop>().mime;
    let mimes = [mime.to_owned()];
    services
        .0
        .iter()
        .any(|menu| menu.matches(db, &mimes, "file") && xx_desktop::wallpaper::offered_by(menu))
}

impl Shell {
    pub(super) fn service_items(&self, targets: &[PathBuf], cx: &App) -> Vec<MenuItem> {
        let Some(services) = cx.try_global::<Services>() else {
            return Vec::new();
        };
        if targets.is_empty() || services.0.is_empty() {
            return Vec::new();
        }
        let db = &cx.global::<crate::Desktop>().mime;
        let selection = self.listing.selected_entries();
        let mimes: Vec<_> = targets
            .iter()
            .map(|path| {
                selection
                    .iter()
                    .find(|entry| &entry.path == path)
                    .and_then(|entry| entry.mime.as_deref())
                    .map(str::to_owned)
                    .unwrap_or_else(|| db.guess(path, path.is_dir()))
            })
            .collect();
        let mut top = Vec::new();
        let mut inline = Vec::new();
        let mut submenus: Vec<(String, Vec<MenuItem>)> = Vec::new();
        // S34: turned off in Settings or in Dolphin.
        let off = crate::menu_choices::services_off(cx);
        for (menu_index, menu) in services.0.iter().enumerate() {
            if !menu.matches(db, &mimes, "file") {
                continue;
            }
            let actions = menu
                .actions
                .iter()
                .enumerate()
                .filter(|(_, entry)| !off.contains(menu.action_name(entry)))
                .map(|(action_index, entry)| {
                    MenuItem::new(
                        format!("service:{menu_index}:{action_index}"),
                        entry.name.clone(),
                    )
                });
            let actions: Vec<MenuItem> = actions.collect();
            if actions.is_empty() {
                continue;
            }
            if let Some(submenu) = &menu.submenu {
                if let Some((_, group)) = submenus.iter_mut().find(|(name, _)| name == submenu) {
                    group.extend(actions);
                } else {
                    submenus.push((submenu.clone(), actions));
                }
            } else if menu.priority == Priority::TopLevel {
                top.extend(actions);
            } else {
                inline.extend(actions);
            }
        }
        inline.extend(
            submenus
                .into_iter()
                .enumerate()
                .map(|(i, (title, children))| {
                    MenuItem::new(format!("service-submenu:{i}"), title).submenu(children)
                }),
        );
        if !inline.is_empty() {
            top.push(MenuItem::new("service-menu", "Actions").submenu(inline));
        }
        top
    }

    /// Every installed service menu action, for Settings ▸ Context menu (S34): its name,
    /// its label, and the submenu it sits in.
    pub(crate) fn all_service_actions(cx: &App) -> Vec<ServiceAction> {
        let Some(services) = cx.try_global::<Services>() else {
            return Vec::new();
        };
        let mut out: Vec<ServiceAction> = Vec::new();
        for menu in &services.0 {
            for entry in &menu.actions {
                let name = menu.action_name(entry).to_owned();
                if out.iter().any(|a| a.name == name) {
                    continue;
                }
                out.push(ServiceAction {
                    name,
                    label: entry.name.clone(),
                    submenu: menu.submenu.clone(),
                });
            }
        }
        out.sort_by(|a, b| {
            (a.submenu.as_deref().unwrap_or(""), a.label.to_lowercase())
                .cmp(&(b.submenu.as_deref().unwrap_or(""), b.label.to_lowercase()))
        });
        out
    }

    pub(super) fn launch_service(&mut self, id: &str, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        let Some((menu, action)) = id.split_once(':').and_then(|(menu, action)| {
            Some((menu.parse::<usize>().ok()?, action.parse::<usize>().ok()?))
        }) else {
            return;
        };
        let Some(entry) = cx
            .try_global::<Services>()
            .and_then(|services| services.0.get(menu))
            .and_then(|service| service.actions.get(action))
            .cloned()
        else {
            return;
        };
        self.launch_entry(entry, paths, cx);
    }
}
