//! What x-time writes, it reads back; and daylight-saving changes in Europe/London and
//! America/New_York do what the docs say (plan.md XC-TIME).

use std::time::Duration;

use proptest::prelude::*;
use x_time::jiff::tz::TimeZone;
use x_time::jiff::{Timestamp, Zoned};
use x_time::{
    When, format, format_duration, format_short, format_time, parse, parse_duration, parse_time,
};

/// Zones with DST both ways, a 30-minute DST (Lord Howe), a half-hour offset (Kolkata), an
/// offset with minutes (Chatham), and none at all.
const ZONES: [&str; 7] = [
    "UTC",
    "Europe/London",
    "America/New_York",
    "Australia/Lord_Howe",
    "Asia/Kolkata",
    "Pacific/Chatham",
    "America/Sao_Paulo",
];

fn zoned(second: i64, zone: &str) -> Zoned {
    Timestamp::from_second(second)
        .unwrap()
        .to_zoned(TimeZone::get(zone).unwrap())
}

fn at(text: &str) -> Zoned {
    text.parse().unwrap()
}

/// 2020-01-01 to 2036-01-01.
const YEARS: std::ops::Range<i64> = 1_577_836_800..2_082_758_400;

proptest! {
    #[test]
    fn durations_round_trip_to_the_nanosecond(secs in 0..=x_time::MAX.as_secs(), nanos in 0u32..1_000_000_000) {
        let d = Duration::new(secs, nanos).min(x_time::MAX);
        prop_assert_eq!(parse_duration(&format_duration(d)), Ok(d));
    }

    #[test]
    fn short_durations_read_back_within_their_rounding(secs in 0..=x_time::MAX.as_secs(), millis in 0u64..1000) {
        let d = Duration::from_secs(secs) + Duration::from_millis(millis);
        let text = format_short(d);
        let back = parse_duration(&text).unwrap();
        let unit = if d.as_secs_f64() < 3599.5 { 1 } else if d.as_secs_f64() < 86_370.0 { 60 } else { 3600 };
        let off = (back.as_secs_f64() - d.as_secs_f64()).abs();
        prop_assert!(off <= unit as f64 / 2.0 + 0.001, "{d:?} -> {text} -> {back:?}");
    }

    #[test]
    fn times_round_trip_to_the_second(
        zone in prop::sample::select(&ZONES[..]),
        now in YEARS,
        delta in -400 * 86_400i64..400 * 86_400,
    ) {
        let now = zoned(now, zone);
        let time = zoned(now.timestamp().as_second() + delta, zone);
        let text = format_time(&time, &now);
        prop_assert_eq!(parse_time(&text, &now), Ok(time), "{} from {}", text, now);
    }

    /// Times near a change are where the short forms stop naming one instant.
    #[test]
    fn times_near_dst_changes_round_trip(
        zone in prop::sample::select(&ZONES[1..4]),
        change in prop::sample::select(&CHANGES[..]),
        now in -2 * 86_400i64..2 * 86_400,
        delta in -3 * 3600i64..3 * 3600,
    ) {
        let now = zoned(change + now, zone);
        let time = zoned(change + delta, zone);
        let text = format_time(&time, &now);
        prop_assert_eq!(parse_time(&text, &now), Ok(time), "{} from {}", text, now);
    }

    /// A clock time alone is the first moment after now that the wall clock shows it.
    #[test]
    fn clock_times_are_the_next_occurrence(
        zone in prop::sample::select(&ZONES[..]),
        now in YEARS,
        hour in 0i8..24,
        minute in 0i8..60,
    ) {
        let now = zoned(now, zone);
        let text = format!("{hour:02}:{minute:02}");
        let next = parse_time(&text, &now).unwrap();
        prop_assert!(next > now);
        prop_assert!(next.timestamp().as_second() - now.timestamp().as_second() <= 26 * 3600, "{} from {} is {}", text, now, next);
        let shows = next.hour() == hour && next.minute() == minute;
        // Or the time was skipped, and moved forward by the gap.
        let skipped = TimeZone::get(zone).unwrap().to_ambiguous_zoned(next.date().at(hour, minute, 0, 0)).offset(); let skipped = matches!(skipped, x_time::jiff::tz::AmbiguousOffset::Gap { .. });
        prop_assert!(shows || skipped, "{} from {} is {}", text, now, next);
        // Nothing in between shows it.
        let earlier_day = parse_time(&format!("today {text}"), &now).unwrap();
        prop_assert!(earlier_day <= now || earlier_day >= next, "{} skipped {}", next, earlier_day);
    }

    #[test]
    fn whens_round_trip(
        zone in prop::sample::select(&ZONES[..]),
        now in YEARS,
        kind in 0..3,
        secs in 1..=x_time::MAX.as_secs(),
    ) {
        let now = zoned(now, zone);
        let when = match kind {
            0 => When::After(Duration::from_secs(secs - 1)),
            1 => When::Every(Duration::from_secs(secs)),
            _ => When::At(zoned(now.timestamp().as_second() + (secs % (800 * 86_400)) as i64 - 400 * 86_400, zone)),
        };
        prop_assert_eq!(parse(&format(&when, &now), &now), Ok(when));
    }
}

