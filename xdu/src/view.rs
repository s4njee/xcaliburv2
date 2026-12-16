//! Which folder is shown and how, and the part of its list that fits the screen. A finished scan
//! and one still running are listed the same way, so a scan can be browsed while it runs.

use std::cmp::Ordering;
use std::time::SystemTime;

use xx_du::{Kind, NodeId, ROOT, SizeMode, Tree, flags};

use crate::map::{self, Map};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Sort {
    #[default]
    Size,
    Name,
    Items,
    Modified,
}

/// What to show.
#[derive(Clone, Debug)]
pub struct View {
    pub dir: NodeId,
    pub sort: Sort,
    pub reverse: bool,
    pub mode: SizeMode,
    pub hidden: bool,
    /// The selected row, counted from the first of the folder.
    pub cursor: usize,
    /// Select this item instead, wherever it is now.
    pub follow: Option<NodeId>,
    /// The first row on screen.
    pub top: usize,
    pub height: usize,
    /// Draw the treemap, this many columns and lines large.
    pub map: Option<(u16, u16)>,
    /// The terminal's background is dark.
    pub dark: bool,
    /// Counts the changes made by the user, so a page can be told from an older one.
    pub change: u64,
}

impl Default for View {
    fn default() -> View {
        View {
            dir: ROOT,
            sort: Sort::Size,
            reverse: false,
            mode: SizeMode::Allocated,
            hidden: true,
            cursor: 0,
            follow: None,
            top: 0,
            height: 1,
            map: None,
            dark: true,
            change: 0,
        }
    }
}

#[derive(Clone, Debug)]
pub struct Row {
    pub id: NodeId,
    /// Safe to print.
    pub name: String,
    pub is_dir: bool,
    pub flags: u16,
    pub kind: Kind,
    pub size: u64,
    pub items: u64,
    pub modified: Option<SystemTime>,
}

/// One screen of a folder.
#[derive(Clone, Debug, Default)]
pub struct Page {
    pub dir: NodeId,
    pub parent: Option<NodeId>,
    /// Safe to print.
    pub path: String,
    pub flags: u16,
    pub size: u64,
    pub items: u64,
    /// Rows in the folder, on screen or not.
    pub count: usize,
    /// Hidden items left out of the list.
    pub left_out: usize,
    pub largest: u64,
    pub cursor: usize,
    pub top: usize,
    pub rows: Vec<Row>,
    pub map: Option<Map>,
    pub errors: u64,
    pub change: u64,
}

impl Page {
    pub fn selected(&self) -> Option<&Row> {
        self.rows.get(self.cursor - self.top)
    }
}

type Key = (NodeId, Sort, bool, SizeMode, bool, u64);

/// Lists folders, and keeps the last list so that moving in a huge folder does not sort it again.
#[derive(Default)]
pub struct Lister {
    key: Option<Key>,
    ids: Vec<NodeId>,
    left_out: usize,
    largest: u64,
}

impl Lister {
    /// The page `view` asks for. `version` changes whenever the tree does; `None` lists afresh.
    pub fn page(&mut self, tree: &Tree, view: &View, version: Option<u64>) -> Page {
        let key = version.map(|version| {
            (
                view.dir,
                view.sort,
                view.reverse,
                view.mode,
                view.hidden,
                version,
            )
        });
        if key.is_none() || key != self.key {
            self.list(tree, view);
            self.key = key;
        }
        let count = self.ids.len();
        let followed = view
            .follow
            .and_then(|id| self.ids.iter().position(|&i| i == id));
        let cursor = followed.unwrap_or(view.cursor).min(count.saturating_sub(1));
        let height = view.height.max(1);
        let top = view
            .top
            .min(cursor)
            .max((cursor + 1).saturating_sub(height))
            .min(count.saturating_sub(height));
        let rows = self.ids[top..(top + height).min(count)]
            .iter()
            .map(|&id| row(tree, id, view.mode))
            .collect();
        Page {
            dir: view.dir,
            parent: tree.parent(view.dir),
            path: printable(tree.path(view.dir).as_os_str().as_encoded_bytes()),
            flags: tree.flags(view.dir),
            size: tree.size(view.dir, view.mode),
            items: tree.items(view.dir),
            count,
            left_out: self.left_out,
            largest: self.largest,
            cursor,
            top,
            rows,
            map: view.map.map(|(width, height)| {
                let selected = self.ids.get(cursor).copied();
                map::draw(tree, view, width, height, selected)
            }),
            errors: tree.info.errors,
            change: view.change,
        }
    }

