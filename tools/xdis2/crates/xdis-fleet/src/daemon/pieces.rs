//! Pieces of sources for hosts that take them (backlog.md G27). The scheduler says which chunk a
//! host gets next; this module cuts its piece on the coordinator's host, sends it, has the host
//! check it, and keeps it in the ledger until the chunk is leased. The agent deletes a piece when
//! its encode ends, and this module has it deleted when the chunk goes elsewhere.
//!
//! A piece goes Preparing (the host makes its folder), Cutting (cut and sent), Checking (the
//! host hashes it), Ready (in the ledger), Leased (its chunk runs there).

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use serde_json::json;
use xdis_core::{Chunk, FailureClass, Fingerprint, TaskState};
use xdis_pipeline::{Layout, ResolvedTools};
use xdis_store::{JobRow, PieceRow, TaskRow};
use xdis_wire::{AgentRequest, Manifest};

use super::Coordinator;
use crate::tasks::task_for;
use crate::transfer::{self, PieceError, PieceRequest};

/// After a piece fails on its way, the host gets no other for this long.
const PIECE_RETRY: Duration = Duration::from_secs(5);

pub(super) struct Piece {
    pub host: usize,
    pub job: i64,
    pub chunk: Chunk,
    pub key: String,
    /// On the host.
    pub path: PathBuf,
    pub progress: Progress,
}

pub(super) enum Progress {
    Preparing,
    Cutting(xs_engine::api::Cancel),
    Checking(Fingerprint),
    Ready(Fingerprint),
    Leased(Fingerprint),
}

impl Piece {
    /// What the scheduler sees, for a chunk not yet leased.
    pub fn view(&self, host: &str) -> xdis_sched::Piece {
        xdis_sched::Piece {
            host: host.to_owned(),
            ready: matches!(self.progress, Progress::Ready(_)),
        }
    }
}

/// Tasks and hosts by source key and chunk.
pub(super) type TakenPieces = BTreeMap<(String, u32), Vec<(i64, String)>>;

impl Coordinator {
    /// Whether the host gets chunks as pieces: hosts.toml's choice or a live change, for a remote
    /// host that does not read the library itself. None for one that does.
    pub(super) fn wants_pieces(&self, index: usize, live: Option<bool>) -> Option<bool> {
        let target = &self.hosts[index].target;
        (index != self.here && target.remote.is_some() && target.library.is_none())
            .then(|| live.unwrap_or(target.pieces))
    }

    /// The job's pieces on their way, for the monitor.
    pub(super) fn piece_transfers(&self, job: i64) -> Vec<xdis_wire::MonitorTransfer> {
        self.pieces
            .values()
            .filter(|piece| piece.job == job)
            .filter_map(|piece| {
                let Progress::Cutting(cancel) = &piece.progress else {
                    return None;
                };
                let progress = cancel.progress()?;
                Some(xdis_wire::MonitorTransfer {
                    host: self.hosts[piece.host].target.defaults.name.clone(),
                    direction: xdis_wire::TransferDirection::Piece,
                    batch: false,
                    bytes: progress.bytes,
                    total_bytes: progress.total_bytes,
                    chunk: Some(piece.chunk.index),
                })
            })
            .collect()
    }

    /// The tasks and hosts of the pieces that stay where they are, by source and chunk. Two jobs
    /// can share a source, and a host has one file for a chunk of it. Only a piece that waits for
    /// a job that is not running gives way: see [`Self::send_piece`].
    pub(super) fn taken_pieces(&self) -> Result<TakenPieces> {
        let mut taken = TakenPieces::new();
        for (&task, piece) in &self.pieces {
            let job = self.store.job(piece.job)?;
            if !matches!(piece.progress, Progress::Ready(_))
                || (self.is_running(&job) && !self.group_paused(&job.queue))
            {
                taken
                    .entry((piece.key.clone(), piece.chunk.index))
                    .or_default()
                    .push((task, self.name(piece.host).to_owned()));
            }
        }
        Ok(taken)
    }

    /// The pieces in the ledger, after a restart. Pieces on their way were lost with the
    /// coordinator, and are sent again.
    pub(super) fn load_pieces(&mut self) -> Result<()> {
        for row in self.store.pieces()? {
            let Ok(host) = self.require_host(&row.host) else {
                self.store.remove_piece(row.task)?;
                continue;
            };
            let task = self.store.task(row.task)?;
            let job = self.store.job(task.job)?;
            let Some(xdis_wire::Task::Encode(chunk)) = task_for(&job.spec, &task) else {
                self.store.remove_piece(row.task)?;
                continue;
            };
            self.pieces.insert(
                row.task,
                Piece {
                    host,
                    job: task.job,
                    chunk,
                    key: job.spec.source_key(),
                    path: row.path,
                    progress: Progress::Ready(row.fingerprint),
                },
            );
        }
        Ok(())
    }

