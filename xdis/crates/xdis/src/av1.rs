//! First distributed video pipeline. Split compressed input once, schedule AV1 chunks
//! on the coordinator and SSH hosts, and publish only after checking the whole timeline.

mod batch;
mod hdr;
pub(crate) mod ladder;
mod prepared;
mod prefetch;
mod progress;
mod quality;
mod slots;
mod task_dir;

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::num::NonZeroU16;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc;
use std::time::Duration;

use anyhow::{bail, ensure, Context, Result};
use clap::{Args, ValueEnum};
use serde::{Deserialize, Serialize};
use xdis_jobs::{process, CancelToken};
use xdis_ledger::{FileStamp, Ledger};
use xdis_media::probe::{FieldOrder, FrameRate, Rational, Video};
use xdis_media::{layout, scenes, segment, split, ChunkSource, Layout, Probe, Requested, SplitSettings};

use crate::{cli::exit, display::ChunkPhase, events, guard, media, remote};
use progress::{Observer, Reporter};
use slots::Budget;
use task_dir::TaskDir;

#[derive(Debug, Clone, Copy, ValueEnum)]
enum Audio {
    Opus,
    Copy,
}

#[derive(Debug, Args)]
pub(crate) struct Options {
    /// Where to publish the new .av1.mkv files
    #[arg(long, value_name = "DIR")]
    output: PathBuf,
    /// Input files or directories to search
    #[arg(required = true, value_name = "SOURCE")]
    sources: Vec<PathBuf>,
    #[command(flatten)]
    fleet: Fleet,
    /// AV1 constant quality
    #[arg(long, default_value_t = 30, value_parser = clap::value_parser!(u8).range(0..=63))]
    crf: u8,
    /// Per-scene quality target, such as vmaf:93, xpsnr:35 or ssimulacra2:80
    #[arg(long, value_name = "METRIC:SCORE")]
    target: Option<quality::Target>,
    /// Frame percentile to target (5 is the low-quality tail)
    #[arg(long, requires = "target", value_parser = clap::value_parser!(u8).range(0..=100))]
    percentile: Option<u8>,
    /// Maximum CRF probes per scene [default: 4]
    #[arg(long, requires = "target", value_parser = clap::value_parser!(u8).range(1..=16))]
    quality_probes: Option<u8>,
    /// TOML job settings with per-scene or frame range overrides
    #[arg(long, value_name = "TOML")]
    zones: Option<PathBuf>,
    /// Use CUDA VMAF on this selected host (or local); repeat for more hosts
    #[arg(long, requires = "target", value_name = "DEST")]
    gpu_host: Vec<String>,
    /// Encoder preset (smaller is slower; HDR10+ uses libaom presets 0–8)
    #[arg(long, default_value_t = 4, value_parser = clap::value_parser!(u8).range(0..=12))]
    preset: u8,
    /// SVT-AV1 parallelism level or libaom thread count per chunk
    #[arg(long, default_value_t = 2, value_parser = clap::value_parser!(u8).range(1..=6))]
    lp: u8,
    /// Seconds a chunk aims for
    #[arg(long, default_value_t = 30, value_parser = clap::value_parser!(u16).range(5..=120))]
    chunk: u16,
    /// scenes, keyframes, auto, or whole
    #[arg(long, default_value = "scenes")]
    method: Requested,
    /// Encode audio to Opus or copy the original audio
    #[arg(long, value_enum, default_value = "opus")]
    audio: Audio,
    /// Prepare verified source segments for a later encode, without connecting to workers
    #[arg(long, conflicts_with = "dry_run")]
    prepare_only: bool,
    /// Plan only, without splitting, encoding, or connecting to workers
    #[arg(long)]
    dry_run: bool,
    /// Estimate dry-run encode time at this measured aggregate frame rate
    #[arg(long, requires = "dry_run", value_name = "FPS", value_parser = positive_fps)]
    estimate_fps: Option<f64>,
    /// Live terminal view, periodic lines, no terminal status, or NDJSON on stderr
    #[arg(long, value_enum, default_value = "auto")]
    pub(crate) progress: events::Progress,
}

#[derive(Debug, Clone, Args)]
pub(crate) struct Fleet {
    /// SSH destination to use alongside the coordinator; repeat for more hosts
    #[arg(long = "host", value_name = "DEST")]
    hosts: Vec<String>,
    /// Fleet scheduling [auto: files for a batch, chunks for a single input]
    #[arg(long, value_enum, default_value = "auto")]
    schedule: batch::Schedule,
    /// CPU slots reserved by each scheduled file or chunk. Does not change FFmpeg arguments
    #[arg(long, default_value = "1", value_name = "N")]
    cpus_per_task: NonZeroU16,
    /// Coordinator's slot budget [default: one task's worth]
    #[arg(long, value_name = "N")]
    local_slots: Option<NonZeroU16>,
    /// Slot budget for a selected SSH destination; repeat per host [default: one task's worth]
    #[arg(long, value_name = "DEST=N")]
    host_slots: Vec<HostSlots>,
    /// Keep up to N future chunks staged on a selected SSH worker
    #[arg(long, value_name = "DEST=N")]
    host_prefetch: Vec<HostSlots>,
    /// FFmpeg on the coordinator
    #[arg(long, default_value = "ffmpeg", value_name = "PATH")]
    ffmpeg: PathBuf,
    /// FFprobe on the coordinator
    #[arg(long, default_value = "ffprobe", value_name = "PATH")]
    ffprobe: PathBuf,
    /// FFmpeg executable on each SSH host (must report the same version)
    #[arg(long, default_value = "ffmpeg", value_name = "PATH")]
    remote_ffmpeg: String,
}

impl std::ops::Deref for Options {
    type Target = Fleet;
    fn deref(&self) -> &Fleet {
        &self.fleet
    }
}

fn positive_fps(arg: &str) -> std::result::Result<f64, &'static str> {
    arg.parse::<f64>()
        .ok()
        .filter(|n| n.is_finite() && *n > 0.0)
        .ok_or("expected a positive, finite frame rate")
}

#[derive(Debug, Clone)]
struct HostSlots {
    destination: String,
    slots: NonZeroU16,
}

impl std::str::FromStr for HostSlots {
    type Err = &'static str;

    fn from_str(value: &str) -> std::result::Result<Self, Self::Err> {
        let (destination, slots) = value.rsplit_once('=').ok_or("expected DEST=N")?;
        if destination.is_empty() {
            return Err("missing SSH destination in DEST=N");
        }
        let slots = slots
            .parse()
            .map_err(|_| "slot budget must be a positive integer from 1 to 65535")?;
        Ok(Self {
            destination: destination.to_owned(),
            slots,
        })
    }
}

fn budgets(opts: &Options) -> Result<Vec<Budget>> {
    let mut selected = BTreeSet::new();
    for host in &opts.hosts {
        ensure!(
            !host.is_empty() && !host.starts_with('-') && !host.chars().any(char::is_whitespace),
            "invalid SSH destination"
        );
        ensure!(selected.insert(host.as_str()), "duplicate SSH destination {host}");
    }
    let mut configured = BTreeMap::new();
    for host in &opts.host_slots {
        let name = host.destination.as_str();
        ensure!(
            selected.contains(name),
            "--host-slots names {name}, which was not selected with --host"
        );
        ensure!(
            configured.insert(name, host.slots).is_none(),
            "duplicate --host-slots for {name}"
        );
    }
    let mut buffered = BTreeSet::new();
    for host in &opts.host_prefetch {
        let name = host.destination.as_str();
        ensure!(
            selected.contains(name),
            "--host-prefetch names {name}, which was not selected with --host"
        );
        ensure!(buffered.insert(name), "duplicate --host-prefetch for {name}");
    }
    let cost = opts.cpus_per_task;
    std::iter::once(("local", opts.local_slots))
        .chain(
            opts.hosts
                .iter()
                .map(|name| (name.as_str(), configured.get(name.as_str()).copied())),
        )
        .map(|(name, slots)| {
            let total = slots.unwrap_or(cost);
            Budget::new(total, cost).with_context(|| {
                format!("{name} has {total} slots, but each chunk needs {cost} (--cpus-per-task)")
            })
        })
        .collect()
}

