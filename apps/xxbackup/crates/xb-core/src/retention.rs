//! Which snapshots a policy keeps (RET-1). The rules are those of restic's
//! `forget`: https://restic.readthedocs.io/en/stable/060_forget.html

use crate::job::{Error, Result, is_default};
use crate::snapshots::{self, Filter, Group, GroupBy, Summary, replaced};
use jiff::tz::TimeZone;
use jiff::{Span, Timestamp, Zoned};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::collections::HashMap;
use std::fmt;
use std::str::FromStr;
use xb_format::snapshot::SnapshotId;

/// How many to keep.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Count {
    Newest(u32),
    All,
}

impl Default for Count {
    fn default() -> Self {
        Self::Newest(0)
    }
}

impl FromStr for Count {
    type Err = String;
    fn from_str(text: &str) -> std::result::Result<Self, String> {
        match text {
            "unlimited" => Ok(Self::All),
            _ => text
                .parse()
                .map(Self::Newest)
                .map_err(|_| "this is not a number or unlimited".into()),
        }
    }
}

impl fmt::Display for Count {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Newest(count) => count.fmt(f),
            Self::All => f.write_str("unlimited"),
        }
    }
}

/// A length of time such as `2y5m7d3h`: years, months, days and hours.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Within {
    years: u16,
    months: u16,
    days: u16,
    hours: u16,
}

impl Within {
    fn is_zero(self) -> bool {
        self == Self::default()
    }

    fn before(self, time: &Zoned) -> Result<Zoned> {
        let span = Span::new()
            .years(self.years)
            .months(self.months)
            .days(self.days)
            .hours(self.hours);
        time.checked_sub(span)
            .map_err(|_| Error::invalid_request(format!("{self} is too long")))
    }
}

impl FromStr for Within {
    type Err = String;
    fn from_str(text: &str) -> std::result::Result<Self, String> {
        let bad = || "this is not a length of time such as 2y5m7d3h".to_owned();
        let mut within = Self::default();
        let mut rest = text;
        while !rest.is_empty() {
            let end = rest
                .find(|c: char| !c.is_ascii_digit())
                .filter(|&end| end > 0)
                .ok_or_else(bad)?;
            let number: u16 = rest[..end].parse().map_err(|_| bad())?;
            // More would be out of the range of dates.
            if number > 9999 {
                return Err(bad());
            }
            let mut after = rest[end..].chars();
            let field = match after.next() {
                Some('y') => &mut within.years,
                Some('m') => &mut within.months,
                Some('d') => &mut within.days,
                Some('h') => &mut within.hours,
                _ => return Err(bad()),
            };
            if *field != 0 {
                return Err(bad());
            }
            *field = number;
            rest = after.as_str();
        }
        if within.is_zero() {
            return Err(bad());
        }
        Ok(within)
    }
}

impl fmt::Display for Within {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (number, unit) in [
            (self.years, 'y'),
            (self.months, 'm'),
            (self.days, 'd'),
            (self.hours, 'h'),
        ] {
            if number > 0 {
                write!(f, "{number}{unit}")?;
            }
        }
        Ok(())
    }
}

/// As people type it. A count can be a number too.
macro_rules! as_text {
    ($type:ty) => {
        impl Serialize for $type {
            fn serialize<S: Serializer>(&self, to: S) -> std::result::Result<S::Ok, S::Error> {
                to.collect_str(self)
            }
        }

        impl<'de> Deserialize<'de> for $type {
            fn deserialize<D: Deserializer<'de>>(from: D) -> std::result::Result<Self, D::Error> {
                #[derive(Deserialize)]
                #[serde(untagged)]
                enum Repr {
                    Text(String),
                    Number(u32),
                }
                match Repr::deserialize(from)? {
                    Repr::Text(text) => text.parse(),
                    Repr::Number(number) => number.to_string().parse(),
                }
                .map_err(serde::de::Error::custom)
            }
        }
    };
}

as_text!(Count);
as_text!(Within);

/// Natural periods of local time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Period {
    Hour,
    Day,
    Week,
    Month,
    Year,
}

