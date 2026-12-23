//! Cron expressions: `0 2 * * *`, `*/15 9-17 * * mon-fri`, `@daily`.

use jiff::civil::{Date, time};
use jiff::tz::AmbiguousOffset;
use jiff::{ToSpan, Zoned};

use crate::Error;

/// Five fields: minute, hour, day of the month, month, day of the week. Each is `*`, a number, a
/// range, a step (`*/5`, `10-30/2`) or a list of them; months and days have names too, and Sunday
/// is 0 or 7. As in cron, when both days are given a date needs to match one of them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cron {
    minutes: u64,
    hours: u32,
    days: u32,
    months: u16,
    weekdays: u8,
    /// Whether the field was `*` (or a step of it).
    any_hour: bool,
    any_day: bool,
    any_weekday: bool,
}

const MONTHS: [&str; 12] = [
    "jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec",
];
const WEEKDAYS: [&str; 7] = ["sun", "mon", "tue", "wed", "thu", "fri", "sat"];

/// How far ahead a time is looked for: 29 February can be eight years away.
const DAYS: i32 = 366 * 9;

impl Cron {
    pub fn parse(text: &str) -> Result<Cron, Error> {
        let line = match text.trim() {
            "@yearly" | "@annually" => "0 0 1 1 *",
            "@monthly" => "0 0 1 * *",
            "@weekly" => "0 0 * * 0",
            "@daily" | "@midnight" => "0 0 * * *",
            "@hourly" => "0 * * * *",
            other => other,
        };
        let fields: Vec<&str> = line.split_whitespace().collect();
        let [minute, hour, day, month, weekday] = fields.as_slice() else {
            return Err(Error::new(
                text,
                "give five fields: minute, hour, day, month, weekday (0 2 * * *), or @daily",
            ));
        };
        let field = |name: &str, field: &str, low: u32, high: u32, names: &[&str]| {
            bits(field, low, high, names)
                .ok_or_else(|| Error::new(text, format!("{field}: not a {name} ({low} to {high})")))
        };
        let weekdays = field("weekday", weekday, 0, 7, &WEEKDAYS)?;
        let cron = Cron {
            minutes: field("minute", minute, 0, 59, &[])?,
            hours: field("hour", hour, 0, 23, &[])? as u32,
            days: field("day", day, 1, 31, &[])? as u32,
            months: field("month", month, 1, 12, &MONTHS)? as u16,
            weekdays: (weekdays | (weekdays >> 7)) as u8 & 0x7f,
            any_hour: hour.starts_with('*'),
            any_day: day.starts_with('*'),
            any_weekday: weekday.starts_with('*'),
        };
        let now = crate::now();
        if cron.next(&now).is_none() {
            return Err(Error::new(text, "no date matches it"));
        }
        Ok(cron)
    }

    fn matches(&self, date: Date) -> bool {
        let day = self.days & (1 << date.day()) != 0;
        let weekday = self.weekdays & (1 << date.weekday().to_sunday_zero_offset()) != 0;
        self.months & (1 << date.month()) != 0
            && match (self.any_day, self.any_weekday) {
                (false, false) => day || weekday,
                _ => day && weekday,
            }
    }

    /// The first time after `after`, in its time zone. A time that a change to summer time skips
    /// comes as much later; one that a change back repeats comes once, unless the hour is `*`.
    pub fn next(&self, after: &Zoned) -> Option<Zoned> {
        let mut date = after.date();
        for _ in 0..DAYS {
            if self.matches(date)
                && let Some(found) = self.next_on(date, after)
            {
                return Some(found);
            }
            date = date.checked_add(1.day()).ok()?;
        }
        None
    }

    fn next_on(&self, date: Date, after: &Zoned) -> Option<Zoned> {
        let zone = after.time_zone();
        let mut best: Option<Zoned> = None;
        for hour in (0..24i8).filter(|h| self.hours & (1 << h) != 0) {
            for minute in (0..60i8).filter(|m| self.minutes & (1 << m) != 0) {
                let at = zone.to_ambiguous_zoned(date.to_datetime(time(hour, minute, 0, 0)));
                let repeated = matches!(at.offset(), AmbiguousOffset::Fold { .. });
                let later = (repeated && self.any_hour).then(|| at.clone().later().ok());
                for time in [at.compatible().ok(), later.flatten()]
                    .into_iter()
                    .flatten()
                {
                    if time > *after && best.as_ref().is_none_or(|b| time < *b) {
                        best = Some(time);
                    }
                }
            }
        }
        best
    }
}

