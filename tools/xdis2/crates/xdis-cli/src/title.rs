//! `xdis2 plan` and `xdis2 job add`: a recipe or paths, to one spec per file.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use x_term::exit;
use xdis_core::naming::SceneName;
use xdis_core::{AudioAction, Recipe, Reuse, Settings, SubAction, Tools};
use xdis_pipeline::plan::{TitlePlan, plan_file};
use xdis_pipeline::{PlanError, Planned, ResolvedTools};
use xdis_store::{JobRow, LegacyPublication, Replaced, Store};

use crate::bench::{self, Bench};
use crate::cli::{AimArgs, Env, ReplaceArgs, TitleArgs};

pub(crate) struct Title {
    pub name: String,
    pub output: PathBuf,
    pub settings: Settings,
    /// The settings file's tools with the recipe's on top: what planning uses.
    pub tools: Tools,
    /// The recipe's own `[tools]`, kept with each job.
    pub recipe_tools: Tools,
    pub output_names: BTreeMap<String, String>,
    /// Names in the place of the files' own.
    pub names: BTreeMap<String, String>,
    /// The files and folders that were named.
    pub inputs: Vec<PathBuf>,
    pub sources: Vec<PathBuf>,
    pub recipe_text: Option<String>,
}

impl Title {
    /// The title with this one of its files.
    pub(crate) fn only(&self, source: &Path) -> Self {
        let name = name_of(source);
        let mut output_names = self.output_names.clone();
        output_names.retain(|file, _| *file == name);
        Self {
            name: self.name.clone(),
            output: self.output.clone(),
            settings: self.settings.clone(),
            tools: self.tools.clone(),
            recipe_tools: self.recipe_tools.clone(),
            output_names,
            names: self.names.clone(),
            inputs: self.inputs.clone(),
            sources: vec![source.to_owned()],
            recipe_text: self.recipe_text.clone(),
        }
    }
}

/// The series that a scene name says.
pub(crate) fn name_from(source: &Path) -> Option<String> {
    let title = SceneName::parse(&source.file_stem()?.to_string_lossy()).title?;
    Some(title.replace('.', " "))
}

/// Why nothing was added.
pub(crate) struct Refused {
    code: i32,
    pub reasons: Vec<String>,
}

fn is_recipe(path: &Path) -> bool {
    path.extension().is_some_and(|ext| ext == "toml") && !path.is_dir()
}

pub(crate) fn resolve_titles(env: &Env, args: &TitleArgs) -> Result<Vec<Title>> {
    if args.inputs.iter().any(|path| is_recipe(path)) {
        if args.inputs.iter().any(|path| !is_recipe(path)) {
            bail!("give recipe files together, or give media files and directories with --output");
        }
        if args.inputs.len() > 1 && args.name.is_some() {
            bail!("--name requires a single title");
        }
        args.inputs
            .iter()
            .map(|path| resolve(env, args, Some(path)))
            .collect()
    } else {
        Ok(vec![resolve(env, args, None)?])
    }
}

