//! Queue submission, policy and views.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, Write};
use std::os::unix::ffi::OsStringExt;
use std::path::{Path, PathBuf, absolute};

use anyhow::{Context, Result, bail, ensure};
use clap::{Args, Subcommand};
use serde::Serialize;
use serde_json::json;
use x_term::exit;
use xdis_core::{
    JobState, QueuePolicy, TaskKind, TaskState, config::check_name, naming::SceneName,
};
use xdis_fleet::handover::Queued;
use xdis_fleet::queue::Queue;
use xdis_pipeline::Planned;
use xdis_store::{JobRow, Store};
use xq::ledger::{Group, Job, NewJob, Retry, State, Why};
use xq::proto::{Request, Response};

use crate::cli::{AimArgs, Env, ReplaceArgs, TitleArgs};

#[derive(Debug, Args)]
pub(crate) struct AddArgs {
    #[command(flatten)]
    pub title: TitleArgs,
    #[command(flatten)]
    pub aim: AimArgs,
    #[command(flatten)]
    pub replace: ReplaceArgs,
    /// xq job priority within the group
    #[arg(long, allow_negative_numbers = true)]
    priority: Option<i64>,
    /// Wait for these xq job references to succeed
    #[arg(long, value_name = "JOB")]
    after: Vec<String>,
    /// Wait until this time or delay (xq --at syntax)
    #[arg(long, value_name = "TIME")]
    at: Option<String>,
}

impl AddArgs {
    /// Files that are added as they are, now.
    pub fn plain(title: TitleArgs) -> Self {
        Self {
            title,
            aim: AimArgs::default(),
            replace: ReplaceArgs {
                replace: false,
                keep_old: None,
            },
            priority: None,
            after: Vec::new(),
            at: None,
        }
    }
}

pub(crate) struct Submission {
    client: Queue,
    template: NewJob,
    slots: u32,
    pub key: String,
}

impl Submission {
    pub fn new(env: &Env, args: &AddArgs, store: &mut Store) -> Result<Self> {
        let client = Queue::new(true)?;
        for (key, request) in store.submissions()? {
            client.deliver(store, &key, &request)?;
        }
        let at = args
            .at
            .as_deref()
            .map(xq::at)
            .transpose()
            .map_err(|(message, _)| anyhow::anyhow!(message))?;
        let after = if args.after.is_empty() {
            Vec::new()
        } else {
            let Response::Ids { ids } = client.request(&Request::Resolve {
                refs: args.after.clone(),
                unfinished: false,
            })?
            else {
                bail!("xq did not resolve the dependencies");
            };
            ids
        };
        let group = &args.title.queue;
        let (policy, template) = template(env, store, group)?;
        let mut random = [0; 16];
        getrandom::fill(&mut random)
            .map_err(|error| anyhow::anyhow!("create submission key: {error}"))?;
        let key = xdis_core::hash_hex(&random);
        Ok(Self {
            client,
            template: NewJob {
                priority: args.priority.unwrap_or(template.priority),
                start_at_ms: at,
                after,
                ..template
            },
            slots: policy.open.into(),
            key,
        })
    }

    pub fn request(
        &self,
        title: &str,
        planned: &[Planned],
        jobs: &[(usize, i64)],
    ) -> xdis_store::Result<String> {
        let jobs = jobs
            .iter()
            .map(|&(index, id)| {
                for_job(
                    &self.template,
                    title,
                    &planned[index].spec.source,
                    index,
                    id,
                )
            })
            .collect();
        self.client
            .encode_submission(Request::Submit {
                key: self.key.clone(),
                slots: self.slots,
                jobs,
            })
            .map_err(|error| xdis_store::Error::Corrupt(error.to_string()))
    }

    pub fn deliver(self, store: &mut Store, request: &str) -> Result<()> {
        self.client.deliver(store, &self.key, request)
    }
}

