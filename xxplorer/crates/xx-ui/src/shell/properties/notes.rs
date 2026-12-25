//! The comment and rating in Properties on Linux, kept where Dolphin keeps them. A Mac has
//! Finder's comment instead (`get_info`); tests build this there too.

use xx_core::notes;

use super::*;
use crate::widgets::tip;

/// Asking each of a large selection takes a while; the first ones tell enough.
const ASKED: usize = 500;

pub(super) struct NotesPanel {
    paths: Vec<PathBuf>,
    comment: Entity<TextField>,
    /// What the field said when it was last read or saved.
    first: String,
    /// 0 for none, or if the items differ.
    rating: u8,
    differ: bool,
    ready: bool,
    saving: bool,
    notice: Option<String>,
    _sub: Subscription,
}

impl NotesPanel {
    pub(super) fn new(paths: Vec<PathBuf>, cx: &mut Context<Self>) -> Self {
        let comment = cx.new(|cx| TextField::new(cx).with_placeholder("Add a comment"));
        let mut panel = Self {
            _sub: cx.observe(&comment, |_, _, cx| cx.notify()),
            paths,
            comment,
            first: String::new(),
            rating: 0,
            differ: false,
            ready: false,
            saving: false,
            notice: None,
        };
        panel.load(cx);
        panel
    }

    fn load(&mut self, cx: &mut Context<Self>) {
        let paths = self.paths.clone();
        let task = cx.background_spawn(async move {
            let ratings: Vec<u8> = (paths.iter().take(ASKED))
                .map(|path| notes::rating(path))
                .collect();
            let comment = match paths.as_slice() {
                [one] => notes::comment(one),
                _ => String::new(),
            };
            (ratings, comment)
        });
        cx.spawn(async move |this, cx| {
            let (ratings, comment) = task.await;
            let _ = this.update(cx, |this, cx| {
                this.differ = ratings.iter().any(|rating| *rating != ratings[0]);
                this.rating = match ratings.first() {
                    Some(rating) if !this.differ => *rating,
                    _ => 0,
                };
                this.comment
                    .update(cx, |field, cx| field.set_value(comment, cx));
                // The field has one line, whatever the comment had.
                this.first = this.comment.read(cx).text().to_owned();
                this.ready = true;
                cx.notify();
            });
        })
        .detach();
    }

