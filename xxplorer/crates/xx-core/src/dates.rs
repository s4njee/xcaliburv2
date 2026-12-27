//! Dates in listings (backlog B16), as Dolphin shows them: "Today, 14:02", "Yesterday, 09:10",
//! then the full date, in the date and time formats of the user's locale (`LC_TIME`). Where an
//! exact time matters (the inspector, Properties, tooltips) the absolute form is used.
//!
//! The locale's patterns come from glibc (`nl_langinfo_l`, thread-safe with its own locale
//! object); the formatting itself is jiff's. Seconds are dropped from the time, as Dolphin's
//! short format does. The C/POSIX locale keeps the design's "Nov 30, 2026, 17:38".

use std::sync::{LazyLock, PoisonError, RwLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub use jiff::Zoned;
use jiff::civil::Date;
use jiff::tz::TimeZone;

use crate::config::{Clock, DatePattern};

/// The time `seconds` after 1970, or before it if negative. None where the system has no such time:
/// on Windows, before 1601. Files and programs give any number, and `UNIX_EPOCH - …` would panic.
pub fn from_unix(seconds: i64) -> Option<SystemTime> {
    let since = Duration::from_secs(seconds.unsigned_abs());
    if seconds < 0 {
        UNIX_EPOCH.checked_sub(since)
    } else {
        UNIX_EPOCH.checked_add(since)
    }
}

/// The same for a date that was read as text; `SystemTime::from` would panic.
pub fn from_timestamp(time: jiff::Timestamp) -> Option<SystemTime> {
    let since = time.as_duration();
    if since.is_negative() {
        UNIX_EPOCH.checked_sub(since.unsigned_abs())
    } else {
        UNIX_EPOCH.checked_add(since.unsigned_abs())
    }
}

/// How a date is written: relative to today, or always in full.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DateStyle {
    #[default]
    Relative,
    Absolute,
}

/// A locale's date and time patterns, in jiff's strftime syntax.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DateFormat {
    pub date: String,
    pub time: String,
    /// Between the two.
    pub gap: &'static str,
}

impl DateFormat {
    /// The design's "Nov 30, 2026" and "17:38".
    pub fn design() -> Self {
        Self {
            date: "%b %-d, %Y".into(),
            time: "%H:%M".into(),
            gap: ", ",
        }
    }

    /// From a locale's `D_FMT` and `T_FMT`: shorthand expanded, seconds dropped.
    pub fn from_langinfo(d_fmt: &str, t_fmt: &str) -> Self {
        let expand = |f: &str| {
            f.replace("%r", "%I:%M:%S %p")
                .replace("%T", "%H:%M:%S")
                .replace("%R", "%H:%M")
                .replace("%D", "%m/%d/%y")
        };
        // A 12-hour clock reads "2:02 PM", as Qt's short format writes it, not "02:02 PM".
        let mut time = expand(t_fmt).replace("%I", "%-I");
        for seconds in [":%S", ".%S", "%S"] {
            time = time.replace(seconds, "");
        }
        Self {
            date: expand(d_fmt),
            time: time.trim().to_owned(),
            gap: ", ",
        }
    }

    /// The patterns of `locale` (`de_DE.UTF-8`, say); the design's for C/POSIX or a locale
    /// glibc doesn't have.
    pub fn for_locale(locale: &str) -> Self {
        let base = locale.split(['.', '@']).next().unwrap_or("");
        if base.is_empty() || base == "C" || base == "POSIX" {
            return Self::design();
        }
        langinfo(locale)
            .map(|(d, t)| Self::from_langinfo(&d, &t))
            .unwrap_or_else(Self::design)
    }

