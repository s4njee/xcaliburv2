//! The fleet-to-agent protocol (tools/xdis2/plan.md §4.5). One bounded JSON object per line.

use std::collections::BTreeMap;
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
/// Where one worker finds a file on another.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PeerCopy {
    /// For ssh, from the worker that copies.
    pub address: String,
    /// The program that serves the copy there, as a word for a shell.
    pub program: String,
    #[serde(with = "xdis_core::path_serde")]
    pub path: PathBuf,
    /// Bytes a second, or 0.
    pub limit: u64,
}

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
    /// Which cores, as [`x_hosts::cpus::Choice`] writes it. Only an agent with
    /// [`AgentFacts::live_limits`] gets it; others get `cores`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub choice: Option<String>,
    /// Run tasks at the lowest priority, so that other programs go first.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub yields: bool,
    /// The most that all tasks together may use of the processor, in percent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpu: Option<u8>,
    /// The encoder's `lp` for tasks that start from now on, instead of the job's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lp: Option<u8>,
    /// Report the load of other programs ([`Others`]), and which of these run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub others: Option<Vec<String>>,
}

/// How a machine holds its tasks to a share of the processor.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Share {
    /// `control group` or `fewer cores`.
    pub by: String,
    /// Why it is not a control group.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub why: Option<String>,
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
    /// Copy the source from another worker, then check it as [`Self::VerifySource`] does (G25.3).
    FetchSource {
        key: String,
        manifest: Manifest,
        peer: PeerCopy,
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
    /// The host has left the fleet: delete what xdis2 made there. Only an agent with
    /// [`AgentFacts::cleans`] gets it.
    Clean,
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
    /// It knows `FetchSource`.
    #[serde(default)]
    pub peer_copies: bool,
    /// Takes chunks as pieces of their source (G27).
    #[serde(default)]
    pub pieces: bool,
    /// Applies limits to running tasks too, and knows every choice of cores and `yields` (G15).
    #[serde(default)]
    pub live_limits: bool,
    /// Can hold its tasks to a share of the processor (G15.4).
    #[serde(default)]
    pub cpu_share: bool,
    /// The processor has fast and slow cores, so tasks can be kept to either kind.
    #[serde(default)]
    pub core_kinds: bool,
    /// Can remove everything that xdis2 made on the host (G13.4).
    #[serde(default)]
    pub cleans: bool,
    /// The name of its time zone, such as `Europe/Berlin`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub time_zone: Option<String>,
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub others: Option<Others>,
}

/// What programs beside the fleet's do on a machine.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Others {
    /// Their share of all CPUs, once it is known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub percent: Option<f64>,
    /// A game, or a program that [`Limits::others`] names.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub program: Option<String>,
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
        /// Running tasks that stay at the lowest priority until they end, because the system
        /// lets nobody but root raise a priority again.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        lagging: bool,
        /// What holds tasks to their share of the processor ([`Limits::cpu`]), if they have one.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        share: Option<Share>,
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
    Cleaned {
        /// What was freed.
        bytes: u64,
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

/// Changes of a host's settings (G12.3). What is `None` stays as it is.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct HostChange {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub slots: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub min_free_mib: Option<u64>,
    /// Pieces of sources, or whole sources (G27.3).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pieces: Option<bool>,
    /// Which cores tasks may use, as [`x_hosts::cpus::Choice`] writes it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cores: Option<String>,
    #[serde(rename = "yield", skip_serializing_if = "Option::is_none")]
    pub yields: Option<bool>,
    /// The most that tasks may use of the processor in percent; 100 is no limit.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cpu: Option<u8>,
    /// The limit of copies to and from the host, as `xdis_core::bandwidth` writes it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bandwidth: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub paused: Option<bool>,
    /// After this many milliseconds of a pause, its chunks go back to the pile.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub give_back_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub draining: Option<bool>,
    /// First drop every live change of the settings that hosts.toml has.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub reset: bool,
}

/// The settings in force on a host.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostSettings {
    pub slots: u16,
    pub min_free_mib: u64,
    /// `pieces` or `whole`; none for a host that reads the library itself.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub staging: Option<String>,
    pub cores: String,
    #[serde(rename = "yield")]
    pub yields: bool,
    /// In percent; none without a limit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpu: Option<u8>,
    /// Such as `50M`; none without a limit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bandwidth: Option<String>,
    #[serde(default)]
    pub paused: bool,
    #[serde(default)]
    pub draining: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostChanged {
    pub host: String,
    pub before: HostSettings,
    pub after: HostSettings,
    /// What to know about the new settings, such as too few cores for the slots.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub warning: Option<String>,
}

