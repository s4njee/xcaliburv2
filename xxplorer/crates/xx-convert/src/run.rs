use std::collections::{BTreeSet, HashMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::fs::{self, File};
use std::io;
#[cfg(unix)]
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Mutex, TryLockError, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, ensure};
use xx_core::shares::refuse_writes;
#[cfg(unix)]
use xx_ops::TrashSnapshot;
use xx_ops::{ConversionUndo, JobControl};

use crate::command;
use crate::naming::NameFacts;
use crate::platform::symlink;
use crate::process::{Deadline, supervise};
use crate::{
    Codec, EncodePass, Existing, Format, Job, NamePlanRequest, PassMode, Rate, Tools, probe_video,
};

#[derive(Clone, Debug)]
pub enum Progress {
    Waiting,
    Started {
        total: usize,
    },
    Encoding {
        source: PathBuf,
        done: usize,
        total: usize,
        elapsed_ms: u64,
        duration_ms: Option<u64>,
        fps: Option<f32>,
        eta: Option<Duration>,
        pass: EncodePass,
    },
    Images {
        source: Option<PathBuf>,
        active: usize,
        done: usize,
        total: usize,
        images_per_second: Option<f64>,
        eta: Option<Duration>,
    },
    Resolved {
        done: usize,
        total: usize,
    },
}

#[derive(Debug, Default)]
pub struct Report {
    pub outputs: Vec<PathBuf>,
    pub skipped: usize,
}

struct Plan {
    source: PathBuf,
    target: PathBuf,
    facts: NameFacts,
    snapshot: Option<fs::Metadata>,
}

pub(crate) fn same_source(a: &fs::Metadata, b: &fs::Metadata) -> bool {
    #[cfg(windows)]
    let identity = |m: &fs::Metadata| (m.len(), m.modified().ok(), m.created().ok());
    #[cfg(unix)]
    let identity = |m: &fs::Metadata| {
        (
            m.dev(),
            m.ino(),
            m.len(),
            m.mtime(),
            m.mtime_nsec(),
            m.ctime(),
            m.ctime_nsec(),
        )
    };
    identity(a) == identity(b)
}

#[cfg(unix)]
fn encode_phase(
    command: &mut Command,
    control: &JobControl,
    timeout: Deadline,
    source: &Path,
    pass: EncodePass,
    mut report: impl FnMut(u64, Option<f32>, Option<f64>),
) -> Result<u64> {
    let phase = match pass {
        EncodePass::Single => "Converting",
        EncodePass::Analysis => "Analyzing pass 1 of 2 for",
        EncodePass::Final => "Encoding pass 2 of 2 for",
    };
    let mut elapsed = 0;
    let mut frames = 0;
    let mut fps = None;
    let mut speed = None;
    let mut reported = 0;
    let capture = supervise(command, control, timeout, true, |line| {
        if let Some(value) = line.strip_prefix("fps=") {
            fps = value
                .trim()
                .parse::<f32>()
                .ok()
                .filter(|value| value.is_finite() && *value > 0.0);
        }
        if let Some(value) = line.strip_prefix("speed=") {
            speed = value
                .trim()
                .strip_suffix('x')
                .and_then(|value| value.parse::<f64>().ok())
                .filter(|value| value.is_finite() && *value > 0.0);
        }
        if let Some(count) = line
            .strip_prefix("frame=")
            .and_then(|n| n.trim().parse::<u64>().ok())
            && count > frames
        {
            // An analysis encoder can emit stats frames before it has a usable output time.
            frames = count;
            return true;
        }
        if let Some(us) = line
            .strip_prefix("out_time_us=")
            .and_then(|n| n.parse::<u64>().ok())
            && us / 1000 > elapsed
        {
            elapsed = us / 1000;
            return true;
        }
        if line.starts_with("progress=") && elapsed > reported {
            reported = elapsed;
            report(elapsed, fps, speed);
            return true;
        }
        line == "progress=end"
    })
    .with_context(|| format!("{phase} {}", source.display()))?;
    ensure!(
        capture.status.success(),
        "{phase} {}: {}. {}",
        source.display(),
        capture.status,
        capture.stderr
    );
    Ok(elapsed)
}

/// Run `avconvert`, turning its percentages into elapsed source time.
#[cfg(unix)]
fn encode_avconvert(
    command: &mut Command,
    control: &JobControl,
    timeout: Deadline,
    source: &Path,
    duration: Option<u64>,
    mut report: impl FnMut(u64),
) -> Result<u64> {
    let mut elapsed = 0;
    let capture = supervise(command, control, timeout, true, |line| {
        let Some(percent) = crate::apple::progress(line) else {
            return false;
        };
        if let Some(duration) = duration {
            elapsed = (duration as f64 * percent / 100.) as u64;
            report(elapsed);
        }
        true
    })
    .with_context(|| format!("Converting {}", source.display()))?;
    ensure!(
        capture.status.success(),
        "Converting {}: {}. {}",
        source.display(),
        capture.status,
        capture.stderr
    );
    Ok(elapsed)
}

pub(crate) fn measure_crop(
    tools: &Tools,
    video: &crate::VideoJob,
    media: &crate::Media,
    source: &Path,
    control: &JobControl,
) -> Result<crate::CropInsets> {
    if video.codec == Codec::Copy {
        return Ok(crate::CropInsets::default());
    }
    let mode = video.geometry().crop;
    let detection = if mode.detects() {
        let end = video
            .end_ms
            .or(media.duration_ms)
            .context("Enter an end time to detect black bars without a known duration")?;
        Some(crate::detect_crop(
            tools,
            source,
            media,
            video.start_ms..end,
            control,
        )?)
    } else {
        None
    };
    mode.insets(detection.as_ref())
}

pub fn execute(
    tools: &Tools,
    job: &Job,
    paths: &[PathBuf],
    control: &JobControl,
    progress: impl FnMut(Progress),
) -> Result<Report> {
    execute_inner(
        tools,
        job,
        paths,
        control,
        None,
        image_worker_limit(),
        progress,
    )
}

pub fn execute_with_undo(
    tools: &Tools,
    job: &Job,
    paths: &[PathBuf],
    control: &JobControl,
    undo: &mut ConversionUndo,
    progress: impl FnMut(Progress),
) -> Result<Report> {
    execute_inner(
        tools,
        job,
        paths,
        control,
        Some(undo),
        image_worker_limit(),
        progress,
    )
}

/// Plan every output without writing anything, before choosing a conflict suffix.
/// The worker checks this again immediately before encoding.
pub fn preview_names(
    tools: &Tools,
    request: &NamePlanRequest,
    paths: &[PathBuf],
    control: &JobControl,
) -> Result<Vec<PathBuf>> {
    Ok(plan(tools, request, paths, control)?
        .into_iter()
        .map(|item| item.target)
        .collect())
}

#[cfg(windows)]
fn execute_inner(
    _tools: &Tools,
    _job: &Job,
    _paths: &[PathBuf],
    _control: &JobControl,
    _undo: Option<&mut ConversionUndo>,
    _image_workers: usize,
    _progress: impl FnMut(Progress),
) -> Result<Report> {
    anyhow::bail!("Converting isn't available on Windows yet")
}

