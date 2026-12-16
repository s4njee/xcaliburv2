//! The fleet-to-agent protocol (tools/xdis2/plan.md §4.5). One bounded JSON object per line.

use std::io::{self, BufRead, Read, Write};
use std::path::PathBuf;

use serde::{Deserialize, Serialize, de::DeserializeOwned};
use xdis_core::{Chunk, FailureClass, Fingerprint, JobState, Spec, SubTrack, TaskKind};

mod monitor;
pub use monitor::*;

pub const VERSION: u16 = 2;
const MAX_MESSAGE: usize = 8 * 1024 * 1024;

pub fn read<T: DeserializeOwned>(input: &mut impl BufRead) -> io::Result<Option<T>> {
    let mut line = Vec::new();
    let count = input
        .take((MAX_MESSAGE + 1) as u64)
        .read_until(b'\n', &mut line)?;
    if count == 0 {
        return Ok(None);
    }
    if count > MAX_MESSAGE {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "xdis message exceeds 8 MiB",
        ));
    }
    if line.last() != Some(&b'\n') {
        return Err(io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "incomplete xdis message",
        ));
    }
    serde_json::from_slice(&line)
        .map(Some)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
}

pub fn write(output: &mut impl Write, value: &impl Serialize) -> io::Result<()> {
    let body = serde_json::to_vec(value).map_err(io::Error::other)?;
    if body.len() >= MAX_MESSAGE {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "xdis message exceeds 8 MiB",
        ));
    }
    output.write_all(&body)?;
    output.write_all(b"\n")?;
    output.flush()
}

/// A lease's epoch distinguishes a delayed report from the current execution of a task.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct Lease {
    pub job: i64,
    pub task: i64,
    pub epoch: i64,
}

/// A verified input selected for a remote mux, by its immutable collection name.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MuxInput {
    pub lease: Lease,
    pub kind: TaskKind,
    pub ordinal: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "kind", content = "parameters")]
pub enum Task {
    Index,
    Encode(Chunk),
    /// A chunk from its piece of the source (backlog.md G27): the assignment's `source` is the
    /// piece, and the agent finds the chunk in it by its fingerprint.
    EncodePiece {
        chunk: Chunk,
        fingerprint: Fingerprint,
    },
    Audio,
    Subs(SubTrack),
    Mux,
    MuxCollected(Vec<MuxInput>),
}

impl Task {
    pub fn kind(&self) -> TaskKind {
        match self {
            Self::Index => TaskKind::Index,
            Self::Encode(_) | Self::EncodePiece { .. } => TaskKind::Encode,
            Self::Audio => TaskKind::Audio,
            Self::Subs(_) => TaskKind::Subs,
            Self::Mux | Self::MuxCollected(_) => TaskKind::Mux,
        }
    }
}

