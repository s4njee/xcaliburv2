//! Rotate (V6), and on a Mac Markup and Create PDF (MAC-S11): in the item menu, under the
//! gallery's preview and in Quick Look.

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use gpui::{AnyElement, AppContext, Context, IntoElement, ParentElement, Styled, div, prelude::*};
use mkit::button::{Button, Size, Variant};
use mkit::context_menu::MenuItem;
use xx_core::Entry;
#[cfg(target_os = "macos")]
use xx_sys::pictures;

use super::Shell;
use crate::scale::px;

#[cfg(target_os = "macos")]
const PREVIEW: &str = "/System/Applications/Preview.app";

/// Whether a file of this name can be turned.
fn turns(path: &Path) -> bool {
    // Files aren't changed in place there yet.
    if cfg!(windows) {
        return false;
    }
    #[cfg(target_os = "macos")]
    if pictures::turns(path) {
        return true;
    }
    xx_meta::turns(path)
}

/// Turn one picture. A JPEG only has its mark changed, as one Undo step with the others.
fn turn(batch: &mut xx_ops::EditBatch, path: &Path, right: bool) -> anyhow::Result<()> {
    #[cfg(target_os = "macos")]
    if !xx_meta::turns(path) {
        return Ok(pictures::rotate(path, right)?);
    }
    let before = std::fs::metadata(path)?.modified()?;
    batch.edit(path, false, |file| {
        xx_meta::apply(file, &xx_meta::Change::Turn { right })?;
        // Thumbnails go by the second, and two turns can fall in one.
        let next = before + Duration::from_secs(1);
        if file.metadata()?.modified()? < next {
            file.set_modified(next)?;
        }
        Ok(())
    })?;
    Ok(())
}

/// Says how many turned, and what went wrong first. Blocking.
fn turn_all(
    history: &xx_ops::UndoHistory,
    files: &[PathBuf],
    right: bool,
) -> (usize, Option<String>) {
    let mut batch = match history.begin_edit() {
        Ok(batch) => batch,
        Err(error) => return (0, Some(format!("{error:#}"))),
    };
    let (mut turned, mut failed) = (0, None);
    for path in files {
        match turn(&mut batch, path, right) {
            Ok(()) => turned += 1,
            Err(error) => {
                let name = path.file_name().unwrap_or_default().to_string_lossy();
                failed.get_or_insert_with(|| format!("“{name}”: {error:#}"));
            }
        }
    }
    (turned, failed)
}

pub(super) fn menu(targets: &[PathBuf]) -> Vec<MenuItem> {
    let mut items = Vec::new();
    // Names are enough to say no, and a huge selection needn't be looked through.
    if targets.is_empty() || targets.len() > 2_000 {
        return items;
    }
    if targets.iter().all(|path| turns(path)) {
        items.push(MenuItem::new("picture:left", "Rotate Left"));
        items.push(MenuItem::new("picture:right", "Rotate Right"));
    }
    #[cfg(target_os = "macos")]
    if targets.iter().all(|path| pictures::fits_pdf(path)) {
        items.push(MenuItem::new("picture:markup", "Markup in Preview"));
        let pdf = |path: &PathBuf| {
            path.extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("pdf"))
        };
        if targets.len() > 1 || !pdf(&targets[0]) {
            items.push(MenuItem::new("picture:pdf", "Create PDF"));
        }
    }
    items
}

/// What the gallery offers for the files in it: a button's name and what it does.
fn actions(targets: &[PathBuf]) -> Vec<(String, String)> {
    let rest = menu(targets)
        .into_iter()
        .filter(|item| item.id != "picture:right");
    let rest = rest.map(|item| {
        let label = match item.id.as_ref() {
            "picture:markup" => "Markup".into(),
            _ => item.label.to_string(),
        };
        (item.id.to_string(), label)
    });
    let mut first = vec![("look".into(), "Quick Look".into())];
    if cfg!(target_os = "macos") {
        first.push(("share".into(), "Share…".into()));
    }
    (first.into_iter()).chain(rest).collect()
}

