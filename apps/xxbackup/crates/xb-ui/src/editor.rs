//! The plan editor (GUI-3), as in design/PlanEditor.dc.html. The service checks
//! the plan while it is typed, and shows what it would do.

use crate::bb::{self, Button, Dot, Rate, Tone};
use crate::form::{self, FLAGS, Kind, TABS, TEXTS, Tab};
use crate::keys;
use crate::link::Model;
use crate::protect::{self, Grade};
use crate::say;
use crate::theme::{self, Palette};
use crate::window::row;
use blackbird::scale::px;
use gpui::{
    AnyElement, App, Context, Div, Entity, EventEmitter, FocusHandle, Focusable, FontWeight,
    Render, Role, SharedString, Subscription, Task, Window, div, prelude::*,
};
use jiff::Timestamp;
use mkit::switch::{ChangeRequested, Switch};
use mkit::{text_area, text_field};
use std::collections::BTreeMap;
use std::time::Duration;
use xb_proto::{
    Call, Destination, Exclude, Plan, PlanStatus, Plans, Preview, Retention, RetentionPreview,
    Role as Copy, Schedule, SourcesPreview,
};

/// After the last key, before the service is asked.
const PAUSE: Duration = Duration::from_millis(200);
/// How many snapshots the preview of the retention names.
const NAMED: usize = 12;

pub(crate) struct Closed;

impl EventEmitter<Closed> for Editor {}

enum Input {
    Line(Entity<text_field::TextField>),
    /// mkit's area is no stop for the Tab key. The handle is one in its place.
    Lines(Entity<text_area::TextArea>, FocusHandle),
    Choice,
}

/// What the service says about something, and what it was asked about.
struct Answer<K, T> {
    asked: Option<K>,
    busy: bool,
    said: Option<Result<T, String>>,
}

impl<K, T> Default for Answer<K, T> {
    fn default() -> Self {
        Self {
            asked: None,
            busy: false,
            said: None,
        }
    }
}

type Taken = (Vec<String>, Exclude, bool);

pub(crate) struct Editor {
    model: Entity<Model>,
    /// As it was when the editor opened. A new plan has none.
    old: Option<Plan>,
    /// To count what is different.
    first: Plan,
    pub(crate) plan: Plan,
    pub(crate) tab: Tab,
    /// The file instead of the form.
    pub(crate) toml: bool,
    name: Entity<text_field::TextField>,
    texts: Vec<Input>,
    flags: Vec<Entity<Switch>>,
    /// By the name of the field.
    errors: BTreeMap<&'static str, String>,
    /// The text of the file, or what is wrong. Without it the service thinks.
    valid: Option<Result<String, String>>,
    next: Vec<String>,
    taken: Answer<Taken, SourcesPreview>,
    kept: Answer<(Option<Retention>, String), RetentionPreview>,
    /// Closing would lose changes, and the user is asked.
    pub(crate) leaving: bool,
    saving: bool,
    /// Why it could not be saved.
    pub(crate) problem: Option<String>,
    _check: Task<()>,
    _subscriptions: Vec<Subscription>,
}

