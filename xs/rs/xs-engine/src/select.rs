//! Which files a copy takes, in fewer words than filter rules: `--skip` (UX-U36), `--only`
//! (UX-U37), and `--newer-than` and `--older-than` (UX-U38). The first two become ordinary
//! filter rules, which any other end knows.

use std::ffi::OsString;
use std::path::Path;

use crate::cli::{self, Cli};
use crate::filter::FilterList;

/// `--skip`'s own sets.
const SETS: [(&str, &str, &[&str]); 3] = [
    (
        "junk",
        "what operating systems leave in folders",
        &[
            ".DS_Store",
            "._*",
            ".AppleDouble/",
            ".DocumentRevisions-V100/",
            ".fseventsd/",
            ".Spotlight-V100/",
            ".TemporaryItems/",
            ".Trashes/",
            ".Trash-*/",
            "Thumbs.db",
            "ehthumbs.db",
            "desktop.ini",
            "$RECYCLE.BIN/",
            "System Volume Information/",
        ],
    ),
    (
        "caches",
        "what programs can make again as they run",
        &[
            ".cache/",
            "Library/Caches/",
            "__pycache__/",
            ".mypy_cache/",
            ".pytest_cache/",
            ".ruff_cache/",
            ".sass-cache/",
            ".parcel-cache/",
            ".thumbnails/",
            "Cache_Data/",
            "Code Cache/",
            "GPUCache/",
            "cache2/",
        ],
    ),
    (
        "build",
        "what building a project makes",
        &[
            "build/",
            "dist/",
            "target/",
            "node_modules/",
            "DerivedData/",
            ".build/",
            ".gradle/",
            ".next/",
            ".nuxt/",
            ".tox/",
            "*.class",
            "*.o",
            "*.pyc",
        ],
    ),
];

/// Where people keep sets of their own: `skip/NAME` beside the defaults file.
fn own_sets() -> Option<std::path::PathBuf> {
    Some(crate::defaults::file()?.0.parent()?.join("skip"))
}

/// Add the rules of the sets `names` (`--skip=junk,build`).
pub fn skip(filters: &mut FilterList, names: &str) -> Result<(), String> {
    for name in names.split(',') {
        if name.is_empty() || name.starts_with('.') || name.contains('/') {
            return Err(format!("--skip needs the name of a set, not {name:?}; --skip=list shows them"));
        }
        let own = own_sets().map(|dir| dir.join(name));
        match own.as_ref().map(std::fs::read) {
            Some(Ok(content)) => {
                filters.read_patterns(&content, false, false)?;
                continue;
            }
            Some(Err(error)) if !matches!(error.kind(), std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory) => {
                let path = own.unwrap_or_default();
                return Err(format!("--skip={name}: reading {}: {}", path.display(), crate::errors::describe(&error)));
            }
            _ => {}
        }
        let (_, _, patterns) = SETS
            .iter()
            .find(|(set, ..)| *set == name)
            .ok_or_else(|| format!("--skip={name}: no such set; --skip=list shows them"))?;
        for pattern in *patterns {
            filters.add_old_style(pattern.as_bytes(), false)?;
        }
    }
    Ok(())
}

/// `--skip=list`.
pub fn list() -> String {
    let mut text = String::new();
    let own = own_sets();
    let mut named: Vec<String> = own
        .iter()
        .flat_map(|dir| std::fs::read_dir(dir).into_iter().flatten().flatten())
        .filter_map(|entry| entry.file_name().into_string().ok())
        .filter(|name| !name.starts_with('.'))
        .collect();
    named.sort();
    for (name, what, patterns) in SETS.iter().filter(|(name, ..)| !named.iter().any(|own| own == name)) {
        text += &format!("{name}: {what}\n    {}\n", patterns.join("  "));
    }
    let dir = own.unwrap_or_else(|| "~/.config/xsync/skip".into());
    for name in named {
        text += &format!("{name}: {}\n", dir.join(&name).display());
    }
    text + &format!("Files in {} add sets: one --exclude pattern to a line.\n", dir.display())
}

/// One path of `--only`, without what adds nothing: `./a//b/` is `a/b`.
fn plain(path: &str) -> Result<String, String> {
    let parts: Vec<&str> = path.split('/').filter(|part| !part.is_empty() && *part != ".").collect();
    if parts.is_empty() || path.starts_with('/') || parts.contains(&"..") {
        return Err(format!("--only needs paths inside the source, not {path:?}"));
    }
    Ok(parts.join("/"))
}

