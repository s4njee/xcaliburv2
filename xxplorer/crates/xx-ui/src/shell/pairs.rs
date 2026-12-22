//! Moving or trashing half of a photo asks about the other half (MAC-Q6), if the settings say so.

use std::path::{Path, PathBuf};

use gpui::{AppContext, Context, Window};

use super::Shell;

/// What was asked for, which waits for the answer.
#[derive(Clone)]
pub(super) enum Then {
    Move(PathBuf),
    Trash,
}

pub(super) fn question(paths: &[PathBuf], others: &[PathBuf]) -> String {
    let name = |path: &Path| {
        path.file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned()
    };
    match (paths, others) {
        ([one], [other]) => format!("“{}” belongs to “{}”.", name(other), name(one)),
        (_, [other]) => format!("“{}” belongs to one of the selected items.", name(other)),
        _ => format!(
            "{} other files belong to the selected items, as halves of a Live Photo or of a RAW \
             and its JPEG.",
            others.len()
        ),
    }
}

impl Shell {
    /// Move `paths` to `destination` on a card, with the question first if there is one.
    pub(crate) fn move_files(
        &mut self,
        paths: Vec<PathBuf>,
        destination: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.drafting(cx) {
            self.draft_move(paths, destination, cx);
            return;
        }
        self.with_other_halves(paths, Then::Move(destination), window, cx);
    }

    pub(super) fn with_other_halves(
        &mut self,
        paths: Vec<PathBuf>,
        then: Then,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !crate::settings::general(cx).keep_pairs {
            return self.go_on(paths, then, window, cx);
        }
        let task = cx.background_spawn(async move {
            let mut others = xx_core::pairs::other_halves(&paths);
            if let Then::Move(destination) = &then {
                others.retain(|path| path.parent() != Some(destination));
            }
            (paths, others, then)
        });
        cx.spawn_in(window, async move |this, cx| {
            let (paths, others, then) = task.await;
            let _ = this.update_in(cx, |this, window, cx| match others.is_empty() {
                true => this.go_on(paths, then, window, cx),
                false => this.ask_about_halves(paths, others, then, window, cx),
            });
        })
        .detach();
    }

    pub(super) fn go_on(
        &mut self,
        paths: Vec<PathBuf>,
        then: Then,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match then {
            Then::Move(destination) => {
                crate::operations::enqueue(paths, destination, xx_ops::Transfer::Move, cx)
            }
            Then::Trash => self.trash_whole(paths, window, cx),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_question_names_what_it_can() {
        let paths = |names: &[&str]| names.iter().map(PathBuf::from).collect::<Vec<_>>();
        let ask = |one: &[&str], other: &[&str]| question(&paths(one), &paths(other));
        assert_eq!(
            ask(&["/a/1.heic"], &["/a/1.mov"]),
            "“1.mov” belongs to “1.heic”."
        );
        assert!(ask(&["/1.jpg", "/b"], &["/1.mov"]).contains("one of the selected"));
        assert!(ask(&["/1.jpg", "/2.jpg"], &["/1.mov", "/2.mov"]).starts_with("2 other files"));
    }
    #[gpui::test]
    fn moving_half_of_a_photo_asks(cx: &mut gpui::TestAppContext) {
        let temp = tempfile::tempdir().unwrap();
        for name in ["IMG_1.HEIC", "IMG_1.MOV", "b.txt"] {
            std::fs::write(temp.path().join(name), name).unwrap();
        }
        cx.update(|cx| {
            crate::theme::apply(
                crate::theme::ThemeChoice::Dark,
                gpui::WindowAppearance::Dark,
                cx,
            );
            cx.set_global(crate::Views(xx_core::ViewStore::default()));
        });
        let folder = temp.path().to_path_buf();
        let (shell, cx) = cx.add_window_view(|_, cx| Shell::new(folder.clone(), cx));
        cx.run_until_parked();
        let mut ask = |name: &str| {
            let path = folder.join(name);
            cx.update(|window, cx| {
                shell.update(cx, |shell, cx| {
                    shell.file_prompt = None;
                    // As if the setting were on: what follows it is the same.
                    let others = xx_core::pairs::other_halves(std::slice::from_ref(&path));
                    if !others.is_empty() {
                        let to = Then::Move("/nowhere".into());
                        shell.ask_about_halves(vec![path], others, to, window, cx);
                    }
                    shell.file_prompt.is_some()
                })
            })
        };
        assert!(!ask("b.txt"));
        assert!(ask("IMG_1.MOV"));
        cx.run_until_parked();
    }
}
