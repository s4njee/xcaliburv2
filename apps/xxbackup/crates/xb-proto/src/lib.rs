//! What xxbackupd and its clients say to each other: JSON Lines over a Unix
//! socket (DMN-2). This crate never links the engine.
//!
//! A client sends a [`Message`] on each line, [`Call::Hello`] first. The daemon
//! answers each with a [`Reply`] of the same ID, and sends [`Push`] lines in
//! between to those who subscribed. Neither side has to know all fields that
//! the other sends.

mod browse;
mod client;
mod line;
mod manage;
mod plan;
mod settings;

pub use browse::*;
pub use client::{Client, Error, Result, socket};
pub use line::{MAX_LINE, read_line, write_line};
pub use manage::*;
pub use plan::*;
pub use settings::*;

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Changes when a client of the version before cannot go on.
pub const VERSION: u32 = 1;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Message {
    pub id: u64,
    #[serde(flatten)]
    pub call: Call,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "call", content = "with", rename_all = "snake_case")]
pub enum Call {
    /// Answered with [`Welcome`].
    Hello {
        version: u32,
        client: String,
    },
    /// Answered with [`Status`].
    Status,
    /// Answered with a list of [`Repository`].
    Repositories,
    /// Add a repository, or change the one of this name.
    PutRepository(Repository),
    /// Forget where the repository is. Nothing in it changes.
    RemoveRepository {
        name: String,
    },
    /// What a first plan could have. Answered with [`Suggestions`].
    Suggest,
    /// Answered with [`Service`].
    Settings,
    /// What did not change keeps its place in the file. The same answer.
    PutSettings(Settings),
    /// Who hears how backups went. Answered with [`Channels`].
    Channels,
    /// Replaces the channel of this name, or adds it.
    PutChannel(Box<Channel>),
    RemoveChannel {
        name: String,
    },
    /// Whether there is a repository at this address, and so whether the daemon
    /// can reach it. Answered with a truth value.
    ProbeRepository(Repository),
    /// Make a repository and add it, or with `existing` add one that is there.
    /// Without a password it is not encrypted, unless `repository` names a file
    /// or a command that has one.
    CreateRepository {
        repository: Repository,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        password: Option<Hidden>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        immutable: Option<Immutable>,
        #[serde(default)]
        existing: bool,
    },
    /// Open a repository and look. Answered with [`About`].
    AboutRepository {
        repository: String,
    },
    /// The page to print that opens the repository without a password.
    /// Answered with its text.
    RecoveryKit {
        repository: String,
    },
    /// Let another password or the owner of an age recipient open a repository.
    /// Answered with the ID of the key.
    AddKey {
        repository: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        password: Option<Hidden>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        recipient: Option<String>,
    },
    RemoveKey {
        repository: String,
        key: String,
    },
    /// End locks that nobody holds any more. Answered with a list of [`Ended`].
    Unlock {
        repository: String,
    },
    /// How big the repositories are, as far as the daemon has measured them.
    /// Answered with a map from names to [`Size`].
    Sizes,
    /// Answered with [`Plans`].
    Plans,
    /// Add a plan, or change the one of this name.
    PutPlan(Box<Plan>),
    /// Its snapshots stay.
    RemovePlan {
        name: String,
    },
    /// Run a plan now, whatever its conditions. Answered with a list of [`Job`].
    RunPlan {
        name: String,
    },
    /// Try to restore from each destination of a plan now. Answered with a list of [`Job`].
    DrillPlan {
        name: String,
    },
    /// Check a plan without saving it. Answered with [`Preview`].
    PreviewPlan(Box<Plan>),
    /// Count what a plan takes and leaves out. Answered with [`SourcesPreview`].
    PreviewSources(Box<Plan>),
    /// What the retention of a plan would do to the snapshots that a
    /// repository has of it. Answered with [`RetentionPreview`].
    PreviewRetention {
        plan: Box<Plan>,
        repository: String,
    },
    /// The file of a plan as it would be saved. Answered with its text.
    PlanText(Box<Plan>),
    /// Send a test message to a channel of `notify.toml`, and wait until it is there.
    TestChannel {
        name: String,
    },
    /// What a request to restore would do, or one to put files into an archive.
    /// Nothing is written. Answered with [`RestorePreview`].
    PreviewRestore {
        request: serde_json::Value,
    },
    /// The snapshots of a repository, the newest first, as a list of [`Snapshot`].
    /// At first this opens the repository, and always it looks for new ones.
    Snapshots {
        repository: String,
    },
    /// What a directory of a snapshot has, in the order of the names from the one
    /// after `after` on. Answered with [`Folder`].
    Folder {
        repository: String,
        snapshot: String,
        path: Name,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        after: Option<Name>,
    },
    /// What is in a directory, or with `deep` anywhere below it, and differs from
    /// the snapshot before. Answered with [`Changes`].
    Changes {
        repository: String,
        snapshot: String,
        path: Name,
        #[serde(default)]
        deep: bool,
    },
    /// All versions of a file in the snapshots of the same computer and paths.
    /// Answered with [`Versions`].
    Versions {
        repository: String,
        snapshot: String,
        path: Name,
    },
    /// Files in all snapshots of a repository by a part of their path, a pattern
    /// or the BLAKE3 of their content. Answered with [`Matches`].
    Search {
        repository: String,
        text: String,
    },
    /// Start a job. `request` is what `xb_core::job::Request` reads, with the
    /// name of a repository as its `repo`. Answered with the [`Job`].
    Start {
        request: Value,
    },
    /// The jobs that wait or run, and the last that ended, as a list of [`Job`].
    Jobs,
    /// Jobs that ended, the newest first, as a list of [`Job`]. No more than 500.
    History {
        #[serde(default)]
        plan: Option<String>,
        /// Only jobs with a lower ID, for the next page.
        #[serde(default)]
        before: Option<u64>,
        limit: usize,
    },
    Cancel {
        job: u64,
    },
    /// `answer` is what `xb_core::job::Answer` reads. A password is refused.
    Answer {
        job: u64,
        question: u64,
        answer: Value,
    },
    /// Get [`Push`] lines from now on. Answered with the same list as `Jobs`.
    Subscribe,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "line", rename_all = "snake_case")]
