//! RET-1: what `forget` keeps. The first tables are the examples in
//! https://restic.readthedocs.io/en/stable/060_forget.html

mod common;

use common::*;
use jiff::tz::TimeZone;
use jiff::{Span, Timestamp, ToSpan, civil};
use std::fs;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;
use xb_core::job::{ErrorKind, JobPath};
use xb_core::ledger::{self, Ledger};
use xb_core::repository::{Caches, Repository};
use xb_core::retention::{Count, Decision, Policy, Within};
use xb_core::snapshots::{GroupBy, Summary, list};
use xb_format::RepositoryIdentity;
use xb_format::snapshot::{Compression, Config, SnapshotId};
use xb_store::{Backend, LocalStore};

fn at(time: Timestamp) -> Summary {
    let text = time.strftime("%Y-%m-%dT%H:%M:%SZ").to_string();
    Summary {
        id: format!("{}-{:016x}", time.strftime("%Y%m%dT%H%M%SZ"), 7),
        time: text,
        host: "mopped".into(),
        user: "me".into(),
        paths: vec![JobPath::from("/home/user/work")],
        tags: vec![],
        description: String::new(),
        parent: None,
        program: "test".into(),
        standalone: false,
        entries: 1,
        files: 1,
        bytes: 1,
    }
}

fn utc(text: &str) -> Timestamp {
    let time: civil::DateTime = text.parse().unwrap();
    time.to_zoned(TimeZone::UTC).unwrap().timestamp()
}

fn all(times: &[&str]) -> Vec<Summary> {
    times.iter().map(|time| at(utc(time))).collect()
}

fn decide(policy: &Policy, snapshots: Vec<Summary>) -> Vec<Decision> {
    let now = utc("2126-01-01T00:00:00");
    policy.apply(snapshots, now, &TimeZone::UTC).unwrap()
}

/// Time and reasons of what stays.
fn kept(policy: &Policy, snapshots: Vec<Summary>) -> Vec<(String, String)> {
    decide(policy, snapshots)
        .into_iter()
        .filter(Decision::is_kept)
        .map(|kept| {
            let time = kept.snapshot.time.replace('T', " ");
            (
                time.trim_end_matches(":00Z").to_owned(),
                kept.reasons.join(", "),
            )
        })
        .collect()
}

fn check(policy: &Policy, snapshots: Vec<Summary>, expected: &[(&str, &str)]) {
    let kept = kept(policy, snapshots);
    let kept: Vec<_> = kept
        .iter()
        .map(|(time, why)| (time.as_str(), why.as_str()))
        .collect();
    assert_eq!(kept, expected);
}

fn within(text: &str) -> Within {
    text.parse().unwrap()
}

/// Every weekday for two weeks, twice on Fridays, and one Wednesday missed.
fn weekdays() -> Vec<Summary> {
    all(&[
        "2025-04-21T11:00",
        "2025-04-22T11:00",
        "2025-04-23T11:00",
        "2025-04-24T11:00",
        "2025-04-25T11:00",
        "2025-04-25T23:00",
        "2025-04-28T11:00",
        "2025-04-29T11:00",
        "2025-05-01T11:00",
        "2025-05-02T11:00",
        "2025-05-02T23:00",
    ])
}

#[test]
fn two_versions_of_a_snapshot_count_as_one() {
    // As a prune leaves them that was killed before it could retire the old.
    let old = all(&["2025-04-21T11:00", "2025-04-22T11:00", "2025-04-23T11:00"]);
    let mut both = old.clone();
    for it in &old {
        let id: SnapshotId = it.id.parse().unwrap();
        let once = id.successor().unwrap();
        for id in [once.successor().unwrap(), once] {
            both.push(Summary {
                id: id.as_str().into(),
                ..it.clone()
            });
        }
    }
    let policy = Policy {
        last: Count::Newest(2),
        ..Policy::default()
    };
    let decisions = decide(&policy, both.clone());
    assert_eq!(decisions.len(), 9);
    for it in decisions {
        assert_eq!(it.is_kept(), it.snapshot.time != old[0].time, "{it:?}");
    }
    // A repaired snapshot has other content, so it counts by itself.
    both.truncate(3);
    let id: SnapshotId = old[2].id.parse().unwrap();
    both.push(Summary {
        id: id.successor().unwrap().as_str().into(),
        files: 0,
        ..old[2].clone()
    });
    let left = decide(&policy, both).into_iter().filter(Decision::is_kept);
    assert!(left.into_iter().all(|it| it.snapshot.time == old[2].time));
}

