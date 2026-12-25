//! Libraries (V18): a named list of folders shown as one, like Explorer's. Kept beside the saved
//! searches, in `~/.local/share/xxplorer/libraries.toml`:
//!
//! ```toml
//! [[library]]
//! name = "Music"
//! folders = ["/home/me/Music", "/data/Music"]
//! save_to = "/home/me/Music"
//! ```

use std::io;
use std::path::{Path, PathBuf};

use toml_edit::{Array, ArrayOfTables, DocumentMut, Item, Table, value};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Library {
    pub name: String,
    pub folders: Vec<PathBuf>,
    /// The one of `folders` that new items go to.
    pub save_to: PathBuf,
}

impl Library {
    pub fn new(name: &str, folder: PathBuf) -> Self {
        Self {
            name: name.trim().to_owned(),
            folders: vec![folder.clone()],
            save_to: folder,
        }
    }

    /// The folders that aren't inside another one: what a search has to look through.
    pub fn outermost(&self) -> Vec<PathBuf> {
        let inside = |a: &Path| self.folders.iter().any(|b| a != b && a.starts_with(b));
        (self.folders.iter())
            .filter(|folder| !inside(folder))
            .cloned()
            .collect()
    }
}

#[derive(Clone, Debug, Default)]
pub struct Libraries {
    file: PathBuf,
    pub list: Vec<Library>,
    /// The file is there but couldn't be read: it is not written over.
    unread: Option<String>,
}

impl Libraries {
    /// Read `file`. A missing one is an empty list, and entries that make no sense are skipped.
    pub fn load(file: PathBuf) -> Self {
        let (list, unread) = match std::fs::read_to_string(&file) {
            Ok(text) => match text.parse::<DocumentMut>() {
                Ok(doc) => (parse(&doc), None),
                Err(error) => (Vec::new(), Some(error.message().to_owned())),
            },
            Err(error) if error.kind() == io::ErrorKind::NotFound => (Vec::new(), None),
            Err(error) => (Vec::new(), Some(error.to_string())),
        };
        Self { file, list, unread }
    }

    pub fn get(&self, name: &str) -> Option<&Library> {
        self.list.iter().find(|have| have.name == name)
    }

    /// Add `folder` to the library called `name` (ignoring case), or start one with it.
    /// The library's name as it is written.
    pub fn add(&mut self, name: &str, folder: &Path) -> String {
        let name = name.trim();
        match (self.list.iter_mut()).find(|have| have.name.eq_ignore_ascii_case(name)) {
            Some(have) => {
                if !have.folders.iter().any(|f| f == folder) {
                    have.folders.push(folder.to_owned());
                }
                have.name.clone()
            }
            None => {
                self.list.push(Library::new(name, folder.to_owned()));
                name.to_owned()
            }
        }
    }

    /// Take `folder` out of a library. One left without folders goes too.
    pub fn take_out(&mut self, name: &str, folder: &Path) {
        for library in self.list.iter_mut().filter(|have| have.name == name) {
            library.folders.retain(|have| have != folder);
            if library.save_to == folder
                && let Some(first) = library.folders.first()
            {
                library.save_to = first.clone();
            }
        }
        self.list.retain(|have| !have.folders.is_empty());
    }

    /// New items go to `folder`, if the library has it.
    pub fn save_to(&mut self, name: &str, folder: &Path) {
        for library in self.list.iter_mut().filter(|have| have.name == name) {
            if library.folders.iter().any(|have| have == folder) {
                library.save_to = folder.to_owned();
            }
        }
    }

    pub fn remove(&mut self, name: &str) {
        self.list.retain(|have| have.name != name);
    }

    /// Write the file atomically (a temporary next to it, then rename).
    pub fn save(&self) -> io::Result<()> {
        if let Some(why) = &self.unread {
            return Err(io::Error::other(format!(
                "{} can't be read: {why}",
                self.file.display()
            )));
        }
        let text = render(&self.list)?;
        if let Some(dir) = self.file.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let tmp = self.file.with_extension("toml.tmp");
        std::fs::write(&tmp, text)?;
        std::fs::rename(&tmp, &self.file)
    }
}

/// The default file: `$XDG_DATA_HOME/xxplorer/libraries.toml`.
pub fn default_file() -> PathBuf {
    crate::paths::data_home().join("xxplorer/libraries.toml")
}

