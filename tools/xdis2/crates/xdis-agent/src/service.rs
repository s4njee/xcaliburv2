//! One agent session over stdio, with detached workers and a durable lease inventory in scratch.
//! The same service runs over SSH and under a local coordinator with ordinary pipes.

mod others;
mod registry;

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::{self, BufRead, Write};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use crate::quota;
use nix::sys::signal::Signal as UnixSignal;
use nix::sys::statvfs::statvfs;
use nix::unistd::setsid;
use x_hosts::{cpus, stats::HostStats, telemetry::HostSampler};
use xdis_core::FailureClass;
use xdis_pipeline::{files, probe};
use xdis_sched::{Memory, RESERVATION_WINDOW};
use xdis_wire::{
    AgentFacts, AgentReply, AgentRequest, AgentStats, Assignment, Lease, LeaseReport, LeaseState,
    Limits, Manifest, MuxInput, PeerCopy, Progress, Share, Signal, VERSION,
};

use crate::{Agent, CancelToken, Task, TaskError, check_failed, mem_available_mib, system};
use registry::{Process, Record, Registry, now_ms, read_json, write_json};

pub mod sensors;

use xs_engine::api::{Cancel, Transfer};

const POLL: Duration = Duration::from_millis(500);
/// How long one step of the session may take, such as a sync on a busy disk, before the agent
/// counts as stuck and lets the coordinator's heartbeats go unanswered.
const STUCK: Duration = Duration::from_secs(120);

pub fn serve(
    agent: &Agent,
    facts: AgentFacts,
    input: impl BufRead + Send + 'static,
    output: impl Write + Send + 'static,
    worker_command: impl Fn(Lease) -> Command,
) -> io::Result<()> {
    session(agent, facts, input, output, worker_command, STUCK)
}

