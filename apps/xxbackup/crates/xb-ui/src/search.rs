//! Files in all snapshots of all repositories, by what is in the title bar
//! (GUI-11). There is no artboard for it.

use crate::assets::Icon;
use crate::bb::{self, Button, Tone};
use crate::keys::{self, Cursor};
use crate::link::Model;
use crate::say;
use crate::snapshots::Wanted;
use crate::theme::{self, Palette};
use crate::window::{empty, row};
use blackbird::scale::px;
use gpui::{
    AnyElement, App, Context, Entity, EventEmitter, FontWeight, KeyDownEvent, Render, Role,
    SharedString, Subscription, Task, Window, div, prelude::*, svg, uniform_list,
};
use jiff::Timestamp;
use mkit::text_field::{InputChanged, TextField};
use std::collections::BTreeMap;
use std::ops::Range;
use std::time::Duration;
use xb_proto::{Call, EntryKind, Match, Matches, Name, Snapshot};

/// Somebody who types is not done yet.
const PAUSE: Duration = Duration::from_millis(250);

pub(crate) enum Wish {
    /// Somebody searches, or no longer.
    Show(bool),
    /// Look at it in the snapshot.
    Open {
        repository: String,
        snapshot: Snapshot,
        found: Match,
    },
    Restore(Wanted),
}

impl EventEmitter<Wish> for Search {}

/// What a repository says.
struct Answer {
    /// To these words.
    words: String,
    result: Result<Matches, String>,
}

#[derive(Default)]
struct Place {
    answer: Option<Answer>,
    /// Asks until there is an answer to the words of now. Never two at a time, so
    /// words of before do not pile up in the service.
    task: Option<Task<()>>,
}

pub(crate) struct Search {
    model: Entity<Model>,
    pub(crate) field: Entity<TextField>,
    words: String,
    places: BTreeMap<String, Place>,
    pub(crate) cursor: Cursor,
    _subscriptions: [Subscription; 2],
}

/// A line of the list: a repository, or a place among its matches.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Line {
    Repository(String),
    Match(String, usize),
}

impl Search {
    pub(crate) fn new(model: Entity<Model>, cx: &mut Context<Self>) -> Self {
        let field = cx.new(|cx| {
            TextField::new(cx)
                .with_label("Search all snapshots")
                .with_placeholder("Search all snapshots — name, path or BLAKE3…")
                .with_leading_inset(22.)
        });
        let subscriptions = [
            cx.subscribe(&field, |this, _, InputChanged(text), cx| {
                this.search(text.trim(), cx);
            }),
            cx.observe(&model, |this, _, cx| this.look(cx)),
        ];
        Self {
            model,
            field,
            words: String::new(),
            places: BTreeMap::new(),
            cursor: Cursor::new(cx),
            _subscriptions: subscriptions,
        }
    }

    pub(crate) fn search(&mut self, words: &str, cx: &mut Context<Self>) {
        if self.words == words {
            return;
        }
        self.words = words.into();
        self.cursor.reset();
        cx.emit(Wish::Show(!words.is_empty()));
        self.look(cx);
        cx.notify();
    }

