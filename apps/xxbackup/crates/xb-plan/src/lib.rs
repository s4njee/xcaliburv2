//! What a plan asks for, as requests for the engine, and what can be wrong
//! with it. The daemon and the command line both need this.

pub mod file;
pub mod schedule;

use schedule::{Timing, duration};
use serde_json::{Map, Value};
use std::path::Path;
use std::time::Duration;
use xb_core::apps::App;
use xb_core::drill::DrillOptions;
use xb_core::engine::{BackupOptions, host_name};
use xb_core::files_cache::Mode;
use xb_core::hooks::Hooks;
use xb_core::job::{self, JobPath, Request};
use xb_core::prune::PruneOptions;
use xb_core::retention::Policy;
use xb_core::select::{Excludes, Selection};
use xb_core::snapshots::{Filter, GroupBy, Summary};
use xb_proto::{
    Excluded, Failure, FailureKind, Kept, Plan, Retention, RetentionPreview, Schedule,
    SourcesPreview, valid_name,
};

/// How long a person waits for a preview.
const PATIENCE: Duration = Duration::from_secs(10);

/// Something in a plan that makes no sense.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mistake {
    /// The setting, such as `schedule.every` or `sources.0`.
    pub at: String,
    pub message: String,
}

impl Mistake {
    fn new(at: impl Into<String>, message: impl std::fmt::Display) -> Self {
        Self {
            at: at.into(),
            message: message.to_string(),
        }
    }
}

impl From<Mistake> for Failure {
    fn from(mistake: Mistake) -> Self {
        Self {
            kind: FailureKind::Invalid,
            message: mistake.message,
        }
    }
}

/// Read a value with `parse` and say where it is if it is wrong.
fn at<T, E: std::fmt::Display>(
    setting: &str,
    text: Option<&str>,
    parse: impl FnOnce(&str) -> std::result::Result<T, E>,
) -> Result<Option<T>> {
    let value = text.map(parse).transpose();
    value.map_err(|error| Mistake::new(setting, error))
}

pub type Result<T> = std::result::Result<T, Mistake>;

/// A plan without mistakes.
#[derive(Clone, Debug)]
pub struct Ready {
    pub plan: Plan,
    pub timing: Option<Timing>,
    pub idle: Option<Duration>,
    pub rpo: Option<Duration>,
    /// When to try a restore.
    pub drills: Option<Timing>,
    options: BackupOptions,
    policy: Option<Policy>,
    drill: DrillOptions,
}

/// The tag of all snapshots of a plan. Retention looks only at these.
fn tag(plan: &str) -> String {
    format!("plan:{plan}")
}

fn absolute(path: &str) -> std::result::Result<JobPath, String> {
    if Path::new(path).is_absolute() {
        Ok(path.into())
    } else {
        Err(format!("`{path}` is not a path from the root"))
    }
}

fn policy(retention: &Retention) -> Result<Policy> {
    let Ok(Value::Object(rules)) = serde_json::to_value(retention) else {
        return Err(Mistake::new("retention", "it cannot be read"));
    };
    // The names are the same but for the case.
    let rules: Map<String, Value> = rules
        .into_iter()
        .filter(|(name, _)| name != "prune")
        .map(|(name, value)| (name.replace('-', "_"), value))
        .collect();
    // One by one, to know which is wrong.
    for (name, value) in &rules {
        let one = Map::from_iter([(name.clone(), value.clone())]);
        serde_json::from_value::<Policy>(one.into()).map_err(|error| {
            let setting = format!("retention.{}", name.replace('_', "-"));
            Mistake::new(setting, format!("retention: {error}"))
        })?;
    }
    let policy: Policy = serde_json::from_value(rules.into())
        .map_err(|error| Mistake::new("retention", format!("retention: {error}")))?;
    if policy.is_empty() {
        return Err(Mistake::new(
            "retention",
            "the retention would keep nothing. Leave it out to keep all",
        ));
    }
    Ok(policy)
}