fn resolve(env: &Env, args: &TitleArgs, recipe_path: Option<&Path>) -> Result<Title> {
    xdis_core::config::check_name("queue", &args.queue).map_err(anyhow::Error::msg)?;
    let database = env.database()?;
    let queue = if database.is_file() {
        env.store()?.queue(&args.queue)?
    } else {
        None
    };
    let queue = queue.unwrap_or_else(|| env.config.queue(&args.queue));
    if let Some(path) = recipe_path {
        let recipe = Recipe::load(path)?;
        for note in &recipe.notes {
            eprintln!("xdis2: {}: {note}", path.display());
        }
        if args.output.is_some() {
            bail!("--output: the recipe names its output folder");
        }
        let profile = args
            .profile
            .as_deref()
            .or(recipe.profile.as_deref())
            .or(queue.profile.as_deref());
        let settings = env
            .config
            .settings(profile, Some(&recipe.overrides))
            .map_err(|m| anyhow::anyhow!("{}: {m}", path.display()))?;
        let sources = xdis_pipeline::sources::sources(&recipe.input)?;
        Ok(Title {
            name: args.name.clone().unwrap_or(recipe.name),
            output: recipe.output,
            settings,
            tools: env.config.tools.overlaid(&recipe.tools),
            recipe_tools: recipe.tools,
            output_names: recipe.output_names,
            names: recipe.names,
            inputs: recipe.input,
            sources,
            recipe_text: Some(std::fs::read_to_string(path)?),
        })
    } else {
        let output = args
            .output
            .clone()
            .context("--output DIR is needed with files and folders (or give a recipe)")?;
        let profile = args.profile.as_deref().or(queue.profile.as_deref());
        let settings = env
            .config
            .settings(profile, None)
            .map_err(anyhow::Error::msg)?;
        let first = args.inputs[0]
            .canonicalize()
            .with_context(|| format!("{}", args.inputs[0].display()))?;
        let sources = xdis_pipeline::sources::sources(&args.inputs)?;
        // The series' name from the files' scene names, else the first input's name.
        let scene = sources.first().and_then(|source| name_from(source));
        let name = args.name.clone().or(scene).unwrap_or_else(|| {
            let n = if first.is_dir() {
                first.file_name()
            } else {
                first.file_stem()
            };
            n.map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| "untitled".into())
        });
        Ok(Title {
            name,
            output: std::path::absolute(&output)?,
            settings,
            tools: env.config.tools.clone(),
            recipe_tools: Tools::default(),
            output_names: BTreeMap::new(),
            names: BTreeMap::new(),
            inputs: args.inputs.clone(),
            sources,
            recipe_text: None,
        })
    }
}

/// Each source file with its plan or the reason it was refused.
pub(crate) type Plans = Vec<(PathBuf, Result<Planned, PlanError>)>;

/// Every file's plan, probing four at a time.
pub(crate) fn plan_all(env: &Env, title: &Title) -> Result<(ResolvedTools, Plans)> {
    let tools = ResolvedTools::resolve(&title.tools);
    let version = tools.ffmpeg_version().context("FFmpeg is needed to plan")?;
    let cache = env.cache().map(|c| c.join("probes"));
    let unknown: Vec<&String> = title
        .output_names
        .keys()
        .filter(|k| {
            !title.sources.iter().any(|s| {
                s.file_name()
                    .is_some_and(|n| n.to_string_lossy() == k.as_str())
            })
        })
        .collect();
    if let Some(k) = unknown.first() {
        bail!("output_names names {k:?}, which is not one of the title's files");
    }
    let known = |end: &String| title.sources.iter().any(|s| s.ends_with(end));
    if let Some(end) = title.names.keys().find(|end| !known(end)) {
        eprintln!("xdis2: note: [names] has {end:?}, which is not one of the title's files");
    }
    let plan = TitlePlan {
        title: &title.name,
        output_dir: &title.output,
        settings: &title.settings,
        output_names: &title.output_names,
        names: &title.names,
        ffmpeg_version: &version,
        probe_cache: cache.as_deref(),
        tools: &title.recipe_tools,
    };
    let mut results = Vec::new();
    for batch in title.sources.chunks(4) {
        let done: Vec<_> = std::thread::scope(|s| {
            let handles: Vec<_> = batch
                .iter()
                .map(|src| s.spawn(|| plan_file(&tools, src, &plan)))
                .collect();
            handles
                .into_iter()
                .map(|h| h.join().expect("planning does not panic"))
                .collect()
        });
        results.extend(batch.iter().cloned().zip(done));
    }
    Ok((tools, results))
}