    /// Asks the host to make the piece's folder; [`Self::piece_ready`] goes on.
    pub(super) fn send_piece(&mut self, index: usize, job: &JobRow, task: i64) -> Result<()> {
        if self.pieces.contains_key(&task)
            || self
                .piece_retry
                .get(&index)
                .is_some_and(|until| Instant::now() < *until)
        {
            return Ok(());
        }
        let Some(facts) = &self.hosts[index].facts else {
            return Ok(());
        };
        let row = self.store.task(task)?;
        let Some(xdis_wire::Task::Encode(chunk)) = task_for(&job.spec, &row) else {
            return Ok(());
        };
        let key = job.spec.source_key();
        let path = Layout {
            root: facts.scratch_root.clone(),
        }
        .piece(&key, chunk.index);
        // Another job's piece of the same chunk, in the same file. That job gets a new one later.
        if let Some(other) = self.piece_at(index, &key, chunk.index) {
            if !matches!(self.pieces[&other].progress, Progress::Ready(_)) {
                return Ok(());
            }
            self.give_up_piece(other, None, true)?;
        }
        let request = AgentRequest::PreparePiece {
            key: key.clone(),
            chunk: chunk.index,
        };
        if self.hosts[index].send(request).is_ok() {
            self.pieces.insert(
                task,
                Piece {
                    host: index,
                    job: job.id,
                    chunk,
                    key,
                    path,
                    progress: Progress::Preparing,
                },
            );
        }
        Ok(())
    }

    fn piece_at(&self, index: usize, key: &str, chunk: u32) -> Option<i64> {
        self.pieces
            .iter()
            .find(|(_, p)| p.host == index && p.key == key && p.chunk.index == chunk)
            .map(|(task, _)| *task)
    }

    pub(super) fn piece_ready(
        &mut self,
        index: usize,
        key: &str,
        chunk: u32,
        error: Option<String>,
    ) -> Result<()> {
        let Some(task) = self.piece_at(index, key, chunk) else {
            return Ok(());
        };
        if !matches!(self.pieces[&task].progress, Progress::Preparing) {
            return Ok(());
        }
        if let Some(error) = error {
            return self.give_up_piece(task, Some(&error), false);
        }
        let (Some(remote), Some(here)) = (
            self.hosts[index].target.remote(),
            self.hosts[self.here].facts.as_ref(),
        ) else {
            return self.give_up_piece(task, Some("the host or the coordinator is offline"), false);
        };
        let cutter = Layout {
            root: here.scratch_root.clone(),
        };
        let piece = &self.pieces[&task];
        let job = self.store.job(piece.job)?;
        let request = PieceRequest {
            host: index,
            task,
            job: piece.job,
            tools: ResolvedTools::resolve(&self.config.tools.overlaid(&job.spec.tools)),
            spec: job.spec,
            chunk: piece.chunk.clone(),
            cutter,
            to: piece.path.clone(),
            remote,
        };
        let cancel = transfer::piece(request, self.transfer.clone());
        self.pieces.get_mut(&task).expect("piece").progress = Progress::Cutting(cancel);
        Ok(())
    }

    pub(super) fn piece_sent(
        &mut self,
        index: usize,
        task: i64,
        result: Result<(Manifest, Fingerprint), PieceError>,
        millis: u128,
    ) -> Result<()> {
        let Some(piece) = self.pieces.get(&task) else {
            return Ok(());
        };
        if piece.host != index || !matches!(piece.progress, Progress::Cutting(_)) {
            return Ok(());
        }
        let (job, key, chunk) = (piece.job, piece.key.clone(), piece.chunk.index);
        match result {
            Ok((manifest, fingerprint)) => {
                self.transfer_event(job, index, "piece", manifest.size, millis, 1, None)?;
                let request = AgentRequest::VerifyPiece {
                    key,
                    chunk,
                    manifest,
                };
                if let Err(error) = self.hosts[index].send(request) {
                    return self.give_up_piece(task, Some(&error.to_string()), true);
                }
                self.pieces.get_mut(&task).expect("piece").progress =
                    Progress::Checking(fingerprint);
                Ok(())
            }
            Err(PieceError::Refused(why)) => {
                self.whole_only(job, &why)?;
                self.give_up_piece(task, None, true)
            }
            Err(PieceError::Failed(error)) => {
                self.give_up_piece(task, Some(&format!("{error:#}")), true)
            }
        }
    }

    pub(super) fn piece_checked(
        &mut self,
        index: usize,
        key: &str,
        chunk: u32,
        error: Option<String>,
    ) -> Result<()> {
        let Some(task) = self.piece_at(index, key, chunk) else {
            return Ok(());
        };
        let piece = self.pieces.get_mut(&task).expect("piece");
        let Progress::Checking(fingerprint) = &piece.progress else {
            return Ok(());
        };
        if let Some(error) = error {
            return self.give_up_piece(task, Some(&error), true);
        }
        let fingerprint = fingerprint.clone();
        self.store.add_piece(&PieceRow {
            task,
            host: self.hosts[index].target.defaults.name.clone(),
            path: piece.path.clone(),
            fingerprint: fingerprint.clone(),
        })?;
        piece.progress = Progress::Ready(fingerprint);
        Ok(())
    }