/// The paths of one `--only`.
pub fn only(list: &str) -> Result<Vec<String>, String> {
    list.split(',').map(plain).collect()
}

/// `path` as a pattern that matches nothing else. A backslash means itself unless there is a
/// wildcard.
fn literal(path: &[u8]) -> Vec<u8> {
    if !path.iter().any(|byte| b"*?[".contains(byte)) {
        return path.to_vec();
    }
    path.iter().flat_map(|&byte| if b"*?[\\".contains(&byte) { vec![b'\\', byte] } else { vec![byte] }).collect()
}

/// Where the paths of a source start in the transfer: its own name, or nothing for its contents.
fn start(source: &OsString) -> Vec<u8> {
    let path = cli::parse_remote(source).path;
    match path.rsplit(|&byte| byte == b'/').next().unwrap_or_default() {
        b"" | b"." | b".." => Vec::new(),
        name => name.to_vec(),
    }
}

/// `--only`'s rules: what it names and the way there, and nothing else in those folders.
pub fn only_rules(filters: &mut FilterList, paths: &[String], sources: &[OsString]) -> Result<(), String> {
    let mut starts: Vec<Vec<u8>> = sources.iter().map(start).collect();
    starts.sort();
    starts.dedup();
    let (mut kept, mut left) = (Vec::new(), Vec::new());
    for start in &starts {
        let mut top = b"/".to_vec();
        if !start.is_empty() {
            top.extend(literal(start));
            top.push(b'/');
            kept.push(top.clone());
        }
        left.push([&top[..], b"*"].concat());
        for path in paths {
            let mut at = top.clone();
            let mut parts = path.split('/').peekable();
            while let Some(part) = parts.next() {
                at.extend(literal(part.as_bytes()));
                if parts.peek().is_none() {
                    // A file, or a folder and all that is in it.
                    kept.extend([at.clone(), [&at[..], b"/***"].concat()]);
                } else {
                    at.push(b'/');
                    kept.push(at.clone());
                    left.push([&at[..], b"*"].concat());
                }
            }
        }
    }
    for (rules, include) in [(kept, true), (left, false)] {
        for rule in rules {
            // Not `add_old_style`, to which a pattern can also be a sign and a pattern.
            filters.add_filter(&[if include { &b"+ "[..] } else { b"- " }, &rule].concat())?;
        }
    }
    Ok(())
}

/// A path of `--only` that no source has is a mistake, where it can be seen from here.
pub fn check_only(cli: &Cli) -> Result<(), String> {
    let Some((_, sources)) = cli.paths.split_last() else { return Ok(()) };
    let sources = if cli.options.list_only { &cli.paths[..] } else { sources };
    if cli.only.is_empty()
        || cli.watch_child
        || sources.iter().any(|path| cli::parse_remote(path).remote || cli::object_url(path))
    {
        return Ok(());
    }
    for path in &cli.only {
        if !sources.iter().any(|source| Path::new(source).join(path).symlink_metadata().is_ok()) {
            let source = if sources.len() == 1 { sources[0].to_string_lossy().into_owned() } else { "any source".into() };
            return Err(format!("--only: there is no {path} in {source}"));
        }
    }
    Ok(())
}

