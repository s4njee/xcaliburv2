//! One segment grid, one pool of (rendition, segment) tasks, one coordinator
//! packaging pass. The existing chunk transport and ledger are shared with av1.
mod package;

use super::*;

const LIVE_FILE: &str = "live-ladder.json";

#[derive(Debug, Args)]
pub(crate) struct Options {
    /// TOML ladder specification
    #[arg(long, value_name = "TOML")]
    spec: PathBuf,
    /// Where to publish a .ladder directory for each input
    #[arg(long, value_name = "DIR")]
    output: PathBuf,
    /// Input files or directories to search
    #[arg(required = true, value_name = "SOURCE")]
    sources: Vec<PathBuf>,
    #[command(flatten)]
    fleet: Fleet,
    /// SVT-AV1 parallelism level or x264/x265 thread budget per chunk
    #[arg(long, default_value_t = 2, value_parser = clap::value_parser!(u8).range(1..=6))]
    lp: u8,
    /// Plan only without contacting workers
    #[arg(long)]
    dry_run: bool,
    /// Live view, no terminal status, or NDJSON on stderr
    #[arg(long, value_enum, default_value = "auto")]
    pub(crate) progress: events::Progress,
}

#[derive(Debug, Clone, Copy, Default, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
enum Format {
    Hls,
    Dash,
    #[default]
    Both,
}

#[derive(Debug, Clone, Copy, Deserialize, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum Codec {
    Av1,
    H264,
    Hevc,
}

