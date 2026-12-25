//! The page order of a PDF copy: moving, turning, removing and adding pages, with undo.
use std::{collections::BTreeSet, ops::Range};

use serde::{Deserialize, Serialize};

pub const MAX_ORGANIZED_PAGES: usize = 10_000;
pub const MAX_IMPORTS: usize = 16;

#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
pub struct OrganizedPage {
    /// Zero identifies the PDF that is already open. Other numbers index the added PDFs.
    pub source: usize,
    pub page: u32,
    pub quarter_turns: u8,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct ImportedPdf {
    /// Linux paths can contain invalid UTF-8.
    pub path: Vec<u8>,
    pub item: [u64; 7],
}

#[cfg(target_os = "linux")]
impl ImportedPdf {
    pub fn path(&self) -> std::path::PathBuf {
        use std::os::unix::ffi::OsStringExt;

        std::ffi::OsString::from_vec(self.path.clone()).into()
    }
}

#[cfg(target_os = "linux")]
pub fn file_revision(meta: &std::fs::Metadata) -> [u64; 7] {
    use std::os::unix::fs::MetadataExt;

    [
        meta.dev(),
        meta.ino(),
        meta.len(),
        meta.mtime() as u64,
        meta.mtime_nsec() as u64,
        meta.ctime() as u64,
        meta.ctime_nsec() as u64,
    ]
}

const MAX_UNDO: usize = 64;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Select {
    Only,
    Toggle,
    /// Everything from the last page chosen on its own to this one.
    Range,
}

/// Pages in their new order and the ones that are selected. Pages are chosen by position here.
#[derive(Default)]
pub struct Arrangement {
    pages: Vec<OrganizedPage>,
    selected: BTreeSet<usize>,
    cursor: usize,
    anchor: usize,
    undo: Vec<Vec<OrganizedPage>>,
    redo: Vec<Vec<OrganizedPage>>,
}

impl Arrangement {
    pub fn new(count: usize) -> Self {
        Self {
            pages: source_pages(0, count).collect(),
            selected: BTreeSet::from([0]),
            ..Default::default()
        }
    }

    pub fn pages(&self) -> &[OrganizedPage] {
        &self.pages
    }

    pub fn cursor(&self) -> usize {
        self.cursor
    }

    pub fn is_selected(&self, index: usize) -> bool {
        self.selected.contains(&index)
    }

    pub fn selected_count(&self) -> usize {
        self.selected.len()
    }

    /// Whether a copy would differ from the original's `count` pages.
    pub fn is_changed(&self, count: usize) -> bool {
        !self.pages.iter().copied().eq(source_pages(0, count))
    }

    pub fn select(&mut self, index: usize, how: Select) {
        if index >= self.pages.len() {
            return;
        }
        self.cursor = index;
        match how {
            Select::Only => {
                self.selected = BTreeSet::from([index]);
                self.anchor = index;
            }
            Select::Toggle => {
                if !self.selected.remove(&index) {
                    self.selected.insert(index);
                }
                self.anchor = index;
            }
            Select::Range => {
                self.selected = (self.anchor.min(index)..=self.anchor.max(index)).collect();
            }
        }
    }

    pub fn select_all(&mut self) {
        self.selected = (0..self.pages.len()).collect();
    }

    pub fn move_cursor(&mut self, delta: isize, how: Select) {
        let last = self.pages.len().saturating_sub(1);
        self.select(self.cursor.saturating_add_signed(delta).min(last), how);
    }

    /// Move the selected pages together to where page `target` is now. False if nothing changes.
    pub fn move_to(&mut self, target: usize) -> bool {
        let Some(&first) = self.selected.first() else {
            return false;
        };
        // Pages dragged forward end up after the target, and pages dragged back before it.
        self.insert_selection(if target > first { target + 1 } else { target })
    }

    /// Move the selected pages one place back or forward.
    pub fn shift(&mut self, forward: bool) -> bool {
        let (Some(&first), Some(&last)) = (self.selected.first(), self.selected.last()) else {
            return false;
        };
        self.insert_selection(if forward {
            last + 2
        } else {
            first.saturating_sub(1)
        })
    }

    fn insert_selection(&mut self, gap: usize) -> bool {
        let gap = gap.min(self.pages.len());
        let (mut moved, mut rest) = (Vec::new(), Vec::new());
        for (index, page) in self.pages.iter().enumerate() {
            if self.selected.contains(&index) {
                moved.push(*page);
            } else {
                rest.push(*page);
            }
        }
        let at = gap - self.selected.range(..gap).count();
        let end = at + moved.len();
        rest.splice(at..at, moved);
        let changed = self.change(rest);
        self.select_range(at..end);
        changed
    }

    pub fn rotate(&mut self) -> bool {
        let mut pages = self.pages.clone();
        for &index in &self.selected {
            pages[index].quarter_turns = (pages[index].quarter_turns + 1) % 4;
        }
        self.change(pages)
    }

