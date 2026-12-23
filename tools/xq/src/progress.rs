//! How far along a job is (plan.md QE-2): from the events of the suite's own tools, from ffmpeg's
//! output, or from a pattern in any program's.

use std::borrow::Cow;

use regex::bytes::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::ledger::Job;
use crate::logs::Stream;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Progress {
    /// 0 to 100.
    pub percent: f64,
    pub eta_ms: Option<i64>,
}

/// A line longer than this has no progress in it.
const LINE_MOST: usize = 64 << 10;

enum Source {
    /// docs/events.md, on stderr. `ours`: xq asked for them, so the log gets words instead.
    Events {
        ours: bool,
    },
    Pattern(Regex),
    /// `Duration:` once, then `time=` or `-progress`'s `out_time_us=`.
    Ffmpeg {
        total_ms: Option<f64>,
    },
}

/// Reads a job's output as it passes by.
pub(crate) struct Watch {
    source: Source,
    started_ms: i64,
    /// The unfinished line of stdout, and of stderr.
    partial: [Vec<u8>; 2],
    pub latest: Option<Progress>,
    /// Whether it was interrupted, once its last event says so or that it was not (QH-4).
    pub stopped: Option<bool>,
}

pub(crate) fn pattern(text: &str) -> Result<Regex, String> {
    let regex = Regex::new(text).map_err(|e| format!("progress-regex: {e}"))?;
    if regex.captures_len() < 2 {
        return Err("progress-regex: put the number in brackets, as (\\d+)%".into());
    }
    Ok(regex)
}

/// What to watch a job for, and what its command needs for that.
pub(crate) struct Plan {
    source: Source,
    /// An argument to add, and where.
    argument: Option<(usize, &'static str)>,
    pub variable: Option<(&'static str, &'static str)>,
}

impl Plan {
    /// `here`: it runs on this machine. Another may have an older tool, without the events.
    pub fn of(job: &Job, here: bool) -> Option<Plan> {
        let plan = |source| Plan {
            source,
            argument: None,
            variable: None,
        };
        if let Some(text) = &job.spec.progress_regex {
            return pattern(text).ok().map(|r| plan(Source::Pattern(r)));
        }
        if job.shell {
            return None;
        }
        let words: Vec<Cow<'_, str>> = job
            .argv
            .iter()
            .map(|a| String::from_utf8_lossy(a))
            .collect();
        let program = words.first()?.rsplit('/').next()?.to_string();
        let first = words.get(1).map_or("", |w| w.as_ref());
        if program == "ffmpeg" {
            return Some(plan(Source::Ffmpeg { total_ms: None }));
        }
        // The user's own choice stays, in the log too.
        let chosen = words.iter().enumerate().find_map(|(i, w)| {
            let rest = w
                .strip_prefix("--progress")
                .or(w.strip_prefix("--xd-progress"))?;
            Some(match rest.strip_prefix('=') {
                Some(how) => how == "json",
                None => rest.is_empty() && words.get(i + 1).is_some_and(|how| how == "json"),
            })
        });
        let known = ["xs", "xc", "xct", "xd", "xdis", "xdis2"].contains(&program.as_str());
        match chosen {
            Some(true) if known => return Some(plan(Source::Events { ours: false })),
            Some(_) => return None,
            None if !known || !here => return None,
            None => {}
        }
        const FLAG: &str = "--progress=json";
        let ours = |argument, variable| {
            Some(Plan {
                source: Source::Events { ours: true },
                argument,
                variable,
            })
        };
        match (program.as_str(), first) {
            // It knows which of its commands have progress.
            ("xc", _) => ours(None, Some(("XC_PROGRESS", "json"))),
            // `xs trash` and the like are commands of their own; a copy has options or paths.
            ("xs", first) if first.starts_with('-') || first.contains(['/', ':', '.']) => {
                ours(Some((1, FLAG)), None)
            }
            // `xct cf a.tar`: the letters come first, and what follows is their arguments.
            ("xct", first) if first.starts_with('-') => ours(Some((1, FLAG)), None),
            ("xd", first) if !first.is_empty() => ours(Some((1, FLAG)), None),
            ("xdis", "run" | "av1" | "ladder") => ours(Some((2, FLAG)), None),
            ("xdis2", "job") if words.get(2).is_some_and(|w| w == "run") => {
                ours(Some((3, FLAG)), None)
            }
            _ => None,
        }
    }

