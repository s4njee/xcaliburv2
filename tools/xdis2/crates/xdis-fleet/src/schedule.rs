//! Settings of a machine by the clock (backlog.md G17.1): the `[[host.xdis.schedule]]` tables of
//! hosts.toml. An entry holds between two times of its days, in the machine's time zone. Where
//! entries overlap, the later one in the file counts. Nothing here reads a clock.

use std::collections::BTreeSet;

use anyhow::{Context, Result, bail, ensure};
use serde::Deserialize;
use x_hosts::cpus::Choice;
use x_time::jiff::{
    ToSpan, Zoned,
    civil::{Date, Time, Weekday},
    tz::TimeZone,
};

use crate::host::{Cores, Percent};

/// How far ahead changes are looked for. Every week is the same but for the clocks.
const AHEAD_DAYS: i64 = 8;

/// The settings of a machine that a schedule can change.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Levels {
    pub slots: u16,
    pub min_free_mib: u64,
    pub cpus: Option<Vec<u16>>,
    pub cores: Option<Choice>,
    pub yields: bool,
    /// In percent, or no limit.
    pub cpu: Option<u8>,
    /// In bytes a second, or 0.
    pub bandwidth: u64,
}

/// An entry as hosts.toml has it.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Entry {
    #[serde(default = "every_day")]
    days: String,
    #[serde(default = "midnight")]
    from: String,
    #[serde(default = "midnight")]
    to: String,
    slots: Option<u16>,
    min_free_mib: Option<u64>,
    cores: Option<Cores>,
    #[serde(rename = "yield")]
    yields: Option<bool>,
    cpu: Option<Percent>,
    bandwidth: Option<String>,
}

fn every_day() -> String {
    "daily".into()
}

fn midnight() -> String {
    "00:00".into()
}

#[derive(Clone, Debug)]
pub(crate) struct Window {
    /// The days on which it starts.
    days: Vec<Weekday>,
    from: Time,
    /// On the next day when this is not after `from`.
    to: Time,
    patch: Patch,
}

/// The settings that a rule changes.
#[derive(Clone, Debug)]
pub(crate) struct Patch {
    slots: Option<u16>,
    min_free_mib: Option<u64>,
    cores: Option<Choice>,
    yields: Option<bool>,
    /// 100 is no limit.
    cpu: Option<u8>,
    bandwidth: Option<u64>,
}

/// The next change by the clock.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Next {
    pub at: Zoned,
    pub levels: Levels,
}

impl Window {
    pub fn new(entry: Entry) -> Result<Self> {
        let window = Self {
            days: parse_days(&entry.days)?,
            from: parse_clock(&entry.from)?,
            to: parse_clock(&entry.to)?,
            patch: Patch::new(
                entry.slots,
                entry.min_free_mib,
                entry.cores,
                entry.yields,
                entry.cpu,
                entry.bandwidth.as_deref(),
            )?,
        };
        ensure!(!window.patch.names().is_empty(), "it changes no setting");
        Ok(window)
    }

    pub fn limits_copies(&self) -> bool {
        self.patch.limits_copies()
    }

    /// When the entry holds, if it starts on `date`. A time that the clocks skip is the one after.
    fn on(&self, date: Date, zone: &TimeZone) -> Option<(Zoned, Zoned)> {
        if !self.days.contains(&date.weekday()) {
            return None;
        }
        let last = if self.to > self.from {
            date
        } else {
            date.tomorrow().ok()?
        };
        let start = date.to_datetime(self.from).to_zoned(zone.clone()).ok()?;
        let end = last.to_datetime(self.to).to_zoned(zone.clone()).ok()?;
        Some((start, end))
    }

    fn holds(&self, now: &Zoned) -> bool {
        let today = now.date();
        [today.yesterday().ok(), Some(today)]
            .into_iter()
            .flatten()
            .filter_map(|date| self.on(date, now.time_zone()))
            .any(|(start, end)| start <= *now && *now < end)
    }
}

impl Patch {
    pub fn new(
        slots: Option<u16>,
        min_free_mib: Option<u64>,
        cores: Option<Cores>,
        yields: Option<bool>,
        cpu: Option<Percent>,
        bandwidth: Option<&str>,
    ) -> Result<Self> {
        ensure!(slots.is_none_or(|slots| slots <= 32), "slots is 0 to 32");
        Ok(Self {
            slots,
            min_free_mib,
            cores: cores.map(Cores::choice).transpose()?,
            yields,
            cpu: cpu.map(Percent::number).transpose()?,
            bandwidth: bandwidth
                .map(xdis_core::bandwidth::parse)
                .transpose()
                .map_err(anyhow::Error::msg)?,
        })
    }