/// UTC seconds of DST changes in 2026: London on 29 March and 25 October (01:00 UTC), New York
/// on 8 March (07:00 UTC) and 1 November (06:00 UTC), Lord Howe on 5 April and 4 October.
const CHANGES: [i64; 6] = [
    1_774_746_000,
    1_792_890_000,
    1_772_953_200,
    1_793_512_800,
    1_775_313_000,
    1_790_955_000,
];

#[test]
fn the_change_instants_are_the_ones_named() {
    let names = [
        "2026-03-29T01:00Z",
        "2026-10-25T01:00Z",
        "2026-03-08T07:00Z",
        "2026-11-01T06:00Z",
    ];
    for (second, name) in CHANGES.iter().zip(names) {
        assert_eq!(
            Timestamp::from_second(*second).unwrap(),
            name.parse::<Timestamp>().unwrap()
        );
    }
}

fn check(now: &str, text: &str, want: &str) {
    let now = at(now);
    let got = parse_time(text, &now).unwrap();
    assert_eq!(got, at(want), "{text} from {now}");
}

#[test]
fn london_springs_forward() {
    // 01:00 GMT becomes 02:00 BST on 29 March 2026: 01:30 does not happen, and moves to 02:30.
    check(
        "2026-03-28T12:00[Europe/London]",
        "01:30",
        "2026-03-29T02:30+01:00[Europe/London]",
    );
    check(
        "2026-03-28T12:00[Europe/London]",
        "2026-03-29 01:30",
        "2026-03-29T02:30+01:00[Europe/London]",
    );
    check(
        "2026-03-28T12:00[Europe/London]",
        "tomorrow 01:30",
        "2026-03-29T02:30+01:00[Europe/London]",
    );
    // Times either side are as written.
    check(
        "2026-03-28T12:00[Europe/London]",
        "00:59",
        "2026-03-29T00:59+00:00[Europe/London]",
    );
    check(
        "2026-03-28T12:00[Europe/London]",
        "02:00",
        "2026-03-29T02:00+01:00[Europe/London]",
    );
    // The day is 23 hours long: tomorrow 12:00 is 23 hours away.
    let now = at("2026-03-28T12:00[Europe/London]");
    let noon = parse_time("tomorrow noon", &now).unwrap();
    assert_eq!(
        noon.timestamp().as_second() - now.timestamp().as_second(),
        23 * 3600
    );
    assert_eq!(x_time::eta(&noon, &now), "tomorrow 12:00 (in 23h)");
}

#[test]
fn london_falls_back() {
    // 02:00 BST becomes 01:00 GMT on 25 October 2026: 01:30 happens twice.
    let first = "2026-10-25T01:30+01:00[Europe/London]";
    let second = "2026-10-25T01:30+00:00[Europe/London]";
    check("2026-10-24T12:00[Europe/London]", "01:30", first);
    check("2026-10-24T12:00[Europe/London]", "2026-10-25 01:30", first);
    // Between the two, a clock time alone is the second one, 40 minutes on.
    check("2026-10-25T01:50+01:00[Europe/London]", "01:30", second);
    // After both, it is the next day's.
    check(
        "2026-10-25T01:45+00:00[Europe/London]",
        "01:30",
        "2026-10-26T01:30+00:00[Europe/London]",
    );
    // The second is written with its offset, and read back exactly.
    let now = at("2026-10-24T12:00[Europe/London]");
    assert_eq!(format_time(&at(second), &now), "2026-10-25 01:30:00+00:00");
    assert_eq!(format_time(&at(first), &now), "tomorrow 01:30");
    check(
        "2026-10-24T12:00[Europe/London]",
        "2026-10-25 01:30:00+00:00",
        second,
    );
    check(
        "2026-10-24T12:00[Europe/London]",
        "2026-10-25T01:30Z",
        second,
    );
    // The day is 25 hours long.
    let noon = parse_time("tomorrow 12:00", &now).unwrap();
    assert_eq!(
        noon.timestamp().as_second() - now.timestamp().as_second(),
        25 * 3600
    );
}