#[derive(Debug)]
enum Worker {
    Local,
    Ssh(Box<remote::Ssh>),
}

impl Worker {
    fn name(&self) -> &str {
        match self {
            Self::Local => "local",
            Self::Ssh(ssh) => &ssh.host,
        }
    }

    fn ffmpeg(&self, opts: &Options, args: &[&str], cancel: &CancelToken) -> Result<process::Output> {
        match self {
            Self::Local => Ok(process::run(Command::new(&opts.ffmpeg).args(args), cancel)?),
            Self::Ssh(ssh) => {
                let mut script = format!("exec {}", remote::sh_path(&opts.remote_ffmpeg));
                for arg in args {
                    script.push(' ');
                    script.push_str(&remote::sh_quote(arg));
                }
                Ok(process::run(&mut ssh.command(&script), cancel)?)
            }
        }
    }
}

/// A release/build identifier, not a hash of a sample encode. Architecture-specific
/// build strings and CPU dispatch never enter the cross-host compatibility decision.
fn version(output: &[u8]) -> Result<String> {
    let text = std::str::from_utf8(output)?;
    let mut words = text.lines().next().unwrap_or_default().split_whitespace();
    ensure!(
        words.next() == Some("ffmpeg") && words.next() == Some("version"),
        "unexpected ffmpeg -version output"
    );
    Ok(words.next().context("missing FFmpeg version")?.to_owned())
}

fn compatible(workers: &[Worker], opts: &Options, cancel: &CancelToken) -> Result<String> {
    let local = version(&workers[0].ffmpeg(opts, &["-version"], cancel)?.stdout)?;
    for worker in workers {
        let setup = || -> Result<()> {
            if !matches!(worker, Worker::Local) {
                let got = version(&worker.ffmpeg(opts, &["-version"], cancel)?.stdout)?;
                ensure!(
                    got == local,
                    "FFmpeg version {got} does not match local {local}; select a matching --remote-ffmpeg"
                );
            }
            quality::check_worker(worker, opts, cancel)?;
            Ok(())
        };
        setup().with_context(|| format!("check encoder on {}", worker.name()))?;
    }
    Ok(local)
}

fn check_encoder(workers: &[Worker], opts: &Options, codec: hdr::Codec, cancel: &CancelToken) -> Result<()> {
    check_encoder_named(workers, opts, codec.name(), codec.dolby, cancel)
}

fn check_encoder_named(
    workers: &[Worker],
    opts: &Options,
    name: &str,
    dolby: bool,
    cancel: &CancelToken,
) -> Result<()> {
    for worker in workers {
        let out = worker
            .ffmpeg(opts, &["-hide_banner", "-h", &format!("encoder={name}")], cancel)
            .with_context(|| format!("check encoder on {}", worker.name()))?
            .combined();
        ensure!(
            out.contains(&format!("Encoder {name} ")),
            "FFmpeg on {} does not provide {name}",
            worker.name()
        );
        ensure!(
            !dolby
                || out
                    .lines()
                    .any(|line| line.trim_start().starts_with("-dolbyvision ")),
            "{name} on {} does not support Dolby Vision RPU encoding",
            worker.name()
        );
    }
    Ok(())
}

fn worker_list(opts: &Options, scratch: &Path) -> Result<Vec<Worker>> {
    let mut workers = vec![Worker::Local];
    for host in &opts.hosts {
        let config_name = format!("av1-{}", workers.len());
        workers.push(Worker::Ssh(Box::new(remote::Ssh::new(
            scratch,
            &config_name,
            host,
        )?)));
    }
    Ok(workers)
}

struct Plan {
    source: PathBuf,
    target: PathBuf,
    stamp: FileStamp,
    probe: Probe,
    rate: Rational,
    layout: Layout,
    ladder_gop: Option<u64>,
    zones: Vec<quality::Overrides>,
    hdr: hdr::Hdr,
    explanation: String,
}

fn supported_video(probe: &Probe) -> Result<(&Video, Rational)> {
    let video = probe.video.as_ref().context("no motion video stream")?;
    let FrameRate::Constant { rate } = video.frame_rate else {
        bail!("AV1 chunking currently needs constant frame rate; VFR is not supported");
    };
    ensure!(
        rate.num > 0 && rate.den > 0 && video.frames > 0,
        "cannot determine the video frame rate"
    );
    ensure!(
        matches!(video.field_order, FieldOrder::Progressive | FieldOrder::Unknown),
        "AV1 chunking currently needs progressive video"
    );
    ensure!(
        video.discarded_packets == 0 && video.start_pts == 0 && probe.start_time_s.abs() <= 0.001,
        "AV1 chunking does not yet handle edit lists or a nonzero source start"
    );
    ensure!(
        video.keyframes.first().is_some_and(|k| k.frame == 0 && !k.open),
        "the source must start at a closed keyframe"
    );
    ensure!(
        video.decoded_frames.is_none_or(|n| n == video.frames),
        "source packet and decoded frame counts differ"
    );
    ensure!(
        !probe
            .warnings
            .iter()
            .any(|w| w.contains("repeat a timestamp") || w.contains("video packets have no timestamp")),
        "source video has missing or repeated timestamps"
    );
    ensure!(
        matches!(video.pix_fmt.as_deref(), Some("yuv420p" | "yuv420p10le")),
        "only yuv420p and yuv420p10le are supported"
    );
    ensure!(
        !probe
            .streams
            .iter()
            .any(|s| s.kind == "video" && !s.attached_pic && s.index != video.index),
        "sources with multiple motion video streams are not supported"
    );
    Ok((video, rate))
}

