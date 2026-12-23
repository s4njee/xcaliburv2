//! Items in groups with headings (MAC-A14), as Finder's "Use Groups" has them. Groups keep their
//! own order, newest or largest first; the folder's sort applies inside each.

use std::time::{Duration, SystemTime};

use jiff::civil::Date;

use crate::entry::{Entry, EntryKind};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum GroupBy {
    Kind,
    Modified,
    Size,
    /// By the first tag (MAC-S1).
    Tags,
}

impl GroupBy {
    const ALL: [GroupBy; 4] = [
        GroupBy::Kind,
        GroupBy::Modified,
        GroupBy::Size,
        GroupBy::Tags,
    ];

    /// The ways to group that this system has: entries carry their tags only on a Mac.
    pub fn offered() -> impl Iterator<Item = GroupBy> {
        let tags = cfg!(target_os = "macos");
        (Self::ALL.into_iter()).filter(move |by| tags || *by != GroupBy::Tags)
    }

    pub fn token(self) -> &'static str {
        match self {
            GroupBy::Kind => "kind",
            GroupBy::Modified => "modified",
            GroupBy::Size => "size",
            GroupBy::Tags => "tags",
        }
    }

    pub fn from_token(token: &str) -> Option<Self> {
        Self::offered().find(|by| by.token() == token)
    }

    pub fn label(self) -> &'static str {
        match self {
            GroupBy::Kind => "Kind",
            GroupBy::Modified => "Date modified",
            GroupBy::Size => "Size",
            GroupBy::Tags => "Tags",
        }
    }
}

/// A run of items under one heading.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Section {
    pub label: String,
    /// Index of its first item among the listing's.
    pub first: usize,
    pub len: usize,
}

/// How items are grouped today: what "Yesterday" means is settled once for all of them.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Grouping {
    pub by: GroupBy,
    pub today: Date,
    /// Where each period begins, latest first, with its heading.
    periods: Vec<(SystemTime, String)>,
    /// The order of the tags. A tag that isn't here comes after them with the other such tags.
    tags: Vec<String>,
}

/// Sizes from which a group begins.
const SIZES: [(u64, &str); 5] = [
    (1_000_000_000, "1 GB or more"),
    (100_000_000, "100 MB to 1 GB"),
    (1_000_000, "1 MB to 100 MB"),
    (10_000, "10 KB to 1 MB"),
    (0, "Under 10 KB"),
];

impl Grouping {
    pub fn new(by: GroupBy, tags: &[String], now: &crate::dates::Zoned) -> Self {
        let today = now.date();
        let mut periods = Vec::new();
        if by == GroupBy::Modified {
            let mut begin = |date: Option<Date>, label: String| {
                let start = date.and_then(|date| date.to_zoned(now.time_zone().clone()).ok());
                if let Some(start) = start {
                    periods.push((SystemTime::from(start.timestamp()), label));
                }
            };
            let back = |days: i32| today.checked_sub(jiff::Span::new().days(days)).ok();
            begin(Some(today), "Today".into());
            begin(back(1), "Yesterday".into());
            begin(back(7), "Previous 7 days".into());
            begin(back(30), "Previous 30 days".into());
            // Then the months of this year, and years.
            let month = back(30).unwrap_or(today);
            for number in (1..=month.month())
                .rev()
                .filter(|_| month.year() == today.year())
            {
                let first = Date::new(month.year(), number, 1).ok();
                let name = first.map(|date| date.strftime("%B").to_string());
                begin(first, name.unwrap_or_default());
            }
            let last = month.year() - i16::from(month.year() == today.year());
            for year in (1980..=last).rev() {
                begin(Date::new(year, 1, 1).ok(), year.to_string());
            }
            periods.push((SystemTime::UNIX_EPOCH, "Earlier".into()));
        }
        Self {
            by,
            today,
            periods,
            tags: tags.to_vec(),
        }
    }

    /// Whether this is what [`new`](Self::new) would return for these, today.
    pub fn is(&self, by: GroupBy, tags: &[String], now: &crate::dates::Zoned) -> bool {
        self.by == by && self.today == now.date() && (by != GroupBy::Tags || self.tags == tags)
    }

    /// Which group `e` is in, in the order they are shown.
    pub fn of(&self, e: &Entry) -> usize {
        match self.by {
            GroupBy::Kind => match e.kind {
                EntryKind::Folder => 0,
                EntryKind::Document => 1,
                EntryKind::Image => 2,
                EntryKind::Video => 3,
                EntryKind::Audio => 4,
                EntryKind::Code => 5,
                EntryKind::Archive => 6,
                EntryKind::Other => 7,
            },
            GroupBy::Size if e.is_dir => SIZES.len(),
            GroupBy::Size => SIZES
                .iter()
                .position(|(from, _)| e.size >= *from)
                .unwrap_or(0),
            GroupBy::Modified => self.period(e.modified),
            GroupBy::Tags => match e.tags.first() {
                Some(tag) => {
                    (self.tags.iter().position(|name| tag.is(name))).unwrap_or(self.tags.len())
                }
                None => self.tags.len() + 1,
            },
        }
    }

    /// Which of the periods `when` is in, for a grouping by date.
    pub fn period(&self, when: Option<SystemTime>) -> usize {
        // A moment before 1970 is as old as they come.
        let when = when.unwrap_or(SystemTime::UNIX_EPOCH - Duration::from_secs(1));
        self.periods.partition_point(|(start, _)| *start > when)
    }

