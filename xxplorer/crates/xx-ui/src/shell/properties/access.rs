//! The access list under Permissions on Linux (V20): who else may use an item, and what new
//! items in a folder start with. A Mac's lists are in `get_info`.

use mkit::select::{OptionItem, Select};
use xx_ops::{AclChange, AclLevel, AclLists, AclWho};

use super::*;

pub(super) struct AccessTab {
    /// None: the disk keeps no lists. An error: they can't be read.
    lists: Result<Option<AclLists>, String>,
    who: Entity<TextField>,
    level: Entity<Select>,
    for_new_items: Entity<Checkbox>,
    _subs: Vec<Subscription>,
}

/// The user or group called `text`: "anna", "group:staff" where both have the name, or a number.
fn identify(text: &str) -> Result<AclWho, String> {
    use xx_core::info::{group_id, user_id};
    let user = |name: &str| name.parse().ok().or_else(|| user_id(name));
    let group = |name: &str| name.parse().ok().or_else(|| group_id(name));
    let found = if let Some(name) = text.strip_prefix("group:") {
        group(name).map(AclWho::Group)
    } else if let Some(name) = text.strip_prefix("user:") {
        user(name).map(AclWho::User)
    } else {
        user(text)
            .map(AclWho::User)
            .or_else(|| group_id(text).map(AclWho::Group))
    };
    // The kernel's number for nobody in particular.
    found
        .filter(|who| !matches!(who, AclWho::User(u32::MAX) | AclWho::Group(u32::MAX)))
        .ok_or_else(|| format!("There is no user or group “{text}” here"))
}

fn name(who: AclWho) -> String {
    let (id, name, kind) = match who {
        AclWho::User(id) => (id, xx_core::info::user_name(id), "user"),
        AclWho::Group(id) => (id, xx_core::info::group_name(id), "group"),
    };
    format!("{} ({kind})", name.unwrap_or_else(|| id.to_string()))
}

