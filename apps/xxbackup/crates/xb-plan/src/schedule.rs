//! When a plan runs next (DMN-3). Nothing here looks at the clock.

use crate::{Mistake, at};
use jiff::civil::Time;
use jiff::{ToSpan, Zoned};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::time::Duration;
use x_time::Cron;
use xb_proto::Schedule;

#[derive(Clone, Debug, PartialEq, Eq)]
enum Repeat {
    Every(Duration),
    Cron(Box<Cron>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Timing {
    repeat: Repeat,
    windows: Vec<(Time, Time)>,
    jitter: Duration,
    pub catch_up: bool,
    pub full_scan: Option<Time>,
    /// So that plans and computers get different delays, and always the same.
    seed: u64,
}

/// A run without its random delay, and when it starts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Run {
    pub planned: Zoned,
    pub start: Zoned,
}

pub fn duration(text: &str) -> Result<Duration, String> {
    match x_time::parse_duration(text) {
        Ok(time) if time.is_zero() => Err(format!("`{text}` is no time at all")),
        time => time.map_err(|error| error.to_string()),
    }
}

pub fn clock(text: &str) -> Result<Time, String> {
    Time::strptime("%H:%M", text.trim())
        .map_err(|_| format!("`{text}` is not a time of day such as 02:00"))
}

fn window(text: &str) -> Result<(Time, Time), String> {
    let bad = || format!("`{text}` is not a window such as 22:00-06:00");
    let (from, to) = text.split_once('-').ok_or_else(bad)?;
    match (clock(from), clock(to)) {
        (Ok(from), Ok(to)) if from != to => Ok((from, to)),
        _ => Err(bad()),
    }
}

impl Timing {
    pub fn new(schedule: &Schedule, seed: &impl Hash) -> crate::Result<Self> {
        let repeat = match (&schedule.every, &schedule.cron) {
            (Some(every), None) => Repeat::Every(
                duration(every)
                    .and_then(|every| {
                        if every < Duration::from_secs(60) {
                            return Err("runs have to be a minute apart or more".into());
                        }
                        Ok(every)
                    })
                    .map_err(|error| Mistake::new("schedule.every", error))?,
            ),
            (None, Some(cron)) => Repeat::Cron(Box::new(
                Cron::parse(cron).map_err(|error| Mistake::new("schedule.cron", error))?,
            )),
            _ => {
                return Err(Mistake::new(
                    "schedule",
                    "a schedule needs either `every` or `cron`",
                ));
            }
        };
        let jitter = at("schedule.jitter", schedule.jitter.as_deref(), duration)?;
        let jitter = jitter.unwrap_or_default();
        if matches!(repeat, Repeat::Every(every) if jitter >= every) {
            return Err(Mistake::new(
                "schedule.jitter",
                "`jitter` has to be shorter than `every`",
            ));
        }
        let mut hasher = DefaultHasher::new();
        seed.hash(&mut hasher);
        let windows = schedule.windows.iter().enumerate().map(|(index, text)| {
            window(text).map_err(|error| Mistake::new(format!("schedule.windows.{index}"), error))
        });
        let timing = Self {
            repeat,
            windows: windows.collect::<Result<_, _>>()?,
            jitter,
            catch_up: schedule.catch_up,
            full_scan: at("schedule.full-scan", schedule.full_scan.as_deref(), clock)?,
            seed: hasher.finish(),
        };
        if timing.next(&x_time::now()).is_none() {
            return Err(Mistake::new(
                "schedule.windows",
                "the schedule never comes to a time in its windows",
            ));
        }
        Ok(timing)
    }

    /// The next `count` starts from now on.
    pub fn starts(&self, count: usize) -> Vec<Zoned> {
        let mut last = x_time::now();
        let mut starts = Vec::new();
        while starts.len() < count
            && let Some(run) = self.next(&last)
        {
            starts.push(run.start);
            last = run.planned;
        }
        starts
    }

    /// Whether a run may start at this time.
    pub fn is_open(&self, now: &Zoned) -> bool {
        let time = now.time();
        self.windows.is_empty()
            || self.windows.iter().any(|&(from, to)| {
                if from < to {
                    from <= time && time < to
                } else {
                    from <= time || time < to
                }
            })
    }

    /// The first time from `at` on that is in a window.
    pub fn opening(&self, at: &Zoned) -> Option<Zoned> {
        if self.is_open(at) {
            return Some(at.clone());
        }
        let starts = self.windows.iter().filter_map(|&(from, _)| {
            (0..2).find_map(|days| {
                let date = at.date().checked_add(days.days()).ok()?;
                let start = date.to_datetime(from).to_zoned(at.time_zone().clone());
                start.ok().filter(|start| start > at)
            })
        });
        starts.min()
    }

    /// The first run after one that was planned for `last`.
    pub fn next(&self, last: &Zoned) -> Option<Run> {
        let planned = match &self.repeat {
            Repeat::Every(every) => self.opening(&last.checked_add(*every).ok()?)?,
            Repeat::Cron(cron) => {
                let mut time = cron.next(last)?;
                // Four years of `@hourly`.
                let mut tries = 35_064;
                while !self.is_open(&time) {
                    tries -= 1;
                    if tries == 0 {
                        return None;
                    }
                    time = cron.next(&time)?;
                }
                time
            }
        };
        let start = planned.checked_add(self.delay(&planned)).ok()?;
        // A delay must not lead out of the window.
        let start = if self.is_open(&start) {
            start
        } else {
            planned.clone()
        };
        Some(Run { planned, start })
    }

