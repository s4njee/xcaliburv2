//! Many conflicts side by side (V14): each pair with its picture, size and date, and a tick for
//! the incoming one, the existing one or both. The answers are the ones the conflict dialog gives
//! one at a time.

use gpui::{Hsla, Role, Task, uniform_list};
use mkit::checkbox::ChangeRequested;
use xx_core::Entry;

use super::*;
use crate::widgets::kind_icon;

/// The conflicts a job needs before its dialog offers this.
pub(super) const FROM: usize = 3;

const ROW: f32 = 72.;
const PICTURE: f32 = 40.;

/// What taking the incoming item in place of the existing one means for this conflict. None:
/// it can only be left out or kept beside it.
pub(super) fn taking(error: &JobError) -> Option<ConflictChoice> {
    let details = error.conflict_details?;
    if let Some(permit) = details.overwrite {
        return Some(ConflictChoice::Overwrite(permit));
    }
    if details.source.size.is_some() || details.destination.size.is_some() {
        return None;
    }
    // Two folders: their contents go together, unless a folder is an app or a document.
    let package = crate::shell::is_package;
    match (package(&error.source), package(&error.destination)) {
        (false, false) => Some(ConflictChoice::Merge(error.index)),
        (true, true) if !open_now(&error.destination) => {
            Some(ConflictChoice::ReplacePackage(error.destination.clone()))
        }
        _ => None,
    }
}

/// The answer for one pair from its two ticks; none ticked leaves it to be asked about again.
fn decide(
    index: usize,
    incoming: bool,
    existing: bool,
    taking: Option<&ConflictChoice>,
) -> Option<ConflictChoice> {
    match (incoming, existing) {
        (false, false) => None,
        (false, true) => Some(ConflictChoice::Skip(index)),
        (true, true) => Some(ConflictChoice::KeepBoth(index)),
        (true, false) => taking.cloned(),
    }
}

struct Side {
    path: PathBuf,
    details: Option<EntryDetails>,
    /// For its picture, once read in the background.
    entry: Option<Entry>,
    tick: Entity<Checkbox>,
}

impl Side {
    /// "1.2 MB · Yesterday, 14:02 · newer, larger", as it compares with `other`.
    fn text(&self, other: &Self) -> String {
        let Some(mine) = self.details else {
            return "No details".into();
        };
        let other = other.details;
        let size = mine.size.map_or_else(|| "Folder".into(), format_size);
        let date = mine.modified.map(|at| format_modified(Some(at)));
        let newer = other.is_some_and(
            |other| matches!((mine.modified, other.modified), (Some(a), Some(b)) if a > b),
        );
        let larger = other
            .is_some_and(|other| matches!((mine.size, other.size), (Some(a), Some(b)) if a > b));
        let marks = match (newer, larger) {
            (true, true) => Some("newer, larger".to_owned()),
            (true, false) => Some("newer".into()),
            (false, true) => Some("larger".into()),
            (false, false) => None,
        };
        let parts = [Some(size), date, marks];
        parts.into_iter().flatten().collect::<Vec<_>>().join(" · ")
    }
}

struct Pair {
    index: usize,
    /// The incoming one, then the existing one.
    sides: [Side; 2],
    taking: Option<ConflictChoice>,
}

impl Pair {
    fn ticks(&self, cx: &App) -> [bool; 2] {
        [0, 1].map(|side| self.sides[side].tick.read(cx).is_checked())
    }

    fn tick(&self, side: usize, on: bool, cx: &mut App) {
        let set = |side: usize, on: bool, cx: &mut App| {
            self.sides[side]
                .tick
                .update(cx, |tick, cx| tick.set_checked(on, cx));
        };
        set(side, on, cx);
        // One that can't be replaced stays: with the incoming one, both are kept.
        if self.taking.is_none() && self.ticks(cx) == [true, false] {
            set(1 - side, side == 0, cx);
        }
    }
}

pub(super) struct Compare {
    operations: gpui::WeakEntity<Operations>,
    job: usize,
    pairs: Vec<Pair>,
    /// Tick a whole column.
    all: [Entity<Checkbox>; 2],
    _ticked: Vec<Subscription>,
    _entries: Task<()>,
}