/// Older versions made these. Their IDs say nothing about the order, but the parents do.
#[test]
fn of_backups_in_the_same_second_the_last_stays() {
    let first = at(utc("2025-05-02T23:00:00"));
    let next = |parent: &Summary, end: &str| Summary {
        id: format!("20250502T230000Z-{end:0>16}"),
        parent: Some(parent.id.clone()),
        ..first.clone()
    };
    let second = next(&first, "5");
    let third = next(&second, "6");
    let mut snapshots = vec![third.clone(), first.clone(), second.clone()];
    xb_core::snapshots::sort(&mut snapshots);
    assert_eq!(snapshots, [first.clone(), second.clone(), third.clone()]);
    let latest = xb_core::snapshots::resolve(&snapshots, "latest").unwrap();
    assert_eq!(latest.id, third.id);
    let parent = xb_core::snapshots::parent(&snapshots, &third, GroupBy::default()).unwrap();
    assert_eq!(parent.id, third.id);
    let policy = Policy {
        last: Count::Newest(1),
        ..Policy::default()
    };
    snapshots.rotate_left(1);
    let left: Vec<_> = decide(&policy, snapshots)
        .into_iter()
        .filter(Decision::is_kept)
        .map(|it| it.snapshot.id)
        .collect();
    assert_eq!(left, [third.id]);

    // Two that name each other are no reason to hang.
    let (a, b) = (next(&second, "5"), next(&first, "7"));
    let mut circle = vec![
        Summary {
            parent: Some(b.id.clone()),
            ..a.clone()
        },
        Summary {
            parent: Some(a.id),
            ..b
        },
    ];
    xb_core::snapshots::sort(&mut circle);
    assert_eq!(circle.len(), 2);
}

#[test]
fn restics_example_of_five_days() {
    let policy = Policy {
        daily: Count::Newest(5),
        ..Policy::default()
    };
    check(
        &policy,
        weekdays(),
        &[
            ("2025-04-25 23:00", "daily snapshot"),
            ("2025-04-28 11:00", "daily snapshot"),
            ("2025-04-29 11:00", "daily snapshot"),
            ("2025-05-01 11:00", "daily snapshot"),
            ("2025-05-02 23:00", "daily snapshot"),
        ],
    );
}

#[test]
fn restics_example_of_days_within_a_week() {
    let policy = Policy {
        within_daily: within("7d"),
        ..Policy::default()
    };
    check(
        &policy,
        weekdays(),
        &[
            ("2025-04-28 11:00", "daily within 7d"),
            ("2025-04-29 11:00", "daily within 7d"),
            ("2025-05-01 11:00", "daily within 7d"),
            ("2025-05-02 23:00", "daily within 7d"),
        ],
    );
}

/// A backup every day for 100 years: 7 days, 4 more weeks, 12 or 11 more
/// months, and 75 or 74 more years.
#[test]
fn restics_example_of_a_hundred_years() {
    let policy = Policy {
        daily: Count::Newest(7),
        weekly: Count::Newest(5),
        monthly: Count::Newest(12),
        yearly: Count::Newest(75),
        ..Policy::default()
    };
    let end = utc("2125-08-20T12:00:00");
    let days = (0..36500).map(|day| at(end - Span::new().hours(24 * day)));
    let decisions = decide(&policy, days.collect());
    let with = |reason: &str| {
        decisions
            .iter()
            .filter(|decision| decision.reasons.iter().any(|r| r == reason))
            .count()
    };
    assert_eq!(with("daily snapshot"), 7);
    assert_eq!(with("weekly snapshot"), 5);
    assert_eq!(with("monthly snapshot"), 12);
    assert_eq!(with("yearly snapshot"), 75);
    let kept: Vec<_> = decisions.iter().filter(|d| d.is_kept()).collect();
    // The newest one is of all four kinds. 2125-08-19 is a Sunday, so one
    // more day ends a week, and 2124-12-31 ends a month and a year.
    let expected = 7 + (5 - 2) + (12 - 1) + (75 - 2);
    assert_eq!(kept.len(), expected);
    for decision in &kept {
        let date = decision.snapshot.instant().to_zoned(TimeZone::UTC).date();
        if decision.reasons == ["yearly snapshot"] {
            assert_eq!((date.month(), date.day()), (12, 31));
        }
        if decision.reasons == ["monthly snapshot"] {
            assert_eq!(date, date.last_of_month());
        }
        if decision.reasons == ["weekly snapshot"] {
            assert_eq!(date.weekday(), civil::Weekday::Sunday);
        }
    }
}