impl Editor {
    pub(crate) fn new(model: Entity<Model>, old: Option<Plan>, cx: &mut Context<Self>) -> Self {
        let plan = old.clone().unwrap_or_else(|| Plan {
            schedule: Some(Schedule {
                every: Some("1d".into()),
                ..Schedule::default()
            }),
            exclude: Exclude {
                presets: vec!["caches".into(), "trash".into()],
                ..Exclude::default()
            },
            ..Plan::default()
        });
        let mut subscriptions = vec![cx.observe(&model, |_, _, cx| cx.notify())];
        let name = cx.new(|cx| {
            let mut field = text_field::TextField::new(cx)
                .with_label("Name of the plan")
                .with_placeholder("home-daily");
            field.set_value(plan.name.clone(), cx);
            field
        });
        subscriptions.push(cx.subscribe(&name, |this, _, text, cx| {
            let text_field::InputChanged(text) = text;
            this.plan.name = text.trim().into();
            this.changed(cx);
        }));
        let mut texts = Vec::new();
        for (index, text) in TEXTS.iter().enumerate() {
            let value = (text.get)(&plan);
            texts.push(match text.kind {
                Kind::Line => {
                    let field = cx.new(|cx| {
                        let mut field = text_field::TextField::new(cx)
                            .with_label(text.label)
                            .with_placeholder(text.hint);
                        field.set_value(value, cx);
                        field
                    });
                    subscriptions.push(cx.subscribe(&field, move |this, _, text, cx| {
                        let text_field::InputChanged(text) = text;
                        this.typed(index, text, cx);
                    }));
                    Input::Line(field)
                }
                Kind::Lines => {
                    let field = cx.new(|cx| {
                        let mut field = text_area::TextArea::new(cx)
                            .with_label(text.label)
                            .with_placeholder(text.hint);
                        field.set_value(value, cx);
                        field
                    });
                    subscriptions.push(cx.subscribe(&field, move |this, _, text, cx| {
                        let text_area::InputChanged(text) = text;
                        this.typed(index, text, cx);
                    }));
                    Input::Lines(field, cx.focus_handle().tab_stop(true))
                }
                Kind::Choice(_) => Input::Choice,
            });
        }
        let mut flags = Vec::new();
        for flag in FLAGS {
            let switch = cx.new(|_| Switch::new(flag.label, (flag.get)(&plan)));
            subscriptions.push(cx.subscribe(&switch, |this, _, change, cx| {
                let ChangeRequested(on) = *change;
                (flag.set)(&mut this.plan, on);
                this.changed(cx);
            }));
            flags.push(switch);
        }
        let mut editor = Self {
            model,
            old,
            first: plan.clone(),
            plan,
            tab: Tab::Sources,
            toml: false,
            name,
            texts,
            flags,
            errors: BTreeMap::new(),
            valid: None,
            next: Vec::new(),
            taken: Answer::default(),
            kept: Answer::default(),
            leaving: false,
            saving: false,
            problem: None,
            _check: Task::ready(()),
            _subscriptions: subscriptions,
        };
        editor.changed(cx);
        editor
    }

    pub(crate) fn show(&mut self, tab: Tab, cx: &mut Context<Self>) {
        self.tab = tab;
        self.toml = false;
        self.look(cx);
        cx.notify();
    }

    fn typed(&mut self, index: usize, text: &str, cx: &mut Context<Self>) {
        let field = &TEXTS[index];
        let error = (field.set)(&mut self.plan, text).err();
        match &self.texts[index] {
            Input::Line(field) => {
                field.update(cx, |field, _| field.set_validation_message(error.clone()));
            }
            Input::Lines(field, _) => {
                field.update(cx, |field, _| field.set_validation_message(error.clone()));
            }
            Input::Choice => {}
        }
        match error {
            Some(error) => drop(self.errors.insert(field.id, error)),
            None => drop(self.errors.remove(field.id)),
        }
        self.changed(cx);
    }

    fn choose(&mut self, index: usize, value: &str, cx: &mut Context<Self>) {
        self.typed(index, value, cx);
        // Other kinds of schedules have other fields, some with a first value.
        for (text, input) in TEXTS.iter().zip(&self.texts) {
            if let Input::Line(field) = input
                && text.tab == Tab::Schedule
                && !self.errors.contains_key(text.id)
            {
                let value = (text.get)(&self.plan);
                field.update(cx, |field, cx| field.set_value(value, cx));
            }
        }
        for (flag, switch) in FLAGS.iter().zip(&self.flags) {
            let on = (flag.get)(&self.plan);
            switch.update(cx, |switch, _| switch.set_checked(on));
        }
    }