fn session(
    agent: &Agent,
    facts: AgentFacts,
    mut input: impl BufRead + Send + 'static,
    mut output: impl Write + Send + 'static,
    worker_command: impl Fn(Lease) -> Command,
    stuck: Duration,
) -> io::Result<()> {
    match xdis_wire::read(&mut input)? {
        Some(AgentRequest::Hello { version: VERSION }) => {}
        None => return Ok(()),
        _ => {
            return xdis_wire::write(
                &mut output,
                &AgentReply::Error {
                    message: format!("expected Hello with protocol {VERSION}"),
                },
            );
        }
    }
    let registry = Registry::open(&agent.layout)?;
    if facts.remote_mux {
        ensure_cache_directory(&agent.layout.mux_uploads())?;
    }
    let mut reported = registry.update(|records| Ok(inventory(records)))?;
    xdis_wire::write(
        &mut output,
        &AgentReply::Hello {
            version: VERSION,
            facts: facts.clone(),
            leases: reported
                .iter()
                .map(|(lease, state)| LeaseReport {
                    lease: *lease,
                    state: state.clone(),
                })
                .collect(),
        },
    )?;
    let output = Arc::new(Mutex::new(output));
    let answers = output.clone();
    let say = move |reply: &AgentReply| xdis_wire::write(&mut *output.lock().unwrap(), reply);
    // When the loop below last came around.
    let turn = Arc::new(Mutex::new(Instant::now()));
    let last_turn = turn.clone();
    let (send, receive) = mpsc::sync_channel(64);
    std::thread::spawn(move || {
        loop {
            let mut request = xdis_wire::read(&mut input);
            // Heartbeats are answered here: the loop below waits for the disk, and a slow one
            // does not mean that the agent is gone.
            if let Ok(Some(AgentRequest::Ping { sequence })) = request {
                if last_turn.lock().unwrap().elapsed() >= stuck {
                    continue;
                }
                let pong = AgentReply::Pong { sequence };
                match xdis_wire::write(&mut *answers.lock().unwrap(), &pong) {
                    Ok(()) => continue,
                    Err(error) => request = Err(error),
                }
            }
            let stop = !matches!(request, Ok(Some(_)));
            if send.send(request).is_err() || stop {
                break;
            }
        }
    });

    let mut workers = Vec::new();
    let (verified, checks) = mpsc::channel();
    let mut checking = 0;
    let (collected, collections) = mpsc::channel();
    // One copy from another worker at a time; they may take long.
    let (fetch, fetches) = mpsc::channel::<(String, Manifest, PeerCopy)>();
    let (fetched, arrivals) = mpsc::channel();
    let layout = agent.layout.clone();
    std::thread::spawn(move || {
        for (key, manifest, peer) in fetches {
            let error = fetch_source(&layout, &key, &manifest, &peer)
                .err()
                .map(|error| error.to_string());
            if fetched
                .send(AgentReply::SourceChecked { key, error })
                .is_err()
            {
                return;
            }
        }
    });
    let mut importing = BTreeSet::<Lease>::new();
    let mut last_stats = None;
    let mut sampler = HostSampler::new("/");
    let mut limited = Limited::default();
    let mut sensors = sensors::Sampler::default();
    let mut others = others::Sampler::default();
    let mut next_poll = Instant::now();
    let mut progress = BTreeMap::new();
    loop {
        *turn.lock().unwrap() = Instant::now();
        match receive.recv_timeout(next_poll.saturating_duration_since(Instant::now())) {
            Ok(Ok(Some(AgentRequest::SetSensors { commands }))) => {
                sensors.configure(commands);
                say(&AgentReply::SensorsSet)?;
            }
            Ok(Ok(Some(AgentRequest::Collect {
                input,
                size,
                xxh3,
                uploaded,
            }))) if !importing.contains(&input.lease) => {
                if importing.len() >= 4 {
                    say(&AgentReply::CollectionBusy { lease: input.lease })?;
                } else {
                    importing.insert(input.lease);
                    let send = collected.clone();
                    let layout = agent.layout.clone();
                    std::thread::spawn(move || {
                        let error = collect(&layout, input, size, &xxh3, uploaded)
                            .err()
                            .map(|e| e.to_string());
                        let _ = send.send((input.lease, error));
                    });
                }
            }
            Ok(Ok(Some(AgentRequest::Collect { .. }))) => {}
            Ok(Ok(Some(AgentRequest::Release { job })))
                if importing.iter().any(|lease| lease.job == job) =>
            {
                say(&AgentReply::Error {
                    message: format!("job {job} still has an artifact check running"),
                })?;
            }
            Ok(Ok(Some(AgentRequest::VerifyPiece {
                key,
                chunk,
                manifest,
            }))) if checking < 2 => {
                let output = verified.clone();
                let layout = agent.layout.clone();
                checking += 1;
                std::thread::spawn(move || {
                    let error = check_piece(&layout, &key, chunk, &manifest)
                        .err()
                        .map(|error| error.to_string());
                    let _ = output.send(AgentReply::PieceChecked { key, chunk, error });
                });
            }
            Ok(Ok(Some(AgentRequest::FetchSource {
                key,
                manifest,
                peer,
            }))) => {
                let _ = fetch.send((key, manifest, peer));
            }
            Ok(Ok(Some(
                request @ (AgentRequest::VerifySource { .. } | AgentRequest::ImportSource { .. }),
            ))) if checking < 2 => {
                let output = verified.clone();
                let layout = agent.layout.clone();
                checking += 1;
                std::thread::spawn(move || {
                    let (key, manifest, uploaded) = match request {
                        AgentRequest::VerifySource { key, manifest } => (key, manifest, None),
                        AgentRequest::ImportSource {
                            key,
                            manifest,
                            uploaded,
                        } => (key, manifest, Some(uploaded)),
                        _ => unreachable!(),
                    };
                    let error = check_staged(&layout, &key, &manifest, uploaded.as_deref())
                        .err()
                        .map(|error| error.to_string());
                    let _ = output.send(AgentReply::SourceChecked { key, error });
                });
            }
            Ok(Ok(Some(request))) => {
                let result = handle(
                    request,
                    &registry,
                    agent,
                    facts.ffmpeg_version.as_deref(),
                    &worker_command,
                    &mut workers,
                );
                let reply = result.unwrap_or_else(|error| AgentReply::Error {
                    message: error.to_string(),
                });
                if let AgentReply::Started { lease } = &reply {
                    reported.insert(*lease, LeaseState::Running);
                }
                say(&reply)?;
            }
            Ok(Ok(None)) | Err(mpsc::RecvTimeoutError::Disconnected) => return Ok(()),
            Ok(Err(error)) => return Err(error),
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
        if Instant::now() < next_poll {
            continue;
        }
        next_poll = Instant::now() + POLL;
        while let Ok(result) = checks.try_recv() {
            checking -= 1;
            say(&result)?;
        }
        while let Ok(result) = arrivals.try_recv() {
            say(&result)?;
        }
        while let Ok((lease, error)) = collections.try_recv() {
            importing.remove(&lease);
            say(&AgentReply::Collected { lease, error })?;
        }
        workers
            .retain_mut(|child: &mut Child| child.try_wait().is_ok_and(|status| status.is_none()));
        let inventory = registry.update(|records| Ok(inventory(records)))?;
        for (&lease, state) in &inventory {
            if reported.get(&lease) != Some(state) {
                say(&reply(lease, state.clone()))?;
            }
            if *state == LeaseState::Running
                && let Ok(value) =
                    read_json::<Progress>(&registry.task_folder(lease).join("progress.json"))
                && progress.get(&lease) != Some(&value)
            {
                progress.insert(lease, value.clone());
                say(&AgentReply::Progress {
                    lease,
                    progress: value,
                })?;
            }
        }
        progress.retain(|lease, _| inventory.get(lease) == Some(&LeaseState::Running));
        reported = inventory;
        if last_stats.is_none_or(|at: Instant| at.elapsed() >= Duration::from_secs(1)) {
            let stats = AgentStats {
                mem_available_mib: mem_available_mib(),
                scratch_free_bytes: statvfs(agent.layout.root.as_path()).ok().map(|stat| {
                    // Smaller than u64 on some systems.
                    #[allow(clippy::useless_conversion)]
                    u64::from(stat.blocks_available()).saturating_mul(stat.fragment_size())
                }),
                host: sampler
                    .sample()
                    .map(|stats| Box::new(limited.show(&registry, stats))),
                gpus: sampler.gpus(),
                sensors: sensors.sample(),
                others: registry.limits()?.others.and_then(|names| {
                    let sessions = sessions(&registry).ok()?;
                    others.sample(&sessions, &names)
                }),
            };
            say(&AgentReply::Stats { stats })?;
            last_stats = Some(Instant::now());
        }
    }
}

/// The sessions of the running tasks.
fn sessions(registry: &Registry) -> io::Result<BTreeSet<i32>> {
    registry.update(|records| {
        let running = records
            .iter()
            .filter(|record| record.state == LeaseState::Running);
        Ok(running.map(|record| record.process.pid).collect())
    })
}

/// The CPUs that tasks are limited to, for the host's stats.
#[derive(Default)]
struct Limited {
    cpus: Vec<u16>,
    cores: u32,
}

impl Limited {
    fn show(&mut self, registry: &Registry, mut stats: HostStats) -> HostStats {
        let Some(chosen) = registry.limits().ok().and_then(|limits| limits.cpus) else {
            return stats;
        };
        if self.cpus != chosen {
            let cpus: Vec<_> = chosen.iter().map(|&cpu| usize::from(cpu)).collect();
            self.cores = cpus::cores(&cpus).map_or(0, |cores| cores.len() as u32);
            self.cpus = chosen;
        }
        stats.allowed.clone_from(&self.cpus);
        stats.cores = self.cores;
        stats
    }
}

fn inventory(records: &[Record]) -> BTreeMap<Lease, LeaseState> {
    records
        .iter()
        .map(|record| (record.lease, record.state.clone()))
        .collect()
}

fn reply(lease: Lease, state: LeaseState) -> AgentReply {
    match state {
        LeaseState::Running => AgentReply::Started { lease },
        LeaseState::Done { manifest } => AgentReply::Done { lease, manifest },
        LeaseState::Failed { class, message } => AgentReply::Failed {
            lease,
            class,
            message,
        },
        LeaseState::Cancelled => AgentReply::Cancelled { lease },
    }
}

fn handle(
    request: AgentRequest,
    registry: &Registry,
    agent: &Agent,
    version: Option<&str>,
    worker_command: &impl Fn(Lease) -> Command,
    workers: &mut Vec<Child>,
) -> io::Result<AgentReply> {
    match request {
        AgentRequest::Hello { .. }
        | AgentRequest::SetSensors { .. }
        | AgentRequest::Collect { .. } => Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "session already initialized",
        )),
        AgentRequest::Assign { assignment } => {
            assign(registry, &assignment, version, worker_command, workers)
        }
        AgentRequest::Cancel { lease } => registry.update(|records| {
            let record = lookup_mut(records, lease)?;
            if record.state == LeaseState::Running {
                record.cancel = true;
                if record.ready {
                    record.process.signal(UnixSignal::SIGTERM)?;
                }
                return Ok(AgentReply::ControlAccepted { lease });
            }
            Ok(reply(lease, record.state.clone()))
        }),
        AgentRequest::Signal { lease, signal } => registry.update(|records| {
            let record = lookup_mut(records, lease)?;
            if record.state == LeaseState::Running {
                record.paused = signal == Signal::Pause;
                let signal = match signal {
                    Signal::Pause => UnixSignal::SIGUSR1,
                    Signal::Resume => UnixSignal::SIGUSR2,
                };
                if record.ready {
                    record.process.signal(signal)?;
                }
                return Ok(AgentReply::ControlAccepted { lease });
            }
            Ok(reply(lease, record.state.clone()))
        }),
        AgentRequest::SetLimits { limits } => Ok(match apply_limits(registry, limits) {
            Ok(applied) => applied,
            Err(error) => AgentReply::LimitsRejected {
                message: error.to_string(),
            },
        }),
        AgentRequest::PrepareSource { key } => {
            let error = (|| {
                let source = source_path(&agent.layout, &key)?;
                let folder = source.parent().expect("source folder");
                ensure_cache_directory(folder.parent().expect("source cache"))?;
                ensure_cache_directory(folder)?;
                ensure_cache_directory(&agent.layout.source_uploads())
            })()
            .err()
            .map(|error| error.to_string());
            Ok(AgentReply::SourceReady { key, error })
        }
        AgentRequest::PreparePiece { key, chunk } => {
            let error = source_path(&agent.layout, &key)
                .and_then(|_| {
                    let piece = agent.layout.piece(&key, chunk);
                    let folder = piece.parent().expect("piece folder");
                    ensure_cache_directory(folder.parent().expect("pieces"))?;
                    ensure_cache_directory(folder)?;
                    // An earlier piece of this chunk, sent before a coordinator restart.
                    agent.drop_piece(&key, chunk)
                })
                .err()
                .map(|error| error.to_string());
            Ok(AgentReply::PieceReady { key, chunk, error })
        }
        AgentRequest::VerifyPiece { key, chunk, .. } => Ok(AgentReply::PieceChecked {
            key,
            chunk,
            error: Some("two checks are already running".into()),
        }),
        AgentRequest::DropPiece { key, chunk } => {
            let error = source_path(&agent.layout, &key)
                .and_then(|_| agent.drop_piece(&key, chunk))
                .err()
                .map(|error| error.to_string());
            Ok(AgentReply::PieceDropped { key, chunk, error })
        }
        AgentRequest::FetchSource { key, .. }
        | AgentRequest::VerifySource { key, .. }
        | AgentRequest::ImportSource { key, .. } => Ok(AgentReply::SourceChecked {
            key,
            error: Some("two source checks are already running".into()),
        }),
        AgentRequest::EvictSource { key, staged } => {
            let error = registry
                .update(|records| {
                    for record in records
                        .iter()
                        .filter(|row| row.state == LeaseState::Running)
                    {
                        let assignment: Assignment =
                            read_json(&registry.task_folder(record.lease).join("assignment.json"))?;
                        if assignment.spec.source_key() == key {
                            return Err(io::Error::other("source is in use by a detached task"));
                        }
                    }
                    evict_source(&agent.layout, &key, staged)
                })
                .err()
                .map(|error| error.to_string());
            Ok(AgentReply::SourceEvicted { key, error })
        }
        AgentRequest::Release { job } => registry.update(|records| {
            if job <= 0
                || records
                    .iter()
                    .any(|record| record.lease.job == job && record.state == LeaseState::Running)
            {
                return Err(io::Error::other("cannot release an invalid or running job"));
            }
            for dir in [agent.layout.job_dir(job), registry.job_folder(job)] {
                match fs::remove_dir_all(dir) {
                    Ok(()) => {}
                    Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                    Err(error) => return Err(error),
                }
            }
            let uploads = agent.layout.mux_uploads();
            if let Ok(entries) = fs::read_dir(uploads) {
                let prefix = format!("{job}.");
                for entry in entries {
                    let entry = entry?;
                    if entry
                        .file_name()
                        .as_encoded_bytes()
                        .starts_with(prefix.as_bytes())
                        && entry.file_type()?.is_file()
                    {
                        files::remove_durably(&entry.path())?;
                    }
                }
            }
            records.retain(|record| record.lease.job != job);
            Ok(AgentReply::Released { job })
        }),
        AgentRequest::Clean => {
            let cleaned = registry.update(|records| {
                if records
                    .iter()
                    .any(|record| record.state == LeaseState::Running)
                {
                    return Err(io::Error::other("tasks still run here"));
                }
                let freed = clean(&agent.layout)?;
                records.clear();
                Ok(freed)
            });
            Ok(match cleaned {
                Ok(bytes) => AgentReply::Cleaned { bytes, error: None },
                Err(error) => AgentReply::Cleaned {
                    bytes: 0,
                    error: Some(error.to_string()),
                },
            })
        }
        AgentRequest::Ping { sequence } => Ok(AgentReply::Pong { sequence }),
    }
}

