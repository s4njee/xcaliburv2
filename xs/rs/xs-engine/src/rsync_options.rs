//! What rsync's own option parser knows and xs's needs: the second names its options have,
//! the values it accepts (sizes, integers, stop times, checksum and compression names,
//! `--info` and `--debug` flags), and rsync's words when it refuses one.

use std::ffi::OsStr;

/// rsync's spellings of options that `cli::parse` knows by another name.
const ALIASES: &[(&str, &str)] = &[
    ("no-v", "no-verbose"),
    ("no-r", "no-recursive"),
    ("inc-recursive", "i-r"),
    ("no-inc-recursive", "no-i-r"),
    ("no-d", "no-dirs"),
    ("old-d", "old-dirs"),
    ("no-p", "no-perms"),
    ("no-E", "no-executability"),
    ("no-A", "no-acls"),
    ("no-t", "no-times"),
    ("no-N", "no-crtimes"),
    ("no-O", "no-omit-dir-times"),
    ("no-J", "no-omit-link-times"),
    ("no-o", "no-owner"),
    ("no-g", "no-group"),
    ("no-l", "no-links"),
    ("no-L", "no-copy-links"),
    ("no-H", "no-hard-links"),
    ("no-R", "no-relative"),
    ("i-d", "implied-dirs"),
    ("no-i-d", "no-implied-dirs"),
    ("no-I", "no-ignore-times"),
    ("no-x", "no-one-file-system"),
    ("remove-sent-files", "remove-source-files"),
    ("force-delete", "force"),
    ("no-force-delete", "no-force"),
    ("no-c", "no-checksum"),
    ("cc", "checksum-choice"),
    ("no-y", "no-fuzzy"),
    ("no-z", "no-compress"),
    ("zc", "compress-choice"),
    ("zl", "compress-level"),
    ("no-m", "no-prune-empty-dirs"),
    ("no-i", "no-itemize-changes"),
    ("no-8", "no-8-bit-output"),
    ("no-s", "no-secluded-args"),
    ("protect-args", "secluded-args"),
    ("no-protect-args", "no-secluded-args"),
    ("time-limit", "stop-after"),
    ("log-format", "out-format"),
    ("ignore-non-existing", "existing"),
];

pub fn canonical(name: &str) -> &str {
    ALIASES.iter().find(|(alias, _)| *alias == name).map_or(name, |(_, name)| name)
}

/// Options that change nothing about an xs transfer: what they select in rsync (how its
/// processes share the file list or their output, how arguments reach the remote shell,
/// which checks a sender is trusted to skip) xs does one way, whichever is asked for.
pub const NO_EFFECT: &[&str] = &["i-r", "no-i-r", "trust-sender", "no-trust-sender", "qsort", "no-qsort", "no-old-args"];

/// An integer as popt reads it: decimal, `0x` or `0` (octal), with a sign.
pub fn integer(name: &str, value: &OsStr) -> Result<i64, String> {
    let text = value.to_string_lossy();
    let (negative, digits) = match text.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, text.strip_prefix('+').unwrap_or(&text)),
    };
    let parsed = if let Some(hex) = digits.strip_prefix("0x").or_else(|| digits.strip_prefix("0X")) {
        i64::from_str_radix(hex, 16)
    } else if digits.len() > 1 && digits.starts_with('0') {
        i64::from_str_radix(&digits[1..], 8)
    } else {
        digits.parse()
    };
    let bad = || format!("--{name}={text}: invalid numeric value");
    let value = parsed.map_err(|_| bad())?;
    if digits.starts_with(['+', '-']) || value > i64::from(i32::MAX) + i64::from(negative) {
        return Err(bad());
    }
    Ok(if negative { -value } else { value })
}

/// `--max-alloc`: xs streams files and bounds what it holds by itself, so the value is only
/// checked, as rsync checks it.
pub fn max_alloc(value: &OsStr) -> Result<(), String> {
    let text = value.to_string_lossy();
    let bytes = xs_wire::io_control::parse_size(&text, "max-alloc").map_err(|_| format!("--max-alloc={text} is invalid"))?;
    if bytes != 0 && bytes < 1 << 20 {
        return Err(format!("--max-alloc={text} is too small (min: 1.00Mi or 0 for unlimited)"));
    }
    Ok(())
}