fn plan(
    ledger: &mut Ledger,
    source: &Path,
    target: PathBuf,
    opts: &Options,
    zones: &quality::Zones,
    grid: Option<u16>,
    cancel: &CancelToken,
) -> Result<Plan> {
    let stamp = media::stamp(source)?;
    let req = media::ProbeRequest {
        paths: vec![source.to_path_buf()],
        ffprobe: opts.ffprobe.clone(),
        refresh: false,
        jobs: 1,
    };
    let mut p = None;
    media::probe_all(ledger, &req, |r| p = Some(r.result))?;
    let probe = p.context("source was not probed")??;
    let (video, rate) = supported_video(&probe)?;
    let hdr = if opts.dry_run {
        hdr::Hdr::preview(video)
    } else {
        hdr::Hdr::inspect(video, opts, source, cancel)?
    };
    let mut cuts = media::stored_scenes(ledger, source)?.map(|(_, frames)| frames);
    let want_scenes =
        opts.method == Requested::Scenes || (opts.method == Requested::Auto && opts.target.is_some());
    if cuts.is_none() && want_scenes && !opts.dry_run {
        let scene_opts = xdis_media::SceneOptions {
            ffmpeg: opts.ffmpeg.clone(),
            threads: 2,
            ..Default::default()
        };
        let scratch = tempfile::tempdir()?;
        let frames = scenes::detect(source, video.index, &scene_opts, scratch.path())?;
        ensure!(
            media::stamp(source)? == stamp,
            "source changed during scene detection"
        );
        ledger.store_scenes(
            source,
            stamp,
            xdis_media::SCENES_VERSION,
            &scene_opts.detector(),
            &serde_json::to_string(&frames)?,
            xdis_ledger::now_ms(),
        )?;
        cuts = Some(frames);
    }
    let method = if opts.method == Requested::Auto && (hdr.is_hdr() || video.hdr.has_dynamic_metadata()) {
        if cuts.is_some() {
            Requested::Scenes
        } else {
            Requested::Keyframes
        }
    } else {
        opts.method
    };
    let settings = SplitSettings::with_target(method, f64::from(opts.chunk));
    let mut split = split::choose(&probe, &settings, cuts.as_deref());
    if let Some(cuts) = cuts.as_deref().filter(|_| want_scenes && opts.target.is_some()) {
        split.chunks = quality::scene_spans(cuts, video.frames, rate, opts.chunk);
        split.method = split::Method::Scenes;
        split.reasons = vec!["quality target keeps detected scene boundaries".into()];
    }
    if let Some(seconds) = grid {
        split.chunks = ladder::frame_grid(video.frames, rate, seconds)?;
        split.reasons = vec![format!("one shared {seconds}s segment grid across renditions")];
    }
    let preview = opts.dry_run && cuts.is_none() && want_scenes;
    let (spans, overrides) = zones.apply(&split.chunks, rate, preview)?;
    if hdr.is_hdr() || hdr.codec().aom {
        for zone in &overrides {
            let settings = quality::Decision::default().encode(opts, zone);
            ensure!(
                settings.filters.is_none(),
                "zone filters are not supported when preserving HDR metadata"
            );
            ensure!(
                !hdr.codec().aom || settings.grain.is_none(),
                "zone grain is an SVT-AV1 setting and cannot be used with HDR10+ (libaom-av1)"
            );
            ensure!(
                !hdr.codec().aom || settings.preset <= 8,
                "HDR10+ zone preset must be 0–8"
            );
        }
    }
    if spans.len() != split.chunks.len() {
        split
            .reasons
            .push("zones split chunks at frame boundaries".into());
    }
    split.chunks = spans;
    let ladder_gop = grid.and_then(|_| split.chunks.iter().map(|c| c.frames).max());
    let layout = layout::layout(video, &split.chunks).map_err(anyhow::Error::msg)?;
    ensure!(media::stamp(source)? == stamp, "source changed during planning");
    let mut explanation = format!(
        "{}\n{}  workers local{}",
        progress::safe_text(&source.to_string_lossy()),
        if let Some(seconds) = grid {
            format!(
                "  plan    {} fixed segments at about {seconds}s\n",
                split.chunks.len()
            )
        } else {
            split.explain()
        },
        opts.hosts
            .iter()
            .map(|h| format!(", {}", progress::safe_text(h)))
            .collect::<String>()
    );
    if preview {
        explanation.push_str("\n  preview uses keyframes until scene detection has run");
        if opts.zones.is_some() {
            explanation.push_str("; scene-index zones will resolve after detection");
        }
    }
    if let Some(target) = opts.target {
        explanation.push_str(&format!(
            "\n  quality target {target} at p{}; up to {} probes per scene",
            opts.percentile.unwrap_or(5),
            opts.quality_probes.unwrap_or(4)
        ));
    }
    if hdr.is_hdr() || video.color.is_hdr() || video.hdr.has_dynamic_metadata() {
        explanation.push_str(&format!(
            "\n  preserve HDR metadata with {}{}",
            hdr.codec().name(),
            if hdr.codec().dolby {
                " (Dolby Vision profile 10)"
            } else {
                ""
            }
        ));
    }
    if opts.dry_run && video.pix_fmt.as_deref() == Some("yuv420p10le") {
        explanation.push_str("\n  dry run samples leading HDR metadata; the encode checks every frame");
    }
    Ok(Plan {
        source: source.into(),
        target,
        stamp,
        probe,
        rate,
        layout,
        ladder_gop,
        zones: overrides,
        hdr,
        explanation,
    })
}

fn output_name(source: &Path, dir: &Path) -> Result<PathBuf> {
    let mut name = source
        .file_stem()
        .context("missing source filename")?
        .to_os_string();
    name.push(".av1.mkv");
    Ok(dir.join(name))
}

pub(crate) fn report(video: &Path, json: bool) -> Result<u8> {
    quality::report(video, json)
}

pub(crate) fn run(ledger: &mut Ledger, opts: &Options) -> Result<u8> {
    let budgets = budgets(opts)?;
    quality::validate_options(opts)?;
    let zones = quality::Zones::load(opts.zones.as_deref())?;
    let output = crate::paths::resolve_target(&opts.output)?;
    for source in &opts.sources {
        if source.is_dir() && crate::paths::nested(&source.canonicalize()?, &output) {
            bail!("input and output directories must be separate");
        }
    }
    let mut targets = BTreeSet::new();
    let mut todo = Vec::new();
    for source in media::sources(&opts.sources)? {
        let canonical = source.canonicalize()?;
        let target = output_name(&source, &output)?;
        ensure!(
            canonical != target,
            "output would replace input {}",
            source.display()
        );
        ensure!(
            targets.insert(target.clone()),
            "multiple sources map to {}",
            target.display()
        );
        todo.push((canonical, target));
    }
    ensure!(!todo.is_empty(), "no video inputs found");
    let fleet: Vec<_> = std::iter::once("local")
        .chain(opts.hosts.iter().map(String::as_str))
        .zip(budgets.iter().copied())
        .map(|(n, b)| (progress::safe_text(n), b))
        .collect();
    let budget_lines = || {
        std::iter::once(format!(
            "xdis av1: each scheduled task reserves {} CPU slot(s)",
            opts.cpus_per_task
        ))
        .chain(fleet.iter().map(|(n, b)| format!("xdis av1: {n}: {b}")))
    };
    if opts.dry_run {
        for line in budget_lines() {
            println!("{line}");
        }
        println!(
            "  schedule by {}",
            if opts.schedule.by_file(todo.len()) {
                "file"
            } else {
                "chunk"
            }
        );
        for (source, target) in todo {
            let plan = plan(ledger, &source, target, opts, &zones, None, &CancelToken::new())?;
            println!("{}", plan.explanation);
            let frames = plan.probe.video.as_ref().unwrap().frames;
            match opts.estimate_fps.and_then(|fps| {
                Duration::try_from_secs_f64(frames as f64 / fps)
                    .ok()
                    .map(|d| (fps, d))
            }) {
                Some((fps, d)) => {
                    let probing = if opts.target.is_some() {
                        ", quality probes,"
                    } else {
                        ""
                    };
                    println!(
                        "  estimated encode time {} at {fps:.1} fps (excludes transfer{probing} and mux)",
                        crate::view::hms(d)
                    );
                }
                None => println!(
                    "  estimated encode time unknown; pass --estimate-fps with a measured fleet rate"
                ),
            }
        }
        return Ok(exit::OK);
    }
    fs::create_dir_all(&output)?;
    if opts.prepare_only {
        // The prepared source is published atomically. A previous episode can be encoding while
        // later sources are prepared, but a second preparer must not write the same cache.
        let _lock = guard::lock(&prepared::root(&output))?;
        return with_cancel(|cancel| {
            let split_version = version(&Worker::Local.ffmpeg(opts, &["-version"], cancel)?.stdout)?;
            for (source, target) in todo {
                let plan = plan(ledger, &source, target, opts, &zones, None, cancel)?;
                eprintln!("{}", plan.explanation);
                let dir = prepared::prepare(&plan, opts, &split_version, &output, cancel)?;
                println!("{}", dir.display());
            }
            Ok(exit::OK)
        });
    }
    let _lock = guard::lock(&output)?;
    let reporter = Reporter::new(guard::work_dir(&output).join(progress::LIVE_FILE), fleet.clone())?;
    for line in budget_lines() {
        reporter.info(line);
    }
    let ssh_config = tempfile::tempdir()?;
    let workers = worker_list(opts, ssh_config.path())?;
    with_cancel(|cancel| {
        let version = compatible(&workers, opts, cancel)?;
        let checked = std::sync::Mutex::new(BTreeSet::new());
        let queue = batch::Queue {
            command: "av1",
            schedule: opts.schedule,
            fleet: (&workers, &budgets),
            cost: opts.cpus_per_task,
            reporter: &reporter,
            cancel,
        };
        queue.run(ledger, todo, |ledger, source, target, fleet, reporter| {
            require_absent(&target)?;
            quality::recover_report(&target)?;
            if opts.target.is_some() || opts.zones.is_some() {
                require_absent(&quality::report_path(&target))?;
            }
            let plan = plan(ledger, source, target, opts, &zones, None, cancel)?;
            let codec = plan.hdr.codec();
            {
                let mut checked = checked
                    .lock()
                    .map_err(|_| anyhow::anyhow!("encoder check poisoned"))?;
                if !checked.contains(&codec) {
                    check_encoder(&workers, opts, codec, cancel)?;
                    checked.insert(codec);
                }
            }
            reporter.info(plan.explanation.clone());
            encode(ledger, &plan, opts, fleet, &version, (&output, reporter), cancel)
        })
    })
}