    /// The encode to send for a chunk whose piece is on this host, and the piece's path.
    pub(super) fn lease_piece(
        &mut self,
        index: usize,
        task: i64,
    ) -> Option<(xdis_wire::Task, PathBuf)> {
        let piece = self.pieces.get_mut(&task)?;
        let Progress::Ready(fingerprint) = &piece.progress else {
            return None;
        };
        if piece.host != index {
            return None;
        }
        let wire = xdis_wire::Task::EncodePiece {
            chunk: piece.chunk.clone(),
            fingerprint: fingerprint.clone(),
        };
        let path = piece.path.clone();
        piece.progress = Progress::Leased(fingerprint.clone());
        Some((wire, path))
    }

    /// The host turned the chunk away before it started: its piece is still there.
    pub(super) fn unlease_piece(&mut self, task: i64) {
        if let Some(piece) = self.pieces.get_mut(&task)
            && let Progress::Leased(fingerprint) = &piece.progress
        {
            piece.progress = Progress::Ready(fingerprint.clone());
        }
    }

    /// An encode from a piece failed. When the piece failed its check, the job's chunks go as
    /// whole sources from now on, and this attempt does not count. Says whether it handled it.
    pub(super) fn piece_failed(
        &mut self,
        task: &TaskRow,
        class: FailureClass,
        message: &str,
    ) -> Result<bool> {
        let Some(piece) = self.pieces.get(&task.id) else {
            return Ok(false);
        };
        if !matches!(piece.progress, Progress::Leased(_)) {
            return Ok(false);
        }
        if class != FailureClass::Capability || !message.starts_with("piece: ") {
            return Ok(false);
        }
        self.whole_only(task.job, message)?;
        self.store.release(task.id, task.epoch)?;
        self.progress.remove(&super::lease_of(task));
        self.give_up_piece(task.id, None, false)?;
        Ok(true)
    }

    fn whole_only(&mut self, job: i64, why: &str) -> Result<()> {
        self.store.set_whole_only(job, why)?;
        self.store
            .event(
                "pieces",
                Some(job),
                &json!({"whole_only": true, "message": why}),
            )
            .map(|_| ())
            .context("record the end of pieces")
    }

    /// Forgets a piece, and has it deleted on the host when `drop`. With `error`, it went wrong
    /// on its way: logged, and the host waits a little before the next.
    fn give_up_piece(&mut self, task: i64, error: Option<&str>, drop: bool) -> Result<()> {
        let Some(piece) = self.pieces.remove(&task) else {
            return Ok(());
        };
        if let Progress::Cutting(cancel) = &piece.progress {
            cancel.cancel();
        }
        self.store.remove_piece(task)?;
        if drop {
            let _ = self.hosts[piece.host].send(AgentRequest::DropPiece {
                key: piece.key.clone(),
                chunk: piece.chunk.index,
            });
        }
        if let Some(error) = error {
            self.piece_retry
                .insert(piece.host, Instant::now() + PIECE_RETRY);
            self.store.event(
                "transfer",
                Some(piece.job),
                &json!({
                    "host": self.hosts[piece.host].target.defaults.name,
                    "direction": "piece", "task": task, "error": error,
                }),
            )?;
        }
        Ok(())
    }

    /// Pieces whose chunk went elsewhere, finished, or belongs to a job that ended or now takes
    /// whole sources; and pieces on their way to a host that went offline.
    pub(super) fn sweep_pieces(&mut self) -> Result<()> {
        let whole_only = self.store.whole_only()?;
        let mut gone = Vec::new();
        for (&task, piece) in &mut self.pieces {
            let row = match self.store.task(task) {
                Ok(row) => row,
                Err(xdis_store::Error::NotFound(..)) => {
                    gone.push((task, false));
                    continue;
                }
                Err(error) => return Err(error.into()),
            };
            let job = self.store.job(piece.job)?;
            let name = &self.hosts[piece.host].target.defaults.name;
            let here = row.host.as_deref() == Some(name.as_str());
            let running = here && matches!(row.state, TaskState::Leased | TaskState::Running);
            if running {
                // Leased by an earlier coordinator, which the ledger remembers.
                if let Progress::Ready(fingerprint) = &piece.progress {
                    piece.progress = Progress::Leased(fingerprint.clone());
                }
                continue;
            }
            let ready = matches!(piece.progress, Progress::Ready(_));
            let leased = matches!(piece.progress, Progress::Leased(_));
            let drop = if job.state.is_final() || whole_only.contains_key(&piece.job) {
                Some(true)
            } else if row.state != TaskState::Planned {
                // Verified, or returned, failed, or leased elsewhere.
                Some(!here)
            } else if leased || self.hosts[piece.host].leaving().is_some() {
                // Its lease ended, and the agent deleted it.
                Some(true)
            } else if !ready && self.hosts[piece.host].facts.is_none() {
                Some(false)
            } else {
                None
            };
            if let Some(drop) = drop {
                gone.push((task, drop));
            }
        }
        for (task, drop) in gone {
            self.give_up_piece(task, None, drop)?;
        }
        Ok(())
    }
}
