//! Probe each host with a separate agent, transfer the sample and verify its encoded chunk.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail, ensure};
use serde::Serialize;

use xdis_core::Spec;
use xdis_pipeline::{Layout, ResolvedTools, check, files, probe};
use xdis_wire::{AgentReply, AgentRequest, Assignment, Lease, Manifest, Task, VERSION};
use xs_engine::api::Cancel;

use crate::{
    deploy,
    host::{self, Connection, Message, Target, shell_program},
    transfer::Remote,
};

#[derive(Serialize)]
pub struct Check {
    pub name: &'static str,
    pub ok: bool,
    pub detail: String,
}

#[derive(Serialize)]
pub struct HostReport {
    pub host: String,
    pub checks: Vec<Check>,
}

/// A report that is told on while it grows.
struct Report<'a> {
    on_check: &'a dyn Fn(&str, &Check),
    done: HostReport,
}

impl Report<'_> {
    fn check(&mut self, name: &'static str, ok: bool, detail: impl Into<String>) {
        let check = Check {
            name,
            ok,
            detail: detail.into(),
        };
        (self.on_check)(&self.done.host, &check);
        self.done.checks.push(check);
    }

    fn failed(&self) -> bool {
        self.done.checks.iter().any(|check| !check.ok)
    }
}

pub struct Options<'a> {
    pub executable: &'a Path,
    pub config: &'a Path,
    pub scratch: &'a Path,
    pub runtime_fingerprint: Option<&'a str>,
    pub hosts: &'a [String],
    /// The machines, if not those of hosts.toml: with one more, for example.
    pub fleet: Option<x_hosts::Hosts>,
    /// Stop with the first check that fails.
    pub strict: bool,
    pub on_check: &'a dyn Fn(&str, &Check),
}

pub fn run(options: Options<'_>, tools: &ResolvedTools, sample: &Spec) -> Result<Vec<HostReport>> {
    let work = tempfile::Builder::new().prefix("xdis2-doctor-").tempdir()?;
    let tag = work.path().file_name().context("missing diagnostic tag")?;
    let (size, hash) = files::hash_file(&sample.source)?;
    let build = files::hash_file(options.executable)?.1;
    let defaults = host::Defaults {
        ssh: work.path().join("ssh"),
        scratch: options.scratch.to_owned(),
        slots: 1,
        floor: 2048,
    };
    let targets = match &options.fleet {
        Some(hosts) => host::targets(hosts.clone(), &[], &defaults)?,
        None => host::load_targets(&defaults)?,
    };
    for name in options.hosts {
        ensure!(
            targets.iter().any(|host| &host.defaults.name == name),
            "unknown xdis host {name}"
        );
    }
    let mut reports = Vec::new();
    for target in targets {
        if !options.hosts.is_empty() && !options.hosts.contains(&target.defaults.name) {
            continue;
        }
        let mut report = Report {
            on_check: options.on_check,
            done: HostReport {
                host: target.defaults.name.clone(),
                checks: Vec::new(),
            },
        };
        if target.uses_xsh() {
            report.check("agent", false, "the doctor probe needs a separate agent scratch directory and currently runs locally or over SSH");
            reports.push(report.done);
            continue;
        }
        let scratch = target.scratch.join("xdis2/doctor").join(tag);
        let scratch = if target.remote.is_none() {
            std::path::absolute(xdis_pipeline::tools::expand(&scratch.to_string_lossy()))?
        } else {
            scratch
        };
        let run = Diagnostic {
            options: &options,
            scratch: &scratch,
            result: work.path().join(format!("{}.mkv", report.done.host)),
            tools,
            sample,
            source_size: size,
            source_hash: &hash,
            build: &build,
            target: &target,
        };
        run.inspect(&mut report);
        reports.push(report.done);
    }
    Ok(reports)
}

struct Diagnostic<'a> {
    options: &'a Options<'a>,
    scratch: &'a Path,
    result: PathBuf,
    tools: &'a ResolvedTools,
    sample: &'a Spec,
    source_size: u64,
    source_hash: &'a str,
    build: &'a str,
    target: &'a Target,
}