/// What xq runs for the jobs of a queue: this program with these files.
fn template(env: &Env, store: &Store, group: &str) -> Result<(QueuePolicy, NewJob)> {
    let policy = store
        .queue(group)?
        .unwrap_or_else(|| env.config.queue(group));
    let mut argv = vec![std::env::current_exe()?.into_os_string().into_vec()];
    for (arg, path) in [
        ("--config", absolute(&env.config_path)?),
        ("--db", absolute(env.database()?)?),
        ("--socket", absolute(env.socket())?),
    ] {
        argv.push(arg.as_bytes().to_vec());
        argv.push(path.into_os_string().into_vec());
    }
    argv.extend([b"job".to_vec(), b"run".to_vec()]);
    let job = NewJob {
        argv,
        group: group.to_owned(),
        cwd: std::env::current_dir()?.into_os_string().into_vec(),
        priority: i64::from(policy.priority),
        retry_interrupted: true,
        retry: Retry {
            retries: 8,
            on: Some(format!("{},signal", exit::TEMP_FAIL)),
            backoff: true,
            ..Retry::default()
        },
        ..NewJob::default()
    };
    Ok((policy, job))
}

fn for_job(template: &NewJob, title: &str, source: &Path, index: usize, id: i64) -> NewJob {
    let stem = source.file_stem().unwrap_or_default().to_string_lossy();
    let episode = SceneName::parse(&stem);
    let suffix = match (episode.season, episode.episode) {
        (Some(s), Some(e)) => format!("s{s:02}e{e:02}"),
        _ => format!("{:02}", index + 1),
    };
    let mut job = template.clone();
    job.name = Some(format!("{}.{suffix}", slug(title)));
    job.label = Some(title.to_owned());
    job.argv.push(id.to_string().into_bytes());
    job
}

/// The unfinished jobs that xq has here, in its order, with xq's numbers.
pub(crate) fn in_xq(store: &mut Store) -> Result<Vec<(Queued, i64)>> {
    let rows = store.jobs(None)?;
    let unfinished =
        |job: &&JobRow| !matches!(job.state, JobState::Published | JobState::Withdrawn);
    if store.submissions()?.is_empty()
        && !rows
            .iter()
            .filter(unfinished)
            .any(|job| job.xq_id.is_some())
    {
        return Ok(Vec::new());
    }
    let queue = Queue::new(true)?;
    for (key, request) in store.submissions()? {
        queue.deliver(store, &key, &request)?;
    }
    let snapshot = queue.snapshot(store, false)?;
    let rows = store.jobs(None)?;
    let mut jobs = Vec::new();
    for row in rows.iter().filter(unfinished) {
        let Some(job) = snapshot.job(row).filter(|job| !job.state.finished()) else {
            continue;
        };
        let waits = job.state == State::Queued;
        let queued = Queued {
            job: row.id,
            priority: job.priority,
        };
        jobs.push(((waits, job.start_key()), (queued, job.id)));
    }
    jobs.sort_by_key(|(order, _)| *order);
    Ok(jobs.into_iter().map(|(_, job)| job).collect())
}

/// Gives jobs that came from another machine to this machine's xq. Doing it again with the same
/// key adds nothing.
pub(crate) fn enqueue(env: &Env, store: &mut Store, key: &str, jobs: &[Queued]) -> Result<()> {
    let mut groups: BTreeMap<String, Vec<(i64, NewJob)>> = BTreeMap::new();
    let mut templates = BTreeMap::new();
    for (index, queued) in jobs.iter().enumerate() {
        let row = store.job(queued.job)?;
        if !templates.contains_key(&row.queue) {
            templates.insert(row.queue.clone(), template(env, store, &row.queue)?);
        }
        let (_, template) = &templates[&row.queue];
        let mut job = for_job(template, &row.title, &row.spec.source, index, row.id);
        job.priority = queued.priority;
        job.env = xq::job_environment();
        groups.entry(row.queue).or_default().push((row.id, job));
    }
    if groups.is_empty() {
        return Ok(());
    }
    let queue = Queue::new(true)?;
    for (group, jobs) in groups {
        let (ids, jobs): (Vec<_>, Vec<_>) = jobs.into_iter().unzip();
        let Response::Submitted { ids: numbers } = queue.request(&Request::Submit {
            key: xdis_core::hash_hex(format!("{key} {group}").as_bytes()),
            slots: templates[&group].0.open.into(),
            jobs,
        })?
        else {
            bail!("xq did not say which jobs it added");
        };
        ensure!(numbers.len() == ids.len(), "xq did not add every job");
        let pairs: Vec<_> = ids.into_iter().zip(numbers).collect();
        store.queued_as(queue.socket(), &pairs)?;
    }
    Ok(())
}