/// How an unknown checksum or compression name starts rsync's message; its exit code is 4.
pub const UNKNOWN_CHECKSUM: &str = "unknown checksum name: ";
pub const UNKNOWN_COMPRESS: &str = "unknown compress name: ";
pub const BAD_CHECKSUM_CHOICE: &str = "Invalid checksum-choice for --checksum: ";

/// `--checksum-choice=NAME` or `=TRANSFER,CHECKSUM`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ChecksumChoice {
    /// The transfer's is `none`: rsync then sends whole files.
    pub no_transfer: bool,
    /// `-c`'s is `none`, which rsync refuses with `-c`.
    pub no_checksum: bool,
    /// `-c`'s is neither `auto` nor the XXH3-128 that xs compares with (and `%C` prints).
    pub other: bool,
    /// Either is `blake3`, which rsync has not: xs then uses it for both.
    pub blake3: bool,
}

pub fn checksum_choice(value: &OsStr) -> Result<ChecksumChoice, String> {
    let text = value.to_string_lossy();
    let (transfer, checksum) = text.split_once(',').unwrap_or((&text, &text));
    for name in [transfer, checksum] {
        if !matches!(name, "auto" | "xxh128" | "xxh3" | "xxh64" | "xxhash" | "md5" | "md4" | "sha1" | "none" | "blake3") {
            return Err(format!("{UNKNOWN_CHECKSUM}{name}"));
        }
    }
    let blake3 = [transfer, checksum].contains(&"blake3");
    Ok(ChecksumChoice {
        no_transfer: transfer == "none",
        no_checksum: checksum == "none",
        other: !blake3 && !matches!(checksum, "auto" | "xxh128" | "none"),
        blake3,
    })
}

/// Whether `--compress-choice=VALUE` compresses. xs has zstd alone: rsync's other names are
/// taken, and what they would have compressed goes with zstd.
pub fn compresses(value: &OsStr) -> Result<bool, String> {
    match value.to_string_lossy().as_ref() {
        "none" => Ok(false),
        "auto" | "zstd" | "lz4" | "zlibx" | "zlib" => Ok(true),
        other => Err(format!("{UNKNOWN_COMPRESS}{other}")),
    }
}

/// `--outbuf`: `N`one, `L`ine or `B`lock. xs writes whole lines whichever it is.
pub fn outbuf(value: &OsStr) -> Result<(), String> {
    match value.as_encoded_bytes().first() {
        Some(b'n' | b'N' | b'u' | b'U' | b'l' | b'L' | b'b' | b'B' | b'f' | b'F') => Ok(()),
        _ => Err("Invalid --outbuf setting -- specify N, L, or B.".into()),
    }
}

/// `--stderr=MODE`: whether informational lines go to stderr too (`all`).
pub fn stderr_mode(value: &OsStr) -> Result<bool, String> {
    let text = value.to_string_lossy();
    let lower = text.to_ascii_lowercase();
    if !lower.is_empty() {
        if "errors".starts_with(&lower) || "client".starts_with(&lower) {
            return Ok(false);
        }
        if "all".starts_with(&lower) {
            return Ok(true);
        }
    }
    Err(format!("--stderr mode \"{text}\" is not one of errors, all, or client"))
}

/// `--stop-after=MINUTES`, as seconds since 1970 from `now`.
pub fn stop_after(value: &OsStr, now: i64) -> Result<i64, String> {
    let text = value.to_string_lossy();
    let minutes: i64 =
        text.parse().ok().filter(|&minutes| minutes > 0).ok_or_else(|| format!("invalid --stop-after value: {text}"))?;
    Ok(now.saturating_add(minutes.saturating_mul(60)))
}

