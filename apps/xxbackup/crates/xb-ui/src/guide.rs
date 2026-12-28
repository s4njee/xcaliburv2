//! The way to a first plan that follows the 3-2-1-1-0 rule (GUI-9).

use crate::bb::{self, Button, Tone};
use crate::link::Model;
use crate::overview::{card, card_title, heading, page};
use crate::protect::{self, Grade};
use crate::restore::{Act, segments};
use crate::say;
use crate::storage::Task;
use crate::theme::{self, Palette};
use crate::window::row;
use blackbird::scale::px;
use gpui::{
    AnyElement, App, Context, Div, Entity, EventEmitter, Render, Role, SharedString, Subscription,
    Window, div, prelude::*,
};
use mkit::text_field::{InputChanged, TextField};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use xb_proto::{
    About, Call, Destination, Drill, Exclude, Job, Keep, Plan, Plans, Retention, Role as Copy,
    Schedule, State, Suggested, Suggestions, valid_name,
};

const STEPS: [&str; 5] = [
    "What to protect",
    "A copy near you",
    "A copy elsewhere",
    "Recovery kits",
    "First backup",
];

/// What the window does for the guide.
pub(crate) enum Wish {
    /// A dialog, with a name and an address to begin with.
    Dialog(Task, Option<(String, String)>),
    /// It is over.
    Leave,
}

impl EventEmitter<Wish> for Guide {}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Run {
    Not,
    /// The plan is being saved and started.
    Asked,
    Backup(Vec<u64>),
    Drill(Vec<u64>),
    Done,
}

pub(crate) struct Guide {
    model: Entity<Model>,
    step: usize,
    /// All that can be chosen, and what is.
    sources: Vec<(Suggested, bool)>,
    disks: Vec<String>,
    folder: (Entity<TextField>, String),
    name: (Entity<TextField>, String),
    /// Repositories, by their names.
    near: Option<String>,
    far: Option<String>,
    without_far: bool,
    about: BTreeMap<String, Result<About, String>>,
    /// Kits that somebody says to have in a safe place.
    kept: BTreeSet<String>,
    /// The plan that this guide saved.
    made: Option<String>,
    run: Run,
    problem: Option<String>,
    _tasks: Vec<gpui::Task<()>>,
    _subscriptions: Vec<Subscription>,
}

/// Whether somebody types a path from the root.
fn is_path(text: &str) -> bool {
    text.starts_with('/') && !text.chars().any(char::is_control)
}

fn title(source: &Suggested) -> String {
    match (&source.path, &source.app) {
        (Some(path), _) => path.clone(),
        (None, Some(app)) => {
            let kind = match app.kind.as_str() {
                "postgres" => "PostgreSQL",
                "mysql" => "MySQL or MariaDB",
                other => other,
            };
            match &app.container {
                Some(container) => format!("{kind} in {container}"),
                None => kind.into(),
            }
        }
        (None, None) => String::new(),
    }
}

/// An example of a name and an address on this disk.
fn on_disk(disk: &str) -> (String, String) {
    let name = disk.rsplit('/').next().unwrap_or_default();
    let name: String = name
        .to_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    let name = name.trim_matches('-');
    let name = if valid_name(name) { name } else { "disk" };
    let folder = disk.trim_end_matches('/');
    (name.into(), format!("{folder}/xxbackup"))
}