impl PropertiesView {
    /// Read the lists again; what is being typed stays.
    pub(super) fn load_access(&mut self, cx: &mut Context<Self>) {
        if self.paths.len() != 1 {
            return;
        }
        let path = self.path.clone();
        let task = cx.background_spawn(async move {
            if std::fs::symlink_metadata(&path).is_ok_and(|meta| meta.is_symlink()) {
                return Ok(None);
            }
            xx_ops::acl_lists(&path).map_err(|error| error.to_string())
        });
        cx.spawn(async move |this, cx| {
            let lists = task.await;
            let _ = this.update(cx, |this, cx| {
                match &mut this.access {
                    Some(access) => access.lists = lists,
                    None => this.access = Some(Self::new_access(lists, cx)),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn new_access(lists: Result<Option<AclLists>, String>, cx: &mut Context<Self>) -> AccessTab {
        let who = cx.new(|cx| TextField::new(cx).with_placeholder("User or group"));
        let level = cx.new(|_| {
            let choices = AclLevel::ALL.map(|level| OptionItem::new(level.label(), level.label()));
            let first = Some(AclLevel::ReadWrite.label().to_owned());
            Select::new("May", choices.to_vec(), first)
        });
        let for_new_items = cx.new(|_| Checkbox::new("For new items in it too", true));
        AccessTab {
            lists,
            _subs: vec![
                cx.observe(&who, |_, _, cx| cx.notify()),
                cx.observe(&for_new_items, |_, _, cx| cx.notify()),
            ],
            who,
            level,
            for_new_items,
        }
    }

    fn lists(&self) -> Option<&AclLists> {
        self.access.as_ref()?.lists.as_ref().ok()?.as_ref()
    }

    /// With an access list the mode's group bits are its mask, and the group's own permissions
    /// are in the list.
    pub(super) fn masked_group(&self, folder: bool) -> Option<String> {
        self.lists()?.access.owning_group(folder)
    }

    pub(super) fn access_list(&self, info: &Info, p: Palette, cx: &Context<Self>) -> gpui::Div {
        let body = div().flex().flex_col().gap(px(8.));
        let (Some(access), false) = (&self.access, info.entry.is_symlink) else {
            return body;
        };
        let small = |text: String| {
            div()
                .text_size(px(12.))
                .text_color(p.text_muted)
                .child(text)
        };
        let body = body.child(section("More people", p));
        let lists = match &access.lists {
            Ok(Some(lists)) => lists,
            Ok(None) => return body.child(small("This disk keeps no access lists.".into())),
            Err(error) => {
                return body.child(small(format!("Couldn't read the access list · {error}")));
            }
        };
        let own = can_edit(info);
        let folder = info.entry.is_dir;
        let new_items = (lists.default.iter()).flat_map(|acl| acl.entries());
        let entries: Vec<_> = (lists.access.entries().into_iter().map(|e| (e, false)))
            .chain(new_items.map(|e| (e, true)))
            .collect();
        let empty = entries.is_empty();
        let rows = entries.into_iter().enumerate().map(|(i, (entry, new))| {
            let view = cx.weak_entity();
            // A new file gets the list's right to go in only if it is made as a program.
            let rights = entry.rights(folder);
            let what = if new {
                format!("New items: {rights}")
            } else {
                rights
            };
            let who = entry.who;
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .text_size(px(13.))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(div().truncate().child(name(who)))
                        .child(small(what)),
                )
                .child(
                    Button::new("Remove")
                        .id(200 + i)
                        .size(Size::Small)
                        .variant(Variant::Ghost)
                        .disabled(self.saving || !own)
                        .on_activate(move |_, cx| {
                            let change = AclChange {
                                who,
                                level: None,
                                for_new_items: new,
                            };
                            let _ = view.update(cx, |this, cx| {
                                this.change_access(vec![change], cx);
                            });
                        }),
                )
        });
        let typed = !access.who.read(cx).text().trim().is_empty();
        body.when(empty, |d| {
            d.child(small("Nobody has permissions of their own.".into()))
        })
        .children(rows)
        .when(own, |d| {
            d.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(div().flex_1().min_w_0().child(access.who.clone()))
                    .child(div().w(px(170.)).child(access.level.clone()))
                    .child(
                        Self::action_button(7, "Add", Self::add_access, cx)
                            .variant(Variant::Outline)
                            .disabled(self.saving || !typed),
                    ),
            )
            .when(folder, |d| d.child(access.for_new_items.clone()))
        })
    }

    fn add_access(&mut self, cx: &mut Context<Self>) {
        let Some(access) = &self.access else {
            return;
        };
        let chosen = access.level.read(cx).value().map(str::to_owned);
        let level = (AclLevel::ALL.into_iter())
            .find(|level| chosen.as_deref() == Some(level.label()))
            .unwrap_or(AclLevel::Read);
        let who = match identify(access.who.read(cx).text().trim()) {
            Ok(who) => who,
            Err(error) => {
                self.notice = Some(error);
                return cx.notify();
            }
        };
        let folder = self.info.as_ref().is_some_and(|info| info.entry.is_dir);
        let new_items = folder && access.for_new_items.read(cx).is_checked();
        let changes = [false, true].into_iter().take(1 + usize::from(new_items));
        let changes = changes.map(|for_new_items| AclChange {
            who,
            level: Some(level),
            for_new_items,
        });
        self.change_access(changes.collect(), cx);
    }

    fn change_access(&mut self, changes: Vec<AclChange>, cx: &mut Context<Self>) {
        let Some(info) = self.info.as_ref().filter(|_| !self.saving) else {
            return;
        };
        let (path, expected) = (self.path.clone(), info.attributes);
        let inside = info.entry.is_dir && self.recursive.read(cx).is_checked();
        let added = changes.iter().any(|change| change.level.is_some());
        self.saving = true;
        self.notice = None;
        cx.notify();
        let task = cx.background_spawn(async move {
            let history = xx_ops::UndoHistory::new(crate::operations::job_directory());
            history.change_access(&path, expected, &changes, inside)
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                this.saving = false;
                let good = result.as_ref().is_ok_and(|report| report.failed == 0);
                this.notice = Some(match result {
                    Ok(report) => match (report.first_error, report.updated) {
                        (Some(error), updated) => format!(
                            "{updated} items changed · {} couldn't be: {error}",
                            report.failed
                        ),
                        (None, 0) => "Nothing needed changing".into(),
                        (None, 1) => "Permissions changed".into(),
                        (None, updated) => format!("{updated} items changed"),
                    },
                    Err(error) => format!("Couldn't change permissions · {error:#}"),
                });
                if good
                    && added
                    && let Some(access) = &this.access
                {
                    access.who.update(cx, |field, cx| field.set_value("", cx));
                }
                this.refresh_attributes(cx);
                this.load_access(cx);
            });
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn people_by_name_and_number() {
        assert_eq!(identify("root"), Ok(AclWho::User(0)));
        assert_eq!(identify("group:root"), Ok(AclWho::Group(0)));
        assert_eq!(identify("4321"), Ok(AclWho::User(4321)));
        assert_eq!(identify("group:4321"), Ok(AclWho::Group(4321)));
        assert!(
            identify("no such person")
                .unwrap_err()
                .contains("no such person")
        );
        assert!(identify("4294967295").is_err());
        assert_eq!(name(AclWho::User(0)), "root (user)");
        assert_eq!(name(AclWho::Group(4_000_000)), "4000000 (group)");
    }

    /// Runs where the disk keeps access lists.
    #[gpui::test]
    fn the_list_is_shown_and_the_group_row_is_the_mask(cx: &mut gpui::TestAppContext) {
        let temp = tempfile::tempdir().unwrap();
        let folder = temp.path().join("folder");
        std::fs::create_dir(&folder).unwrap();
        if xx_ops::acl_lists(&folder).unwrap().is_none() {
            return eprintln!("skipped: no access lists on this disk");
        }
        let changes = [false, true].map(|for_new_items| AclChange {
            who: AclWho::User(4321),
            level: Some(AclLevel::ReadWrite),
            for_new_items,
        });
        let expected = EntryAttributes::from(&std::fs::symlink_metadata(&folder).unwrap());
        xx_ops::UndoHistory::new(temp.path().join("jobs"))
            .change_access(&folder, expected, &changes, false)
            .unwrap();
        cx.executor().allow_parking();
        cx.update(|cx| {
            crate::settings::install(Default::default(), cx);
            crate::theme::apply(
                crate::theme::ThemeChoice::Dark,
                gpui::WindowAppearance::Dark,
                cx,
            );
        });
        let paths = vec![folder];
        let (view, visual) = cx.add_window_view(|_, cx| PropertiesView::new(paths, cx));
        for _ in 0..200 {
            visual.run_until_parked();
            if view.read_with(visual, |v, _| v.info.is_some() && v.access.is_some()) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        view.update(visual, |view, cx| {
            view.tab = Tab::Permissions;
            cx.notify();
        });
        visual.run_until_parked();
        view.read_with(visual, |view, _| {
            assert_eq!(view.lists().unwrap().access.entries().len(), 1);
            assert_eq!(view.masked_group(true).as_deref(), Some("Read only"));
            assert_eq!(view.mode & 0o070, 0o070, "the mask");
        });
    }
}