/// The moment `value` names: so long before `now`, or a local date.
pub fn moment(option: &str, value: &str, now: i64) -> Result<i64, String> {
    let bad = || format!("--{option} needs an age such as 90min, 12h, 7d, 2w, 6mo or 1y, or a date such as 2026-12-01: {value}");
    let digits = value.bytes().take_while(u8::is_ascii_digit).count();
    let (number, unit) = value.split_at(digits);
    let unit = match unit {
        "s" => 1,
        "min" => 60,
        "h" => 3600,
        "d" => 86400,
        "w" => 7 * 86400,
        "mo" => 30 * 86400,
        "y" => 365 * 86400,
        _ => 0,
    };
    if unit > 0 {
        let age = number.parse::<i64>().ok().and_then(|number| number.checked_mul(unit)).ok_or_else(bad)?;
        return now.checked_sub(age).ok_or_else(bad);
    }
    let (date, time) = value.split_once(['T', ' ']).unwrap_or((value, "00:00"));
    let numbers = |text: &str, sign: char, lengths: &[usize]| -> Option<Vec<i32>> {
        let parts: Vec<&str> = text.split(sign).collect();
        let whole = parts.len() <= lengths.len() && parts.iter().zip(lengths).all(|(part, &length)| part.len() == length);
        let digits = parts.iter().all(|part| part.bytes().all(|byte| byte.is_ascii_digit()));
        (whole && digits).then(|| parts.iter().map(|part| part.parse().unwrap_or(0)).collect())
    };
    let date = numbers(date, '-', &[4, 2, 2]).filter(|date| date.len() == 3).ok_or_else(bad)?;
    let time = numbers(time, ':', &[2, 2, 2]).filter(|time| time.len() >= 2).ok_or_else(bad)?;
    let seconds = time.get(2).copied().unwrap_or(0);
    crate::ffi::from_local([date[0], date[1], date[2], time[0], time[1], seconds]).ok_or_else(bad)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn picked(only: &[&str], sources: &[&str], path: &str, is_dir: bool) -> bool {
        let mut filters = FilterList::default();
        let only: Vec<String> = only.iter().map(|path| plain(path).unwrap()).collect();
        only_rules(&mut filters, &only, &sources.iter().map(OsString::from).collect::<Vec<_>>()).unwrap();
        // As a walk does, which never enters a folder left out.
        let mut ends: Vec<usize> = path.match_indices('/').map(|(at, _)| at).collect();
        ends.push(path.len());
        ends.iter().all(|&end| !filters.excluded(&path.as_bytes()[..end], end < path.len() || is_dir))
    }

    #[test]
    fn only_takes_what_it_names_and_the_way_there() {
        for (path, is_dir, wanted) in [
            ("a", true, true),
            ("a/x/y", false, true),
            ("c", true, true),
            ("c/d", true, true),
            ("c/d/e", false, true),
            ("c/other", false, false),
            ("b", true, false),
            ("ab", false, false),
            ("x/a", false, false),
            ("file", false, true),
        ] {
            assert_eq!(picked(&["a", "./c//d/", "file"], &["src/"], path, is_dir), wanted, "{path}");
            assert_eq!(picked(&["a", "c/d", "file"], &["/some/src"], &format!("src/{path}"), is_dir), wanted, "src/{path}");
        }
        assert!(picked(&["a", "a/b"], &["host:src/"], "a/other", false));
        assert!(picked(&["a"], &["one", "two/"], "one/a/f", false) && picked(&["a"], &["one", "two/"], "a/f", false));
        assert!(picked(&["w[1]*"], &["s/"], "w[1]*/f", false) && !picked(&["w[1]*"], &["s/"], "w1x", false));
        assert!(picked(&["- a"], &["s/"], "- a", false) && picked(&["b\\c"], &["s/"], "b\\c", false));
        for wrong in ["", "/a", "../a", "a/../b", "."] {
            assert!(plain(wrong).is_err(), "{wrong}");
        }
    }

    #[test]
    fn a_moment_is_an_age_or_a_date() {
        let now = 1_766_500_000;
        assert_eq!(moment("newer-than", "7d", now), Ok(now - 7 * 86400));
        assert_eq!(moment("newer-than", "90min", now), Ok(now - 5400));
        let day = moment("older-than", "2025-12-01", now).unwrap();
        assert_eq!(crate::ffi::local_time(day), "2025/12/01 00:00:00");
        assert_eq!(moment("older-than", "2025-12-01T13:05", now), Ok(day + 13 * 3600 + 300));
        for wrong in [
            "",
            "7",
            "7m",
            "d",
            "-7d",
            "2025-13-01",
            "2025-02-30",
            "2025-1-1",
            "2025-12",
            "2025-12-01T25:00",
            "99999999999999999999d",
        ] {
            let error = moment("older-than", wrong, now).unwrap_err();
            assert!(error.starts_with("--older-than needs an age"), "{wrong}: {error}");
        }
    }

    #[test]
    fn every_set_is_a_list_of_patterns() {
        for (name, ..) in SETS {
            let mut filters = FilterList::default();
            skip(&mut filters, name).unwrap();
            assert!(!filters.empty() && !filters.excluded(b"file.txt", false));
        }
        let mut filters = FilterList::default();
        skip(&mut filters, "junk,build").unwrap();
        assert!(filters.excluded(b"a/.DS_Store", false) && filters.excluded(b"node_modules", true));
        assert!(filters.excluded(b"$RECYCLE.BIN", true) && !filters.excluded(b"build", false));
        assert!(skip(&mut filters, "junks").is_err() && skip(&mut filters, "../junk").is_err());
    }
}
