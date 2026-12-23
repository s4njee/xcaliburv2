//! Byte transfers stay outside the coordinator's dispatch loop. Only the loop commits artifacts.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::mpsc::SyncSender;
use std::time::Instant;

use crate::{daemon::PublishStep, host::shell_program};
use anyhow::{Context, Result, ensure};
use x_hosts::ssh::Ssh;
use xdis_pipeline::files;
use xdis_wire::{Manifest, MuxInput};
use xs_engine::api::{Cancel, Transfer};

#[derive(Clone)]
pub(crate) enum Remote {
    Ssh { ssh: Ssh, xs: String },
    Xsh(String),
}

pub(crate) enum Completion {
    Stage {
        host: usize,
        batch: u64,
        files: Vec<Staged>,
        millis: u128,
    },
    Pull {
        host: usize,
        batch: u64,
        collector: Option<usize>,
        files: Vec<Pulled>,
        millis: u128,
    },
    Index {
        host: usize,
        from: usize,
        job: i64,
        key: String,
        /// The index's size.
        result: Result<u64>,
        millis: u128,
    },
    Publish {
        job: i64,
        step: PublishStep,
    },
    Piece {
        host: usize,
        task: i64,
        result: Result<(Manifest, xdis_core::Fingerprint), PieceError>,
        millis: u128,
    },
}

/// A chunk's piece to cut on the coordinator's host, from its index, and send (G27).
pub(crate) struct PieceRequest {
    pub host: usize,
    pub task: i64,
    pub job: i64,
    pub spec: xdis_core::Spec,
    pub chunk: xdis_core::Chunk,
    /// The coordinator's agent's scratch, with the source's index.
    pub cutter: xdis_pipeline::Layout,
    pub tools: xdis_pipeline::ResolvedTools,
    /// Where the piece goes on the host.
    pub to: PathBuf,
    pub remote: Remote,
}

pub(crate) enum PieceError {
    /// The job cannot have pieces: its chunks go as whole sources.
    Refused(String),
    Failed(anyhow::Error),
}

pub(crate) fn piece(request: PieceRequest, output: SyncSender<Completion>) -> Cancel {
    let cancellation = Cancel::new();
    let token = cancellation.clone();
    std::thread::spawn(move || {
        let begin = Instant::now();
        let PieceRequest {
            host,
            task,
            job,
            spec,
            chunk,
            cutter,
            tools,
            to,
            remote,
        } = request;
        let result = (|| {
            let agent = xdis_agent::Agent::new("coordinator", tools, cutter)
                .map_err(|e| PieceError::Failed(e.into()))?;
            let cancel = xdis_agent::CancelToken::new();
            let (path, fingerprint) = match agent.make_piece(job, &spec, &chunk, &cancel) {
                Ok(made) => made,
                Err(xdis_agent::TaskError::Failed {
                    class: xdis_core::FailureClass::Capability,
                    message,
                }) => return Err(PieceError::Refused(message)),
                Err(e) => return Err(PieceError::Failed(anyhow::anyhow!("cut: {e}"))),
            };
            let sent = (|| {
                let (size, xxh3) =
                    files::hash_file(&path).with_context(|| format!("hash {}", path.display()))?;
                remote.run(path.clone().into(), remote.path(&to), &token)?;
                Ok(Manifest {
                    path: to.clone(),
                    size,
                    xxh3,
                })
            })();
            // Here only on its way: the host keeps the piece.
            let _ = agent.drop_piece(&spec.source_key(), chunk.index);
            sent.map(|manifest| (manifest, fingerprint))
                .map_err(PieceError::Failed)
        })();
        let _ = output.send(Completion::Piece {
            host,
            task,
            result,
            millis: begin.elapsed().as_millis(),
        });
    });
    cancellation
}

/// An index on one host, wanted on another. `None` is the coordinator's own host.
pub(crate) struct IndexCopy {
    pub host: usize,
    pub from: usize,
    pub job: i64,
    pub key: String,
    pub source: (Option<Remote>, PathBuf),
    pub target: (Option<Remote>, PathBuf),
    /// Where the index waits between two remote hosts.
    pub relay: PathBuf,
}