#[cfg(unix)]
fn execute_inner(
    tools: &Tools,
    job: &Job,
    paths: &[PathBuf],
    control: &JobControl,
    undo: Option<&mut ConversionUndo>,
    image_workers: usize,
    mut progress: impl FnMut(Progress),
) -> Result<Report> {
    let overwrite = job.output().existing == Existing::Overwrite;
    ensure!(
        !overwrite || undo.is_some(),
        "Overwrite requires an Undo journal"
    );
    static VIDEO: Mutex<()> = Mutex::new(());
    static IMAGE: Mutex<()> = Mutex::new(());
    let gate = match job {
        Job::Video(_) => &VIDEO,
        Job::Image(_) => &IMAGE,
    };
    progress(Progress::Waiting);
    let _slot = loop {
        control.check()?;
        match gate.try_lock() {
            Ok(slot) => break slot,
            Err(TryLockError::Poisoned(err)) => break err.into_inner(),
            Err(TryLockError::WouldBlock) => std::thread::sleep(Duration::from_millis(65)),
        }
    };
    let request = job.name_plan_request()?;
    let mut plan = plan(tools, &request, paths, control)?;
    // What a conversion had finished when the program died may take the names chosen here.
    let folders: HashSet<_> = plan
        .iter()
        .filter_map(|item| item.target.parent())
        .collect();
    let mut found = 0;
    for folder in folders {
        if let Ok(folder) = File::open(folder) {
            found += xx_ops::finish_publications(&folder).unwrap_or(0);
        }
    }
    if found > 0 {
        plan = self::plan(tools, &request, paths, control)?;
    }
    match job {
        Job::Video(video) => {
            video.validate_rate()?;
            video.encoder_options.validate(video.codec, video.rate)?;
            video.codec.check_extra_options(&video.extra_options)?;
            ensure!(paths.len() == 1, "Select one video");
            ensure!(
                tools.video_available(video.codec),
                "This encoder is unavailable. Install ffmpeg or choose another encoder"
            );
            if !Codec::SOFTWARE.contains(&video.codec) {
                ensure!(
                    tools
                        .hardware
                        .iter()
                        .any(|hardware| hardware.codec == video.codec
                            && Some(&hardware.device) == video.device.as_ref()),
                    "Select a tested hardware encoder"
                );
                ensure!(
                    tools.profile_available(
                        video.codec,
                        video.device.as_deref(),
                        video.encoder_options.profile
                    ),
                    "This device does not support the selected encoder profile"
                );
            }
            if video.has_extra_options() {
                let item = &plan[0];
                let media = item
                    .facts
                    .video
                    .clone()
                    .map_or_else(|| probe_video(tools, &item.source, control), Ok)?;
                crate::validate_video_extras(tools, &item.source, &media, video, control)?;
            }
        }
        Job::Image(image) => ensure!(
            tools.image_available(image.format),
            "{} is unavailable. Install libvips (libvips-tools on Debian/Ubuntu) with this format enabled",
            image.format.label()
        ),
    }
    let total = plan.len();
    progress(Progress::Started { total });
    let mut directories = HashMap::new();
    // Check all destinations before the first encode. Opening each directory also pins it for
    // no-replace publication, even if a folder is renamed while a tool runs.
    for item in &plan {
        control.check()?;
        let parent = item.target.parent().expect("absolute destination");
        if !directories.contains_key(parent) {
            if job.output().subfolder.is_some() && !parent.exists() {
                match fs::create_dir(parent) {
                    Ok(()) => {
                        File::open(parent.parent().expect("subfolder parent"))?.sync_all()?;
                    }
                    Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {}
                    Err(err) => return Err(err.into()),
                }
            }
            // Don't follow a symlink swapped in after destination planning.
            let fd = rustix::fs::open(
                parent,
                rustix::fs::OFlags::RDONLY
                    | rustix::fs::OFlags::DIRECTORY
                    | rustix::fs::OFlags::NOFOLLOW
                    | rustix::fs::OFlags::CLOEXEC,
                rustix::fs::Mode::empty(),
            )?;
            let stats = rustix::fs::fstatvfs(&fd)?;
            ensure!(
                !stats.f_flag.contains(rustix::fs::StatVfsMountFlags::RDONLY),
                "Destination is read-only"
            );
            let directory = File::from(fd);
            // Test actual write access, including directory ACLs, before any encoder writes.
            tempfile::Builder::new()
                .prefix(".xxpart-")
                .tempdir_in(descriptor_path(&directory)?)
                .with_context(|| format!("Cannot stage data in {}", parent.display()))?
                .close()?;
            directories.insert(parent.to_owned(), directory);
        }
    }
    let mut overwrite_targets = HashMap::new();
    if overwrite {
        let source_ids = plan
            .iter()
            .map(|item| {
                let attrs = fs::metadata(&item.source)?;
                Ok((attrs.dev(), attrs.ino()))
            })
            .collect::<io::Result<HashSet<_>>>()?;
        for item in &plan {
            control.check()?;
            let dir = &directories[item.target.parent().expect("absolute target")];
            if let Some(target) = TrashSnapshot::overwrite(&item.target, dir)
                .with_context(|| format!("Cannot overwrite {}", item.target.display()))?
            {
                ensure!(
                    !source_ids.contains(&target.device_inode()),
                    "Output aliases a source file: {}",
                    item.target.display()
                );
                overwrite_targets.insert(item.target.clone(), target);
            }
        }
    }
    let encode = Encoder {
        tools,
        job,
        directories: &directories,
        vips_threads: None,
    };
    let mut publisher = Publisher {
        directories: &directories,
        existing: job.output().existing,
        overwrite_targets,
        protected: plan.iter().map(|item| item.target.clone()).collect(),
        undo,
    };
    if matches!(job, Job::Image(_)) {
        let workers = image_workers.clamp(1, total);
        let encode = Encoder {
            vips_threads: (workers > 1 && std::env::var_os("VIPS_CONCURRENCY").is_none())
                .then(|| available_threads().div_ceil(workers)),
            ..encode
        };
        return encode_images(&encode, &plan, workers, control, &mut publisher, progress);
    }

    let item = &plan[0];
    let staged = encode.prepare(
        item,
        control,
        |pass, elapsed_ms, duration_ms, fps, speed| {
            let eta = duration_ms.zip(speed).and_then(|(duration, speed)| {
                Duration::try_from_secs_f64(
                    duration.saturating_sub(elapsed_ms) as f64 / 1000. / speed,
                )
                .ok()
            });
            progress(Progress::Encoding {
                source: item.source.clone(),
                done: 0,
                total,
                elapsed_ms,
                duration_ms,
                fps,
                eta,
                pass,
            });
        },
    )?;
    control.check()?;
    let output = publisher.publish(item, staged)?;
    progress(Progress::Resolved { done: 1, total });
    Ok(Report {
        skipped: usize::from(output.is_none()),
        outputs: output.into_iter().collect(),
    })
}

fn available_threads() -> usize {
    thread::available_parallelism().map_or(1, usize::from)
}

fn image_worker_limit() -> usize {
    (available_threads() / 2).max(1)
}

