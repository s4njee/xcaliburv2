//! Reusable video recipes and an adapter to xq's default queue.
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::{self, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{Context, Result, bail, ensure};
use clap::{Args, Subcommand};
use serde::{Deserialize, Serialize};

use crate::paths::resolve_target;

#[derive(Debug, Args)]
pub(crate) struct Video {
    #[command(subcommand)]
    command: VideoCommand,
}

#[derive(Debug, Subcommand)]
enum VideoCommand {
    /// Run a video recipe in the foreground.
    Run {
        /// TOML recipe file.
        recipe: Option<PathBuf>,
        #[arg(
            long,
            hide = true,
            conflicts_with = "recipe",
            required_unless_present = "recipe"
        )]
        snapshot: Option<PathBuf>,
        /// Encode only the first input, keeping the full recipe's resume identity.
        #[arg(long)]
        first_episode_only: bool,
    },
    /// Show or edit an output's live worker targets. Zero pauses new chunks on a worker.
    Slots {
        output: PathBuf,
        #[arg(value_name = "WORKER=N")]
        targets: Vec<String>,
    },
    /// Read a recipe and list exactly what it will encode, without running anything.
    Plan { recipe: PathBuf },
}

#[derive(Debug, Args)]
pub(crate) struct Queue {
    #[command(subcommand)]
    command: QueueCommand,
}

#[derive(Debug, Subcommand)]
enum QueueCommand {
    /// Add video recipes to xq, in this order. Each starts after the previous one succeeds.
    Add {
        #[arg(required = true, value_name = "RECIPE")]
        recipes: Vec<PathBuf>,
        /// Start after an existing xq job succeeds.
        #[arg(long)]
        after: Option<String>,
        /// Alternate xq binary.
        #[arg(long, default_value = "xq", value_name = "PATH")]
        xq: PathBuf,
    },
}