pub(crate) fn copy_index(copy: IndexCopy, output: SyncSender<Completion>) -> Cancel {
    let cancellation = Cancel::new();
    let token = cancellation.clone();
    std::thread::spawn(move || {
        let begin = Instant::now();
        let IndexCopy {
            host,
            from,
            job,
            key,
            source,
            target,
            relay,
        } = copy;
        let result = (|| {
            let local = match &source {
                (None, path) => path,
                (Some(remote), path) => {
                    std::fs::create_dir_all(relay.parent().context("index relay has no folder")?)?;
                    files::remove_durably(&relay)?;
                    remote
                        .run(remote.path(path), relay.clone().into(), &token)
                        .context("fetch the index")?;
                    &relay
                }
            };
            let size = std::fs::metadata(local)?.len();
            ensure!(size > 0, "the index is empty");
            match &target {
                (None, path) => crate::daemon::install_index(local, path)?,
                (Some(remote), path) => remote
                    .run(local.clone().into(), remote.path(path), &token)
                    .context("send the index")?,
            }
            Ok(size)
        })();
        let _ = std::fs::remove_file(&relay);
        let _ = output.send(Completion::Index {
            host,
            from,
            job,
            key,
            result,
            millis: begin.elapsed().as_millis(),
        });
    });
    cancellation
}

pub(crate) struct PullFile {
    pub input: MuxInput,
    pub manifest: Manifest,
    pub destination: PathBuf,
    pub relative: PathBuf,
    pub failures: u32,
}

pub(crate) struct Pulled {
    pub file: PullFile,
    pub result: Result<PulledArtifact>,
}

pub(crate) enum PulledArtifact {
    Local(Option<PathBuf>),
    Collected { uploaded: bool, relayed: bool },
}

impl Remote {
    pub(crate) fn ssh(&self) -> Option<&Ssh> {
        match self {
            Self::Ssh { ssh, .. } => Some(ssh),
            Self::Xsh(_) => None,
        }
    }

    pub(crate) fn path(&self, path: &Path) -> OsString {
        let mut result = match self {
            Self::Ssh { ssh, .. } => OsString::from(format!("{}:", ssh.host)),
            Self::Xsh(peer) => OsString::from(format!("xsh:{peer}:")),
        };
        result.push(path);
        result
    }

    pub(crate) fn transfer(&self, from: OsString, to: OsString) -> Transfer {
        let transfer = Transfer::new(from, to)
            .arg("--no-fallback")
            .arg("--partial")
            .arg("--checksum")
            .arg("-t");
        match self {
            Self::Ssh { ssh, xs } => transfer.rsh(ssh.rsh_os()).rsync_path(shell_program(xs)),
            Self::Xsh(_) => transfer,
        }
    }

    pub(crate) fn run(&self, from: OsString, to: OsString, cancel: &Cancel) -> Result<()> {
        let report = self.transfer(from, to).run(cancel, |_| {});
        ensure!(report.success(), "{}", report.describe());
        Ok(())
    }
}

pub(crate) struct StageRequest {
    pub host: usize,
    pub batch: u64,
    pub files: Vec<StageFile>,
    pub uploads: Option<PathBuf>,
    pub remote: Remote,
}

pub(crate) struct StageFile {
    pub job: i64,
    pub key: String,
    pub from: PathBuf,
    pub to: PathBuf,
}

pub(crate) struct Staged {
    pub job: i64,
    pub key: String,
    pub result: Result<(Manifest, Option<PathBuf>)>,
}

pub(crate) fn stage(request: StageRequest, output: SyncSender<Completion>) -> Cancel {
    let cancellation = Cancel::new();
    let token = cancellation.clone();
    std::thread::spawn(move || {
        let StageRequest {
            host,
            batch,
            files,
            uploads,
            remote,
        } = request;
        let begin = Instant::now();
        let mut files: Vec<_> = files
            .into_iter()
            .map(|file| {
                let result = (|| {
                    let (size, xxh3) = files::hash_file(&file.from)
                        .with_context(|| format!("hash {}", file.from.display()))?;
                    let manifest = Manifest {
                        path: file.to.clone(),
                        size,
                        xxh3,
                    };
                    let uploaded = if uploads.is_some() {
                        Some(file.from.strip_prefix("/")?.to_owned())
                    } else {
                        remote.run(file.from.into_os_string(), remote.path(&file.to), &token)?;
                        None
                    };
                    Ok((manifest, uploaded))
                })();
                Staged {
                    job: file.job,
                    key: file.key,
                    result,
                }
            })
            .collect();
        if let Some(uploads) = uploads {
            let paths: Vec<_> = files
                .iter()
                .filter_map(|file| {
                    file.result
                        .as_ref()
                        .ok()
                        .and_then(|(_, uploaded)| uploaded.clone())
                })
                .collect();
            if !paths.is_empty() {
                let report = remote
                    .transfer("/".into(), remote.path(&uploads.join("")))
                    .archive()
                    .files(paths)
                    .run(&token, |_| {});
                if !report.success() {
                    for file in files.iter_mut().filter(|file| file.result.is_ok()) {
                        file.result = Err(anyhow::anyhow!("{}", report.describe()));
                    }
                }
            }
        }
        let _ = output.send(Completion::Stage {
            host,
            batch,
            files,
            millis: begin.elapsed().as_millis(),
        });
    });
    cancellation
}

