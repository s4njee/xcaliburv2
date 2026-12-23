//! The names a ZIP or 7z archive really has.
//!
//! libarchive normalizes the Unicode names it converts: "é" comes back as "e" and an accent on
//! macOS, and "e" and an accent as "é" elsewhere. That is another name to everything that
//! compares bytes, so look up the stored spelling in the archive's own directory.

use super::source::{Cursor, FileSource, Identity, Source};
use super::store::{Builder, Store};
use super::{protected_7z, scan, sevenzip, zip};
use std::collections::{HashMap, VecDeque};
use std::fs::File;
use std::sync::Arc;
use unicode_normalization::UnicodeNormalization;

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

/// Looks up what libarchive returned. It reads each list when the first name needs it.
#[derive(Default)]
pub(crate) struct ExactNames {
    names: Option<Spellings>,
    links: Option<Spellings>,
}

impl ExactNames {
    /// The stored spelling of a member's name, or `None` to keep `name`.
    pub fn name(
        &mut self,
        name: &[u8],
        read: impl FnOnce() -> Option<Vec<String>>,
    ) -> Option<String> {
        Self::stored(&mut self.names, name, read)
    }

    /// The stored spelling of a symlink's target, or `None` to keep `target`.
    pub fn link(
        &mut self,
        target: &[u8],
        read: impl FnOnce() -> Option<Vec<String>>,
    ) -> Option<String> {
        Self::stored(&mut self.links, target, read)
    }

    fn stored(
        list: &mut Option<Spellings>,
        name: &[u8],
        read: impl FnOnce() -> Option<Vec<String>>,
    ) -> Option<String> {
        if name.is_ascii() {
            return None;
        }
        list.get_or_insert_with(|| Spellings::new(read().unwrap_or_default()))
            .take(std::str::from_utf8(name).ok()?)
    }
}

fn source(file: &File) -> Option<FileSource> {
    // It reads by position: libarchive is reading through the same open file.
    Some(FileSource {
        file: file.try_clone().ok()?,
        identity: Identity::of(file).ok()?,
    })
}

fn utf8(bytes: &[u8]) -> Option<String> {
    String::from_utf8(bytes.to_vec()).ok()
}

/// The directory of a ZIP, in the order of the members' data, as libarchive reads them.
fn zip_store(source: &Arc<dyn Source>) -> Option<Store> {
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
    store.records.sort_by_key(|record| record.header);
    Some(store)
}

pub(crate) fn zip_names(file: &File) -> Option<Vec<String>> {
    let store = zip_store(&(Arc::new(source(file)?) as _))?;
    let names = store.records.iter().map(|record| store.name(record));
    Some(names.filter_map(utf8).collect())
}

pub(crate) fn zip_links(file: &File) -> Option<Vec<String>> {
    let source: Arc<dyn Source> = Arc::new(source(file)?);
    let mut store = zip_store(&source)?;
    // A damaged link is reported when libarchive gets to it.
    let _ = scan::zip_links(&mut store, &source);
    let links = store.records.iter().filter_map(|record| store.link(record));
    Some(links.filter_map(utf8).collect())
}

pub(crate) fn seven_zip_names(source: &dyn Source) -> Option<Vec<String>> {
    sevenzip::names(source)
}

pub(crate) fn seven_zip_links(source: &dyn Source) -> Option<Vec<String>> {
    let links = protected_7z::links(source).ok()?;
    Some(links.iter().filter_map(|link| utf8(link)).collect())
}

pub(crate) fn seven_zip_file_names(file: &File) -> Option<Vec<String>> {
    seven_zip_names(&source(file)?)
}

pub(crate) fn seven_zip_file_links(file: &File) -> Option<Vec<String>> {
    seven_zip_links(&source(file)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::job::{Create, Engine, Request};

    #[test]
    fn links_are_read_as_the_archive_stores_them() {
        // Not every libarchive changes link targets, so check the lists themselves.
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("s");
        std::fs::create_dir(&root).unwrap();
        for (name, target) in [("a", "caf\u{e9}"), ("c", "nai\u{308}ve"), ("d", "plain")] {
            std::os::unix::fs::symlink(target, root.join(name)).unwrap();
        }
        std::fs::write(root.join("b"), "between the links").unwrap();
        std::fs::write(root.join("empty"), "").unwrap();
        for (format, read) in [
            (crate::archive::Format::Zip, zip_links as fn(&File) -> _),
            (crate::archive::Format::SevenZip, seven_zip_file_links),
        ] {
            let archive = temp.path().join(format!("{format:?}"));
            Engine::new()
                .run(Request::Create(Create {
                    archive: archive.clone(),
                    sources: vec![root.clone()],
                    format: Some(format),
                    level: None,
                    overwrite: false,
                }))
                .into_outcome()
                .unwrap();
            let mut links: Vec<String> = read(&File::open(&archive).unwrap()).unwrap();
            links.sort();
            assert_eq!(links, ["caf\u{e9}", "nai\u{308}ve", "plain"], "{format:?}");
        }
    }
}
