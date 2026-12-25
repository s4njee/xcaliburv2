//! The list of plans (GUI-3).

use crate::assets::Icon;
use crate::bb::{self, Button};
use crate::overview::{heading, page};
use crate::say;
use crate::theme::Palette;
use crate::window::{MainWindow, empty, row};
use blackbird::scale::px;
use gpui::{Context, Window, prelude::*};

impl MainWindow {
    pub(crate) fn plans(&self, p: Palette, cx: &Context<Self>) -> impl IntoElement {
        let model = self.model.read(cx);
        let plans = &model.plans.plans;
        if plans.is_empty() && model.plans.broken.is_empty() {
            let text = "A plan says what to back up, where to and when.";
            return empty(Icon::Plans, "No plans yet", Some(text.into()), p).into_any_element();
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
            .child(heading("Plans", say::things(plans.len(), "plan", "plans"), p).flex_none())
            .child(self.plan_table("plans-table", p, cx))
            .child(row().flex_none().flex_wrap().gap(px(8.)).children(runs))
            .into_any_element()
    }

    pub(crate) fn edit_plan(&mut self, _: &str, _: &mut Window, cx: &mut Context<Self>) {
        self.go("Plans", cx);
    }

    pub(crate) fn edit_destinations(
        &mut self,
        plan: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.edit_plan(plan, window, cx);
    }
}
