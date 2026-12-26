//! What to back up, where to and when (DMN-3): a file in `plans/` of the
//! settings. Durations are text such as `1h30m`, and sizes such as `20GB`.

use serde::{Deserialize, Serialize};

fn yes() -> bool {
    true
}

fn is_default<T: Default + PartialEq>(value: &T) -> bool {
    *value == T::default()
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub struct Plan {
    /// Also the name of the file, which does not repeat it.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
    #[serde(default, skip_serializing_if = "is_default")]
    pub description: String,
    /// Without it the plan runs only when somebody asks.
    #[serde(default = "yes", skip_serializing_if = "Clone::clone")]
    pub enabled: bool,
    /// Paths from the root. A plan can do without if it has an `app`.
    #[serde(default)]
    pub sources: Vec<String>,
    /// Databases and containers to back up with them.
    #[serde(rename = "app", default, skip_serializing_if = "is_default")]
    pub apps: Vec<App>,
    #[serde(default, skip_serializing_if = "is_default")]
    pub one_file_system: bool,
    /// `auto`, `btrfs`, `zfs` or `lvm`: read from a snapshot of the file system.
    #[serde(default, skip_serializing_if = "is_default")]
    pub fs_snapshot: Option<String>,
    #[serde(default, skip_serializing_if = "is_default")]
    pub tags: Vec<String>,
    /// What tells that a file is as before. See `xxbackup backup --files-cache`.
    #[serde(default, skip_serializing_if = "is_default")]
    pub files_cache: Option<String>,
    #[serde(default, skip_serializing_if = "is_default")]
    pub threads: Option<usize>,
    /// The file with the key that signs snapshots.
    #[serde(default, skip_serializing_if = "is_default")]
    pub sign: Option<String>,
    /// How old the last good backup may get.
    #[serde(default, skip_serializing_if = "is_default")]
    pub rpo: Option<String>,
    #[serde(default, skip_serializing_if = "is_default")]
    pub exclude: Exclude,
    /// Without it the plan runs only when somebody asks.
    #[serde(default, skip_serializing_if = "is_default")]
    pub schedule: Option<Schedule>,
    #[serde(default, skip_serializing_if = "is_default")]
    pub conditions: Conditions,
    #[serde(default, skip_serializing_if = "is_default")]
    pub hooks: Hooks,
    /// What to keep of the snapshots of this plan. Without it all.
    #[serde(default, skip_serializing_if = "is_default")]
    pub retention: Option<Retention>,
    /// Try to restore from each destination, now and then.
    #[serde(default, skip_serializing_if = "is_default")]
    pub drill: Option<Drill>,
    /// Each gets its own backup.
    #[serde(rename = "destination")]
    pub destinations: Vec<Destination>,
}

impl Plan {
    /// Its sources and applications in one line.
    pub fn what(&self) -> String {
        let apps = self.apps.iter().map(|app| app.kind.as_str());
        let all: Vec<_> = self
            .sources
            .iter()
            .map(String::as_str)
            .chain(apps)
            .collect();
        all.join(" ")
    }
}

impl Default for Plan {
    fn default() -> Self {
        Self {
            name: String::new(),
            description: String::new(),
            enabled: true,
            sources: Vec::new(),
            apps: Vec::new(),
            one_file_system: false,
            fs_snapshot: None,
            tags: Vec::new(),
            files_cache: None,
            threads: None,
            sign: None,
            rpo: None,
            exclude: Exclude::default(),
            schedule: None,
            conditions: Conditions::default(),
            hooks: Hooks::default(),
            retention: None,
            drill: None,
            destinations: Vec::new(),
        }
    }
}

/// The options of `xxbackup backup --app`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", default, deny_unknown_fields)]
pub struct App {
    /// `postgres`, `mysql`, `sqlite` or `container`.
    pub kind: String,
    /// Its directory in the snapshot.
    #[serde(skip_serializing_if = "is_default")]
    pub name: Option<String>,
    /// All that the server has unless given.
    #[serde(skip_serializing_if = "is_default")]
    pub databases: Vec<String>,
    /// The database files of SQLite.
    #[serde(skip_serializing_if = "is_default")]
    pub files: Vec<String>,
    #[serde(skip_serializing_if = "is_default")]
    pub container: Option<String>,
    /// `docker` or `podman`.
    #[serde(skip_serializing_if = "is_default")]
    pub engine: Option<String>,
    #[serde(skip_serializing_if = "is_default")]
    pub host: Option<String>,
    #[serde(skip_serializing_if = "is_default")]
    pub port: Option<u16>,
    #[serde(skip_serializing_if = "is_default")]
    pub user: Option<String>,
    /// An option file of MySQL with the password.
    #[serde(skip_serializing_if = "is_default")]
    pub config: Option<String>,
}

/// The options of `xxbackup backup` with these names.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", default, deny_unknown_fields)]
pub struct Exclude {
    #[serde(skip_serializing_if = "is_default")]
    pub patterns: Vec<String>,
    /// The same without regard to case.
    #[serde(skip_serializing_if = "is_default")]
    pub ignore_case: Vec<String>,
    /// Files with a pattern on each line.
    #[serde(skip_serializing_if = "is_default")]
    pub files: Vec<String>,
    #[serde(skip_serializing_if = "is_default")]
    pub presets: Vec<String>,
    /// Folders with a `CACHEDIR.TAG`.
    #[serde(skip_serializing_if = "is_default")]
    pub caches: bool,
    #[serde(skip_serializing_if = "is_default")]
    pub if_present: Vec<String>,
    #[serde(skip_serializing_if = "is_default")]
    pub larger_than: Option<String>,
}

/// Either `every` or `cron`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", default, deny_unknown_fields)]
pub struct Schedule {
    /// The time from the start of one run to the next.
    #[serde(skip_serializing_if = "is_default")]
    pub every: Option<String>,
    /// Minute, hour, day, month and weekday, or `@daily`, in local time.
    #[serde(skip_serializing_if = "is_default")]
    pub cron: Option<String>,
    /// Start only between these times, such as `22:00-06:00`.
    #[serde(skip_serializing_if = "is_default")]
    pub windows: Vec<String>,
    /// Start up to this much later, so that not all computers start at once.
    #[serde(skip_serializing_if = "is_default")]
    pub jitter: Option<String>,
    /// Make up for a run that was missed because the computer was off.
    #[serde(skip_serializing_if = "Clone::clone")]
    pub catch_up: bool,
    /// The first run after this time of day reads every file.
    #[serde(skip_serializing_if = "is_default")]
    pub full_scan: Option<String>,
}

impl Default for Schedule {
    fn default() -> Self {
        Self {
            every: None,
            cron: None,
            windows: Vec::new(),
            jitter: None,
            catch_up: true,
            full_scan: None,
        }
    }
}

/// A scheduled run waits until all of these hold.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", default, deny_unknown_fields)]
pub struct Conditions {
    /// Not on battery.
    #[serde(skip_serializing_if = "is_default")]
    pub ac_power: bool,
    /// Not on a network where data costs money.
    #[serde(skip_serializing_if = "is_default")]
    pub unmetered: bool,
    /// Nobody has used the computer for this long.
    #[serde(skip_serializing_if = "is_default")]
    pub idle: Option<String>,
}

/// Commands for `sh -c`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", default, deny_unknown_fields)]
pub struct Hooks {
    #[serde(skip_serializing_if = "is_default")]
    pub before: Option<String>,
    #[serde(skip_serializing_if = "is_default")]
    pub after: Option<String>,
    #[serde(skip_serializing_if = "is_default")]
    pub on_error: Option<String>,
    #[serde(skip_serializing_if = "is_default")]
    pub timeout: Option<String>,
}

/// The rules of `xxbackup forget`, without `--keep-` in front.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", default, deny_unknown_fields)]
pub struct Retention {
    #[serde(skip_serializing_if = "is_default")]
    pub last: Option<Keep>,
    #[serde(skip_serializing_if = "is_default")]
    pub hourly: Option<Keep>,
    #[serde(skip_serializing_if = "is_default")]
    pub daily: Option<Keep>,
    #[serde(skip_serializing_if = "is_default")]
    pub weekly: Option<Keep>,
    #[serde(skip_serializing_if = "is_default")]
    pub monthly: Option<Keep>,
    #[serde(skip_serializing_if = "is_default")]
    pub yearly: Option<Keep>,
    /// Such as `2y5m7d3h`.
    #[serde(skip_serializing_if = "is_default")]
    pub within: Option<String>,
    #[serde(skip_serializing_if = "is_default")]
    pub within_hourly: Option<String>,
    #[serde(skip_serializing_if = "is_default")]
    pub within_daily: Option<String>,
    #[serde(skip_serializing_if = "is_default")]
    pub within_weekly: Option<String>,
    #[serde(skip_serializing_if = "is_default")]
    pub within_monthly: Option<String>,
    #[serde(skip_serializing_if = "is_default")]
    pub within_yearly: Option<String>,
    /// Then delete what no snapshot needs any more.
    #[serde(skip_serializing_if = "is_default")]
    pub prune: bool,
}

/// A restore to a temporary folder, which is compared with the snapshot. It has
/// either `every` or `cron`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", default, deny_unknown_fields)]
pub struct Drill {
    #[serde(skip_serializing_if = "is_default")]
    pub every: Option<String>,
    #[serde(skip_serializing_if = "is_default")]
    pub cron: Option<String>,
    /// Restore the whole snapshot, and not only some files.
    #[serde(skip_serializing_if = "is_default")]
    pub full: bool,
    /// How many files at most, chosen at random.
    #[serde(skip_serializing_if = "is_default")]
    pub files: Option<u64>,
    /// How big they may be together, such as `1GB`.
    #[serde(skip_serializing_if = "is_default")]
    pub size: Option<String>,
    /// Make the temporary folder in this one.
    #[serde(skip_serializing_if = "is_default")]
    pub scratch: Option<String>,
    /// For `sh -c`, with the restored files. The drill fails if it does.
    #[serde(skip_serializing_if = "is_default")]
    pub command: Option<String>,
    #[serde(skip_serializing_if = "is_default")]
    pub timeout: Option<String>,
}

/// A number, or the text `unlimited`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Keep {
    Count(u32),
    Text(String),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub struct Destination {
    /// The name of a repository.
    pub repository: String,
    #[serde(default, skip_serializing_if = "is_default")]
    pub role: Role,
    #[serde(default = "yes", skip_serializing_if = "Clone::clone")]
    pub enabled: bool,
}

/// What the copy counts for in the 3-2-1-1-0 rule.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    #[default]
    Primary,
    Offsite,
    /// Offsite, and nobody can change it for some time.
    Immutable,
}

