//! F5: frame-aligned quality probes, bounded CRF fitting and reporting.
mod metrics;
mod zones;

use std::fmt;

use super::*;
pub(super) use metrics::{check_worker, measure, Score};
use task_dir::TaskDir;
pub(super) use zones::{Overrides, Zones};

const PROBE_FRAMES: u64 = 48;
// libsvtav1 in FFmpeg treats 0 as unset, not as the highest-quality trial.
const MIN_PROBE_CRF: u8 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Metric {
    Vmaf,
    Ssimulacra2,
    Xpsnr,
}

impl Metric {
    fn name(self) -> &'static str {
        match self {
            Self::Vmaf => "vmaf",
            Self::Ssimulacra2 => "ssimulacra2",
            Self::Xpsnr => "xpsnr",
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub(super) struct Target {
    metric: Metric,
    score: f64,
}

impl fmt::Display for Target {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}", self.metric.name(), self.score)
    }
}

impl std::str::FromStr for Target {
    type Err = &'static str;

    fn from_str(arg: &str) -> std::result::Result<Self, Self::Err> {
        let (metric, score) = arg.split_once(':').ok_or("expected METRIC:SCORE")?;
        let metric = match metric {
            "vmaf" => Metric::Vmaf,
            "ssimulacra2" => Metric::Ssimulacra2,
            "xpsnr" => Metric::Xpsnr,
            _ => return Err("expected vmaf, ssimulacra2, or xpsnr"),
        };
        let score = score
            .parse::<f64>()
            .map_err(|_| "expected a numeric quality score")?;
        if !score.is_finite()
            || (metric == Metric::Vmaf && !(0.0..=100.0).contains(&score))
            || (metric == Metric::Ssimulacra2 && score > 100.0)
            || (metric == Metric::Xpsnr && score < 0.0)
        {
            return Err("target score outside this metric's range");
        }
        Ok(Self { metric, score })
    }
}

pub(super) fn validate_options(opts: &Options) -> Result<()> {
    ensure!(
        opts.target.is_none() || opts.crf >= MIN_PROBE_CRF,
        "--target needs a starting --crf between 1 and 63 (FFmpeg treats 0 as unset)"
    );
    let mut seen = BTreeSet::new();
    for name in &opts.gpu_host {
        ensure!(
            opts.target.is_some_and(|t| t.metric == Metric::Vmaf),
            "--gpu-host requires a VMAF target"
        );
        ensure!(
            name == "local" || opts.hosts.contains(name),
            "--gpu-host {name} is not local or a selected --host"
        );
        ensure!(seen.insert(name), "duplicate --gpu-host {name}");
    }
    Ok(())
}

fn span(start: u64, end: u64, rate: Rational) -> split::Chunk {
    split::Chunk {
        start_frame: start,
        frames: end - start,
        start_s: start as f64 / rate.as_f64(),
        duration_s: (end - start) as f64 / rate.as_f64(),
    }
}

pub(super) fn scene_spans(cuts: &[u64], frames: u64, rate: Rational, seconds: u16) -> Vec<split::Chunk> {
    let bounds: BTreeSet<_> = cuts
        .iter()
        .copied()
        .filter(|c| *c > 0 && *c < frames)
        .chain([0, frames])
        .collect();
    let mut spans = Vec::new();
    let max = (2.0 * f64::from(seconds) * rate.as_f64()).round().max(1.0) as u64;
    for (start, end) in bounds.iter().copied().zip(bounds.iter().copied().skip(1)) {
        let pieces = (end - start).div_ceil(max);
        let step = (end - start).div_ceil(pieces);
        let mut at = start;
        while at < end {
            let next = at.saturating_add(step).min(end);
            spans.push(span(at, next, rate));
            at = next;
        }
    }
    spans
}

