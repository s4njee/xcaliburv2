//! The names a ZIP or 7z archive really has, on macOS.
//!
//! libarchive decomposes the Unicode names it converts there: "é" comes back as "e" and an
//! accent. That is another name to everything that compares bytes, so look up the stored
//! spelling in the archive's own directory.

use super::source::{Cursor, FileSource, Identity, Source};
use super::store::{Builder, flag};
use super::{sevenzip, zip};
use std::collections::{HashMap, VecDeque};
use std::fs::File;
use std::sync::Arc;
use unicode_normalization::UnicodeNormalization;

/// Stored names by their decomposed form, read when the first name needs them.
#[derive(Default)]
pub(crate) struct ExactNames(Option<HashMap<String, VecDeque<String>>>);

impl ExactNames {
    /// The stored spelling of `name`, which libarchive returned, or `None` to keep `name`.
    /// Members whose names differ only in composition are taken in the archive's order.
    pub fn stored(
        &mut self,
        name: &[u8],
        read: impl FnOnce() -> Option<Vec<String>>,
    ) -> Option<String> {
        if name.is_ascii() {
            return None;
        }
        let name = std::str::from_utf8(name).ok()?;
        let names = self.0.get_or_insert_with(|| {
            let mut names = HashMap::<_, VecDeque<_>>::new();
            for name in read().unwrap_or_default() {
                let name = name.trim_end_matches('/');
                if !name.is_ascii() {
                    names
                        .entry(name.nfd().collect())
                        .or_default()
                        .push_back(name.to_owned());
                }
            }
            names
        });
        let bare = name.trim_end_matches('/');
        let spellings = names.get_mut(&bare.nfd().collect::<String>())?;
        let stored = if spellings.len() > 1 {
            spellings.pop_front()?
        } else {
            spellings.front()?.clone()
        };
        Some(stored + &name[bare.len()..])
    }
}

/// The names in a ZIP that are marked UTF-8. libarchive leaves the others alone.
pub(crate) fn zip_names(file: &File) -> Option<Vec<String>> {
    // Read by position: libarchive is reading through the same open file.
    let source: Arc<dyn Source> = Arc::new(FileSource {
        file: file.try_clone().ok()?,
        identity: Identity::of(file).ok()?,
    });
    let len = source.len();
    let mut builder = Builder::default();
    zip::scan(&mut Cursor::whole(source), len, &mut builder, |_| {}).ok()?;
    let store = builder.finish();
    Some(
        store
            .records
            .iter()
            .filter(|record| record.has(flag::UTF8))
            .filter_map(|record| String::from_utf8(store.name(record).to_vec()).ok())
            .collect(),
    )
}

pub(crate) fn seven_zip_names(source: &dyn Source) -> Option<Vec<String>> {
    sevenzip::names(source)
}

pub(crate) fn seven_zip_file_names(file: &File) -> Option<Vec<String>> {
    seven_zip_names(&FileSource {
        file: file.try_clone().ok()?,
        identity: Identity::of(file).ok()?,
    })
}
