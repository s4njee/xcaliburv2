//! The coordinator's projected state and bounded, resumable event delivery.

use std::collections::VecDeque;

use xdis_core::{TaskState, naming::SceneName};
use xdis_store::{Event, JobRow};
use xdis_wire::{
    MonitorChange as Change, MonitorJob, MonitorProgress, MonitorSnapshot, MonitorState,
    MonitorTask, MonitorTransfer, MonitorUpdate, QueueView, SourceProgress, TaskProgress,
    TransferDirection,
};

use super::*;

const BATCH: usize = 32;
const NOTICE_LIMIT: usize = 24;
const RATE_WINDOW: Duration = Duration::from_secs(60);

#[derive(Default)]
pub(super) struct Publisher {
    state: Option<MonitorState>,
    rates: VecDeque<(Instant, f64, u32)>,
    pub(super) peers: peers::Peers,
}

impl Coordinator {
    pub(super) fn subscribe(&mut self, id: u64, since: Option<i64>) -> Result<FleetReply> {
        self.refresh_peers();
        self.capture_monitor()?;
        let (oldest, head) = self.store.event_bounds()?;
        let replay_after =
            since.filter(|&seq| seq >= oldest.saturating_sub(1).max(0) && seq <= head);
        let recent = if replay_after.is_some() {
            Vec::new()
        } else {
            self.store
                .recent_notices(NOTICE_LIMIT)?
                .into_iter()
                .map(update)
                .collect::<Result<_>>()?
        };
        self.clients.get_mut(&id).expect("known subscriber").cursor =
            Some(replay_after.unwrap_or(head));
        Ok(FleetReply::StreamSnapshot {
            snapshot: Box::new(MonitorSnapshot {
                seq: head,
                at_ms: now_ms(),
                replay_after,
                state: self.monitor.state.clone().expect("monitor was captured"),
                recent,
            }),
        })
    }

    pub(super) fn refresh_monitor(&mut self) -> Result<()> {
        if self.clients.values().any(|client| client.cursor.is_some()) {
            self.refresh_peers();
            self.capture_monitor()?;
        } else {
            self.monitor.peers.stop();
        }
        Ok(())
    }

    fn refresh_peers(&mut self) {
        let mut remote_names = self
            .order
            .iter()
            .filter_map(|&index| {
                let host = &self.hosts[index];
                host.target
                    .remote
                    .as_ref()
                    .map(|_| host.target.defaults.name.as_str())
            })
            .peekable();
        if remote_names.peek().is_some() {
            self.monitor.peers.refresh(remote_names);
        }
    }

    pub(super) fn send_monitor_updates(&mut self) -> Result<()> {
        let clients: Vec<_> = self
            .clients
            .iter()
            .filter_map(|(&id, client)| client.cursor.map(|next| (id, next)))
            .collect();
        if clients.is_empty() {
            return Ok(());
        }
        let (oldest, head) = self.store.event_bounds()?;
        // Subscribers at the same position share the read. Each link has a bounded outbox.
        let mut batches = BTreeMap::new();
        for (id, cursor) in clients {
            if cursor < oldest.saturating_sub(1) {
                self.clients.remove(&id);
                continue;
            }
            if cursor == head {
                continue;
            }
            let batch = match batches.entry(cursor) {
                std::collections::btree_map::Entry::Occupied(entry) => entry.into_mut(),
                std::collections::btree_map::Entry::Vacant(entry) => entry.insert(
                    self.store
                        .events(cursor, BATCH)?
                        .into_iter()
                        .map(update)
                        .collect::<Result<Vec<_>>>()?,
                ),
            };
            let Some(next) = batch.last().map(|item| item.seq) else {
                // A reservation can remove one of its earlier notices after clients saw it.
                self.clients.get_mut(&id).expect("known subscriber").cursor = Some(head);
                continue;
            };
            self.send(
                id,
                FleetReply::StreamUpdates {
                    updates: batch.clone(),
                },
            );
            if let Some(client) = self.clients.get_mut(&id) {
                client.cursor = Some(next);
            }
        }
        Ok(())
    }