/// `--stop-at=[Y-]M-DTh:m` and its shorter forms (`parse_time` in rsync's util2.c): a two-digit
/// year, `/` for `-`, a date alone (midnight), a time alone (the next one), `:MM` (the next
/// such minute) and what is left out taken from the first moment after now that fits.
pub fn stop_at(value: &OsStr, now: i64) -> Result<i64, String> {
    let text = value.to_string_lossy();
    let invalid = || format!("invalid --stop-at format: {text}");
    let when = parse_stop_time(&text, now).ok_or_else(invalid)?;
    if when <= now {
        return Err(format!("--stop-at time is not in the future: {text}"));
    }
    Ok(when)
}

fn number(text: &str) -> Option<i32> {
    (!text.is_empty() && text.len() <= 4 && text.bytes().all(|byte| byte.is_ascii_digit())).then(|| text.parse().ok()).flatten()
}

fn parse_stop_time(text: &str, now: i64) -> Option<i64> {
    let (date, time) = match text.split_once(['T', 't', ' ']) {
        Some((date, time)) => (Some(date), Some(time)),
        None if text.contains(':') => (None, Some(text)),
        None => (Some(text), None),
    };
    let today = crate::ffi::broken_down(now);
    let mut fields = today;
    let mut year_given = false;
    let mut month_given = false;
    if let Some(date) = date {
        let parts: Vec<&str> = date.split(['-', '/']).collect();
        let day = number(parts.last()?)?;
        if parts.len() > 3 || !(1..=31).contains(&day) {
            return None;
        }
        fields.day = day;
        if parts.len() >= 2 {
            let month = number(parts[parts.len() - 2])?;
            if !(1..=12).contains(&month) {
                return None;
            }
            fields.month = month - 1;
            month_given = true;
        }
        if parts.len() == 3 {
            let year = number(parts[0])?;
            fields.year = match parts[0].len() {
                4 => year - 1900,
                2 => {
                    // The century that puts it nearest after now.
                    let mut full = today.year / 100 * 100 + year;
                    if full < today.year {
                        full += 100;
                    }
                    full
                }
                _ => return None,
            };
            year_given = true;
        }
    }
    let mut hour_given = time.is_some();
    match time {
        Some(time) => {
            let (hour, minute) = time.split_once(':')?;
            hour_given = !hour.is_empty();
            if hour_given {
                fields.hour = number(hour).filter(|hour| (0..24).contains(hour))?;
            } else if date.is_some() {
                return None;
            }
            fields.minute = number(minute).filter(|minute| minute.to_string().len() <= 2 && (0..60).contains(minute))?;
        }
        None => (fields.hour, fields.minute) = (0, 0),
    }
    fields.second = 0;
    let mut when = crate::ffi::seconds_at(&fields)?;
    if when <= now {
        // The next one that fits what was given.
        let mut later = fields;
        if time.is_some() && !hour_given {
            later.hour += 1;
        } else if date.is_none() {
            later.day += 1;
        } else if !month_given {
            later.month += 1;
        } else if !year_given {
            later.year += 1;
        } else {
            return Some(when);
        }
        when = crate::ffi::seconds_at(&later)?;
    }
    Some(when)
}

/// The message lines `--info` and `-v` turn on, each at a level.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(usize)]
pub enum Topic {
    Backup,
    Copy,
    Del,
    Flist,
    Misc,
    Mount,
    Name,
    Nonreg,
    Progress,
    Remove,
    Skip,
    Stats,
    Symsafe,
    /// The `--debug` flags with something to say here.
    DebugFilter,
    DebugDeltasum,
}

pub const TOPICS: usize = Topic::DebugDeltasum as usize + 1;