    pub fn limits_copies(&self) -> bool {
        self.bandwidth.is_some_and(|limit| limit > 0)
    }

    pub fn set(&self, levels: &mut Levels) {
        levels.slots = self.slots.unwrap_or(levels.slots);
        levels.min_free_mib = self.min_free_mib.unwrap_or(levels.min_free_mib);
        levels.yields = self.yields.unwrap_or(levels.yields);
        if let Some(cpu) = self.cpu {
            levels.cpu = (cpu < 100).then_some(cpu);
        }
        levels.bandwidth = self.bandwidth.unwrap_or(levels.bandwidth);
        if self.cores.is_some() {
            levels.cores = self.cores;
            levels.cpus = None;
        }
    }

    pub fn names(&self) -> BTreeSet<&'static str> {
        [
            ("slots", self.slots.is_some()),
            ("min_free_mib", self.min_free_mib.is_some()),
            ("cores", self.cores.is_some()),
            ("yield", self.yields.is_some()),
            ("cpu", self.cpu.is_some()),
            ("bandwidth", self.bandwidth.is_some()),
        ]
        .into_iter()
        .filter_map(|(name, set)| set.then_some(name))
        .collect()
    }
}

/// The settings at `now`, which is in the machine's time zone, and the names of those that the
/// schedule sets.
pub(crate) fn at(
    windows: &[Window],
    base: &Levels,
    now: &Zoned,
) -> (Levels, BTreeSet<&'static str>) {
    let mut levels = base.clone();
    let mut names = BTreeSet::new();
    for window in windows.iter().filter(|window| window.holds(now)) {
        names.extend(window.patch.names());
        window.patch.set(&mut levels);
    }
    (levels, names)
}

/// The changes of the next days, in order.
pub(crate) fn changes(windows: &[Window], base: &Levels, now: &Zoned) -> Vec<Next> {
    let mut times = BTreeSet::new();
    for days in -1..=AHEAD_DAYS {
        let Ok(date) = now.date().checked_add(days.days()) else {
            continue;
        };
        for (start, end) in windows
            .iter()
            .filter_map(|window| window.on(date, now.time_zone()))
        {
            times.extend([start, end].into_iter().filter(|time| time > now));
        }
    }
    let mut last = at(windows, base, now).0;
    let mut changes = Vec::new();
    for time in times {
        let levels = at(windows, base, &time).0;
        if levels != last {
            last = levels.clone();
            changes.push(Next { at: time, levels });
        }
    }
    changes
}

/// `mon-fri`, `sat,sun`, `fri-mon` or `daily`.
fn parse_days(text: &str) -> Result<Vec<Weekday>> {
    const WEEK: [(&str, Weekday); 7] = [
        ("mon", Weekday::Monday),
        ("tue", Weekday::Tuesday),
        ("wed", Weekday::Wednesday),
        ("thu", Weekday::Thursday),
        ("fri", Weekday::Friday),
        ("sat", Weekday::Saturday),
        ("sun", Weekday::Sunday),
    ];
    let text = text.trim().to_ascii_lowercase();
    if text == "daily" {
        return Ok(WEEK.map(|(_, day)| day).to_vec());
    }
    let number = |name: &str| {
        WEEK.iter()
            .position(|(short, _)| *short == name.trim())
            .with_context(|| {
                format!("days is such as \"mon-fri\", \"sat,sun\" or \"daily\", not {text:?}")
            })
    };
    let mut days = Vec::new();
    for part in text.split(',') {
        let (first, last) = part.split_once('-').unwrap_or((part, part));
        let (first, last) = (number(first)?, number(last)?);
        let count = (last + 7 - first) % 7 + 1;
        days.extend((first..first + count).map(|day| WEEK[day % 7].1));
    }
    Ok(days)
}

