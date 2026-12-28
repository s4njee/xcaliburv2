//! The questions before something happens to a repository (GUI-7).

use crate::bb::{self, Button, Tone};
use crate::keys;
use crate::link::Model;
use crate::restore::{Act, section, segments};
use crate::say;
use crate::storage::Task;
use crate::theme::{self, Palette};
use crate::window::row;
use blackbird::{scale::px, widgets};
use gpui::{
    AnyElement, App, Context, Div, Entity, EventEmitter, FontWeight, Render, Role, SharedString,
    Subscription, Window, div, prelude::*,
};
use mkit::text_field::{InputChanged, TextField};
use serde_json::Value;
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use xb_proto::{Call, Hidden, Immutable, Repository, valid_name};

/// It is over. The name is of a repository that is new or was changed.
pub(crate) struct Closed(pub(crate) Option<String>);

impl EventEmitter<Closed> for StorageDialog {}

/// The dialog shows something else, so what had the keyboard can be gone.
pub(crate) struct Moved;

impl EventEmitter<Moved> for StorageDialog {}

/// A place for repositories: its name, how an address starts, an example, and
/// where the service finds the credentials.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Kind {
    name: &'static str,
    start: &'static str,
    example: &'static str,
    credentials: &'static str,
}

const KINDS: [Kind; 9] = [
    Kind {
        name: "Folder",
        start: "/",
        example: "/mnt/disk/backups",
        credentials: "A folder on another disk, or on a server that is mounted. The backup \
                      service has to be able to write there.",
    },
    Kind {
        name: "S3",
        start: "s3://",
        example: "s3://BUCKET/PREFIX",
        credentials: "The service looks for credentials as the AWS tools do: \
                      AWS_ACCESS_KEY_ID and AWS_SECRET_ACCESS_KEY in its environment, a profile, \
                      or the role of the machine.",
    },
    Kind {
        name: "SFTP",
        start: "sftp://",
        example: "sftp://USER@HOST/PATH",
        credentials: "The user of the service needs an SSH key for this server that works \
                      without a question.",
    },
    Kind {
        name: "xxbackup",
        start: "ssh://",
        example: "ssh://USER@HOST/PATH",
        credentials: "The server needs xxbackup too, and the user of the service an SSH key \
                      that works without a question.",
    },
    Kind {
        name: "Azure",
        start: "azure://",
        example: "azure://ACCOUNT/CONTAINER/PREFIX",
        credentials: "The service needs AZURE_STORAGE_ACCOUNT_KEY or AZURE_STORAGE_SAS_TOKEN in \
                      its environment, or the identity of the machine.",
    },
    Kind {
        name: "Google",
        start: "gs://",
        example: "gs://BUCKET/PREFIX",
        credentials: "The service needs GOOGLE_APPLICATION_CREDENTIALS in its environment, or \
                      the login of gcloud.",
    },
    Kind {
        name: "B2",
        start: "b2://",
        example: "b2://BUCKET/PREFIX?id=BUCKET-ID",
        credentials: "The service needs B2_APPLICATION_KEY_ID and B2_APPLICATION_KEY in its \
                      environment.",
    },
    Kind {
        name: "WebDAV",
        start: "webdav+https://",
        example: "webdav+https://HOST/PATH",
        credentials: "The service needs XXB_WEBDAV_USER and XXB_WEBDAV_PASSWORD in its \
                      environment.",
    },
    Kind {
        name: "rclone",
        start: "rclone://",
        example: "rclone://REMOTE/PATH",
        credentials: "The user of the service needs rclone and its configuration.",
    },
];

/// How a new repository is protected.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Secrecy {
    Password,
    File,
    Off,
}

/// What can be typed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Entry {
    Name,
    Url,
    Endpoint,
    Password,
    Again,
    File,
    Days,
}

struct Typed {
    entry: Entry,
    label: &'static str,
    field: Entity<TextField>,
    text: Hidden,
    _changed: Subscription,
}

