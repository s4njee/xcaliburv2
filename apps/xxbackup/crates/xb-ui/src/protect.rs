//! How well plans are protected: the 3-2-1-1-0 rule and the age of the last
//! good backup (GUI-2). Nothing here draws.

use crate::say;
use jiff::Timestamp;
use std::collections::BTreeSet;
use xb_proto::{Destination, Job, PlanStatus, Repository, Role, State};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Grade {
    Met,
    /// Nobody knows.
    Unknown,
    Missing,
}

/// Where a click on a rule leads.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Fix {
    /// The destinations of this plan.
    Destinations(String),
    /// Check this repository.
    Check(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rule {
    pub number: &'static str,
    pub title: &'static str,
    pub detail: String,
    pub grade: Grade,
    pub fix: Option<Fix>,
}

/// What kind of place an address leads to.
fn medium(url: &str) -> &'static str {
    match url.split_once("://").map(|(scheme, _)| scheme) {
        None | Some("file") => "disk",
        Some("sftp" | "ssh" | "http" | "https" | "xxb" | "rest" | "iroh") => "server",
        Some(_) => "object storage",
    }
}

/// The rules in their order: copies, media, offsite, immutable, errors.
pub fn rules(status: &PlanStatus, repositories: &[Repository], history: &[Job]) -> [Rule; 5] {
    let plan = &status.plan;
    // A copy that is not there does not count, whatever the plan says.
    let good: Vec<&Destination> = plan
        .destinations
        .iter()
        .filter(|to| to.enabled && status.last_success.contains_key(&to.repository))
        .collect();
    let names = |all: &[&Destination]| {
        let names: Vec<&str> = all.iter().map(|to| to.repository.as_str()).collect();
        names.join(" · ")
    };
    let with = |roles: &[Role]| -> Vec<&Destination> {
        let good = good.iter().copied();
        good.filter(|to| roles.contains(&to.role)).collect()
    };
    let fix = || Some(Fix::Destinations(plan.name.clone()));
    let rule = |number, title, met: bool, detail: String| Rule {
        number,
        title,
        detail,
        grade: if met { Grade::Met } else { Grade::Missing },
        fix: if met { None } else { fix() },
    };
    // The files themselves are the first copy, on the disk of the computer.
    let media: BTreeSet<&str> = good
        .iter()
        .filter_map(|to| repositories.iter().find(|it| it.name == to.repository))
        .map(|repository| medium(&repository.url))
        .chain(["disk"])
        .collect();
    let offsite = with(&[Role::Offsite, Role::Immutable]);
    let immutable = with(&[Role::Immutable]);
    let or = |text: String, other: &str| if text.is_empty() { other.into() } else { text };
    let copies = match good.len() {
        0 => "Only the files themselves".into(),
        _ => format!("The files · {}", names(&good)),
    };
    [
        rule("3", "Copies", good.len() >= 2, copies),
        rule(
            "2",
            "Media",
            media.len() >= 2,
            media.iter().copied().collect::<Vec<_>>().join(" + "),
        ),
        rule(
            "1",
            "Offsite",
            !offsite.is_empty(),
            or(names(&offsite), "No destination has the role offsite"),
        ),
        rule(
            "1",
            "Immutable",
            !immutable.is_empty(),
            or(names(&immutable), "No destination has the role immutable"),
        ),
        errors(&good, history),
    ]
}

/// The last check and the last drill of each repository.
fn errors(good: &[&Destination], history: &[Job]) -> Rule {
    let rule = |grade, detail, fix| Rule {
        number: "0",
        title: "Errors on verification",
        detail,
        grade,
        fix,
    };
    let mut unchecked = None;
    for to in good {
        let name = &to.repository;
        let last = |kind: &str| {
            let mut jobs = history.iter();
            let job = jobs.find(|job| {
                job.kind == kind && job.repository == *name && job.state != State::Cancelled
            });
            job.map(|job| job.state)
        };
        let fix = Some(Fix::Check(name.clone()));
        let mut good = false;
        for (kind, bad) in [
            ("check", "The last check of {} found errors"),
            ("drill", "The last restore drill from {} failed"),
        ] {
            match last(kind) {
                Some(State::Succeeded) => good = true,
                Some(State::Failed | State::Partial) => {
                    return rule(Grade::Missing, bad.replace("{}", name), fix);
                }
                _ => {}
            }
        }
        if !good {
            unchecked = Some((name, fix));
        }
    }
    match unchecked {
        Some((name, fix)) => rule(Grade::Unknown, format!("{name} was never checked"), fix),
        None if good.is_empty() => rule(Grade::Unknown, "There is nothing to check".into(), None),
        None => rule(
            Grade::Met,
            "All repositories passed their last check or drill".into(),
            None,
        ),
    }
}

