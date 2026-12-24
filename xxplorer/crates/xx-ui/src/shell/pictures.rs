//! Rotate, Markup and Create PDF (MAC-S11), in the Quick Actions of the item menu.

use std::path::PathBuf;

use gpui::{AnyElement, AppContext, Context, IntoElement, ParentElement, Styled, div, prelude::*};
use mkit::button::{Button, Size, Variant};
use mkit::context_menu::MenuItem;
use xx_sys::pictures;

use super::Shell;
use crate::scale::px;

const PREVIEW: &str = "/System/Applications/Preview.app";

pub(super) fn menu(targets: &[PathBuf]) -> Vec<MenuItem> {
    let mut items = Vec::new();
    // Names are enough to say no, and a huge selection needn't be looked through.
    if targets.is_empty() || targets.len() > 2_000 {
        return items;
    }
    if targets.iter().all(|path| pictures::turns(path)) {
        items.push(MenuItem::new("picture:left", "Rotate Left"));
        items.push(MenuItem::new("picture:right", "Rotate Right"));
    }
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
    [
        ("look".into(), "Quick Look".into()),
        ("share".into(), "Share…".into()),
    ]
    .into_iter()
    .chain(rest)
    .collect()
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
                    cx.listener(move |this, event: &gpui::ClickEvent, window, cx| {
                        match id.as_str() {
                            "look" => this.toggle_quick_look(window, cx),
                            "share" => {
                                this.share_files(targets.clone(), event.position(), window, cx)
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
            "markup" => drop(xx_sys::openers::open(PREVIEW.as_ref(), &paths)),
            "pdf" => self.make_pdf(paths, cx),
            _ => {}
        }
    }

    fn turn_pictures(&mut self, paths: Vec<PathBuf>, right: bool, cx: &mut Context<Self>) {
        let task = cx.background_spawn(async move {
            let mut failed = None;
            let mut turned = 0;
            for path in &paths {
                match pictures::rotate(path, right) {
                    Ok(()) => turned += 1,
                    Err(error) => {
                        failed.get_or_insert_with(|| {
                            let name = path.file_name().unwrap_or_default().to_string_lossy();
                            format!("“{name}”: {error}")
                        });
                    }
                }
            }
            (turned, failed)
        });
        cx.spawn(async move |this, cx| {
            let (turned, failed) = task.await;
            let _ = this.update(cx, |this, cx| {
                let back = if right { "Left" } else { "Right" };
                let text = match failed {
                    Some(why) => format!("Couldn't turn it · {why}"),
                    None if turned == 1 => format!("Turned · Rotate {back} turns it back"),
                    None => format!("{turned} pictures turned · Rotate {back} turns them back"),
                };
                this.status_notice(text, cx);
            });
        })
        .detach();
    }

    /// The pages follow the order on screen, which the selection comes in.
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
        assert_eq!(ids(&["a.JPG"]), ["left", "right", "markup", "pdf"]);
        assert_eq!(ids(&["a.pdf"]), ["markup"]);
        assert_eq!(ids(&["a.pdf", "b.png"]), ["markup", "pdf"]);
        assert!(ids(&["a.jpg", "b.txt"]).is_empty());
        assert!(ids(&[]).is_empty());
    }

    #[test]
    fn the_gallery_has_finders_buttons() {
        let labels = |name: &str| -> Vec<String> {
            (actions(&[name.into()]).into_iter())
                .map(|(_, label)| label)
                .collect()
        };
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