fn parse(doc: &DocumentMut) -> Vec<Library> {
    let Some(tables) = doc.get("library").and_then(Item::as_array_of_tables) else {
        return Vec::new();
    };
    let mut list: Vec<Library> = Vec::new();
    for table in tables {
        let Some(name) = table.get("name").and_then(Item::as_str).map(str::trim) else {
            continue;
        };
        let mut folders: Vec<PathBuf> = Vec::new();
        for folder in (table.get("folders").and_then(Item::as_array).into_iter())
            .flatten()
            .filter_map(|folder| folder.as_str())
            .map(PathBuf::from)
        {
            if folder.is_absolute() && !folders.contains(&folder) {
                folders.push(folder);
            }
        }
        let taken = list.iter().any(|have| have.name.eq_ignore_ascii_case(name));
        let Some(first) = folders.first().filter(|_| !name.is_empty() && !taken) else {
            continue;
        };
        let save_to = (table.get("save_to").and_then(Item::as_str))
            .map(PathBuf::from)
            .filter(|folder| folders.contains(folder))
            .unwrap_or_else(|| first.clone());
        list.push(Library {
            name: name.to_owned(),
            folders,
            save_to,
        });
    }
    list
}

fn render(list: &[Library]) -> io::Result<String> {
    // Written with other characters it would be another folder.
    let text = |path: &Path| {
        path.to_str().map(str::to_owned).ok_or_else(|| {
            io::Error::other(format!("the name of {} isn't valid text", path.display()))
        })
    };
    let mut doc = DocumentMut::new();
    let mut tables = ArrayOfTables::new();
    for library in list {
        let mut folders = Array::new();
        for folder in &library.folders {
            folders.push(text(folder)?);
        }
        let mut table = Table::new();
        table.insert("name", value(library.name.as_str()));
        table.insert("folders", value(folders));
        table.insert("save_to", value(text(&library.save_to)?));
        tables.push(table);
    }
    doc.insert("library", Item::ArrayOfTables(tables));
    Ok(doc.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An absolute path: Windows wants a drive.
    fn at(path: &str) -> PathBuf {
        match cfg!(windows) {
            true => format!("C:{path}").into(),
            false => path.into(),
        }
    }

    #[test]
    fn round_trips_through_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("x/libraries.toml");
        let mut libraries = Libraries::load(file.clone());
        assert_eq!(libraries.add(" Music ", &at("/home/u/Music")), "Music");
        assert_eq!(libraries.add("music", &at("/data/Music")), "Music");
        libraries.add("music", &at("/data/Music"));
        libraries.save_to("Music", &at("/data/Music"));
        libraries.save_to("Music", &at("/elsewhere"));
        libraries.save().unwrap();
        let again = Libraries::load(file);
        assert_eq!(again.list, libraries.list);
        let music = again.get("Music").unwrap();
        assert_eq!(music.folders.len(), 2);
        assert_eq!(music.save_to, at("/data/Music"));
    }

    #[test]
    fn taking_folders_out() {
        let mut libraries = Libraries::default();
        libraries.add("Work", Path::new("/a"));
        libraries.add("Work", Path::new("/b"));
        libraries.take_out("Work", Path::new("/a"));
        assert_eq!(libraries.list[0].save_to, Path::new("/b"));
        libraries.take_out("Work", Path::new("/b"));
        assert!(libraries.list.is_empty());
    }

    #[test]
    fn a_search_looks_through_each_folder_once() {
        let mut libraries = Libraries::default();
        for folder in ["/a", "/a/b", "/ab"] {
            libraries.add("x", Path::new(folder));
        }
        let outermost = libraries.list[0].outermost();
        assert_eq!(outermost, [PathBuf::from("/a"), "/ab".into()]);
    }

    #[test]
    fn bad_entries_are_skipped() {
        let text = "[[library]]\nname = \"ok\"\nfolders = [\"/x\", \"y\", \"/x\"]\nsave_to = \"/z\"\n\
            [[library]]\nname = \"OK\"\nfolders = [\"/y\"]\n\
            [[library]]\nname = \"none\"\nfolders = [\"rel\"]\n";
        let root = at("/").display().to_string();
        let doc: DocumentMut = text.replace("\"/", &format!("\"{root}")).parse().unwrap();
        assert_eq!(parse(&doc), [Library::new("ok", at("/x"))]);
    }

    #[cfg(unix)]
    #[test]
    fn what_could_not_be_read_or_written_is_left_alone() {
        use std::os::unix::ffi::OsStrExt;
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("libraries.toml");
        std::fs::write(&file, "[[library]\nname = ").unwrap();
        let mut libraries = Libraries::load(file.clone());
        libraries.add("New", Path::new("/a"));
        assert!(libraries.save().is_err());
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            "[[library]\nname = "
        );

        std::fs::remove_file(&file).unwrap();
        let mut libraries = Libraries::load(file.clone());
        libraries.add("New", Path::new(std::ffi::OsStr::from_bytes(b"/caf\xe9")));
        assert!(libraries.save().is_err());
        assert!(!file.exists());
    }
}
