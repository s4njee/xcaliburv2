//! Snapshot and delta schema shared by the coordinator, event export and the monitor.

use std::collections::BTreeMap;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use xdis_core::{QueuePolicy, TaskKind, TaskState};

use crate::{AgentStats, HostView, JobView, Progress};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct MonitorState {
    pub xq_available: bool,
    pub queues: BTreeMap<String, QueueView>,
    #[serde(with = "jobs_by_id")]
    pub jobs: BTreeMap<i64, MonitorJob>,
    pub hosts: BTreeMap<String, HostView>,
    pub today: PublishTotals,
    /// What needs the owner's eye, such as a mistake in hosts.toml.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct QueueView {
    pub name: String,
    pub policy: QueuePolicy,
    pub paused: Option<bool>,
    pub slots: u32,
    pub open: u32,
    pub waiting: u32,
    pub done: u32,
    pub titles: Vec<String>,
    pub remaining_frames: u64,
    pub eta_seconds: Option<u64>,
    /// Absent from coordinators that predate it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub totals: Option<QueueTotals>,
}

/// How far a queue has come, over every job that was not withdrawn.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct QueueTotals {
    pub frames: u64,
    pub total_frames: u64,
    /// Source bytes of the published jobs, and of the encoded share of the unfinished ones.
    pub input_bytes: u64,
    /// Published bytes, and the video written so far for unfinished jobs.
    pub output_bytes: u64,
    /// Whether unfinished jobs are in the byte counts.
    pub estimated: bool,
    /// When the latest published job ended. Absent from coordinators that predate it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finished_ms: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MonitorJob {
    #[serde(flatten)]
    pub view: JobView,
    pub xq_id: Option<i64>,
    pub xq_state: Option<String>,
    pub order: usize,
    pub episode: Option<String>,
    #[serde(with = "xdis_core::path_serde")]
    pub output: PathBuf,
    pub eta_seconds: Option<u64>,
    pub tasks: Vec<MonitorTask>,
    pub sources: BTreeMap<String, SourceProgress>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub transfers: Vec<MonitorTransfer>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MonitorTransfer {
    pub host: String,
    pub direction: TransferDirection,
    pub batch: bool,
    pub bytes: u64,
    pub total_bytes: u64,
    /// The chunk whose piece this is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chunk: Option<u32>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TransferDirection {
    Stage,
    Return,
    /// A chunk's piece of the source, on its way to the host that encodes it (G27).
    Piece,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MonitorTask {
    pub id: i64,
    pub ordinal: u32,
    pub kind: TaskKind,
    pub state: TaskState,
    pub host: Option<String>,
    pub progress: Option<Progress>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MonitorProgress {
    pub id: i64,
    pub frames: u64,
    pub fps: f64,
    pub eta_seconds: Option<u64>,
    pub tasks: Vec<TaskProgress>,
    pub transfers: Vec<MonitorTransfer>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TaskProgress {
    pub task: i64,
    pub progress: Option<Progress>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceProgress {
    Staging,
    Checking,
    Staged,
    Indexing,
    Indexed,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PublishTotals {
    pub jobs: u64,
    pub input_bytes: u64,
    pub output_bytes: u64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MonitorSnapshot {
    pub seq: i64,
    pub at_ms: i64,
    pub replay_after: Option<i64>,
    pub state: MonitorState,
    pub recent: Vec<MonitorUpdate>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MonitorUpdate {
    pub seq: i64,
    pub at_ms: i64,
    #[serde(flatten)]
    pub change: MonitorChange,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "kind")]
pub enum MonitorChange {
    Queue {
        queue: Box<QueueView>,
    },
    QueueRemoved {
        name: String,
    },
    Job {
        job: Box<MonitorJob>,
    },
    JobRemoved {
        job: i64,
    },
    Progress {
        progress: Box<MonitorProgress>,
    },
    Host {
        host: Box<HostView>,
    },
    HostRemoved {
        name: String,
    },
    Notes {
        notes: Vec<String>,
    },
    Stats {
        host: String,
        stats: Box<AgentStats>,
    },
    Xq {
        available: bool,
    },
    PublishedToday {
        totals: PublishTotals,
    },
    Notice {
        category: String,
        job: Option<i64>,
        body: serde_json::Value,
    },
}

/// Standalone NDJSON records produced by `xdis2 events`, also accepted by monitor replay.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "event")]
pub enum MonitorRecord {
    Snapshot {
        #[serde(flatten)]
        snapshot: Box<MonitorSnapshot>,
    },
    Update {
        #[serde(flatten)]
        update: Box<MonitorUpdate>,
    },
}

mod jobs_by_id {
    use super::{BTreeMap, Deserialize, MonitorJob};
    use serde::ser::Serializer;

    pub fn serialize<S: Serializer>(
        jobs: &BTreeMap<i64, MonitorJob>,
        s: S,
    ) -> Result<S::Ok, S::Error> {
        s.collect_seq(jobs.values())
    }

    pub fn deserialize<'de, D: serde::Deserializer<'de>>(
        d: D,
    ) -> Result<BTreeMap<i64, MonitorJob>, D::Error> {
        Ok(Vec::<MonitorJob>::deserialize(d)?
            .into_iter()
            .map(|job| (job.view.id, job))
            .collect())
    }
}
