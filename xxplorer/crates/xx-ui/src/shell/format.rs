//! Format… (research.md Part 1; plan §11 2026-12-03): the dialog over [`xx_sys::format`].
//!
//! Reached from a removable drive's menu in the sidebar (the clicked volume preselected) and
//! from My Computer's menu ("Format a Drive…", for blank sticks and ZFS sticks, which have no
//! sidebar entry). The dialog lists every drive that may be formatted, as "whole drive" and
//! as each of its volumes, then the filesystem (unavailable ones say what they need), the
//! label, quick or full, and LUKS. Format stays disabled until the device's name is typed. The
//! drive is checked again (same serial, WWN, size and volume) right before anything is
//! erased, off the UI thread; the dialog can be closed while it runs, and the result comes back
//! as a status notice.

use std::collections::HashMap;

use gpui::{
    AppContext, Context, Entity, InteractiveElement, IntoElement, ParentElement, Render, Role,
    StatefulInteractiveElement, Styled, Subscription, WeakEntity, Window, div, prelude::*,
};
use mkit::button::{Button, Variant};
use mkit::checkbox::{ChangeRequested, Checkbox};
use mkit::dialog::{Dialog, OpenChanged};
use mkit::select::{OptionItem, Select, ValueChanged};
use mkit::text_field::{InputChanged, TextField};
use xx_sys::format::{self, Filesystem, Platform, Request, Scope, Target};

use super::Shell;
use crate::scale::px;
use crate::theme::palette;

/// One entry of the "Erase" list: a whole drive or one volume on it.
#[derive(Clone)]
struct Choice {
    id: String,
    target: Target,
    scope: Scope,
}

enum State {
    Loading,
    /// Nothing can be formatted, or udisks2 couldn't be asked.
    Nothing(String),
    Ready,
    Running(String),
}

struct Form {
    choices: Vec<Choice>,
    available: HashMap<Filesystem, Result<(), String>>,
    erase: Entity<Select>,
    fs: Entity<Select>,
    label: Entity<TextField>,
    quick: Entity<Checkbox>,
    encrypt: Entity<Checkbox>,
    pass: Entity<TextField>,
    again: Entity<TextField>,
    confirm: Entity<TextField>,
    /// Imported pool names (a new ZFS pool can't take one).
    pools: Vec<String>,
}

pub(crate) struct FormatView {
    shell: WeakEntity<Shell>,
    /// The udisks2 block that was clicked, preselected.
    clicked: Option<String>,
    state: State,
    form: Option<Form>,
    error: Option<String>,
    _subs: Vec<Subscription>,
}

/// What loading found.
struct Loaded {
    choices: Vec<Choice>,
    available: HashMap<Filesystem, Result<(), String>>,
    pools: Vec<String>,
}

/// The drives as they are now.
fn snapshot() -> Result<format::Snapshot, String> {
    #[cfg(target_os = "linux")]
    return xx_sys::udisks::UDisks::system()
        .map_err(|e| e.to_string())
        .and_then(|udisks| udisks.format_snapshot().map_err(|e| e.to_string()));
    // MAC-D5: what diskutil says, judged by the same rules.
    #[cfg(target_os = "macos")]
    return xx_sys::diskutil::read_snapshot();
    #[cfg(windows)]
    Err("Formatting a drive isn't on Windows yet".into())
}

