//! The coordinator owns dispatch, leases, and the final publish. Agents never open the ledger.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::PathBuf;
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
    mpsc::{self, SyncSender},
};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use x_term::exit;
use xdis_core::{Config, FailureClass, JobState, Schedule, Spec, TaskKind, TaskState};
use xdis_pipeline::{Layout, files};
use xdis_sched::{self as sched, Action, JobStatus, SourceState};
use xdis_store::{
    Artifact, CapabilityFailures, JobRow, SourceRow, Store, TaskRow, Usage, Used, now_ms,
};
use xdis_wire::{
    AgentReply, AgentRequest, FleetReply, FleetRequest, HostChange, HostView, JobView, Lease,
    LeaseReport, LeaseState, Manifest, MuxInput, Progress, VERSION,
};
use xq::ledger::{Job as QueueJob, State as QueueState};
use xs_engine::api::Cancel;

use crate::{
    client::{self, Input},
    host::{self, LEASE_GRACE, Session},
    publish, queue,
    socket::Listener,
    space,
    tasks::{keep_reading, task_for, task_list, with_corrections},
    transfer::{self, Completion, PullFile, PullRequest, Remote, StageFile, StageRequest},
};

pub mod backup;
mod collect;
mod concerns;
mod heat;
pub use concerns::alike;
mod controls;
mod indexes;
mod machines;
mod monitor;
mod neighbours;
mod notifications;
mod peers;
mod pieces;
mod publishing;
mod speeds;
mod usage;

pub(crate) use indexes::install as install_index;
pub(crate) use publishing::Step as PublishStep;

const HEARTBEAT: Duration = Duration::from_secs(6);
const LOOP: Duration = Duration::from_millis(200);
const EVICTION_RETRY: Duration = Duration::from_secs(5);
const PULL_BATCH: usize = 32;

pub struct Options {
    pub database: PathBuf,
    pub socket: PathBuf,
    pub executable: PathBuf,
    pub config: PathBuf,
    pub scratch: PathBuf,
    pub slots: u16,
    pub min_free_mib: u64,
}

struct Client {
    output: SyncSender<FleetReply>,
    job: Option<i64>,
    last: Instant,
    cursor: Option<i64>,
}

enum Staging {
    Preparing,
    Ready,
    Copying { batch: u64, cancel: Cancel },
    Checking(Manifest),
}

struct Stage {
    job: i64,
    progress: Staging,
    /// Another worker that gives the source, and since when it does.
    peer: Option<(neighbours::Peer, Instant)>,
}

struct Eviction {
    key: String,
    generation: u64,
    sent: Instant,
}

struct PendingPull {
    host: usize,
    manifest: Manifest,
    ready: Instant,
    failures: u32,
}

struct PullBatch {
    host: usize,
    collector: Option<usize>,
    cancel: Cancel,
    jobs: BTreeSet<i64>,
    files: usize,
}

struct Coordinator {
    options: Options,
    layout: Layout,
    store: Store,
    config: Config,
    queue: Option<queue::Snapshot>,
    monitor: monitor::Publisher,
    notifications: SyncSender<Value>,
    releases: HashMap<(usize, i64), (u64, Instant)>,
    /// Every machine since the start; one that left keeps its place. See `machines.rs`.
    hosts: Vec<Session>,
    /// The machines in the fleet, as hosts.toml orders them.
    order: Vec<usize>,
    defaults: host::Defaults,
    watch: machines::Watch,
    /// A mistake in hosts.toml or xdis2.toml, which are read again when they change.
    problem: Option<String>,
    /// The ledger goes to another machine.
    leaving: bool,
    here: usize,
    default_mux: usize,
    clients: BTreeMap<u64, Client>,
    staging: HashMap<usize, BTreeMap<String, Stage>>,
    next_stage_batch: u64,
    stage_retry: HashMap<(usize, String), Instant>,
    /// Workers that could not copy from another one, by names, until then.
    no_peer: HashMap<(String, String), Instant>,
    /// Indexes on their way to a host, and every host and source that had its attempt.
    index_copies: BTreeMap<(usize, String), Cancel>,
    copied_indexes: BTreeSet<(usize, String)>,
    evicting: HashMap<usize, Eviction>,
    eviction_check: HashMap<usize, Instant>,
    pulling: BTreeSet<Lease>,
    pull_batches: BTreeMap<u64, PullBatch>,
    next_pull_batch: u64,
    pending: BTreeMap<Lease, PendingPull>,
    imports: BTreeMap<Lease, collect::PendingImport>,
    publishing: BTreeMap<i64, publishing::Publishing>,
    /// Jobs whose file does not fit on its disk, and when to try again.
    no_space: BTreeMap<i64, Instant>,
    progress: BTreeMap<Lease, Progress>,
    reservations: Vec<(usize, Instant, u64)>,
    cancellations: BTreeSet<(usize, u64, Lease)>,
    served: BTreeMap<String, u64>,
    next_file_host: usize,
    transfer: SyncSender<Completion>,
    /// Pieces of sources for hosts that take them (G27), by encode task.
    pieces: BTreeMap<i64, pieces::Piece>,
    piece_retry: HashMap<usize, Instant>,
    speeds: speeds::Speeds,
    /// Why hosts that accept work have free slots, by name.
    idle: BTreeMap<String, String>,
    daily: backup::Daily,
    concerns: concerns::Concerns,
    /// Jobs that come out much larger than their title's others, and how many times.
    oversize: BTreeMap<i64, f64>,
    meter: usage::Meter,
}

/// Whether it is time to do again what was done `every` so often.
/// Stands among the tools for the coordinator's own machine. A job that takes its picture from a
/// published file has nothing for the others, so they do not get its source.
const HERE: &str = "the published file";

fn on_tick(next: &mut Option<Instant>, every: Duration) -> bool {
    let due = next.is_none_or(|next| Instant::now() >= next);
    if due {
        *next = Some(Instant::now() + every);
    }
    due
}

pub fn run(options: Options) -> Result<()> {
    let listener = Listener::bind(&options.socket)?;
    let _ledger_lock = crate::socket::lock_ledger(&options.database)?;
    let config = Config::load(&options.config)?;
    let mut store = Store::open_with(
        backup::backups(&config, &options.database),
        &options.database,
    )?;
    let layout = Layout::new(&options.scratch);
    let state_dir = options
        .socket
        .parent()
        .context("socket has no parent directory")?;
    let defaults = host::Defaults {
        ssh: state_dir.join("xdis2-ssh"),
        scratch: options.scratch.clone(),
        slots: options.slots,
        floor: options.min_free_mib,
    };
    let watch = machines::Watch::new(&options.config);
    let mut targets = host::load_targets(&defaults)?;
    for target in &mut targets {
        target.follow_clock(&target.time(None));
    }
    let here = targets
        .iter()
        .position(|host| host.remote.is_none())
        .expect("load_targets supplies a local agent");
    for host in &targets {
        store.ensure_host(&host.defaults)?;
    }
    for intent in store.intents()? {
        if let Err(error) = publish::recover(&mut store, intent.job) {
            store.set_job_state(intent.job, JobState::Failed, Some(&error))?;
        }
    }
    let (client_tx, clients) = mpsc::sync_channel(256);
    let (agent_tx, agents) = mpsc::sync_channel(512);
    let (transfer, transfers) = mpsc::sync_channel(128);
    let default_mux = if let Some(host) = &config.fleet.mux_host {
        targets
            .iter()
            .position(|target| &target.defaults.name == host)
            .with_context(|| format!("mux host {host} is not an xdis host in hosts.toml"))?
    } else {
        here
    };
    let departing = machines::departing(&mut store, &targets, &defaults)?;
    let mut hosts: Vec<_> = targets.into_iter().map(Session::new).collect();
    hosts.extend(departing);
    let order = (0..hosts.len())
        .filter(|&index| hosts[index].present())
        .collect();
    let queues = queue::watch(options.database.clone());
    let mut coordinator = Coordinator {
        options,
        layout,
        store,
        config,
        queue: None,
        monitor: monitor::Publisher::default(),
        notifications: notifications::start()?,
        releases: HashMap::new(),
        hosts,
        order,
        defaults,
        watch,
        problem: None,
        leaving: false,
        here,
        default_mux,
        clients: BTreeMap::new(),
        staging: HashMap::new(),
        next_stage_batch: 0,
        stage_retry: HashMap::new(),
        no_peer: HashMap::new(),
        index_copies: BTreeMap::new(),
        copied_indexes: BTreeSet::new(),
        evicting: HashMap::new(),
        eviction_check: HashMap::new(),
        pulling: BTreeSet::new(),
        pull_batches: BTreeMap::new(),
        next_pull_batch: 0,
        pending: BTreeMap::new(),
        imports: BTreeMap::new(),
        publishing: BTreeMap::new(),
        no_space: BTreeMap::new(),
        progress: BTreeMap::new(),
        reservations: Vec::new(),
        cancellations: BTreeSet::new(),
        served: BTreeMap::new(),
        next_file_host: 0,
        transfer,
        pieces: BTreeMap::new(),
        piece_retry: HashMap::new(),
        speeds: speeds::Speeds::default(),
        idle: BTreeMap::new(),
        daily: backup::Daily::default(),
        concerns: concerns::Concerns::default(),
        oversize: BTreeMap::new(),
        meter: usage::Meter::default(),
    };
    coordinator.note_file_settings()?;
    coordinator.recover_returned()?;
    coordinator.load_pieces()?;
    coordinator.forget_removed_hosts()?;
    let signals = Arc::new(AtomicUsize::new(0));
    let mut signal_rx = signal_hook::iterator::Signals::new([
        signal_hook::consts::SIGTERM,
        signal_hook::consts::SIGINT,
    ])?;
    let signal_handle = signal_rx.handle();
    let count = signals.clone();
    let reader = std::thread::spawn(move || {
        for _ in signal_rx.forever() {
            count.fetch_add(1, Ordering::SeqCst);
        }
    });
    let result = (|| -> Result<()> {
        let mut id = 0;
        let mut last_status = Instant::now();
        let mut accounted = Instant::now();
        let mut draining = None;
        let mut force = false;
        loop {
            let signal = signals.load(Ordering::SeqCst);
            if (signal > 0 || coordinator.leaving) && draining.is_none() {
                coordinator.drain_clients();
                draining = Some(Instant::now());
            }
            if signal > 1 && !force {
                coordinator.cancel_all();
                force = true;
            }
            if draining.is_some_and(|since| since.elapsed() >= Duration::from_secs(3)) {
                break;
            }
            if draining.is_none() {
                // Accept a bounded number per pass so a busy socket doesn't starve agent replies.
                for _ in 0..32 {
                    let Some(connection) = listener.accept()? else {
                        break;
                    };
                    id += 1;
                    // Only this client is lost, for example one that has hung up already.
                    if let Err(error) = client::attach(id, connection, client_tx.clone()) {
                        eprintln!("xdis2: a client could not connect: {error}");
                    }
                }
            }
            for message in clients.try_iter().take(64) {
                coordinator.client(message, draining.is_some());
            }
            for message in agents.try_iter().take(256) {
                coordinator.agent(message)?;
            }
            for completion in transfers.try_iter().take(32) {
                coordinator.transferred(completion)?;
            }
            if draining.is_none() {
                coordinator.tick_hosts(&agent_tx)?;
                coordinator.tick_controls()?;
                coordinator.tick_machines()?;
                coordinator.tick_backup()?;
                coordinator.tick_concerns()?;
                coordinator.tick_usage()?;
                for snapshot in queues.try_iter().take(4) {
                    coordinator.update_queues(snapshot)?;
                }
                coordinator.release_scratch()?;
                let now = Instant::now();
                coordinator.account(now.duration_since(accounted).as_millis() as u64)?;
                accounted = now;
                coordinator.dispatch()?;
            }
            if last_status.elapsed() >= Duration::from_millis(500) {
                if draining.is_none() {
                    coordinator.check_host_outages()?;
                }
                coordinator.report_clients()?;
                coordinator.refresh_monitor()?;
                last_status = Instant::now();
            }
            coordinator.send_monitor_updates()?;
            std::thread::sleep(LOOP);
        }
        Ok(())
    })();
    signal_handle.close();
    let _ = reader.join();
    for stage in coordinator.staging.values().flat_map(BTreeMap::values) {
        if let Staging::Copying { cancel, .. } = &stage.progress {
            cancel.cancel();
        }
    }
    for transfer in coordinator.pull_batches.values() {
        transfer.cancel.cancel();
    }
    for cancel in coordinator.index_copies.values() {
        cancel.cancel();
    }
    for piece in coordinator.pieces.values() {
        if let pieces::Progress::Cutting(cancel) = &piece.progress {
            cancel.cancel();
        }
    }
    coordinator.settle_publishes(&transfers);
    result
}