    fn capture_monitor(&mut self) -> Result<()> {
        let state = self.monitor_state()?;
        if let Some(previous) = &self.monitor.state {
            let delta = diff(previous, &state);
            if !delta.is_empty() {
                let encoded = delta
                    .into_iter()
                    .map(serde_json::to_value)
                    .collect::<serde_json::Result<Vec<_>>>()?;
                self.store
                    .append_events(encoded.iter().map(|item| ("monitor", None, item)))?;
            }
        }
        self.monitor.state = Some(state);
        Ok(())
    }

    fn monitor_state(&mut self) -> Result<MonitorState> {
        let mut state = MonitorState {
            xq_available: self.queue.is_some(),
            notes: self.notes(),
            hosts: self
                .host_views()?
                .into_iter()
                .map(|mut host| {
                    if let Some(sample) = self.monitor.peers.sample(&host.name) {
                        let mut machine = sample.host.clone();
                        // The agent's affinity belongs to the worker, not the daemon.
                        if let Some(worker) = &host.stats.host {
                            machine.allowed.clone_from(&worker.allowed);
                            machine.cores = worker.cores;
                        } else {
                            machine.allowed.clear();
                            machine.cores = machine.cores_total;
                        }
                        host.stats.host = Some(Box::new(machine));
                        host.stats.gpus.clone_from(&sample.gpus);
                    }
                    (host.name.clone(), host)
                })
                .collect(),
            ..MonitorState::default()
        };
        let day = x_time::now().start_of_day()?.timestamp().as_millisecond();
        for name in self.store.queue_names()? {
            let policy = self
                .store
                .queue(&name)?
                .unwrap_or_else(|| self.config.queue(&name));
            let group = self.queue.as_ref().and_then(|s| s.groups.get(&name));
            state.queues.insert(
                name.clone(),
                QueueView {
                    name,
                    slots: group.map_or(u32::from(policy.open), |g| g.slots),
                    paused: group.map(|g| g.paused),
                    policy,
                    open: 0,
                    waiting: 0,
                    done: 0,
                    titles: Vec::new(),
                    remaining_frames: 0,
                    eta_seconds: None,
                    totals: None,
                },
            );
        }
        let mut jobs = self.store.jobs(None)?;
        jobs.sort_by_key(|job| {
            let xq = self.xq_job(job).filter(|j| j.state == QueueState::Queued);
            let key = xq.map_or(
                (
                    std::cmp::Reverse(0),
                    job.started_ms.unwrap_or(job.added_ms),
                    job.id,
                ),
                QueueJob::start_key,
            );
            (xq.is_some(), key)
        });
        let sources = self.store.sources()?;
        for (order, job) in jobs.into_iter().enumerate() {
            if job.state == JobState::Published {
                if job.ended_ms.is_some_and(|end| end >= day) {
                    state.today.jobs += 1;
                    state.today.input_bytes = state
                        .today
                        .input_bytes
                        .saturating_add(job.spec.source_id.size);
                    state.today.output_bytes = state
                        .today
                        .output_bytes
                        .saturating_add(job.published_size.unwrap_or(0));
                }
                if let Some(queue) = state.queues.get_mut(&job.queue) {
                    queue.done += 1;
                }
                continue;
            }
            let Some(queue) = state.queues.get_mut(&job.queue) else {
                continue;
            };
            if job.state == JobState::Withdrawn {
                continue;
            }
            if !queue.titles.contains(&job.title) {
                queue.titles.push(job.title.clone());
            }
            let xq = self.xq_job(&job);
            let active = xq.map_or(
                matches!(job.state, JobState::Open | JobState::Muxing),
                |j| j.state.active(),
            );
            let waiting = xq.map_or(
                matches!(
                    job.state,
                    JobState::Added | JobState::Preparing | JobState::Ready
                ),
                |j| j.state == QueueState::Queued,
            );
            queue.open += u32::from(active);
            queue.waiting += u32::from(waiting);
            let mut job = self.monitor_job(job, order, &sources)?;
            let left = job.view.total_frames.saturating_sub(job.view.frames);
            if active || waiting {
                queue.remaining_frames = queue.remaining_frames.saturating_add(left);
            }
            if active {
                job.eta_seconds = eta(left, job.view.fps);
            }
            state.jobs.insert(job.view.id, job);
        }
        let totals = crate::totals::by_queue(&self.store.encoded_jobs()?, &state.jobs);
        for (name, queue) in &mut state.queues {
            queue.totals = Some(totals.get(name).copied().unwrap_or_default());
        }
        self.monitor
            .update_estimates(&mut state, &self.slot_plan()?);
        Ok(state)
    }