/// Requests on the coordinator's private Unix socket. The requests for one setting each come from
/// a client older than `Change`.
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
    /// Changes the settings of hosts, or of every host if none is named: all of it or nothing.
    Change {
        hosts: Vec<String>,
        change: HostChange,
        /// Give chunks back until the new slots and memory floor fit, instead of waiting.
        #[serde(default)]
        now: bool,
        /// When the settings go back to what they are now.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        until_ms: Option<i64>,
        /// Where the change comes from, for the log: `command` or `monitor`.
        source: String,
    },
    /// Read hosts.toml and xdis2.toml again (G13.2).
    Reload,
    /// End, and leave the tasks running: the ledger goes to another machine (G23.2).
    HandOver,
    /// Connect again to hosts whose program was replaced by the build with this hash (xxh3). Their
    /// tasks run on.
    Reconnect {
        hosts: Vec<String>,
        #[serde(default)]
        build: Option<String>,
    },
    /// Take a host out of the fleet and of hosts.toml (G13.4).
    Remove {
        host: String,
        /// Stop its chunks and give them back, instead of waiting for them.
        #[serde(default)]
        now: bool,
        /// Leave what xdis2 made there.
        #[serde(default)]
        keep_files: bool,
    },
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

/// A host whose tasks are frozen (G14.2).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PauseView {
    pub since_ms: i64,
    /// Chunks that wait on the host, and the memory they are expected to hold.
    pub chunks: u16,
    pub held_mib: u64,
    /// When the chunks go back to the pile for other hosts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub give_back_ms: Option<i64>,
}

/// A host on its way out of the fleet, or to other settings that need its work done first.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LeavingView {
    /// Chunks that still run there.
    pub chunks: u16,
    /// Open episodes whose results are collected there.
    pub episodes: u16,
    /// It comes back at once, with a new scratch folder.
    #[serde(default)]
    pub returns: bool,
}

impl LeavingView {
    /// Such as `leaving, 2 chunks left`.
    pub fn words(&self) -> String {
        let what = if self.returns {
            "moving to a new scratch folder"
        } else {
            "leaving"
        };
        let count = |n: u16, one: &str| match n {
            1 => format!("1 {one}"),
            n => format!("{n} {one}s"),
        };
        match (self.chunks, self.episodes) {
            (0, 0) => what.to_owned(),
            (0, episodes) => format!("{what}, {} to finish", count(episodes, "episode")),
            (chunks, _) => format!("{what}, {} left", count(chunks, "chunk")),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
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
    /// Which cores tasks may use, as [`x_hosts::cpus::Choice`] writes it; empty from an older
    /// coordinator.
    #[serde(default)]
    pub cores: String,
    /// hosts.toml's choice, when `cores` is a live change that differs from it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub normal_cores: Option<String>,
    /// Tasks run at the lowest priority.
    #[serde(default, rename = "yield")]
    pub yields: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub normal_yield: Option<bool>,
    /// The most that tasks may use of the processor, in percent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpu: Option<u8>,
    /// hosts.toml's limit, or 100, when `cpu` is a live change that differs from it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub normal_cpu: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub share: Option<Share>,
    /// Why its tasks may use less of the processor than asked: heat or power (G17.3).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub held: Option<String>,
    /// The limit of copies to and from the host, such as `50M`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bandwidth: Option<String>,
    /// hosts.toml's limit or `off`, when `bandwidth` is a live change that differs from it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub normal_bandwidth: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub paused: Option<PauseView>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub leaving: Option<LeavingView>,
    /// A machine that comes and goes (`optional = true`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub optional: bool,
    /// When a setting goes back to its earlier value, by its name.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub timers: BTreeMap<String, i64>,
    /// What set a value that neither hosts.toml nor a change by hand did, by the setting's name.
    /// That is `schedule` or `busy`.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub rules: BTreeMap<String, String>,
    /// Why it has stepped back for other programs (G17.2).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub busy: Option<String>,
    /// The next change of its schedule.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next: Option<NextSettings>,
    /// About how long until no more chunks run than there are slots.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub settling_seconds: Option<u64>,
    /// Why slots are idle.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub idle: Vec<String>,
    pub blocked: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub xsh: Option<XshPeer>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NextSettings {
    pub at_ms: i64,
    /// Such as `from 18:00: slots 6, yield off`, in the machine's own time.
    pub text: String,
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
    /// How many times the usual size of its title it comes to, when that is much.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub oversize: Option<f64>,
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
        /// What needs the owner's eye: a mistake in hosts.toml, or a machine still to clean up.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        notes: Vec<String>,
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
    Changed {
        hosts: Vec<HostChanged>,
    },
    /// What a reload or a removal did, in words.
    Done {
        messages: Vec<String>,
    },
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