pub enum Line {
    Reply(Reply),
    Push(Push),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Reply {
    /// Zero when the line of the client could not be read.
    pub id: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<Failure>,
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub result: Value,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Failure {
    pub kind: FailureKind,
    pub message: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FailureKind {
    /// The other side speaks another version.
    Version,
    /// The user may not do this.
    Denied,
    /// There is no such job or repository.
    NotFound,
    Invalid,
    #[serde(other)]
    Other,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "push", content = "data", rename_all = "snake_case")]
pub enum Push {
    /// A job started, went on or ended. At most ten each second for progress.
    Job(Box<Job>),
    Log {
        job: u64,
        level: Level,
        message: String,
    },
    Question {
        job: u64,
        question: Value,
    },
    /// The last good backup is older than the plan allows.
    Overdue {
        plan: String,
        repository: String,
        message: String,
    },
    /// The daemon ends. Its jobs go on from their checkpoints next time.
    Stopping,
    #[serde(other)]
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Level {
    Warning,
    /// Only for those who watch. The daemon's own log does not have it.
    Detail,
    #[serde(other)]
    Info,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Welcome {
    pub version: u32,
    /// Name and version of the program.
    pub server: String,
    /// Whether this is the daemon of the whole computer.
    pub system: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Status {
    pub server: String,
    pub system: bool,
    /// RFC 3339.
    pub since: String,
    pub running: usize,
    #[serde(default)]
    pub queued: usize,
    pub repositories: usize,
}

/// Where a repository is and how to open it. A secret is never in here, only
/// the place it comes from.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub struct Repository {
    /// Also the name of the file that keeps this, which does not repeat it.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
    /// A directory, or an address as in `xxbackup --repo`.
    pub url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub password_file: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub password_command: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identity: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_dir: Option<String>,
    /// Bytes per second.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit_upload: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit_download: Option<u64>,
}

/// What a restore would do. Folders are not counted.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct RestorePreview {
    pub create: u64,
    /// Files that would be put in the place of others.
    pub replace: u64,
    pub keep: u64,
    /// Files and folders.
    pub delete: u64,
    /// To write.
    pub bytes: u64,
    /// Files in the repository to read, and how much of them.
    pub parts: u64,
    pub fetch: u64,
    /// Bytes that the target has room for.
    pub free: Option<u64>,
}

/// A repository as it was after a job.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Size {
    /// RFC 3339.
    pub measured: String,
    pub snapshots: u64,
    /// The files of all snapshots.
    pub restore_bytes: u64,
    /// Their content without what is there twice.
    pub content_bytes: u64,
    /// What the repository takes up.
    pub stored_bytes: u64,
    pub parts: u64,
    pub encrypted: Option<bool>,
    pub immutable: Option<Immutable>,
    /// Times and what it took up then, the oldest first.
    pub growth: Vec<(String, u64)>,
}

/// Whether this can name a repository or a plan, and so a file.
pub fn valid_name(name: &str) -> bool {
    let first = name.bytes().next();
    first.is_some_and(|byte| byte.is_ascii_alphanumeric())
        && name.len() <= 64
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(&byte))
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Job {
    pub id: u64,
    /// `backup`, `restore`, `check`, `drill`, `retain`, `prune` or `import_tar`, for example.
    pub kind: String,
    /// The name of the repository.
    pub repository: String,
    /// The plan that it belongs to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan: Option<String>,
    /// Whether the time had come, and nobody asked.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub scheduled: bool,
    pub state: State,
    /// RFC 3339. While it waits, when it was asked for.
    pub started: String,
    #[serde(default)]
    pub finished: Option<String>,
    #[serde(default)]
    pub progress: Progress,
    #[serde(default)]
    pub snapshot: Option<String>,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub warnings: u64,
    /// Files and folders that failed.
    #[serde(default)]
    pub failed: u64,
    /// What a drill found.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub drill: Option<Drilled>,
}

/// How a practice restore went.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Drilled {
    /// Whether it was the whole snapshot.
    pub full: bool,
    /// What came back as it was.
    pub files: u64,
    pub bytes: u64,
    /// How long the restore took.
    pub millis: u64,
    /// How long a restore of the whole snapshot would take, if there is enough to go by.
    pub estimate_millis: Option<u64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    /// It waits for other jobs.
    Queued,
    Running,
    Succeeded,
    /// It ended, and some entries failed.
    Partial,
    Failed,
    Cancelled,
    #[serde(other)]
    Unknown,
}

impl State {
    pub fn is_over(self) -> bool {
        !matches!(self, Self::Queued | Self::Running)
    }
}

/// Counters since the start of the job. Bytes unless the name says otherwise.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Progress {
    pub phase: Option<String>,
    /// What there is to do, as far as the scan has come.
    pub total_files: u64,
    pub total_bytes: u64,
    pub entries: u64,
    pub read: u64,
    pub written: u64,
    pub parts: u64,
    pub uploaded: u64,
    /// What the repository had already.
    pub saved: u64,
    /// The entry at work, for people.
    pub current: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// These lines are the protocol. A change here needs a new `VERSION`,
    /// unless it only adds something.
    #[test]
    fn the_lines_of_version_1() {
        let lines = [
            (
                Call::Hello {
                    version: 1,
                    client: "test".into(),
                },
                json!({"id": 7, "call": "hello", "with": {"version": 1, "client": "test"}}),
            ),
            (Call::Status, json!({"id": 7, "call": "status"})),
            (
                Call::Cancel { job: 3 },
                json!({"id": 7, "call": "cancel", "with": {"job": 3}}),
            ),
            (
                Call::RemoveRepository { name: "nas".into() },
                json!({"id": 7, "call": "remove_repository", "with": {"name": "nas"}}),
            ),
        ];
        for (call, line) in lines {
            let message = Message { id: 7, call };
            assert_eq!(serde_json::to_value(&message).unwrap(), line);
            assert_eq!(serde_json::from_value::<Message>(line).unwrap(), message);
        }
        let reply = Line::Reply(Reply {
            id: 7,
            error: None,
            result: json!([1]),
        });
        let line = json!({"line": "reply", "id": 7, "result": [1]});
        assert_eq!(serde_json::to_value(&reply).unwrap(), line);
        assert_eq!(serde_json::from_value::<Line>(line).unwrap(), reply);
        let line = json!({"line": "push", "push": "stopping"});
        assert_eq!(
            serde_json::to_value(Line::Push(Push::Stopping)).unwrap(),
            line
        );
    }

    #[test]
    fn what_a_newer_daemon_says_can_be_read() {
        let line = json!({"line": "push", "push": "job", "data": {
            "id": 1, "kind": "backup", "repository": "nas", "state": "paused",
            "started": "2026-12-25T00:00:00Z", "colour": "red"}});
        let Line::Push(Push::Job(job)) = serde_json::from_value(line).unwrap() else {
            panic!("not a job");
        };
        assert_eq!(job.state, State::Unknown);
    }

    #[test]
    fn names_cannot_leave_their_folder() {
        for good in ["nas", "NAS-2", "a.b_c", "0"] {
            assert!(valid_name(good), "{good}");
        }
        let long = "a".repeat(65);
        for bad in [
            "", ".", "..", ".hidden", "-x", "a/b", "a b", "ä", "a\0", &long,
        ] {
            assert!(!valid_name(bad), "{bad:?}");
        }
    }
}
