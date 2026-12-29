//! File tags (plan §6.9): the `user.xdg.tags` extended attribute, a comma-separated list, exactly
//! as Dolphin and Baloo store it, so tags round-trip between the apps. On a Mac tags are Finder's
//! ([`finder`], MAC-S1), and the attribute is only read to bring older tags over.
//! On Windows it is a named stream of the file, `xdg.tags`, with the same text (WIN-DEC4). A Linux
//! that mounts the drive with NTFS-3G shows such a stream as `user.xdg.tags`.

use std::collections::BTreeSet;
use std::io;
use std::path::{Path, PathBuf};

#[cfg(unix)]
use toml_edit::{Array, ArrayOfTables, DocumentMut, Item, Table, value};

#[cfg(unix)]
use rustix::fs::XattrFlags;
#[cfg(unix)]
use rustix::io::Errno;

#[cfg(target_os = "macos")]
pub mod finder;

#[cfg(unix)]
pub const XATTR: &str = "user.xdg.tags";
#[cfg(windows)]
const STREAM: &str = "xdg.tags";

/// A tag on a file. Only Finder keeps a colour with it, 1 to 7; 0 is none.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tag {
    pub name: String,
    pub colour: u8,
}

impl Tag {
    /// A tag by this name, with the colour Finder gives the standard ones.
    pub fn new(name: &str) -> Self {
        Self {
            name: name.to_owned(),
            #[cfg(target_os = "macos")]
            colour: finder::standard(name),
            #[cfg(not(target_os = "macos"))]
            colour: 0,
        }
    }

    pub fn is(&self, name: &str) -> bool {
        same(&self.name, name)
    }
}

/// Whether two names are the same tag.
fn same(a: &str, b: &str) -> bool {
    if cfg!(target_os = "macos") {
        a.to_lowercase() == b.to_lowercase()
    } else {
        a.eq_ignore_ascii_case(b)
    }
}

/// A file's tags with their colours.
pub fn of(path: &Path) -> Vec<Tag> {
    #[cfg(target_os = "macos")]
    return finder::read(path);
    #[cfg(target_os = "linux")]
    return read_xdg(path).iter().map(|name| Tag::new(name)).collect();
    #[cfg(windows)]
    return for_edit(path).unwrap_or_default();
}

/// Read tags before changing them so an unreadable existing list cannot be replaced.
pub fn for_edit(path: &Path) -> io::Result<Vec<Tag>> {
    #[cfg(windows)]
    {
        let text = xx_winapi::side_streams::read(path, STREAM)?.unwrap_or_default();
        std::str::from_utf8(&text)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
        Ok(parse(&text).iter().map(|name| Tag::new(name)).collect())
    }
    #[cfg(not(windows))]
    Ok(of(path))
}

/// Replace a file's tags; no tags removes what kept them.
pub fn set(path: &Path, tags: &[Tag]) -> io::Result<()> {
    #[cfg(target_os = "macos")]
    return finder::write(path, tags);
    #[cfg(target_os = "linux")]
    {
        let names: Vec<String> = tags.iter().map(|tag| tag.name.clone()).collect();
        write_xdg(path, &names)
    }
    #[cfg(windows)]
    {
        crate::shares::refuse_writes(path)?;
        let names: Vec<String> = tags.iter().map(|tag| tag.name.clone()).collect();
        xx_winapi::side_streams::write(path, STREAM, format(&names).as_bytes())
    }
}

/// A file's tags by name.
pub fn read(path: &Path) -> Vec<String> {
    of(path).into_iter().map(|tag| tag.name).collect()
}

/// Replace a file's tags by name. Tags it has already keep their colour.
pub fn write(path: &Path, names: &[String]) -> io::Result<()> {
    let have = of(path);
    let tags: Vec<Tag> = (names.iter())
        .map(|name| {
            let known = have.iter().find(|tag| tag.is(name));
            known.cloned().unwrap_or_else(|| Tag::new(name))
        })
        .collect();
    set(path, &tags)
}

/// Turn the tags xxplorer kept on a Mac before it knew Finder's into those. A tag that both
/// have stays once. Returns whether there were any.
#[cfg(unix)]
pub fn adopt(path: &Path) -> io::Result<bool> {
    let old = read_xdg(path);
    if old.is_empty() {
        return Ok(false);
    }
    let mut tags = of(path);
    for name in old {
        if !tags.iter().any(|tag| tag.is(&name)) {
            tags.push(Tag::new(&name));
        }
    }
    set(path, &tags)?;
    write_xdg(path, &[])?;
    Ok(true)
}

#[cfg(windows)]
#[path = "tags_windows.rs"]
mod windows;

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