fn apps(plan: &Plan) -> Result<Vec<App>> {
    let mut names = Vec::new();
    let mut apps = Vec::new();
    for (index, app) in plan.apps.iter().enumerate() {
        let setting = |name: &str| format!("app.{index}.{name}");
        let kind = at(&setting("kind"), Some(app.kind.as_str()), str::parse)?;
        let app = App {
            name: app.name.clone(),
            databases: app.databases.clone(),
            files: app.files.iter().map(JobPath::from).collect(),
            container: app.container.clone(),
            engine: app.engine.clone(),
            host: app.host.clone(),
            port: app.port,
            user: app.user.clone(),
            config: app.config.clone(),
            ..App::new(kind.expect("there is a kind"))
        };
        app.check()
            .map_err(|(name, message)| Mistake::new(setting(name), message))?;
        if names.contains(&app.name().to_owned()) {
            let message = format!("another one is called {}, too", app.name());
            return Err(Mistake::new(setting("name"), message));
        }
        names.push(app.name().to_owned());
        apps.push(app);
    }
    Ok(apps)
}

fn options(plan: &Plan) -> Result<BackupOptions> {
    let exclude = &plan.exclude;
    let larger_than = at(
        "exclude.larger-than",
        exclude.larger_than.as_deref(),
        |size| {
            xb_core::parse_size(size).ok_or_else(|| format!("`{size}` is not a size such as 20GB"))
        },
    )?;
    let mut excludes = Excludes {
        patterns: exclude.patterns.clone(),
        ignore_case: exclude.ignore_case.clone(),
        files: Vec::new(),
        presets: exclude.presets.clone(),
        caches: exclude.caches,
        if_present: exclude.if_present.iter().map(JobPath::from).collect(),
        larger_than,
    };
    let wrong = |excludes: &Excludes| Selection::new(excludes).err().map(|error| error.message());
    if let Some(message) = wrong(&excludes) {
        return Err(Mistake::new(culprit(&excludes, wrong), message));
    }
    // These can change, or come later. The backup reads them.
    for (index, file) in exclude.files.iter().enumerate() {
        let file = absolute(file);
        let file = file.map_err(|error| Mistake::new(format!("exclude.files.{index}"), error))?;
        excludes.files.push(file);
    }
    let mode = plan.files_cache.as_deref().filter(|mode| *mode != "off");
    at("files-cache", mode, str::parse::<Mode>)?;
    let hooks = &plan.hooks;
    let timeout = at("hooks.timeout", hooks.timeout.as_deref(), duration)?;
    let mut tags = plan.tags.clone();
    tags.push(tag(&plan.name));
    Ok(BackupOptions {
        excludes,
        one_file_system: plan.one_file_system,
        tags,
        description: plan.description.clone(),
        files_cache: plan.files_cache.clone(),
        threads: plan.threads.unwrap_or_default(),
        fs_snapshot: at("fs-snapshot", plan.fs_snapshot.as_deref(), str::parse)?,
        hooks: Hooks {
            before: hooks.before.clone(),
            after: hooks.after.clone(),
            on_error: hooks.on_error.clone(),
            timeout: timeout.map(|time| time.as_secs().max(1)),
        },
        apps: apps(plan)?,
        sign: at("sign", plan.sign.as_deref(), absolute)?,
        ..BackupOptions::default()
    })
}

fn drill(plan: &Plan) -> Result<DrillOptions> {
    let drill = plan.drill.clone().unwrap_or_default();
    if drill.files == Some(0) {
        return Err(Mistake::new(
            "drill.files",
            "a drill needs at least one file",
        ));
    }
    let bytes = at("drill.size", drill.size.as_deref(), |size| {
        let bytes = xb_core::parse_size(size).filter(|size| *size > 0);
        bytes.ok_or_else(|| format!("`{size}` is not a size such as 20GB"))
    })?;
    if drill.full && (drill.files.is_some() || bytes.is_some()) {
        return Err(Mistake::new(
            "drill.full",
            "`full` restores all, so it does not go with `files` or `size`",
        ));
    }
    let timeout = at("drill.timeout", drill.timeout.as_deref(), duration)?;
    Ok(DrillOptions {
        full: drill.full,
        files: drill.files,
        bytes,
        scratch: at("drill.scratch", drill.scratch.as_deref(), absolute)?,
        command: drill.command,
        timeout: timeout.map(|time| time.as_secs().max(1)),
    })
}