impl Codec {
    pub(super) fn encoder(self) -> &'static str {
        match self {
            Self::Av1 => "libsvtav1",
            Self::H264 => "libx264",
            Self::Hevc => "libx265",
        }
    }
    fn name(self) -> &'static str {
        match self {
            Self::Av1 => "av1",
            Self::H264 => "h264",
            Self::Hevc => "hevc",
        }
    }
    fn preset_max(self) -> u8 {
        if self == Self::Av1 {
            12
        } else {
            8
        }
    }
    fn crf_max(self) -> u8 {
        if self == Self::Av1 {
            63
        } else {
            51
        }
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Rendition {
    pub(super) name: String,
    width: u32,
    height: u32,
    pub(super) codec: Codec,
    crf: u8,
    #[serde(default = "default_preset")]
    preset: u8,
}

fn default_preset() -> u8 {
    4
}
fn default_segment() -> u16 {
    4
}
fn default_audio() -> u16 {
    128
}

impl Rendition {
    pub(super) fn scale(&self) -> String {
        let (w, h) = (self.width, self.height);
        format!(",scale={w}:{h}:force_original_aspect_ratio=decrease:force_divisible_by=2:reset_sar=1,pad={w}:{h}:(ow-iw)/2:(oh-ih)/2,setsar=1")
    }

    pub(super) fn encoder_args(&self, args: &mut Vec<String>, lp: u8) {
        const OTHER: [&str; 9] = [
            "veryslow",
            "slower",
            "slow",
            "medium",
            "fast",
            "faster",
            "veryfast",
            "superfast",
            "ultrafast",
        ];
        match self.codec {
            Codec::Av1 => args.extend(
                [
                    "-preset",
                    &self.preset.to_string(),
                    "-svtav1-params",
                    &format!("lp={lp}:scd=0"),
                ]
                .map(str::to_owned),
            ),
            Codec::H264 => args.extend(
                [
                    "-preset",
                    OTHER[self.preset as usize],
                    "-threads",
                    &lp.to_string(),
                    "-sc_threshold",
                    "0",
                    "-bf",
                    "0",
                ]
                .map(str::to_owned),
            ),
            Codec::Hevc => args.extend(
                [
                    "-preset",
                    OTHER[self.preset as usize],
                    "-x265-params",
                    &format!("pools={lp}:frame-threads=1:scenecut=0:open-gop=0:bframes=0"),
                ]
                .map(str::to_owned),
            ),
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Spec {
    #[serde(default)]
    format: Format,
    #[serde(default = "default_segment")]
    segment_seconds: u16,
    #[serde(default = "default_audio")]
    audio_kbps: u16,
    #[serde(rename = "rendition")]
    renditions: Vec<Rendition>,
}

impl Spec {
    fn load(path: &Path) -> Result<Self> {
        let text =
            fs::read_to_string(path).with_context(|| format!("read ladder spec {}", path.display()))?;
        let spec: Self =
            toml::from_str(&text).with_context(|| format!("invalid ladder spec {}", path.display()))?;
        spec.validate()?;
        Ok(spec)
    }

    fn validate(&self) -> Result<()> {
        ensure!(
            (1..=30).contains(&self.segment_seconds),
            "segment_seconds must be 1–30"
        );
        ensure!(
            self.audio_kbps == 0 || (16..=320).contains(&self.audio_kbps),
            "audio_kbps must be 0 (omit audio) or 16–320"
        );
        ensure!(!self.renditions.is_empty(), "list at least one rendition");
        let mut names = BTreeSet::new();
        for r in &self.renditions {
            ensure!(
                !r.name.is_empty()
                    && r.name.len() <= 40
                    && r.name
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_')),
                "rendition names must have 1–40 ASCII letters, digits, dashes or underscores"
            );
            ensure!(names.insert(&r.name), "duplicate rendition {}", r.name);
            // 4:2:0 expects even dimensions.
            ensure!(
                r.width > 0 && r.height > 0 && r.width.is_multiple_of(2) && r.height.is_multiple_of(2),
                "rendition {} must have even, positive dimensions",
                r.name
            );
            ensure!(
                (1..=r.codec.crf_max()).contains(&r.crf),
                "rendition {} CRF must be 1–{} for {}",
                r.name,
                r.codec.crf_max(),
                r.codec.name()
            );
            ensure!(
                r.preset <= r.codec.preset_max(),
                "rendition {} preset must be 0–{}",
                r.name,
                r.codec.preset_max()
            );
        }
        Ok(())
    }
}

pub(super) fn frame_grid(total: u64, rate: Rational, seconds: u16) -> Result<Vec<split::Chunk>> {
    let num = u128::try_from(rate.num)?;
    let den = u128::try_from(rate.den)?;
    let step = num * u128::from(seconds);
    // Bound each target against the original clock, not the last rounded cut.
    // This keeps the cumulative error below half a frame at fractional FPS.
    let mut slot = 1u128;
    let mut first = 0;
    let mut spans = Vec::new();
    while first < total {
        let end = u64::try_from(((slot * step + den / 2) / den).min(u128::from(total)))?;
        slot += 1;
        if end <= first {
            continue;
        }
        spans.push(split::Chunk {
            start_frame: first,
            frames: end - first,
            start_s: first as f64 / rate.as_f64(),
            duration_s: (end - first) as f64 / rate.as_f64(),
        });
        first = end;
    }
    Ok(spans)
}

impl Options {
    fn encoding_options(&self) -> super::Options {
        super::Options {
            fleet: self.fleet.clone(),
            output: self.output.clone(),
            sources: self.sources.clone(),
            crf: 30, // replaced by every rendition
            preset: default_preset(),
            lp: self.lp,
            chunk: default_segment(),
            // Ladder planning replaces the whole span with one common grid.
            method: Requested::Whole,
            audio: Audio::Copy,
            target: None,
            percentile: None,
            quality_probes: None,
            zones: None,
            gpu_host: Vec::new(),
            prepare_only: false,
            dry_run: self.dry_run,
            estimate_fps: None,
            progress: self.progress,
        }
    }
}

fn job_sources(opts: &super::Options, output: &Path) -> Result<Vec<(PathBuf, PathBuf)>> {
    for source in &opts.sources {
        if source.is_dir() && crate::paths::nested(&source.canonicalize()?, output) {
            bail!("input and output directories must be separate");
        }
    }
    let mut targets = BTreeSet::new();
    let mut items = Vec::new();
    for source in media::sources(&opts.sources)? {
        let mut name = source
            .file_stem()
            .context("missing source filename")?
            .to_os_string();
        name.push(".ladder");
        let target = output.join(name);
        ensure!(
            targets.insert(target.clone()),
            "multiple sources map to {}",
            target.display()
        );
        items.push((source.canonicalize()?, target));
    }
    ensure!(!items.is_empty(), "no video inputs found");
    Ok(items)
}

fn plan_file(
    ledger: &mut Ledger,
    opts: &super::Options,
    spec: &Spec,
    source: &Path,
    target: PathBuf,
    cancel: &CancelToken,
) -> Result<Plan> {
    let plan = plan(
        ledger,
        source,
        target,
        opts,
        &quality::Zones::default(),
        Some(spec.segment_seconds),
        cancel,
    )?;
    let video = plan.probe.video.as_ref().expect("checked by plan");
    ensure!(
        !plan.hdr.is_hdr()
            && !video.color.is_hdr()
            && !video.hdr.has_dynamic_metadata()
            && video.pix_fmt.as_deref() == Some("yuv420p"),
        "ladder supports 8-bit SDR 4:2:0 sources; use xdis av1 for HDR preservation"
    );
    Ok(plan)
}

fn describe(spec: &Spec, plan: &Plan) -> String {
    let mut description = plan.explanation.clone();
    let n = plan.layout.chunks.len();
    description.push_str(&format!(
        "\n  {n} segments × {} renditions = {} video tasks",
        spec.renditions.len(),
        n * spec.renditions.len()
    ));
    for r in &spec.renditions {
        description.push_str(&format!(
            "\n  {} {}×{} {} CRF {} preset {}",
            r.name,
            r.width,
            r.height,
            r.codec.name(),
            r.crf,
            r.preset
        ));
    }
    description
}

fn check_fleet(
    workers: &[Worker],
    opts: &super::Options,
    spec: &Spec,
    cancel: &CancelToken,
) -> Result<String> {
    let version = compatible(workers, opts, cancel)?;
    let codecs: BTreeSet<_> = spec.renditions.iter().map(|r| r.codec).collect();
    for codec in codecs {
        check_encoder_named(workers, opts, codec.encoder(), false, cancel)?;
    }
    Ok(version)
}

pub(crate) fn run(ledger: &mut Ledger, args: &Options) -> Result<u8> {
    let spec = Spec::load(&args.spec)?;
    let opts = args.encoding_options();
    let budgets = budgets(&opts)?;
    let output = crate::paths::resolve_target(&opts.output)?;
    let todo = job_sources(&opts, &output)?;
    if opts.dry_run {
        println!(
            "  schedule by {}",
            if opts.schedule.by_file(todo.len()) {
                "file"
            } else {
                "chunk"
            }
        );
        for (path, target) in todo {
            let plan = plan_file(ledger, &opts, &spec, &path, target, &CancelToken::new())?;
            println!("{}", describe(&spec, &plan));
        }
        return Ok(exit::OK);
    }
    fs::create_dir_all(&output)?;
    let _lock = guard::lock(&output)?;
    let fleet = std::iter::once("local")
        .chain(opts.hosts.iter().map(String::as_str))
        .zip(budgets.iter().copied())
        .map(|(n, b)| (progress::safe_text(n), b))
        .collect();
    let reporter = Reporter::new(guard::work_dir(&output).join(LIVE_FILE), fleet)?;
    let ssh_config = tempfile::tempdir()?;
    let workers = worker_list(&opts, ssh_config.path())?;
    with_cancel(|cancel| {
        let version = check_fleet(&workers, &opts, &spec, cancel)?;
        let queue = batch::Queue {
            command: "ladder",
            schedule: opts.schedule,
            fleet: (&workers, &budgets),
            cost: opts.cpus_per_task,
            reporter: &reporter,
            cancel,
        };
        queue.run(ledger, todo, |ledger, source, target, fleet, reporter| {
            require_absent(&target)?;
            let plan = plan_file(ledger, &opts, &spec, source, target, cancel)?;
            reporter.info(describe(&spec, &plan));
            let parts = workdir(&output, &plan, &version)?;
            encode_ladder(Contexts {
                ledger,
                opts: &opts,
                spec: &spec,
                plan: &plan,
                parts: &parts,
                fleet,
                cancel,
                reporter,
                version: &version,
            })
        })
    })
}

fn workdir(output: &Path, plan: &Plan, version: &str) -> Result<PathBuf> {
    let mut hash = xxhash_rust::xxh3::Xxh3::new();
    hash.update(plan.source.as_os_str().as_bytes());
    hash.update(format!("\0{version} {:?}\n", plan.stamp).as_bytes());
    let key = format!("{:032x}", hash.digest128());
    let path = guard::work_dir(output).join("ladder").join(key);
    fs::create_dir_all(&path)?;
    Ok(path)
}

struct Contexts<'a> {
    ledger: &'a mut Ledger,
    opts: &'a super::Options,
    spec: &'a Spec,
    plan: &'a Plan,
    parts: &'a Path,
    fleet: (&'a [Worker], &'a [Budget]),
    cancel: &'a CancelToken,
    reporter: &'a Reporter,
    version: &'a str,
}

fn encode_ladder(ctx: Contexts) -> Result<()> {
    let Contexts {
        ledger,
        opts,
        spec,
        plan,
        parts,
        fleet,
        cancel,
        reporter,
        version,
    } = ctx;
    let split_dir = tempfile::tempdir_in(parts)?;
    let job = Job {
        plan,
        opts,
        parts,
        source_parts: split_dir.path(),
        cancel,
        reporter,
    };
    let tasks = tasks(&job, spec)?;
    let chunks_for_view: Vec<_> = tasks
        .iter()
        .map(|t| {
            (
                ChunkSource {
                    index: t.view_index,
                    ..t.chunk
                },
                (t.rendition.as_ref().unwrap().name.clone(), t.chunk.index),
            )
        })
        .collect();
    reporter.begin_ladder(&plan.source, &chunks_for_view);
    let mut todo = Vec::new();
    for task in &tasks {
        if task.reuse(ledger)? {
            reporter.stage(task.view_index, ChunkPhase::Verified, None);
            reporter.info(format!("xdis ladder: {} verified from cache", task.caption()));
        } else {
            todo.push(task);
        }
    }
    if !todo.is_empty() {
        split_source(&job)?;
        reporter.state("Encoding");
        chunks(ledger, &job, fleet, &todo)?;
    }
    drop(split_dir);
    let assembly = tempfile::tempdir_in(parts)?;
    let lists = assemble(ledger, &assembly, plan, spec, &tasks)?;
    let output = plan.target.parent().context("ladder has no output parent")?;
    // Both the staging directory and the target are in the same filesystem.
    let stage = tempfile::Builder::new()
        .prefix(".xdis-ladder-")
        .tempdir_in(parts)?;
    reporter.state("Packaging");
    package::write(opts, plan, spec, &stage, &lists, version, cancel)?;
    reporter.state("Verifying");
    package::verify(opts, plan, spec, stage.path(), cancel)?;
    ensure!(
        media::stamp(&plan.source)? == plan.stamp,
        "source changed while building the ladder"
    );
    ensure!(!cancel.is_cancelled(), "packaging cancelled");
    for file in fs::read_dir(stage.path())? {
        File::open(file?.path())?.sync_all()?;
    }
    File::open(stage.path())?.sync_all()?;
    use rustix::fs::{renameat_with, RenameFlags, CWD};
    renameat_with(CWD, stage.path(), CWD, &plan.target, RenameFlags::NOREPLACE)
        .with_context(|| format!("publish {}", plan.target.display()))?;
    File::open(parts)?.sync_all()?;
    File::open(output)?.sync_all()?;
    reporter.published(&plan.target);
    println!("{}", plan.target.display());
    Ok(())
}

fn tasks(job: &Job, spec: &Spec) -> Result<Vec<Task>> {
    let mut tasks = Vec::new();
    let n = job.plan.layout.chunks.len();
    for rendition in &spec.renditions {
        let encoding = Encoding {
            crf: rendition.crf,
            preset: rendition.preset,
            grain: None,
            filters: None,
        };
        let mut id = xxhash_rust::xxh3::Xxh3::new();
        id.update(b"ladder-v1\0");
        id.update(job.parts.as_os_str().as_bytes());
        id.update(&serde_json::to_vec(rendition)?);
        for chunk in &job.plan.layout.chunks {
            let mut hash = id.clone();
            hash.update(&chunk.start_frame.to_le_bytes());
            hash.update(&chunk.frames.to_le_bytes());
            hash.update(&serde_json::to_vec(&encode_argv(
                job.plan,
                chunk,
                job.opts,
                &encoding,
                Some(rendition),
            ))?);
            let key = format!("{:032x}", hash.digest128());
            tasks.push(Task {
                chunk: *chunk,
                encoding: encoding.clone(),
                rendition: Some(rendition.clone()),
                view_index: tasks.len().try_into().context("too many rendition tasks")?,
                file: job.parts.join(format!("verified-{key}.mkv")),
                cache_id: key,
                cache_index: 0,
            });
        }
        debug_assert_eq!(tasks.len() % n, 0);
    }
    Ok(tasks)
}

#[derive(Serialize)]
struct Input<'a> {
    rendition: &'a Rendition,
    #[serde(skip)]
    list: PathBuf,
    chunks: Vec<Manifest>,
}

fn assemble<'a>(
    ledger: &Ledger,
    dir: &tempfile::TempDir,
    plan: &Plan,
    spec: &'a Spec,
    tasks: &[Task],
) -> Result<Vec<Input<'a>>> {
    let mut assembly = Vec::new();
    let n = plan.layout.chunks.len();
    for (r, lane) in spec.renditions.iter().zip(tasks.chunks_exact(n)) {
        let dest = dir.path().join(&r.name);
        fs::create_dir(&dest)?;
        let mut manifests = Vec::new();
        for task in lane {
            fs::hard_link(&task.file, dest.join(chunk_name(task.chunk.index)))?;
            manifests.push(
                task.manifest(ledger)?
                    .context("missing rendition chunk manifest")?,
            );
        }
        let list = dest.join("video.ffconcat");
        fs::write(&list, concat_file(plan))?;
        assembly.push(Input {
            rendition: r,
            list,
            chunks: manifests,
        });
    }
    Ok(assembly)
}

