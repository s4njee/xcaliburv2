//! Plans in files, and where in them a mistake is (DMN-7).

use crate::{Mistake, Ready};
use std::fmt;
use toml_edit::{Document, Item, Value};
use xb_proto::Plan;

/// A mistake and its place, counted from 1. Columns count characters.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Located {
    pub line: usize,
    pub column: usize,
    pub message: String,
}

impl fmt::Display for Located {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}: {}", self.line, self.column, self.message)
    }
}

impl Located {
    fn new(text: &str, offset: usize, message: String) -> Self {
        let mut offset = offset.min(text.len());
        while !text.is_char_boundary(offset) {
            offset -= 1;
        }
        let before = &text[..offset];
        let line = before.rfind('\n').map_or(before, |at| &before[at + 1..]);
        Self {
            line: before.matches('\n').count() + 1,
            column: line.chars().count() + 1,
            message,
        }
    }

    /// An error of the parser, which knows its place.
    pub fn from_toml(text: &str, error: &toml::de::Error) -> Self {
        let start = error.span().map_or(0, |span| span.start);
        Self::new(text, start, error.message().trim_end().to_owned())
    }

    fn from_mistake(text: &str, mistake: Mistake) -> Self {
        let start = Document::parse(text)
            .ok()
            .and_then(|document| find(document.as_item(), &mistake.at))
            .unwrap_or(0);
        Self::new(text, start, mistake.message)
    }
}

/// Where the item starts. If it is not there, where the one around it does.
fn find(root: &Item, at: &str) -> Option<usize> {
    let mut start = None;
    let mut item = root;
    let inner;
    let mut steps = at.split('.').filter(|step| !step.is_empty());
    while let Some(step) = steps.next() {
        let next = match step.parse::<usize>() {
            Ok(index) => match item {
                Item::Value(Value::Array(values)) => {
                    let value = values.get(index)?;
                    start = value.span().map(|span| span.start).or(start);
                    let Some(rest) = steps.next() else { break };
                    inner = value.as_inline_table()?.get(rest)?.span();
                    return inner.map(|span| span.start).or(start);
                }
                Item::ArrayOfTables(tables) => {
                    let table = tables.get(index);
                    start = table
                        .and_then(|table| table.span())
                        .map(|span| span.start)
                        .or(start);
                    let Some(rest) = steps.next() else { break };
                    let span = table.and_then(|table| table.get(rest)?.span());
                    return span.map(|span| span.start).or(start);
                }
                _ => break,
            },
            Err(_) => match item.get(step) {
                Some(next) => next,
                None => break,
            },
        };
        start = next.span().map(|span| span.start).or(start);
        item = next;
    }
    start
}

/// Read a plan and look for mistakes, without a daemon.
pub fn read(name: &str, text: &str) -> Result<Ready, Located> {
    let mut plan: Plan = toml::from_str(text).map_err(|error| Located::from_toml(text, &error))?;
    name.clone_into(&mut plan.name);
    Ready::check(plan).map_err(|mistake| Located::from_mistake(text, mistake))
}

/// A setting that two plans have in different ways.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Change {
    pub setting: String,
    pub old: Option<String>,
    pub new: Option<String>,
}

/// What differs between two plans, whatever their files look like.
pub fn diff(old: &Plan, new: &Plan) -> Vec<Change> {
    let flat = |plan: &Plan| {
        let mut all = Vec::new();
        let plan = Plan {
            name: String::new(),
            ..plan.clone()
        };
        let value = toml::Value::try_from(&plan).expect("a plan can be written");
        flatten(String::new(), &value, &mut all);
        all
    };
    let (old, new) = (flat(old), flat(new));
    let get = |all: &[(String, String)], setting: &str| {
        let found = all.iter().find(|(name, _)| name == setting);
        found.map(|(_, value)| value.clone())
    };
    let gone = old.iter().filter(|(name, _)| get(&new, name).is_none());
    let mut changes: Vec<Change> = gone
        .map(|(name, value)| Change {
            setting: name.clone(),
            old: Some(value.clone()),
            new: None,
        })
        .collect();
    for (name, value) in &new {
        let before = get(&old, name);
        if before.as_ref() != Some(value) {
            changes.push(Change {
                setting: name.clone(),
                old: before,
                new: Some(value.clone()),
            });
        }
    }
    changes.sort_by(|a, b| a.setting.cmp(&b.setting));
    changes
}

