//! Filters from the list's column headers (V11): each column offers the values present in the
//! folder, or ranges of them, with how many items have each.

use std::collections::BTreeMap;
use std::time::SystemTime;

use crate::dates::Zoned;
use crate::entry::Entry;
use crate::group::{GroupBy, Grouping};
use crate::view::Column;

/// One line of a column's filter menu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FacetValue {
    pub label: String,
    pub count: usize,
    pub picked: bool,
}

/// What an item without the column's value is listed under.
const NONE: &str = "None";

impl Column {
    /// Whether the column's header offers a filter. Not where nearly every item differs.
    pub fn has_facets(self) -> bool {
        matches!(
            self,
            Column::Modified
                | Column::Created
                | Column::Accessed
                | Column::Size
                | Column::Kind
                | Column::Extension
                | Column::Owner
                | Column::Group
                | Column::Permissions
                | Column::Camera
                | Column::Artist
                | Column::Album
                | Column::Authors
        )
    }
}

/// The values picked, by column. An item passes when each of these columns has a picked value.
#[derive(Debug, Clone)]
pub(crate) struct Facets {
    picked: Vec<(Column, Vec<String>)>,
    dates: Grouping,
    sizes: Grouping,
}

impl Facets {
    pub fn new(now: &Zoned) -> Self {
        Self {
            picked: Vec::new(),
            dates: Grouping::new(GroupBy::Modified, &[], now),
            sizes: Grouping::new(GroupBy::Size, &[], now),
        }
    }

    /// Whether "Today" still means what it did.
    pub fn is_of(&self, now: &Zoned) -> bool {
        self.dates.today == now.date()
    }

    pub fn picked(&self) -> &[(Column, Vec<String>)] {
        &self.picked
    }

    pub fn toggle(&mut self, column: Column, label: &str) {
        let at = self.picked.iter().position(|(c, _)| *c == column);
        let Some(at) = at else {
            self.picked.push((column, vec![label.to_owned()]));
            return;
        };
        let labels = &mut self.picked[at].1;
        match labels.iter().position(|have| have == label) {
            Some(ix) => drop(labels.remove(ix)),
            None => labels.push(label.to_owned()),
        }
        if labels.is_empty() {
            self.picked.remove(at);
        }
    }

    pub fn passes(&self, e: &Entry) -> bool {
        self.passes_but(e, None)
    }

    fn passes_but(&self, e: &Entry, column: Option<Column>) -> bool {
        self.picked
            .iter()
            .filter(|(c, _)| Some(*c) != column)
            .all(|(c, labels)| labels.contains(&self.bucket(*c, e).1))
    }

