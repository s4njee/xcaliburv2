//! The agent (plan.md G4): runs one task of a job on this host and reports its progress and its
//! result. Every result is written under a `.partial` name, checked, and only then renamed into
//! place, so a result on disk is always a checked one; a rerun finds it and reuses it.
//!
//! Phase 1 runs it in-process on the coordinator. Phase 2 puts it behind `xdis agent --stdio`.

pub mod process;
pub mod service;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use xdis_core::{Chunk, FailureClass, Probe, Spec, SubAction, SubTrack};
use xdis_pipeline::commands::{self, Ctx};
use xdis_pipeline::{Layout, ResolvedTools, check, files, probe};

pub use process::CancelToken;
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
        Task::Encode(c) => format!("encode-{:05}.log", c.index),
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

/// Free memory as the kernel counts it (`MemAvailable`), in MiB.
pub fn mem_available_mib() -> Option<u64> {
    let text = std::fs::read_to_string("/proc/meminfo").ok()?;
    let line = text.lines().find(|l| l.starts_with("MemAvailable:"))?;
    Some(line.split_whitespace().nth(1)?.parse::<u64>().ok()? / 1024)
}

/// The tools and scratch of this host.
pub struct Agent {
    pub host: String,
    pub tools: ResolvedTools,
    pub layout: Layout,
}

impl Agent {
    pub fn new(host: &str, tools: ResolvedTools, layout: Layout) -> std::io::Result<Agent> {
        layout.install_scripts()?;
        Ok(Agent {
            host: host.to_string(),
            tools,
            layout,
        })
    }

    fn ctx<'a>(&'a self, job: i64, spec: &'a Spec, source: &'a Path) -> Ctx<'a> {
        Ctx {
            spec,
            source,
            tools: &self.tools,
            layout: &self.layout,
            job,
        }
    }

    pub fn log_path(&self, job: i64, task: &Task) -> PathBuf {
        self.layout.job_dir(job).join("logs").join(log_name(task))
    }

    /// Where a task's checked result lives, for tasks that have one.
    pub fn result_path(&self, job: i64, task: &Task) -> Option<PathBuf> {
        match task {
            Task::Index => None,
            Task::Encode(c) => Some(self.layout.chunk(job, c.index)),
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
        match task {
            Task::Index => self.index(&ctx, &log, cancel).map(|()| None),
            Task::Encode(c) => self.encode(&ctx, c, &log, cancel, progress).map(Some),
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
        for c in &spec.decision.chunks {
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
        let subs: BTreeMap<u32, &Path> = srts.iter().map(|(n, p)| (*n, p.as_path())).collect();
        let concat = if collected.is_some() {
            self.layout.collection(job).join("encoded.ffconcat")
        } else {
            self.layout.concat(job)
        };
        files::write_atomic(&concat, commands::concat_list_named(spec, names).as_bytes())
            .map_err(process::io_failed)?;
        let part = Layout::partial(&dest);
        std::fs::create_dir_all(dest.parent().unwrap()).map_err(process::io_failed)?;
        let reader = Mutex::new(ProgressReader::default());
        let svt = spec
            .settings
            .video
            .settings_tag
            .then(|| self.svt_version())
            .flatten();
        let mut cmd = commands::mux(ctx, &concat, audio.as_deref(), &subs, svt.as_deref(), &part);
        process::run(&mut cmd, log, cancel, |l| {
            let mut r = reader.lock().unwrap();
            if r.line(l) {
                progress(&r.now);
            }
        })?;
        check(&part)?;
        std::fs::rename(&part, &dest).map_err(process::io_failed)?;
        manifest(&dest)
    }
}

/// BestSource's files for one source: `source-index.<track>.bsindex`.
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
