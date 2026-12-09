//! Points in time: `00:00`, `9:30pm`, `tomorrow 09:00`, `fri 17:00`, `2026-12-25 09:00`.
//!
//! Times are read in the time zone of `now`. A clock time alone, or a weekday, means its next
//! occurrence: the first moment after `now` when the wall clock shows it. A wall-clock time that a
//! daylight-saving change skips (01:30 when clocks go from 01:00 to 02:00) is moved forward by the
//! length of the gap (02:30), as RFC 5545 and most calendars do. One the change repeats (01:30
//! when clocks go back from 02:00 to 01:00) is the first of the two; a clock time alone is
//! whichever of the two comes next.

use jiff::civil::{Date, Time, Weekday};
use jiff::tz::{AmbiguousOffset, Offset};
use jiff::{Timestamp, Zoned};

use crate::Error;

enum Day {
    Today,
    Tomorrow,
    On(Weekday),
    Date(Date),
}

struct Clock {
    time: Time,
    /// A UTC offset written after the time (`+01:00`, `Z`), which picks one of two repeated times.
    offset: Option<Offset>,
}

const WEEKDAYS: [(Weekday, &str, &[&str]); 7] = [
    (Weekday::Monday, "Mon", &["mon", "monday"]),
    (Weekday::Tuesday, "Tue", &["tue", "tues", "tuesday"]),
    (Weekday::Wednesday, "Wed", &["wed", "weds", "wednesday"]),
    (
        Weekday::Thursday,
        "Thu",
        &["thu", "thur", "thurs", "thursday"],
    ),
    (Weekday::Friday, "Fri", &["fri", "friday"]),
    (Weekday::Saturday, "Sat", &["sat", "saturday"]),
    (Weekday::Sunday, "Sun", &["sun", "sunday"]),
];

/// Reads a point in time, in `now`'s time zone:
///
/// - a clock time, meaning its next occurrence: `00:00`, `9:30`, `21:30:15`, `9am`, `9:30 pm`,
///   `noon`, `midnight`;
/// - a day, at midnight or at a clock time: `today 18:00`, `tomorrow 09:00`, `fri 17:00` (the next
///   Friday when that time is still to come), `2026-12-25`, `2026-12-25 09:00`,
///   `2026-12-25T09:00`;
/// - `now`.
///
/// A time with a UTC offset (`2026-10-25 01:30:00+00:00`, `…Z`) is that exact instant. A date or
/// `today` may name a time that has passed: the caller decides what that means.
pub fn parse_time(text: &str, now: &Zoned) -> Result<Zoned, Error> {
    let fail = |message: String| Error::new(text, message);
    let lower = text.trim().to_ascii_lowercase();
    if lower == "now" {
        return Ok(now.clone());
    }
    let mut words: Vec<String> = Vec::new();
    for word in lower.split_whitespace() {
        if matches!(word, "am" | "pm") && !words.is_empty() {
            let last = words.last_mut().unwrap();
            last.push_str(word);
        } else if word.len() > 11 && word.as_bytes()[10] == b't' && is_iso_date(&word[..10]) {
            words.push(word[..10].to_string());
            words.push(word[11..].to_string());
        } else {
            words.push(word.to_string());
        }
    }
    if words.is_empty() {
        return Err(fail(
            "empty: write a time such as 09:00 or tomorrow 09:00".into(),
        ));
    }
    let (mut day, mut clock) = (None, None);
    for word in &words {
        if let Some(d) = parse_day(word).map_err(fail)? {
            if day.replace(d).is_some() {
                return Err(fail("two days given".into()));
            }
        } else if let Some(c) = parse_clock(word).map_err(fail)? {
            if clock.replace(c).is_some() {
                return Err(fail("two times given".into()));
            }
        } else if word.chars().all(|c| c.is_ascii_digit()) {
            return Err(fail(format!(
                "{word:?} is not a time: write {word}:00, or {word}m for a duration"
            )));
        } else {
            return Err(fail(format!(
                "{word:?} is not a time or day: write 09:00, 9am, today, tomorrow, a weekday or 2026-12-25"
            )));
        }
    }
    let tz = now.time_zone().clone();
    let today = now.date();
    let date_of = |day: &Day| -> Result<Option<Date>, Error> {
        Ok(match day {
            Day::Today => Some(today),
            Day::Tomorrow => Some(today.tomorrow().map_err(|e| fail(e.to_string()))?),
            Day::Date(d) => Some(*d),
            Day::On(_) => None,
        })
    };
    let time = clock.as_ref().map_or(Time::midnight(), |c| c.time);
    if let Some(offset) = clock.as_ref().and_then(|c| c.offset) {
        let Some(date) = day.as_ref().map(date_of).transpose()?.flatten() else {
            return Err(fail(
                "a time with a UTC offset needs a date: 2026-10-25 01:30+00:00".into(),
            ));
        };
        let instant = offset
            .to_timestamp(date.to_datetime(time))
            .map_err(|e| fail(e.to_string()))?;
        return Ok(instant.to_zoned(tz));
    }
    if let Some(day) = &day
        && let Some(date) = date_of(day)?
    {
        return tz
            .to_ambiguous_zoned(date.to_datetime(time))
            .compatible()
            .map_err(|e| fail(e.to_string()));
    }
    // The first date, from today on, with a moment after `now` that shows `time`.
    let weekday = match day {
        Some(Day::On(w)) => Some(w),
        _ => None,
    };
    let mut date = today;
    for _ in 0..=8 {
        if weekday.is_none_or(|w| date.weekday() == w) {
            let local = tz.to_ambiguous_zoned(date.to_datetime(time));
            let candidates = match local.offset() {
                AmbiguousOffset::Fold { .. } => vec![local.clone().earlier(), local.later()],
                _ => vec![local.compatible()],
            };
            for candidate in candidates {
                let candidate = candidate.map_err(|e| fail(e.to_string()))?;
                if candidate > *now {
                    return Ok(candidate);
                }
            }
        }
        date = date.tomorrow().map_err(|e| fail(e.to_string()))?;
    }
    Err(fail("no such time in the next week".into()))
}

