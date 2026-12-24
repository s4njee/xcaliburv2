//! WIN-T02. The system Bin is a virtual location, never a normal folder path.
use super::{Browser, appearance::RowColors};
use gpui::{
    AnyElement, App, AppContext, ClickEvent, Context, Entity, FocusHandle, Focusable, KeyBinding,
    Role, ScrollStrategy, Subscription, Task, UniformListScrollHandle, WeakEntity, Window, actions,
    div, prelude::*, px, uniform_list,
};
use mkit::{
    button::{Button, Size, Variant},
    core::theme::Theme,
    dialog::{Dialog, OpenChanged},
};
use std::{cmp::Ordering, collections::BTreeSet, io, ops::Range};
use xx_core::windows_path::display_folder;
use xx_ops::{
    Trash, TrashEntry,
    windows::trash::bin::{BinItem, EmptyPlan},
};

const KEYS: &str = "WindowsRecycleBin";
actions!(
    windows_recycle_bin,
    [
        PreviousItem,
        NextItem,
        AllItems,
        RefreshBin,
        CloseBin,
        RestoreItems,
        FocusBack,
        FocusForward
    ]
);

pub(super) fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("up", PreviousItem, Some(KEYS)),
        KeyBinding::new("down", NextItem, Some(KEYS)),
        KeyBinding::new("ctrl-a", AllItems, Some(KEYS)),
        KeyBinding::new("f5", RefreshBin, Some(KEYS)),
        KeyBinding::new("alt-left", CloseBin, Some(KEYS)),
        KeyBinding::new("enter", RestoreItems, Some(KEYS)),
        KeyBinding::new("shift-tab", FocusBack, Some(KEYS)),
        KeyBinding::new("tab", FocusForward, Some(KEYS)),
    ]);
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum Column {
    Name,
    Location,
    Date,
}

struct DisplayRow {
    ordinal: usize,
    item: BinItem,
    pending: bool,
}

struct Confirmation {
    dialog: Entity<Dialog>,
    _closed: Subscription,
    plan: EmptyPlan,
}

pub(super) struct BinView {
    browser: WeakEntity<Browser>,
    focus: FocusHandle,
    rows: Vec<DisplayRow>,
    pending: Vec<(BinItem, TrashEntry)>,
    selection: BTreeSet<usize>,
    anchor: Option<usize>,
    sorting: (Column, bool),
    scroll: UniformListScrollHandle,
    scan: Option<Task<()>>,
    loading: bool,
    busy: bool,
    error: Option<io::Error>,
    status: Option<String>,
    confirmation: Option<Confirmation>,
}

impl BinView {
    fn new(browser: WeakEntity<Browser>, cx: &mut Context<Self>) -> Self {
        Self {
            browser,
            focus: cx.focus_handle().tab_stop(true),
            rows: Vec::new(),
            pending: Vec::new(),
            selection: BTreeSet::new(),
            anchor: None,
            sorting: (Column::Date, true),
            scroll: UniformListScrollHandle::new(),
            scan: None,
            loading: false,
            busy: false,
            error: None,
            status: None,
            confirmation: None,
        }
    }

    fn reload(&mut self, cx: &mut Context<Self>) {
        if self.busy || self.confirmation.is_some() {
            return;
        }
        let session = self
            .browser
            .read_with(cx, |parent, _| parent.bin_origins())
            .unwrap_or_default();
        self.reload_from(session, cx);
    }