#[cfg(unix)]
struct Encoder<'a> {
    tools: &'a Tools,
    job: &'a Job,
    directories: &'a HashMap<PathBuf, File>,
    vips_threads: Option<usize>,
}

#[cfg(unix)]
struct Staged {
    metadata: fs::Metadata,
    check_source: bool,
    encoded: String,
    staging: File,
    _temp: tempfile::TempDir,
}

#[cfg(unix)]
impl Encoder<'_> {
    fn prepare(
        &self,
        item: &Plan,
        control: &JobControl,
        mut progress: impl FnMut(EncodePass, u64, Option<u64>, Option<f32>, Option<f64>),
    ) -> Result<Option<Staged>> {
        control.check()?;
        let Self { tools, job, .. } = *self;
        let parent = item.target.parent().expect("absolute target");
        let directory = &self.directories[parent];
        let first = item.target.file_name().expect("valid target");
        if job.output().existing == Existing::Skip
            && rustix::fs::statat(directory, first, rustix::fs::AtFlags::SYMLINK_NOFOLLOW).is_ok()
        {
            return Ok(None);
        }
        let metadata = fs::metadata(&item.source)?;
        ensure!(
            item.snapshot
                .as_ref()
                .is_none_or(|snapshot| same_source(snapshot, &metadata)),
            "The source changed after planning its name: {}",
            item.source.display()
        );
        // A Mac without FFmpeg converts video with avconvert (MAC-Z5).
        let native = matches!(job, Job::Video(video)
            if video.device.as_deref() == Some(crate::tools::AVCONVERT));
        let (media, audio) = match job {
            Job::Video(video) => {
                let media = item
                    .facts
                    .video
                    .clone()
                    .map_or_else(|| probe_video(tools, &item.source, control), Ok)?;
                if native {
                    crate::apple::validate(video, &media)?;
                } else {
                    video
                        .filters
                        .validate(tools, video.codec, video.container, &media)?;
                    crate::validate_subtitles(video, tools, &media.subtitles)?;
                }
                if let Some(duration) = media.duration_ms {
                    ensure!(
                        video.start_ms < duration && video.end_ms.is_none_or(|end| end <= duration),
                        "Range is past the end of the source"
                    );
                }
                let audio = if native {
                    Vec::new()
                } else {
                    video.audio_plan(tools, &media.audio)?
                };
                (Some(media), audio)
            }
            Job::Image(_) => (None, Vec::new()),
        };
        let duration = match job {
            Job::Video(video) => video
                .end_ms
                .or_else(|| media.as_ref().and_then(|media| media.duration_ms))
                .map(|end| end.saturating_sub(video.start_ms)),
            _ => None,
        };
        let estimate = match job {
            Job::Video(video) if video.codec != Codec::Copy => match (video.rate, duration) {
                (Rate::Bitrate(kbps), Some(ms)) => {
                    let audio_kbps = audio
                        .iter()
                        .map(|track| u64::from(track.estimated_kbps))
                        .sum::<u64>();
                    crate::estimate::bitrate_bytes(
                        ms.saturating_mul(1000),
                        u64::from(kbps) + audio_kbps,
                    )
                }
                _ => 0,
            },
            _ => 0,
        };
        let (capacity, _) = xx_core::fs::free_space(parent)?;
        ensure!(
            capacity > 0 && capacity >= estimate.saturating_mul(6) / 5,
            "Not enough free space in {}",
            parent.display()
        );

        let stable_parent = descriptor_path(directory)?;
        let stage = tempfile::Builder::new()
            .prefix(".xxpart-")
            .tempdir_in(&stable_parent)?;
        let staging = File::open(stage.path())?;
        let encoded = format!("encoded.{}", job.extension());
        // avconvert's multi-pass encode is one run.
        let two_pass =
            !native && matches!(job, Job::Video(video) if video.passes != PassMode::Single);
        let total_duration = duration.map(|ms| if two_pass { ms.saturating_mul(2) } else { ms });
        let mut publish_progress = |pass, elapsed, fps, speed| {
            progress(pass, elapsed, total_duration, fps, speed);
        };
        let mut image_deadline = None;
        let mut gain_headroom = None;
        let (commands, timeout) = match job {
            Job::Video(video) if native => {
                let avconvert = tools
                    .avconvert
                    .as_ref()
                    .context("avconvert is missing from /usr/bin")?;
                let media = media.as_ref().expect("video was probed");
                let command =
                    crate::apple::video_command(avconvert, video, media, &item.source, &encoded)?;
                // avconvert reports progress less often than FFmpeg.
                (
                    vec![(EncodePass::Single, command)],
                    Deadline::Stall(Duration::from_secs(600)),
                )
            }
            Job::Video(video) => {
                let ffmpeg = tools
                    .ffmpeg
                    .as_ref()
                    .context("Install ffmpeg to convert video")?;
                let media = media.as_ref().expect("video was probed");
                let metadata =
                    video
                        .metadata_options()
                        .plan(media, video.start_ms, video.end_ms)?;
                metadata.write_chapters(stage.path())?;
                let extras = command::VideoExtras {
                    audio,
                    metadata,
                    crop: item.facts.crop.map_or_else(
                        || measure_crop(tools, video, media, &item.source, control),
                        Ok,
                    )?,
                    subtitles: crate::subtitles::prepare(
                        tools,
                        video,
                        media,
                        &item.source,
                        stage.path(),
                        control,
                    )?,
                };
                let passes: &[EncodePass] = if two_pass {
                    &[EncodePass::Analysis, EncodePass::Final]
                } else {
                    &[EncodePass::Single]
                };
                let mut commands = Vec::with_capacity(passes.len());
                for &pass in passes {
                    let mut cmd = Command::new(ffmpeg);
                    cmd.args(command::ffmpeg(
                        video,
                        media,
                        &item.source,
                        OsStr::new(&encoded),
                        &extras,
                        pass,
                    )?);
                    commands.push((pass, cmd));
                }
                (commands, Deadline::Stall(Duration::from_secs(120)))
            }
            Job::Image(image) => {
                let prepared = image_command(
                    tools,
                    image,
                    &item.source,
                    stage.path(),
                    &encoded,
                    None,
                    control,
                )?;
                let mut prepared = prepared;
                if let Some(threads) = self.vips_threads {
                    prepared
                        .command
                        .env("VIPS_CONCURRENCY", threads.to_string());
                }
                image_deadline = Some(prepared.deadline);
                gain_headroom = prepared.gain_headroom;
                (
                    vec![(EncodePass::Single, prepared.command)],
                    Deadline::Wall(
                        prepared
                            .deadline
                            .saturating_duration_since(std::time::Instant::now()),
                    ),
                )
            }
        };
        let mut offset = 0u64;
        for (pass, mut command) in commands {
            control.check()?;
            // The first running event starts the app's long-encode timer. Do
            // not count up-front probing, crop detection or subtitle preparation.
            publish_progress(pass, offset, None, None);
            command.current_dir(stage.path());
            let elapsed = if native {
                encode_avconvert(
                    &mut command,
                    control,
                    timeout,
                    &item.source,
                    duration,
                    |ms| {
                        publish_progress(pass, ms, None, None);
                    },
                )?
            } else {
                encode_phase(
                    &mut command,
                    control,
                    timeout,
                    &item.source,
                    pass,
                    |elapsed, fps, speed| {
                        publish_progress(
                            pass,
                            offset.saturating_add(elapsed.min(duration.unwrap_or(u64::MAX))),
                            fps,
                            speed,
                        );
                    },
                )?
            };
            control.check()?;
            if two_pass {
                let live = fs::metadata(&item.source)
                    .context("The source disappeared during multi-pass encoding")?;
                ensure!(
                    same_source(&metadata, &live),
                    "The source changed during multi-pass encoding"
                );
            }
            if pass == EncodePass::Analysis
                && let Job::Video(video) = job
            {
                ensure!(
                    fs::metadata(stage.path().join(video.codec.pass_log()))
                        .is_ok_and(|m| m.is_file() && m.len() > 0),
                    "The encoder did not write its first-pass statistics"
                );
                offset = duration.unwrap_or(elapsed);
            }
        }
        control.check()?;
        if let (Some(peak), Some(deadline)) = (gain_headroom, image_deadline) {
            crate::image_gain::verify(tools, stage.path(), &encoded, peak, control, deadline)?;
        }
        if let (Job::Image(image), Some(deadline)) = (job, image_deadline)
            && image.format == Format::Tiff
        {
            crate::image_metadata::finish_tiff(tools, stage.path(), &encoded, control, deadline)?;
        }
        let check_source = matches!(job, Job::Image(_)) || item.snapshot.is_some();
        if check_source {
            let live =
                fs::metadata(&item.source).context("The source disappeared during conversion")?;
            ensure!(
                same_source(&metadata, &live),
                "The source changed during conversion"
            );
        }
        let file = File::options()
            .write(true)
            .open(stage.path().join(&encoded))?;
        ensure!(file.metadata()?.len() > 0, "Encoder produced an empty file");
        if job.output().keep_mtime {
            file.set_times(fs::FileTimes::new().set_modified(metadata.modified()?))?;
        }
        if matches!(job, Job::Image(image) if image.metadata().xmp) {
            let tags = xx_core::tags::of(&item.source);
            if !tags.is_empty() {
                xx_core::tags::set(&stage.path().join(&encoded), &tags)
                    .context("Could not keep file tags on the destination filesystem")?;
            }
        }
        file.sync_all()?;
        control.check()?;
        Ok(Some(Staged {
            metadata,
            check_source,
            encoded,
            staging,
            _temp: stage,
        }))
    }
}

