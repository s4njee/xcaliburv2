//! Encodes of short samples on the fleet, for `compare`, `plan --estimate` and `add --vmaf`
//! (backlog.md G19). The jobs go ahead of every queue, and leave the ledger when they are read.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use anyhow::{Context, Result, anyhow, bail, ensure};
use xdis_agent::process::{self, CancelToken};
use xdis_core::settings::BlackBars;
use xdis_core::{AudioMode, Crop, QueuePolicy, Settings, Spec, SubtitleMode, TaskKind, Tools};
use xdis_pipeline::commands::{self, Ctx};
use xdis_pipeline::plan::TitlePlan;
use xdis_pipeline::samples::{self, Look, Sizes};
use xdis_pipeline::{Layout, Planned, ResolvedTools, plan_file};
use xdis_store::NewFile;

use crate::cli::Env;

/// The queue of the samples. The settings file may give it hosts of its own.
const QUEUE: &str = "samples";
/// Places that are looked at to find the dark, bright, moving and grainy ones.
const LOOKS: usize = 40;

pub(crate) struct Sample {
    pub name: String,
    pub file: PathBuf,
    /// The whole source's: a sample alone may be all dark.
    crop: Option<Crop>,
    /// The bytes of the source's picture in it.
    pub bytes: u64,
}

/// One sample with one setting.
pub(crate) struct Tried {
    pub file: PathBuf,
    pub sizes: Sizes,
    pub vmaf: Option<f64>,
    pub frames: u64,
    /// How long the encoder took, on whichever machine.
    pub ms: u64,
}

pub(crate) struct Bench<'a> {
    env: &'a Env,
    title: String,
    tools: ResolvedTools,
    recipe_tools: Tools,
    version: String,
    work: tempfile::TempDir,
    pub samples: Vec<Sample>,
    jobs: Vec<i64>,
    rounds: usize,
    cancel: CancelToken,
    scores: bool,
}

impl<'a> Bench<'a> {
    pub fn new(env: &'a Env, title: &str, tools: &Tools, recipe_tools: &Tools) -> Result<Self> {
        let tools = ResolvedTools::resolve(tools);
        let version = tools
            .ffmpeg_version()
            .context("FFmpeg is needed for samples")?;
        // Not in /tmp, which is memory on many systems.
        let cache = env.cache().context("cannot find a cache folder")?;
        std::fs::create_dir_all(&cache)?;
        let work = tempfile::Builder::new()
            .prefix("samples-")
            .tempdir_in(cache)?;
        let cancel = CancelToken::new();
        cancel.register_signals()?;
        Ok(Self {
            env,
            title: format!("samples of {title}"),
            tools,
            recipe_tools: recipe_tools.clone(),
            version,
            work,
            samples: Vec::new(),
            jobs: Vec::new(),
            rounds: 0,
            cancel,
            scores: true,
        })
    }

    pub fn work(&self) -> &Path {
        self.work.path()
    }

    pub fn tools(&self) -> &ResolvedTools {
        &self.tools
    }

    fn log(&self) -> PathBuf {
        self.work.path().join("samples.log")
    }

    /// The four places that show the most of a source.
    pub fn telling(&self, source: &Path, duration: f64, seconds: f64) -> Vec<(&'static str, f64)> {
        let places = samples::places(duration, seconds, LOOKS);
        let next = AtomicUsize::new(0);
        let looks: Mutex<Vec<(f64, Look)>> = Mutex::default();
        std::thread::scope(|scope| {
            for _ in 0..4 {
                scope.spawn(|| {
                    while let Some(&at) = places.get(next.fetch_add(1, Ordering::Relaxed)) {
                        let mut lines = String::new();
                        let mut command = samples::look(&self.tools, source, at);
                        let seen = process::run(&mut command, &self.log(), &self.cancel, |line| {
                            lines.push_str(line);
                            lines.push('\n');
                        });
                        if seen.is_ok()
                            && let Some(look) = samples::read_look(&lines)
                        {
                            looks.lock().expect("no panics").push((at, look));
                        }
                    }
                });
            }
        });
        let mut looks = looks.into_inner().expect("no panics");
        looks.sort_by(|a, b| a.0.total_cmp(&b.0));
        samples::pick(&looks, seconds)
    }

