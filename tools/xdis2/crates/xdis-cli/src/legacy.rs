//! Recognize publications made by the legacy recipe runner during cutover.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use xdis_core::{Deinterlace, Settings, Spec};
use xdis_pipeline::{ResolvedTools, check, files, probe};
use xdis_store::LegacyPublication;

const LEGACY_FRAMES: &str = include_str!("../../../../xdis/crates/xdis/src/video/frames.vpy");
const LEGACY_WORKER: &str = include_str!("../../../../xdis/crates/xdis/src/video/worker.py");

pub(crate) struct Receipts(Vec<Value>);

impl Receipts {
    pub fn load() -> Self {
        let records = x_config::Dirs::new()
            .and_then(|dirs| fs::read_dir(dirs.state("xdis").join("queue")).ok())
            .into_iter()
            .flatten()
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| path.extension().is_some_and(|ext| ext == "json"))
            .filter_map(|path| serde_json::from_slice(&fs::read(path).ok()?).ok())
            .collect();
        Self(records)
    }

    pub fn find(&self, spec: &Spec, tools: &ResolvedTools) -> Result<Option<LegacyPublication>> {
        let output = fs::symlink_metadata(&spec.output)?;
        if !output.is_file() {
            return Ok(None);
        }
        let receipt = self
            .0
            .iter()
            .find_map(|snapshot| find_receipt(snapshot, spec, output.len()));
        let Some(receipt) = receipt else {
            return Ok(None);
        };
        let saved = probe::source_id(&output);
        let source = probe::probe(tools, &spec.source, false)?;
        let media = probe::probe(tools, &spec.output, true)?;
        check::check_mux(spec, &media, &source)
            .map_err(anyhow::Error::msg)
            .with_context(|| format!("check legacy output {}", spec.output.display()))?;
        let (size, xxh3) = files::hash_file(&spec.output)?;
        let current = fs::symlink_metadata(&spec.output)?;
        ensure!(
            current.is_file() && probe::source_id(&current) == saved && size == saved.size,
            "legacy output changed while checking {}",
            spec.output.display()
        );
        ensure!(
            probe::source_id(&fs::metadata(&spec.source)?) == spec.source_id,
            "source changed while checking legacy output {}",
            spec.source.display()
        );
        Ok(Some(LegacyPublication {
            size,
            xxh3,
            published_ms: probe::source_id(&fs::metadata(&receipt)?).mtime_ns / 1_000_000,
            receipt,
        }))
    }
}

fn find_receipt(snapshot: &Value, spec: &Spec, size: u64) -> Option<PathBuf> {
    let recipe = snapshot.as_object()?.clone();
    let output = Path::new(recipe.get("output")?.as_str()?);
    let source = spec.source.to_str()?;
    if output.canonicalize().ok()? != spec.output.parent()?.canonicalize().ok()? {
        return None;
    }
    let inputs = recipe.get("input")?.as_array()?;
    if !inputs
        .iter()
        .filter_map(Value::as_str)
        .filter_map(|path| Path::new(path).canonicalize().ok())
        .any(|path| spec.source.starts_with(path))
    {
        return None;
    }
    let default_name = format!("{}.av1.mkv", spec.source.file_stem()?.to_str()?);
    let name = recipe
        .get("output_names")
        .and_then(|names| names.get(spec.source.file_name()?.to_str()?))
        .and_then(Value::as_str)
        .unwrap_or(&default_name);
    let requested = spec.output.file_name()?.to_str()?;
    if requested != name && requested != default_name {
        return None;
    }
    let mut legacy: Settings = serde_json::from_value(json!({
        "video": recipe.get("video")?, "audio": recipe.get("audio")?,
        "subtitles": recipe.get("subtitles")?,
    }))
    .ok()?;
    let deinterlace = if spec.decision.qtgmc {
        Deinterlace::Qtgmc
    } else {
        Deinterlace::None
    };
    if legacy.video.deinterlace == Deinterlace::Auto {
        legacy.video.deinterlace = deinterlace;
    }
    let mut settings = spec.settings.clone();
    settings.output_name = None;
    settings.video.deinterlace = deinterlace;
    if legacy != settings {
        return None;
    }
    let runtime = recipe.get("tools")?.get("qtgmc_runtime")?.as_str()?;
    let identity = python_json(&json!([
        source,
        output.to_str()?,
        spec.source_id.size,
        spec.source_id.mtime_ns,
        spec.source_id.ino,
        legacy.video,
        runtime,
        spec.ffmpeg_version,
    ]))?;
    let mut hash = Sha256::new();
    hash.update(identity);
    hash.update(LEGACY_FRAMES);
    hash.update(LEGACY_WORKER);
    let key = format!("{:x}", hash.finalize());
    let path = output
        .join(".xdis/video")
        .join(&key[..32])
        .join("published.json");
    if !fs::symlink_metadata(&path).ok()?.is_file() {
        return None;
    }
    let (recipe_id, recorded_size): (String, u64) =
        serde_json::from_slice(&fs::read(&path).ok()?).ok()?;
    if size != recorded_size {
        return None;
    }
    recipe_ids(recipe)?.contains(&recipe_id).then_some(path)
}

/// Every name the legacy runner gives this recipe in its receipts. Naming, scratch and lookahead
/// do not change the output media, but older runners kept the buffer size.
pub(crate) fn recipe_ids(mut recipe: serde_json::Map<String, Value>) -> Option<Vec<String>> {
    for field in ["mux", "output_names", "buffer_episodes", "index"] {
        recipe.remove(field);
    }
    [None, Some(1), Some(2)]
        .into_iter()
        .map(|buffer| {
            if let Some(buffer) = buffer {
                recipe.insert("buffer_episodes".into(), json!(buffer));
            }
            let hash = Sha256::digest(python_json(&Value::Object(recipe.clone()))?);
            Some(format!("{hash:x}"))
        })
        .collect()
}

// Legacy hashes Python json.dumps(sort_keys=True), including its separators and ASCII escapes.
fn python_json(value: &Value) -> Option<String> {
    match value {
        Value::String(text) => {
            let mut ascii = String::new();
            for unit in serde_json::to_string(text).ok()?.encode_utf16() {
                if unit < 127 {
                    ascii.push(char::from_u32(u32::from(unit))?);
                } else {
                    use std::fmt::Write;
                    write!(ascii, "\\u{unit:04x}").ok()?;
                }
            }
            Some(ascii)
        }
        Value::Array(values) => {
            let entries = values.iter().map(python_json).collect::<Option<Vec<_>>>()?;
            Some(format!("[{}]", entries.join(", ")))
        }
        Value::Object(values) => {
            let sorted: BTreeMap<_, _> = values.iter().collect();
            let entries = sorted
                .into_iter()
                .map(|(key, value)| {
                    Some(format!(
                        "{}: {}",
                        python_json(&json!(key))?,
                        python_json(value)?
                    ))
                })
                .collect::<Option<Vec<_>>>()?;
            Some(format!("{{{}}}", entries.join(", ")))
        }
        // Resolved legacy recipe snapshots use only integers.
        Value::Number(number) if number.is_f64() => None,
        other => Some(other.to_string()),
    }
}
