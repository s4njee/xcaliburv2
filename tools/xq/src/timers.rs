//! Recurring jobs (plan.md QB-4): `xq --every 1h CMD` and `xq --cron '0 2 * * *' CMD` make a timer,
//! which queues a job each time it comes due.

use serde::{Deserialize, Serialize};
use x_term::{Role, exit};

use crate::ledger::{Job, NewJob};
use crate::proto::{Request, Response, TimerAction};
use crate::queue::Queue;
use crate::{Out, Outcome, ask, done, time_text, unexpected};

/// What happens when a run is due and the one before has not finished.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Overlap {
    #[default]
    Skip,
    /// It waits for the one before.
    Queue,
    Parallel,
}

impl Overlap {
    pub fn parse(text: &str) -> Option<Overlap> {
        match text {
            "skip" => Some(Overlap::Skip),
            "queue" => Some(Overlap::Queue),
            "parallel" => Some(Overlap::Parallel),
            _ => None,
        }
    }
}

/// When a timer comes due: every so often, or by a cron expression.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Rule {
    pub every_ms: Option<i64>,
    pub cron: Option<String>,
    pub overlap: Overlap,
    /// A run missed while the machine was off runs once, late.
    pub catch_up: bool,
}

impl Rule {
    pub fn check(&self) -> Result<(), String> {
        match (self.every_ms, &self.cron) {
            (Some(ms), None) if ms >= 1000 => Ok(()),
            (Some(_), None) => Err("--every: give a second or more".into()),
            (None, Some(text)) => x_time::Cron::parse(text)
                .map(drop)
                .map_err(|e| format!("--cron {e}")),
            _ => Err("give --every or --cron, not both".into()),
        }
    }

    /// The first run: now for `--every`, the expression's first time for `--cron`.
    pub fn first(&self, now: i64) -> Option<i64> {
        self.every_ms.map(|_| now).or_else(|| self.next(now, now))
    }

    /// The first time after `now`; `due` was the last one. Every so often keeps its beat.
    pub fn next(&self, due: i64, now: i64) -> Option<i64> {
        if let Some(every) = self.every_ms.filter(|ms| *ms > 0) {
            let passed = (now - due).max(0) / every + 1;
            return due.checked_add(passed.checked_mul(every)?);
        }
        let cron = x_time::Cron::parse(self.cron.as_deref()?).ok()?;
        let zone = x_time::now().time_zone().clone();
        let now = x_time::jiff::Timestamp::from_millisecond(now).ok()?;
        let next = cron.next(&now.to_zoned(zone))?;
        Some(next.timestamp().as_millisecond())
    }