#[cfg(unix)]
struct Publisher<'a> {
    directories: &'a HashMap<PathBuf, File>,
    existing: Existing,
    overwrite_targets: HashMap<PathBuf, TrashSnapshot>,
    protected: HashSet<PathBuf>,
    undo: Option<&'a mut ConversionUndo>,
}

#[cfg(unix)]
impl Publisher<'_> {
    fn publish(&mut self, item: &Plan, staged: Option<Staged>) -> Result<Option<PathBuf>> {
        let Some(Staged {
            metadata,
            check_source,
            encoded,
            staging,
            _temp,
        }) = staged
        else {
            return Ok(None);
        };
        let parent = item.target.parent().expect("absolute target");
        let directory = &self.directories[parent];
        let first = item.target.file_name().expect("valid target");
        let old = self.overwrite_targets.get(&item.target);
        if check_source || old.is_some() {
            let source =
                fs::metadata(&item.source).context("The source disappeared before publication")?;
            ensure!(
                old.is_none_or(|old| old.device_inode() != (source.dev(), source.ino())),
                "Output aliases the source file"
            );
            ensure!(
                same_source(&metadata, &source),
                "The source changed before publication"
            );
        }
        if self.existing == Existing::Overwrite {
            if let Some(old) = old {
                self.undo
                    .as_deref_mut()
                    .expect("checked Undo context")
                    .replace(&staging, OsStr::new(&encoded), directory, old)
                    .with_context(|| format!("Overwriting {}", item.target.display()))?;
            } else {
                xx_ops::publish_complete(&staging, OsStr::new(&encoded), directory, first)
                    .with_context(|| {
                        format!(
                            "Destination changed or could not be published: {}",
                            item.target.display()
                        )
                    })?;
                directory.sync_all()?;
            }
            return Ok(Some(item.target.clone()));
        }
        for number in 1..10_000 {
            let name = if number == 1 {
                first.to_owned()
            } else {
                numbered(first, number)
            };
            let path = parent.join(&name);
            if number > 1 && self.protected.contains(&path) {
                continue;
            }
            match xx_ops::publish_complete(&staging, OsStr::new(&encoded), directory, &name) {
                Ok(()) => {
                    directory.sync_all().with_context(|| {
                        format!(
                            "Published {} but the directory could not be synced",
                            path.display()
                        )
                    })?;
                    return Ok(Some(path));
                }
                Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {
                    if self.existing == Existing::Skip {
                        return Ok(None);
                    }
                }
                Err(err) => return Err(err).context("Could not safely publish conversion"),
            }
        }
        anyhow::bail!("No free numbered output name")
    }
}

#[cfg(unix)]
fn encode_images(
    encode: &Encoder<'_>,
    plan: &[Plan],
    workers: usize,
    control: &JobControl,
    publisher: &mut Publisher<'_>,
    mut progress: impl FnMut(Progress),
) -> Result<Report> {
    // The coordinator owns the Undo journal and all publication. A worker holds at most one
    // stage until the coordinator consumes it. A child control lets us terminate the remaining
    // encoders on a failure, without reporting the failure as a user cancellation.
    const POLL: Duration = Duration::from_millis(45);
    struct StopWorkers<'a>(&'a JobControl);
    impl Drop for StopWorkers<'_> {
        fn drop(&mut self) {
            self.0.cancel();
        }
    }
    let child = JobControl::default();
    thread::scope(|scope| {
        let (tx, rx) = mpsc::channel();
        let mut tasks = Vec::with_capacity(workers);
        for worker in 0..workers {
            let tx = tx.clone();
            let child = &child;
            let (send, next) = mpsc::sync_channel::<usize>(1);
            thread::Builder::new().spawn_scoped(scope, move || {
                while let Ok(index) = next.recv() {
                    let result = encode.prepare(&plan[index], child, |_, _, _, _, _| {});
                    if tx.send((worker, index, result)).is_err() {
                        break;
                    }
                }
            })?;
            tasks.push(send);
        }
        drop(tx);
        let _stop = StopWorkers(&child);

        let total = plan.len();
        let mut outputs = vec![None; total];
        let mut active = BTreeSet::new();
        let mut next = 0;
        let mut done = 0;
        let mut encoded = 0;
        let mut elapsed = Duration::ZERO;
        let mut sampled = Instant::now();
        let mut pending = None;
        let mut dispatch = |worker: usize, active: &mut BTreeSet<usize>| -> Result<()> {
            if next < total {
                tasks[worker].send(next).context("Image worker stopped")?;
                active.insert(next);
                next += 1;
            }
            Ok(())
        };
        let mut update = |active: &BTreeSet<usize>, done, encoded, elapsed: Duration| {
            let rate =
                (encoded > 0 && !elapsed.is_zero()).then(|| encoded as f64 / elapsed.as_secs_f64());
            progress(Progress::Images {
                source: active.first().map(|&i| plan[i].source.clone()),
                active: active.len(),
                done,
                total,
                images_per_second: rate,
                eta: rate.map(|rate| Duration::from_secs_f64((total - done) as f64 / rate)),
            });
        };
        for worker in 0..workers {
            dispatch(worker, &mut active)?;
        }
        update(&active, done, encoded, elapsed);
        while done < total {
            let now = Instant::now();
            if !child.is_paused() {
                elapsed += now.duration_since(sampled);
            }
            sampled = now;
            if control.is_cancelled() {
                control.check()?;
            }
            if control.is_paused() {
                child.pause();
                thread::sleep(POLL);
                continue;
            }
            child.resume();
            let (worker, index, result) = match pending.take() {
                Some(result) => result,
                None => match rx.recv_timeout(POLL) {
                    // Recheck pause/cancel before publishing a newly staged file.
                    Ok(result) => {
                        pending = Some(result);
                        continue;
                    }
                    Err(mpsc::RecvTimeoutError::Timeout) => continue,
                    Err(err) => return Err(err).context("Image workers stopped"),
                },
            };
            let staged = result?;
            encoded += usize::from(staged.is_some());
            outputs[index] = publisher.publish(&plan[index], staged)?;
            done += 1;
            active.remove(&index);
            dispatch(worker, &mut active)?;
            update(&active, done, encoded, elapsed);
        }
        let outputs: Vec<_> = outputs.into_iter().flatten().collect();
        Ok(Report {
            skipped: total - outputs.len(),
            outputs,
        })
    })
}