/// `--info`'s names, their help lines and the verbosity each level starts at (level 1 first).
const INFO: &[(&str, Topic, &str, &[u8])] = &[
    ("BACKUP", Topic::Backup, "Mention files backed up", &[2]),
    ("COPY", Topic::Copy, "Mention files copied locally on the receiving side", &[1]),
    ("DEL", Topic::Del, "Mention deletions on the receiving side", &[1]),
    ("FLIST", Topic::Flist, "Mention file-list receiving/sending (levels 1-2)", &[1]),
    ("MISC", Topic::Misc, "Mention miscellaneous information (levels 1-2)", &[1, 2]),
    ("MOUNT", Topic::Mount, "Mention mounts that were found or skipped", &[2]),
    ("NAME", Topic::Name, "Mention 1) updated file/dir names, 2) unchanged names", &[1, 2]),
    ("NONREG", Topic::Nonreg, "Mention skipped non-regular files (default 1, 0 disables)", &[0]),
    ("PROGRESS", Topic::Progress, "Mention 1) per-file progress or 2) total transfer progress", &[]),
    ("REMOVE", Topic::Remove, "Mention files removed on the sending side", &[2]),
    ("SKIP", Topic::Skip, "Mention files skipped due to transfer overrides (levels 1-2)", &[2]),
    ("STATS", Topic::Stats, "Mention statistics at end of run (levels 1-3)", &[1]),
    ("SYMSAFE", Topic::Symsafe, "Mention symlinks that are unsafe", &[1]),
];

/// `--debug`'s names and help lines. xs is another program: only FILTER and DELTASUM have
/// lines here, the ones `-vv` shows.
const DEBUG: &[(&str, &str)] = &[
    ("ACL", "Debug extra ACL info"),
    ("BACKUP", "Debug backup actions (levels 1-2)"),
    ("BIND", "Debug socket bind actions"),
    ("CHDIR", "Debug when the current directory changes"),
    ("CONNECT", "Debug connection events (levels 1-2)"),
    ("CMD", "Debug commands+options that are issued (levels 1-2)"),
    ("DEL", "Debug delete actions (levels 1-3)"),
    ("DELTASUM", "Debug delta-transfer checksumming (levels 1-4)"),
    ("DUP", "Debug weeding of duplicate names"),
    ("EXIT", "Debug exit events (levels 1-3)"),
    ("FILTER", "Debug filter actions (levels 1-3)"),
    ("FLIST", "Debug file-list operations (levels 1-4)"),
    ("FUZZY", "Debug fuzzy scoring (levels 1-2)"),
    ("GENR", "Debug generator functions"),
    ("HASH", "Debug hashtable code"),
    ("HLINK", "Debug hard-link actions (levels 1-3)"),
    ("ICONV", "Debug iconv character conversions (levels 1-2)"),
    ("IO", "Debug I/O routines (levels 1-4)"),
    ("NSTR", "Debug negotiation strings"),
    ("OWN", "Debug ownership changes in users & groups (levels 1-2)"),
    ("PROTO", "Debug protocol information"),
    ("RECV", "Debug receiver functions"),
    ("SEND", "Debug sender functions"),
    ("TIME", "Debug setting of modified times (levels 1-2)"),
];

/// The levels `--info` and `--debug` set; what they do not name goes by `-v`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Info {
    levels: [Option<u8>; TOPICS],
}

/// What `--info=help` or `--debug=help` asks for.
pub const HELP: &str = "help";

impl Info {
    /// What an option set, if one did.
    pub fn given(&self, topic: Topic) -> Option<u8> {
        self.levels[topic as usize]
    }

    /// The topic's level with `-v` given `verbose` times (-1 is `-q`).
    pub fn at(&self, topic: Topic, verbose: i64) -> u8 {
        self.given(topic).unwrap_or_else(|| match INFO.iter().find(|(_, known, ..)| *known == topic) {
            Some((.., starts)) => starts.iter().filter(|&&start| i64::from(start) <= verbose).count() as u8,
            None => u8::from(verbose >= 2),
        })
    }

    pub fn set(&mut self, topic: Topic, level: u8) {
        self.levels[topic as usize] = Some(level);
    }

    /// `--info=ITEM,...`. `Err(HELP)` asks for [`info_help`].
    pub fn parse_info(&mut self, value: &str) -> Result<(), String> {
        for item in value.split(',').filter(|item| !item.is_empty()) {
            let (name, level) = split_level(item);
            if name == "HELP" {
                return Err(HELP.into());
            }
            if name == "ALL" || name == "NONE" {
                let level = if name == "NONE" { 0 } else { level };
                for (_, topic, _, _) in INFO {
                    self.set(*topic, level);
                }
                continue;
            }
            let Some((_, topic, _, _)) = INFO.iter().find(|(known, ..)| *known == name) else {
                return Err(format!("Unknown --info item: \"{}\"", item_name(item)));
            };
            self.set(*topic, level);
        }
        Ok(())
    }