    fn reload_from(&mut self, session: Vec<TrashEntry>, cx: &mut Context<Self>) {
        self.loading = true;
        self.error = None;
        let work = cx.background_spawn(async move { Trash.list_bin(&session) });
        self.scan =
            Some(cx.spawn(async move |weak, cx| {
                let result = work.await;
                let _ =
                    weak.update(cx, |view, cx| {
                        view.loading = false;
                        view.rows.clear();
                        view.selection.clear();
                        view.anchor = None;
                        view.scroll = UniformListScrollHandle::new();
                        match result {
                            Ok(rows) => view.rows.extend(rows.into_iter().enumerate().map(
                                |(ordinal, item)| DisplayRow {
                                    ordinal,
                                    item,
                                    pending: false,
                                },
                            )),
                            Err(error) => view.error = Some(error),
                        }
                        let start = view.rows.len();
                        view.rows.extend(view.pending.iter().enumerate().map(
                            |(index, (item, _))| DisplayRow {
                                ordinal: start + index,
                                item: item.clone(),
                                pending: true,
                            },
                        ));
                        view.apply_sort();
                        cx.notify();
                    });
            }));
        cx.notify();
    }

    fn apply_sort(&mut self) {
        let (column, desc) = self.sorting;
        self.rows.sort_by(|a, b| {
            let a = &a.item;
            let b = &b.item;
            let order = match column {
                Column::Name => order(&a.name, &b.name, desc),
                Column::Location => {
                    optional(a.original_folder.as_ref(), b.original_folder.as_ref(), desc)
                }
                Column::Date => optional(a.deleted.as_ref(), b.deleted.as_ref(), desc),
            };
            order
                .then_with(|| a.name.cmp(&b.name))
                .then_with(|| a.original_folder.cmp(&b.original_folder))
        });
    }

    fn sort(&mut self, column: Column, cx: &mut Context<Self>) {
        if self.busy || self.confirmation.is_some() {
            return;
        }
        self.sorting = (
            column,
            if self.sorting.0 == column {
                !self.sorting.1
            } else {
                column == Column::Date
            },
        );
        self.apply_sort();
        cx.notify();
    }

    fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy || self.confirmation.is_some() {
            return;
        }
        let _ = self
            .browser
            .update(cx, |parent, cx| parent.close_recycle_view(window, cx));
    }

    fn choose(
        &mut self,
        index: usize,
        event: &ClickEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.loading || self.busy || self.confirmation.is_some() {
            return;
        }
        let Some(row) = self.rows.get(index) else {
            return;
        };
        let id = row.ordinal;
        let modifiers = event.modifiers();
        window.focus(&self.focus, cx);
        if modifiers.shift {
            let anchor = self
                .anchor
                .and_then(|id| self.rows.iter().position(|r| r.ordinal == id))
                .unwrap_or(index);
            self.selection = self.rows[anchor.min(index)..=anchor.max(index)]
                .iter()
                .map(|row| row.ordinal)
                .collect();
            self.anchor.get_or_insert(id);
        } else if modifiers.control {
            if !self.selection.remove(&id) {
                self.selection.insert(id);
                self.anchor = Some(id);
            } else if self.anchor == Some(id) {
                self.anchor = self.selection.first().copied();
            }
        } else {
            self.select_one(index);
        }
        cx.notify();
    }

    fn select_one(&mut self, index: usize) {
        let id = self.rows[index].ordinal;
        self.selection.clear();
        self.selection.insert(id);
        self.anchor = Some(id);
        self.scroll.scroll_to_item(index, ScrollStrategy::Nearest);
    }

    fn move_selection(&mut self, forward: bool, cx: &mut Context<Self>) {
        if self.loading || self.busy || self.confirmation.is_some() {
            return;
        }
        let Some(last) = self.rows.len().checked_sub(1) else {
            return;
        };
        let next = match (
            self.anchor
                .and_then(|id| self.rows.iter().position(|row| row.ordinal == id)),
            forward,
        ) {
            (Some(index), true) => (index + 1).min(last),
            (Some(index), false) => index.saturating_sub(1),
            (None, true) => 0,
            (None, false) => last,
        };
        self.select_one(next);
        cx.notify();
    }

    fn selected(&self) -> impl Iterator<Item = &DisplayRow> {
        self.rows
            .iter()
            .filter(|row| self.selection.contains(&row.ordinal))
    }

    fn can_restore(&self) -> bool {
        !self.loading
            && !self.busy
            && !self.selection.is_empty()
            && self
                .selected()
                .all(|row| row.pending || row.item.can_restore())
    }

    fn restore(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_restore() || self.confirmation.is_some() {
            return;
        }
        let requests: Vec<_> = self.selected().map(|row| row.item.clone()).collect();
        let mut pending = std::mem::take(&mut self.pending);
        self.busy = true;
        self.status = Some("Restoring from the Recycle Bin…".into());
        window.focus(&self.focus, cx);
        let task = cx.background_spawn(async move {
            let mut completed = Vec::new();
            let mut problems = 0;
            let mut first_problem = None;
            let mut metadata = None;
            for item in requests {
                let index = pending
                    .iter()
                    .position(|(_, record)| item.matches_undo(record));
                let record = match index {
                    Some(index) => Ok(pending.swap_remove(index).1),
                    None => item.prepare_restore(),
                };
                match record {
                    Ok(mut record) => match Trash.restore(&mut record) {
                        Ok(outcome) => {
                            metadata = metadata
                                .or(outcome.metadata_error)
                                .or(outcome.cleanup_error);
                            completed.push(item);
                        }
                        Err(error) => {
                            problems += 1;
                            first_problem.get_or_insert(error);
                            if record.has_pending_restore() {
                                pending.push((item, record));
                            }
                        }
                    },
                    Err(error) => {
                        problems += 1;
                        first_problem.get_or_insert(error);
                    }
                }
            }
            (completed, pending, problems, first_problem, metadata)
        });
        cx.spawn(async move |weak, cx| {
            let (completed, pending, problems, error, metadata) = task.await;
            let _ = weak.update(cx, |view, cx| {
                view.busy = false;
                view.pending = pending;
                let count = completed.len();
                let _ = view.browser.update(cx, |parent, _| {
                    parent.forget_bin_undo(|entry| {
                        completed.iter().any(|item| item.matches_undo(entry))
                    });
                });
                view.status = Some(if let Some(error) = error {
                    format!(
                        "Restored {}. Could not restore {}. {error}",
                        number(count),
                        number(problems)
                    )
                } else if let Some(error) = metadata {
                    format!(
                        "Restored {} with a metadata or cleanup difference. {error}",
                        number(count)
                    )
                } else {
                    format!("Restored {}", number(count))
                });
                view.reload(cx);
            });
        })
        .detach();
        cx.notify();
    }

    fn ask_empty(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.loading || self.busy || self.confirmation.is_some() || self.error.is_some() {
            return;
        }
        let rows: Vec<_> = self
            .rows
            .iter()
            .filter(|row| !row.pending)
            .map(|row| row.item.clone())
            .collect();
        let plan = EmptyPlan::from_displayed(&rows);
        if plan.count() == 0 {
            return;
        }
        let warning = format!(
            "Permanently delete {} currently shown in the Recycle Bin? This cannot be undone.",
            number(plan.count())
        );
        let untouched = if plan.unavailable() == 0 {
            "Items added after this confirmation opens will be left alone.".to_string()
        } else {
            format!(
                "{} could not be verified and will be left alone, along with any new arrivals.",
                number(plan.unavailable())
            )
        };
        let app = cx.weak_entity();
        let gap = px(cx.global::<Theme>().spacing.small);
        let dialog = cx.new(|cx| {
            let mut dialog = Dialog::with_content("Empty Recycle Bin?", move || {
                let cancel = app.clone();
                let confirm = app.clone();
                div()
                    .flex()
                    .flex_col()
                    .gap(gap)
                    .w(px(365.))
                    .max_w_full()
                    .child(warning.clone())
                    .child(untouched.clone())
                    .child(
                        div()
                            .flex()
                            .justify_end()
                            .gap(gap)
                            .child(
                                Button::new("Cancel")
                                    .id(0)
                                    .variant(Variant::Outline)
                                    .on_activate(move |window, cx| {
                                        let _ = cancel
                                            .update(cx, |view, cx| view.cancel_empty(window, cx));
                                    }),
                            )
                            .child(
                                Button::new("Empty Recycle Bin")
                                    .id(1)
                                    .variant(Variant::Destructive)
                                    .on_activate(move |window, cx| {
                                        let _ = confirm
                                            .update(cx, |view, cx| view.confirm_empty(window, cx));
                                    }),
                            ),
                    )
            });
            dialog.set_open(true, cx);
            dialog
        });
        let closed = cx.subscribe_in(
            &dialog,
            window,
            |view, _, event: &OpenChanged, window, cx| {
                if !event.0 {
                    view.cancel_empty(window, cx);
                }
            },
        );
        self.confirmation = Some(Confirmation {
            dialog: dialog.clone(),
            _closed: closed,
            plan,
        });
        window.on_next_frame(move |window, _| {
            window.on_next_frame(move |window, cx| {
                window.focus(&dialog.read(cx).focus_handle(cx), cx);
            })
        });
        cx.notify();
    }

    fn cancel_empty(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.confirmation.take().is_some() {
            window.focus(&self.focus, cx);
            cx.notify();
        }
    }

    fn confirm_empty(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Confirmation { plan, .. }) = self.confirmation.take() else {
            return;
        };
        self.busy = true;
        self.status = Some("Emptying reviewed Recycle Bin items…".into());
        window.focus(&self.focus, cx);
        let task = cx.background_spawn(async move { plan.confirm() });
        cx.spawn(async move |weak, cx| {
            let result = task.await;
            let _ = weak.update(cx, |view, cx| {
                view.busy = false;
                view.status = Some(match result {
                    Ok(report) => {
                        let _ = view.browser.update(cx, |parent, _| {
                            parent.forget_bin_undo(|entry| report.removed_undo(entry));
                        });
                        let skipped = report.missing + report.failed + report.unavailable;
                        if skipped == 0 {
                            format!("Removed {}", number(report.removed()))
                        } else {
                            let detail = report
                                .first_error
                                .as_ref()
                                .map_or(String::new(), |err| format!(" {err}"));
                            format!(
                                "Removed {}. Left or could not find {}.{detail}",
                                number(report.removed()),
                                number(skipped)
                            )
                        }
                    }
                    Err(error) => format!("Could not empty the Recycle Bin. {error}"),
                });
                view.reload(cx);
            });
        })
        .detach();
        cx.notify();
    }
}

