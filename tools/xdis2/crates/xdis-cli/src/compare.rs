//! `xdis2 compare`: one file's samples with several settings, side by side (backlog.md G19.1).

use std::io::{BufRead, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{Context, Result, bail, ensure};
use x_term::{exit, fmt};
use xdis_core::Settings;

use crate::bench::{Bench, Expected, Tried, contents, expect, mean_vmaf};
use crate::cli::{Env, TitleArgs};
use crate::title::{plan_all, resolve_titles};

#[derive(Debug, clap::Args)]
pub(crate) struct Args {
    /// The video file to take samples from
    file: PathBuf,
    /// The qualities to try; lower is better and larger [default: the profile's, and 6 each way]
    #[arg(long, value_delimiter = ',', value_name = "N,N")]
    crf: Vec<u8>,
    /// The amounts of film grain to try [default: the profile's]
    #[arg(long, value_delimiter = ',', value_name = "N,N")]
    film_grain: Vec<u8>,
    /// The profile that everything else comes from
    #[arg(short, long)]
    profile: Option<String>,
    /// The queue, whose profile applies when none is given
    #[arg(short, long, default_value = "default")]
    queue: String,
    /// The folder for the samples to look at [default: the file's name with -compare, here]
    #[arg(short, long, value_name = "DIR")]
    output: Option<PathBuf>,
    /// The length of each sample in seconds
    #[arg(long, default_value_t = 10, value_name = "SECONDS", value_parser = clap::value_parser!(u32).range(2..=60))]
    seconds: u32,
    /// Ask which one is best, and write it into this profile of the settings file
    #[arg(long, value_name = "PROFILE")]
    save: Option<String>,
    /// One JSON object per setting
    #[arg(long, conflicts_with = "save")]
    json: bool,
}

/// More than this is a mistake, or a day's work.
const MOST: usize = 24;

struct Variant {
    crf: u8,
    grain: Option<u8>,
    settings: Settings,
}

impl Variant {
    fn name(&self) -> String {
        match self.grain {
            Some(grain) => format!("CRF {}, film grain {grain}", self.crf),
            None => format!("CRF {}", self.crf),
        }
    }
}

/// The value of `key` in SVT-AV1's `key=value:key=value`.
fn param<'a>(params: Option<&'a str>, key: &str) -> Option<&'a str> {
    let pairs = params?.split(':').filter_map(|pair| pair.split_once('='));
    pairs.rev().find(|(k, _)| *k == key).map(|(_, value)| value)
}

/// `params` with this much film grain. Settings of its own take away the encoder's keyframe every
/// ten seconds, so that is among them.
fn with_grain(params: Option<&str>, grain: u8) -> String {
    let mut kept: Vec<String> = match params {
        Some(params) => params
            .split(':')
            .filter(|pair| !pair.starts_with("film-grain="))
            .map(str::to_owned)
            .collect(),
        None => vec!["keyint=10s".into()],
    };
    kept.push(format!("film-grain={grain}"));
    kept.join(":")
}

fn variants(base: &Settings, args: &Args) -> Result<Vec<Variant>> {
    let own = base.video.crf;
    let mut crfs = if args.crf.is_empty() {
        vec![own.saturating_sub(6), own, (own + 6).min(63)]
    } else {
        args.crf.clone()
    };
    crfs.sort_unstable();
    crfs.dedup();
    let params = base.video.svt_av1_params.as_deref();
    let grains: Vec<Option<u8>> = if args.film_grain.is_empty() {
        vec![None]
    } else {
        args.film_grain.iter().copied().map(Some).collect()
    };
    let mut found = Vec::new();
    for &crf in &crfs {
        for &grain in &grains {
            ensure!(
                grain.is_none_or(|grain| grain <= 50),
                "film grain goes from 0 to 50"
            );
            let mut settings = base.clone();
            settings.video.crf = crf;
            if let Some(grain) = grain {
                settings.video.svt_av1_params = Some(with_grain(params, grain));
            }
            settings.validate().map_err(anyhow::Error::msg)?;
            found.push(Variant {
                crf,
                grain,
                settings,
            });
        }
    }
    ensure!(
        found.len() <= MOST,
        "{} settings are too many at once; {MOST} is the most",
        found.len()
    );
    Ok(found)
}