fn parse_clock(text: &str) -> Result<Time> {
    if text.trim() == "24:00" {
        return Ok(Time::midnight());
    }
    let parsed = text.trim().split_once(':').and_then(|(hour, minute)| {
        let number = |text: &str| {
            let digits = (1..=2).contains(&text.len()) && text.bytes().all(|b| b.is_ascii_digit());
            digits.then(|| text.parse::<i8>().ok()).flatten()
        };
        Time::new(number(hour)?, number(minute)?, 0, 0).ok()
    });
    match parsed {
        Some(time) => Ok(time),
        None => bail!("{text:?} is not a time such as \"09:00\""),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn windows(text: &str) -> Vec<Window> {
        #[derive(Deserialize)]
        struct File {
            schedule: Vec<Entry>,
        }
        let file: File = toml::from_str(text).unwrap();
        file.schedule
            .into_iter()
            .map(|entry| Window::new(entry).unwrap())
            .collect()
    }

    fn base() -> Levels {
        Levels {
            slots: 6,
            ..Levels::default()
        }
    }

    fn slots(windows: &[Window], now: &str) -> u16 {
        at(windows, &base(), &now.parse().unwrap()).0.slots
    }

    #[test]
    fn work_hours_hold_on_their_days() {
        let office = windows(
            "[[schedule]]\ndays = \"mon-fri\"\nfrom = \"09:00\"\nto = \"18:00\"\nslots = 2\nyield = true",
        );
        // 2026-12-21 is a Monday.
        for (time, expected) in [
            ("2026-12-21T08:59:59+01:00[Europe/Berlin]", 6),
            ("2026-12-21T09:00:00+01:00[Europe/Berlin]", 2),
            ("2026-12-21T18:00:00+01:00[Europe/Berlin]", 6),
            ("2026-12-26T12:00:00+01:00[Europe/Berlin]", 6),
        ] {
            assert_eq!(slots(&office, time), expected, "{time}");
        }
        let friday: Zoned = "2026-12-25T19:00:00+01:00[Europe/Berlin]".parse().unwrap();
        let next = &changes(&office, &base(), &friday)[0];
        assert_eq!(
            next.at.to_string(),
            "2026-12-28T09:00:00+01:00[Europe/Berlin]"
        );
        assert!(next.levels.yields && next.levels.slots == 2);
    }

    #[test]
    fn a_night_goes_over_midnight_and_over_a_change_of_the_clocks() {
        let night =
            windows("[[schedule]]\ndays = \"sat\"\nfrom = \"22:00\"\nto = \"07:00\"\nslots = 8");
        // The clocks go forward in the night to 2026-03-29, and back in that to 2026-10-25.
        for (time, expected) in [
            ("2026-03-28T06:59:00+01:00[Europe/Berlin]", 6),
            ("2026-03-28T22:00:00+01:00[Europe/Berlin]", 8),
            ("2026-03-29T06:59:00+02:00[Europe/Berlin]", 8),
            ("2026-03-29T07:00:00+02:00[Europe/Berlin]", 6),
            ("2026-10-25T06:59:00+01:00[Europe/Berlin]", 8),
            ("2026-10-25T07:00:00+01:00[Europe/Berlin]", 6),
        ] {
            assert_eq!(slots(&night, time), expected, "{time}");
        }
        let hours = |evening: &str| {
            let evening: Zoned = evening.parse().unwrap();
            let end = changes(&night, &base(), &evening)[0].at.clone();
            (end.timestamp().as_second() - evening.timestamp().as_second()) / 3600
        };
        assert_eq!(hours("2026-03-28T22:00:00+01:00[Europe/Berlin]"), 8);
        assert_eq!(hours("2026-10-24T22:00:00+02:00[Europe/Berlin]"), 10);
    }

    #[test]
    fn a_later_entry_counts_and_a_whole_day_has_no_gap() {
        let both = windows(
            "[[schedule]]\nslots = 4\n[[schedule]]\ndays = \"fri-sat, mon\"\nto = \"12:00\"\nslots = 1",
        );
        assert_eq!(slots(&both, "2026-12-21T11:00:00+00:00[UTC]"), 1);
        assert_eq!(slots(&both, "2026-12-21T12:00:00+00:00[UTC]"), 4);
        assert_eq!(slots(&both, "2026-12-22T00:00:00+00:00[UTC]"), 4);
        let monday = "2026-12-21T13:00:00+00:00[UTC]".parse().unwrap();
        let next = changes(&both, &base(), &monday);
        assert_eq!(next[0].at.to_string(), "2026-12-25T00:00:00+00:00[UTC]");
    }

    #[test]
    fn mistakes_are_refused() {
        for text in [
            "slots = 2\ndays = \"weekdays\"",
            "slots = 2\nfrom = \"9am\"",
            "slots = 2\nto = \"25:00\"",
            "slots = 40",
            "slot = 2",
            "from = \"09:00\"",
            "cores = 0",
            "cpu = 0",
            "cpu = \"half\"",
        ] {
            let entry: Result<Entry, _> = toml::from_str(text);
            assert!(
                entry.is_err() || Window::new(entry.unwrap()).is_err(),
                "{text}"
            );
        }
    }
}