/// One line about what will be made.
pub(crate) fn describe(p: &Planned) -> String {
    let d = &p.spec.decision;
    let mut parts = vec![format!(
        "{}{} → {}p{:.2}{}",
        d.height,
        if d.field_order == "progressive" || d.field_order == "unknown" {
            "p"
        } else {
            "i"
        },
        d.shown_height(p.spec.settings.video.height),
        d.rate.as_f64(),
        if d.qtgmc { " QTGMC" } else { "" }
    )];
    if let Some(hdr) = &d.hdr {
        parts[0].push(' ');
        parts[0].push_str(hdr.name());
    }
    if let Some(dovi) = &d.dovi {
        parts.push(format!(
            "Dolby Vision {}.{} to {}",
            dovi.profile,
            dovi.compat,
            dovi.made()
        ));
    }
    if let Some(crop) = &d.crop {
        parts.push(format!(
            "cropped to {}x{} from {}x{}",
            crop.width, crop.height, d.width, d.height
        ));
    }
    if p.spec.picture() != d.part() {
        let (width, height) = p.spec.picture();
        parts.push(format!("scaled to {width}x{height}"));
    }
    if let Some(script) = &p.spec.settings.video.script {
        parts.push(format!("filtered by {script}"));
    }
    if p.spec.settings.video.denoise != xdis_core::settings::Denoise::None {
        parts.push("denoised".into());
    }
    parts.extend(p.note.clone());
    for dropped in &d.dropped {
        parts.push(format!("drops {dropped}"));
    }
    parts.push(format!(
        "{} chunk{}",
        d.chunks.len(),
        if d.chunks.len() == 1 { "" } else { "s" }
    ));
    let audio: Vec<String> = d
        .audio
        .iter()
        .map(|a| match a.action {
            AudioAction::Copy => format!("copy {}", a.codec),
            AudioAction::Opus { kbps, .. } => format!(
                "Opus {kbps}k {}",
                xdis_core::naming::channels_label(a.channels)
            ),
        })
        .collect();
    parts.push(if audio.is_empty() {
        "no audio".into()
    } else {
        audio.join(" + ")
    });
    let subs: Vec<String> = d
        .subtitles
        .iter()
        .map(|s| match &s.action {
            SubAction::Copy => format!("copy {}", s.codec.trim_start_matches("hdmv_")),
            SubAction::Ocr { language } => format!("OCR {language}"),
        } + if s.is_styled() { " to ASS" } else { "" })
        .collect();
    if !subs.is_empty() {
        parts.push(subs.join(" + "));
    }
    parts.join(", ")
}

fn name_of(p: &Path) -> String {
    p.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// Says which of the given files, folders and recipes do not exist.
fn missing(args: &TitleArgs) -> bool {
    let missing = args.inputs.iter().filter(|path| {
        std::fs::metadata(path).is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound)
    });
    missing
        .map(|path| eprintln!("xdis2: {}: not found", path.display()))
        .count()
        > 0
}

pub(crate) fn plan(env: &Env, args: &TitleArgs, estimate: bool) -> Result<i32> {
    if missing(args) {
        return Ok(exit::NO_INPUT);
    }
    let titles = resolve_titles(env, args)?;
    if titles.iter().all(|title| title.sources.is_empty()) {
        eprintln!("xdis2: no video files found");
        return Ok(exit::NO_INPUT);
    }
    let mut refused = 0;
    let mut wanted = Vec::new();
    for title in titles {
        if title.sources.is_empty() {
            eprintln!("xdis2: {}: no video files found", title.name);
            refused += 1;
            continue;
        }
        let (_, results) = plan_all(env, &title)?;
        refused += print_plan(args, &title, &results);
        let planned = results
            .iter()
            .filter_map(|(_, result)| result.as_ref().ok());
        let files: Vec<_> = planned.clone().collect();
        if estimate && !files.is_empty() {
            print_estimate(env, args, &title, &files)?;
        }
        let planned = planned.filter(|p| !p.spec.output.exists());
        for warning in crate::readers::warnings(&title.tools, planned.clone().map(|p| &p.spec)) {
            eprintln!("xdis2: {warning}");
        }
        wanted.extend(planned.map(need));
    }
    for warning in crate::space::warnings(env, &args.queue, &wanted) {
        eprintln!("xdis2: {warning}");
    }
    Ok(if refused > 0 { exit::PARTIAL } else { exit::OK })
}

