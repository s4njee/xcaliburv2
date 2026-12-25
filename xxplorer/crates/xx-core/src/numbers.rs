//! Sizes and counts shared by the file browser and command-line views.

/// How sizes are written on Linux (S5): the units, and what a kilo is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SizeStyle {
    /// "1.2 KB" of 1,000 bytes, the design's.
    #[default]
    Decimal,
    /// "1.2 KiB" of 1,024 bytes, Plasma's KFormat default.
    Binary,
    /// "1.2 KB" of 1,024 bytes, KFormat's JEDEC dialect.
    Jedec,
}

static SIZE_STYLE: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

/// The style [`format_size`] writes in from now on; whether it changed. Set by the UI from
/// settings, as it is read in every view and job.
pub fn set_size_style(style: SizeStyle) -> bool {
    use std::sync::atomic::Ordering;
    SIZE_STYLE.swap(style as u8, Ordering::Relaxed) != style as u8
}

pub fn size_style() -> SizeStyle {
    match SIZE_STYLE.load(std::sync::atomic::Ordering::Relaxed) {
        1 => SizeStyle::Binary,
        2 => SizeStyle::Jedec,
        _ => SizeStyle::Decimal,
    }
}

/// Human size in the chosen style: "1.2 KB", "182.4 MB", "3.4 GB" (on the Mac, as Finder).
pub fn format_size(bytes: u64) -> String {
    if cfg!(target_os = "macos") {
        return finder_size(bytes, crate::dates::decimal_point());
    }
    format_size_as(bytes, size_style())
}

/// One decimal from a kilo on, as the design and Plasma's KFormat write it.
pub fn format_size_as(bytes: u64, style: SizeStyle) -> String {
    let (kilo, units) = match style {
        SizeStyle::Decimal => (1000.0, ["KB", "MB", "GB", "TB", "PB"]),
        SizeStyle::Binary => (1024.0, ["KiB", "MiB", "GiB", "TiB", "PiB"]),
        SizeStyle::Jedec => (1024.0, ["KB", "MB", "GB", "TB", "PB"]),
    };
    if (bytes as f64) < kilo {
        return format!("{bytes} B");
    }
    let mut value = bytes as f64 / kilo;
    let mut unit = 0;
    // Rounded, 1023.96 KiB would read "1024.0 KiB": move up once it would.
    while value >= kilo - 0.05 && unit < units.len() - 1 {
        value /= kilo;
        unit += 1;
    }
    format!("{value:.1} {}", units[unit])
}

/// As Finder writes it (MAC-A17): whole kilobytes, one decimal for megabytes, two from
/// gigabytes on, and none that are zeros.
pub fn finder_size(bytes: u64, point: &str) -> String {
    const UNITS: [(&str, u128, usize); 5] = [
        ("KB", 1_000, 0),
        ("MB", 1_000_000, 1),
        ("GB", 1_000_000_000, 2),
        ("TB", 1_000_000_000_000, 2),
        ("PB", 1_000_000_000_000_000, 2),
    ];
    match bytes {
        0 => return "Zero KB".into(),
        1 => return "1 byte".into(),
        2..1_000 => return format!("{bytes} bytes"),
        _ => {}
    }
    // The first unit in which it stays below 1,000 once rounded.
    let rounded = |(_, unit, places): (&str, u128, usize)| {
        let scale = 10_u128.pow(places as u32);
        let (whole, rest) = (
            u128::from(bytes) * scale / unit,
            u128::from(bytes) * scale % unit,
        );
        let up = rest * 2 >= unit;
        (whole + u128::from(up), scale)
    };
    let unit = (UNITS.into_iter())
        .find(|unit| {
            let (value, scale) = rounded(*unit);
            value < 1_000 * scale
        })
        .unwrap_or(UNITS[4]);
    let (value, scale) = rounded(unit);
    let mut text = (value / scale).to_string();
    if unit.2 > 0 && value % scale > 0 {
        let decimals = format!("{:0width$}", value % scale, width = unit.2);
        text.push_str(point);
        text.push_str(decimals.trim_end_matches('0'));
    }
    format!("{text} {}", unit.0)
}

/// A count with thousands grouped: "16,083,361".
pub fn format_count(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// A count for a narrow column: exact below 10,000, then "438 k", "1.6 M".
pub fn format_count_short(n: u64) -> String {
    match n {
        0..10_000 => format_count(n),
        10_000..999_500 => format!("{} k", (n as f64 / 1e3).round()),
        999_500..9_950_000 => format!("{:.1} M", n as f64 / 1e6),
        _ => format!("{} M", (n as f64 / 1e6).round()),
    }
}