/// Removes what xdis2 made on this machine: sources, pieces, jobs, uploads, scripts and copied
/// agents. Whatever else is in the folder stays, and links are removed, not followed. The
/// agent's own folder with the lease inventory stays until the session ends; it is tiny.
fn clean(layout: &xdis_pipeline::Layout) -> io::Result<u64> {
    let mut freed = 0;
    for path in [
        layout.root.join("sources"),
        layout.source_uploads(),
        layout.root.join("pieces"),
        layout.root.join("jobs"),
        layout.root.join("agent/jobs"),
        layout.mux_uploads(),
        layout.runtime(),
        layout.root.join("bin"),
    ] {
        let kind = match fs::symlink_metadata(&path) {
            Ok(metadata) => metadata.file_type(),
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error),
        };
        if kind.is_dir() {
            freed += size_of_tree(&path)?;
            fs::remove_dir_all(&path)?;
        } else {
            fs::remove_file(&path)?;
        }
    }
    Ok(freed)
}

fn size_of_tree(folder: &std::path::Path) -> io::Result<u64> {
    let mut bytes = 0;
    for entry in fs::read_dir(folder)? {
        let entry = entry?;
        let metadata = entry.metadata()?;
        bytes += if metadata.is_dir() {
            size_of_tree(&entry.path())?
        } else {
            metadata.len()
        };
    }
    Ok(bytes)
}