impl Period {
    /// The same for all times in one period. The offset tells the two hours
    /// apart that have the same name when summer time ends.
    fn of(self, time: &Zoned) -> (i16, i16, i8, i32) {
        let (year, month) = (time.year(), i16::from(time.month()));
        match self {
            Self::Hour => (
                year,
                time.day_of_year(),
                time.hour(),
                time.offset().seconds(),
            ),
            Self::Day => (year, time.day_of_year(), 0, 0),
            Self::Week => {
                let week = time.date().iso_week_date();
                (week.year(), week.week().into(), 0, 0)
            }
            Self::Month => (year, month, 0, 0),
            Self::Year => (year, 0, 0, 0),
        }
    }
}

const PERIODS: [(Period, &str); 5] = [
    (Period::Hour, "hourly"),
    (Period::Day, "daily"),
    (Period::Week, "weekly"),
    (Period::Month, "monthly"),
    (Period::Year, "yearly"),
];

/// A snapshot stays if any of these wants it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Policy {
    #[serde(skip_serializing_if = "is_default")]
    pub last: Count,
    #[serde(skip_serializing_if = "is_default")]
    pub hourly: Count,
    #[serde(skip_serializing_if = "is_default")]
    pub daily: Count,
    #[serde(skip_serializing_if = "is_default")]
    pub weekly: Count,
    #[serde(skip_serializing_if = "is_default")]
    pub monthly: Count,
    #[serde(skip_serializing_if = "is_default")]
    pub yearly: Count,
    /// All snapshots in this time before the newest.
    #[serde(skip_serializing_if = "is_default")]
    pub within: Within,
    /// The newest of each hour in this time, and so on.
    #[serde(skip_serializing_if = "is_default")]
    pub within_hourly: Within,
    #[serde(skip_serializing_if = "is_default")]
    pub within_daily: Within,
    #[serde(skip_serializing_if = "is_default")]
    pub within_weekly: Within,
    #[serde(skip_serializing_if = "is_default")]
    pub within_monthly: Within,
    #[serde(skip_serializing_if = "is_default")]
    pub within_yearly: Within,
    /// Any of these sets of tags, as in [`Filter`].
    #[serde(skip_serializing_if = "is_default")]
    pub tags: Vec<Vec<String>>,
}

/// What becomes of a snapshot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Decision {
    pub snapshot: Summary,
    /// Why it stays. Without any it goes.
    pub reasons: Vec<String>,
}

impl Decision {
    pub fn is_kept(&self) -> bool {
        !self.reasons.is_empty()
    }
}

/// The snapshots that a plan does not keep.
pub fn gone(plan: &[(Group, Vec<Decision>)]) -> Result<Vec<SnapshotId>> {
    plan.iter()
        .flat_map(|(_, decisions)| decisions)
        .filter(|decision| !decision.is_kept())
        .map(|decision| Ok(decision.snapshot.id.parse()?))
        .collect()
}

/// One rule that keeps the newest snapshot of each period.
struct Rule {
    /// `None` counts every snapshot as its own period.
    period: Option<Period>,
    count: Count,
    after: Option<Zoned>,
    last: Option<(i16, i16, i8, i32)>,
    reason: String,
}

impl Policy {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    fn rules(&self, newest: &Zoned) -> Result<Vec<Rule>> {
        let mut rules = vec![Rule {
            period: None,
            count: self.last,
            after: None,
            last: None,
            reason: "last snapshot".into(),
        }];
        let counts = [
            self.hourly,
            self.daily,
            self.weekly,
            self.monthly,
            self.yearly,
        ];
        for ((period, name), count) in PERIODS.into_iter().zip(counts) {
            rules.push(Rule {
                period: Some(period),
                count,
                after: None,
                last: None,
                reason: format!("{name} snapshot"),
            });
        }
        let withins = [
            self.within_hourly,
            self.within_daily,
            self.within_weekly,
            self.within_monthly,
            self.within_yearly,
        ];
        for ((period, name), within) in PERIODS.into_iter().zip(withins) {
            if !within.is_zero() {
                rules.push(Rule {
                    period: Some(period),
                    count: Count::All,
                    after: Some(within.before(newest)?),
                    last: None,
                    reason: format!("{name} within {within}"),
                });
            }
        }
        Ok(rules)
    }

