//! Select Matching… (PLAN-PATTERN): select the items on show whose names match a pattern.

use gpui::{
    AppContext, Context, Entity, EventEmitter, Focusable, IntoElement, ParentElement, Render,
    Styled, Subscription, Window, div, prelude::*,
};
use mkit::button::{Button, Variant};
use mkit::dialog::Dialog;
use mkit::text_field::TextField;
use xx_core::name_pattern::NamePattern;

use super::Shell;
use super::mutations::{AcceptFileOperation, CONTEXT};
use crate::scale::px;
use crate::theme::palette;

struct SelectMatching {
    names: Vec<std::ffi::OsString>,
    pattern: Entity<TextField>,
    focus_first: bool,
    _typed: Subscription,
}

/// The pattern chosen; `None`: cancelled.
struct Done(Option<NamePattern>);
impl EventEmitter<Done> for SelectMatching {}

impl SelectMatching {
    fn new(names: Vec<std::ffi::OsString>, cx: &mut Context<Self>) -> Self {
        let pattern = cx.new(|cx| {
            TextField::new(cx)
                .with_label("Name")
                .with_placeholder("*.jpg, *.png")
        });
        Self {
            _typed: cx.observe(&pattern, |_, _, cx| cx.notify()),
            names,
            pattern,
            focus_first: true,
        }
    }

    /// The pattern and how many names it matches, or what is wrong with it.
    fn read(&self, cx: &gpui::App) -> Result<(NamePattern, usize), String> {
        let pattern = NamePattern::parse(self.pattern.read(cx).text())
            .map_err(|part| format!("“{part}” isn’t a pattern"))?;
        let count = (self.names.iter())
            .filter(|name| pattern.matches(name))
            .count();
        Ok((pattern, count))
    }

    fn accept(&mut self, cx: &mut Context<Self>) {
        if let Ok((pattern, count)) = self.read(cx)
            && count > 0
        {
            cx.emit(Done(Some(pattern)));
        }
    }
}

impl Render for SelectMatching {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if std::mem::take(&mut self.focus_first) {
            let field = self.pattern.focus_handle(cx);
            window.defer(cx, move |window, cx| window.focus(&field, cx));
        }
        let p = palette(cx);
        let read = self.read(cx);
        let any = matches!(read, Ok((_, count)) if count > 0);
        let (line, colour) = match &read {
            Err(problem) => (problem.clone(), p.danger),
            Ok((pattern, _)) if pattern.is_empty() => (
                "Use * for any text and ? for one letter".into(),
                p.text_muted,
            ),
            Ok((_, count)) => (
                format!("{count} of {} items match", self.names.len()),
                p.text_muted,
            ),
        };
        div()
            .id("select-matching")
            .key_context(CONTEXT)
            .on_action(cx.listener(|this, _: &AcceptFileOperation, _, cx| this.accept(cx)))
            .w(px(380.))
            .max_w_full()
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(self.pattern.clone())
            .child(div().text_size(px(12.)).text_color(colour).child(line))
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap(px(8.))
                    .child(
                        Button::new("Cancel")
                            .id(0)
                            .variant(Variant::Outline)
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(Done(None)))),
                    )
                    .child(
                        Button::new("Select")
                            .id(1)
                            .disabled(!any)
                            .on_click(cx.listener(|this, _, _, cx| this.accept(cx))),
                    ),
            )
    }
}

impl Shell {
    pub(super) fn prompt_select_matching(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let names = (self.listing.entries().iter())
            .map(|entry| entry.path.file_name().unwrap_or_default().to_owned())
            .collect();
        let form = cx.new(|cx| SelectMatching::new(names, cx));
        let done = cx.subscribe_in(&form, window, |shell, _, event: &Done, window, cx| {
            shell.dismiss_prompt(window, cx);
            if let Some(pattern) = &event.0 {
                // The listing as it is now: it may have changed under the dialog.
                let first = shell.listing.select_matching(pattern);
                shell.after_selection(first, cx);
            }
        });
        let dialog = cx.new(move |cx| {
            let mut dialog = Dialog::with_content("Select Matching", move || form.clone());
            dialog.set_open(true, cx);
            dialog
        });
        self.show_dialog(dialog, vec![done], window, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[gpui::test]
    fn the_form_counts_what_matches(cx: &mut gpui::TestAppContext) {
        cx.update(crate::init_session);
        let names = ["a.JPG", "b.png", "notes.txt"].map(Into::into).to_vec();
        let form = cx.new(|cx| SelectMatching::new(names, cx));
        let mut count = |pattern: &str| {
            form.update(cx, |form, cx| {
                (form.pattern).update(cx, |field, cx| field.set_value(pattern, cx));
                form.read(cx).map(|(_, count)| count)
            })
        };
        assert_eq!(count(""), Ok(0));
        assert_eq!(count("*.jpg, *.png"), Ok(2));
        assert_eq!(count("note"), Ok(1));
        assert!(count("[a").unwrap_err().contains("[a"));
    }
}