pub(super) fn check_stream(ffprobe: &Path, path: &Path, r: &Rendition, cancel: &CancelToken) -> Result<()> {
    #[derive(Deserialize)]
    struct ProbeVideo {
        streams: Vec<Stream>,
    }
    #[derive(Deserialize)]
    struct Stream {
        width: u32,
        height: u32,
        codec_name: String,
        pix_fmt: String,
    }
    let result = process::run(
        Command::new(ffprobe)
            .args([
                "-v",
                "error",
                "-select_streams",
                "v:0",
                "-show_entries",
                "stream=codec_name,width,height,pix_fmt",
                "-of",
                "json",
            ])
            .arg(path),
        cancel,
    )?;
    let report: ProbeVideo = serde_json::from_slice(&result.stdout)?;
    ensure!(
        report.streams.first().is_some_and(|v| v.width == r.width
            && v.height == r.height
            && v.codec_name == r.codec.name()
            && v.pix_fmt == "yuv420p"),
        "{} is not {}×{} {} yuv420p as planned for {}",
        path.display(),
        r.width,
        r.height,
        r.codec.name(),
        r.name
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_grid_rounds_from_original_clock() {
        let rate = Rational {
            num: 24000,
            den: 1001,
        };
        let spans = frame_grid(4000, rate, 4).unwrap();
        assert_eq!(spans[0].frames, 96);
        assert_eq!(spans[9].start_frame, 863);
        assert_eq!(spans.iter().map(|c| c.frames).sum::<u64>(), 4000);
        assert!(spans
            .windows(2)
            .all(|w| w[0].start_frame + w[0].frames == w[1].start_frame));
    }

    #[test]
    fn malformed_specs_reject_duplicate_names_and_unknown_fields() {
        let part = "[[rendition]]\nname='hi'\nwidth=128\nheight=96\ncodec='h264'\ncrf=28\n";
        let spec: Spec = toml::from_str(part).unwrap();
        assert!(spec.validate().is_ok());
        let duplicate: Spec = toml::from_str(&format!("{part}\n{part}")).unwrap();
        assert!(duplicate.validate().is_err());
        assert!(toml::from_str::<Spec>(&format!("framrate=30\n{part}")).is_err());
        let odd: Spec = toml::from_str(&part.replace("width=128", "width=127")).unwrap();
        assert!(odd.validate().is_err());
    }
}