    /// Decide about snapshots that belong together. The result has the oldest
    /// first. Hours, days and so on are those of `zone`.
    ///
    /// A prune that was interrupted leaves two versions of a snapshot. They
    /// count as one, or the second would push out another snapshot, and both
    /// stay or go.
    pub fn apply(
        &self,
        mut snapshots: Vec<Summary>,
        now: Timestamp,
        zone: &TimeZone,
    ) -> Result<Vec<Decision>> {
        snapshots::sort(&mut snapshots);
        let order: HashMap<String, usize> = snapshots
            .iter()
            .enumerate()
            .map(|(at, snapshot)| (snapshot.id.clone(), at))
            .collect();
        let replaced = replaced(&snapshots);
        let (old, single): (Vec<_>, _) = snapshots
            .into_iter()
            .partition(|snapshot| replaced.contains_key(&snapshot.id));
        let mut decisions = self.decide(single, now, zone)?;
        if old.is_empty() {
            return Ok(decisions);
        }
        let kept: HashMap<String, bool> = decisions
            .iter()
            .map(|it| (it.snapshot.id.clone(), it.is_kept()))
            .collect();
        for snapshot in old {
            let mut last = &snapshot.id;
            while let Some(new) = replaced.get(last) {
                last = new;
            }
            // In doubt it stays.
            let stays = kept.get(last).copied().unwrap_or(true);
            let reasons = stays.then(|| format!("until prune, as {last}"));
            decisions.push(Decision {
                reasons: reasons.into_iter().collect(),
                snapshot,
            });
        }
        decisions.sort_by_key(|it| order.get(&it.snapshot.id).copied());
        Ok(decisions)
    }

    /// About sorted snapshots.
    fn decide(
        &self,
        mut snapshots: Vec<Summary>,
        now: Timestamp,
        zone: &TimeZone,
    ) -> Result<Vec<Decision>> {
        snapshots.reverse();
        // A wrong clock must not make all the others look old.
        let newest = snapshots
            .iter()
            .map(Summary::instant)
            .find(|time| *time <= now)
            .unwrap_or(now)
            .to_zoned(zone.clone());
        let within = (!self.within.is_zero())
            .then(|| self.within.before(&newest))
            .transpose()?;
        let mut rules = self.rules(&newest)?;
        let count = snapshots.len();
        let mut decisions = Vec::with_capacity(count);
        for (i, snapshot) in snapshots.into_iter().enumerate() {
            let time = snapshot.instant().to_zoned(zone.clone());
            let oldest = i + 1 == count;
            let mut reasons = Vec::new();
            for tags in &self.tags {
                let wanted = Filter {
                    tags: vec![tags.clone()],
                    ..Filter::default()
                };
                if wanted.matches(&snapshot) {
                    reasons.push(if tags.iter().all(String::is_empty) {
                        "has no tags".into()
                    } else {
                        format!("has tags {}", tags.join(","))
                    });
                }
            }
            if within.as_ref().is_some_and(|start| time > *start) {
                reasons.push(format!("within {}", self.within));
            }
            for rule in &mut rules {
                if rule.count == Count::Newest(0)
                    || rule.after.as_ref().is_some_and(|start| time <= *start)
                {
                    continue;
                }
                let period = rule.period.map(|period| period.of(&time));
                let same = period.is_some() && period == rule.last;
                // The oldest one makes the history as long as it can be while
                // the rule could keep more.
                if same && !oldest {
                    continue;
                }
                rule.last = period;
                if let Count::Newest(left) = &mut rule.count {
                    *left -= 1;
                }
                reasons.push(if same {
                    format!("oldest {}", rule.reason)
                } else {
                    rule.reason.clone()
                });
            }
            decisions.push(Decision { snapshot, reasons });
        }
        decisions.reverse();
        Ok(decisions)
    }

    /// Decide about each group by itself. A group of which nothing would be
    /// left is an error unless `remove_all`.
    pub fn plan(
        &self,
        snapshots: Vec<Summary>,
        by: GroupBy,
        remove_all: bool,
    ) -> Result<Vec<(Group, Vec<Decision>)>> {
        if self.is_empty() && !remove_all {
            return Err(Error::invalid_request(
                "the policy would keep nothing. Say what to keep, or which snapshots to forget",
            ));
        }
        let (now, zone) = (Timestamp::now(), TimeZone::system());
        by.split(snapshots)
            .into_iter()
            .map(|(group, members)| {
                let decisions = self.apply(members, now, &zone)?;
                if !remove_all && !decisions.iter().any(Decision::is_kept) {
                    return Err(Error::invalid_request(
                        "the policy would keep no snapshot of a group, so nothing was changed",
                    ));
                }
                Ok((group, decisions))
            })
            .collect()
    }
}
