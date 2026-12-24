//! Folders opened in place: their items are listed right after them, a level deeper (PLAN-TREE).
//!
//! What is under what follows from the paths. An open folder's items stay in the listing for as
//! long as it's open, filtered out or not, and a filter that finds an item also shows the
//! folders it's in.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use super::Listing;
use crate::Entry;

impl Listing {
    /// Whether `folder`'s items are listed under it.
    pub fn is_open(&self, folder: &Path) -> bool {
        self.open.contains(folder)
    }

    /// Whether any folder is open in place.
    pub fn has_open(&self) -> bool {
        !self.open.is_empty()
    }

    /// The open folders, each before those inside it.
    pub fn open_folders(&self) -> Vec<PathBuf> {
        let mut open: Vec<PathBuf> = self.open.iter().cloned().collect();
        open.sort();
        open
    }

    /// How many open folders `path` is in.
    pub fn depth(&self, path: &Path) -> usize {
        if self.open.is_empty() {
            return 0;
        }
        self.open_around(path).count()
    }

    /// The open folder `path` is listed under.
    pub fn open_parent<'a>(&self, path: &'a Path) -> Option<&'a Path> {
        path.parent().filter(|parent| self.open.contains(*parent))
    }

    /// The open folders `path` is in, the nearest first.
    fn open_around<'a>(&self, path: &'a Path) -> impl Iterator<Item = &'a Path> {
        path.ancestors()
            .skip(1)
            .take_while(|folder| self.open.contains(*folder))
    }

    /// List `items` under `folder`, in place of what was listed under it. Folders open inside it
    /// stay open while they exist. False if `folder` isn't a folder listed here, or items are
    /// grouped: a group is about the items of one folder.
    pub fn open_folder(&mut self, folder: &Path, items: Vec<Entry>) -> bool {
        if self.grouping.is_some() || !self.folders().any(|path| path == folder) {
            return false;
        }
        self.open.insert(folder.to_owned());
        let new: HashSet<&Path> = items.iter().map(|e| e.path.as_path()).collect();
        let gone: Vec<PathBuf> = (self.entries.iter().chain(&self.filtered_out))
            .filter(|e| e.path.parent() == Some(folder) && !new.contains(e.path.as_path()))
            .map(|e| e.path.clone())
            .collect();
        for path in &gone {
            self.forget(path);
        }
        for list in [&mut self.entries, &mut self.filtered_out] {
            list.retain(|e| e.path.parent() != Some(folder));
        }
        self.filtered_out.extend(items);
        self.refilter();
        true
    }

    /// Close `folder`, and what is open inside it. A cursor or selection inside moves to it.
    pub fn close_folder(&mut self, folder: &Path) {
        if !self.open.contains(folder) {
            return;
        }
        let inside = |path: &Path| path != folder && path.starts_with(folder);
        let had = self.selected.iter().any(|path| inside(path));
        let cursor = self.cursor.as_deref().is_some_and(inside);
        self.drop_under(folder);
        if (had || cursor)
            && let Some(ix) = self.index_of(folder)
        {
            if self.selected.is_empty() {
                self.select_only(ix);
            } else if had {
                self.selected.insert(folder.to_owned());
            }
            self.anchor.get_or_insert_with(|| folder.to_owned());
            self.cursor.get_or_insert_with(|| folder.to_owned());
        }
        if self.is_filtered() {
            // The folder may only have been shown for what was found in it.
            self.refilter();
        }
    }

    pub fn close_folders(&mut self) {
        for folder in self.open_folders() {
            self.close_folder(&folder);
        }
    }

    /// `paths` without those inside another of them: what an operation on a folder and on
    /// something in it has to be given.
    pub fn outermost(paths: Vec<PathBuf>) -> Vec<PathBuf> {
        let all: HashSet<PathBuf> = paths.iter().cloned().collect();
        (paths.into_iter())
            .filter(|path| !path.ancestors().skip(1).any(|folder| all.contains(folder)))
            .collect()
    }

    fn folders(&self) -> impl Iterator<Item = &Path> {
        (self.entries.iter().chain(&self.filtered_out))
            .filter(|e| e.is_dir)
            .map(|e| e.path.as_path())
    }

    /// Everything inside `folder` leaves the listing, and nothing in it is open any more.
    fn drop_under(&mut self, folder: &Path) {
        let inside = |path: &Path| path != folder && path.starts_with(folder);
        self.open.retain(|path| !path.starts_with(folder));
        for list in [&mut self.entries, &mut self.filtered_out] {
            list.retain(|e| !inside(&e.path));
        }
        self.selected.retain(|path| !inside(path));
        for at in [&mut self.anchor, &mut self.cursor] {
            if at.as_deref().is_some_and(inside) {
                *at = None;
            }
        }
    }

    /// Close the folders that are gone, or aren't folders any more.
    pub(super) fn close_gone(&mut self) {
        if self.open.is_empty() {
            return;
        }
        let folders: HashSet<&Path> = self.folders().collect();
        let gone: Vec<PathBuf> = (self.open.iter())
            .filter(|path| !folders.contains(path.as_path()))
            .cloned()
            .collect();
        for path in gone {
            self.drop_under(&path);
        }
    }

    /// The open folders that hold one of `shown`: they are shown too, whatever the filter says.
    pub(super) fn holders<'a>(&self, shown: impl Iterator<Item = &'a Entry>) -> HashSet<PathBuf> {
        let mut holders = HashSet::new();
        if self.open.is_empty() {
            return holders;
        }
        for e in shown {
            for folder in self.open_around(&e.path) {
                if !holders.insert(folder.to_owned()) {
                    break;
                }
            }
        }
        holders
    }

    /// Put each open folder's items after it. The entries are sorted, and those of one folder
    /// keep that order.
    pub(super) fn arrange(&mut self) {
        if self.open.is_empty() {
            return;
        }
        let mut under: HashMap<PathBuf, Vec<Entry>> = HashMap::new();
        let mut top = Vec::new();
        let len = self.entries.len();
        for e in std::mem::take(&mut self.entries) {
            match self.open_parent(&e.path) {
                Some(parent) => match under.get_mut(parent) {
                    Some(items) => items.push(e),
                    None => {
                        under.insert(parent.to_owned(), vec![e]);
                    }
                },
                None => top.push(e),
            }
        }
        let mut out = Vec::with_capacity(len);
        let mut levels = vec![top.into_iter()];
        while let Some(level) = levels.last_mut() {
            let Some(e) = level.next() else {
                levels.pop();
                continue;
            };
            let items = under.remove(&e.path);
            out.push(e);
            levels.extend(items.map(Vec::into_iter));
        }
        debug_assert!(under.is_empty(), "items of a folder that isn't listed");
        self.entries = out;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::view::{Column, SortKey, SortSpec};

    fn entry(path: &str) -> Entry {
        let folder = path.ends_with('/');
        Entry::new(
            path.trim_end_matches('/').into(),
            folder,
            path.len() as u64,
            None,
        )
    }

    fn entries(paths: &[&str]) -> Vec<Entry> {
        paths.iter().map(|path| entry(path)).collect()
    }

    fn shown(listing: &Listing) -> Vec<String> {
        (listing.entries().iter())
            .map(|e| {
                let name = e.path.file_name().unwrap().to_string_lossy();
                format!("{}{name}", ">".repeat(listing.depth(&e.path)))
            })
            .collect()
    }

    fn listing() -> Listing {
        let mut listing = Listing::default();
        listing.add_batch(entries(&["/r/b/", "/r/a/", "/r/z.txt", "/r/c.txt"]));
        assert!(listing.open_folder(Path::new("/r/a"), entries(&["/r/a/x.txt", "/r/a/sub/"])));
        assert!(listing.open_folder(Path::new("/r/a/sub"), entries(&["/r/a/sub/deep.txt"])));
        listing
    }

    #[test]
    fn items_come_after_their_folder() {
        let mut l = listing();
        let tree = ["a", ">sub", ">>deep.txt", ">x.txt", "b", "c.txt", "z.txt"];
        assert_eq!(shown(&l), tree);
        assert_eq!(l.open_folders(), [Path::new("/r/a"), Path::new("/r/a/sub")]);
        l.set_sort(SortSpec {
            key: SortKey::Name,
            descending: true,
            ..l.sort()
        });
        let down = ["b", "a", ">sub", ">>deep.txt", ">x.txt", "z.txt", "c.txt"];
        assert_eq!(shown(&l), down);
        // A file can't be opened in place, nor a folder that isn't here.
        assert!(!l.open_folder(Path::new("/r/z.txt"), vec![]));
        assert!(!l.open_folder(Path::new("/elsewhere"), vec![]));
        // An empty folder is open too.
        assert!(l.open_folder(Path::new("/r/b"), vec![]));
        assert_eq!(shown(&l), down);
    }

    #[test]
    fn listing_a_folder_again_keeps_what_is_open_and_selected() {
        let mut l = listing();
        l.select_path(Path::new("/r/a/x.txt"));
        l.toggle(l.index_of(Path::new("/r/a/sub/deep.txt")).unwrap());
        assert!(l.open_folder(Path::new("/r/a"), entries(&["/r/a/sub/", "/r/a/new.txt"])));
        assert_eq!(
            shown(&l),
            ["a", ">sub", ">>deep.txt", ">new.txt", "b", "c.txt", "z.txt"]
        );
        assert_eq!(l.selection_len(), 1);
        assert!(l.is_selected(Path::new("/r/a/sub/deep.txt")));
        // `sub` went away, and what was open in it.
        assert!(l.open_folder(Path::new("/r/a"), vec![]));
        assert_eq!(shown(&l), ["a", "b", "c.txt", "z.txt"]);
        assert_eq!(l.open_folders(), [Path::new("/r/a")]);
        assert_eq!(l.selection_len(), 0);
    }

    #[test]
    fn closing_moves_the_selection_to_the_folder() {
        let mut l = listing();
        l.select_path(Path::new("/r/a/sub/deep.txt"));
        l.close_folder(Path::new("/r/a"));
        assert_eq!(shown(&l), ["a", "b", "c.txt", "z.txt"]);
        assert!(!l.has_open());
        assert!(l.is_selected(Path::new("/r/a")) && l.is_cursor(Path::new("/r/a")));
        assert_eq!(l.selection_len(), 1);
        // A selection elsewhere stays as it is.
        let mut l = listing();
        l.select_path(Path::new("/r/b"));
        l.close_folders();
        assert_eq!(l.selection_len(), 1);
        assert!(l.is_cursor(Path::new("/r/b")));
    }

    #[test]
    fn changes_inside_an_open_folder() {
        let mut l = listing();
        let a = Path::new("/r/a");
        l.apply(
            a,
            vec![
                ("/r/a/x.txt".into(), None),
                ("/r/a/m.txt".into(), Some(entry("/r/a/m.txt"))),
            ],
            |_, _| (),
        );
        assert_eq!(
            shown(&l),
            ["a", ">sub", ">>deep.txt", ">m.txt", "b", "c.txt", "z.txt"]
        );
        l.upsert(entry("/r/a/sub/also.txt"));
        l.add_batch(entries(&["/r/aa.txt"]));
        assert_eq!(
            shown(&l),
            [
                "a",
                ">sub",
                ">>also.txt",
                ">>deep.txt",
                ">m.txt",
                "b",
                "aa.txt",
                "c.txt",
                "z.txt"
            ]
        );
        // The folder is deleted, and with it all that was under it.
        l.select_path(Path::new("/r/a/m.txt"));
        l.apply(Path::new("/r"), vec![(a.into(), None)], |_, _| ());
        assert_eq!(shown(&l), ["b", "aa.txt", "c.txt", "z.txt"]);
        assert_eq!((l.selection_len(), l.has_open()), (0, false));

        let mut l = listing();
        assert!(l.remove(Path::new("/r/a/sub")));
        assert_eq!(shown(&l), ["a", ">x.txt", "b", "c.txt", "z.txt"]);
        // A file took the folder's name.
        l.upsert(Entry::new(a.into(), false, 1, None));
        assert_eq!(shown(&l), ["b", "a", "c.txt", "z.txt"]);
    }

    #[test]
    fn a_filter_shows_the_folders_around_what_it_finds() {
        let mut l = listing();
        l.set_filter("deep");
        assert_eq!(shown(&l), ["a", ">sub", ">>deep.txt"]);
        l.set_filter("c.");
        assert_eq!(shown(&l), ["c.txt"]);
        l.set_filter("");
        assert_eq!(l.len(), 7);
        l.set_filter("deep");
        l.close_folder(Path::new("/r/a"));
        assert!(l.is_empty());
        assert_eq!(l.total_len(), 4);
    }

    #[test]
    fn a_size_that_arrives_sorts_within_the_folder() {
        let mut l = listing();
        l.set_sort(SortSpec {
            key: SortKey::Column(Column::Size),
            ..l.sort()
        });
        l.update_entries(|e| {
            let big = e.path.ends_with("a/x.txt");
            if big {
                e.size = 1 << 30;
            }
            big
        });
        let names = shown(&l);
        let at = |name: &str| names.iter().position(|n| n == name).unwrap();
        assert_eq!(at("a") + 1, at(">sub").min(at(">x.txt")));
        assert!(at(">x.txt") < at("a") + 4);
    }

    #[test]
    fn a_folder_and_what_is_in_it_are_one_thing_to_act_on() {
        let paths = ["/r/a/x", "/r/a", "/r/ab", "/r/b/c/d", "/r/b"].map(PathBuf::from);
        let outer = ["/r/a", "/r/ab", "/r/b"].map(PathBuf::from);
        assert_eq!(Listing::outermost(paths.to_vec()), outer);
    }
}
