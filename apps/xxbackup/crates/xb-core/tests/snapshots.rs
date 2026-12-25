//! RES-1 and BAK-12: listing, filters, groups, names and the parent.

mod common;

use common::*;
use std::fs;
use std::sync::Arc;
use xb_core::job::JobPath;
use xb_core::repository::{Caches, Repository};
use xb_core::snapshots::*;
use xb_format::snapshot::Config;
use xb_store::{Backend, LocalStore};

/// A snapshot of `host`, `paths` and `tags` (comma separated) at an hour.
fn at(n: u32, hour: u32, host: &str, paths: &str, tags: &str) -> Summary {
    let list = |text: &str| -> Vec<String> {
        text.split(',')
            .filter(|s| !s.is_empty())
            .map(Into::into)
            .collect()
    };
    Summary {
        id: format!("20260725T{hour:02}0000Z-{n:032x}"),
        time: format!("2026-07-25T{hour:02}:00:00Z"),
        host: host.into(),
        user: "me".into(),
        paths: list(paths)
            .iter()
            .map(|path| JobPath::from(path.as_str()))
            .collect(),
        tags: list(tags),
        description: String::new(),
        parent: None,
        program: "test".into(),
        standalone: false,
        entries: 1,
        files: 1,
        bytes: 1,
    }
}

#[test]
fn the_parent_follows_restics_rules() {
    let known = [
        at(1, 1, "a", "/home", ""),
        at(2, 2, "a", "/home", "x"),
        at(3, 3, "a", "/etc,/home", ""),
        at(4, 4, "b", "/home", ""),
        at(5, 5, "a", "/home/me", ""),
        at(6, 9, "a", "/home", ""),
    ];
    let by = |text: &str| text.parse::<GroupBy>().unwrap();
    // The new snapshot, how to group, and the number of its parent.
    let table = [
        (at(0, 6, "a", "/home", ""), "host,paths", Some(2)),
        (at(0, 9, "a", "/home", ""), "host,paths", Some(6)),
        (at(0, 1, "a", "/home", ""), "host,paths", Some(1)),
        (at(0, 0, "a", "/home", ""), "host,paths", None),
        // The order of paths and the tags do not matter.
        (at(0, 8, "a", "/home,/etc", "y"), "host,paths", Some(3)),
        (at(0, 8, "a", "/home", ""), "host,paths,tags", Some(1)),
        (at(0, 8, "a", "/home", "x"), "host,paths,tags", Some(2)),
        // All paths have to be the same.
        (at(0, 8, "a", "/etc", ""), "host,paths", None),
        (at(0, 8, "c", "/home", ""), "host,paths", None),
        (at(0, 8, "c", "/home", ""), "paths", Some(4)),
        (at(0, 8, "b", "/other", ""), "host", Some(4)),
        (at(0, 8, "z", "/other", ""), "", Some(5)),
    ];
    for (next, group, expected) in table {
        let found = parent(&known, &next, by(group)).map(|found| found.id[17..].to_owned());
        assert_eq!(
            found,
            expected.map(|n: u32| format!("{n:032x}")),
            "{next:?} by {group}"
        );
    }
}

#[test]
fn filters_groups_and_names_select_snapshots() {
    let all = vec![
        at(0xaaaa_0001, 1, "a", "/home", "daily"),
        at(0xaaaa_0002, 2, "b", "/home", "daily,big"),
        at(0xaaaa_0003, 3, "a", "/etc,/home", ""),
        at(0xaaaa_0004, 4, "a", "/home", "daily"),
    ];
    let hours = |filter: Filter| -> Vec<i8> {
        let found = all.iter().filter(|snapshot| filter.matches(snapshot));
        found
            .map(|s| s.instant().to_zoned(jiff::tz::TimeZone::UTC).hour())
            .collect()
    };
    let tags = |sets: &[&str]| Filter {
        tags: sets
            .iter()
            .map(|set| set.split(',').map(Into::into).collect())
            .collect(),
        ..Filter::default()
    };
    assert_eq!(hours(Filter::default()), [1, 2, 3, 4]);
    assert_eq!(
        hours(Filter {
            hosts: vec!["b".into(), "c".into()],
            ..Filter::default()
        }),
        [2]
    );
    assert_eq!(hours(tags(&["daily"])), [1, 2, 4]);
    assert_eq!(hours(tags(&["daily,big"])), [2]);
    assert_eq!(hours(tags(&["", "big"])), [2, 3]);
    assert_eq!(
        hours(Filter {
            paths: vec!["/etc".into()],
            ..Filter::default()
        }),
        [3]
    );
    let second = |text: &str| Some(parse_time(text).unwrap().as_second());
    assert_eq!(
        hours(Filter {
            after: second("2026-07-25T02:00:00Z"),
            before: second("2026-07-25T03:59:00Z"),
            ..Filter::default()
        }),
        [2, 3]
    );
    assert!(parse_time("2026-07-25").is_ok());
    assert!(parse_time("2026-07-25 10:30").is_ok());
    assert!(parse_time("yesterday-ish").is_err());

    let groups = GroupBy::default().split(all.clone());
    let sizes: Vec<_> = groups.iter().map(|(_, members)| members.len()).collect();
    assert_eq!(sizes, [1, 2, 1]);
    let newest: Vec<_> = latest(all.clone(), GroupBy::default(), 1)
        .iter()
        .map(|snapshot| snapshot.instant().as_second() % 86400 / 3600)
        .collect();
    assert_eq!(newest, [2, 3, 4]);

    assert_eq!(resolve(&all, "latest").unwrap(), &all[3]);
    assert_eq!(resolve(&all, "20260725T02").unwrap(), &all[1]);
    assert_eq!(resolve(&all, &all[2].id).unwrap(), &all[2]);
    let random = &all[0].id[17..];
    assert_eq!(resolve(&all, random).unwrap(), &all[0]);
    assert!(resolve(&all, "2026").is_err(), "ambiguous");
    assert!(resolve(&all, "20").is_err(), "short");
    assert!(resolve(&all, "ffff").is_err(), "unknown");
    assert!(resolve(&[], "latest").is_err());
}

