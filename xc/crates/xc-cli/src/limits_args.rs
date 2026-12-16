//! `xc extract`'s limits against archive bombs (EXT-4, TRUST-2), and the hint a refusal gives.

use xc_core::job::{self, limit_name};

#[derive(clap::Args, Default)]
pub(crate) struct ExtractLimits {
    /// Stop if the files would be more than N times the archive's size, once past 1 GiB
    /// (default 1000; 0 turns it off).
    #[arg(long, value_name = "N")]
    max_ratio: Option<u64>,
    /// Stop past N members (default 1000000; 0 turns it off).
    #[arg(long, value_name = "N")]
    max_entries: Option<u64>,
    /// Stop if the files would pass SIZE, such as 500G (default: the destination's free space; 0
    /// turns it off).
    #[arg(long, value_name = "SIZE", value_parser = parse_size)]
    max_size: Option<u64>,
    /// Stop at a member more than N levels deep (default 256; 0 turns it off).
    #[arg(long, value_name = "N")]
    max_depth: Option<usize>,
    /// Turn off every limit against archive bombs. Only for archives you trust.
    #[arg(long, conflicts_with_all = ["max_ratio", "max_entries", "max_size", "max_depth"])]
    no_limits: bool,
}

fn parse_size(text: &str) -> Result<u64, String> {
    xc_core::resources::parse_size(text).ok_or_else(|| "use a size such as 500G or 2T".into())
}

/// `0` turns a limit off; nothing given keeps the default.
fn chosen<T: PartialEq + Default>(given: Option<T>, default: Option<T>) -> Option<T> {
    match given {
        Some(value) if value == T::default() => None,
        Some(value) => Some(value),
        None => default,
    }
}

impl ExtractLimits {
    /// The limits from the flags, then the config file, then the engine's defaults.
    pub(crate) fn limits(&self) -> job::Limits {
        let settings = crate::config::get();
        self.limits_with(
            |name| settings.extract_limit(name),
            settings.extract_max_size(),
        )
    }

    fn limits_with(
        &self,
        configured: impl Fn(&str) -> Option<u64>,
        configured_size: Option<u64>,
    ) -> job::Limits {
        if self.no_limits {
            return job::Limits::NONE;
        }
        let default = job::Limits::default();
        let depth =
            configured("extract.max-depth").map(|n| usize::try_from(n).unwrap_or(usize::MAX));
        // A size given replaces the free-space limit; 0 turns both off.
        let size = self.max_size.or(configured_size);
        job::Limits {
            ratio: chosen(
                self.max_ratio.or(configured("extract.max-ratio")),
                default.ratio,
            ),
            members: chosen(
                self.max_entries.or(configured("extract.max-entries")),
                default.members,
            ),
            depth: chosen(self.max_depth.or(depth), default.depth),
            total_bytes: chosen(size, default.total_bytes),
            free_space: size.is_none() && default.free_space,
            ..default
        }
    }
}

fn flag_for(limit: &str) -> &'static str {
    match limit {
        limit_name::RATIO => "--max-ratio N",
        limit_name::MEMBERS => "--max-entries N",
        limit_name::TOTAL | limit_name::FREE_SPACE => "--max-size SIZE",
        limit_name::DEPTH => "--max-depth N",
        _ => "--no-limits",
    }
}

/// How to let an archive past `limit`, for `xc info`.
pub(crate) fn flag(limit: &str) -> String {
    match flag_for(limit) {
        "--no-limits" => "--no-limits lets it through".into(),
        flag => format!("{flag} or --no-limits lets it through"),
    }
}

/// What to say under a refusal: why it stopped, and the flag that lets the archive through.
pub(crate) fn hint(limit: &str) -> String {
    if limit == limit_name::DECODER_MEMORY {
        return format!(
            "xc decodes with at most {} of memory a stream, more than any real stream needs; a \
             stream that asks for more is damaged or made to exhaust memory.",
            xc_core::resources::binary_size(job::DECODER_MEMORY)
        );
    }
    let flag = flag_for(limit);
    if flag == "--no-limits" {
        "This guards against archive bombs. If you trust the archive, use --no-limits.".into()
    } else {
        format!(
            "This guards against archive bombs. If you trust the archive, raise the limit with \
             {flag} (0 turns it off), or use --no-limits."
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flags_raise_or_remove_each_limit() {
        let none = ExtractLimits::default();
        assert_eq!(none.limits_with(|_| None, None), job::Limits::default());
        let some = ExtractLimits {
            max_ratio: Some(0),
            max_entries: Some(5),
            max_size: Some(10),
            max_depth: None,
            no_limits: false,
        };
        let limits = some.limits_with(|_| Some(7), Some(99));
        assert_eq!(limits.ratio, None, "0 turns it off");
        assert_eq!(limits.members, Some(5));
        assert_eq!(limits.total_bytes, Some(10));
        assert!(!limits.free_space, "a size replaces the free space");
        assert_eq!(limits.depth, Some(7), "from the config file");
        let configured = ExtractLimits::default().limits_with(|_| Some(0), Some(0));
        assert!(!configured.any(), "0 in the config file turns each off");
        let off = ExtractLimits {
            no_limits: true,
            ..ExtractLimits::default()
        };
        assert_eq!(off.limits_with(|_| Some(3), Some(3)), job::Limits::NONE);
        assert!(hint(limit_name::RATIO).contains("--max-ratio N"));
        assert!(hint(limit_name::MEMBER).contains("--no-limits"));
    }
}