#[test]
fn new_york_springs_forward() {
    // 02:00 EST becomes 03:00 EDT on 8 March 2026.
    check(
        "2026-03-07T22:00[America/New_York]",
        "02:30",
        "2026-03-08T03:30-04:00[America/New_York]",
    );
    check(
        "2026-03-07T22:00[America/New_York]",
        "2:30am",
        "2026-03-08T03:30-04:00[America/New_York]",
    );
    check(
        "2026-03-07T22:00[America/New_York]",
        "sun 02:30",
        "2026-03-08T03:30-04:00[America/New_York]",
    );
    check(
        "2026-03-07T22:00[America/New_York]",
        "midnight",
        "2026-03-08T00:00-05:00[America/New_York]",
    );
    check(
        "2026-03-07T22:00[America/New_York]",
        "09:00",
        "2026-03-08T09:00-04:00[America/New_York]",
    );
    let now = at("2026-03-07T22:00[America/New_York]");
    let nine = parse_time("09:00", &now).unwrap();
    assert_eq!(
        nine.timestamp().as_second() - now.timestamp().as_second(),
        10 * 3600
    );
}

#[test]
fn new_york_falls_back() {
    // 02:00 EDT becomes 01:00 EST on 1 November 2026: 01:30 happens twice.
    check(
        "2026-10-31T22:00[America/New_York]",
        "01:30",
        "2026-11-01T01:30-04:00[America/New_York]",
    );
    check(
        "2026-11-01T01:40-04:00[America/New_York]",
        "1:30am",
        "2026-11-01T01:30-05:00[America/New_York]",
    );
    check(
        "2026-11-01T01:40-04:00[America/New_York]",
        "today 01:30",
        "2026-11-01T01:30-04:00[America/New_York]",
    );
    check(
        "2026-10-31T22:00[America/New_York]",
        "2026-11-01 01:30-05:00",
        "2026-11-01T01:30-05:00[America/New_York]",
    );
    // Durations are elapsed time: 1h after 01:30 EDT is 01:30 EST.
    let now = at("2026-11-01T01:30-04:00[America/New_York]");
    assert_eq!(
        x_time::after(&now, Duration::from_secs(3600)),
        at("2026-11-01T01:30-05:00[America/New_York]")
    );
}

#[test]
fn days_and_weekdays() {
    // Wednesday 9 December 2026.
    let now = "2026-12-09T10:00[Europe/London]";
    check(now, "fri 17:00", "2026-12-11T17:00[Europe/London]");
    check(now, "Wednesday 11:00", "2026-12-09T11:00[Europe/London]");
    check(now, "wed 09:00", "2026-12-16T09:00[Europe/London]");
    check(now, "wed", "2026-12-16T00:00[Europe/London]");
    check(now, "today 08:00", "2026-12-09T08:00[Europe/London]");
    check(now, "tomorrow", "2026-12-10T00:00[Europe/London]");
    check(now, "2026-12-25", "2026-12-25T00:00[Europe/London]");
    check(now, "2026-12-25T09:00", "2026-12-25T09:00[Europe/London]");
    check(now, "12am", "2026-12-10T00:00[Europe/London]");
    check(now, "12pm", "2026-12-09T12:00[Europe/London]");
    check(now, "noon", "2026-12-09T12:00[Europe/London]");
    check(now, "now", now);
    let now = at(now);
    assert_eq!(
        format_time(&at("2026-12-11T17:00[Europe/London]"), &now),
        "Fri 17:00"
    );
    assert_eq!(
        format_time(&at("2026-12-25T09:00:30[Europe/London]"), &now),
        "2026-12-25 09:00:30"
    );
}

#[test]
fn bad_times_say_what_to_write() {
    let now = at("2026-12-09T10:00[Europe/London]");
    let cases = [
        ("25:00", "not a time of day"),
        ("9:5", "not a time"),
        ("13pm", "runs from 1 to 12"),
        ("2026-02-30", "not a date on the calendar"),
        ("today tomorrow", "two days"),
        ("09:00 10:00", "two times"),
        ("0900", "write 0900:00, or 0900m"),
        ("teatime", "not a time or day"),
        ("01:30+00:00", "needs a date"),
        ("2026-10-25 01:30+1", "not a UTC offset"),
        ("", "empty"),
    ];
    for (text, want) in cases {
        let e = parse_time(text, &now).unwrap_err().to_string();
        assert!(e.contains(want), "{text}: {e}");
    }
}