pub(crate) fn run(env: &Env, args: &Args) -> Result<i32> {
    if let Some(profile) = &args.save {
        xdis_core::config::check_name("profile", profile).map_err(anyhow::Error::msg)?;
    }
    let stem = args.file.file_stem().context("the file has no name")?;
    let output = args.output.clone().unwrap_or_else(|| {
        let mut name = stem.to_owned();
        name.push("-compare");
        PathBuf::from(name)
    });
    let output = std::path::absolute(output)?;
    if output.exists() {
        eprintln!(
            "xdis2: {} is there already; choose another folder with --output",
            output.display()
        );
        return Ok(exit::REFUSED);
    }
    let title = TitleArgs {
        inputs: vec![args.file.clone()],
        output: Some(output.clone()),
        profile: args.profile.clone(),
        name: None,
        queue: args.queue.clone(),
        json: false,
    };
    let title = resolve_titles(env, &title)?.remove(0);
    ensure!(
        title.sources.len() == 1,
        "give one video file; a season's first episode will do"
    );
    let variants = variants(&title.settings, args)?;
    let (_, mut plans) = plan_all(env, &title)?;
    let (source, plan) = plans.remove(0);
    let plan = plan.map_err(|e| anyhow::anyhow!("{}: {e}", source.display()))?;
    let decision = &plan.spec.decision;

    let mut bench = Bench::new(env, &title.name, &title.tools, &title.recipe_tools)?;
    let seconds = f64::from(args.seconds);
    eprintln!("xdis2: looking for a dark, a bright, a moving and a grainy place");
    let whole = decision.rate.seconds(decision.frames);
    let places = bench.telling(&source, whole, seconds);
    ensure!(!places.is_empty(), "no place of the file could be read");
    for (n, (kind, at)) in places.iter().enumerate() {
        eprintln!(
            "xdis2: {kind}: {}",
            xdis_pipeline::cues::stamp((at * 1000.0) as i64, '.')
        );
        bench.cut(&plan.spec, &format!("{}-{kind}", n + 1), *at, seconds)?;
    }
    let settings: Vec<_> = variants.iter().map(|v| v.settings.clone()).collect();
    let tried = bench.encode(&settings)?;
    let contents = contents(bench.tools(), &[&plan])?;
    let expected: Vec<Expected> = tried
        .iter()
        .map(|row| expect(&contents, row))
        .collect::<Result<_>>()?;

    std::fs::create_dir_all(&output)?;
    for (n, sample) in bench.samples.iter().enumerate() {
        let files: Vec<_> = variants
            .iter()
            .zip(&tried)
            .map(|(variant, row)| {
                let seconds = decision.rate.seconds(row[n].frames);
                (variant.name(), row[n].file.as_path(), seconds)
            })
            .collect();
        let to = output.join(format!("{}.mkv", sample.name));
        one_after_another(&bench, &files, &to)?;
    }

    if args.json {
        for ((variant, row), expected) in variants.iter().zip(&tried).zip(&expected) {
            println!(
                "{}",
                serde_json::json!({"crf": variant.crf, "film_grain": variant.grain,
                    "expected_bytes": expected.bytes, "margin_bytes": expected.margin,
                    "vmaf": mean_vmaf(row), "fps": fps(row)})
            );
        }
        eprintln!("xdis2: the samples are in {}", output.display());
        return Ok(exit::OK);
    }
    print_table(&variants, &tried, &expected);
    if decision.hdr.is_some() {
        println!("VMAF was not made for HDR; only compare these scores with each other.");
    }
    if variants.iter().any(|v| grain_of(&v.settings) > 0) {
        println!(
            "VMAF counts added film grain as damage, so choose the grain with your eyes, \
             and the CRF between rows of the same grain."
        );
    }
    println!(
        "To look at: {}, each with a chapter for every setting, in the order of the table.",
        output.display()
    );
    match &args.save {
        Some(profile) => save(env, args, &variants, profile),
        None => Ok(exit::OK),
    }
}

fn grain_of(settings: &Settings) -> u8 {
    param(settings.video.svt_av1_params.as_deref(), "film-grain")
        .and_then(|grain| grain.parse().ok())
        .unwrap_or(0)
}