pub(crate) struct PreparedImage {
    pub(crate) command: Command,
    pub(crate) deadline: std::time::Instant,
    pub(crate) pixels: Option<crate::image_geometry::PreparedPixels>,
    pub(crate) gain_headroom: Option<f64>,
}

pub(crate) fn image_command(
    tools: &Tools,
    image: &crate::ImageJob,
    source: &Path,
    stage: &Path,
    encoded: &str,
    viewport: Option<crate::ImageViewport>,
    control: &JobControl,
) -> Result<PreparedImage> {
    if tools.native_images() {
        // A Mac without libvips (MAC-Z5). Its helper can't cut out a part.
        ensure!(viewport.is_none(), "Zooming in needs libvips; choose Fit");
        crate::whole::check(source)?;
        return crate::apple::image_command(tools, image, source, encoded);
    }
    // libvips interprets brackets as syntax. Pass an unambiguous fixed name,
    // with source bytes only in the symlink target, never in libvips options.
    symlink(source, stage.join("input"))?;
    let deadline = std::time::Instant::now() + Duration::from_secs(60);
    let remaining = || deadline.saturating_duration_since(std::time::Instant::now());
    crate::image_format::validate(image, tools)?;
    if viewport.is_none()
        && crate::image_format::may_recompress(image)
        && (image.colour.is_none() || crate::gain_map_carrier(source) == crate::GainCarrier::None)
    {
        use std::io::Read as _;
        let mut magic = [0u8; 3];
        let is_jpeg =
            File::open(stage.join("input"))?.read(&mut magic)? == 3 && magic == [0xff, 0xd8, 0xff];
        if is_jpeg {
            let cjxl = tools
                .cjxl
                .as_ref()
                .context("Install libjxl to create JPEG XL files")?;
            let mut command = Command::new(cjxl);
            command.args(crate::image_format::jpeg_xl_args(
                image, "./input", encoded, true,
            ));
            return Ok(PreparedImage {
                command,
                deadline,
                pixels: None,
                gain_headroom: None,
            });
        }
    }
    use crate::image_geometry::Preparation;
    let gain = crate::image_gain::prepare(tools, stage, image, control, deadline)?;
    let policy = image
        .selective_metadata()
        .or_else(|| (gain.is_some() && image.verbatim_metadata()).then_some(image.metadata()));
    // Dimension tokens and the encoder must share pixel rounding, even when a
    // legacy resize preset would ordinarily take the vips thumbnail fast path.
    let named_dimensions = image.uses_dimension_tokens();
    let prepare_pixels = |work: &Path| -> Result<crate::image_geometry::PreparedPixels> {
        if image.geometry.is_some() || viewport.is_some() || named_dimensions {
            return crate::image_geometry::prepare(
                tools,
                work,
                image.geometry(),
                viewport.map_or(Preparation::Full, Preparation::Window),
                control,
                deadline,
            );
        }
        const ALIAS: &str = "./prepared-image.v";
        let header = crate::image_geometry::header_in_stage(
            tools,
            work,
            control,
            remaining().min(Duration::from_secs(6)),
        )?;
        let output = image.geometry().plan(header)?.output;
        let reply = supervise(
            crate::image_geometry::vips_command(tools, work)?
                .args(command::vips_legacy_pixels(image, ALIAS)),
            control,
            Deadline::Wall(remaining()),
            true,
            |_| false,
        )?;
        ensure!(
            reply.status.success(),
            "Image preparation failed. {}",
            reply.stderr
        );
        Ok(crate::image_geometry::PreparedPixels {
            alias: ALIAS.into(),
            header,
            output,
            region: crate::PixelRect {
                x: 0,
                y: 0,
                width: output.0,
                height: output.1,
            },
        })
    };
    let prepared = (image.geometry.is_some()
        || viewport.is_some()
        || named_dimensions
        || policy.is_some()
        || image.colour.is_some()
        || image.encoding.requires_pixels(image.format))
    .then(|| prepare_pixels(stage))
    .transpose()?;
    let prepare_endpoint = |name: &str, path: &Path| -> Result<String> {
        let directory = crate::image_gain::endpoint(stage, name, path)?;
        let endpoint = prepare_pixels(&directory)?;
        ensure!(
            prepared
                .as_ref()
                .is_some_and(|original| original.output == endpoint.output
                    && original.region == endpoint.region
                    && original.header == endpoint.header),
            "Gain-map rendering changed the image geometry or orientation"
        );
        Ok(format!(
            "./{name}/{}",
            endpoint.alias.trim_start_matches("./")
        ))
    };
    let tone_alias = gain
        .as_ref()
        .map(|gain| prepare_endpoint("sdr", &gain.sdr))
        .transpose()?;
    let pixels_alias = tone_alias
        .as_deref()
        .or_else(|| prepared.as_ref().map(|pixels| pixels.alias.as_str()));
    let colour_alias = if let Some((colour, pixels)) = image.colour.zip(pixels_alias) {
        crate::image_colour::ColourSteps::new(tools, stage, control, deadline).apply(
            pixels,
            colour,
            image.encoding.depth.bits().is_some_and(|bits| bits > 8),
        )?
    } else {
        None
    };
    let mut encode_alias = colour_alias.or(pixels_alias);
    if let Some(alias) = encode_alias {
        encode_alias = crate::image_format::apply(tools, stage, alias, image, control, deadline)?
            .or(Some(alias));
    }
    if let Some((policy, alias)) = policy.zip(encode_alias) {
        let tiff = (image.format == Format::Tiff).then_some(encoded);
        let source = if gain.is_some() {
            prepared.as_ref().map(|pixels| pixels.alias.as_str())
        } else {
            None
        };
        crate::image_metadata::apply(
            tools,
            stage,
            (source, alias),
            policy,
            tiff,
            control,
            deadline,
        )?;
    }
    let vips_command = |job, output| -> Result<Command> {
        let args = match encode_alias {
            Some(alias) => command::vips_save(job, alias, output)?,
            None => command::vips(job, output)?,
        };
        let mut command = if prepared.is_some() {
            crate::image_geometry::generated_vips_command(tools, stage)?
        } else {
            crate::image_geometry::vips_command(tools, stage)?
        };
        command.args(args);
        Ok(command)
    };
    if let Some((gain, hdr)) = gain
        .as_ref()
        .and_then(|g| g.hdr.as_deref().map(|path| (g, path)))
    {
        let hdr = prepare_endpoint("hdr", hdr)?;
        let png = crate::image_format::stage_png(image);
        let mut base = vips_command(&png, "gain-base.png")?;
        let mut hdr_job = image.clone();
        hdr_job.encoding.depth = crate::BitDepth::Auto;
        let hdr_dir = stage.join("hdr");
        let hdr_file = hdr.strip_prefix("./hdr/").context("Missing HDR endpoint")?;
        let hdr =
            crate::image_format::apply(tools, &hdr_dir, hdr_file, &hdr_job, control, deadline)?
                .map_or(hdr, |alias| {
                    format!("./hdr/{}", alias.trim_start_matches("./"))
                });
        let mut alternate = crate::image_geometry::generated_vips_command(tools, stage)?;
        alternate.args([
            "copy",
            &hdr,
            "./gain-alternate.png[keep=none,compression=1]",
        ]);
        for command in [&mut base, &mut alternate] {
            let result = supervise(command, control, Deadline::Wall(remaining()), true, |_| {
                false
            })?;
            ensure!(
                result.status.success(),
                "Could not prepare the gain-map endpoints. {}",
                result.stderr
            );
        }
        Ok(PreparedImage {
            command: gain.encoder(tools, image, encoded)?,
            deadline,
            pixels: prepared,
            gain_headroom: gain.headroom,
        })
    } else if image.format == Format::Jxl || crate::image_format::uses_magick(image) {
        let png = crate::image_format::stage_png(image);
        let alias = "encoder-pixels.png";
        let mut prep = vips_command(&png, alias)?;
        let out = supervise(
            &mut prep,
            control,
            Deadline::Wall(remaining()),
            true,
            |_| false,
        )?;
        ensure!(
            out.status.success(),
            "Could not prepare {}. {}",
            source.display(),
            out.stderr
        );
        if crate::image_format::uses_magick(image) {
            return Ok(PreparedImage {
                command: crate::image_format::jpeg_422(tools, image, encoded)?,
                deadline,
                pixels: prepared,
                gain_headroom: None,
            });
        }
        let cjxl = tools
            .cjxl
            .as_ref()
            .context("Install libjxl to create JPEG XL files")?;
        let mut cmd = Command::new(cjxl);
        cmd.args(crate::image_format::jpeg_xl_args(
            image,
            "./encoder-pixels.png",
            encoded,
            false,
        ));
        Ok(PreparedImage {
            command: cmd,
            deadline,
            pixels: prepared,
            gain_headroom: None,
        })
    } else {
        let cmd = vips_command(image, encoded)?;
        Ok(PreparedImage {
            command: cmd,
            deadline,
            pixels: prepared,
            gain_headroom: None,
        })
    }
}