    /// The patterns of the session's `LC_ALL`, `LC_TIME` or `LANG`, read once.
    fn region() -> &'static DateFormat {
        static SYSTEM: LazyLock<DateFormat> = LazyLock::new(|| {
            // An app opened from the Dock has none of those variables: macOS knows the region.
            #[cfg(target_os = "macos")]
            if let Some(format) = region::format() {
                return format;
            }
            let locale = ["LC_ALL", "LC_TIME", "LANG"]
                .iter()
                .filter_map(|v| std::env::var(v).ok())
                .find(|v| !v.is_empty())
                .unwrap_or_default();
            DateFormat::for_locale(&locale)
        });
        &SYSTEM
    }

    /// The format to show dates in: the one chosen in Settings (S6), or the session's.
    pub fn system() -> &'static DateFormat {
        let chosen = *CHOSEN.read().unwrap_or_else(PoisonError::into_inner);
        chosen.unwrap_or_else(Self::region)
    }

    /// Show dates as chosen from now on.
    pub fn choose(date: &DatePattern, clock: Clock) {
        let format = Self::region().with(date, clock);
        let mut chosen = CHOSEN.write().unwrap_or_else(PoisonError::into_inner);
        let now = chosen.unwrap_or_else(Self::region);
        if format != *now {
            // Kept for good, but only when someone changes the setting.
            *chosen = Some(Box::leak(Box::new(format)));
        }
    }

    fn with(&self, date: &DatePattern, clock: Clock) -> Self {
        let mut format = self.clone();
        match date {
            DatePattern::Locale => {}
            DatePattern::Iso => {
                format.date = "%Y-%m-%d".into();
                format.gap = " ";
            }
            DatePattern::Custom(pattern) => format.date.clone_from(pattern),
        }
        match clock {
            Clock::Locale => {}
            Clock::TwentyFour => format.time = "%H:%M".into(),
            Clock::Twelve => format.time = "%-I:%M %p".into(),
        }
        format
    }
}

static CHOSEN: RwLock<Option<&'static DateFormat>> = RwLock::new(None);

/// Whether `pattern` is a strftime pattern that writes a date: on one line, with a day or more
/// in it, and nothing jiff doesn't know.
pub(crate) fn is_date_pattern(pattern: &str) -> bool {
    let day = |iso: &str| {
        let day: Date = iso.parse().ok()?;
        jiff::fmt::strtime::format(pattern, day).ok()
    };
    !pattern.chars().any(char::is_control)
        && day("2026-12-01")
            .zip(day("2026-12-02"))
            .is_some_and(|(one, other)| one != other)
}

/// What separates the decimals in this region: "." or ",".
pub fn decimal_point() -> &'static str {
    #[cfg(target_os = "macos")]
    {
        static POINT: LazyLock<String> = LazyLock::new(region::decimal_point);
        &POINT
    }
    #[cfg(not(target_os = "macos"))]
    "."
}

/// The strftime pattern for one of Unicode's (`d MMM y`, `h:mm a`), which macOS and its users'
/// own formats come in. The month names are English, as everything else in the app.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn from_unicode_pattern(pattern: &str) -> Option<String> {
    let mut out = String::new();
    let mut chars = pattern.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\'' {
            // Quoted text; two quotes are one.
            let mut quoted = String::new();
            for c in chars.by_ref() {
                if c == '\'' {
                    break;
                }
                quoted.push(c);
            }
            out.push_str(if quoted.is_empty() { "'" } else { &quoted });
            continue;
        }
        if !c.is_ascii_alphabetic() {
            // Some regions put a narrow space before AM.
            out.push_str(match c {
                '\u{202f}' | '\u{a0}' => " ",
                '%' => "%%",
                _ => {
                    out.push(c);
                    continue;
                }
            });
            continue;
        }
        let mut count = 1;
        while chars.next_if_eq(&c).is_some() {
            count += 1;
        }
        out.push_str(match (c, count) {
            ('y' | 'u', 2) => "%y",
            ('y' | 'u', _) => "%Y",
            ('M' | 'L', 1) => "%-m",
            ('M' | 'L', 2) => "%m",
            ('M' | 'L', 3) => "%b",
            ('M' | 'L', _) => "%B",
            ('d', 1) => "%-d",
            ('d', _) => "%d",
            ('E', 4) => "%A",
            ('E', _) => "%a",
            ('H', 1) => "%-H",
            ('H', _) => "%H",
            ('h', 1) => "%-I",
            ('h', _) => "%I",
            ('m', _) => "%M",
            ('a' | 'b' | 'B', _) => "%p",
            // An era, or an hour counted from 1: not something to guess at.
            _ => return None,
        });
    }
    Some(out.trim().to_owned())
}