impl Diagnostic<'_> {
    fn inspect(&self, report: &mut Report<'_>) {
        let remote = self.target.remote();
        let reachable = remote
            .as_ref()
            .and_then(Remote::ssh)
            .map_or(Ok("local host".into()), |ssh| {
                deploy::run(ssh, "uname -sm").map(|out| out.trim().to_owned())
            });
        match reachable {
            Ok(platform) => report.check("reachable", true, platform),
            Err(error) => {
                report.check(
                    "reachable",
                    false,
                    format!("{error:#}. Check SSH, host keys and connectivity"),
                );
                return;
            }
        }

        let session = match self.connect(remote.as_ref()) {
            Ok(session) => session,
            Err(error) => {
                report.check(
                    "agent",
                    false,
                    format!("{error:#}. Check [host.xdis] scratch, xs and agent in hosts.toml"),
                );
                return;
            }
        };
        let ready = (|| -> Result<_> {
            let message =
                session.until(REPLY, |reply| matches!(reply, AgentReply::Hello { .. }))?;
            let AgentReply::Hello { version, facts, .. } = message else {
                unreachable!()
            };
            ensure!(
                version == VERSION && facts.host == self.target.defaults.name,
                "agent sent an incompatible hello"
            );
            Ok(facts)
        })();
        let facts = match ready {
            Ok(facts) => facts,
            Err(error) => {
                report.check("agent", false, format!("{error:#}. Install the current xdis2 build and verify its runtime and scratch"));
                return;
            }
        };
        let local_target = format!("{}-{}", std::env::consts::ARCH, std::env::consts::OS);
        let current = if facts.target == local_target {
            facts
                .build
                .split_once('+')
                .is_some_and(|(_, hash)| hash == self.build)
        } else {
            facts.build.split_once('+').is_some()
        };
        report.check(
            "agent",
            current,
            if current {
                format!("{} ({})", facts.build, facts.target)
            } else {
                format!(
                    "{} ({}). Deploy the current xdis2 build on this host",
                    facts.build, facts.target
                )
            },
        );
        let matches_runtime = self.options.runtime_fingerprint.is_some()
            && facts.runtime_fingerprint.as_deref() == self.options.runtime_fingerprint;
        report.check(
            "runtime",
            matches_runtime,
            if matches_runtime {
                facts.runtime_fingerprint.unwrap_or_default()
            } else {
                format!(
                    "found {}, expected {}. Build the runtime and push it to this host",
                    facts.runtime_fingerprint.as_deref().unwrap_or("no bundle"),
                    self.options
                        .runtime_fingerprint
                        .unwrap_or("a bundle on the coordinator")
                )
            },
        );
        let matches_ffmpeg =
            facts.ffmpeg_version.as_deref() == Some(self.sample.ffmpeg_version.as_str());
        report.check(
            "FFmpeg",
            matches_ffmpeg,
            if matches_ffmpeg {
                self.sample.ffmpeg_version.clone()
            } else {
                format!(
                    "found {}, expected {}. Check [tools] ffmpeg and the installed bundle",
                    facts.ffmpeg_version.as_deref().unwrap_or("no FFmpeg"),
                    self.sample.ffmpeg_version
                )
            },
        );

        let stats = session.until(REPLY, |reply| matches!(reply, AgentReply::Stats { .. }));
        match stats {
            Ok(AgentReply::Stats { stats }) if stats.scratch_free_bytes.is_some() => {
                let bytes = stats.scratch_free_bytes.unwrap_or_default();
                report.check(
                    "scratch",
                    bytes > self.source_size,
                    format!(
                        "{} bytes free at {}{}",
                        bytes,
                        facts.scratch_root.display(),
                        if bytes > self.source_size {
                            ""
                        } else {
                            ". Free space or move [host.xdis] scratch"
                        }
                    ),
                );
            }
            Ok(_) => report.check(
                "scratch",
                false,
                "cannot read scratch capacity. Check [host.xdis] scratch and its filesystem",
            ),
            Err(error) => report.check(
                "scratch",
                false,
                format!("{error:#}. The agent did not report its scratch capacity"),
            ),
        }
        if self.options.strict && report.failed() {
            return;
        }

        let key = self.sample.source_key();
        let layout = Layout {
            root: facts.scratch_root,
        };
        let source = layout.source_dir(&key).join("source.mkv");
        let push = self.stage(&session, remote.as_ref(), &key, &source);
        match push {
            Ok(()) => report.check("push", true, format!("{} checked bytes", self.source_size)),
            Err(error) => {
                report.check(
                    "push",
                    false,
                    format!("{error:#}. Check xs on the host and scratch permissions"),
                );
                return;
            }
        }
        let encoded = self.encode(&session, &source, facts.live_limits);
        let (chunk, manifest) = match encoded {
            Ok(result) => result,
            Err(error) => {
                report.check(
                    "encode",
                    false,
                    format!(
                        "{error:#}. Check FFmpeg, VapourSynth, the runtime and host limits in {}",
                        layout.root.display()
                    ),
                );
                return;
            }
        };
        report.check(
            "encode",
            true,
            format!("{} checked AV1 frames", chunk.count),
        );
        let pulled = self.pull(remote.as_ref(), &manifest, &chunk);
        match pulled {
            Ok(()) => report.check(
                "pull",
                true,
                format!(
                    "{} verified bytes and {} AV1 frames",
                    manifest.size, chunk.count
                ),
            ),
            Err(error) => {
                report.check(
                    "pull",
                    false,
                    format!("{error:#}. Check xs on the host and coordinator scratch"),
                );
                return;
            }
        }
        drop(session);
        if let Some(ssh) = remote.as_ref().and_then(Remote::ssh) {
            if let Some(path) = self.scratch.to_str() {
                let _ = deploy::run(ssh, &format!("rm -rf -- {}", shell_program(path)));
            }
        } else {
            let _ = std::fs::remove_dir_all(self.scratch);
        }
    }

    fn connect(&self, remote: Option<&Remote>) -> Result<Session> {
        let deployed = match remote {
            Some(remote) if self.target.executable.is_none() => Some(deploy::agent(
                remote,
                &self.target.scratch,
                self.options.executable,
            )?),
            _ => None,
        };
        let (tx, events) = mpsc::sync_channel(32);
        let command = self.target.command(
            self.options.executable,
            self.options.config,
            deployed.as_deref(),
            self.scratch,
        );
        let connection = host::connect(command, false, 0, 0, &tx)?;
        Ok(Session { connection, events })
    }

    fn stage(
        &self,
        session: &Session,
        remote: Option<&Remote>,
        key: &str,
        source: &Path,
    ) -> Result<()> {
        session.send(AgentRequest::PrepareSource {
            key: key.to_owned(),
        })?;
        let ready = session.until(REPLY, |reply| {
            matches!(reply,
                AgentReply::SourceReady { key: known, .. } if known == key
            )
        })?;
        if let AgentReply::SourceReady {
            error: Some(message),
            ..
        } = ready
        {
            bail!(message);
        }
        if let Some(remote) = remote {
            remote.run(
                self.sample.source.clone().into_os_string(),
                remote.path(source),
                &Cancel::new(),
            )?;
        } else {
            std::fs::copy(&self.sample.source, source)?;
            let times = std::fs::FileTimes::new()
                .set_modified(std::fs::metadata(&self.sample.source)?.modified()?);
            std::fs::File::open(source)?.set_times(times)?;
        }
        session.send(AgentRequest::VerifySource {
            key: key.to_owned(),
            manifest: Manifest {
                path: source.to_owned(),
                size: self.source_size,
                xxh3: self.source_hash.into(),
            },
        })?;
        let checked = session.until(REPLY, |reply| {
            matches!(reply,
                AgentReply::SourceChecked { key: known, .. } if known == key
            )
        })?;
        if let AgentReply::SourceChecked {
            error: Some(message),
            ..
        } = checked
        {
            bail!(message);
        }
        Ok(())
    }

    fn encode(
        &self,
        session: &Session,
        source: &Path,
        live: bool,
    ) -> Result<(xdis_core::Chunk, Manifest)> {
        session.send(AgentRequest::SetLimits {
            limits: self
                .target
                .limits(live, self.target.defaults.min_free_mib, None, None),
        })?;
        let reply = session.until(REPLY, |reply| {
            matches!(
                reply,
                AgentReply::LimitsSet { .. } | AgentReply::LimitsRejected { .. }
            )
        })?;
        if let AgentReply::LimitsRejected { message } = reply {
            bail!(message);
        }
        self.task(session, source, 1, Task::Index)?;
        let [chunk] = self.sample.decision.chunks.as_slice() else {
            bail!("the diagnostic sample must fit in one chunk");
        };
        let manifest = self
            .task(session, source, 2, Task::Encode(chunk.clone()))?
            .context("the agent did not return a chunk manifest")?;
        Ok((chunk.clone(), manifest))
    }

    fn task(
        &self,
        session: &Session,
        source: &Path,
        id: i64,
        task: Task,
    ) -> Result<Option<Manifest>> {
        let lease = Lease {
            job: 1,
            task: id,
            epoch: 1,
        };
        session.send(AgentRequest::Assign {
            assignment: Box::new(Assignment {
                lease,
                task,
                spec: self.sample.clone(),
                source: source.to_owned(),
            }),
        })?;
        let result = session.until(REPLY, |reply| {
            matches!(reply,
                AgentReply::Done { lease: done, .. } | AgentReply::Refused { lease: done, .. }
                | AgentReply::Failed { lease: done, .. } | AgentReply::Cancelled { lease: done }
                if *done == lease
            )
        });
        match result {
            Ok(AgentReply::Done { manifest, .. }) => Ok(manifest),
            Ok(AgentReply::Failed { message, .. } | AgentReply::Refused { message, .. }) => {
                bail!(message)
            }
            Ok(_) => bail!("agent cancelled the diagnostic task"),
            Err(error) => {
                let _ = session.send(AgentRequest::Cancel { lease });
                Err(error)
            }
        }
    }

    fn pull(
        &self,
        remote: Option<&Remote>,
        manifest: &Manifest,
        chunk: &xdis_core::Chunk,
    ) -> Result<()> {
        if let Some(remote) = remote {
            remote.run(
                remote.path(&manifest.path),
                self.result.clone().into_os_string(),
                &Cancel::new(),
            )?;
        } else {
            std::fs::copy(&manifest.path, &self.result)?;
        }
        let (size, hash) = files::hash_file(&self.result)?;
        ensure!(
            size == manifest.size && hash == manifest.xxh3,
            "the pulled chunk differs from the agent manifest"
        );
        let probe = probe::probe(self.tools, &self.result, true)?;
        check::check_chunk(self.sample, chunk, &probe).map_err(anyhow::Error::msg)
    }
}

/// How long a connected agent may take to answer. A busy host can be slow, and an agent that
/// exits ends the wait at once.
const REPLY: Duration = Duration::from_secs(60);

struct Session {
    connection: Connection,
    events: Receiver<Message>,
}

impl Session {
    fn send(&self, request: AgentRequest) -> Result<()> {
        self.connection
            .sender
            .try_send(request)
            .map_err(|_| anyhow::anyhow!("agent is not reading requests"))
    }

    fn until(&self, timeout: Duration, want: impl Fn(&AgentReply) -> bool) -> Result<AgentReply> {
        let deadline = Instant::now() + timeout;
        loop {
            let event = self
                .events
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .context("timed out or lost the agent session")?;
            let reply = event.reply.map_err(anyhow::Error::msg)?;
            if let AgentReply::Error { message } = &reply {
                bail!(message.clone());
            }
            if want(&reply) {
                return Ok(reply);
            }
        }
    }
}
