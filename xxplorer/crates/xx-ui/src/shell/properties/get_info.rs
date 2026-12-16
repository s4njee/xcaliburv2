//! The parts of Get Info that only a Mac has (MAC-S3, S4): tags, the comment, Locked,
//! Stationery and Hide extension, and the access list under Permissions.

use std::path::PathBuf;

use gpui::{
    AppContext, Context, Entity, InteractiveElement, IntoElement, ParentElement,
    StatefulInteractiveElement, Styled, Subscription, div, prelude::FluentBuilder,
};
use mkit::button::{Button, Size, Variant};
use mkit::checkbox::{ChangeRequested, Checkbox};
use mkit::select::{OptionItem, Select, ValueChanged};
use mkit::text_field::TextField;
use xx_core::fs::format_modified;
use xx_ops::{AccessLevel, AccessRule, RuleChange};
use xx_sys::app_info;
use xx_sys::get_info::{self, Details, Saved};

use super::{Info, PERM_BITS, PropertiesView, can_edit, row, section};
use crate::scale::px;
use crate::theme::Palette;

/// Other programs may be slow to answer for a large selection; the first ones tell enough.
const ASKED: usize = 500;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mark {
    Locked,
    Stationery,
    HiddenExtension,
}

pub(super) struct GetInfo {
    /// Of the one item, or of the first of several.
    details: Details,
    /// What the items' tags are, and how many have each.
    tags: Vec<(xx_core::tags::Tag, usize)>,
    asked: usize,
    marks: Vec<(Mark, Entity<Checkbox>)>,
    comment: Entity<TextField>,
    rules: Vec<AccessRule>,
    app: Option<AppDetails>,
    /// Owner, group and everyone else as one choice each.
    levels: Vec<Entity<Select>>,
    /// Show the nine permissions one by one as well.
    each: Entity<Checkbox>,
    who: Entity<TextField>,
    level: Entity<Select>,
    _subs: Vec<Subscription>,
}

/// Of an app (MAC-S15).
struct AppDetails {
    app: app_info::App,
    signature: app_info::Signature,
    /// How many files and folders in the Library are its own, and their size.
    related: (usize, u64),
}

impl AppDetails {
    fn read(path: &std::path::Path) -> Option<Self> {
        let app = app_info::read(path)?;
        let related = app_info::leftovers(&app, &xx_desktop::xdg::home().join("Library"));
        Some(Self {
            signature: app_info::signature(path),
            related: (
                related.len(),
                related.iter().map(|path| app_info::size(path)).sum(),
            ),
            app,
        })
    }
}

/// What one of the three classes may do, in Finder's words.
const LEVELS: [(&str, &str, u32); 4] = [
    ("rw", "Read & Write", 0o6),
    ("r", "Read only", 0o4),
    ("w", "Write only (Drop Box)", 0o2),
    ("none", "No access", 0),
];

/// The bits of a class after choosing a level: a folder can't be used without going in, and a
/// file that could be run stays so as long as it can be read.
fn with_level(bits: u32, level: u32, folder: bool) -> u32 {
    let run = match (folder, level) {
        (_, 0) => 0,
        (true, _) => 1,
        (false, 2) => 0,
        (false, _) => bits & 1,
    };
    level | run
}