#[cfg(target_os = "macos")]
mod region {
    use objc2::rc::autoreleasepool;
    use objc2_foundation::{NSDateFormatter, NSDateFormatterStyle as Style, NSLocale};

    use super::{DateFormat, from_unicode_pattern};

    /// The medium date and short time of Language & Region, as Finder's lists have them. A
    /// 24-hour clock chosen there is in the pattern.
    pub fn format() -> Option<DateFormat> {
        autoreleasepool(|_| {
            let pattern = |date, time| {
                let formatter = NSDateFormatter::new();
                formatter.setLocale(Some(&NSLocale::currentLocale()));
                formatter.setDateStyle(date);
                formatter.setTimeStyle(time);
                from_unicode_pattern(&formatter.dateFormat().to_string())
            };
            Some(DateFormat {
                date: pattern(Style::MediumStyle, Style::NoStyle)?,
                time: pattern(Style::NoStyle, Style::ShortStyle)?,
                gap: ", ",
            })
        })
    }

    pub fn decimal_point() -> String {
        autoreleasepool(|_| NSLocale::currentLocale().decimalSeparator().to_string())
    }
}

/// `D_FMT` and `T_FMT` of `locale`, from glibc's locale data.
#[cfg(unix)]
fn langinfo(locale: &str) -> Option<(String, String)> {
    #[cfg(target_os = "macos")]
    unsafe extern "C" {
        fn nl_langinfo_l(item: libc::nl_item, locale: libc::locale_t) -> *mut libc::c_char;
    }
    #[cfg(target_os = "linux")]
    use libc::nl_langinfo_l;

    let name = std::ffi::CString::new(locale).ok()?;
    // SAFETY: `newlocale` reads the NUL-terminated name and returns a fresh locale object or
    // null; `nl_langinfo_l` returns a string owned by that object, valid until it is freed,
    // and both strings are copied before `freelocale`.
    unsafe {
        let loc = libc::newlocale(libc::LC_TIME_MASK, name.as_ptr(), std::ptr::null_mut());
        if loc.is_null() {
            return None;
        }
        let read = |item| {
            let p = nl_langinfo_l(item, loc);
            (!p.is_null()).then(|| std::ffi::CStr::from_ptr(p).to_string_lossy().into_owned())
        };
        let formats = read(libc::D_FMT).zip(read(libc::T_FMT));
        libc::freelocale(loc);
        formats.filter(|(d, t)| !d.is_empty() && !t.is_empty())
    }
}

// Windows uses the design's format for now, with the system time zone.
#[cfg(windows)]
fn langinfo(_: &str) -> Option<(String, String)> {
    None
}

/// `t` written in `style` with `format`, relative to `now` (whose zone it is shown in).
pub fn format_date(t: SystemTime, now: &Zoned, format: &DateFormat, style: DateStyle) -> String {
    let Ok(ts) = jiff::Timestamp::try_from(t) else {
        return "—".into();
    };
    let when = ts.to_zoned(now.time_zone().clone());
    let time = when.strftime(&format.time).to_string();
    if style == DateStyle::Relative {
        let (day, today) = (when.date(), now.date());
        if day == today {
            return format!("Today, {time}");
        }
        if today.yesterday().ok() == Some(day) {
            return format!("Yesterday, {time}");
        }
    }
    format!("{}{}{time}", when.strftime(&format.date), format.gap)
}

/// `t` in full, in the session's locale and time zone; "—" when unknown.
pub fn absolute(t: Option<SystemTime>) -> String {
    match t {
        Some(t) => format_date(t, &now(), DateFormat::system(), DateStyle::Absolute),
        None => "—".into(),
    }
}

/// For a name: `2026-12-14 17.05.09`, as screenshots have it.
pub fn file_stamp(t: SystemTime) -> String {
    named(t, "%Y-%m-%d %H.%M.%S")
}

/// `2026-12-14`.
pub fn file_day(t: SystemTime) -> String {
    named(t, "%Y-%m-%d")
}

fn named(t: SystemTime, format: &str) -> String {
    let time = jiff::Timestamp::try_from(t).unwrap_or_default();
    time.to_zoned(TimeZone::system())
        .strftime(format)
        .to_string()
}