pub(super) fn timeline(start: u64, end: u64, timebase: &str, filters: Option<&str>) -> String {
    let mut chain = format!("trim=start_frame={start}:end_frame={end},settb={timebase},setpts=N");
    if let Some(filters) = filters {
        chain.push(',');
        chain.push_str(filters);
    }
    chain
}

fn sample(layout: &Layout, chunk: ChunkSource) -> ChunkSource {
    let frames = chunk.frames.min(PROBE_FRAMES);
    let start = chunk.start_frame + (chunk.frames - frames) / 2;
    let segment_at = |frame| layout.segments.partition_point(|s| s.start_frame <= frame) - 1;
    let first = segment_at(start);
    let last = segment_at(start + frames - 1);
    let head = layout.segments[first].start_frame;
    ChunkSource {
        start_frame: start,
        trim_start: start - head,
        frames,
        first_segment: first as u32,
        last_segment: last as u32,
        source_frames: layout.segments[last].end_frame() - head,
        ..chunk
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Trial {
    crf: u8,
    start_frame: u64,
    score: Score,
    host: String,
}

#[derive(Debug, Default, Serialize, Deserialize)]
pub(super) struct Decision {
    chosen_crf: Option<u8>,
    trials: Vec<Trial>,
}

impl Decision {
    pub(super) fn encode(&self, opts: &Options, overrides: &Overrides) -> Encoding {
        overrides.encoding(Encoding::base(opts, self.chosen_crf.unwrap_or(opts.crf)))
    }

    fn next(&self, goal: f64, start: u8) -> Option<u8> {
        if self.trials.is_empty() {
            return Some(start);
        }
        let low = self
            .trials
            .iter()
            .filter(|m| m.score.value() >= goal)
            .max_by_key(|m| m.crf);
        let Some(low) = low else {
            return (!self.trials.iter().any(|m| m.crf == MIN_PROBE_CRF)).then_some(MIN_PROBE_CRF);
        };
        let high = self
            .trials
            .iter()
            .filter(|m| m.crf > low.crf && m.score.value() < goal)
            .min_by_key(|m| m.crf);
        let Some(high) = high else {
            return (low.crf != 63).then_some(63);
        };
        if high.crf - low.crf <= 1 {
            return None;
        }
        // With a bracket, use a linear estimate but avoid spending the last few
        // trials immediately beside an endpoint when the score curve is flat.
        let midpoint = low.crf.midpoint(high.crf);
        let ratio = (low.score.value() - goal) / (low.score.value() - high.score.value());
        let estimate = f64::from(low.crf) + ratio * f64::from(high.crf - low.crf);
        let guard = (high.crf - low.crf) / 4;
        let estimate = if estimate.is_finite() {
            estimate.floor() as u8
        } else {
            midpoint
        };
        Some(estimate.clamp(low.crf + guard.max(1), high.crf - guard.max(1)))
    }

    fn finish(&mut self, goal: f64) {
        self.chosen_crf = self
            .trials
            .iter()
            .filter(|t| t.score.value() >= goal)
            .max_by_key(|t| t.crf)
            .or_else(|| {
                self.trials.iter().max_by(|a, b| {
                    a.score
                        .value()
                        .total_cmp(&b.score.value())
                        .then(a.crf.cmp(&b.crf))
                })
            })
            .map(|t| t.crf);
    }
}

fn trial(job: &Job, chunk: &ChunkSource, crf: u8, worker: &Worker) -> Result<Trial> {
    let encoding = Encoding::base(job.opts, crf);
    let dir = TaskDir::stage(job, worker, chunk)?;
    process::run(
        &mut dir.ffmpeg(&encode_args(job.plan, chunk, job.opts, &encoding))?,
        job.cancel,
    )?;
    let score = measure(job, worker, &dir, chunk, &encoding, true)?;
    Ok(Trial {
        crf,
        start_frame: chunk.start_frame,
        score,
        host: worker.name().into(),
    })
}

pub(super) fn choose(
    ledger: &mut Ledger,
    job: &Job,
    fleet: (&[Worker], &[Budget]),
    identity: &str,
) -> Result<Vec<Decision>> {
    let mut results: Vec<_> = job
        .plan
        .layout
        .chunks
        .iter()
        .map(|_| Decision::default())
        .collect();
    let Some(target) = job.opts.target else {
        return Ok(results);
    };
    let (workers, budgets) = fleet;
    for round in 0..job.opts.quality_probes.unwrap_or(4) {
        let mut pending = Vec::new();
        for (decision, chunk) in results.iter_mut().zip(&job.plan.layout.chunks) {
            let Some(crf) = decision.next(target.score, job.opts.crf) else {
                continue;
            };
            let id = format!("{identity}:{}:{}", chunk.start_frame, chunk.frames);
            if let Some(probe) = ledger.video_quality_probe(&id, crf)? {
                let probe: Trial = serde_json::from_str(&probe)?;
                job.reporter
                    .info(format!("xdis av1: scene {} CRF {crf} probe reused", chunk.index));
                decision.trials.push(probe);
            } else {
                pending.push((sample(&job.plan.layout, *chunk), crf, id));
            }
        }
        // Rotate first pick across rounds so even a single scene can use a remote
        // worker. Each active probe reserves the same slots as a final encode.
        let offset = usize::from(round) % workers.len();
        let rotated: Vec<_> = budgets
            .iter()
            .cycle()
            .skip(offset)
            .take(workers.len())
            .copied()
            .collect();
        let lanes = slots::seed_lanes(&rotated, pending.len());
        let next = AtomicUsize::new(lanes.len());
        let (tx, rx) = mpsc::channel();
        std::thread::scope(|scope| -> Result<()> {
            let mut failed = None;
            for (first, index) in lanes.into_iter().enumerate() {
                let worker = &workers[(index + offset) % workers.len()];
                let (tx, next, pending) = (tx.clone(), &next, &pending);
                std::thread::Builder::new().spawn_scoped(scope, move || {
                    let mut i = first;
                    while let Some((chunk, crf, _)) = pending.get(i) {
                        if job.cancel.is_cancelled() {
                            break;
                        }
                        let result = trial(job, chunk, *crf, worker).with_context(|| {
                            format!("{} scene {} CRF {crf} quality probe", worker.name(), chunk.index)
                        });
                        if tx.send((i, result)).is_err() {
                            break;
                        }
                        i = next.fetch_add(1, Ordering::Relaxed);
                    }
                })?;
            }
            drop(tx);
            for (i, result) in rx {
                let (chunk, crf, id) = &pending[i];
                match result {
                    Ok(probe) => {
                        ledger.store_video_quality_probe(id, *crf, &serde_json::to_string(&probe)?)?;
                        job.reporter.info(format!(
                            "xdis av1: scene {} CRF {crf} probe on {}: {}",
                            chunk.index, probe.host, probe.score
                        ));
                        results[chunk.index as usize].trials.push(probe);
                    }
                    Err(e) => {
                        failed.get_or_insert(e);
                    }
                }
            }
            failed.map_or(Ok(()), Err)
        })?;
        ensure!(!job.cancel.is_cancelled(), "quality probing cancelled");
    }
    for decision in &mut results {
        decision.finish(target.score);
    }
    Ok(results)
}

pub(super) fn key(opts: &Options) -> Result<Vec<u8>> {
    Ok(serde_json::to_vec(&opts.target.map(|t| {
        (
            t.metric,
            opts.percentile.unwrap_or(5),
            metrics::model_id(t.metric),
        )
    }))?)
}

#[derive(Serialize, Deserialize)]
struct Report {
    schema: u8,
    ffmpeg_version: String,
    target: Option<Target>,
    percentile: u8,
    model: Option<String>,
    scenes: Vec<Scene>,
}

#[derive(Serialize, Deserialize)]
struct Scene {
    index: u32,
    first_frame: u64,
    frames: u64,
    encoding: Encoding,
    score: Option<Score>,
    target_met: Option<bool>,
    bytes: u64,
    host: String,
    search: Decision,
}

pub(super) fn report_path(video: &Path) -> PathBuf {
    let mut path = video.as_os_str().to_owned();
    path.push(".quality.json");
    path.into()
}

fn report_intent(video: &Path) -> PathBuf {
    let root = video.parent().expect("absolute output path");
    guard::work_dir(root)
        .join("av1-report-intents")
        .join(report_path(video).file_name().expect("report has a name"))
}

/// Called under the output lock, after checking that the video is absent.
/// A report is installed first so a published video always has its report.
/// A hardlink in the work directory identifies a report left by an interrupted
/// publish without ever removing some other file the operator saved at that path.
pub(super) fn recover_report(video: &Path) -> Result<()> {
    use std::os::unix::fs::MetadataExt;
    let intent = report_intent(video);
    let meta = match intent.symlink_metadata() {
        Ok(meta) => meta,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e.into()),
    };
    let report = report_path(video);
    if meta.is_file()
        && report
            .symlink_metadata()
            .is_ok_and(|other| other.is_file() && other.dev() == meta.dev() && other.ino() == meta.ino())
    {
        fs::remove_file(report)?;
    }
    fs::remove_file(intent)?;
    Ok(())
}

pub(super) fn publish(
    target: &Path,
    video: tempfile::NamedTempFile,
    report: Option<tempfile::NamedTempFile>,
) -> Result<()> {
    let root = target.parent().context("no output directory")?;
    let intent = if let Some(report) = report {
        let intent = report_intent(target);
        let dir = intent.parent().expect("report intent has a directory");
        fs::create_dir_all(dir)?;
        report.persist_noclobber(&intent).map_err(|e| e.error)?;
        File::open(dir)?.sync_all()?;
        File::open(guard::work_dir(root))?.sync_all()?;
        fs::hard_link(&intent, report_path(target))?;
        File::open(root)?.sync_all()?;
        Some(intent)
    } else {
        None
    };
    if let Err(e) = video.persist_noclobber(target) {
        if intent.is_some() {
            let _ = recover_report(target);
        }
        return Err(e.error.into());
    }
    File::open(root)?.sync_all()?;
    if let Some(intent) = intent {
        let _ = fs::remove_file(intent);
    }
    Ok(())
}

pub(super) fn stage_report(
    job: &Job,
    version: &str,
    manifests: Vec<Manifest>,
    decisions: Vec<Decision>,
) -> Result<tempfile::NamedTempFile> {
    ensure!(
        manifests.len() == decisions.len(),
        "incomplete scene quality report"
    );
    let mut part = tempfile::NamedTempFile::new_in(job.plan.target.parent().context("no output directory")?)?;
    let report = Report {
        schema: 1,
        ffmpeg_version: version.into(),
        target: job.opts.target,
        percentile: job.opts.percentile.unwrap_or(5),
        model: job.opts.target.and_then(|t| metrics::model_id(t.metric)),
        scenes: manifests
            .into_iter()
            .zip(decisions)
            .map(|(m, search)| Scene {
                index: m.index,
                first_frame: m.first_frame,
                frames: m.frames,
                encoding: search.encode(job.opts, &job.plan.zones[m.index as usize]),
                target_met: m
                    .score
                    .as_ref()
                    .zip(job.opts.target)
                    .map(|(s, t)| s.value() >= t.score),
                score: m.score,
                host: m.host,
                bytes: m.bytes,
                search,
            })
            .collect(),
    };
    serde_json::to_writer_pretty(part.as_file_mut(), &report)?;
    use std::io::Write;
    writeln!(part)?;
    part.as_file().sync_all()?;
    let misses = report
        .scenes
        .iter()
        .filter(|s| s.target_met == Some(false))
        .count();
    if misses > 0 {
        job.reporter.info(format!(
            "xdis av1: {misses} scene(s) measured below target; see the quality report"
        ));
    }
    Ok(part)
}

pub(crate) fn report(video: &Path, json: bool) -> Result<u8> {
    ensure!(video.is_file(), "video does not exist: {}", video.display());
    let path = report_path(video);
    let raw = fs::read_to_string(&path).with_context(|| format!("read {}", path.display()))?;
    let report: Report = serde_json::from_str(&raw)?;
    if json {
        print!("{raw}");
        return Ok(exit::OK);
    }
    if let Some(target) = report.target {
        println!(
            "Target {target} at p{} · FFmpeg {}",
            report.percentile, report.ffmpeg_version
        );
    }
    println!(
        "{:>5}  {:>17}  {:>3}  {:>12}  {:>10}  Host",
        "Scene", "Frames [start,end)", "CRF", "Score", "Bytes"
    );
    for s in report.scenes {
        let range = format!("{}..{}", s.first_frame, s.first_frame + s.frames);
        let score = s
            .score
            .as_ref()
            .map(|m| m.to_string())
            .unwrap_or_else(|| "–".into());
        let mark = if s.target_met == Some(false) {
            " (below target)"
        } else {
            ""
        };
        println!(
            "{:>5}  {:>17}  {:>3}  {:>12}  {:>10}  {}{mark}",
            s.index,
            range,
            s.encoding.crf,
            score,
            s.bytes,
            progress::safe_text(&s.host)
        );
    }
    Ok(exit::OK)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn search_picks_highest_measured_passing_crf_or_best_score() {
        let mut search = Decision::default();
        for (expected, score) in [(30, 95.0), (63, 80.0), (38, 94.0), (44, 92.0)] {
            let crf = search.next(93.0, 30).unwrap();
            assert_eq!(crf, expected);
            search.trials.push(Trial {
                crf,
                start_frame: 0,
                score: Score::test(score),
                host: "local".into(),
            });
        }
        search.finish(93.0);
        assert_eq!(search.chosen_crf, Some(38));
        search.finish(100.0);
        assert_eq!(search.chosen_crf, Some(30));
    }

    #[test]
    fn search_never_uses_zero_for_a_high_quality_probe() {
        let mut search = Decision::default();
        search.trials.push(Trial {
            crf: 30,
            start_frame: 0,
            score: Score::test(90.0),
            host: "local".into(),
        });
        assert_eq!(search.next(93.0, 30), Some(1));
    }

    #[test]
    fn scene_spans_keep_short_cuts_and_bound_long_ones() {
        let spans = scene_spans(&[8, 0, 3, 8], 30, Rational { num: 1, den: 1 }, 5);
        assert_eq!(
            spans
                .iter()
                .map(|x| (x.start_frame, x.frames))
                .collect::<Vec<_>>(),
            [(0, 3), (3, 5), (8, 8), (16, 8), (24, 6)]
        );
    }

    #[test]
    fn probe_sample_sends_only_segments_that_cover_its_frames() {
        let layout = Layout {
            segments: (0..5)
                .map(|index| xdis_media::layout::Segment {
                    index,
                    start_frame: u64::from(index) * 30,
                    start_packet: u64::from(index) * 30,
                    frames: 30,
                })
                .collect(),
            chunks: Vec::new(),
        };
        let sample = sample(
            &layout,
            ChunkSource {
                index: 0,
                start_frame: 10,
                frames: 130,
                first_segment: 0,
                last_segment: 4,
                trim_start: 10,
                source_frames: 150,
            },
        );
        assert_eq!((sample.start_frame, sample.frames), (51, 48));
        assert_eq!(sample.segments(), 1..=3);
        assert_eq!((sample.trim_start, sample.source_frames), (21, 90));
    }
}