    /// Ask the repositories that have not answered.
    fn look(&mut self, cx: &mut Context<Self>) {
        let names: Vec<_> = {
            let model = self.model.read(cx);
            let all = model.repositories.iter();
            all.map(|it| it.name.clone()).collect()
        };
        self.places.retain(|name, _| names.contains(name));
        if self.words.is_empty() {
            return;
        }
        for name in names {
            let place = self.places.entry(name.clone()).or_default();
            let answered = place.answer.as_ref();
            if place.task.is_some() || answered.is_some_and(|it| it.words == self.words) {
                continue;
            }
            place.task = Some(cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor().timer(PAUSE).await;
                    let Ok(Some((words, answer))) = this.update(cx, |this, cx| {
                        let words = this.words.clone();
                        if words.is_empty() {
                            this.places.remove(&name);
                            return None;
                        }
                        let call = Call::Search {
                            repository: name.clone(),
                            text: words.clone(),
                        };
                        Some((words, this.model.read(cx).ask::<Matches>(call)))
                    }) else {
                        return;
                    };
                    let result = answer.await;
                    let more = this.update(cx, |this, cx| {
                        let Some(place) = this.places.get_mut(&name) else {
                            return false;
                        };
                        // Others, or snapshots that were not read yet.
                        let again = this.words != words
                            || result.as_ref().is_ok_and(|found| found.unread > 0);
                        place.answer = Some(Answer { words, result });
                        if !again {
                            place.task = None;
                        }
                        cx.notify();
                        again
                    });
                    if !matches!(more, Ok(true)) {
                        return;
                    }
                }
            }));
        }
    }

    /// The answers to the words of now.
    fn answers(&self) -> impl Iterator<Item = (&String, &Result<Matches, String>)> {
        self.places.iter().filter_map(|(name, place)| {
            let answer = place.answer.as_ref()?;
            (answer.words == self.words).then_some((name, &answer.result))
        })
    }

    fn lines(&self) -> Vec<Line> {
        let mut lines = Vec::new();
        for (name, result) in self.answers() {
            let count = result.as_ref().map_or(0, |found| found.matches.len());
            if count > 0 || result.is_err() {
                lines.push(Line::Repository(name.clone()));
            }
            lines.extend((0..count).map(|at| Line::Match(name.clone(), at)));
        }
        lines
    }

    fn find(&self, repository: &str, at: usize) -> Option<(&Match, &Snapshot)> {
        let answer = self.places.get(repository)?.answer.as_ref()?;
        let all = answer.result.as_ref().ok()?;
        let found = all.matches.get(at)?;
        let snapshot = all.within.iter().find(|it| it.id == found.snapshot)?;
        Some((found, snapshot))
    }

    fn open(&self, repository: &str, at: usize, cx: &mut Context<Self>) {
        if let Some((found, snapshot)) = self.find(repository, at) {
            cx.emit(Wish::Open {
                repository: repository.into(),
                snapshot: snapshot.clone(),
                found: found.clone(),
            });
        }
    }

    fn restore(&self, repository: &str, at: usize, cx: &mut Context<Self>) {
        if let Some((found, snapshot)) = self.find(repository, at) {
            let path = &found.entry.name;
            cx.emit(Wish::Restore(Wanted {
                repository: repository.into(),
                snapshot: snapshot.clone(),
                folder: path.parent().unwrap_or_else(|| "/".into()),
                items: vec![path.last()],
                plain: found.entry.kind == EntryKind::File,
                archive: false,
            }));
        }
    }

    fn key(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) {
        let lines = self.lines();
        let is_match = |at: usize| matches!(lines.get(at), Some(Line::Match(..)));
        let key = event.keystroke.key.as_str();
        if event.keystroke.modifiers.modified() {
            return;
        }
        if !self.cursor.step(key, lines.len(), is_match) {
            let Some(Line::Match(name, at)) = lines.get(self.cursor.at) else {
                return;
            };
            match key {
                "enter" => self.open(name, *at, cx),
                "r" => self.restore(name, *at, cx),
                _ => return,
            }
        }
        cx.stop_propagation();
        cx.notify();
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

    /// How far it is, and what there is.
    pub(crate) fn state(&self) -> String {
        let (mut files, mut snapshots, mut unread, mut more) = (0, 0, 0, false);
        for found in self.answers().filter_map(|(_, it)| it.as_ref().ok()) {
            files += found.matches.len();
            snapshots += found.snapshots;
            unread += found.unread;
            more |= found.more;
        }
        let mut text = format!(
            "{}{} in {}",
            if more { "The first " } else { "" },
            say::things(files, "match", "matches"),
            say::things(snapshots as usize, "snapshot", "snapshots"),
        );
        if unread > 0 {
            text += &format!(" · {} to read", say::count(unread));
        } else if self.answers().count() < self.places.len() {
            text += " · searching…";
        }
        if more {
            text += " · say more to see others";
        }
        text
    }

    fn line(&self, line: &Line, on: bool, p: Palette, cx: &Context<Self>) -> AnyElement {
        let (repository, at) = match line {
            Line::Match(repository, at) => (repository.clone(), *at),
            Line::Repository(name) => {
                let error = self.answers().find(|(it, _)| *it == name);
                let error = error.and_then(|(_, it)| it.as_ref().err());
                return row()
                    .w_full()
                    .h(px(46.))
                    .px(px(16.))
                    .gap(px(10.))
                    .items_end()
                    .pb(px(6.))
                    .child(
                        div()
                            .flex_none()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(p.text_primary)
                            .child(name.clone()),
                    )
                    .children(error.map(|error| {
                        let error = error.clone();
                        div().truncate().text_color(p.error_text).child(error)
                    }))
                    .into_any_element();
            }
        };
        let Some((found, snapshot)) = self.find(&repository, at) else {
            return div().into_any_element();
        };
        let entry = &found.entry;
        let name = entry.name.last().text().into_owned();
        let folder = entry.name.parent().unwrap_or_else(|| Name::from("/"));
        let place = format!("{} · {}", folder.text(), snapshot.host);
        let icon = match entry.kind {
            EntryKind::Dir => Icon::Folder,
            _ => Icon::File,
        };
        let newest = say::parse(&snapshot.time);
        let newest = newest.map(|time| say::moment(time, Timestamp::now()));
        let versions = if entry.kind == EntryKind::Dir {
            String::new()
        } else {
            say::things(found.versions as usize, "version", "versions")
        };
        let selector = format!("match-{repository}-{at}");
        let button = bb::button(
            SharedString::from(format!("restore-{selector}")),
            "Restore…",
            Button::Default,
            false,
            p,
        );
        let restore = {
            let repository = repository.clone();
            Self::act(cx, move |this, cx| this.restore(&repository, at, cx))
        };
        let cell = |width: f32, text: String| {
            div()
                .flex_none()
                .w(px(width))
                .truncate()
                .text_color(p.text_muted)
                .child(text)
        };
        let line = row()
            .id(SharedString::from(selector.clone()))
            .debug_selector(move || selector)
            .role(Role::ListItem)
            .aria_label(format!("{name} in {place}, {versions}"))
            .w_full()
            .h(px(46.))
            .px(px(16.))
            .gap(px(12.))
            .border_t_1()
            .border_color(p.border_row)
            .rounded(px(p.radius_control))
            .hover(|s| s.bg(theme::hover()))
            .child(
                svg()
                    .path(icon.path())
                    .flex_none()
                    .size(px(16.))
                    .text_color(p.text_muted),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .line_height(px(17.))
                    .child(div().truncate().text_color(p.text_primary).child(name))
                    .child(
                        div()
                            .truncate()
                            .font_family(p.mono)
                            .text_size(px(11.))
                            .text_color(p.text_dim)
                            .child(place),
                    ),
            )
            .child(cell(
                84.,
                match entry.kind {
                    EntryKind::File => say::size(entry.size),
                    _ => "—".into(),
                },
            ))
            .child(cell(90., versions))
            .child(cell(
                104.,
                say::things(found.snapshots as usize, "snapshot", "snapshots"),
            ))
            .child(cell(
                150.,
                newest.map_or_else(String::new, |it| format!("last {it}")),
            ))
            .child(
                // The row behind it has its own click.
                button
                    .cursor_pointer()
                    .on_click(move |_, window, cx| restore(window, cx)),
            );
        let open = Self::act(cx, move |this, cx| this.open(&repository, at, cx));
        keys::pick(line, on, p, open).into_any_element()
    }
}

