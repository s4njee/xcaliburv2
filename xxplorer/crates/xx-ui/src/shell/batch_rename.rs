//! Finder's Rename for several items (MAC-S13): replace text, add text, or a new name with a
//! number or a date. One job, so one Undo takes it back.

use std::ffi::OsString;
use std::path::PathBuf;

use gpui::{
    AppContext, Context, Entity, EventEmitter, Focusable, InteractiveElement, IntoElement,
    ParentElement, Render, Styled, Subscription, Window, div, prelude::FluentBuilder,
};
use mkit::button::{Button, Variant};
use mkit::dialog::Dialog;
use mkit::select::{OptionItem, Select, ValueChanged};
use mkit::text_field::TextField;
use xx_core::rename::batch::{Batch, Counting, Item, Place};

use super::Shell;
use super::mutations::{AcceptFileOperation, CONTEXT};
use super::typed_name::parse_name;
use crate::scale::px;
use crate::theme::palette;

pub(super) struct BatchRename {
    folder: PathBuf,
    paths: Vec<PathBuf>,
    items: Vec<Item>,
    way: Entity<Select>,
    find: Entity<TextField>,
    replace: Entity<TextField>,
    text: Entity<TextField>,
    name: Entity<TextField>,
    start: Entity<TextField>,
    place: Entity<Select>,
    counting: Entity<Select>,
    _subs: Vec<Subscription>,
}

/// What was chosen; `None`: cancelled.
pub(super) struct Done(Option<(PathBuf, Vec<(PathBuf, OsString)>)>);
impl EventEmitter<Done> for BatchRename {}

impl BatchRename {
    fn new(folder: PathBuf, paths: Vec<PathBuf>, cx: &mut Context<Self>) -> Self {
        let items = (paths.iter())
            .map(|path| {
                let meta = std::fs::symlink_metadata(path).ok();
                let made = meta
                    .as_ref()
                    .and_then(|m| m.created().or(m.modified()).ok());
                Item {
                    name: path.file_name().unwrap_or_default().to_owned(),
                    folder: meta.is_some_and(|meta| meta.is_dir()),
                    date: made.map_or_else(String::new, xx_core::dates::file_day),
                }
            })
            .collect();
        let mut subs = Vec::new();
        let mut choice = |label: &'static str, options: &[(&str, &str)], cx: &mut Context<Self>| {
            let options: Vec<OptionItem> = (options.iter())
                .map(|(id, name)| OptionItem::new(*id, *name))
                .collect();
            let first = options.first().map(|option| option.id.clone());
            let select = cx.new(|_| Select::new(label, options, first));
            subs.push(cx.subscribe(&select, |_, _, _: &ValueChanged, cx| cx.notify()));
            select
        };
        let way = choice(
            "Rename by",
            &[
                ("replace", "Replace Text"),
                ("add", "Add Text"),
                ("format", "Format"),
            ],
            cx,
        );
        let place = choice(
            "Where",
            &[("after", "After name"), ("before", "Before name")],
            cx,
        );
        let counting = choice(
            "Name format",
            &[
                ("index", "Name and Index"),
                ("counter", "Name and Counter"),
                ("date", "Name and Date"),
            ],
            cx,
        );
        let mut field = |label: &'static str, value: &str, cx: &mut Context<Self>| {
            let field = cx.new(|cx| {
                let mut field = TextField::new(cx).with_label(label);
                field.set_value(value, cx);
                field
            });
            subs.push(cx.observe(&field, |_, _, cx| cx.notify()));
            field
        };
        Self {
            find: field("Find", "", cx),
            replace: field("Replace with", "", cx),
            text: field("Text", "", cx),
            name: field("Custom format", "File", cx),
            start: field("Start numbers at", "1", cx),
            folder,
            paths,
            items,
            way,
            place,
            counting,
            _subs: subs,
        }
    }

    fn batch(&self, cx: &Context<Self>) -> Batch {
        let chosen = |select: &Entity<Select>| select.read(cx).value().unwrap_or("").to_owned();
        let typed = |field: &Entity<TextField>| parse_name(field.read(cx).text());
        let place = match chosen(&self.place).as_str() {
            "before" => Place::Before,
            _ => Place::After,
        };
        match chosen(&self.way).as_str() {
            "add" => Batch::Add {
                text: typed(&self.text),
                place,
            },
            "format" => Batch::Format {
                name: typed(&self.name),
                counting: match chosen(&self.counting).as_str() {
                    "counter" => Counting::Counter,
                    "date" => Counting::Date,
                    _ => Counting::Index,
                },
                place,
                start: self.start.read(cx).text().trim().parse().unwrap_or(1),
            },
            _ => Batch::Replace {
                from: typed(&self.find),
                to: typed(&self.replace),
            },
        }
    }

    /// The items whose name would change, and why it can't be done, if it can't.
    fn planned(&self, cx: &Context<Self>) -> (Vec<(PathBuf, OsString)>, Option<String>) {
        let names = self.batch(cx).names(&self.items);
        let changed: Vec<_> = (self.paths.iter().zip(&self.items).zip(names))
            .filter(|((_, item), name)| item.name != *name)
            .map(|((path, _), name)| (path.clone(), name))
            .collect();
        let problem = changed.iter().find_map(|(_, name)| {
            if name.is_empty() {
                return Some("A name can't be empty".to_owned());
            }
            xx_core::rename::problem(&name.to_string_lossy()).map(str::to_owned)
        });
        (changed, problem)
    }

    fn accept(&mut self, cx: &mut Context<Self>) {
        let (changed, problem) = self.planned(cx);
        if problem.is_none() && !changed.is_empty() {
            cx.emit(Done(Some((self.folder.clone(), changed))));
        }
    }
}