/// For each rule the plan that is worst off, or `None` without plans.
pub fn worst(
    plans: &[PlanStatus],
    repositories: &[Repository],
    history: &[Job],
) -> Option<[Rule; 5]> {
    let mut worst: Option<[Rule; 5]> = None;
    let enabled = plans.iter().filter(|status| status.plan.enabled);
    let several = enabled.clone().count() > 1;
    for status in enabled {
        let mut rules = rules(status, repositories, history);
        for rule in &mut rules {
            if several && rule.grade != Grade::Met && rule.number != "0" {
                rule.detail = format!("{}: {}", status.plan.name, rule.detail);
            }
        }
        match &mut worst {
            None => worst = Some(rules),
            Some(worst) => {
                for (worst, rule) in worst.iter_mut().zip(rules) {
                    if rule.grade > worst.grade {
                        *worst = rule;
                    }
                }
            }
        }
    }
    worst
}

pub fn score(rules: &[Rule]) -> usize {
    rules.iter().filter(|rule| rule.grade == Grade::Met).count()
}

/// The destination whose last good backup is oldest. `None` when one has none.
pub fn oldest(status: &PlanStatus) -> Option<Timestamp> {
    let enabled = status.plan.destinations.iter().filter(|to| to.enabled);
    enabled
        .map(|to| say::parse(status.last_success.get(&to.repository)?))
        .collect::<Option<Vec<_>>>()?
        .into_iter()
        .min()
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Health {
    Running,
    Queued,
    Failed,
    Late,
    Waiting(String),
    Off,
    /// There is no good backup yet.
    New,
    Protected,
}

impl Health {
    pub fn text(&self) -> String {
        match self {
            Self::Running => "Backing up".into(),
            Self::Queued => "In the queue".into(),
            Self::Failed => "Failed".into(),
            Self::Late => "Late".into(),
            Self::Waiting(why) => say::capital(why),
            Self::Off => "Off".into(),
            Self::New => "No backup yet".into(),
            Self::Protected => "Protected".into(),
        }
    }
}

/// `active` are the jobs that wait or run.
pub fn health<'a>(
    status: &PlanStatus,
    active: impl Iterator<Item = &'a Job>,
    history: &[Job],
) -> Health {
    let name = Some(status.plan.name.as_str());
    let mut queued = false;
    for job in active.filter(|job| job.plan.as_deref() == name) {
        if job.state == State::Running {
            return Health::Running;
        }
        queued = true;
    }
    let mut seen = BTreeSet::new();
    let failed = history
        .iter()
        .filter(|job| job.plan.as_deref() == name && job.state != State::Cancelled)
        .filter(|job| job.kind == "backup" && seen.insert(&job.repository))
        .any(|job| job.state == State::Failed);
    match () {
        () if queued => Health::Queued,
        () if failed => Health::Failed,
        () if !status.overdue.is_empty() => Health::Late,
        () if status.waiting.is_some() => {
            Health::Waiting(status.waiting.clone().unwrap_or_default())
        }
        () if !status.plan.enabled => Health::Off,
        () if oldest(status).is_none() => Health::New,
        () => Health::Protected,
    }
}

/// In words, when a plan runs.
pub fn schedule(status: &PlanStatus) -> String {
    let Some(schedule) = &status.plan.schedule else {
        return "by hand".into();
    };
    let text = match (&schedule.every, &schedule.cron) {
        (Some(every), _) => format!("every {every}"),
        (None, Some(cron)) => cron.trim_start_matches('@').into(),
        (None, None) => "by hand".into(),
    };
    match &schedule.full_scan {
        Some(time) => format!("{text} · {time} full"),
        None => text,
    }
}