impl Render for Search {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = theme::palette(cx);
        let lines = self.lines();
        let is_match = |at: usize| matches!(lines.get(at), Some(Line::Match(..)));
        self.cursor.settle(lines.len(), is_match);
        let busy = self.places.values().any(|place| place.task.is_some());
        let list: AnyElement = if !lines.is_empty() {
            uniform_list(
                "matches",
                lines.len(),
                cx.processor(move |this, range: Range<usize>, window, cx| {
                    let lines = range.filter_map(|at| Some((at, lines.get(at)?)));
                    let on = |at| this.cursor.is_on(at, window);
                    let lines = lines.map(|(at, line)| this.line(line, on(at), p, cx));
                    lines.collect::<Vec<_>>()
                }),
            )
            .track_scroll(&self.cursor.scroll)
            .flex_1()
            .min_h_0()
            .into_any_element()
        } else {
            let (title, text) = match () {
                () if self.words.is_empty() => (
                    "Search all snapshots",
                    "Type a part of a name or path, a pattern such as *.odt, or the BLAKE3 of \
                     a file.",
                ),
                () if self.places.is_empty() => {
                    ("No repository yet", "There is nothing to search in.")
                }
                () if busy => ("Searching…", "The first search reads the lists of files."),
                () => ("Nothing found", "No snapshot has a file with this name."),
            };
            empty(Icon::Search, title, Some(text.into()), p).into_any_element()
        };
        div()
            .id("search-page")
            .debug_selector(|| "search-page".into())
            .role(Role::List)
            .aria_label("What was found")
            .track_focus(&self.cursor.focus)
            .on_key_down(cx.listener(|this, event, _, cx| this.key(event, cx)))
            .flex()
            .flex_col()
            .size_full()
            .flex_1()
            .min_h_0()
            .child(
                row()
                    .flex_none()
                    .gap(px(10.))
                    .px(px(16.))
                    .py(px(12.))
                    .border_b_1()
                    .border_color(p.border_default)
                    .child(
                        div()
                            .text_size(px(18.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(p.text_primary)
                            .child("Search"),
                    )
                    .when(!self.words.is_empty(), |d| {
                        let state = self.state();
                        d.child(bb::chip("search-state", state, Tone::Default, false, p))
                    }),
            )
            .child(list)
    }
}