impl Render for BatchRename {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette(cx);
        let way = self.way.read(cx).value().unwrap_or("").to_owned();
        let dated = self.counting.read(cx).value() == Some("date");
        let (changed, problem) = self.planned(cx);
        let example = match (&problem, changed.first()) {
            (Some(problem), _) => problem.clone(),
            (None, Some((_, name))) => format!("Example: {}", name.to_string_lossy()),
            (None, None) => "No names change".into(),
        };
        let labelled = |label: &'static str, control: gpui::AnyElement| {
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
        let field =
            |label, field: &Entity<TextField>| labelled(label, field.clone().into_any_element());
        let select =
            |label, select: &Entity<Select>| labelled(label, select.clone().into_any_element());
        let this = cx.weak_entity();
        let accept = this.clone();
        div()
            .id("batch-rename")
            .key_context(CONTEXT)
            .on_action(cx.listener(|this, _: &AcceptFileOperation, _, cx| this.accept(cx)))
            .w(px(440.))
            .max_w_full()
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(select("Rename by", &self.way))
            .map(|d| match way.as_str() {
                "add" => d
                    .child(field("Text", &self.text))
                    .child(select("Where", &self.place)),
                "format" => d
                    .child(select("Name format", &self.counting))
                    .child(field("Custom format", &self.name))
                    .child(select("Where", &self.place))
                    .when(!dated, |d| d.child(field("Start numbers at", &self.start))),
                _ => d
                    .child(field("Find", &self.find))
                    .child(field("Replace with", &self.replace)),
            })
            .child(
                div()
                    .text_size(px(12.))
                    .text_color(p.text_muted)
                    .truncate()
                    .child(example),
            )
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap(px(8.))
                    .child(
                        Button::new("Cancel")
                            .id(0)
                            .variant(Variant::Outline)
                            .on_activate(move |_, cx| {
                                let _ = this.update(cx, |_, cx| cx.emit(Done(None)));
                            }),
                    )
                    .child(
                        Button::new("Rename")
                            .id(1)
                            .disabled(problem.is_some() || changed.is_empty())
                            .on_activate(move |_, cx| {
                                let _ = accept.update(cx, |this, cx| this.accept(cx));
                            }),
                    ),
            )
    }
}

impl Shell {
    pub(super) fn prompt_batch_rename(
        &mut self,
        paths: Vec<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let folder = self.folder_of(paths.iter().map(PathBuf::as_path));
        let count = paths.len();
        let form = cx.new(|cx| BatchRename::new(folder, paths, cx));
        let first = form.read(cx).find.clone();
        let done = cx.subscribe_in(&form, window, |shell, _, event: &Done, window, cx| {
            shell.dismiss_prompt(window, cx);
            if let Some((folder, names)) = &event.0 {
                shell.rename_with_undo(folder.clone(), names.clone(), cx);
            }
        });
        let dialog = cx.new(move |cx| {
            let mut dialog =
                Dialog::with_content(format!("Rename {count} items"), move || form.clone());
            dialog.set_open(true, cx);
            dialog
        });
        self.show_dialog(dialog, vec![done], window, cx);
        window.on_next_frame(move |window, _| {
            window.on_next_frame(move |window, cx| {
                let focus = first.read(cx).focus_handle(cx);
                window.focus(&focus, cx);
            })
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[gpui::test]
    fn the_form_says_what_would_happen(cx: &mut gpui::TestAppContext) {
        cx.update(crate::init_session);
        let folder = tempfile::tempdir().unwrap();
        let paths: Vec<PathBuf> = ["IMG_1.jpg", "IMG_2.jpg", "notes.txt"]
            .map(|name| folder.path().join(name))
            .to_vec();
        for path in &paths {
            std::fs::write(path, "x").unwrap();
        }
        let form = cx.new(|cx| BatchRename::new(folder.path().to_owned(), paths, cx));
        let names = |cx: &mut gpui::TestAppContext| {
            form.update(cx, |form, cx| {
                let (names, problem) = form.planned(cx);
                let names = names
                    .into_iter()
                    .map(|(_, name)| name.into_string().unwrap());
                (names.collect::<Vec<_>>(), problem)
            })
        };
        assert_eq!(names(cx), (vec![], None));
        form.update(cx, |form, cx| {
            form.find.update(cx, |field, cx| field.set_value("IMG", cx));
            form.replace
                .update(cx, |field, cx| field.set_value("Trip", cx));
        });
        assert_eq!(
            names(cx).0,
            ["Trip_1.jpg", "Trip_2.jpg"],
            "only what changes"
        );
        form.update(cx, |form, cx| {
            form.replace
                .update(cx, |field, cx| field.set_value("a/b", cx));
        });
        assert!(names(cx).1.is_some());
    }
}
