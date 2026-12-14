use std::collections::{BTreeMap, VecDeque};
use std::time::Instant;

use xdis_wire::{AgentStats, MonitorChange, MonitorRecord, MonitorState, MonitorUpdate};

#[derive(Default)]
pub struct Model {
    pub state: MonitorState,
    pub history: BTreeMap<String, VecDeque<u8>>,
    pub log: VecDeque<String>,
    pub last_event: Option<Instant>,
    pub disconnected: Option<String>,
    snapshot_seq: Option<i64>,
    seq: i64,
}

impl Model {
    pub fn apply(&mut self, record: MonitorRecord) {
        match record {
            MonitorRecord::Snapshot { snapshot } => {
                if snapshot.replay_after.is_none() {
                    self.log.clear();
                    self.history.clear();
                }
                self.snapshot_seq = Some(snapshot.seq);
                self.seq = snapshot.replay_after.unwrap_or(snapshot.seq);
                self.state = snapshot.state;
                self.history
                    .retain(|name, _| self.state.hosts.contains_key(name));
                for (name, host) in &self.state.hosts {
                    sample(self.history.entry(name.clone()).or_default(), &host.stats);
                }
                for update in snapshot.recent {
                    self.notice(update);
                }
                self.disconnected = None;
            }
            MonitorRecord::Update { update } => {
                let Some(baseline) = self.snapshot_seq else {
                    return;
                };
                if update.seq <= self.seq {
                    return;
                }
                self.seq = update.seq;
                if update.seq <= baseline || matches!(update.change, MonitorChange::Notice { .. }) {
                    self.notice(*update);
                } else {
                    self.change(update.change);
                }
            }
        }
        self.last_event = Some(Instant::now());
    }

    fn change(&mut self, change: MonitorChange) {
        match change {
            MonitorChange::Queue { queue } => {
                self.state.queues.insert(queue.name.clone(), *queue);
            }
            MonitorChange::QueueRemoved { name } => {
                self.state.queues.remove(&name);
            }
            MonitorChange::Job { job } => {
                self.state.jobs.insert(job.view.id, *job);
            }
            MonitorChange::JobRemoved { job } => {
                self.state.jobs.remove(&job);
            }
            MonitorChange::Progress { progress } => {
                if let Some(job) = self.state.jobs.get_mut(&progress.id) {
                    job.view.frames = progress.frames;
                    job.view.fps = progress.fps;
                    job.eta_seconds = progress.eta_seconds;
                    job.transfers = progress.transfers;
                    for update in progress.tasks {
                        if let Some(task) = job.tasks.iter_mut().find(|task| task.id == update.task)
                        {
                            task.progress = update.progress;
                        }
                    }
                }
            }
            MonitorChange::Host { host } => {
                sample(
                    self.history.entry(host.name.clone()).or_default(),
                    &host.stats,
                );
                self.state.hosts.insert(host.name.clone(), *host);
            }
            MonitorChange::Stats { host, stats } => {
                if let Some(row) = self.state.hosts.get_mut(&host) {
                    sample(self.history.entry(host).or_default(), &stats);
                    row.stats = *stats;
                }
            }
            MonitorChange::Xq { available } => self.state.xq_available = available,
            MonitorChange::PublishedToday { totals } => self.state.today = totals,
            MonitorChange::Notice { .. } => {}
        }
    }

    fn notice(&mut self, update: MonitorUpdate) {
        let MonitorChange::Notice {
            category,
            job,
            body,
        } = update.change
        else {
            return;
        };
        let who = job.map(|id| format!("  #{id}")).unwrap_or_default();
        let host = body
            .get("host")
            .and_then(|v| v.as_str())
            .unwrap_or_default();
        let message = ["message", "error", "state", "direction"]
            .into_iter()
            .find_map(|key| body.get(key).and_then(|v| v.as_str()))
            .unwrap_or_default();
        let path = body
            .get("path")
            .and_then(|v| v.as_str())
            .unwrap_or_default();
        let timestamp = x_term::event::timestamp(update.at_ms.max(0) as u64);
        let time = timestamp.get(11..19).unwrap_or_default();
        self.log.push_back(
            format!("{time}  {category}{who}  {host} {message} {path}")
                .trim_end()
                .to_owned(),
        );
        if self.log.len() > 80 {
            self.log.pop_front();
        }
    }
}

pub(super) fn cpu_busy(stats: &AgentStats) -> Option<u8> {
    let host = stats.host.as_ref()?;
    if host.cpus.is_empty() {
        return None;
    }
    let selected = host
        .allowed
        .iter()
        .filter_map(|&id| host.cpus.get(usize::from(id)));
    let (total, count) = if host.allowed.is_empty() {
        (
            host.cpus.iter().map(|&cpu| usize::from(cpu)).sum(),
            host.cpus.len(),
        )
    } else {
        selected.fold((0, 0), |(total, n), &cpu| (total + usize::from(cpu), n + 1))
    };
    total.checked_div(count).map(|cpu| cpu.min(100) as u8)
}

fn sample(history: &mut VecDeque<u8>, stats: &AgentStats) {
    if let Some(cpu) = cpu_busy(stats) {
        history.push_back(cpu);
        if history.len() > 32 {
            history.pop_front();
        }
    }
}
