//! Set as Wallpaper and Print… in the file menu (V16), on Linux.
//! - Set as Wallpaper: one picture, on Plasma, through Plasma's own tool; not offered when an
//!   installed service menu already does it.
//! - Print…: one PDF, picture or text file, through the desktop portal's print dialog.

use std::path::{Path, PathBuf};

use gpui::{App, AppContext, Context};
use mkit::context_menu::MenuItem;
use xx_sys::print::Printable;

use super::Shell;

fn file_name(path: &Path) -> String {
    path.file_name().map_or_else(
        || path.display().to_string(),
        |n| n.to_string_lossy().into_owned(),
    )
}

impl Shell {
    /// The MIME type of the one file selected, or `None` for a folder or several items.
    fn single_file_mime(&self, targets: &[PathBuf], cx: &App) -> Option<(PathBuf, String)> {
        let [path] = targets else { return None };
        let selection = self.listing.selected_entries();
        let entry = selection.iter().find(|e| &e.path == path);
        if entry.map_or_else(|| path.is_dir(), |e| e.is_dir) {
            return None;
        }
        let mime = entry
            .and_then(|e| e.mime.as_deref().map(str::to_owned))
            .unwrap_or_else(|| cx.global::<crate::Desktop>().mime.guess(path, false));
        Some((path.clone(), mime))
    }

    pub(super) fn wallpaper_print_items(&self, targets: &[PathBuf], cx: &App) -> Vec<MenuItem> {
        let Some((_, mime)) = self.single_file_mime(targets, cx) else {
            return Vec::new();
        };
        let mut items = Vec::new();
        if xx_desktop::wallpaper::shows(&mime)
            && xx_desktop::wallpaper::plasma_tool().is_some()
            && !super::service_menus::sets_wallpaper(&mime, cx)
        {
            items.push(MenuItem::new("set-wallpaper", "Set as Wallpaper").icon("icons/image.svg"));
        }
        let ancestry = cx.global::<crate::Desktop>().mime.ancestry(&mime);
        if Printable::of(&mime, &ancestry).is_some() {
            items.push(MenuItem::new("print-file", "Print…").icon("icons/printer.svg"));
        }
        items
    }

    pub(super) fn set_wallpaper(&mut self, targets: Vec<PathBuf>, cx: &mut Context<Self>) {
        let ([image], Some(tool)) = (targets.as_slice(), xx_desktop::wallpaper::plasma_tool())
        else {
            return;
        };
        let (image, name) = (image.clone(), file_name(image));
        let task = cx.background_spawn(async move { xx_desktop::wallpaper::set(&tool, &image) });
        cx.spawn(async move |shell, cx| {
            let notice = match task.await {
                Ok(()) => format!("Set “{name}” as the wallpaper"),
                Err(error) => format!("Could not set “{name}” as the wallpaper · {error}"),
            };
            let _ = shell.update(cx, |shell, cx| shell.status_notice(notice, cx));
        })
        .detach();
    }

    pub(super) fn print_file(&mut self, targets: Vec<PathBuf>, cx: &mut Context<Self>) {
        let Some((path, mime)) = self.single_file_mime(&targets, cx) else {
            return;
        };
        let ancestry = cx.global::<crate::Desktop>().mime.ancestry(&mime);
        let Some(kind) = Printable::of(&mime, &ancestry) else {
            return;
        };
        let name = file_name(&path);
        self.status_notice(format!("Printing “{name}”…"), cx);
        // The dialog stays open as long as the user likes: the wait is off the UI thread.
        let task = cx.background_spawn(async move { xx_sys::print::print(&path, kind) });
        cx.spawn(async move |shell, cx| {
            let notice = match task.await {
                Ok(true) => format!("Printed “{name}”"),
                Ok(false) => format!("Didn't print “{name}”: the print dialog was cancelled"),
                Err(error) => format!("Could not print “{name}” · {error:#}"),
            };
            let _ = shell.update(cx, |shell, cx| shell.status_notice(notice, cx));
        })
        .detach();
    }
}