/// The tags in [`XATTR`]; none if it isn't there or the filesystem keeps none.
#[cfg(unix)]
pub fn read_xdg(path: &Path) -> Vec<String> {
    let mut buf = vec![0u8; 256];
    loop {
        match rustix::fs::getxattr(path, XATTR, &mut buf[..]) {
            Ok(len) => return parse(&buf[..len]),
            Err(Errno::RANGE) if buf.len() < 64 * 1024 => buf.resize(buf.len() * 4, 0),
            Err(_) => return Vec::new(),
        }
    }
}

/// Replace the tags in [`XATTR`]; no tags removes it.
#[cfg(unix)]
pub fn write_xdg(path: &Path, tags: &[String]) -> io::Result<()> {
    let value = format(tags);
    if value.is_empty() {
        return match rustix::fs::removexattr(path, XATTR) {
            Ok(()) => Ok(()),
            #[cfg(target_os = "linux")]
            Err(Errno::NODATA) => Ok(()),
            #[cfg(target_os = "macos")]
            Err(Errno::NOATTR) => Ok(()),
            Err(err) => Err(err.into()),
        };
    }
    rustix::fs::setxattr(path, XATTR, value.as_bytes(), XattrFlags::empty()).map_err(Into::into)
}

/// The tags xxplorer knows (plan §6.9): each tag's colour slot and the files xxplorer tagged,
/// or found tagged. It is a reverse index for the sidebar, not the source of truth.
#[derive(Clone, Debug, Default)]
pub struct TagStore {
    file: PathBuf,
    pub tags: Vec<KnownTag>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KnownTag {
    pub name: String,
    /// An index into the UI's tag palette, assigned in order of creation. On a Mac, the number
    /// Finder has for the colour.
    pub colour: usize,
    pub paths: BTreeSet<PathBuf>,
    /// Taken out of the sidebar. Only on a Mac, where Finder would otherwise bring it back.
    pub hidden: bool,
}

impl KnownTag {
    fn new(name: &str, colour: usize) -> Self {
        Self {
            name: name.to_owned(),
            colour,
            paths: BTreeSet::new(),
            hidden: false,
        }
    }
}

impl TagStore {
    #[cfg(unix)]
    pub fn load(file: PathBuf) -> Self {
        let doc = std::fs::read_to_string(&file)
            .ok()
            .and_then(|text| text.parse::<DocumentMut>().ok())
            .unwrap_or_default();
        Self {
            file,
            tags: parse_store(&doc),
        }
    }

    pub fn find(&self, name: &str) -> Option<&KnownTag> {
        self.tags.iter().find(|tag| same(&tag.name, name))
    }

    /// Record that `path` now has (`has`) or no longer has `name`. A new tag gets the next
    /// colour. Returns whether anything changed.
    pub fn note(&mut self, path: &Path, name: &str, has: bool) -> bool {
        let next = if cfg!(target_os = "macos") {
            Tag::new(name).colour.into()
        } else {
            (self.tags.iter().map(|tag| tag.colour + 1).max()).unwrap_or(0)
        };
        let tag = match self.tags.iter_mut().position(|tag| same(&tag.name, name)) {
            Some(i) => &mut self.tags[i],
            None if has => {
                self.tags.push(KnownTag::new(name, next));
                self.tags.last_mut().expect("just pushed")
            }
            None => return false,
        };
        if has {
            std::mem::take(&mut tag.hidden) | tag.paths.insert(path.to_owned())
        } else {
            tag.paths.remove(path)
        }
    }

    /// Finder's favourite tags come first, in its order. Returns whether anything changed.
    pub fn follow(&mut self, favourites: &[String]) -> bool {
        let before = self.tags.clone();
        let mut rest = std::mem::take(&mut self.tags);
        for name in favourites {
            let known = rest.iter().position(|tag| same(&tag.name, name));
            self.tags.push(match known {
                Some(i) => rest.remove(i),
                None => KnownTag::new(name, Tag::new(name).colour.into()),
            });
        }
        self.tags.append(&mut rest);
        self.tags != before
    }

    /// A file has this tag: know it, and its colour. Returns whether that is news.
    pub fn see(&mut self, tag: &Tag) -> bool {
        let colour = tag.colour.into();
        match self
            .tags
            .iter_mut()
            .find(|known| same(&known.name, &tag.name))
        {
            Some(known) if known.colour == colour => return false,
            Some(known) => known.colour = colour,
            None => self.tags.push(KnownTag::new(&tag.name, colour)),
        }
        true
    }

    /// Forget a tag (its files keep their attribute).
    pub fn forget(&mut self, name: &str) {
        if cfg!(target_os = "macos") {
            for tag in self.tags.iter_mut().filter(|tag| same(&tag.name, name)) {
                tag.hidden = true;
            }
        } else {
            self.tags.retain(|tag| !same(&tag.name, name));
        }
    }