    fn monitor_job(&self, row: JobRow, order: usize, sources: &[SourceRow]) -> Result<MonitorJob> {
        let tasks = self.store.tasks(row.id)?;
        let view = self.job_view_with_tasks(&row, &tasks);
        let mut status = BTreeMap::new();
        let mut transfers = Vec::new();
        let xq_state = self.xq_job(&row).map(|job| job.state.name().to_owned());
        if matches!(
            row.state,
            JobState::Open | JobState::Muxing | JobState::Preparing | JobState::Ready
        ) {
            let key = row.spec.source_key();
            for &index in &self.order {
                let host = &self.hosts[index];
                let name = &host.target.defaults.name;
                let stage = self.staging.get(&index).and_then(|stages| stages.get(&key));
                if let Some(Stage {
                    progress: Staging::Copying { batch, cancel },
                    ..
                }) = stage
                    && let Some(progress) = cancel.progress()
                {
                    let shared = self.staging[&index].values().filter(|stage| {
                        matches!(stage.progress, Staging::Copying { batch: n, .. } if n == *batch)
                    }).count() > 1;
                    transfers.push(MonitorTransfer {
                        host: name.clone(),
                        direction: TransferDirection::Stage,
                        batch: shared,
                        bytes: progress.bytes,
                        total_bytes: progress.total_bytes,
                        chunk: None,
                    });
                }
                let saved = sources
                    .iter()
                    .find(|source| source.host == *name && source.key == key && !source.evicting);
                let progress = match (stage, saved) {
                    (
                        Some(Stage {
                            progress: Staging::Checking(_),
                            ..
                        }),
                        _,
                    ) => Some(SourceProgress::Checking),
                    (Some(_), _) => Some(SourceProgress::Staging),
                    (None, Some(source)) => Some(match source.index_state {
                        Some(TaskState::Verified) => SourceProgress::Indexed,
                        Some(TaskState::Leased | TaskState::Running) => SourceProgress::Indexing,
                        _ => SourceProgress::Staged,
                    }),
                    (None, None) => self
                        .in_place(index, &row.spec)
                        .map(|_| SourceProgress::Staged),
                };
                if let Some(progress) = progress {
                    status.insert(name.clone(), progress);
                }
            }
        }
        for batch in self
            .pull_batches
            .values()
            .filter(|batch| batch.jobs.contains(&row.id))
        {
            if let Some(progress) = batch.cancel.progress() {
                transfers.push(MonitorTransfer {
                    host: self.hosts[batch.host].target.defaults.name.clone(),
                    direction: TransferDirection::Return,
                    batch: batch.files > 1,
                    bytes: progress.bytes,
                    total_bytes: progress.total_bytes,
                    chunk: None,
                });
            }
        }
        transfers.extend(self.piece_transfers(row.id));
        let episode = row.spec.source.file_stem().and_then(|stem| {
            let scene = SceneName::parse(&stem.to_string_lossy());
            Some(format!("S{:02}E{:02}", scene.season?, scene.episode?))
        });
        let tasks = tasks
            .into_iter()
            .map(|task| MonitorTask {
                progress: self.progress.get(&lease_of(&task)).cloned(),
                id: task.id,
                ordinal: task.ordinal,
                kind: task.kind,
                state: task.state,
                host: task.host,
            })
            .collect();
        Ok(MonitorJob {
            view,
            xq_id: row.xq_id,
            xq_state,
            order,
            episode,
            output: row.spec.output,
            eta_seconds: None,
            tasks,
            sources: status,
            transfers,
        })
    }
}

impl Publisher {
    pub(super) fn sample_rate(&mut self, fps: f64, busy: u32) {
        let now = Instant::now();
        if busy > 0
            && fps > 0.0
            && self
                .rates
                .back()
                .is_none_or(|(last, ..)| last.elapsed() >= Duration::from_secs(1))
        {
            self.rates.push_back((now, fps, busy));
        }
        while self
            .rates
            .front()
            .is_some_and(|(time, ..)| time.elapsed() > RATE_WINDOW)
        {
            self.rates.pop_front();
        }
    }

