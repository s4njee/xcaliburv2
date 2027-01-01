//! The agent (plan.md G4): runs one task of a job on this host and reports its progress and its
//! result. Every result is written under a `.partial` name, checked, and only then renamed into
//! place, so a result on disk is always a checked one; a rerun finds it and reuses it.
//!
//! Phase 1 runs it in-process on the coordinator. Phase 2 puts it behind `xdis agent --stdio`.

pub mod process;
pub mod quota;
pub mod service;
mod system;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;

use xdis_core::piece;
use xdis_core::{Chunk, FailureClass, Fingerprint, Probe, Spec, SubAction, SubTrack};
use xdis_pipeline::commands::{self, Ctx};
use xdis_pipeline::{Layout, ResolvedTools, check, files, probe};

pub use process::CancelToken;
pub use system::{host_name, mem_available_mib};
pub use xdis_wire::{Manifest, Progress, Task};

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum TaskError {
    #[error("{message}")]
    Failed {
        class: FailureClass,
        message: String,
    },
    #[error("cancelled")]
    Cancelled,
}

fn failed(class: FailureClass, message: impl Into<String>) -> TaskError {
    TaskError::Failed {
        class,
        message: message.into(),
    }
}

fn check_failed(message: String) -> TaskError {
    failed(FailureClass::Deterministic, message)
}

fn log_name(task: &Task) -> String {
    match task {
        Task::Encode(c) | Task::EncodePiece { chunk: c, .. } => {
            format!("encode-{:05}.log", c.index)
        }
        Task::Subs(t) => format!("subs-{}.log", t.ordinal),
        other => format!("{}.log", other.kind()),
    }
}

fn manifest(path: &Path) -> Result<Manifest, TaskError> {
    let (size, xxh3) = files::hash_file(path).map_err(process::io_failed)?;
    Ok(Manifest {
        path: path.to_path_buf(),
        size,
        xxh3,
    })
}

/// Reads FFmpeg's `-progress` blocks, reporting at the end of each.
#[derive(Default)]
struct ProgressReader {
    now: Progress,
    ended: bool,
}

impl ProgressReader {
    fn line(&mut self, line: &str) -> bool {
        let Some((k, v)) = line.split_once('=') else {
            return false;
        };
        match k {
            "frame" => self.now.frames = v.trim().parse().unwrap_or(self.now.frames),
            "fps" => self.now.fps = v.trim().parse().unwrap_or(0.0),
            "total_size" => self.now.bytes = v.trim().parse().unwrap_or(self.now.bytes),
            "out_time_us" => {
                self.now.out_seconds = v
                    .trim()
                    .parse::<f64>()
                    .map_or(self.now.out_seconds, |us| us / 1e6)
            }
            "progress" => {
                self.ended = v.trim() == "end";
                return true;
            }
            _ => {}
        }
        false
    }
}

/// The tools and scratch of this host.
pub struct Agent {
    pub host: String,
    pub tools: ResolvedTools,
    pub layout: Layout,
    /// The encoder's `lp` here, instead of the job's.
    pub lp: Option<u8>,
}

impl Agent {
    pub fn new(host: &str, tools: ResolvedTools, layout: Layout) -> std::io::Result<Agent> {
        layout.install_scripts()?;
        Ok(Agent {
            host: host.to_string(),
            tools,
            layout,
            lp: None,
        })
    }