#[test]
fn the_catalog_follows_the_repository() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("src");
    tree(&source);
    fs::create_dir(dir.path().join("repo")).unwrap();
    let store: Arc<dyn Backend> = Arc::new(LocalStore::open(dir.path().join("repo")).unwrap());
    let repo: Repository =
        xb_format::snapshot::Repository::init(store, Config::plain(TIME).unwrap()).unwrap();
    let caches = Caches::new(Some(&dir.path().join("cache")), &repo.config().repo_id).unwrap();
    let mut index = xb_core::dedup::MemoryIndex::default();
    let mut backup = |time: &str| {
        let mut spec = spec(&source);
        spec.time = time.into();
        run_spec(&repo, &spec, &mut index, None).snapshot
    };
    let second = backup("2026-07-25T02:00:00Z");
    let first = backup("2026-07-25T01:00:00Z");
    let ids = |listed: &[Summary]| -> Vec<String> { listed.iter().map(|s| s.id.clone()).collect() };
    let expected = [first.snapshot_id.as_str(), second.snapshot_id.as_str()];
    let listed = list(&repo, Some(&caches)).unwrap();
    assert_eq!(ids(&listed), expected);
    assert_eq!(listed, list(&repo, None).unwrap());
    assert_eq!(listed, list(&repo, Some(&caches)).unwrap());

    // A snapshot that was removed or is not complete is not listed.
    let place = dir
        .path()
        .join("repo/snapshots")
        .join(first.snapshot_id.as_str());
    fs::remove_dir_all(place).unwrap();
    fs::create_dir(
        dir.path()
            .join("repo/snapshots")
            .join(&at(7, 7, "", "", "").id),
    )
    .unwrap();
    assert_eq!(ids(&list(&repo, Some(&caches)).unwrap()), expected[1..]);

    // A broken catalog is made again.
    fs::write(caches.directory().join("snapshots.db"), vec![7; 9000]).unwrap();
    assert_eq!(ids(&list(&repo, Some(&caches)).unwrap()), expected[1..]);
}

#[test]
#[ignore = "slow; times the listing of 10,000 snapshots"]
fn ten_thousand_snapshots_list_in_a_second() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("src");
    tree(&source);
    fs::create_dir(dir.path().join("repo")).unwrap();
    let store: Arc<dyn Backend> = Arc::new(LocalStore::open(dir.path().join("repo")).unwrap());
    let repo: Repository =
        xb_format::snapshot::Repository::init(store, Config::plain(TIME).unwrap()).unwrap();
    let mut index = xb_core::dedup::MemoryIndex::default();
    let id = run(&repo, &source, &mut index, None).snapshot.snapshot_id;
    let snapshots = dir.path().join("repo/snapshots");
    let commit = fs::read_to_string(snapshots.join(id.as_str()).join("snapshot.json")).unwrap();
    let random = id.as_str().split_once('-').unwrap().1;
    for n in 1..10_000 {
        let other = format!("{n:0width$x}", width = random.len());
        let place = snapshots.join(id.as_str().replace(random, &other));
        fs::create_dir(&place).unwrap();
        fs::write(place.join("snapshot.json"), commit.replace(random, &other)).unwrap();
    }
    let caches = Caches::new(Some(&dir.path().join("cache")), &repo.config().repo_id).unwrap();
    for limit in [60_000, 1000] {
        let started = std::time::Instant::now();
        assert_eq!(list(&repo, Some(&caches)).unwrap().len(), 10_000);
        let took = started.elapsed().as_millis();
        println!("{took} ms");
        assert!(took < limit);
    }
}
