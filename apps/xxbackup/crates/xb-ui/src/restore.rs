//! What to restore, where, and what that would do (GUI-6), as in
//! design/Restore.dc.html.

use crate::assets::Icon;
use crate::bb::{self, Button, Rate, Tone};
use crate::keys;
use crate::link::Model;
use crate::say;
use crate::snapshots::Wanted;
use crate::theme::{self, Palette};
use crate::window::row;
use blackbird::{scale::px, widgets};
use gpui::{
    AnyElement, App, Context, Div, Entity, EventEmitter, FontWeight, Render, Role, SharedString,
    Subscription, Task, Window, div, prelude::*, svg,
};
use jiff::tz::TimeZone;
use mkit::text_field;
use std::time::Duration;
use xb_proto::{Call, Name, RestorePreview};

/// What a click does.
pub(crate) type Act = Box<dyn Fn(&mut Window, &mut App)>;

/// After the last key, before the service looks at the target.
const QUIET: Duration = Duration::from_millis(200);

/// The wizard is done, or nobody wants it any more.
pub(crate) struct Closed;

impl EventEmitter<Closed> for Restorer {}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Place {
    Original,
    Folder,
    Archive,
}

/// How the archive is made: the name that the service knows, its ending, and
/// what people see.
type Format = (Option<&'static str>, &'static str, &'static str);

const FORMATS: [Format; 4] = [
    (Some("tar_zst"), ".tar.zst", ".tar.zst"),
    (Some("tar"), ".tar", ".tar"),
    (Some("zip"), ".zip", ".zip"),
    (Some("seven_zip"), ".7z", ".7z"),
];
/// For one file.
const PLAIN: Format = (None, "", "The file itself");

const POLICIES: [(&str, &str); 4] = [
    ("if-newer", "Keep newer"),
    ("if-changed", "Replace if changed"),
    ("always", "Always replace"),
    ("never", "Never replace"),
];

pub(crate) struct Restorer {
    model: Entity<Model>,
    wanted: Wanted,
    place: Place,
    /// For `Place::Folder` and `Place::Archive`.
    folder: Entity<text_field::TextField>,
    archive: Entity<text_field::TextField>,
    /// What is typed in them.
    folder_text: String,
    archive_text: String,
    format: Format,
    policy: &'static str,
    verify: bool,
    delete: bool,
    /// What the service said about the request as it is now.
    preview: Option<Result<RestorePreview, String>>,
    /// The danger was read, and the last question is there.
    asking: bool,
    _preview: Task<()>,
    _subscriptions: [Subscription; 2],
}

/// A name for what is restored, without anything that a path cannot have.
fn title(wanted: &Wanted) -> String {
    let name = match wanted.items.as_slice() {
        [only] => only.text().into_owned(),
        _ => wanted.folder.last().text().into_owned(),
    };
    if name.is_empty() {
        "files".into()
    } else {
        name
    }
}

fn change_ending(path: &str, new: &str) -> String {
    let known = FORMATS.iter().map(|(_, ending, _)| *ending);
    // `.tar.zst` comes before `.tar`.
    let bare = known.into_iter().find_map(|it| path.strip_suffix(it));
    format!("{}{new}", bare.unwrap_or(path))
}

fn plural(count: u64, one: &str, more: &str) -> String {
    let word = if count == 1 { one } else { more };
    // The whole number, because somebody agrees to it.
    format!("{count} {word}")
}

impl Restorer {
    pub(crate) fn new(model: Entity<Model>, wanted: Wanted, cx: &mut Context<Self>) -> Self {
        let home = std::env::var("HOME").unwrap_or_else(|_| "/tmp".into());
        let day = say::parse(&wanted.snapshot.time).map_or_else(String::new, |time| {
            let time = time.to_zoned(TimeZone::system());
            time.strftime("-%Y-%m-%d").to_string()
        });
        let name = title(&wanted);
        let format = if wanted.plain { PLAIN } else { FORMATS[0] };
        let archive_text = match wanted.plain {
            true => format!("{home}/{name}"),
            false => format!("{home}/{name}{day}{}", format.1),
        };
        let mut field = |label: &'static str, value: String| {
            cx.new(|cx| {
                let mut field = text_field::TextField::new(cx).with_label(label);
                field.set_value(value, cx);
                field
            })
        };
        let folder_text = format!("{home}/restored/{name}{day}");
        let folder = field("Folder to restore to", folder_text.clone());
        let archive = field("Name of the archive", archive_text.clone());
        let subscriptions = [
            cx.subscribe(&folder, |this, _, text, cx| {
                let text_field::InputChanged(text) = text;
                this.folder_text = text.trim().into();
                this.changed(cx);
            }),
            cx.subscribe(&archive, |this, _, text, cx| {
                let text_field::InputChanged(text) = text;
                this.archive_text = text.trim().into();
                this.changed(cx);
            }),
        ];
        let place = if wanted.archive {
            Place::Archive
        } else {
            Place::Folder
        };
        let mut restorer = Self {
            model,
            wanted,
            place,
            folder,
            archive,
            folder_text,
            archive_text,
            format,
            policy: "if-changed",
            verify: true,
            delete: false,
            preview: None,
            asking: false,
            _preview: Task::ready(()),
            _subscriptions: subscriptions,
        };
        restorer.changed(cx);
        restorer
    }

    /// Whether the files came from places that this can have too.
    fn has_original(&self) -> bool {
        let paths = &self.wanted.snapshot.paths;
        !paths.is_empty() && paths.iter().all(|path| path.0.starts_with(b"/"))
    }

    fn target(&self) -> Name {
        match self.place {
            Place::Original => self.wanted.folder.clone(),
            Place::Folder => Name(self.folder_text.clone().into_bytes()),
            Place::Archive => Name(self.archive_text.clone().into_bytes()),
        }
    }

    /// A job for the service.
    fn request(&self) -> serde_json::Value {
        let wanted = &self.wanted;
        let all = wanted.items.iter().map(|name| wanted.folder.join(name));
        let all: Vec<_> = all.collect();
        let plain = self.place == Place::Archive && self.format.0.is_none();
        // One file as it is, and otherwise some of a folder.
        let mut options = match all.first() {
            Some(file) if plain => serde_json::json!({"path": file}),
            _ => serde_json::json!({"path": wanted.folder, "only": all}),
        };
        let mut request = serde_json::json!({
            "op": "restore",
            "repo": wanted.repository,
            "snapshot": wanted.snapshot.id,
            "target": self.target(),
        });
        if self.place == Place::Archive {
            request["op"] = "dump".into();
            request["archive"] = self.format.0.into();
        } else {
            options["overwrite"] = self.policy.into();
            options["delete"] = self.delete.into();
            options["verify"] = self.verify.into();
        }
        request["options"] = options;
        request
    }

    /// Ask the service again what would happen.
    fn changed(&mut self, cx: &mut Context<Self>) {
        self.preview = None;
        self.asking = false;
        cx.notify();
        // The one before ends with this, so an old answer never comes.
        self._preview = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(QUIET).await;
            let Ok(answer) = this.update(cx, |this, cx| {
                let request = this.request();
                this.model
                    .read(cx)
                    .ask::<RestorePreview>(Call::PreviewRestore { request })
            }) else {
                return;
            };
            let answer = answer.await;
            let _ = this.update(cx, |this, cx| {
                this.preview = Some(answer);
                cx.notify();
            });
        });
    }

    fn go(&mut self, cx: &mut Context<Self>) {
        let Some(Ok(preview)) = &self.preview else {
            return;
        };
        if preview.replace + preview.delete > 0 && !self.asking {
            self.asking = true;
            cx.notify();
            return;
        }
        let request = self.request();
        self.model.update(cx, |model, cx| model.start(request, cx));
        cx.emit(Closed);
    }

    #[cfg(test)]
    pub(crate) fn is_ready(&self) -> bool {
        matches!(self.preview, Some(Ok(_)))
    }

    #[cfg(test)]
    pub(crate) fn is_asking(&self) -> bool {
        self.asking
    }

    /// Escape and the button to go back.
    pub(crate) fn leave(&mut self, cx: &mut Context<Self>) {
        if self.asking {
            self.asking = false;
            cx.notify();
        } else {
            cx.emit(Closed);
        }
    }

    #[cfg(feature = "shots")]
    pub(crate) fn choose_original(&mut self, cx: &mut Context<Self>) {
        self.choose(Place::Original, cx);
    }

    fn choose(&mut self, place: Place, cx: &mut Context<Self>) {
        if self.place != place {
            self.place = place;
            self.changed(cx);
        }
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
}

