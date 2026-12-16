//! The NDJSON events of `--progress=json` (plan.md §5.2): one JSON object per line, in one
//! schema for the whole suite.
//!
//! Every event has `type` (`start`, `item`, `progress`, `warning`, `error`, `question` or
//! `done`), `tool`, `version`, `ts` (RFC 3339, UTC, milliseconds) and `job`, an id that stays the
//! same for the whole run; then the fields the tool adds. `done` carries `exit_code` and
//! `elapsed_ms`.
//!
//! ```text
//! {"type":"start","tool":"xs","version":"0.1.0","ts":"2026-12-09T10:00:00.000Z","job":"xs-19af3c2e1b0-4d2","src":"a/","dst":"b/"}
//! {"type":"progress","tool":"xs",…,"bytes":1048576,"bytes_total":4194304}
//! {"type":"done","tool":"xs",…,"exit_code":0,"elapsed_ms":2310}
//! ```

use std::fmt::Write as _;
use std::io::{self, Write};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

/// An event's type.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Start,
    Connection,
    Item,
    Progress,
    Warning,
    Error,
    Question,
    Done,
}

impl Kind {
    pub fn name(self) -> &'static str {
        match self {
            Kind::Start => "start",
            Kind::Connection => "connection",
            Kind::Item => "item",
            Kind::Progress => "progress",
            Kind::Warning => "warning",
            Kind::Error => "error",
            Kind::Question => "question",
            Kind::Done => "done",
        }
    }
}

/// A field's value.
#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Null,
    Bool(bool),
    Int(i64),
    UInt(u64),
    Float(f64),
    Str(String),
    /// JSON the caller already wrote, such as a nested object.
    Raw(String),
}

impl From<bool> for Value {
    fn from(value: bool) -> Value {
        Value::Bool(value)
    }
}
impl From<i64> for Value {
    fn from(value: i64) -> Value {
        Value::Int(value)
    }
}
impl From<i32> for Value {
    fn from(value: i32) -> Value {
        Value::Int(value.into())
    }
}
impl From<u64> for Value {
    fn from(value: u64) -> Value {
        Value::UInt(value)
    }
}
impl From<usize> for Value {
    fn from(value: usize) -> Value {
        Value::UInt(value as u64)
    }
}
impl From<f64> for Value {
    fn from(value: f64) -> Value {
        Value::Float(value)
    }
}
impl From<&str> for Value {
    fn from(value: &str) -> Value {
        Value::Str(value.to_owned())
    }
}
impl From<String> for Value {
    fn from(value: String) -> Value {
        Value::Str(value)
    }
}
impl<T: Into<Value>> From<Option<T>> for Value {
    fn from(value: Option<T>) -> Value {
        value.map_or(Value::Null, Into::into)
    }
}

/// `text` as a JSON string, quotes included.
pub fn quote(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if u32::from(c) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", u32::from(c));
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

impl Value {
    fn write(&self, out: &mut String) {
        match self {
            Value::Null => out.push_str("null"),
            Value::Bool(value) => out.push_str(if *value { "true" } else { "false" }),
            Value::Int(value) => out.push_str(&value.to_string()),
            Value::UInt(value) => out.push_str(&value.to_string()),
            // JSON has no NaN or infinity.
            Value::Float(value) if !value.is_finite() => out.push_str("null"),
            Value::Float(value) => out.push_str(&value.to_string()),
            Value::Str(value) => out.push_str(&quote(value)),
            Value::Raw(value) => out.push_str(value),
        }
    }
}

/// RFC 3339 in UTC with milliseconds, for `ms` since the Unix epoch.
pub fn timestamp(ms: u64) -> String {
    let days = (ms / 86_400_000) as i64;
    let rest = ms % 86_400_000;
    // Howard Hinnant's civil_from_days.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{:03}Z",
        rest / 3_600_000,
        rest / 60_000 % 60,
        rest / 1000 % 60,
        rest % 1000
    )
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |time| time.as_millis() as u64)
}

/// The fields every event has; an event's own fields take other names.
pub const ENVELOPE: [&str; 5] = ["type", "tool", "version", "ts", "job"];

/// Writes one run's events.
pub struct Events<W: Write = io::Stderr> {
    out: W,
    tool: String,
    version: String,
    job: String,
    started: Instant,
    clock: Option<u64>,
}

impl Events<io::Stderr> {
    /// Events on standard error, with a new job id.
    pub fn stderr(tool: &str, version: &str) -> Events<io::Stderr> {
        Events::new(io::stderr(), tool, version, None)
    }
}

impl<W: Write> Events<W> {
    /// Events written to `out`. `job` defaults to `tool-<ms since the epoch>-<pid>`, both in hex.
    pub fn new(out: W, tool: &str, version: &str, job: Option<String>) -> Events<W> {
        let job = job.unwrap_or_else(|| format!("{tool}-{:x}-{:x}", now_ms(), std::process::id()));
        Events {
            out,
            tool: tool.into(),
            version: version.into(),
            job,
            started: Instant::now(),
            clock: None,
        }
    }

    /// Stamps every event with `ms` instead of the time, for tests.
    pub fn with_clock(mut self, ms: u64) -> Events<W> {
        self.clock = Some(ms);
        self
    }

    pub fn job(&self) -> &str {
        &self.job
    }

