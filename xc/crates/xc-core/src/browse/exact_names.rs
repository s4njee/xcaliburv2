//! The names a ZIP or 7z archive really has.
//!
//! libarchive normalizes the Unicode names it converts: "é" comes back as "e" and an accent on
//! macOS, and "e" and an accent as "é" elsewhere. That is another name to everything that
//! compares bytes, so look up the stored spelling in the archive's own directory.

use super::source::{Cursor, FileSource, Identity, Source};
use super::store::{Builder, flag};
use super::{scan, sevenzip, zip};
use std::collections::{HashMap, VecDeque};
use std::fs::File;
use std::sync::Arc;
use unicode_normalization::UnicodeNormalization;

/// An archive's own names and link targets, in the order libarchive gives the members.
#[derive(Default)]
pub(crate) struct Directory {
    names: Vec<String>,
    links: Vec<String>,
}

/// Stored spellings by their decomposed form.
struct Spellings(HashMap<String, VecDeque<String>>);

impl Spellings {
    fn new(stored: Vec<String>) -> Self {
        let mut spellings = HashMap::<_, VecDeque<_>>::new();
        for stored in stored {
            let bare = stored.trim_end_matches('/');
            if !bare.is_ascii() {
                spellings
                    .entry(bare.nfd().collect())
                    .or_default()
                    .push_back(bare.to_owned());
            }
        }
        Self(spellings)
    }

    /// Those that differ only in composition are taken in the archive's order.
    fn take(&mut self, name: &str) -> Option<String> {
        let bare = name.trim_end_matches('/');
        let spellings = self.0.get_mut(&bare.nfd().collect::<String>())?;
        let stored = if spellings.len() > 1 {
            spellings.pop_front()?
        } else {
            spellings.front()?.clone()
        };
        Some(stored + &name[bare.len()..])
    }
}

/// Looks up what libarchive returned. It reads the directory when the first name needs it.
#[derive(Default)]
pub(crate) struct ExactNames(Option<(Spellings, Spellings)>);

impl ExactNames {
    fn directory(
        &mut self,
        read: impl FnOnce() -> Option<Directory>,
    ) -> &mut (Spellings, Spellings) {
        self.0.get_or_insert_with(|| {
            let directory = read().unwrap_or_default();
            (
                Spellings::new(directory.names),
                Spellings::new(directory.links),
            )
        })
    }

    /// The stored spelling of a member's name, or `None` to keep `name`.
    pub fn name(
        &mut self,
        name: &[u8],
        read: impl FnOnce() -> Option<Directory>,
    ) -> Option<String> {
        if name.is_ascii() {
            return None;
        }
        self.directory(read).0.take(std::str::from_utf8(name).ok()?)
    }

    /// The stored spelling of a symlink's target, or `None` to keep `target`.
    pub fn link(
        &mut self,
        target: &[u8],
        read: impl FnOnce() -> Option<Directory>,
    ) -> Option<String> {
        if target.is_ascii() {
            return None;
        }
        self.directory(read)
            .1
            .take(std::str::from_utf8(target).ok()?)
    }
}

/// What a ZIP marks as UTF-8. libarchive leaves the rest alone.
pub(crate) fn zip_directory(file: &File) -> Option<Directory> {
    // Read by position: libarchive is reading through the same open file.
    let source: Arc<dyn Source> = Arc::new(FileSource {
        file: file.try_clone().ok()?,
        identity: Identity::of(file).ok()?,
    });
    let len = source.len();
    let mut builder = Builder::default();
    zip::scan(
        &mut Cursor::whole(source.clone()),
        len,
        &mut builder,
        |_| {},
    )
    .ok()?;
    let mut store = builder.finish();
    // A damaged link is reported when libarchive gets to it.
    let _ = scan::zip_links(&mut store, &source);
    let mut records: Vec<_> = store
        .records
        .iter()
        .filter(|record| record.has(flag::UTF8))
        .collect();
    records.sort_by_key(|record| record.header);
    let text = |bytes: &[u8]| String::from_utf8(bytes.to_vec()).ok();
    Some(Directory {
        names: records
            .iter()
            .filter_map(|record| text(store.name(record)))
            .collect(),
        links: records
            .iter()
            .filter_map(|record| text(store.link(record)?))
            .collect(),
    })
}

/// The names in a 7z archive. libarchive gives its link targets as they are.
pub(crate) fn seven_zip_directory(source: &dyn Source) -> Option<Directory> {
    Some(Directory {
        names: sevenzip::names(source)?,
        links: Vec::new(),
    })
}

pub(crate) fn seven_zip_file_directory(file: &File) -> Option<Directory> {
    seven_zip_directory(&FileSource {
        file: file.try_clone().ok()?,
        identity: Identity::of(file).ok()?,
    })
}
