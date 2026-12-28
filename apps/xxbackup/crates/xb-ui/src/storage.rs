//! Where backups are kept (GUI-7), as in design/Repositories.dc.html.

use crate::assets::Icon;
use crate::bb::{self, Button, Dot, Progress, ProgressStyle, Rate, Tone};
use crate::link::Model;
use crate::overview::{card, card_title, heading, page, table_head};
use crate::say;
use crate::theme::{self, Palette};
use crate::window::{empty, row};
use blackbird::scale::px;
use gpui::{
    AnyElement, App, Context, Div, Entity, EventEmitter, FontWeight, Render, Role, Subscription,
    Window, div, prelude::*,
};
use jiff::Timestamp;
use std::collections::HashMap;
use xb_proto::{About, Call, Ended, Immutable, Job, Repository, Role as Place, State};

/// What needs a dialog.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Task {
    Add,
    AddKey(String),
    RemoveKey { repository: String, key: String },
    Kit(String),
    Prune(String),
    Replicate(Option<String>),
    Remove(String),
}

impl EventEmitter<Task> for Storage {}

pub(crate) struct Storage {
    model: Entity<Model>,
    chosen: Option<String>,
    /// What the service found when it opened them, or why it could not.
    about: HashMap<String, Result<About, String>>,
    asking: Option<(String, gpui::Task<()>)>,
    /// How the last click ended.
    said: Option<String>,
    _subscription: Subscription,
}

/// In words, what kind of place an address leads to.
pub(crate) fn backend(url: &str) -> &'static str {
    match url.split_once("://").map(|(scheme, _)| scheme) {
        None | Some("file") => "Folder",
        Some("s3") if cold(url) => "S3, cold storage",
        Some("s3") => "S3",
        Some("azure") => "Azure",
        Some("gs") => "Google Cloud",
        Some("b2") => "Backblaze B2",
        Some("swift") => "Swift",
        Some("webdav+https" | "webdav+http") => "WebDAV",
        Some("sftp") => "SFTP",
        Some("ssh" | "ssh+udp") => "xxbackup over SSH",
        Some("rclone") => "rclone",
        Some(_) => "Other",
    }
}

/// Whether the content of new parts has to be asked for before it can be read.
fn cold(url: &str) -> bool {
    ["class=GLACIER", "class=DEEP_ARCHIVE", "class=Archive"]
        .into_iter()
        .any(|class| {
            let after = url.split_once(class).map(|(_, after)| after);
            after.is_some_and(|after| after.is_empty() || after.starts_with('&'))
        })
}

/// What `kind` last came to with this repository, whoever wanted it.
fn last<'a>(history: &'a [Job], name: &str, kind: &str) -> Option<&'a Job> {
    history
        .iter()
        .filter(|job| job.repository == name && job.kind == kind)
        .find(|job| job.state != State::Cancelled)
}

/// How a repository is, for the last column.
fn health(model: &Model, name: &str) -> (Dot, &'static str) {
    let busy = model
        .running()
        .find(|job| job.repository == name)
        .map(|job| job.kind.as_str());
    let history = &model.history;
    let bad = |kind| last(history, name, kind).is_some_and(|job| job.state != State::Succeeded);
    match busy {
        Some("check") => (Dot::Checking, "Checking"),
        _ if bad("check") => (Dot::Error, "Check failed"),
        _ if bad("drill") => (Dot::Warn, "Drill failed"),
        Some(_) => (Dot::Downloading, "In use"),
        None if last(history, name, "check").is_some() => (Dot::Seeding, "Healthy"),
        None => (Dot::Stopped, "Never checked"),
    }
}

/// What plans use it for.
fn role(model: &Model, name: &str) -> (Tone, &'static str) {
    let plans = model.plans.plans.iter();
    let roles: Vec<Place> = plans
        .flat_map(|status| &status.plan.destinations)
        .filter(|to| to.enabled && to.repository == name)
        .map(|to| to.role)
        .collect();
    match () {
        () if roles.contains(&Place::Immutable) => (Tone::Apps, "Offsite · locked"),
        () if roles.contains(&Place::Offsite) => (Tone::Cyan, "Offsite"),
        () if roles.contains(&Place::Primary) => (Tone::Default, "Primary"),
        () => (Tone::Skip, "In no plan"),
    }
}