impl Shell {
    /// The buttons under the gallery's preview, as Finder has them (MAC-Q5).
    pub(super) fn gallery_actions(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let selected = self.listing.selected_entries();
        let here = selected.iter().all(|entry| !entry.online_only);
        if selected.is_empty() || self.is_trash() || self.covered() || !here {
            return None;
        }
        let targets = self.selected_paths();
        let mut buttons = actions(&targets);
        if targets.len() > 1 {
            buttons.retain(|(id, _)| id != "look");
        }
        let buttons = buttons.into_iter().enumerate().map(|(ix, (id, label))| {
            let targets = targets.clone();
            Button::new(label)
                .id(ix)
                .size(Size::Small)
                .variant(Variant::Outline)
                .on_click(
                    cx.listener(move |this, _event: &gpui::ClickEvent, window, cx| {
                        match id.as_str() {
                            "look" => this.toggle_quick_look(window, cx),
                            #[cfg(target_os = "macos")]
                            "share" => {
                                this.share_files(targets.clone(), _event.position(), window, cx)
                            }
                            other => {
                                let action = other.trim_start_matches("picture:");
                                this.run_picture_item(action, &targets, cx);
                            }
                        }
                    }),
                )
        });
        let bar = div()
            .id("gallery-actions")
            .role(gpui::Role::Toolbar)
            .aria_label("Actions")
            .pt(px(10.))
            .flex()
            .flex_wrap()
            .justify_center()
            .gap(px(6.))
            .children(buttons.collect::<Vec<_>>());
        Some(bar.into_any_element())
    }

    pub(super) fn run_picture_item(
        &mut self,
        action: &str,
        targets: &[PathBuf],
        cx: &mut Context<Self>,
    ) {
        let paths = targets.to_vec();
        match action {
            "left" | "right" => self.turn_pictures(paths, action == "right", cx),
            #[cfg(target_os = "macos")]
            "markup" => drop(xx_sys::openers::open(PREVIEW.as_ref(), &paths)),
            #[cfg(target_os = "macos")]
            "pdf" => self.make_pdf(paths, cx),
            _ => {}
        }
    }

    /// Whether Quick Look can turn the item it shows.
    pub(super) fn can_turn(&self, e: &Entry) -> bool {
        e.is_regular_file()
            && !e.is_symlink
            && !e.online_only
            && self.attached
            && !self.is_trash()
            && turns(&e.path)
    }

    pub(super) fn turn_looked_at(&mut self, right: bool, cx: &mut Context<Self>) {
        if let Some(e) = self.preview_target().filter(|e| self.can_turn(e)) {
            self.turn_pictures(vec![e.path], right, cx);
        }
    }

