//! The model behind one open location (plan §4.3): sorted entries plus a selection keyed by
//! path, so re-sorts, streamed batches, filtering and watcher updates never lose or shift the
//! selection.
//!
//! `entries()` is what the view shows: the sorted entries that pass the filter. Entries the
//! filter hides are kept aside (unsorted) and come back when the filter changes.

use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::path::{Path, PathBuf};

use crate::entry::Entry;
use crate::facet::{FacetValue, Facets};
use crate::fs::merge_sorted_by;
use crate::group::{GroupBy, Grouping, Section};
use crate::names;
use crate::view::{Column, SortSpec};

mod tree;

#[derive(Debug, Default)]
pub struct Listing {
    entries: Vec<Entry>,
    filtered_out: Vec<Entry>,
    /// Lower-cased filter text; empty = no filter.
    filter: String,
    /// What the column headers filter by (V11), while they do.
    facets: Option<Facets>,
    sort: SortSpec,
    /// Hidden items after the others (settings backlog S1).
    hidden_last: bool,
    /// Groups with headings come before the sort (MAC-A14).
    grouping: Option<Grouping>,
    /// The folders whose items are listed under them (see `tree`).
    open: HashSet<PathBuf>,
    selected: HashSet<PathBuf>,
    /// Anchor for shift-range selection.
    anchor: Option<PathBuf>,
    /// The keyboard cursor: where arrow keys move from (differs from the anchor while
    /// shift-extending).
    cursor: Option<PathBuf>,
    /// Still receiving batches from the lister.
    pub loading: bool,
}

/// How a rubber band combines with the selection it started from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BandMode {
    /// Plain drag: the band is the selection.
    Replace,
    /// Shift-drag: add to the selection.
    Add,
    /// Ctrl-drag: toggle what the band covers.
    Toggle,
}