#[test]
fn every_rule_and_its_edges() {
    let three = || all(&["2025-01-30T10:10", "2025-01-30T10:50", "2025-01-31T10:00"]);
    let table = [
        (
            Policy {
                last: Count::Newest(2),
                ..Policy::default()
            },
            three(),
            vec![
                ("2025-01-30 10:50", "last snapshot"),
                ("2025-01-31 10:00", "last snapshot"),
            ],
        ),
        // The rule could keep more, so the oldest stays too.
        (
            Policy {
                hourly: Count::Newest(3),
                ..Policy::default()
            },
            three(),
            vec![
                ("2025-01-30 10:10", "oldest hourly snapshot"),
                ("2025-01-30 10:50", "hourly snapshot"),
                ("2025-01-31 10:00", "hourly snapshot"),
            ],
        ),
        (
            Policy {
                monthly: Count::Newest(1),
                last: Count::Newest(1),
                ..Policy::default()
            },
            three(),
            vec![("2025-01-31 10:00", "last snapshot, monthly snapshot")],
        ),
        (
            Policy {
                yearly: Count::All,
                ..Policy::default()
            },
            all(&["2023-05-01T00:00", "2024-01-01T00:00", "2024-12-31T23:59"]),
            vec![
                ("2023-05-01 00:00", "yearly snapshot"),
                ("2024-12-31 23:59", "yearly snapshot"),
            ],
        ),
        // 2024-12-30 is in the first week of 2025.
        (
            Policy {
                weekly: Count::Newest(2),
                ..Policy::default()
            },
            all(&[
                "2024-12-28T00:00",
                "2024-12-29T00:00",
                "2024-12-30T00:00",
                "2025-01-05T00:00",
            ]),
            vec![
                ("2024-12-29 00:00", "weekly snapshot"),
                ("2025-01-05 00:00", "weekly snapshot"),
            ],
        ),
        (
            Policy {
                within: within("1y1m1d1h"),
                ..Policy::default()
            },
            all(&["2024-01-09T09:00", "2024-01-09T09:01", "2025-02-10T10:00"]),
            vec![
                ("2024-01-09 09:01", "within 1y1m1d1h"),
                ("2025-02-10 10:00", "within 1y1m1d1h"),
            ],
        ),
    ];
    for (policy, snapshots, expected) in table {
        check(&policy, snapshots, &expected);
    }
}

#[test]
fn snapshots_of_the_future_stay_and_do_not_count_as_the_newest() {
    let policy = Policy {
        within: within("2d"),
        ..Policy::default()
    };
    let snapshots = all(&[
        "2025-01-01T00:00",
        "2025-01-09T00:00",
        "2025-01-10T00:00",
        "2031-01-01T00:00",
    ]);
    let decisions = policy
        .apply(snapshots, utc("2025-01-10T12:00"), &TimeZone::UTC)
        .unwrap();
    let kept: Vec<_> = decisions.iter().map(Decision::is_kept).collect();
    assert_eq!(kept, [false, true, true, true]);
}

#[test]
fn days_are_those_of_the_local_time() {
    let policy = Policy {
        daily: Count::Newest(1),
        ..Policy::default()
    };
    let snapshots = all(&["2025-07-01T03:00", "2025-07-01T05:00"]);
    let zone = TimeZone::fixed(jiff::tz::offset(-4));
    let now = utc("2025-07-02T00:00");
    let two = Policy {
        daily: Count::Newest(2),
        ..Policy::default()
    };
    let count = |policy: &Policy, zone: &TimeZone| {
        let decisions = policy.apply(snapshots.clone(), now, zone).unwrap();
        decisions
            .iter()
            .filter(|d| d.reasons == ["daily snapshot"])
            .count()
    };
    assert_eq!(count(&policy, &zone), 1);
    assert_eq!(count(&two, &zone), 2);
    assert_eq!(count(&two, &TimeZone::UTC), 1);
}

#[test]
fn tags_and_groups() {
    let mut snapshots = weekdays();
    snapshots[0].tags = vec!["a".into(), "b".into()];
    snapshots[1].tags = vec!["a".into()];
    snapshots[2].host = "other".into();
    let tags = |sets: &[&str]| Policy {
        tags: sets
            .iter()
            .map(|set| set.split(',').map(Into::into).collect())
            .collect(),
        ..Policy::default()
    };
    check(
        &tags(&["a,b", "a"]),
        snapshots.clone(),
        &[
            ("2025-04-21 11:00", "has tags a,b, has tags a"),
            ("2025-04-22 11:00", "has tags a"),
        ],
    );
    assert_eq!(kept(&tags(&[""]), snapshots.clone()).len(), 9);

    let last = Policy {
        last: Count::Newest(1),
        ..Policy::default()
    };
    let plan = last
        .plan(snapshots.clone(), GroupBy::default(), false)
        .unwrap();
    assert_eq!(plan.len(), 2);
    for (_, decisions) in &plan {
        assert!(decisions.last().unwrap().is_kept());
        assert_eq!(decisions.iter().filter(|d| d.is_kept()).count(), 1);
    }
    // The other host has no snapshot with these tags.
    let refused = tags(&["a"]).plan(snapshots.clone(), GroupBy::default(), false);
    assert_eq!(*refused.unwrap_err().kind(), ErrorKind::InvalidRequest);
    assert!(
        Policy::default()
            .plan(snapshots.clone(), GroupBy::default(), false)
            .is_err()
    );
    let plan = Policy::default()
        .plan(snapshots, GroupBy::default(), true)
        .unwrap();
    assert!(plan.iter().flat_map(|(_, d)| d).all(|d| !d.is_kept()));
}

