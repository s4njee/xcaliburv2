//! Services and Quick Actions in the item menu (MAC-S7), and the user's shortcuts (MAC-S10).

use std::path::PathBuf;

use gpui::{AppContext, Context};
use mkit::context_menu::MenuItem;

use super::Shell;
use crate::mac_services::MacServices;

impl Shell {
    /// "Quick Actions" and "Services", as Finder has them, each only with something in it.
    pub(super) fn quick_actions(
        &self,
        targets: &[PathBuf],
        cx: &mut Context<Self>,
    ) -> Vec<MenuItem> {
        crate::mac_services::refresh(cx);
        let Some(shared) = cx.try_global::<MacServices>() else {
            return Vec::new();
        };
        let taking = xx_sys::services::for_files(&shared.services, targets);
        let mut quick = super::pictures::menu(targets);
        let mut services = Vec::new();
        for (i, service) in shared.services.iter().enumerate() {
            if taking.iter().any(|taken| std::ptr::eq(*taken, service)) {
                // "Preview/Open images" asks for a submenu nobody shows any more.
                let title = service.title.replace('/', " · ");
                let item = MenuItem::new(format!("mac-service:{i}"), title);
                if service.workflow {
                    quick.push(item);
                } else {
                    services.push(item);
                }
            }
        }
        if !shared.shortcuts.is_empty() {
            let shortcuts = (shared.shortcuts.iter().enumerate())
                .map(|(i, name)| MenuItem::new(format!("mac-shortcut:{i}"), name.clone()))
                .collect();
            if !quick.is_empty() {
                quick.push(MenuItem::separator());
            }
            quick.push(MenuItem::new("mac-shortcuts", "Shortcuts").submenu(shortcuts));
        }
        [
            ("quick-actions", "Quick Actions", quick),
            ("mac-services", "Services", services),
        ]
        .into_iter()
        .filter(|(_, _, items)| !items.is_empty())
        .map(|(id, name, items)| MenuItem::new(id, name).submenu(items))
        .collect()
    }

    /// Whether `id` was one of them.
    pub(super) fn run_mac_service(
        &mut self,
        id: &str,
        targets: &[PathBuf],
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(shared) = cx.try_global::<MacServices>() else {
            return false;
        };
        let at = |prefix| {
            id.strip_prefix(prefix)
                .and_then(|i| i.parse::<usize>().ok())
        };
        let paths = targets.to_vec();
        if let Some(service) = at("mac-service:")
            .and_then(|i| shared.services.get(i))
            .cloned()
        {
            // It may wait for another app, so not while this window is being worked on.
            cx.spawn(async move |this, cx| {
                if !xx_sys::services::run(&service, &paths) {
                    let _ = this.update(cx, |this, cx| {
                        this.status_notice(format!("“{}” didn't run", service.title), cx)
                    });
                }
            })
            .detach();
            return true;
        }
        if let Some(name) = at("mac-shortcut:")
            .and_then(|i| shared.shortcuts.get(i))
            .cloned()
        {
            self.status_notice(format!("Running “{name}”…"), cx);
            let shortcut = name.clone();
            let task = cx
                .background_spawn(async move { xx_sys::services::run_shortcut(&shortcut, &paths) });
            cx.spawn(async move |this, cx| {
                let result = task.await;
                let _ = this.update(cx, |this, cx| {
                    let text = match result {
                        Ok(()) => format!("“{name}” finished"),
                        Err(why) => format!("“{name}” didn't finish · {why}"),
                    };
                    this.status_notice(text, cx)
                });
            })
            .detach();
            return true;
        }
        false
    }
}