    /// `--debug=ITEM,...`.
    pub fn parse_debug(&mut self, value: &str) -> Result<(), String> {
        for item in value.split(',').filter(|item| !item.is_empty()) {
            let (name, level) = split_level(item);
            let shown = [("FILTER", Topic::DebugFilter), ("DELTASUM", Topic::DebugDeltasum)];
            match name.as_str() {
                "HELP" => return Err(HELP.into()),
                "ALL" | "NONE" => {
                    for (_, topic) in shown {
                        self.set(topic, if name == "NONE" { 0 } else { level });
                    }
                }
                _ if DEBUG.iter().any(|(known, _)| *known == name) => {
                    if let Some((_, topic)) = shown.iter().find(|(known, _)| *known == name) {
                        self.set(*topic, level);
                    }
                }
                _ => return Err(format!("Unknown --debug item: \"{}\"", item_name(item))),
            }
        }
        Ok(())
    }
}

fn split_level(item: &str) -> (String, u8) {
    let name = item_name(item);
    let digits = &item[name.len()..];
    (name.to_ascii_uppercase(), if digits.is_empty() { 1 } else { digits.parse().unwrap_or(u8::MAX) })
}

fn item_name(item: &str) -> &str {
    item.trim_end_matches(|c: char| c.is_ascii_digit())
}

const LEVELS: &str = "Use OPT or OPT1 for level 1 output, OPT2 for level 2, etc.; OPT0 silences.\n\n";

fn help_end(option: &str) -> String {
    format!(
        "\n{:<10} Set all --{option} options (e.g. all4)\n{:<10} Silence all --{option} options (same as all0)\n{:<10} Output this help message\n\nOptions added at each level of verbosity:\n",
        "ALL", "NONE", "HELP"
    )
}

/// rsync's `--info=help`.
pub fn info_help() -> String {
    let mut out = LEVELS.to_string();
    for (name, _, text, _) in INFO {
        out.push_str(&format!("{name:<10} {text}\n"));
    }
    out.push_str(&help_end("info"));
    for verbose in 0..=2u8 {
        let added: Vec<String> = INFO
            .iter()
            .filter_map(|(name, _, _, starts)| {
                let level = starts.iter().position(|&start| start == verbose)? + 1;
                Some(if level > 1 { format!("{name}{level}") } else { name.to_string() })
            })
            .collect();
        out.push_str(&format!("{verbose}) {}\n", added.join(",")));
    }
    out
}

/// rsync's `--debug=help`, less the levels that show nothing here.
pub fn debug_help() -> String {
    let mut out = LEVELS.to_string();
    for (name, text) in DEBUG {
        out.push_str(&format!("{name:<10} {text}\n"));
    }
    out.push_str(&help_end("debug"));
    out.push_str("2) DELTASUM,FILTER\n\nxs accepts every name; only DELTASUM and FILTER have lines in it.\n");
    out
}