/// When drills are due: as a schedule, but with the names of the drill in mistakes.
fn drills(plan: &Plan) -> Result<Option<Timing>> {
    let Some(drill) = &plan.drill else {
        return Ok(None);
    };
    let schedule = Schedule {
        every: drill.every.clone(),
        cron: drill.cron.clone(),
        ..Schedule::default()
    };
    let timing = Timing::new(&schedule, &());
    timing.map(Some).map_err(|mistake| Mistake {
        at: mistake.at.replacen("schedule", "drill", 1),
        message: mistake.message.replacen("a schedule", "a drill", 1),
    })
}

/// Which setting of the excludes is wrong.
fn culprit(excludes: &Excludes, wrong: impl Fn(&Excludes) -> Option<String>) -> String {
    let lists = [
        ("patterns", excludes.patterns.len()),
        ("ignore-case", excludes.ignore_case.len()),
        ("presets", excludes.presets.len()),
        ("if-present", excludes.if_present.len()),
    ];
    for (name, count) in lists {
        for index in 0..count {
            let mut one = Excludes::default();
            match name {
                "patterns" => one.patterns.push(excludes.patterns[index].clone()),
                "ignore-case" => one.ignore_case.push(excludes.ignore_case[index].clone()),
                "presets" => one.presets.push(excludes.presets[index].clone()),
                _ => one.if_present.push(excludes.if_present[index].clone()),
            }
            if wrong(&one).is_some() {
                return format!("exclude.{name}.{index}");
            }
        }
    }
    "exclude".into()
}

impl Ready {
    pub fn new(plan: Plan) -> std::result::Result<Self, Failure> {
        Self::check(plan).map_err(Into::into)
    }

    pub fn check(plan: Plan) -> Result<Self> {
        if plan.sources.is_empty() && plan.apps.is_empty() {
            return Err(Mistake::new("sources", "a plan needs at least one source"));
        }
        for (index, source) in plan.sources.iter().enumerate() {
            absolute(source).map_err(|error| Mistake::new(format!("sources.{index}"), error))?;
        }
        if plan.destinations.is_empty() {
            return Err(Mistake::new(
                "destination",
                "a plan needs at least one destination",
            ));
        }
        for (index, destination) in plan.destinations.iter().enumerate() {
            let name = &destination.repository;
            let setting = format!("destination.{index}.repository");
            if !valid_name(name) {
                let name = name.escape_debug();
                let message = format!("`{name}` cannot be the name of a repository");
                return Err(Mistake::new(setting, message));
            }
            if plan.destinations[..index]
                .iter()
                .any(|other| other.repository == *name)
            {
                let message = format!("the destination `{name}` is there twice");
                return Err(Mistake::new(setting, message));
            }
        }
        let seed = (&plan.name, host_name());
        let timing = plan.schedule.as_ref();
        Ok(Self {
            timing: timing.map(|it| Timing::new(it, &seed)).transpose()?,
            idle: at("conditions.idle", plan.conditions.idle.as_deref(), duration)?,
            rpo: at("rpo", plan.rpo.as_deref(), duration)?,
            options: options(&plan)?,
            drill: drill(&plan)?,
            drills: drills(&plan)?,
            policy: plan.retention.as_ref().map(policy).transpose()?,
            plan,
        })
    }

    /// The names of the repositories that get a backup.
    pub fn repositories(&self) -> impl Iterator<Item = &str> {
        let all = self.plan.destinations.iter();
        all.filter(|it| it.enabled).map(|it| it.repository.as_str())
    }

    /// The backup, with the name of the repository in the place of its address.
    pub fn backup(&self, repository: &str, full: bool) -> Request {
        let mut options = self.options.clone();
        if full {
            options.files_cache = Some("off".into());
        }
        Request::Backup {
            repo: repository.into(),
            sources: self.plan.sources.iter().map(JobPath::from).collect(),
            dry_run: false,
            options: Box::new(options),
        }
    }