fn collect(
    layout: &xdis_pipeline::Layout,
    input: MuxInput,
    size: u64,
    xxh3: &str,
    uploaded: bool,
) -> io::Result<()> {
    let lease = input.lease;
    if lease.job <= 0 || lease.task <= 0 || lease.epoch <= 0 {
        return Err(io::Error::other("invalid lease for collected artifact"));
    }
    let target = layout
        .collected(lease.job, lease.task, lease.epoch, input.kind)
        .ok_or_else(|| io::Error::other("only encodes, audio and subtitles can be collected"))?;
    let upload = uploaded.then(|| layout.mux_upload(lease.job, lease.task, lease.epoch));
    let source = match &upload {
        Some(path) => path.clone(),
        None => layout
            .artifact(lease.job, input.kind, input.ordinal)
            .expect("collectible artifact"),
    };
    let check = |path: &std::path::Path| -> io::Result<()> {
        if !fs::symlink_metadata(path)?.is_file()
            || files::hash_file(path)? != (size, xxh3.to_owned())
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "collected artifact does not match its manifest",
            ));
        }
        Ok(())
    };
    match fs::symlink_metadata(&target) {
        Ok(_) => check(&target)?,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            check(&source)?;
            let folder = layout.collection(lease.job);
            let job = layout.job_dir(lease.job);
            let jobs = job.parent().expect("jobs directory");
            for path in [jobs, &job, &folder] {
                ensure_cache_directory(path)?;
            }
            File::open(&source)?.sync_all()?;
            files::link_no_replace(&source, &target)?;
            File::open(&job)?.sync_all()?;
            File::open(jobs)?.sync_all()?;
            File::open(&layout.root)?.sync_all()?;
        }
        Err(error) => return Err(error),
    }
    if let Some(upload) = upload {
        files::remove_durably(&upload)?;
    }
    Ok(())
}