pub(crate) fn section(number: u8, title: &str, p: Palette) -> Div {
    div().flex().flex_col().flex_none().gap(px(6.)).child(
        div()
            .text_size(px(10.5))
            .text_color(p.text_dim)
            .child(format!("{number} · {}", title.to_uppercase())),
    )
}

pub(crate) fn segments(
    label: &'static str,
    options: Vec<(SharedString, bool, Act)>,
    p: Palette,
) -> impl IntoElement {
    let options = options.into_iter().map(|(name, on, act)| {
        let selector = format!("{label}-{name}");
        let item = div()
            .id(SharedString::from(selector.clone()))
            .debug_selector(move || selector)
            .role(Role::RadioButton)
            .aria_label(name.clone())
            .aria_toggled(on.into())
            .flex()
            .items_center()
            .h(px(22.))
            .px(px(10.))
            .rounded(px(p.radius_control))
            .text_size(px(12.))
            .text_color(if on { p.text_primary } else { p.text_muted })
            .when(on, |d| d.bg(p.bg_control_active))
            .child(name);
        bb::activate(item, p, act)
    });
    div().flex().child(
        row()
            .id(label)
            .role(Role::RadioGroup)
            .aria_label(label)
            .p(px(2.))
            .rounded(px(p.radius_control))
            .border_1()
            .border_color(p.border_control)
            .bg(p.bg_control)
            .children(options.collect::<Vec<_>>()),
    )
}