fn locked(immutable: &Immutable) -> String {
    format!("Object Lock · {} · {} d", immutable.mode, immutable.days)
}

fn when(job: Option<&Job>, now: Timestamp) -> String {
    let time = job.and_then(|job| say::parse(job.finished.as_deref()?));
    time.map_or_else(|| "never".into(), |time| say::ago(time, now))
}

fn columns(cells: [AnyElement; 9]) -> Div {
    let widths = [110., 120., 0., 120., 100., 130., 70., 80., 120.];
    row()
        .gap(px(10.))
        .px(px(14.))
        .children(cells.into_iter().zip(widths).map(|(cell, width)| {
            let cell = div().min_w_0().truncate().child(cell);
            if width == 0. {
                cell.flex_1().min_w(px(160.))
            } else {
                cell.flex_none().w(px(width))
            }
        }))
}

/// How to restore with other tools, from the root of the repository.
fn commands(encrypted: bool) -> [(&'static str, String); 3] {
    let (key, open, ending) = if encrypted {
        (
            "--identity repository.key ",
            "age -d -i repository.key",
            ".age",
        )
    } else {
        ("", "cat", "")
    };
    [
        (
            "# storage integrity, no keys needed",
            "b3sum --check snapshots/$SNAP/parts.b3".into(),
        ),
        (
            if encrypted {
                "# unpack the restore kit, with the key of the recovery kit in a file"
            } else {
                "# unpack the restore kit"
            },
            format!(
                "mkdir /tmp/kit\n{open} snapshots/$SNAP/restore-kit.tar{ending} | tar -x -C /tmp/kit"
            ),
        ),
        (
            "# every file, checked before it is done",
            format!("sh /tmp/kit/restore.sh --repo \"$PWD\" {key}/tmp/restored"),
        ),
    ]
}

impl Storage {
    pub(crate) fn new(model: Entity<Model>, cx: &mut Context<Self>) -> Self {
        let subscription = cx.observe(&model, |this, _, cx| {
            this.look(cx);
            cx.notify();
        });
        let mut storage = Self {
            model,
            chosen: None,
            about: HashMap::new(),
            asking: None,
            said: None,
            _subscription: subscription,
        };
        storage.look(cx);
        storage
    }

    /// The one that is chosen, or else the first.
    fn current(&self, cx: &App) -> Option<Repository> {
        let all = &self.model.read(cx).repositories;
        let chosen = all.iter().find(|it| Some(&it.name) == self.chosen.as_ref());
        chosen.or(all.first()).cloned()
    }

    /// Let the service open the repository that is shown, once.
    fn look(&mut self, cx: &mut Context<Self>) {
        let model = self.model.read(cx);
        let Some(name) = self.current(cx).map(|it| it.name) else {
            return;
        };
        let asked = self
            .asking
            .as_ref()
            .is_some_and(|(asked, _)| *asked == name);
        if asked || self.about.contains_key(&name) || !model.is_online() {
            return;
        }
        let repository = name.clone();
        let answer = model.ask::<About>(Call::AboutRepository { repository });
        let of = name.clone();
        let task = cx.spawn(async move |this, cx| {
            let answer = answer.await;
            let _ = this.update(cx, |this, cx| {
                this.about.insert(of, answer);
                this.asking = None;
                cx.notify();
            });
        });
        self.asking = Some((name, task));
    }

    fn choose(&mut self, name: String, cx: &mut Context<Self>) {
        // What could not be opened before is tried again.
        if self.about.get(&name).is_some_and(Result::is_err) {
            self.about.remove(&name);
        }
        self.chosen = Some(name);
        self.said = None;
        self.look(cx);
        cx.notify();
    }

    /// A dialog ended, perhaps with a repository that is new or not the same.
    pub(crate) fn changed(&mut self, made: Option<String>, cx: &mut Context<Self>) {
        if let Some(name) = made {
            self.about.remove(&name);
            self.asking = None;
            self.model.update(cx, Model::refresh);
            self.choose(name, cx);
        }
    }

    fn check(&mut self, names: Vec<String>, cx: &mut Context<Self>) {
        self.said = None;
        for name in names {
            let request = serde_json::json!({"op": "check", "repo": name});
            let call = Call::Start { request };
            // Without its dialog, since there can be several. An error is shown.
            self.model
                .update(cx, |model, cx| model.call::<Job>(call, cx).detach());
        }
    }

    fn unlock(&mut self, repository: String, cx: &mut Context<Self>) {
        self.said = None;
        let call = Call::Unlock { repository };
        let ended = self
            .model
            .update(cx, |model, cx| model.call::<Vec<Ended>>(call, cx));
        cx.spawn(async move |this, cx| {
            if let Ok(ended) = ended.await {
                let _ = this.update(cx, |this, cx| {
                    this.said = Some(match ended.as_slice() {
                        [] => "No lock was left behind. Locks that are in use stay.".into(),
                        ended => {
                            let hosts: Vec<&str> =
                                ended.iter().map(|lock| lock.host.as_str()).collect();
                            let count = say::things(ended.len(), "lock", "locks");
                            format!(
                                "Ended {count} of programs that are gone, on {}.",
                                hosts.join(", ")
                            )
                        }
                    });
                    cx.notify();
                });
            }
        })
        .detach();
    }

    fn act(
        cx: &Context<Self>,
        action: impl Fn(&mut Self, &mut Context<Self>) + 'static,
    ) -> impl Fn(&mut Window, &mut App) + 'static {
        let view = cx.weak_entity();
        move |_, cx| {
            let _ = view.update(cx, |this, cx| action(this, cx));
        }
    }

    fn button(
        id: &'static str,
        text: &'static str,
        kind: Button,
        p: Palette,
        cx: &Context<Self>,
        action: impl Fn(&mut Self, &mut Context<Self>) + 'static,
    ) -> impl IntoElement {
        let button = bb::button(id, text, kind, true, p).debug_selector(move || id.into());
        bb::activate(button, p, Self::act(cx, action))
    }

    fn opens(
        id: &'static str,
        text: &'static str,
        kind: Button,
        task: Task,
        p: Palette,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        Self::button(id, text, kind, p, cx, move |_, cx| cx.emit(task.clone()))
    }

    fn table(&self, now: Timestamp, p: Palette, cx: &Context<Self>) -> impl IntoElement {
        let model = self.model.read(cx);
        let titles = [
            "Name",
            "Backend",
            "Location",
            "Role",
            "Encryption",
            "Immutability",
            "Stored",
            "Last check",
            "Health",
        ];
        let current = self.current(cx).map(|it| it.name);
        let head = table_head(&titles, p).try_into().ok().map(columns);
        let rows = model.repositories.iter().enumerate().map(|(index, it)| {
            let name = it.name.clone();
            let size = model.sizes.get(&name);
            let about = self.about.get(&name).and_then(|about| about.as_ref().ok());
            let text = |text: String| div().truncate().child(text).into_any_element();
            let encryption = match about {
                Some(about) if about.encrypted => {
                    let ways = about.keys.iter().filter(|key| !key.internal).count();
                    format!("age · {}", say::things(ways, "key", "keys"))
                }
                Some(_) => "Off".into(),
                None => match size.and_then(|size| size.encrypted) {
                    Some(true) => "age".into(),
                    Some(false) => "Off".into(),
                    None => "—".into(),
                },
            };
            let immutable = match about {
                Some(about) => about.immutable.as_ref(),
                None => size.and_then(|size| size.immutable.as_ref()),
            };
            let (tone, role) = role(model, &name);
            let (dot, health) = health(model, &name);
            let chosen = current.as_ref() == Some(&name);
            let line = columns([
                div()
                    .truncate()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(p.text_primary)
                    .child(name.clone())
                    .into_any_element(),
                text(backend(&it.url).into()),
                div()
                    .truncate()
                    .font_family(p.mono)
                    .text_size(px(11.5))
                    .text_color(p.text_secondary)
                    .child(it.url.clone())
                    .into_any_element(),
                row()
                    .child(bb::chip(format!("role-{name}"), role, tone, false, p))
                    .into_any_element(),
                text(encryption),
                text(immutable.map_or_else(
                    || "—".into(),
                    |lock| format!("{} · {} d", say::capital(&lock.mode), lock.days),
                )),
                text(size.map_or_else(|| "—".into(), |size| say::size(size.stored_bytes))),
                text(when(last(&model.history, &name, "check"), now)),
                row()
                    .gap(px(6.))
                    .text_color(p.text_secondary)
                    .child(bb::status_dot(format!("health-{name}"), health, dot, p))
                    .child(div().truncate().child(health))
                    .into_any_element(),
            ])
            .id(("repository", index))
            .debug_selector({
                let name = name.clone();
                move || format!("repository-{name}")
            })
            .role(Role::Button)
            .aria_label(format!("Repository {name}: {health}"))
            .aria_selected(chosen)
            .h(px(30.))
            .border_t_1()
            .border_color(p.border_row)
            .text_color(p.text_muted)
            .when(index % 2 == 1, |d| d.bg(p.bg_row_alt))
            .when(chosen, |d| d.bg(theme::selected()))
            .when(!chosen, |d| d.hover(|d| d.bg(theme::hover())));
            let act = Self::act(cx, move |this, cx| this.choose(name.clone(), cx));
            bb::activate(line, p, act)
        });
        card(p)
            .flex_none()
            .id("repositories-table")
            .overflow_x_scroll()
            .child(
                div()
                    .min_w(px(1118.))
                    .children(head.map(|head| head.h(px(28.)).bg(p.bg_chrome)))
                    .children(rows),
            )
    }

    fn integrity(&self, it: &Repository, now: Timestamp, p: Palette, cx: &App) -> Div {
        let model = self.model.read(cx);
        let size = model.sizes.get(&it.name);
        let about = self.about.get(&it.name).and_then(|it| it.as_ref().ok());
        let say = |text: fn(&xb_proto::Size) -> String| size.map_or_else(|| "—".into(), text);
        let plans = model.plans.plans.iter().filter(|status| {
            let mut to = status.plan.destinations.iter();
            to.any(|to| to.repository == it.name)
        });
        let drill = last(&model.history, &it.name, "drill");
        let cards = [
            (
                "parts",
                "Parts",
                say(|size| match size.parts {
                    // Measured by a version that did not count them.
                    0 if size.snapshots > 0 => "—".into(),
                    parts => say::count(parts),
                }),
                about.map_or_else(String::new, |about| {
                    format!("about {} MiB each", about.part_size >> 20)
                }),
            ),
            (
                "count",
                "Snapshots",
                say(|size| say::count(size.snapshots)),
                format!("from {}", say::things(plans.count(), "plan", "plans")),
            ),
            (
                "checked",
                "Last check",
                when(last(&model.history, &it.name, "check"), now),
                "reads structure, not all data".into(),
            ),
            (
                "drilled",
                "Last restore drill",
                when(drill, now),
                match drill.map(|job| job.state) {
                    Some(State::Succeeded) => "files came back".into(),
                    Some(_) => "it failed".into(),
                    None => "plans can do this on their own".into(),
                },
            ),
        ];
        let mut cards = cards.into_iter().map(|(id, label, value, text)| {
            let card = bb::stat_card(id, label, value, text, Rate::Neutral, p);
            div().flex_1().min_w_0().overflow_hidden().child(card)
        });
        let mut pair = || div().flex().gap(px(10.)).children(cards.by_ref().take(2));
        let (first, second) = (pair(), pair());
        let meter = size.map(|size| {
            let part = size.stored_bytes as f32 / size.restore_bytes.max(1) as f32;
            let times = size.restore_bytes as f64 / size.stored_bytes.max(1) as f64;
            let detail = format!(
                "{} stored · {} in all snapshots · {times:.1}×",
                say::size(size.stored_bytes),
                say::size(size.restore_bytes),
            );
            let style = ProgressStyle {
                thin: true,
                show_text: false,
            };
            card(p)
                .p(px(12.))
                .gap(px(8.))
                .bg(p.bg_panel)
                .child(
                    div()
                        .truncate()
                        .font_family(p.mono)
                        .text_size(px(11.5))
                        .text_color(p.text_secondary)
                        .child(it.url.clone()),
                )
                .child(bb::progress(
                    "stored",
                    "Stored, of what all snapshots hold",
                    part,
                    Progress::Active,
                    style,
                    p,
                ))
                .child(div().text_color(p.text_dim).child(detail))
        });
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w(px(280.))
            .gap(px(10.))
            .child(first)
            .child(second)
            .children(meter)
    }

    fn keys(&self, name: &str, p: Palette, cx: &Context<Self>) -> Div {
        let note = |text: String, color| div().p(px(12.)).text_color(color).child(text);
        let title = "Keys that open the repository";
        let part = card(p)
            .flex_1()
            .min_w(px(300.))
            .bg(p.bg_panel)
            .child(card_title(title, "", p));
        let about = match self.about.get(name) {
            Some(Ok(about)) => about,
            Some(Err(error)) => {
                return part.child(
                    note(say::capital(error), p.error_text)
                        .id("about-problem")
                        .debug_selector(|| "about-problem".into())
                        .role(Role::Alert),
                );
            }
            None => return part.child(note("Opening the repository…".into(), p.text_dim)),
        };
        if !about.encrypted {
            let text = "It is not encrypted. Anyone who can read the storage can read the \
                        backups. Only a new repository can be encrypted.";
            return part.child(note(text.into(), p.status_warn));
        }
        let ways = about.keys.iter().filter(|key| !key.internal).count();
        let keys = about.keys.iter().enumerate().map(|(index, key)| {
            let (tone, tag) = match key.kind.as_str() {
                _ if key.internal => (Tone::Skip, "Earlier"),
                "a passphrase" => (Tone::Default, "Password"),
                "damaged" => (Tone::Error, "Damaged"),
                _ => (Tone::Accent, "age"),
            };
            let short: String = key.id.chars().take(8).collect();
            let remove = (!key.internal && ways > 1).then(|| {
                let task = Task::RemoveKey {
                    repository: name.to_owned(),
                    key: key.id.clone(),
                };
                let button = bb::button(
                    format!("remove-key-{index}"),
                    "Remove…",
                    Button::Ghost,
                    false,
                    p,
                )
                .debug_selector(move || format!("remove-key-{index}"))
                .aria_label(format!("Remove the key {short}"));
                bb::activate(button, p, Self::act(cx, move |_, cx| cx.emit(task.clone())))
            });
            let short: String = key.id.chars().take(8).collect();
            row()
                .min_h(px(40.))
                .gap(px(8.))
                .px(px(12.))
                .py(px(4.))
                .border_b_1()
                .border_color(p.border_row)
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(
                            div()
                                .font_family(p.mono)
                                .text_color(p.text_primary)
                                .child(short),
                        )
                        .child(
                            div()
                                .truncate()
                                .text_size(px(11.))
                                .text_color(p.text_dim)
                                .child(say::capital(&key.kind)),
                        ),
                )
                .children(remove)
                .child(bb::chip(format!("key-{index}"), tag, tone, false, p))
        });
        let buttons = row()
            .flex_wrap()
            .gap(px(8.))
            .px(px(12.))
            .py(px(10.))
            .child(Self::opens(
                "add-key",
                "Add key…",
                Button::Default,
                Task::AddKey(name.into()),
                p,
                cx,
            ))
            .child(Self::opens(
                "recovery-kit",
                "Recovery kit…",
                Button::Default,
                Task::Kit(name.into()),
                p,
                cx,
            ));
        part.children(keys).child(buttons)
    }

    fn stock(&self, name: &str, p: Palette) -> Div {
        let about = self.about.get(name).and_then(|about| about.as_ref().ok());
        let encrypted = about.is_none_or(|about| about.encrypted);
        let lines = commands(encrypted).into_iter().map(|(note, command)| {
            div()
                .child(div().text_color(p.text_dim).child(note))
                .children(command.lines().map(|line| div().child(line.to_owned())))
        });
        card(p)
            .flex_1()
            .min_w(px(340.))
            .bg(p.bg_panel)
            .child(card_title("Restore without xxbackup", "see RECOVERY.md", p))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .p(px(12.))
                    .font_family(p.mono)
                    .text_size(px(11.5))
                    .text_color(p.text_secondary)
                    .children(lines),
            )
    }

    fn detail(&self, it: &Repository, now: Timestamp, p: Palette, cx: &Context<Self>) -> Div {
        let name = it.name.clone();
        let about = self.about.get(&name).and_then(|about| about.as_ref().ok());
        let lock = about.and_then(|about| about.immutable.as_ref());
        let head = row()
            .flex_none()
            .flex_wrap()
            .gap(px(10.))
            .child(
                div()
                    .text_size(px(14.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(p.text_primary)
                    .child(name.clone()),
            )
            .children(lock.map(|lock| bb::chip("lock", locked(lock), Tone::Apps, false, p)))
            .child(bb::chip(
                "stock",
                "Restorable with stock tools",
                Tone::Cyan,
                false,
                p,
            ))
            .child(div().flex_1())
            .child({
                let name = name.clone();
                Self::button(
                    "check-now",
                    "Check now",
                    Button::Default,
                    p,
                    cx,
                    move |this, cx| this.check(vec![name.clone()], cx),
                )
            })
            .child(Self::opens(
                "prune",
                "Prune…",
                Button::Default,
                Task::Prune(name.clone()),
                p,
                cx,
            ))
            .child({
                let name = name.clone();
                Self::button("unlock", "Unlock", Button::Ghost, p, cx, move |this, cx| {
                    this.unlock(name.clone(), cx)
                })
            })
            .child(Self::opens(
                "remove-repository",
                "Remove…",
                Button::Ghost,
                Task::Remove(name.clone()),
                p,
                cx,
            ));
        div()
            .flex()
            .flex_col()
            .flex_none()
            .gap(px(12.))
            .child(head)
            .children(self.said.clone().map(|said| {
                div()
                    .id("said")
                    .debug_selector(|| "said".into())
                    .role(Role::Status)
                    .text_color(p.text_muted)
                    .child(said)
            }))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_start()
                    .gap(px(14.))
                    .child(self.integrity(it, now, p, cx))
                    .child(self.keys(&name, p, cx))
                    .child(self.stock(&name, p)),
            )
    }
}