impl Listing {
    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }

    /// Visible (filtered) count.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Everything listed, including what the filter hides.
    pub fn total_len(&self) -> usize {
        self.entries.len() + self.filtered_out.len()
    }

    pub fn clear(&mut self) {
        self.entries.clear();
        self.filtered_out.clear();
        self.open.clear();
        self.selected.clear();
        self.anchor = None;
        self.cursor = None;
    }

    pub fn sort(&self) -> SortSpec {
        self.sort
    }

    /// Re-sort in place (stable); selection is by path so it is unaffected.
    pub fn set_sort(&mut self, sort: SortSpec) {
        if sort != self.sort {
            self.sort = sort;
            self.resort();
        }
    }

    /// Sort hidden items after the others (within folders first), or among them.
    pub fn set_hidden_last(&mut self, on: bool) {
        if on != self.hidden_last {
            self.hidden_last = on;
            self.resort();
        }
    }

    /// Put the items in groups, or no longer. Returns whether the order may have changed, as
    /// it also does when a new day begins.
    pub fn set_group(
        &mut self,
        by: Option<GroupBy>,
        tags: &[String],
        now: &crate::dates::Zoned,
    ) -> bool {
        let same = match (&self.grouping, by) {
            (Some(have), Some(by)) => have.is(by, tags, now),
            (None, None) => true,
            _ => false,
        };
        if same {
            return false;
        }
        if by.is_some() {
            self.close_folders();
        }
        self.grouping = by.map(|by| Grouping::new(by, tags, now));
        self.resort();
        true
    }

    /// The groups in order; none while not grouped.
    pub fn sections(&self) -> Vec<Section> {
        (self.grouping.as_ref()).map_or_else(Vec::new, |g| g.sections(&self.entries))
    }

    /// The listing's order: groups, then the sort, with hidden items last if asked.
    fn order(&self) -> impl Fn(&Entry, &Entry) -> std::cmp::Ordering + use<> {
        let (sort, hidden_last) = (self.sort, self.hidden_last);
        let grouping = self.grouping.clone();
        move |a, b| {
            let groups = match &grouping {
                Some(grouping) => grouping.of(a).cmp(&grouping.of(b)),
                None => std::cmp::Ordering::Equal,
            };
            groups.then_with(|| sort.cmp_hidden(a, b, hidden_last))
        }
    }

    fn resort(&mut self) {
        let order = self.order();
        self.entries.sort_by(order);
        self.arrange();
    }

    pub fn filter(&self) -> &str {
        &self.filter
    }

    fn passes(&self, e: &Entry) -> bool {
        self.facets.as_ref().is_none_or(|facets| facets.passes(e)) && self.passes_typed(e)
    }

    fn passes_typed(&self, e: &Entry) -> bool {
        self.filter.is_empty()
            || names::matching(&e.display_name).contains(&self.filter)
            // A folder shown in the user's language is also found by its real name.
            || (e.is_dir && cfg!(target_os = "macos"))
                && names::matching(&e.name.to_string_lossy()).contains(&self.filter)
    }

    /// Filter-as-you-type: case-insensitive substring of the name. Hidden entries leave the
    /// selection so actions never touch what the user can't see.
    pub fn set_filter(&mut self, text: &str) {
        let text = names::matching(text);
        if text == self.filter {
            return;
        }
        self.filter = text;
        self.refilter();
    }

    /// The values picked in the column headers (V11).
    pub fn facets(&self) -> &[(Column, Vec<String>)] {
        self.facets.as_ref().map_or(&[], |facets| facets.picked())
    }

    /// Whether anything is filtered out, by name or from the headers.
    pub fn is_filtered(&self) -> bool {
        !self.filter.is_empty() || self.facets.is_some()
    }

    /// What `column` can be filtered by here, with how many items have each.
    pub fn facet_values(&self, column: Column, now: &crate::dates::Zoned) -> Vec<FacetValue> {
        let none;
        let facets = match &self.facets {
            Some(facets) => facets,
            None => {
                none = Facets::new(now);
                &none
            }
        };
        let all = self.entries.iter().chain(&self.filtered_out);
        facets.values(column, all.filter(|e| self.passes_typed(e)))
    }

    /// Pick a value of [`facet_values`](Self::facet_values), or no longer.
    pub fn toggle_facet(&mut self, column: Column, label: &str, now: &crate::dates::Zoned) {
        let mut facets = self.facets.take().unwrap_or_else(|| Facets::new(now));
        facets.toggle(column, label);
        self.facets = Some(facets).filter(|facets| !facets.picked().is_empty());
        self.refilter();
    }

    pub fn clear_facets(&mut self) {
        if self.facets.take().is_some() {
            self.refilter();
        }
    }

    /// Follow the date: what "Today" picks changes at midnight. Returns whether it did.
    pub fn renew_facets(&mut self, now: &crate::dates::Zoned) -> bool {
        let Some(old) = self.facets.as_ref().filter(|facets| !facets.is_of(now)) else {
            return false;
        };
        let mut new = Facets::new(now);
        for (column, labels) in old.picked() {
            for label in labels {
                new.toggle(*column, label);
            }
        }
        self.facets = Some(new);
        self.refilter();
        true
    }

    fn refilter(&mut self) {
        self.close_gone();
        let mut all = std::mem::take(&mut self.entries);
        all.append(&mut self.filtered_out);
        let (mut shown, mut hidden): (Vec<Entry>, Vec<Entry>) =
            all.into_iter().partition(|e| self.passes(e));
        let holders = self.holders(shown.iter());
        if !holders.is_empty() {
            shown.extend(hidden.extract_if(.., |e| holders.contains(&e.path)));
        }
        for e in &hidden {
            self.selected.remove(&e.path);
        }
        self.filtered_out = hidden;
        self.entries = shown;
        self.resort();
        if self
            .anchor
            .as_ref()
            .is_some_and(|a| self.index_of(a).is_none())
        {
            self.anchor = None;
        }
        if self
            .cursor
            .as_ref()
            .is_some_and(|c| self.index_of(c).is_none())
        {
            self.cursor = None;
        }
    }

    /// Merge a streamed batch (or a watcher batch of new entries).
    pub fn add_batch(&mut self, batch: Vec<Entry>) {
        if self.has_open() {
            self.filtered_out.extend(batch);
            self.refilter();
            return;
        }
        let (shown, hidden): (Vec<Entry>, Vec<Entry>) =
            batch.into_iter().partition(|e| self.passes(e));
        self.filtered_out.extend(hidden);
        let order = self.order();
        merge_sorted_by(&mut self.entries, shown, order);
    }

    pub fn index_of(&self, path: &Path) -> Option<usize> {
        // Paths are unique; a linear scan is only used for single lookups (watch events,
        // selection anchor).
        self.entries.iter().position(|e| e.path == path)
    }

    /// Like [`index_of`](Self::index_of), for an item something else named: one just made or
    /// copied here. macOS gives some names back with their accents spelled differently, so if
    /// nothing has exactly this name, the one that is the same to the disk is meant.
    pub fn find(&self, path: &Path) -> Option<usize> {
        self.index_of(path).or_else(|| {
            let (folder, name) = (path.parent()?, path.file_name()?);
            self.entries.iter().position(|e| {
                e.path.parent() == Some(folder)
                    && e.path
                        .file_name()
                        .is_some_and(|have| names::STORED.same(have, name))
            })
        })
    }

    /// Insert or replace one entry (watcher create/modify).
    pub fn upsert(&mut self, entry: Entry) {
        self.take(&entry.path);
        if self.has_open() {
            self.add_batch(vec![entry]);
            return;
        }
        if !self.passes(&entry) {
            self.selected.remove(&entry.path);
            self.filtered_out.push(entry);
            return;
        }
        let order = self.order();
        let ix = self
            .entries
            .binary_search_by(|probe| order(probe, &entry))
            .unwrap_or_else(|i| i);
        self.entries.insert(ix, entry);
    }

    /// Bring `folder`'s listed items up to date with a batch of changes: each path with what is
    /// there now, or `None` if it's gone. One pass over the listing however many there are, where
    /// [`upsert`](Self::upsert) goes through it for each (MAC-T6). `adopt` gets each new entry
    /// with the listed one it replaces, to keep what a stat doesn't tell. The selection stays,
    /// except on items that are gone or filtered out.
    pub fn apply(
        &mut self,
        folder: &Path,
        changes: Vec<(PathBuf, Option<Entry>)>,
        mut adopt: impl FnMut(&mut Entry, Option<&Entry>),
    ) {
        let mut changes: HashMap<OsString, (PathBuf, Option<Entry>)> = changes
            .into_iter()
            .filter(|(path, _)| path.parent() == Some(folder))
            .filter_map(|(path, entry)| Some((path.file_name()?.to_owned(), (path, entry))))
            .collect();
        if changes.is_empty() {
            return;
        }
        let mut old = HashMap::new();
        for list in [&mut self.entries, &mut self.filtered_out] {
            for entry in list.extract_if(.., |e| {
                // The name first: comparing whole paths costs far more.
                (e.path.file_name().and_then(|name| changes.get(name)))
                    .is_some_and(|(path, _)| *path == e.path)
            }) {
                old.insert(entry.path.clone(), entry);
            }
        }
        let mut now = Vec::new();
        for (_, (path, entry)) in changes.drain() {
            match entry {
                Some(mut entry) => {
                    adopt(&mut entry, old.get(&path));
                    if !self.passes(&entry) {
                        self.selected.remove(&path);
                    }
                    now.push(entry);
                }
                None => self.forget(&path),
            }
        }
        self.add_batch(now);
    }

    fn take(&mut self, path: &Path) -> Option<Entry> {
        if let Some(ix) = self.index_of(path) {
            return Some(self.entries.remove(ix));
        }
        let ix = self.filtered_out.iter().position(|e| e.path == path)?;
        Some(self.filtered_out.swap_remove(ix))
    }

    /// Remove one entry (watcher delete / move-out). Drops it from the selection too.
    pub fn remove(&mut self, path: &Path) -> bool {
        self.forget(path);
        let had = self.take(path).is_some();
        self.close_gone();
        had
    }

    fn forget(&mut self, path: &Path) {
        self.selected.remove(path);
        if self.anchor.as_deref() == Some(path) {
            self.anchor = None;
        }
        if self.cursor.as_deref() == Some(path) {
            self.cursor = None;
        }
    }

    /// Update entries in place by path (background child counts, type names). Re-sorts when
    /// the update can change the order.
    pub fn update_entries(&mut self, mut f: impl FnMut(&mut Entry) -> bool) {
        let mut changed = false;
        for e in self.entries.iter_mut().chain(self.filtered_out.iter_mut()) {
            changed |= f(e);
        }
        if changed && self.facets.is_some() {
            self.refilter();
        } else if changed {
            self.resort();
        }
    }

    // --- selection ---------------------------------------------------------------------

    pub fn is_selected(&self, path: &Path) -> bool {
        self.selected.contains(path)
    }

    pub fn selection_len(&self) -> usize {
        self.selected.len()
    }

    /// The selected paths in no particular order, without walking the folder.
    pub fn selected_unordered(&self) -> impl Iterator<Item = &Path> {
        self.selected.iter().map(PathBuf::as_path)
    }

    /// Selected entries in display order.
    pub fn selected_entries(&self) -> Vec<&Entry> {
        if self.selected.is_empty() {
            return Vec::new();
        }
        self.entries
            .iter()
            .filter(|e| self.selected.contains(&e.path))
            .collect()
    }

    pub fn selection(&self) -> &HashSet<PathBuf> {
        &self.selected
    }

    pub fn anchor_index(&self) -> Option<usize> {
        self.anchor.as_deref().and_then(|a| self.index_of(a))
    }

    pub fn is_cursor(&self, path: &Path) -> bool {
        self.cursor.as_deref() == Some(path)
    }

    pub fn cursor_index(&self) -> Option<usize> {
        self.cursor
            .as_deref()
            .and_then(|c| self.index_of(c))
            .or_else(|| self.anchor_index())
    }

    pub fn select_only(&mut self, ix: usize) {
        if let Some(e) = self.entries.get(ix) {
            self.selected = HashSet::from([e.path.clone()]);
            self.anchor = Some(e.path.clone());
            self.cursor = Some(e.path.clone());
        }
    }

    pub fn select_path(&mut self, path: &Path) -> Option<usize> {
        let ix = self.index_of(path)?;
        self.select_only(ix);
        Some(ix)
    }

    pub fn toggle(&mut self, ix: usize) {
        if let Some(e) = self.entries.get(ix) {
            if !self.selected.remove(&e.path) {
                self.selected.insert(e.path.clone());
            }
            self.anchor = Some(e.path.clone());
            self.cursor = Some(e.path.clone());
        }
    }

    /// Shift-click / shift-arrow: select anchor..=ix, moving the cursor but not the anchor.
    pub fn select_range_to(&mut self, ix: usize) {
        if self.entries.is_empty() {
            return;
        }
        let ix = ix.min(self.entries.len() - 1);
        let a = self.anchor_index().unwrap_or(ix);
        if self.anchor_index().is_none() {
            self.anchor = Some(self.entries[ix].path.clone());
        }
        let (lo, hi) = (a.min(ix), a.max(ix));
        self.selected = self.entries[lo..=hi]
            .iter()
            .map(|e| e.path.clone())
            .collect();
        self.cursor = Some(self.entries[ix].path.clone());
    }

    pub fn select_all(&mut self) {
        self.selected = self.entries.iter().map(|e| e.path.clone()).collect();
    }

    /// Select what `pattern` matches, and nothing else; the first of them, which gets the cursor.
    pub fn select_matching(&mut self, pattern: &crate::name_pattern::NamePattern) -> Option<usize> {
        self.clear_selection();
        let hits = (self.entries.iter().enumerate())
            .filter(|(_, e)| e.path.file_name().is_some_and(|name| pattern.matches(name)));
        let hits: Vec<usize> = hits.map(|(ix, _)| ix).collect();
        self.selected = hits
            .iter()
            .map(|&ix| self.entries[ix].path.clone())
            .collect();
        let first = *hits.first()?;
        self.anchor = Some(self.entries[first].path.clone());
        self.cursor = self.anchor.clone();
        Some(first)
    }

    pub fn invert_selection(&mut self) {
        self.selected = self
            .entries
            .iter()
            .filter(|e| !self.selected.contains(&e.path))
            .map(|e| e.path.clone())
            .collect();
    }

    pub fn clear_selection(&mut self) {
        self.selected.clear();
        self.anchor = None;
        self.cursor = None;
    }

    /// Rubber band: `hits` are the indices the band covers now; `base` is the selection when
    /// the drag started.
    pub fn band_select(
        &mut self,
        base: &HashSet<PathBuf>,
        hits: impl IntoIterator<Item = usize>,
        mode: BandMode,
    ) {
        let mut sel = match mode {
            BandMode::Replace => HashSet::new(),
            BandMode::Add | BandMode::Toggle => base.clone(),
        };
        let mut last = None;
        for ix in hits {
            let Some(e) = self.entries.get(ix) else {
                continue;
            };
            if mode == BandMode::Toggle && base.contains(&e.path) {
                sel.remove(&e.path);
            } else {
                sel.insert(e.path.clone());
            }
            last = Some(e.path.clone());
        }
        self.selected = sel;
        if let Some(l) = last {
            self.anchor = Some(l.clone());
            self.cursor = Some(l);
        }
    }

    /// Move the cursor by `delta` items (arrow keys; the icon view passes ±columns for
    /// up/down). With `extend`, shift-select from the anchor. Returns the new index.
    pub fn step(&mut self, delta: isize, extend: bool) -> Option<usize> {
        if self.entries.is_empty() {
            return None;
        }
        let next = match self.cursor_index() {
            None if delta < 0 => self.entries.len() - 1,
            None => 0,
            Some(cur) => (cur as isize + delta).clamp(0, self.entries.len() as isize - 1) as usize,
        };
        self.go_to(next, extend);
        Some(next)
    }

    /// Home/End/PageUp/PageDown: jump to `ix`, extending with shift.
    pub fn go_to(&mut self, ix: usize, extend: bool) {
        if extend {
            self.select_range_to(ix);
        } else {
            self.select_only(ix);
        }
    }

    /// Type-ahead: next entry from the cursor whose name starts with `prefix` (case-insensitive).
    /// A repeated single letter cycles through matches, as in Dolphin.
    pub fn find_prefix(&self, prefix: &str) -> Option<usize> {
        let prefix = names::matching(prefix);
        let n = self.entries.len();
        if n == 0 {
            return None;
        }
        let mut chars = prefix.chars();
        let cycling = chars
            .next()
            .is_some_and(|c0| prefix.chars().count() > 1 && chars.all(|c| c == c0));
        let (needle, skip) = if cycling {
            (prefix.chars().next().unwrap().to_string(), 1)
        } else {
            (prefix.clone(), 0)
        };
        let start = self.cursor_index().map_or(0, |c| c + skip);
        (0..n)
            .map(|k| (start + k) % n)
            .find(|&i| names::matching(&self.entries[i].display_name).starts_with(&needle))
    }

    /// Total size of selected files (folders count as 0 until sizes are computed).
    pub fn selected_bytes(&self) -> u64 {
        self.selected_entries()
            .iter()
            .filter(|e| !e.is_dir)
            .map(|e| e.size)
            .sum()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::view::{Column, SortKey};

    fn e(name: &str, dir: bool) -> Entry {
        Entry::new(PathBuf::from("/d").join(name), dir, 1, None)
    }

    fn names(l: &Listing) -> Vec<&str> {
        l.entries()
            .iter()
            .map(|e| e.display_name.as_str())
            .collect()
    }

    fn sel(l: &Listing) -> Vec<&str> {
        l.selected_entries()
            .iter()
            .map(|e| e.display_name.as_str())
            .collect()
    }

    fn abcd() -> Listing {
        let mut l = Listing::default();
        l.add_batch(["a", "b", "c", "d"].iter().map(|n| e(n, false)).collect());
        l
    }

    #[test]
    fn selecting_by_pattern_replaces_the_selection_and_skips_what_is_filtered_out() {
        let pattern = |text| crate::name_pattern::NamePattern::parse(text).unwrap();
        let mut l = abcd();
        l.select_only(0);
        assert_eq!(l.select_matching(&pattern("c, D")), Some(2));
        assert_eq!(sel(&l), ["c", "d"]);
        // Shift extends from the first match.
        l.select_range_to(1);
        assert_eq!(sel(&l), ["b", "c"]);
        l.set_filter("d");
        assert_eq!(l.select_matching(&pattern("*")), Some(0));
        assert_eq!(sel(&l), ["d"]);
        assert_eq!(l.select_matching(&pattern("z")), None);
        assert!(sel(&l).is_empty());
    }

    #[test]
    fn a_batch_of_changes_is_applied_whole() {
        let at = |name: &str| Path::new("/d").join(name);
        let mut l = abcd();
        l.select_only(1);
        l.toggle(2);
        let mut b = e("b", false);
        b.size = 9;
        l.apply(
            Path::new("/d"),
            vec![
                (at("0"), None),
                (at("a"), None),
                (at("b"), Some(b)),
                (at("c"), None),
                (at("bb"), Some(e("bb", false))),
                // The later news about one item wins.
                (at("x"), Some(e("x", false))),
                (at("x"), None),
                // Not in this folder.
                (PathBuf::from("/other/d"), None),
            ],
            |new, old| assert_eq!(old.is_some(), new.display_name == "b"),
        );
        assert_eq!(names(&l), ["b", "bb", "d"]);
        assert_eq!(l.entries()[0].size, 9);
        assert_eq!(sel(&l), ["b"]);
        // What the filter hides is kept up to date as well.
        l.set_filter("b");
        l.apply(
            Path::new("/d"),
            vec![(at("d"), None), (at("e"), Some(e("e", false)))],
            |_, _| {},
        );
        assert_eq!(names(&l), ["b", "bb"]);
        l.set_filter("");
        assert_eq!(names(&l), ["b", "bb", "e"]);
    }

    #[test]
    fn hidden_items_can_sort_last_within_folders_first() {
        let entry = |name: &str, dir: bool| {
            let mut e = Entry::new(PathBuf::from(format!("/d/{name}")), dir, 0, None);
            e.hidden = name.starts_with('.');
            e
        };
        let mut l = Listing::default();
        l.add_batch(vec![
            entry(".config", true),
            entry("b", true),
            entry(".a", false),
            entry("z", false),
            entry("c", false),
        ]);
        let names = |l: &Listing| {
            l.entries()
                .iter()
                .map(|e| e.display_name.clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(names(&l), [".config", "b", ".a", "c", "z"]);
        l.set_hidden_last(true);
        assert_eq!(names(&l), ["b", ".config", "c", "z", ".a"]);
        // New entries land in the same order.
        l.upsert(entry(".b", false));
        l.upsert(entry("d", false));
        assert_eq!(names(&l), ["b", ".config", "c", "d", "z", ".a", ".b"]);
        // Descending keeps hidden items last, as folders stay first.
        l.set_sort(SortSpec::default().clicked(SortKey::Name));
        assert_eq!(names(&l), ["b", ".config", "z", "d", "c", ".b", ".a"]);
    }

    #[test]
    fn batches_merge_in_order() {
        let mut l = Listing::default();
        l.add_batch(vec![e("b", false), e("z", true)]);
        l.add_batch(vec![e("a", false), e("c", true)]);
        assert_eq!(names(&l), ["c", "z", "a", "b"]);
    }

    #[test]
    fn selection_survives_inserts_and_removals() {
        let mut l = Listing::default();
        l.add_batch(vec![e("a", false), e("c", false)]);
        l.select_only(1); // c
        l.upsert(e("b", false));
        assert_eq!(l.selected_entries()[0].display_name, "c");
        assert_eq!(l.anchor_index(), Some(2));
        assert!(l.remove(Path::new("/d/c")));
        assert_eq!(l.selection_len(), 0);
        assert_eq!(l.anchor_index(), None);
    }

    #[test]
    fn upsert_replaces_not_duplicates() {
        let mut l = Listing::default();
        l.add_batch(vec![e("a", false)]);
        let mut changed = e("a", false);
        changed.size = 99;
        l.upsert(changed);
        assert_eq!(l.len(), 1);
        assert_eq!(l.entries()[0].size, 99);
    }

    #[test]
    fn range_toggle_step_and_prefix() {
        let mut l = abcd();
        l.select_only(1);
        l.select_range_to(3);
        assert_eq!(l.selection_len(), 3);
        l.toggle(0);
        assert_eq!(l.selection_len(), 4);
        assert_eq!(l.step(1, false), Some(1));
        assert_eq!(l.step(-5, false), Some(0));
        assert_eq!(l.find_prefix("C"), Some(2));
        let mut empty = Listing::default();
        assert_eq!(empty.step(1, false), None);
    }

    #[test]
    fn shift_arrows_extend_from_anchor_and_shrink_back() {
        let mut l = abcd();
        l.select_only(1);
        l.step(1, true);
        l.step(1, true);
        assert_eq!(sel(&l), ["b", "c", "d"]);
        l.step(-1, true);
        assert_eq!(sel(&l), ["b", "c"]);
        l.step(-2, true);
        assert_eq!(sel(&l), ["a", "b"]);
        // A plain arrow collapses to the cursor's neighbour.
        l.step(1, false);
        assert_eq!(sel(&l), ["b"]);
    }

    #[test]
    fn sort_change_keeps_selection() {
        let mut l = abcd();
        l.select_only(0);
        l.set_sort(SortSpec::default().clicked(SortKey::Name));
        assert_eq!(names(&l), ["d", "c", "b", "a"]);
        assert_eq!(sel(&l), ["a"]);
        assert_eq!(l.cursor_index(), Some(3));
    }

    #[test]
    fn filter_hides_and_restores_and_routes_updates() {
        let mut l = Listing::default();
        l.add_batch(vec![e("Alpha", false), e("beta", false), e("alpine", true)]);
        l.select_all();
        l.set_filter("AL");
        assert_eq!(names(&l), ["alpine", "Alpha"]);
        assert_eq!(l.total_len(), 3);
        assert_eq!(l.selection_len(), 2, "hidden entries leave the selection");
        l.add_batch(vec![e("gamma", false), e("also", false)]);
        assert_eq!(names(&l), ["alpine", "Alpha", "also"]);
        l.upsert(e("beta", false)); // hidden one updated: stays hidden, no duplicate
        assert!(l.remove(Path::new("/d/gamma")));
        l.set_filter("");
        assert_eq!(names(&l), ["alpine", "Alpha", "also", "beta"]);
    }

    #[test]
    fn invert_and_band() {
        let mut l = abcd();
        l.select_only(0);
        l.invert_selection();
        assert_eq!(sel(&l), ["b", "c", "d"]);
        let base = l.selection().clone();
        l.band_select(&base, [0, 1], BandMode::Replace);
        assert_eq!(sel(&l), ["a", "b"]);
        l.band_select(&base, [0, 1], BandMode::Toggle);
        assert_eq!(sel(&l), ["a", "c", "d"]);
        l.band_select(&base, [0], BandMode::Add);
        assert_eq!(sel(&l), ["a", "b", "c", "d"]);
        l.band_select(&base, [], BandMode::Replace);
        assert_eq!(l.selection_len(), 0);
    }

    #[test]
    fn typeahead_cycles_on_repeated_letter() {
        let mut l = Listing::default();
        l.add_batch(
            ["bar", "baz", "box", "cat"]
                .iter()
                .map(|n| e(n, false))
                .collect(),
        );
        l.select_only(0);
        assert_eq!(l.find_prefix("ba"), Some(0));
        assert_eq!(l.find_prefix("bb"), Some(1));
        l.select_only(2);
        assert_eq!(l.find_prefix("bb"), Some(0), "wraps around");
    }

    /// S4: the Size column sorts by what it shows. Counts sort among folders, after the files'
    /// bytes; measured folders sort with the files by bytes; unmeasured ones stay last.
    #[test]
    fn size_sorts_by_what_folders_show() {
        use crate::config::FolderSize;
        let mut l = Listing::default();
        let mut many = e("big", true);
        many.size = 4096;
        many.child_count = Some(50);
        let mut few = e("small", true);
        few.size = 4096;
        few.child_count = Some(1);
        let mut tiny = e("tiny.txt", false);
        tiny.size = 2;
        let mut empty = e("empty.txt", false);
        empty.size = 0;
        l.add_batch(vec![few, many, tiny, empty]);
        let size = SortKey::Column(Column::Size);
        // Sizes start largest first.
        l.set_sort(SortSpec::default().clicked(size));
        assert_eq!(names(&l), ["tiny.txt", "empty.txt", "big", "small"]);
        l.update_entries(|e| {
            if e.is_dir {
                e.child_count = Some(if e.display_name == "big" { 0 } else { 1000 });
            }
            e.is_dir
        });
        assert_eq!(names(&l), ["tiny.txt", "empty.txt", "small", "big"]);
        l.set_sort(l.sort().clicked(size));
        assert_eq!(names(&l), ["empty.txt", "tiny.txt", "big", "small"]);

        // Sizes: bytes of folders and files together; a folder not measured yet goes last.
        l.set_sort(SortSpec {
            folder_size: FolderSize::Size,
            ..l.sort()
        });
        l.update_entries(|e| {
            if e.display_name == "big" {
                e.dir_size = Some(1);
            }
            e.is_dir
        });
        assert_eq!(names(&l), ["empty.txt", "big", "tiny.txt", "small"]);
        l.set_sort(l.sort().clicked(size));
        assert_eq!(names(&l), ["tiny.txt", "big", "empty.txt", "small"]);

        // Nothing shown: folders keep their names' order, after the files.
        l.set_sort(SortSpec {
            folder_size: FolderSize::None,
            ..l.sort()
        });
        assert_eq!(names(&l), ["tiny.txt", "empty.txt", "big", "small"]);
    }

    #[test]
    fn either_way_to_write_an_accent_is_found() {
        let mut l = Listing::default();
        for name in ["cafe\u{301}", "cage", "CAF\u{c9} 2"] {
            l.upsert(e(name, false));
        }
        for typed in ["caf\u{e9}", "cafe\u{301}", "CAFE\u{301}"] {
            assert!(l.find_prefix(typed).is_some(), "{typed:?}");
            l.set_filter(typed);
            assert_eq!(l.entries().len(), 2, "{typed:?}");
            l.set_filter("");
        }
        // Something named by its other form is found only where the disk makes them one name.
        let found = l.find(Path::new("/d/caf\u{e9}"));
        assert_eq!(found.is_some(), cfg!(target_os = "macos"));
        assert_eq!(l.find(Path::new("/d/Cage")), None);
        assert_eq!(l.find(Path::new("/other/cage")), None);
    }
}