fn host_error(reply: impl ToString) -> FleetReply {
    FleetReply::Error {
        code: exit::PARTIAL as u8,
        message: reply.to_string(),
    }
}

fn finished(job: i64, code: i32, message: impl Into<String>) -> FleetReply {
    FleetReply::Finished {
        job,
        code: code as u8,
        message: message.into(),
    }
}

impl Coordinator {
    /// Every host the ledger knows, including those no longer in hosts.toml: a result that
    /// came back before the coordinator stopped is checked wherever it was made.
    fn recover_returned(&mut self) -> Result<()> {
        let names = self.store.hosts()?.into_iter().map(|host| host.name);
        for name in names {
            for task in self
                .store
                .active_on(&name)?
                .into_iter()
                .filter(|task| task.state == TaskState::Returned)
            {
                if task.kind == TaskKind::Index {
                    self.verify(task, None)?;
                } else if let Some(artifact) = self.store.artifact(task.id)?
                    && files::hash_file(&artifact.path)
                        .is_ok_and(|(size, hash)| (size, hash) == (artifact.size, artifact.xxh3))
                {
                    self.verify(task, None)?;
                } else {
                    self.store.release(task.id, task.epoch)?;
                }
            }
        }
        Ok(())
    }
    /// Gives back what hosts that left hosts.toml while no coordinator ran still hold in the
    /// ledger. Nothing else would: only hosts in the fleet have sessions whose leases expire.
    fn forget_removed_hosts(&mut self) -> Result<()> {
        let known: Vec<String> = self
            .order
            .iter()
            .map(|&index| self.name(index).to_owned())
            .collect();
        self.forget(&known, "is no longer in hosts.toml")?;
        Ok(())
    }

    /// Hands back the work of every host that is not `known`, and says so. `why` is what the
    /// messages say of such a host.
    fn forget(&mut self, known: &[String], why: &str) -> Result<Vec<String>> {
        let mux = self.name(self.default_mux).to_owned();
        let coordinator = self.name(self.here).to_owned();
        let mut messages = Vec::new();
        for host in self.store.forget_hosts(known, &mux, &coordinator)? {
            let name = &host.name;
            let message = match host.released {
                0 => format!("{name} {why}; work meant for it goes elsewhere"),
                n => format!("{name} {why}; its {n} unfinished tasks go elsewhere"),
            };
            eprintln!("xdis2: {message}");
            self.store
                .event("log", None, &json!({"host": name, "message": message}))?;
            messages.push(message);
            for (job, count) in host.lost {
                let message = format!(
                    "job {job}: {count} checked results were kept on {name}, which {why}; they \
                     will be made again"
                );
                eprintln!("xdis2: {message}");
                self.store
                    .event("log", Some(job), &json!({"host": name, "message": message}))?;
                messages.push(message);
            }
        }
        Ok(messages)
    }

    fn send(&mut self, id: u64, reply: FleetReply) {
        if self
            .clients
            .get(&id)
            .is_some_and(|client| client.output.try_send(reply).is_err())
        {
            self.clients.remove(&id);
        }
    }

    fn client(&mut self, input: Input, draining: bool) {
        match input {
            Input::Connected(id, output) => {
                self.clients.insert(
                    id,
                    Client {
                        output,
                        job: None,
                        last: Instant::now(),
                        cursor: None,
                    },
                );
            }
            Input::Closed(id) => {
                self.clients.remove(&id);
            }
            Input::Request(id, request) => {
                if !self.clients.contains_key(&id) {
                    return;
                }
                let result = self.request(id, request, draining);
                match result {
                    Ok(Some(reply)) => self.send(id, reply),
                    Ok(None) => {}
                    Err(error) => self.send(id, host_error(format!("{error:#}"))),
                }
            }
        }
    }

    fn request(
        &mut self,
        id: u64,
        request: FleetRequest,
        draining: bool,
    ) -> Result<Option<FleetReply>> {
        let reply = match request {
            FleetRequest::Hello { .. } => host_error("session already initialized"),
            FleetRequest::Snapshot => self.snapshot()?,
            FleetRequest::Subscribe { since } => self.subscribe(id, since)?,
            FleetRequest::Attach { job } if draining => {
                finished(job, exit::INTERRUPTED, "fleet is draining")
            }
            FleetRequest::Attach { job } => self.attach(id, job)?,
            FleetRequest::Heartbeat { job } => {
                if let Some(client) = self.clients.get_mut(&id)
                    && client.job == Some(job)
                {
                    client.last = Instant::now();
                }
                return Ok(None);
            }
            FleetRequest::Change {
                hosts,
                change,
                now,
                until_ms,
                source,
            } => FleetReply::Changed {
                hosts: self.change(&hosts, &change, now, until_ms, &source)?,
            },
            FleetRequest::HandOver => {
                self.leaving = true;
                FleetReply::Done {
                    messages: vec!["the coordinator stops; running tasks go on".into()],
                }
            }
            FleetRequest::Reload => FleetReply::Done {
                messages: self.reload()??,
            },
            FleetRequest::Reconnect { hosts, build } => FleetReply::Done {
                messages: self.reconnect_updated(&hosts, build.as_deref())?,
            },
            FleetRequest::Remove {
                host,
                now,
                keep_files,
            } => FleetReply::Done {
                messages: self.remove_machine(&host, now, keep_files)?,
            },
            FleetRequest::SetSlots { host, slots } => self.change_one(
                host,
                HostChange {
                    slots: Some(slots),
                    ..HostChange::default()
                },
            )?,
            FleetRequest::SetHost { host, drain } => self.change_one(
                host,
                HostChange {
                    draining: Some(drain),
                    ..HostChange::default()
                },
            )?,
            FleetRequest::SetStaging { host, pieces } => self.change_one(
                host,
                HostChange {
                    pieces: Some(pieces),
                    ..HostChange::default()
                },
            )?,
            FleetRequest::Reset { host } => self.change_one(
                host,
                HostChange {
                    reset: true,
                    ..HostChange::default()
                },
            )?,
            FleetRequest::Stop { job } => {
                let row = self.store.job(job)?;
                if row.state.is_final() {
                    return Ok(Some(host_error("job already ended")));
                }
                if self.committing(job) {
                    // Too late to stop. The job's own client hears the outcome in a moment.
                    if self.clients.get(&id).is_some_and(|c| c.job == Some(job)) {
                        return Ok(None);
                    }
                    return Ok(Some(host_error("job is being published")));
                }
                self.cancel_publish(job);
                if row.state != JobState::Stopped {
                    self.store
                        .set_job_state(job, JobState::Stopped, Some("stopped"))?;
                }
                FleetReply::Updated
            }
        };
        Ok(Some(reply))
    }

    fn require_host(&self, name: &str) -> Result<usize> {
        self.order
            .iter()
            .copied()
            .find(|&index| self.name(index) == name)
            .with_context(|| format!("unknown fleet host {name}"))
    }

    /// A change from a client that is older than `FleetRequest::Change`.
    fn change_one(&mut self, host: String, change: HostChange) -> Result<FleetReply> {
        self.change(&[host], &change, false, None, "command")?;
        Ok(FleetReply::Updated)
    }

    fn attach(&mut self, id: u64, job: i64) -> Result<FleetReply> {
        let row = match self.store.job(job) {
            Ok(row) => row,
            Err(xdis_store::Error::NotFound(..)) => {
                return Ok(finished(job, exit::NO_INPUT, format!("no job {job}")));
            }
            Err(error) => return Err(error.into()),
        };
        if row.state == JobState::Published {
            let correct_size = row.published_size.is_some_and(|size| {
                std::fs::metadata(&row.spec.output).is_ok_and(|meta| meta.len() == size)
            });
            if !correct_size {
                return Ok(finished(
                    job,
                    exit::PARTIAL,
                    "the published output is missing or changed",
                ));
            }
            return Ok(FleetReply::Published {
                job,
                path: row.spec.output,
            });
        }
        if row.state == JobState::Withdrawn {
            return Ok(finished(job, exit::REFUSED, "job was withdrawn"));
        }
        if self.store.submission_pending(job)? {
            return Ok(finished(
                job,
                exit::TEMP_FAIL,
                "waiting for xq to confirm submission",
            ));
        }
        // While it is being published, the file at the output may be this job's own.
        let committing = self.committing(job);
        if !committing && let Err(error) = publish::source_unchanged(&row.spec) {
            return Ok(finished(job, exit::PARTIAL, error));
        }
        // A job that replaces a file is checked against it when it has a new one to put there.
        let replaces = self.store.replaced(job)?.is_some();
        if !committing && !replaces && row.spec.output.exists() {
            return Ok(finished(
                job,
                exit::REFUSED,
                format!(
                    "{} exists; xdis2 never replaces a file",
                    row.spec.output.display()
                ),
            ));
        }
        self.ensure_tasks(&row)?;
        if let Some(index) = self.mux_index(job)?
            && index != self.here
            && self.hosts[index]
                .facts
                .as_ref()
                .is_some_and(|facts| !facts.remote_mux)
        {
            return Ok(finished(
                job,
                exit::TEMP_FAIL,
                format!(
                    "mux host {} needs an agent with artifact collection support",
                    self.hosts[index].target.defaults.name
                ),
            ));
        }
        if matches!(row.state, JobState::Failed | JobState::Stopped) {
            self.store.retry_failed_tasks(job, &row.spec.source_key())?;
        }
        if !matches!(row.state, JobState::Open | JobState::Muxing) {
            self.store.set_job_state(job, JobState::Open, None)?;
        }
        let client = self.clients.get_mut(&id).expect("known client");
        client.job = Some(job);
        client.last = Instant::now();
        Ok(FleetReply::Status {
            job: self.job_view(&self.store.job(job)?)?,
        })
    }