/// What the title will come to, from samples of a few files.
fn print_estimate(env: &Env, args: &TitleArgs, title: &Title, files: &[&Planned]) -> Result<()> {
    let mut bench = Bench::new(env, &title.name, &title.tools, &title.recipe_tools)?;
    let contents = bench::contents(bench.tools(), files)?;
    bench::spread(&mut bench, files)?;
    let row = bench
        .encode(std::slice::from_ref(&title.settings))?
        .remove(0);
    let all = bench::expect(&contents, &row)?;
    if args.json {
        let line = serde_json::json!({"title": title.name, "files": files.len(),
            "expected_bytes": all.bytes, "margin_bytes": all.margin, "vmaf": bench::mean_vmaf(&row)});
        println!("{line}");
        return Ok(());
    }
    let n = files.len() as u64;
    println!(
        "  expected: {} together, {} a file{}",
        crate::compare::size_text(&all),
        x_term::fmt::size(all.bytes / n),
        if all.more_sound {
            ", and the copied sound on top"
        } else {
            ""
        }
    );
    Ok(())
}

/// The title's CRF from `--vmaf`. Files of a title that are there already had one, and the others
/// get the same.
fn aim(env: &Env, title: &Title, results: &Plans, aim: &AimArgs, target: f64) -> Result<u8> {
    let files: Vec<_> = results
        .iter()
        .filter_map(|(_, result)| result.as_ref().ok())
        .collect();
    let known = env.store()?.jobs(None)?.into_iter().rev().find(|job| {
        job.state != xdis_core::JobState::Withdrawn
            && files.iter().any(|p| p.spec.output == job.spec.output)
    });
    if let Some(job) = known {
        let crf = job.spec.settings.video.crf;
        eprintln!(
            "xdis2: {}: CRF {crf}, as job {} of this title has",
            title.name, job.id
        );
        return Ok(crf);
    }
    let limit = aim.max_size;
    let mut bench = Bench::new(env, &title.name, &title.tools, &title.recipe_tools)?;
    let found = bench::aim(&mut bench, &title.settings, &files, target, limit)?;
    eprintln!(
        "xdis2: {}: CRF {}, VMAF {:.1}, about {} together",
        title.name,
        found.crf,
        found.vmaf,
        crate::compare::size_text(&found.expected)
    );
    if found.limited {
        eprintln!("xdis2: VMAF {target} would make a file larger than --max-size");
    }
    Ok(found.crf)
}

fn need(planned: &Planned) -> crate::space::Wanted {
    crate::space::Wanted {
        source: planned.spec.source_id.size,
        output: planned.spec.output.clone(),
    }
}

fn print_plan(args: &TitleArgs, title: &Title, results: &Plans) -> usize {
    let mut refused = 0;
    if !args.json {
        println!("{}  →  {}", title.name, title.output.display());
    }
    for (src, r) in results {
        match r {
            Ok(p) if args.json => println!(
                "{}",
                serde_json::json!({"source": src, "output": p.spec.output, "identity": p.identity, "spec": p.spec})
            ),
            Ok(p) => {
                let exists = if p.spec.output.exists() {
                    "  (exists)"
                } else {
                    ""
                };
                println!(
                    "  {}\n    → {}{exists}\n      {}",
                    name_of(src),
                    name_of(&p.spec.output),
                    describe(p)
                );
            }
            Err(e) => {
                refused += 1;
                if args.json {
                    println!(
                        "{}",
                        serde_json::json!({"source": src, "refused": e.to_string()})
                    );
                } else {
                    println!("  {}\n    refused: {e}", name_of(src));
                }
            }
        }
    }
    refused
}