    #[cfg(unix)]
    pub fn save(&self) -> io::Result<()> {
        if let Some(dir) = self.file.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let tmp = self.file.with_extension("toml.tmp");
        std::fs::write(&tmp, render_store(&self.tags))?;
        std::fs::rename(&tmp, &self.file)
    }
}

/// The default store: `$XDG_DATA_HOME/xxplorer/tags.toml`. On a Mac that one lists the files
/// with older tags ([`adopt`]), and Finder's are in a file of their own.
pub fn default_store() -> PathBuf {
    crate::paths::data_home().join(if cfg!(target_os = "macos") {
        "xxplorer/finder-tags.toml"
    } else if cfg!(windows) {
        r"xxplorer\tags.windows-v1.toml"
    } else {
        "xxplorer/tags.toml"
    })
}

/// The files that tags from before [`finder`] were given to, as far as they still have them.
#[cfg(unix)]
pub fn older() -> Vec<PathBuf> {
    let store = TagStore::load(crate::paths::data_home().join("xxplorer/tags.toml"));
    let mut paths: Vec<PathBuf> = store.tags.into_iter().flat_map(|tag| tag.paths).collect();
    paths.sort();
    paths.dedup();
    paths.retain(|path| !read_xdg(path).is_empty());
    paths
}

#[cfg(unix)]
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
                hidden: (table.get("hidden").and_then(Item::as_bool)).unwrap_or(false),
            })
        })
        .collect()
}

#[cfg(unix)]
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
        if tag.hidden {
            table.insert("hidden", value(true));
        }
        tables.push(table);
    }
    doc.insert("tag", Item::ArrayOfTables(tables));
    doc.to_string()
}

#[cfg(all(test, windows))]
mod windows_tests {
    use super::*;

    #[test]
    fn a_file_keeps_its_tags() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("f");
        std::fs::write(&file, b"x").unwrap();
        assert!(read(&file).is_empty());
        write(&file, &["Rechnung für Tee".into(), "a,b".into()]).unwrap();
        assert_eq!(read(&file), ["Rechnung für Tee", "ab"]);
        let moved = dir.path().join("g");
        std::fs::rename(&file, &moved).unwrap();
        assert_eq!(read(&moved).len(), 2);
        write(&moved, &[]).unwrap();
        assert!(read(&moved).is_empty());
    }
}

#[cfg(all(test, unix))]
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
        if write_xdg(&file, &["invoice".into(), "Tax".into()]).is_err() {
            return; // A filesystem without user xattrs (tmpfs on old kernels).
        }
        assert_eq!(read_xdg(&file), ["invoice", "Tax"]);
        write_xdg(&file, &[]).unwrap();
        assert!(read_xdg(&file).is_empty());
        write_xdg(&file, &[]).unwrap();
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn older_tags_join_finders_once() {
        let dir = tempfile::tempdir().unwrap();
        set(dir.path(), &[Tag::new("Invoice")]).unwrap();
        write_xdg(dir.path(), &["invoice".into(), "Blue".into()]).unwrap();
        assert!(adopt(dir.path()).unwrap());
        assert_eq!(of(dir.path()), [Tag::new("Invoice"), Tag::new("Blue")]);
        assert_eq!(of(dir.path())[1].colour, 4);
        assert!(read_xdg(dir.path()).is_empty());
        assert!(!adopt(dir.path()).unwrap());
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
        let second = usize::from(cfg!(target_os = "linux"));
        assert_eq!(again.find("tax").unwrap().colour, second);
        assert_eq!(
            invoice.paths.iter().collect::<Vec<_>>(),
            [Path::new("/a/one")]
        );
        let mut store = again;
        store.forget("tax");
        assert!(store.find("Tax").is_none_or(|tag| tag.hidden));
    }

    #[test]
    fn finders_favourites_lead() {
        let names = |store: &TagStore| -> Vec<String> {
            store.tags.iter().map(|tag| tag.name.clone()).collect()
        };
        let mut store = TagStore::default();
        store.note(Path::new("/a"), "Mine", true);
        store.note(Path::new("/a"), "Blue", true);
        let finder = ["Red", "Blue"].map(String::from);
        assert!(store.follow(&finder) && !store.follow(&finder));
        assert_eq!(names(&store), ["Red", "Blue", "Mine"]);
        assert_eq!(store.find("Blue").unwrap().paths.len(), 1);

        let seen = Tag {
            name: "mine".into(),
            colour: 5,
        };
        assert!(store.see(&seen) && !store.see(&seen));
        assert_eq!(store.find("Mine").unwrap().colour, 5);
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn a_tag_taken_out_of_the_sidebar_stays_out() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("tags.toml");
        let mut store = TagStore::load(file.clone());
        let finder = ["Red".to_owned()];
        store.follow(&finder);
        store.forget("red");
        store.save().unwrap();
        let mut store = TagStore::load(file);
        store.follow(&finder);
        store.see(&Tag::new("Red"));
        assert!(store.find("Red").unwrap().hidden);
        store.note(Path::new("/a"), "Red", true);
        assert!(!store.find("Red").unwrap().hidden, "used again");
    }
}