impl Guide {
    pub(crate) fn new(model: Entity<Model>, cx: &mut Context<Self>) -> Self {
        let folder = cx.new(|cx| TextField::new(cx).with_label("Another folder"));
        let name = cx.new(|cx| {
            let mut field = TextField::new(cx).with_label("Name of the plan");
            field.set_value("home", cx);
            field
        });
        let subscriptions = vec![
            cx.observe(&model, |this, _, cx| {
                this.follow(cx);
                cx.notify();
            }),
            cx.subscribe(&folder, |this, _, InputChanged(text), cx| {
                this.folder.1 = text.trim().into();
                cx.notify();
            }),
            cx.subscribe(&name, |this, _, InputChanged(text), cx| {
                this.name.1 = text.trim().into();
                this.problem = None;
                cx.notify();
            }),
        ];
        let answer = model.read(cx).ask::<Suggestions>(Call::Suggest);
        let asked = cx.spawn(async move |this, cx| {
            let answer = answer.await;
            let _ = this.update(cx, |this: &mut Self, cx| {
                match answer {
                    Ok(found) => {
                        let found_sources = found.sources.into_iter();
                        // What somebody added meanwhile stays.
                        let own = std::mem::take(&mut this.sources);
                        this.sources = found_sources
                            .map(|it| {
                                let usual = it.usual;
                                (it, usual)
                            })
                            .chain(own)
                            .collect();
                        this.disks = found.disks;
                    }
                    Err(error) => this.problem = Some(error),
                }
                cx.notify();
            });
        });
        Self {
            model,
            step: 0,
            sources: Vec::new(),
            disks: Vec::new(),
            folder: (folder, String::new()),
            name: (name, "home".into()),
            near: None,
            far: None,
            without_far: false,
            about: BTreeMap::new(),
            kept: BTreeSet::new(),
            made: None,
            run: Run::Not,
            problem: None,
            _tasks: vec![asked],
            _subscriptions: subscriptions,
        }
    }

    #[cfg(all(test, debug_assertions))]
    pub(crate) fn type_folder(&self, text: &str, cx: &mut App) {
        let text = text.to_owned();
        self.folder.0.update(cx, |field, cx| {
            field.set_value(text.clone(), cx);
            cx.emit(InputChanged(text));
        });
    }

    #[cfg(all(test, debug_assertions))]
    pub(crate) fn is_done(&self) -> bool {
        self.run == Run::Done
    }

    #[cfg(all(test, debug_assertions))]
    pub(crate) fn step(&self) -> usize {
        self.step
    }

    /// For pictures: `next`, `start`, `keep`, or the name of a repository.
    #[cfg(feature = "shots")]
    pub(crate) fn drive(&mut self, what: &str, cx: &mut Context<Self>) {
        match what {
            "next" if self.missing().is_none() => self.step += 1,
            "next" => {}
            "start" => self.start(cx),
            "keep" => self.kept = self.encrypted().cloned().collect(),
            name => self.choose(name.into(), cx),
        }
        cx.notify();
    }

    fn chosen(&self) -> impl Iterator<Item = &Suggested> {
        self.sources.iter().filter(|(_, on)| *on).map(|(it, _)| it)
    }

    fn add_folder(&mut self, cx: &mut Context<Self>) {
        let path = self.folder.1.trim_end_matches('/').to_owned();
        if !is_path(&path) {
            return;
        }
        let known = |it: &&mut (Suggested, bool)| it.0.path.as_ref() == Some(&path);
        match self.sources.iter_mut().find(known) {
            Some((_, on)) => *on = true,
            None => {
                let source = Suggested {
                    path: Some(path),
                    ..Suggested::default()
                };
                self.sources.push((source, true));
            }
        }
        self.folder.1.clear();
        self.folder.0.update(cx, |it, cx| it.set_value("", cx));
        cx.notify();
    }

    /// A dialog closed. If it made a repository, that is the one of this step.
    pub(crate) fn changed(&mut self, made: Option<String>, cx: &mut Context<Self>) {
        let Some(name) = made else {
            return;
        };
        self.model.update(cx, Model::refresh);
        self.choose(name, cx);
    }

    fn choose(&mut self, name: String, cx: &mut Context<Self>) {
        self.problem = None;
        let (this, other) = match self.step {
            1 => (&mut self.near, &mut self.far),
            2 => (&mut self.far, &mut self.near),
            _ => return,
        };
        // Two copies in one place are one copy.
        if other.as_ref() == Some(&name) {
            *other = None;
        }
        *this = Some(name.clone());
        if self.step == 2 {
            self.without_far = false;
        }
        self.look(name, cx);
        cx.notify();
    }

    /// Ask whether it is encrypted and locked.
    fn look(&mut self, name: String, cx: &mut Context<Self>) {
        let call = Call::AboutRepository {
            repository: name.clone(),
        };
        let answer = self.model.read(cx).ask::<About>(call);
        self._tasks.push(cx.spawn(async move |this, cx| {
            let answer = answer.await;
            let _ = this.update(cx, |this, cx| {
                this.about.insert(name, answer);
                cx.notify();
            });
        }));
    }