pub(crate) fn add(
    env: &Env,
    args: &TitleArgs,
    replace: &ReplaceArgs,
    wanted: &AimArgs,
    submit: Option<&crate::queue::AddArgs>,
) -> Result<i32> {
    if missing(args) {
        return Ok(exit::NO_INPUT);
    }
    let titles = resolve_titles(env, args)?;
    Ok(
        match add_titles(env, args, replace, wanted, submit, titles)? {
            Ok(0) => exit::OK,
            Ok(_) => exit::PARTIAL,
            Err(refused) => {
                for reason in &refused.reasons {
                    eprintln!("xdis2: {reason}");
                }
                match refused.code {
                    exit::DATA_ERR => {
                        eprintln!("xdis2: nothing was added; fix these, or leave the files out");
                    }
                    exit::REFUSED => eprintln!("xdis2: nothing was added"),
                    _ => {}
                }
                refused.code
            }
        },
    )
}

/// Adds all files of the titles, or none. Says how many failed before and are not queued.
pub(crate) fn add_titles(
    env: &Env,
    args: &TitleArgs,
    replace: &ReplaceArgs,
    wanted: &AimArgs,
    submit: Option<&crate::queue::AddArgs>,
    given: Vec<Title>,
) -> Result<std::result::Result<usize, Refused>> {
    let refuse = |code, reason: String| {
        Ok(Err(Refused {
            code,
            reasons: vec![reason],
        }))
    };
    let keep = replace
        .keep_old
        .as_deref()
        .map(std::path::absolute)
        .transpose()?;
    let mut titles = Vec::new();
    let mut problems = Vec::new();
    let mut outputs = BTreeSet::new();
    for mut title in given {
        if title.sources.is_empty() {
            let reason = format!("{}: no video files found", title.name);
            return refuse(exit::NO_INPUT, reason);
        }
        let (tools, mut results) = plan_all(env, &title)?;
        // With a file that is refused, nothing is added.
        if let Some(target) = wanted.vmaf
            && results.iter().all(|(_, result)| result.is_ok())
        {
            title.settings.video.crf = aim(env, &title, &results, wanted, target)?;
            results = plan_all(env, &title)?.1;
        }
        let mut planned = Vec::new();
        for (src, r) in results {
            match r {
                Ok(p) if !outputs.insert(p.spec.output.clone()) => problems.push(format!(
                    "{}: another planned file publishes to {}",
                    name_of(&src),
                    p.spec.output.display()
                )),
                Ok(p) => planned.push(p),
                Err(e) => problems.push(format!("{}: {e}", name_of(&src))),
            }
        }
        titles.push((title, tools, planned));
    }
    if !problems.is_empty() {
        return Ok(Err(Refused {
            code: exit::DATA_ERR,
            reasons: problems,
        }));
    }
    let mut store = env.store()?;
    let jobs = store.jobs(None)?;
    let mut legacy = None;
    let mut ready = Vec::new();
    // Verify output ownership and receipts before enrolling any jobs in xq.
    for (title, tools, mut planned) in titles {
        let mut earlier = Vec::with_capacity(planned.len());
        for p in &mut planned {
            let same = jobs.iter().find(|job| job.identity == p.identity);
            if let Some(same) = same
                && store.replaced(same.id)?.is_some()
            {
                // Added before, and the old file is still there.
                earlier.push(Earlier::Nothing);
                continue;
            }
            let owner = jobs.iter().find(|job| {
                job.spec.output == p.spec.output && job.state != xdis_core::JobState::Withdrawn
            });
            let other = owner.filter(|job| job.identity != p.identity);
            if let Some(other) = other.filter(|_| replace.replace) {
                match old_file(&store, other, keep.as_deref())? {
                    Ok(old) => {
                        p.spec.reuse = reuse(other, p);
                        earlier.push(Earlier::Replaced(old));
                    }
                    Err(why) => return refuse(exit::REFUSED, why),
                }
                continue;
            }
            if let Some(owner) = other {
                let reason = format!(
                    "job {} already publishes to {}. With --replace, a published file is encoded \
                     again",
                    owner.id,
                    p.spec.output.display()
                );
                return refuse(exit::REFUSED, reason);
            }
            let meta = match std::fs::symlink_metadata(&p.spec.output) {
                Ok(meta) => meta,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    earlier.push(Earlier::Nothing);
                    continue;
                }
                Err(error) => return Err(error.into()),
            };
            let receipt = owner
                .filter(|j| j.state == xdis_core::JobState::Published)
                .map(|j| store.receipt(j.id))
                .transpose()?
                .flatten();
            if meta.is_file() {
                if let Some(receipt) = receipt {
                    if receipt == xdis_pipeline::files::hash_file(&p.spec.output)? {
                        earlier.push(Earlier::Nothing);
                        continue;
                    }
                } else if let Some(publication) = legacy
                    .get_or_insert_with(crate::legacy::Receipts::load)
                    .find(&p.spec, &tools)?
                {
                    earlier.push(Earlier::Legacy(publication));
                    continue;
                }
            }
            let reason = format!(
                "{} already exists without a matching publication receipt",
                p.spec.output.display()
            );
            return refuse(exit::REFUSED, reason);
        }
        ready.push((title, planned, earlier));
    }
    store.ensure_queue(&args.queue, &env.config.queue(&args.queue))?;
    let files = ready
        .iter()
        .flat_map(|(_, planned, earlier)| planned.iter().zip(earlier));
    let wanted: Vec<_> = files
        .filter(|(p, earlier)| match earlier {
            Earlier::Nothing => !p.spec.output.exists(),
            Earlier::Legacy(_) => false,
            Earlier::Replaced(_) => true,
        })
        .map(|(p, _)| need(p))
        .collect();
    for warning in crate::space::warnings(env, &args.queue, &wanted) {
        eprintln!("xdis2: {warning}");
    }
    for (title, planned, _) in &ready {
        let new = planned.iter().filter(|p| !p.spec.output.exists());
        for warning in crate::readers::warnings(&title.tools, new.map(|p| &p.spec)) {
            eprintln!("xdis2: {warning}");
        }
    }
    let mut failed = 0;
    for (title, planned, earlier) in ready {
        let about = (title.name.as_str(), title.recipe_text.as_deref());
        failed += submit_title(env, args, submit, &mut store, about, &planned, &earlier)?;
    }
    Ok(Ok(failed))
}