    /// Have the service check it, when nobody types any more.
    fn changed(&mut self, cx: &mut Context<Self>) {
        self.leaving = false;
        self.problem = None;
        self.valid = None;
        cx.notify();
        self._check = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(PAUSE).await;
            let asked = this.update(cx, |this, cx| {
                let model = this.model.read(cx);
                let plan = Box::new(this.plan.clone());
                let text = model.ask::<String>(Call::PlanText(plan.clone()));
                (text, model.ask::<Preview>(Call::PreviewPlan(plan)))
            });
            let Ok((text, next)) = asked else { return };
            let (text, next) = (text.await, next.await);
            let _ = this.update(cx, |this, cx| {
                this.valid = Some(text);
                this.next = next.map(|it| it.next).unwrap_or_default();
                this.look(cx);
                cx.notify();
            });
        });
    }

    /// From a box to its stop, or the other way.
    pub(crate) fn swap_focus(&self, to_stop: bool, window: &mut Window, cx: &mut App) {
        for input in &self.texts {
            let Input::Lines(field, stop) = input else {
                continue;
            };
            let field = field.focus_handle(cx);
            let (from, to) = if to_stop {
                (&field, stop)
            } else {
                (stop, &field)
            };
            if from.is_focused(window) {
                window.focus(to, cx);
                return;
            }
        }
    }

    pub(crate) fn is_good(&self) -> bool {
        self.errors.is_empty() && matches!(self.valid, Some(Ok(_)))
    }

    /// Ask what the open tab wants to know. One question at a time, because the
    /// service has to read folders for it.
    fn look(&mut self, cx: &mut Context<Self>) {
        if !self.is_good() {
            return;
        }
        let model = self.model.read(cx);
        let plan = Box::new(self.plan.clone());
        match self.tab {
            Tab::Sources => {
                let about = (
                    plan.sources.clone(),
                    plan.exclude.clone(),
                    plan.one_file_system,
                );
                if self.taken.busy || self.taken.asked.as_ref() == Some(&about) {
                    return;
                }
                let answer = model.ask(Call::PreviewSources(plan));
                self.taken.busy = true;
                self.taken.asked = Some(about);
                cx.spawn(async move |this, cx| {
                    let answer = answer.await;
                    let _ = this.update(cx, |this, cx| {
                        this.taken.busy = false;
                        this.taken.said = Some(answer);
                        this.look(cx);
                        cx.notify();
                    });
                })
                .detach();
            }
            Tab::Retention => {
                let Some(to) = plan.destinations.iter().find(|to| to.enabled) else {
                    self.kept = Answer::default();
                    return;
                };
                let repository = to.repository.clone();
                let about = (plan.retention.clone(), repository.clone());
                if self.kept.busy || self.kept.asked.as_ref() == Some(&about) {
                    return;
                }
                let answer = model.ask(Call::PreviewRetention { plan, repository });
                self.kept.busy = true;
                self.kept.asked = Some(about);
                cx.spawn(async move |this, cx| {
                    let answer = answer.await;
                    let _ = this.update(cx, |this, cx| {
                        this.kept.busy = false;
                        this.kept.said = Some(answer);
                        this.look(cx);
                        cx.notify();
                    });
                })
                .detach();
            }
            _ => {}
        }
    }

    fn changes(&self) -> usize {
        form::changes(&self.first, &self.plan)
            + usize::from(self.first.name != self.plan.name)
            + self.errors.len()
    }

    /// Close it, or ask first when something would be lost.
    pub(crate) fn leave(&mut self, cx: &mut Context<Self>) {
        if self.saving {
            return;
        }
        if self.changes() == 0 {
            cx.emit(Closed);
        } else {
            self.leaving = !self.leaving;
        }
        cx.notify();
    }

    pub(crate) fn save(&mut self, cx: &mut Context<Self>) {
        if self.saving || !self.is_good() {
            return;
        }
        self.saving = true;
        self.problem = None;
        cx.notify();
        let (plan, old) = (self.plan.clone(), self.old.clone());
        let model = self.model.clone();
        cx.spawn(async move |this, cx| {
            let ask = |cx: &mut gpui::AsyncApp| {
                model.read_with(cx, |model, _| model.ask::<Plans>(Call::Plans))
            };
            // Others can change plans too, and nothing of theirs may get lost.
            let result = match ask(cx).await {
                Ok(now) => match other(&now, &plan.name, old.as_ref()) {
                    Some(why) => Err(why.to_owned()),
                    None => {
                        let put = model.read_with(cx, |model, _| {
                            model.ask::<serde_json::Value>(Call::PutPlan(Box::new(plan)))
                        });
                        put.await.map(drop)
                    }
                },
                Err(error) => Err(error),
            };
            let _ = this.update(cx, |this, cx| {
                this.saving = false;
                match result {
                    Ok(()) => {
                        this.model.update(cx, |model, cx| model.refresh(cx));
                        cx.emit(Closed);
                    }
                    Err(error) => this.problem = Some(error),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn act(
        cx: &Context<Self>,
        action: impl Fn(&mut Self, &mut Context<Self>) + 'static,
    ) -> impl Fn(&mut Window, &mut gpui::App) + 'static {
        let view = cx.weak_entity();
        move |_, cx| {
            let _ = view.update(cx, |this, cx| action(this, cx));
        }
    }
}

/// Why the plan must not be saved over what the service has now.
fn other(now: &Plans, name: &str, old: Option<&Plan>) -> Option<&'static str> {
    let there = now.plans.iter().find(|it| it.plan.name == name);
    match (there.map(|it| &it.plan), old) {
        (None, None) => None,
        (Some(_), None) => Some("There is a plan with this name already"),
        (None, Some(_)) => Some("The plan was removed or its file has a mistake now"),
        (Some(now), Some(old)) if now == old => None,
        _ => Some("Somebody else changed the plan. Open it again to see how it is now"),
    }
}

fn label(text: impl Into<SharedString>, p: Palette) -> Div {
    div()
        .text_size(px(11.5))
        .text_color(p.text_muted)
        .child(text.into())
}

fn column(gap: f32) -> Div {
    div().flex().flex_col().gap(px(gap))
}

fn boxed(p: Palette) -> Div {
    div()
        .border_1()
        .border_color(p.border_default)
        .rounded(px(p.radius_card))
        .bg(p.bg_panel)
}

fn note(text: impl Into<SharedString>, p: Palette) -> Div {
    div().text_color(p.text_dim).child(text.into())
}

/// A row of which one is chosen.
fn choice<T: Clone + PartialEq + 'static>(
    id: &str,
    options: &[(T, &'static str)],
    chosen: &T,
    p: Palette,
    cx: &Context<Editor>,
    act: impl Fn(&mut Editor, &T, &mut Context<Editor>) + Clone + 'static,
) -> Div {
    let options = options.iter().map(|(value, name)| {
        let on = value == chosen;
        let selector = format!("{id}-{name}");
        let item = div()
            .id(SharedString::from(selector.clone()))
            .debug_selector(move || selector)
            .role(Role::RadioButton)
            .aria_label(*name)
            .aria_toggled(on.into())
            .flex()
            .items_center()
            .h(px(24.))
            .px(px(10.))
            .rounded(px(p.radius_control))
            .text_size(px(12.))
            .text_color(if on { p.text_primary } else { p.text_muted })
            .when(on, |d| d.bg(p.bg_control_active))
            .child(*name);
        let (value, act) = (value.clone(), act.clone());
        let act = Editor::act(cx, move |this, cx| act(this, &value, cx));
        bb::activate(item, p, act)
    });
    row().child(
        row()
            .flex_none()
            .p(px(2.))
            .border_1()
            .border_color(p.border_control)
            .rounded(px(p.radius_control))
            .children(options),
    )
}

impl Editor {
    fn field(&self, index: usize, p: Palette, cx: &Context<Self>) -> AnyElement {
        let text = &TEXTS[index];
        let input = match (&self.texts[index], &text.kind) {
            (Input::Line(field), _) => keys::field(field, cx).into_any_element(),
            (Input::Lines(field, stop), _) => div()
                .track_focus(stop)
                .font_family(p.mono)
                .child(keys::field(field, cx))
                .into_any_element(),
            (Input::Choice, Kind::Choice(options)) => {
                let now = (text.get)(&self.plan);
                let chosen = options.iter().map(|it| it.0).find(|it| *it == now);
                let act = move |this: &mut Self, value: &&'static str, cx: &mut Context<Self>| {
                    this.choose(index, value, cx);
                };
                choice(text.id, options, &chosen.unwrap_or("?"), p, cx, act).into_any_element()
            }
            (Input::Choice, _) => div().into_any_element(),
        };
        column(4.)
            .debug_selector(|| text.id.into())
            .min_w_0()
            .child(label(text.label, p))
            .child(input)
            .into_any_element()
    }

    fn fields(&self, tab: Tab, p: Palette, cx: &Context<Self>) -> Vec<AnyElement> {
        let all = TEXTS.iter().enumerate();
        all.filter(|(_, it)| it.tab == tab && form::applies(it.id, &self.plan))
            .map(|(index, _)| self.field(index, p, cx))
            .collect()
    }

    fn switches(&self, tab: Tab) -> Vec<AnyElement> {
        let all = FLAGS.iter().zip(&self.flags);
        all.filter(|(it, _)| it.tab == tab && form::applies(it.id, &self.plan))
            .map(|(it, switch)| {
                let place = div().debug_selector(|| it.id.into());
                place.child(switch.clone()).into_any_element()
            })
            .collect()
    }

    fn sources(&self, p: Palette) -> Div {
        let side = column(10.).child(label("Exclude preview", p));
        let taken = match &self.taken.said {
            None if self.taken.busy => return side.child(note("Counting…", p)),
            None => return side.child(note("Shown when the plan is valid", p)),
            Some(Err(error)) => return side.child(note(error.clone(), p)),
            Some(Ok(taken)) => taken,
        };
        let rules = taken.excluded.iter().enumerate().map(|(index, it)| {
            row()
                .justify_between()
                .gap(px(8.))
                .px(px(10.))
                .py(px(6.))
                .when(index > 0, |d| d.border_t_1().border_color(p.border_row))
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .font_family(p.mono)
                        .text_size(px(11.5))
                        .text_color(p.text_secondary)
                        .child(it.rule.clone()),
                )
                .child(
                    note(
                        format!("{} files · {}", say::count(it.files), say::size(it.bytes)),
                        p,
                    )
                    .flex_none(),
                )
        });
        let least = if taken.complete { "" } else { "at least " };
        let files = format!("{least}{} files", say::count(taken.files));
        let size = say::size(taken.bytes);
        side.when(taken.excluded.is_empty(), |d| {
            d.child(note("Nothing is left out", p))
        })
        .when(!taken.excluded.is_empty(), |d| {
            d.child(boxed(p).children(rules))
        })
        .child(bb::stat_card(
            "will-protect",
            "Will protect",
            files,
            size,
            Rate::Neutral,
            p,
        ))
        .when(self.taken.busy, |d| d.child(note("Counting again…", p)))
        .when(!taken.complete, |d| {
            d.child(note(
                "There is more than could be counted in ten seconds.",
                p,
            ))
        })
    }

    fn runs(&self, now: Timestamp, p: Palette) -> Div {
        let runs = self.next.iter().filter_map(|time| say::parse(time));
        let runs: Vec<_> = runs
            .map(|time| {
                boxed(p)
                    .px(px(10.))
                    .py(px(5.))
                    .text_color(p.text_secondary)
                    .child(say::moment(time, now))
            })
            .collect();
        let none = match (self.plan.schedule.is_some(), self.plan.enabled) {
            (false, _) => "It runs when somebody starts it",
            (true, false) => "The plan is switched off",
            (true, true) => "None",
        };
        column(6.)
            .child(label("Next runs", p))
            .when(runs.is_empty(), |d| d.child(note(none, p)))
            .children(runs)
    }

    fn kept(&self, now: Timestamp, p: Palette) -> Div {
        let side = column(10.);
        let kept = match &self.kept.said {
            None if self.kept.busy => return side.child(note("Looking at the snapshots…", p)),
            None => return side.child(note("Shown when the plan is valid", p)),
            Some(Err(error)) => return side.child(note(error.clone(), p)),
            Some(Ok(kept)) => kept,
        };
        let place = self.kept.asked.as_ref().map(|(_, repository)| repository);
        let place = place.map(|it| format!("in {it}")).unwrap_or_default();
        let lines = kept.kept.iter().take(NAMED).map(|it| {
            let time = say::parse(&it.time).map(|time| say::moment(time, now));
            let why = match it.reasons.as_slice() {
                [] => "no rule deletes it".into(),
                reasons => reasons.join(", "),
            };
            row()
                .justify_between()
                .gap(px(8.))
                .text_color(p.text_secondary)
                .child(div().flex_none().child(time.unwrap_or_default()))
                .child(note(why, p).min_w_0().truncate())
        });
        let more = kept.kept.len().saturating_sub(NAMED);
        side.child(bb::stat_card(
            "kept",
            "Kept after forget",
            format!("{} of {}", kept.kept.len(), kept.total),
            place,
            Rate::Neutral,
            p,
        ))
        .child(label("Why each is kept", p))
        .children(lines)
        .when(more > 0, |d| d.child(note(format!("and {more} more"), p)))
        .when(kept.total == 0, |d| {
            d.child(note("The plan has no snapshots there yet", p))
        })
    }

    fn destinations(&self, p: Palette, cx: &Context<Self>) -> Div {
        let model = self.model.read(cx);
        let roles = [
            (Copy::Primary, "Primary"),
            (Copy::Offsite, "Offsite"),
            (Copy::Immutable, "Offsite, immutable"),
        ];
        let cards = self
            .plan
            .destinations
            .iter()
            .enumerate()
            .map(|(index, to)| {
                let known = model.repositories.iter();
                let url = known
                    .filter(|it| it.name == to.repository)
                    .map(|it| it.url.clone())
                    .next();
                let remove = Self::act(cx, move |this, cx| {
                    if index < this.plan.destinations.len() {
                        this.plan.destinations.remove(index);
                    }
                    this.changed(cx);
                });
                let button = bb::button(
                    format!("remove-{}", to.repository),
                    "Remove",
                    Button::Ghost,
                    false,
                    p,
                );
                boxed(p)
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .p(px(12.))
                    .child(
                        row()
                            .gap(px(8.))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(p.text_primary)
                                    .child(to.repository.clone()),
                            )
                            .child(bb::activate(button, p, remove)),
                    )
                    .child(
                        note(url.unwrap_or_else(|| "Not a known repository".into()), p).truncate(),
                    )
                    .child(
                        row()
                            .gap(px(12.))
                            .child(choice(
                                &format!("role-{}", to.repository),
                                &roles,
                                &to.role,
                                p,
                                cx,
                                move |this, role, cx| {
                                    if let Some(to) = this.plan.destinations.get_mut(index) {
                                        to.role = *role;
                                    }
                                    this.changed(cx);
                                },
                            ))
                            .child(choice(
                                &format!("use-{}", to.repository),
                                &[(true, "On"), (false, "Off")],
                                &to.enabled,
                                p,
                                cx,
                                move |this, on, cx| {
                                    if let Some(to) = this.plan.destinations.get_mut(index) {
                                        to.enabled = *on;
                                    }
                                    this.changed(cx);
                                },
                            )),
                    )
            });
        let cards: Vec<_> = cards.collect();
        let others = model.repositories.iter().filter(|it| {
            let mut own = self.plan.destinations.iter();
            !own.any(|to| to.repository == it.name)
        });
        let others: Vec<_> = others
            .map(|it| {
                let name = it.name.clone();
                let button = bb::button(
                    format!("add-{name}"),
                    format!("+ Add {name}"),
                    Button::Default,
                    false,
                    p,
                );
                let act = Self::act(cx, move |this, cx| {
                    this.plan.destinations.push(Destination {
                        repository: name.clone(),
                        role: Copy::Primary,
                        enabled: true,
                    });
                    this.changed(cx);
                });
                bb::activate(button, p, act)
            })
            .collect();
        let hint = "Add a repository with `xxbackup daemon add` first.";
        column(10.)
            .when(model.repositories.is_empty(), |d| d.child(note(hint, p)))
            .children(cards)
            .child(row().flex_wrap().gap(px(8.)).children(others))
    }

    /// How the plan as it is typed does by the 3-2-1-1-0 rule.
    fn rule(&self, p: Palette, cx: &Context<Self>) -> Div {
        let model = self.model.read(cx);
        let known = model.plans.plans.iter();
        let known = known.filter(|it| it.plan.name == self.plan.name).cloned();
        let status = PlanStatus {
            plan: self.plan.clone(),
            ..known.into_iter().next().unwrap_or_default()
        };
        let rules = protect::rules(&status, &model.repositories, &model.history);
        let lines = rules.into_iter().enumerate().map(|(index, rule)| {
            let (dot, word) = match rule.grade {
                Grade::Met => (Dot::Seeding, "Met"),
                Grade::Unknown => (Dot::Stopped, "Unknown"),
                Grade::Missing => (Dot::Warn, "Not met"),
            };
            boxed(p).child(
                row()
                    .h(px(28.))
                    .gap(px(8.))
                    .px(px(10.))
                    .child(bb::status_dot(format!("plan-rule-{index}"), word, dot, p))
                    .child(div().flex_1().text_color(p.text_secondary).child(format!(
                        "{} {}",
                        rule.number,
                        rule.title.to_lowercase()
                    )))
                    .child(note(word, p)),
            )
        });
        column(8.)
            .child(label("This plan against 3-2-1-1-0", p))
            .children(lines)
            .child(note("A destination counts after its first good backup.", p))
    }

    fn body(&self, p: Palette, cx: &Context<Self>) -> Div {
        let now = Timestamp::now();
        if self.toml {
            let text = match &self.valid {
                Some(Ok(text)) => text.clone(),
                Some(Err(error)) => error.clone(),
                None => "Checking…".into(),
            };
            return div()
                .font_family(p.mono)
                .text_size(px(11.5))
                .text_color(p.text_body)
                .child(text);
        }
        let main = column(12.).flex_1().min_w_0().when(
            self.old.is_none() && self.tab == Tab::Sources,
            |d| {
                let name = column(4.).child(label("Name of the plan", p));
                d.child(name.child(self.name.clone()))
            },
        );
        let two = |main: Div, width: f32, side: Div| {
            div()
                .flex()
                .items_start()
                .gap(px(20.))
                .child(main)
                .child(side.flex_none().w(px(width)))
        };
        match self.tab {
            Tab::Sources => {
                let mut fields = self.fields(self.tab, p, cx);
                // The folders, the patterns, and what is seldom used last.
                let rest = fields.split_off(2);
                let switches = row().flex_wrap().gap(px(14.));
                let main = main
                    .children(fields)
                    .child(switches.children(self.switches(self.tab)))
                    .children(rest);
                two(main, 340., self.sources(p))
            }
            Tab::Schedule => {
                let main = main
                    .children(self.fields(self.tab, p, cx))
                    .children(self.switches(self.tab));
                two(main, 300., self.runs(now, p))
            }
            Tab::Retention => {
                let fields = self.fields(self.tab, p, cx).into_iter();
                let cell = |field| div().w(px(330.)).child(field);
                let hint = "A number or unlimited, and a time such as 7d. Without any rule all \
                            snapshots stay.";
                let main = main
                    .child(note(hint, p))
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap_x(px(20.))
                            .gap_y(px(12.))
                            .children(fields.map(cell)),
                    )
                    .children(self.switches(self.tab));
                two(main, 320., self.kept(now, p))
            }
            Tab::Destinations => two(main.child(self.destinations(p, cx)), 300., self.rule(p, cx)),
            Tab::Hooks | Tab::Advanced => main
                .w(px(700.))
                .children(self.fields(self.tab, p, cx))
                .children(self.switches(self.tab)),
        }
    }

    fn tabs(&self, p: Palette, cx: &Context<Self>) -> Div {
        let tabs = TABS.into_iter().map(|tab| {
            let on = self.tab == tab && !self.toml;
            let name = format!("{tab:?}");
            // A mistake can be on a tab that is not open.
            let wrong = TEXTS
                .iter()
                .any(|it| it.tab == tab && self.errors.contains_key(it.id));
            let selector = format!("tab-{name}");
            let item = div()
                .id(SharedString::from(selector.clone()))
                .debug_selector(move || selector)
                .role(Role::Tab)
                .aria_label(name.clone())
                .aria_selected(on)
                .flex()
                .items_center()
                .h_full()
                .px(px(14.))
                .border_b_2()
                .border_color(if on { p.accent } else { p.bg_chrome })
                .text_size(px(12.))
                .text_color(match (wrong, on) {
                    (true, _) => p.error_text,
                    (_, true) => p.text_primary,
                    _ => p.text_muted,
                })
                .child(name);
            bb::activate(item, p, Self::act(cx, move |this, cx| this.show(tab, cx)))
        });
        row()
            .flex_none()
            .h(px(34.))
            .gap(px(2.))
            .px(px(10.))
            .bg(p.bg_chrome)
            .border_b_1()
            .border_color(p.border_default)
            .children(tabs)
    }

    fn foot(&self, p: Palette, cx: &Context<Self>) -> Div {
        let changes = say::things(self.changes(), "change", "changes");
        let wrong = self.errors.iter().next();
        let (text, color) = if self.leaving {
            (format!("Discard {changes}?"), p.status_warn)
        } else if self.saving {
            ("Saving…".into(), p.text_dim)
        } else if let Some(problem) = &self.problem {
            (problem.clone(), p.error_text)
        } else if let Some((id, error)) = wrong {
            let field = TEXTS.iter().find(|it| it.id == *id);
            let name = field.map_or(*id, |it| it.label);
            (format!("{name}: {error}"), p.error_text)
        } else {
            match &self.valid {
                None => (format!("Checking · {changes}"), p.text_dim),
                Some(Ok(_)) => (format!("Valid · {changes}"), p.text_dim),
                Some(Err(error)) => (error.clone(), p.error_text),
            }
        };
        let button =
            |id: &'static str, text: &'static str, kind, act: fn(&mut Self, &mut Context<Self>)| {
                let button = bb::button(id, text, kind, true, p);
                match kind {
                    Button::Disabled => button.into_any_element(),
                    _ => bb::activate(button, p, Self::act(cx, act)).into_any_element(),
                }
            };
        let foot = row()
            .flex_none()
            .h(px(56.))
            .gap(px(8.))
            .px(px(16.))
            .bg(p.bg_chrome)
            .border_t_1()
            .border_color(p.border_default)
            .child(button(
                "view-toml",
                if self.toml { "View form" } else { "View TOML" },
                Button::Ghost,
                |this, cx| {
                    this.toml = !this.toml;
                    cx.notify();
                },
            ))
            .child(
                div()
                    .id("plan-state")
                    .role(Role::Status)
                    .aria_label(text.clone())
                    .flex_1()
                    .min_w_0()
                    .text_right()
                    .line_clamp(2)
                    .text_color(color)
                    .child(text),
            );
        if self.leaving {
            return foot
                .child(button(
                    "keep-editing",
                    "Keep editing",
                    Button::Default,
                    |this, cx| {
                        this.leave(cx);
                    },
                ))
                .child(button("discard", "Discard", Button::Danger, |_, cx| {
                    cx.emit(Closed);
                }));
        }
        let can = self.is_good() && !self.saving && (self.old.is_none() || self.changes() > 0);
        let save = if can {
            Button::Primary
        } else {
            Button::Disabled
        };
        foot.child(button(
            "cancel-plan",
            "Cancel",
            Button::Default,
            |this, cx| {
                this.leave(cx);
            },
        ))
        .child(button("save-plan", "Save plan", save, |this, cx| {
            this.save(cx);
        }))
    }
}