impl Render for Storage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = theme::palette(cx);
        let now = Timestamp::now();
        let model = self.model.read(cx);
        let add = Self::opens(
            "add-repository",
            "Add repository…",
            Button::Primary,
            Task::Add,
            p,
            cx,
        );
        let names: Vec<_> = model
            .repositories
            .iter()
            .map(|it| it.name.clone())
            .collect();
        let Some(current) = self.current(cx) else {
            let text = "A repository is a folder or a place online where backups are kept.";
            return empty(
                Icon::Repositories,
                "No repository yet",
                Some(text.into()),
                p,
            )
            .child(row().mt(px(10.)).child(add))
            .into_any_element();
        };
        let several = names.len() > 1;
        let text = "Every repository is tar parts with BLAKE3 manifests. The name of a part is \
                    its BLAKE3, so storage can be checked without keys.";
        page("repositories")
            .child(
                row()
                    .flex_none()
                    .items_end()
                    .gap(px(10.))
                    .child(heading("Repositories", text, p))
                    .when(several, |d| {
                        d.child(Self::button(
                            "check-all",
                            "Check all",
                            Button::Default,
                            p,
                            cx,
                            move |this, cx| this.check(names.clone(), cx),
                        ))
                        .child(Self::opens(
                            "replicate",
                            "Replicate…",
                            Button::Default,
                            Task::Replicate(None),
                            p,
                            cx,
                        ))
                    })
                    .child(add),
            )
            .child(self.table(now, p, cx))
            .child(self.detail(&current, now, p, cx))
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_have_names() {
        assert_eq!(backend("/srv/backup"), "Folder");
        assert_eq!(backend("s3://b/p?class=GLACIER_IR"), "S3");
        assert_eq!(
            backend("s3://b/p?class=GLACIER&region=x"),
            "S3, cold storage"
        );
    }
}