fn order<T: Ord>(a: &T, b: &T, desc: bool) -> Ordering {
    if desc { b.cmp(a) } else { a.cmp(b) }
}

fn optional<T: Ord>(a: Option<&T>, b: Option<&T>, desc: bool) -> Ordering {
    match (a, b) {
        (Some(a), Some(b)) => order(a, b, desc),
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => Ordering::Equal,
    }
}

fn number(count: usize) -> String {
    if count == 1 {
        "1 item".into()
    } else {
        format!("{count} items")
    }
}

const DATE_WIDTH: f32 = 172.;

impl BinView {
    fn render_row(&self, index: usize, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = *cx.global::<Theme>();
        let pad = px(theme.spacing.medium);
        let row = &self.rows[index];
        let item = &row.item;
        let selected = self.selection.contains(&row.ordinal);
        let palette = RowColors::new(&theme, selected);
        let name = item.name.to_string_lossy().into_owned();
        let location = item
            .original_folder
            .as_deref()
            .map_or_else(|| "Unavailable".into(), display_folder);
        let date = item.date_label.as_ref().map_or_else(
            || "Unavailable".into(),
            |label| label.to_string_lossy().into_owned(),
        );
        let access = format!("{name}, original location {location}, date deleted {date}");
        div()
            .id(row.ordinal)
            .role(Role::ListBoxOption)
            .aria_label(access)
            .aria_selected(selected)
            .when(self.anchor == Some(row.ordinal), |row| {
                row.aria_active_descendant()
            })
            .bg(palette.surface)
            .text_color(palette.text)
            .border_l_2()
            .border_color(palette.marker)
            .w_full()
            .h(px(theme.controls.small))
            .px(pad)
            .flex()
            .items_center()
            .gap(pad)
            .rounded(px(theme.radii.small))
            .hover(move |row| row.bg(palette.hover).border_color(palette.hover_marker))
            .child(div().flex_1().min_w_0().truncate().child(if row.pending {
                format!("{name} (restore pending)")
            } else {
                name
            }))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_color(palette.muted)
                    .child(location),
            )
            .child(
                div()
                    .w(px(DATE_WIDTH))
                    .flex_none()
                    .truncate()
                    .text_color(palette.muted)
                    .child(date),
            )
            .on_click(cx.listener(move |view, event: &ClickEvent, window, cx| {
                view.choose(index, event, window, cx)
            }))
    }

    fn heading(
        &self,
        cx: &mut Context<Self>,
        column: Column,
        label: &str,
        id: usize,
    ) -> AnyElement {
        let title = if self.sorting.0 == column {
            format!("{label} {}", if self.sorting.1 { "↓" } else { "↑" })
        } else {
            label.to_owned()
        };
        let view = cx.weak_entity();
        let heading = Button::new(title)
            .id(id)
            .size(Size::Small)
            .variant(Variant::Ghost)
            .on_activate(move |_, cx| {
                let _ = view.update(cx, |view, cx| view.sort(column, cx));
            });
        if column == Column::Date {
            div()
                .w(px(DATE_WIDTH))
                .flex_none()
                .child(heading)
                .into_any_element()
        } else {
            div().flex_1().min_w_0().child(heading).into_any_element()
        }
    }
}

