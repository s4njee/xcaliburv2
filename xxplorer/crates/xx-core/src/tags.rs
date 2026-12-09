//! File tags (plan §6.9): the `user.xdg.tags` extended attribute, a comma-separated list, exactly
//! as Dolphin and Baloo store it, so tags round-trip between the apps.

use std::collections::BTreeSet;
use std::io;
use std::path::{Path, PathBuf};

use toml_edit::{Array, ArrayOfTables, DocumentMut, Item, Table, value};

use rustix::fs::XattrFlags;
use rustix::io::Errno;

pub const XATTR: &str = "user.xdg.tags";

/// Parse the attribute's value: comma-separated, whitespace around each tag trimmed, empty
/// entries and repeats (ignoring case) dropped, order kept.
pub fn parse(value: &[u8]) -> Vec<String> {
    let mut tags: Vec<String> = Vec::new();
    for tag in String::from_utf8_lossy(value).split(',') {
        let tag = tag.trim();
        if !tag.is_empty() && !tags.iter().any(|have| have.eq_ignore_ascii_case(tag)) {
            tags.push(tag.to_owned());
        }
    }
    tags
}

/// The attribute's value for `tags`. Commas can't be part of a tag, so they are dropped.
pub fn format(tags: &[String]) -> String {
    let tags: Vec<String> = tags
        .iter()
        .map(|tag| tag.replace(',', "").trim().to_owned())
        .filter(|tag| !tag.is_empty())
        .collect();
    tags.join(",")
}

/// A file's tags; none if it has no attribute or the filesystem keeps none.
pub fn read(path: &Path) -> Vec<String> {
    let mut buf = vec![0u8; 256];
    loop {
        match rustix::fs::getxattr(path, XATTR, &mut buf[..]) {
            Ok(len) => return parse(&buf[..len]),
            Err(Errno::RANGE) if buf.len() < 64 * 1024 => buf.resize(buf.len() * 4, 0),
            Err(_) => return Vec::new(),
        }
    }
}

/// Replace a file's tags; no tags removes the attribute.
pub fn write(path: &Path, tags: &[String]) -> io::Result<()> {
    let value = format(tags);
    if value.is_empty() {
        return match rustix::fs::removexattr(path, XATTR) {
            Ok(()) | Err(Errno::NODATA) => Ok(()),
            Err(err) => Err(err.into()),
        };
    }
    rustix::fs::setxattr(path, XATTR, value.as_bytes(), XattrFlags::empty()).map_err(Into::into)
}

/// The tags xxplorer knows (plan §6.9): each tag's colour slot and the files xxplorer tagged,
/// or found tagged. It is a reverse index for the sidebar, not the source of truth; the
/// attribute is. Kept in `$XDG_DATA_HOME/xxplorer/tags.toml`.
#[derive(Clone, Debug, Default)]
pub struct TagStore {
    file: PathBuf,
    pub tags: Vec<KnownTag>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KnownTag {
    pub name: String,
    /// An index into the UI's tag palette, assigned in order of creation.
    pub colour: usize,
    pub paths: BTreeSet<PathBuf>,
}

impl TagStore {
    pub fn load(file: PathBuf) -> Self {
        let tags = std::fs::read_to_string(&file)
            .ok()
            .and_then(|text| text.parse::<DocumentMut>().ok())
            .map(|doc| parse_store(&doc))
            .unwrap_or_default();
        Self { file, tags }
    }

    pub fn find(&self, name: &str) -> Option<&KnownTag> {
        self.tags
            .iter()
            .find(|tag| tag.name.eq_ignore_ascii_case(name))
    }

    /// Record that `path` now has (`has`) or no longer has `name`. A new tag gets the next
    /// colour. Returns whether anything changed.
    pub fn note(&mut self, path: &Path, name: &str, has: bool) -> bool {
        let next = self
            .tags
            .iter()
            .map(|tag| tag.colour + 1)
            .max()
            .unwrap_or(0);
        let tag = match self
            .tags
            .iter_mut()
            .position(|tag| tag.name.eq_ignore_ascii_case(name))
        {
            Some(i) => &mut self.tags[i],
            None if has => {
                self.tags.push(KnownTag {
                    name: name.to_owned(),
                    colour: next,
                    paths: BTreeSet::new(),
                });
                self.tags.last_mut().expect("just pushed")
            }
            None => return false,
        };
        if has {
            tag.paths.insert(path.to_owned())
        } else {
            tag.paths.remove(path)
        }
    }

