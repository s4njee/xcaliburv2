//! Rate limits and rate formatting.
//!
//! Network rates are conventionally written in bits per second (`--limit 100M` is
//! 100,000,000 bit/s, as with `iperf3 -b`). A `B` unit asks for bytes per second:
//! `--limit 10MB/s` is 10,000,000 bytes/s and `--limit 1MiB/s` is 1,048,576 bytes/s.

use std::fmt;

/// A parsed rate.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RateLimit {
    pub bytes_per_second: f64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParseRateError(pub String);

impl fmt::Display for ParseRateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ParseRateError {}

/// Parse a rate such as `100M`, `12.5Mbit/s`, `10MB/s`, `500KiB/s` or `1000000`.
/// A bare number and `K`/`M`/`G`/`T` suffixes are bits per second; `B` suffixes are bytes per
/// second. Result is bytes per second.
pub fn parse_rate_limit(text: &str) -> Result<RateLimit, ParseRateError> {
    let text = text.trim();
    if text.is_empty() {
        return Err(ParseRateError("empty rate".into()));
    }
    let split = text
        .find(|c: char| !(c.is_ascii_digit() || c == '.' || c == '_'))
        .unwrap_or(text.len());
    let number_text: String = text[..split].chars().filter(|&c| c != '_').collect();
    if number_text.is_empty() {
        return Err(ParseRateError(format!(
            "invalid rate {text:?}: expected a number, such as 100M or 10MB/s"
        )));
    }
    let number: f64 = number_text
        .parse()
        .map_err(|_| ParseRateError(format!("invalid rate {text:?}: bad number")))?;
    if !number.is_finite() || number <= 0.0 {
        return Err(ParseRateError(format!(
            "invalid rate {text:?}: must be greater than zero"
        )));
    }
    let unit = text[split..].trim();
    let normalized: String = unit.chars().filter(|c| !c.is_whitespace()).collect();
    let lower = normalized.to_ascii_lowercase();
    let is_bytes = unit.contains('B');
    let multiplier =
        if lower.is_empty() || matches!(lower.as_str(), "b" | "bit" | "bit/s" | "bitps" | "bps") {
            1.0
        } else if matches!(lower.as_str(), "k" | "kb" | "kbit" | "kbit/s" | "kbps") {
            1_000.0
        } else if matches!(lower.as_str(), "m" | "mb" | "mbit" | "mbit/s" | "mbps") {
            1_000_000.0
        } else if matches!(lower.as_str(), "g" | "gb" | "gbit" | "gbit/s" | "gbps") {
            1_000_000_000.0
        } else if matches!(lower.as_str(), "t" | "tb" | "tbit" | "tbit/s" | "tbps") {
            1_000_000_000_000.0
        } else if matches!(lower.as_str(), "kib" | "kib/s" | "kibit" | "kibit/s") {
            1024.0
        } else if matches!(lower.as_str(), "mib" | "mib/s" | "mibit" | "mibit/s") {
            1024.0 * 1024.0
        } else if matches!(lower.as_str(), "gib" | "gib/s" | "gibit" | "gibit/s") {
            1024.0 * 1024.0 * 1024.0
        } else if matches!(lower.as_str(), "tib" | "tib/s" | "tibit" | "tibit/s") {
            1024.0 * 1024.0 * 1024.0 * 1024.0
        } else if matches!(lower.as_str(), "kb/s" | "kbyte/s" | "kbytes/s") {
            1_000.0
        } else if matches!(lower.as_str(), "mb/s" | "mbyte/s" | "mbytes/s") {
            1_000_000.0
        } else if matches!(lower.as_str(), "gb/s" | "gbyte/s" | "gbytes/s") {
            1_000_000_000.0
        } else if matches!(lower.as_str(), "tb/s" | "tbyte/s" | "tbytes/s") {
            1_000_000_000_000.0
        } else if matches!(lower.as_str(), "kib/s" | "kibyte/s" | "kibibyte/s") {
            1024.0
        } else if matches!(lower.as_str(), "mib/s" | "mibyte/s" | "mebibyte/s") {
            1024.0 * 1024.0
        } else if matches!(lower.as_str(), "gib/s" | "gibyte/s" | "gibibyte/s") {
            1024.0 * 1024.0 * 1024.0
        } else if matches!(lower.as_str(), "tib/s" | "tibyte/s" | "tebibyte/s") {
            1024.0 * 1024.0 * 1024.0 * 1024.0
        } else {
            return Err(ParseRateError(format!(
                "invalid rate unit {unit:?}; use bit/s (default, M = 1,000,000), MB/s, or MiB/s"
            )));
        };
    // `MiB/s` includes a `B`, and is bytes; `K`/`M`/`G` alone are bits.
    let bytes_per_second = if is_bytes {
        number * multiplier
    } else {
        number * multiplier / 8.0
    };
    if !bytes_per_second.is_finite() || bytes_per_second <= 0.0 {
        return Err(ParseRateError(format!(
            "invalid rate {text:?}: result is not a positive rate"
        )));
    }
    Ok(RateLimit { bytes_per_second })
}