#[test]
fn lengths_of_time_and_counts() {
    for text in ["2y5m7d3h", "1d", "75y"] {
        assert_eq!(within(text).to_string(), text);
    }
    for text in ["", "0d", "7", "d", "1w", "1d2d", "-1d", "99999d", "1.5d"] {
        assert!(text.parse::<Within>().is_err(), "{text}");
    }
    assert_eq!("unlimited".parse::<Count>().unwrap(), Count::All);
    assert_eq!("3".parse::<Count>().unwrap(), Count::Newest(3));
    assert!("-1".parse::<Count>().is_err());
}

fn repository(dir: &Path, encrypted: bool) -> Repository {
    fs::create_dir(dir).unwrap();
    let store: Arc<dyn Backend> = Arc::new(LocalStore::open(dir).unwrap());
    if encrypted {
        let config = Config::encrypted(TIME, Compression::Auto).unwrap();
        Repository::init_with_identity(store, config, RepositoryIdentity::generate()).unwrap()
    } else {
        Repository::init(store, small_chunks()).unwrap()
    }
}

#[test]
fn forgotten_snapshots_are_not_listed_and_nothing_is_deleted() {
    for encrypted in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let repo = repository(&dir.path().join("repo"), encrypted);
        for i in 0..3 {
            repo.begin(xb_format::snapshot::SnapshotInfo {
                snapshot_id: xb_format::snapshot::SnapshotId::new(&format!(
                    "2026-12-2{i}T00:00:00Z"
                ))
                .unwrap(),
                time: format!("2026-12-2{i}T00:00:00Z"),
                host: "a".into(),
                user: "b".into(),
                paths: vec![xb_format::snapshot::ByteName("/a".into())],
                tags: vec![],
                description: String::new(),
                parent: None,
                program: "test".into(),
                standalone: false,
            })
            .unwrap()
            .commit_with_restore_kit(vec![])
            .unwrap();
        }
        let caches = Caches::new(Some(&dir.path().join("cache")), &repo.config().repo_id).unwrap();
        let start = utc("2026-12-24T12:00");
        let before = list(&repo, Some(&caches)).unwrap();
        assert_eq!(before.len(), 3);
        let objects = repo.store().list("").unwrap();
        let id = before[1].id.parse().unwrap();
        ledger::forget(&repo, &[id], start).unwrap();
        for _ in 0..2 {
            for caches in [Some(&caches), None] {
                let after = list(&repo, caches).unwrap();
                assert_eq!(after, [before[0].clone(), before[2].clone()]);
            }
        }
        let names = Ledger::names(&repo).unwrap();
        assert_eq!(names.len(), 1);
        let now = repo.store().list("").unwrap();
        assert_eq!(now.len(), objects.len() + 1);
        assert!(objects.iter().all(|object| now.contains(object)));

        let ledger = Ledger::read(&repo, &names[0]).unwrap();
        assert_eq!(ledger.snapshots(&repo).len(), 1);
        assert_eq!(ledger.due(), start + 24.hours());
        let soon = Ledger::write(&repo, ledger.objects, start, Duration::ZERO).unwrap();
        assert_eq!(soon.due(), start);
    }
}

#[test]
fn a_ledger_names_only_what_prune_may_delete() {
    let dir = tempfile::tempdir().unwrap();
    let repo = repository(&dir.path().join("repo"), false);
    for path in ["config.json", "keys/x.age", "RECOVERY.md"] {
        let object = ledger::Candidate {
            path: path.into(),
            b3: "00".repeat(32),
        };
        assert!(Ledger::write(&repo, vec![object], Timestamp::UNIX_EPOCH, Duration::ZERO).is_err());
    }
    assert!(Ledger::write(&repo, vec![], Timestamp::UNIX_EPOCH, Duration::ZERO).is_err());
}
