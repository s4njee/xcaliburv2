//! Every field of a plan as something to type or to switch (GUI-3). Nothing
//! here draws. The service checks what only it knows.

use std::path::Path;
use xb_proto::{Keep, Plan, Retention, Schedule};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tab {
    Sources,
    Schedule,
    Retention,
    Destinations,
    Hooks,
    Advanced,
}

pub const TABS: [Tab; 6] = [
    Tab::Sources,
    Tab::Schedule,
    Tab::Retention,
    Tab::Destinations,
    Tab::Hooks,
    Tab::Advanced,
];

pub enum Kind {
    Line,
    /// One entry on each line.
    Lines,
    /// One of these. The empty one is none.
    Choice(&'static [(&'static str, &'static str)]),
}

pub struct Text {
    /// As in the file.
    pub id: &'static str,
    pub tab: Tab,
    pub label: &'static str,
    pub hint: &'static str,
    pub kind: Kind,
    pub get: fn(&Plan) -> String,
    pub set: fn(&mut Plan, &str) -> Result<(), String>,
}

pub struct Flag {
    pub id: &'static str,
    pub tab: Tab,
    pub label: &'static str,
    pub get: fn(&Plan) -> bool,
    pub set: fn(&mut Plan, bool),
}

fn some(text: &str) -> Option<String> {
    let text = text.trim();
    (!text.is_empty()).then(|| text.to_owned())
}

fn shown(text: &Option<String>) -> String {
    text.clone().unwrap_or_default()
}

fn lines(target: &mut Vec<String>, text: &str) -> Result<(), String> {
    // Names may have a line break in them, which cannot be told apart here.
    if target.iter().any(|entry| entry.contains('\n')) {
        return Err("An entry has a line break in it. Change it in the file".into());
    }
    // Names may also begin or end with a space.
    let entries = text.lines().filter(|line| !line.trim().is_empty());
    *target = entries.map(str::to_owned).collect();
    Ok(())
}

fn paths(target: &mut Vec<String>, text: &str) -> Result<(), String> {
    lines(target, text)?;
    match target.iter().find(|path| !Path::new(path).is_absolute()) {
        Some(path) => Err(format!("{path} is not a path from the root")),
        None => Ok(()),
    }
}

fn schedule(plan: &mut Plan) -> &mut Schedule {
    plan.schedule.get_or_insert_default()
}

fn keep(plan: &Plan, rule: fn(&Retention) -> &Option<Keep>) -> String {
    match plan.retention.as_ref().and_then(|it| rule(it).as_ref()) {
        None => String::new(),
        Some(Keep::Count(count)) => count.to_string(),
        Some(Keep::Text(text)) => text.clone(),
    }
}

/// A retention without any rule is none, which keeps all.
fn retention(plan: &mut Plan, change: impl FnOnce(&mut Retention)) {
    let mut retention = plan.retention.take().unwrap_or_default();
    change(&mut retention);
    plan.retention = (retention != Retention::default()).then_some(retention);
}

fn number(text: &str) -> Result<Option<Keep>, String> {
    match text.trim() {
        "" => Ok(None),
        "unlimited" => Ok(Some(Keep::Text("unlimited".into()))),
        text => match text.parse() {
            Ok(count) => Ok(Some(Keep::Count(count))),
            Err(_) => Err("A number, or unlimited".into()),
        },
    }
}

/// A field that is some text or nothing.
macro_rules! text {
    ($tab:ident, $id:literal, $label:literal, $hint:literal, $($at:ident).+) => {
        text!($tab, $id, $label, $hint, $($at).+, Kind::Line)
    };
    ($tab:ident, $id:literal, $label:literal, $hint:literal, $($at:ident).+, $kind:expr) => {
        Text {
            id: $id,
            tab: Tab::$tab,
            label: $label,
            hint: $hint,
            kind: $kind,
            get: |plan| shown(&plan.$($at).+),
            set: |plan, text| {
                plan.$($at).+ = some(text);
                Ok(())
            },
        }
    };
}

macro_rules! list {
    ($tab:ident, $id:literal, $label:literal, $hint:literal, $how:ident, $($at:ident).+) => {
        Text {
            id: $id,
            tab: Tab::$tab,
            label: $label,
            hint: $hint,
            kind: Kind::Lines,
            get: |plan| plan.$($at).+.join("\n"),
            set: |plan, text| $how(&mut plan.$($at).+, text),
        }
    };
}

macro_rules! time {
    ($id:literal, $label:literal, $hint:literal, $at:ident) => {
        Text {
            id: $id,
            tab: Tab::Schedule,
            label: $label,
            hint: $hint,
            kind: Kind::Line,
            get: |plan| {
                plan.schedule
                    .as_ref()
                    .map_or_else(String::new, |it| shown(&it.$at))
            },
            set: |plan, text| {
                schedule(plan).$at = some(text);
                Ok(())
            },
        }
    };
}

macro_rules! keep {
    ($id:literal, $label:literal, $at:ident) => {
        Text {
            id: $id,
            tab: Tab::Retention,
            label: $label,
            hint: "",
            kind: Kind::Line,
            get: |plan| keep(plan, |it| &it.$at),
            set: |plan, text| {
                let count = number(text)?;
                retention(plan, |it| it.$at = count);
                Ok(())
            },
        }
    };
}

macro_rules! within {
    ($id:literal, $label:literal, $at:ident) => {
        Text {
            id: $id,
            tab: Tab::Retention,
            label: $label,
            hint: "",
            kind: Kind::Line,
            get: |plan| {
                plan.retention
                    .as_ref()
                    .map_or_else(String::new, |it| shown(&it.$at))
            },
            set: |plan, text| {
                retention(plan, |it| it.$at = some(text));
                Ok(())
            },
        }
    };
}

macro_rules! flag {
    ($tab:ident, $id:literal, $label:literal, $($at:ident).+) => {
        Flag {
            id: $id,
            tab: Tab::$tab,
            label: $label,
            get: |plan| plan.$($at).+,
            set: |plan, on| plan.$($at).+ = on,
        }
    };
}

macro_rules! preset {
    ($id:literal, $label:literal, $name:literal) => {
        Flag {
            id: $id,
            tab: Tab::Sources,
            label: $label,
            get: |plan| plan.exclude.presets.iter().any(|it| it == $name),
            set: |plan, on| {
                plan.exclude.presets.retain(|it| it != $name);
                if on {
                    plan.exclude.presets.push($name.into());
                }
            },
        }
    };
}

pub const TEXTS: &[Text] = &[
    list!(
        Sources,
        "sources",
        "Back up these folders",
        "A path from the root on each line",
        paths,
        sources
    ),
    list!(
        Sources,
        "exclude.patterns",
        "Exclude (gitignore syntax, re: for regex)",
        "Such as **/target/",
        lines,
        exclude.patterns
    ),
    text!(
        Sources,
        "exclude.larger-than",
        "Skip files larger than",
        "Such as 20GB",
        exclude.larger_than
    ),
    text!(
        Sources,
        "fs-snapshot",
        "Read from a snapshot of the file system (a consistent point in time)",
        "",
        fs_snapshot,
        Kind::Choice(&[
            ("", "Off"),
            ("auto", "Auto"),
            ("btrfs", "btrfs"),
            ("zfs", "ZFS"),
            ("lvm", "LVM"),
        ])
    ),
    list!(
        Sources,
        "exclude.ignore-case",
        "Exclude, in capitals or not",
        "Such as *.iso",
        lines,
        exclude.ignore_case
    ),
    list!(
        Sources,
        "exclude.files",
        "Files with more patterns",
        "Such as /etc/xxbackup/exclude.txt",
        paths,
        exclude.files
    ),
    list!(
        Sources,
        "exclude.if-present",
        "Skip folders with one of these files",
        "Such as .nobackup",
        lines,
        exclude.if_present
    ),
    Text {
        id: "schedule",
        tab: Tab::Schedule,
        label: "Schedule type",
        hint: "",
        kind: Kind::Choice(&[("", "By hand"), ("every", "Interval"), ("cron", "Cron")]),
        get: |plan| match &plan.schedule {
            None => String::new(),
            Some(schedule) if schedule.cron.is_some() => "cron".into(),
            Some(_) => "every".into(),
        },
        set: |plan, text| {
            match text {
                "every" => {
                    let schedule = schedule(plan);
                    schedule.cron = None;
                    schedule.every.get_or_insert_with(|| "1h".into());
                }
                "cron" => {
                    let schedule = schedule(plan);
                    schedule.every = None;
                    schedule.cron.get_or_insert_with(|| "0 2 * * *".into());
                }
                _ => plan.schedule = None,
            }
            Ok(())
        },
    },
    time!("schedule.every", "Run every", "Such as 1h", every),
    time!(
        "schedule.cron",
        "Run at (minute, hour, day, month, weekday)",
        "Such as 0 2 * * *",
        cron
    ),
    time!(
        "schedule.full-scan",
        "Full scan at",
        "Such as 02:00",
        full_scan
    ),
    time!(
        "schedule.jitter",
        "Random delay up to",
        "Such as 5m",
        jitter
    ),
    Text {
        id: "schedule.windows",
        tab: Tab::Schedule,
        label: "Only between these times",
        hint: "Such as 22:00-06:00, 12:00-13:00",
        kind: Kind::Line,
        get: |plan| {
            let schedule = plan.schedule.as_ref();
            schedule.map_or_else(String::new, |it| it.windows.join(", "))
        },
        set: |plan, text| {
            schedule(plan).windows = text.split(',').filter_map(some).collect();
            Ok(())
        },
    },
    text!(
        Schedule,
        "rpo",
        "Alert if no success for",
        "Such as 26h, also if nothing ran",
        rpo
    ),
    text!(
        Schedule,
        "conditions.idle",
        "Only when nobody used the computer for",
        "Such as 10m",
        conditions.idle
    ),
    keep!("retention.last", "Keep last", last),
    keep!("retention.hourly", "Hourly", hourly),
    keep!("retention.daily", "Daily", daily),
    keep!("retention.weekly", "Weekly", weekly),
    keep!("retention.monthly", "Monthly", monthly),
    keep!("retention.yearly", "Yearly", yearly),
    within!("retention.within", "Keep everything within", within),
    within!("retention.within-hourly", "Hourly within", within_hourly),
    within!("retention.within-daily", "Daily within", within_daily),
    within!("retention.within-weekly", "Weekly within", within_weekly),
    within!("retention.within-monthly", "Monthly within", within_monthly),
    within!("retention.within-yearly", "Yearly within", within_yearly),
    text!(
        Hooks,
        "hooks.before",
        "Before backup",
        "A command. If it fails, there is no backup",
        hooks.before
    ),
    text!(Hooks, "hooks.after", "After success", "", hooks.after),
    text!(Hooks, "hooks.on-error", "On failure", "", hooks.on_error),
    text!(
        Hooks,
        "hooks.timeout",
        "Hook timeout",
        "Such as 5m",
        hooks.timeout
    ),
    Text {
        id: "description",
        tab: Tab::Advanced,
        label: "Description",
        hint: "",
        kind: Kind::Line,
        get: |plan| plan.description.clone(),
        set: |plan, text| {
            plan.description = text.into();
            Ok(())
        },
    },
    Text {
        id: "tags",
        tab: Tab::Advanced,
        label: "Tags of its snapshots",
        hint: "Such as home, laptop",
        kind: Kind::Line,
        get: |plan| plan.tags.join(", "),
        set: |plan, text| {
            plan.tags = text.split(',').filter_map(some).collect();
            Ok(())
        },
    },
    text!(
        Advanced,
        "files-cache",
        "Files cache",
        "Such as ctime,size,inode or off",
        files_cache
    ),
    Text {
        id: "threads",
        tab: Tab::Advanced,
        label: "Read threads",
        hint: "As many as there are processors",
        kind: Kind::Line,
        get: |plan| plan.threads.map_or_else(String::new, |it| it.to_string()),
        set: |plan, text| {
            plan.threads = match text.trim() {
                "" => None,
                text => Some(text.parse().map_err(|_| "Not a number")?),
            };
            Ok(())
        },
    },
    text!(
        Advanced,
        "sign",
        "Sign snapshots with the key in this file",
        "Such as /etc/xxbackup/sign.key",
        sign
    ),
];

pub const FLAGS: &[Flag] = &[
    flag!(
        Sources,
        "exclude.caches",
        "Skip folders with CACHEDIR.TAG",
        exclude.caches
    ),
    flag!(
        Sources,
        "one-file-system",
        "Stay on one file system",
        one_file_system
    ),
    preset!("preset.caches", "Skip caches", "caches"),
    preset!("preset.trash", "Skip the trash", "trash"),
    preset!("preset.node_modules", "Skip node_modules", "node_modules"),
    flag!(
        Schedule,
        "conditions.ac-power",
        "Only on AC power",
        conditions.ac_power
    ),
    flag!(
        Schedule,
        "conditions.unmetered",
        "Not on metered networks",
        conditions.unmetered
    ),
    Flag {
        id: "schedule.catch-up",
        tab: Tab::Schedule,
        label: "Catch up missed runs after sleep or boot",
        get: |plan| plan.schedule.as_ref().is_some_and(|it| it.catch_up),
        set: |plan, on| {
            if let Some(schedule) = &mut plan.schedule {
                schedule.catch_up = on;
            }
        },
    },
    Flag {
        id: "retention.prune",
        tab: Tab::Retention,
        label: "Then delete what no snapshot needs any more (prune)",
        get: |plan| plan.retention.as_ref().is_some_and(|it| it.prune),
        set: |plan, on| retention(plan, |it| it.prune = on),
    },
    flag!(
        Advanced,
        "enabled",
        "Run this plan by its schedule",
        enabled
    ),
];

/// Whether a field means anything for this plan.
pub fn applies(id: &str, plan: &Plan) -> bool {
    let schedule = plan.schedule.as_ref();
    match id {
        "schedule.cron" => schedule.is_some_and(|it| it.cron.is_some()),
        "schedule.every" => schedule.is_some_and(|it| it.cron.is_none()),
        "schedule.full-scan"
        | "schedule.jitter"
        | "schedule.windows"
        | "schedule.catch-up"
        | "conditions.idle"
        | "conditions.ac-power"
        | "conditions.unmetered" => schedule.is_some(),
        _ => true,
    }
}

/// How many things are different.
pub fn changes(old: &Plan, new: &Plan) -> usize {
    let texts = TEXTS.iter().filter(|it| (it.get)(old) != (it.get)(new));
    let flags = FLAGS.iter().filter(|it| (it.get)(old) != (it.get)(new));
    let (old, new) = (&old.destinations, &new.destinations);
    let added = new.iter().filter(|it| !old.contains(it)).count();
    let removed = old
        .iter()
        .filter(|it| !new.iter().any(|to| to.repository == it.repository))
        .count();
    texts.count() + flags.count() + added + removed
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use serde_json::{Value, json};
    use std::collections::BTreeSet;

    /// Every field has a value that is not its default.
    pub(crate) fn full() -> Plan {
        serde_json::from_value(json!({
            "name": "home", "description": "All of it ", "enabled": false,
            "sources": ["/home", "/srv/with space "], "one-file-system": true,
            "fs-snapshot": "btrfs", "tags": ["a", "b"], "files-cache": "off", "threads": 3,
            "sign": "/k", "rpo": "26h",
            "exclude": {"patterns": ["*.tmp", "!a.tmp"], "ignore-case": ["*.iso"], "files": ["/x"],
                "presets": ["trash"], "caches": true, "if-present": [".no"], "larger-than": "20GB"},
            "schedule": {"every": "1h", "windows": ["22:00-06:00"], "jitter": "5m",
                "catch-up": false, "full-scan": "02:00"},
            "conditions": {"ac-power": true, "unmetered": true, "idle": "5m"},
            "hooks": {"before": "a", "after": "b", "on-error": "c", "timeout": "5m"},
            "retention": {"last": 1, "hourly": 2, "daily": 3, "weekly": 4, "monthly": 5,
                "yearly": "unlimited", "within": "1d", "within-hourly": "2d", "within-daily": "3d",
                "within-weekly": "4d", "within-monthly": "5d", "within-yearly": "6d",
                "prune": true},
            "destination": [{"repository": "nas", "role": "offsite", "enabled": false}],
        }))
        .unwrap()
    }

    /// The names of all fields, as in the file.
    fn names(value: &Value, above: &str, found: &mut BTreeSet<String>) {
        let Value::Object(fields) = value else {
            found.insert(above.into());
            return;
        };
        for (name, value) in fields {
            let dot = if above.is_empty() { "" } else { "." };
            names(value, &format!("{above}{dot}{name}"), found);
        }
    }

    #[test]
    fn every_field_of_a_plan_can_be_changed() {
        let mut found = BTreeSet::new();
        names(&serde_json::to_value(full()).unwrap(), "", &mut found);
        let own = TEXTS.iter().map(|it| it.id);
        let own: BTreeSet<&str> = own.chain(FLAGS.iter().map(|it| it.id)).collect();
        for name in found {
            // The name is that of the file, and destinations have their own view.
            let elsewhere = ["name", "destination", "exclude.presets"].contains(&name.as_str());
            assert!(elsewhere || own.contains(name.as_str()), "{name}");
        }
    }

    #[test]
    fn a_plan_comes_back_from_the_form() {
        let full = full();
        let mut plan = Plan {
            name: full.name.clone(),
            destinations: full.destinations.clone(),
            ..Plan::default()
        };
        assert_eq!(changes(&full, &full), 0);
        for text in TEXTS {
            // Without a cron line there is nothing to type.
            if applies(text.id, &full) {
                (text.set)(&mut plan, &(text.get)(&full)).unwrap();
            }
        }
        for flag in FLAGS {
            (flag.set)(&mut plan, (flag.get)(&full));
        }
        assert_eq!(plan, full);
    }

    #[test]
    fn typing_mistakes_change_nothing_else() {
        let set = |plan: &mut Plan, id: &str, text: &str| {
            let field = TEXTS.iter().find(|it| it.id == id).unwrap();
            (field.set)(plan, text)
        };
        let mut plan = Plan::default();
        assert!(set(&mut plan, "retention.daily", "many").is_err());
        assert!(set(&mut plan, "threads", "-1").is_err());
        assert_eq!(plan, Plan::default());
        assert!(set(&mut plan, "sources", "home").is_err());
        set(&mut plan, "retention.daily", "7").unwrap();
        set(&mut plan, "retention.daily", " ").unwrap();
        assert_eq!(plan.retention, None);
        plan.sources = vec!["/a\nb".into()];
        assert!(set(&mut plan, "sources", "/a\nb\n/c").is_err());
        assert_eq!(plan.sources, ["/a\nb"]);
        set(&mut plan, "schedule", "cron").unwrap();
        set(&mut plan, "schedule", "every").unwrap();
        let schedule = plan.schedule.as_ref().unwrap();
        assert_eq!(
            (&schedule.cron, schedule.every.as_deref()),
            (&None, Some("1h"))
        );
    }
}