/// Takes jobs out of this machine's xq: they run on another machine, or are added again.
pub(crate) fn forget(numbers: &[i64]) -> Result<()> {
    if numbers.is_empty() {
        return Ok(());
    }
    let queue = Queue::new(true)?;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
    for number in numbers {
        let refs = vec![number.to_string()];
        // One that has just ended needs no stop.
        let _ = queue.request(&Request::Kill {
            refs: refs.clone(),
            all: false,
        });
        while let Err(error) = queue.request(&Request::Remove { refs: refs.clone() }) {
            ensure!(std::time::Instant::now() < deadline, error);
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
    }
    Ok(())
}

fn slug(title: &str) -> String {
    let mut text = title
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>()
        .join("-")
        .to_ascii_lowercase();
    text.truncate(48);
    if text.is_empty() || text.bytes().all(|b| b.is_ascii_digit()) {
        text.insert_str(0, "title");
    }
    text
}

#[derive(Debug, Args)]
pub(crate) struct QueueArgs {
    /// Output JSON
    #[arg(long, global = true)]
    json: bool,
    #[command(subcommand)]
    action: Option<QueueAction>,
}

#[derive(Debug, Subcommand)]
enum QueueAction {
    /// List jobs in a queue, grouped by title.
    Show {
        /// The queue
        name: String,
    },
    /// Set up a queue with its initial policy.
    New {
        /// The queue
        name: String,
        #[command(flatten)]
        options: PolicyArgs,
    },
    /// Update a queue's policy with one or more KEY=VALUE settings.
    ///
    /// KEY is one of:
    ///   priority=N        the higher one always goes first
    ///   weight=N          the share among queues of the same priority
    ///   open=N            how many of its files are in progress at once
    ///   prepare_ahead=N   how many more are prepared before their turn
    ///   hosts=A,B         the machines it may use, or all
    ///   profile=NAME      the settings for files added later; empty for none
    #[command(verbatim_doc_comment)]
    Set {
        /// The queue
        name: String,
        /// Settings from the list above
        #[arg(required = true, value_name = "KEY=VALUE")]
        settings: Vec<String>,
    },
    /// Remove an unused queue and its xq group.
    Rm {
        /// The queue
        name: String,
    },
    /// Pause the group's starts and fleet dispatch.
    Pause {
        /// The queue
        name: String,
    },
    /// Resume the group's starts and fleet dispatch.
    Resume {
        /// The queue
        name: String,
    },
}

#[derive(Debug, Args)]
struct PolicyArgs {
    /// Priority relative to other queues
    #[arg(long, allow_negative_numbers = true)]
    priority: Option<i32>,
    /// Fleet share among queues of the same priority
    #[arg(long)]
    weight: Option<u32>,
    /// Simultaneously open jobs
    #[arg(long)]
    open: Option<u16>,
    /// Queued jobs to stage and index ahead of starting
    #[arg(long)]
    prepare_ahead: Option<u16>,
    /// Comma-separated host names or 'all'
    #[arg(long)]
    hosts: Option<String>,
    /// Default profile for new jobs
    #[arg(long)]
    profile: Option<String>,
}

/// What `queue set` takes.
pub(crate) const POLICY_KEYS: [&str; 6] = [
    "priority",
    "weight",
    "open",
    "prepare_ahead",
    "hosts",
    "profile",
];

fn hosts(value: &str) -> Result<Option<Vec<String>>> {
    if value == "all" {
        return Ok(None);
    }
    let names: Vec<_> = value.split(',').map(str::trim).map(str::to_owned).collect();
    for host in &names {
        check_name("host", host).map_err(anyhow::Error::msg)?;
    }
    Ok(Some(names))
}

fn update(
    env: &Env,
    store: &mut Store,
    name: &str,
    settings: Vec<String>,
    new: bool,
) -> Result<()> {
    check_name("queue", name).map_err(anyhow::Error::msg)?;
    let policy = store.queue(name)?;
    ensure!(!new || policy.is_none(), "queue {name} already exists");
    let mut policy = policy.unwrap_or_else(|| env.config.queue(name));
    for option in &settings {
        let (key, value) = option
            .split_once('=')
            .with_context(|| format!("give KEY=VALUE for {option}"))?;
        fn number<T: std::str::FromStr>(key: &str, value: &str) -> Result<T> {
            value
                .parse()
                .map_err(|_| anyhow::anyhow!("{key} needs a number, given {value:?}"))
        }
        match key {
            "priority" => policy.priority = number(key, value)?,
            "weight" => policy.weight = number(key, value)?,
            "open" => policy.open = number(key, value)?,
            "prepare_ahead" | "prepare-ahead" => policy.prepare_ahead = number(key, value)?,
            "hosts" => policy.hosts = hosts(value)?,
            "profile" if value.is_empty() => policy.profile = None,
            "profile" => {
                env.config
                    .settings(Some(value), None)
                    .map_err(anyhow::Error::msg)?;
                policy.profile = Some(value.to_owned());
            }
            _ => bail!(
                "{key} is not a setting of a queue; they are {}",
                POLICY_KEYS.join(", ")
            ),
        }
    }
    ensure!(
        policy.open > 0 && policy.weight > 0,
        "open and weight must be greater than zero"
    );
    Queue::new(true)?.request(&Request::Parallel {
        group: name.to_owned(),
        slots: policy.open.into(),
    })?;
    store.set_queue(name, &policy)?;
    println!(
        "queue {name}  {} open  weight {}",
        policy.open, policy.weight
    );
    Ok(())
}

impl PolicyArgs {
    fn settings(self) -> Vec<String> {
        [
            ("priority", self.priority.map(|n| n.to_string())),
            ("weight", self.weight.map(|n| n.to_string())),
            ("open", self.open.map(|n| n.to_string())),
            ("prepare_ahead", self.prepare_ahead.map(|n| n.to_string())),
            ("hosts", self.hosts),
            ("profile", self.profile),
        ]
        .into_iter()
        .filter_map(|(key, value)| value.map(|v| format!("{key}={v}")))
        .collect()
    }
}

pub(crate) fn run(env: &Env, args: QueueArgs) -> Result<i32> {
    let mut store = env.store()?;
    match args.action {
        None => view(env, &store, None, args.json)?,
        Some(QueueAction::Show { name }) => view(env, &store, Some(&name), args.json)?,
        Some(QueueAction::New { name, options }) => {
            update(env, &mut store, &name, options.settings(), true)?
        }
        Some(QueueAction::Set { name, settings }) => {
            update(env, &mut store, &name, settings, false)?
        }
        Some(QueueAction::Rm { name }) => {
            check_name("queue", &name).map_err(anyhow::Error::msg)?;
            ensure!(!store.queue_in_use(&name)?, "queue {name} still has jobs");
            Queue::new(true)?.request(&Request::RemoveGroup {
                group: name.clone(),
            })?;
            store.remove_queue(&name)?;
        }
        Some(QueueAction::Pause { name }) => {
            check_name("queue", &name).map_err(anyhow::Error::msg)?;
            Queue::new(true)?.request(&Request::Pause {
                refs: Vec::new(),
                group: Some(name),
            })?;
        }
        Some(QueueAction::Resume { name }) => {
            check_name("queue", &name).map_err(anyhow::Error::msg)?;
            Queue::new(true)?.request(&Request::Resume {
                refs: Vec::new(),
                group: Some(name),
            })?;
        }
    }
    Ok(exit::OK)
}

pub(crate) enum JobControl {
    Stop,
    Pause,
    Resume,
    Retry,
    Move {
        before: Option<i64>,
        after: Option<i64>,
    },
    Log {
        lines: usize,
    },
}

pub(crate) fn control_job(env: &Env, id: i64, action: JobControl) -> Result<i32> {
    let queue = Queue::new(true)?;
    let store = env.store()?;
    let row = store.job(id)?;
    let reference = queue.job_id(&row)?.to_string();
    let request = match action {
        JobControl::Stop => Request::Kill {
            refs: vec![reference],
            all: false,
        },
        JobControl::Pause => Request::Pause {
            refs: vec![reference],
            group: None,
        },
        JobControl::Resume => Request::Resume {
            refs: vec![reference],
            group: None,
        },
        JobControl::Retry => Request::Restart {
            refs: vec![reference],
            failed: false,
        },
        JobControl::Move { before, after } => {
            let resolve = |id| -> Result<String> {
                let other = store.job(id)?;
                ensure!(
                    row.queue == other.queue,
                    "jobs {id} and {} are in different queues",
                    row.id
                );
                Ok(queue.job_id(&other)?.to_string())
            };
            Request::Move {
                reference,
                before: before.map(resolve).transpose()?,
                after: after.map(resolve).transpose()?,
                group: None,
            }
        }
        JobControl::Log { lines } => {
            let Response::Job { log, .. } = queue.request(&Request::Get {
                reference,
                env: false,
            })?
            else {
                bail!("xq did not return a job log");
            };
            let bytes = xq::logs::read(&log)?;
            io::stdout()
                .lock()
                .write_all(xq::logs::tail(&bytes, lines))?;
            return Ok(exit::OK);
        }
    };
    let Response::Done { lines } = queue.request(&request)? else {
        bail!("xq did not confirm control request");
    };
    for line in lines {
        println!("{line}");
    }
    Ok(exit::OK)
}

#[derive(Serialize)]
struct QueueView<'a> {
    name: String,
    policy: QueuePolicy,
    xq: Option<&'a Group>,
    titles: Vec<TitleView<'a>>,
    eta_seconds: Option<u64>,
}