impl PropertiesView {
    pub(super) fn load_get_info(&mut self, cx: &mut Context<Self>) {
        let paths = self.paths.clone();
        let task = cx.background_spawn(async move {
            let details: Vec<Details> = paths
                .iter()
                .take(ASKED)
                .map(|path| get_info::read(path))
                .collect();
            let mut tags: Vec<(xx_core::tags::Tag, usize)> = Vec::new();
            for tag in paths
                .iter()
                .take(ASKED)
                .flat_map(|path| xx_core::tags::of(path))
            {
                match tags.iter_mut().find(|(have, _)| have.is(&tag.name)) {
                    Some((_, count)) => *count += 1,
                    None => tags.push((tag, 1)),
                }
            }
            let folders = paths.iter().any(|path| path.is_dir());
            let rules = match &paths[..] {
                [one] => xx_ops::access_rules(one).unwrap_or_default(),
                _ => Vec::new(),
            };
            let app = match &paths[..] {
                [one] => AppDetails::read(one),
                _ => None,
            };
            (details, tags, folders, rules, app)
        });
        cx.spawn(async move |this, cx| {
            let (details, tags, folders, rules, app) = task.await;
            let _ = this.update(cx, |this, cx| {
                this.show_get_info(details, tags, folders, rules, cx);
                if let Some(get_info) = &mut this.get_info {
                    get_info.app = app;
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn show_get_info(
        &mut self,
        details: Vec<Details>,
        tags: Vec<(xx_core::tags::Tag, usize)>,
        folders: bool,
        rules: Vec<AccessRule>,
        cx: &mut Context<Self>,
    ) {
        let Some(first) = details.first().cloned() else {
            return;
        };
        // What was being typed stays when the rest is read again.
        let old = self.get_info.take();
        let mut subs = Vec::new();
        let mut kinds = vec![(Mark::Locked, "Locked")];
        if !folders {
            kinds.push((Mark::Stationery, "Stationery pad"));
            kinds.push((Mark::HiddenExtension, "Hide extension"));
        }
        let marks = (kinds.into_iter())
            .map(|(mark, label)| {
                let of = |details: &Details| match mark {
                    Mark::Locked => details.locked,
                    Mark::Stationery => details.stationery,
                    Mark::HiddenExtension => details.hidden_extension,
                };
                let on = details.iter().filter(|details| of(details)).count();
                let all = on == details.len();
                let checkbox = cx.new(|_| Checkbox::new(label, all).indeterminate(on > 0 && !all));
                subs.push(
                    cx.subscribe(&checkbox, move |this, _, event: &ChangeRequested, cx| {
                        this.set_mark(mark, event.0, cx);
                    }),
                );
                (mark, checkbox)
            })
            .collect();
        let comment = match &old {
            Some(old) => old.comment.clone(),
            None => {
                let text = first.comment.clone();
                cx.new(|cx| {
                    let mut field = TextField::new(cx).with_placeholder("Add a comment");
                    field.set_value(text, cx);
                    field
                })
            }
        };
        let who = match &old {
            Some(old) => old.who.clone(),
            None => cx.new(|cx| TextField::new(cx).with_placeholder("User or group")),
        };
        for field in [&comment, &who] {
            subs.push(cx.observe(field, |_, _, cx| cx.notify()));
        }
        let choices = AccessLevel::ALL.map(|level| OptionItem::new(level.label(), level.label()));
        let level = cx.new(|_| {
            let first = Some(AccessLevel::ReadWrite.label().to_owned());
            Select::new("May", choices.to_vec(), first)
        });
        let each = match &old {
            Some(old) => old.each.clone(),
            None => cx.new(|_| Checkbox::new("Show each permission", false)),
        };
        subs.push(cx.observe(&each, |_, _, cx| cx.notify()));
        self.get_info = Some(GetInfo {
            details: first,
            tags,
            asked: details.len(),
            marks,
            comment,
            rules,
            app: None,
            levels: Vec::new(),
            each,
            who,
            level,
            _subs: subs,
        });
        self.sync_levels(cx);
    }

    /// The three choices follow the nine bits, whichever way those changed.
    pub(super) fn sync_levels(&mut self, cx: &mut Context<Self>) {
        let (mode, folder) = (
            self.mode,
            self.info.as_ref().is_some_and(|i| i.entry.is_dir),
        );
        let own = self.info.as_ref().is_some_and(can_edit);
        let Some(get_info) = &mut self.get_info else {
            return;
        };
        get_info.levels = ["Owner", "Group", "Everyone"]
            .into_iter()
            .enumerate()
            .map(|(i, label)| {
                let bits = mode >> (6 - 3 * i) & 6;
                let chosen = LEVELS.iter().find(|(_, _, level)| *level == bits);
                let options = LEVELS.map(|(id, label, _)| OptionItem::new(id, label));
                let select = cx.new(|_| {
                    let chosen = chosen.map(|(id, ..)| (*id).to_owned());
                    Select::new(label, options.to_vec(), chosen).disabled(!own)
                });
                let sub = cx.subscribe(&select, move |this, _, event: &ValueChanged, cx| {
                    let chosen = LEVELS
                        .iter()
                        .find(|(id, ..)| event.0.as_deref() == Some(*id));
                    if let Some((_, _, level)) = chosen {
                        this.choose_level(i, *level, folder, cx);
                    }
                });
                get_info._subs.push(sub);
                select
            })
            .collect();
    }

    pub(super) fn choose_level(
        &mut self,
        class: usize,
        level: u32,
        folder: bool,
        cx: &mut Context<Self>,
    ) {
        let shift = 6 - 3 * class;
        let bits = with_level(self.new_mode(cx) >> shift & 7, level, folder);
        let boxes = self.perms.iter().zip(PERM_BITS).skip(class * 3).take(3);
        for (checkbox, (_, bit)) in boxes {
            checkbox.update(cx, |checkbox, cx| {
                checkbox.set_checked(bits << shift & bit != 0, cx)
            });
        }
        cx.notify();
    }

    fn set_mark(&mut self, mark: Mark, on: bool, cx: &mut Context<Self>) {
        let word = match mark {
            Mark::Locked if on => "Locked",
            Mark::Locked => "Unlocked",
            _ => "Saved",
        };
        self.change_items(
            move |path| match mark {
                Mark::Locked => xx_ops::set_locked(path, on),
                Mark::Stationery => get_info::set_stationery(path, on),
                Mark::HiddenExtension => get_info::set_hidden_extension(path, on),
            },
            word.into(),
            cx,
        );
    }

    /// Change every item this is about, then read them again.
    fn change_items(
        &mut self,
        change: impl Fn(&std::path::Path) -> std::io::Result<()> + Send + 'static,
        done: String,
        cx: &mut Context<Self>,
    ) {
        if self.saving {
            return;
        }
        self.saving = true;
        self.notice = None;
        cx.notify();
        let paths = self.paths.clone();
        let task = cx.background_spawn(async move {
            let mut failed: Vec<(PathBuf, std::io::Error)> = Vec::new();
            for path in &paths {
                if let Err(error) = change(path) {
                    failed.push((path.clone(), error));
                }
            }
            failed
        });
        cx.spawn(async move |this, cx| {
            let failed = task.await;
            let _ = this.update(cx, |this, cx| {
                this.saving = false;
                this.notice = Some(match failed.first() {
                    None => done,
                    Some((path, error)) if this.paths.len() > 1 => format!(
                        "{} couldn't be changed: {} · {error}",
                        failed.len(),
                        path.file_name().unwrap_or_default().to_string_lossy()
                    ),
                    Some((_, error)) => format!("Couldn't change it · {error}"),
                });
                this.load_get_info(cx);
                cx.notify();
            });
        })
        .detach();
    }

    fn save_comment(&mut self, cx: &mut Context<Self>) {
        let Some(get_info) = self.get_info.as_mut().filter(|_| !self.saving) else {
            return;
        };
        let text = get_info.comment.read(cx).text().to_owned();
        get_info.details.comment = text.clone();
        let path = self.path.clone();
        self.saving = true;
        self.notice = Some("Handing the comment to Finder…".into());
        cx.notify();
        let task = cx.background_spawn(async move { get_info::set_comment(&path, &text) });
        cx.spawn(async move |this, cx| {
            let saved = task.await;
            let _ = this.update(cx, |this, cx| {
                this.saving = false;
                this.notice = Some(match saved {
                    Ok(Saved::Finder) => "Comment saved".into(),
                    Ok(Saved::FileOnly) => "The comment is on the file and Spotlight finds it, \
                         but Finder didn't take it. Allow xxplorer to control Finder under \
                         Privacy & Security ▸ Automation, then save it again."
                        .into(),
                    Err(error) => format!("Couldn't save the comment · {error}"),
                });
                cx.notify();
            });
        })
        .detach();
    }

    fn toggle_tag(&mut self, name: String, on: bool, cx: &mut Context<Self>) {
        let failed = crate::tags::apply(&self.paths, &name, on, cx);
        self.notice = failed
            .first()
            .map(|(_, why)| format!("Couldn't change the tags · {why}"));
        self.load_get_info(cx);
    }

    /// The dates Finder adds to ours.
    pub(super) fn more_dates(&self, p: Palette) -> Vec<gpui::AnyElement> {
        let Some(get_info) = &self.get_info else {
            return Vec::new();
        };
        let dates = [
            ("Added", get_info.details.added),
            ("Last opened", get_info.details.opened),
        ];
        (dates.into_iter())
            .filter(|(_, date)| date.is_some())
            .map(|(label, date)| row(label, format_modified(date), false, p).into_any_element())
            .chain(get_info.app.iter().flat_map(|details| {
                let AppDetails {
                    app,
                    signature,
                    related,
                } = details;
                let signed = match (&signature.signed_by, signature.notarised) {
                    (Some(who), true) => format!("{who} · checked by Apple"),
                    (Some(who), false) => who.clone(),
                    (None, _) => "Nobody".into(),
                };
                let size = xx_core::entry::format_size(related.1);
                let related = match related.0 {
                    0 => String::new(),
                    1 => format!("1 item in Library · {size}"),
                    count => format!("{count} items in Library · {size}"),
                };
                [
                    ("Version", app.version.clone().unwrap_or_default()),
                    ("Runs on", signature.runs_on.clone()),
                    ("Signed by", signed),
                    ("Related files", related),
                ]
                .into_iter()
                .filter(|(_, text)| !text.is_empty())
                .map(|(label, text)| row(label, text, false, p).into_any_element())
            }))
            .collect()
    }

    /// Tags, marks and the comment, for one item or a selection.
    pub(super) fn get_info_panel(&self, p: Palette, cx: &Context<Self>) -> Option<gpui::Div> {
        let get_info = self.get_info.as_ref()?;
        let mut known = crate::tags::list(cx);
        for (tag, _) in &get_info.tags {
            if !known.iter().any(|(name, _)| tag.is(name)) {
                known.push((tag.name.clone(), tag.colour.into()));
            }
        }
        let tags = known.into_iter().enumerate().map(|(i, (name, slot))| {
            let count = (get_info.tags.iter()).find(|(tag, _)| tag.is(&name));
            let all = count.is_some_and(|(_, count)| *count == get_info.asked);
            let view = cx.weak_entity();
            let label = name.clone();
            div()
                .id(("info-tag", i))
                .role(gpui::Role::CheckBox)
                .aria_label(name.clone())
                .aria_selected(all)
                .flex()
                .items_center()
                .gap(px(5.))
                .h(px(24.))
                .px(px(8.))
                .rounded(p.corner(12.))
                .border_1()
                .border_color(if all { p.text_muted } else { p.border })
                .when(all, |d| d.bg(p.muted))
                .text_color(if all { p.text } else { p.text_muted })
                .text_size(px(12.))
                .cursor_pointer()
                .hover(|d| d.bg(p.row_hover))
                .child(crate::tags::dot(slot, 9., p.text_muted))
                .child(label)
                .on_click(move |_, _, cx| {
                    let name = name.clone();
                    let _ = view.update(cx, |this, cx| this.toggle_tag(name, !all, cx));
                })
        });
        let mut body = div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(section("Tags", p))
            .child(div().flex().flex_wrap().gap(px(6.)).children(tags))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(16.))
                    .pt(px(4.))
                    .children(get_info.marks.iter().map(|(_, checkbox)| checkbox.clone())),
            );
        if self.paths.len() == 1 {
            let differs = get_info.comment.read(cx).text() != get_info.details.comment;
            body = body.child(section("Comment", p)).child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(div().flex_1().min_w_0().child(get_info.comment.clone()))
                    .child(
                        Self::action_button(6, "Save", Self::save_comment, cx)
                            .variant(Variant::Outline)
                            .disabled(self.saving || !differs),
                    ),
            );
        }
        Some(body)
    }

    /// The three choices, and whether to show the nine permissions too.
    pub(super) fn level_rows(&self, p: Palette, cx: &Context<Self>) -> Option<(gpui::Div, bool)> {
        let get_info = self.get_info.as_ref()?;
        let who = ["Owner", "Group", "Everyone"];
        let rows = get_info.levels.iter().zip(who).map(|(select, who)| {
            div()
                .flex()
                .items_center()
                .gap(px(12.))
                .text_size(px(13.))
                .child(
                    div()
                        .w(px(96.))
                        .flex_none()
                        .text_color(p.text_muted)
                        .child(who),
                )
                .child(div().flex_1().child(select.clone()))
        });
        let body = div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .children(rows)
            .child(get_info.each.clone());
        Some((body, get_info.each.read(cx).is_checked()))
    }

    /// The access list, with a way to add to it and to take from it.
    pub(super) fn access_list(&self, info: &Info, p: Palette, cx: &Context<Self>) -> gpui::Div {
        let Some(get_info) = &self.get_info else {
            return div();
        };
        let own = can_edit(info);
        let small = |text: &'static str| {
            div()
                .text_size(px(12.))
                .text_color(p.text_muted)
                .child(text)
        };
        let rules = get_info.rules.iter().enumerate().map(|(i, rule)| {
            let view = cx.weak_entity();
            let what = match (rule.allow, rule.inherited) {
                (true, false) => rule.rights(),
                (true, true) => format!("{} · from the folder above", rule.rights()),
                (false, false) => format!("May not {}", rule.rights()),
                (false, true) => format!("May not {} · from the folder above", rule.rights()),
            };
            let kind = if rule.group { "group" } else { "user" };
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .text_size(px(13.))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(div().truncate().child(format!("{} ({kind})", rule.who)))
                        .child(
                            div()
                                .text_size(px(12.))
                                .text_color(p.text_muted)
                                .child(what),
                        ),
                )
                .child(
                    Button::new("Remove")
                        .id(200 + i)
                        .size(Size::Small)
                        .variant(Variant::Ghost)
                        .disabled(self.saving || !own)
                        .on_activate(move |_, cx| {
                            let _ = view.update(cx, |this, cx| {
                                let rule = (this.get_info.as_ref()).and_then(|g| g.rules.get(i));
                                if let Some(rule) = rule.cloned() {
                                    this.change_rule(RuleChange::Remove(rule), cx);
                                }
                            });
                        }),
                )
        });
        let empty = get_info.rules.is_empty();
        let typed = !get_info.who.read(cx).text().trim().is_empty();
        div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(section("More people", p))
            .when(empty, |d| {
                d.child(small("Nobody has permissions of their own."))
            })
            .children(rules)
            .when(own, |d| {
                d.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(div().flex_1().min_w_0().child(get_info.who.clone()))
                        .child(div().w(px(170.)).child(get_info.level.clone()))
                        .child(
                            Self::action_button(7, "Add", Self::add_rule, cx)
                                .variant(Variant::Outline)
                                .disabled(self.saving || !typed),
                        ),
                )
            })
    }