fn check(
    id: &'static str,
    text: &'static str,
    on: bool,
    p: Palette,
    act: impl Fn(&mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let mark = div()
        .flex()
        .items_center()
        .justify_center()
        .size(px(14.))
        .rounded(px(3.))
        .border_1()
        .border_color(if on { p.accent } else { p.border_control })
        .when(on, |d| {
            let tick = svg().path(Icon::Check.path()).size(px(10.));
            d.bg(p.accent).child(tick.text_color(p.bg_app))
        });
    let item = row()
        .id(id)
        .debug_selector(move || id.into())
        .role(Role::CheckBox)
        .aria_label(text)
        .aria_toggled(on.into())
        .gap(px(8.))
        .rounded(px(p.radius_control))
        .child(mark)
        .child(text);
    bb::activate(item, p, act)
}

impl Restorer {
    fn what(&self, p: Palette) -> Div {
        let wanted = &self.wanted;
        let mut names: Vec<_> = wanted
            .items
            .iter()
            .take(6)
            .map(|name| name.text().into_owned())
            .collect();
        let more = wanted.items.len().saturating_sub(names.len());
        if names.is_empty() {
            names.push("everything".into());
        }
        if more > 0 {
            names.push(format!("and {more} more"));
        }
        let mut from = format!("from {}", wanted.folder.text());
        if let Some(Ok(it)) = &self.preview {
            let files = it.create + it.replace + it.keep;
            from += &format!(" · {}", plural(files, "file", "files"));
        }
        section(1, "What", p).child(
            row()
                .flex_wrap()
                .gap(px(10.))
                .px(px(12.))
                .py(px(10.))
                .border_1()
                .border_color(p.border_default)
                .rounded(px(p.radius_control))
                .bg(p.bg_panel)
                .child(
                    div()
                        .font_family(p.mono)
                        .text_color(p.text_primary)
                        .child(names.join("  ")),
                )
                .child(div().min_w_0().text_color(p.text_dim).child(from)),
        )
    }

    fn place(&self, place: Place, p: Palette, cx: &Context<Self>) -> AnyElement {
        let on = self.place == place;
        let host = &self.wanted.snapshot.host;
        let original = self.wanted.folder.text();
        let (id, title, detail) = match place {
            Place::Original => (
                "to-original",
                "Original location",
                format!("Backed up on {host} · {original}"),
            ),
            Place::Folder => (
                "to-folder",
                "Another folder",
                "Created if it is not there".into(),
            ),
            Place::Archive => (
                "to-archive",
                "Download as an archive",
                "One new file, which other programs can open".into(),
            ),
        };
        let dot = div()
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .size(px(14.))
            .rounded_full()
            .border_1()
            .border_color(if on { p.accent } else { p.border_control })
            .when(on, |d| {
                d.child(div().size(px(6.)).rounded_full().bg(p.accent))
            });
        let head = row()
            .id(id)
            .debug_selector(move || id.into())
            .role(Role::RadioButton)
            .aria_label(title)
            .aria_toggled(on.into())
            .gap(px(10.))
            .px(px(12.))
            .py(px(8.))
            .rounded(px(p.radius_control))
            .when(!on, |d| d.hover(|s| s.bg(theme::hover())))
            .child(dot)
            .child(
                div()
                    .flex_none()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(p.text_primary)
                    .child(title),
            )
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_color(p.text_dim)
                    .child(detail),
            );
        let head = bb::activate(
            head,
            p,
            Self::act(cx, move |this, cx| this.choose(place, cx)),
        );
        let field = match place {
            Place::Original => None,
            Place::Folder => Some(self.folder.clone()),
            Place::Archive => Some(self.archive.clone()),
        };
        let formats = (place == Place::Archive).then(|| {
            let plain = self.wanted.plain.then_some(PLAIN);
            let all = plain.into_iter().chain(FORMATS).map(|format| {
                let act = Self::act(cx, move |this, cx| this.set_format(format, cx));
                let act: Act = Box::new(act);
                (format.2.into(), self.format == format, act)
            });
            segments("Format", all.collect(), p)
        });
        div()
            .border_1()
            .border_color(if on { p.accent } else { p.border_default })
            .rounded(px(p.radius_control))
            .bg(if on { p.accent_tint } else { p.bg_panel })
            .child(head)
            .when(on, |d| {
                d.children(field.map(|field| {
                    row()
                        .pl(px(36.))
                        .pr(px(12.))
                        .pb(px(10.))
                        .gap(px(10.))
                        .child(div().flex_1().min_w_0().child(field))
                        .children(formats)
                }))
            })
            .into_any_element()
    }

    fn set_format(&mut self, format: Format, cx: &mut Context<Self>) {
        self.format = format;
        let new = change_ending(&self.archive_text, format.1);
        self.archive_text.clone_from(&new);
        self.archive
            .update(cx, |field, cx| field.set_value(new, cx));
        self.changed(cx);
    }

    fn conflicts(&self, p: Palette, cx: &Context<Self>) -> Div {
        let policies = POLICIES.map(|(policy, name)| {
            let act = Self::act(cx, move |this, cx| {
                this.policy = policy;
                this.changed(cx);
            });
            let act: Act = Box::new(act);
            (SharedString::from(name), self.policy == policy, act)
        });
        section(3, "If a file already exists", p)
            .child(segments("Policy", policies.into(), p))
            .child(
                row()
                    .flex_wrap()
                    .gap(px(16.))
                    .mt(px(2.))
                    .child(check(
                        "verify",
                        "Verify every file against BLAKE3",
                        self.verify,
                        p,
                        Self::act(cx, |this, cx| {
                            this.verify = !this.verify;
                            cx.notify();
                        }),
                    ))
                    .child(check(
                        "delete",
                        "Delete files that are not in the snapshot",
                        self.delete,
                        p,
                        Self::act(cx, |this, cx| {
                            this.delete = !this.delete;
                            this.changed(cx);
                        }),
                    )),
            )
    }

    fn effect(&self, p: Palette) -> Div {
        let archive = self.place == Place::Archive;
        let number = if archive { 3 } else { 4 };
        let part = section(number, "Dry run", p);
        let found = match &self.preview {
            Some(Ok(found)) => Some(found),
            Some(Err(error)) => {
                return part.child(
                    div()
                        .id("restore-problem")
                        .debug_selector(|| "restore-problem".into())
                        .role(Role::Alert)
                        .p(px(12.))
                        .rounded(px(p.radius_control))
                        .bg(p.error_tint)
                        .text_color(p.error_text)
                        .child(say::capital(error)),
                );
            }
            None => None,
        };
        let say = |text: fn(&RestorePreview) -> String| found.map_or_else(|| "…".into(), text);
        let few = found.is_some_and(|it| it.free.is_some_and(|free| free < it.bytes));
        let cards = [
            (
                "dry-create",
                if archive { "Files" } else { "Create" },
                say(|it| say::count(it.create)),
                "new files".to_owned(),
            ),
            (
                "dry-replace",
                "Replace",
                say(|it| say::count(it.replace)),
                say(|it| match (it.keep, it.delete) {
                    (keep, 0) => format!("{} stay as they are", say::count(keep)),
                    (_, delete) => format!("and delete {}", say::count(delete)),
                }),
            ),
            (
                "dry-fetch",
                "Fetch",
                say(|it| say::size(it.fetch)),
                say(|it| plural(it.parts, "part", "parts"))
                    + &format!(" from {}", self.wanted.repository),
            ),
            (
                "dry-space",
                "Space",
                say(|it| say::size(it.bytes)),
                say(|it| match it.free {
                    Some(free) => format!("{} free there", say::size(free)),
                    None => "free space not known".into(),
                }),
            ),
        ];
        let cards = cards
            .into_iter()
            .filter(|(id, ..)| !archive || *id != "dry-replace")
            .map(|(id, label, value, text)| {
                let card = bb::stat_card(id, label, value, text, Rate::Neutral, p);
                div().flex_1().min_w_0().overflow_hidden().child(card)
            });
        part.child(div().flex().gap(px(10.)).children(cards))
            .when(few, |d| {
                d.child(
                    div()
                        .text_color(p.status_warn)
                        .child("There may not be enough room."),
                )
            })
    }

    fn foot(&self, p: Palette, cx: &Context<Self>) -> Div {
        let found = match &self.preview {
            Some(Ok(found)) => Some(found),
            _ => None,
        };
        let archive = self.place == Place::Archive;
        let (replace, delete) = found.map_or((0, 0), |it| (it.replace, it.delete));
        let danger = replace + delete > 0;
        let nothing = found.is_some_and(|it| it.create + it.replace + it.delete == 0);
        let action = match (replace, delete) {
            (0, 0) => String::new(),
            (0, _) => format!("Delete {}", plural(delete, "file", "files")),
            _ => format!("Replace {}", plural(replace, "file", "files")),
        };
        let label = match found {
            None => "Restore".into(),
            Some(_) if archive => "Save archive".into(),
            Some(_) if self.asking => action,
            Some(_) if danger => format!("{action}…"),
            Some(it) if !nothing => {
                format!("Restore {}", plural(it.create, "file", "files"))
            }
            // Folders without files can be what somebody wants.
            Some(_) => "Restore".into(),
        };
        let kind = match found {
            None => Button::Disabled,
            Some(_) if danger => Button::Danger,
            Some(_) => Button::Primary,
        };
        let text = if self.asking {
            let mut parts = Vec::new();
            if replace > 0 {
                parts.push(format!("replaces {}", plural(replace, "file", "files")));
            }
            if delete > 0 {
                let what = plural(delete, "file or folder", "files and folders");
                parts.push(format!("deletes {what}"));
            }
            let target = self.target();
            format!(
                "This {} in {}. They cannot be brought back unless another snapshot has them.",
                parts.join(" and "),
                target.text()
            )
        } else if nothing && !archive {
            "Every file is there already.".into()
        } else {
            "Nothing is written outside the destination.".into()
        };
        let go = bb::button("restore-go", label, kind, true, p);
        let go = match kind {
            Button::Disabled => go.text_color(p.text_dim).into_any_element(),
            _ => bb::activate(go, p, Self::act(cx, Self::go)).into_any_element(),
        };
        let back = if self.asking { "Go back" } else { "Cancel" };
        let back = bb::button("restore-back", back, Button::Default, true, p);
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
                    .id("restore-state")
                    .debug_selector(|| "restore-state".into())
                    .role(if self.asking {
                        Role::Alert
                    } else {
                        Role::Status
                    })
                    .aria_label(text.clone())
                    .flex_1()
                    .min_w_0()
                    .text_color(if self.asking {
                        p.status_warn
                    } else {
                        p.text_dim
                    })
                    .child(text),
            )
            .child(bb::activate(back, p, Self::act(cx, Self::leave)))
            .child(go)
    }
}

