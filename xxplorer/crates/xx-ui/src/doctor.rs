//! The permissions doctor's dialog (`docs/research.md` idea 29): what refused an access, the
//! folders on the way as the kernel checked them, and the fix when there is a safe one (a chmod
//! of something the user owns), or the command an administrator would run. The finding is
//! `xx_core::access`'s; the folder's message bar and the file-operation cards open this.

use std::path::{Path, PathBuf};
use std::rc::Rc;

use gpui::{
    App, AppContext, ClipboardItem, Entity, FontWeight, ParentElement, Styled, Subscription,
    Window, WindowId, div,
};
use mkit::button::{Button, Variant};
use mkit::dialog::{Dialog, OpenChanged};
use xx_core::access::{Diagnosis, Fix, Need};

use crate::scale::px;

/// Something to run from the dialog: a caller's button, or what follows a fix.
pub(crate) type Action = Rc<dyn Fn(&mut Window, &mut App)>;

/// What a caller adds to the dialog: a button beside Close (Go up, Retry…).
pub(crate) type Extra = (String, Action);

pub(crate) struct Doctor {
    window: WindowId,
    dialog: Entity<Dialog>,
    _closed: Subscription,
}

#[derive(Default)]
struct DoctorUi(Option<Entity<Doctor>>);

impl gpui::Global for DoctorUi {}

/// The dialog to draw over `window`, if it is open there.
pub(crate) fn dialog(window: &Window, cx: &App) -> Option<Entity<Dialog>> {
    let doctor = cx.try_global::<DoctorUi>()?.0.as_ref()?.read(cx);
    (doctor.window == window.window_handle().window_id()).then(|| doctor.dialog.clone())
}

fn close(cx: &mut App) {
    cx.set_global(DoctorUi(None));
    cx.refresh_windows();
}

/// Work out why `checks` (tried in order; the first that is refused counts) fail, off the UI
/// thread, then show the dialog. `on_fixed` runs after a chmod fix worked (reload, retry).
pub(crate) fn diagnose_and_open(
    checks: Vec<(PathBuf, Need)>,
    extras: Vec<Extra>,
    on_fixed: Action,
    window: &mut Window,
    cx: &mut App,
) {
    let task = cx.background_spawn(async move { xx_core::access::diagnose_first(&checks) });
    let handle = window.window_handle();
    cx.spawn(async move |cx| {
        let diagnosis = task.await;
        let _ = handle.update(cx, |_, window, cx| {
            open(diagnosis, extras, on_fixed, window, cx)
        });
    })
    .detach();
}