fn with_cancel<T>(f: impl FnOnce(&CancelToken) -> Result<T>) -> Result<T> {
    let cancel = CancelToken::new();
    let mut signals =
        signal_hook::iterator::Signals::new([signal_hook::consts::SIGINT, signal_hook::consts::SIGTERM])?;
    let handle = signals.handle();
    let signal_token = cancel.clone();
    let signal_thread = std::thread::spawn(move || {
        if signals.forever().next().is_some() {
            signal_token.cancel();
        }
    });
    let result = f(&cancel);
    handle.close();
    let _ = signal_thread.join();
    result
}

fn require_absent(path: &Path) -> Result<()> {
    match fs::symlink_metadata(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e.into()),
        Ok(_) => bail!("output already exists: {}", path.display()),
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Encoding {
    crf: u8,
    preset: u8,
    grain: Option<u8>,
    filters: Option<String>,
}

impl Encoding {
    fn base(opts: &Options, crf: u8) -> Self {
        Self {
            crf,
            preset: opts.preset,
            grain: None,
            filters: None,
        }
    }
}

fn encode_args(plan: &Plan, chunk: &ChunkSource, opts: &Options, encoding: &Encoding) -> Vec<String> {
    encode_argv(plan, chunk, opts, encoding, None)
}

fn encode_argv(
    plan: &Plan,
    chunk: &ChunkSource,
    opts: &Options,
    encoding: &Encoding,
    rendition: Option<&ladder::Rendition>,
) -> Vec<String> {
    let end = chunk.trim_start + chunk.frames;
    let pix = plan.probe.video.as_ref().unwrap().pix_fmt.as_deref().unwrap();
    let timebase = format!("{}/{}", plan.rate.den, plan.rate.num);
    let mut filter = quality::timeline(chunk.trim_start, end, &timebase, encoding.filters.as_deref());
    if let Some(r) = rendition {
        filter.push_str(&r.scale());
    }
    let mut svt = format!("lp={}", opts.lp);
    if let Some(grain) = encoding.grain {
        svt.push_str(&format!(":film-grain={grain}"));
    }
    let codec = plan.hdr.codec();
    let mut args: Vec<String> = [
        "-nostdin",
        "-hide_banner",
        "-v",
        "warning",
        "-xerror",
        "-y",
        "-f",
        "concat",
        "-safe",
        "1",
    ]
    .map(str::to_owned)
    .to_vec();
    plan.hdr.input_args(&mut args);
    args.extend(
        [
            "-i",
            "input.ffconcat",
            "-map",
            "0:v:0",
            "-vf",
            &filter,
            "-fps_mode",
            "passthrough",
            "-enc_time_base",
            &timebase,
            "-c:v",
            rendition.map_or(codec.name(), |r| r.codec.encoder()),
            "-crf",
            &encoding.crf.to_string(),
        ]
        .map(str::to_owned),
    );
    if let Some(r) = rendition {
        r.encoder_args(&mut args, opts.lp);
    } else if codec.aom {
        args.extend(
            [
                "-cpu-used",
                &encoding.preset.to_string(),
                "-b:v",
                "0",
                "-threads",
                &opts.lp.to_string(),
                "-row-mt",
                "1",
                "-lag-in-frames",
                "0",
            ]
            .map(str::to_owned),
        );
    } else {
        args.extend(["-preset", &encoding.preset.to_string(), "-svtav1-params", &svt].map(str::to_owned));
    }
    if codec.dolby {
        args.extend(["-dolbyvision", "1"].map(str::to_owned));
    }
    // A ladder's encoder arguments must not vary with the worker or the
    // shorter last segment. Only the trim span changes for a rendition.
    let gop = plan.ladder_gop.unwrap_or(240).to_string();
    args.extend(["-pix_fmt", pix, "-g", &gop].map(str::to_owned));
    let color = &plan.probe.video.as_ref().unwrap().color;
    for (flag, value) in [
        ("-color_range", &color.range),
        ("-colorspace", &color.space),
        ("-color_trc", &color.transfer),
        ("-color_primaries", &color.primaries),
    ] {
        if let Some(value) = value {
            args.extend([flag.to_owned(), value.clone()]);
        }
    }
    args.extend(["-f", "matroska", "encoded.mkv"].map(str::to_owned));
    args
}

fn chunk_name(index: u32) -> String {
    format!("chunk{index:05}.mkv")
}

fn cache_id(plan: &Plan, opts: &Options, version: &str, output: &Path) -> Result<String> {
    let mut hash = xxhash_rust::xxh3::Xxh3::new();
    for path in [&plan.source, output] {
        let bytes = path.as_os_str().as_bytes();
        hash.update(&bytes.len().to_le_bytes());
        hash.update(bytes);
    }
    hash.update(format!("av1-v1 {version} {:?}\n", plan.stamp).as_bytes());
    if opts.target.is_none() && opts.zones.is_none() {
        hash.update(&serde_json::to_vec(&plan.layout)?);
        for chunk in &plan.layout.chunks {
            hash.update(&serde_json::to_vec(&encode_args(
                plan,
                chunk,
                opts,
                &Encoding::base(opts, opts.crf),
            ))?);
        }
    } else {
        hash.update(b"span-cache-v1");
    }
    Ok(format!("{:032x}", hash.digest128()))
}

#[derive(Debug, Serialize, Deserialize)]
struct Manifest {
    index: u32,
    first_frame: u64,
    frames: u64,
    bytes: u64,
    xxh3: String,
    host: String,
    elapsed_s: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    score: Option<quality::Score>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    svt_av1_version: Option<String>,
}

fn svt_version(stderr: &[u8]) -> Option<String> {
    String::from_utf8_lossy(stderr)
        .lines()
        .filter_map(|line| line.split_once("SVT-AV1 Encoder Lib")?.1.split_whitespace().next())
        .find(|version| {
            version.trim_start_matches('v').starts_with(|c: char| c.is_ascii_digit())
                && version.bytes().all(|b| b.is_ascii_alphanumeric() || b".+_-".contains(&b))
        })
        .map(str::to_owned)
}

#[derive(Clone)]
struct Task {
    chunk: ChunkSource,
    encoding: Encoding,
    rendition: Option<ladder::Rendition>,
    view_index: u32,
    cache_id: String,
    cache_index: u32,
    file: PathBuf,
}

impl Task {
    fn caption(&self) -> String {
        self.rendition.as_ref().map_or_else(
            || format!("chunk {}", self.chunk.index),
            |r| format!("rendition {} chunk {}", r.name, self.chunk.index),
        )
    }

    fn manifest(&self, ledger: &Ledger) -> Result<Option<Manifest>> {
        let Some(mut m) = ledger
            .video_chunk(&self.cache_id, self.cache_index)?
            .and_then(|s| serde_json::from_str::<Manifest>(&s).ok())
        else {
            return Ok(None);
        };
        if m.first_frame != self.chunk.start_frame || m.frames != self.chunk.frames {
            return Ok(None);
        }
        m.index = self.chunk.index;
        Ok(Some(m))
    }

    fn reuse(&self, ledger: &Ledger) -> Result<bool> {
        let Some(m) = self.manifest(ledger)? else {
            return Ok(false);
        };
        Ok(xdis_jobs::exec::hash_file(&self.file)
            .is_ok_and(|(bytes, hash)| bytes == m.bytes && hash == m.xxh3))
    }
}

fn task_list(job: &Job, base: &str, decisions: &[quality::Decision]) -> Result<Vec<Task>> {
    let per_span = job.opts.target.is_some() || job.opts.zones.is_some();
    let metric = quality::key(job.opts)?;
    job.plan
        .layout
        .chunks
        .iter()
        .zip(decisions)
        .map(|(chunk, decision)| {
            let encoding = decision.encode(job.opts, &job.plan.zones[chunk.index as usize]);
            let (cache_id, cache_index, file) = if per_span {
                let mut hash = xxhash_rust::xxh3::Xxh3::new();
                hash.update(b"final-v1");
                hash.update(base.as_bytes());
                hash.update(&chunk.start_frame.to_le_bytes());
                hash.update(&chunk.frames.to_le_bytes());
                hash.update(&metric);
                hash.update(&serde_json::to_vec(&encode_args(
                    job.plan, chunk, job.opts, &encoding,
                ))?);
                let key = format!("{:032x}", hash.digest128());
                let file = job.parts.join(format!("verified-{key}.mkv"));
                (key, 0, file)
            } else {
                (
                    base.to_owned(),
                    chunk.index,
                    job.parts.join(chunk_name(chunk.index)),
                )
            };
            Ok(Task {
                chunk: *chunk,
                encoding,
                rendition: None,
                view_index: chunk.index,
                cache_id,
                cache_index,
                file,
            })
        })
        .collect()
}

struct Job<'a> {
    plan: &'a Plan,
    opts: &'a Options,
    parts: &'a Path,
    source_parts: &'a Path,
    cancel: &'a CancelToken,
    reporter: &'a Reporter,
}