    pub fn label(&self, group: usize) -> &str {
        match self.by {
            GroupBy::Kind => [
                "Folders",
                "Documents",
                "Pictures",
                "Movies",
                "Music",
                "Developer",
                "Archives",
                "Other",
            ]
            .get(group)
            .copied()
            .unwrap_or("Other"),
            GroupBy::Size => SIZES.get(group).map_or("Folders", |(_, label)| label),
            GroupBy::Modified => (self.periods.get(group)).map_or("No date", |(_, label)| label),
            GroupBy::Tags => match self.tags.get(group) {
                Some(name) => name,
                None if group == self.tags.len() => "Other tags",
                None => "No tags",
            },
        }
    }

    /// The groups of `entries`, which are in this order already. Looks at few of them.
    pub fn sections(&self, entries: &[Entry]) -> Vec<Section> {
        let mut sections = Vec::new();
        let mut first = 0;
        while let Some(entry) = entries.get(first) {
            let group = self.of(entry);
            let len = entries[first..]
                .partition_point(|e| self.of(e) <= group)
                .max(1);
            sections.push(Section {
                label: self.label(group).to_owned(),
                first,
                len,
            });
            first += len;
        }
        sections
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Listing, SortSpec};

    fn now() -> crate::dates::Zoned {
        "2026-12-14T11:00:00[Europe/London]".parse().unwrap()
    }

    fn entry(name: &str, size: u64, date: &str) -> Entry {
        let at: crate::dates::Zoned = format!("{date}T09:00:00[Europe/London]").parse().unwrap();
        let mut e = Entry::new(name.into(), name.ends_with("_dir"), size, None);
        e.modified = Some(at.timestamp().into());
        e
    }

    fn shown(by: GroupBy, entries: &[(&str, u64, &str)]) -> Vec<(String, Vec<String>)> {
        let mut listing = Listing::default();
        listing.add_batch(entries.iter().map(|(n, s, d)| entry(n, *s, d)).collect());
        listing.set_sort(SortSpec::default());
        listing.set_group(Some(by), &[], &now());
        (listing.sections().iter())
            .map(|s| {
                let names = listing.entries()[s.first..s.first + s.len].iter();
                (
                    s.label.clone(),
                    names.map(|e| e.display_name.clone()).collect(),
                )
            })
            .collect()
    }

    #[test]
    fn dates_fall_into_finders_periods() {
        let days = [
            ("a", 1, "2026-12-14"),
            ("b", 1, "2026-12-13"),
            ("c", 1, "2026-12-08"),
            ("d", 1, "2026-11-20"),
            ("e", 1, "2026-11-02"),
            ("f", 1, "2026-03-31"),
            ("g", 1, "2025-12-31"),
            ("h", 1, "2019-06-01"),
            ("i", 1, "2026-12-14"),
            ("tomorrow", 1, "2026-12-15"),
        ];
        let labels: Vec<_> = (shown(GroupBy::Modified, &days).into_iter())
            .map(|(label, names)| format!("{label}: {}", names.join(" ")))
            .collect();
        assert_eq!(
            labels,
            [
                "Today: a i tomorrow",
                "Yesterday: b",
                "Previous 7 days: c",
                "Previous 30 days: d",
                "November: e",
                "March: f",
                "2025: g",
                "2019: h",
            ]
        );
    }

    #[test]
    fn kinds_and_sizes() {
        let day = "2026-01-01";
        let files = [
            ("z_dir", 0, day),
            ("b.txt", 2_000_000_000, day),
            ("a.txt", 5, day),
            ("pic.png", 20_000, day),
        ];
        let kinds = shown(GroupBy::Kind, &files);
        let labels: Vec<&str> = kinds.iter().map(|(label, _)| label.as_str()).collect();
        assert_eq!(labels, ["Folders", "Documents", "Pictures"]);
        assert_eq!(kinds[1].1, ["a.txt", "b.txt"]);
        let sizes = shown(GroupBy::Size, &files);
        let labels: Vec<&str> = sizes.iter().map(|(label, _)| label.as_str()).collect();
        assert_eq!(
            labels,
            ["1 GB or more", "10 KB to 1 MB", "Under 10 KB", "Folders"]
        );
    }

    #[test]
    fn every_day_of_a_year_is_in_one_group_and_in_order() {
        // New Year's Day too, when "Previous 30 days" reaches into last year.
        for today in [
            "2026-01-01",
            "2026-01-31",
            "2026-02-01",
            "2026-12-31",
            "2024-02-29",
        ] {
            let now: crate::dates::Zoned = format!("{today}T00:00:00[UTC]").parse().unwrap();
            let grouping = Grouping::new(GroupBy::Modified, &[], &now);
            assert!(
                grouping.periods.windows(2).all(|w| w[0].0 >= w[1].0),
                "{today}: {:?}",
                grouping.periods
            );
        }
    }

    #[test]
    fn tags_group_in_their_own_order() {
        use crate::tags::Tag;
        let order = ["Red", "Invoice"].map(String::from);
        let mut listing = Listing::default();
        let tagged = |name: &str, tags: &[&str]| {
            let mut e = entry(name, 1, "2026-12-14");
            e.tags = tags.iter().map(|name| Tag::new(name)).collect();
            e
        };
        listing.add_batch(vec![
            tagged("a", &[]),
            tagged("b", &["invoice", "Red"]),
            tagged("c", &["Red"]),
            tagged("d", &["Unheard of"]),
        ]);
        assert!(listing.set_group(Some(GroupBy::Tags), &order, &now()));
        assert!(!listing.set_group(Some(GroupBy::Tags), &order, &now()));
        let labels: Vec<String> = listing.sections().into_iter().map(|s| s.label).collect();
        assert_eq!(labels, ["Red", "Invoice", "Other tags", "No tags"]);
        assert!(listing.set_group(Some(GroupBy::Tags), &order[..1], &now()));
        assert_eq!(listing.sections().len(), 3);
    }
}
