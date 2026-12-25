//! What a plan asks for, as requests for the engine.

use crate::config::{Result, access, failure};
use crate::schedule::{Timing, duration};
use serde_json::{Map, Value};
use std::path::Path;
use std::time::Duration;
use xb_core::engine::{BackupOptions, host_name};
use xb_core::files_cache::Mode;
use xb_core::hooks::Hooks;
use xb_core::job::{JobPath, Request};
use xb_core::prune::PruneOptions;
use xb_core::retention::Policy;
use xb_core::select::{Excludes, Selection};
use xb_core::snapshots::{self, Filter, GroupBy};
use xb_proto::{
    Excluded, FailureKind, Kept, Plan, Repository, Retention, RetentionPreview, SourcesPreview,
    valid_name,
};

/// How long a person waits for a preview.
const PATIENCE: Duration = Duration::from_secs(10);

/// A plan without mistakes.
#[derive(Clone, Debug)]
pub struct Ready {
    pub plan: Plan,
    pub timing: Option<Timing>,
    pub idle: Option<Duration>,
    pub rpo: Option<Duration>,
    options: BackupOptions,
    policy: Option<Policy>,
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

fn policy(retention: &Retention) -> std::result::Result<Policy, String> {
    let Ok(Value::Object(rules)) = serde_json::to_value(retention) else {
        return Err("the retention cannot be read".into());
    };
    // The names are the same but for the case.
    let rules: Map<String, Value> = rules
        .into_iter()
        .filter(|(name, _)| name != "prune")
        .map(|(name, value)| (name.replace('-', "_"), value))
        .collect();
    let policy: Policy =
        serde_json::from_value(rules.into()).map_err(|error| format!("retention: {error}"))?;
    if policy.is_empty() {
        return Err("the retention would keep nothing. Leave it out to keep all".into());
    }
    Ok(policy)
}

fn options(plan: &Plan) -> std::result::Result<BackupOptions, String> {
    let exclude = &plan.exclude;
    let larger_than = exclude
        .larger_than
        .as_ref()
        .map(|size| {
            xb_core::parse_size(size).ok_or_else(|| format!("`{size}` is not a size such as 20GB"))
        })
        .transpose()?;
    let mut excludes = Excludes {
        patterns: exclude.patterns.clone(),
        ignore_case: exclude.ignore_case.clone(),
        files: Vec::new(),
        presets: exclude.presets.clone(),
        caches: exclude.caches,
        if_present: exclude.if_present.iter().map(JobPath::from).collect(),
        larger_than,
    };
    Selection::new(&excludes).map_err(|error| error.message())?;
    // These can change, or come later. The backup reads them.
    let files = exclude.files.iter().map(|file| absolute(file));
    excludes.files = files.collect::<std::result::Result<_, _>>()?;
    if let Some(mode) = plan.files_cache.as_deref().filter(|mode| *mode != "off") {
        mode.parse::<Mode>()?;
    }
    let hooks = &plan.hooks;
    let timeout = hooks.timeout.as_deref().map(duration).transpose()?;
    let mut tags = plan.tags.clone();
    tags.push(tag(&plan.name));
    Ok(BackupOptions {
        excludes,
        one_file_system: plan.one_file_system,
        tags,
        description: plan.description.clone(),
        files_cache: plan.files_cache.clone(),
        threads: plan.threads.unwrap_or_default(),
        fs_snapshot: plan.fs_snapshot.as_deref().map(str::parse).transpose()?,
        hooks: Hooks {
            before: hooks.before.clone(),
            after: hooks.after.clone(),
            on_error: hooks.on_error.clone(),
            timeout: timeout.map(|time| time.as_secs().max(1)),
        },
        sign: plan.sign.as_deref().map(absolute).transpose()?,
        ..BackupOptions::default()
    })
}

impl Ready {
    pub fn new(plan: Plan) -> Result<Self> {
        Self::check(plan).map_err(|error| failure(FailureKind::Invalid, error))
    }

    fn check(plan: Plan) -> std::result::Result<Self, String> {
        if plan.sources.is_empty() {
            return Err("a plan needs at least one source".into());
        }
        for source in &plan.sources {
            absolute(source)?;
        }
        if plan.destinations.is_empty() {
            return Err("a plan needs at least one destination".into());
        }
        for (index, destination) in plan.destinations.iter().enumerate() {
            let name = &destination.repository;
            if !valid_name(name) {
                return Err(format!(
                    "`{}` cannot be the name of a repository",
                    name.escape_debug()
                ));
            }
            if plan.destinations[..index]
                .iter()
                .any(|other| other.repository == *name)
            {
                return Err(format!("the destination `{name}` is there twice"));
            }
        }
        let seed = (&plan.name, host_name());
        let timing = plan.schedule.as_ref();
        Ok(Self {
            timing: timing.map(|it| Timing::new(it, &seed)).transpose()?,
            idle: plan.conditions.idle.as_deref().map(duration).transpose()?,
            rpo: plan.rpo.as_deref().map(duration).transpose()?,
            options: options(&plan)?,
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

    pub fn sources(&self) -> Result<SourcesPreview> {
        let sources: Vec<_> = self.plan.sources.iter().map(Into::into).collect();
        let found = xb_core::preview::preview(
            &sources,
            &self.options.excludes,
            self.plan.one_file_system,
            PATIENCE,
        );
        let found = found.map_err(|error| failure(FailureKind::Invalid, error.message()))?;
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

    /// What the retention would keep of the snapshots that are there.
    pub fn kept(&self, repository: &Repository) -> Result<RetentionPreview> {
        let other = |error: xb_core::job::Error| failure(FailureKind::Other, error.message());
        let access = access(repository);
        let repo = access
            .open(Path::new(&repository.url), &mut |_| Ok(None))
            .map_err(other)?;
        let caches = access.caches(&repo).ok();
        let mut all = snapshots::list(&repo, caches.as_ref()).map_err(other)?;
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
                .plan(all, by, false)
                .map_err(other)?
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
pub mod tests {
    use super::*;
    use xb_proto::{Destination, Keep, Role, Schedule};

    pub fn home() -> Plan {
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
    fn mistakes() {
        let changes: [fn(&mut Plan); 14] = [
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
        ];
        for (index, change) in changes.into_iter().enumerate() {
            let mut plan = home();
            change(&mut plan);
            let error = Ready::new(plan).unwrap_err();
            assert_eq!(error.kind, FailureKind::Invalid, "{index}");
        }
    }
}