/// What there is of a file before it is added.
pub(crate) enum Earlier {
    Nothing,
    Legacy(LegacyPublication),
    Replaced(Replaced),
}

impl Earlier {
    fn publication(&self) -> Option<&LegacyPublication> {
        match self {
            Self::Legacy(publication) => Some(publication),
            _ => None,
        }
    }

    fn replaced(&self) -> Option<&Replaced> {
        match self {
            Self::Replaced(old) => Some(old),
            _ => None,
        }
    }
}

/// The streams of `old`'s file that the new one would have too.
fn reuse(old: &JobRow, new: &Planned) -> Option<Reuse> {
    let (before, now) = (&old.spec, &new.spec);
    (old.video_key == new.video_key
        && before.settings.video.settings_tag == now.settings.video.settings_tag)
        .then(|| Reuse {
            file: before.output.clone(),
            audio: before.settings.audio == now.settings.audio
                && before.decision.audio == now.decision.audio,
            same_text: false,
        })
}

/// The published file of `job`, or why it cannot be replaced.
pub(crate) fn old_file(
    store: &Store,
    job: &JobRow,
    keep: Option<&Path>,
) -> Result<Result<Replaced, String>> {
    let output = &job.spec.output;
    if let Some(other) = store.replacement(job.id)? {
        return Ok(Err(format!(
            "job {other} already replaces {}",
            output.display()
        )));
    }
    let Some((size, xxh3)) = store.receipt(job.id)? else {
        return Ok(Err(format!(
            "job {} has not published {} yet",
            job.id,
            output.display()
        )));
    };
    let old = Replaced {
        job: job.id,
        size,
        xxh3,
        keep: keep.map(Path::to_owned),
    };
    Ok(match xdis_fleet::replace::check(output, &old, &|| true) {
        Ok(_) => Ok(old),
        Err(error) => Err(format!("{}: {error:#}", output.display())),
    })
}