fn is_iso_date(word: &str) -> bool {
    let b = word.as_bytes();
    b.len() == 10
        && b[4] == b'-'
        && b[7] == b'-'
        && b.iter()
            .enumerate()
            .all(|(i, c)| i == 4 || i == 7 || c.is_ascii_digit())
}

fn parse_day(word: &str) -> Result<Option<Day>, String> {
    Ok(Some(match word {
        "today" => Day::Today,
        "tomorrow" => Day::Tomorrow,
        _ if is_iso_date(word) => Day::Date(
            word.parse()
                .map_err(|_| format!("{word:?} is not a date on the calendar"))?,
        ),
        _ => match WEEKDAYS.iter().find(|(_, _, names)| names.contains(&word)) {
            Some((w, _, _)) => Day::On(*w),
            None => return Ok(None),
        },
    }))
}

fn parse_clock(word: &str) -> Result<Option<Clock>, String> {
    match word {
        "noon" => {
            return Ok(Some(Clock {
                time: Time::constant(12, 0, 0, 0),
                offset: None,
            }));
        }
        "midnight" => {
            return Ok(Some(Clock {
                time: Time::midnight(),
                offset: None,
            }));
        }
        _ => {}
    }
    if !word.starts_with(|c: char| c.is_ascii_digit()) {
        return Ok(None);
    }
    let (body, offset) = if let Some(body) = word.strip_suffix('z') {
        (body, Some(Offset::UTC))
    } else if let Some(at) = word.rfind(['+', '-']) {
        (&word[..at], Some(parse_offset(&word[at..])?))
    } else {
        (word, None)
    };
    let (body, half) = match (body.strip_suffix("am"), body.strip_suffix("pm")) {
        (Some(b), _) => (b, Some(false)),
        (_, Some(b)) => (b, Some(true)),
        _ => (body, None),
    };
    if half.is_some() && offset.is_some() {
        return Err(format!("{word:?}: use 24-hour time with a UTC offset"));
    }
    let fields: Vec<&str> = body.split(':').collect();
    if fields.len() == 1 && half.is_none() {
        // A bare number is not a clock time; the caller says what to write.
        return Ok(None);
    }
    let number = |s: &str, digits: std::ops::RangeInclusive<usize>| -> Option<i8> {
        (digits.contains(&s.len()) && s.chars().all(|c| c.is_ascii_digit()))
            .then(|| s.parse().ok())
            .flatten()
    };
    let bad = || format!("{word:?} is not a time: write 09:00, 21:30:15 or 9:30pm");
    let hour = number(fields[0], 1..=2).ok_or_else(bad)?;
    let minute = fields
        .get(1)
        .map_or(Some(0), |m| number(m, 2..=2))
        .ok_or_else(bad)?;
    let second = fields
        .get(2)
        .map_or(Some(0), |s| number(s, 2..=2))
        .ok_or_else(bad)?;
    if fields.len() > 3 {
        return Err(bad());
    }
    let hour = match half {
        Some(pm) if (1..=12).contains(&hour) => hour % 12 + if pm { 12 } else { 0 },
        Some(_) => return Err(format!("{word:?}: a 12-hour time runs from 1 to 12")),
        None => hour,
    };
    if hour > 23 || minute > 59 || second > 59 {
        return Err(format!("{word:?} is not a time of day"));
    }
    Ok(Some(Clock {
        time: Time::constant(hour, minute, second, 0),
        offset,
    }))
}

