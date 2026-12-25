//! Finder's ways to rename several items at once (MAC-S13). Names stay bytes throughout.

use std::ffi::{OsStr, OsString};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    Before,
    After,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Counting {
    /// 1, 2, 3
    Index,
    /// 00001, 00002
    Counter,
    /// The day each was made.
    Date,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Batch {
    /// Everywhere in the name, its extension too.
    Replace { from: OsString, to: OsString },
    /// Beside the name, in front of its extension.
    Add { text: OsString, place: Place },
    /// A new name with a number or a date; the extension stays.
    Format {
        name: OsString,
        counting: Counting,
        place: Place,
        start: u64,
    },
}

/// One item as it is called now.
#[derive(Clone, Debug)]
pub struct Item {
    pub name: OsString,
    pub folder: bool,
    /// `2026-12-14`, for [`Counting::Date`].
    pub date: String,
}

/// The name without its extension, and the extension with its dot.
fn parts(item: &Item) -> (&[u8], &[u8]) {
    let name = item.name.as_encoded_bytes();
    // Folders are called whatever they are called, but packages have extensions too.
    let dot = (name.iter().rposition(|byte| *byte == b'.')).filter(|at| *at > 0);
    match dot {
        Some(at)
            if !name[at..].contains(&b' ')
                && at + 1 < name.len()
                && (!item.folder || name[at + 1..].iter().all(u8::is_ascii_alphabetic)) =>
        {
            name.split_at(at)
        }
        _ => (name, b""),
    }
}

impl Batch {
    /// What each item would be called, in the same order.
    pub fn names(&self, items: &[Item]) -> Vec<OsString> {
        let mut days: std::collections::HashMap<&str, u64> = Default::default();
        (items.iter().enumerate())
            .map(|(i, item)| match self {
                Batch::Replace { from, to } => replace(&item.name, from, to),
                Batch::Add { text, place } => {
                    let (stem, extension) = parts(item);
                    let parts = match place {
                        Place::Before => [text.as_encoded_bytes(), stem, extension],
                        Place::After => [stem, text.as_encoded_bytes(), extension],
                    };
                    join(parts)
                }
                Batch::Format {
                    name,
                    counting,
                    place,
                    start,
                } => {
                    let number = start.saturating_add(i as u64);
                    let mark = match counting {
                        Counting::Index => number.to_string(),
                        Counting::Counter => format!("{number:05}"),
                        Counting::Date => {
                            // Two from one day can't have one name.
                            let seen = days.entry(&item.date).or_default();
                            *seen += 1;
                            match *seen {
                                1 => item.date.clone(),
                                n => format!("{} {n}", item.date),
                            }
                        }
                    };
                    let gap: &[u8] = match counting {
                        Counting::Date if !name.is_empty() => b" ",
                        _ => b"",
                    };
                    let (name, mark) = (name.as_encoded_bytes(), mark.as_bytes());
                    let (_, extension) = parts(item);
                    let parts = match place {
                        Place::Before => [mark, gap, name, extension],
                        Place::After => [name, gap, mark, extension],
                    };
                    join(parts)
                }
            })
            .collect()
    }
}

fn replace(name: &OsStr, from: &OsStr, to: &OsStr) -> OsString {
    if from.is_empty() {
        return name.to_owned();
    }
    #[cfg(windows)]
    let Some(from) = from.to_str() else {
        // Half of a character could be found inside another one.
        return name.to_owned();
    };
    #[cfg(windows)]
    let from = OsStr::new(from);
    let (mut name, from) = (name.as_encoded_bytes(), from.as_encoded_bytes());
    let mut result = Vec::new();
    while let Some(at) = name.windows(from.len()).position(|bytes| bytes == from) {
        result.push(&name[..at]);
        result.push(to.as_encoded_bytes());
        name = &name[at + from.len()..];
    }
    result.push(name);
    join(result)
}

/// One name from parts of names, which end only beside a dot or a piece of text.
#[cfg(unix)]
fn join<'a>(parts: impl IntoIterator<Item = &'a [u8]>) -> OsString {
    use std::os::unix::ffi::OsStringExt;
    OsString::from_vec(parts.into_iter().flatten().copied().collect())
}