    fn ctx<'a>(&'a self, job: i64, spec: &'a Spec, source: &'a Path) -> Ctx<'a> {
        Ctx {
            spec,
            source,
            tools: &self.tools,
            layout: &self.layout,
            job,
            index: None,
            lp: self.lp,
        }
    }

    pub fn log_path(&self, job: i64, task: &Task) -> PathBuf {
        self.layout.job_dir(job).join("logs").join(log_name(task))
    }

    /// Where a task's checked result lives, for tasks that have one.
    pub fn result_path(&self, job: i64, task: &Task) -> Option<PathBuf> {
        match task {
            Task::Index => None,
            Task::Encode(c) | Task::EncodePiece { chunk: c, .. } => {
                Some(self.layout.chunk(job, c.index))
            }
            Task::Audio => Some(self.layout.audio(job)),
            Task::Subs(t) => Some(self.layout.sub(job, t.ordinal)),
            Task::Mux | Task::MuxCollected(_) => Some(self.layout.mux(job)),
        }
    }

    /// Runs the task. `progress` is called at most once a second for FFmpeg tasks.
    pub fn run(
        &self,
        job: i64,
        spec: &Spec,
        task: &Task,
        cancel: &CancelToken,
        progress: &(dyn Fn(&Progress) + Sync),
    ) -> Result<Option<Manifest>, TaskError> {
        self.run_on(job, spec, &spec.source, task, cancel, progress)
    }

    /// Runs a task with the source path on this agent, keeping the job's shared cache key.
    pub fn run_on(
        &self,
        job: i64,
        spec: &Spec,
        source: &Path,
        task: &Task,
        cancel: &CancelToken,
        progress: &(dyn Fn(&Progress) + Sync),
    ) -> Result<Option<Manifest>, TaskError> {
        let log = self.log_path(job, task);
        let ctx = self.ctx(job, spec, source);
        self.layout
            .install_picture(&spec.decision)
            .map_err(process::io_failed)?;
        match task {
            Task::Index => self.index(&ctx, &log, cancel).map(|()| None),
            Task::Encode(c) => self.encode(&ctx, c, &log, cancel, progress).map(Some),
            Task::EncodePiece { chunk, fingerprint } => {
                let result = if fingerprint.chunk == chunk.index {
                    self.encode_piece(job, spec, source, fingerprint, cancel, progress)
                } else {
                    Err(check_failed(format!(
                        "chunk {}'s piece came with chunk {}'s fingerprint",
                        chunk.index, fingerprint.chunk
                    )))
                };
                // Used or not, the piece goes: a retry gets a new one, here or elsewhere.
                if let Err(e) = self.drop_piece(&spec.source_key(), chunk.index) {
                    note(&log, &format!("piece: could not delete it: {e}"));
                }
                result.map(Some)
            }
            Task::Audio => self.audio(&ctx, &log, cancel, progress).map(Some),
            Task::Subs(t) => self.subs(&ctx, t, &log, cancel).map(Some),
            Task::Mux => self.mux(&ctx, &log, cancel, progress, None).map(Some),
            Task::MuxCollected(inputs) => self
                .mux(&ctx, &log, cancel, progress, Some(inputs))
                .map(Some),
        }
    }

    fn index(&self, ctx: &Ctx, log: &Path, cancel: &CancelToken) -> Result<(), TaskError> {
        let spec = ctx.spec;
        let key = spec.source_key();
        let dir = self.layout.source_dir(&key);
        std::fs::create_dir_all(&dir).map_err(process::io_failed)?;
        let ready = dir.join("index.json");
        let want = serde_json::json!({
            "source_id": spec.source_id,
            "frames": spec.decision.frames,
            "rate": spec.decision.rate,
            "qtgmc": spec.decision.qtgmc,
            "runtime": self.tools.runtime,
        });
        if std::fs::read(&ready)
            .ok()
            .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
            .as_ref()
            == Some(&want)
        {
            return Ok(());
        }
        let read = || -> Result<(), TaskError> {
            let out = Mutex::new(String::new());
            process::run(&mut commands::index(ctx), log, cancel, |l| {
                let mut o = out.lock().unwrap();
                o.push_str(l);
                o.push('\n');
            })?;
            check::check_index(spec, &out.into_inner().unwrap()).map_err(check_failed)
        };
        // Present only when another host's index was copied here, or an earlier attempt left one.
        let copied = index_files(&dir).map_err(process::io_failed)?;
        match read() {
            Err(TaskError::Failed { .. }) if !copied.is_empty() => {
                for path in copied {
                    files::remove_durably(&path).map_err(process::io_failed)?;
                }
                read()?;
            }
            result => result?,
        }
        files::write_atomic(&ready, want.to_string().as_bytes()).map_err(process::io_failed)
    }

    fn encode(
        &self,
        ctx: &Ctx,
        chunk: &Chunk,
        log: &Path,
        cancel: &CancelToken,
        progress: &(dyn Fn(&Progress) + Sync),
    ) -> Result<Manifest, TaskError> {
        let spec = ctx.spec;
        let dest = self.layout.chunk(ctx.job, chunk.index);
        let check = |path: &Path| -> Result<(), TaskError> {
            let p = probe::count_packets(&self.tools, path, "v:0")
                .map_err(|e| failed(FailureClass::Transient, e.to_string()))?;
            check::check_chunk(spec, chunk, &p).map_err(check_failed)
        };
        if dest.is_file() && check(&dest).is_ok() {
            return manifest(&dest);
        }
        let part = Layout::partial(&dest);
        std::fs::create_dir_all(dest.parent().unwrap()).map_err(process::io_failed)?;
        let _ = std::fs::remove_file(&part);
        let (mut src, mut ff) = commands::encode(ctx, chunk, &part);
        let reader = Mutex::new(ProgressReader::default());
        process::run_pipe(&mut src, &mut ff, log, cancel, |l| {
            let mut r = reader.lock().unwrap();
            if r.line(l) {
                progress(&r.now);
            }
        })?;
        let r = reader.into_inner().unwrap();
        if !r.ended || r.now.frames != chunk.count {
            return Err(check_failed(format!(
                "chunk {}: FFmpeg encoded {} frames of {}{}",
                chunk.index,
                r.now.frames,
                chunk.count,
                if r.ended { "" } else { " and did not finish" }
            )));
        }
        check(&part)?;
        std::fs::rename(&part, &dest).map_err(process::io_failed)?;
        manifest(&dest)
    }

    /// Cuts a chunk's piece of the source and fingerprints the chunk from the whole file, which
    /// this host has (backlog.md G27). The piece goes to `Layout::piece`.
    pub fn make_piece(
        &self,
        job: i64,
        spec: &Spec,
        chunk: &Chunk,
        cancel: &CancelToken,
    ) -> Result<(PathBuf, Fingerprint), TaskError> {
        let d = &spec.decision;
        if let Some(why) = piece::refused(d) {
            return Err(failed(
                FailureClass::Capability,
                format!("no pieces: {why}"),
            ));
        }
        let ctx = self.ctx(job, spec, &spec.source);
        let log = self.log_path(job, &Task::Encode(chunk.clone()));
        self.index(&ctx, &self.log_path(job, &Task::Index), cancel)?;

        let (first, after) = piece::chunk_times(chunk, d.rate, 0.0);
        let near = [
            ((first - piece::LOOK).max(0.0), first + 1.0),
            ((after - 1.0).max(0.0), after + piece::LOOK),
        ];
        let out = Mutex::new(String::new());
        process::run(
            &mut commands::keyframes(&self.tools, &spec.source, &near),
            &log,
            cancel,
            |l| {
                let mut o = out.lock().unwrap();
                o.push_str(l);
                o.push('\n');
            },
        )?;
        let keyframes = xdis_pipeline::piece::keyframe_times(&out.into_inner().unwrap());
        let cut = piece::plan_cut(&keyframes, first, after, d.rate);

        let dest = self.layout.piece(&spec.source_key(), chunk.index);
        std::fs::create_dir_all(dest.parent().unwrap()).map_err(process::io_failed)?;
        let part = Layout::partial(&dest);
        process::run(
            &mut commands::cut(&self.tools, &spec.source, &cut, &[], &part),
            &log,
            cancel,
            |_| {},
        )?;
        std::fs::rename(&part, &dest).map_err(process::io_failed)?;

        let last = chunk.start + chunk.count - 1;
        let head = self.hashes(&ctx, chunk.start, chunk.start + 1, &log, cancel)?;
        let tail = self.hashes(&ctx, last - 1, last, &log, cancel)?;
        let pair = |h: Vec<String>| -> Result<[String; 2], TaskError> {
            <[String; 2]>::try_from(h).map_err(|h| {
                check_failed(format!(
                    "chunk {}: {} frames decoded where 2 were asked for",
                    chunk.index,
                    h.len()
                ))
            })
        };
        let fp = Fingerprint {
            chunk: chunk.index,
            count: chunk.count,
            expected: cut.expected,
            head: pair(head)?,
            tail: pair(tail)?,
        };
        Ok((dest, fp))
    }

    /// The hashes of decoded frames `first` to `last`.
    fn hashes(
        &self,
        ctx: &Ctx,
        first: u64,
        last: u64,
        log: &Path,
        cancel: &CancelToken,
    ) -> Result<Vec<String>, TaskError> {
        process::run_read(
            &mut commands::frames(ctx, first, last),
            log,
            cancel,
            xdis_pipeline::piece::hash_y4m,
        )?
        .map_err(|e| check_failed(format!("frames {first} to {last}: {e}")))
    }

    /// Deletes a chunk's piece and its index, if they are here.
    pub fn drop_piece(&self, source_key: &str, chunk: u32) -> std::io::Result<()> {
        let piece = self.layout.piece(source_key, chunk);
        let index = self.layout.piece_index_prefix(source_key, chunk);
        let Some(dir) = piece.parent().filter(|d| d.is_dir()) else {
            return Ok(());
        };
        let stale = format!("{}.", index.file_name().unwrap().to_string_lossy());
        for entry in std::fs::read_dir(dir)?.flatten() {
            if entry.file_name().to_string_lossy().starts_with(&stale) {
                files::remove_durably(&entry.path())?;
            }
        }
        files::remove_durably(&piece)?;
        files::remove_durably(&Layout::partial(&piece))
    }

    /// Encodes a chunk from its piece: indexes the piece, finds the chunk's first frames in it,
    /// checks its last, and encodes those frames. A piece that fails a check is a capability
    /// failure: the chunk is encoded from the whole source instead.
    pub fn encode_piece(
        &self,
        job: i64,
        spec: &Spec,
        piece_path: &Path,
        fp: &Fingerprint,
        cancel: &CancelToken,
        progress: &(dyn Fn(&Progress) + Sync),
    ) -> Result<Manifest, TaskError> {
        let d = &spec.decision;
        let Some(chunk) = d.chunks.iter().find(|c| c.index == fp.chunk) else {
            return Err(check_failed(format!("the job has no chunk {}", fp.chunk)));
        };
        let refuse = |why: String| failed(FailureClass::Capability, format!("piece: {why}"));
        if !piece_path.is_file() {
            // Gone with the scratch folder, say: another one is sent, so no reason to give up on
            // pieces.
            return Err(failed(
                FailureClass::Transient,
                format!("chunk {}'s piece is missing", fp.chunk),
            ));
        }
        if fp.count != chunk.count {
            return Err(refuse(format!(
                "chunk {} has {} frames, not {}",
                chunk.index, chunk.count, fp.count
            )));
        }
        let key = spec.source_key();
        let index = self.layout.piece_index_prefix(&key, chunk.index);
        // A piece is cut again for each attempt, and an index of an earlier one misleads.
        let dir = index.parent().unwrap();
        std::fs::create_dir_all(dir).map_err(process::io_failed)?;
        let stale = format!("{}.", index.file_name().unwrap().to_string_lossy());
        for entry in std::fs::read_dir(dir)
            .map_err(process::io_failed)?
            .flatten()
        {
            if entry.file_name().to_string_lossy().starts_with(&stale) {
                files::remove_durably(&entry.path()).map_err(process::io_failed)?;
            }
        }
        let ctx = Ctx {
            index: Some(&index),
            ..self.ctx(job, spec, piece_path)
        };
        let log = self.log_path(job, &Task::Encode(chunk.clone()));

        let out = Mutex::new(String::new());
        process::run(&mut commands::index(&ctx), &log, cancel, |l| {
            let mut o = out.lock().unwrap();
            o.push_str(l);
            o.push('\n');
        })?;
        let out = out.into_inner().unwrap();
        let Some((frames, rate)) = check::vspipe_info(&out) else {
            return Err(refuse(format!("vspipe --info said {:?}", out.trim())));
        };
        if rate != d.rate {
            return Err(refuse(format!(
                "the piece is {rate}, the source {}",
                d.rate
            )));
        }

        // Two seconds each way: more than the frames a decoder adds or drops at an open GOP.
        let reach = d.rate.frames_in(2);
        let lo = fp.expected.saturating_sub(reach);
        let hi = (fp.expected + reach + 1).min(frames.saturating_sub(1));
        if lo >= hi {
            return Err(refuse(format!(
                "it has {frames} frames, and chunk {} is expected at {}",
                chunk.index, fp.expected
            )));
        }
        let near = self.hashes(&ctx, lo, hi, &log, cancel)?;
        let at = piece::locate(fp, lo, &near).map_err(refuse)?;
        note(
            &log,
            &format!(
                "piece: chunk {} is at frame {at} of {frames} (expected at {})",
                chunk.index, fp.expected
            ),
        );
        let last = at + chunk.count - 1;
        if last >= frames {
            return Err(refuse(format!(
                "chunk {} starts at frame {at} of {frames}, and has {} frames",
                chunk.index, chunk.count
            )));
        }
        let tail = self.hashes(&ctx, last - 1, last, &log, cancel)?;
        if tail[..] != fp.tail[..] {
            return Err(refuse(format!(
                "chunk {}: its last frames differ at {} and {last}: a frame is missing or \
                 repeated",
                chunk.index,
                last - 1
            )));
        }
        let moved = Chunk {
            start: at,
            ..chunk.clone()
        };
        self.encode(&ctx, &moved, &log, cancel, progress)
    }

    fn audio(
        &self,
        ctx: &Ctx,
        log: &Path,
        cancel: &CancelToken,
        progress: &(dyn Fn(&Progress) + Sync),
    ) -> Result<Manifest, TaskError> {
        let spec = ctx.spec;
        let dest = self.layout.audio(ctx.job);
        let check = |path: &Path| -> Result<(), TaskError> {
            let p = probe::probe(&self.tools, path, false)
                .map_err(|e| failed(FailureClass::Transient, e.to_string()))?;
            check::check_audio(spec, &p).map_err(check_failed)
        };
        if dest.is_file() && check(&dest).is_ok() {
            return manifest(&dest);
        }
        let part = Layout::partial(&dest);
        std::fs::create_dir_all(dest.parent().unwrap()).map_err(process::io_failed)?;
        let reader = Mutex::new(ProgressReader::default());
        process::run(&mut commands::audio(ctx, &part), log, cancel, |l| {
            let mut r = reader.lock().unwrap();
            if r.line(l) {
                progress(&r.now);
            }
        })?;
        check(&part)?;
        std::fs::rename(&part, &dest).map_err(process::io_failed)?;
        manifest(&dest)
    }

    fn subs(
        &self,
        ctx: &Ctx,
        track: &SubTrack,
        log: &Path,
        cancel: &CancelToken,
    ) -> Result<Manifest, TaskError> {
        let SubAction::Ocr { language } = &track.action else {
            return Err(check_failed(format!(
                "subtitle track {} is copied, not OCRed",
                track.ordinal
            )));
        };
        let dest = self.layout.sub(ctx.job, track.ordinal);
        if dest.metadata().is_ok_and(|m| m.len() > 0) {
            return manifest(&dest);
        }
        let dir = self.layout.subs_dir(ctx.job);
        std::fs::create_dir_all(&dir).map_err(process::io_failed)?;
        let code = Mutex::new(String::new());
        process::run(
            &mut commands::ocr_language(ctx, language),
            log,
            cancel,
            |l| {
                if !l.trim().is_empty() {
                    *code.lock().unwrap() = l.trim().to_string();
                }
            },
        )?;
        let code = code.into_inner().unwrap();
        let valid = code.split('-').enumerate().all(|(i, p)| {
            let n = p.len();
            p.bytes().all(|b| b.is_ascii_alphanumeric())
                && if i == 0 {
                    (2..=3).contains(&n)
                } else {
                    (2..=8).contains(&n)
                }
        });
        if code.is_empty() || !valid {
            return Err(failed(
                FailureClass::Capability,
                format!("OCR has no usable language for {language}: {code:?}"),
            ));
        }
        let sup = dir.join(format!("subtitle-{}.{code}.sup", track.ordinal));
        let srt = sup.with_extension("srt");
        let _ = std::fs::remove_file(&srt);
        process::run(
            &mut commands::extract_pgs(ctx, track.ordinal, &sup),
            log,
            cancel,
            |_| {},
        )?;
        process::run(&mut commands::ocr(ctx, &code, &sup), log, cancel, |_| {})?;
        if !srt.metadata().is_ok_and(|m| m.len() > 0) {
            return Err(check_failed(format!(
                "OCR made no text for subtitle track {}",
                track.ordinal
            )));
        }
        let read = sup.with_extension("json");
        if read.is_file() {
            std::fs::rename(&read, self.layout.reading(ctx.job, track.ordinal))
                .map_err(process::io_failed)?;
        }
        if !track.corrections.is_empty() {
            let text = std::fs::read_to_string(&srt).map_err(process::io_failed)?;
            let text = xdis_pipeline::cues::correct(&text, &track.corrections);
            std::fs::write(&srt, text).map_err(process::io_failed)?;
            note(
                log,
                &format!("{} lines as you corrected them", track.corrections.len()),
            );
        }
        std::fs::rename(&srt, &dest).map_err(process::io_failed)?;
        let _ = std::fs::remove_file(&sup);
        manifest(&dest)
    }

    /// SVT-AV1's version, from the banner it prints when an encode starts. Every host of a job
    /// has the same runtime, so this host's version is the chunks' version.
    fn svt_version(&self) -> Option<String> {
        let output = commands::svt_version(&self.tools).output().ok()?;
        String::from_utf8_lossy(&output.stderr)
            .split_once("SVT-AV1 Encoder Lib ")
            .and_then(|(_, rest)| rest.split_whitespace().next())
            .map(str::to_owned)
    }

    fn mux(
        &self,
        ctx: &Ctx,
        log: &Path,
        cancel: &CancelToken,
        progress: &(dyn Fn(&Progress) + Sync),
        collected: Option<&[xdis_wire::MuxInput]>,
    ) -> Result<Manifest, TaskError> {
        let (job, spec) = (ctx.job, ctx.spec);
        let dest = self.layout.mux(job);
        let source_probe: Probe = probe::probe(&self.tools, ctx.source, false)
            .map_err(|e| failed(FailureClass::Transient, e.to_string()))?;
        let check = |path: &Path| -> Result<(), TaskError> {
            let p = probe::probe(&self.tools, path, true)
                .map_err(|e| failed(FailureClass::Transient, e.to_string()))?;
            check::check_mux(spec, &p, &source_probe).map_err(check_failed)?;
            check::check_colour(spec, &p).map_err(check_failed)
        };
        if dest.is_file() && check(&dest).is_ok() {
            return manifest(&dest);
        }
        let mut collection = BTreeMap::new();
        for input in collected.into_iter().flatten() {
            let lease = input.lease;
            if lease.job != job || lease.task <= 0 || lease.epoch <= 0 {
                return Err(check_failed(
                    "collected input is from an invalid lease".into(),
                ));
            }
            let path = self
                .layout
                .collected(job, lease.task, lease.epoch, input.kind)
                .ok_or_else(|| check_failed("invalid collected input kind".into()))?;
            if collection
                .insert((input.kind, input.ordinal), path)
                .is_some()
            {
                return Err(check_failed("a collected input was named twice".into()));
            }
        }
        let input = |kind, ordinal| {
            if collected.is_some() {
                collection.get(&(kind, ordinal)).cloned()
            } else {
                self.layout.artifact(job, kind, ordinal)
            }
            .filter(|path| path.is_file())
            .ok_or_else(|| {
                failed(
                    FailureClass::Transient,
                    format!("missing mux input {kind} {ordinal}"),
                )
            })
        };
        let mut names = Vec::with_capacity(spec.decision.chunks.len());
        let encoded = spec.decision.chunks.iter().filter(|_| spec.reuse.is_none());
        for c in encoded {
            let path = input(xdis_core::TaskKind::Encode, c.index)?;
            let name = path
                .file_name()
                .and_then(|name| name.to_str())
                .ok_or_else(|| check_failed("mux input lacks a generated ASCII filename".into()))?;
            if !name
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b".-".contains(&byte))
            {
                return Err(failed(
                    FailureClass::Deterministic,
                    format!("invalid mux input filename {name}"),
                ));
            }
            names.push(name.to_owned());
        }
        let audio = commands::has_audio_task(spec)
            .then(|| input(xdis_core::TaskKind::Audio, 0))
            .transpose()?;
        let srts: Vec<(u32, PathBuf)> = spec
            .decision
            .subtitles
            .iter()
            .filter(|t| matches!(t.action, SubAction::Ocr { .. }))
            .map(|t| Ok((t.ordinal, input(xdis_core::TaskKind::Subs, t.ordinal)?)))
            .collect::<Result<_, TaskError>>()?;
        let mut srts = srts;
        if spec.reuse.as_ref().is_some_and(|reuse| reuse.same_text) {
            self.check_text(ctx, log, cancel, &srts)?;
        }
        self.style_subtitles(ctx, log, cancel, &mut srts)?;
        let subs: BTreeMap<u32, &Path> = srts.iter().map(|(n, p)| (*n, p.as_path())).collect();
        let concat = if collected.is_some() {
            self.layout.collection(job).join("encoded.ffconcat")
        } else {
            self.layout.concat(job)
        };
        if spec.reuse.is_none() {
            files::write_atomic(&concat, commands::concat_list_named(spec, names).as_bytes())
                .map_err(process::io_failed)?;
        }
        let part = Layout::partial(&dest);
        std::fs::create_dir_all(dest.parent().unwrap()).map_err(process::io_failed)?;
        let reader = Mutex::new(ProgressReader::default());
        let svt = spec
            .settings
            .video
            .settings_tag
            .then(|| self.svt_version())
            .flatten();
        let attached = source_probe.of("attachment").len();
        let dovi = self.layout.dovi(job);
        let payloads = match spec.decision.dovi {
            Some(_) => Some(self.join_dovi(ctx, &concat, &dovi, log, cancel)?),
            None => None,
        };
        let mut cmd = commands::mux(
            ctx,
            match payloads {
                Some(_) => commands::Picture::Joined(&dovi),
                None => commands::Picture::Chunks(&concat),
            },
            audio.as_deref(),
            &subs,
            svt.as_deref(),
            attached,
            &part,
        );
        process::run(&mut cmd, log, cancel, |l| {
            let mut r = reader.lock().unwrap();
            if r.line(l) {
                progress(&r.now);
            }
        })?;
        if let Some(payloads) = &payloads {
            let _ = std::fs::remove_file(&dovi);
            let (list, data) = self.units(&dovi, log, cancel, |data| {
                commands::joined_metadata(&self.tools, &part, data)
            })?;
            xdis_pipeline::dovi::check(payloads, &list, &data).map_err(check_failed)?;
        }
        check(&part)?;
        if let Some(reuse) = &spec.reuse {
            let audio = reuse.audio && !spec.decision.audio.is_empty();
            let before = self.stream_hashes(ctx, &reuse.file, audio, log, cancel)?;
            let after = self.stream_hashes(ctx, &part, audio, log, cancel)?;
            if before != after || before.is_empty() {
                return Err(check_failed(
                    "the picture or the sound is not that of the published file".into(),
                ));
            }
        }
        std::fs::rename(&part, &dest).map_err(process::io_failed)?;
        manifest(&dest)
    }

    /// Runs a command that writes metadata units to a file beside `near` and their list to stdout.
    fn units(
        &self,
        near: &Path,
        log: &Path,
        cancel: &CancelToken,
        command: impl FnOnce(&Path) -> Command,
    ) -> Result<(String, Vec<u8>), TaskError> {
        let file = near.with_extension("units");
        let list = Mutex::new(String::new());
        let done = process::run(&mut command(&file), log, cancel, |line| {
            let mut list = list.lock().unwrap();
            list.push_str(line);
            list.push('\n');
        })
        .and_then(|()| std::fs::read(&file).map_err(process::io_failed));
        let _ = std::fs::remove_file(&file);
        Ok((list.into_inner().unwrap(), done?))
    }

    /// Joins the picture with the source's Dolby Vision into `to`, and returns the metadata of
    /// every frame.
    fn join_dovi(
        &self,
        ctx: &Ctx,
        concat: &Path,
        to: &Path,
        log: &Path,
        cancel: &CancelToken,
    ) -> Result<Vec<Vec<u8>>, TaskError> {
        use std::io::{BufReader, BufWriter};
        let (list, data) = self.units(to, log, cancel, |data| commands::rpus(ctx, data))?;
        let payloads =
            xdis_pipeline::dovi::payloads(ctx.spec, &list, &data).map_err(check_failed)?;
        let out = std::fs::File::create(to).map_err(process::io_failed)?;
        let mut command = commands::joined_video(ctx, concat);
        process::run_read(&mut command, log, cancel, |joined| {
            let joined = BufReader::with_capacity(1 << 20, joined);
            xdis_pipeline::dovi::inject(ctx.spec, &payloads, joined, BufWriter::new(out))
        })?
        .map_err(|e| match e.kind() {
            std::io::ErrorKind::Other => check_failed(e.to_string()),
            _ => process::io_failed(e),
        })?;
        note(log, &format!("Dolby Vision for {} frames", payloads.len()));
        Ok(payloads)
    }

    /// Whether the text that was read again is complete: compared with the published file's.
    fn check_text(
        &self,
        ctx: &Ctx,
        log: &Path,
        cancel: &CancelToken,
        subs: &[(u32, PathBuf)],
    ) -> Result<(), TaskError> {
        let Some(reuse) = &ctx.spec.reuse else {
            return Ok(());
        };
        for (place, track) in ctx.spec.decision.subtitles.iter().enumerate() {
            let Some((_, new)) = subs.iter().find(|(ordinal, _)| *ordinal == track.ordinal) else {
                continue;
            };
            let old = self
                .layout
                .sub(ctx.job, track.ordinal)
                .with_extension("old.srt");
            std::fs::create_dir_all(self.layout.subs_dir(ctx.job)).map_err(process::io_failed)?;
            let mut command = commands::text_of(&self.tools, &reuse.file, place, &old);
            process::run(&mut command, log, cancel, |_| {})?;
            let read = |path: &Path| std::fs::read_to_string(path).map_err(process::io_failed);
            xdis_pipeline::cues::complete(&read(&old)?, &read(new)?)
                .map_err(|why| check_failed(format!("subtitle track {}: {why}", track.ordinal)))?;
        }
        Ok(())
    }

    /// Makes ASS of every track that gets a look, in place of its text in `subs`, and moves copied
    /// pictures onto a cropped picture.
    fn style_subtitles(
        &self,
        ctx: &Ctx,
        log: &Path,
        cancel: &CancelToken,
        subs: &mut Vec<(u32, PathBuf)>,
    ) -> Result<(), TaskError> {
        for track in &ctx.spec.decision.subtitles {
            if track.look.is_none() {
                continue;
            }
            let made = self.layout.styled(ctx.job, track.ordinal);
            std::fs::create_dir_all(self.layout.subs_dir(ctx.job)).map_err(process::io_failed)?;
            let decision = &ctx.spec.decision;
            if track.is_pgs() {
                let Some(crop) = &decision.crop else { continue };
                let whole = made.with_extension("whole.sup");
                let made = made.with_extension("sup");
                let mut command = commands::extract_pgs(ctx, track.ordinal, &whole);
                process::run(&mut command, log, cancel, |_| {})?;
                let sup = std::fs::read(&whole).map_err(process::io_failed)?;
                let sup = xdis_pipeline::crop::moved(&sup, crop, (decision.width, decision.height))
                    .ok_or_else(|| {
                        check_failed(format!("subtitle track {} is not whole", track.ordinal))
                    })?;
                files::write_atomic(&made, &sup).map_err(process::io_failed)?;
                let _ = std::fs::remove_file(&whole);
                subs.push((track.ordinal, made));
                continue;
            }
            let plain = made.with_extension("plain.ass");
            let text = subs
                .iter_mut()
                .find(|(ordinal, _)| *ordinal == track.ordinal);
            let from = text.as_ref().map(|(_, path)| path.as_path());
            let mut command = commands::plain_ass(ctx, from, track.ordinal, &plain);
            process::run(&mut command, log, cancel, |_| {})?;
            let lines = std::fs::read_to_string(&plain).map_err(process::io_failed)?;
            let styled =
                xdis_pipeline::ass::styled(&lines, ctx.spec.picture()).ok_or_else(|| {
                    check_failed(format!("subtitle track {} has no lines", track.ordinal))
                })?;
            files::write_atomic(&made, styled.as_bytes()).map_err(process::io_failed)?;
            let _ = std::fs::remove_file(&plain);
            match text {
                Some((_, path)) => *path = made,
                None => subs.push((track.ordinal, made)),
            }
        }
        Ok(())
    }

    fn stream_hashes(
        &self,
        ctx: &Ctx,
        file: &Path,
        audio: bool,
        log: &Path,
        cancel: &CancelToken,
    ) -> Result<Vec<String>, TaskError> {
        let lines = Mutex::new(Vec::new());
        let mut command = commands::stream_hashes(&self.tools, ctx.spec, file, audio);
        process::run(&mut command, log, cancel, |line| {
            // After the packets' hash, `S=` has those of the track's header, where the
            // Dolby Vision configuration may be new.
            let packets = match ctx.spec.decision.dovi {
                Some(_) => line.split(", S=").next().unwrap_or(line),
                None => line,
            };
            lines.lock().unwrap().push(packets.to_owned());
        })?;
        Ok(lines.into_inner().unwrap())
    }
}

/// BestSource's files for one source: `source-index.<track>.bsindex`.
/// A line of xdis2's own in a task's log.
fn note(log: &Path, line: &str) {
    use std::io::Write;
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .append(true)
        .create(true)
        .open(log)
    {
        let _ = writeln!(f, "xdis2: {line}");
    }
}

fn index_files(dir: &Path) -> std::io::Result<Vec<PathBuf>> {
    let mut found = Vec::new();
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        if entry
            .file_name()
            .as_encoded_bytes()
            .starts_with(b"source-index.")
        {
            found.push(entry.path());
        }
    }
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_ffmpeg_progress_blocks() {
        let mut r = ProgressReader::default();
        for l in [
            "frame=120",
            "fps=29.75",
            "total_size=1048576",
            "out_time_us=2002000",
        ] {
            assert!(!r.line(l));
        }
        assert!(r.line("progress=continue"));
        assert_eq!((r.now.frames, r.now.bytes), (120, 1_048_576));
        assert!((r.now.fps - 29.75).abs() < 1e-9 && (r.now.out_seconds - 2.002).abs() < 1e-9);
        assert!(!r.ended);
        r.line("frame=200");
        r.line("progress=end");
        assert!(r.ended && r.now.frames == 200);
    }
}