/// Show `diagnosis` in the dialog.
pub(crate) fn open(
    diagnosis: Diagnosis,
    extras: Vec<Extra>,
    on_fixed: Action,
    window: &mut Window,
    cx: &mut App,
) {
    let p = crate::theme::palette(cx);
    let window_id = window.window_handle().window_id();
    let headline = diagnosis.headline();
    let mut details = diagnosis.details();
    details.extend(refusals(&diagnosis));
    let steps: Vec<(String, String, String, bool)> = diagnosis
        .steps
        .iter()
        .map(|step| {
            let owner = xx_core::info::user_name(step.node.uid)
                .unwrap_or_else(|| step.node.uid.to_string());
            let group = xx_core::info::group_name(step.node.gid)
                .unwrap_or_else(|| step.node.gid.to_string());
            (
                step_name(&step.node.path),
                xx_core::entry::format_permissions(step.node.mode),
                format!("{owner} {group}"),
                step.ok,
            )
        })
        .collect();
    let fix = diagnosis.fix.clone();
    let (target, need) = (diagnosis.target.clone(), diagnosis.need);
    let doctor = cx.new(|cx| {
        let dialog = cx.new(|cx| {
            let mut dialog = Dialog::with_content("Why it was refused", move || {
                let mut buttons = div().flex().justify_end().gap(px(8.));
                for (i, (label, action)) in extras.iter().enumerate() {
                    let action = action.clone();
                    buttons = buttons.child(
                        Button::new(label.clone())
                            .id(10 + i)
                            .variant(Variant::Outline)
                            .on_activate(move |window, cx| {
                                close(cx);
                                action(window, cx);
                            }),
                    );
                }
                match &fix {
                    Some(Fix::Command(command)) => {
                        let command = command.clone();
                        buttons = buttons.child(
                            Button::new("Copy command")
                                .id(2)
                                .variant(Variant::Outline)
                                .on_activate(move |_, cx| {
                                    cx.write_to_clipboard(ClipboardItem::new_string(
                                        command.clone(),
                                    ));
                                }),
                        );
                    }
                    Some(Fix::Chmod { path, from, to }) => {
                        let (path, from, to) = (path.clone(), *from, *to);
                        let on_fixed = on_fixed.clone();
                        let target = target.clone();
                        buttons = buttons.child(Button::new("Fix it").id(3).on_activate(
                            move |window, cx| {
                                close(cx);
                                match xx_core::access::apply_chmod(&path, from, to) {
                                    Ok(()) => on_fixed(window, cx),
                                    // It changed meanwhile, or chmod was refused: check
                                    // again and show what is true now.
                                    Err(_) => diagnose_and_open(
                                        vec![(target.clone(), need)],
                                        Vec::new(),
                                        on_fixed.clone(),
                                        window,
                                        cx,
                                    ),
                                }
                            },
                        ));
                    }
                    None => {}
                }
                buttons = buttons.child(
                    Button::new("Close")
                        .id(1)
                        .variant(
                            if fix.as_ref().is_some_and(|f| matches!(f, Fix::Chmod { .. })) {
                                Variant::Outline
                            } else {
                                Variant::Default
                            },
                        )
                        .on_activate(|_, cx| close(cx)),
                );
                div()
                    .flex()
                    .flex_col()
                    .gap(px(12.))
                    .w(px(520.))
                    .max_w_full()
                    .child(
                        div()
                            .font_weight(FontWeight::MEDIUM)
                            .child(headline.clone()),
                    )
                    .children(
                        details
                            .iter()
                            .map(|line| div().text_color(p.text_muted).child(line.clone())),
                    )
                    .when(!steps.is_empty(), |d| {
                        d.child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(2.))
                                .p(px(8.))
                                .rounded(p.corner(6.))
                                .border_1()
                                .border_color(p.border)
                                .font_family(crate::theme::mono())
                                .text_size(px(12.))
                                .children(steps.iter().map(|(name, perms, owner, ok)| {
                                    div()
                                        .flex()
                                        .gap(px(10.))
                                        .text_color(if *ok { p.text_muted } else { p.danger })
                                        .child(div().w(px(12.)).child(if *ok {
                                            "✓"
                                        } else {
                                            "✗"
                                        }))
                                        .child(div().w(px(84.)).child(perms.clone()))
                                        .child(div().w(px(130.)).truncate().child(owner.clone()))
                                        .child(
                                            div().flex_1().min_w_0().truncate().child(name.clone()),
                                        )
                                })),
                        )
                    })
                    .child(buttons)
            });
            dialog.set_open(true, cx);
            dialog
        });
        let closed = cx.subscribe(&dialog, |_, _, ev: &OpenChanged, cx| {
            if !ev.0 {
                close(cx);
            }
        });
        Doctor {
            window: window_id,
            dialog,
            _closed: closed,
        }
    });
    cx.set_global(DoctorUi(Some(doctor)));
    cx.refresh_windows();
}

/// Rules in the access lists of the item and its folder that refuse something to somebody: on a
/// Mac they win over the permissions (MAC-S4).
#[cfg(target_os = "macos")]
fn refusals(diagnosis: &Diagnosis) -> Vec<String> {
    let item = diagnosis.target.as_path();
    let folder = item.parent().filter(|_| diagnosis.need == Need::Remove);
    let mut lines = Vec::new();
    for path in std::iter::once(item).chain(folder) {
        for rule in xx_ops::access_rules(path).unwrap_or_default() {
            if !rule.allow {
                lines.push(format!(
                    "“{}” has a rule that {} may not {}. Get Info ▸ Permissions lists it.",
                    step_name(path),
                    rule.who,
                    rule.rights()
                ));
            }
        }
    }
    lines
}

#[cfg(not(target_os = "macos"))]
fn refusals(_: &Diagnosis) -> Vec<String> {
    Vec::new()
}

/// A folder's name in the chain; `/` for the root.
fn step_name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string())
}

use gpui::prelude::FluentBuilder as _;
