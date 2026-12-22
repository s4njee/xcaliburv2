//! Personal defaults (P1-15): options from `$XSYNC_CONFIG` or `~/.config/xsync/config`, one or
//! more to a line, then from `$XSYNC_OPTS`, put before the command line's own. The last value
//! of an option wins, and filters add up, so the command line has the last word.
//!
//! Quotes and backslashes only split words, as a shell's do; nothing is expanded.
//! `--require-pq` and its kind are read by `transport::load_pq_defaults`.

use std::ffi::OsString;
use std::io;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::PathBuf;
use std::sync::OnceLock;

/// What a command line that only asks something, or runs a server, does without defaults.
const BYPASS: &[&str] = &[
    "--server",
    "--daemon",
    "--help",
    "--version",
    "--install",
    "--deploy",
    "--upgrade",
    "--download",
    "-V",
    "--receiver-sandbox",
];

/// Never a default: these act by themselves.
const CONTROL: &[&str] =
    &["--server", "--daemon", "--help", "--version", "--install", "--deploy", "--upgrade", "--download", "--"];

static EFFECTIVE: OnceLock<Vec<OsString>> = OnceLock::new();

/// This run's arguments with its defaults, for a rsync it hands over to.
pub fn effective_arguments() -> Vec<OsString> {
    EFFECTIVE.get().cloned().unwrap_or_else(|| std::env::args_os().skip(1).collect())
}

/// The config file `$XSYNC_CONFIG` names (none when it is empty), or the usual one, and whether
/// it must be there.
pub fn config_path() -> Option<(PathBuf, bool)> {
    if let Some(path) = std::env::var_os("XSYNC_CONFIG") {
        return (!path.is_empty()).then(|| (PathBuf::from(path), true));
    }
    let set = |name: &str| std::env::var_os(name).filter(|path| !path.is_empty()).map(PathBuf::from);
    let dir = set("XDG_CONFIG_HOME").or_else(|| set("HOME").map(|home| home.join(".config")))?;
    Some((dir.join("xsync/config"), false))
}

/// `args` with the defaults before them. `Err` says what is wrong with the defaults.
pub fn with_defaults(args: Vec<OsString>) -> Result<Vec<OsString>, String> {
    let name = |arg: &OsString| arg.as_bytes().split(|&byte| byte == b'=').next().unwrap_or_default().to_vec();
    if args.iter().take_while(|arg| *arg != "--").any(|arg| BYPASS.iter().any(|option| name(arg) == option.as_bytes())) {
        return Ok(args);
    }
    let mut all = Vec::new();
    if let Some((path, required)) = config_path() {
        match std::fs::read(&path) {
            Ok(content) => {
                for (index, line) in content.split(|&byte| byte == b'\n').enumerate() {
                    let place = format!("{} line {}", path.display(), index + 1);
                    let line = line.strip_suffix(b"\r").unwrap_or(line);
                    if line.trim_ascii_start().starts_with(b"#") {
                        continue;
                    }
                    all.extend(options(line, &place)?);
                }
            }
            Err(error) if !required && error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(format!("cannot read {}: {}", path.display(), crate::errors::describe(&error))),
        }
    }
    if let Some(text) = std::env::var_os("XSYNC_OPTS") {
        all.extend(options(text.as_bytes(), "XSYNC_OPTS")?);
    }
    let set = |name: &str| std::env::var_os(name).filter(|value| !value.is_empty());
    let mut kept = Vec::new();
    let mut iter = all.into_iter().peekable();
    while let Some(word) = iter.next() {
        let bytes = word.as_bytes().to_vec();
        let shell = bytes.starts_with(b"-e") || bytes == b"--rsh" || bytes.starts_with(b"--rsh=");
        let value = takes_next(&bytes).then(|| iter.next()).flatten();
        // The variable that says the same wins over a default.
        let settled = shell && (set("XSYNC_RSH").is_some() || set("RSYNC_RSH").is_some())
            || matches!(&bytes[..], b"--fallback" | b"--no-fallback") && set("XSYNC_FALLBACK").is_some()
            || (bytes.starts_with(b"--progress") || bytes == b"--no-progress")
                && set("XSYNC_PROGRESS").is_some_and(|value| value == "0" || value == "1");
        if !settled {
            kept.push(word);
            kept.extend(value);
        }
    }
    if kept.is_empty() {
        return Ok(args);
    }
    let own = crate::cli::parse(kept.clone());
    if let Ok(cli) = &own {
        if let Some(path) = cli.paths.first() {
            return Err(format!("defaults hold options only, not a path: {}", path.to_string_lossy()));
        }
    }
    kept.extend(args);
    let _ = EFFECTIVE.set(kept.clone());
    Ok(kept)
}