    /// Cuts a sample out. `name` becomes a file's name.
    pub fn cut(&mut self, spec: &Spec, name: &str, at: f64, seconds: f64) -> Result<()> {
        let source = &spec.source;
        let look = xdis_core::piece::LOOK;
        let around = [((at - look).max(0.0), at + seconds + look)];
        let mut lines = String::new();
        let mut command = commands::keyframes(&self.tools, source, &around);
        self.run(&mut command, |line| {
            lines.push_str(line);
            lines.push('\n');
        })?;
        let keyframes = xdis_pipeline::piece::keyframe_times(&lines);
        let file = self.work.path().join(format!("{name}.mkv"));
        let mut command = samples::cut(&self.tools, source, &keyframes, at, seconds, &file)
            .with_context(|| format!("{} has no keyframe near {at:.0} s", source.display()))?;
        self.run(&mut command, |_| {})?;
        self.samples.push(Sample {
            name: name.to_owned(),
            crop: spec.decision.crop,
            bytes: std::fs::metadata(&file)?.len(),
            file,
        });
        Ok(())
    }

    fn run(
        &self,
        command: &mut std::process::Command,
        line: impl FnMut(&str) + Send,
    ) -> Result<()> {
        process::run(command, &self.log(), &self.cancel, line).map_err(|e| anyhow!("{e}"))
    }

    /// Encodes every sample with each of the settings, on the whole fleet at once, and measures
    /// them here. The result has a row for each setting.
    pub fn encode(&mut self, settings: &[Settings]) -> Result<Vec<Vec<Tried>>> {
        let mut planned = Vec::new();
        for (n, settings) in settings.iter().enumerate() {
            planned.extend(self.plan(settings, n)?);
        }
        self.rounds += 1;
        let ids = self.add(&planned)?;
        self.wait(&ids)?;
        let store = self.env.store()?;
        let mut tried = Vec::new();
        for (n, (id, plan)) in ids.iter().zip(&planned).enumerate() {
            let vmaf = self.score(plan)?;
            let encodes = store.task_times(*id)?;
            let encodes = encodes
                .iter()
                .filter(|times| times.kind == TaskKind::Encode);
            let (ms, frames) = encodes.fold((0, 0), |(ms, frames), times| {
                (ms + times.ms, frames + times.frames)
            });
            let file = plan.spec.output.clone();
            tried.push(Tried {
                sizes: Sizes {
                    source: self.samples[n % self.samples.len()].bytes,
                    encoded: std::fs::metadata(&file)?.len(),
                },
                file,
                vmaf,
                frames,
                ms,
            });
        }
        let mut rows = Vec::new();
        let mut tried = tried.into_iter();
        for _ in settings {
            rows.push(tried.by_ref().take(self.samples.len()).collect());
        }
        Ok(rows)
    }

    fn plan(&self, settings: &Settings, n: usize) -> Result<Vec<Planned>> {
        let mut settings = settings.clone();
        settings.audio.mode = AudioMode::None;
        settings.audio.tracks = None;
        settings.subtitles.mode = SubtitleMode::None;
        settings.subtitles.tracks = None;
        settings.output_name = None;
        settings.video.crop = BlackBars::None;
        // A sample is one chunk.
        settings.video.chunk_seconds = 600;
        let folder = self.work.path().join(format!("{}-{n}", self.rounds));
        std::fs::create_dir_all(&folder)?;
        let folder = folder.canonicalize()?;
        let plan = TitlePlan {
            title: &self.title,
            output_dir: &folder,
            settings: &settings,
            output_names: &BTreeMap::new(),
            names: &BTreeMap::new(),
            ffmpeg_version: &self.version,
            probe_cache: Some(self.work.path()),
            tools: &self.recipe_tools,
        };
        let samples = self.samples.iter();
        samples
            .map(|sample| {
                let mut planned = plan_file(&self.tools, &sample.file, &plan)
                    .map_err(|e| anyhow!("the {} sample: {e}", sample.name))?;
                planned.spec.decision.crop = sample.crop;
                let salt = xdis_pipeline::salt();
                planned.identity = planned.spec.identity(&salt);
                planned.video_key = planned.spec.video_key(&salt);
                Ok(planned)
            })
            .collect()
    }