fn load() -> Result<Loaded, String> {
    #[cfg(target_os = "linux")]
    let udisks = xx_sys::udisks::UDisks::system().map_err(|e| e.to_string())?;
    let snapshot = snapshot()?;
    let allow = format::allowed_loop_folder();
    let mut choices = Vec::new();
    for whole in snapshot.blocks.iter().filter(|b| b.partition_of.is_none()) {
        let Ok(target) = format::target(&snapshot, &whole.object, allow.as_deref()) else {
            continue;
        };
        if target.whole.crypto_backing.is_some() {
            continue;
        }
        choices.push(Choice {
            id: format!("whole:{}", target.whole.object),
            target: target.clone(),
            scope: Scope::WholeDrive,
        });
        let volumes = std::iter::once(&target.whole)
            .chain(&target.parts)
            .filter(|b| b.crypto_backing.is_none())
            .map(|b| b.object.clone())
            .collect::<Vec<_>>();
        for object in volumes {
            if let Ok(t) = format::target(&snapshot, &object, allow.as_deref())
                && let Some(v) = &t.volume
                && v.object == object
            {
                choices.push(Choice {
                    id: format!("volume:{object}"),
                    target: t.clone(),
                    scope: Scope::Volume,
                });
            }
        }
    }
    #[cfg(target_os = "linux")]
    let available = Filesystem::for_platform(Platform::current())
        .iter()
        .map(|fs| (*fs, udisks.can_format(*fs)))
        .collect();
    // diskutil makes every one the Mac offers.
    #[cfg(not(target_os = "linux"))]
    let available = Filesystem::for_platform(Platform::current())
        .iter()
        .map(|fs| (*fs, Ok(())))
        .collect();
    Ok(Loaded {
        choices,
        available,
        pools: if cfg!(target_os = "linux") {
            format::zfs_pools()
        } else {
            Vec::new()
        },
    })
}

fn size(bytes: u64) -> String {
    xx_core::format_size(bytes)
}

fn choice_label(c: &Choice) -> String {
    match (c.scope, &c.target.volume) {
        (Scope::Volume, Some(v)) => {
            let name = if v.label.is_empty() {
                String::new()
            } else {
                format!(" “{}”", v.label)
            };
            let fs = if v.fs_type.is_empty() {
                "empty".to_owned()
            } else {
                v.fs_type.clone()
            };
            format!("    {}{name} · {fs} · {}", v.device.display(), size(v.size))
        }
        _ => format!(
            "{} · whole drive ({}, {})",
            c.target.name(),
            c.target.whole.device.display(),
            size(c.target.whole.size)
        ),
    }
}

impl FormatView {
    fn new(shell: WeakEntity<Shell>, clicked: Option<String>, cx: &mut Context<Self>) -> Self {
        cx.spawn(async move |this, cx| {
            let loaded = cx.background_spawn(async move { load() }).await;
            let _ = this.update(cx, |this, cx| this.loaded(loaded, cx));
        })
        .detach();
        Self {
            shell,
            clicked,
            state: State::Loading,
            form: None,
            error: None,
            _subs: Vec::new(),
        }
    }