    fn ensure_tasks(&mut self, job: &JobRow) -> Result<()> {
        // The published file is here, and an older agent would leave out the look, the crop or
        // the Dolby Vision.
        let decision = &job.spec.decision;
        let styled = decision.subtitles.iter().any(|track| track.look.is_some());
        let changed = styled || decision.crop.is_some() || decision.dovi.is_some();
        let mux = if changed || job.spec.reuse.is_some() {
            self.here
        } else {
            self.default_mux
        };
        self.store.choose_mux_host(
            job.id,
            &self.hosts[mux].target.defaults.name,
            &self.hosts[self.here].target.defaults.name,
        )?;
        self.store.ensure_tasks(
            job.id,
            &task_list(&job.spec)
                .into_iter()
                .map(|(task, _)| task)
                .filter(|task| task.kind != TaskKind::Index)
                .collect::<Vec<_>>(),
        )?;
        Ok(())
    }

    fn drain_clients(&mut self) {
        let attached: Vec<_> = self
            .clients
            .iter()
            .filter_map(|(&id, client)| client.job.map(|job| (id, job)))
            .collect();
        for (id, job) in attached {
            self.send(
                id,
                finished(
                    job,
                    exit::INTERRUPTED,
                    "fleet is draining; in-flight work can reattach",
                ),
            );
            if let Some(client) = self.clients.get_mut(&id) {
                client.job = None;
            }
        }
    }

    fn cancel_all(&self) {
        for host in &self.hosts {
            if let Ok(tasks) = self.store.active_on(&host.target.defaults.name) {
                for task in tasks {
                    let _ = host.send(AgentRequest::Cancel {
                        lease: lease_of(&task),
                    });
                }
            }
        }
    }

    fn tick_hosts(&mut self, agents: &SyncSender<host::Message>) -> Result<()> {
        for (index, host) in self.hosts.iter_mut().enumerate() {
            if matches!(host.stay, host::Stay::Gone) {
                continue;
            }
            let was_online = host.facts.is_some();
            host.tick(
                index,
                &self.options.executable,
                &self.options.config,
                agents,
            );
            if was_online && host.facts.is_none() {
                self.store.event(
                    "host",
                    None,
                    &json!({"host":host.target.defaults.name,"online":false}),
                )?;
            }
            if host
                .disconnected
                .is_some_and(|since| since.elapsed() >= LEASE_GRACE)
            {
                // A handshake may still be hashing a large runtime after a coordinator restart.
                if host.generation <= 1
                    && host
                        .disconnected
                        .is_some_and(|since| since.elapsed() < Duration::from_secs(60))
                {
                    continue;
                }
                self.pending.retain(|_, pending| pending.host != index);
                for task in self.store.active_on(&host.target.defaults.name)? {
                    let lease = lease_of(&task);
                    if !self.pulling.contains(&lease) && !self.imports.contains_key(&lease) {
                        self.progress.remove(&lease);
                        self.store.release(task.id, task.epoch)?;
                    }
                }
            }
        }
        self.staging.retain(|index, stages| {
            if self.hosts[*index].facts.is_some() {
                true
            } else {
                for stage in stages.values() {
                    if let Staging::Copying { cancel, .. } = &stage.progress {
                        cancel.cancel();
                    }
                }
                false
            }
        });
        Ok(())
    }

    fn agent(&mut self, msg: host::Message) -> Result<()> {
        let index = msg.host;
        if self.hosts[index].generation != msg.generation {
            return Ok(());
        }
        let reply = match msg.reply {
            Ok(reply) => reply,
            Err(error) => {
                self.hosts[index].lose(error);
                return Ok(());
            }
        };
        match reply {
            AgentReply::Hello {
                version,
                facts,
                leases,
            } => {
                if version != VERSION {
                    self.hosts[index].lose(format!("agent protocol {version}, expected {VERSION}"));
                    return Ok(());
                }
                if let Err(error) = self.hosts[index].hello(facts.clone()) {
                    self.hosts[index].lose(error.to_string());
                    return Ok(());
                }
                self.store
                    .host_facts(&facts.host, &serde_json::to_value(&facts)?)?;
                self.follow_clock(index)?;
                if let Err(error) = self.send_limits(index) {
                    self.hosts[index].lose(error.to_string());
                    return Ok(());
                }
                let commands: Vec<_> = self
                    .config
                    .sensors
                    .iter()
                    .filter(|sensor| sensor.host == facts.host)
                    .map(|sensor| sensor.command.clone())
                    .collect();
                if !commands.is_empty() {
                    if facts.sensors {
                        if let Err(error) =
                            self.hosts[index].send(AgentRequest::SetSensors { commands })
                        {
                            self.hosts[index].lose(error.to_string());
                            return Ok(());
                        }
                    } else {
                        self.store.event("log", None, &json!({"host":facts.host,"message":"custom sensors require an updated agent"}))?;
                    }
                }
                if let Some(notice) = self.store.host_online(&facts.host)? {
                    notifications::send(&self.notifications, notice);
                }
                self.store
                    .event("host", None, &json!({"host":facts.host,"online":true}))?;
                self.reconcile(index, leases)?;
                // It may have been paused or resumed while it was away.
                self.sync_pause(index)?;
            }
            AgentReply::Pong { sequence } => self.hosts[index].pong(sequence),
            AgentReply::Stats { stats } => {
                self.hosts[index].stats = stats;
                self.follow_clock(index)?;
            }
            AgentReply::Started { lease } => self.record(index, lease, LeaseState::Running)?,
            AgentReply::Done { lease, manifest } => {
                self.record(index, lease, LeaseState::Done { manifest })?
            }
            AgentReply::Failed {
                lease,
                class,
                message,
            } => self.record(index, lease, LeaseState::Failed { class, message })?,
            AgentReply::Cancelled { lease } => self.record(index, lease, LeaseState::Cancelled)?,
            AgentReply::Refused { lease, message } => {
                if let Some(task) = self.current(index, lease)?
                    && task.state == TaskState::Leased
                {
                    self.store.release(task.id, task.epoch)?;
                    self.unlease_piece(task.id);
                    self.store
                        .event("log", Some(task.job), &json!({"message":message}))?;
                }
            }
            AgentReply::Progress {
                lease,
                mut progress,
            } => {
                if self.hosts[index].paused {
                    progress.fps = 0.0;
                }
                if self.current(index, lease)?.is_some() && progress.fps.is_finite() {
                    self.progress.insert(lease, progress);
                }
            }
            AgentReply::SourceReady { key, error } => self.source_ready(index, &key, error)?,
            AgentReply::SourceChecked { key, error } => self.source_checked(index, &key, error)?,
            AgentReply::SourceEvicted { key, error } => self.source_evicted(index, &key, error)?,
            AgentReply::PieceReady { key, chunk, error } => {
                self.piece_ready(index, &key, chunk, error)?
            }
            AgentReply::PieceChecked { key, chunk, error } => {
                self.piece_checked(index, &key, chunk, error)?
            }
            AgentReply::PieceDropped { error, .. } => {
                if let Some(message) = error {
                    self.store.event(
                        "log",
                        None,
                        &json!({"host":self.hosts[index].target.defaults.name,"message":message}),
                    )?;
                }
            }
            AgentReply::Collected { lease, error } => self.collected(index, lease, error)?,
            AgentReply::CollectionBusy { lease } => self.collection_busy(index, lease),
            AgentReply::Cleaned { bytes, error } => self.cleaned(index, bytes, error)?,
            AgentReply::Error { message } => {
                self.store.event(
                    "log",
                    None,
                    &json!({"host":self.hosts[index].target.defaults.name,"message":message}),
                )?;
            }
            AgentReply::LimitsSet {
                cpus,
                lagging,
                share,
            } => {
                self.hosts[index].share = share;
                self.limits_set(index, cpus.as_deref(), lagging)?
            }
            AgentReply::LimitsRejected { message } => self.limits_rejected(index, &message)?,
            AgentReply::Released { job } => {
                self.releases.remove(&(index, job));
                self.store
                    .did_release_scratch(job, &self.hosts[index].target.defaults.name)?;
            }
            AgentReply::ControlAccepted { .. } | AgentReply::SensorsSet => {}
        }
        Ok(())
    }

    fn reconcile(&mut self, index: usize, reports: Vec<LeaseReport>) -> Result<()> {
        let known: BTreeSet<_> = reports.iter().map(|report| report.lease).collect();
        for task in self
            .store
            .active_on(&self.hosts[index].target.defaults.name)?
        {
            let lease = lease_of(&task);
            if !known.contains(&lease)
                && !self.pulling.contains(&lease)
                && !self.pending.contains_key(&lease)
                && !self.imports.contains_key(&lease)
            {
                self.store.release(task.id, task.epoch)?;
            }
        }
        for report in reports {
            self.record(index, report.lease, report.state)?;
        }
        Ok(())
    }

