//! Stepping back while somebody uses the machine (backlog.md G17.2): the `[host.xdis.busy]` table
//! of hosts.toml. Nothing here reads a clock.

use std::time::{Duration, Instant};

use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use xdis_wire::Others;

use crate::host::{Cores, Percent};
use crate::schedule::{Levels, Patch};

/// Load that comes and goes counts by its average over about this time.
const SMOOTH: Duration = Duration::from_secs(30);
/// Once it has stepped back, less than this share of the limit is quiet.
const QUIET: f64 = 0.6;

/// The table as hosts.toml has it.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Entry {
    #[serde(default = "quarter")]
    others: f64,
    #[serde(default)]
    programs: Vec<String>,
    #[serde(default = "ten_minutes")]
    quiet: String,
    #[serde(default)]
    pause: bool,
    slots: Option<u16>,
    min_free_mib: Option<u64>,
    cores: Option<Cores>,
    #[serde(rename = "yield")]
    yields: Option<bool>,
    cpu: Option<Percent>,
    bandwidth: Option<String>,
}

fn quarter() -> f64 {
    25.0
}

fn ten_minutes() -> String {
    "10m".into()
}

#[derive(Clone, Debug)]
pub(crate) struct Rule {
    /// The share of the processor, in percent, that others may use before it steps back.
    others: f64,
    pub programs: Vec<String>,
    quiet: Duration,
    pub pause: bool,
    patch: Patch,
}

impl Rule {
    pub fn new(entry: Entry) -> Result<Self> {
        let rule = Self {
            others: entry.others,
            programs: entry.programs,
            quiet: x_time::parse_duration(&entry.quiet).context("quiet")?,
            pause: entry.pause,
            patch: Patch::new(
                entry.slots,
                entry.min_free_mib,
                entry.cores,
                entry.yields,
                entry.cpu,
                entry.bandwidth.as_deref(),
            )?,
        };
        ensure!(
            rule.others > 0.0 && rule.others <= 100.0,
            "others is a percentage of the processor, 1 to 100"
        );
        ensure!(
            rule.pause || !rule.patch.names().is_empty(),
            "say what to do: pause = true, or fewer slots or cores, or cpu"
        );
        Ok(rule)
    }

    pub fn limits_copies(&self) -> bool {
        self.patch.limits_copies()
    }

    /// Never more than `levels` allow. Returns the names of the settings that it changed.
    pub fn apply(&self, levels: &mut Levels) -> Vec<&'static str> {
        let before = levels.clone();
        self.patch.set(levels);
        levels.slots = levels.slots.min(before.slots);
        levels.min_free_mib = levels.min_free_mib.max(before.min_free_mib);
        levels.yields |= before.yields;
        levels.cpu = [levels.cpu, before.cpu].into_iter().flatten().min();
        if before.bandwidth > 0 && levels.bandwidth > 0 {
            levels.bandwidth = levels.bandwidth.min(before.bandwidth);
        } else {
            levels.bandwidth = levels.bandwidth.max(before.bandwidth);
        }
        [
            ("slots", levels.slots != before.slots),
            ("min_free_mib", levels.min_free_mib != before.min_free_mib),
            (
                "cores",
                (&levels.cpus, levels.cores) != (&before.cpus, before.cores),
            ),
            ("yield", levels.yields != before.yields),
            ("cpu", levels.cpu != before.cpu),
            ("bandwidth", levels.bandwidth != before.bandwidth),
        ]
        .into_iter()
        .filter_map(|(name, changed)| changed.then_some(name))
        .collect()
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Away {
    pub since_ms: i64,
    pub why: String,
}

/// What is known of the others on one machine.
#[derive(Clone, Debug, Default)]
pub(crate) struct State {
    /// The smoothed load, and when it was last known.
    load: Option<(f64, Instant)>,
    last_busy: Option<Instant>,
    away: Option<Away>,
    /// It was resumed by hand, so it steps back again only after a quiet time.
    overruled: bool,
}

impl State {
    pub fn away(&self) -> Option<&Away> {
        self.away.as_ref()
    }