    fn list(&mut self, tree: &Tree, view: &View) {
        self.ids.clear();
        self.ids.extend(tree.children(view.dir));
        self.largest = self
            .ids
            .iter()
            .map(|&id| tree.size(id, view.mode))
            .max()
            .unwrap_or(0);
        let all = self.ids.len();
        if !view.hidden {
            self.ids.retain(|&id| tree.flags(id) & flags::HIDDEN == 0);
        }
        self.left_out = all - self.ids.len();
        let by_name = |a: &NodeId, b: &NodeId| tree.name(*a).cmp(tree.name(*b));
        // Largest and newest first; names from a to z.
        let order = |a: &NodeId, b: &NodeId| -> Ordering {
            match view.sort {
                Sort::Size => tree.size(*b, view.mode).cmp(&tree.size(*a, view.mode)),
                Sort::Items => tree.items(*b).cmp(&tree.items(*a)),
                Sort::Modified => tree.newest(*b).cmp(&tree.newest(*a)),
                Sort::Name => Ordering::Equal,
            }
        };
        self.ids.sort_unstable_by(|a, b| {
            let order = order(a, b).then_with(|| by_name(a, b));
            if view.reverse { order.reverse() } else { order }
        });
    }
}

fn row(tree: &Tree, id: NodeId, mode: SizeMode) -> Row {
    Row {
        id,
        name: printable(tree.name(id)),
        is_dir: tree.is_dir(id),
        flags: tree.flags(id),
        kind: tree.kind(id),
        size: tree.size(id, mode),
        items: tree.items(id),
        modified: tree.newest(id),
    }
}

/// A name as text that is safe to print: a name can hold any byte, also the ones that move the
/// cursor, change colours or turn the text's direction around.
pub fn printable(name: &[u8]) -> String {
    let mut out = String::with_capacity(name.len());
    for c in String::from_utf8_lossy(name).chars() {
        match c {
            '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' => {
                out.push('\u{fffd}')
            }
            c if c.is_control() => out.extend(c.escape_default()),
            c => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `/r` with `big` (300 kB in 2 files), `mid` (100 kB), `.dot` (50 kB) and `small` (1 kB).
    fn tree() -> Tree {
        let export = br#"[1,2,{},[{"name":"/r"},
            [{"name":"big"},{"name":"one","asize":200000,"dsize":200000,"mtime":1500000000},
             {"name":"two","asize":100000,"dsize":100000,"mtime":1600000000}],
            {"name":"small","asize":1000,"dsize":4096,"mtime":1700000000},
            {"name":".dot","asize":50000,"dsize":50000,"mtime":1000000000},
            {"name":"mid","asize":100000,"dsize":100000,"mtime":1200000000}]]"#;
        xx_du::ncdu::import(export).unwrap()
    }

    fn names(page: &Page) -> Vec<&str> {
        page.rows.iter().map(|row| row.name.as_str()).collect()
    }

    #[test]
    fn rows_are_sorted_and_hidden_ones_left_out() {
        let tree = tree();
        let mut view = View {
            height: 10,
            ..View::default()
        };
        let list = |view: &View| Lister::default().page(&tree, view, None);
        let page = list(&view);
        assert_eq!(names(&page), ["big", "mid", ".dot", "small"]);
        assert_eq!((page.size, page.items, page.largest), (454_096, 6, 300_000));
        for (sort, order) in [
            (Sort::Name, [".dot", "big", "mid", "small"]),
            (Sort::Items, ["big", ".dot", "mid", "small"]),
            (Sort::Modified, ["small", "big", "mid", ".dot"]),
        ] {
            view.sort = sort;
            assert_eq!(names(&list(&view)), order, "{sort:?}");
        }
        view.reverse = true;
        assert_eq!(names(&list(&view)), [".dot", "mid", "big", "small"]);
        view.hidden = false;
        let page = list(&view);
        assert_eq!(
            (names(&page), page.left_out),
            (vec!["mid", "big", "small"], 1)
        );
    }

    #[test]
    fn the_cursor_stays_on_screen_and_follows_an_item() {
        let tree = tree();
        let mut view = View {
            height: 2,
            cursor: 2,
            ..View::default()
        };
        let mut lister = Lister::default();
        let page = lister.page(&tree, &view, Some(1));
        assert_eq!((page.top, names(&page)), (1, vec!["mid", ".dot"]));
        let dot = page.selected().unwrap().id;
        view.sort = Sort::Name;
        view.follow = Some(dot);
        let page = lister.page(&tree, &view, Some(1));
        assert_eq!((page.cursor, page.top), (0, 0));
        assert_eq!(page.selected().unwrap().name, ".dot");
        view.follow = None;
        view.cursor = usize::MAX;
        let page = lister.page(&tree, &view, Some(1));
        assert_eq!(page.selected().unwrap().name, "small");
    }

    #[test]
    fn an_empty_folder_has_no_selection() {
        let tree = xx_du::ncdu::import(br#"[1,2,{},[{"name":"/r"}]]"#).unwrap();
        let page = Lister::default().page(&tree, &View::default(), None);
        assert!(page.selected().is_none());
        assert_eq!(page.count, 0);
    }

    #[test]
    fn names_cannot_drive_the_terminal() {
        assert_eq!(printable(b"a\x1b[2J\nb"), "a\\u{1b}[2J\\nb");
        assert_eq!(printable("gpj\u{202e}.exe".as_bytes()), "gpj\u{fffd}.exe");
        assert_eq!(printable(b"caf\xe9"), "caf\u{fffd}");
        assert_eq!(printable("naïve 日本".as_bytes()), "naïve 日本");
    }
}