fn fetch_source(
    layout: &xdis_pipeline::Layout,
    key: &str,
    manifest: &Manifest,
    peer: &PeerCopy,
) -> io::Result<()> {
    if manifest.path != source_path(layout, key)? {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid staged source path",
        ));
    }
    let mut from = std::ffi::OsString::from(format!("{}:", peer.address));
    from.push(&peer.path);
    // Nobody can answer a question here, and a peer that is gone must not hold the source up.
    let mut shell = x_hosts::ssh::sh_quote_os(x_hosts::ssh::program().as_os_str());
    shell.push(" -o BatchMode=yes -o ConnectTimeout=10 -o ServerAliveInterval=15");
    let mut transfer = Transfer::new(from, &manifest.path)
        .arg("--no-fallback")
        .arg("--partial")
        .arg("--checksum")
        .arg("-t")
        .rsh(shell)
        .rsync_path(&peer.program);
    if peer.limit > 0 {
        transfer = transfer.arg(format!("--bwlimit={}b", peer.limit));
    }
    let report = transfer.run(&Cancel::new(), |_| {});
    if !report.success() {
        return Err(io::Error::other(report.describe()));
    }
    check_staged(layout, key, manifest, None)
}

fn check_staged(
    layout: &xdis_pipeline::Layout,
    key: &str,
    manifest: &Manifest,
    uploaded: Option<&std::path::Path>,
) -> io::Result<()> {
    if manifest.path != source_path(layout, key)? {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid staged source path",
        ));
    }
    let upload = match uploaded {
        Some(relative)
            if !relative.as_os_str().is_empty()
                && relative
                    .components()
                    .all(|part| matches!(part, std::path::Component::Normal(_))) =>
        {
            let root = layout.source_uploads();
            let path = root.join(relative);
            if !fs::symlink_metadata(&root)?.is_dir()
                || !path.canonicalize()?.starts_with(root.canonicalize()?)
            {
                return Err(io::Error::other(
                    "source upload is outside the upload directory",
                ));
            }
            Some(path)
        }
        Some(_) => return Err(io::Error::other("invalid source upload path")),
        None => None,
    };
    let path = upload.as_deref().unwrap_or(&manifest.path);
    if !fs::symlink_metadata(path)?.is_file() {
        return Err(io::Error::other("staged source is not a regular file"));
    }
    let (size, hash) = files::hash_file(path)?;
    if size != manifest.size || hash != manifest.xxh3 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "staged source does not match its manifest",
        ));
    }
    if let Some(upload) = upload {
        File::open(&upload)?.sync_all()?;
        fs::rename(upload, &manifest.path)?;
        File::open(manifest.path.parent().expect("source has a directory"))?.sync_all()?;
    }
    Ok(())
}

/// A sent piece, at its place, and the bytes that were sent (G27).
fn check_piece(
    layout: &xdis_pipeline::Layout,
    key: &str,
    chunk: u32,
    manifest: &Manifest,
) -> io::Result<()> {
    source_path(layout, key)?;
    if manifest.path != layout.piece(key, chunk) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid piece path",
        ));
    }
    if !fs::symlink_metadata(&manifest.path)?.is_file() {
        return Err(io::Error::other("the piece is not a regular file"));
    }
    let (size, hash) = files::hash_file(&manifest.path)?;
    if size != manifest.size || hash != manifest.xxh3 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "the piece does not match its manifest",
        ));
    }
    Ok(())
}

fn source_path(layout: &xdis_pipeline::Layout, key: &str) -> io::Result<std::path::PathBuf> {
    if key.len() == 24 && key.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        Ok(layout.source_dir(key).join("source.mkv"))
    } else {
        Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid source cache key",
        ))
    }
}

fn ensure_cache_directory(path: &std::path::Path) -> io::Result<()> {
    fs::create_dir_all(path)?;
    if fs::symlink_metadata(path)?.is_dir() {
        Ok(())
    } else {
        Err(io::Error::other("source cache path is not a directory"))
    }
}

fn evict_source(layout: &xdis_pipeline::Layout, key: &str, staged: bool) -> io::Result<()> {
    let source = source_path(layout, key)?;
    let folder = source.parent().expect("source folder");
    for directory in [folder.parent().expect("source cache"), folder] {
        match fs::symlink_metadata(directory) {
            Ok(metadata) if metadata.is_dir() => {}
            Ok(_) => return Err(io::Error::other("source cache path is not a directory")),
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error),
        }
    }
    if staged {
        fs::remove_dir_all(folder)?;
    } else {
        // A source opened from the library needs only its BestSource index cleared.
        for file in fs::read_dir(folder)? {
            let file = file?;
            let name = file.file_name();
            if name == "index.json" || name.as_encoded_bytes().starts_with(b"source-index.") {
                files::remove_durably(&file.path())?;
            }
        }
    }
    File::open(folder.parent().expect("source cache"))?.sync_all()
}

fn lookup_mut(records: &mut [Record], lease: Lease) -> io::Result<&mut Record> {
    records
        .iter_mut()
        .find(|record| record.lease == lease)
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "unknown lease"))
}