fn encode(
    ledger: &mut Ledger,
    plan: &Plan,
    opts: &Options,
    fleet: (&[Worker], &[Budget]),
    version: &str,
    (output, reporter): (&Path, &Reporter),
    cancel: &CancelToken,
) -> Result<()> {
    let id = cache_id(plan, opts, version, output)?;
    reporter.begin(&plan.source, &plan.layout.chunks);
    let parts = guard::work_dir(output).join("av1").join(&id);
    fs::create_dir_all(&parts)?;
    let report = opts.target.is_some() || opts.zones.is_some();
    let assembly = tempfile::tempdir_in(&parts)?;
    let (audio, (quality_report, encode_settings)) = std::thread::scope(|scope| -> Result<_> {
        let audio = scope.spawn(|| encode_audio(plan, opts, &parts, cancel));
        let video = (|| {
            let split_dir = tempfile::tempdir_in(&parts)?;
            let saved_source = prepared::location(plan, version, output)?;
            let use_prepared = saved_source.is_dir();
            let job = Job {
                plan,
                opts,
                parts: &parts,
                source_parts: if use_prepared { &saved_source } else { split_dir.path() },
                cancel,
                reporter,
            };
            let mut decisions: Vec<_> = plan
                .layout
                .chunks
                .iter()
                .map(|_| quality::Decision::default())
                .collect();
            let mut tasks = if opts.target.is_none() {
                task_list(&job, &id, &decisions)?
            } else {
                Vec::new()
            };
            fn pending<'a>(ledger: &Ledger, tasks: &'a [Task], reporter: &Reporter) -> Result<Vec<&'a Task>> {
                let mut pending = Vec::new();
                for task in tasks {
                    if task.reuse(ledger)? {
                        reporter.stage(task.chunk.index, ChunkPhase::Verified, None);
                        reporter.info(format!(
                            "xdis av1: chunk {} verified from cache",
                            task.chunk.index
                        ));
                    } else {
                        pending.push(task);
                    }
                }
                Ok(pending)
            }
            let mut todo = pending(ledger, &tasks, reporter)?;
            if opts.target.is_some() || !todo.is_empty() {
                if use_prepared {
                    reporter.state("Checking prepared segments");
                    prepared::verify(plan, &saved_source, cancel)?;
                    reporter.info(format!("xdis av1: using prepared source segments in {}", saved_source.display()));
                } else {
                    split_source(&job)?;
                }
                if opts.target.is_some() {
                    reporter.state("Probing quality");
                    let mut key = format!(
                        "quality-v1:{id}:{}:{}:{:032x}",
                        opts.preset,
                        opts.lp,
                        xxhash_rust::xxh3::xxh3_128(&quality::key(opts)?)
                    );
                    if plan.hdr.is_hdr() {
                        let codec = plan.hdr.codec();
                        key.push_str(&format!(":hdr:{}:{}", codec.name(), codec.dolby));
                    }
                    decisions = quality::choose(ledger, &job, fleet, &key)?;
                    tasks = task_list(&job, &id, &decisions)?;
                    todo = pending(ledger, &tasks, reporter)?;
                }
                if !todo.is_empty() {
                    reporter.state("Encoding");
                    chunks(ledger, &job, fleet, &todo)?;
                }
            }
            let mut manifests = Vec::new();
            for task in &tasks {
                fs::hard_link(&task.file, assembly.path().join(chunk_name(task.chunk.index)))?;
                manifests.push(
                    task.manifest(ledger)?
                        .context("missing verified chunk manifest")?,
                );
            }
            let settings = mux_settings(plan.hdr.codec(), opts.lp, &tasks, &manifests)?;
            let report = report
                .then(|| quality::stage_report(&job, version, manifests, decisions))
                .transpose()?;
            Ok::<_, anyhow::Error>((report, settings))
        })();
        let audio = audio.join().map_err(|_| anyhow::anyhow!("audio task panicked"))?;
        Ok((audio?, video?))
    })?;
    reporter.state("Muxing");
    let video = mux(
        plan,
        opts,
        assembly.path(),
        audio.as_ref().map(|file| file.path()),
        &encode_settings,
        cancel,
        reporter,
    )?;
    quality::publish(&plan.target, video, quality_report)?;
    reporter.published(&plan.target);
    println!("{}", plan.target.display());
    Ok(())
}