const MAX_LANES: u16 = 32;

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Recipe {
    name: String,
    input: Vec<PathBuf>,
    output: PathBuf,
    /// Optional MKV output basenames keyed by source basename.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    output_names: BTreeMap<String, String>,
    /// Episodes to prepare per worker, including the active episode.
    #[serde(default = "single_episode")]
    buffer_episodes: u8,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    index: Option<Indexing>,
    #[serde(default)]
    video: Encoding,
    #[serde(default)]
    audio: Audio,
    #[serde(default)]
    subtitles: Subtitles,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    mux: Option<Mux>,
    #[serde(default = "local_worker")]
    workers: Vec<Worker>,
    #[serde(default)]
    tools: Tools,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Indexing {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    worker: Option<String>,
    /// Index producers in episode order, repeated across the input list.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    workers: Vec<String>,
    /// Optional index producers keyed by source basename.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    overrides: BTreeMap<String, String>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Mux {
    /// Existing local scratch directory for sources, OCR and any relayed chunks.
    scratch: PathBuf,
    /// If set, collect every verified chunk and mux on this remote worker.
    worker: Option<String>,
    /// Existing absolute or home-relative scratch directory on the remote worker.
    remote_scratch: Option<String>,
    /// Python environment with pgsrip on the remote mux worker.
    #[serde(skip_serializing_if = "Option::is_none")]
    remote_ocr_python: Option<String>,
    /// Tesseract binaries to put ahead of the remote worker's PATH.
    #[serde(skip_serializing_if = "Option::is_none")]
    remote_ocr_bin: Option<String>,
    /// Optional Tesseract models on the remote mux worker.
    #[serde(skip_serializing_if = "Option::is_none")]
    remote_tessdata: Option<String>,
}

fn single_episode() -> u8 {
    1
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
struct Encoding {
    schedule: Schedule,
    deinterlace: Deinterlace,
    crf: u8,
    preset: i8,
    lp: u8,
    chunk_seconds: u16,
}

impl Default for Encoding {
    fn default() -> Self {
        Self {
            schedule: Schedule::Files,
            deinterlace: Deinterlace::None,
            crf: 23,
            preset: 4,
            lp: 3,
            chunk_seconds: 100,
        }
    }
}

#[derive(Debug, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "kebab-case")]
enum Schedule {
    Chunks,
    Files,
}

#[derive(Debug, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "kebab-case")]
enum Deinterlace {
    None,
    Qtgmc,
    Auto,
    Weave,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
struct Audio {
    mode: AudioMode,
    /// Omit for all audio tracks. Zero-based ordinals within the audio stream type.
    tracks: Option<Vec<u32>>,
    mono_kbps: u16,
    stereo_kbps: u16,
    surround_kbps: u16,
}

impl Default for Audio {
    fn default() -> Self {
        Self {
            mode: AudioMode::Opus,
            tracks: None,
            mono_kbps: 128,
            stereo_kbps: 256,
            surround_kbps: 512,
        }
    }
}

#[derive(Debug, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "kebab-case")]
enum AudioMode {
    Opus,
    Copy,
    None,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
struct Subtitles {
    mode: SubtitleMode,
    /// Omit for all subtitle tracks. Zero-based ordinals within the subtitle stream type.
    tracks: Option<Vec<u32>>,
}

impl Default for Subtitles {
    fn default() -> Self {
        Self {
            mode: SubtitleMode::Copy,
            tracks: None,
        }
    }
}

#[derive(Debug, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "kebab-case")]
enum SubtitleMode {
    Copy,
    Tesseract,
    None,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Worker {
    name: String,
    /// Omit to encode here; otherwise this is an SSH destination.
    host: Option<String>,
    slots: u16,
    /// Stop handing out new work below this MemAvailable value.
    min_free_mib: Option<u64>,
}

fn local_worker() -> Vec<Worker> {
    vec![Worker {
        name: "local".into(),
        host: None,
        slots: 1,
        min_free_mib: None,
    }]
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
struct Tools {
    python: String,
    ffmpeg: String,
    ffprobe: String,
    remote_ffmpeg: String,
    remote_ffprobe: String,
    vspipe: String,
    qtgmc_runtime: Option<String>,
    ocr_python: String,
    tessdata: Option<PathBuf>,
}

impl Default for Tools {
    fn default() -> Self {
        Self {
            python: "python3".into(),
            ffmpeg: "ffmpeg".into(),
            ffprobe: "ffprobe".into(),
            remote_ffmpeg: "ffmpeg".into(),
            remote_ffprobe: "ffprobe".into(),
            vspipe: "vspipe".into(),
            qtgmc_runtime: None,
            ocr_python: "python3".into(),
            tessdata: None,
        }
    }
}

impl Recipe {
    fn load(path: &Path) -> Result<Self> {
        let path = path
            .canonicalize()
            .with_context(|| format!("open recipe {}", path.display()))?;
        let mut job: Self = toml::from_str(&fs::read_to_string(&path)?)
            .with_context(|| format!("parse {}", path.display()))?;
        let base = path.parent().expect("canonical recipe has a parent");
        job.output = resolve_target(&base.join(&job.output))?;
        let paths = job.input.iter().map(|p| base.join(p)).collect::<Vec<_>>();
        for p in &paths {
            if p.is_dir() {
                ensure!(
                    !crate::paths::nested(&p.canonicalize()?, &job.output),
                    "input and output directories must be separate"
                );
            }
        }
        job.input = crate::media::sources(&paths)?
            .iter()
            .map(|p| p.canonicalize())
            .collect::<io::Result<Vec<_>>>()?;
        let mut seen = BTreeSet::new();
        job.input.retain(|p| seen.insert(p.clone()));
        if let Some(path) = job.tools.tessdata.take() {
            job.tools.tessdata = Some(base.join(path).canonicalize()?);
        }
        if let Some(mux) = &mut job.mux {
            mux.scratch = base
                .join(&mux.scratch)
                .canonicalize()
                .context("open mux scratch directory")?;
        }
        for tool in [
            &mut job.tools.python,
            &mut job.tools.ffmpeg,
            &mut job.tools.ffprobe,
            &mut job.tools.ocr_python,
        ] {
            let p = Path::new(tool);
            if p.components().count() > 1 && !p.is_absolute() {
                *tool = base
                    .join(p)
                    .canonicalize()?
                    .into_os_string()
                    .into_string()
                    .map_err(|_| anyhow::anyhow!("tool path is not UTF-8"))?;
            }
        }
        job.validate()?;
        Ok(job)
    }

    fn validate(&self) -> Result<()> {
        ensure!(
            !self.name.trim().is_empty() && !self.name.chars().any(char::is_control),
            "name must be a single nonempty line"
        );
        ensure!(!self.input.is_empty(), "no supported video inputs");
        ensure!(
            self.output.is_absolute() && self.input.iter().all(|p| p.is_absolute()),
            "queued paths must be absolute"
        );
        let mut legacy_outputs = BTreeMap::new();
        for src in &self.input {
            ensure!(src.is_file(), "input is not a regular file: {}", src.display());
            ensure!(src.to_str().is_some(), "video input is not UTF-8");
            let name = src.file_name().and_then(|s| s.to_str()).context("input has no filename")?;
            let stem = src.file_stem().and_then(|s| s.to_str()).context("input has no stem")?;
            ensure!(
                legacy_outputs.insert(format!("{stem}.av1.mkv"), name).is_none(),
                "more than one input would publish to the same output"
            );
        }
        let sources: BTreeSet<_> = legacy_outputs.values().copied().collect();
        let mut outputs = BTreeSet::new();
        for (legacy, source) in &legacy_outputs {
            let target = self.output_names.get(*source).unwrap_or(legacy);
            ensure!(
                !target.starts_with('.') && target.ends_with(".mkv")
                    && !target.contains(['/', '\\']) && !target.chars().any(char::is_control),
                "output name for {source} must be a visible .mkv basename"
            );
            ensure!(
                legacy_outputs.get(target).is_none_or(|other| other == source)
                    && outputs.insert(target),
                "more than one input would publish to the same output"
            );
        }
        for source in self.output_names.keys() {
            ensure!(
                sources.contains(source.as_str()),
                "output_names entry does not match a source: {source}"
            );
        }
        ensure!(self.output.to_str().is_some(), "output path is not UTF-8");
        if let Some(mux) = &self.mux {
            ensure!(
                mux.scratch.is_absolute() && mux.scratch.is_dir() && mux.scratch.to_str().is_some(),
                "mux.scratch must be an existing UTF-8 directory"
            );
            if let Some(name) = &mux.worker {
                ensure!(
                    self.workers.iter().any(|w| &w.name == name && w.host.is_some()),
                    "mux.worker must name a remote worker in the recipe"
                );
            }
            for (field, path) in [
                ("remote_scratch", &mux.remote_scratch),
                ("remote_ocr_python", &mux.remote_ocr_python),
                ("remote_ocr_bin", &mux.remote_ocr_bin),
                ("remote_tessdata", &mux.remote_tessdata),
            ] {
                let Some(path) = path else { continue };
                ensure!(
                    mux.worker.is_some()
                        && (path.starts_with('/') || path.starts_with("~/"))
                        && !path.chars().any(char::is_control)
                        && !path.split('/').any(|part| part == ".."),
                    "mux.{field} needs a remote mux.worker and an absolute or ~/ path"
                );
            }
            ensure!(
                mux.remote_ocr_python.is_some()
                    || (mux.remote_ocr_bin.is_none() && mux.remote_tessdata.is_none()),
                "remote OCR options also require mux.remote_ocr_python"
            );
        }
        ensure!(
            self.buffer_episodes > 0,
            "buffer_episodes must include at least the current episode"
        );
        ensure!(
            self.video.crf <= 63
                && (0..=12).contains(&self.video.preset)
                && (1..=6).contains(&self.video.lp)
                && (5..=600).contains(&self.video.chunk_seconds),
            "invalid CRF (0–63), preset (0–12), LP (1–6), or chunk length (5–600 seconds)"
        );
        ensure!(
            self.audio.mono_kbps <= 256
                && self.audio.stereo_kbps <= 512
                && self.audio.surround_kbps <= 768
                && [
                    self.audio.mono_kbps,
                    self.audio.stereo_kbps,
                    self.audio.surround_kbps
                ]
                .iter()
                .all(|&x| x >= 6),
            "invalid Opus bitrate"
        );
        let mut names = BTreeSet::new();
        let mut addresses = BTreeSet::new();
        ensure!(
            !self.workers.is_empty() && self.workers.iter().any(|w| w.slots > 0),
            "at least one worker must have a nonzero target"
        );
        for w in &self.workers {
            ensure!(
                w.name.as_bytes().first().is_some_and(u8::is_ascii_alphanumeric)
                    && w.name
                        .bytes()
                        .all(|c| c.is_ascii_alphanumeric() || b"_.-".contains(&c))
                    && names.insert(&w.name),
                "invalid or duplicate worker name {:?}",
                w.name
            );
            ensure!(w.slots <= MAX_LANES, "worker slot target must be 0–{MAX_LANES}");
            ensure!(
                addresses.insert(w.host.as_deref()),
                "the same execution host may not appear twice"
            );
            if let Some(host) = &w.host {
                ensure!(
                    !host.is_empty() && !host.starts_with('-') && !host.chars().any(char::is_whitespace),
                    "invalid SSH destination"
                );
            }
        }
        if let Some(index) = &self.index {
            ensure!(
                index.worker.is_none() || index.workers.is_empty(),
                "set only one of index.worker and index.workers"
            );
            if let Some(worker) = &index.worker {
                ensure!(names.contains(worker), "index.worker must name a worker in the recipe");
            }
            let producers: BTreeSet<_> = index.workers.iter().collect();
            ensure!(
                producers.len() == index.workers.len() && producers.is_subset(&names),
                "index.workers must contain distinct workers in the recipe"
            );
            for (source, worker) in &index.overrides {
                ensure!(
                    sources.contains(source.as_str()) && names.contains(worker),
                    "index.overrides must map a source basename to a worker in the recipe: {source}"
                );
            }
        }
        for tracks in [&self.audio.tracks, &self.subtitles.tracks].into_iter().flatten() {
            ensure!(
                !tracks.is_empty() && tracks.iter().collect::<BTreeSet<_>>().len() == tracks.len(),
                "track lists must be nonempty and may not repeat an ordinal"
            );
        }
        ensure!(
            self.audio.mode != AudioMode::None || self.audio.tracks.is_none(),
            "audio.tracks cannot be used with audio.mode = none"
        );
        ensure!(
            self.subtitles.mode != SubtitleMode::None || self.subtitles.tracks.is_none(),
            "subtitles.tracks cannot be used with subtitles.mode = none"
        );
        Ok(())
    }
}

fn state(output: &Path) -> PathBuf {
    crate::guard::work_dir(output).join("video")
}

fn atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    let mut part = tempfile::NamedTempFile::new_in(path.parent().context("path has no parent")?)?;
    part.write_all(bytes)?;
    part.persist(path)?;
    Ok(())
}

fn slots(output: &Path, edits: &[String]) -> Result<u8> {
    let path = state(&resolve_target(output)?);
    let base: BTreeMap<String, u16> = serde_json::from_slice(
        &fs::read(path.join("workers.json"))
            .context("this output has no video fleet yet; start the recipe first")?,
    )?;
    let control = path.join("slots.json");
    let lock = fs::OpenOptions::new()
        .write(true)
        .truncate(false)
        .create(true)
        .mode(0o600)
        .open(path.join("slots.lock"))?;
    lock.lock()?;
    let mut values = match fs::read(&control) {
        Ok(bytes) => serde_json::from_slice(&bytes).context("invalid existing slot file")?,
        Err(e) if e.kind() == io::ErrorKind::NotFound => BTreeMap::new(),
        Err(e) => return Err(e.into()),
    };
    for edit in edits {
        let (name, n) = edit.split_once('=').context("give WORKER=N")?;
        ensure!(base.contains_key(name), "unknown worker {name:?}");
        let n: u16 = n.parse().context("slot target must be a number")?;
        ensure!(n <= MAX_LANES, "slot target must be 0–{MAX_LANES}");
        values.insert(name.to_owned(), n);
    }
    if !edits.is_empty() {
        atomic(&control, &serde_json::to_vec_pretty(&values)?)?;
    }
    let status: serde_json::Value = fs::read(path.join("status.json"))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default();
    for (name, default) in &base {
        let active = status["workers"][name]["active"].as_u64().unwrap_or(0);
        println!("{name}: {active}/{} active", values.get(name).unwrap_or(default));
    }
    Ok(0)
}

pub(crate) fn video(args: Video) -> Result<u8> {
    match args.command {
        VideoCommand::Plan { recipe } => {
            println!("{}", serde_json::to_string_pretty(&Recipe::load(&recipe)?)?);
            Ok(0)
        }
        VideoCommand::Slots { output, targets } => slots(&output, &targets),
        VideoCommand::Run {
            recipe,
            snapshot,
            first_episode_only,
        } => {
            let job = if let Some(path) = recipe {
                Recipe::load(&path)?
            } else {
                let file = snapshot.context("provide a recipe")?;
                let job: Recipe = serde_json::from_reader(File::open(file)?)?;
                job.validate()?;
                job
            };
            fs::create_dir_all(&job.output)?;
            let _lock = crate::guard::lock(&job.output)?;
            let dir = state(&job.output);
            fs::create_dir_all(&dir)?;
            let runtime = tempfile::tempdir_in(&dir)?;
            for (name, text) in [
                ("runner.py", include_str!("runner.py")),
                ("worker.py", include_str!("worker.py")),
                ("frames.vpy", include_str!("frames.vpy")),
                ("ocr.py", include_str!("ocr.py")),
            ] {
                fs::write(runtime.path().join(name), text)?;
            }
            let spec = runtime.path().join("job.json");
            fs::write(&spec, serde_json::to_vec(&job)?)?;
            let mut command = Command::new(&job.tools.python);
            command.arg(runtime.path().join("runner.py")).arg(spec).arg(&dir);
            if first_episode_only {
                command.arg("--first-episode-only");
            }
            let status = command
                .stdin(Stdio::null())
                .status()
                .with_context(|| format!("run the video backend with {}", job.tools.python))?;
            Ok(status.code().and_then(|n| u8::try_from(n).ok()).unwrap_or(crate::cli::exit::INTERRUPTED))
        }
    }
}

pub(crate) fn queue(args: Queue) -> Result<u8> {
    let QueueCommand::Add {
        recipes,
        mut after,
        xq,
    } = args.command;
    let jobs = recipes
        .iter()
        .map(|p| Recipe::load(p))
        .collect::<Result<Vec<_>>>()?;
    let state = x_config::Dirs::new()
        .context("cannot locate xdis state")?
        .state("xdis")
        .join("queue");
    fs::create_dir_all(&state)?;
    let executable = crate::paths::xdis_executable()?;
    for job in jobs {
        let mut snapshot = tempfile::Builder::new()
            .prefix("video-")
            .suffix(".json")
            .tempfile_in(&state)?;
        serde_json::to_writer_pretty(&mut snapshot, &job)?;
        let (_, path) = snapshot.keep()?;
        let mut cmd = Command::new(&xq);
        cmd.env_remove("XCALIBUR_TOOL");
        cmd.arg("add").args(["--retry-interrupted", "--label", &job.name]);
        if let Some(ref id) = after {
            cmd.arg("--after").arg(id);
        }
        if executable
            .file_name()
            .is_some_and(|n| !n.to_string_lossy().starts_with("xdis"))
        {
            cmd.args(["-e", "XCALIBUR_TOOL=xdis"]);
        }
        let out = cmd
            .arg("--")
            .arg(&executable)
            .args(["video", "run", "--snapshot"])
            .arg(&path)
            .output();
        let out = match out {
            Ok(out) => out,
            Err(e) => {
                let _ = fs::remove_file(&path);
                return Err(e)
                    .with_context(|| format!("start {} (xq is required for the queue)", xq.display()));
            }
        };
        if !out.status.success() {
            // Preserve the snapshot: an error on the socket can occur after the daemon accepted it.
            bail!(
                "xq did not confirm {:?}: {}",
                job.name,
                String::from_utf8_lossy(&out.stderr).trim()
            );
        }
        let id = String::from_utf8(out.stdout)?.trim().to_string();
        ensure!(
            id.parse::<u64>().is_ok(),
            "xq did not return a job id for {:?}",
            job.name
        );
        println!("{id}");
        after = Some(id);
    }
    Ok(0)
}
