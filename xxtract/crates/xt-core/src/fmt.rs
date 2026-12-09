// Ported from xxplorer crates/xx-core/src/entry.rs and dates.rs @ c53afb29f2a7d11389812b5275e2858875dc9576; keep in step.

use std::fmt::Write;

use xc_core::browse::EntryKind;
use xc_core::questions::Timestamp;

pub const UNKNOWN: &str = "—";

/// Decimal sizes, as in the Blackbird design.
pub fn size(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["KB", "MB", "GB", "TB", "PB"];
    if bytes < 1000 {
        return format!("{bytes} B");
    }
    let mut value = bytes as f64 / 1000.0;
    let mut unit = 0;
    while value >= 1000.0 && unit < UNITS.len() - 1 {
        value /= 1000.0;
        unit += 1;
    }
    let decimal = format!("{value:.1}");
    // The artboard keeps a decimal at smaller magnitudes (24.0 MB) but
    // drops a trailing zero for figures like 188 MB and 840 KB.
    let digits = if unit == 0 || value >= 100.0 {
        decimal.strip_suffix(".0").unwrap_or(&decimal)
    } else {
        &decimal
    };
    format!("{digits} {}", UNITS[unit])
}

pub fn count(value: u64) -> String {
    let digits = value.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

pub fn ratio(value: f64) -> String {
    format!("{:.0}%", value * 100.)
}

pub fn packed_fraction(size: u64, packed: Option<u64>) -> Option<f64> {
    packed
        .filter(|_| size > 0)
        .map(|bytes| bytes as f64 / size as f64)
}

pub fn date(value: Timestamp) -> Option<String> {
    let value = chrono::DateTime::from_timestamp(value.seconds, value.nanoseconds)?;
    Some(
        value
            .with_timezone(&chrono::Local)
            .format("%Y-%m-%d %H:%M")
            .to_string(),
    )
}

/// Display attributes, not DOS flags: D directory, A regular member, L link,
/// and R if Unix mode bits are present and no write bit is set.
pub fn attributes(kind: EntryKind, mode: Option<u32>) -> &'static str {
    let read_only = mode.is_some_and(|bits| bits & 0o222 == 0);
    match (kind, read_only) {
        (EntryKind::Directory, false) => "D",
        (EntryKind::Directory, true) => "DR",
        (EntryKind::File, false) => "A",
        (EntryKind::File, true) => "AR",
        (EntryKind::Symlink | EntryKind::Hardlink, false) => "L",
        (EntryKind::Symlink | EntryKind::Hardlink, true) => "LR",
        (_, false) => UNKNOWN,
        (_, true) => "R",
    }
}

/// Label only. Keep the engine ID or raw bytes for any command. Escape control
/// characters so archive names cannot imitate another row or line of UI text.
pub fn label(text: &str) -> String {
    if !text.chars().any(char::is_control) {
        return text.to_owned();
    }
    let mut display = String::with_capacity(text.len());
    for ch in text.chars() {
        if ch.is_control() {
            let _ = write!(display, "{}", ch.escape_default());
        } else {
            display.push(ch);
        }
    }
    display
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{NaiveDate, TimeZone};

    #[test]
    fn mockup_values() {
        for (bytes, expected) in [
            (1_400_000_000, "1.4 GB"),
            (1_300_000_000, "1.3 GB"),
            (1_100_000_000, "1.1 GB"),
            (1_000_000_000, "1.0 GB"),
            (24_300_000, "24.3 MB"),
            (23_900_000, "23.9 MB"),
            (24_000_000, "24.0 MB"),
            (23_500_000, "23.5 MB"),
            (6_200_000, "6.2 MB"),
            (25_000_000, "25.0 MB"),
            (24_600_000, "24.6 MB"),
            (24_800_000, "24.8 MB"),
            (24_400_000, "24.4 MB"),
            (188_000_000, "188 MB"),
            (121_000_000, "121 MB"),
            (412_600_000, "412.6 MB"),
            (409_800_000, "409.8 MB"),
            (182_000, "182 KB"),
            (41_000, "41 KB"),
            (3_100, "3.1 KB"),
            (1_200, "1.2 KB"),
            (840_000, "840 KB"),
            (702_000, "702 KB"),
            (3_100_000_000, "3.1 GB"),
            (2_800_000_000, "2.8 GB"),
        ] {
            assert_eq!(size(bytes), expected);
        }
        assert_eq!(size(612), "612 B");
        assert_eq!(count(1206), "1,206");
        assert_eq!(ratio(0.93), "93%");
        assert_eq!(ratio(1.05), "105%");
        assert_eq!(packed_fraction(0, Some(0)), None);
        assert_eq!(attributes(EntryKind::Directory, None), "D");
        assert_eq!(attributes(EntryKind::File, Some(0o644)), "A");
        assert_eq!(attributes(EntryKind::File, Some(0o444)), "AR");
        let local = NaiveDate::from_ymd_opt(2026, 8, 10)
            .unwrap()
            .and_hms_opt(14, 26, 0)
            .unwrap();
        let seconds = chrono::Local
            .from_local_datetime(&local)
            .single()
            .unwrap()
            .timestamp();
        assert_eq!(
            date(Timestamp {
                seconds,
                nanoseconds: 0
            })
            .as_deref(),
            Some("2026-08-10 14:26")
        );
        assert_eq!(label("name\npart"), r"name\npart");
    }
}