fn fps(row: &[Tried]) -> Option<f64> {
    let (frames, ms) = row
        .iter()
        .fold((0, 0), |(frames, ms), t| (frames + t.frames, ms + t.ms));
    (ms > 0).then(|| frames as f64 * 1000.0 / ms as f64)
}

/// `about 1.2 GiB, give or take 0.2 GiB`, in as few words as a table has room for.
pub(crate) fn size_text(expected: &Expected) -> String {
    let mut text = fmt::size(expected.bytes);
    if let Some(margin) = expected.margin {
        text.push_str(&format!(" ± {}", fmt::size(margin)));
    }
    text
}

fn print_table(variants: &[Variant], tried: &[Vec<Tried>], expected: &[Expected]) {
    println!(
        "{:>3}  {:>3}  {:>5}  {:<26} {:>6}  {:>6}",
        "#", "CRF", "GRAIN", "WHOLE FILE, ESTIMATED", "VMAF", "FPS"
    );
    for (n, ((variant, row), expected)) in variants.iter().zip(tried).zip(expected).enumerate() {
        let number =
            |value: Option<f64>| value.map_or_else(|| "–".into(), |value| format!("{value:.1}"));
        println!(
            "{:>3}  {:>3}  {:>5}  {:<26} {:>6}  {:>6}",
            n + 1,
            variant.crf,
            grain_of(&variant.settings),
            size_text(expected),
            number(mean_vmaf(row)),
            number(fps(row))
        );
    }
    if expected.iter().any(|expected| expected.more_sound) {
        println!("The copied sound comes on top; the source does not say how large it is.");
    }
    println!("FPS is one encode on whichever machine took it, so small differences mean little.");
}

/// One file with every setting's version of a sample, and a chapter for each.
fn one_after_another(bench: &Bench, files: &[(String, &Path, f64)], to: &Path) -> Result<()> {
    let work = bench.work().canonicalize()?;
    let list = work.join("versions.ffconcat");
    let chapters = work.join("versions.ffmeta");
    let mut names = String::from("ffconcat version 1.0\n");
    let mut marks = String::from(";FFMETADATA1\n");
    let mut at = 0.0;
    for (name, file, seconds) in files {
        // These are the bench's own names, without quotes in them.
        let file = file.strip_prefix(&work)?.display();
        names.push_str(&format!("file '{file}'\nduration {seconds:.9}\n"));
        let end = at + seconds;
        marks.push_str(&format!(
            "[CHAPTER]\nTIMEBASE=1/1000\nSTART={:.0}\nEND={:.0}\ntitle={name}\n",
            at * 1000.0,
            end * 1000.0
        ));
        at = end;
    }
    std::fs::write(&list, names)?;
    std::fs::write(&chapters, marks)?;
    let mut command = Command::new(&bench.tools().ffmpeg);
    command
        .args(["-nostdin", "-hide_banner", "-v", "error", "-n"])
        .args(["-f", "concat", "-safe", "0", "-i"])
        .arg(&list)
        .args(["-f", "ffmetadata", "-i"])
        .arg(&chapters)
        .args(["-map", "0:v:0", "-map_metadata", "-1", "-map_chapters", "1"])
        .args(["-c", "copy", "-f", "matroska"])
        .arg(to)
        .stdin(Stdio::null());
    let made = command.output().context("run FFmpeg")?;
    ensure!(
        made.status.success(),
        "join the versions: {}",
        String::from_utf8_lossy(&made.stderr).trim()
    );
    Ok(())
}