pub(crate) struct StorageDialog {
    model: Entity<Model>,
    task: Task,
    kind: Kind,
    secrecy: Secrecy,
    /// The mode of the lock, or empty.
    lock: &'static str,
    /// For a key: an age recipient instead of a password.
    recipient: bool,
    /// The other end of a copy.
    to: Option<String>,
    fields: Vec<Typed>,
    /// Whether there is a repository at the address, or why nobody knows.
    probe: Option<Result<bool, String>>,
    /// Somebody read what cannot be undone.
    sure: bool,
    /// The service is at work.
    busy: Option<gpui::Task<()>>,
    problem: Option<String>,
    /// What was saved, and where.
    done: Option<String>,
    /// A repository that this dialog made, or changed.
    changed: Option<String>,
}

fn home() -> String {
    std::env::var("HOME").unwrap_or_else(|_| "/tmp".into())
}

/// To a new file that nobody else can read.
fn save(path: &str, kit: &Hidden) -> std::io::Result<()> {
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)?;
    file.write_all(kit.expose().as_bytes())?;
    file.sync_all()
}

/// The address with the server that is not the usual one.
fn address(url: &str, endpoint: &str) -> String {
    if endpoint.is_empty() {
        return url.into();
    }
    let joint = if url.contains('?') { '&' } else { '?' };
    format!("{url}{joint}endpoint={endpoint}")
}

impl StorageDialog {
    pub(crate) fn new(model: Entity<Model>, task: Task, cx: &mut Context<Self>) -> Self {
        let mut dialog = Self {
            model,
            task: task.clone(),
            kind: KINDS[0],
            secrecy: Secrecy::Password,
            lock: "",
            recipient: false,
            to: None,
            fields: Vec::new(),
            probe: None,
            sure: false,
            busy: None,
            problem: None,
            done: None,
            changed: None,
        };
        match task {
            Task::Add => {
                dialog.field(Entry::Name, "Name", "", cx);
                dialog.field(Entry::Url, "Address", "", cx);
                dialog.field(
                    Entry::Endpoint,
                    "Server, if it is not AWS: https://HOST:PORT",
                    "",
                    cx,
                );
                dialog.field(Entry::Password, "Password", "", cx);
                dialog.field(Entry::Again, "The same again", "", cx);
                dialog.field(
                    Entry::File,
                    "File with the password, on the computer of the service",
                    "",
                    cx,
                );
                dialog.field(Entry::Days, "Days", "30", cx);
            }
            Task::AddKey(_) => {
                dialog.field(Entry::Password, "New password", "", cx);
                dialog.field(Entry::Again, "The same again", "", cx);
                dialog.field(Entry::File, "age recipient, which starts with age1", "", cx);
            }
            Task::Kit(name) => dialog.kit_field(&name, cx),
            Task::Replicate(_) | Task::RemoveKey { .. } | Task::Prune(_) | Task::Remove(_) => {}
        }
        dialog
    }

    /// Begin with this name and this address of a folder.
    pub(crate) fn begin(&mut self, name: &str, url: &str, cx: &mut Context<Self>) {
        for (entry, text) in [(Entry::Name, name), (Entry::Url, url)] {
            if let Some(typed) = self.fields.iter_mut().find(|it| it.entry == entry) {
                typed.text = Hidden::new(text.into());
                typed.field.update(cx, |it, cx| it.set_value(text, cx));
            }
        }
    }

    fn kit_field(&mut self, name: &str, cx: &mut Context<Self>) {
        let path = format!("{}/xxbackup-recovery-{name}.html", home());
        self.field(Entry::File, "New file, on this computer", &path, cx);
    }

    fn field(&mut self, entry: Entry, label: &'static str, text: &str, cx: &mut Context<Self>) {
        let secret = matches!(entry, Entry::Password | Entry::Again);
        let field = cx.new(|cx| {
            let mut field = TextField::new(cx).with_label(label).secure(secret);
            field.set_value(text, cx);
            field
        });
        let changed = cx.subscribe(&field, move |this, _, InputChanged(text), cx| {
            let typed = this.fields.iter_mut().find(|it| it.entry == entry);
            if let Some(typed) = typed {
                typed.text = Hidden::new(text.clone());
            }
            if matches!(entry, Entry::Name | Entry::Url | Entry::Endpoint) {
                this.probe = None;
            }
            this.problem = None;
            this.sure = false;
            cx.notify();
        });
        self.fields.push(Typed {
            entry,
            label,
            field,
            text: Hidden::new(text.into()),
            _changed: changed,
        });
    }