/// `--iconv=LOCAL,REMOTE`: the charsets of this side's names and the far side's. `.` is the
/// locale's, `-` turns conversion off.
pub fn iconv(value: &OsStr) -> Option<(Vec<u8>, Vec<u8>)> {
    let bytes = value.as_encoded_bytes();
    if bytes.is_empty() || bytes == b"-" {
        return None;
    }
    let mut parts = bytes.splitn(2, |&byte| byte == b',');
    let local = parts.next().unwrap_or_default().to_vec();
    let remote = parts.next().map_or_else(|| local.clone(), <[u8]>::to_vec);
    Some((local, remote))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn integers_are_read_as_popt_reads_them() {
        let read = |text: &str| integer("timeout", OsStr::new(text));
        assert_eq!(read("30"), Ok(30));
        assert_eq!(read("0x10"), Ok(16));
        assert_eq!(read("010"), Ok(8));
        assert_eq!(read("-1"), Ok(-1));
        assert_eq!(read("3s"), Err("--timeout=3s: invalid numeric value".into()));
        assert!(read("").is_err());
        assert!(read("4294967296").is_err());
    }

    #[test]
    fn info_levels_come_from_v_unless_named() {
        let mut info = Info::default();
        info.parse_info("name0,skip,del2").unwrap();
        let at = |topic| info.at(topic, 1);
        assert_eq!((at(Topic::Name), at(Topic::Skip), at(Topic::Del)), (0, 1, 2));
        assert_eq!((at(Topic::Stats), at(Topic::Backup), at(Topic::Nonreg)), (1, 0, 1));
        let all = Info::default();
        assert_eq!((all.at(Topic::Name, 2), all.at(Topic::Misc, 2), all.at(Topic::DebugFilter, 2)), (2, 2, 1));
        assert_eq!((all.at(Topic::Name, -1), all.at(Topic::Nonreg, -1)), (0, 0));
        assert_eq!(Info::default().parse_info("name,bogus3"), Err("Unknown --info item: \"bogus\"".into()));
        assert_eq!(Info::default().parse_debug("io2,bogus"), Err("Unknown --debug item: \"bogus\"".into()));
        assert_eq!(Info::default().parse_info("help"), Err(HELP.into()));
    }

    #[test]
    fn stop_times_are_the_next_that_fit() {
        // 2026-03-05 10:30:00, in whatever zone the test runs in.
        let at = |year, month, day, hour, minute| {
            crate::ffi::seconds_at(&crate::ffi::Fields { year: year - 1900, month: month - 1, day, hour, minute, second: 0 })
                .unwrap()
        };
        let now = at(2026, 3, 5, 10, 30);
        let stop = |text: &str| stop_at(OsStr::new(text), now);
        assert_eq!(stop("11:00"), Ok(at(2026, 3, 5, 11, 0)));
        assert_eq!(stop("9:00"), Ok(at(2026, 3, 6, 9, 0)));
        assert_eq!(stop(":45"), Ok(at(2026, 3, 5, 10, 45)));
        assert_eq!(stop(":15"), Ok(at(2026, 3, 5, 11, 15)));
        assert_eq!(stop("2026-12-31"), Ok(at(2026, 12, 31, 0, 0)));
        assert_eq!(stop("26/12/31T23:59"), Ok(at(2026, 12, 31, 23, 59)));
        assert_eq!(stop("1-2"), Ok(at(2027, 1, 2, 0, 0)));
        assert_eq!(stop("4"), Ok(at(2026, 4, 4, 0, 0)));
        assert_eq!(stop("2020-01-01"), Err("--stop-at time is not in the future: 2020-01-01".into()));
        assert_eq!(stop("x"), Err("invalid --stop-at format: x".into()));
        assert_eq!(stop("25:00"), Err("invalid --stop-at format: 25:00".into()));
        assert_eq!(stop_after(OsStr::new("5"), 100), Ok(400));
        assert!(stop_after(OsStr::new("0"), 100).is_err());
    }

    #[test]
    fn sizes_and_names_have_rsyncs_limits() {
        assert!(max_alloc(OsStr::new("0")).is_ok() && max_alloc(OsStr::new("1G")).is_ok() && max_alloc(OsStr::new("5")).is_err());
        assert_eq!(checksum_choice(OsStr::new("foo")), Err("unknown checksum name: foo".into()));
        assert!(checksum_choice(OsStr::new("none,md5")).unwrap().no_transfer);
        assert_eq!(checksum_choice(OsStr::new("blake3")), Ok(ChecksumChoice { blake3: true, ..ChecksumChoice::default() }));
        assert_eq!(compresses(OsStr::new("lz4")), Ok(true));
        assert!(compresses(OsStr::new("foo")).is_err());
        assert_eq!(iconv(OsStr::new("utf8,latin1")), Some((b"utf8".to_vec(), b"latin1".to_vec())));
        assert_eq!(iconv(OsStr::new("-")), None);
    }
}