/// Whether an option takes the next word as its value.
fn takes_next(word: &[u8]) -> bool {
    match word.strip_prefix(b"--") {
        Some(name) => !name.contains(&b'=') && std::str::from_utf8(name).is_ok_and(crate::cli::takes_value),
        // A bundle whose last letter wants a value: `-e`, `-avf`.
        None => {
            word.len() > 1 && word[1..].iter().position(|byte| b"efjMBT@".contains(byte)).is_some_and(|at| at + 2 == word.len())
        }
    }
}

/// One line's options, less those `transport` reads.
fn options(line: &[u8], place: &str) -> Result<Vec<OsString>, String> {
    let words = split(line).map_err(|error| format!("{place}: {error}"))?;
    let Some(first) = words.first() else { return Ok(words) };
    if [&b"--require-pq"[..], b"--no-require-pq", b"--require-pq-for", b"--no-require-pq-for"].contains(&first.as_bytes()) {
        return Ok(Vec::new());
    }
    if let Some(word) = words.iter().find(|word| CONTROL.iter().any(|name| word == name)) {
        return Err(format!("{place}: {} cannot be a default", word.to_string_lossy()));
    }
    Ok(words)
}

fn split(line: &[u8]) -> Result<Vec<OsString>, String> {
    let mut words = Vec::new();
    let mut word: Option<Vec<u8>> = None;
    let mut bytes = line.iter().copied();
    while let Some(byte) = bytes.next() {
        match byte {
            b'\'' | b'"' => {
                let word = word.get_or_insert_with(Vec::new);
                loop {
                    match bytes.next() {
                        None => return Err("a quote is not closed".into()),
                        Some(next) if next == byte => break,
                        Some(b'\\') if byte == b'"' => {
                            let next = bytes.next().ok_or("a quote is not closed")?;
                            if !matches!(next, b'"' | b'\\' | b'$' | b'`') {
                                word.push(b'\\');
                            }
                            word.push(next);
                        }
                        Some(next) => word.push(next),
                    }
                }
            }
            b'\\' => word.get_or_insert_with(Vec::new).push(bytes.next().ok_or("nothing follows the last backslash")?),
            _ if byte.is_ascii_whitespace() => words.extend(word.take().map(OsString::from_vec)),
            _ => word.get_or_insert_with(Vec::new).push(byte),
        }
    }
    words.extend(word.map(OsString::from_vec));
    Ok(words)
}

/// A message about this run's options, saying that its defaults may be why.
pub fn blame(message: String, own: &[OsString]) -> String {
    if EFFECTIVE.get().is_none() || crate::cli::parse(own.to_vec()).is_err() {
        return message;
    }
    let file = config_path().filter(|(path, _)| path.is_file()).map(|(path, _)| path.display().to_string());
    let variable = std::env::var_os("XSYNC_OPTS").filter(|text| !text.is_empty()).map(|_| "$XSYNC_OPTS".to_string());
    let places: Vec<String> = file.into_iter().chain(variable).collect();
    format!("{message} (with the defaults in {})", places.join(" and "))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(line: &str) -> Vec<String> {
        split(line.as_bytes()).unwrap().into_iter().map(|word| word.to_string_lossy().into_owned()).collect()
    }

    #[test]
    fn words_are_split_as_a_shell_splits_them() {
        assert_eq!(words("  --jobs=4   --exclude 'scratch files' "), ["--jobs=4", "--exclude", "scratch files"]);
        assert_eq!(words(r#"--filter="- *.o" a\ b '' "x\"y" "\n""#), ["--filter=- *.o", "a b", "", "x\"y", "\\n"]);
        assert_eq!(words("$HOME ~ `id`"), ["$HOME", "~", "`id`"]);
        assert!(split(b"--exclude 'x").is_err() && split(b"x\\").is_err());
    }

    #[test]
    fn a_line_holds_options_only() {
        assert!(options(b"--require-pq-for a b", "x").unwrap().is_empty());
        assert!(options(b"-a --help", "x").unwrap_err().contains("--help cannot be a default"));
        assert!(takes_next(b"-e") && takes_next(b"--rsh") && takes_next(b"-avf") && takes_next(b"--exclude"));
        assert!(!takes_next(b"-essh") && !takes_next(b"--rsh=x") && !takes_next(b"-a") && !takes_next(b"--delete"));
    }
}