#[derive(Serialize)]
struct TitleView<'a> {
    id: i64,
    name: String,
    jobs: Vec<EpisodeView<'a>>,
}

#[derive(Serialize)]
struct EpisodeView<'a> {
    id: i64,
    xq_id: Option<i64>,
    state: JobState,
    xq_state: Option<State>,
    why: Option<&'a Why>,
    frames: u64,
    frames_total: u64,
    eta_seconds: Option<u64>,
    #[serde(with = "xdis_core::path_serde")]
    output: PathBuf,
}

fn view(env: &Env, store: &Store, filter: Option<&str>, json_output: bool) -> Result<()> {
    let snapshot = Queue::new(false)?.snapshot(store, true).ok();
    let live = match crate::fleet::subscribe(&env.socket(), None) {
        Ok((xdis_wire::FleetReply::StreamSnapshot { snapshot }, _)) => Some(snapshot.state),
        _ => None,
    };
    let names: BTreeSet<_> = store.queue_names()?.into_iter().collect();
    let mut rows = BTreeMap::<String, Vec<(JobRow, Option<&Job>)>>::new();
    for job in store.jobs(None)? {
        let xq = snapshot.as_ref().and_then(|s| s.job(&job));
        let queue = xq.map_or(&job.queue, |job| &job.group).clone();
        rows.entry(queue).or_default().push((job, xq));
    }
    let mut results = Vec::new();
    let names: BTreeSet<_> = names
        .into_iter()
        .chain(
            rows.iter()
                .filter(|(_, jobs)| jobs.iter().any(|(_, xq)| xq.is_some()))
                .map(|(name, _)| name.clone()),
        )
        .collect();
    if let Some(name) = filter {
        ensure!(names.contains(name), "no queue {name}");
    }
    for name in names {
        if filter.is_some_and(|f| f != name) {
            continue;
        }
        let mut jobs = rows.remove(&name).unwrap_or_default();
        jobs.sort_by_key(|(job, xq)| match xq.map(|j| j.state) {
            Some(State::Running | State::Paused) => (
                0,
                (
                    std::cmp::Reverse(0),
                    job.started_ms.unwrap_or(job.added_ms),
                    job.id,
                ),
            ),
            Some(State::Queued) => (1, xq.expect("queued xq job").start_key()),
            _ => (2, (std::cmp::Reverse(0), job.added_ms, job.id)),
        });
        let mut titles: Vec<TitleView<'_>> = Vec::new();
        let mut title_positions = BTreeMap::new();
        let policy = store
            .queue(&name)?
            .unwrap_or_else(|| env.config.queue(&name));
        let group = snapshot.as_ref().and_then(|s| s.groups.get(&name));
        for (job, xq) in jobs {
            let next = titles.len();
            let position = *title_positions.entry(job.title_id).or_insert(next);
            if position == next {
                titles.push(TitleView {
                    id: job.title_id,
                    name: job.title,
                    jobs: Vec::new(),
                });
            }
            let frames = if job.state == JobState::Published {
                job.spec.decision.frames
            } else {
                store
                    .tasks(job.id)?
                    .iter()
                    .filter(|t| t.kind == TaskKind::Encode && t.state == TaskState::Verified)
                    .filter_map(|t| t.frames)
                    .sum()
            };
            titles[position].jobs.push(EpisodeView {
                id: job.id,
                xq_id: job.xq_id,
                state: job.state,
                xq_state: xq.map(|j| j.state),
                why: xq.and_then(|j| j.why.as_ref()),
                frames,
                frames_total: job.spec.decision.frames,
                eta_seconds: live
                    .as_ref()
                    .and_then(|state| state.jobs.get(&job.id))
                    .and_then(|j| j.eta_seconds),
                output: job.spec.output,
            });
        }
        let eta_seconds = live
            .as_ref()
            .and_then(|state| state.queues.get(&name))
            .and_then(|q| q.eta_seconds);
        results.push(QueueView {
            name,
            policy,
            xq: group,
            titles,
            eta_seconds,
        });
    }
    if json_output {
        println!(
            "{}",
            json!({"xq_available": snapshot.is_some(), "queues": results})
        );
    } else {
        for queue in &results {
            print_queue(queue);
        }
        if snapshot.is_none() {
            eprintln!("xdis2: xq is unavailable");
        }
    }
    Ok(())
}