/// Human throughput with bit/s as the main unit, as link tests conventionally report it.
pub fn format_bits(bytes_per_second: f64) -> String {
    let bits = bytes_per_second.max(0.0) * 8.0;
    if bits >= 1e9 {
        format!("{:.2} Gbit/s", bits / 1e9)
    } else if bits >= 1e6 {
        format!("{:.1} Mbit/s", bits / 1e6)
    } else if bits >= 1e3 {
        format!("{:.1} kbit/s", bits / 1e3)
    } else {
        format!("{bits:.0} bit/s")
    }
}

/// A byte-rate label for traffic tables, using binary units.
pub fn format_bytes_rate(bytes_per_second: Option<f64>) -> String {
    match bytes_per_second {
        None => "unknown".into(),
        Some(rate) => {
            let rate = rate.max(0.0);
            if rate >= 1024.0 * 1024.0 * 1024.0 {
                format!("{:.2} GiB/s", rate / (1024.0 * 1024.0 * 1024.0))
            } else if rate >= 1024.0 * 1024.0 {
                format!("{:.1} MiB/s", rate / (1024.0 * 1024.0))
            } else if rate >= 1024.0 {
                format!("{:.1} KiB/s", rate / 1024.0)
            } else {
                format!("{:.0} B/s", rate)
            }
        }
    }
}

/// Estimate bytes for a test from a link speed in Mbit/s.
pub fn estimate_bytes(link_mbps: f64, duration_seconds: f64) -> f64 {
    link_mbps * 1e6 / 8.0 * duration_seconds
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_bits_and_bytes() {
        assert_eq!(
            parse_rate_limit("100M").unwrap().bytes_per_second,
            12_500_000.0
        );
        assert_eq!(
            parse_rate_limit("100Mbit/s").unwrap().bytes_per_second,
            12_500_000.0
        );
        assert_eq!(
            parse_rate_limit("100Mbps").unwrap().bytes_per_second,
            12_500_000.0
        );
        assert_eq!(
            parse_rate_limit("10MB/s").unwrap().bytes_per_second,
            10_000_000.0
        );
        assert_eq!(
            parse_rate_limit("1MiB/s").unwrap().bytes_per_second,
            1_048_576.0
        );
        assert_eq!(
            parse_rate_limit("8000000").unwrap().bytes_per_second,
            1_000_000.0
        );
        assert_eq!(
            parse_rate_limit("1 Gbit/s").unwrap().bytes_per_second,
            125_000_000.0
        );
        for bad in ["", "M", "0", "-5M", "10 furlongs", "NaN"] {
            assert!(parse_rate_limit(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn formats_rates() {
        assert_eq!(format_bits(12_500_000.0), "100.0 Mbit/s");
        assert_eq!(format_bits(125_000_000.0), "1.00 Gbit/s");
        assert_eq!(format_bytes_rate(None), "unknown");
        assert_eq!(format_bytes_rate(Some(0.0)), "0 B/s");
        assert_eq!(format_bytes_rate(Some(1536.0)), "1.5 KiB/s");
    }
}