    /// Forget a tag (its files keep their attribute).
    pub fn forget(&mut self, name: &str) {
        self.tags.retain(|tag| !tag.name.eq_ignore_ascii_case(name));
    }

    pub fn save(&self) -> io::Result<()> {
        if let Some(dir) = self.file.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let tmp = self.file.with_extension("toml.tmp");
        std::fs::write(&tmp, render_store(&self.tags))?;
        std::fs::rename(&tmp, &self.file)
    }
}

/// The default store: `$XDG_DATA_HOME/xxplorer/tags.toml`.
pub fn default_store() -> PathBuf {
    std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .unwrap_or_else(|| {
            PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".local/share")
        })
        .join("xxplorer/tags.toml")
}

fn parse_store(doc: &DocumentMut) -> Vec<KnownTag> {
    let Some(tables) = doc.get("tag").and_then(Item::as_array_of_tables) else {
        return Vec::new();
    };
    tables
        .iter()
        .enumerate()
        .filter_map(|(i, table)| {
            let name = table.get("name")?.as_str()?.trim().to_owned();
            if name.is_empty() {
                return None;
            }
            let colour = table
                .get("colour")
                .and_then(Item::as_integer)
                .and_then(|c| usize::try_from(c).ok())
                .unwrap_or(i);
            let paths = table
                .get("paths")
                .and_then(Item::as_array)
                .map(|paths| {
                    paths
                        .iter()
                        .filter_map(|p| p.as_str())
                        .map(PathBuf::from)
                        .filter(|p| p.is_absolute())
                        .collect()
                })
                .unwrap_or_default();
            Some(KnownTag {
                name,
                colour,
                paths,
            })
        })
        .collect()
}

fn render_store(tags: &[KnownTag]) -> String {
    let mut doc = DocumentMut::new();
    let mut tables = ArrayOfTables::new();
    for tag in tags {
        let mut table = Table::new();
        table.insert("name", value(tag.name.as_str()));
        table.insert("colour", value(tag.colour as i64));
        let mut paths = Array::new();
        for path in &tag.paths {
            paths.push(path.to_string_lossy().as_ref());
        }
        table.insert("paths", value(paths));
        tables.push(table);
    }
    doc.insert("tag", Item::ArrayOfTables(tables));
    doc.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_like_dolphin_writes() {
        assert_eq!(parse(b"invoice,2026, Tax "), ["invoice", "2026", "Tax"]);
        assert_eq!(parse(b"a,,A,b"), ["a", "b"]);
        assert!(parse(b"").is_empty());
        assert_eq!(format(&["a".into(), "b,c".into(), " ".into()]), "a,bc");
    }

    #[test]
    fn round_trips_through_the_attribute() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("f");
        std::fs::write(&file, b"x").unwrap();
        if write(&file, &["invoice".into(), "Tax".into()]).is_err() {
            return; // A filesystem without user xattrs (tmpfs on old kernels).
        }
        assert_eq!(read(&file), ["invoice", "Tax"]);
        write(&file, &[]).unwrap();
        assert!(read(&file).is_empty());
        write(&file, &[]).unwrap();
    }

    #[test]
    fn the_store_remembers_tags_colours_and_files() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("tags.toml");
        let mut store = TagStore::load(file.clone());
        assert!(store.note(Path::new("/a/one"), "Invoice", true));
        assert!(store.note(Path::new("/a/two"), "invoice", true));
        assert!(store.note(Path::new("/a/one"), "Tax", true));
        assert!(
            !store.note(Path::new("/a/one"), "Tax", true),
            "already known"
        );
        assert!(store.note(Path::new("/a/two"), "Invoice", false));
        assert!(!store.note(Path::new("/a/x"), "Unknown", false));
        store.save().unwrap();
        let again = TagStore::load(file);
        assert_eq!(again.tags, store.tags);
        let invoice = again.find("INVOICE").unwrap();
        assert_eq!(invoice.colour, 0);
        assert_eq!(again.find("tax").unwrap().colour, 1);
        assert_eq!(
            invoice.paths.iter().collect::<Vec<_>>(),
            [Path::new("/a/one")]
        );
        let mut store = again;
        store.forget("tax");
        assert!(store.find("Tax").is_none());
    }
}