    fn add(&mut self, planned: &[Planned]) -> Result<Vec<i64>> {
        let mut store = self.env.store()?;
        let policy = if self.env.config.queues.contains_key(QUEUE) {
            self.env.config.queue(QUEUE)
        } else {
            QueuePolicy {
                priority: i32::MAX,
                ..QueuePolicy::default()
            }
        };
        // Those of a run that was killed.
        let left: Vec<_> = store
            .jobs(None)?
            .into_iter()
            .filter(|job| job.queue == QUEUE && !job.spec.source.exists())
            .map(|job| job.id)
            .collect();
        store.discard(&left)?;
        store.ensure_queue(QUEUE, &policy)?;
        let files = planned.iter().map(|plan| NewFile {
            spec: &plan.spec,
            identity: &plan.identity,
            video_key: &plan.video_key,
            publication: None,
            replace: None,
        });
        let added = store.add_title_jobs(&self.title, QUEUE, None, files, None)?;
        let ids: Vec<_> = added.iter().map(xdis_store::Added::id).collect();
        self.jobs.extend(&ids);
        Ok(ids)
    }

    fn wait(&self, ids: &[i64]) -> Result<()> {
        crate::fleet::start(self.env)?;
        let done = AtomicUsize::new(0);
        let results: Vec<Result<()>> = std::thread::scope(|scope| {
            let runs: Vec<_> = ids
                .iter()
                .map(|&id| {
                    let done = &done;
                    scope.spawn(move || {
                        let stop = || self.cancel.is_cancelled();
                        let result = crate::fleet::follow(self.env, id, &stop);
                        if result.is_ok() {
                            let n = done.fetch_add(1, Ordering::Relaxed) + 1;
                            eprintln!("xdis2: {n} of {} samples encoded", ids.len());
                        } else {
                            // One that fails leaves nothing to compare.
                            self.cancel.cancel();
                        }
                        result
                    })
                })
                .collect();
            runs.into_iter()
                .map(|run| run.join().expect("following a job does not panic"))
                .collect()
        });
        // The others only stopped because of the one that failed.
        let mut failures = results.into_iter().filter_map(Result::err);
        let Some(first) = failures.next() else {
            return Ok(());
        };
        let own = failures.find(|e| !e.to_string().contains(crate::fleet::STOPPED));
        Err(match own {
            Some(own) if first.to_string().contains(crate::fleet::STOPPED) => own,
            _ => first,
        })
    }

    /// `None` when this FFmpeg cannot tell, which is said once.
    fn score(&mut self, plan: &Planned) -> Result<Option<f64>> {
        if !self.scores {
            return Ok(None);
        }
        let layout = Layout::new(self.work.path());
        layout.install_scripts()?;
        layout.install_picture(&plan.spec.decision)?;
        let ctx = Ctx {
            spec: &plan.spec,
            source: &plan.spec.source,
            tools: &self.tools,
            layout: &layout,
            job: 0,
            index: None,
            lp: None,
        };
        std::fs::create_dir_all(layout.source_dir(&plan.spec.source_key()))?;
        self.run(&mut commands::index(&ctx), |_| {})
            .context("read a sample here, to compare it")?;
        let log = self.work.path().join("vmaf.log");
        let _ = std::fs::remove_file(&log);
        let (mut frames, mut compare) = samples::vmaf(&ctx, &plan.spec.output);
        let ran = process::run_pipe(&mut frames, &mut compare, &log, &self.cancel, |_| {});
        if self.cancel.is_cancelled() {
            bail!("stopped");
        }
        let score = samples::read_vmaf(&std::fs::read_to_string(&log).unwrap_or_default());
        if ran.is_err() || score.is_none() {
            self.scores = false;
            eprintln!(
                "xdis2: no VMAF scores, as this FFmpeg cannot make them: {}",
                process::tail(&log, 1)
            );
            return Ok(None);
        }
        Ok(score)
    }
}

impl Drop for Bench<'_> {
    fn drop(&mut self) {
        let discard = || -> Result<()> {
            let mut store = self.env.store()?;
            store.discard(&self.jobs)?;
            store.remove_queue(QUEUE)?;
            Ok(())
        };
        if let Err(error) = discard() {
            eprintln!("xdis2: the samples' jobs stay in the ledger: {error:#}");
        }
    }
}