fn mux_settings(
    codec: hdr::Codec,
    lp: u8,
    tasks: &[Task],
    manifests: &[Manifest],
) -> Result<String> {
    let mut settings = serde_json::json!({
        "encoder": if codec.aom { "libaom AV1" } else { "SVT-AV1" },
        "lp": lp,
    });
    let mut variants = BTreeSet::new();
    for task in tasks {
        let mut variant = serde_json::to_value(&task.encoding)?;
        variant.as_object_mut().unwrap().retain(|_, value| !value.is_null());
        variants.insert(serde_json::to_string(&variant)?);
    }
    let variants: Vec<serde_json::Value> = variants.iter()
        .map(|raw| serde_json::from_str(raw)).collect::<serde_json::Result<_>>()?;
    if let [only] = variants.as_slice() {
        settings.as_object_mut().unwrap().extend(only.as_object().unwrap().clone());
    } else {
        settings["encode_variants"] = serde_json::json!(variants);
    }
    if !codec.aom {
        let versions: BTreeSet<_> = manifests.iter().filter_map(|m| m.svt_av1_version.as_deref()).collect();
        let incomplete = manifests.iter().any(|m| m.svt_av1_version.is_none());
        if versions.len() == 1 && !incomplete {
            settings["svt_av1_version"] = serde_json::json!(versions.first());
        } else {
            settings["svt_av1_versions"] = serde_json::json!(versions);
            settings["svt_av1_version_incomplete"] = serde_json::json!(incomplete);
        }
    }
    Ok(serde_json::to_string(&settings)?)
}

fn split_source(job: &Job) -> Result<()> {
    let Job {
        plan,
        opts,
        source_parts,
        cancel,
        reporter,
        ..
    } = *job;
    reporter.state("Splitting");
    split_input(plan, opts, source_parts, cancel)
}

fn split_input(plan: &Plan, opts: &Options, source_parts: &Path, cancel: &CancelToken) -> Result<()> {
    let video = plan.probe.video.as_ref().unwrap();
    let mut cmd = Command::new(&opts.ffmpeg);
    cmd.args(plan.layout.split_args(&plan.source, video.index, source_parts));
    process::run(&mut cmd, cancel)?;
    segment::verify(&opts.ffprobe, &plan.layout, source_parts)?;
    ensure!(
        media::stamp(&plan.source)? == plan.stamp,
        "source changed while splitting"
    );
    Ok(())
}

fn encode_audio(
    plan: &Plan,
    opts: &Options,
    dir: &Path,
    cancel: &CancelToken,
) -> Result<Option<tempfile::NamedTempFile>> {
    if !matches!(opts.audio, Audio::Opus) || !plan.probe.streams.iter().any(|s| s.kind == "audio") {
        return Ok(None);
    }
    let part = tempfile::Builder::new().prefix("audio-").tempfile_in(dir)?;
    process::run(
        Command::new(&opts.ffmpeg)
            .args(["-nostdin", "-hide_banner", "-v", "error", "-xerror", "-y", "-i"])
            .arg(&plan.source)
            .args([
                "-map",
                "0:a",
                "-c:a",
                "libopus",
                "-b:a",
                "128k",
                "-map_chapters",
                "-1",
                "-avoid_negative_ts",
                "disabled",
                "-f",
                "matroska",
            ])
            .arg(part.path()),
        cancel,
    )
    .context("encode audio")?;
    Ok(Some(part))
}

enum ChunkEvent {
    Started {
        worker: usize,
        index: u32,
    },
    Finished {
        worker: usize,
        index: u32,
        outcome: Result<Manifest>,
    },
}

fn chunks(ledger: &mut Ledger, job: &Job, fleet: (&[Worker], &[Budget]), tasks: &[&Task]) -> Result<()> {
    let (workers, budgets) = fleet;
    let command = if job.plan.ladder_gop.is_some() {
        "ladder"
    } else {
        "av1"
    };
    let lanes = slots::seed_lanes(budgets, tasks.len());
    let keyed: BTreeMap<_, _> = tasks.iter().map(|t| (t.view_index, *t)).collect();
    let (tx, rx) = mpsc::channel();
    let next = AtomicUsize::new(lanes.len());
    let buffers: Vec<_> = workers
        .iter()
        .map(|worker| {
            if !matches!(worker, Worker::Ssh(_)) {
                return None;
            }
            job.opts.host_prefetch.iter().find(|s| s.destination == worker.name()).map(|s| {
                prefetch::Buffer::new(usize::from(s.slots.get()))
            })
        })
        .collect();
    let mut active = vec![0; workers.len()];
    let mut peak = vec![0; workers.len()];
    let mut failures = Vec::new();
    std::thread::scope(|scope| {
        let mut started = vec![false; workers.len()];
        for (first, worker_index) in lanes.into_iter().enumerate() {
            let worker = &workers[worker_index];
            let (tx, next) = (tx.clone(), &next);
            let buffer = buffers[worker_index].as_ref();
            let spawned = std::thread::Builder::new().spawn_scoped(scope, move || {
                let mut initial = Some(first);
                loop {
                    if job.cancel.is_cancelled() {
                        break;
                    }
                    let (task, ready) = if let Some(i) = initial.take() {
                        (tasks[i], None)
                    } else if let Some((task, scratch)) = buffer.and_then(|buffer| buffer.take(job.cancel)) {
                        (task, Some(scratch))
                    } else if let Some(task) = tasks.get(next.fetch_add(1, Ordering::Relaxed)) {
                        (*task, None)
                    } else {
                        break;
                    };
                    let index = task.view_index;
                    if job.cancel.is_cancelled() {
                        break;
                    }
                    if tx
                        .send(ChunkEvent::Started {
                            worker: worker_index,
                            index,
                        })
                        .is_err()
                    {
                        break;
                    }
                    let observer = job.reporter.chunk(index, Some(worker_index));
                    let start = std::time::Instant::now();
                    let scratch = ready.unwrap_or_else(|| stage_chunk(job, task, worker, &observer, false));
                    if let Some(buffer) = buffer {
                        buffer.prime();
                    }
                    let outcome = scratch.and_then(|scratch| {
                        encode_staged_chunk(job, task, worker, &observer, scratch, start)
                    })
                        .with_context(|| format!("{} {}", worker.name(), task.caption()));
                    if tx
                        .send(ChunkEvent::Finished {
                            worker: worker_index,
                            index,
                            outcome,
                        })
                        .is_err()
                    {
                        break;
                    }
                }
            });
            if let Err(e) = spawned {
                failures.push(anyhow::anyhow!(e).context(format!("start AV1 lane for {}", worker.name())));
                break;
            }
            started[worker_index] = true;
        }
        for (worker_index, buffer) in buffers.iter().enumerate() {
            let Some(buffer) = buffer else { continue };
            if !started[worker_index] {
                continue;
            }
            let worker = &workers[worker_index];
            let next = &next;
            let spawned = std::thread::Builder::new().spawn_scoped(scope, move || {
                let _close = buffer.close_on_drop();
                while buffer.can_stage(job.cancel) {
                    let Some(&task) = tasks.get(next.fetch_add(1, Ordering::Relaxed)) else { break };
                    let observer = job.reporter.chunk(task.view_index, Some(worker_index));
                    let scratch = stage_chunk(job, task, worker, &observer, true);
                    if scratch.is_ok() {
                        job.reporter.info(format!("xdis {command}: {} buffered on {}", task.caption(), worker.name()));
                    }
                    buffer.push((task, scratch));
                }
            });
            if let Err(e) = spawned {
                drop(buffer.close_on_drop());
                job.reporter.info(format!("xdis {command}: buffering unavailable on {}: {e}", worker.name()));
            }
        }
        drop(tx);
        for event in rx {
            let (worker_index, index, outcome) = match event {
                ChunkEvent::Started { worker, index } => {
                    active[worker] += 1;
                    peak[worker] = peak[worker].max(active[worker]);
                    job.reporter.info(format!(
                        "xdis {command}: {} started on {} ({})",
                        keyed[&index].caption(),
                        workers[worker].name(),
                        budgets[worker].usage(active[worker])
                    ));
                    continue;
                }
                ChunkEvent::Finished {
                    worker,
                    index,
                    outcome,
                } => {
                    active[worker] -= 1;
                    (worker, index, outcome)
                }
            };
            match outcome {
                Ok(m) => {
                    let task = keyed[&index];
                    let checkpoint =
                        serde_json::to_string(&m)
                            .map_err(anyhow::Error::from)
                            .and_then(|json| {
                                Ok(ledger.store_video_chunk(&task.cache_id, task.cache_index, &json)?)
                            });
                    match checkpoint {
                        Ok(()) => {
                            job.reporter
                                .stage(index, ChunkPhase::Verified, Some(worker_index));
                            job.reporter.info(format!(
                                "xdis {command}: {} verified on {} ({} frames, {:.1}s); {}",
                                task.caption(),
                                m.host,
                                m.frames,
                                m.elapsed_s,
                                budgets[worker_index].usage(active[worker_index])
                            ));
                        }
                        Err(e) => {
                            job.reporter.stage(index, ChunkPhase::Failed, Some(worker_index));
                            failures.push(e);
                        }
                    }
                }
                Err(e) => {
                    job.reporter.stage(index, ChunkPhase::Failed, Some(worker_index));
                    failures.push(e);
                }
            }
        }
    });
    for ((worker, budget), tasks) in workers.iter().zip(budgets).zip(peak) {
        job.reporter.info(format!(
            "xdis {command}: {} peak: {}",
            worker.name(),
            budget.usage(tasks)
        ));
    }
    if let Some(error) = failures.into_iter().next() {
        return Err(error);
    }
    ensure!(!job.cancel.is_cancelled(), "encoding cancelled");
    Ok(())
}