fn assign(
    registry: &Registry,
    assignment: &Assignment,
    version: Option<&str>,
    command: &impl Fn(Lease) -> Command,
    workers: &mut Vec<Child>,
) -> io::Result<AgentReply> {
    let lease = assignment.lease;
    if lease.job <= 0 || lease.task <= 0 || lease.epoch <= 0 {
        return Err(io::Error::other("lease ids and epoch must be positive"));
    }
    let refused = |message: String| AgentReply::Refused { lease, message };
    registry.update(|records| {
        if let Some(record) = records.iter().find(|record| record.lease == lease) {
            return Ok(reply(lease, record.state.clone()));
        }
        if records.iter().any(|record| {
            record.lease.job == lease.job
                && record.lease.task == lease.task
                && (record.lease.epoch > lease.epoch || record.state == LeaseState::Running)
        }) {
            return Ok(refused("a newer or running lease owns this task".into()));
        }
        if version != Some(assignment.spec.ffmpeg_version.as_str()) {
            return Ok(AgentReply::Failed {
                lease,
                class: FailureClass::Capability,
                message: format!(
                    "this host's FFmpeg is {}; task requires {}",
                    version.unwrap_or("unavailable"),
                    assignment.spec.ffmpeg_version
                ),
            });
        }
        let limits = registry.limits()?;
        let now = now_ms();
        let recent = records
            .iter()
            .filter(|record| {
                now.saturating_sub(record.started_ms) < RESERVATION_WINDOW.as_millis() as u64
            })
            .fold(0u64, |sum, record| sum.saturating_add(record.memory_mib));
        let reservation = if matches!(assignment.task, Task::Encode(_) | Task::EncodePiece { .. }) {
            assignment.spec.encode_memory_mib()
        } else {
            0
        };
        let memory = Memory {
            free_mib: mem_available_mib(),
            floor_mib: limits.min_free_mib,
            recent_mib: recent,
        };
        if !memory.allows(reservation) {
            return Ok(refused(format!(
                "insufficient memory (need {} MiB, free {:?})",
                memory.required(reservation),
                memory.free_mib
            )));
        }
        let folder = registry.task_folder(lease);
        fs::create_dir_all(&folder)?;
        write_json(&folder.join("assignment.json"), assignment)?;
        let log = File::create(folder.join("worker.log"))?;
        let mut worker = command(lease)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(log)
            .spawn()?;
        let process = match Process::get(worker.id() as i32) {
            Ok(process) => process,
            Err(error) => {
                let _ = worker.kill();
                let _ = worker.wait();
                return Err(error);
            }
        };
        workers.push(worker);
        records.push(Record {
            lease,
            process,
            instance: Some(registry.instance.clone()),
            state: LeaseState::Running,
            cancel: false,
            ready: false,
            paused: false,
            memory_mib: reservation,
            started_ms: now,
        });
        Ok(AgentReply::Started { lease })
    })
}

/// Keeps the limits for tasks to come and applies them to the running ones. The answer has the CPUs
/// that were chosen, and whether running tasks keep a low priority that cannot be raised.
fn apply_limits(registry: &Registry, mut limits: Limits) -> io::Result<AgentReply> {
    let choice = match (&limits.choice, limits.cores) {
        (Some(choice), _) => Some(choice.parse::<cpus::Choice>().map_err(io::Error::other)?),
        (None, Some(count)) => Some(cpus::Choice::Cores(count)),
        (None, None) => None,
    };
    if let Some(choice) = choice.filter(|choice| *choice != cpus::Choice::All) {
        if limits.cpus.is_some() {
            return Err(io::Error::other(
                "choose either physical cores or logical CPUs",
            ));
        }
        let allowed = cpus::allowed().map_err(io::Error::other)?;
        let cores = cpus::cores(&allowed).map_err(io::Error::other)?;
        let chosen = cpus::pick(&cores, choice, cpus::fast_cpus(&allowed).as_deref())
            .map_err(|error| io::Error::other(format!("cores={choice}: {error}")))?;
        limits.cpus = Some(
            chosen
                .into_iter()
                .map(u16::try_from)
                .collect::<Result<_, _>>()
                .map_err(io::Error::other)?,
        );
    }
    (limits.cores, limits.choice) = (None, None);
    if limits.cpus.as_ref().is_some_and(Vec::is_empty) {
        return Err(io::Error::other("CPU list must not be empty"));
    }
    let share = hold_share(registry, &mut limits)?;
    let lagging = registry.update(|records| {
        let before = registry.limits()?;
        registry.write_limits(&limits)?;
        let mut lagging = false;
        // A worker that is not ready yet takes the lock next, and reads the new limits.
        for record in records
            .iter()
            .filter(|record| record.state == LeaseState::Running && record.ready)
        {
            let session = record.process.pid;
            if limits.cpus != before.cpus {
                let cpus = match &limits.cpus {
                    Some(cpus) => cpus.iter().map(|&cpu| usize::from(cpu)).collect(),
                    None => cpus::allowed().map_err(io::Error::other)?,
                };
                cpus::pin_session(session, &cpus)
                    .map_err(|error| io::Error::other(format!("{error:#}")))?;
            }
            // Also when nothing changed: a task may still lag behind an earlier change.
            if limits.yields || before.yields {
                system::set_yields(session, limits.yields)?;
            }
            lagging |= !limits.yields && system::yields(session);
            if limits.cpu.is_some() {
                quota::hold(session).map_err(|error| io::Error::other(format!("{error:#}")))?;
            }
        }
        Ok(lagging)
    })?;
    Ok(AgentReply::LimitsSet {
        cpus: limits.cpus,
        lagging,
        share,
    })
}