    fn typed(&self, entry: Entry) -> Option<&Typed> {
        self.fields.iter().find(|it| it.entry == entry)
    }

    fn text(&self, entry: Entry) -> &str {
        self.typed(entry).map_or("", |it| it.text.expose().trim())
    }

    /// As it was typed, with blanks at its ends.
    fn secret(&self) -> Hidden {
        let typed = self.typed(Entry::Password);
        typed.map_or_else(Hidden::default, |it| it.text.clone())
    }

    fn show(&self, entry: Entry, p: Palette, cx: &App) -> Option<impl IntoElement + use<>> {
        let typed = self.typed(entry)?;
        let label = div()
            .text_size(px(11.))
            .text_color(p.text_dim)
            .child(typed.label);
        Some(
            div()
                .debug_selector(move || format!("field-{entry:?}"))
                .flex_1()
                .min_w(px(160.))
                .flex()
                .flex_col()
                .gap(px(3.))
                .child(label)
                .child(keys::field(&typed.field, cx)),
        )
    }

    #[cfg(all(test, debug_assertions))]
    pub(crate) fn is_tested(&self) -> bool {
        self.probe.is_some()
    }

    #[cfg(all(test, debug_assertions))]
    pub(crate) fn fill(&self, index: usize, text: &str, cx: &mut App) {
        let field = self.fields[index].field.clone();
        let text = text.to_owned();
        field.update(cx, |field, cx| {
            field.set_value(text.clone(), cx);
            cx.emit(InputChanged(text));
        });
    }

    pub(crate) fn leave(&mut self, cx: &mut Context<Self>) {
        // While the service works, its answer has to be seen.
        if self.busy.is_none() {
            cx.emit(Closed(self.changed.clone()));
        }
    }

