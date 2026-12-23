//! Explicit handoff into the separately installed image and document viewer.

use gpui::{AnyElement, App, Context};
use xx_core::Entry;

use super::Shell;
use crate::theme::Palette;

pub(super) const LABEL: &str = "Open in xview";
pub(super) const MENU_ID: &str = "open-in-xview";

pub(super) fn eligible(entries: &[&Entry], cx: &App) -> bool {
    #[cfg(target_os = "linux")]
    {
        let Some(desktop) = cx.try_global::<crate::Desktop>() else {
            return false;
        };
        let Some(viewer) = desktop.apps.xview() else {
            return false;
        };
        !entries.is_empty()
            && entries.iter().all(|entry| {
                if entry.is_dir
                    || entry.online_only
                    || !entry.path.is_absolute()
                    || (entry.mode != 0 && !entry.is_regular_file())
                {
                    return false;
                }
                let mime = entry
                    .mime
                    .as_deref()
                    .map(str::to_owned)
                    .unwrap_or_else(|| desktop.mime.guess(&entry.path, false));
                let mime = desktop.mime.canonical(&mime);
                viewer
                    .mime_types
                    .iter()
                    .any(|kind| desktop.mime.canonical(kind) == mime)
            })
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (entries, cx);
        false
    }
}

impl Shell {
    pub(super) fn launch_xview(&mut self, files: Vec<std::path::PathBuf>, cx: &mut Context<Self>) {
        #[cfg(target_os = "linux")]
        {
            use gpui::AppContext as _;
            let Some(viewer) = cx
                .try_global::<crate::Desktop>()
                .and_then(|desktop| desktop.apps.xview().cloned())
            else {
                self.status_notice("xview isn't available".into(), cx);
                return;
            };
            if files.is_empty() {
                return;
            }
            let task = cx.background_spawn(async move {
                let opts = xx_desktop::launch::Launch {
                    activation_token: xx_sys::activation::request_token(&viewer.id),
                    ..Default::default()
                };
                xx_desktop::launch::launch(&viewer, &files, &opts)
            });
            cx.spawn(async move |this, cx| {
                if let Err(error) = task.await {
                    let _ = this.update(cx, |shell, cx| {
                        shell.status_notice(format!("Could not launch xview · {error}"), cx);
                    });
                }
            })
            .detach();
        }
        #[cfg(not(target_os = "linux"))]
        let _ = (files, cx);
    }

    pub(super) fn xview_button(
        &self,
        id: &'static str,
        entry: &Entry,
        p: Palette,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        use gpui::{IntoElement, ParentElement, StatefulInteractiveElement};
        if !eligible(&[entry], cx) {
            return None;
        }
        let path = entry.path.clone();
        Some(
            super::preview::action_button(id, p, false)
                .aria_label(LABEL)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.launch_xview(vec![path.clone()], cx);
                }))
                .child(LABEL)
                .into_any_element(),
        )
    }
}
