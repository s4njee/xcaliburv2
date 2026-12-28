//! What the tray says, from what the service knows. Nothing here draws.

use jiff::{SignedDuration, Timestamp};
use std::collections::{BTreeMap, BTreeSet};
use xb_proto::{Job, PlanStatus, Plans, State};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Mood {
    Good,
    Running,
    Warning,
    Failed,
}

/// All that is known of the service.
#[derive(Debug, Default)]
pub struct Known {
    /// Why there is no connection.
    pub offline: Option<String>,
    /// Those that wait or run.
    pub active: BTreeMap<u64, Job>,
    pub plans: Plans,
    /// Jobs that ended, the newest first.
    pub history: Vec<Job>,
}

impl Known {
    /// Returns whether a job ended, so that the rest can be others now.
    pub fn follow(&mut self, job: Job) -> bool {
        if job.state.is_over() {
            self.active.remove(&job.id);
            return true;
        }
        self.active.insert(job.id, job);
        false
    }

    pub fn names(&self) -> Vec<String> {
        let plans = self.plans.plans.iter();
        plans.map(|status| status.plan.name.clone()).collect()
    }

    /// The mood and why.
    pub fn say(&self, now: Timestamp) -> (Mood, String) {
        if let Some(why) = &self.offline {
            return (
                Mood::Warning,
                format!("The backup service is not running: {why}"),
            );
        }
        let mut running = self.active.values();
        if let Some(job) = running.find(|job| job.state == State::Running) {
            let of = job.plan.as_ref().unwrap_or(&job.repository);
            let text = match job.kind.as_str() {
                "backup" => format!("Backing up {of} to {}", job.repository),
                kind => format!("At work: {} of {}", kind.replace('_', " "), job.repository),
            };
            return (Mood::Running, text);
        }
        let plans = || self.plans.plans.iter().filter(|it| it.plan.enabled);
        if let Some(text) = plans().find_map(|status| self.failed(status)) {
            return (Mood::Failed, text);
        }
        if let Some(broken) = self.plans.broken.first() {
            return (Mood::Failed, format!("A plan cannot be read: {broken}"));
        }
        let late = plans().find(|status| !status.overdue.is_empty());
        if let Some(status) = late {
            let to = status.overdue.join(" and ");
            let text = format!("The backup of {} to {to} is too old", status.plan.name);
            return (Mood::Warning, text);
        }
        // The oldest of the newest good backups: so far back all is safe.
        let mut oldest = None;
        for status in plans() {
            for to in status.plan.destinations.iter().filter(|it| it.enabled) {
                let time = status.last_success.get(&to.repository);
                let Some(time) = time.and_then(|time| time.parse::<Timestamp>().ok()) else {
                    let text = format!(
                        "{} has no backup in {} yet",
                        status.plan.name, to.repository
                    );
                    return (Mood::Warning, text);
                };
                oldest = Some(oldest.map_or(time, |old: Timestamp| old.min(time)));
            }
        }
        match oldest {
            None => (Mood::Warning, "Nothing is backed up yet".into()),
            Some(time) => {
                let ago = ago(now.duration_since(time));
                (
                    Mood::Good,
                    format!("All backups are good. The oldest is from {ago}"),
                )
            }
        }
    }

    /// Which of its last jobs went wrong.
    fn failed(&self, status: &PlanStatus) -> Option<String> {
        let name = &status.plan.name;
        let mut seen = BTreeSet::new();
        let last = self.history.iter().filter(|job| {
            job.plan.as_ref() == Some(name)
                && matches!(&*job.kind, "backup" | "drill")
                && job.state != State::Cancelled
                && seen.insert((&job.kind, &job.repository))
        });
        let failed = last.into_iter().find(|job| job.state == State::Failed)?;
        let to = &failed.repository;
        Some(match &*failed.kind {
            "drill" => format!("The restore drill of {name} from {to} failed"),
            _ => format!("The backup of {name} to {to} failed"),
        })
    }
}

fn ago(time: SignedDuration) -> String {
    let some = |number: i64, one: &str| match number {
        1 => format!("1 {one} ago"),
        _ => format!("{number} {one}s ago"),
    };
    match time.as_mins() {
        ..=0 => "now".into(),
        minutes @ ..60 => some(minutes, "minute"),
        minutes @ ..2880 => some(minutes / 60, "hour"),
        minutes => some(minutes / 1440, "day"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use xb_proto::{Destination, Plan, Progress};

    fn job(id: u64, kind: &str, state: State) -> Job {
        Job {
            id,
            kind: kind.into(),
            repository: "nas".into(),
            plan: Some("home".into()),
            scheduled: true,
            state,
            started: "2026-12-25T00:00:00Z".into(),
            finished: None,
            progress: Progress::default(),
            snapshot: None,
            error: None,
            warnings: 0,
            failed: 0,
            drill: None,
        }
    }

    #[test]
    fn the_worst_is_said_first() {
        let now: Timestamp = "2026-12-25T03:10:00Z".parse().unwrap();
        let mut known = Known::default();
        assert_eq!(known.say(now).0, Mood::Warning);
        known.plans.plans.push(PlanStatus {
            plan: Plan {
                name: "home".into(),
                destinations: vec![Destination {
                    repository: "nas".into(),
                    role: Default::default(),
                    enabled: true,
                }],
                ..Plan::default()
            },
            ..PlanStatus::default()
        });
        assert_eq!(known.say(now).1, "home has no backup in nas yet");
        let time = "2026-12-25T00:00:00Z".to_owned();
        known.plans.plans[0].last_success.insert("nas".into(), time);
        let (mood, text) = known.say(now);
        assert_eq!(mood, Mood::Good);
        assert!(text.ends_with("3 hours ago"), "{text}");

        known.plans.plans[0].overdue.push("nas".into());
        assert_eq!(known.say(now).0, Mood::Warning);
        // A later one that was good makes up for it.
        known.history.push(job(1, "backup", State::Failed));
        assert_eq!(known.say(now).0, Mood::Failed);
        known.history.insert(0, job(2, "backup", State::Succeeded));
        assert_eq!(known.say(now).0, Mood::Warning);
        known.history.insert(0, job(3, "drill", State::Failed));
        assert!(known.say(now).1.contains("drill"));

        assert!(!known.follow(job(4, "backup", State::Running)));
        assert_eq!(
            known.say(now),
            (Mood::Running, "Backing up home to nas".into())
        );
        assert!(known.follow(job(4, "backup", State::Succeeded)));
        assert_eq!(known.say(now).0, Mood::Failed);
        known.offline = Some("no".into());
        assert_eq!(known.say(now).0, Mood::Warning);
    }
}