    /// Whether stderr has to be told from stdout.
    pub fn apart(&self) -> bool {
        matches!(self.source, Source::Events { .. })
    }

    pub fn arguments(&self, argv: &mut Vec<Vec<u8>>) {
        if let Some((at, word)) = self.argument {
            argv.insert(at.min(argv.len()), word.into());
        }
    }

    pub fn watch(self, started_ms: i64) -> Watch {
        Watch {
            source: self.source,
            started_ms,
            partial: Default::default(),
            latest: None,
            stopped: None,
        }
    }
}

impl Watch {
    /// Takes in what a job wrote; returns what its log gets.
    pub fn feed<'a>(&mut self, stream: Stream, bytes: &'a [u8], now: i64) -> Cow<'a, [u8]> {
        let events = matches!(self.source, Source::Events { .. });
        if events && stream == Stream::Out {
            return Cow::Borrowed(bytes);
        }
        let ours = matches!(self.source, Source::Events { ours: true });
        let slot = usize::from(stream == Stream::Err);
        let mut partial = std::mem::take(&mut self.partial[slot]);
        partial.extend_from_slice(bytes);
        let mut log = Vec::new();
        let mut from = 0;
        while let Some(at) = partial[from..]
            .iter()
            .position(|b| matches!(b, b'\n' | b'\r'))
        {
            let line = &partial[from..from + at];
            let event = self.line(line, now);
            if ours {
                match event {
                    Some(text) => log.extend(text.into_bytes()),
                    None => log.extend_from_slice(&partial[from..=from + at]),
                }
            }
            from += at + 1;
        }
        partial.drain(..from);
        if partial.len() > LINE_MOST {
            if ours {
                log.append(&mut partial);
            }
            partial.clear();
        }
        self.partial[slot] = partial;
        if ours {
            Cow::Owned(log)
        } else {
            Cow::Borrowed(bytes)
        }
    }

    /// What is left at the end: a last line without its end.
    pub fn rest(&mut self) -> Vec<u8> {
        let ours = matches!(self.source, Source::Events { ours: true });
        let rest = std::mem::take(&mut self.partial[1]);
        if ours { rest } else { Vec::new() }
    }

    /// Reads one line. For an event, what the log gets in its place.
    fn line(&mut self, line: &[u8], now: i64) -> Option<String> {
        let started = self.started_ms;
        let mut found: Option<(f64, Option<i64>)> = None;
        let mut text = None;
        match &mut self.source {
            Source::Events { .. } => {
                let event: Value = serde_json::from_slice(line).ok()?;
                let (kind, tool) = (event["type"].as_str()?, event["tool"].as_str()?);
                if kind == "done" {
                    let ended = event["ended"].as_str();
                    self.stopped = ended.map(|ended| matches!(ended, "drained" | "aborted"));
                }
                found = (kind == "progress").then(|| of_event(&event)).flatten();
                text = Some(words(kind, tool, &event));
            }
            Source::Pattern(regex) => {
                let number = regex.captures_iter(line).last().and_then(|c| {
                    let number = std::str::from_utf8(c.get(1)?.as_bytes()).ok()?;
                    number.trim().replace(',', ".").parse::<f64>().ok()
                });
                found = number.map(|n| (n, None));
            }
            Source::Ffmpeg { total_ms } => {
                let line = String::from_utf8_lossy(line);
                if let Some(at) = line.find("Duration: ") {
                    // The longest of its inputs.
                    if let Some(ms) = clock_ms(&line[at + 10..]) {
                        *total_ms = Some(total_ms.map_or(ms, |t| t.max(ms)));
                    }
                }
                let done = match line.strip_prefix("out_time_us=") {
                    Some(us) => us.trim().parse::<f64>().ok().map(|us| us / 1000.0),
                    None => line.rfind("time=").and_then(|at| clock_ms(&line[at + 5..])),
                };
                if let (Some(done), Some(total)) = (done, total_ms.filter(|t| *t > 0.0)) {
                    found = Some((done / total * 100.0, None));
                }
            }
        }
        if let Some((percent, eta_ms)) = found.filter(|(p, _)| p.is_finite()) {
            let percent = percent.clamp(0.0, 100.0);
            let passed = (now - started).max(0) as f64;
            let guess = (percent >= 1.0).then(|| (passed * (100.0 - percent) / percent) as i64);
            self.latest = Some(Progress {
                percent,
                eta_ms: eta_ms.or(guess),
            });
        }
        text
    }
}