/// A field's values as bits; `None` when it is not one.
fn bits(field: &str, low: u32, high: u32, names: &[&str]) -> Option<u64> {
    let number = |text: &str| -> Option<u32> {
        let text = text.to_ascii_lowercase();
        // Names count from the field's first value: January is 1, Sunday is 0.
        let named = names.iter().position(|n| *n == text);
        let n = match named {
            Some(at) => at as u32 + low,
            None if text.bytes().all(|b| b.is_ascii_digit()) => text.parse().ok()?,
            None => return None,
        };
        (low..=high).contains(&n).then_some(n)
    };
    let mut out = 0u64;
    for part in field.split(',') {
        let (range, step) = match part.split_once('/') {
            Some((range, step)) => (range, step.parse::<u32>().ok().filter(|s| *s > 0)?),
            None => (part, 1),
        };
        let (from, to) = match range.split_once('-') {
            _ if range == "*" => (low, high),
            Some((a, b)) => (number(a)?, number(b)?),
            // `5/10` means from 5 on.
            None if part.contains('/') => (number(range)?, high),
            None => (number(range)?, number(range)?),
        };
        if from > to {
            return None;
        }
        for n in (from..=to).step_by(step as usize) {
            out |= 1 << n;
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn nexts(cron: &str, from: &str, n: usize) -> Vec<String> {
        let cron = Cron::parse(cron).unwrap();
        let mut at: Zoned = from.parse().unwrap();
        (0..n)
            .map(|_| {
                at = cron.next(&at).unwrap();
                at.strftime("%Y-%m-%d %H:%M %:z").to_string()
            })
            .collect()
    }

    const FROM: &str = "2026-12-23T12:00:00-05:00[America/New_York]"; // a Wednesday

    #[test]
    fn fields_ranges_steps_and_names() {
        assert_eq!(
            nexts("0 2 * * *", FROM, 2),
            ["2026-12-24 02:00 -05:00", "2026-12-25 02:00 -05:00"]
        );
        assert_eq!(
            nexts(
                "*/20 9-10 * * mon-fri",
                "2026-12-25T10:30:00-05:00[America/New_York]",
                2
            ),
            ["2026-12-25 10:40 -05:00", "2026-12-28 09:00 -05:00"]
        );
        assert_eq!(nexts("0 0 29 feb *", FROM, 1), ["2028-02-29 00:00 -05:00"]);
        // Both days given: either one.
        assert_eq!(
            nexts("0 0 25 * sun", FROM, 2),
            ["2026-12-25 00:00 -05:00", "2026-12-27 00:00 -05:00"]
        );
        assert_eq!(nexts("0 0 * * 7", FROM, 1), nexts("@weekly", FROM, 1));
        assert_eq!(nexts("@hourly", FROM, 1), ["2026-12-23 13:00 -05:00"]);
    }

    #[test]
    fn summer_time() {
        // 02:30 does not exist on 8 March 2026, and 01:30 comes twice on 1 November.
        let spring = "2026-03-07T12:00:00-05:00[America/New_York]";
        assert_eq!(
            nexts("30 2 * * *", spring, 2),
            ["2026-03-08 03:30 -04:00", "2026-03-09 02:30 -04:00"]
        );
        let autumn = "2026-11-01T00:45:00-04:00[America/New_York]";
        assert_eq!(
            nexts("30 1 * * *", autumn, 2),
            ["2026-11-01 01:30 -04:00", "2026-11-02 01:30 -05:00"]
        );
        assert_eq!(
            nexts("30 * * * *", autumn, 3),
            [
                "2026-11-01 01:30 -04:00",
                "2026-11-01 01:30 -05:00",
                "2026-11-01 02:30 -05:00"
            ]
        );
    }

    #[test]
    fn mistakes() {
        for bad in [
            "",
            "* * * *",
            "60 * * * *",
            "* 24 * * *",
            "* * 0 * *",
            "5-1 * * * *",
            "*/0 * * * *",
            "x * * * *",
            "0 0 31 feb *",
            "@never",
            "+5 * * * *",
        ] {
            assert!(Cron::parse(bad).is_err(), "{bad:?}");
        }
    }
}