/// The answer to `Call::Plans`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Plans {
    pub plans: Vec<PlanStatus>,
    /// What is wrong with the files that are not among them.
    #[serde(default)]
    pub broken: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanStatus {
    pub plan: Plan,
    /// When it is due, in RFC 3339. This is in the past while it waits.
    #[serde(default)]
    pub next: Option<String>,
    /// What a run that is due waits for.
    #[serde(default)]
    pub waiting: Option<String>,
    /// By repository, when the last good backup started, in RFC 3339.
    #[serde(default)]
    pub last_success: std::collections::BTreeMap<String, String>,
    /// Repositories whose last good backup is too old.
    #[serde(default)]
    pub overdue: Vec<String>,
}

/// The answer to `Call::PreviewPlan`: the next times in RFC 3339.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Preview {
    pub next: Vec<String>,
}

/// The answer to `Call::PreviewSources`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SourcesPreview {
    pub files: u64,
    pub bytes: u64,
    pub excluded: Vec<Excluded>,
    /// Without it there is more, which took too long to count.
    pub complete: bool,
}

/// What one rule leaves out.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Excluded {
    pub rule: String,
    pub files: u64,
    pub bytes: u64,
}

/// The answer to `Call::PreviewRetention`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct RetentionPreview {
    pub total: usize,
    /// The newest first.
    pub kept: Vec<Kept>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Kept {
    /// RFC 3339.
    pub time: String,
    pub reasons: Vec<String>,
}

/// The answer to `Call::Suggest`: what a first plan could have (GUI-9).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Suggestions {
    pub sources: Vec<Suggested>,
    /// Where other disks are mounted that the service can write to.
    pub disks: Vec<String>,
}

/// Either a path or an application.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Suggested {
    pub path: Option<String>,
    pub app: Option<App>,
    /// Most people want it, and it works without more settings.
    pub usual: bool,
    /// What to know about it.
    pub note: String,
}
