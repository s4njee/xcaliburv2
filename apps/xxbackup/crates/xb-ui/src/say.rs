//! Numbers and times as people read them.

use jiff::{Timestamp, Zoned, tz::TimeZone};
use std::time::Duration;

/// `2.41 TB`, `684 GB`, `12 B`.
pub fn size(bytes: u64) -> String {
    scaled(bytes as f64, &["B", "kB", "MB", "GB", "TB", "PB", "EB"])
}

/// `412,908` and `1.18 M`.
pub fn count(number: u64) -> String {
    if number >= 1_000_000 {
        return scaled(number as f64, &["", "k", "M", "G", "T", "P", "E"]);
    }
    if number >= 1000 {
        return format!("{},{:03}", number / 1000, number % 1000);
    }
    number.to_string()
}

fn scaled(mut value: f64, units: &[&str]) -> String {
    let mut unit = 0;
    // What would be shown as 1000 is one of the next unit.
    while value >= 999.5 && unit + 1 < units.len() {
        value /= 1000.;
        unit += 1;
    }
    let digits = match value {
        _ if unit == 0 => 0,
        value if value < 9.995 => 2,
        value if value < 99.95 => 1,
        _ => 0,
    };
    format!("{value:.digits$} {}", units[unit])
        .trim_end()
        .into()
}

pub fn things(number: usize, one: &str, more: &str) -> String {
    let word = if number == 1 { one } else { more };
    format!("{} {word}", count(number as u64))
}

/// `40 s`, `12 min`, `11 h`, `6 d`.
pub fn time(time: Duration) -> String {
    match time.as_secs() {
        seconds @ 0..60 => format!("{seconds} s"),
        seconds if seconds > 0 && seconds % 86_400 == 0 => format!("{} d", seconds / 86_400),
        seconds if seconds > 0 && seconds % 3600 == 0 && seconds < 172_800 => {
            format!("{} h", seconds / 3600)
        }
        seconds @ 60..5400 => format!("{} min", (seconds + 30) / 60),
        seconds @ 5400..172_800 => format!("{} h", (seconds + 1800) / 3600),
        seconds => format!("{} d", (seconds + 43_200) / 86_400),
    }
}

pub fn parse(text: &str) -> Option<Timestamp> {
    text.parse().ok()
}

/// How long ago. The clocks of two computers can differ, so this is never negative.
pub fn age(since: Timestamp, now: Timestamp) -> Duration {
    now.duration_since(since).try_into().unwrap_or_default()
}

pub fn ago(since: Timestamp, now: Timestamp) -> String {
    match age(since, now) {
        age if age.as_secs() < 10 => "now".into(),
        age => format!("{} ago", time(age)),
    }
}

/// In the time zone of the user: `14:00`, `Tue 02:00` or `2026-11-29 02:00`.
pub fn moment(time: Timestamp, now: Timestamp) -> String {
    in_zone(time, now, TimeZone::system())
}

fn in_zone(time: Timestamp, now: Timestamp, zone: TimeZone) -> String {
    let time: Zoned = time.to_zoned(zone.clone());
    let today = now.to_zoned(zone).date();
    let days = today.duration_until(time.date()).as_hours() / 24;
    let format = match days {
        0 => "%H:%M",
        -6..=6 => "%a %H:%M",
        _ => "%Y-%m-%d %H:%M",
    };
    time.strftime(format).to_string()
}

/// The first letter, for the start of a line.
pub fn capital(text: &str) -> String {
    let mut chars = text.chars();
    let first = chars.next().map(|c| c.to_uppercase().to_string());
    first.unwrap_or_default() + chars.as_str()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_and_counts() {
        for (bytes, text) in [
            (0, "0 B"),
            (999, "999 B"),
            (1000, "1.00 kB"),
            (9_996, "10.0 kB"),
            (999_499, "999 kB"),
            (999_500, "1.00 MB"),
            (2_410_000_000_000, "2.41 TB"),
            (684_000_000_000, "684 GB"),
        ] {
            assert_eq!(size(bytes), text);
        }
        assert_eq!(count(412_908), "412,908");
        assert_eq!(count(1_005), "1,005");
        assert_eq!(count(1_180_000), "1.18 M");
        assert_eq!(things(1, "plan", "plans"), "1 plan");
        assert_eq!(things(0, "plan", "plans"), "0 plans");
    }

    #[test]
    fn times() {
        let now: Timestamp = "2026-12-25T12:00:00Z".parse().unwrap();
        for (before, text) in [
            ("2026-12-25T12:00:05Z", "now"),
            ("2026-12-25T11:48:00Z", "12 min ago"),
            ("2026-12-25T01:00:00Z", "11 h ago"),
            ("2026-12-19T12:00:00Z", "6 d ago"),
        ] {
            assert_eq!(ago(parse(before).unwrap(), now), text);
        }
        for (time, text) in [
            ("2026-12-25T14:00:00Z", "14:00"),
            ("2026-12-26T02:00:00Z", "Sat 02:00"),
            ("2027-01-01T02:00:00Z", "2027-01-01 02:00"),
        ] {
            assert_eq!(in_zone(parse(time).unwrap(), now, TimeZone::UTC), text);
        }
    }
}