#[cfg(target_os = "linux")]
fn descriptor_path(file: &File) -> io::Result<PathBuf> {
    use std::os::fd::AsRawFd;
    Ok(PathBuf::from(format!(
        "/proc/{}/fd/{}",
        std::process::id(),
        file.as_raw_fd()
    )))
}

#[cfg(target_os = "macos")]
fn descriptor_path(file: &File) -> io::Result<PathBuf> {
    use std::ffi::{CStr, OsStr};
    use std::os::fd::AsRawFd;
    use std::os::unix::ffi::OsStrExt;

    let mut path = [0; libc::MAXPATHLEN as usize];
    // SAFETY: F_GETPATH writes a NUL-terminated pathname to MAXPATHLEN bytes.
    if unsafe { libc::fcntl(file.as_raw_fd(), libc::F_GETPATH, path.as_mut_ptr()) } < 0 {
        return Err(io::Error::last_os_error());
    }
    let bytes = CStr::from_bytes_until_nul(&path).map_err(io::Error::other)?;
    let path = PathBuf::from(OsStr::from_bytes(bytes.to_bytes()));
    let held = file.metadata()?;
    let live = fs::symlink_metadata(&path)?;
    if (live.dev(), live.ino()) != (held.dev(), held.ino()) {
        return Err(io::Error::other("Destination folder changed"));
    }
    Ok(path)
}

fn plan(
    tools: &Tools,
    settings: &NamePlanRequest,
    paths: &[PathBuf],
    control: &JobControl,
) -> Result<Vec<Plan>> {
    ensure!(!paths.is_empty(), "Select files to convert");
    let pattern = settings.pattern()?;
    let mut targets = HashSet::new();
    let sources = paths
        .iter()
        .map(|path| {
            control.check()?;
            let absolute = std::path::absolute(path)?;
            let parent = absolute
                .parent()
                .context("Input has no parent")?
                .canonicalize()?;
            let name = absolute.file_name().context("Input has no file name")?;
            let source = parent.join(name);
            let metadata = fs::metadata(&source)?;
            ensure!(
                metadata.is_file(),
                "{} is not a regular file",
                path.display()
            );
            Ok((source, metadata))
        })
        .collect::<Result<Vec<_>>>()?;
    let resolved_sources = sources
        .iter()
        .map(|(source, _)| {
            control.check()?;
            source.canonicalize()
        })
        .collect::<io::Result<HashSet<_>>>()?;
    let fixed_destination = settings
        .folder
        .as_ref()
        .map(|folder| -> Result<PathBuf> {
            refuse_writes(folder)?;
            let path = folder
                .canonicalize()
                .with_context(|| format!("Cannot open destination folder {}", folder.display()))?;
            ensure!(
                path.is_dir(),
                "Destination must be a folder: {}",
                folder.display()
            );
            refuse_writes(&path)?;
            Ok(path)
        })
        .transpose()?;
    let mut plan = Vec::new();
    for (index, (source, metadata)) in sources.into_iter().enumerate() {
        control.check()?;
        let parent = source.parent().expect("source has a parent");
        let destination = if let Some(folder) = &fixed_destination {
            folder.clone()
        } else if let Some(folder) = &settings.subfolder {
            let dir = parent.join(folder);
            refuse_writes(&dir)?;
            match fs::symlink_metadata(&dir) {
                Ok(_) => {
                    let actual = dir.canonicalize()?;
                    ensure!(
                        actual.is_dir(),
                        "Destination must be a folder: {}",
                        dir.display()
                    );
                    actual
                }
                Err(err) if err.kind() == io::ErrorKind::NotFound => dir,
                Err(err) => return Err(err.into()),
            }
        } else {
            parent.to_owned()
        };
        refuse_writes(&destination)?;
        let stem = source.file_stem().context("Input has no file stem")?;
        let facts = settings
            .read_facts(tools, &source, &metadata, control)
            .with_context(|| format!("Could not plan the name for {}", source.display()))?;
        let snapshot = if settings.reads_source_facts() {
            let live = fs::metadata(&source)?;
            ensure!(
                same_source(&metadata, &live),
                "The source changed while planning its name: {}",
                source.display()
            );
            Some(metadata)
        } else {
            None
        };
        let name = settings.file_name(&pattern, stem, index + 1, &facts)?;
        let target = destination.join(name);
        ensure!(
            !resolved_sources.contains(&target) && source != target,
            "Output would replace a source file"
        );
        ensure!(
            targets.insert(target.clone()),
            "Two sources produce the same name: {}. Try adding {{n}} to the pattern.",
            target.display()
        );
        plan.push(Plan {
            source,
            target,
            facts,
            snapshot,
        });
    }
    // Also reject writing to the directory entry of a selected symlink, even if it points elsewhere.
    ensure!(
        plan.iter().all(|item| !targets.contains(&item.source)),
        "Output would replace a source file"
    );
    Ok(plan)
}