    fn loaded(&mut self, loaded: Result<Loaded, String>, cx: &mut Context<Self>) {
        let loaded = match loaded {
            Ok(l) => l,
            Err(e) => {
                self.state = State::Nothing(format!(
                    "Couldn't ask {} about drives: {e}",
                    crate::words::pick("udisks2", "Disk Utility")
                ));
                cx.notify();
                return;
            }
        };
        if loaded.choices.is_empty() {
            self.state = State::Nothing(
                "No drive here can be formatted. Only removable drives (USB sticks, SD cards) \
                 that hold nothing the system uses are offered."
                    .into(),
            );
            cx.notify();
            return;
        }
        // The clicked volume, else the clicked drive as a whole, else the first.
        let pick = self
            .clicked
            .as_ref()
            .and_then(|b| {
                loaded
                    .choices
                    .iter()
                    .find(|c| c.id == format!("volume:{b}"))
                    // An APFS volume (MAC-D5): the partition that holds its container.
                    .or_else(|| {
                        loaded.choices.iter().find(|c| {
                            c.scope == Scope::Volume
                                && c.target.volume.as_ref().is_some_and(|v| {
                                    c.target.parts.iter().any(|p| {
                                        p.object == *b
                                            && p.crypto_backing.as_deref() == Some(&v.object)
                                    })
                                })
                        })
                    })
                    .or_else(|| {
                        loaded.choices.iter().find(|c| {
                            c.scope == Scope::WholeDrive
                                && (c.target.whole.object == *b
                                    || c.target.parts.iter().any(|p| p.object == *b))
                        })
                    })
            })
            .unwrap_or(&loaded.choices[0])
            .clone();
        let erase_options = loaded
            .choices
            .iter()
            .map(|c| OptionItem::new(c.id.clone(), choice_label(c)))
            .collect();
        let erase = cx.new(|_| Select::new("Erase", erase_options, Some(pick.id.clone())));
        let fs_options: Vec<OptionItem> = Filesystem::for_platform(Platform::current())
            .iter()
            .map(|fs| {
                let ok = loaded.available.get(fs).is_some_and(Result::is_ok);
                let label = match loaded.available.get(fs) {
                    Some(Err(why)) => format!("{} — {why}", fs.name()),
                    _ => format!("{} — {}", fs.name(), fs.blurb()),
                };
                OptionItem::new(fs.token(), label).disabled(!ok)
            })
            .collect();
        let first_fs = Filesystem::for_platform(Platform::current())
            .iter()
            .find(|fs| loaded.available.get(fs).is_some_and(Result::is_ok))
            .map(|fs| fs.token().to_owned());
        let fs = cx.new(|_| Select::new("Filesystem", fs_options, first_fs));
        let label = cx.new(|cx| TextField::new(cx).with_label("Name"));
        let quick = cx.new(|_| Checkbox::new("Quick format (don't overwrite with zeros)", true));
        let encrypt = cx.new(|_| Checkbox::new("Encrypt with a passphrase (LUKS2)", false));
        let pass = cx.new(|cx| TextField::new(cx).with_label("Passphrase").secure(true));
        let again = cx.new(|cx| {
            TextField::new(cx)
                .with_label("Passphrase again")
                .secure(true)
        });
        let confirm = cx.new(|cx| TextField::new(cx).with_label("Type the device name"));
        let notify = |cx: &mut Context<Self>| cx.notify();
        self._subs = vec![
            cx.subscribe(&erase, move |_, _, _: &ValueChanged, cx| notify(cx)),
            cx.subscribe(&fs, move |_, _, _: &ValueChanged, cx| notify(cx)),
            cx.subscribe(&quick, move |_, _, _: &ChangeRequested, cx| notify(cx)),
            cx.subscribe(&encrypt, move |_, _, _: &ChangeRequested, cx| notify(cx)),
        ];
        for field in [&label, &pass, &again, &confirm] {
            self._subs
                .push(cx.subscribe(field, |_, _, _: &InputChanged, cx| cx.notify()));
        }
        self.form = Some(Form {
            choices: loaded.choices,
            available: loaded.available,
            erase,
            fs,
            label,
            quick,
            encrypt,
            pass,
            again,
            confirm,
            pools: loaded.pools,
        });
        self.state = State::Ready;
        cx.notify();
    }

    /// The current choices, checked: the request and its target, or why Format is disabled.
    fn request(&self, cx: &gpui::App) -> Result<(Choice, Request), String> {
        let form = self.form.as_ref().ok_or("")?;
        let choice = form
            .erase
            .read(cx)
            .value()
            .and_then(|id| form.choices.iter().find(|c| c.id == id))
            .ok_or("Choose what to erase")?
            .clone();
        let fs = form
            .fs
            .read(cx)
            .value()
            .and_then(Filesystem::from_token)
            .ok_or("Choose a filesystem")?;
        if let Some(Err(why)) = form.available.get(&fs) {
            return Err(format!("{} {why}", fs.name()));
        }
        let label = form.label.read(cx).text().to_owned();
        let checked = fs.check_label(&label)?;
        if fs == Filesystem::Zfs && form.pools.contains(&checked) {
            return Err(format!("A pool named “{checked}” is already imported"));
        }
        let encrypt = fs.can_encrypt() && form.encrypt.read(cx).is_checked();
        let passphrase = if encrypt {
            let pass = form.pass.read(cx).text();
            if pass.is_empty() {
                return Err("Type a passphrase".into());
            }
            if pass != form.again.read(cx).text() {
                return Err("The passphrases don't match".into());
            }
            Some(pass.to_owned())
        } else {
            None
        };
        let request = Request {
            fs,
            label,
            scope: choice.scope,
            quick: !fs.can_zero() || form.quick.read(cx).is_checked(),
            passphrase,
        };
        // The plan's own checks (sizes, the platform).
        format::plan(
            &choice.target,
            &request,
            Platform::current(),
            &format::current_user(),
        )?;
        Ok((choice, request))
    }

