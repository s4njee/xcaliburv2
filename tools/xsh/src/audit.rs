//! An append-only record of who used this daemon, one JSON object per line. Contents and secrets
//! are never in it.

use std::fs::{self, File, OpenOptions};
use std::io::{self, BufRead, BufReader, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result};
use serde_json::{Value, json};

use crate::peers::now;
use crate::settings::Paths;

/// The log is set aside at this size, and one earlier file is kept.
const LIMIT: u64 = 16 << 20;

/// Whether stderr is the systemd journal, which a session's holder may keep writing to after the
/// daemon that started it has gone.
pub(crate) fn journal() -> bool {
    std::env::var_os("JOURNAL_STREAM").is_some()
}

pub(crate) struct Log {
    path: PathBuf,
}

impl Log {
    pub fn new(paths: &Paths) -> Self {
        Self::at(paths.state_base.join("xcalibur/xsh/audit.jsonl"))
    }

    pub fn at(path: PathBuf) -> Self {
        Self { path }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    fn earlier(&self) -> PathBuf {
        self.path.with_extension("jsonl.1")
    }

    /// Losing a record must not stop the work it describes, but it is reported.
    pub fn append(&self, event: &str, record: &Value) {
        let mut line = json!({"time": now(), "event": event});
        if let (Some(line), Some(record)) = (line.as_object_mut(), record.as_object()) {
            line.extend(record.clone());
        }
        // For the journal, which more accounts may read: what ran is in the private file only.
        let _ = writeln!(io::stderr(), "xshd: {}", summary(&line, false));
        if let Err(error) = self.write(&line) {
            let _ = writeln!(
                io::stderr(),
                "xshd: write the audit log {}: {error}",
                self.path.display()
            );
        }
    }

    fn write(&self, line: &Value) -> io::Result<()> {
        if let Some(folder) = self.path.parent() {
            // Peer history is kept beside this, and insists on a private folder.
            fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(folder)?;
        }
        let mut file = self.open()?;
        while file.metadata()?.len() >= LIMIT {
            // Another process may have set the file aside while this one waited for the lock.
            if fs::metadata(&self.path).is_ok_and(|current| {
                file.metadata()
                    .is_ok_and(|mine| mine.ino() == current.ino())
            }) {
                fs::rename(&self.path, self.earlier())?;
            }
            file = self.open()?;
        }
        let mut bytes = serde_json::to_vec(line)?;
        bytes.push(b'\n');
        file.write_all(&bytes)
    }

    fn open(&self) -> io::Result<File> {
        let file = OpenOptions::new()
            .append(true)
            .create(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(&self.path)?;
        file.lock()?;
        Ok(file)
    }
}

pub(crate) fn show(
    paths: &Paths,
    peer: Option<&str>,
    since: Option<Duration>,
    json: bool,
) -> Result<()> {
    let log = Log::new(paths);
    let oldest = since.map_or(0, |since| now().saturating_sub(since.as_secs()));
    let mut output = io::stdout().lock();
    for path in [log.earlier(), log.path().to_owned()] {
        let file = match File::open(&path) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error).with_context(|| format!("read {}", path.display())),
        };
        for line in BufReader::new(file).lines() {
            let line = line?;
            // A crash can leave half a line.
            let Ok(record) = serde_json::from_str::<Value>(&line) else {
                continue;
            };
            if record["time"].as_u64().unwrap_or(0) < oldest
                || peer.is_some_and(|peer| record["peer"] != peer)
            {
                continue;
            }
            let result = if json {
                writeln!(output, "{line}")
            } else {
                writeln!(output, "{}", describe(&record))
            };
            match result {
                Err(error) if error.kind() == io::ErrorKind::BrokenPipe => return Ok(()),
                result => result?,
            }
        }
    }
    Ok(())
}