fn numbered(name: &OsStr, number: usize) -> OsString {
    let path = Path::new(name);
    let mut name = path.file_stem().unwrap_or_default().to_owned();
    name.push(format!(" ({number})"));
    if let Some(extension) = path.extension() {
        name.push(".");
        name.push(extension);
    }
    name
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::Output;

    fn process_state(pid: &str) -> Option<String> {
        let output = std::process::Command::new("ps")
            .args(["-o", "state=", "-p", pid])
            .output()
            .unwrap();
        output
            .status
            .success()
            .then(|| String::from_utf8_lossy(&output.stdout).trim().to_owned())
    }

    #[test]
    fn image_batch_bounds_workers_pauses_both_and_keeps_committed_outputs_on_cancel() {
        let dir = tempfile::tempdir().unwrap();
        let paths = ["slow.png", "quick.png", "waiting.png"].map(|name| dir.path().join(name));
        for path in &paths {
            fs::write(path, b"source").unwrap();
        }
        let program = dir.path().join("fake-vips");
        Tools::test_program(
            &program,
            r#"#!/bin/sh
root=${0%/*}
source=$(readlink input)
name=${source##*/}
printf partial > encoded.webp
printf '%s' "$$" > "$root/$name.pid"
i=0
while [ "$i" -lt 1500 ]; do
  if [ "$name" = quick.png ] && [ -f "$root/finish-quick" ]; then
    printf complete > encoded.webp
    exit 0
  fi
  sleep 0.02
  i=$((i + 1))
done
exit 99
"#,
        );
        let tools = Tools::test_vips(program);
        let job = Job::Image(crate::ImageJob {
            output: Output::default(),
            ..Default::default()
        });
        let control = JobControl::default();
        let quick = dir.path().join("quick.webp");
        let wait = |condition: &dyn Fn() -> bool| {
            let deadline = Instant::now() + Duration::from_secs(20);
            while !condition() {
                if Instant::now() >= deadline {
                    control.cancel();
                    return false;
                }
                thread::sleep(Duration::from_millis(20));
            }
            true
        };
        thread::scope(|scope| {
            let work = scope.spawn(|| {
                execute_inner(&tools, &job, &paths, &control, None, 2, |progress| {
                    if let Progress::Images {
                        done: 1,
                        images_per_second: Some(rate),
                        eta: Some(eta),
                        ..
                    } = progress
                    {
                        assert!(rate > 0. && !eta.is_zero());
                        assert_eq!(fs::read(&quick).unwrap(), b"complete");
                        control.cancel();
                    }
                })
            });
            let pids = ["slow", "quick"].map(|stem| dir.path().join(format!("{stem}.png.pid")));
            assert!(
                wait(&|| {
                    pids.iter().all(|path| {
                        fs::read_to_string(path).is_ok_and(|pid| pid.parse::<u32>().is_ok())
                    })
                }),
                "encoder handshake timed out"
            );
            assert!(!dir.path().join("waiting.png.pid").exists());
            let pids = pids.map(|path| fs::read_to_string(path).unwrap());
            control.pause();
            assert!(
                wait(&|| {
                    pids.iter()
                        .all(|pid| process_state(pid).is_some_and(|state| state.starts_with('T')))
                }),
                "encoder group did not pause"
            );
            fs::write(dir.path().join("finish-quick"), b"").unwrap();
            // SIGSTOP is observed on both single-process leads, and the ready
            // marker does not unblock the quick child until we resume the group.
            assert!(!quick.exists());
            control.resume();
            let error = work.join().unwrap().unwrap_err();
            assert!(format!("{error:#}").contains("cancelled"));
            assert!(pids.iter().all(|pid| process_state(pid).is_none()));
        });
        assert_eq!(fs::read(&quick).unwrap(), b"complete");
        assert!(!dir.path().join("slow.webp").exists());
        assert!(!dir.path().join("waiting.webp").exists());
        assert!(!fs::read_dir(dir.path()).unwrap().flatten().any(|entry| {
            entry
                .file_name()
                .as_encoded_bytes()
                .starts_with(b".xxpart-")
        }));
        for path in &paths {
            assert_eq!(fs::read(path).unwrap(), b"source");
        }
    }

    #[test]
    fn one_image_failure_terminates_other_workers_without_cancelling_the_job() {
        let dir = tempfile::tempdir().unwrap();
        let paths = ["slow.png", "broken.png", "waiting.png"].map(|name| dir.path().join(name));
        for path in &paths {
            fs::write(path, b"source").unwrap();
        }
        let program = dir.path().join("fake-vips");
        Tools::test_program(
            &program,
            r#"#!/bin/sh
root=${0%/*}
source=$(readlink input)
name=${source##*/}
printf partial > encoded.webp
case "$name" in
  slow.png) printf '%s' "$$" > "$root/slow.pid"; exec sleep 15 ;;
  broken.png)
    i=0
    while [ ! -s "$root/slow.pid" ] && [ "$i" -lt 300 ]; do
      sleep 0.02
      i=$((i + 1))
    done
    echo 'Encoder rejected this image' >&2
    exit 1
    ;;
  *) touch "$root/unexpected"; exit 99 ;;