    /// The repositories of the plan.
    fn places(&self) -> impl Iterator<Item = &String> {
        let far = self.far.iter().filter(|_| !self.without_far);
        self.near.iter().chain(far)
    }

    /// Those that nobody can read without a key.
    fn encrypted(&self) -> impl Iterator<Item = &String> {
        self.places().filter(|name| {
            let about = self.about.get(*name);
            about.is_none_or(|it| it.as_ref().is_ok_and(|it| it.encrypted))
        })
    }

    /// Why this step is not done.
    fn missing(&self) -> Option<String> {
        let place = |name: &Option<String>| match name {
            None => Some("Choose a repository, or add one.".into()),
            Some(name) => match self.about.get(name) {
                None => Some(format!("Looking at {name}…")),
                Some(Err(error)) => Some(format!("{name}: {error}")),
                Some(Ok(_)) => None,
            },
        };
        match self.step {
            0 => (self.chosen().next().is_none()).then(|| "Choose something to protect.".into()),
            1 => place(&self.near),
            2 if self.without_far => None,
            2 => place(&self.far),
            3 => self
                .encrypted()
                .find(|name| !self.kept.contains(*name))
                .map(|name| format!("Keep the recovery kit of {name} in a safe place first.")),
            _ => None,
        }
    }

    fn plan(&self) -> Plan {
        let keep = |number| Some(Keep::Count(number));
        let role = |name: &String| {
            let about = self.about.get(name).and_then(|it| it.as_ref().ok());
            let locked = about.is_some_and(|it| it.immutable.is_some());
            match self.near.as_ref() == Some(name) {
                true => Copy::Primary,
                false if locked => Copy::Immutable,
                false => Copy::Offsite,
            }
        };
        Plan {
            name: self.name.1.clone(),
            sources: self.chosen().filter_map(|it| it.path.clone()).collect(),
            apps: self.chosen().filter_map(|it| it.app.clone()).collect(),
            exclude: Exclude {
                presets: vec!["caches".into(), "trash".into()],
                ..Exclude::default()
            },
            schedule: Some(Schedule {
                every: Some("1d".into()),
                ..Schedule::default()
            }),
            rpo: Some("3d".into()),
            retention: Some(Retention {
                daily: keep(7),
                weekly: keep(4),
                monthly: keep(12),
                prune: true,
                ..Retention::default()
            }),
            drill: Some(Drill {
                every: Some("30d".into()),
                ..Drill::default()
            }),
            destinations: self
                .places()
                .map(|name| Destination {
                    repository: name.clone(),
                    role: role(name),
                    enabled: true,
                })
                .collect(),
            ..Plan::default()
        }
    }