    fn start(&mut self, cx: &mut Context<Self>) {
        let Ok((choice, request)) = self.request(cx) else {
            return;
        };
        let word = choice.target.confirm_word(choice.scope);
        let typed = self
            .form
            .as_ref()
            .map(|f| f.confirm.read(cx).text().trim().to_owned());
        if typed.as_deref() != Some(word.as_str()) {
            return;
        }
        // An image is being written to it (IMG-I3).
        let device = choice.target.whole.device.clone();
        if crate::operations::running_on(&[device], cx) > 0 {
            self.error = Some("Another job is writing to this drive".into());
            cx.notify();
            return;
        }
        let what = format!(
            "Formatting {} as {}…",
            choice_label(&choice).trim(),
            request.fs.name()
        );
        self.state = State::Running(what);
        self.error = None;
        cx.notify();
        let shell = self.shell.clone();
        let name = choice.target.name();
        let fs_name = request.fs.name();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move { run(&choice, &request) })
                .await;
            let _ = this.update(cx, |this, cx| match &result {
                Ok(_) => this.state = State::Ready,
                Err(e) => {
                    this.state = State::Ready;
                    this.error = Some(e.clone());
                    cx.notify();
                }
            });
            let _ = shell.update(cx, |shell, cx| match result {
                Ok(mounted) => {
                    let at = mounted
                        .map(|m| format!(", mounted at {}", m.display()))
                        .unwrap_or_default();
                    shell.status_notice(format!("Formatted {name} as {fs_name}{at}"), cx);
                    shell.format_done(cx);
                }
                Err(e) => shell.status_notice(format!("Couldn't format {name}: {e}"), cx),
            });
        })
        .detach();
    }
}

/// Off the UI thread: check the drive again, then carry out the plan.
fn run(choice: &Choice, request: &Request) -> Result<Option<std::path::PathBuf>, String> {
    let fresh = snapshot()?;
    let target = format::recheck(
        &choice.target.identity(),
        &fresh,
        format::allowed_loop_folder().as_deref(),
    )
    .map_err(|why| format!("Nothing was erased: {why}"))?;
    let steps = format::plan(
        &target,
        request,
        Platform::current(),
        &format::current_user(),
    )?;
    #[cfg(target_os = "linux")]
    let result = xx_sys::udisks::UDisks::system()
        .map_err(|e| e.to_string())
        .and_then(|udisks| udisks.run_format(&steps).map_err(|e| e.to_string()));
    #[cfg(windows)]
    let result: Result<Option<std::path::PathBuf>, String> = {
        let _ = steps;
        Err("Formatting a drive isn't on Windows yet".into())
    };
    #[cfg(target_os = "macos")]
    let result = xx_sys::diskutil::run(&steps);
    tracing::info!(ok = result.is_ok(), "format: finished");
    result
}

