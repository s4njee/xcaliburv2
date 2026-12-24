//! Limits of copies, as `50M`: mebibytes a second (backlog.md G25.4).

/// No limit, as it is written.
pub const OFF: &str = "off";

/// Bytes a second, or 0 for no limit.
pub fn parse(text: &str) -> Result<u64, String> {
    let wrong = || format!("bandwidth is a rate such as 50M (a second), or off, not {text:?}");
    let text = text.trim();
    if text == OFF {
        return Ok(0);
    }
    let rate = text.strip_suffix("/s").unwrap_or(text);
    let (number, scale) = match rate.char_indices().last() {
        Some((at, 'k' | 'K')) => (&rate[..at], 1u64 << 10),
        Some((at, 'm' | 'M')) => (&rate[..at], 1 << 20),
        Some((at, 'g' | 'G')) => (&rate[..at], 1 << 30),
        _ => return Err(wrong()),
    };
    let number: f64 = number.parse().map_err(|_| wrong())?;
    let kib = (number * scale as f64 / 1024.0).round();
    // Slower than this, and a season takes years.
    if !(64.0..1e9).contains(&kib) {
        return Err(format!("{text} is no useful limit; the least is 64K"));
    }
    Ok(kib as u64 * 1024)
}

/// The shortest text for a rate.
pub fn show(rate: u64) -> String {
    match rate {
        0 => OFF.into(),
        _ if rate.is_multiple_of(1 << 30) => format!("{}G", rate >> 30),
        _ if rate.is_multiple_of(1 << 20) => format!("{}M", rate >> 20),
        _ => format!("{}K", rate >> 10),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rates_have_a_unit() {
        for (text, shown) in [
            ("50M", "50M"),
            ("1.5m", "1536K"),
            ("2G/s", "2G"),
            ("1024K", "1M"),
            ("off", "off"),
        ] {
            assert_eq!(parse(text).map(show), Ok(shown.to_owned()), "{text}");
        }
        for text in ["50", "0", "-1M", "M", "1K", "NaNM", "infM", "fast", ""] {
            assert!(parse(text).is_err(), "{text}");
        }
    }
}