/// Makes the control group for `limits.cpu`. Where the system has none for us, it becomes fewer
/// cores, and `cpu` is left empty: then no task has to go into a group.
fn hold_share(registry: &Registry, limits: &mut Limits) -> io::Result<Option<Share>> {
    let Some(percent) = limits.cpu else {
        // The group stays with the tasks in it, and lets them go on as they like.
        if registry.limits()?.cpu.is_some() {
            quota::set(None, 0).map_err(|error| io::Error::other(format!("{error:#}")))?;
        }
        return Ok(None);
    };
    let threads = std::thread::available_parallelism()?.get();
    let Err(why) = quota::set(Some(percent), threads) else {
        return Ok(Some(Share {
            by: "control group".into(),
            why: None,
        }));
    };
    limits.cpu = None;
    if registry.limits()?.cpu.is_some() {
        // Both together would be less than was asked for.
        let _ = quota::set(None, 0);
    }
    let chosen = fewer_cores(percent, limits.cpus.as_deref()).map_err(|error| {
        io::Error::other(format!(
            "no control group ({why:#}), and no choice of cores: {error:#}"
        ))
    })?;
    limits.cpus = Some(chosen);
    Ok(Some(Share {
        by: "fewer cores".into(),
        why: Some(format!("{why:#}")),
    }))
}

/// CPUs that make up `percent` of the machine's cores, out of `within`.
fn fewer_cores(percent: u8, within: Option<&[u16]>) -> anyhow::Result<Vec<u16>> {
    let allowed = cpus::allowed()?;
    let all = cpus::cores(&allowed)?.len();
    let within = match within {
        Some(cpus) => cpus.iter().map(|&cpu| cpu.into()).collect(),
        None => allowed,
    };
    let within = cpus::cores(&within)?;
    let count = quota::cores(percent, all).min(within.len());
    let chosen =
        cpus::pick(&within, cpus::Choice::Cores(count as u32), None).map_err(anyhow::Error::msg)?;
    Ok(chosen
        .into_iter()
        .map(u16::try_from)
        .collect::<Result<_, _>>()?)
}

/// The limits of a worker that is about to start its tools, for its own session.
fn limit_self(limits: &Limits) -> Result<(), TaskError> {
    let me = std::process::id() as i32;
    if let Some(chosen) = &limits.cpus {
        let chosen: Vec<_> = chosen.iter().map(|&cpu| usize::from(cpu)).collect();
        cpus::pin_session(me, &chosen).map_err(|error| {
            crate::failed(
                FailureClass::Capability,
                format!("set CPU affinity: {error:#}"),
            )
        })?;
    }
    if limits.yields {
        system::set_yields(me, true).map_err(crate::process::io_failed)?;
    }
    if limits.cpu.is_some() {
        quota::hold(me).map_err(|error| {
            crate::failed(
                FailureClass::Capability,
                format!("limit the processor: {error:#}"),
            )
        })?;
    }
    Ok(())
}

/// Runs in a child with no stdio connection to the fleet. The registry lock ensures the lease
/// was committed before any tool starts. A new session can adopt it by its recorded identity.
pub fn worker(mut agent: Agent, lease: Lease) -> io::Result<()> {
    let cancel = CancelToken::new();
    cancel.register_signals()?;
    setsid()?;
    let registry = Registry::open(&agent.layout)?;
    let process = Process::get(std::process::id() as i32)?;
    // In one step with `ready`: a change of the limits finds this worker either ready, and applies
    // to it, or not yet, and is what it reads here.
    let limited = registry.update(|records| {
        let record = lookup_mut(records, lease)?;
        if record.process != process || record.state != LeaseState::Running {
            return Err(io::Error::other("this process does not own the lease"));
        }
        if record.cancel {
            cancel.cancel();
        }
        cancel.set_paused(record.paused);
        record.ready = true;
        let limits = registry.limits()?;
        agent.lp = limits.lp;
        Ok(limit_self(&limits))
    })?;
    let folder = registry.task_folder(lease);
    let result = (|| {
        if cancel.is_cancelled() {
            return Err(TaskError::Cancelled);
        }
        let assignment: Assignment =
            read_json(&folder.join("assignment.json")).map_err(crate::process::io_failed)?;
        validate_assignment(&agent.layout, lease, &assignment)?;
        limited?;
        if !matches!(assignment.task, Task::EncodePiece { .. }) {
            // A piece was checked against its hash when it came, and is checked frame by frame.
            verify_source(&assignment)?;
        }
        let time = Mutex::new(None);
        agent.run_on(
            lease.job,
            &assignment.spec,
            &assignment.source,
            &assignment.task,
            &cancel,
            &|progress| {
                let mut time = time.lock().unwrap();
                if time.is_none_or(|at: Instant| at.elapsed() >= POLL) {
                    if let Ok(bytes) = serde_json::to_vec(progress) {
                        let _ = files::write_atomic(&folder.join("progress.json"), &bytes);
                    }
                    *time = Some(Instant::now());
                }
            },
        )
    })();
    registry.update(|records| {
        let record = lookup_mut(records, lease)?;
        if record.process != process || record.state != LeaseState::Running {
            return Err(io::Error::other("this process no longer owns the lease"));
        }
        record.state = match result {
            Ok(manifest) => LeaseState::Done { manifest },
            Err(TaskError::Cancelled) => LeaseState::Cancelled,
            Err(TaskError::Failed { class, message }) => LeaseState::Failed { class, message },
        };
        Ok(())
    })
}

fn validate_assignment(
    layout: &xdis_pipeline::Layout,
    lease: Lease,
    assignment: &Assignment,
) -> Result<(), TaskError> {
    let valid = match &assignment.task {
        Task::Encode(chunk) => assignment.spec.decision.chunks.contains(chunk),
        Task::EncodePiece { chunk, fingerprint } => {
            assignment.spec.decision.chunks.contains(chunk)
                && fingerprint.chunk == chunk.index
                && fingerprint.count == chunk.count
                && assignment.source == layout.piece(&assignment.spec.source_key(), chunk.index)
        }
        Task::Subs(track) => assignment.spec.decision.subtitles.contains(track),
        Task::Audio => xdis_pipeline::commands::has_audio_task(&assignment.spec),
        Task::Index | Task::Mux | Task::MuxCollected(_) => true,
    };
    if valid && lease == assignment.lease {
        Ok(())
    } else {
        Err(check_failed(
            "assignment doesn't match the lease and frozen spec".into(),
        ))
    }
}