impl Render for FormatView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette(cx);
        let body = div()
            .id("format")
            .role(Role::Group)
            .aria_label("Format")
            .w(px(520.))
            .max_w_full()
            .flex()
            .flex_col()
            .gap(px(12.));
        let close = self.shell.clone();
        let cancel = Button::new("Cancel")
            .id(0)
            .variant(Variant::Outline)
            .on_activate(move |window, cx| {
                let _ = close.update(cx, |s, cx| s.close_format(window, cx));
            });
        match &self.state {
            State::Loading => body.child("Reading the drives…").into_any_element(),
            State::Nothing(why) => body
                .child(why.clone())
                .child(div().flex().justify_end().child(cancel))
                .into_any_element(),
            State::Running(what) => body
                .child(what.clone())
                .child(div().text_color(p.text_muted).child(
                    "This can take a while. You can close this; you'll be told when it's done.",
                ))
                .into_any_element(),
            State::Ready => {
                let Some(form) = &self.form else {
                    return body.into_any_element();
                };
                let checked = self.request(cx);
                let fs = form.fs.read(cx).value().and_then(Filesystem::from_token);
                let choice = form
                    .erase
                    .read(cx)
                    .value()
                    .and_then(|id| form.choices.iter().find(|c| c.id == id));
                let word = choice
                    .map(|c| c.target.confirm_word(c.scope))
                    .unwrap_or_default();
                let typed_ok = form.confirm.read(cx).text().trim() == word;
                let lines = checked
                    .as_ref()
                    .map(|(c, r)| format::describe(&c.target, r))
                    .unwrap_or_default();
                let encrypt =
                    fs.is_some_and(Filesystem::can_encrypt) && form.encrypt.read(cx).is_checked();
                let label_hint = match fs {
                    Some(Filesystem::Zfs) => "The pool's name (letters, digits, - _ . :)",
                    Some(Filesystem::Fat32) => "Up to 11 characters; written in capitals",
                    _ => "The drive's name (optional)",
                };
                let start = cx.entity().downgrade();
                let ready = checked.is_ok() && typed_ok;
                // mkit fields carry their label for screen readers only; show it too.
                let field = |label: &'static str, control: gpui::AnyElement| {
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(4.))
                        .child(
                            div()
                                .text_size(px(12.))
                                .text_color(p.text_muted)
                                .child(label),
                        )
                        .child(control)
                };
                body.child(field("Erase", form.erase.clone().into_any_element()))
                    .child(field("Filesystem", form.fs.clone().into_any_element()))
                    .child(field(
                        if fs == Some(Filesystem::Zfs) {
                            "Pool name"
                        } else {
                            "Name"
                        },
                        form.label.clone().into_any_element(),
                    ))
                    .child(
                        div()
                            .text_color(p.text_muted)
                            .text_size(px(12.))
                            .child(label_hint),
                    )
                    .when(fs.is_some_and(Filesystem::can_zero), |d| {
                        d.child(form.quick.clone())
                    })
                    .when(fs.is_some_and(Filesystem::can_encrypt), |d| {
                        d.child(form.encrypt.clone())
                    })
                    .when(encrypt, |d| {
                        d.child(form.pass.clone()).child(form.again.clone())
                    })
                    .when_some(checked.as_ref().err(), |d, why| {
                        d.when(!why.is_empty(), |d| {
                            d.child(div().text_color(p.text_muted).child(why.clone()))
                        })
                    })
                    .children(
                        lines
                            .into_iter()
                            .map(|l| div().text_color(p.danger).child(l)),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(4.))
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(p.text_muted)
                                    .child(format!("Type {word} to confirm")),
                            )
                            .child(form.confirm.clone()),
                    )
                    .when_some(self.error.clone(), |d, e| {
                        d.child(div().text_color(p.danger).child(e))
                    })
                    .child(
                        div().flex().justify_end().gap(px(8.)).child(cancel).child(
                            Button::new("Format")
                                .id(1)
                                .variant(Variant::Destructive)
                                .disabled(!ready)
                                .on_activate(move |_, cx| {
                                    let _ = start.update(cx, |v, cx| v.start(cx));
                                }),
                        ),
                    )
                    .into_any_element()
            }
        }
    }
}

pub(super) struct FormatPrompt {
    pub dialog: Entity<Dialog>,
    _view: Entity<FormatView>,
    _dismissed: Subscription,
}

impl Shell {
    pub(crate) fn format_dialog(&self) -> Option<Entity<Dialog>> {
        self.format.as_ref().map(|p| p.dialog.clone())
    }

    /// Format…: `block` is the udisks2 block that was clicked, preselected; `None` from My
    /// Computer.
    pub(super) fn prompt_format(
        &mut self,
        block: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_format(window, cx);
        let shell = cx.weak_entity();
        let view = cx.new(|cx| FormatView::new(shell, block, cx));
        let content = view.clone();
        let dialog = cx.new(move |cx| {
            let mut d = Dialog::with_content("Format", move || div().child(content.clone()));
            d.set_open(true, cx);
            d
        });
        let dismissed =
            cx.subscribe_in(&dialog, window, |shell, _, ev: &OpenChanged, window, cx| {
                if !ev.0 {
                    shell.close_format(window, cx);
                }
            });
        self.format = Some(FormatPrompt {
            dialog,
            _view: view,
            _dismissed: dismissed,
        });
        cx.notify();
    }

    pub(crate) fn close_format(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.format.take().is_some() {
            window.focus(&self.list_focus, cx);
            cx.notify();
        }
    }

    /// A format finished: the dialog (if still open) goes.
    fn format_done(&mut self, cx: &mut Context<Self>) {
        self.format = None;
        cx.notify();
    }
}