    fn current(&self, index: usize, lease: Lease) -> Result<Option<TaskRow>> {
        let task = match self.store.task(lease.task) {
            Ok(task) => task,
            Err(xdis_store::Error::NotFound(..)) => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        Ok((task.job == lease.job
            && task.epoch == lease.epoch
            && task.host.as_deref() == Some(self.hosts[index].target.defaults.name.as_str())
            && matches!(
                task.state,
                TaskState::Leased | TaskState::Running | TaskState::Returned
            ))
        .then_some(task))
    }

    fn record(&mut self, index: usize, lease: Lease, outcome: LeaseState) -> Result<()> {
        let Some(task) = self.current(index, lease)? else {
            if outcome == LeaseState::Running {
                let _ = self.hosts[index].send(AgentRequest::Cancel { lease });
            }
            return Ok(());
        };
        if matches!(outcome, LeaseState::Running | LeaseState::Done { .. })
            && task.state == TaskState::Leased
        {
            self.store.started(task.id, task.epoch)?;
        }
        match outcome {
            LeaseState::Running => {}
            LeaseState::Done { manifest: None } if task.kind == TaskKind::Index => {
                self.verify(task, None)?
            }
            LeaseState::Done {
                manifest: Some(manifest),
            } if task.kind != TaskKind::Index => {
                if self.store.job(task.job)?.state == JobState::Withdrawn {
                    self.store.release(task.id, task.epoch)?;
                } else if !self.pulling.contains(&lease) && !self.imports.contains_key(&lease) {
                    self.pending.entry(lease).or_insert(PendingPull {
                        host: index,
                        manifest,
                        ready: Instant::now() + LOOP,
                        failures: 0,
                    });
                }
            }
            LeaseState::Done { .. } => self.failure(
                &task,
                FailureClass::Deterministic,
                "agent returned the wrong kind of artifact",
            )?,
            LeaseState::Failed { class, message } => {
                if !self.piece_failed(&task, class, &message)? {
                    self.failure(&task, class, &message)?
                }
            }
            LeaseState::Cancelled => {
                self.progress.remove(&lease);
                self.store.release(task.id, task.epoch)?;
            }
        }
        Ok(())
    }

    fn failure(&mut self, task: &TaskRow, class: FailureClass, message: &str) -> Result<()> {
        self.progress.remove(&lease_of(task));
        if class == FailureClass::Capability {
            self.store.reject_capability(task.id, task.epoch, message)?;
        } else {
            let state = self.store.failed(task.id, task.epoch, class, message)?;
            if state == TaskState::Failed && task.kind != TaskKind::Index {
                let job = self.store.job(task.job)?;
                if matches!(job.state, JobState::Open | JobState::Muxing) {
                    self.store
                        .set_job_state(task.job, JobState::Failed, Some(message))?;
                }
            }
        }
        self.store.event(
            "task",
            Some(task.job),
            &json!({"task":task.id,"failure":class,"message":message}),
        )?;
        if let Some(host) = &task.host {
            self.note_failure(host, message)?;
        }
        Ok(())
    }

    fn verify(&mut self, task: TaskRow, manifest: Option<Manifest>) -> Result<()> {
        let artifact = manifest.map(|m| Artifact {
            host: self.hosts[self.here].target.defaults.name.clone(),
            path: m.path,
            size: m.size,
            xxh3: m.xxh3,
        });
        self.verify_artifact(task, artifact)
    }

    fn verify_artifact(&mut self, task: TaskRow, artifact: Option<Artifact>) -> Result<()> {
        if self.store.task(task.id)?.state == TaskState::Returned {
            self.store.verified(task.id, task.epoch)?;
        } else {
            self.store
                .return_verified(task.id, task.epoch, artifact.as_ref())?;
        }
        self.progress.remove(&lease_of(&task));
        if task.kind == TaskKind::Subs {
            let spec = self.store.job(task.job)?.spec;
            keep_reading(&self.store, &self.layout, task.job, &spec, task.ordinal);
        }
        self.store.event(
            "task",
            Some(task.job),
            &json!({"task":task.id,"host":task.host,"state":"verified"}),
        )?;
        if let Some(host) = &task.host {
            self.note_success(host)?;
        }
        if task.kind == TaskKind::Encode {
            self.judge_size(task.job)?;
        }
        if task.kind == TaskKind::Mux {
            let job = self.store.job(task.job)?;
            if job.state == JobState::Muxing {
                self.publish_mux(&job)?;
            }
        }
        Ok(())
    }

    fn stage_mut(&mut self, host: usize, key: &str) -> Option<&mut Stage> {
        self.staging.get_mut(&host)?.get_mut(key)
    }

    fn remove_stage(&mut self, host: usize, key: &str) -> Option<Stage> {
        let stages = self.staging.get_mut(&host)?;
        let stage = stages.remove(key);
        if stages.is_empty() {
            self.staging.remove(&host);
        }
        stage
    }

    fn source_ready(&mut self, index: usize, key: &str, error: Option<String>) -> Result<()> {
        let Some(stage) = self.stage_mut(index, key) else {
            return Ok(());
        };
        if !matches!(stage.progress, Staging::Preparing) {
            return Ok(());
        }
        if let Some(error) = error {
            return self.stage_failed(index, key, error);
        }
        stage.progress = Staging::Ready;
        Ok(())
    }

    fn start_stages(&mut self) -> Result<()> {
        let mut abandoned = Vec::new();
        for (&host, stages) in &self.staging {
            for (key, stage) in stages {
                if !matches!(stage.progress, Staging::Preparing | Staging::Ready) {
                    continue;
                }
                let job = self.store.job(stage.job)?;
                let allow = !self.group_paused(&job.queue)
                    && match job.state {
                        JobState::Open | JobState::Muxing => true,
                        JobState::Added | JobState::Preparing | JobState::Ready => {
                            self.xq_job(&job).is_some_and(|j| {
                                matches!(j.state, QueueState::Running | QueueState::Queued)
                            })
                        }
                        _ => false,
                    };
                if !allow {
                    abandoned.push((host, key.clone()));
                }
            }
        }
        for (host, key) in abandoned {
            self.remove_stage(host, &key);
        }
        let sources = self.peer_sources()?;
        for (&index, stages) in &mut self.staging {
            if stages
                .values()
                .any(|stage| !matches!(stage.progress, Staging::Ready))
            {
                continue;
            }
            let host = &self.hosts[index];
            let Some(facts) = &host.facts else {
                continue;
            };
            let layout = Layout {
                root: facts.scratch_root.clone(),
            };
            let mut files = Vec::new();
            let mut paths = BTreeSet::new();
            let mut from_peer = None;
            for (key, stage) in stages.iter() {
                let from = self.store.job(stage.job)?.spec.source;
                match sources.get(&(index, key.clone())) {
                    // It comes once to the first of them, and from there to this one.
                    Some(neighbours::Source::Soon) => continue,
                    Some(neighbours::Source::Peer(peer)) if files.is_empty() => {
                        from_peer = Some(peer.clone());
                    }
                    Some(neighbours::Source::Peer(_)) => continue,
                    None if from_peer.is_some() => continue,
                    None => {}
                }
                // Different revisions of one pathname cannot share a relative upload.
                if !paths.insert(from.clone()) {
                    continue;
                }
                files.push(StageFile {
                    job: stage.job,
                    key: key.clone(),
                    from,
                    to: layout.source_dir(key).join("source.mkv"),
                });
            }
            if files.is_empty() {
                continue;
            }
            let uploads = (files.len() > 1).then(|| layout.source_uploads());
            let keys: Vec<_> = files.iter().map(|file| file.key.clone()).collect();
            self.next_stage_batch += 1;
            let batch = self.next_stage_batch;
            let cancel = transfer::stage(
                StageRequest {
                    host: index,
                    batch,
                    files,
                    uploads,
                    remote: host
                        .target
                        .remote()
                        .context("local sources should be read in place")?,
                    peer: from_peer.is_some(),
                },
                self.transfer.clone(),
            );
            for key in keys {
                let stage = stages.get_mut(&key).expect("staging entry");
                stage.peer = from_peer.clone().map(|peer| (peer, Instant::now()));
                stage.progress = Staging::Copying {
                    batch,
                    cancel: cancel.clone(),
                };
            }
        }
        Ok(())
    }

    fn source_checked(&mut self, index: usize, key: &str, error: Option<String>) -> Result<()> {
        if !self
            .stage_mut(index, key)
            .is_some_and(|stage| matches!(stage.progress, Staging::Checking(_)))
        {
            return Ok(());
        }
        let peer = self.stage_mut(index, key).and_then(|s| s.peer.clone());
        if let Some(error) = error {
            let Some((peer, _)) = peer else {
                return self.stage_failed(index, key, error);
            };
            self.no_peer.insert(
                (self.name(index).to_owned(), peer.host.clone()),
                Instant::now() + neighbours::AGAIN,
            );
            let error = format!("from {}: {error}", peer.host);
            return self.stage_failed(index, key, error);
        }
        let stage = self.remove_stage(index, key).expect("staging entry");
        let Staging::Checking(manifest) = stage.progress else {
            unreachable!()
        };
        if let Some((peer, since)) = peer {
            let millis = since.elapsed().as_millis();
            let from = Some(peer.host.as_str());
            self.transfer_event(stage.job, index, "push", manifest.size, millis, 1, from)?;
        }
        self.store
            .cache_source(&self.hosts[index].target.defaults.name, key, &manifest.path)?;
        Ok(())
    }

    fn stage_failed(&mut self, index: usize, key: &str, message: String) -> Result<()> {
        if let Some(stage) = self.remove_stage(index, key) {
            self.stage_retry.insert(
                (index, key.to_owned()),
                Instant::now() + Duration::from_secs(5),
            );
            self.store.event(
                "transfer",
                Some(stage.job),
                &json!({"host":self.hosts[index].target.defaults.name,"direction":"push","error":message}),
            )?;
        }
        Ok(())
    }

    fn transferred(&mut self, completion: Completion) -> Result<()> {
        match completion {
            Completion::Stage {
                host,
                batch,
                files,
                millis,
            } => {
                let batch_files = files.len();
                for transfer::Staged { job, key, result } in files {
                    if !self.stage_mut(host, &key).is_some_and(|stage| {
                        stage.job == job && matches!(stage.progress, Staging::Copying { batch: expected, .. } if expected == batch)
                    }) {
                        continue;
                    }
                    match result {
                        Ok((manifest, uploaded)) => {
                            let peer = self.stage_mut(host, &key).and_then(|s| s.peer.clone());
                            if peer.is_none() {
                                self.transfer_event(
                                    job,
                                    host,
                                    "push",
                                    manifest.size,
                                    millis,
                                    batch_files,
                                    None,
                                )?;
                            }
                            let request = match uploaded {
                                _ if peer.is_some() => AgentRequest::FetchSource {
                                    key: key.clone(),
                                    manifest: manifest.clone(),
                                    peer: peer.expect("just checked").0.copy,
                                },
                                Some(uploaded) => AgentRequest::ImportSource {
                                    key: key.clone(),
                                    manifest: manifest.clone(),
                                    uploaded,
                                },
                                None => AgentRequest::VerifySource {
                                    key: key.clone(),
                                    manifest: manifest.clone(),
                                },
                            };
                            if let Err(error) = self.hosts[host].send(request) {
                                self.stage_failed(host, &key, error.to_string())?;
                            } else {
                                self.stage_mut(host, &key).expect("staging entry").progress =
                                    Staging::Checking(manifest);
                            }
                        }
                        Err(error) => self.stage_failed(host, &key, format!("{error:#}"))?,
                    }
                }
            }
            Completion::Index {
                host,
                from,
                job,
                key,
                result,
                millis,
            } => self.index_copied(host, from, job, key, result, millis)?,
            Completion::Publish { job, step } => self.published_step(job, step)?,
            Completion::Piece {
                host,
                task,
                result,
                millis,
            } => self.piece_sent(host, task, result, millis)?,
            Completion::Pull {
                host,
                batch,
                collector,
                files,
                millis,
            } => {
                self.pull_batches.remove(&batch);
                let batch_files = files.len();
                for transfer::Pulled { mut file, result } in files {
                    let lease = file.input.lease;
                    self.pulling.remove(&lease);
                    let Some(task) = self.current(host, lease)? else {
                        continue;
                    };
                    if let Ok(transfer::PulledArtifact::Collected { uploaded, relayed }) = result {
                        if relayed {
                            self.transfer_event(
                                task.job,
                                host,
                                "relay",
                                file.manifest.size,
                                millis,
                                batch_files,
                                None,
                            )?;
                        }
                        self.imports.insert(
                            lease,
                            collect::PendingImport {
                                origin: host,
                                target: collector.expect("collection lane"),
                                file,
                                uploaded,
                                sent: None,
                            },
                        );
                        continue;
                    }
                    match result.and_then(|part| {
                        let transfer::PulledArtifact::Local(part) = part else {
                            unreachable!()
                        };
                        if let Some(part) = part {
                            let folder = file
                                .destination
                                .parent()
                                .context("artifact missing parent")?;
                            std::fs::create_dir_all(folder)?;
                            std::fs::File::open(&part)?.sync_all()?;
                            std::fs::rename(part, &file.destination)?;
                            std::fs::File::open(folder)?.sync_all()?;
                            Ok(true)
                        } else {
                            Ok(false)
                        }
                    }) {
                        Ok(pulled) => {
                            file.manifest.path = file.destination.clone();
                            if pulled {
                                self.transfer_event(
                                    task.job,
                                    host,
                                    "pull",
                                    file.manifest.size,
                                    millis,
                                    batch_files,
                                    None,
                                )?;
                            }
                            self.verify(task, Some(file.manifest))?;
                        }
                        Err(error) => {
                            self.retry_pull(host, file, &task, collector.is_some(), error)?
                        }
                    }
                }
            }
        }
        Ok(())
    }

    fn retry_pull(
        &mut self,
        host: usize,
        file: PullFile,
        task: &TaskRow,
        collecting: bool,
        error: anyhow::Error,
    ) -> Result<()> {
        let failures = file.failures + 1;
        let class = FailureClass::Transient;
        if let sched::Retry::After(delay) = sched::retry(sched::Outcome::Failed(class), failures)
            && (collecting || self.remote(host).is_some())
        {
            self.pending.insert(
                file.input.lease,
                PendingPull {
                    host,
                    manifest: file.manifest,
                    ready: Instant::now() + delay,
                    failures,
                },
            );
            self.store.event(
                "transfer",
                Some(task.job),
                &json!({
                    "host": self.hosts[host].target.defaults.name, "direction":"pull",
                    "task":task.id, "error": format!("{error:#}"), "retry": failures,
                }),
            )?;
        } else {
            self.failure(task, class, &format!("transfer: {error:#}"))?;
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn transfer_event(
        &mut self,
        job: i64,
        host: usize,
        direction: &str,
        bytes: u64,
        millis: u128,
        batch_files: usize,
        from: Option<&str>,
    ) -> Result<()> {
        let mut body = json!({"host":self.name(host),"direction":direction,"bytes":bytes,"batch_files":batch_files,
            "bytes_per_second": bytes as f64 * 1000.0 / millis.max(1) as f64});
        if let Some(from) = from {
            body["from"] = from.into();
        }
        self.store.event("transfer", Some(job), &body)?;
        // The files of a batch each report the time of the whole batch.
        let ms = millis as u64 / batch_files.max(1) as u64;
        self.store.add_usage(&[Usage {
            job,
            host: self.name(host).to_owned(),
            what: if direction == "pull" {
                Used::Out
            } else {
                Used::In
            },
            ms,
            amount: bytes,
        }])?;
        Ok(())
    }

    fn remote(&self, index: usize) -> Option<Remote> {
        self.hosts[index].target.remote()
    }

    fn pull_ready(&mut self) -> Result<()> {
        let mut waiting = BTreeMap::<(usize, Option<usize>), Vec<(Lease, PendingPull)>>::new();
        let now = Instant::now();
        let mut ready = BTreeSet::new();
        for (lease, pending) in std::mem::take(&mut self.pending) {
            let Some(row) = self.current(pending.host, lease)? else {
                continue;
            };
            let target = if row.kind == TaskKind::Mux {
                None
            } else {
                self.mux_index(row.job)?.filter(|&index| index != self.here)
            };
            let lane = (pending.host, target);
            if self.hosts[pending.host].facts.is_none()
                || target.is_some_and(|index| !self.can_collect(index))
                || (pending.failures > 0 && pending.ready > now)
            {
                self.pending.insert(lease, pending);
                continue;
            }
            if pending.ready <= now {
                ready.insert(lane);
            }
            waiting.entry(lane).or_default().push((lease, pending));
        }
        for ((index, target), pending) in waiting {
            if !ready.contains(&(index, target)) {
                self.pending.extend(pending);
                continue;
            }
            let count = self
                .pull_batches
                .values()
                .filter(|batch| batch.host == index)
                .count();
            let mut pending = pending.into_iter();
            for _ in count..2 {
                let files = self.pull_files(index, pending.by_ref().take(PULL_BATCH))?;
                if files.is_empty() {
                    continue;
                }
                self.next_pull_batch += 1;
                let batch = self.next_pull_batch;
                self.pulling
                    .extend(files.iter().map(|file| file.input.lease));
                let jobs = files.iter().map(|file| file.input.lease.job).collect();
                let count = files.len();
                let facts = self.hosts[index]
                    .facts
                    .as_ref()
                    .expect("online while selecting files");
                let cancel = transfer::pull(
                    PullRequest {
                        host: index,
                        batch,
                        files,
                        agent_root: facts.scratch_root.clone(),
                        incoming: self
                            .layout
                            .root
                            .join("incoming")
                            .join(format!("host-{}", facts.host)),
                        remote: self.remote(index),
                        collector: target.map(|index| transfer::Collector {
                            index,
                            remote: self.remote(index).expect("remote mux host"),
                            layout: Layout {
                                root: self.hosts[index]
                                    .facts
                                    .as_ref()
                                    .expect("collector online")
                                    .scratch_root
                                    .clone(),
                            },
                        }),
                    },
                    self.transfer.clone(),
                );
                self.pull_batches.insert(
                    batch,
                    PullBatch {
                        host: index,
                        collector: target,
                        cancel,
                        jobs,
                        files: count,
                    },
                );
            }
            self.pending.extend(pending);
        }
        Ok(())
    }

    fn pull_files(
        &mut self,
        index: usize,
        pending: impl Iterator<Item = (Lease, PendingPull)>,
    ) -> Result<Vec<PullFile>> {
        let mut files = Vec::new();
        let agent = Layout {
            root: self.hosts[index]
                .facts
                .as_ref()
                .expect("online while selecting files")
                .scratch_root
                .clone(),
        };
        for (lease, pending) in pending {
            let Some(task) = self.current(index, lease)? else {
                continue;
            };
            let destination = self
                .layout
                .artifact(task.job, task.kind, task.ordinal)
                .context("task has no artifact path")?;
            if agent.artifact(task.job, task.kind, task.ordinal).as_deref()
                != Some(&pending.manifest.path)
            {
                self.failure(
                    &task,
                    FailureClass::Deterministic,
                    "agent's artifact was outside the leased task's path",
                )?;
                continue;
            }
            files.push(PullFile {
                input: MuxInput {
                    lease,
                    kind: task.kind,
                    ordinal: task.ordinal,
                },
                relative: pending.manifest.path.strip_prefix(&agent.root)?.to_owned(),
                manifest: pending.manifest,
                destination,
                failures: pending.failures,
            });
        }
        Ok(files)
    }

    fn update_queues(&mut self, snapshot: Option<queue::Snapshot>) -> Result<()> {
        let Some(snapshot) = snapshot else {
            self.queue = None;
            return Ok(());
        };
        for job in self.store.jobs(None)? {
            let Some(id) = job.xq_id else { continue };
            if job.state.is_final() || !snapshot.covers(&job) {
                continue;
            }
            if let Some(queued) = snapshot.job(&job) {
                if queued.group != job.queue {
                    self.store
                        .ensure_queue(&queued.group, &self.config.queue(&queued.group))?;
                    self.store.move_job_queue(job.id, &queued.group)?;
                }
            } else if matches!(
                job.state,
                JobState::Added | JobState::Preparing | JobState::Ready | JobState::Stopped
            ) && self.store.withdraw_queued(job.id)?
            {
                self.store.event(
                    "job",
                    Some(job.id),
                    &json!({"state":"withdrawn","xq_id":id}),
                )?;
            }
        }
        if let Some(live) = &snapshot.live_groups {
            let managed = self
                .store
                .queue_names()?
                .into_iter()
                .filter(|name| snapshot.groups.contains_key(name))
                .collect();
            let notices = self
                .store
                .queue_activity(&snapshot.socket, &managed, live)?;
            for notice in notices {
                notifications::send(&self.notifications, notice);
            }
        }
        self.queue = Some(snapshot);
        Ok(())
    }

    /// Whether a client runs the job, and xq agrees.
    fn is_running(&self, job: &JobRow) -> bool {
        self.clients
            .values()
            .any(|client| client.job == Some(job.id) && client.last.elapsed() < HEARTBEAT)
            && (job.xq_id.is_none()
                || self.queue.is_none()
                || self
                    .xq_job(job)
                    .is_some_and(|j| j.state == QueueState::Running))
    }

    fn xq_job(&self, job: &JobRow) -> Option<&QueueJob> {
        self.queue.as_ref()?.job(job)
    }

    fn group_paused(&self, queue: &str) -> bool {
        self.queue
            .as_ref()
            .and_then(|s| s.groups.get(queue))
            .is_some_and(|g| g.paused)
    }

    fn active_jobs(&self) -> Result<Vec<JobRow>> {
        let mut jobs = self.store.jobs(Some(&[
            JobState::Added,
            JobState::Preparing,
            JobState::Ready,
            JobState::Open,
            JobState::Muxing,
            JobState::Stopped,
            JobState::Failed,
        ]))?;
        jobs.retain(|job| match job.state {
            JobState::Added | JobState::Preparing | JobState::Ready => self
                .xq_job(job)
                .is_some_and(|j| j.state == QueueState::Queued),
            _ => true,
        });
        jobs.sort_by_key(|job| {
            let xq = self.xq_job(job);
            let queued = xq.filter(|j| j.state == QueueState::Queued);
            let order = queued.map_or_else(
                || {
                    (
                        std::cmp::Reverse(0),
                        job.started_ms.unwrap_or(job.added_ms),
                        job.id,
                    )
                },
                QueueJob::start_key,
            );
            (queued.is_some(), order)
        });
        Ok(jobs)
    }

    fn release_scratch(&mut self) -> Result<()> {
        let mut tasks_by_host = BTreeMap::new();
        for (job, name) in self.store.scratch_releases()? {
            let Some(index) = self
                .order
                .iter()
                .copied()
                .find(|&index| self.hosts[index].facts.is_some() && self.name(index) == name)
            else {
                continue;
            };
            if self.pull_batches.values().any(|batch| {
                batch.jobs.contains(&job) && (batch.host == index || batch.collector == Some(index))
            }) {
                continue;
            }
            let generation = self.hosts[index].generation;
            let tasks = match tasks_by_host.entry(index) {
                std::collections::btree_map::Entry::Occupied(entry) => entry.into_mut(),
                std::collections::btree_map::Entry::Vacant(entry) => {
                    entry.insert(self.store.active_on(&name)?)
                }
            };
            if tasks.iter().any(|task| task.job == job) {
                for task in tasks.iter().filter(|task| task.job == job) {
                    let lease = lease_of(task);
                    if self.pulling.contains(&lease) || self.imports.contains_key(&lease) {
                        continue;
                    }
                    if self.pending.remove(&lease).is_some() {
                        self.store.release(task.id, task.epoch)?;
                    } else if self.cancellations.insert((index, generation, lease))
                        && self.hosts[index]
                            .send(AgentRequest::Cancel { lease })
                            .is_err()
                    {
                        self.cancellations.remove(&(index, generation, lease));
                    }
                }
                continue;
            }
            if self
                .releases
                .get(&(index, job))
                .is_some_and(|(old, sent)| *old == generation && sent.elapsed() < LEASE_GRACE)
            {
                continue;
            }
            if self.hosts[index]
                .send(AgentRequest::Release { job })
                .is_ok()
            {
                self.releases
                    .insert((index, job), (generation, Instant::now()));
            }
        }
        Ok(())
    }

    fn account(&mut self, millis: u64) -> Result<()> {
        let mut frames_per_second = 0.0;
        let mut busy = 0u32;
        for job in self.active_jobs()? {
            let mut slots = 0u64;
            for task in
                self.store.tasks(job.id)?.iter().filter(|task| {
                    task.kind == TaskKind::Encode && task.state == TaskState::Running
                })
            {
                slots += 1;
                if let Some(progress) = self
                    .progress
                    .get(&lease_of(task))
                    .filter(|progress| progress.fps > 0.0)
                {
                    frames_per_second += progress.fps;
                    busy += 1;
                }
            }
            if slots > 0 {
                let total = self.served.entry(job.queue).or_default();
                *total = total.saturating_add(slots.saturating_mul(millis));
            }
        }
        self.monitor.sample_rate(frames_per_second, busy);
        Ok(())
    }

    fn compatible(&self, index: usize) -> Option<String> {
        let host = &self.hosts[index];
        let facts = host.facts.as_ref()?;
        if host.limits_blocked.is_some() {
            return host.limits_blocked.clone();
        }
        if facts.ffmpeg_version.is_none() {
            return Some("FFmpeg is unavailable".into());
        }
        if index != self.here {
            let Some(here) = &self.hosts[self.here].facts else {
                return Some("waiting for the coordinator agent".into());
            };
            if facts.ffmpeg_version != here.ffmpeg_version {
                return Some(format!(
                    "FFmpeg {:?} differs from coordinator {:?}",
                    facts.ffmpeg_version, here.ffmpeg_version
                ));
            }
            if facts.runtime_fingerprint != here.runtime_fingerprint {
                return Some("runtime fingerprint differs from the coordinator".into());
            }
        }
        None
    }

    fn in_place(&self, index: usize, spec: &Spec) -> Option<PathBuf> {
        if index == self.here {
            return Some(spec.source.clone());
        }
        let target = self.hosts[index].target.library.as_ref()?;
        let library = self.hosts[self.here]
            .target
            .library
            .as_ref()
            .unwrap_or(target);
        Some(target.join(spec.source.strip_prefix(library).ok()?))
    }

    fn source_path(&self, index: usize, spec: &Spec, sources: &[SourceRow]) -> Option<PathBuf> {
        let key = spec.source_key();
        match sources.iter().find(|source| {
            source.host == self.hosts[index].target.defaults.name && source.key == key
        }) {
            Some(source) if source.evicting => None,
            Some(source) => Some(source.path.clone()),
            None => self.in_place(index, spec),
        }
    }

    /// The bytes of the sources on their way to a host. One that is half there counts in full.
    fn incoming(&self, index: usize) -> Result<u64> {
        let mut bytes = 0_u64;
        for stage in self
            .staging
            .get(&index)
            .into_iter()
            .flat_map(BTreeMap::values)
        {
            bytes = bytes.saturating_add(self.store.job(stage.job)?.spec.source_id.size);
        }
        Ok(bytes)
    }

    /// Deletes sources that no job needs, one at a time, from hosts that are short of space. A
    /// long queue copies almost without a pause, so this does not wait for the copies to end.
    fn evict_sources(&mut self, sources: &mut [SourceRow]) -> Result<()> {
        let now = Instant::now();
        for &index in &self.order {
            let host = &self.hosts[index];
            let Some(facts) = host.facts.as_ref().filter(|facts| facts.cache_eviction) else {
                continue;
            };
            if self
                .eviction_check
                .get(&index)
                .is_some_and(|next| now < *next)
                || self.evicting.get(&index).is_some_and(|entry| {
                    entry.generation == host.generation && entry.sent.elapsed() < LEASE_GRACE
                })
            {
                continue;
            }
            let name = &host.target.defaults.name;
            let victim = sources
                .iter_mut()
                .find(|source| source.host == *name && source.evicting);
            let victim = match victim {
                Some(victim) => victim,
                None => {
                    let floor = host.target.scratch_floor;
                    let incoming = self.incoming(index)?;
                    let pressure = host
                        .stats
                        .scratch_free_bytes
                        .is_some_and(|free| space::short(free, floor, incoming));
                    let key = if pressure {
                        self.store.begin_source_eviction(name)?
                    } else {
                        self.store.begin_withdrawn_eviction(name)?
                    };
                    let Some(key) = key else {
                        self.eviction_check.insert(index, now + EVICTION_RETRY);
                        continue;
                    };
                    let source = sources
                        .iter_mut()
                        .find(|source| source.host == *name && source.key == key)
                        .context("source selected for eviction disappeared")?;
                    source.evicting = true;
                    source
                }
            };
            let staged = victim.path
                == Layout {
                    root: facts.scratch_root.clone(),
                }
                .source_dir(&victim.key)
                .join("source.mkv");
            let key = victim.key.clone();
            if host
                .send(AgentRequest::EvictSource {
                    key: key.clone(),
                    staged,
                })
                .is_ok()
            {
                self.evicting.insert(
                    index,
                    Eviction {
                        key,
                        generation: host.generation,
                        sent: now,
                    },
                );
            } else {
                self.eviction_check.insert(index, now + EVICTION_RETRY);
            }
        }
        Ok(())
    }

    fn source_evicted(&mut self, index: usize, key: &str, error: Option<String>) -> Result<()> {
        if self
            .evicting
            .get(&index)
            .is_none_or(|entry| entry.key != key)
        {
            return Ok(());
        }
        self.evicting.remove(&index);
        self.copied_indexes.remove(&(index, key.to_owned()));
        let host = &mut self.hosts[index];
        let name = &host.target.defaults.name;
        if let Some(error) = error {
            self.eviction_check
                .insert(index, Instant::now() + EVICTION_RETRY);
            self.store.event(
                "log",
                None,
                &json!({"host":name,"source_key":key,"message":error}),
            )?;
        } else if self.store.finish_source_eviction(name, key)? {
            // Wait for a fresh sample before deciding that the host still needs more space.
            host.stats.scratch_free_bytes = None;
            self.store.event(
                "source_cache",
                None,
                &json!({"host":name,"source_key":key,"state":"evicted"}),
            )?;
        }
        Ok(())
    }

    fn scheduler(
        &self,
        jobs: &[JobRow],
        sources: &[SourceRow],
        capability_failures: &CapabilityFailures,
    ) -> Result<sched::State> {
        let settings = self.store.hosts()?;
        let mut hosts = Vec::new();
        let here = &self.hosts[self.here].target.defaults.name;
        for &index in &self.order {
            let host = &self.hosts[index];
            let name = &host.target.defaults.name;
            let Some(settings) = settings.iter().find(|row| row.name == *name) else {
                continue;
            };
            let mut data = BTreeMap::new();
            for job in jobs {
                if self.in_place(index, &job.spec).is_some() {
                    data.insert(job.spec.source_key(), SourceState::Staged);
                }
            }
            for source in sources.iter().filter(|source| source.host == *name) {
                // The daemon will not start an index that failed for good, or one this host lacks
                // a tool for, so the scheduler must not spend the host's indexing turn on it.
                let excluded = source.index_task.is_some_and(|task| {
                    capability_failures
                        .get(&task)
                        .is_some_and(|hosts| hosts.contains_key(name))
                });
                let state = match (source.evicting, source.index_state) {
                    (true, _) => SourceState::Evicting,
                    (false, Some(TaskState::Verified)) => SourceState::Indexed,
                    (false, Some(TaskState::Leased | TaskState::Running)) => SourceState::Indexing,
                    (false, Some(TaskState::Failed)) => SourceState::IndexFailed,
                    _ if excluded => SourceState::IndexFailed,
                    _ if self.index_copies.contains_key(&(index, source.key.clone())) => {
                        SourceState::Indexing
                    }
                    _ => SourceState::Staged,
                };
                data.insert(source.key.clone(), state);
            }
            if let Some(stages) = self.staging.get(&index) {
                for key in stages.keys() {
                    data.insert(key.clone(), SourceState::Staging);
                }
            }
            // Keep the staging lane occupied while a failed push backs off.
            if self
                .stage_retry
                .iter()
                .any(|((i, _), when)| *i == index && *when > Instant::now())
            {
                data.insert(String::new(), SourceState::Staging);
            }
            let running: Vec<_> = self
                .store
                .active_on(name)?
                .into_iter()
                .filter(|task| task.kind == TaskKind::Encode)
                .collect();
            let mut tools = BTreeSet::new();
            if let Some(facts) = &host.facts {
                tools.extend(facts.tools.iter().cloned());
                if let Some(version) = &facts.ffmpeg_version {
                    tools.insert(format!("ffmpeg/{version}"));
                }
            }
            if index == self.here {
                tools.insert(HERE.to_owned());
            }
            let pieces = self.wants_pieces(index, settings.pieces) == Some(true)
                && host.facts.as_ref().is_some_and(|facts| facts.pieces);
            hosts.push(sched::Host {
                pieces,
                name: name.clone(),
                leaving: host.leaving().is_some(),
                accepting: host.facts.is_some()
                    && (!settings.draining || host.leaving().is_some())
                    && !host.paused
                    && self.compatible(index).is_none(),
                slots: settings.slots,
                running_slots: u16::try_from(running.len()).unwrap_or(u16::MAX),
                busy: running
                    .iter()
                    .filter_map(|task| self.seconds_left(task))
                    .collect(),
                copy_rate: self.speeds.copies(index),
                memory: sched::Memory {
                    free_mib: host.stats.mem_available_mib,
                    floor_mib: settings.min_free_mib,
                    recent_mib: self
                        .reservations
                        .iter()
                        .filter(|(i, _, _)| *i == index)
                        .map(|(_, _, mib)| mib)
                        .sum(),
                },
                tools,
                sources: data,
            });
        }
        let mut queues = BTreeMap::<String, sched::Queue>::new();
        let whole_only = self.store.whole_only()?;
        let taken = self.taken_pieces()?;
        for job in jobs {
            let status = match job.state {
                JobState::Failed => JobStatus::Held,
                JobState::Stopped => JobStatus::Stopped,
                JobState::Added | JobState::Preparing | JobState::Ready => JobStatus::Queued,
                // Its encodes are done and others may go on.
                _ if self.waits_for_space(job.id) => JobStatus::Held,
                _ if self.is_running(job) => JobStatus::Open,
                _ => JobStatus::Held,
            };
            let rows = self.store.tasks(job.id)?;
            let mux_host = self.store.mux_host(job.id)?.unwrap_or_else(|| here.clone());
            let mux_ready = rows
                .iter()
                .filter(|task| !matches!(task.kind, TaskKind::Mux | TaskKind::Index))
                .all(|task| task.state == TaskState::Verified);
            let mut tasks = Vec::new();
            for row in rows {
                let version = format!("ffmpeg/{}", job.spec.ffmpeg_version);
                let (cost, memory, pin, additional_tools) = match row.kind {
                    TaskKind::Encode => (
                        1,
                        job.spec.encode_memory_mib(),
                        None,
                        &["ffprobe", "vspipe"][..],
                    ),
                    TaskKind::Subs => (0, 0, Some(here.clone()), &["ocr_python"][..]),
                    TaskKind::Audio => (0, 0, Some(mux_host.clone()), &["ffprobe"][..]),
                    TaskKind::Mux => (0, 0, Some(mux_host.clone()), &["ffprobe"][..]),
                    TaskKind::Index => (0, 0, None, &["vspipe"][..]),
                };
                let retry_at = if row.state == TaskState::Planned {
                    self.store
                        .ended_ms(row.id)?
                        .zip(row.failure.as_ref())
                        .and_then(|(ended, (class, _))| {
                            match sched::retry(sched::Outcome::Failed(*class), row.attempts) {
                                sched::Retry::After(delay) => {
                                    Some(ended.saturating_add(delay.as_millis() as i64))
                                }
                                _ => None,
                            }
                        })
                } else {
                    None
                };
                tasks.push(sched::Task {
                    id: row.id,
                    kind: row.kind,
                    state: row.state,
                    ready: (row.kind != TaskKind::Mux || mux_ready)
                        && retry_at.is_none_or(|at| at <= now_ms()),
                    cost,
                    memory_mib: memory,
                    frames: row.frames.unwrap_or_default(),
                    estimate_ms: 5_000,
                    tools: std::iter::once(version)
                        .chain(additional_tools.iter().map(|s| (*s).to_owned()))
                        .collect(),
                    on_host: pin,
                    lease_host: row.host.clone(),
                    excluded_hosts: capability_failures
                        .get(&row.id)
                        .into_iter()
                        .flat_map(|failures| failures.keys().cloned())
                        .collect(),
                    failed_on: row
                        .failure
                        .filter(|(class, _)| *class == FailureClass::Deterministic)
                        .and(row.host),
                    piece_taken: taken
                        .get(&(job.spec.source_key(), row.ordinal))
                        .into_iter()
                        .flatten()
                        .filter(|(task, _)| row.kind == TaskKind::Encode && *task != row.id)
                        .map(|(_, host)| host.clone())
                        .collect(),
                    piece: self
                        .pieces
                        .get(&row.id)
                        .map(|p| p.view(&self.hosts[p.host].target.defaults.name)),
                });
            }
            if !queues.contains_key(&job.queue) {
                queues.insert(
                    job.queue.clone(),
                    sched::Queue {
                        name: job.queue.clone(),
                        policy: self.store.queue(&job.queue)?.unwrap_or_default(),
                        paused: self.group_paused(&job.queue),
                        served_slot_ms: self.served.get(&job.queue).copied().unwrap_or_default(),
                        jobs: Vec::new(),
                    },
                );
            }
            let queue = queues.get_mut(&job.queue).expect("queue was inserted");
            queue.jobs.push(sched::Job {
                id: job.id,
                source_key: job.spec.source_key(),
                status,
                schedule: job.spec.settings.video.schedule,
                file_host: self.store.file_placement(job.id)?,
                tools: [
                    format!("ffmpeg/{}", job.spec.ffmpeg_version),
                    "ffprobe".into(),
                    "vspipe".into(),
                ]
                .into_iter()
                .chain(job.spec.reuse.is_some().then(|| HERE.to_owned()))
                .collect(),
                pieces: job.spec.settings.video.schedule == Schedule::Chunks
                    && xdis_core::piece::refused(&job.spec.decision).is_none()
                    && !whole_only.contains_key(&job.id),
                source_bytes: job.spec.source_id.size,
                fps: self.speeds.chunks(job.id),
                tasks,
            });
        }
        Ok(sched::State {
            hosts,
            queues: queues.into_values().collect(),
            next_file_host: self.next_file_host,
            // Pieces are cut from the coordinator's own agent's index; without it, whole sources.
            cutter: self.hosts[self.here].facts.is_some().then(|| here.clone()),
        })
    }

    fn dispatch(&mut self) -> Result<()> {
        self.send_collections()?;
        self.pull_ready()?;
        self.start_stages()?;
        self.reservations
            .retain(|(_, started, _)| started.elapsed() < sched::RESERVATION_WINDOW);
        self.stage_retry.retain(|_, next| Instant::now() < *next);
        self.piece_retry.retain(|_, next| Instant::now() < *next);
        self.sweep_pieces()?;
        let jobs = self.active_jobs()?;
        let mut lookahead = BTreeMap::new();
        for job in &jobs {
            if matches!(
                job.state,
                JobState::Added | JobState::Preparing | JobState::Ready
            ) && !self.group_paused(&job.queue)
            {
                let remaining = lookahead.entry(&job.queue).or_insert(
                    self.store
                        .queue(&job.queue)?
                        .unwrap_or_default()
                        .prepare_ahead,
                );
                if *remaining > 0 {
                    self.ensure_tasks(job)?;
                    *remaining -= 1;
                }
            }
        }
        // A verified mux can predate a coordinator crash between marking it verified and creating
        // the publish intent, or a publish given up because the job was stopped. Finish it from
        // the same checked artifact on the next pass.
        for job in &jobs {
            if matches!(job.state, JobState::Open | JobState::Muxing)
                && self
                    .store
                    .tasks(job.id)?
                    .iter()
                    .any(|task| task.kind == TaskKind::Mux && task.state == TaskState::Verified)
            {
                if job.state == JobState::Open {
                    self.store.set_job_state(job.id, JobState::Muxing, None)?;
                }
                self.publish_mux(job)?;
            }
        }
        let mut sources = self.store.sources()?;
        self.evict_sources(&mut sources)?;
        let capability_failures = self.store.capability_failures()?;
        self.measure_speeds(&jobs)?;
        let mut snapshot = self.scheduler(&jobs, &sources, &capability_failures)?;
        self.fail_unrunnable_jobs(&mut snapshot, &sources, &capability_failures)?;
        self.idle = snapshot
            .hosts
            .iter()
            .filter_map(|host| Some((host.name.clone(), sched::idle(&snapshot, host)?)))
            .collect();
        for action in sched::plan(&snapshot) {
            let (name, job_id) = match &action {
                Action::Assign { host, job, .. }
                | Action::Stage { host, job, .. }
                | Action::Index { host, job, .. }
                | Action::Cancel { host, job, .. }
                | Action::SendPiece { host, job, .. } => (host, *job),
            };
            let Ok(index) = self.require_host(name) else {
                continue;
            };
            let Some(job) = jobs.iter().find(|job| job.id == job_id) else {
                continue;
            };
            if !matches!(action, Action::Cancel { .. }) {
                let state = self.store.job(job.id)?.state;
                if state.is_final() {
                    continue;
                }
                if state == JobState::Added {
                    self.store
                        .set_job_state(job.id, JobState::Preparing, None)?;
                }
            }
            match action {
                Action::Cancel { task, .. } => {
                    let lease = lease_of(&self.store.task(task)?);
                    self.cancel(index, lease);
                }
                Action::Stage {
                    ref source_key,
                    for_encode,
                    ..
                } => {
                    let capacity = if self.hosts[index]
                        .facts
                        .as_ref()
                        .is_some_and(|facts| facts.batch_push)
                    {
                        sched::STAGE_BATCH
                    } else {
                        1
                    };
                    if self
                        .staging
                        .get(&index)
                        .is_some_and(|stages| stages.len() >= capacity)
                    {
                        continue;
                    }
                    if let Some(path) = self.in_place(index, &job.spec) {
                        self.store.cache_source(name, source_key, &path)?;
                    } else if self.hosts[index]
                        .send(AgentRequest::PrepareSource {
                            key: source_key.clone(),
                        })
                        .is_ok()
                    {
                        self.staging.entry(index).or_default().insert(
                            source_key.clone(),
                            Stage {
                                job: job_id,
                                progress: Staging::Preparing,
                                peer: None,
                            },
                        );
                    } else {
                        continue;
                    }
                    if for_encode {
                        self.place_file(job, index)?;
                    }
                }
                Action::Index { ref source_key, .. } => {
                    let Some(source) = self.source_path(index, &job.spec, &sources) else {
                        continue;
                    };
                    self.store.cache_source(name, source_key, &source)?;
                    let id = self.store.ensure_index(name, source_key, job_id)?;
                    let row = self.store.task(id)?;
                    if row.state != TaskState::Planned
                        || capability_failures
                            .get(&id)
                            .is_some_and(|hosts| hosts.contains_key(name))
                    {
                        continue;
                    }
                    if let Some((class, _)) = row.failure {
                        match sched::retry(sched::Outcome::Failed(class), row.attempts) {
                            sched::Retry::After(delay)
                                if self.store.ended_ms(id)?.is_some_and(|ended| {
                                    ended.saturating_add(delay.as_millis() as i64) > now_ms()
                                }) =>
                            {
                                continue;
                            }
                            sched::Retry::Fail => continue,
                            _ => {}
                        }
                    }
                    if self.copy_index(index, job, source_key, &sources) {
                        continue;
                    }
                    // The same indexed source may have been first requested by a different job.
                    let owner = self.store.job(row.job)?;
                    self.assign(index, &row, &owner, source, None)?;
                    self.place_file(job, index)?;
                }
                Action::SendPiece { task, .. } => self.send_piece(index, job, task)?,
                Action::Assign { task, .. } => {
                    let row = self.store.task(task)?;
                    if let Some((piece, path)) = self.lease_piece(index, task) {
                        self.assign(index, &row, job, path, Some(piece))?;
                        continue;
                    }
                    let Some(source) = self.source_path(index, &job.spec, &sources) else {
                        continue;
                    };
                    self.assign(index, &row, job, source, None)?;
                    if row.kind == TaskKind::Encode {
                        self.place_file(job, index)?;
                    }
                }
            }
        }
        self.update_lookahead(&snapshot)?;
        Ok(())
    }

    fn fail_unrunnable_jobs(
        &mut self,
        snapshot: &mut sched::State,
        sources: &[SourceRow],
        failures: &CapabilityFailures,
    ) -> Result<()> {
        for queue in &mut snapshot.queues {
            let allowed_hosts = queue.policy.hosts.as_ref();
            for job in queue
                .jobs
                .iter_mut()
                .filter(|job| job.status == JobStatus::Open)
            {
                // A host outside the current capacity pool may reconnect or be resumed.
                let candidates: Vec<_> = snapshot
                    .hosts
                    .iter()
                    .filter(|host| {
                        !host.leaving
                            && allowed_hosts.is_none_or(|allow| allow.contains(&host.name))
                            && job.file_host.as_ref().is_none_or(|pin| pin == &host.name)
                    })
                    .collect();
                let index_failed = |host: &sched::Host| {
                    sources.iter().any(|source| {
                        source.host == host.name
                            && source.key == job.source_key
                            && (source.index_state == Some(TaskState::Failed)
                                || source
                                    .index_task
                                    .and_then(|id| failures.get(&id))
                                    .is_some_and(|rejected| rejected.contains_key(&host.name)))
                    })
                };
                let failure = job
                    .tasks
                    .iter()
                    .filter(|task| task.kind != TaskKind::Index)
                    .find_map(|task| {
                        if task.state == TaskState::Failed {
                            return Some((task, None));
                        }
                        let rejected = failures.get(&task.id)?;
                        if task.state != TaskState::Planned || !task.ready {
                            return None;
                        }
                        let exhausted = match &task.on_host {
                            Some(host) => rejected.contains_key(host),
                            None => {
                                !candidates.is_empty()
                                    && candidates.iter().all(|host| {
                                        rejected.contains_key(&host.name) || index_failed(host)
                                    })
                            }
                        };
                        exhausted.then_some((task, rejected.first_key_value()))
                    });
                let message = match failure {
                    Some((task, Some((host, error)))) => Some(format!(
                        "{} has no capable host ({host}: {error})",
                        task.kind
                    )),
                    Some((task, None)) => Some(
                        self.store
                            .task(task.id)?
                            .failure
                            .map_or_else(|| format!("{} failed", task.kind), |(_, error)| error),
                    ),
                    None if job.tasks.iter().any(|task| {
                        task.kind == TaskKind::Encode && task.state == TaskState::Planned
                    }) && !candidates.is_empty()
                        && candidates.iter().all(|host| index_failed(host)) =>
                    {
                        Some("indexing failed on every eligible host".into())
                    }
                    None => None,
                };
                if let Some(message) = message
                    && matches!(
                        self.store.job(job.id)?.state,
                        JobState::Open | JobState::Muxing
                    )
                {
                    self.store
                        .set_job_state(job.id, JobState::Failed, Some(&message))?;
                    job.status = JobStatus::Held;
                }
            }
        }
        Ok(())
    }

    fn update_lookahead(&mut self, snapshot: &sched::State) -> Result<()> {
        for queue in snapshot.queues.iter().filter(|q| !q.paused) {
            for job in queue
                .jobs
                .iter()
                .filter(|j| j.status == JobStatus::Queued)
                .take(usize::from(queue.policy.prepare_ahead))
            {
                let hosts: Vec<_> = snapshot
                    .hosts
                    .iter()
                    .filter(|host| {
                        host.accepting
                            && !host.leaving
                            && host.slots > 0
                            && job.tools.is_subset(&host.tools)
                            && queue
                                .policy
                                .hosts
                                .as_ref()
                                .is_none_or(|allow| allow.contains(&host.name))
                            && job.file_host.as_ref().is_none_or(|pin| pin == &host.name)
                            // A host that takes this job's pieces never has its source.
                            && !(host.pieces && job.pieces)
                    })
                    .collect();
                if hosts.is_empty() {
                    continue;
                }
                let ready = hosts
                    .iter()
                    .all(|host| host.sources.get(&job.source_key) == Some(&SourceState::Indexed))
                    && job
                        .tasks
                        .iter()
                        .filter(|t| matches!(t.kind, TaskKind::Audio | TaskKind::Subs))
                        .all(|task| task.state == TaskState::Verified);
                let state = self.store.job(job.id)?.state;
                if ready && matches!(state, JobState::Added | JobState::Preparing) {
                    self.store.set_job_state(job.id, JobState::Ready, None)?;
                } else if !ready && state == JobState::Ready {
                    self.store
                        .set_job_state(job.id, JobState::Preparing, None)?;
                }
            }
        }
        Ok(())
    }

    fn place_file(&mut self, job: &JobRow, index: usize) -> Result<()> {
        if job.spec.settings.video.schedule == Schedule::Files
            && self.store.file_placement(job.id)?.is_none()
        {
            self.store
                .place_file(job.id, &self.hosts[index].target.defaults.name)?;
            // The scheduler counts the machines as it gets them.
            let place = self.order.iter().position(|&other| other == index);
            self.next_file_host = place.map_or(0, |place| place + 1);
        }
        Ok(())
    }

    /// Leases a task to the host. `piece` is an encode from a piece (G27), whose path is `source`.
    fn assign(
        &mut self,
        index: usize,
        row: &TaskRow,
        job: &JobRow,
        source: PathBuf,
        piece: Option<xdis_wire::Task>,
    ) -> Result<()> {
        let spec = if row.kind == TaskKind::Subs {
            with_corrections(&self.store, &job.spec)?
        } else {
            job.spec.clone()
        };
        let task = if let Some(piece) = piece {
            piece
        } else if row.kind == TaskKind::Mux && index != self.here {
            match self.collected_inputs(index, job.id) {
                Ok(inputs) => xdis_wire::Task::MuxCollected(inputs),
                Err(error) => {
                    self.store.set_job_state(
                        job.id,
                        JobState::Failed,
                        Some(&format!("{error:#}")),
                    )?;
                    return Ok(());
                }
            }
        } else {
            task_for(&spec, row).context("task no longer matches its frozen spec")?
        };
        let epoch = self
            .store
            .lease(row.id, &self.hosts[index].target.defaults.name)?;
        let lease = Lease {
            job: row.job,
            task: row.id,
            epoch,
        };
        let assignment = AgentRequest::Assign {
            assignment: Box::new(xdis_wire::Assignment {
                lease,
                task,
                spec,
                source,
            }),
        };
        if let Err(error) = self.hosts[index].send(assignment) {
            self.store.release(row.id, epoch)?;
            self.hosts[index].lose(error.to_string());
            return Ok(());
        }
        self.store.touch_source(
            &self.hosts[index].target.defaults.name,
            &job.spec.source_key(),
        )?;
        if row.kind == TaskKind::Encode {
            self.reservations
                .push((index, Instant::now(), job.spec.encode_memory_mib()));
        }
        if row.kind == TaskKind::Mux && job.state == JobState::Open {
            self.store.set_job_state(job.id, JobState::Muxing, None)?;
        }
        self.store.event("task", Some(job.id), &json!({"task":row.id,"host":self.hosts[index].target.defaults.name,"state":"leased","epoch":epoch}))?;
        Ok(())
    }

    fn job_view(&self, row: &JobRow) -> Result<JobView> {
        let tasks = self.store.tasks(row.id)?;
        Ok(self.job_view_with_tasks(row, &tasks))
    }

    fn job_view_with_tasks(&self, row: &JobRow, tasks: &[TaskRow]) -> JobView {
        let chunks: Vec<_> = tasks
            .iter()
            .filter(|task| task.kind == TaskKind::Encode)
            .collect();
        let verified = chunks
            .iter()
            .filter(|task| task.state == TaskState::Verified)
            .count();
        let mut fps = 0.0;
        let mut frames = 0;
        for task in chunks {
            if task.state == TaskState::Verified {
                frames += task.frames.unwrap_or_default();
            } else if task.state == TaskState::Running
                && let Some(progress) = self.progress.get(&lease_of(task))
            {
                frames += progress.frames.min(task.frames.unwrap_or_default());
                fps += progress.fps;
            }
        }
        JobView {
            id: row.id,
            title: row.title.clone(),
            queue: row.queue.clone(),
            state: row.state,
            error: row.error.clone(),
            verified,
            chunks: row.spec.decision.chunks.len(),
            frames,
            total_frames: row.spec.decision.frames,
            fps,
            oversize: self.oversize.get(&row.id).copied(),
        }
    }

    fn host_views(&self) -> Result<Vec<HostView>> {
        let settings = self.store.hosts()?;
        let mut hosts = Vec::new();
        for &i in &self.order {
            let session = &self.hosts[i];
            let name = &session.target.defaults.name;
            let Some(settings) = settings.iter().find(|row| row.name == *name) else {
                continue;
            };
            let active = self.store.active_on(name)?;
            let running = active
                .iter()
                .filter(|task| task.kind == TaskKind::Encode)
                .count() as u16;
            let file_cores = session.target.file_cores();
            hosts.push(HostView {
                name: name.clone(),
                online: session.facts.is_some(),
                draining: settings.draining,
                slots: settings.slots,
                running,
                facts: session.facts.clone(),
                stats: session.stats.clone(),
                min_free_mib: settings.min_free_mib,
                normal_slots: settings.normal_slots,
                normal_min_free_mib: settings.normal_min_free_mib,
                pieces: self.wants_pieces(i, settings.pieces),
                normal_pieces: settings
                    .pieces
                    .filter(|pieces| *pieces != session.target.pieces)
                    .map(|_| session.target.pieces),
                normal_cores: settings
                    .cores
                    .as_ref()
                    .filter(|cores| **cores != file_cores)
                    .map(|_| file_cores.clone()),
                cores: settings.cores.clone().unwrap_or(file_cores),
                yields: settings.yields.unwrap_or(session.target.yields),
                normal_yield: settings
                    .yields
                    .filter(|yields| *yields != session.target.yields)
                    .map(|_| session.target.yields),
                cpu: session.target.cpu(settings),
                held: session.target.heat.why().map(str::to_owned),
                normal_cpu: settings
                    .cpu
                    .filter(|cpu| *cpu != session.target.cpu.unwrap_or(100))
                    .map(|_| session.target.cpu.unwrap_or(100)),
                share: session.share.clone(),
                bandwidth: controls::limit_name(self.bandwidth(i, settings)),
                normal_bandwidth: (self.bandwidth(i, settings) != session.target.bandwidth)
                    .then(|| xdis_core::bandwidth::show(session.target.bandwidth)),
                paused: self.pause_view(settings, &active)?,
                leaving: self.leaving_view(i, running),
                optional: session.target.optional,
                timers: settings.timers.clone(),
                rules: self.rules(i, settings),
                busy: session.target.others.away().map(|away| away.why.clone()),
                next: self.next_settings(i, settings),
                settling_seconds: self.settling_seconds(settings, &active),
                idle: self.idle_reasons(i, settings, running),
                blocked: self.compatible(i).or_else(|| session.unavailable.clone()),
                xsh: session
                    .target
                    .remote
                    .as_ref()
                    .and_then(|_| self.monitor.peers.get(name))
                    .cloned(),
            });
        }
        Ok(hosts)
    }

    fn snapshot(&self) -> Result<FleetReply> {
        let hosts = self.host_views()?;
        let jobs = self
            .store
            .jobs(None)?
            .iter()
            .map(|job| self.job_view(job))
            .collect::<Result<_>>()?;
        Ok(FleetReply::Snapshot {
            hosts,
            jobs,
            notes: self.notes(),
        })
    }

    fn report_clients(&mut self) -> Result<()> {
        let clients: Vec<_> = self
            .clients
            .iter()
            .filter_map(|(&id, client)| client.job.map(|job| (id, job)))
            .collect();
        for (id, job) in clients {
            let row = self.store.job(job)?;
            let reply = match row.state {
                JobState::Published => FleetReply::Published {
                    job,
                    path: row.spec.output,
                },
                JobState::Failed => finished(
                    job,
                    exit::PARTIAL,
                    row.error.unwrap_or_else(|| "job failed".into()),
                ),
                JobState::Stopped => finished(job, exit::INTERRUPTED, "job stopped"),
                JobState::Withdrawn => finished(job, exit::REFUSED, "job withdrawn"),
                _ => FleetReply::Status {
                    job: self.job_view(&row)?,
                },
            };
            let terminal = !matches!(reply, FleetReply::Status { .. });
            self.send(id, reply);
            if terminal && let Some(client) = self.clients.get_mut(&id) {
                client.job = None;
            }
        }
        Ok(())
    }
}

fn lease_of(task: &TaskRow) -> Lease {
    Lease {
        job: task.job,
        task: task.id,
        epoch: task.epoch,
    }
}