fn print_queue(queue: &QueueView<'_>) {
    let jobs = queue.titles.iter().flat_map(|title| &title.jobs);
    let open = jobs
        .clone()
        .filter(|j| j.xq_state.is_some_and(State::active))
        .count();
    let waiting = jobs
        .clone()
        .filter(|j| j.xq_state == Some(State::Queued))
        .count();
    let published = jobs.filter(|j| j.state == JobState::Published).count();
    let paused = queue.xq.is_some_and(|g| g.paused);
    let slots = queue.xq.map_or(u32::from(queue.policy.open), |g| g.slots);
    let pause = if paused { "  paused" } else { "" };
    let eta = queue
        .eta_seconds
        .map(|secs| format!("  ETA {}", xdis_monitor::duration(secs)))
        .unwrap_or_default();
    println!(
        "{}  {open}/{slots} open  {waiting} waiting  {published} published  weight {}{pause}{eta}",
        queue.name, queue.policy.weight
    );
    for title in &queue.titles {
        println!("  {}", title.name);
        for job in &title.jobs {
            let eta = job
                .eta_seconds
                .map(|secs| format!("  ETA {}", xdis_monitor::duration(secs)))
                .unwrap_or_default();
            println!(
                "  {:>5}  {:<10}  {:<11}  {}/{} frames{eta}  {}",
                job.id,
                job.state.as_str(),
                job.xq_state.map_or("—", State::name),
                job.frames,
                job.frames_total,
                job.output.display(),
            );
        }
    }
}
