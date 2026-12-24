//! One scheduling pass over the fleet state (tools/xdis2/plan.md §4.4).
//!
//! The daemon supplies queue order, task dependencies, recent reservations, and measured
//! slot use. This crate neither opens an agent connection nor reserves a real lease.

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use xdis_core::{FailureClass, QueuePolicy, Schedule, TaskKind, TaskState};

mod finish;

pub const RESERVATION_WINDOW: Duration = Duration::from_secs(6);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SourceState {
    #[default]
    Missing,
    Staging,
    Evicting,
    Staged,
    Indexing,
    Indexed,
    /// Staged, but this host's index of it failed for good (or this host lacks a tool for it).
    /// It never takes the host's one indexing turn, which would otherwise go unused every pass.
    IndexFailed,
}

impl SourceState {
    fn has_source(self) -> bool {
        matches!(
            self,
            Self::Staged | Self::Indexing | Self::Indexed | Self::IndexFailed
        )
    }
}

/// Capacity measured at a single point in time. `recent_mib` contains reservations less than
/// six seconds old, including any confirmed by an agent but not yet reflected in the sample.
#[derive(Clone, Copy, Debug, Default)]
pub struct Memory {
    pub free_mib: Option<u64>,
    pub floor_mib: u64,
    pub recent_mib: u64,
}

impl Memory {
    pub fn required(self, reservation_mib: u64) -> u64 {
        self.floor_mib
            .saturating_add(self.recent_mib)
            .saturating_add(reservation_mib)
    }

    pub fn allows(self, reservation_mib: u64) -> bool {
        match self.free_mib {
            Some(free) => free >= self.required(reservation_mib),
            None => self.required(reservation_mib) == 0,
        }
    }
}

#[derive(Clone, Debug)]
pub struct Host {
    pub name: String,
    /// Whether the agent is online and the host is accepting new work.
    pub accepting: bool,
    /// On its way out of the fleet: it gets no chunks, and finishes the audio and the muxes of
    /// the jobs whose results it holds.
    pub leaving: bool,
    pub slots: u16,
    pub running_slots: u16,
    pub memory: Memory,
    pub tools: BTreeSet<String>,
    /// Keyed by the content-addressed source key, so two jobs can share one preparation.
    pub sources: BTreeMap<String, SourceState>,
    /// Gets a chunk's piece of its source, not the whole source, for jobs that allow it
    /// (backlog.md G27).
    pub pieces: bool,
    /// Seconds that each running encode still takes, for those where it is known.
    pub busy: Vec<f64>,
    /// Bytes a second of copies to it lately.
    pub copy_rate: Option<f64>,
}