    /// Change each item, off the UI thread. `done` runs if all went well.
    fn save(
        &mut self,
        change: impl Fn(&Path) -> std::io::Result<()> + Send + 'static,
        done: impl FnOnce(&mut Self) + 'static,
        cx: &mut Context<Self>,
    ) {
        if self.saving || !self.ready {
            return;
        }
        self.saving = true;
        self.notice = None;
        cx.notify();
        let paths = self.paths.clone();
        let task = cx.background_spawn(async move {
            let mut failed = paths.iter().filter_map(|path| {
                let error = change(path).err()?;
                let name = path.file_name().unwrap_or_default().to_string_lossy();
                Some(format!("Couldn't change “{name}” · {error}"))
            });
            let first = failed.next();
            first.map(|first| (first, failed.count()))
        });
        cx.spawn(async move |this, cx| {
            let failed = task.await;
            let _ = this.update(cx, |this, cx| {
                this.saving = false;
                match failed {
                    None => done(this),
                    Some((first, more)) => {
                        this.notice = Some(match more {
                            0 => first,
                            more => format!("{first} · and {more} more"),
                        });
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// A click on a star gives that many, or none if it had just that many.
    fn rate(&mut self, star: u8, cx: &mut Context<Self>) {
        let rating = match star * 2 {
            same if same == self.rating => 0,
            other => other,
        };
        self.save(
            move |path| notes::set_rating(path, rating),
            move |this| (this.rating, this.differ) = (rating, false),
            cx,
        );
    }

    fn save_comment(&mut self, cx: &mut Context<Self>) {
        let text = self.comment.read(cx).text().to_owned();
        let saved = text.clone();
        self.save(
            move |path| notes::set_comment(path, &text),
            move |this| this.first = saved,
            cx,
        );
    }
}

impl Render for NotesPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette(cx);
        let stars = (1..=5u8).map(|star| {
            let on = self.rating >= star * 2;
            let name = match star {
                1 => "1 star".to_owned(),
                n => format!("{n} stars"),
            };
            let button = div()
                .id(("rating", usize::from(star)))
                .debug_selector(move || format!("rating-{star}"))
                .role(gpui::Role::RadioButton)
                .aria_label(name.clone())
                .aria_selected(self.rating.div_ceil(2) == star)
                .p(px(2.))
                .cursor_pointer()
                .child(crate::widgets::icon(
                    if on { "star-filled" } else { "star" },
                    16.,
                    if on { p.text } else { p.text_muted },
                ))
                .on_click(cx.listener(move |this, _, _, cx| this.rate(star, cx)));
            tip(name, button)
        });
        let words = match (self.differ, self.rating) {
            (true, _) => "They differ".to_owned(),
            (_, 0) => String::new(),
            (_, rating) => notes::stars(rating),
        };
        let differs = self.comment.read(cx).text() != self.first;
        div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(section("Rating and comment", p))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(2.))
                    .children(stars)
                    .child(
                        div()
                            .pl(px(8.))
                            .text_size(px(12.))
                            .text_color(p.text_muted)
                            .child(words),
                    ),
            )
            .when(self.paths.len() == 1, |d| {
                let view = cx.weak_entity();
                d.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(div().flex_1().min_w_0().child(self.comment.clone()))
                        .child(
                            Button::new("Save")
                                .id(7401)
                                .size(Size::Small)
                                .variant(Variant::Outline)
                                .disabled(self.saving || !self.ready || !differs)
                                .on_activate(move |_, cx| {
                                    let _ = view.update(cx, Self::save_comment);
                                }),
                        ),
                )
            })
            .children(
                self.notice
                    .clone()
                    .map(|notice| div().text_size(px(12.)).text_color(p.danger).child(notice)),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[gpui::test]
    fn stars_and_a_comment_are_kept_on_the_files(cx: &mut gpui::TestAppContext) {
        let temp = tempfile::tempdir().unwrap();
        let [a, b] = ["a", "b"].map(|name| temp.path().join(name));
        for file in [&a, &b] {
            std::fs::write(file, "x").unwrap();
        }
        notes::set_rating(&a, 7).unwrap();
        notes::set_comment(&a, "old").unwrap();
        cx.update(|cx| {
            crate::settings::install(Default::default(), cx);
            crate::theme::apply(
                crate::theme::ThemeChoice::Dark,
                gpui::WindowAppearance::Dark,
                cx,
            );
        });
        let click = |cx: &mut gpui::VisualTestContext, star: &'static str| {
            let at = cx.debug_bounds(star).unwrap().center();
            cx.simulate_click(at, Default::default());
            cx.run_until_parked();
        };

        let one = vec![a.clone()];
        let (panel, visual) = cx.add_window_view(|_, cx| NotesPanel::new(one, cx));
        visual.run_until_parked();
        panel.read_with(visual, |panel, cx| {
            assert_eq!(panel.rating, 7, "half a star too");
            assert_eq!(panel.comment.read(cx).text(), "old");
        });
        click(visual, "rating-4");
        assert_eq!(notes::rating(&a), 8);
        click(visual, "rating-4");
        assert_eq!(notes::rating(&a), 0, "the same star again takes it off");
        click(visual, "rating-2");
        panel.update(visual, |panel, cx| {
            (panel.comment).update(cx, |field, cx| field.set_value("new ✓", cx));
            panel.save_comment(cx);
        });
        visual.run_until_parked();
        assert_eq!(notes::comment(&a), "new ✓");
        panel.read_with(visual, |panel, _| assert_eq!(panel.first, "new ✓"));

        let two = vec![a.clone(), b.clone()];
        let (both, visual) = cx.add_window_view(|_, cx| NotesPanel::new(two, cx));
        visual.run_until_parked();
        both.read_with(visual, |panel, _| assert!(panel.differ));
        click(visual, "rating-5");
        assert_eq!([&a, &b].map(|file| notes::rating(file)), [10, 10]);
        assert_eq!(notes::comment(&a), "new ✓", "comments are left alone");

        std::fs::remove_file(&b).unwrap();
        click(visual, "rating-1");
        both.read_with(visual, |panel, _| {
            assert!(panel.notice.as_ref().unwrap().contains("“b”"));
            assert_eq!(panel.rating, 10);
        });
    }
}