    /// Save the plan and run it.
    fn start(&mut self, cx: &mut Context<Self>) {
        if !matches!(self.run, Run::Not) {
            return;
        }
        self.problem = None;
        let plan = self.plan();
        let name = plan.name.clone();
        if !valid_name(&name) {
            self.problem = Some("The name can have letters, digits, dots and dashes.".into());
            cx.notify();
            return;
        }
        self.run = Run::Asked;
        let own = self.made.as_ref() == Some(&name);
        let model = self.model.clone();
        self._tasks.push(cx.spawn(async move |this, cx| {
            let result = async {
                let plans = model.read_with(cx, |it, _| it.ask::<Plans>(Call::Plans));
                let plans = plans.await?;
                // A plan that somebody made in another way is not replaced.
                if !own && plans.plans.iter().any(|it| it.plan.name == name) {
                    return Err(format!("there is a plan named {name}. Choose another name"));
                }
                let call = Call::PutPlan(Box::new(plan));
                model.read_with(cx, |it, _| it.ask::<Value>(call)).await?;
                let _ = this.update(cx, |this, _| this.made = Some(name.clone()));
                let call = Call::RunPlan { name };
                model.read_with(cx, |it, _| it.ask::<Vec<Job>>(call)).await
            };
            let result = result.await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(jobs) => this.run = Run::Backup(jobs.iter().map(|job| job.id).collect()),
                    Err(error) => {
                        this.run = Run::Not;
                        this.problem = Some(error);
                    }
                }
                this.model.update(cx, Model::refresh);
                this.follow(cx);
                cx.notify();
            });
        }));
        cx.notify();
    }

    /// Go on when all jobs of a part have ended.
    fn follow(&mut self, cx: &mut Context<Self>) {
        let (Run::Backup(jobs) | Run::Drill(jobs)) = &self.run else {
            return;
        };
        let model = self.model.read(cx);
        let states = jobs.iter().map(|id| model.job(*id).map(|job| job.state));
        let Some(states) = states.collect::<Option<Vec<_>>>() else {
            return;
        };
        if !states.iter().all(|state| state.is_over()) {
            return;
        }
        let bad = |state: &State| matches!(state, State::Failed | State::Cancelled);
        if matches!(self.run, Run::Drill(_)) {
            self.run = Run::Done;
            return;
        }
        if states.iter().any(bad) {
            self.run = Run::Not;
            self.problem = Some(
                "Not every backup worked. The view of its job says why. You can go back and \
                 change something, or try again."
                    .into(),
            );
            return;
        }
        let Some(name) = self.made.clone() else {
            return;
        };
        self.run = Run::Asked;
        let answer = model.ask::<Vec<Job>>(Call::DrillPlan { name });
        self._tasks.push(cx.spawn(async move |this, cx| {
            let answer = answer.await;
            let _ = this.update(cx, |this, cx| {
                match answer {
                    Ok(jobs) => this.run = Run::Drill(jobs.iter().map(|job| job.id).collect()),
                    Err(error) => {
                        this.run = Run::Done;
                        this.problem = Some(error);
                    }
                }
                this.follow(cx);
                cx.notify();
            });
        }));
    }

    fn act(
        cx: &Context<Self>,
        action: impl Fn(&mut Self, &mut Context<Self>) + 'static,
    ) -> impl Fn(&mut Window, &mut App) + 'static {
        let view = cx.weak_entity();
        move |_, cx| {
            let _ = view.update(cx, |this, cx| {
                action(this, cx);
                cx.notify();
            });
        }
    }

    fn button(
        id: impl Into<SharedString>,
        text: impl Into<SharedString>,
        kind: Button,
        p: Palette,
        cx: &Context<Self>,
        action: impl Fn(&mut Self, &mut Context<Self>) + 'static,
    ) -> AnyElement {
        let id: SharedString = id.into();
        let selector = id.to_string();
        let button = bb::button(id, text, kind, false, p).debug_selector(move || selector);
        bb::activate(button, p, Self::act(cx, action)).into_any_element()
    }

    /// A line that can be ticked.
    fn tick(
        id: String,
        text: String,
        note: String,
        on: bool,
        p: Palette,
        act: impl Fn(&mut Window, &mut App) + 'static,
    ) -> impl IntoElement {
        let selector = id.clone();
        let mark = div()
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .size(px(16.))
            .rounded(px(4.))
            .border_1()
            .border_color(if on { p.accent } else { p.border_control })
            .when(on, |d| {
                d.child(div().size(px(8.)).rounded(px(2.)).bg(p.accent))
            });
        let item = row()
            .id(SharedString::from(id))
            .debug_selector(move || selector)
            .role(Role::CheckBox)
            .aria_label(text.clone())
            .aria_toggled(on.into())
            .min_h(px(34.))
            .gap(px(10.))
            .px(px(12.))
            .border_b_1()
            .border_color(p.border_row)
            .child(mark)
            .child(div().flex_none().text_color(p.text_primary).child(text))
            .child(div().flex_1().min_w_0().text_color(p.text_dim).child(note));
        bb::activate(item, p, act)
    }

    fn what(&self, p: Palette, cx: &Context<Self>) -> Div {
        let lines = self.sources.iter().enumerate().map(|(index, (it, on))| {
            let act = Self::act(cx, move |this, _| {
                if let Some((_, on)) = this.sources.get_mut(index) {
                    *on = !*on;
                }
            });
            Self::tick(
                format!("source-{index}"),
                title(it),
                it.note.clone(),
                *on,
                p,
                act,
            )
        });
        let kind = if is_path(&self.folder.1) {
            Button::Default
        } else {
            Button::Disabled
        };
        div().flex().flex_col().children(lines).child(
            row()
                .items_end()
                .gap(px(10.))
                .p(px(12.))
                .child(labelled(
                    "Another folder, from the root",
                    self.folder.0.clone(),
                    p,
                ))
                .child(Self::button(
                    "add-folder",
                    "Add folder",
                    kind,
                    p,
                    cx,
                    Self::add_folder,
                )),
        )
    }

    fn place(&self, near: bool, p: Palette, cx: &Context<Self>) -> Div {
        let chosen = if near { &self.near } else { &self.far };
        let chosen = chosen.as_ref().filter(|_| near || !self.without_far);
        let all = &self.model.read(cx).repositories;
        let options = all.iter().map(|it| {
            let name = it.name.clone();
            let act = Self::act(cx, move |this, cx| this.choose(name.clone(), cx));
            let act: Act = Box::new(act);
            let on = chosen == Some(&it.name);
            (SharedString::from(it.name.clone()), on, act)
        });
        let text = if near {
            "A disk that you plug in or a server in the house brings files back fast. It should not \
             be the disk that has the files."
        } else {
            "A copy in another place survives fire and theft. With object storage that locks what \
             it has, not even somebody who gets into this computer can delete it."
        };
        let disks = self.disks.iter().filter(|_| near).map(|disk| {
            let start = on_disk(disk);
            let text = format!("Use {disk}…");
            Self::button(
                format!("disk-{disk}"),
                text,
                Button::Default,
                p,
                cx,
                move |_, cx| cx.emit(Wish::Dialog(Task::Add, Some(start.clone()))),
            )
        });
        let about = chosen.and_then(|name| self.about.get(name));
        let about = about.and_then(|it| it.as_ref().ok()).map(|about| {
            let encrypted = match about.encrypted {
                true => bb::chip("encrypted", "Encrypted", Tone::Accent, false, p),
                false => bb::chip("encrypted", "Not encrypted", Tone::Warn, false, p),
            };
            let locked = about.immutable.as_ref().map(|lock| {
                let text = format!("Locked for {} days", lock.days);
                bb::chip("locked", text, Tone::Apps, false, p)
            });
            row().gap(px(8.)).child(encrypted).children(locked)
        });
        div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .p(px(12.))
            .child(div().text_color(p.text_secondary).child(text))
            .when(!all.is_empty(), |d| {
                d.child(segments("Place", options.collect(), p))
            })
            .children(about)
            .child(
                row()
                    .flex_wrap()
                    .gap(px(8.))
                    .children(disks)
                    .child(Self::button(
                        "add-place",
                        "Add repository…",
                        Button::Default,
                        p,
                        cx,
                        |_, cx| cx.emit(Wish::Dialog(Task::Add, None)),
                    )),
            )
            .when(!near, |d| {
                let act = Self::act(cx, |this, _| this.without_far = !this.without_far);
                let note = "The plan will not meet the rules for media, offsite and immutable. \
                            You can add it later.";
                d.child(Self::tick(
                    "without-far".into(),
                    "Go on without it for now".into(),
                    note.into(),
                    self.without_far,
                    p,
                    act,
                ))
            })
    }

    fn kits(&self, p: Palette, cx: &Context<Self>) -> Div {
        let text = "Without its key nobody can read an encrypted backup, and the key is on this \
                    computer. If the computer is gone, the recovery kit brings the files back. \
                    Print it, or keep it on something that is not in this house.";
        let kits = self.encrypted().map(|name| {
            let of = name.clone();
            let save = Self::button(
                format!("kit-{name}"),
                format!("Save the kit of {name}…"),
                Button::Default,
                p,
                cx,
                move |_, cx| cx.emit(Wish::Dialog(Task::Kit(of.clone()), None)),
            );
            let of = name.clone();
            let act = Self::act(cx, move |this, _| {
                if !this.kept.remove(&of) {
                    this.kept.insert(of.clone());
                }
            });
            div()
                .flex()
                .flex_col()
                .gap(px(6.))
                .child(row().child(save))
                .child(Self::tick(
                    format!("kept-{name}"),
                    format!("The kit of {name} is in a safe place"),
                    "Not on this computer alone".into(),
                    self.kept.contains(name),
                    p,
                    act,
                ))
        });
        let none = self.encrypted().next().is_none();
        div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .p(px(12.))
            .child(div().text_color(p.text_secondary).child(match none {
                true => "No repository of this plan is encrypted, so there is no key to keep.",
                false => text,
            }))
            .children(kits)
    }

    fn first(&self, p: Palette, cx: &Context<Self>) -> Div {
        let model = self.model.read(cx);
        let plan = self.plan();
        let mut to = plan.destinations.iter().map(|it| it.repository.as_str());
        let to = match (to.next(), to.next()) {
            (Some(near), Some(far)) => format!("{near} and {far}"),
            (near, _) => near.unwrap_or_default().into(),
        };
        let text = format!(
            "Each day {} goes to {to}. Backups of the last 7 days, 4 weeks and 12 months stay. \
             Once a month some files are restored for a test. You can change all this in the plan.",
            self.chosen().map(title).collect::<Vec<_>>().join(", ")
        );
        let jobs = self
            .made
            .iter()
            .flat_map(|name| {
                let of = move |job: &&Job| {
                    job.plan.as_ref() == Some(name) && matches!(&*job.kind, "backup" | "drill")
                };
                model.jobs.values().filter(of)
            })
            .map(|job| {
                let (tone, state) = match job.state {
                    State::Queued => (Tone::Default, "Waiting".into()),
                    State::Running => {
                        let progress = &job.progress;
                        (
                            Tone::Default,
                            format!("{} so far", say::size(progress.read)),
                        )
                    }
                    State::Succeeded => (Tone::Accent, "Good".into()),
                    State::Partial => (
                        Tone::Warn,
                        format!("{} files failed", say::count(job.failed)),
                    ),
                    State::Failed => (Tone::Error, "Failed".into()),
                    State::Cancelled => (Tone::Warn, "Cancelled".into()),
                    State::Unknown => (Tone::Default, "Unknown".into()),
                };
                let kind = match job.kind.as_str() {
                    "backup" => "Backup to",
                    "drill" => "Test restore from",
                    other => other,
                };
                let line = row()
                    .min_h(px(32.))
                    .gap(px(10.))
                    .child(
                        div()
                            .w(px(260.))
                            .flex_none()
                            .text_color(p.text_primary)
                            .child(format!("{} {}", say::capital(kind), job.repository)),
                    )
                    .child(bb::chip(format!("job-{}", job.id), state, tone, false, p));
                line.children(job.error.clone().map(|error| {
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_color(p.error_text)
                        .child(say::capital(&error))
                }))
            });
        let part = div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .p(px(12.))
            .child(div().text_color(p.text_secondary).child(text))
            .when(self.run == Run::Not, |d| {
                d.child(div().flex().max_w(px(320.)).child(labelled(
                    "Name of the plan",
                    self.name.0.clone(),
                    p,
                )))
            })
            .children(jobs);
        if self.run != Run::Done {
            return part;
        }
        let plans = &model.plans.plans;
        let status = plans
            .iter()
            .find(|it| Some(&it.plan.name) == self.made.as_ref());
        let Some(status) = status else {
            return part;
        };
        let rules = protect::rules(status, &model.repositories, &model.history);
        let score = protect::score(&rules);
        let rules = rules.into_iter().map(|rule| {
            let (tone, text) = match rule.grade {
                Grade::Met => (Tone::Accent, "Met"),
                Grade::Unknown => (Tone::Default, "Unknown"),
                Grade::Missing => (Tone::Warn, "Missing"),
            };
            row()
                .gap(px(10.))
                .child(
                    div()
                        .w(px(260.))
                        .flex_none()
                        .text_color(p.text_primary)
                        .child(format!("{} · {}", rule.number, rule.title)),
                )
                .child(div().flex().flex_none().w(px(70.)).child(bb::chip(
                    format!("rule-{}", rule.title),
                    text,
                    tone,
                    false,
                    p,
                )))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_color(p.text_dim)
                        .child(rule.detail),
                )
        });
        part.child(
            div()
                .debug_selector(|| "guide-score".into())
                .pt(px(4.))
                .text_size(px(15.))
                .text_color(p.text_primary)
                .child(format!("3-2-1-1-0: {score} of 5 rules are met")),
        )
        .children(rules)
    }

    fn foot(&self, p: Palette, cx: &Context<Self>) -> Div {
        let missing = self.missing();
        let last = self.step + 1 == STEPS.len();
        let (role, color, text) = match (&self.problem, &missing) {
            (Some(problem), _) => (Role::Alert, p.error_text, say::capital(problem)),
            (None, Some(missing)) => (Role::Status, p.text_dim, say::capital(missing)),
            (None, None) => {
                let text = match self.run {
                    Run::Not => "",
                    Run::Asked | Run::Backup(_) => {
                        "The first backup can take hours. You can leave \
                                                    this page and come back."
                    }
                    Run::Drill(_) => "Some files are restored and compared.",
                    Run::Done => "The service goes on by itself. This window can be closed.",
                };
                (Role::Status, p.text_dim, text.into())
            }
        };
        let (id, label, ready): (_, _, bool) = match self.run {
            _ if !last => ("guide-next", "Next", missing.is_none()),
            Run::Not => ("guide-start", "Start the first backup", true),
            Run::Done => ("guide-done", "Done", true),
            _ => ("guide-start", "At work…", false),
        };
        let kind = if ready {
            Button::Primary
        } else {
            Button::Disabled
        };
        let back = self.step > 0 && matches!(self.run, Run::Not);
        row()
            .flex_none()
            .gap(px(10.))
            .child(
                div()
                    .id("guide-state")
                    .debug_selector(|| "guide-state".into())
                    .role(role)
                    .aria_label(text.clone())
                    .flex_1()
                    .min_w_0()
                    .text_color(color)
                    .child(text),
            )
            .when(back, |d| {
                d.child(Self::button(
                    "guide-back",
                    "Back",
                    Button::Default,
                    p,
                    cx,
                    |this, _| {
                        this.step -= 1;
                        this.problem = None;
                    },
                ))
            })
            .child(Self::button(id, label, kind, p, cx, move |this, cx| {
                if !ready {
                    return;
                }
                match this.run {
                    _ if !last => {
                        this.step += 1;
                        this.problem = None;
                    }
                    Run::Not => this.start(cx),
                    _ => cx.emit(Wish::Leave),
                }
            }))
    }
}