    /// The line for an event of `kind` with `fields`, newline included.
    pub fn line(&self, kind: Kind, fields: &[(&str, Value)]) -> String {
        let mut out = format!(
            "{{\"type\":\"{}\",\"tool\":{},\"version\":{},\"ts\":\"{}\",\"job\":{}",
            kind.name(),
            quote(&self.tool),
            quote(&self.version),
            timestamp(self.clock.unwrap_or_else(now_ms)),
            quote(&self.job)
        );
        for (name, value) in fields {
            debug_assert!(
                !ENVELOPE.contains(name),
                "{name:?} is one of the envelope's fields"
            );
            out.push(',');
            out.push_str(&quote(name));
            out.push(':');
            value.write(&mut out);
        }
        out.push_str("}\n");
        out
    }

    /// Writes an event of `kind` with `fields`.
    pub fn emit(&mut self, kind: Kind, fields: &[(&str, Value)]) -> io::Result<()> {
        let line = self.line(kind, fields);
        self.out.write_all(line.as_bytes())?;
        self.out.flush()
    }

    pub fn start(&mut self, fields: &[(&str, Value)]) -> io::Result<()> {
        self.emit(Kind::Start, fields)
    }

    pub fn item(&mut self, fields: &[(&str, Value)]) -> io::Result<()> {
        self.emit(Kind::Item, fields)
    }

    pub fn progress(&mut self, fields: &[(&str, Value)]) -> io::Result<()> {
        self.emit(Kind::Progress, fields)
    }

    /// A warning: `message`, then `fields`.
    pub fn warning(&mut self, message: &str, fields: &[(&str, Value)]) -> io::Result<()> {
        let mut all = vec![("message", Value::from(message))];
        all.extend(fields.iter().cloned());
        self.emit(Kind::Warning, &all)
    }

    /// An error: a stable `code` (`io`, `corrupt`, `conflict`…), `message`, then `fields`.
    pub fn error(&mut self, code: &str, message: &str, fields: &[(&str, Value)]) -> io::Result<()> {
        let mut all = vec![
            ("code", Value::from(code)),
            ("message", Value::from(message)),
        ];
        all.extend(fields.iter().cloned());
        self.emit(Kind::Error, &all)
    }

    /// A question the job waits on: its `id`, `prompt` and the `choices` it takes.
    pub fn question(&mut self, id: &str, prompt: &str, choices: &[&str]) -> io::Result<()> {
        let choices = format!(
            "[{}]",
            choices
                .iter()
                .map(|choice| quote(choice))
                .collect::<Vec<_>>()
                .join(",")
        );
        self.emit(
            Kind::Question,
            &[
                ("id", id.into()),
                ("prompt", prompt.into()),
                ("choices", Value::Raw(choices)),
            ],
        )
    }

    /// The last event: `exit_code`, `elapsed_ms`, then `fields`.
    pub fn done(&mut self, exit_code: i32, fields: &[(&str, Value)]) -> io::Result<()> {
        let mut all = vec![
            ("exit_code", Value::from(exit_code)),
            (
                "elapsed_ms",
                Value::from(self.started.elapsed().as_millis() as u64),
            ),
        ];
        all.extend(fields.iter().cloned());
        self.emit(Kind::Done, &all)
    }

    /// The writer, for tests.
    pub fn get_ref(&self) -> &W {
        &self.out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn events_share_one_envelope() {
        let mut events = Events::new(Vec::new(), "xs", "0.1.0", Some("job-1".into()))
            .with_clock(1_796_299_200_123);
        events
            .start(&[("src", "a/".into()), ("dst", "b \"q\"\n".into())])
            .unwrap();
        events
            .progress(&[
                ("bytes", 10u64.into()),
                ("rate", f64::NAN.into()),
                ("eta", Option::<u64>::None.into()),
            ])
            .unwrap();
        events
            .question("overwrite", "Replace a.txt?", &["yes", "no"])
            .unwrap();
        events
            .error("io", "No such file", &[("path", "x".into())])
            .unwrap();
        let out = String::from_utf8(events.get_ref().clone()).unwrap();
        let lines: Vec<&str> = out.lines().collect();
        let head = r#""tool":"xs","version":"0.1.0","ts":"2026-12-03T12:00:00.123Z","job":"job-1""#;
        assert_eq!(
            lines[0],
            format!(r#"{{"type":"start",{head},"src":"a/","dst":"b \"q\"\n"}}"#)
        );
        assert_eq!(
            lines[1],
            format!(r#"{{"type":"progress",{head},"bytes":10,"rate":null,"eta":null}}"#)
        );
        assert_eq!(
            lines[2],
            format!(
                r#"{{"type":"question",{head},"id":"overwrite","prompt":"Replace a.txt?","choices":["yes","no"]}}"#
            )
        );
        assert_eq!(
            lines[3],
            format!(r#"{{"type":"error",{head},"code":"io","message":"No such file","path":"x"}}"#)
        );
        events.done(0, &[]).unwrap();
        let out = String::from_utf8(events.get_ref().clone()).unwrap();
        assert!(out.lines().last().unwrap().starts_with(&format!(
            r#"{{"type":"done",{head},"exit_code":0,"elapsed_ms":"#
        )));
    }

    #[test]
    fn timestamps_are_utc_dates() {
        assert_eq!(timestamp(0), "1970-01-01T00:00:00.000Z");
        assert_eq!(timestamp(951_782_400_000), "2000-02-29T00:00:00.000Z");
        assert_eq!(timestamp(4_102_444_799_999), "2099-12-31T23:59:59.999Z");
        assert_eq!(quote("\u{1}"), "\"\\u0001\"");
        assert!(
            Events::new(Vec::new(), "xc", "1", None)
                .job()
                .starts_with("xc-")
        );
    }
}
