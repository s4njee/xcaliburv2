//! Durations: `25m`, `1h30m`, `1.5h`, `2 days 4 hours`, `500ms`.

use std::time::Duration;

use crate::Error;

const NANOS: u128 = 1_000_000_000;

/// Each unit's spellings, and its length in nanoseconds.
const UNITS: &[(&[&str], u128)] = &[
    (
        &["ms", "msec", "msecs", "millisecond", "milliseconds"],
        NANOS / 1000,
    ),
    (&["s", "sec", "secs", "second", "seconds"], NANOS),
    (&["m", "min", "mins", "minute", "minutes"], 60 * NANOS),
    (&["h", "hr", "hrs", "hour", "hours"], 3600 * NANOS),
    (&["d", "day", "days"], 86_400 * NANOS),
    (&["w", "wk", "wks", "week", "weeks"], 7 * 86_400 * NANOS),
];

/// The longest duration read: 100 years of 365.25 days.
pub const MAX: Duration = Duration::from_secs(36_525 * 86_400);

/// Reads a duration: numbers, each with a unit (`ms`, `s`, `m`, `h`, `d`, `w`, or their words:
/// `min`, `hours`, `days`…), written together or apart: `25m`, `1h30m`, `1h 30m`, `1.5h`,
/// `2 days 4 hours`. A number without a unit is refused, so `12` never silently means seconds.
pub fn parse_duration(text: &str) -> Result<Duration, Error> {
    let fail = |message: String| Error::new(text, message);
    let lower = text.trim().to_ascii_lowercase();
    let mut rest = lower.as_str();
    let mut total: u128 = 0;
    let mut parts = 0;
    while !rest.is_empty() {
        let digits = rest
            .find(|c: char| !c.is_ascii_digit() && c != '.')
            .unwrap_or(rest.len());
        let (number, after) = rest.split_at(digits);
        if number.is_empty() {
            return Err(fail(format!("expected a number at {rest:?}")));
        }
        let (whole, fraction) = number.split_once('.').unwrap_or((number, ""));
        if whole.is_empty()
            || fraction.contains('.')
            || (number.contains('.') && fraction.is_empty())
        {
            return Err(fail(format!("{number:?} is not a number")));
        }
        let after = after.trim_start();
        let letters = after
            .find(|c: char| !c.is_ascii_alphabetic())
            .unwrap_or(after.len());
        let (unit, after) = after.split_at(letters);
        if unit.is_empty() {
            return Err(fail(format!(
                "add a unit to {number}: {number}s, {number}m, {number}h or {number}d"
            )));
        }
        let Some(&(_, length)) = UNITS.iter().find(|(names, _)| names.contains(&unit)) else {
            return Err(fail(format!(
                "{unit:?} is not a unit: use ms, s, m, h, d or w"
            )));
        };
        // Exact arithmetic: 1.1h is 3960 s, not 3959.999….
        let whole: u128 = whole
            .parse()
            .map_err(|_| fail("the number is too large".into()))?;
        let mut amount = whole
            .checked_mul(length)
            .ok_or_else(|| fail("too long".into()))?;
        if !fraction.is_empty() {
            let digits = &fraction[..fraction.len().min(18)];
            let scale = 10u128.pow(digits.len() as u32);
            amount += digits
                .parse::<u128>()
                .map_err(|_| fail("bad fraction".into()))?
                * length
                / scale;
        }
        total = total
            .checked_add(amount)
            .ok_or_else(|| fail("too long".into()))?;
        parts += 1;
        rest = after.trim_start();
    }
    if parts == 0 {
        return Err(fail("empty: write a duration such as 25m or 1h30m".into()));
    }
    if total > MAX.as_nanos() {
        return Err(fail("longer than 100 years".into()));
    }
    Ok(Duration::new(
        (total / NANOS) as u64,
        (total % NANOS) as u32,
    ))
}