impl Render for Editor {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = theme::palette(cx);
        let title = match &self.old {
            Some(plan) => format!("Edit plan · {}", plan.name),
            None => "New plan".into(),
        };
        let off = self.old.is_some() && !self.plan.enabled;
        let head = row()
            .flex_none()
            .h(px(42.))
            .gap(px(10.))
            .pl(px(14.))
            .pr(px(8.))
            .bg(p.bg_toolbar)
            .border_b_1()
            .border_color(p.border_default)
            .child(
                div()
                    .flex_none()
                    .size(px(10.))
                    .border_2()
                    .border_color(p.accent)
                    .rounded(px(2.)),
            )
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(p.text_primary)
                    .child(title.clone()),
            )
            .when(off, |d| {
                d.child(bb::chip("plan-off", "Switched off", Tone::Warn, false, p))
            })
            .child(div().flex_1())
            .child(blackbird::widgets::window_control(
                "close-plan",
                "Close",
                "close",
                p,
                Self::act(cx, |this, cx| this.leave(cx)),
            ));
        div()
            .id("editor")
            .debug_selector(|| "editor".into())
            .role(Role::Dialog)
            .aria_label(title)
            .occlude()
            .flex()
            .flex_col()
            .w(px(1100.))
            .h(px(800.))
            .max_w_full()
            .max_h_full()
            .bg(p.bg_app)
            .border_1()
            .border_color(p.border_window)
            .rounded(px(p.radius_panel))
            .overflow_hidden()
            .child(head)
            .child(self.tabs(p, cx))
            .child(
                keys::scroll(
                    div()
                        .id("plan-body")
                        .flex_1()
                        .min_h_0()
                        .px(px(20.))
                        .py(px(18.)),
                )
                .child(self.body(p, cx)),
            )
            .child(self.foot(p, cx))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_others_did_is_not_overwritten() {
        let plan = |name: &str, description: &str| Plan {
            name: name.into(),
            description: description.into(),
            ..Plan::default()
        };
        let now = Plans {
            plans: vec![PlanStatus {
                plan: plan("home", "one"),
                ..PlanStatus::default()
            }],
            broken: Vec::new(),
        };
        assert_eq!(other(&now, "home", Some(&plan("home", "one"))), None);
        assert_eq!(other(&now, "work", None), None);
        assert!(other(&now, "home", None).is_some());
        assert!(other(&now, "home", Some(&plan("home", "two"))).is_some());
        assert!(other(&now, "gone", Some(&plan("gone", "one"))).is_some());
    }
}