fn flatten(name: String, value: &toml::Value, all: &mut Vec<(String, String)>) {
    match value {
        toml::Value::Table(table) => {
            for (key, value) in table {
                let name = if name.is_empty() {
                    key.clone()
                } else {
                    format!("{name}.{key}")
                };
                flatten(name, value, all);
            }
        }
        toml::Value::Array(tables) if tables.iter().any(toml::Value::is_table) => {
            for table in tables {
                // The position of a destination says nothing.
                let repository = table.get("repository").and_then(toml::Value::as_str);
                flatten(format!("{name}.{}", repository.unwrap_or("?")), table, all);
            }
        }
        value => all.push((name, value.to_string())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};
    use xb_proto::{
        Conditions, Destination, Drill, Exclude, Hooks, Keep, Retention, Role, Schedule,
    };

    const GOOD: &str = r#"# The files of all people
sources = ["/home", "/srv"]
rpo = "2d"

[exclude]
patterns = [
    "*.tmp",
    "**/node_modules/",
]

[schedule]
every = "1h"
windows = ["18:00-08:00"]

[retention]
daily = 7

[[destination]]
repository = "nas"

[[destination]]
repository = "cloud"
"#;

    #[test]
    fn mistakes_have_a_place() {
        read("home", GOOD).unwrap();
        for (from, to, place, about) in [
            // What the parser finds.
            ("rpo = \"2d\"", "rpo = 2d", "3:7", ""),
            ("rpo = \"2d\"", "rpo = 2", "3:7", "string"),
            ("daily = 7", "dayly = 7", "16:1", "dayly"),
            ("[schedule]", "[schedul]", "11:2", "schedul"),
            // What makes no sense.
            ("\"/srv\"", "\"srv\"", "2:21", "from the root"),
            ("\"2d\"", "\"soon\"", "3:7", "soon"),
            ("\"*.tmp\"", "\"re:(\"", "7:5", "re:("),
            ("\"1h\"", "\"5s\"", "12:9", "a minute"),
            ("every = \"1h\"", "", "11:1", "`every` or `cron`"),
            ("18:00-08:00", "18:00", "13:12", "window"),
            ("daily = 7", "daily = \"some\"", "16:9", "not a number"),
            ("daily = 7", "", "15:1", "keep nothing"),
            ("\"cloud\"", "\"nas\"", "22:14", "twice"),
            (
                "sources = [\"/home\", \"/srv\"]",
                "sources = []",
                "2:11",
                "source",
            ),
            (
                "daily = 7",
                "daily = 7\n[drill]\nevery = \"2s\"",
                "18:9",
                "a minute",
            ),
        ] {
            let text = GOOD.replacen(from, to, 1);
            assert_ne!(text, GOOD);
            let error = read("home", &text).unwrap_err();
            let at = format!("{}:{}", error.line, error.column);
            assert_eq!(at, place, "{to}: {error}");
            assert!(error.message.contains(about), "{error}");
        }
        // Inline tables, and letters of more than one byte before the place.
        let text = "sources=['/ä']\ndestination=[{repository='ä'}]";
        let error = read("home", text).unwrap_err();
        assert_eq!((error.line, error.column), (2, 26), "{error}");
        let error = read("home", "sources = ['/ä', 'b']\ndestination = []").unwrap_err();
        assert_eq!((error.line, error.column), (1, 18), "{error}");
        // Nothing there to point at.
        let error = read("home", "").unwrap_err();
        assert_eq!((error.line, error.column), (1, 1), "{error}");
    }

    #[test]
    fn plans_are_compared_by_what_they_say() {
        let old = read("home", GOOD).unwrap().plan;
        let same = GOOD.replace("every = \"1h\"", "every = '1h' # often");
        assert!(diff(&old, &read("home", &same).unwrap().plan).is_empty());
        let new = GOOD
            .replace("rpo = \"2d\"\n", "")
            .replace("daily = 7", "daily = 14")
            .replace("\"cloud\"", "\"cloud\"\nrole = \"offsite\"");
        let changes = diff(&old, &read("home", &new).unwrap().plan);
        let text = |text: &str| Some(text.to_owned());
        let expected = [
            ("destination.cloud.role", None, text("\"offsite\"")),
            ("retention.daily", text("7"), text("14")),
            ("rpo", text("\"2d\""), None),
        ];
        let expected = expected.map(|(setting, old, new)| Change {
            setting: setting.into(),
            old,
            new,
        });
        assert_eq!(changes, expected);
    }

    /// A plan where every setting has a value.
    fn full() -> Plan {
        let text = |text: &str| Some(text.to_owned());
        let list = |text: &str| vec![text.to_owned()];
        let keep = || Some(Keep::Count(1));
        Plan {
            name: "full".into(),
            description: "all".into(),
            enabled: false,
            sources: list("/home"),
            apps: vec![
                xb_proto::App {
                    kind: "mysql".into(),
                    name: text("shop"),
                    databases: list("shop"),
                    files: Vec::new(),
                    container: text("db"),
                    engine: text("podman"),
                    host: text("localhost"),
                    port: Some(3306),
                    user: text("backup"),
                    config: text("/etc/backup.cnf"),
                },
                xb_proto::App {
                    kind: "sqlite".into(),
                    files: list("/x.db"),
                    ..xb_proto::App::default()
                },
            ],
            one_file_system: true,
            fs_snapshot: text("btrfs"),
            tags: list("a"),
            files_cache: text("off"),
            threads: Some(2),
            sign: text("/key"),
            rpo: text("2d"),
            exclude: Exclude {
                patterns: list("*.tmp"),
                ignore_case: list("*.bak"),
                files: list("/list"),
                presets: list("trash"),
                caches: true,
                if_present: list(".nobackup"),
                larger_than: text("1GB"),
            },
            schedule: Some(Schedule {
                every: text("1h"),
                cron: None,
                windows: list("18:00-08:00"),
                jitter: text("5m"),
                catch_up: false,
                full_scan: text("02:00"),
            }),
            conditions: Conditions {
                ac_power: true,
                unmetered: true,
                idle: text("5m"),
            },
            hooks: Hooks {
                before: text("true"),
                after: text("true"),
                on_error: text("true"),
                timeout: text("5m"),
            },
            retention: Some(Retention {
                last: keep(),
                hourly: keep(),
                daily: keep(),
                weekly: keep(),
                monthly: keep(),
                yearly: Some(Keep::Text("unlimited".into())),
                within: text("1d"),
                within_hourly: text("1d"),
                within_daily: text("1d"),
                within_weekly: text("1d"),
                within_monthly: text("1d"),
                within_yearly: text("1d"),
                prune: true,
            }),
            drill: Some(Drill {
                every: text("30d"),
                cron: None,
                full: false,
                files: Some(10),
                size: text("1GB"),
                scratch: text("/tmp"),
                command: text("true"),
                timeout: text("1h"),
            }),
            destinations: vec![Destination {
                repository: "nas".into(),
                role: Role::Offsite,
                enabled: false,
            }],
        }
    }

    /// Without this the schema could lack a new setting.
    #[test]
    fn the_schema_knows_every_setting() {
        fn names(schema: &Value) -> Vec<String> {
            let names = schema["properties"].as_object().unwrap().keys();
            names
                .filter(|name| !["cron", "full"].contains(&name.as_str()))
                .cloned()
                .collect()
        }
        let schema: Value =
            serde_json::from_str(include_str!("../../../docs/plan.schema.json")).unwrap();
        let plan = full();
        crate::Ready::check(plan.clone()).unwrap();
        let plan = serde_json::to_value(plan).unwrap();
        let validator = jsonschema::validator_for(&schema).unwrap();
        let errors: Vec<_> = validator
            .iter_errors(&plan)
            .map(|it| it.to_string())
            .collect();
        assert!(errors.is_empty(), "{errors:?}");

        let mut pairs = vec![(&schema, &plan)];
        for name in [
            "exclude",
            "schedule",
            "conditions",
            "hooks",
            "retention",
            "drill",
        ] {
            pairs.push((&schema["properties"][name], &plan[name]));
        }
        let destination = &schema["properties"]["destination"]["items"];
        pairs.push((destination, &plan["destination"][0]));
        // No kind of application can have all settings.
        let mut app = plan["app"][0].clone();
        app["files"] = plan["app"][1]["files"].clone();
        pairs.push((&schema["properties"]["app"]["items"], &app));
        for (schema, value) in pairs {
            let mut known = names(schema);
            let mut used: Vec<_> = value.as_object().unwrap().keys().cloned().collect();
            known.sort();
            used.sort();
            assert_eq!(known, used);
        }

        let good: toml::Value = toml::from_str(GOOD).unwrap();
        let mut good = serde_json::to_value(good).unwrap();
        assert!(validator.is_valid(&good));
        good["schedule"]["cron"] = json!("@daily");
        assert!(!validator.is_valid(&good));
    }
}