fn stage_chunk<'a>(
    job: &'a Job<'a>,
    task: &Task,
    worker: &'a Worker,
    observer: &Observer,
    prefetch: bool,
) -> Result<TaskDir<'a>> {
    if matches!(worker, Worker::Ssh(_)) {
        observer.stage(if prefetch { ChunkPhase::Prefetching } else { ChunkPhase::Pushing });
    }
    let scratch = TaskDir::stage(job, worker, &task.chunk)?;
    if matches!(worker, Worker::Ssh(_)) {
        observer.stage(if prefetch { ChunkPhase::Buffered } else { ChunkPhase::Pushed });
    }
    Ok(scratch)
}

fn encode_staged_chunk(job: &Job, task: &Task, worker: &Worker, observer: &Observer, scratch: TaskDir<'_>, start: std::time::Instant) -> Result<Manifest> {
    let chunk = &task.chunk;
    // Observability alone doesn't change the stable encoding identity.
    let mut args = ["-nostats", "-progress", "pipe:2", "-stats_period", "0.5"]
        .map(str::to_owned)
        .to_vec();

    args.extend(encode_argv(
        job.plan,
        chunk,
        job.opts,
        &task.encoding,
        task.rendition.as_ref(),
    ));

    observer.stage(ChunkPhase::Encoding);
    let measured = job.opts.target.is_some();
    let (encoded, score, svt_av1_version) = scratch.encode_and_pull(
        &args,
        observer,
        || {
            measured
                .then(|| quality::measure(job, worker, &scratch, chunk, &task.encoding, false))
                .transpose()
        },
        measured,
    )?;
    observer.stage(ChunkPhase::Pulled);
    job.plan.hdr.verify(
        &job.opts.ffprobe,
        &encoded,
        chunk.start_frame,
        chunk.frames,
        job.plan.rate,
        job.cancel,
    )?;
    if let Some(r) = &task.rendition {
        ladder::check_stream(&job.opts.ffprobe, &encoded, r, job.cancel)?;
    } else if task.encoding.filters.is_some() {
        check_geometry(job, &encoded)?;
    }
    let (bytes, xxh3) = xdis_jobs::exec::hash_file(&encoded)?;
    File::open(&encoded)?.sync_all()?;
    fs::rename(&encoded, &task.file)?;
    File::open(job.parts)?.sync_all()?;
    Ok(Manifest {
        index: chunk.index,
        first_frame: chunk.start_frame,
        frames: chunk.frames,
        bytes,
        xxh3,
        score,
        svt_av1_version,
        host: worker.name().to_owned(),
        elapsed_s: start.elapsed().as_secs_f64(),
    })
}

fn check_geometry(job: &Job, encoded: &Path) -> Result<()> {
    let out = process::run(
        Command::new(&job.opts.ffprobe)
            .args([
                "-v",
                "error",
                "-select_streams",
                "v:0",
                "-show_entries",
                "stream=width,height",
                "-of",
                "csv=p=0:s=x",
            ])
            .arg(encoded),
        job.cancel,
    )?;
    let v = job.plan.probe.video.as_ref().unwrap();
    let geometry = format!("{}x{}", v.width, v.height);
    ensure!(
        std::str::from_utf8(&out.stdout)?.trim() == geometry,
        "zone filters must preserve the source dimensions ({geometry})"
    );
    Ok(())
}

#[derive(Deserialize)]
struct Frames {
    #[serde(default)]
    frames: Vec<Frame>,
}

#[derive(Deserialize)]
struct Frame {
    key_frame: u8,
    best_effort_timestamp_time: Option<String>,
}

/// Decoding the entire output also decodes both sides of every boundary. Use
/// presentation timestamps, not packet PTS in decoding order.
fn check_frames(
    ffprobe: &Path,
    path: &Path,
    expected: u64,
    rate: Rational,
    cancel: &CancelToken,
) -> Result<()> {
    let report = read_frames(ffprobe, path, cancel)?;
    ensure!(
        report.frames.len() as u64 == expected,
        "{} has {} decoded frames, expected {expected}",
        path.display(),
        report.frames.len()
    );
    let mut timing = FrameTiming::new(path, rate);
    for (index, frame) in report.frames.iter().enumerate() {
        timing.check(
            index,
            frame.key_frame == 1,
            frame
                .best_effort_timestamp_time
                .as_deref()
                .and_then(|p| p.parse::<f64>().ok()),
        )?;
    }
    Ok(())
}

fn read_frames(ffprobe: &Path, path: &Path, cancel: &CancelToken) -> Result<Frames> {
    let out = process::run(
        Command::new(ffprobe)
            .args([
                "-v",
                "error",
                "-select_streams",
                "v:0",
                "-show_frames",
                "-show_entries",
                "frame=key_frame,best_effort_timestamp_time",
                "-of",
                "json",
            ])
            .arg(path),
        cancel,
    )?;
    ensure!(
        out.stderr.is_empty(),
        "video decode errors in {}: {}",
        path.display(),
        String::from_utf8_lossy(&out.stderr)
    );
    Ok(serde_json::from_slice(&out.stdout)?)
}

struct FrameTiming<'a> {
    path: &'a Path,
    previous: f64,
    period: f64,
}

impl<'a> FrameTiming<'a> {
    fn new(path: &'a Path, rate: Rational) -> Self {
        Self {
            path,
            previous: f64::NEG_INFINITY,
            period: rate.as_f64().recip(),
        }
    }

    fn check(&mut self, index: usize, key: bool, pts: Option<f64>) -> Result<()> {
        let path = self.path;
        ensure!(
            index != 0 || key,
            "{} does not start with a keyframe",
            path.display()
        );
        let pts = pts.context("missing video frame timestamp")?;
        let wanted = index as f64 * self.period;
        // The Matroska time base is milliseconds. Each chunk can round once
        // when written and once at concat/mux.
        ensure!(
            pts > self.previous && (pts - wanted).abs() <= 0.0021,
            "{} frame {index} has timestamp {pts:.6}, expected {wanted:.6}",
            path.display()
        );
        self.previous = pts;
        Ok(())
    }
}

