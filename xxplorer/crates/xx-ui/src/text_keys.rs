//! The Mac's text editing keys (MAC-A11) in every text field: ⌥ moves by words, ⌘ to either end,
//! ⇧ selects on the way, and the Emacs keys every Mac text field has. They come before the
//! window's shortcuts, so that ⌘⌫ while renaming deletes text and not the file.

use std::cell::RefCell;
use std::ops::Range;

use gpui::{App, EntityId, EntityInputHandler, Global, Keystroke, WeakEntity, Window};
use mkit::text_field::TextField;
use unicode_segmentation::{GraphemeCursor, UnicodeSegmentation};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Motion {
    Left,
    Right,
    WordLeft,
    WordRight,
    Start,
    End,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Command {
    Move(Motion),
    /// The same, with the other end staying where it is.
    Select(Motion),
    Delete(Motion),
    /// ⌃K: deletes to the end and keeps it for ⌃Y.
    Kill,
    Yank,
    Transpose,
}

/// What `key` does in a text field. `alone`: nothing around the field wants ↑ and ↓.
fn command(key: &Keystroke, alone: bool) -> Option<Command> {
    use Motion::*;
    let m = key.modifiers;
    if m.function {
        return None;
    }
    let held = (m.platform, m.alt, m.control);
    let motion = match (key.key.as_str(), held) {
        ("left", (false, false, false)) => Left,
        ("right", (false, false, false)) => Right,
        ("left", (false, true, false)) => WordLeft,
        ("right", (false, true, false)) => WordRight,
        ("left", (true, false, false)) | ("home", (false, false, false)) => Start,
        ("right", (true, false, false)) | ("end", (false, false, false)) => End,
        ("b", (false, false, true)) => Left,
        ("f", (false, false, true)) => Right,
        ("b", (false, true, true)) => WordLeft,
        ("f", (false, true, true)) => WordRight,
        ("a", (false, false, true)) => Start,
        ("e", (false, false, true)) => End,
        ("up", (false, false, false) | (true, false, false)) if alone => Start,
        ("down", (false, false, false) | (true, false, false)) if alone => End,
        _ => {
            return Some(match (key.key.as_str(), held) {
                ("backspace", (false, false, _)) => Command::Delete(Left),
                ("backspace", (false, true, false)) => Command::Delete(WordLeft),
                ("backspace", (true, false, false)) => Command::Delete(Start),
                ("delete", (false, false, false)) => Command::Delete(Right),
                ("delete", (false, true, false)) => Command::Delete(WordRight),
                ("delete", (true, false, false)) => Command::Delete(End),
                _ if m.shift => return None,
                ("h", (false, false, true)) => Command::Delete(Left),
                ("d", (false, false, true)) => Command::Delete(Right),
                ("k", (false, false, true)) => Command::Kill,
                ("y", (false, false, true)) => Command::Yank,
                ("t", (false, false, true)) => Command::Transpose,
                _ => return None,
            });
        }
    };
    Some(if m.shift {
        Command::Select(motion)
    } else {
        Command::Move(motion)
    })
}

/// The byte `motion` leads to from `at`. What looks like one character counts as one.
fn target(text: &str, at: usize, motion: Motion) -> usize {
    let word = |part: &str| part.starts_with(|c: char| c.is_alphanumeric() || c == '_');
    match motion {
        Motion::Start => 0,
        Motion::End => text.len(),
        Motion::Left => GraphemeCursor::new(at, text.len(), true)
            .prev_boundary(text, 0)
            .ok()
            .flatten()
            .unwrap_or(0),
        Motion::Right => GraphemeCursor::new(at, text.len(), true)
            .next_boundary(text, 0)
            .ok()
            .flatten()
            .unwrap_or(text.len()),
        Motion::WordRight => {
            let mut inside = false;
            for (offset, part) in text[at..].grapheme_indices(true) {
                if inside && !word(part) {
                    return at + offset;
                }
                inside |= word(part);
            }
            text.len()
        }
        Motion::WordLeft => {
            let mut inside = false;
            for (offset, part) in text[..at].grapheme_indices(true).rev() {
                if inside && !word(part) {
                    return offset + part.len();
                }
                inside |= word(part);
            }
            0
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Edit {
    /// The end that stays, and the end that moves.
    Select(usize, usize),
    Replace(Range<usize>, String),
}

/// `anchor` and `at` are the ends of the selection; typing goes on at `at`.
fn edit(text: &str, anchor: usize, at: usize, command: Command) -> Option<Edit> {
    let selected = anchor.min(at)..anchor.max(at);
    Some(match command {
        // Only a step leaves a selection at its edge.
        Command::Move(Motion::Left) if !selected.is_empty() => {
            Edit::Select(selected.start, selected.start)
        }
        Command::Move(Motion::Right) if !selected.is_empty() => {
            Edit::Select(selected.end, selected.end)
        }
        Command::Move(motion) => {
            let to = target(text, at, motion);
            Edit::Select(to, to)
        }
        Command::Select(motion) => Edit::Select(anchor, target(text, at, motion)),
        Command::Delete(_) | Command::Kill if !selected.is_empty() => {
            Edit::Replace(selected, String::new())
        }
        Command::Delete(motion) => {
            let to = target(text, at, motion);
            Edit::Replace(at.min(to)..at.max(to), String::new())
        }
        Command::Kill => Edit::Replace(at..text.len(), String::new()),
        Command::Transpose => {
            // At the end, the two characters before it.
            let end = target(text, at, Motion::Right);
            let middle = target(text, end, Motion::Left);
            let start = target(text, middle, Motion::Left);
            if !selected.is_empty() || start == middle {
                return None;
            }
            let swapped = [&text[middle..end], &text[start..middle]].concat();
            Edit::Replace(start..end, swapped)
        }
        // Needs what was killed.
        Command::Yank => return None,
    })
}

#[derive(Default)]
struct Fields {
    all: Vec<WeakEntity<TextField>>,
    /// The last selection made here, in bytes: which field, the end that stays and the other.
    /// The field itself only knows the range.
    last: Option<(EntityId, usize, usize)>,
    /// What ⌃K took, and from which field: ⌃Y gives it to that one alone, as it may have been
    /// a password.
    killed: Option<(EntityId, String)>,
}

#[derive(Default)]
struct Shared(RefCell<Fields>);
impl Global for Shared {}

/// Watch over every text field. For the Mac; elsewhere fields keep their usual keys.
pub fn init(cx: &mut App) {
    cx.set_global(Shared::default());
    cx.observe_new::<TextField>(|_, _, cx| {
        let field = cx.weak_entity();
        let all = &mut cx.global::<Shared>().0.borrow_mut().all;
        all.retain(|field| field.upgrade().is_some());
        all.push(field);
    })
    .detach();
    cx.intercept_keystrokes(|event, window, cx| {
        let stack = &event.context_stack;
        // Most keys are pressed in the file list.
        if !stack
            .last()
            .is_some_and(|context| context.contains("TextField"))
        {
            return;
        }
        let alone = stack.iter().any(|context| context.contains("InlineRename"));
        if let Some(command) = command(&event.keystroke, alone)
            && run(command, window, cx)
        {
            cx.stop_propagation();
        }
    })
    .detach();
}

/// Returns false if no field took it.
fn run(command: Command, window: &mut Window, cx: &mut App) -> bool {
    let fields = std::mem::take(&mut *cx.global::<Shared>().0.borrow_mut());
    let focused = (fields.all.iter())
        .filter_map(|field| field.upgrade())
        .find(|field| {
            (field.read(cx).focus_handle_for_demo()).is_some_and(|handle| handle.is_focused(window))
        });
    let Fields {
        all,
        mut last,
        mut killed,
    } = fields;
    let mut done = false;
    // An input method that is composing has the keys to itself.
    if let Some(field) = focused.filter(|field| field.read(cx).marked_utf16().is_none()) {
        let id = field.entity_id();
        let text = field.read(cx).text().to_owned();
        let selection = field.read(cx).selection_utf16();
        let (start, end) = (
            byte(&text, selection.range.start),
            byte(&text, selection.range.end),
        );
        let (anchor, at) = match last {
            Some((of, anchor, at))
                if of == id && (anchor.min(at), anchor.max(at)) == (start, end) =>
            {
                (anchor, at)
            }
            _ if selection.reversed => (end, start),
            _ => (start, end),
        };
        let edit = match (command, &killed) {
            (Command::Yank, Some((of, text))) if *of == id => {
                Some(Edit::Replace(start..end, text.clone()))
            }
            _ => edit(&text, anchor, at, command),
        };
        field.update(cx, |field, cx| match edit {
            Some(Edit::Select(anchor, at)) => {
                let range = anchor.min(at)..anchor.max(at);
                field.select_utf16(utf16(&text, range.start)..utf16(&text, range.end));
                last = Some((id, anchor, at));
                cx.notify();
            }
            Some(Edit::Replace(range, new)) if !range.is_empty() || !new.is_empty() => {
                if command == Command::Kill {
                    killed = Some((id, text[range.clone()].to_owned()));
                }
                let range = utf16(&text, range.start)..utf16(&text, range.end);
                field.replace_text_in_range(Some(range), &new, window, cx);
                last = None;
            }
            // Nothing to delete or swap: still not a shortcut of the window's.
            _ => {}
        });
        done = true;
    }
    *cx.global::<Shared>().0.borrow_mut() = Fields { all, last, killed };
    done
}

fn utf16(text: &str, byte: usize) -> usize {
    text[..byte].encode_utf16().count()
}

fn byte(text: &str, utf16: usize) -> usize {
    let mut units = 0;
    for (byte, c) in text.char_indices() {
        if units >= utf16 {
            return byte;
        }
        units += c.len_utf16();
    }
    text.len()
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{AppContext, Focusable, TestAppContext};

    fn press(text: &str, anchor: usize, at: usize, keys: &str) -> Option<Edit> {
        let command = command(&Keystroke::parse(keys).unwrap(), false)?;
        edit(text, anchor, at, command)
    }

    #[test]
    fn option_goes_by_words() {
        let name = "Holiday photos_2.old.jpeg";
        let at = |keys, from| match press(name, from, from, keys) {
            Some(Edit::Select(_, at)) => &name[..at],
            other => panic!("{other:?}"),
        };
        assert_eq!(at("alt-right", 0), "Holiday");
        assert_eq!(at("alt-right", 7), "Holiday photos_2");
        assert_eq!(at("alt-left", name.len()), "Holiday photos_2.old.");
        assert_eq!(at("alt-left", 8), "");
        assert_eq!(at("cmd-right", 3), name);
        assert_eq!(at("ctrl-a", 3), "");
    }

    #[test]
    fn what_looks_like_one_character_is_one() {
        // A family, and an é in two parts as old Mac disks store it.
        for one in ["👨‍👩‍👧", "e\u{301}"] {
            let text = format!("a{one}b");
            let after = 1 + one.len();
            assert_eq!(press(&text, after, after, "left"), Some(Edit::Select(1, 1)));
            assert_eq!(
                press(&text, after, after, "backspace"),
                Some(Edit::Replace(1..after, String::new()))
            );
        }
    }

    #[test]
    fn keys_of_others_are_left_alone() {
        for keys in [
            "a", "alt-e", "cmd-z", "enter", "escape", "tab", "up", "down", "cmd-d",
        ] {
            assert_eq!(
                command(&Keystroke::parse(keys).unwrap(), false),
                None,
                "{keys}"
            );
        }
        let up = Keystroke::parse("up").unwrap();
        assert_eq!(command(&up, true), Some(Command::Move(Motion::Start)));
    }

    /// Through a real field in a window, with a shortcut of the window's on the same keys.
    #[gpui::test]
    fn a_field_gets_its_keys_before_the_window(cx: &mut TestAppContext) {
        struct Holder(gpui::Entity<TextField>);
        impl gpui::Render for Holder {
            fn render(
                &mut self,
                _: &mut Window,
                _: &mut gpui::Context<Self>,
            ) -> impl gpui::IntoElement {
                use gpui::ParentElement;
                gpui::div().child(self.0.clone())
            }
        }
        cx.update(|cx| {
            crate::theme::apply(
                crate::theme::ThemeChoice::Dark,
                gpui::WindowAppearance::Dark,
                cx,
            );
            init(cx);
        });
        let (holder, cx) = cx.add_window_view(|window, cx| {
            let field = cx.new(|cx| {
                let mut field = TextField::new(cx);
                field.set_value("one two three", cx);
                field
            });
            window.focus(&field.focus_handle(cx), cx);
            Holder(field)
        });
        cx.run_until_parked();
        let field = cx.read(|cx| holder.read(cx).0.clone());
        let state = |cx: &mut gpui::VisualTestContext| {
            cx.read(|cx| {
                let field = field.read(cx);
                (field.text().to_owned(), field.selection_utf16().range)
            })
        };
        cx.simulate_keystrokes("shift-alt-left shift-left");
        assert_eq!(state(cx), ("one two three".into(), 7..13));
        // Back again: the end that moved is the one that moves.
        cx.simulate_keystrokes("shift-right");
        assert_eq!(state(cx), ("one two three".into(), 8..13));
        cx.simulate_keystrokes("cmd-backspace");
        assert_eq!(state(cx), ("one two ".into(), 8..8));
        cx.simulate_keystrokes("alt-left ctrl-k");
        assert_eq!(state(cx), ("one ".into(), 4..4));
        cx.simulate_keystrokes("ctrl-a ctrl-y");
        assert_eq!(state(cx), ("two one ".into(), 4..4));
        cx.simulate_keystrokes("cmd-backspace ctrl-t");
        assert_eq!(state(cx).0, "one ", "nothing to swap with at the start");
        cx.simulate_keystrokes("right ctrl-t");
        assert_eq!(state(cx).0, "noe ");
    }
}