fn verify_source(assignment: &Assignment) -> Result<(), TaskError> {
    let metadata = fs::metadata(&assignment.source).map_err(crate::process::io_failed)?;
    let actual = probe::source_id(&metadata);
    let expected = assignment.spec.source_id;
    let same = if assignment.source == assignment.spec.source {
        actual == expected
    } else {
        // A staged or shared mount can have a different device or inode. The transfer's full
        // digest is verified by the coordinator; this check catches a subsequent replacement.
        actual.size == expected.size && actual.mtime_ns == expected.mtime_ns
    };
    if metadata.is_file()
        && same
        && (match &assignment.spec.source_sample {
            Some(expected) => {
                files::source_sample(&assignment.source).map_err(crate::process::io_failed)?
                    == *expected
            }
            None => true,
        })
    {
        return Ok(());
    }
    Err(check_failed(
        "the source changed since the job was planned".into(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A session whose state files are locked, as when a sync on a busy disk does not end, and
    /// which has `stuck` to come around. Says whether a heartbeat sent after `wait` is answered
    /// `within` some time while the lock is held, and whether any is once it is free again.
    fn heartbeats(stuck: Duration, wait: Duration, within: Duration) -> (bool, bool) {
        let scratch = tempfile::tempdir().unwrap();
        let layout = xdis_pipeline::Layout::new(scratch.path());
        let tools = xdis_pipeline::ResolvedTools::with_runtime(&Default::default(), None);
        let agent = Agent::new("north", tools, layout).unwrap();
        let facts: AgentFacts = serde_json::from_value(serde_json::json!({
            "host": "north", "build": "", "target": "", "tools": [],
        }))
        .unwrap();
        let state = agent.layout.root.join("agent/tasks.lock");
        let (here, there) = std::os::unix::net::UnixStream::pair().unwrap();
        let input = io::BufReader::new(there.try_clone().unwrap());
        std::thread::spawn(move || {
            let worker = |_| Command::new("false");
            session(&agent, facts, input, there, worker, stuck)
        });
        let mut requests = here.try_clone().unwrap();
        let mut replies = io::BufReader::new(here.try_clone().unwrap());
        xdis_wire::write(&mut requests, &AgentRequest::Hello { version: VERSION }).unwrap();
        let hello = xdis_wire::read(&mut replies).unwrap();
        assert!(matches!(hello, Some(AgentReply::Hello { .. })), "{hello:?}");

        let mut answered = |sequence, within| {
            xdis_wire::write(&mut requests, &AgentRequest::Ping { sequence }).unwrap();
            here.set_read_timeout(Some(within)).unwrap();
            loop {
                match xdis_wire::read(&mut replies) {
                    Ok(Some(AgentReply::Pong { sequence: found })) if found == sequence => {
                        return true;
                    }
                    Ok(Some(_)) => {}
                    Ok(None) => panic!("the session ended"),
                    Err(_) => return false,
                }
            }
        };
        let lock = File::open(state).unwrap();
        lock.lock().unwrap();
        std::thread::sleep(wait);
        let during = answered(1, within);
        drop(lock);
        let after = (2..60).any(|sequence| answered(sequence, POLL));
        (during, after)
    }

    #[test]
    fn an_agent_that_waits_for_its_disk_answers_heartbeats() {
        let (stuck, within) = (Duration::from_secs(600), Duration::from_secs(60));
        assert_eq!(heartbeats(stuck, POLL * 3, within), (true, true));
    }

    #[test]
    fn a_stuck_agent_answers_no_heartbeats_until_it_goes_on() {
        assert_eq!(heartbeats(POLL * 3, POLL * 6, POLL * 3), (false, true));
    }

    #[test]
    fn cleaning_removes_only_what_xdis2_made() {
        let scratch = tempfile::tempdir().unwrap();
        let library = scratch.path().join("library");
        fs::create_dir(&library).unwrap();
        fs::write(library.join("film.mkv"), b"mine").unwrap();
        let layout = xdis_pipeline::Layout::new(scratch.path());
        let write = |path: std::path::PathBuf, bytes: &[u8]| {
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, bytes).unwrap();
        };
        write(layout.source_dir("abc").join("source.mkv"), &[0; 1000]);
        write(layout.chunk(1, 0), &[0; 200]);
        write(layout.root.join("bin/xdis2-1"), &[0; 30]);
        write(layout.root.join("notes.txt"), b"mine");
        std::os::unix::fs::symlink(&library, layout.root.join("pieces")).unwrap();
        std::os::unix::fs::symlink(&library, layout.root.join("sources/linked")).unwrap();
        let link = fs::symlink_metadata(layout.root.join("sources/linked"))
            .unwrap()
            .len();
        assert_eq!(clean(&layout).unwrap(), 1230 + link);
        assert_eq!(clean(&layout).unwrap(), 0);
        assert!(library.join("film.mkv").exists());
        let left: Vec<_> = fs::read_dir(&layout.root)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(left, ["notes.txt"]);
    }
}