esac
"#,
        );
        let tools = Tools::test_vips(program);
        let control = JobControl::default();
        let started = Instant::now();
        let error = execute_inner(
            &tools,
            &Job::Image(crate::ImageJob {
                output: Output::default(),
                ..Default::default()
            }),
            &paths,
            &control,
            None,
            2,
            |_| {},
        )
        .unwrap_err();
        assert!(format!("{error:#}").contains("Encoder rejected this image"));
        assert!(!control.is_cancelled());
        assert!(started.elapsed() < Duration::from_secs(10));
        let pid = fs::read_to_string(dir.path().join("slow.pid")).unwrap();
        assert!(process_state(&pid).is_none());
        assert!(!dir.path().join("unexpected").exists());
        assert!(!fs::read_dir(dir.path()).unwrap().flatten().any(|entry| {
            let name = entry.file_name();
            name.as_encoded_bytes().starts_with(b".xxpart-")
                || Path::new(&name).extension() == Some(OsStr::new("webp"))
        }));
        for path in &paths {
            assert_eq!(fs::read(path).unwrap(), b"source");
        }
    }

    #[test]
    fn two_pass_failures_and_cancel_never_publish_or_leave_statistics() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("source.mp4");
        let prior = dir.path().join("source converted.mp4");
        let ffmpeg = dir.path().join("fake-ffmpeg");
        let ffprobe = dir.path().join("fake-ffprobe");
        let ran_second = dir.path().join("ran-second");
        fs::write(&src, b"source media").unwrap();
        fs::write(&prior, b"existing complete video").unwrap();
        let script = |path: &Path, body: &str| {
            Tools::test_program(path, &format!("#!/bin/sh\n{body}\n"));
        };
        script(
            &ffprobe,
            r#"printf '%s\n' '{"streams":[{"codec_type":"video","width":320,"height":180}],"format":{"duration":"1.0"}}'"#,
        );
        let tools = Tools::test_video(ffmpeg.clone(), ffprobe);
        let job = Job::video(crate::VideoJob {
            rate: Rate::Bitrate(500),
            passes: PassMode::TwoPass,
            ..crate::VideoJob::default()
        });
        let program = |first, second| {
            script(
                &ffmpeg,
                &format!(
                    r#"
while [ "$#" -gt 1 ] && [ "$1" != "-pass" ]; do shift; done
case "$2" in
1) {first} ;;
2) printf ran > "${{0%/*}}/ran-second"; {second} ;;
*) exit 90 ;;
esac
"#
                ),
            );
        };
        let clean = || {
            assert_eq!(fs::read(&src).unwrap(), b"source media");
            assert_eq!(fs::read(&prior).unwrap(), b"existing complete video");
            assert!(!dir.path().join("source converted (2).mp4").exists());
            assert!(!fs::read_dir(dir.path()).unwrap().flatten().any(|entry| {
                entry
                    .file_name()
                    .as_encoded_bytes()
                    .starts_with(b".xxpart-")
            }));
        };
        let run = |control: &JobControl, cancel_before_final| {
            execute(&tools, &job, std::slice::from_ref(&src), control, |event| {
                if cancel_before_final
                    && matches!(
                        event,
                        Progress::Encoding {
                            pass: EncodePass::Final,
                            ..
                        }
                    )
                {
                    control.cancel();
                }
            })
            .unwrap_err()
        };
        for first in [
            "printf partial > encode-pass-0.log; echo 'No space left on device' >&2; exit 1",
            "printf '' > encode-pass-0.log",
        ] {
            program(first, "exit 91");
            let err = run(&JobControl::default(), false);
            let message = format!("{err:#}");
            assert!(
                message.contains("No space left") || message.contains("first-pass statistics"),
                "{message}"
            );
            assert!(!ran_second.exists());
            clean();
        }
        program(
            "printf stats > encode-pass-0.log",
            "printf partial > encoded.mp4; kill -KILL $$",
        );
        let err = run(&JobControl::default(), false);
        assert!(format!("{err:#}").contains("Encoding pass 2 of 2"));
        assert!(ran_second.exists());
        fs::remove_file(&ran_second).unwrap();
        clean();

        let control = JobControl::default();
        let err = run(&control, true);
        assert!(control.is_cancelled());
        assert!(
            format!("{err:#}")
                .to_ascii_lowercase()
                .contains("cancelled")
        );
        assert!(!ran_second.exists());
        clean();
    }

    #[test]
    fn plan_checks_collisions_and_read_only_shares_before_encoding() {
        let temp = tempfile::tempdir().unwrap();
        let paths = ["a.png", "a.jpg"].map(|name| temp.path().join(name));
        for path in &paths {
            fs::write(path, b"source").unwrap();
        }
        let names = |output: Output, paths: &[PathBuf], format| {
            let request = Job::Image(crate::ImageJob {
                format,
                output,
                ..Default::default()
            })
            .name_plan_request()?;
            preview_names(&Tools::default(), &request, paths, &JobControl::default())
        };
        assert!(names(Output::default(), &paths, Format::WebP).is_err());
        assert!(names(Output::default(), &paths[..1], Format::Png).is_err());
        let mut spec = Output {
            pattern: "{name}-{n}".into(),
            ..Output::default()
        };
        assert!(names(spec.clone(), &paths, Format::WebP).is_ok());
        spec.folder = Some("/run/user/1000/gvfs/nfs:host=nas/output".into());
        assert!(xx_core::shares::is_read_only_share(
            &names(spec, &paths, Format::WebP).unwrap_err()
        ));
    }

    #[test]
    fn partial_output_is_never_published_after_io_failure_kill_or_cancel() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("source.png");
        let existing = dir.path().join("source.webp");
        let program = dir.path().join("fake-vips");
        fs::write(&source, b"input").unwrap();
        fs::write(&existing, b"previous output").unwrap();
        let tools = Tools::test_vips(program.clone());
        let job = Job::Image(crate::ImageJob {
            output: Output::default(),
            ..crate::ImageJob::default()
        });
        let script = |body: &str| {
            Tools::test_program(
                &program,
                &format!("#!/bin/sh\nprintf partial > encoded.webp\n{body}\n"),
            );
        };
        for failure in [
            "echo 'No space left on device' >&2; exit 1",
            "kill -KILL $$",
        ] {
            script(failure);
            assert!(
                execute(
                    &tools,
                    &job,
                    std::slice::from_ref(&source),
                    &JobControl::default(),
                    |_| {}
                )
                .is_err()
            );
            assert_eq!(fs::read(&existing).unwrap(), b"previous output");
            assert!(!dir.path().join("source (2).webp").exists());
        }
        script("trap '' TERM; while true; do sleep 1; done");
        let control = JobControl::default();
        let path = dir.path().to_owned();
        std::thread::scope(|scope| {
            let handle = scope.spawn(|| {
                execute(
                    &tools,
                    &job,
                    std::slice::from_ref(&source),
                    &control,
                    |_| {},
                )
            });
            let started = std::time::Instant::now();
            while started.elapsed() < Duration::from_secs(2) {
                if fs::read_dir(&path).unwrap().flatten().any(|entry| {
                    entry
                        .file_name()
                        .as_encoded_bytes()
                        .starts_with(b".xxpart-")
                        && entry.path().join("encoded.webp").exists()
                }) {
                    break;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            assert!(
                started.elapsed() < Duration::from_secs(2),
                "fake encoder never wrote its partial output"
            );
            control.pause();
            std::thread::sleep(Duration::from_millis(90));
            let cancelled = std::time::Instant::now();
            control.cancel();
            assert!(handle.join().unwrap().is_err());
            assert!(cancelled.elapsed() < Duration::from_secs(4));
        });
        assert_eq!(fs::read(&source).unwrap(), b"input");
        assert_eq!(fs::read(&existing).unwrap(), b"previous output");
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 3);
    }
}