/// Now, in the system time zone.
pub fn now() -> Zoned {
    Zoned::now().with_time_zone(TimeZone::system())
}

/// How long until the next local midnight after `now`, when "Today" becomes "Yesterday".
pub fn until_midnight(now: &Zoned) -> std::time::Duration {
    let next = now
        .date()
        .tomorrow()
        .ok()
        .and_then(|d| d.to_zoned(now.time_zone().clone()).ok());
    next.and_then(|n| std::time::Duration::try_from(n.timestamp() - now.timestamp()).ok())
        .unwrap_or(std::time::Duration::from_secs(3600))
}

/// A calendar date as a `Date`, for tests and callers that need one.
pub fn day(t: SystemTime, tz: &TimeZone) -> Option<Date> {
    jiff::Timestamp::try_from(t)
        .ok()
        .map(|ts| ts.to_zoned(tz.clone()).date())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn patterns_of_macos_regions() {
        for (unicode, ours) in [
            ("MMM d, y", "%b %-d, %Y"),
            ("dd.MM.y", "%d.%m.%Y"),
            ("d 'de' MMM 'de' y", "%-d de %b de %Y"),
            ("h:mm\u{202f}a", "%-I:%M %p"),
            ("HH:mm", "%H:%M"),
            ("HH 'h' mm", "%H h %M"),
        ] {
            assert_eq!(from_unicode_pattern(unicode).as_deref(), Some(ours));
        }
        // Japan's imperial calendar has eras.
        assert_eq!(from_unicode_pattern("Gy/MM/dd"), None);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn this_macs_region_has_a_format() {
        let format = region::format().unwrap();
        let t = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000);
        let shown = format_date(t, &now(), &format, DateStyle::Absolute);
        assert!(shown.contains("23"), "{shown}");
        assert!(!shown.contains('%'), "{shown}");
        assert!([".", ","].contains(&decimal_point()) || !decimal_point().is_empty());
    }

    fn at(s: &str) -> Zoned {
        format!("{s}[UTC]").parse().unwrap()
    }

    fn system_time(z: &Zoned) -> SystemTime {
        SystemTime::from(z.timestamp())
    }

    #[test]
    fn locale_patterns_lose_their_seconds() {
        let us = DateFormat::from_langinfo("%m/%d/%Y", "%r");
        assert_eq!(us.date, "%m/%d/%Y");
        assert_eq!(us.time, "%-I:%M %p");
        let de = DateFormat::from_langinfo("%d.%m.%Y", "%T");
        assert_eq!((de.date.as_str(), de.time.as_str()), ("%d.%m.%Y", "%H:%M"));
        let c = DateFormat::from_langinfo("%D", "%H:%M:%S");
        assert_eq!((c.date.as_str(), c.time.as_str()), ("%m/%d/%y", "%H:%M"));
    }

    #[test]
    fn c_and_unknown_locales_keep_the_design() {
        assert_eq!(DateFormat::for_locale("C"), DateFormat::design());
        assert_eq!(DateFormat::for_locale("POSIX"), DateFormat::design());
        assert_eq!(DateFormat::for_locale("C.UTF-8"), DateFormat::design());
        assert_eq!(DateFormat::for_locale(""), DateFormat::design());
        assert_eq!(DateFormat::for_locale("xx_YY.UTF-8"), DateFormat::design());
    }

    #[test]
    fn today_yesterday_then_the_full_date() {
        let now = at("2026-11-30T17:38:00");
        let fmt = DateFormat::design();
        let rel = |s: &str| format_date(system_time(&at(s)), &now, &fmt, DateStyle::Relative);
        assert_eq!(rel("2026-11-30T14:02:09"), "Today, 14:02");
        assert_eq!(rel("2026-11-30T00:00:00"), "Today, 00:00");
        assert_eq!(rel("2026-11-29T09:10:00"), "Yesterday, 09:10");
        assert_eq!(rel("2026-11-29T00:00:00"), "Yesterday, 00:00");
        assert_eq!(rel("2026-11-28T23:59:00"), "Nov 28, 2026, 23:59");
        assert_eq!(
            rel("2027-01-02T08:00:00"),
            "Jan 2, 2027, 08:00",
            "the future is absolute"
        );
        let abs = format_date(
            system_time(&at("2026-11-30T14:02:00")),
            &now,
            &fmt,
            DateStyle::Absolute,
        );
        assert_eq!(abs, "Nov 30, 2026, 14:02");
    }

    #[test]
    fn locale_formats_apply_to_both_styles() {
        let now = at("2026-11-30T17:38:00");
        let us = DateFormat::from_langinfo("%m/%d/%Y", "%r");
        let t = system_time(&at("2026-11-29T09:10:00"));
        assert_eq!(
            format_date(t, &now, &us, DateStyle::Relative),
            "Yesterday, 9:10 AM"
        );
        assert_eq!(
            format_date(t, &now, &us, DateStyle::Absolute),
            "11/29/2026, 9:10 AM"
        );
        let de = DateFormat::from_langinfo("%d.%m.%Y", "%T");
        let older = system_time(&at("2026-03-01T21:14:00"));
        assert_eq!(
            format_date(older, &now, &de, DateStyle::Relative),
            "01.03.2026, 21:14"
        );
    }

    #[test]
    fn days_change_at_local_midnight() {
        let tz = TimeZone::get("America/New_York").unwrap();
        let now = at("2026-12-01T03:00:00").with_time_zone(tz.clone()); // Nov 30, 22:00 local
        let fmt = DateFormat::design();
        let t = system_time(&at("2026-11-30T06:00:00")); // Nov 30, 01:00 local
        assert_eq!(
            format_date(t, &now, &fmt, DateStyle::Relative),
            "Today, 01:00"
        );
        assert_eq!(day(t, &tz).map(|d| d.day()), Some(30));
    }

    #[test]
    fn midnight_is_the_next_local_day_start() {
        let now = at("2026-11-30T23:59:30");
        assert_eq!(until_midnight(&now), std::time::Duration::from_secs(30));
        let tz = TimeZone::get("Europe/Berlin").unwrap();
        // 2026-10-25: the clocks go back, so that day is 25 hours long.
        let start = "2026-10-25T00:00:00[Europe/Berlin]"
            .parse::<Zoned>()
            .unwrap();
        assert_eq!(
            until_midnight(&start),
            std::time::Duration::from_secs(25 * 3600)
        );
        assert_eq!(start.time_zone(), &tz);
    }

    #[test]
    fn a_chosen_format_is_for_full_dates_and_the_clock_for_all() {
        let now = "2026-12-01T18:00:00[Europe/Berlin]"
            .parse::<Zoned>()
            .unwrap();
        let at = |s: &str| s.parse::<Zoned>().unwrap().timestamp().into();
        let old = at("2026-11-05T14:02:00[Europe/Berlin]");
        let today = at("2026-12-01T14:02:00[Europe/Berlin]");
        let de = DateFormat::from_langinfo("%d.%m.%Y", "%T");
        let show = |t, date: &DatePattern, clock| {
            format_date(t, &now, &de.with(date, clock), DateStyle::Relative)
        };
        let custom = DatePattern::Custom("%-d %b %Y".into());
        assert_eq!(
            show(old, &DatePattern::Iso, Clock::Locale),
            "2026-11-05 14:02"
        );
        assert_eq!(show(old, &custom, Clock::Twelve), "5 Nov 2026, 2:02 PM");
        assert_eq!(
            show(old, &DatePattern::Locale, Clock::TwentyFour),
            "05.11.2026, 14:02"
        );
        assert_eq!(
            show(today, &DatePattern::Iso, Clock::Twelve),
            "Today, 2:02 PM"
        );
    }

    #[test]
    fn the_glibc_locale_is_read_when_installed() {
        // en_US is on most systems; skip quietly where it isn't.
        if let Some((d, t)) = langinfo("en_US.UTF-8") {
            let f = DateFormat::from_langinfo(&d, &t);
            assert!(f.date.contains("%m") && f.date.contains("%d"), "{f:?}");
            assert!(!f.time.contains("%S"), "{f:?}");
        }
    }
}