fn parse_offset(text: &str) -> Result<Offset, String> {
    let bad = || format!("{text:?} is not a UTC offset: write +01:00 or -05:00");
    let sign: i32 = if text.starts_with('-') { -1 } else { 1 };
    let (h, m) = text[1..].split_once(':').ok_or_else(bad)?;
    if h.len() != 2 || m.len() != 2 {
        return Err(bad());
    }
    let (h, m): (i32, i32) = (h.parse().map_err(|_| bad())?, m.parse().map_err(|_| bad())?);
    if h > 25 || m > 59 {
        return Err(bad());
    }
    Offset::from_seconds(sign * (h * 3600 + m * 60)).map_err(|_| bad())
}

/// `time` as [`parse_time`] reads it back from `now`, to the second, in `now`'s time zone:
/// `14:05` (later today), `today 08:00` (earlier today), `tomorrow 09:00`, `Mon 09:00` (within a
/// week), `2026-12-25 09:00`. A time the short forms would not name exactly (the second of two
/// repeated wall-clock times) is written with its UTC offset: `2026-10-25 01:30:00+00:00`.
pub fn format_time(time: &Zoned, now: &Zoned) -> String {
    let tz = now.time_zone().clone();
    let time = Timestamp::from_second(time.timestamp().as_second())
        .map_or_else(|_| time.clone(), |t| t.to_zoned(tz));
    let clock = if time.second() == 0 {
        format!("{:02}:{:02}", time.hour(), time.minute())
    } else {
        format!(
            "{:02}:{:02}:{:02}",
            time.hour(),
            time.minute(),
            time.second()
        )
    };
    let days = now
        .date()
        .until(time.date())
        .map_or(i64::MAX, |span| i64::from(span.get_days()));
    let short = match days {
        0 if time > *now => clock,
        0 => format!("today {clock}"),
        1 => format!("tomorrow {clock}"),
        2..=6 => {
            let name = WEEKDAYS
                .iter()
                .find(|(w, _, _)| *w == time.weekday())
                .map_or("", |(_, n, _)| n);
            format!("{name} {clock}")
        }
        _ => format!("{} {clock}", time.date()),
    };
    if parse_time(&short, now).as_ref() == Ok(&time) {
        return short;
    }
    let offset = time.offset().seconds();
    format!(
        "{} {:02}:{:02}:{:02}{}{:02}:{:02}",
        time.date(),
        time.hour(),
        time.minute(),
        time.second(),
        if offset < 0 { '-' } else { '+' },
        offset.abs() / 3600,
        offset.abs() / 60 % 60
    )
}