#[cfg(windows)]
fn join<'a>(parts: impl IntoIterator<Item = &'a [u8]>) -> OsString {
    let mut name = OsString::new();
    for part in parts {
        // SAFETY: every part is a whole `OsStr`'s bytes, or was cut from one right before or
        // after a dot or a piece of valid text, where `OsStr` allows it.
        name.push(unsafe { OsStr::from_encoded_bytes_unchecked(part) });
    }
    name
}

#[cfg(test)]
mod tests {
    use super::*;

    fn items(names: &[&str]) -> Vec<Item> {
        (names.iter())
            .map(|name| Item {
                name: name.into(),
                folder: !name.contains('.') || name.ends_with('/'),
                date: "2026-12-14".into(),
            })
            .collect()
    }

    #[test]
    fn replaces_everywhere_and_leaves_the_rest() {
        let batch = Batch::Replace {
            from: "IMG".into(),
            to: "Trip".into(),
        };
        let names = batch.names(&items(&["IMG_1 IMG.jpg", "other.txt"]));
        assert_eq!(names, ["Trip_1 Trip.jpg", "other.txt"]);
        let nothing = Batch::Replace {
            from: "".into(),
            to: "x".into(),
        };
        assert_eq!(nothing.names(&items(&["a.txt"])), ["a.txt"]);
        // A name that isn't UTF-8 keeps its bytes.
        #[cfg(unix)]
        let odd = |stem: &str| {
            use std::os::unix::ffi::OsStringExt;
            OsString::from_vec([stem.as_bytes(), b"\xff.jpg"].concat())
        };
        #[cfg(windows)]
        let odd = |stem: &str| {
            use std::os::windows::ffi::OsStringExt;
            let mut name = OsString::from(stem);
            name.push(OsString::from_wide(&[0xd800, 0x2e, 0x6a, 0x70, 0x67]));
            name
        };
        let item = Item {
            name: odd("IMG"),
            folder: false,
            date: String::new(),
        };
        assert_eq!(batch.names(&[item]), [odd("Trip")]);
    }

    #[test]
    fn adds_text_in_front_of_the_extension() {
        let add = |place| Batch::Add {
            text: " old".into(),
            place,
        };
        let all = items(&[
            "a.tar.gz",
            ".profile",
            "Folder",
            "Dr. No",
            "v1. final copy.txt",
        ]);
        assert_eq!(
            add(Place::After).names(&all),
            [
                "a.tar old.gz",
                ".profile old",
                "Folder old",
                "Dr. No old",
                "v1. final copy old.txt"
            ]
        );
        assert_eq!(add(Place::Before).names(&all)[0], " olda.tar.gz");
        let folder = |name: &str| Item {
            name: name.into(),
            folder: true,
            date: String::new(),
        };
        let names = add(Place::After).names(&[folder("Tool.app"), folder("release 1.2")]);
        assert_eq!(names, ["Tool old.app", "release 1.2 old"]);
    }

    #[test]
    fn numbers_and_dates() {
        let all = items(&["x.jpg", "y.png", "Folder"]);
        let format = |counting, place| Batch::Format {
            name: "Trip".into(),
            counting,
            place,
            start: 9,
        };
        assert_eq!(
            format(Counting::Index, Place::After).names(&all),
            ["Trip9.jpg", "Trip10.png", "Trip11"]
        );
        assert_eq!(
            format(Counting::Counter, Place::Before).names(&all),
            ["00009Trip.jpg", "00010Trip.png", "00011Trip"]
        );
        assert_eq!(
            format(Counting::Date, Place::After).names(&all),
            [
                "Trip 2026-12-14.jpg",
                "Trip 2026-12-14 2.png",
                "Trip 2026-12-14 3"
            ]
        );
    }
}