    /// `plan` has the slots of the machines with a schedule, by seconds from now.
    fn update_estimates(&self, state: &mut MonitorState, plan: &BTreeMap<String, Vec<(f64, u16)>>) {
        let (frames_per_second, slots) = self
            .rates
            .iter()
            .fold((0.0, 0u32), |(frames, slots), (_, f, s)| {
                (frames + f, slots + s)
            });
        if slots == 0 {
            return;
        }
        let fps_per_slot = frames_per_second / f64::from(slots);
        let mut seconds = 0.0;
        let mut active: BTreeMap<_, _> = state
            .queues
            .values()
            .filter(|q| q.paused != Some(true) && q.remaining_frames > 0)
            .map(|q| (q.name.clone(), q.remaining_frames as f64))
            .collect();
        let slots_at = |host: &HostView, seconds: f64| {
            let steps = plan.get(&host.name).into_iter().flatten();
            steps
                .take_while(|(from, _)| *from <= seconds)
                .last()
                .map_or(host.slots, |(_, slots)| *slots)
        };
        // Approximate the weighted share at steady state. Once one queue finishes or a schedule
        // changes a machine's slots, recompute the shares, as every remaining queue can use the
        // slots it freed.
        while !active.is_empty() {
            let mut rates = BTreeMap::<String, f64>::new();
            for host in state.hosts.values().filter(|h| {
                h.online
                    && !h.draining
                    && h.paused.is_none()
                    && h.blocked.is_none()
                    && slots_at(h, seconds) > 0
            }) {
                let eligible: Vec<_> = active
                    .keys()
                    .filter_map(|name| {
                        let q = &state.queues[name];
                        q.policy
                            .hosts
                            .as_ref()
                            .is_none_or(|hosts| hosts.contains(&host.name))
                            .then_some(q)
                    })
                    .collect();
                let Some(priority) = eligible.iter().map(|q| q.policy.priority).max() else {
                    continue;
                };
                let contenders = eligible.iter().filter(|q| q.policy.priority == priority);
                let weight: f64 = contenders.clone().map(|q| f64::from(q.policy.weight)).sum();
                let host_rate = f64::from(slots_at(host, seconds)) * fps_per_slot;
                for queue in contenders {
                    *rates.entry(queue.name.clone()).or_default() +=
                        host_rate * f64::from(queue.policy.weight) / weight;
                }
            }
            let first = rates
                .iter()
                .map(|(name, speed)| (name, active[name] / speed))
                .min_by(|a, b| a.1.total_cmp(&b.1));
            let change = plan
                .values()
                .flatten()
                .map(|(from, _)| from - seconds)
                .filter(|wait| *wait > 0.0)
                .min_by(f64::total_cmp);
            let (first, elapsed) = match (first, change) {
                (Some((_, end)), Some(change)) if change < end => (None, change),
                (None, Some(change)) => (None, change),
                (Some((first, end)), _) => (Some(first), end),
                (None, None) => break,
            };
            seconds += elapsed;
            if let Some(first) = first {
                active.remove(first);
                state
                    .queues
                    .get_mut(first)
                    .expect("estimated queue exists")
                    .eta_seconds = Some(seconds.ceil() as u64);
            }
            for (name, remaining) in &mut active {
                *remaining =
                    (*remaining - elapsed * rates.get(name).copied().unwrap_or(0.0)).max(0.0);
            }
        }
    }
}

fn eta(frames: u64, fps: f64) -> Option<u64> {
    (fps.is_finite() && fps > 0.0).then(|| (frames as f64 / fps).ceil() as u64)
}

fn update(event: Event) -> Result<MonitorUpdate> {
    let change = if event.kind == "monitor" {
        serde_json::from_value(event.body)?
    } else {
        Change::Notice {
            category: event.kind,
            job: event.job,
            body: event.body,
        }
    };
    Ok(MonitorUpdate {
        seq: event.seq,
        at_ms: event.at_ms,
        change,
    })
}