#[derive(Default)]
struct PacketSpan {
    low: Option<f64>,
    high: Option<f64>,
    last_dts: Option<f64>,
}

fn check_packets(
    ffprobe: &Path,
    path: &Path,
    audio: &BTreeSet<u32>,
    seconds: f64,
    period: f64,
    cancel: &CancelToken,
) -> Result<()> {
    let output = process::run(
        Command::new(ffprobe)
            .args([
                "-v",
                "error",
                "-show_packets",
                "-show_entries",
                "packet=stream_index,dts_time,pts_time,duration_time",
                "-of",
                "compact=p=0:nk=0",
            ])
            .arg(path),
        cancel,
    )?;
    ensure!(
        output.stderr.is_empty(),
        "could not scan muxed packets: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let text = std::str::from_utf8(&output.stdout)?;
    let mut streams: BTreeMap<u32, PacketSpan> = BTreeMap::new();
    for line in text.lines() {
        let fields: Vec<_> = line.split('|').filter_map(|f| f.split_once('=')).collect();
        let field = |name| fields.iter().find(|(k, _)| *k == name).map(|(_, v)| *v);
        let Some(index) = field("stream_index").and_then(|n| n.parse::<u32>().ok()) else {
            continue;
        };
        if index != 0 && !audio.contains(&index) {
            continue;
        }
        let number = |name| {
            field(name)
                .and_then(|v| v.parse::<f64>().ok())
                .filter(|n| n.is_finite())
        };
        let pts = number("pts_time").context("missing audio or video packet timestamp")?;
        let dts = number("dts_time").unwrap_or(pts);
        let duration = number("duration_time").unwrap_or(if index == 0 { period } else { 0.0 });
        let span = streams.entry(index).or_default();
        ensure!(
            span.last_dts.is_none_or(|prev| dts >= prev),
            "non-monotonic packet timestamps on muxed stream {index}"
        );
        span.last_dts = Some(dts);
        span.low = Some(span.low.map_or(pts, |v| v.min(pts)));
        span.high = Some(span.high.map_or(pts + duration, |v| v.max(pts + duration)));
    }
    let Some(video) = streams.get(&0).and_then(|s| s.high.zip(s.low)) else {
        bail!("muxed video has no packets")
    };
    ensure!(
        ((video.0 - video.1) - seconds).abs() <= period,
        "muxed video duration differs from the source frame timeline by more than one frame"
    );
    for index in audio {
        let Some((end, start)) = streams.get(index).and_then(|s| s.high.zip(s.low)) else {
            bail!("muxed audio stream {index} has no packets");
        };
        ensure!(
            ((end - start) - (video.0 - video.1)).abs() <= 0.05
                && (start - video.1).abs() <= 0.05
                && (end - video.0).abs() <= 0.05,
            "muxed audio stream {index} does not line up with video within 50 ms"
        );
    }
    Ok(())
}

fn frame_micros(frame: u64, rate: Rational) -> u128 {
    (u128::from(frame) * rate.den as u128 * 1_000_000 + rate.num as u128 / 2) / rate.num as u128
}

fn concat_file(plan: &Plan) -> String {
    let mut list = String::from("ffconcat version 1.0\n");
    let time_us = |f| frame_micros(f, plan.rate);
    for chunk in &plan.layout.chunks {
        let micros = time_us(chunk.start_frame + chunk.frames) - time_us(chunk.start_frame);
        list.push_str(&format!(
            "file '{}'\nduration {}.{:06}\n",
            chunk_name(chunk.index),
            micros / 1_000_000,
            micros % 1_000_000
        ));
    }
    list
}

fn mux(
    plan: &Plan,
    opts: &Options,
    dir: &Path,
    encoded_audio: Option<&Path>,
    encode_settings: &str,
    cancel: &CancelToken,
    reporter: &Reporter,
) -> Result<tempfile::NamedTempFile> {
    require_absent(&plan.target)?;
    let list_path = dir.join("encoded.ffconcat");
    fs::write(&list_path, concat_file(plan))?;
    let target_dir = plan.target.parent().context("no output directory")?;
    let part = tempfile::Builder::new()
        .prefix(".xdis-av1-")
        .tempfile_in(target_dir)?;
    let mut cmd = Command::new(&opts.ffmpeg);
    cmd.args([
        "-nostdin",
        "-hide_banner",
        "-v",
        "warning",
        "-xerror",
        "-y",
        "-f",
        "concat",
        "-safe",
        "1",
        "-i",
    ])
    .arg(&list_path)
    .arg("-i")
    .arg(&plan.source);
    if let Some(audio) = encoded_audio {
        cmd.arg("-copyts").arg("-i").arg(audio);
    }
    cmd.args([
        "-map",
        "0:v:0",
        "-map_metadata",
        "1",
        "-map_chapters",
        "1",
        "-c",
        "copy",
    ]);
    let video = plan.probe.video.as_ref().unwrap();
    cmd.args(["-map_metadata:s:v:0", &format!("1:s:{}", video.index)]);
    cmd.args(["-metadata:s:v:0", &format!("XDIS_ENCODE_SETTINGS={encode_settings}")]);
    let mut audio = BTreeSet::new();
    let mut audio_ordinal = 0;
    let mut mapped = 1;
    for stream in &plan.probe.streams {
        if matches!(stream.kind.as_str(), "audio" | "subtitle" | "attachment") || stream.attached_pic {
            let input = if stream.kind == "audio" && encoded_audio.is_some() {
                format!("2:a:{audio_ordinal}")
            } else {
                format!("1:{}", stream.index)
            };
            cmd.args(["-map", &input]);
            if stream.kind == "audio" {
                audio.insert(mapped);
                audio_ordinal += 1;
            }
            mapped += 1;
        }
    }
    cmd.args(["-avoid_negative_ts", "disabled", "-f", "matroska"])
        .arg(part.path());
    let result = process::run(&mut cmd, cancel)?;
    ensure!(
        !String::from_utf8_lossy(&result.stderr)
            .to_lowercase()
            .contains("non-monoton"),
        "FFmpeg had to correct a non-monotonic timestamp while muxing"
    );
    reporter.state("Verifying");
    plan.hdr
        .verify(&opts.ffprobe, part.path(), 0, video.frames, plan.rate, cancel)?;
    let period = plan.rate.as_f64().recip();
    check_packets(
        &opts.ffprobe,
        part.path(),
        &audio,
        video.frames as f64 * period,
        period,
        cancel,
    )?;
    ensure!(
        media::stamp(&plan.source)? == plan.stamp,
        "source changed during encoding"
    );
    ensure!(!cancel.is_cancelled(), "encoding cancelled");
    part.as_file().sync_all()?;
    Ok(part)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ffmpeg_match_ignores_compiler_cpu_and_calibration_bytes() {
        let a = b"ffmpeg version n9.1-fleet Copyright\nbuilt with GCC for x86\nconfiguration: --arch=x86\n";
        let b = b"ffmpeg version n9.1-fleet Copyright\nbuilt with GCC for arm\nconfiguration: --arch=arm\n";
        assert_eq!(version(a).unwrap(), version(b).unwrap());
        assert_ne!(
            version(a).unwrap(),
            version(b"ffmpeg version n9.1-other Copyright\n").unwrap()
        );
        assert!(version(b"command not found").is_err());
    }
}