impl Host {
    fn source(&self, key: &str) -> SourceState {
        self.sources.get(key).copied().unwrap_or_default()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JobStatus {
    Queued,
    Open,
    /// A detached or paused thin client. In-flight tasks can still report results.
    Held,
    /// An explicit stop. In-flight tasks must be cancelled.
    Stopped,
}

#[derive(Clone, Debug)]
pub struct Task {
    pub id: i64,
    pub kind: TaskKind,
    pub state: TaskState,
    /// Dependencies have settled and any retry backoff has expired.
    pub ready: bool,
    pub cost: u16,
    pub memory_mib: u64,
    /// Of an encode, or 0.
    pub frames: u64,
    /// Used to account for starts within the same pass. Later passes use measured time.
    pub estimate_ms: u64,
    pub tools: BTreeSet<String>,
    /// For example, the coordinator when the job's audio, OCR, and mux are collected there.
    pub on_host: Option<String>,
    pub lease_host: Option<String>,
    /// Hosts which reported a missing capability for this task.
    pub excluded_hosts: BTreeSet<String>,
    /// Prefer a different host after a deterministic failure if another eligible one exists.
    pub failed_on: Option<String>,
    /// An encode's piece, on its way to a host or there (G27). Only that host encodes it.
    pub piece: Option<Piece>,
    /// Hosts that have the same chunk of the same source for another job (the source made twice,
    /// with other settings), and will use it soon. They keep one piece of a chunk at a time.
    pub piece_taken: BTreeSet<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Piece {
    pub host: String,
    /// Checked on the host, so the chunk can be assigned.
    pub ready: bool,
}

#[derive(Clone, Debug)]
pub struct Job {
    pub id: i64,
    pub source_key: String,
    pub status: JobStatus,
    pub schedule: Schedule,
    /// Durable affinity for `schedule = "files"` after its first placement.
    pub file_host: Option<String>,
    /// Runtime and tools needed to stage and index this source for encoding.
    pub tools: BTreeSet<String>,
    /// Its chunks can go as pieces (G27): no QTGMC, timestamps that place frames, chunks and not
    /// whole files, and no piece that failed its check.
    pub pieces: bool,
    pub source_bytes: u64,
    /// Frames a second of one slot with chunks like this job's, by host, where it is known.
    pub fps: BTreeMap<String, f64>,
    pub tasks: Vec<Task>,
}

#[derive(Clone, Debug)]
pub struct Queue {
    pub name: String,
    pub policy: QueuePolicy,
    pub paused: bool,
    /// Actual slot-milliseconds charged during the current round of contention. Include running
    /// jobs' elapsed service. The caller rebases this when the set of competing queues changes.
    pub served_slot_ms: u64,
    /// In xq's order, including the open and lookahead jobs.
    pub jobs: Vec<Job>,
}

#[derive(Clone, Debug, Default)]
pub struct State {
    /// In fleet configuration order, used for file rotation and deterministic ties.
    pub hosts: Vec<Host>,
    pub queues: Vec<Queue>,
    /// Index into `hosts` at which to start looking for the next whole-file job.
    pub next_file_host: usize,
    /// The host that cuts pieces (G27): the coordinator's, which reads the library. It needs a
    /// job's source indexed to fingerprint its chunks.
    pub cutter: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    Assign {
        host: String,
        job: i64,
        task: i64,
    },
    Stage {
        host: String,
        job: i64,
        source_key: String,
        for_encode: bool,
    },
    Index {
        host: String,
        job: i64,
        source_key: String,
    },
    Cancel {
        host: String,
        job: i64,
        task: i64,
    },
    /// Cut the encode's piece and send it to the host (G27).
    SendPiece {
        host: String,
        job: i64,
        task: i64,
    },
}

/// Assign runnable work first, then stage and index needed sources. In a pass, provisional
/// allocations immediately charge slots and memory and remove their tasks from consideration.
pub fn plan(state: &State) -> Vec<Action> {
    let mut actions = cancellations(state);
    let mut hosts = state.hosts.clone();
    let mut assigned = BTreeSet::new();
    let mut served: Vec<u128> = state
        .queues
        .iter()
        .map(|q| q.served_slot_ms.into())
        .collect();
    let mut files = FilePlacement::new(state);
    for wanted in [JobStatus::Open, JobStatus::Queued] {
        while let Some((qi, job, task, hi)) =
            next_assignment(state, &hosts, &served, &assigned, &files, wanted)
        {
            let host = &mut hosts[hi];
            assigned.insert(task.id);
            host.running_slots += task.cost;
            host.memory.recent_mib = host.memory.recent_mib.saturating_add(task.memory_mib);
            served[qi] = served[qi]
                .saturating_add(u128::from(task.cost) * u128::from(task.estimate_ms.max(1)));
            if task.kind == TaskKind::Encode {
                files.record(job, hi);
            }
            actions.push(Action::Assign {
                host: host.name.clone(),
                job: job.id,
                task: task.id,
            });
        }
    }
    prepare_sources(state, &mut hosts, &mut files, &mut actions);
    send_pieces(state, &hosts, &assigned, &mut actions);
    actions
}

/// Why a host that accepts work has a free slot, in plain words (backlog.md G16.2). `None` when it
/// has none, or gets a chunk in this pass.
pub fn idle(state: &State, host: &Host) -> Option<String> {
    if !host.accepting || host.leaving || host.running_slots >= host.slots {
        return None;
    }
    // The furthest any chunk got on its way to this host.
    let mut found: Option<(u8, String)> = None;
    let mut note = |rank: u8, reason: &str| {
        if found.as_ref().is_none_or(|(best, _)| rank > *best) {
            found = Some((rank, reason.to_owned()));
        }
    };
    note(0, "no work left");
    for queue in &state.queues {
        for job in jobs_for(queue, JobStatus::Open) {
            for task in job.tasks.iter().filter(|task| {
                task.kind == TaskKind::Encode
                    && task.state == TaskState::Planned
                    && task.piece.as_ref().is_none_or(|p| p.host == host.name)
            }) {
                let elsewhere =
                    |pin: &Option<String>| pin.as_ref().is_some_and(|p| *p != host.name);
                let source = host.source(&job.source_key);
                let piece = task.piece.as_ref().is_some_and(|piece| piece.ready);
                if queue.paused {
                    note(1, "the queues with work are paused");
                } else if queue
                    .policy
                    .hosts
                    .as_ref()
                    .is_some_and(|allowed| !allowed.contains(&host.name))
                    || elsewhere(&job.file_host)
                    || elsewhere(&task.on_host)
                {
                    note(2, "the work left is for other machines");
                } else if let Some(tool) = job
                    .tools
                    .union(&task.tools)
                    .find(|tool| !host.tools.contains(*tool))
                {
                    note(3, &format!("it has no {tool}"));
                } else if task.excluded_hosts.contains(&host.name)
                    || source == SourceState::IndexFailed
                {
                    note(3, "it cannot do the chunks that are left");
                } else if !task.ready {
                    note(4, "waiting to try a failed chunk again");
                } else if !host.memory.allows(task.memory_mib) {
                    let memory = match host.memory.free_mib {
                        Some(free) => format!(
                            "not enough memory: {} free, a chunk needs {}, and {} stays free",
                            gib(free),
                            gib(task.memory_mib),
                            gib(host.memory.floor_mib)
                        ),
                        None => "its free memory is not known yet".to_owned(),
                    };
                    note(6, &memory);
                } else if finish::better_without(
                    state,
                    &state.hosts,
                    &BTreeSet::new(),
                    host,
                    job,
                    task,
                ) {
                    note(5, "the other machines finish what is left sooner");
                } else if source == SourceState::Indexed || piece {
                    return None;
                } else if by_piece(state, host, job) {
                    note(5, "waiting for a piece of the source");
                } else if matches!(source, SourceState::Staged | SourceState::Indexing) {
                    note(5, "indexing the source");
                } else {
                    note(5, "waiting for the source");
                }
            }
        }
    }
    found.map(|(_, reason)| reason)
}

fn gib(mib: u64) -> String {
    format!("{:.1} GiB", mib as f64 / 1024.0)
}

/// Whether the host takes this job's chunks as pieces (G27).
fn by_piece(state: &State, host: &Host, job: &Job) -> bool {
    host.pieces
        && job.pieces
        && state.cutter.is_some()
        && host.source(&job.source_key) != SourceState::Indexed
}

/// Whether the cutter has the job's source indexed, so pieces can be cut.
fn cuttable(state: &State, hosts: &[Host], job: &Job) -> bool {
    state.cutter.as_ref().is_some_and(|cutter| {
        hosts
            .iter()
            .any(|h| h.name == *cutter && h.source(&job.source_key) == SourceState::Indexed)
    })
}

/// A piece for each slot of a piece host, ahead of its chunk: the next chunk is there when a
/// slot comes free. One transfer at a time per host.
fn send_pieces(state: &State, hosts: &[Host], assigned: &BTreeSet<i64>, actions: &mut Vec<Action>) {
    let mut queue_indices: Vec<_> = (0..state.queues.len())
        .filter(|&qi| !state.queues[qi].paused)
        .collect();
    let served: Vec<_> = state
        .queues
        .iter()
        .map(|q| u128::from(q.served_slot_ms))
        .collect();
    queue_indices.sort_by(|&a, &b| queue_order(state, &served, a, b));
    // Pieces waiting on each host, with those on their way. A piece whose job cannot run now
    // waits for as long as that takes, so it does not count for an open job: a held job's
    // pieces would keep the host idle.
    let mut ahead: BTreeMap<&str, (usize, usize)> = BTreeMap::new();
    let mut ahead_open: BTreeMap<&str, usize> = BTreeMap::new();
    for queue in &state.queues {
        for job in &queue.jobs {
            for task in job.tasks.iter().filter(|t| t.state == TaskState::Planned) {
                let Some(piece) = &task.piece else { continue };
                let entry = ahead.entry(piece.host.as_str()).or_default();
                entry.0 += 1;
                entry.1 += usize::from(!piece.ready);
                if job.status == JobStatus::Open && !queue.paused {
                    *ahead_open.entry(piece.host.as_str()).or_default() += 1;
                }
            }
        }
    }
    let mut chosen = BTreeSet::new();
    for wanted in [JobStatus::Open, JobStatus::Queued] {
        for &qi in &queue_indices {
            let queue = &state.queues[qi];
            for job in jobs_for(queue, wanted) {
                if !cuttable(state, hosts, job) {
                    continue;
                }
                for host in hosts {
                    let (mut waiting, sending) =
                        ahead.get(host.name.as_str()).copied().unwrap_or_default();
                    if wanted == JobStatus::Open {
                        waiting = ahead_open
                            .get(host.name.as_str())
                            .copied()
                            .unwrap_or_default();
                    }
                    if !by_piece(state, host, job)
                        || !can_prepare(host, queue, job)
                        || !host.memory.allows(0)
                        || sending > 0
                        || waiting >= usize::from(host.slots)
                    {
                        continue;
                    }
                    let Some(task) = job.tasks.iter().find(|task| {
                        task.kind == TaskKind::Encode
                            && task.state == TaskState::Planned
                            && task.ready
                            && task.piece.is_none()
                            && !task.piece_taken.contains(&host.name)
                            && task.on_host.as_ref().is_none_or(|pin| *pin == host.name)
                            && !assigned.contains(&task.id)
                            && !chosen.contains(&task.id)
                            && task.tools.is_subset(&host.tools)
                            && !task.excluded_hosts.contains(&host.name)
                            && !finish::better_without(state, hosts, assigned, host, job, task)
                    }) else {
                        continue;
                    };
                    chosen.insert(task.id);
                    let entry = ahead.entry(&host.name).or_default();
                    entry.0 += 1;
                    entry.1 += 1;
                    actions.push(Action::SendPiece {
                        host: host.name.clone(),
                        job: job.id,
                        task: task.id,
                    });
                }
            }
        }
    }
}

fn next_assignment<'a>(
    state: &'a State,
    hosts: &[Host],
    served: &[u128],
    assigned: &BTreeSet<i64>,
    files: &FilePlacement<'_>,
    wanted: JobStatus,
) -> Option<(usize, &'a Job, &'a Task, usize)> {
    (0..state.queues.len())
        .filter(|&qi| !state.queues[qi].paused)
        .filter_map(|qi| {
            let queue = &state.queues[qi];
            jobs_for(queue, wanted).find_map(|job| {
                job.tasks
                    .iter()
                    .filter(|task| {
                        task.ready
                            && task.kind != TaskKind::Index
                            && (wanted == JobStatus::Open
                                || (matches!(task.kind, TaskKind::Audio | TaskKind::Subs)
                                    && task.cost == 0))
                            && task.state == TaskState::Planned
                            && !assigned.contains(&task.id)
                    })
                    .find_map(|task| {
                        assignment_host(state, hosts, assigned, queue, job, task, files)
                            .map(|hi| (qi, job, task, hi))
                    })
            })
        })
        .min_by(|a, b| queue_order(state, served, a.0, b.0))
}

fn queue_order(state: &State, served: &[u128], a: usize, b: usize) -> Ordering {
    let a_queue = &state.queues[a];
    let b_queue = &state.queues[b];
    b_queue
        .policy
        .priority
        .cmp(&a_queue.policy.priority)
        .then_with(|| {
            // Compare virtual service (slot-time divided by weight) without rounding ties.
            served[a]
                .saturating_mul(u128::from(b_queue.policy.weight.max(1)))
                .cmp(&served[b].saturating_mul(u128::from(a_queue.policy.weight.max(1))))
        })
        .then_with(|| a_queue.name.cmp(&b_queue.name))
}

fn assignment_host(
    state: &State,
    hosts: &[Host],
    assigned: &BTreeSet<i64>,
    queue: &Queue,
    job: &Job,
    task: &Task,
    files: &FilePlacement<'_>,
) -> Option<usize> {
    let affinity = files.for_job(queue, job);
    let eligible = |host: &Host| {
        let placement = match (&task.on_host, task.kind) {
            (Some(target), kind) if kind != TaskKind::Encode => {
                host.accepting && (host.slots > 0 || host.leaving) && host.name == *target
            }
            (pin, _) => {
                can_prepare(host, queue, job)
                    && affinity.is_none_or(|target| host.name == target)
                    && pin.as_ref().is_none_or(|target| host.name == *target)
            }
        };
        placement && task.tools.is_subset(&host.tools) && !task.excluded_hosts.contains(&host.name)
    };
    // A piece on its way to a host that can take it is that host's chunk.
    let reserved = task.piece.as_ref().filter(|piece| {
        hosts
            .iter()
            .any(|h| h.name == piece.host && h.accepting && h.slots > 0 && !h.leaving)
    });
    let eligible = |host: &Host| {
        eligible(host) && reserved.is_none_or(|piece| piece.host == host.name && piece.ready)
    };
    let alternative = task.failed_on.as_ref().is_some_and(|failed| {
        hosts
            .iter()
            .any(|host| eligible(host) && host.name != *failed)
    });
    hosts.iter().enumerate().find_map(|(hi, host)| {
        let source = host.source(&job.source_key);
        let ready = if task.kind == TaskKind::Encode {
            source == SourceState::Indexed
                || task
                    .piece
                    .as_ref()
                    .is_some_and(|piece| piece.ready && piece.host == host.name)
        } else {
            source.has_source()
        };
        (eligible(host)
            && ready
            && !(alternative && task.failed_on.as_ref() == Some(&host.name))
            && (task.cost == 0 || task.cost <= host.slots.saturating_sub(host.running_slots))
            && host.memory.allows(task.memory_mib)
            && !(task.kind == TaskKind::Encode
                && finish::better_without(state, hosts, assigned, host, job, task)))
        .then_some(hi)
    })
}

fn can_prepare(host: &Host, queue: &Queue, job: &Job) -> bool {
    host.accepting
        && !host.leaving
        && host.slots > 0
        && queue
            .policy
            .hosts
            .as_ref()
            .is_none_or(|allowed| allowed.contains(&host.name))
        && job.tools.is_subset(&host.tools)
}

struct FilePlacement<'a> {
    hosts: &'a [Host],
    next: usize,
    placed: BTreeMap<i64, usize>,
}

impl<'a> FilePlacement<'a> {
    fn new(state: &'a State) -> Self {
        Self {
            hosts: &state.hosts,
            next: state.next_file_host,
            placed: BTreeMap::new(),
        }
    }