/// The mean score of one setting. `None` when a sample has none.
pub(crate) fn mean_vmaf(tried: &[Tried]) -> Option<f64> {
    let scores: Option<Vec<_>> = tried.iter().map(|tried| tried.vmaf).collect();
    let scores = scores.filter(|scores| !scores.is_empty())?;
    Some(scores.iter().sum::<f64>() / scores.len() as f64)
}

/// What a file is expected to come to.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Expected {
    pub bytes: u64,
    pub margin: Option<u64>,
    /// It has a copied track whose size its source does not say.
    pub more_sound: bool,
}

/// What a file's source says of its size.
pub(crate) struct Content {
    picture: u64,
    sound: u64,
    more_sound: bool,
}

pub(crate) fn contents(tools: &ResolvedTools, planned: &[&Planned]) -> Result<Vec<Content>> {
    let read = |plan: &&Planned| {
        let spec = &plan.spec;
        let probe = xdis_pipeline::probe::probe(tools, &spec.source, false)
            .with_context(|| format!("{}", spec.source.display()))?;
        let seconds = spec.decision.rate.seconds(spec.decision.frames);
        let (sound, more_sound) = samples::sound_bytes(&probe, &spec.decision, seconds);
        Ok(Content {
            picture: samples::picture_bytes(&probe, spec.source_id.size, seconds),
            sound,
            more_sound,
        })
    };
    planned.iter().map(read).collect()
}

/// The size of new files of `contents` together.
pub(crate) fn expect(contents: &[Content], tried: &[Tried]) -> Result<Expected> {
    let sizes: Vec<_> = tried.iter().map(|tried| tried.sizes).collect();
    let picture = contents.iter().map(|content| content.picture).sum();
    let (bytes, margin) = samples::whole(&sizes, picture).context("the samples are empty")?;
    Ok(Expected {
        bytes: bytes + contents.iter().map(|content| content.sound).sum::<u64>(),
        margin,
        more_sound: contents.iter().any(|content| content.more_sound),
    })
}

/// The largest of the files.
fn largest(contents: &[Content], tried: &[Tried]) -> Result<u64> {
    let each = contents.iter().map(std::slice::from_ref);
    let sizes: Result<Vec<_>> = each
        .map(|content| expect(content, tried).map(|expected| expected.bytes))
        .collect();
    Ok(sizes?.into_iter().max().unwrap_or(0))
}

/// The quality of a title that `--vmaf` found.
pub(crate) struct Aimed {
    pub crf: u8,
    pub vmaf: f64,
    pub expected: Expected,
    /// The files would be too large with what the score needs.
    pub limited: bool,
}

/// The CRF to try next: between the best that reaches the score and the first that does not, or
/// further out. `None`: nothing is left to find.
fn next_crf(scores: &BTreeMap<u8, f64>, target: f64) -> Option<u8> {
    const LOWEST: u8 = 8;
    const HIGHEST: u8 = 55;
    let reached = scores.iter().rev().find(|(_, vmaf)| **vmaf >= target);
    let Some((&good, &above)) = reached else {
        let lowest = *scores.keys().next()?;
        return (lowest > LOWEST).then(|| lowest.saturating_sub(8).max(LOWEST));
    };
    let Some((&bad, &below)) = scores.range(good + 1..).next() else {
        return (good < HIGHEST).then(|| (good + 8).min(HIGHEST));
    };
    if bad - good < 2 {
        return None;
    }
    let part = (above - target) / (above - below).max(0.01);
    let guess = f64::from(good) + part * f64::from(bad - good);
    Some((guess.round() as u8).clamp(good + 1, bad - 1))
}

struct Search<'a> {
    base: &'a Settings,
    scores: BTreeMap<u8, f64>,
    rows: BTreeMap<u8, Vec<Tried>>,
}

impl Search<'_> {
    fn attempt(&mut self, bench: &mut Bench, crfs: &[u8]) -> Result<()> {
        let with = |&crf: &u8| {
            let mut settings = self.base.clone();
            settings.video.crf = crf;
            settings
        };
        let settings: Vec<_> = crfs.iter().map(with).collect();
        for (&crf, row) in crfs.iter().zip(bench.encode(&settings)?) {
            let vmaf = mean_vmaf(&row).context("without VMAF scores there is nothing to aim at")?;
            eprintln!("xdis2: CRF {crf}: VMAF {vmaf:.1}");
            self.scores.insert(crf, vmaf);
            self.rows.insert(crf, row);
        }
        Ok(())
    }
}

