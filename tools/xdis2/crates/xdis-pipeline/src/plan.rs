//! One source file to a frozen spec (plan.md G1.3, G1.4): probe, decide, name.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use xdis_core::naming::{SceneName, Template, channels_label, check_output_name, given};
use xdis_core::{Refusal, Settings, Spec, decide::decide};

use crate::probe::{probe_source, source_id};
use crate::tools::{ResolvedTools, ToolError};

#[derive(Debug, thiserror::Error)]
pub enum PlanError {
    #[error("{0}")]
    Io(String),
    #[error(transparent)]
    Tool(#[from] ToolError),
    #[error(transparent)]
    Refused(#[from] Refusal),
    #[error("{0}")]
    Name(String),
    #[error("{0}")]
    Script(String),
}

/// What a title gives each of its files.
pub struct TitlePlan<'a> {
    pub title: &'a str,
    pub output_dir: &'a Path,
    pub settings: &'a Settings,
    /// Exact output names by source file name.
    pub output_names: &'a BTreeMap<String, String>,
    /// Names in the place of the files' own.
    pub names: &'a BTreeMap<String, String>,
    pub ffmpeg_version: &'a str,
    pub probe_cache: Option<&'a Path>,
    /// The title's own `[tools]`, kept with each job.
    pub tools: &'a xdis_core::Tools,
}

#[derive(Clone, Debug)]
pub struct Planned {
    pub spec: Spec,
    pub identity: String,
    pub video_key: String,
    /// What the owner should know of the choice.
    pub note: Option<String>,
}

fn utf8(p: &Path, what: &str) -> Result<(), PlanError> {
    p.to_str()
        .map(|_| ())
        .ok_or_else(|| PlanError::Io(format!("{what} path is not UTF-8: {}", p.display())))
}

/// The output file name for `source`.
pub fn output_name(
    source: &Path,
    settings: &Settings,
    decision: &xdis_core::Decision,
    output_names: &BTreeMap<String, String>,
    names: &BTreeMap<String, String>,
) -> Result<String, String> {
    let file = source
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or("the source has no file name")?;
    let own = source.file_stem().and_then(|n| n.to_str()).unwrap_or(file);
    let stem = given(names, source).unwrap_or(own);
    let name = if let Some(n) = output_names.get(file) {
        n.clone()
    } else if let Some(t) = &settings.output_name {
        let scene = SceneName::parse(stem);
        let mut values = BTreeMap::new();
        values.insert("stem", stem.to_string());
        values.insert(
            "height",
            decision.shown_height(settings.video.height).to_string(),
        );
        if let Some(c) = decision.channels() {
            values.insert("channels", channels_label(c));
        }
        for (k, v) in [("title", scene.title), ("episode_name", scene.episode_name)] {
            if let Some(v) = v {
                values.insert(k, v);
            }
        }
        for (k, v) in [("season", scene.season), ("episode", scene.episode)] {
            if let Some(v) = v {
                values.insert(k, v.to_string());
            }
        }
        Template::parse(t)?.fill(&values)?
    } else {
        format!("{stem}.av1.mkv")
    };
    check_output_name(&name)?;
    Ok(name)
}

pub fn plan_file(
    tools: &ResolvedTools,
    source: &Path,
    t: &TitlePlan,
) -> Result<Planned, PlanError> {
    let source = source
        .canonicalize()
        .map_err(|e| PlanError::Io(format!("{}: {e}", source.display())))?;
    utf8(&source, "source")?;
    utf8(t.output_dir, "output")?;
    // Another process publishes the file, from another folder.
    if !t.output_dir.is_absolute() {
        return Err(PlanError::Io(format!(
            "the output folder must be an absolute path, not {}",
            t.output_dir.display()
        )));
    }
    let meta = std::fs::metadata(&source)
        .map_err(|e| PlanError::Io(format!("{}: {e}", source.display())))?;
    if !meta.is_file() {
        return Err(PlanError::Io(format!("{} is not a file", source.display())));
    }
    let id = source_id(&meta);
    let (probe, timing) = probe_source(tools, t.probe_cache, &source, id)?;
    let mut decision = decide(&probe, timing.frames, t.settings)?;
    decision.assume_rate = timing.assume_rate;
    let mut note = None;
    if t.settings.video.crop == xdis_core::settings::BlackBars::Auto {
        let subtitles = probe.of("subtitle");
        let looks: Vec<_> = subtitles
            .into_iter()
            .map(xdis_core::decide::sub_look)
            .collect();
        note = crate::crop::apply(tools, t.probe_cache, &source, id, &mut decision, &looks)?;
    }
    if let Some(path) = &t.settings.video.script {
        let source = probe
            .streams
            .iter()
            .find(|s| s.index == decision.video_index);
        let ten_bits =
            decision.qtgmc || source.is_some_and(|s| s.pix_fmt.as_deref() == Some("yuv420p10le"));
        let script =
            crate::script::read(tools, path, &decision, ten_bits).map_err(PlanError::Script)?;
        decision.script = Some(script);
    }
    let sample = crate::files::source_sample(&source)
        .map_err(|error| PlanError::Io(format!("{}: {error}", source.display())))?;
    let current = std::fs::metadata(&source)
        .map_err(|error| PlanError::Io(format!("{}: {error}", source.display())))?;
    if source_id(&current) != id {
        return Err(PlanError::Io(format!(
            "{} changed while it was being planned",
            source.display()
        )));
    }
    let name = output_name(&source, t.settings, &decision, t.output_names, t.names)
        .map_err(PlanError::Name)?;
    let output: PathBuf = t.output_dir.join(name);
    if output == source {
        return Err(PlanError::Name(
            "the output would replace the source".into(),
        ));
    }
    let spec = Spec {
        title: t.title.to_string(),
        source,
        source_id: id,
        source_sample: Some(sample),
        reuse: None,
        output,
        settings: t.settings.clone(),
        decision,
        ffmpeg_version: t.ffmpeg_version.to_string(),
        tools: t.tools.clone(),
    };
    let salt = crate::salt();
    Ok(Planned {
        identity: spec.identity(&salt),
        video_key: spec.video_key(&salt),
        note,
        spec,
    })
}