    /// What is wrong with what was typed, if a click could go on otherwise.
    fn missing(&self) -> Option<&'static str> {
        let new = self.probe != Some(Ok(true));
        let passwords = |confirm: bool| {
            let again = self.typed(Entry::Again).map(|it| it.text.clone());
            match self.secret().expose() {
                "" => Some("Type a password."),
                password if confirm && again.is_some_and(|it| it.expose() != password) => {
                    Some("The passwords are not the same.")
                }
                _ => None,
            }
        };
        match &self.task {
            Task::Add => {
                let url = self.text(Entry::Url);
                let name = self.text(Entry::Name);
                match () {
                    () if !valid_name(name) => {
                        Some("Choose a name of letters, digits, dots and dashes.")
                    }
                    () if !url.starts_with(self.kind.start) || url == self.kind.start => {
                        Some("Type the address, as in the example.")
                    }
                    () if self.probe.is_none() => Some("Test the connection first."),
                    () if self.secrecy == Secrecy::Password => passwords(new),
                    () if self.secrecy == Secrecy::File && self.text(Entry::File).is_empty() => {
                        Some("Name the file that has the password.")
                    }
                    () if new && self.has_lock() && self.days().is_none() => {
                        Some("For how many days?")
                    }
                    () => None,
                }
            }
            Task::AddKey(_) if self.recipient => self
                .text(Entry::File)
                .is_empty()
                .then_some("Paste the recipient, which starts with age1."),
            Task::AddKey(_) => passwords(true),
            Task::Kit(_) => {
                let path = self.text(Entry::File);
                (!path.starts_with('/')).then_some("Name a new file, from the root.")
            }
            Task::Replicate(from) => match (from, &self.to) {
                (Some(from), Some(to)) if from != to => None,
                _ => Some("Choose two repositories."),
            },
            Task::RemoveKey { .. } | Task::Prune(_) | Task::Remove(_) => None,
        }
    }

    fn has_lock(&self) -> bool {
        self.kind.name == "S3" && !self.lock.is_empty()
    }

    fn days(&self) -> Option<u32> {
        self.text(Entry::Days).parse().ok().filter(|days| *days > 0)
    }

    fn repository(&self) -> Repository {
        let endpoint = match self.kind.name {
            "S3" => self.text(Entry::Endpoint),
            _ => "",
        };
        let file = self.text(Entry::File);
        let file = (self.secrecy == Secrecy::File && !file.is_empty()).then(|| file.into());
        Repository {
            name: self.text(Entry::Name).into(),
            url: address(self.text(Entry::Url), endpoint),
            password_file: file,
            ..Repository::default()
        }
    }

    /// Ask the service, and go on with its answer.
    fn send<T: serde::de::DeserializeOwned + Send + 'static>(
        &mut self,
        call: Call,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, Result<T, String>, &mut Context<Self>) + 'static,
    ) {
        self.problem = None;
        let answer = self.model.read(cx).ask::<T>(call);
        self.busy = Some(cx.spawn(async move |this, cx| {
            let answer = answer.await;
            let _ = this.update(cx, |this, cx| {
                this.busy = None;
                then(this, answer, cx);
                cx.notify();
            });
        }));
        cx.notify();
    }

    /// The same, where the dialog has done its work with a good answer.
    fn finish(&mut self, call: Call, changed: String, cx: &mut Context<Self>) {
        self.send::<Value>(call, cx, move |this, answer, cx| match answer {
            Ok(_) => cx.emit(Closed(Some(changed))),
            Err(error) => this.problem = Some(error),
        });
    }

    fn start(&mut self, request: Value, cx: &mut Context<Self>) {
        // First, so that the view of the job can open.
        cx.emit(Closed(None));
        self.model.update(cx, |model, cx| model.start(request, cx));
    }

    fn test(&mut self, cx: &mut Context<Self>) {
        let call = Call::ProbeRepository(self.repository());
        self.send::<bool>(call, cx, |this, answer, _| this.probe = Some(answer));
    }

    fn go(&mut self, cx: &mut Context<Self>) {
        if self.busy.is_some() || self.missing().is_some() {
            return;
        }
        match self.task.clone() {
            Task::Add => self.add(cx),
            Task::AddKey(repository) => {
                let (password, recipient) = if self.recipient {
                    (None, Some(self.text(Entry::File).into()))
                } else {
                    (Some(self.secret()), None)
                };
                let call = Call::AddKey {
                    repository: repository.clone(),
                    password,
                    recipient,
                };
                self.finish(call, repository, cx);
            }
            Task::RemoveKey { repository, key } => {
                let name = repository.clone();
                self.finish(Call::RemoveKey { repository, key }, name, cx);
            }
            Task::Kit(repository) => {
                let path = self.text(Entry::File).to_owned();
                let call = Call::RecoveryKit { repository };
                self.send::<Hidden>(call, cx, move |this, answer, cx| {
                    let saved = answer.and_then(|kit| {
                        save(&path, &kit).map_err(|error| format!("{path}: {error}"))
                    });
                    match saved {
                        Ok(()) => {
                            cx.emit(Moved);
                            this.done = Some(path);
                        }
                        Err(error) => this.problem = Some(error),
                    }
                });
            }
            Task::Prune(repository) => {
                self.start(serde_json::json!({"op": "prune", "repo": repository}), cx);
            }
            Task::Replicate(from) => {
                let request = serde_json::json!({
                    "op": "replicate", "repo": from, "destination": self.to,
                });
                self.start(request, cx);
            }
            Task::Remove(name) => {
                let call = Call::RemoveRepository { name: name.clone() };
                self.finish(call, name, cx);
            }
        }
    }

    fn add(&mut self, cx: &mut Context<Self>) {
        let existing = self.probe == Some(Ok(true));
        let lock = (!existing && self.has_lock()).then(|| Immutable {
            mode: self.lock.into(),
            days: self.days().unwrap_or_default(),
        });
        if lock.as_ref().is_some_and(|lock| lock.mode == "compliance") && !self.sure {
            self.sure = true;
            cx.notify();
            return;
        }
        let repository = self.repository();
        let name = repository.name.clone();
        let encrypted = self.secrecy != Secrecy::Off;
        let call = Call::CreateRepository {
            password: (self.secrecy == Secrecy::Password).then(|| self.secret()),
            immutable: lock,
            repository,
            existing,
        };
        self.send::<Value>(call, cx, move |this, answer, cx| match answer {
            Ok(_) if existing || !encrypted => cx.emit(Closed(Some(name))),
            Ok(_) => {
                // The next step, because without it a lost password loses all.
                this.changed = Some(name.clone());
                this.fields.clear();
                this.kit_field(&name, cx);
                this.task = Task::Kit(name);
                cx.emit(Moved);
            }
            Err(error) => this.problem = Some(error),
        });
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

    fn choice<T: PartialEq + Copy + 'static>(
        label: &'static str,
        options: impl IntoIterator<Item = (&'static str, T)>,
        chosen: T,
        p: Palette,
        cx: &Context<Self>,
        set: fn(&mut Self, T),
    ) -> impl IntoElement {
        let options = options.into_iter().map(|(name, value)| {
            let act = Self::act(cx, move |this, cx| {
                set(this, value);
                this.problem = None;
                this.sure = false;
                cx.notify();
            });
            let act: Act = Box::new(act);
            (SharedString::from(name), value == chosen, act)
        });
        segments(label, options.collect(), p)
    }

    fn place(&self, p: Palette, cx: &Context<Self>) -> Div {
        let kinds = KINDS.map(|kind| (kind.name, kind));
        let kind = Self::choice("Kind", kinds, self.kind, p, cx, |this, kind| {
            this.kind = kind;
            this.probe = None;
        });
        let (tone, text) = match &self.probe {
            None => (p.text_dim, self.kind.credentials.into()),
            Some(Ok(true)) => (
                p.accent_text,
                "There is a repository. It will be added as it is.".into(),
            ),
            Some(Ok(false)) => (
                p.accent_text,
                "The service can reach it, and there is no repository yet.".into(),
            ),
            Some(Err(error)) => (p.error_text, say::capital(error)),
        };
        let test = bb::button("test-place", "Test connection", Button::Default, true, p)
            .debug_selector(|| "test-place".into());
        let test = bb::activate(
            test,
            p,
            Self::act(cx, |this, cx| {
                if this.busy.is_none() && !this.text(Entry::Url).is_empty() {
                    this.test(cx);
                }
            }),
        );
        section(1, "Where", p)
            .child(kind)
            .child(
                div()
                    .flex()
                    .gap(px(10.))
                    .children(
                        self.show(Entry::Name, p, cx)
                            .map(|it| div().w(px(180.)).child(it)),
                    )
                    .children(self.show(Entry::Url, p, cx)),
            )
            .child(
                div()
                    .text_color(p.text_dim)
                    .child(format!("For example {}", self.kind.example)),
            )
            .when(self.kind.name == "S3", |d| {
                d.children(self.show(Entry::Endpoint, p, cx))
            })
            .child(
                row()
                    .gap(px(12.))
                    .child(div().flex_none().child(test))
                    .child(
                        div()
                            .id("probe")
                            .debug_selector(|| "probe".into())
                            .role(Role::Status)
                            .flex_1()
                            .min_w_0()
                            .text_color(tone)
                            .child(text),
                    ),
            )
    }

    fn secrecy(&self, p: Palette, cx: &Context<Self>) -> Div {
        let existing = self.probe == Some(Ok(true));
        let options = [
            ("Password", Secrecy::Password),
            ("Password in a file", Secrecy::File),
            ("Not encrypted", Secrecy::Off),
        ];
        let set = |this: &mut Self, secrecy| this.secrecy = secrecy;
        let text = match self.secrecy {
            Secrecy::Password => {
                "The service keeps the password in a file that only its user can read, so that \
                 backups run without a question. Without the password or a recovery kit nobody \
                 can read the backups."
            }
            Secrecy::File => {
                "The service reads the file each time. It can be anywhere, but not in what you \
                 back up alone."
            }
            Secrecy::Off => "Anyone who can read the storage can read the backups.",
        };
        section(2, "Encryption", p)
            .child(Self::choice(
                "Encryption",
                options,
                self.secrecy,
                p,
                cx,
                set,
            ))
            .child(match self.secrecy {
                Secrecy::Password => div()
                    .flex()
                    .gap(px(10.))
                    .children(self.show(Entry::Password, p, cx))
                    .when(!existing, |d| d.children(self.show(Entry::Again, p, cx))),
                Secrecy::File => div().flex().children(self.show(Entry::File, p, cx)),
                Secrecy::Off => div(),
            })
            .child(
                div()
                    .text_color(if self.secrecy == Secrecy::Off {
                        p.status_warn
                    } else {
                        p.text_dim
                    })
                    .child(text),
            )
    }

    fn immutability(&self, p: Palette, cx: &Context<Self>) -> Div {
        let options = [
            ("Off", ""),
            ("Governance", "governance"),
            ("Compliance", "compliance"),
        ];
        let text = match self.lock {
            "" => "Whoever gets the credentials of this computer can delete the backups.",
            "governance" => {
                "Nothing can be deleted before its time, except by accounts with a special right. \
                 The bucket needs Object Lock."
            }
            _ => {
                "Nobody can delete anything before its time, not even the owner of the account. \
                 You pay for the storage until then. The bucket needs Object Lock."
            }
        };
        section(3, "Immutability", p)
            .child(
                row()
                    .items_end()
                    .gap(px(10.))
                    .child(Self::choice(
                        "Lock",
                        options,
                        self.lock,
                        p,
                        cx,
                        |this, lock| {
                            this.lock = lock;
                        },
                    ))
                    .when(!self.lock.is_empty(), |d| {
                        d.children(
                            self.show(Entry::Days, p, cx)
                                .map(|it| div().w(px(160.)).child(it)),
                        )
                    }),
            )
            .child(div().text_color(p.text_dim).child(text))
    }

    fn names(
        &self,
        label: &'static str,
        chosen: Option<&String>,
        set: fn(&mut Self, String),
        p: Palette,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let all = &self.model.read(cx).repositories;
        let options = all.iter().map(|it| {
            let name = it.name.clone();
            let act = Self::act(cx, move |this, cx| {
                set(this, name.clone());
                cx.notify();
            });
            let act: Act = Box::new(act);
            let on = chosen == Some(&it.name);
            (SharedString::from(it.name.clone()), on, act)
        });
        segments(label, options.collect(), p)
    }

    fn body(&self, p: Palette, cx: &Context<Self>) -> Vec<AnyElement> {
        let say = |text: String| div().text_color(p.text_secondary).child(text);
        if let Some(done) = &self.done {
            let text = format!(
                "Saved as {done}. Print it, keep the paper in a safe place and delete the file."
            );
            let open = bb::button("open-kit", "Open to print", Button::Primary, true, p);
            let path = std::path::PathBuf::from(done);
            let open = bb::activate(open, p, move |_, cx| cx.open_with_system(&path));
            return vec![
                say(text).into_any_element(),
                row().child(open).into_any_element(),
            ];
        }
        match &self.task {
            Task::Add => {
                let new = self.probe != Some(Ok(true));
                let lock = new && self.kind.name == "S3";
                [
                    Some(self.place(p, cx)),
                    Some(self.secrecy(p, cx)),
                    lock.then(|| self.immutability(p, cx)),
                ]
                .into_iter()
                .flatten()
                .map(IntoElement::into_any_element)
                .collect()
            }
            Task::AddKey(_) => {
                let options = [("Password", false), ("age recipient", true)];
                let kind = Self::choice("Key", options, self.recipient, p, cx, |this, it| {
                    this.recipient = it;
                });
                let fields = div().flex().gap(px(10.));
                let fields = if self.recipient {
                    fields.children(self.show(Entry::File, p, cx))
                } else {
                    fields
                        .children(self.show(Entry::Password, p, cx))
                        .children(self.show(Entry::Again, p, cx))
                };
                let text = "Whoever has the new key can read all backups in the repository, also \
                            after the key is removed if they kept a copy.";
                vec![
                    kind.into_any_element(),
                    fields.into_any_element(),
                    say(text.into()).into_any_element(),
                ]
            }
            Task::RemoveKey { key, .. } => vec![
                say(format!(
                    "The key {key} will not open the repository any more."
                ))
                .into_any_element(),
                say(
                    "It does not take back what somebody already has: whoever opened the \
                     repository with it can have kept the key of the repository itself. To lock \
                     them out, use xxbackup key rotate."
                        .into(),
                )
                .into_any_element(),
            ],
            Task::Kit(name) => {
                let made = self.changed.as_ref() == Some(name);
                let text = "The recovery kit is a page with the key of the repository. With it \
                            the backups can be read without a password and without this computer. \
                            Whoever finds it can read them too.";
                [
                    made.then(|| say(format!("The repository {name} is ready."))),
                    Some(say(text.into())),
                    Some(div().flex().children(self.show(Entry::File, p, cx))),
                ]
                .into_iter()
                .flatten()
                .map(IntoElement::into_any_element)
                .collect()
            }
            Task::Prune(name) => {
                let try_it = bb::button("prune-try", "Dry run", Button::Default, true, p)
                    .debug_selector(|| "prune-try".into());
                let repository = name.clone();
                let act = Self::act(cx, move |this, cx| {
                    let request = serde_json::json!({
                        "op": "prune", "repo": repository, "dry_run": true,
                    });
                    this.start(request, cx);
                });
                vec![
                    say(
                        "Prune deletes the data that no snapshot needs any more. It does not \
                         forget snapshots. The rules for that are in each plan."
                            .into(),
                    )
                    .into_any_element(),
                    say(
                        "What it finds now is marked first and deleted by a later prune, after a \
                         day. Objects under a lock stay until their time is over."
                            .into(),
                    )
                    .into_any_element(),
                    row().child(bb::activate(try_it, p, act)).into_any_element(),
                ]
            }
            Task::Replicate(from) => vec![
                section(1, "From", p)
                    .child(self.names(
                        "From",
                        from.as_ref(),
                        |this, name| this.task = Task::Replicate(Some(name)),
                        p,
                        cx,
                    ))
                    .into_any_element(),
                section(2, "To", p)
                    .child(self.names(
                        "To",
                        self.to.as_ref(),
                        |this, name| this.to = Some(name),
                        p,
                        cx,
                    ))
                    .into_any_element(),
                say(
                    "Copies what the second does not have. It has to be a copy of the first, with \
                     the same ID. The service refuses others."
                        .into(),
                )
                .into_any_element(),
            ],
            Task::Remove(name) => vec![
                say(format!(
                    "The backup service forgets the repository {name}. Nothing in the storage is \
                     deleted, and you can add it again."
                ))
                .into_any_element(),
                say(
                    "If the service keeps its password, the file stays in the folder passwords of \
                     its settings."
                        .into(),
                )
                .into_any_element(),
            ],
        }
    }

    fn title(&self) -> &'static str {
        match self.task {
            Task::Add => "Add repository",
            Task::AddKey(_) => "Add key",
            Task::RemoveKey { .. } => "Remove key",
            Task::Kit(_) => "Recovery kit",
            Task::Prune(_) => "Prune",
            Task::Replicate(_) => "Replicate",
            Task::Remove(_) => "Remove repository",
        }
    }

    fn of(&self) -> Option<&String> {
        match &self.task {
            Task::Add | Task::Replicate(_) => None,
            Task::RemoveKey { repository, .. } => Some(repository),
            Task::AddKey(name) | Task::Kit(name) | Task::Prune(name) | Task::Remove(name) => {
                Some(name)
            }
        }
    }

    fn foot(&self, p: Palette, cx: &Context<Self>) -> Div {
        let missing = self.missing();
        let (label, kind) = match &self.task {
            Task::Add if self.probe == Some(Ok(true)) => ("Add repository", Button::Primary),
            Task::Add if self.sure => ("Lock for good", Button::Danger),
            Task::Add => ("Create repository", Button::Primary),
            Task::AddKey(_) => ("Add key", Button::Primary),
            Task::RemoveKey { .. } => ("Remove key", Button::Danger),
            Task::Kit(_) => ("Save", Button::Primary),
            Task::Prune(_) => ("Prune", Button::Danger),
            Task::Replicate(_) => ("Replicate", Button::Primary),
            Task::Remove(_) => ("Remove", Button::Danger),
        };
        let ready = missing.is_none() && self.busy.is_none();
        let kind = if ready { kind } else { Button::Disabled };
        let go =
            bb::button("storage-go", label, kind, true, p).debug_selector(|| "storage-go".into());
        let go = if ready {
            bb::activate(go, p, Self::act(cx, Self::go)).into_any_element()
        } else {
            go.text_color(p.text_dim).into_any_element()
        };
        let back = match self.task {
            _ if self.done.is_some() => "Close",
            Task::Kit(_) if self.changed.is_some() => "Later",
            _ => "Cancel",
        };
        let back = bb::button("storage-back", back, Button::Default, true, p)
            .debug_selector(|| "storage-back".into());
        let (role, color, text) = match (&self.problem, missing) {
            (Some(problem), _) => (Role::Alert, p.error_text, say::capital(problem)),
            _ if self.busy.is_some() => {
                (Role::Status, p.text_dim, "The service is at work…".into())
            }
            _ if self.sure => (
                Role::Alert,
                p.status_warn,
                format!(
                    "What is written stays for {} days, and nobody can shorten that.",
                    self.text(Entry::Days)
                ),
            ),
            (None, Some(missing)) => (Role::Status, p.text_dim, missing.into()),
            (None, None) => (Role::Status, p.text_dim, String::new()),
        };
        row()
            .flex_none()
            .min_h(px(56.))
            .gap(px(8.))
            .px(px(16.))
            .py(px(8.))
            .bg(p.bg_chrome)
            .border_t_1()
            .border_color(p.border_default)
            .child(
                div()
                    .id("storage-state")
                    .debug_selector(|| "storage-state".into())
                    .role(role)
                    .aria_label(text.clone())
                    .flex_1()
                    .min_w_0()
                    .text_color(color)
                    .child(text),
            )
            .child(bb::activate(back, p, Self::act(cx, Self::leave)))
            .when(self.done.is_none(), |d| d.child(go))
    }
}