impl Render for BinView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = *cx.global::<Theme>();
        let colors = theme.colors;
        let pad = px(theme.spacing.medium);
        let weak = cx.weak_entity();
        let back = weak.clone();
        let restore = weak.clone();
        let empty = weak.clone();
        let refresh = weak.clone();
        let busy = self.loading || self.busy;
        let count = self.rows.iter().filter(|row| !row.pending).count();
        let can_empty = !busy
            && self.error.is_none()
            && self
                .rows
                .iter()
                .any(|row| !row.pending && row.item.can_empty());
        let toolbar = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(pad)
            .p(px(theme.spacing.small))
            .border_b_1()
            .border_color(colors.border)
            .child(
                Button::new("Back")
                    .id(31)
                    .size(Size::Small)
                    .variant(Variant::Ghost)
                    .disabled(self.busy)
                    .on_activate(move |window, cx| {
                        let _ = back.update(cx, |view, cx| view.close(window, cx));
                    }),
            )
            .child(div().flex_1().child("Recycle Bin"))
            .child(div().text_color(colors.text_muted).child(number(count)))
            .child(
                Button::new("Refresh")
                    .id(32)
                    .size(Size::Small)
                    .variant(Variant::Ghost)
                    .disabled(busy)
                    .on_activate(move |_, cx| {
                        let _ = refresh.update(cx, |view, cx| view.reload(cx));
                    }),
            )
            .child(
                Button::new("Restore")
                    .id(33)
                    .size(Size::Small)
                    .disabled(!self.can_restore())
                    .on_activate(move |window, cx| {
                        let _ = restore.update(cx, |view, cx| view.restore(window, cx));
                    }),
            )
            .child(
                Button::new("Empty Recycle Bin…")
                    .id(34)
                    .size(Size::Small)
                    .variant(Variant::Outline)
                    .disabled(!can_empty)
                    .on_activate(move |window, cx| {
                        let _ = empty.update(cx, |view, cx| view.ask_empty(window, cx));
                    }),
            );

        let header = div()
            .flex()
            .items_center()
            .gap(pad)
            .px(pad)
            .border_b_1()
            .border_color(colors.border)
            .child(self.heading(cx, Column::Name, "Name", 35))
            .child(self.heading(cx, Column::Location, "Original location", 36))
            .child(self.heading(cx, Column::Date, "Date deleted", 37));
        let content = if self.loading {
            div()
                .p(pad)
                .child("Reading the Windows Recycle Bin…")
                .into_any_element()
        } else if self.rows.is_empty() && self.error.is_none() {
            div()
                .p(pad)
                .text_color(colors.text_muted)
                .child("The Recycle Bin is empty")
                .into_any_element()
        } else {
            div()
                .id("windows-bin-list")
                .role(Role::ListBox)
                .aria_label("Recycle Bin contents")
                .flex()
                .flex_1()
                .min_h_0()
                .child(
                    uniform_list(
                        "windows-bin-rows",
                        self.rows.len(),
                        cx.processor(|view, range: Range<usize>, _, cx| {
                            range.map(|index| view.render_row(index, cx)).collect()
                        }),
                    )
                    .flex_1()
                    .min_h_0()
                    .track_scroll(&self.scroll),
                )
                .into_any_element()
        };
        let error = self.error.as_ref().map(|error| {
            div()
                .p(pad)
                .text_color(colors.danger)
                .child(format!("Could not read the Recycle Bin. {error}"))
        });
        let dialog = self
            .confirmation
            .as_ref()
            .map(|pending| pending.dialog.clone());

        div()
            .id("windows-recycle-bin")
            .track_focus(&self.focus)
            .key_context(KEYS)
            .on_action(cx.listener(|view, _: &PreviousItem, _, cx| view.move_selection(false, cx)))
            .on_action(cx.listener(|view, _: &NextItem, _, cx| view.move_selection(true, cx)))
            .on_action(cx.listener(|view, _: &AllItems, _, cx| {
                if !view.loading && !view.busy && view.confirmation.is_none() {
                    view.selection = view.rows.iter().map(|row| row.ordinal).collect();
                    view.anchor = view.rows.first().map(|row| row.ordinal);
                    cx.notify();
                }
            }))
            .on_action(cx.listener(|view, _: &RefreshBin, _, cx| view.reload(cx)))
            .on_action(cx.listener(|view, _: &CloseBin, window, cx| view.close(window, cx)))
            .on_action(cx.listener(|view, _: &RestoreItems, window, cx| {
                if view.focus.is_focused(window) {
                    view.restore(window, cx);
                }
            }))
            .on_action(|_: &FocusBack, window, cx| window.focus_prev(cx))
            .on_action(|_: &FocusForward, window, cx| window.focus_next(cx))
            .size_full()
            .flex()
            .flex_col()
            .bg(colors.background)
            .text_color(colors.text)
            .text_size(px(theme.typography.body))
            .child(toolbar)
            .child(header)
            .children(error)
            .child(div().flex().flex_col().flex_1().min_h_0().child(content))
            .child(
                div()
                    .id("windows-bin-status")
                    .role(Role::Status)
                    .px(pad)
                    .py(px(theme.spacing.xsmall))
                    .bg(colors.surface)
                    .border_t_1()
                    .border_color(colors.border)
                    .text_size(px(theme.typography.caption))
                    .text_color(colors.text_muted)
                    .child(
                        self.status
                            .clone()
                            .unwrap_or_else(|| "Windows Recycle Bin".into()),
                    ),
            )
            .children(dialog)
    }
}

impl Browser {
    pub(super) fn open_recycle_view(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.mutation_busy() || self.editing_name() {
            return;
        }
        let session = self.bin_origins();
        let view = self
            .bin
            .get_or_insert_with(|| {
                let weak = cx.weak_entity();
                cx.new(|cx| BinView::new(weak, cx))
            })
            .clone();
        self.bin_visible = true;
        self.new_menu = None;
        view.update(cx, |view, cx| {
            view.status = None;
            view.reload_from(session, cx);
        });
        window.on_next_frame(move |window, cx| {
            let focus = view.read(cx).focus.clone();
            window.focus(&focus, cx);
        });
        cx.notify();
    }

    pub(super) fn close_recycle_view(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.bin_visible = false;
        window.focus(&self.focus, cx);
        self.navigate(self.location.clone(), cx);
    }
}