    fn for_job<'b>(&'b self, queue: &Queue, job: &'b Job) -> Option<&'b str> {
        if job.schedule != Schedule::Files {
            return None;
        }
        if let Some(host) = &job.file_host {
            return Some(host);
        }
        self.placed
            .get(&job.id)
            .copied()
            .or_else(|| {
                (0..self.hosts.len())
                    .map(|offset| (self.next % self.hosts.len() + offset) % self.hosts.len())
                    .find(|&hi| can_prepare(&self.hosts[hi], queue, job))
            })
            .map(|hi| self.hosts[hi].name.as_str())
    }

    fn record(&mut self, job: &Job, hi: usize) {
        if job.schedule == Schedule::Files
            && job.file_host.is_none()
            && self.placed.insert(job.id, hi).is_none()
        {
            self.next = hi + 1;
        }
    }
}

fn jobs_for(queue: &Queue, wanted: JobStatus) -> impl Iterator<Item = &Job> {
    let max = if wanted == JobStatus::Queued {
        usize::from(queue.policy.prepare_ahead)
    } else {
        usize::MAX
    };
    queue
        .jobs
        .iter()
        .filter(move |job| job.status == wanted)
        .take(max)
}

/// Sources may share a transfer, with one active staging batch per host.
pub const STAGE_BATCH: usize = 2;

fn prepare_sources(
    state: &State,
    hosts: &mut [Host],
    files: &mut FilePlacement<'_>,
    actions: &mut Vec<Action>,
) {
    let mut queue_indices: Vec<_> = (0..state.queues.len())
        .filter(|&qi| !state.queues[qi].paused)
        .collect();
    let served: Vec<_> = state
        .queues
        .iter()
        .map(|q| u128::from(q.served_slot_ms))
        .collect();
    queue_indices.sort_by(|&a, &b| queue_order(state, &served, a, b));
    let mut staging: Vec<_> = hosts
        .iter()
        .map(|host| {
            if host
                .sources
                .values()
                .any(|source| *source == SourceState::Staging)
            {
                0
            } else {
                STAGE_BATCH
            }
        })
        .collect();
    // One host reads a source to index it, and the others wait to copy the result. A host that
    // cannot take work now may never finish, so it holds nobody up.
    let keys = |wanted: SourceState, hosts: &[Host]| -> BTreeSet<String> {
        hosts
            .iter()
            .filter(|host| host.accepting)
            .flat_map(|host| &host.sources)
            .filter(|(_, state)| **state == wanted)
            .map(|(key, _)| key.clone())
            .collect()
    };
    let indexed = keys(SourceState::Indexed, hosts);
    let mut indexing = keys(SourceState::Indexing, hosts);
    let mut before = Vec::new();
    // Open jobs across all queues take precedence over any ahead-of-time work.
    for wanted in [JobStatus::Open, JobStatus::Queued] {
        for &qi in &queue_indices {
            let queue = &state.queues[qi];
            for job in jobs_for(queue, wanted) {
                // The cutter fingerprints chunks from its index, whatever it encodes itself.
                let wants_pieces = hosts
                    .iter()
                    .any(|host| by_piece(state, host, job) && can_prepare(host, queue, job));
                let skipped = finish::not_worth_a_copy(hosts, &before, queue, job);
                before.push((queue, job));
                for (hi, host) in hosts.iter_mut().enumerate() {
                    let cutter =
                        wants_pieces && state.cutter.as_ref() == Some(&host.name) && host.accepting;
                    let for_encode = cutter
                        || (can_prepare(host, queue, job)
                            && !(host.pieces && job.pieces && state.cutter.is_some())
                            && !skipped.contains(&host.name)
                            && files
                                .for_job(queue, job)
                                .is_none_or(|target| target == host.name));
                    let for_mux = host.accepting
                        && (host.slots > 0 || host.leaving)
                        && job.tasks.iter().any(|task| {
                            task.kind == TaskKind::Mux
                                && task.state == TaskState::Planned
                                && task.on_host.as_deref() == Some(&host.name)
                                && task.tools.is_subset(&host.tools)
                        });
                    if !(for_encode || for_mux) || !host.memory.allows(0) {
                        continue;
                    }
                    let source_key = job.source_key.clone();
                    let (action, next) = match host.source(&source_key) {
                        SourceState::Missing if staging[hi] > 0 => {
                            staging[hi] -= 1;
                            (
                                Action::Stage {
                                    host: host.name.clone(),
                                    job: job.id,
                                    source_key,
                                    for_encode,
                                },
                                SourceState::Staging,
                            )
                        }
                        SourceState::Staged
                            if for_encode
                                // Copying an index takes a second, so it doesn't wait for the
                                // minutes this host may spend reading another source.
                                && (indexed.contains(&source_key)
                                    || (!indexing.contains(&source_key)
                                        && !host
                                            .sources
                                            .values()
                                            .any(|s| *s == SourceState::Indexing))) =>
                        {
                            indexing.insert(source_key.clone());
                            (
                                Action::Index {
                                    host: host.name.clone(),
                                    job: job.id,
                                    source_key,
                                },
                                SourceState::Indexing,
                            )
                        }
                        _ => continue,
                    };
                    if for_encode {
                        files.record(job, hi);
                    }
                    host.sources.insert(job.source_key.clone(), next);
                    actions.push(action);
                }
            }
        }
    }
}

fn cancellations(state: &State) -> Vec<Action> {
    state
        .queues
        .iter()
        .flat_map(|q| &q.jobs)
        .filter(|job| job.status == JobStatus::Stopped)
        .flat_map(|job| {
            job.tasks.iter().filter_map(move |task| {
                if !matches!(task.state, TaskState::Leased | TaskState::Running) {
                    return None;
                }
                let host = task.lease_host.clone()?;
                Some(Action::Cancel {
                    host,
                    job: job.id,
                    task: task.id,
                })
            })
        })
        .collect()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Retry {
    /// Retry without counting a new attempt for a transport disconnect. Reconcile the lease
    /// against the agent before releasing it.
    ReconcileLease,
    /// An admission refusal may retry once fresh telemetry permits it.
    WaitForCapacity,
    /// This host is excluded for this task until it reports a compatible capability.
    ExcludeHost,
    After(Duration),
    Fail,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    LostSession,
    AdmissionRefused,
    Failed(FailureClass),
}

/// Backoff after an actual failed attempt. `attempts` includes the one just completed.
pub fn retry(outcome: Outcome, attempts: u32) -> Retry {
    match outcome {
        Outcome::LostSession => Retry::ReconcileLease,
        Outcome::AdmissionRefused => Retry::WaitForCapacity,
        Outcome::Failed(FailureClass::Capability) => Retry::ExcludeHost,
        Outcome::Failed(class) if attempts >= class.attempts() => Retry::Fail,
        Outcome::Failed(FailureClass::Deterministic) => Retry::After(Duration::ZERO),
        Outcome::Failed(FailureClass::Transient) => {
            Retry::After(Duration::from_secs(5 << attempts.saturating_sub(1)))
        }
    }
}