    /// Takes in what the machine says now. A machine that says nothing is quiet.
    pub fn look(&mut self, rule: &Rule, others: Option<&Others>, now: Instant, now_ms: i64) {
        let percent = others.and_then(|others| others.percent);
        if let Some(percent) = percent {
            let load = match self.load {
                Some((load, at)) => {
                    let time = now.saturating_duration_since(at).as_secs_f64();
                    load + (percent - load) * (1.0 - (-time / SMOOTH.as_secs_f64()).exp())
                }
                None => percent,
            };
            self.load = Some((load, now));
        }
        let load = percent.and(self.load).map(|(load, _)| load);
        let program = others.and_then(|others| others.program.as_ref());
        let limit = if self.away.is_some() || self.overruled {
            rule.others * QUIET
        } else {
            rule.others
        };
        let why = match (program, load) {
            (Some(program), _) => Some(format!("{program} is running")),
            (None, Some(load)) if load >= limit => {
                Some(format!("other programs use {load:.0} % of the processor"))
            }
            _ => None,
        };
        if let Some(why) = why {
            self.last_busy = Some(now);
            if self.away.is_none() && !self.overruled {
                self.away = Some(Away {
                    since_ms: now_ms,
                    why,
                });
            }
        } else if self
            .last_busy
            .is_none_or(|at| now.saturating_duration_since(at) >= rule.quiet)
        {
            self.away = None;
            self.overruled = false;
        }
    }

    /// Somebody wants the machine to go on. Returns whether it had stepped back.
    pub fn overrule(&mut self) -> bool {
        let was = self.away.take().is_some();
        self.overruled |= was;
        was
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rule(text: &str) -> Result<Rule> {
        Rule::new(toml::from_str(text).unwrap())
    }

    fn load(percent: f64) -> Others {
        Others {
            percent: Some(percent),
            program: None,
        }
    }

    /// Runs one look a second, and returns the seconds at which it stepped back and returned.
    fn changes(rule: &Rule, load_at: impl Fn(u64) -> f64, seconds: u64) -> Vec<(u64, bool)> {
        let start = Instant::now();
        let mut state = State::default();
        let mut changes = Vec::new();
        for second in 0..seconds {
            let was = state.away().is_some();
            let now = start + Duration::from_secs(second);
            state.look(rule, Some(&load(load_at(second))), now, 0);
            if state.away().is_some() != was {
                changes.push((second, !was));
            }
        }
        changes
    }

    #[test]
    fn it_steps_back_for_lasting_load_and_does_not_swing() {
        let rule = rule("slots = 1\nquiet = \"5m\"").unwrap();
        // A short peak is nothing.
        let peak = |second| {
            if (100..105).contains(&second) {
                90.0
            } else {
                2.0
            }
        };
        assert!(changes(&rule, peak, 1000).is_empty());
        // Work from second 100 to 1000 that comes and goes.
        let work = |second: u64| match second {
            100..1000 if second % 20 < 12 => 70.0,
            _ => 1.0,
        };
        let seen = changes(&rule, work, 2000);
        assert_eq!(seen.len(), 2, "{seen:?}");
        assert!((105..140).contains(&seen[0].0) && (1290..1340).contains(&seen[1].0));
        // Around the limit it changes once.
        let near = |second: u64| if second % 100 < 50 { 27.0 } else { 23.0 };
        assert_eq!(changes(&rule, near, 5000), [(0, true)]);
    }

    #[test]
    fn a_program_counts_at_once_and_a_resume_lasts_until_it_is_quiet() {
        let rule = rule("pause = true\nquiet = \"10s\"\nprograms = [\"blender\"]").unwrap();
        let start = Instant::now();
        let at = |seconds| start + Duration::from_secs(seconds);
        let blender = Others {
            percent: None,
            program: Some("blender".into()),
        };
        let mut state = State::default();
        state.look(&rule, Some(&blender), at(0), 7);
        assert_eq!(state.away().unwrap().why, "blender is running");
        assert_eq!(state.away().unwrap().since_ms, 7);
        assert!(state.overrule() && !state.overrule());
        state.look(&rule, Some(&blender), at(60), 8);
        assert!(state.away().is_none());
        state.look(&rule, None, at(65), 8);
        state.look(&rule, Some(&blender), at(66), 8);
        assert!(state.away().is_none(), "it was not quiet for long enough");
        state.look(&rule, None, at(76), 8);
        state.look(&rule, Some(&blender), at(77), 9);
        assert!(state.away().is_some());
        state.look(&rule, None, at(87), 9);
        assert!(state.away().is_none());
    }

    #[test]
    fn the_more_careful_setting_counts() {
        let rule = rule("slots = 2\nyield = false\nbandwidth = \"50M\"").unwrap();
        let levels = |slots, yields, bandwidth| Levels {
            slots,
            yields,
            bandwidth,
            ..Levels::default()
        };
        let mut night = levels(6, false, 0);
        assert_eq!(rule.apply(&mut night), ["slots", "bandwidth"]);
        assert_eq!(night.slots, 2);
        let mut day = levels(1, true, 1000);
        assert!(rule.apply(&mut day).is_empty());
        assert_eq!(day, levels(1, true, 1000));
    }

    #[test]
    fn a_table_must_say_what_to_do() {
        assert!(rule("others = 30").is_err());
        assert!(rule("others = 0\npause = true").is_err());
        assert!(rule("cores = 4").is_ok());
    }
}