/// A duration exactly, in the form [`parse_duration`] reads back: `1d2h3m4.5s`, `25m`, `0.25s`,
/// `0s`.
pub fn format_duration(d: Duration) -> String {
    let secs = d.as_secs();
    let nanos = d.subsec_nanos();
    let mut out = String::new();
    for (value, unit) in [
        (secs / 86_400, 'd'),
        (secs / 3600 % 24, 'h'),
        (secs / 60 % 60, 'm'),
    ] {
        if value > 0 {
            out.push_str(&format!("{value}{unit}"));
        }
    }
    let s = secs % 60;
    if nanos > 0 {
        let fraction = format!("{nanos:09}");
        out.push_str(&format!("{s}.{}s", fraction.trim_end_matches('0')));
    } else if s > 0 || out.is_empty() {
        out.push_str(&format!("{s}s"));
    }
    out
}

/// A duration to read at a glance, rounded to its two largest units: `45s`, `4m12s`, `25m`,
/// `1h30m`, `2d3h`. It reads back with [`parse_duration`] to within that rounding.
pub fn format_short(d: Duration) -> String {
    let secs = d.as_secs_f64();
    // Round to the smallest unit shown; rounding can carry into the next range (59.6 s is 1m).
    let round = |unit: f64| (secs / unit).round() as u64 * unit as u64;
    let s = round(1.0);
    if s < 60 {
        return format!("{s}s");
    }
    if s < 3600 {
        return pair(s / 60, 'm', s % 60, 's');
    }
    let m = round(60.0);
    if m < 86_400 {
        return pair(m / 3600, 'h', m / 60 % 60, 'm');
    }
    let h = round(3600.0);
    pair(h / 86_400, 'd', h / 3600 % 24, 'h')
}

fn pair(big: u64, big_unit: char, small: u64, small_unit: char) -> String {
    if small == 0 {
        format!("{big}{big_unit}")
    } else {
        format!("{big}{big_unit}{small}{small_unit}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn secs(s: u64) -> Duration {
        Duration::from_secs(s)
    }

    #[test]
    fn durations_read_in_every_spelling() {
        let cases = [
            ("25m", secs(1500)),
            ("1h30m", secs(5400)),
            ("1h 30m", secs(5400)),
            ("1.5h", secs(5400)),
            ("1.1h", secs(3960)),
            ("2 days 4 hours", secs(2 * 86_400 + 4 * 3600)),
            ("1w", secs(7 * 86_400)),
            ("90s", secs(90)),
            ("500ms", Duration::from_millis(500)),
            ("0.25s", Duration::from_millis(250)),
            ("1 Minute", secs(60)),
            ("0s", secs(0)),
        ];
        for (text, want) in cases {
            assert_eq!(parse_duration(text), Ok(want), "{text}");
        }
    }

    #[test]
    fn bad_durations_say_what_to_write() {
        let cases = [
            ("12", "add a unit to 12: 12s, 12m"),
            ("", "empty"),
            ("5 parsecs", "\"parsecs\" is not a unit"),
            ("1..5h", "is not a number"),
            ("1.h", "is not a number"),
            ("h", "expected a number"),
            ("200y", "\"y\" is not a unit"),
            ("40000d", "longer than 100 years"),
            ("99999999999999999999999999999999999999999h", "too large"),
        ];
        for (text, want) in cases {
            let e = parse_duration(text).unwrap_err().to_string();
            assert!(e.contains(want), "{text}: {e}");
        }
    }

    #[test]
    fn durations_write_exactly_and_at_a_glance() {
        assert_eq!(format_duration(secs(0)), "0s");
        assert_eq!(format_duration(secs(5400)), "1h30m");
        assert_eq!(
            format_duration(Duration::new(93_784, 500_000_000)),
            "1d2h3m4.5s"
        );
        assert_eq!(format_duration(Duration::from_millis(250)), "0.25s");
        assert_eq!(format_short(Duration::from_millis(400)), "0s");
        assert_eq!(format_short(secs(45)), "45s");
        assert_eq!(format_short(Duration::from_millis(59_600)), "1m");
        assert_eq!(format_short(secs(252)), "4m12s");
        assert_eq!(format_short(secs(5400 + 29)), "1h30m");
        assert_eq!(format_short(secs(3 * 86_400 - 1)), "3d");
        assert_eq!(format_short(secs(2 * 86_400 + 3 * 3600 + 1000)), "2d3h");
    }
}