    /// Remove the selected pages. The copy keeps at least one page.
    pub fn remove(&mut self) -> bool {
        let Some(&first) = self.selected.first() else {
            return false;
        };
        if self.selected.len() == self.pages.len() {
            return false;
        }
        let kept = self.pages.iter().enumerate();
        let kept = kept.filter(|(index, _)| !self.selected.contains(index));
        let pages: Vec<_> = kept.map(|(_, page)| *page).collect();
        let next = first.min(pages.len() - 1);
        self.change(pages);
        self.select(next, Select::Only);
        true
    }

    /// Add another PDF's pages after the selected ones.
    pub fn add(&mut self, source: usize, count: usize) -> bool {
        if self.pages.len() + count > MAX_ORGANIZED_PAGES {
            return false;
        }
        let at = self
            .selected
            .last()
            .map_or(self.pages.len(), |last| last + 1);
        let mut pages = self.pages.clone();
        pages.splice(at..at, source_pages(source, count));
        let changed = self.change(pages);
        self.select_range(at..at + count);
        changed
    }

    pub fn step_history(&mut self, undo: bool) -> bool {
        let (from, to) = if undo {
            (&mut self.undo, &mut self.redo)
        } else {
            (&mut self.redo, &mut self.undo)
        };
        let Some(pages) = from.pop() else {
            return false;
        };
        to.push(std::mem::replace(&mut self.pages, pages));
        let cursor = self.cursor.min(self.pages.len() - 1);
        self.select(cursor, Select::Only);
        true
    }

    /// The order with the numbers of the added PDFs that it still uses, renumbered from 1 on.
    pub fn compact(&self) -> (Vec<OrganizedPage>, Vec<usize>) {
        let used: BTreeSet<_> = self.pages.iter().map(|page| page.source).collect();
        let used: Vec<_> = used.into_iter().filter(|source| *source > 0).collect();
        let renumber = |mut page: OrganizedPage| {
            if let Ok(position) = used.binary_search(&page.source) {
                page.source = position + 1;
            }
            page
        };
        (self.pages.iter().copied().map(renumber).collect(), used)
    }

    fn select_range(&mut self, range: Range<usize>) {
        if !range.is_empty() {
            self.cursor = range.start;
            self.anchor = range.start;
            self.selected = range.collect();
        }
    }

    fn change(&mut self, pages: Vec<OrganizedPage>) -> bool {
        if pages == self.pages {
            return false;
        }
        if self.undo.len() == MAX_UNDO {
            self.undo.remove(0);
        }
        self.undo.push(std::mem::replace(&mut self.pages, pages));
        self.redo.clear();
        true
    }
}

fn source_pages(source: usize, count: usize) -> impl Iterator<Item = OrganizedPage> {
    (0..count as u32).map(move |page| OrganizedPage {
        source,
        page,
        quarter_turns: 0,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn order(arrangement: &Arrangement) -> Vec<(usize, u32)> {
        let pages = arrangement.pages().iter();
        pages.map(|page| (page.source, page.page)).collect()
    }

    fn own(pages: &[u32]) -> Vec<(usize, u32)> {
        pages.iter().map(|page| (0, *page)).collect()
    }

    #[test]
    fn selected_pages_move_together_and_undo_restores_them() {
        let mut pages = Arrangement::new(5);
        pages.select(1, Select::Only);
        pages.select(3, Select::Toggle);
        assert!(pages.move_to(0));
        assert_eq!(order(&pages), own(&[1, 3, 0, 2, 4]));
        assert!(pages.is_selected(0) && pages.is_selected(1) && pages.selected_count() == 2);
        assert!(pages.move_to(4));
        assert_eq!(order(&pages), own(&[0, 2, 4, 1, 3]));
        assert!(!pages.shift(true));
        assert!(pages.shift(false));
        assert_eq!(order(&pages), own(&[0, 2, 1, 3, 4]));
        for _ in 0..3 {
            assert!(pages.step_history(true));
        }
        assert!(!pages.step_history(true) && !pages.is_changed(5));
        assert!(pages.step_history(false) && pages.is_changed(5));
        assert_eq!(order(&pages), own(&[1, 3, 0, 2, 4]));
    }

    #[test]
    fn the_last_page_stays_and_four_turns_change_nothing() {
        let mut pages = Arrangement::new(3);
        pages.select_all();
        assert!(!pages.remove());
        for _ in 0..4 {
            assert!(pages.rotate());
        }
        assert!(!pages.is_changed(3));
        pages.select(1, Select::Only);
        pages.select(2, Select::Range);
        assert!(pages.remove() && !pages.remove());
        assert_eq!(order(&pages), own(&[0]));
    }

    #[test]
    fn added_pages_follow_the_selection_and_unused_files_are_left_out() {
        let mut pages = Arrangement::new(2);
        assert!(pages.add(1, 2));
        assert_eq!(order(&pages), [(0, 0), (1, 0), (1, 1), (0, 1)]);
        assert!(pages.remove());
        pages.move_cursor(9, Select::Only);
        assert!(pages.add(2, 1));
        assert!(!pages.add(3, MAX_ORGANIZED_PAGES));
        let (compact, used) = pages.compact();
        assert_eq!(used, [2]);
        assert_eq!(
            compact.iter().map(|page| page.source).collect::<Vec<_>>(),
            [0, 0, 1]
        );
    }
}