    /// The values of `column` among `entries` that pass the other columns' filters, in order,
    /// and those picked that no item has now.
    pub fn values<'a>(
        &self,
        column: Column,
        entries: impl Iterator<Item = &'a Entry>,
    ) -> Vec<FacetValue> {
        let mut counts: BTreeMap<(usize, String), usize> = BTreeMap::new();
        for e in entries.filter(|e| self.passes_but(e, Some(column))) {
            *counts.entry(self.bucket(column, e)).or_default() += 1;
        }
        let picked =
            (self.picked.iter().find(|(c, _)| *c == column)).map_or(&[][..], |(_, labels)| labels);
        let mut values: Vec<_> = counts
            .into_iter()
            .map(|((_, label), count)| FacetValue {
                picked: picked.contains(&label),
                label,
                count,
            })
            .collect();
        for label in picked {
            if !values.iter().any(|value| value.label == *label) {
                values.push(FacetValue {
                    label: label.clone(),
                    count: 0,
                    picked: true,
                });
            }
        }
        values
    }

    /// The line `e` is counted under, and where it sorts: ranges in their order, then names.
    fn bucket(&self, column: Column, e: &Entry) -> (usize, String) {
        let date = |when: Option<SystemTime>| {
            let period = self.dates.period(when);
            (period, self.dates.label(period).to_owned())
        };
        let media = e.media.as_deref();
        let value = match column {
            Column::Modified => return date(e.modified),
            Column::Created => return date(e.created),
            Column::Accessed => return date(e.accessed),
            Column::Size => {
                let size = self.sizes.of(e);
                return (size, self.sizes.label(size).to_owned());
            }
            Column::Kind => Some(
                (e.type_name.as_deref())
                    .unwrap_or(if e.is_dir { "Folder" } else { "File" })
                    .to_owned(),
            ),
            Column::Extension if e.is_dir => None,
            Column::Extension => {
                (e.path.extension()).map(|ext| ext.to_string_lossy().to_lowercase())
            }
            Column::Owner => (e.owner_name.as_deref().map(str::to_owned))
                .or_else(|| e.owner.map(|id| id.to_string())),
            Column::Group => e.group.map(|id| id.to_string()),
            Column::Permissions => Some(e.permissions()),
            Column::Camera => media.and_then(|m| m.camera.as_deref()).map(str::to_owned),
            Column::Artist => media.and_then(|m| m.artist.as_deref()).map(str::to_owned),
            Column::Album => media.and_then(|m| m.album.as_deref()).map(str::to_owned),
            Column::Authors => media.and_then(|m| m.authors.as_deref()).map(str::to_owned),
            _ => None,
        };
        match value.filter(|value| !value.is_empty()) {
            Some(value) => (0, value),
            None => (1, NONE.to_owned()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Listing;

    fn now() -> Zoned {
        "2026-12-14T11:00:00[Europe/London]".parse().unwrap()
    }

    fn entry(name: &str, size: u64, date: &str) -> Entry {
        let at: Zoned = format!("{date}T09:00:00[Europe/London]").parse().unwrap();
        let path = format!("/srv/{name}");
        let mut e = Entry::new(path.into(), name.ends_with("_dir"), size, None);
        e.modified = Some(at.timestamp().into());
        e
    }

    fn listing() -> Listing {
        let mut listing = Listing::default();
        listing.add_batch(vec![
            entry("a_dir", 0, "2026-12-14"),
            entry("b.TXT", 5, "2026-12-14"),
            entry("c.txt", 5, "2026-12-13"),
            entry("d.pdf", 5_000_000, "2026-12-14"),
            entry("README", 5, "2019-01-01"),
        ]);
        listing
    }

    fn shown(listing: &Listing) -> Vec<&str> {
        let entries = listing.entries().iter();
        entries.map(|e| e.display_name.as_str()).collect()
    }

    fn values(listing: &Listing, column: Column) -> Vec<(String, usize, bool)> {
        let values = listing.facet_values(column, &now()).into_iter();
        values.map(|v| (v.label, v.count, v.picked)).collect()
    }

    fn line(label: &str, count: usize, picked: bool) -> (String, usize, bool) {
        (label.into(), count, picked)
    }

    #[test]
    fn values_have_counts_and_ranges_keep_their_order() {
        let listing = listing();
        assert_eq!(
            values(&listing, Column::Extension),
            [
                line("pdf", 1, false),
                line("txt", 2, false),
                line("None", 2, false)
            ]
        );
        assert_eq!(
            values(&listing, Column::Modified),
            [
                line("Today", 3, false),
                line("Yesterday", 1, false),
                line("2019", 1, false)
            ]
        );
        assert_eq!(
            values(&listing, Column::Size),
            [
                line("1 MB to 100 MB", 1, false),
                line("Under 10 KB", 3, false),
                line("Folders", 1, false)
            ]
        );
    }

    #[test]
    fn values_of_a_column_add_up_and_columns_narrow_each_other() {
        let mut listing = listing();
        listing.toggle_facet(Column::Extension, "txt", &now());
        assert_eq!(shown(&listing), ["b.TXT", "c.txt"]);
        listing.toggle_facet(Column::Extension, "pdf", &now());
        assert_eq!(shown(&listing), ["b.TXT", "c.txt", "d.pdf"]);
        listing.toggle_facet(Column::Modified, "Today", &now());
        assert_eq!(shown(&listing), ["b.TXT", "d.pdf"]);
        // A column's own counts ignore its own choice, not the others'.
        assert_eq!(
            values(&listing, Column::Extension),
            [
                line("pdf", 1, true),
                line("txt", 1, true),
                line("None", 1, false)
            ]
        );
        assert_eq!(
            values(&listing, Column::Modified),
            [line("Today", 2, true), line("Yesterday", 1, false)]
        );
        // The typed filter narrows them too.
        listing.set_filter("b");
        assert_eq!(shown(&listing), ["b.TXT"]);
        listing.set_filter("");
        listing.toggle_facet(Column::Modified, "Today", &now());
        listing.clear_facets();
        assert_eq!(listing.len(), 5);
        assert!(listing.facets().is_empty());
    }

    #[test]
    fn a_refresh_and_new_items_are_filtered_too() {
        let mut listing = listing();
        listing.select_only(0);
        listing.toggle_facet(Column::Extension, "txt", &now());
        // Nothing out of sight stays selected.
        assert_eq!(listing.selection_len(), 0);
        listing.clear();
        listing.add_batch(vec![entry("x.pdf", 1, "2026-12-14")]);
        assert!(listing.is_empty() && listing.total_len() == 1);
        assert_eq!(
            values(&listing, Column::Extension),
            [line("pdf", 1, false), line("txt", 0, true)]
        );
        listing.upsert(entry("y.txt", 1, "2026-12-14"));
        assert_eq!(shown(&listing), ["y.txt"]);
        // What an item is can be learned after it is listed.
        listing.clear_facets();
        listing.toggle_facet(Column::Kind, "Folder", &now());
        assert!(listing.is_empty());
        listing.update_entries(|e| {
            e.type_name = Some("Folder".into());
            true
        });
        assert_eq!(listing.len(), 2);
    }

    #[test]
    fn yesterday_moves_on_at_midnight() {
        let mut listing = listing();
        listing.toggle_facet(Column::Modified, "Yesterday", &now());
        assert_eq!(shown(&listing), ["c.txt"]);
        let next = now().checked_add(jiff::Span::new().days(1)).unwrap();
        assert!(listing.renew_facets(&next));
        assert_eq!(shown(&listing), ["a_dir", "b.TXT", "d.pdf"]);
        assert!(!listing.renew_facets(&next));
    }
}