impl Render for Restorer {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = theme::palette(cx);
        let snapshot = &self.wanted.snapshot;
        let name = snapshot.plan().unwrap_or(&snapshot.host);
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
                    .child("Restore"),
            )
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_color(p.text_dim)
                    .child(format!("{name} · {}", snapshot.id)),
            )
            .child(div().flex_1())
            .child(bb::chip(
                "from",
                self.wanted.repository.clone(),
                Tone::Default,
                false,
                p,
            ))
            .child(widgets::window_control(
                "close-restore",
                "Close",
                "close",
                p,
                Self::act(cx, |_, cx| cx.emit(Closed)),
            ));
        let places = [Place::Original, Place::Folder, Place::Archive];
        let places = places
            .into_iter()
            .filter(|place| *place != Place::Original || self.has_original())
            .map(|place| self.place(place, p, cx))
            .collect::<Vec<_>>();
        div()
            .id("restorer")
            .debug_selector(|| "restorer".into())
            .role(Role::Dialog)
            .aria_label("Restore")
            .occlude()
            .flex()
            .flex_col()
            .w(px(880.))
            .h(px(680.))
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
                        .id("restore-body")
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_h_0()
                        .px(px(20.))
                        .py(px(16.))
                        .gap(px(14.)),
                )
                .child(self.what(p))
                .child(section(2, "Where", p).children(places))
                .when(self.place != Place::Archive, |d| {
                    d.child(self.conflicts(p, cx))
                })
                .child(self.effect(p)),
            )
            .child(self.foot(p, cx))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_name_of_an_archive_follows_its_format() {
        assert_eq!(change_ending("/a/x.tar.zst", ".zip"), "/a/x.zip");
        assert_eq!(change_ending("/a/x.zip", ".tar"), "/a/x.tar");
        assert_eq!(change_ending("/a/x.tar", ""), "/a/x");
        assert_eq!(change_ending("/a/x.1", ".7z"), "/a/x.1.7z");
    }
}