pub(crate) struct PullRequest {
    pub host: usize,
    pub batch: u64,
    pub files: Vec<PullFile>,
    pub agent_root: PathBuf,
    pub incoming: PathBuf,
    pub remote: Option<Remote>,
    pub collector: Option<Collector>,
}

pub(crate) struct Collector {
    pub index: usize,
    pub remote: Remote,
    pub layout: xdis_pipeline::Layout,
}

pub(crate) fn pull(request: PullRequest, output: SyncSender<Completion>) -> Cancel {
    let cancellation = Cancel::new();
    let token = cancellation.clone();
    std::thread::spawn(move || {
        let PullRequest {
            host,
            batch,
            files,
            agent_root,
            incoming,
            remote,
            collector,
        } = request;
        let begin = Instant::now();
        let same_host = collector
            .as_ref()
            .is_some_and(|target| target.index == host);
        let transport = remote.as_ref().filter(|_| !same_host).map(|remote| {
            std::fs::create_dir_all(&incoming)?;
            let from = remote.path(&agent_root.join(""));
            let report = remote
                .transfer(from, incoming.clone().into_os_string())
                .archive()
                .files(files.iter().map(|file| &file.relative))
                .run(&token, |_| {});
            ensure!(report.success(), "{}", report.describe());
            Ok::<_, anyhow::Error>(())
        });
        let files = files
            .into_iter()
            .map(|file| {
                if same_host {
                    return Pulled {
                        file,
                        result: Ok(PulledArtifact::Collected {
                            uploaded: false,
                            relayed: false,
                        }),
                    };
                }
                let part = remote.as_ref().map(|_| incoming.join(&file.relative));
                let checked = part.as_deref().unwrap_or(&file.manifest.path);
                let result = (|| {
                    let (size, xxh3) = files::hash_file(checked)
                        .with_context(|| format!("hash {}", checked.display()))?;
                    ensure!(
                        size == file.manifest.size && xxh3 == file.manifest.xxh3,
                        "returned artifact does not match its manifest"
                    );
                    if let Some(target) = &collector {
                        let lease = file.input.lease;
                        let upload = target.layout.mux_upload(lease.job, lease.task, lease.epoch);
                        target.remote.run(
                            checked.as_os_str().to_owned(),
                            target.remote.path(&upload),
                            &token,
                        )?;
                        if let Some(part) = &part {
                            let _ = std::fs::remove_file(part);
                        }
                        Ok(PulledArtifact::Collected {
                            uploaded: true,
                            relayed: remote.is_some(),
                        })
                    } else if part.is_some() || checked == file.destination {
                        Ok(PulledArtifact::Local(part.clone()))
                    } else {
                        // A local worker may use a different scratch root from the coordinator.
                        let copy = incoming.join(&file.relative);
                        std::fs::create_dir_all(copy.parent().context("artifact missing parent")?)?;
                        files::remove_durably(&copy)?;
                        files::copy_checked(checked, &copy, size, &xxh3)?;
                        Ok(PulledArtifact::Local(Some(copy)))
                    }
                })()
                .with_context(|| match &transport {
                    Some(Err(error)) => {
                        format!("verify returned file after transfer error: {error:#}")
                    }
                    _ => "verify returned file".into(),
                });
                Pulled { file, result }
            })
            .collect();
        let _ = output.send(Completion::Pull {
            host,
            batch,
            collector: collector.as_ref().map(|target| target.index),
            files,
            millis: begin.elapsed().as_millis(),
        });
    });
    cancellation
}