/// The highest CRF with which the samples reach `target`, one for all files of a title, and
/// higher when a file would be larger than `limit`.
pub(crate) fn aim(
    bench: &mut Bench,
    base: &Settings,
    planned: &[&Planned],
    target: f64,
    limit: Option<u64>,
) -> Result<Aimed> {
    let contents = contents(&bench.tools, planned)?;
    spread(bench, planned)?;
    let mut search = Search {
        base,
        scores: BTreeMap::new(),
        rows: BTreeMap::new(),
    };
    search.attempt(bench, &[18, 26, 34])?;
    // Scores fall evenly enough that the guesses are close at once.
    for _ in 0..5 {
        let Some(crf) = next_crf(&search.scores, target) else {
            break;
        };
        search.attempt(bench, &[crf])?;
    }
    let good = search
        .scores
        .iter()
        .rev()
        .find(|(_, vmaf)| **vmaf >= target);
    let Some((&needed, _)) = good else {
        let best = search.scores.values().copied().fold(0.0, f64::max);
        bail!("no quality reaches VMAF {target}; the best that was tried has {best:.1}");
    };
    let mut crf = needed;
    if let Some(limit) = limit {
        loop {
            let size = largest(&contents, &search.rows[&crf])?;
            if size <= limit {
                break;
            }
            ensure!(crf < 63, "no quality makes the files small enough");
            // Six more is about half the size.
            let over = (size as f64 / limit.max(1) as f64).log2() * 6.0;
            crf = (f64::from(crf) + over.ceil().max(1.0)).min(63.0) as u8;
            if !search.rows.contains_key(&crf) {
                search.attempt(bench, &[crf])?;
            }
        }
    }
    Ok(Aimed {
        crf,
        vmaf: search.scores[&crf],
        expected: expect(&contents, &search.rows[&crf])?,
        limited: crf != needed,
    })
}

/// Samples from up to four files of a title, evenly over them.
pub(crate) fn spread(bench: &mut Bench, planned: &[&Planned]) -> Result<()> {
    const FILES: usize = 4;
    const TOTAL: usize = 12;
    ensure!(!planned.is_empty(), "there is no file to take samples from");
    let files = planned.len().min(FILES);
    for n in 0..files {
        let plan = planned[n * planned.len() / files];
        let spec = &plan.spec;
        let seconds = spec.decision.rate.seconds(spec.decision.frames);
        let places = samples::places(seconds, SECONDS, TOTAL / files);
        for (place, at) in places.into_iter().enumerate() {
            bench.cut(spec, &format!("{}-{}", n + 1, place + 1), at, SECONDS)?;
        }
    }
    Ok(())
}

/// The length of a sample. It starts at a keyframe, so it is often a little longer.
pub(crate) const SECONDS: f64 = 10.0;

#[cfg(test)]
mod tests {
    use super::*;

    /// Follows the search with a made-up encoder, and counts its rounds.
    fn found(target: f64, vmaf: fn(u8) -> f64) -> (Option<u8>, usize) {
        let mut scores: BTreeMap<_, _> = [18, 26, 34].map(|crf| (crf, vmaf(crf))).into();
        let mut rounds = 1;
        while let Some(crf) = next_crf(&scores, target) {
            assert!(scores.insert(crf, vmaf(crf)).is_none(), "{crf} twice");
            rounds += 1;
        }
        let good = scores.iter().rev().find(|(_, vmaf)| **vmaf >= target);
        (good.map(|(crf, _)| *crf), rounds)
    }

    #[test]
    fn the_highest_crf_that_reaches_a_score_is_found_in_a_few_rounds() {
        let curve: fn(u8) -> f64 = |crf| 100.0 - f64::from(crf).powi(2) / 150.0;
        for (target, crf) in [(94.0, 30), (97.0, 21), (99.0, 12), (90.0, 38)] {
            let (found, rounds) = found(target, curve);
            assert_eq!(found, Some(crf), "{target}");
            assert!(rounds <= 5, "{target}: {rounds}");
        }
        assert_eq!(found(99.9, curve).0, None);
        assert_eq!(found(10.0, curve).0, Some(55));
    }
}
