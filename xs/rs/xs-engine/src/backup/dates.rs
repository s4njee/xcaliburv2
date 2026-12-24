//! The names backups have, `2026-12-22T19-05-33` in local time, and which of them to keep.

use std::collections::BTreeSet;

/// A backup made at `seconds`, as its folder is called.
pub fn name_at(seconds: i64) -> String {
    crate::ffi::local_time(seconds).replace('/', "-").replace(' ', "T").replace(':', "-")
}

const SHAPE: &[u8; 19] = b"0000-00-00T00-00-00";

/// Whether `name` is a backup's: only those are ever listed, linked to or removed.
pub fn is_name(name: &str) -> bool {
    if name.len() != SHAPE.len() || !has_shape(name) {
        return false;
    }
    let part = |at: usize| name[at..at + 2].parse::<u32>().unwrap_or(99);
    (1..=12).contains(&part(5)) && (1..=31).contains(&part(8)) && part(11) < 24 && part(14) < 60 && part(17) <= 60
}

/// Whether `text` is the start of something shaped as a name is.
fn has_shape(text: &str) -> bool {
    text.len() <= SHAPE.len()
        && text.bytes().zip(SHAPE).all(|(byte, shape)| if *shape == b'0' { byte.is_ascii_digit() } else { byte == *shape })
}

/// `--from`: a day, or a day and a time, as people and `xs backup list` write them.
pub fn moment(text: &str) -> Result<String, String> {
    let moment = text.trim().replace(' ', "T").replace(':', "-");
    // Whole parts only: `2026-12-2` would mean the twenties.
    if has_shape(&moment) && matches!(moment.len(), 4 | 7 | 10 | 13 | 16 | 19) {
        Ok(moment)
    } else {
        Err(format!("--from={text}: write a date as 2026-12-22, or with a time as 2026-12-22T19-05"))
    }
}

/// Days from 1970-01-01 to a name's day (Howard Hinnant's `days_from_civil`).
fn days(name: &str) -> i64 {
    let number = |from: usize, to: usize| name[from..to].parse::<i64>().unwrap_or(0);
    let (year, month, day) = (number(0, 4), number(5, 7), number(8, 10));
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let of_era = year - era * 400;
    let of_year = (153 * ((month + 9) % 12) + 2) / 5 + day - 1;
    era * 146_097 + of_era * 365 + of_era / 4 - of_era / 100 + of_year - 719_468
}

/// `--keep`: how many periods of each length keep their last backup.
#[derive(Debug, PartialEq, Eq)]
pub struct Keep(Vec<(&'static str, usize)>);

const PERIODS: [&str; 6] = ["last", "hourly", "daily", "weekly", "monthly", "yearly"];

impl Keep {
    /// `daily=7,weekly=4,monthly=12`.
    pub fn parse(text: &str) -> Result<Keep, String> {
        let mut rules: Vec<(&'static str, usize)> = Vec::new();
        for rule in text.split(',') {
            let (name, count) = rule.split_once('=').unwrap_or((rule, ""));
            let period = PERIODS.iter().find(|period| **period == name.trim());
            let count = count.trim().parse::<usize>().ok().filter(|count| *count > 0);
            let (Some(period), Some(count)) = (period, count) else {
                return Err(format!(
                    "--keep={text}: write it as daily=7,weekly=4,monthly=12 (also last, hourly and yearly), each at least 1"
                ));
            };
            if rules.iter().any(|(known, _)| known == period) {
                return Err(format!("--keep={text}: {period} is there twice"));
            }
            rules.push((period, count));
        }
        Ok(Keep(rules))
    }

    /// The rules that keep each of `names`, which are oldest first. The newest is always
    /// kept: a wrong clock or rule must not take the only good backup.
    pub fn reasons<'a>(&self, names: &'a [String]) -> Vec<(&'a str, Vec<&'static str>)> {
        let mut kept: Vec<(&str, Vec<&'static str>)> = names.iter().map(|name| (name.as_str(), Vec::new())).collect();
        for &(period, count) in &self.0 {
            let mut seen = BTreeSet::new();
            for (name, reasons) in kept.iter_mut().rev() {
                let key = match period {
                    "hourly" => name[..13].to_string(),
                    "daily" => name[..10].to_string(),
                    // 1970-01-01 was a Thursday; weeks start on Monday.
                    "weekly" => (days(name) + 3).div_euclid(7).to_string(),
                    "monthly" => name[..7].to_string(),
                    "yearly" => name[..4].to_string(),
                    _ => name.to_string(),
                };
                if seen.len() == count {
                    break;
                }
                if seen.insert(key) {
                    reasons.push(period);
                }
            }
        }
        if let Some((_, reasons)) = kept.last_mut().filter(|(_, reasons)| reasons.is_empty()) {
            reasons.push("newest");
        }
        kept
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_recognised_exactly() {
        assert!(is_name(&name_at(1_766_000_000)), "{}", name_at(1_766_000_000));
        for other in [
            "latest",
            "2026-12-22",
            "2026-12-22T19-05-3",
            "2026-12-22T19-05-333",
            "2026-13-22T19-05-33",
            "2026-12-22T24-05-33",
            "2026-12-22 19:05:33",
            "2026-12-2éT19-05-3",
            "",
        ] {
            assert!(!is_name(other), "{other}");
        }
    }

    #[test]
    fn moments_are_whole_parts() {
        assert_eq!(moment("2026-12-01").unwrap(), "2026-12-01");
        assert_eq!(moment("2026-12-01 10:04").unwrap(), "2026-12-01T10-04");
        assert_eq!(moment("2026-12").unwrap(), "2026-12");
        for wrong in ["", "2026-12-1", "yesterday", "2026-12-01T1", "01/12/2026"] {
            assert!(moment(wrong).is_err(), "{wrong}");
        }
    }

    #[test]
    fn days_and_weeks() {
        assert_eq!(days("1970-01-01"), 0);
        assert_eq!(days("2000-03-01"), 11_017);
        assert_eq!(days("2026-12-22"), 20_809);
    }

    fn kept(rules: &str, names: &[&str]) -> Vec<String> {
        let names: Vec<String> = names.iter().map(|name| name.to_string()).collect();
        let keep = Keep::parse(rules).unwrap();
        keep.reasons(&names).into_iter().filter(|(_, why)| !why.is_empty()).map(|(name, _)| name.to_string()).collect()
    }

    #[test]
    fn each_period_keeps_its_last_backup() {
        // 2026-12-20 is a Sunday and 2026-12-21 a Monday.
        let names = [
            "2025-12-31T10-00-00",
            "2026-11-30T10-00-00",
            "2026-12-20T10-00-00",
            "2026-12-21T09-00-00",
            "2026-12-21T18-00-00",
            "2026-12-22T10-00-00",
        ];
        assert_eq!(kept("daily=2", &names), [names[4], names[5]]);
        assert_eq!(kept("weekly=2", &names), [names[2], names[5]]);
        assert_eq!(kept("monthly=2", &names), [names[1], names[5]]);
        assert_eq!(kept("yearly=9", &names), [names[0], names[5]]);
        assert_eq!(kept("last=1", &names), [names[5]]);
        assert_eq!(kept("daily=1,monthly=2", &names), [names[1], names[5]]);
        assert!(kept("daily=1", &[]).is_empty());
    }

    #[test]
    fn rules_that_would_keep_nothing_are_refused() {
        for wrong in ["", "daily", "daily=0", "daily=-1", "days=3", "daily=1,daily=2", "daily=1,"] {
            assert!(Keep::parse(wrong).is_err(), "{wrong}");
        }
    }
}