fn labelled(label: &'static str, field: Entity<TextField>, p: Palette) -> Div {
    let label = div().text_size(px(11.)).text_color(p.text_dim).child(label);
    div()
        .flex()
        .flex_col()
        .flex_1()
        .min_w(px(200.))
        .gap(px(3.))
        .child(label)
        .child(field)
}

impl Render for Guide {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = theme::palette(cx);
        let text = "Three copies, on two kinds of storage, one of them elsewhere, one that nobody \
                    can change, and no errors when it is tested.";
        let steps = STEPS.iter().enumerate().map(|(index, name)| {
            let now = index == self.step;
            row()
                .gap(px(6.))
                .px(px(10.))
                .h(px(24.))
                .rounded(px(p.radius_control))
                .when(now, |d| d.bg(p.bg_control_active))
                .text_color(match index.cmp(&self.step) {
                    std::cmp::Ordering::Less => p.text_secondary,
                    std::cmp::Ordering::Equal => p.text_primary,
                    std::cmp::Ordering::Greater => p.text_dim,
                })
                .child(format!("{} {name}", index + 1))
        });
        let body = match self.step {
            0 => self.what(p, cx),
            1 => self.place(true, p, cx),
            2 => self.place(false, p, cx),
            3 => self.kits(p, cx),
            _ => self.first(p, cx),
        };
        let side = format!("step {} of {}", self.step + 1, STEPS.len());
        page("guide")
            .child(
                div()
                    .flex_none()
                    .flex()
                    .child(heading("Set up backups", text, p)),
            )
            .child(row().flex_none().flex_wrap().gap(px(4.)).children(steps))
            .child(
                card(p)
                    .flex_none()
                    .bg(p.bg_panel)
                    .child(card_title(STEPS[self.step], side, p))
                    .child(body),
            )
            .child(self.foot(p, cx))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_disk_gives_a_name_and_an_address() {
        let of = |disk| on_disk(disk);
        assert_eq!(
            of("/Volumes/My Disk"),
            ("my-disk".into(), "/Volumes/My Disk/xxbackup".into())
        );
        assert_eq!(of("/mnt/ü").0, "disk");
    }
}