    fn add_rule(&mut self, cx: &mut Context<Self>) {
        let Some(get_info) = &self.get_info else {
            return;
        };
        let chosen = get_info.level.read(cx).value().map(str::to_owned);
        let level = (AccessLevel::ALL.into_iter())
            .find(|level| chosen.as_deref() == Some(level.label()))
            .unwrap_or(AccessLevel::Read);
        let who = get_info.who.read(cx).text().trim().to_owned();
        self.change_rule(RuleChange::Add { who, level }, cx);
    }

    fn change_rule(&mut self, change: RuleChange, cx: &mut Context<Self>) {
        let Some(get_info) = self.get_info.as_ref().filter(|_| !self.saving) else {
            return;
        };
        let (path, seen) = (self.path.clone(), get_info.rules.clone());
        let inside = self.recursive.read(cx).is_checked();
        let added = matches!(change, RuleChange::Add { .. });
        self.saving = true;
        self.notice = None;
        cx.notify();
        let task =
            cx.background_spawn(async move { xx_ops::change_rules(&path, &seen, &change, inside) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                this.saving = false;
                this.notice = Some(match result {
                    Ok(report) => match report.first_error {
                        Some(error) => format!(
                            "{} items changed · {} couldn't be: {error}",
                            report.updated, report.failed
                        ),
                        None if report.updated > 1 => {
                            format!("{} items changed", report.updated)
                        }
                        None => "Permissions changed".into(),
                    },
                    Err(error) => format!("Couldn't change permissions · {error}"),
                });
                if added && let Some(get_info) = &this.get_info {
                    get_info.who.update(cx, |field, cx| field.set_value("", cx));
                }
                this.refresh_attributes(cx);
                this.load_get_info(cx);
            });
        })
        .detach();
    }

    /// An access list is part of what makes an item "changed since this was opened".
    fn refresh_attributes(&mut self, cx: &mut Context<Self>) {
        if let (Some(info), Ok(meta)) = (self.info.as_mut(), std::fs::symlink_metadata(&self.path))
        {
            info.attributes = xx_ops::EntryAttributes::from(&meta);
            info.entry.mode = info.attributes.mode;
        }
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn levels_keep_programs_runnable_and_folders_usable() {
        assert_eq!(with_level(0o7, 0o4, false), 0o5, "a program stays one");
        assert_eq!(with_level(0o6, 0o4, false), 0o4);
        assert_eq!(with_level(0o4, 0o6, true), 0o7);
        assert_eq!(with_level(0o7, 0o2, true), 0o3, "a drop box");
        assert_eq!(with_level(0o7, 0, true), 0);
    }
}