/// How much of its work a `progress` event says is done.
fn of_event(event: &Value) -> Option<(f64, Option<i64>)> {
    if event["scanning"] == true {
        return None;
    }
    let percent = [
        ("bytes", "bytes_total"),
        ("input_bytes", "bytes_total"),
        ("frames_encoded", "frames_total"),
        ("frames", "frames_total"),
        ("chunks", "chunks_total"),
        ("units_settled", "units_total"),
        ("entries", "entries_total"),
        ("files", "files_total"),
    ]
    .iter()
    .find_map(|(done, total)| {
        let total = event[total].as_f64().filter(|t| *t > 0.0)?;
        Some(event[done].as_f64()? / total * 100.0)
    })?;
    Some((percent, event["eta_ms"].as_i64()))
}

/// An event as a line of the log; nothing for those that only a program reads.
fn words(kind: &str, tool: &str, event: &Value) -> String {
    let message = event["message"].as_str().unwrap_or_default();
    match kind {
        "warning" => format!("{tool}: warning: {message}\n"),
        "error" => {
            let hint = event["hint"].as_str().map(|h| format!(" ({h})"));
            format!("{tool}: {message}{}\n", hint.unwrap_or_default())
        }
        "done" => {
            let mut parts = Vec::new();
            for (name, one, many) in [
                ("files", "file", "files"),
                ("entries", "entry", "entries"),
                ("units", "unit", "units"),
            ] {
                if let Some(n) = event[name].as_u64() {
                    parts.push(x_term::fmt::counted(n, one, many));
                }
            }
            let size = |name: &str| event[name].as_u64().map(x_term::fmt::size);
            parts.extend(size("bytes").or_else(|| {
                Some(format!(
                    "{} to {}",
                    size("input_bytes")?,
                    size("output_bytes")?
                ))
            }));
            if let Some(ms) = event["elapsed_ms"].as_u64() {
                let time = std::time::Duration::from_millis(ms);
                parts.push(format!("in {}", x_term::fmt::elapsed(time)));
            }
            let how = if event["success"] == true {
                "done"
            } else {
                "ended"
            };
            format!("{tool}: {how}: {}\n", parts.join(", "))
        }
        _ => String::new(),
    }
}