    fn turn_pictures(&mut self, paths: Vec<PathBuf>, right: bool, cx: &mut Context<Self>) {
        if let Some(why) = (paths.first()).and_then(|p| crate::volumes::read_only_reason(p, cx)) {
            self.status_notice(why, cx);
            return;
        }
        // Pressed twice, the second turn starts from what the first made.
        static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());
        let undoes = paths.iter().all(|path| xx_meta::turns(path));
        let files = paths.clone();
        let task = cx.background_spawn(async move {
            let _turn = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
            let history = xx_ops::UndoHistory::new(crate::operations::job_directory());
            turn_all(&history, &files, right)
        });
        cx.spawn(async move |this, cx| {
            let (turned, failed) = task.await;
            let _ = this.update(cx, |this, cx| {
                let back = match (undoes, right) {
                    (true, _) => "Undo",
                    (false, true) => "Rotate Left",
                    (false, false) => "Rotate Right",
                };
                let text = match failed {
                    Some(why) => format!("Couldn't turn it · {why}"),
                    None if turned == 1 => format!("Turned · {back} turns it back"),
                    None => format!("{turned} pictures turned · {back} turns them back"),
                };
                this.status_notice(text, cx);
                this.looked_at_changed(&paths);
            });
        })
        .detach();
    }

    /// The pages follow the order on screen, which the selection comes in.
    #[cfg(target_os = "macos")]
    fn make_pdf(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        let here = self.location.clone();
        let folder = self.folder_of(paths.iter().map(PathBuf::as_path));
        self.status_notice("Creating a PDF…".into(), cx);
        let task = cx.background_spawn(async move {
            let output = tempfile::Builder::new().suffix(".pdf").tempfile()?;
            pictures::create_pdf(&paths, output.path())?;
            let mode = std::os::unix::fs::PermissionsExt::from_mode(0o644);
            std::fs::set_permissions(output.path(), mode)?;
            let stem = paths[0].file_stem().unwrap_or_default().to_owned();
            let name = |number: usize| {
                let mut name = stem.clone();
                if number > 1 {
                    name.push(format!(" {number}"));
                }
                name.push(".pdf");
                name
            };
            let free = (1..)
                .map(name)
                .find(|name| std::fs::symlink_metadata(folder.join(name)).is_err())
                .unwrap_or_default();
            xx_ops::UndoHistory::new(crate::operations::job_directory()).make_file(
                &folder,
                &free,
                Some(output.path()),
            )
        });
        cx.spawn(async move |this, cx| {
            let made = task.await;
            let _ = this.update(cx, |this, cx| match made {
                Ok(file) => {
                    let name = file.file_name().unwrap_or_default().to_string_lossy();
                    this.status_notice(format!("Created “{name}”"), cx);
                    if this.location == here && !this.is_searching() {
                        this.load(here, vec![file], cx);
                    }
                }
                Err(error) => this.status_notice(format!("No PDF was made · {error:#}"), cx),
            });
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offered_where_it_works() {
        let ids = |names: &[&str]| -> Vec<String> {
            let paths: Vec<PathBuf> = names.iter().map(PathBuf::from).collect();
            let items = menu(&paths).into_iter();
            items
                .map(|item| item.id.trim_start_matches("picture:").to_owned())
                .collect()
        };
        #[cfg(target_os = "macos")]
        {
            assert_eq!(ids(&["a.JPG"]), ["left", "right", "markup", "pdf"]);
            assert_eq!(ids(&["a.pdf"]), ["markup"]);
            assert_eq!(ids(&["a.pdf", "b.png"]), ["markup", "pdf"]);
        }
        #[cfg(target_os = "linux")]
        {
            assert_eq!(ids(&["a.JPG", "b.jpeg"]), ["left", "right"]);
            assert!(ids(&["a.jpg", "b.png"]).is_empty());
        }
        assert!(ids(&["a.jpg", "b.txt"]).is_empty());
        assert!(ids(&[]).is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn turned_photos_come_back_with_undo() {
        let temp = tempfile::tempdir().unwrap();
        let file = |name: &str| temp.path().join(name);
        let (a, b) = (file("a.jpg"), file("b.jpg"));
        image::RgbImage::new(40, 20).save(&a).unwrap();
        std::fs::write(&b, "no picture").unwrap();
        let read = |path: &Path| std::fs::read(path).unwrap();
        let date = |path: &Path| std::fs::metadata(path).unwrap().modified().unwrap();
        let (plain, made) = (read(&a), date(&a));

        let history = xx_ops::UndoHistory::new(file("jobs"));
        let (turned, failed) = turn_all(&history, &[a.clone(), b.clone()], true);
        assert_eq!(turned, 1);
        assert!(failed.unwrap().starts_with("“b.jpg”"));
        assert_eq!(read(&b), b"no picture");
        let once = read(&a);
        assert_ne!(once, plain);
        assert!(date(&a) >= made + Duration::from_secs(1), "a new thumbnail");
        let second = date(&a);
        assert_eq!(
            turn_all(&history, std::slice::from_ref(&a), true),
            (1, None)
        );
        assert!(date(&a) >= second + Duration::from_secs(1));

        let trash = xx_ops::Trash::new(&file("trash"));
        history.undo(&trash).unwrap();
        assert_eq!(read(&a), once);
        history.undo(&trash).unwrap();
        assert_eq!(read(&a), plain);
    }

    #[test]
    fn the_gallery_has_finders_buttons() {
        let labels = |name: &str| -> Vec<String> {
            (actions(&[name.into()]).into_iter())
                .map(|(_, label)| label)
                .collect()
        };
        if cfg!(windows) {
            assert_eq!(labels("a.jpg"), ["Quick Look"]);
            return;
        }
        if cfg!(target_os = "linux") {
            assert_eq!(labels("a.jpg"), ["Quick Look", "Rotate Left"]);
            assert_eq!(labels("a.mkv"), ["Quick Look"]);
            return;
        }
        assert_eq!(
            labels("a.jpg"),
            [
                "Quick Look",
                "Share…",
                "Rotate Left",
                "Markup",
                "Create PDF"
            ]
        );
        assert_eq!(labels("a.mkv"), ["Quick Look", "Share…"]);
    }
}