fn diff(before: &MonitorState, after: &MonitorState) -> Vec<Change> {
    let mut changes = Vec::new();
    for (name, host) in &after.hosts {
        if let Some(old) = before.hosts.get(name) {
            let mut old_without_stats = old.clone();
            old_without_stats.stats = host.stats.clone();
            if old_without_stats == *host {
                if old.stats != host.stats {
                    changes.push(Change::Stats {
                        host: name.clone(),
                        stats: Box::new(host.stats.clone()),
                    });
                }
                continue;
            }
        }
        changes.push(Change::Host {
            host: Box::new(host.clone()),
        });
    }
    for name in before
        .hosts
        .keys()
        .filter(|name| !after.hosts.contains_key(*name))
    {
        changes.push(Change::HostRemoved { name: name.clone() });
    }
    if before.notes != after.notes {
        changes.push(Change::Notes {
            notes: after.notes.clone(),
        });
    }
    for (name, queue) in &after.queues {
        if before.queues.get(name) != Some(queue) {
            changes.push(Change::Queue {
                queue: Box::new(queue.clone()),
            });
        }
    }
    for name in before
        .queues
        .keys()
        .filter(|name| !after.queues.contains_key(*name))
    {
        changes.push(Change::QueueRemoved { name: name.clone() });
    }
    for (id, job) in &after.jobs {
        if let Some(old) = before.jobs.get(id) {
            if old == job {
                continue;
            }
            if let Some(progress) = progress_delta(old, job) {
                changes.push(Change::Progress {
                    progress: Box::new(progress),
                });
                continue;
            }
        }
        changes.push(Change::Job {
            job: Box::new(job.clone()),
        });
    }
    for id in before.jobs.keys().filter(|id| !after.jobs.contains_key(id)) {
        changes.push(Change::JobRemoved { job: *id });
    }
    if before.xq_available != after.xq_available {
        changes.push(Change::Xq {
            available: after.xq_available,
        });
    }
    if before.today != after.today {
        changes.push(Change::PublishedToday {
            totals: after.today,
        });
    }
    changes
}

fn progress_delta(before: &MonitorJob, after: &MonitorJob) -> Option<MonitorProgress> {
    let mut previous = before.clone();
    previous.view.frames = after.view.frames;
    previous.view.fps = after.view.fps;
    previous.eta_seconds = after.eta_seconds;
    previous.transfers.clone_from(&after.transfers);
    let mut tasks = Vec::new();
    for (old, new) in previous.tasks.iter_mut().zip(&after.tasks) {
        if old.progress != new.progress {
            tasks.push(TaskProgress {
                task: new.id,
                progress: new.progress.clone(),
            });
            old.progress.clone_from(&new.progress);
        }
    }
    (previous == *after).then(|| MonitorProgress {
        id: after.view.id,
        frames: after.view.frames,
        fps: after.view.fps,
        eta_seconds: after.eta_seconds,
        tasks,
        transfers: after.transfers.clone(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use xdis_core::QueuePolicy;

    #[test]
    fn estimates_allow_queues_to_take_the_slots_an_earlier_queue_frees() {
        let mut publisher = Publisher::default();
        publisher.sample_rate(20.0, 2);
        let mut state = MonitorState::default();
        for name in ["east", "west"] {
            state.hosts.insert(
                name.into(),
                HostView {
                    name: name.into(),
                    online: true,
                    slots: 1,
                    running: 1,
                    ..HostView::default()
                },
            );
        }
        for (name, priority, frames, hosts) in [
            ("docs", 1, 100, Some(vec!["west".to_string()])),
            ("tv", 0, 300, None),
        ] {
            state.queues.insert(
                name.into(),
                QueueView {
                    name: name.into(),
                    policy: QueuePolicy {
                        priority,
                        hosts,
                        ..QueuePolicy::default()
                    },
                    paused: Some(false),
                    slots: 1,
                    open: 1,
                    waiting: 1,
                    done: 0,
                    titles: Vec::new(),
                    remaining_frames: frames,
                    eta_seconds: None,
                    totals: None,
                },
            );
        }
        publisher.update_estimates(&mut state, &BTreeMap::new());
        assert_eq!(state.queues["docs"].eta_seconds, Some(10));
        assert_eq!(state.queues["tv"].eta_seconds, Some(20));

        // The east stops after 5 seconds and has two slots again after 60.
        let plan = BTreeMap::from([("east".into(), vec![(0.0, 1), (5.0, 0), (60.0, 2)])]);
        publisher.update_estimates(&mut state, &plan);
        assert_eq!(state.queues["docs"].eta_seconds, Some(10));
        assert_eq!(state.queues["tv"].eta_seconds, Some(35));
    }
}