/// Bytes that jobs moved in each of `count` equal pieces of time that end
/// `now`, as rates: what came out of repositories, and what went in.
pub fn traffic(
    jobs: &[Job],
    now: Timestamp,
    range: std::time::Duration,
    count: usize,
) -> (Vec<f32>, Vec<f32>) {
    let (mut down, mut up) = (vec![0.; count], vec![0.; count]);
    let end = now.as_second() as f64;
    let step = range.as_secs_f64() / count as f64;
    let begin = end - range.as_secs_f64();
    for job in jobs {
        let (Some(start), Some(stop)) = (
            say::parse(&job.started),
            job.finished.as_deref().map_or(Some(now), say::parse),
        ) else {
            continue;
        };
        let (into, bytes) = match job.kind.as_str() {
            "backup" | "import_tar" => (&mut up, job.progress.uploaded),
            "restore" | "dump" => (&mut down, job.progress.written),
            _ => continue,
        };
        let start = start.as_millisecond() as f64 / 1000.;
        let stop = (stop.as_millisecond() as f64 / 1000.).max(start + 1.);
        let rate = bytes as f64 / (stop - start);
        for (index, piece) in into.iter_mut().enumerate() {
            let from = begin + step * index as f64;
            let shared = (stop.min(from + step) - start.max(from)).max(0.);
            *piece += (rate * shared / step) as f32;
        }
    }
    (down, up)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::link::tests::job;
    use std::time::Duration;
    use xb_proto::Plan;

    fn status(roles: &[(&str, Role)]) -> PlanStatus {
        PlanStatus {
            plan: Plan {
                name: "home".into(),
                destinations: roles
                    .iter()
                    .map(|(name, role)| Destination {
                        repository: (*name).into(),
                        role: *role,
                        enabled: true,
                    })
                    .collect(),
                ..Plan::default()
            },
            last_success: roles
                .iter()
                .map(|(name, _)| ((*name).into(), "2026-12-25T00:00:00Z".into()))
                .collect(),
            ..PlanStatus::default()
        }
    }

    fn repositories() -> Vec<Repository> {
        [("nas", "/mnt/nas"), ("cloud", "s3://bucket/x")]
            .map(|(name, url)| Repository {
                name: name.into(),
                url: url.into(),
                ..Repository::default()
            })
            .into()
    }

    fn check(repository: &str, state: State) -> Job {
        Job {
            kind: "check".into(),
            repository: repository.into(),
            plan: None,
            ..job(9, state)
        }
    }

    #[test]
    fn only_copies_that_exist_count() {
        let mut full = status(&[("nas", Role::Primary), ("cloud", Role::Immutable)]);
        let mut history = vec![
            check("nas", State::Succeeded),
            check("cloud", State::Succeeded),
        ];
        let repositories = repositories();
        let grades = |status: &PlanStatus, history: &[Job]| {
            rules(status, &repositories, history).map(|rule| rule.grade)
        };
        use Grade::*;
        assert_eq!(grades(&full, &history), [Met; 5]);
        history.insert(0, check("cloud", State::Failed));
        assert_eq!(grades(&full, &history), [Met, Met, Met, Met, Missing]);
        full.last_success.remove("cloud");
        let rules = rules(&full, &repositories, &history);
        assert_eq!(score(&rules), 1);
        assert_eq!(rules[2].fix, Some(Fix::Destinations("home".into())));
        assert_eq!(oldest(&full), None);
        let time = "2026-12-25T00:00:00Z".to_owned();
        full.last_success.insert("cloud".into(), time);
        // A drill counts too, and a good one does not hide what a check found.
        let mut drill = |state| {
            let mut job = check("cloud", state);
            job.kind = "drill".into();
            history.insert(0, job);
            grades(&full, &history)[4]
        };
        assert_eq!(drill(State::Succeeded), Missing);
        history.retain(|job| job.kind != "check" || job.repository != "cloud");
        assert_eq!(grades(&full, &history)[4], Met);
        history[0].state = State::Failed;
        assert_eq!(grades(&full, &history)[4], Missing);
        full.last_success.remove("cloud");
        // A plan without any backup does not pass for lack of errors.
        full.last_success.clear();
        assert_eq!(grades(&full, &history)[4], Unknown);
    }

    #[test]
    fn the_worst_plan_counts() {
        let good = status(&[("nas", Role::Primary), ("cloud", Role::Immutable)]);
        let mut bad = status(&[("nas", Role::Primary)]);
        bad.plan.name = "work".into();
        let all = [good, bad.clone()];
        let rules = worst(&all, &repositories(), &[]).unwrap();
        assert!(rules[0].detail.starts_with("work: "), "{rules:?}");
        assert_eq!(rules[4].grade, Grade::Unknown);
        bad.plan.enabled = false;
        assert_eq!(worst(&[bad], &repositories(), &[]), None);
    }

    #[test]
    fn the_state_of_a_plan() {
        let mut plan = status(&[("nas", Role::Primary)]);
        let see = |plan: &PlanStatus, active: &[Job], history: &[Job]| {
            health(plan, active.iter(), history)
        };
        assert_eq!(see(&plan, &[], &[]), Health::Protected);
        let running = job(3, State::Running);
        let failed = job(2, State::Failed);
        assert_eq!(
            see(&plan, &[running], std::slice::from_ref(&failed)),
            Health::Running
        );
        assert_eq!(
            see(&plan, &[], std::slice::from_ref(&failed)),
            Health::Failed
        );
        let better = [job(4, State::Succeeded), failed];
        assert_eq!(see(&plan, &[], &better), Health::Protected);
        plan.overdue = vec!["nas".into()];
        assert_eq!(see(&plan, &[], &better), Health::Late);
        plan.overdue.clear();
        plan.last_success.clear();
        assert_eq!(see(&plan, &[], &[]), Health::New);
    }

    #[test]
    fn traffic_is_spread_over_the_time_of_a_job() {
        let now: Timestamp = "2026-12-25T12:00:00Z".parse().unwrap();
        let mut backup = job(1, State::Succeeded);
        backup.started = "2026-12-25T11:59:30Z".into();
        backup.finished = Some("2026-12-25T11:59:50Z".into());
        backup.progress.uploaded = 2000;
        let (down, up) = traffic(&[backup], now, Duration::from_secs(60), 6);
        assert_eq!(up, [0., 0., 0., 100., 100., 0.]);
        assert_eq!(down, [0.; 6]);
    }
}
