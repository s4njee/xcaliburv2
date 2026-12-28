//! The list of plans (GUI-3).

use crate::assets::Icon;
use crate::bb::{self, Button};
use crate::editor::{Closed, Editor};
use crate::form::Tab;
use crate::overview::{heading, page};
use crate::say;
use crate::theme::Palette;
use crate::window::{MainWindow, empty, row};
use blackbird::scale::px;
use gpui::{Context, div, prelude::*};

impl MainWindow {
    pub(crate) fn plans(&self, p: Palette, cx: &Context<Self>) -> impl IntoElement {
        let model = self.model.read(cx);
        let plans = &model.plans.plans;
        let new = bb::activate(
            bb::button("new-plan", "+ New plan", Button::Primary, false, p),
            p,
            Self::act(cx, |this, _, cx| this.new_plan(cx)),
        );
        if plans.is_empty() && model.plans.broken.is_empty() {
            let text = "A plan says what to back up, where to and when.";
            let page = empty(Icon::Plans, "No plans yet", Some(text.into()), p);
            let button = row().justify_center().pb(px(40.)).child(new);
            return page.child(button).into_any_element();
        }
        let runs = plans.iter().map(|status| {
            let name = status.plan.name.clone();
            let label = format!("Back up {name}");
            let button = bb::button(format!("run-{name}"), label, Button::Default, false, p);
            let act = Self::act(cx, move |this, _, cx| {
                let name = name.clone();
                this.model.update(cx, |model, cx| model.run_plan(name, cx));
            });
            bb::activate(button, p, act)
        });
        page("plans")
            .child(
                row()
                    .flex_none()
                    .child(heading(
                        "Plans",
                        say::things(plans.len(), "plan", "plans"),
                        p,
                    ))
                    .child(new),
            )
            .child(self.plan_table("plans-table", p, cx))
            .child(row().flex_none().flex_wrap().gap(px(8.)).children(runs))
            .into_any_element()
    }

    /// Open the editor. Without a name, for a new plan.
    fn open_editor(&mut self, name: Option<&str>, tab: Tab, cx: &mut Context<Self>) {
        // What was typed in the one that is open stays.
        if self.editor.is_some() || self.restorer.is_some() {
            return;
        }
        let plans = &self.model.read(cx).plans.plans;
        let old = name.map(|name| plans.iter().find(|it| it.plan.name == name));
        // It went away since the window was drawn.
        let Some(old) = old.map_or(Some(None), |found| found.map(|it| Some(it.plan.clone())))
        else {
            return;
        };
        let editor = cx.new(|cx| {
            let mut editor = Editor::new(self.model.clone(), old, cx);
            editor.show(tab, cx);
            editor
        });
        let closed = cx.subscribe(&editor, |this, _, _: &Closed, cx| {
            this.editor = None;
            this.refocus = true;
            cx.notify();
        });
        self.shown = None;
        self.refocus = true;
        self.editor = Some((editor, closed));
        cx.notify();
    }

    pub(crate) fn new_plan(&mut self, cx: &mut Context<Self>) {
        self.open_editor(None, Tab::Sources, cx);
    }

    pub(crate) fn edit_plan(&mut self, name: &str, cx: &mut Context<Self>) {
        self.open_editor(Some(name), Tab::Sources, cx);
    }

    pub(crate) fn edit_destinations(&mut self, name: &str, cx: &mut Context<Self>) {
        self.open_editor(Some(name), Tab::Destinations, cx);
    }

    pub(crate) fn plan_dialog(&self) -> Option<impl IntoElement> {
        let (editor, _) = self.editor.as_ref()?;
        Some(self.over(editor.clone()))
    }

    pub(crate) fn restore_dialog(&self) -> Option<impl IntoElement> {
        let (restorer, _) = self.restorer.as_ref()?;
        Some(self.over(restorer.clone()))
    }

    pub(crate) fn storage_dialog(&self) -> Option<impl IntoElement> {
        let (dialog, _) = self.storage_dialog.as_ref()?;
        Some(self.over(dialog.clone()))
    }

    /// A dialog over all of the window.
    pub(crate) fn over(&self, dialog: impl IntoElement) -> impl IntoElement {
        div()
            .id("scrim")
            .track_focus(&self.dialog)
            .occlude()
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .p(px(24.))
            .bg(gpui::rgba(0x0000_0099))
            .child(dialog)
    }
}