    pub fn describe(&self) -> String {
        let mut text = match (self.every_ms, &self.cron) {
            (Some(ms), _) => format!("every {}", crate::setting(ms)),
            (_, Some(cron)) => format!("cron {cron}"),
            _ => String::new(),
        };
        match self.overlap {
            Overlap::Skip => {}
            Overlap::Queue => text += ", queued after the one before",
            Overlap::Parallel => text += ", in parallel",
        }
        if self.catch_up {
            text += ", caught up";
        }
        text
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Timer {
    pub id: i64,
    pub name: String,
    pub rule: Rule,
    pub job: NewJob,
    pub next_ms: Option<i64>,
    pub paused: bool,
    pub last_ms: Option<i64>,
    pub last_job: Option<i64>,
}

impl Timer {
    pub fn command_line(&self) -> String {
        let shown = Job {
            argv: self.job.argv.clone(),
            shell: self.job.shell,
            ..Job::default()
        };
        shown.command_line()
    }
}

/// A timer's name when none was given: its command's.
pub(crate) fn name_of(job: &NewJob) -> String {
    let word = job.argv.first().cloned().unwrap_or_default();
    let word = String::from_utf8_lossy(&word).into_owned();
    let word = word.split_whitespace().next().unwrap_or_default();
    let name = word.rsplit('/').next().unwrap_or_default();
    match crate::ledger::valid_name(name) {
        Ok(()) => name.into(),
        Err(_) => "timer".into(),
    }
}

pub(crate) fn add(paths: &Queue, out: &Out, rule: Rule, mut job: NewJob) -> Outcome {
    if !paths.local() {
        return Err(("add a recurring job on its own machine".into(), exit::USAGE));
    }
    let timer = Timer {
        name: name_of(&job),
        rule,
        next_ms: job.start_at_ms.take(),
        job,
        ..Timer::default()
    };
    let timer = Box::new(timer);
    match ask(paths, &Request::AddTimer { timer })? {
        Response::Timers { timers } => {
            for timer in timers {
                let next = timer.next_ms.map_or_else(|| "never".into(), time_text);
                out.say(&format!(
                    "timer {}: {}, next {next} (xq timers)",
                    out.theme.bold(Role::Strong, &timer.name),
                    timer.rule.describe()
                ));
            }
        }
        r => return Err(unexpected(r)),
    }
    crate::apps::boot(paths);
    Ok(exit::OK)
}

pub(crate) fn all(paths: &Queue) -> Result<Vec<Timer>, (String, i32)> {
    match ask(paths, &Request::Timers)? {
        Response::Timers { timers } => Ok(timers),
        r => Err(unexpected(r)),
    }
}

pub(crate) fn list(paths: &Queue, out: &Out, json: bool) -> Outcome {
    let timers = all(paths)?;
    if json {
        let list: Vec<serde_json::Value> = timers
            .iter()
            .map(|t| {
                serde_json::json!({
                    "name": t.name,
                    "every_ms": t.rule.every_ms,
                    "cron": t.rule.cron,
                    "overlap": t.rule.overlap,
                    "catch_up": t.rule.catch_up,
                    "next_ms": t.next_ms,
                    "paused": t.paused,
                    "last_ms": t.last_ms,
                    "last_job": t.last_job,
                    "group": t.job.group,
                    "command": t.command_line(),
                })
            })
            .collect();
        println!("{}", serde_json::Value::from(list));
        return Ok(exit::OK);
    }
    if timers.is_empty() {
        out.say("no timers: xq --every 1h COMMAND makes one");
        return Ok(exit::OK);
    }
    let rows = timers
        .iter()
        .map(|t| {
            let last = match (t.last_ms, t.last_job) {
                (Some(ms), Some(job)) => format!("{} (job {job})", time_text(ms)),
                _ => "-".into(),
            };
            let next = if t.paused {
                (Role::Warning, "paused".into())
            } else {
                (Role::Time, t.next_ms.map_or_else(|| "-".into(), time_text))
            };
            vec![
                (Role::Strong, t.name.clone()),
                (Role::Muted, t.rule.describe()),
                next,
                (Role::Time, last),
                (Role::Strong, t.command_line()),
            ]
        })
        .collect();
    let header = ["NAME", "WHEN", "NEXT", "LAST", "COMMAND"];
    print!("{}", crate::table(out, &header, rows));
    Ok(exit::OK)
}

pub(crate) fn act(paths: &Queue, out: &Out, names: Vec<String>, action: TimerAction) -> Outcome {
    let code = done(out, ask(paths, &Request::Timer { names, action })?)?;
    crate::apps::boot(paths);
    Ok(code)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_repeat_keeps_its_beat_and_passes_over_what_was_missed() {
        let rule = Rule {
            every_ms: Some(10_000),
            ..Rule::default()
        };
        assert_eq!(rule.first(500), Some(500));
        assert_eq!(rule.next(500, 500), Some(10_500));
        assert_eq!(rule.next(500, 700), Some(10_500));
        assert_eq!(rule.next(500, 35_000), Some(40_500));
        let cron = Rule {
            cron: Some("* * * * *".into()),
            ..Rule::default()
        };
        assert_eq!(cron.next(0, 59_999), Some(60_000));
        assert_eq!(cron.next(0, 60_000), Some(120_000));
        assert!(Rule::default().check().is_err());
        let fast = Rule {
            every_ms: Some(10),
            ..Rule::default()
        };
        assert!(fast.check().is_err());
    }
}