    fn delay(&self, planned: &Zoned) -> Duration {
        let mut hasher = DefaultHasher::new();
        (self.seed, planned.timestamp().as_second()).hash(&mut hasher);
        Duration::from_secs(hasher.finish() % (self.jitter.as_secs() + 1))
    }

    /// What the next run counts from when this one starts now. Runs at an
    /// interval stay where they are on the clock, unless some were missed.
    pub fn after(&self, run: &Run, now: &Zoned) -> Zoned {
        match self.repeat {
            Repeat::Every(every)
                if run.planned.checked_add(every).is_ok_and(|next| next > *now) =>
            {
                run.planned.clone()
            }
            _ => now.clone(),
        }
    }

    /// Whether the time to read every file came after `last`.
    pub fn is_full(&self, last: &Zoned, now: &Zoned) -> bool {
        let Some(time) = self.full_scan else {
            return false;
        };
        let today = now
            .date()
            .to_datetime(time)
            .to_zoned(now.time_zone().clone());
        let Ok(today) = today else { return false };
        let latest = if today <= *now {
            today
        } else {
            let Ok(yesterday) = today.checked_sub(1.day()) else {
                return false;
            };
            yesterday
        };
        *last < latest
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOON: &str = "2026-12-23T12:00:00-05:00[America/New_York]"; // a Wednesday

    fn timing(change: impl FnOnce(&mut Schedule)) -> crate::Result<Timing> {
        let mut schedule = Schedule::default();
        change(&mut schedule);
        Timing::new(&schedule, &"plan")
    }

    fn nexts(timing: &Timing, from: &str, count: usize) -> Vec<String> {
        let mut last: Zoned = from.parse().unwrap();
        (0..count)
            .map(|_| {
                let run = timing.next(&last).unwrap();
                last = run.planned;
                run.start.strftime("%a %H:%M %:z").to_string()
            })
            .collect()
    }

    #[test]
    fn intervals_and_cron_keep_to_the_windows() {
        let hourly = timing(|it| {
            it.every = Some("6h".into());
            it.windows = vec!["22:00-06:00".into()];
        });
        assert_eq!(
            nexts(&hourly.unwrap(), NOON, 3),
            ["Wed 22:00 -05:00", "Thu 04:00 -05:00", "Thu 22:00 -05:00"]
        );
        let cron = timing(|it| {
            it.cron = Some("0 */5 * * *".into());
            it.windows = vec!["22:00-06:00".into(), "14:30-15:30".into()];
        });
        assert_eq!(
            nexts(&cron.unwrap(), NOON, 3),
            ["Wed 15:00 -05:00", "Thu 00:00 -05:00", "Thu 05:00 -05:00"]
        );
    }

    #[test]
    fn summer_time_changes_no_interval() {
        let timing = timing(|it| it.every = Some("1h".into())).unwrap();
        let spring = "2026-03-08T00:30:00-05:00[America/New_York]";
        assert_eq!(
            nexts(&timing, spring, 2),
            ["Sun 01:30 -05:00", "Sun 03:30 -04:00"]
        );
    }

    #[test]
    fn a_delay_is_short_stays_the_same_and_leaves_no_window() {
        let timing = timing(|it| {
            it.every = Some("1h".into());
            it.jitter = Some("5m".into());
            it.windows = vec!["00:00-23:02".into()];
        })
        .unwrap();
        let mut last: Zoned = NOON.parse().unwrap();
        let mut delays = std::collections::HashSet::new();
        for _ in 0..100 {
            let run = timing.next(&last).unwrap();
            assert_eq!(timing.next(&last).unwrap(), run);
            assert!(timing.is_open(&run.start));
            let delay = run.planned.duration_until(&run.start).as_secs();
            assert!((0..=300).contains(&delay));
            delays.insert(delay);
            last = run.planned;
        }
        assert!(delays.len() > 50);
    }

    #[test]
    fn the_first_run_after_the_time_of_day_is_a_full_one() {
        let timing = timing(|it| {
            it.every = Some("1h".into());
            it.full_scan = Some("02:00".into());
        })
        .unwrap();
        let at = |text: &str| -> Zoned {
            format!("2026-12-{text}:00-05:00[America/New_York]")
                .parse()
                .unwrap()
        };
        assert!(!timing.is_full(&at("23T02:10"), &at("24T01:59")));
        assert!(timing.is_full(&at("23T02:10"), &at("24T02:00")));
        assert!(!timing.is_full(&at("24T02:00"), &at("24T03:00")));
        assert!(timing.is_full(&at("20T12:00"), &at("24T01:00")));
    }

    #[test]
    fn mistakes() {
        let every = |text: &str| Some(text.to_owned());
        let changes: [fn(&mut Schedule); 9] = [
            |_| {},
            |it| it.every = Some("soon".into()),
            |it| it.every = Some("5s".into()),
            |it| it.cron = Some("0 25 * * *".into()),
            |it| (it.every, it.cron) = (Some("1h".into()), Some("@daily".into())),
            |it| (it.every, it.jitter) = (Some("1h".into()), Some("1h".into())),
            |it| (it.every, it.windows) = (Some("1h".into()), vec!["22:00".into()]),
            |it| (it.cron, it.windows) = (Some("@daily".into()), vec!["01:00-02:00".into()]),
            |it| (it.every, it.full_scan) = (Some("1h".into()), Some("26:00".into())),
        ];
        for (index, change) in changes.into_iter().enumerate() {
            assert!(timing(change).is_err(), "{index}");
        }
        assert!(timing(|it| it.every = every("90m")).is_ok());
    }
}