    pub fn sources(&self) -> std::result::Result<SourcesPreview, Failure> {
        let sources: Vec<_> = self.plan.sources.iter().map(Into::into).collect();
        let found = xb_core::preview::preview(
            &sources,
            &self.options.excludes,
            self.plan.one_file_system,
            PATIENCE,
        );
        let found = found.map_err(|error| Mistake::new("sources", error.message()))?;
        let excluded = found.excluded.into_iter();
        Ok(SourcesPreview {
            files: found.taken.files,
            bytes: found.taken.bytes,
            excluded: excluded
                .map(|(rule, amount)| Excluded {
                    rule,
                    files: amount.files,
                    bytes: amount.bytes,
                })
                .collect(),
            complete: found.complete,
        })
    }

    /// What the retention would keep of the snapshots that are in a repository.
    pub fn kept(&self, mut all: Vec<Summary>) -> job::Result<RetentionPreview> {
        let (filter, by) = self.own();
        all.retain(|snapshot| filter.matches(snapshot));
        all.reverse();
        let total = all.len();
        let kept = |snapshot: String, reasons| Kept {
            time: snapshot,
            reasons,
        };
        let mut found: Vec<Kept> = match &self.policy {
            None => all
                .into_iter()
                .map(|it| kept(it.time, Vec::new()))
                .collect(),
            Some(_) if all.is_empty() => Vec::new(),
            Some(policy) => policy
                .plan(all, by, false)?
                .into_iter()
                .flat_map(|(_, decisions)| decisions)
                .filter(|decision| decision.is_kept())
                .map(|decision| kept(decision.snapshot.time, decision.reasons))
                .collect(),
        };
        found.sort_by(|a, b| b.time.cmp(&a.time));
        Ok(RetentionPreview { total, kept: found })
    }

    /// The snapshots of this plan. The sources can change, and it is still
    /// the same plan.
    fn own(&self) -> (Filter, GroupBy) {
        let filter = Filter {
            hosts: vec![host_name()],
            tags: vec![vec![tag(&self.plan.name)]],
            ..Filter::default()
        };
        let by = GroupBy {
            host: true,
            paths: false,
            tags: false,
        };
        (filter, by)
    }

    /// Restore from the newest snapshot of this plan.
    pub fn drill(&self, repository: &str) -> Request {
        Request::Drill {
            repo: repository.into(),
            snapshot: "latest".into(),
            filter: Box::new(self.own().0),
            options: Box::new(self.drill.clone()),
        }
    }

