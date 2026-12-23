//! Move a title from the legacy Python runner to the fleet (tools/xdis2/docs/migrate-python-runner.md).
//!
//! The runner's `job.json` becomes a recipe of the episodes it has not published. Its receipts say
//! which are finished, so no media is read and nothing is encoded twice.

use std::collections::BTreeSet;
use std::fmt::Write;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail, ensure};
use serde_json::{Map, Value};
use x_term::exit;
use xdis_core::Recipe;

#[derive(Debug, clap::Args)]
pub(crate) struct Args {
    /// The runner's resolved recipe, beside its runner.py
    #[arg(value_name = "JOB.JSON")]
    job: PathBuf,
    /// Write the recipe here instead of to stdout. An existing file is not replaced
    #[arg(short, long, value_name = "FILE")]
    output: Option<PathBuf>,
}

pub(crate) fn run(args: &Args) -> Result<i32> {
    let text = fs::read(&args.job).with_context(|| format!("read {}", args.job.display()))?;
    let job: Map<String, Value> = serde_json::from_slice(&text)
        .with_context(|| format!("{} is not a resolved recipe", args.job.display()))?;
    let migration = migrate(&job)?;
    eprintln!(
        "xdis2: {} published, {} to encode",
        migration.published, migration.remaining
    );
    eprint!("{}", migration.advice);
    if migration.remaining == 0 {
        return Ok(exit::OK);
    }
    match &args.output {
        None => print!("{}", migration.recipe),
        Some(path) => {
            use std::io::Write;
            let mut file =
                fs::File::create_new(path).with_context(|| format!("create {}", path.display()))?;
            file.write_all(migration.recipe.as_bytes())?;
            file.sync_all()?;
            eprintln!("xdis2: wrote {}", path.display());
        }
    }
    Ok(exit::OK)
}

struct Migration {
    recipe: String,
    published: usize,
    remaining: usize,
    /// What the recipe cannot hold: the host and queue settings.
    advice: String,
}

fn migrate(job: &Map<String, Value>) -> Result<Migration> {
    let text = |key: &str| -> Result<&str> {
        job.get(key)
            .and_then(Value::as_str)
            .with_context(|| format!("the job has no {key}"))
    };
    let output = Path::new(text("output")?);
    let inputs = job
        .get("input")
        .and_then(Value::as_array)
        .context("the job has no input")?
        .iter()
        .map(|path| path.as_str().context("an input is not a path"))
        .collect::<Result<Vec<_>>>()?;
    let receipts = receipts(job, output)?;
    let names = job.get("output_names").and_then(Value::as_object);
    let mut remaining = Vec::new();
    let mut published = 0;
    for input in &inputs {
        let source = Path::new(input);
        ensure!(
            source.is_file(),
            "{input} is not a file; pass the resolved job.json, which lists every episode"
        );
        let file = source.file_name().and_then(|n| n.to_str()).unwrap_or(input);
        let stem = source.file_stem().and_then(|n| n.to_str()).unwrap_or(file);
        let name = names
            .and_then(|names| names.get(file))
            .and_then(Value::as_str)
            .map_or_else(|| format!("{stem}.av1.mkv"), str::to_owned);
        match fs::symlink_metadata(output.join(&name)) {
            Ok(meta) if meta.is_file() && receipts.contains(&meta.len()) => published += 1,
            Ok(_) => bail!(
                "{} exists, but no receipt of this job is for it",
                output.join(&name).display()
            ),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                remaining.push((*input, file, name));
            }
            Err(error) => return Err(error).with_context(|| format!("look at {name}")),
        }
    }

    let mut recipe = format!(
        "# From the legacy runner: {published} of {} episodes were already published.\n",
        inputs.len()
    );
    writeln!(recipe, "name = {}", Value::from(text("name")?))?;
    writeln!(recipe, "output = {}", Value::from(text("output")?))?;
    recipe.push_str("input = [\n");
    for (input, _, _) in &remaining {
        writeln!(recipe, "  {},", Value::from(*input))?;
    }
    recipe.push_str("]\n");
    let mut section = |name: &str, more: &[(&str, Value)]| -> Result<()> {
        writeln!(recipe, "\n[{name}]")?;
        let table = job.get(name).and_then(Value::as_object);
        let given = table.into_iter().flatten().map(|(k, v)| (k.as_str(), v));
        for (key, value) in given.chain(more.iter().map(|(k, v)| (*k, v))) {
            // Numbers, strings, booleans and lists are the same words in TOML. It has no null.
            if !value.is_null() {
                writeln!(recipe, "{key} = {value}")?;
            }
        }
        Ok(())
    };
    // The runner that has `pixel_format` (House M.D.) names its tracks, records its settings and
    // prefers text subtitles without asking. The recipe has to ask.
    let names_tracks = job
        .get("video")
        .is_some_and(|video| video.get("pixel_format").is_some());
    let ocr = job
        .get("subtitles")
        .is_some_and(|s| s.get("mode").is_some_and(|m| m == "tesseract"));
    let on = || Value::from(true);
    let (mut video, mut subtitles) = (Vec::new(), Vec::new());
    if names_tracks {
        video.push(("settings_tag", on()));
        if ocr {
            subtitles.push(("prefer_text", on()));
        }
    }
    section("video", &video)?;
    section("audio", &[])?;
    section("subtitles", &subtitles)?;
    recipe.push_str("\n[output_names]\n");
    for (_, file, name) in &remaining {
        writeln!(
            recipe,
            "{} = {}",
            Value::from(*file),
            Value::from(name.as_str())
        )?;
    }
    if names_tracks {
        recipe = recipe.replacen("\n[video]", "track_names = \"clean\"\n\n[video]", 1);
    }
    if !remaining.is_empty() {
        Recipe::parse(&recipe, "the migrated recipe", Path::new("/"))?;
    }
    Ok(Migration {
        recipe,
        published,
        remaining: remaining.len(),
        advice: advice(job),
    })
}