impl Compare {
    pub fn new(
        operations: gpui::WeakEntity<Operations>,
        job: usize,
        errors: &[JobError],
        cx: &mut Context<Self>,
    ) -> Self {
        let mut ticked = Vec::new();
        let mut tick = |label: &str, pair: Option<usize>, side: usize, cx: &mut Context<Self>| {
            let tick = cx.new(|_| Checkbox::controlled(label, false));
            ticked.push(cx.subscribe(&tick, move |this: &mut Self, _, event, cx| {
                let ChangeRequested(on) = *event;
                this.tick(pair, side, on, cx);
            }));
            tick
        };
        let pairs: Vec<Pair> = (errors.iter().filter(|error| error.conflict).enumerate())
            .map(|(at, error)| Pair {
                index: error.index,
                sides: [
                    (0, &error.source, "Incoming"),
                    (1, &error.destination, "Existing"),
                ]
                .map(|(side, path, label)| Side {
                    path: path.clone(),
                    details: error.conflict_details.map(|details| match side {
                        0 => details.source,
                        _ => details.destination,
                    }),
                    entry: None,
                    tick: tick(label, Some(at), side, cx),
                }),
                taking: taking(error),
            })
            .collect();
        let all = [
            tick("All incoming", None, 0, cx),
            tick("All existing", None, 1, cx),
        ];
        let entries = Self::read_entries(&pairs, cx);
        Self {
            operations,
            job,
            pairs,
            all,
            _ticked: ticked,
            _entries: entries,
        }
    }

    /// What the pictures are made from, a screenful at a time.
    fn read_entries(pairs: &[Pair], cx: &mut Context<Self>) -> Task<()> {
        let paths: Vec<[PathBuf; 2]> = (pairs.iter())
            .map(|pair| [0, 1].map(|side| pair.sides[side].path.clone()))
            .collect();
        let db = cx.try_global::<crate::Desktop>().map(|d| d.mime.clone());
        cx.spawn(async move |this, cx| {
            for (batch, paths) in paths.chunks(BATCH).enumerate() {
                let (paths, db) = (paths.to_vec(), db.clone());
                let read = cx.background_spawn(async move {
                    let read = |path: PathBuf| {
                        let mut entry = xx_core::fs::stat_entry(&path)?;
                        if let Some(db) = &db {
                            db.annotate(&mut entry);
                        }
                        Some(entry)
                    };
                    (paths.into_iter())
                        .map(|paths| paths.map(read))
                        .collect::<Vec<_>>()
                });
                let read = read.await;
                let shown = this.update(cx, |this, cx| {
                    let pairs = this.pairs[batch * BATCH..].iter_mut();
                    for (pair, entries) in pairs.zip(read) {
                        for (side, entry) in pair.sides.iter_mut().zip(entries) {
                            side.entry = entry;
                        }
                    }
                    cx.notify();
                });
                if shown.is_err() {
                    return;
                }
            }
        })
    }

    fn tick(&mut self, pair: Option<usize>, side: usize, on: bool, cx: &mut Context<Self>) {
        match pair {
            Some(pair) => self.pairs[pair].tick(side, on, cx),
            None => {
                for pair in &self.pairs {
                    pair.tick(side, on, cx);
                }
            }
        }
        for side in 0..2 {
            let all = self.pairs.iter().all(|pair| pair.ticks(cx)[side]);
            self.all[side].update(cx, |tick, cx| tick.set_checked(all, cx));
        }
        cx.notify();
    }

    fn choices(&self, cx: &App) -> Vec<ConflictChoice> {
        (self.pairs.iter())
            .filter_map(|pair| {
                let [incoming, existing] = pair.ticks(cx);
                decide(pair.index, incoming, existing, pair.taking.as_ref())
            })
            .collect()
    }

    fn side(&self, side: &Side, other: &Side, p: Palette, cx: &App) -> impl IntoElement + use<> {
        let picture = side.entry.as_ref().and_then(|entry| {
            crate::thumbnails::shows_contents(entry)
                .then(|| crate::thumbnails::get(entry, PICTURE, cx))
                .flatten()
        });
        let glyph = match picture {
            Some(path) => gpui::img(path)
                .size(px(PICTURE))
                .aspect_square()
                .object_fit(gpui::ObjectFit::Contain)
                .into_any_element(),
            None => {
                let folder = side.details.is_some_and(|details| details.size.is_none());
                let kind = side.entry.as_ref().map_or_else(
                    || {
                        let name = side.path.file_name().unwrap_or_default();
                        xx_core::EntryKind::from_name(&name.to_string_lossy(), folder)
                    },
                    |entry| entry.kind,
                );
                let (name, color): (_, Hsla) = kind_icon(kind, p);
                icon(name, 28., color).into_any_element()
            }
        };
        div()
            .flex_1()
            .min_w_0()
            .flex()
            .items_center()
            .gap(px(8.))
            .child(
                div()
                    .size(px(PICTURE))
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(glyph),
            )
            .child(
                div()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(side.tick.clone())
                    .child(
                        div()
                            .truncate()
                            .text_size(px(12.))
                            .text_color(p.text_muted)
                            .child(side.text(other)),
                    ),
            )
    }

