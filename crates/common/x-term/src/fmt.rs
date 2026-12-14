//! Sizes, rates, counts and times, formatted the same in every tool's display (plan.md §5.2).
//!
//! Sizes are binary (KiB, MiB), as xc shows them. A tool whose compatible output has its own
//! rules (rsync's `-h`, GNU tar's totals) keeps them there; these are for the live display and
//! the summary.

use std::time::Duration;

const UNITS: [&str; 7] = ["B", "KiB", "MiB", "GiB", "TiB", "PiB", "EiB"];

/// Display the first 32 bits of a hexadecimal peer digest as `xsh:7f3a-91c2`.
/// The display string is an identifier for people. Authentication uses the full pin.
pub fn peer_fingerprint(digest: &str) -> Option<String> {
    if digest.len() != 64 || !digest.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    Some(format!("xsh:{}-{}", &digest[..4], &digest[4..8]).to_ascii_lowercase())
}

/// The unit for `bytes`: its divisor and name.
fn unit(bytes: u64) -> (f64, &'static str) {
    let power = (bytes.max(1).ilog2() / 10) as usize;
    ((1u64 << (10 * power)) as f64, UNITS[power])
}

/// `42.1 MiB`, or `512 B`.
pub fn size(bytes: u64) -> String {
    match unit(bytes) {
        (_, "B") => format!("{bytes} B"),
        (scale, name) => format!("{:.1} {name}", bytes as f64 / scale),
    }
}

/// `101.8/213.2 MiB`, in the unit of the larger; `size` alone without a total.
pub fn size_of(bytes: u64, total: Option<u64>) -> String {
    let Some(total) = total else {
        return size(bytes);
    };
    match unit(bytes.max(total)) {
        (_, "B") => format!("{bytes}/{total} B"),
        (scale, name) => format!(
            "{:.1}/{:.1} {name}",
            bytes as f64 / scale,
            total as f64 / scale
        ),
    }
}

/// `3/6M`: the narrowest form of [`size_of`].
pub fn size_compact(bytes: u64, total: Option<u64>) -> String {
    let largest = bytes.max(total.unwrap_or(0));
    let units = ['B', 'K', 'M', 'G', 'T', 'P', 'E'];
    let unit = (largest.max(1).ilog2() / 10) as usize;
    let scale = (1u64 << (10 * unit)) as f64;
    let number = |value: u64| {
        if unit == 0 {
            value.to_string()
        } else {
            let number = format!("{:.1}", value as f64 / scale);
            number.strip_suffix(".0").unwrap_or(&number).to_owned()
        }
    };
    match total {
        Some(total) => format!("{}/{}{}", number(bytes), number(total), units[unit]),
        None => format!("{}{}", number(bytes), units[unit]),
    }
}

/// `12.3 MiB/s`, or `— MiB/s` before there is a rate; `12.3MiB/s` when `compact`.
pub fn rate(bytes_per_second: Option<f64>, compact: bool) -> String {
    let value = bytes_per_second.map_or_else(
        || "—".to_owned(),
        |bytes| format!("{:.1}", bytes.max(0.0) / (1024.0 * 1024.0)),
    );
    if compact {
        format!("{value}MiB/s")
    } else {
        format!("{value} MiB/s")
    }
}

/// `1,234,567`.
pub fn count(value: u64) -> String {
    let digits = value.to_string();
    let mut out = String::new();
    for (i, ch) in digits.chars().enumerate() {
        if i != 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

/// A rate of things per second: `950`, `12.3k`, `456k`, `1.23M`.
pub fn count_rate(value: f64) -> String {
    let value = value.max(0.0);
    if value < 1000.0 {
        format!("{value:.0}")
    } else if value < 1e5 {
        format!("{:.1}k", value / 1e3)
    } else if value < 1e6 {
        format!("{:.0}k", value / 1e3)
    } else {
        format!("{:.2}M", value / 1e6)
    }
}

/// pip's clock, for times left: `0:00:03`, `1:02:03`.
pub fn clock(time: Duration) -> String {
    let s = time.as_secs_f64().round() as u64;
    format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
}

/// An elapsed time: `0.42 s`, `5.2 s`, `2:31`, `1:02:03`.
pub fn elapsed(time: Duration) -> String {
    let s = time.as_secs_f64();
    if s < 1.0 {
        format!("{s:.2} s")
    } else if s < 60.0 {
        format!("{s:.1} s")
    } else {
        let s = s.round() as u64;
        if s < 3600 {
            format!("{}:{:02}", s / 60, s % 60)
        } else {
            format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
        }
    }
}

/// `"file"` or `"files"` after `count`: `1 file`, `2,048 files`.
pub fn counted(value: u64, one: &str, many: &str) -> String {
    format!("{} {}", count(value), if value == 1 { one } else { many })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn peer_fingerprints_share_a_format() {
        assert_eq!(
            peer_fingerprint(&"7F3A91C2".repeat(8)).as_deref(),
            Some("xsh:7f3a-91c2")
        );
        assert!(peer_fingerprint("7f3a91c2").is_none());
        assert!(peer_fingerprint(&"0011223!".repeat(8)).is_none());
    }

    #[test]
    fn sizes_are_binary_with_one_decimal() {
        assert_eq!(size(0), "0 B");
        assert_eq!(size(512), "512 B");
        assert_eq!(size(2048), "2.0 KiB");
        assert_eq!(size(44_144_844), "42.1 MiB");
        assert_eq!(size_of(106_744_627, Some(223_556_198)), "101.8/213.2 MiB");
        assert_eq!(size_of(10, Some(20)), "10/20 B");
        assert_eq!(size_of(10, None), "10 B");
        assert_eq!(size_compact(3 << 20, Some(6 << 20)), "3/6M");
        assert_eq!(size_compact(1536, None), "1.5K");
    }

    #[test]
    fn rates_counts_and_times() {
        assert_eq!(rate(Some(12.34 * 1048576.0), false), "12.3 MiB/s");
        assert_eq!(rate(None, true), "—MiB/s");
        assert_eq!(count(1_234_567), "1,234,567");
        assert_eq!(count(999), "999");
        assert_eq!(count_rate(12_345.0), "12.3k");
        assert_eq!(count_rate(1_234_567.0), "1.23M");
        assert_eq!(clock(Duration::from_secs(3)), "0:00:03");
        assert_eq!(clock(Duration::from_secs(3723)), "1:02:03");
        assert_eq!(elapsed(Duration::from_millis(420)), "0.42 s");
        assert_eq!(elapsed(Duration::from_millis(5_240)), "5.2 s");
        assert_eq!(elapsed(Duration::from_secs(151)), "2:31");
        assert_eq!(elapsed(Duration::from_secs(3723)), "1:02:03");
        assert_eq!(counted(1, "file", "files"), "1 file");
        assert_eq!(counted(2048, "file", "files"), "2,048 files");
    }
}