impl Render for StorageDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = theme::palette(cx);
        let title = self.title();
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
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(p.text_primary)
                    .child(title),
            )
            .child(div().flex_1())
            .children(
                self.of()
                    .map(|name| bb::chip("of", name.clone(), Tone::Default, false, p)),
            )
            .child(widgets::window_control(
                "close-storage",
                "Close",
                "close",
                p,
                Self::act(cx, Self::leave),
            ));
        let wide = matches!(self.task, Task::Add);
        div()
            .id("storage-dialog")
            .debug_selector(|| "storage-dialog".into())
            .role(Role::Dialog)
            .aria_label(title)
            .occlude()
            .flex()
            .flex_col()
            .w(px(if wide { 760. } else { 560. }))
            .max_w_full()
            .max_h_full()
            .bg(p.bg_app)
            .border_1()
            .border_color(p.border_window)
            .rounded(px(p.radius_panel))
            .overflow_hidden()
            .child(head)
            .child(
                keys::scroll(
                    div()
                        .id("storage-body")
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_h_0()
                        .px(px(20.))
                        .py(px(16.))
                        .gap(px(14.)),
                )
                .children(self.body(p, cx)),
            )
            .child(self.foot(p, cx))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn another_server_goes_into_the_address() {
        assert_eq!(address("s3://b/p", ""), "s3://b/p");
        let server = "https://here:9000";
        assert_eq!(
            address("s3://b", server),
            "s3://b?endpoint=https://here:9000"
        );
        assert_eq!(
            address("s3://b?class=STANDARD_IA", server),
            "s3://b?class=STANDARD_IA&endpoint=https://here:9000"
        );
    }

    #[test]
    fn a_recovery_kit_replaces_no_file() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("kit");
        let name = path.to_str().unwrap();
        save(name, &Hidden::new("a key".into())).unwrap();
        save(name, &Hidden::new("another".into())).unwrap_err();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "a key");
        let mode = path.metadata().unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }
}