/// A checked result in an agent's scratch directory.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Manifest {
    #[serde(with = "xdis_core::path_serde")]
    pub path: PathBuf,
    pub size: u64,
    pub xxh3: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Progress {
    pub frames: u64,
    pub fps: f64,
    pub bytes: u64,
    /// Seconds of output, for tasks without frames (such as audio).
    pub out_seconds: f64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Assignment {
    pub lease: Lease,
    pub task: Task,
    pub spec: Spec,
    /// Agent-side path, either the staged cache entry or the in-place library source.
    #[serde(with = "xdis_core::path_serde")]
    pub source: PathBuf,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Limits {
    pub min_free_mib: u64,
    /// Logical CPUs making up the coordinator's selection of physical cores.
    pub cpus: Option<Vec<u16>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cores: Option<u32>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Signal {
    Pause,
    Resume,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "request")]
pub enum AgentRequest {
    Hello {
        version: u16,
    },
    Assign {
        assignment: Box<Assignment>,
    },
    Cancel {
        lease: Lease,
    },
    Signal {
        lease: Lease,
        signal: Signal,
    },
    SetLimits {
        limits: Limits,
    },
    SetSensors {
        commands: Vec<Vec<String>>,
    },
    PrepareSource {
        key: String,
    },
    VerifySource {
        key: String,
        manifest: Manifest,
    },
    ImportSource {
        key: String,
        manifest: Manifest,
        #[serde(with = "xdis_core::path_serde")]
        uploaded: PathBuf,
    },
    Collect {
        input: MuxInput,
        size: u64,
        xxh3: String,
        uploaded: bool,
    },
    EvictSource {
        key: String,
        staged: bool,
    },
    /// Make the folder a chunk's piece is sent to (G27).
    PreparePiece {
        key: String,
        chunk: u32,
    },
    /// Check a sent piece against its manifest.
    VerifyPiece {
        key: String,
        chunk: u32,
        manifest: Manifest,
    },
    /// Delete a piece that will not be encoded here, and its index.
    DropPiece {
        key: String,
        chunk: u32,
    },
    Release {
        job: i64,
    },
    Ping {
        sequence: u64,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentFacts {
    pub host: String,
    pub build: String,
    pub target: String,
    pub runtime_fingerprint: Option<String>,
    pub ffmpeg_version: Option<String>,
    pub tools: Vec<String>,
    #[serde(default, with = "xdis_core::path_serde")]
    pub scratch_root: PathBuf,
    #[serde(default)]
    pub cache_eviction: bool,
    #[serde(default)]
    pub batch_push: bool,
    #[serde(default)]
    pub sensors: bool,
    #[serde(default)]
    pub remote_mux: bool,
    /// Takes chunks as pieces of their source (G27).
    #[serde(default)]
    pub pieces: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct AgentStats {
    pub mem_available_mib: Option<u64>,
    pub scratch_free_bytes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host: Option<Box<x_hosts::stats::HostStats>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub gpus: Vec<x_hosts::stats::GpuStats>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sensors: Vec<SensorReading>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SensorReading {
    pub label: String,
    pub value: f64,
    pub unit: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "state")]
pub enum LeaseState {
    Running,
    Done {
        manifest: Option<Manifest>,
    },
    Failed {
        class: FailureClass,
        message: String,
    },
    Cancelled,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LeaseReport {
    pub lease: Lease,
    pub state: LeaseState,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "reply")]
pub enum AgentReply {
    Hello {
        version: u16,
        facts: AgentFacts,
        leases: Vec<LeaseReport>,
    },
    Started {
        lease: Lease,
    },
    Progress {
        lease: Lease,
        progress: Progress,
    },
    Done {
        lease: Lease,
        manifest: Option<Manifest>,
    },
    Failed {
        lease: Lease,
        class: FailureClass,
        message: String,
    },
    Cancelled {
        lease: Lease,
    },
    /// Admission refusals do not consume an attempt.
    Refused {
        lease: Lease,
        message: String,
    },
    Stats {
        stats: AgentStats,
    },
    ControlAccepted {
        lease: Lease,
    },
    LimitsSet {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cpus: Option<Vec<u16>>,
    },
    LimitsRejected {
        message: String,
    },
    SensorsSet,
    SourceReady {
        key: String,
        error: Option<String>,
    },
    SourceChecked {
        key: String,
        error: Option<String>,
    },
    SourceEvicted {
        key: String,
        error: Option<String>,
    },
    PieceReady {
        key: String,
        chunk: u32,
        error: Option<String>,
    },
    PieceChecked {
        key: String,
        chunk: u32,
        error: Option<String>,
    },
    PieceDropped {
        key: String,
        chunk: u32,
        error: Option<String>,
    },
    Collected {
        lease: Lease,
        error: Option<String>,
    },
    CollectionBusy {
        lease: Lease,
    },
    Released {
        job: i64,
    },
    Pong {
        sequence: u64,
    },
    Error {
        message: String,
    },
}

/// Requests on the coordinator's private Unix socket. `Reset` drops a host's live changes, so
/// hosts.toml's values count again.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "request")]
pub enum FleetRequest {
    Hello {
        version: u16,
    },
    Attach {
        job: i64,
    },
    Heartbeat {
        job: i64,
    },
    Stop {
        job: i64,
    },
    Snapshot,
    Subscribe {
        since: Option<i64>,
    },
    SetSlots {
        host: String,
        slots: u16,
    },
    SetHost {
        host: String,
        drain: bool,
    },
    /// Pieces of sources, or whole sources (G27.3).
    SetStaging {
        host: String,
        pieces: bool,
    },
    Reset {
        host: String,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct HostView {
    pub name: String,
    pub online: bool,
    pub draining: bool,
    pub slots: u16,
    pub running: u16,
    pub facts: Option<AgentFacts>,
    pub stats: AgentStats,
    #[serde(default)]
    pub min_free_mib: u64,
    /// hosts.toml's slot target, when `slots` is a live change that differs from it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub normal_slots: Option<u16>,
    /// hosts.toml's memory floor, when `min_free_mib` is a live change that differs from it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub normal_min_free_mib: Option<u64>,
    /// Gets chunks as pieces of their source (G27), or whole sources. None for a host that reads
    /// the library itself.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pieces: Option<bool>,
    /// hosts.toml's choice, when `pieces` is a live change that differs from it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub normal_pieces: Option<bool>,
    pub blocked: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub xsh: Option<XshPeer>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct XshPeer {
    pub reachable: Option<bool>,
    pub path: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct JobView {
    pub id: i64,
    pub title: String,
    pub queue: String,
    pub state: JobState,
    pub error: Option<String>,
    pub verified: usize,
    pub chunks: usize,
    pub frames: u64,
    pub total_frames: u64,
    pub fps: f64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "reply")]
pub enum FleetReply {
    Hello {
        version: u16,
    },
    Snapshot {
        hosts: Vec<HostView>,
        jobs: Vec<JobView>,
    },
    StreamSnapshot {
        snapshot: Box<MonitorSnapshot>,
    },
    StreamUpdates {
        updates: Vec<MonitorUpdate>,
    },
    Status {
        job: JobView,
    },
    Published {
        job: i64,
        #[serde(with = "xdis_core::path_serde")]
        path: PathBuf,
    },
    Finished {
        job: i64,
        code: u8,
        message: String,
    },
    Updated,
    Error {
        code: u8,
        message: String,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn handshake_and_reply_are_individually_delimited() {
        let mut wire = Vec::new();
        write(&mut wire, &AgentRequest::Hello { version: VERSION }).unwrap();
        write(&mut wire, &AgentRequest::Ping { sequence: 12 }).unwrap();
        let mut input = wire.as_slice();
        assert_eq!(
            read::<AgentRequest>(&mut input).unwrap(),
            Some(AgentRequest::Hello { version: 2 })
        );
        assert_eq!(
            read::<AgentRequest>(&mut input).unwrap(),
            Some(AgentRequest::Ping { sequence: 12 })
        );
        assert_eq!(read::<AgentRequest>(&mut input).unwrap(), None);
    }

    #[test]
    fn rejects_truncated_and_overlong_lines() {
        let mut partial = &b"{\"request\":\"hello\""[..];
        assert_eq!(
            read::<AgentRequest>(&mut partial).unwrap_err().kind(),
            io::ErrorKind::UnexpectedEof
        );
        let bytes = vec![b'x'; MAX_MESSAGE + 2];
        let mut oversized = bytes.as_slice();
        assert_eq!(
            read::<AgentRequest>(&mut oversized).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
        assert_eq!(oversized.len(), 1);
    }
}