/// `00:01:02.50…` in ms.
fn clock_ms(text: &str) -> Option<f64> {
    let end = text
        .find(|c: char| !c.is_ascii_digit() && c != ':' && c != '.')
        .unwrap_or(text.len());
    let mut parts = text[..end].split(':');
    let mut next = || parts.next()?.parse::<f64>().ok();
    let (hours, minutes, seconds) = (next()?, next()?, next()?);
    Some(((hours * 60.0 + minutes) * 60.0 + seconds) * 1000.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn job(argv: &[&str]) -> Job {
        Job {
            argv: argv.iter().map(|a| a.as_bytes().to_vec()).collect(),
            ..Job::default()
        }
    }

    fn argv(words: &[&str]) -> Option<String> {
        let job = job(words);
        let plan = Plan::of(&job, true)?;
        let mut argv = job.argv.clone();
        plan.arguments(&mut argv);
        Some(String::from_utf8(argv.join(&b' ')).unwrap())
    }

    #[test]
    fn the_last_event_says_whether_a_run_was_interrupted() {
        let mut watch = Plan::of(&job(&["xdis", "run", "a.toml"]), true)
            .unwrap()
            .watch(0);
        assert_eq!(watch.stopped, None);
        for (ended, stopped) in [("drained", true), ("aborted", true), ("finished", false)] {
            let event = format!("{{\"type\":\"done\",\"tool\":\"xdis\",\"ended\":\"{ended}\"}}\n");
            watch.feed(Stream::Err, event.as_bytes(), 1);
            assert_eq!(watch.stopped, Some(stopped));
        }
    }

    #[test]
    fn the_suites_tools_are_asked_for_events() {
        let same = |words: &[&str]| assert_eq!(argv(words), None, "{words:?}");
        let with = |words: &[&str], now: &str| assert_eq!(argv(words).as_deref(), Some(now));
        with(&["xs", "-a", "src/", "b:"], "xs --progress=json -a src/ b:");
        with(
            &["/usr/bin/xct", "-cf", "a.tar"],
            "/usr/bin/xct --progress=json -cf a.tar",
        );
        with(
            &["xdis2", "job", "run", "3"],
            "xdis2 job run --progress=json 3",
        );
        with(&["xc", "create", "a.zip", "b"], "xc create a.zip b");
        // Already chosen, one way or the other; or not known to take it.
        with(
            &["xs", "--progress=json", "a/", "b/"],
            "xs --progress=json a/ b/",
        );
        same(&["xs", "--progress", "a/", "b/"]);
        same(&["xs", "trash"]);
        same(&["xct", "cf", "a.tar", "b"]);
        same(&["cp", "a", "b"]);
        assert!(Plan::of(&job(&["xs", "a/", "b/"]), false).is_none());
    }

    #[test]
    fn events_give_progress_and_the_log_gets_words() {
        let mut watch = Plan::of(&job(&["xs", "a/", "b/"]), true).unwrap().watch(0);
        assert_eq!(&*watch.feed(Stream::Out, b"data", 0), b"data");
        let line =
            br#"{"type":"progress","tool":"xs","bytes":25,"bytes_total":100,"scanning":false}"#;
        assert!(watch.feed(Stream::Err, &line[..30], 1000).is_empty());
        assert!(
            watch
                .feed(Stream::Err, &[&line[30..], b"\n"].concat(), 1000)
                .is_empty()
        );
        let progress = watch.latest.clone().unwrap();
        assert_eq!((progress.percent, progress.eta_ms), (25.0, Some(3000)));
        let text = b"ssh: hello\n{\"type\":\"error\",\"tool\":\"xs\",\"message\":\"no\"}\nlast";
        let log = watch.feed(Stream::Err, text, 1000).into_owned();
        assert_eq!(String::from_utf8(log).unwrap(), "ssh: hello\nxs: no\n");
        assert_eq!(watch.rest(), b"last");
    }

    #[test]
    fn patterns_and_ffmpeg() {
        let mut other = job(&["thing"]);
        other.spec.progress_regex = Some(r"(\d+(?:\.\d+)?)%".into());
        let mut watch = Plan::of(&other, false).unwrap().watch(0);
        let bytes = b"  1% ..\r 12.5% .. 50%\r";
        assert_eq!(&*watch.feed(Stream::Out, bytes, 1000), bytes);
        assert_eq!(watch.latest.clone().unwrap().percent, 50.0);
        assert!(pattern("%").is_err() && pattern("(").is_err());

        let mut watch = Plan::of(&job(&["ffmpeg", "-i", "a"]), false)
            .unwrap()
            .watch(0);
        watch.feed(Stream::Err, b"  Duration: 00:01:40.00, start: 0\n", 0);
        assert_eq!(watch.latest, None);
        watch.feed(Stream::Err, b"frame= 1 time=00:00:10.00 bitrate=1\r", 1000);
        assert_eq!(watch.latest.clone().unwrap().percent.round(), 10.0);
        watch.feed(Stream::Out, b"out_time_us=25000000\n", 1000);
        assert_eq!(watch.latest.clone().unwrap().percent, 25.0);
    }
}
