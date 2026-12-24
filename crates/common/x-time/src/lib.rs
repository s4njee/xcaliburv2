//! Times as every xcalibur tool reads and writes them (plan.md XC-TIME), so that `25m`, `1h30m`,
//! `00:00` and `tomorrow 09:00` mean the same in xt, xq, xdis and the rest.
//!
//! - [`parse_duration`] and [`format_duration`]: `25m`, `1h30m`, `1.5h`, `2 days`.
//! - [`parse_time`] and [`format_time`]: `00:00` (the next midnight), `9:30pm`, `tomorrow 09:00`,
//!   `fri 17:00`, `2026-12-25 09:00`, in the time zone of a given `now`.
//! - [`parse`] and [`format`]: a [`When`]: a time, a delay (`25m`, `in 25m`) or a repeat
//!   (`every 15m`).
//! - [`Cron`]: `0 2 * * *`, and the next time it comes.
//! - [`format_short`] and [`eta`]: what a progress line shows: `4m12s`, `14:05 (in 25m)`.
//!
//! What each form writes, its parser reads back: property tests check that for durations to the
//! nanosecond and for times to the second, across daylight-saving changes.

use std::fmt;
use std::time::Duration;

use jiff::Zoned;

mod cron;
mod duration;
mod instant;

pub use cron::Cron;
pub use duration::{MAX, format_duration, format_short, parse_duration};
pub use instant::{format_time, parse_time};
pub use jiff;

/// Text that is not a time or duration, with what to write instead.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Error {
    pub input: String,
    pub message: String,
}

impl Error {
    fn new(input: &str, message: impl Into<String>) -> Error {
        Error {
            input: input.trim().to_string(),
            message: message.into(),
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?}: {}", self.input, self.message)
    }
}

impl std::error::Error for Error {}

/// When to do something.
#[derive(Debug, Clone, PartialEq)]
pub enum When {
    /// At a point in time.
    At(Zoned),
    /// After a delay, counted from now.
    After(Duration),
    /// Again and again, this far apart; never zero.
    Every(Duration),
}

/// Reads `every <duration>`, `in <duration>`, a duration, or a time ([`parse_time`], in `now`'s
/// time zone).
pub fn parse(text: &str, now: &Zoned) -> Result<When, Error> {
    let trimmed = text.trim();
    let lower = trimmed.to_ascii_lowercase();
    if let Some(rest) = lower.strip_prefix("every ") {
        let d = parse_duration(rest).map_err(|e| Error::new(text, e.message))?;
        if d.is_zero() {
            return Err(Error::new(text, "a repeat must be longer than zero"));
        }
        return Ok(When::Every(d));
    }
    if lower == "every" {
        return Err(Error::new(text, "every what? write every 15m"));
    }
    if let Some(rest) = lower.strip_prefix("in ") {
        return parse_duration(rest)
            .map(When::After)
            .map_err(|e| Error::new(text, e.message));
    }
    if looks_like_duration(&lower) {
        return parse_duration(trimmed).map(When::After);
    }
    parse_time(trimmed, now).map(When::At)
}

/// A number followed by a unit, not by `:`, `-`, `am` or `pm`.
fn looks_like_duration(lower: &str) -> bool {
    lower.starts_with(|c: char| c.is_ascii_digit() || c == '.')
        && !lower.contains([':', '-', '+'])
        && !lower.ends_with("am")
        && !lower.ends_with("pm")
        && !lower.ends_with('z')
}

/// `when` as [`parse`] reads it back from `now`: a time by [`format_time`], a delay as
/// [`format_duration`] writes it, a repeat as `every <duration>`.
pub fn format(when: &When, now: &Zoned) -> String {
    match when {
        When::At(time) => format_time(time, now),
        When::After(d) => format_duration(*d),
        When::Every(d) => format!("every {}", format_duration(*d)),
    }
}

/// A time with how far away it is, for a progress line or a prompt: `14:05 (in 25m)`,
/// `tomorrow 09:00 (in 11h)`, `today 08:00 (2h ago)`.
pub fn eta(time: &Zoned, now: &Zoned) -> String {
    let gap = now.timestamp().duration_until(time.timestamp());
    let away = format_short(gap.unsigned_abs());
    if gap.is_negative() {
        format!("{} ({away} ago)", format_time(time, now))
    } else {
        format!("{} (in {away})", format_time(time, now))
    }
}

/// The moment `remaining` from `now` (an ETA from a rate), saturating at the end of time.
pub fn after(now: &Zoned, remaining: Duration) -> Zoned {
    let remaining = remaining.min(MAX);
    now.checked_add(remaining).unwrap_or_else(|_| now.clone())
}

/// The time now, in the system's time zone (`TZ`, else `/etc/localtime`).
pub fn now() -> Zoned {
    Zoned::now()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(text: &str) -> Zoned {
        text.parse().unwrap()
    }

    #[test]
    fn whens_read_as_their_kind() {
        let now = at("2026-12-09T10:00[Europe/London]");
        assert_eq!(
            parse("25m", &now),
            Ok(When::After(Duration::from_secs(1500)))
        );
        assert_eq!(
            parse("in 1h30m", &now),
            Ok(When::After(Duration::from_secs(5400)))
        );
        assert_eq!(
            parse("every 15m", &now),
            Ok(When::Every(Duration::from_secs(900)))
        );
        assert_eq!(
            parse("00:00", &now),
            Ok(When::At(at("2026-12-10T00:00[Europe/London]")))
        );
        assert_eq!(
            parse("9am", &now),
            Ok(When::At(at("2026-12-10T09:00[Europe/London]")))
        );
        assert_eq!(
            parse("9:30 PM", &now),
            Ok(When::At(at("2026-12-09T21:30[Europe/London]")))
        );
        assert!(
            parse("every 0s", &now)
                .unwrap_err()
                .message
                .contains("longer than zero")
        );
        assert!(
            parse("12", &now)
                .unwrap_err()
                .message
                .contains("add a unit")
        );
        assert!(parse("every", &now).is_err());
    }

    #[test]
    fn etas_say_when_and_how_far() {
        let now = at("2026-12-09T13:40[Europe/London]");
        assert_eq!(
            eta(&at("2026-12-09T14:05[Europe/London]"), &now),
            "14:05 (in 25m)"
        );
        assert_eq!(
            eta(&at("2026-12-10T09:00[Europe/London]"), &now),
            "tomorrow 09:00 (in 19h20m)"
        );
        assert_eq!(
            eta(&at("2026-12-09T08:00[Europe/London]"), &now),
            "today 08:00 (5h40m ago)"
        );
        assert_eq!(
            eta(&after(&now, Duration::from_secs(90)), &now),
            "13:41:30 (in 1m30s)"
        );
        assert_eq!(after(&now, Duration::MAX), after(&now, MAX));
    }
}