fn describe(record: &Value) -> String {
    let time = record["time"]
        .as_i64()
        .and_then(|time| jiff::Timestamp::from_second(time).ok())
        .map_or_else(
            || "-".into(),
            |time| {
                time.to_zoned(jiff::tz::TimeZone::system())
                    .strftime("%Y-%m-%d %H:%M:%S")
                    .to_string()
            },
        );
    format!("{time}  {}", summary(record, true))
}

fn summary(record: &Value, commands: bool) -> String {
    let text = |key: &str| record[key].as_str().unwrap_or("-").to_owned();
    let mut line = format!("{}  {}", text("peer"), text("event"));
    let mut add = |part: String| {
        line.push_str("  ");
        line.push_str(&part);
    };
    for key in ["kind", "service"] {
        if record[key].is_string() {
            add(text(key));
        }
    }
    if commands && let Some(words) = record["argv"].as_array() {
        let words: Vec<_> = words.iter().filter_map(Value::as_str).collect();
        // A command can hold anything, including text that would drive the reader's terminal.
        add(words.join(" ").escape_debug().to_string());
    }
    if let Some(code) = record["exit"]["code"].as_i64() {
        add(format!("exit {code}"));
    }
    if let Some(name) = record["exit"]["signal"]["name"].as_str() {
        add(format!("killed by {name}"));
    }
    if let (Some(received), Some(sent)) = (record["in"].as_u64(), record["out"].as_u64()) {
        add(format!("{received} bytes in, {sent} out"));
    }
    if let Some(seconds) = record["seconds"].as_u64() {
        add(format!("after {seconds}s"));
    }
    if record["reason"].is_string() {
        add(text("reason").escape_debug().to_string());
    }
    line
}

/// A duration such as `90s`, `30m`, `24h` or `7d`.
pub(crate) fn duration(text: &str) -> Result<Duration> {
    let invalid = || format!("{text:?} is not a duration such as 30m, 24h or 7d");
    let digits = text.trim_end_matches(|c: char| c.is_ascii_alphabetic());
    let unit = match &text[digits.len()..] {
        "s" => 1,
        "m" => 60,
        "h" => 3600,
        "d" => 86400,
        "" if digits == "0" => 0,
        _ => anyhow::bail!(invalid()),
    };
    let count: u64 = digits.parse().with_context(invalid)?;
    count
        .checked_mul(unit)
        .filter(|seconds| *seconds <= 3650 * 86400)
        .map(Duration::from_secs)
        .with_context(invalid)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn records_are_private_and_the_log_is_bounded() {
        let root = tempfile::tempdir().unwrap();
        let log = Log::at(root.path().join("state/audit.jsonl"));
        log.append("start", &json!({"peer": "laptop"}));
        let mode = fs::metadata(log.path()).unwrap().mode();
        assert_eq!(mode & 0o777, 0o600);
        let folder = fs::metadata(root.path().join("state")).unwrap().mode();
        assert_eq!(folder & 0o777, 0o700);
        let file = OpenOptions::new().write(true).open(log.path()).unwrap();
        file.set_len(LIMIT).unwrap();
        log.append("end", &json!({"peer": "laptop"}));
        assert!(log.earlier().is_file());
        let text = fs::read_to_string(log.path()).unwrap();
        let record: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(record["event"], "end");
    }

    #[test]
    fn descriptions_cannot_drive_the_terminal() {
        let line = describe(&json!({
            "time": 0, "event": "end", "peer": "laptop", "argv": ["printf \u{1b}[2J"],
            "exit": {"signal": {"number": 9, "name": "SIGKILL"}},
        }));
        assert!(!line.contains('\u{1b}') && line.contains("killed by SIGKILL"));
    }

    #[test]
    fn durations_have_units() {
        assert_eq!(duration("24h").unwrap().as_secs(), 86400);
        assert_eq!(duration("0").unwrap().as_secs(), 0);
        for bad in ["", "5", "h", "-1h", "1.5h", "1w", "99999999999999999999d"] {
            assert!(duration(bad).is_err(), "{bad}");
        }
    }
}