/// The sizes of the files that this job's receipts vouch for.
fn receipts(job: &Map<String, Value>, output: &Path) -> Result<BTreeSet<u64>> {
    let ids = crate::legacy::recipe_ids(job.clone()).context("the job cannot be hashed")?;
    let folder = output.join(".xdis/video");
    let entries = match fs::read_dir(&folder) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(BTreeSet::new()),
        Err(error) => return Err(error).with_context(|| format!("read {}", folder.display())),
    };
    let mut sizes = BTreeSet::new();
    for entry in entries {
        let Ok(text) = fs::read(entry?.path().join("published.json")) else {
            continue;
        };
        if let Ok((id, size)) = serde_json::from_slice::<(String, u64)>(&text)
            && ids.contains(&id)
        {
            sizes.insert(size);
        }
    }
    Ok(sizes)
}

fn advice(job: &Map<String, Value>) -> String {
    let mut lines = Vec::new();
    let number = |value: Option<&Value>| value.and_then(Value::as_u64);
    if let Some(buffer) = number(job.get("buffer_episodes")) {
        // The runner can have one episode muxing while the next ones encode, so each of them is
        // an open job here. An open job's waiting chunks fill slots that earlier ones leave idle.
        lines.push(format!(
            "buffer_episodes = {buffer}: [queue.NAME] open = {buffer}, prepare_ahead = 0"
        ));
    }
    if let Some(host) = job.get("mux").and_then(|mux| mux.get("worker")?.as_str()) {
        lines.push(format!("mux on {host}: [fleet] mux_host = {host:?}"));
    }
    for worker in job
        .get("workers")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        if let (Some(name), Some(slots)) = (
            worker.get("name").and_then(Value::as_str),
            number(worker.get("slots")),
        ) {
            let floor = number(worker.get("min_free_mib")).unwrap_or(0);
            lines.push(format!("{name}: {slots} slots, {floor} MiB kept free"));
        }
    }
    if let Some(path) = job
        .get("tools")
        .and_then(|tools| tools.get("tessdata")?.as_str())
    {
        lines.push(format!("OCR models: [tools] tessdata = {path:?}"));
    }
    if lines.is_empty() {
        return String::new();
    }
    format!(
        "These belong to xdis2.toml and hosts.toml, not to a recipe:\n  {}\n",
        lines.join("\n  ")
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn keeps_what_is_published_and_asks_for_the_rest() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let out = root.join("out");
        let receipt = out.join(".xdis/video/abc");
        fs::create_dir_all(&receipt).unwrap();
        let inputs: Vec<_> = (1..=2).map(|n| root.join(format!("E0{n}.mkv"))).collect();
        for input in &inputs {
            fs::write(input, "source").unwrap();
        }
        let job = json!({
            "name": "House M.D. — \"full\"", "input": inputs, "output": out, "buffer_episodes": 3,
            "output_names": {"E01.mkv": "One.mkv", "E02.mkv": "Two.mkv"},
            "video": {"deinterlace": "none", "crf": 14, "pixel_format": "yuv420p10le", "svt_av1_params": "tune=0"},
            "audio": {"mode": "opus", "tracks": null}, "subtitles": {"mode": "tesseract", "tracks": null},
            "workers": [{"name": "freya", "slots": 4, "min_free_mib": 7000}],
        });
        let job = job.as_object().unwrap();
        fs::write(out.join("One.mkv"), "encoded").unwrap();
        // Without a receipt of this very job, the file could be anyone's.
        assert!(migrate(job).is_err());
        let id = crate::legacy::recipe_ids(job.clone()).unwrap().remove(0);
        fs::write(receipt.join("published.json"), json!([id, 7]).to_string()).unwrap();
        let done = migrate(job).unwrap();
        assert_eq!((done.published, done.remaining), (1, 1));
        assert!(done.advice.contains("open = 3, prepare_ahead = 0"));
        let recipe = Recipe::parse(&done.recipe, "test", root).unwrap();
        assert_eq!(recipe.name, "House M.D. — \"full\"");
        assert_eq!(recipe.input, [root.join("E02.mkv")]);
        assert_eq!(recipe.output_names["E02.mkv"], "Two.mkv");
        assert_eq!(recipe.overrides["track_names"].as_str(), Some("clean"));
        assert_eq!(
            recipe.overrides["subtitles"]["prefer_text"].as_bool(),
            Some(true)
        );
        assert_eq!(recipe.overrides["video"]["crf"].as_integer(), Some(14));
    }
}