    /// What comes after a good backup.
    pub fn retain(&self, repository: &str) -> Option<Request> {
        let prune = self.plan.retention.as_ref()?.prune;
        let (filter, group_by) = self.own();
        Some(Request::Retain {
            repo: repository.into(),
            filter: Box::new(filter),
            group_by,
            policy: Box::new(self.policy.clone()?),
            prune: prune.then(PruneOptions::default),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use xb_proto::{Destination, Drill, Keep, Role};

    fn home() -> Plan {
        Plan {
            name: "home".into(),
            sources: vec!["/home".into()],
            schedule: Some(Schedule {
                every: Some("1h".into()),
                ..Schedule::default()
            }),
            retention: Some(Retention {
                daily: Some(Keep::Count(7)),
                yearly: Some(Keep::Text("unlimited".into())),
                within_hourly: Some("2d".into()),
                prune: true,
                ..Retention::default()
            }),
            destinations: vec![Destination {
                repository: "nas".into(),
                role: Role::Primary,
                enabled: true,
            }],
            ..Plan::default()
        }
    }

    #[test]
    fn the_requests_of_a_plan() {
        let mut plan = home();
        plan.exclude.larger_than = Some("20GB".into());
        plan.hooks.timeout = Some("5m".into());
        let ready = Ready::new(plan).unwrap();
        let backup = serde_json::to_value(ready.backup("nas", true)).unwrap();
        assert_eq!(backup["options"]["tags"], serde_json::json!(["plan:home"]));
        assert_eq!(backup["options"]["files_cache"], "off");
        assert_eq!(backup["options"]["excludes"]["larger_than"], 20u64 << 30);
        assert_eq!(backup["options"]["hooks"]["timeout"], 300);
        let retain = ready.retain("nas").unwrap();
        let json = serde_json::to_value(&retain).unwrap();
        assert_eq!(
            json["policy"],
            serde_json::json!({"daily": "7", "yearly": "unlimited", "within_hourly": "2d"})
        );
        assert_eq!(json["filter"]["tags"], serde_json::json!([["plan:home"]]));
        assert_eq!(serde_json::from_value::<Request>(json).unwrap(), retain);
    }

    #[test]
    fn a_drill_takes_the_newest_snapshot_of_the_plan() {
        let mut plan = home();
        let request = |plan: &Plan| {
            let ready = Ready::new(plan.clone()).unwrap();
            serde_json::to_value(ready.drill("nas")).unwrap()
        };
        // Also when somebody asks and there is no schedule for it.
        assert_eq!(request(&plan)["snapshot"], "latest");
        plan.drill = Some(Drill {
            every: Some("30d".into()),
            size: Some("2GB".into()),
            timeout: Some("5m".into()),
            ..Drill::default()
        });
        let request = request(&plan);
        assert_eq!(
            request["filter"]["tags"],
            serde_json::json!([["plan:home"]])
        );
        assert_eq!(
            request["options"],
            serde_json::json!({"full": false, "bytes": 2u64 << 30, "timeout": 300})
        );
    }

    #[test]
    fn applications() {
        let mut plan = home();
        plan.sources.clear();
        let app = xb_proto::App {
            kind: "postgres".into(),
            container: Some("db".into()),
            databases: vec!["shop".into()],
            ..xb_proto::App::default()
        };
        plan.apps = vec![app.clone()];
        let ready = Ready::new(plan.clone()).unwrap();
        let backup = serde_json::to_value(ready.backup("nas", false)).unwrap();
        assert_eq!(
            backup["options"]["apps"],
            serde_json::json!([{"kind": "postgres", "databases": ["shop"], "container": "db"}])
        );
        assert!(serde_json::from_value::<Request>(backup).is_ok());
        type Change = fn(&mut Plan);
        let changes: [(Change, &str); 4] = [
            (|it| it.apps[0].kind = "x".into(), "app.0.kind"),
            (|it| it.apps[0].files = vec!["/x".into()], "app.0.files"),
            (|it| it.apps[0].name = Some("/".into()), "app.0.name"),
            (|it| it.apps.push(it.apps[0].clone()), "app.1.name"),
        ];
        for (change, setting) in changes {
            let mut plan = plan.clone();
            change(&mut plan);
            assert_eq!(Ready::check(plan).unwrap_err().at, setting);
        }
    }

    #[test]
    fn mistakes() {
        let changes: [fn(&mut Plan); 17] = [
            |it| it.sources.clear(),
            |it| it.sources = vec!["home".into()],
            |it| it.destinations.clear(),
            |it| it.destinations = vec![it.destinations[0].clone(); 2],
            |it| it.destinations[0].repository = "../nas".into(),
            |it| it.rpo = Some("often".into()),
            |it| it.exclude.larger_than = Some("big".into()),
            |it| it.exclude.presets = vec!["nothing".into()],
            |it| it.exclude.patterns = vec!["re:(".into()],
            |it| it.exclude.files = vec!["excludes".into()],
            |it| it.files_cache = Some("magic".into()),
            |it| it.fs_snapshot = Some("ntfs".into()),
            |it| it.retention = Some(Retention::default()),
            |it| it.conditions.idle = Some("0s".into()),
            |it| it.drill = Some(Drill::default()),
            |it| it.drill.get_or_insert_default().cron = Some("never".into()),
            |it| {
                let drill = it.drill.get_or_insert_default();
                drill.every = Some("30d".into());
                drill.full = true;
                drill.files = Some(3);
            },
        ];
        for (index, change) in changes.into_iter().enumerate() {
            let mut plan = home();
            change(&mut plan);
            let error = Ready::new(plan).unwrap_err();
            assert_eq!(error.kind, FailureKind::Invalid, "{index}");
        }
    }
}