/// Adds the files, and returns how many of them failed before and are not queued.
pub(crate) fn submit_title(
    env: &Env,
    args: &TitleArgs,
    submit: Option<&crate::queue::AddArgs>,
    store: &mut Store,
    (name, recipe): (&str, Option<&str>),
    planned: &[Planned],
    earlier: &[Earlier],
) -> Result<usize> {
    let batch = submit
        .map(|options| crate::queue::Submission::new(env, options, store))
        .transpose()?;
    let mut encoded = None;
    let mut request = |jobs: &[(usize, i64)]| {
        let request = batch
            .as_ref()
            .expect("the batch is reserved")
            .request(name, planned, jobs)?;
        encoded = Some(request.clone());
        Ok(request)
    };
    let added = store.add_title_jobs(
        name,
        &args.queue,
        recipe,
        planned
            .iter()
            .zip(earlier)
            .map(|(p, earlier)| xdis_store::NewFile {
                spec: &p.spec,
                identity: &p.identity,
                video_key: &p.video_key,
                publication: earlier.publication(),
                replace: earlier.replaced(),
            }),
        batch.as_ref().map(|b| {
            (
                b.key.as_str(),
                &mut request as xdis_store::SubmissionBuilder<'_>,
            )
        }),
    )?;
    if let (Some(batch), Some(request)) = (batch, encoded) {
        batch.deliver(store, &request)?;
    }
    let new = added
        .iter()
        .zip(earlier)
        .filter(|(a, e)| matches!(a, xdis_store::Added::New(_)) && e.publication().is_none())
        .count();
    for ((a, p), earlier) in added.iter().zip(planned).zip(earlier) {
        let note = if let Some(old) = earlier.replaced() {
            &format!("  (replaces job {})", old.job)
        } else if earlier.publication().is_some() {
            "  (imported legacy publication)"
        } else if matches!(a, xdis_store::Added::Existing(_)) {
            "  (already added)"
        } else {
            ""
        };
        let job = store.job(a.id())?;
        if args.json {
            println!(
                "{}",
                serde_json::json!({"id": job.id, "xq_id": job.xq_id, "state": job.state,
                    "output": xdis_core::path_serde::PathBytes(&job.spec.output)})
            );
        } else if std::io::IsTerminal::is_terminal(&std::io::stdout()) {
            let xq = job
                .xq_id
                .map_or_else(String::new, |id| format!("  xq {id}"));
            println!(
                "{:>5}{xq}  {:>3} chunks  {}{note}",
                job.id,
                p.spec.decision.chunks.len(),
                name_of(&p.spec.output)
            );
        } else {
            println!("{:>5}  {}{note}", job.id, name_of(&p.spec.output));
        }
    }
    let imported = earlier.iter().filter(|e| e.publication().is_some()).count();
    if imported > 0 {
        eprintln!(
            "xdis2: {imported} legacy publication{} imported",
            if imported == 1 { "" } else { "s" }
        );
    }
    eprintln!(
        "xdis2: {new} job{} added to queue {}",
        if new == 1 { "" } else { "s" },
        args.queue
    );
    if submit.is_none() {
        return Ok(0);
    }
    let mut failed = Vec::new();
    for old in &added {
        if matches!(old, xdis_store::Added::Existing(_))
            && store.job(old.id())?.state == xdis_core::JobState::Failed
        {
            failed.push(old.id());
        }
    }
    if !failed.is_empty() {
        // One that is tried again keeps this state until its turn comes.
        let queued = crate::queue::in_xq(store).unwrap_or_default();
        failed.retain(|id| queued.iter().all(|(queued, _)| queued.job != *id));
    }
    for id in &failed {
        eprintln!(
            "xdis2: job {id} failed before and was not queued again; to go on with it: xdis2 job retry {id}"
        );
    }
    Ok(failed.len())
}