fn save(env: &Env, args: &Args, variants: &[Variant], profile: &str) -> Result<i32> {
    let chosen = if let [only] = variants {
        only
    } else {
        eprint!(
            "Which one goes into profile {profile}? (1 to {}, or nothing) ",
            variants.len()
        );
        std::io::stderr().flush()?;
        let mut answer = String::new();
        std::io::stdin().lock().read_line(&mut answer)?;
        let answer = answer.trim();
        if answer.is_empty() {
            eprintln!("xdis2: nothing was saved");
            return Ok(exit::OK);
        }
        let row: Option<usize> = answer.parse().ok();
        match row.and_then(|row| variants.get(row.checked_sub(1)?)) {
            Some(chosen) => chosen,
            None => bail!("{answer} is not a row of the table; nothing was saved"),
        }
    };
    let from = match &args.profile {
        Some(from) => Some(from.clone()),
        None => env.config.queue(&args.queue).profile,
    };
    // A settings file in a folder of dotfiles is often a link.
    let path = std::fs::canonicalize(&env.config_path).unwrap_or(env.config_path.clone());
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(error) => return Err(error).with_context(|| format!("{}", path.display())),
    };
    let grain = chosen.grain.is_some();
    let params = chosen.settings.video.svt_av1_params.as_deref();
    let params = params.filter(|_| grain);
    let text = with_profile(&text, profile, from.as_deref(), chosen.crf, params)?;
    xdis_core::Config::parse(&text, &path.display().to_string())?;
    if let Some(folder) = path.parent() {
        std::fs::create_dir_all(folder)?;
    }
    xdis_pipeline::files::write_atomic(&path, text.as_bytes())?;
    println!(
        "Profile {profile} in {} now has {}. Jobs that are there already keep their settings.",
        path.display(),
        chosen.name()
    );
    Ok(exit::OK)
}

/// The settings file with the choice in it, and everything else as it was. A new profile starts as
/// a copy of `from`.
fn with_profile(
    text: &str,
    name: &str,
    from: Option<&str>,
    crf: u8,
    params: Option<&str>,
) -> Result<String> {
    use toml_edit::{DocumentMut, Item, Table, value};
    let mut file: DocumentMut = text.parse().context("the settings file")?;
    let mut parent = Table::new();
    parent.set_implicit(true);
    let profiles = file.entry("profile").or_insert(Item::Table(parent));
    let profiles = profiles
        .as_table_like_mut()
        .context("profile in the settings file is not a table")?;
    if profiles.get(name).is_none() {
        let mut copy = from
            .and_then(|from| profiles.get(from))
            .cloned()
            .unwrap_or_else(|| Item::Table(Table::new()));
        if let Some(table) = copy.as_table_mut() {
            table.set_position(None);
        }
        profiles.insert(name, copy);
    }
    let profile = profiles
        .get_mut(name)
        .and_then(Item::as_table_like_mut)
        .with_context(|| format!("profile {name} is not a table"))?;
    let video = profile
        .entry("video")
        .or_insert_with(|| value(toml_edit::InlineTable::new()));
    let video = video
        .as_table_like_mut()
        .context("video in the profile is not a table")?;
    video.insert("crf", value(i64::from(crf)));
    if let Some(params) = params {
        video.insert("svt_av1_params", value(params));
    }
    Ok(file.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grain_goes_among_the_encoders_other_settings() {
        assert_eq!(with_grain(None, 8), "keyint=10s:film-grain=8");
        assert_eq!(
            with_grain(Some("tune=0:film-grain=4:ac-bias=1"), 8),
            "tune=0:ac-bias=1:film-grain=8"
        );
        assert_eq!(param(Some("tune=0:film-grain=4"), "film-grain"), Some("4"));
    }

    #[test]
    fn a_choice_is_saved_without_touching_the_rest() {
        let text = "# mine\n[profile.tv]\nvideo = { crf = 23, preset = 4 } # TV\n\n[queue.tv]\nprofile = \"tv\"\n";
        let saved = with_profile(text, "tv", None, 28, Some("film-grain=8")).unwrap();
        assert!(saved.starts_with("# mine\n") && saved.contains("# TV"));
        let of = |text: &str, name: &str| {
            let config = xdis_core::Config::parse(text, "test").unwrap();
            config.settings(Some(name), None).unwrap().video
        };
        let video = of(&saved, "tv");
        assert_eq!((video.crf, video.preset), (28, 4));
        assert_eq!(video.svt_av1_params.as_deref(), Some("film-grain=8"));
        // A new one is a copy, and the old one stays.
        let saved = with_profile(text, "films", Some("tv"), 18, None).unwrap();
        assert_eq!(
            (of(&saved, "films").crf, of(&saved, "films").preset),
            (18, 4)
        );
        assert_eq!(of(&saved, "tv").crf, 23);
        assert_eq!(
            of(&with_profile("", "new", None, 30, None).unwrap(), "new").crf,
            30
        );
    }
}