    fn row(&self, at: usize, p: Palette, cx: &App) -> impl IntoElement + use<> {
        let pair = &self.pairs[at];
        let [incoming, existing] = &pair.sides;
        let name = existing.path.file_name().unwrap_or_default();
        let name = name.to_string_lossy().into_owned();
        div()
            .id(at)
            .role(Role::Group)
            .aria_label(name.clone())
            .h(px(ROW))
            .w_full()
            .flex()
            .flex_col()
            .justify_center()
            .border_b_1()
            .border_color(p.border)
            .child(
                div()
                    .truncate()
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .child(name),
            )
            .child(
                div()
                    .flex()
                    .gap(px(12.))
                    .child(self.side(incoming, existing, p, cx))
                    .child(self.side(existing, incoming, p, cx)),
            )
    }
}

const BATCH: usize = 32;

impl Render for Compare {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette(cx);
        let count = self.pairs.len();
        let decided = self.choices(cx).len();
        let folders: Vec<String> = [0, 1]
            .map(|side| {
                let folder = self.pairs.first().and_then(|pair| {
                    let folder = pair.sides[side].path.parent()?;
                    Some(folder.to_string_lossy().into_owned())
                });
                format!("in {}", folder.unwrap_or_default())
            })
            .into();
        let column = |side: usize| {
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .child(self.all[side].clone())
                .child(
                    div()
                        .truncate()
                        .text_size(px(12.))
                        .text_color(p.text_muted)
                        .child(folders[side].clone()),
                )
        };
        let status = match count - decided {
            0 => "Every pair has an answer.".to_owned(),
            left => format!(
                "{} left to choose. They will be asked about again.",
                xx_core::format_count(left as u64)
            ),
        };
        div()
            .w(px(640.))
            .max_w_full()
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(div().whitespace_normal().text_color(p.text_muted).child(
                "Tick the ones to keep. With both ticked, the incoming one gets a new name. \
                 Incoming files replace existing ones for good; folders are merged.",
            ))
            .child(div().flex().gap(px(12.)).child(column(0)).child(column(1)))
            .child(
                uniform_list(
                    "conflict-pairs",
                    count,
                    cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
                        range.map(|at| this.row(at, p, cx)).collect::<Vec<_>>()
                    }),
                )
                .h(px(ROW * count.min(5) as f32))
                .border_t_1()
                .border_color(p.border),
            )
            .child(div().text_color(p.text_muted).child(status))
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap(px(8.))
                    .child(
                        Button::new("Cancel")
                            .id(0)
                            .size(Size::Small)
                            .variant(Variant::Outline)
                            .on_click(cx.listener(|this, _, window, cx| {
                                let _ = this
                                    .operations
                                    .update(cx, |ops, cx| ops.close_conflict(window, cx));
                            })),
                    )
                    .child(
                        Button::new("Continue")
                            .id(1)
                            .size(Size::Small)
                            .variant(Variant::Default)
                            .disabled(decided == 0)
                            .on_click(cx.listener(|this, _, window, cx| {
                                let (job, choices) = (this.job, this.choices(cx));
                                let _ = this.operations.update(cx, |ops, cx| {
                                    ops.close_conflict(window, cx);
                                    ops.resume(job, Resolution::Conflicts(choices), cx);
                                });
                            })),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(path: &Path, text: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    /// Ticks become the answers the job already takes, and what has none is asked about again.
    #[gpui::test]
    fn ticks_decide_each_pair(cx: &mut gpui::TestAppContext) {
        let root = tempfile::tempdir().unwrap();
        let root = root.path().canonicalize().unwrap();
        let (src, dst, jobs) = (root.join("src"), root.join("dst"), root.join("jobs"));
        let names = ["a", "b", "c", "d", "folder/in", "mixed"];
        for name in names {
            write(&src.join(name), "incoming");
            if name != "mixed" {
                write(&dst.join(name), "old");
            }
        }
        // A folder where the incoming one is a file: it can't be replaced.
        write(&dst.join("mixed/kept"), "old");
        let paths: Vec<PathBuf> = (["a", "b", "c", "d", "folder", "mixed"].iter())
            .map(|name| src.join(name))
            .collect();
        let mut job = Job::create(&jobs, &paths, &dst, Transfer::Copy, |_| Ok(())).unwrap();
        let outcome = job.run(|_| Ok(())).unwrap();
        let journal = job.path().to_owned();
        drop(job);
        assert_eq!(outcome.errors.len(), 6);

        cx.update(|cx| {
            crate::theme::apply(
                crate::theme::ThemeChoice::Dark,
                gpui::WindowAppearance::Dark,
                cx,
            );
        });
        let compare = cx.update(|cx| {
            cx.new(|cx| Compare::new(gpui::WeakEntity::new_invalid(), 0, &outcome.errors, cx))
        });
        let choices = compare.update(cx, |this, cx| {
            assert!(this.choices(cx).is_empty());
            let text = this.pairs[0].sides[0].text(&this.pairs[0].sides[1]);
            assert!(
                text.starts_with(&format_size(8)) && text.contains("larger"),
                "{text}"
            );
            this.tick(None, 0, true, cx);
            assert!(this.all[0].read(cx).is_checked());
            // "mixed" keeps both of its own accord.
            assert_eq!(this.pairs[5].ticks(cx), [true, true]);
            // a: incoming. b: both. c: existing. d: nothing yet.
            this.tick(Some(1), 1, true, cx);
            this.tick(Some(2), 0, false, cx);
            this.tick(Some(2), 1, true, cx);
            this.tick(Some(3), 0, false, cx);
            assert!(!this.all[0].read(cx).is_checked());
            this.choices(cx)
        });
        assert_eq!(choices.len(), 5);

        let (tx, rx) = async_channel::unbounded();
        let work = Work::Existing {
            journal,
            resolution: Resolution::Conflicts(choices),
            cleanup: After::default(),
        };
        let outcome = run(work, &jobs, true, &JobControl::default(), &tx);
        let outcome = outcome.unwrap().unwrap();
        assert_eq!(outcome.errors.len(), 1, "d is asked about again");
        assert_eq!(outcome.errors[0].destination, dst.join("d"));
        let read = |name: &str| std::fs::read_to_string(dst.join(name)).unwrap();
        assert_eq!(
            [read("a"), read("b"), read("b (2)")],
            ["incoming", "old", "incoming"]
        );
        assert_eq!([read("c"), read("d")], ["old", "old"]);
        assert_eq!([read("mixed/kept"), read("mixed (2)")], ["old", "incoming"]);
        let merges = std::iter::from_fn(|| rx.try_recv().ok())
            .filter(|message| matches!(message, Message::Merge(..)));
        assert_eq!(
            merges.count(),
            1,
            "the folder's contents are a job of their own"
        );
    }

    /// An existing file that changed since it was shown stops the answers, but no folder is
    /// lost: it is asked about again.
    #[test]
    fn a_stale_answer_loses_no_folder() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path().canonicalize().unwrap();
        let (src, dst, jobs) = (root.join("src"), root.join("dst"), root.join("jobs"));
        for name in ["folder/in", "z"] {
            write(&src.join(name), "incoming");
            write(&dst.join(name), "old");
        }
        let paths = [src.join("folder"), src.join("z")];
        let mut job = Job::create(&jobs, &paths, &dst, Transfer::Copy, |_| Ok(())).unwrap();
        let outcome = job.run(|_| Ok(())).unwrap();
        let journal = job.path().to_owned();
        drop(job);
        write(&dst.join("z"), "changed since");
        let choices = outcome.errors.iter().map(|error| taking(error).unwrap());
        let (tx, _rx) = async_channel::unbounded();
        let work = Work::Existing {
            journal: journal.clone(),
            resolution: Resolution::Conflicts(choices.collect()),
            cleanup: After::default(),
        };
        assert!(run(work, &jobs, true, &JobControl::default(), &tx).is_err());
        let again = Job::open(&journal).unwrap().run(|_| Ok(())).unwrap();
        assert_eq!((again.errors.len(), again.skipped), (2, 0));
        assert_eq!(
            std::fs::read_to_string(dst.join("z")).unwrap(),
            "changed since"
        );
    }
}
