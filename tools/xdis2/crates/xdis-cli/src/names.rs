//! `xdis2 names`: which episode a disc's titles are, from a database's list of the season, their
//! order and their lengths (backlog.md G22.4). A proposal: nothing is written before a yes.

use std::fmt::Write as _;
use std::io::{BufRead, Write as _};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail, ensure};
use serde::Deserialize;
use x_term::exit;
use xdis_core::Recipe;
use xdis_core::naming::scene_stem;
use xdis_pipeline::ResolvedTools;

use crate::cli::Env;

#[derive(Debug, clap::Args)]
pub(crate) struct Args {
    /// The files of the season, or the folders of its discs, in the discs' order
    #[arg(required = true, value_name = "PATH")]
    inputs: Vec<PathBuf>,
    /// The show's name. It is sent to TVmaze (tvmaze.com) to get the season's episodes. A number
    /// is a show's number there, for one that the name does not find
    #[arg(long, value_name = "NAME")]
    show: String,
    /// The season on the discs
    #[arg(long, value_name = "N")]
    season: u32,
    /// The first episode on the discs
    #[arg(long, value_name = "N", default_value_t = 1)]
    from: u32,
    /// The folder that the recipe publishes into
    #[arg(short, long, value_name = "DIR")]
    output: PathBuf,
    /// The profile that the recipe names
    #[arg(short, long)]
    profile: Option<String>,
    /// The recipe to write [default: the show and the season, here]
    #[arg(long, value_name = "FILE")]
    recipe: Option<PathBuf>,
    /// Write the recipe without asking
    #[arg(long)]
    yes: bool,
    /// Another server with TVmaze's API
    #[arg(long, value_name = "URL", default_value = "https://api.tvmaze.com")]
    database: String,
}

#[derive(Debug, Deserialize)]
struct Show {
    name: String,
    premiered: Option<String>,
    #[serde(rename = "_embedded")]
    embedded: Embedded,
}

#[derive(Debug, Deserialize)]
struct Embedded {
    episodes: Vec<Episode>,
}

#[derive(Clone, Debug, Deserialize)]
struct Episode {
    season: u32,
    /// None for a special.
    number: Option<u32>,
    name: String,
    /// Minutes, often of the slot with its advertisements.
    runtime: Option<f64>,
}

fn ask(args: &Args) -> Result<Show> {
    let mut url = xs_download::parse_url(&args.database).map_err(anyhow::Error::msg)?;
    let number = args.show.bytes().all(|b| b.is_ascii_digit()) && !args.show.is_empty();
    {
        let mut path = url
            .path_segments_mut()
            .map_err(|()| anyhow::anyhow!("{} has no path", args.database))?;
        path.pop_if_empty();
        if number {
            path.extend(["shows", &args.show]);
        } else {
            path.extend(["singlesearch", "shows"]);
        }
    }
    if !number {
        url.query_pairs_mut().append_pair("q", &args.show);
    }
    url.query_pairs_mut().append_pair("embed", "episodes");
    let client = xs_download::Client::new(xs_download::Settings::default());
    let text = match client.read(&url, 16 << 20, &xs_download::Control::new()) {
        Err(xs_download::Error::Status(404)) => bail!("TVmaze knows no show {:?}", args.show),
        answer => answer.map_err(|e| anyhow::anyhow!("ask {}: {e}", args.database))?,
    };
    serde_json::from_slice(&text).with_context(|| format!("the answer of {}", args.database))
}

/// How a file was matched.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Match {
    /// The position in the list of episodes, and whether the length fits.
    Episode(usize, bool),
    Extra,
}

fn median(values: impl Iterator<Item = f64>) -> Option<f64> {
    let mut values: Vec<_> = values.filter(|v| *v > 0.0).collect();
    values.sort_by(f64::total_cmp);
    values.get(values.len() / 2).copied()
}

/// Files and episodes keep their order. A file can be something else, and an episode can be
/// missing, but both cost more than a length that is a little off. `minutes` may be the slot, so
/// lengths count relative to the usual one.
fn propose(seconds: &[f64], minutes: &[Option<f64>]) -> Vec<Match> {
    const EXTRA: f64 = 0.45;
    const MISSING: f64 = 0.6;
    const FITS: f64 = 0.15;

    let mut found = vec![Match::Extra; seconds.len()];
    let Some(usual) = median(seconds.iter().copied()) else {
        return found;
    };
    let slot = median(minutes.iter().flatten().copied()).unwrap_or(0.0);
    let off = |file: usize, episode: usize| {
        let length = seconds[file] / usual;
        let listed = minutes[episode].filter(|m| *m > 0.0 && slot > 0.0);
        let off = (length / listed.map_or(1.0, |m| m / slot)).ln().abs();
        // Among lengths that fit, only the order counts.
        if off < FITS { 0.0 } else { off }
    };
    // best[i][j]: the cost of the files from i on, with the episodes from j on.
    let (rows, columns) = (seconds.len(), minutes.len());
    let mut best = vec![vec![0.0; columns + 1]; rows + 1];
    for i in (0..rows).rev() {
        best[i][columns] = best[i + 1][columns] + EXTRA;
        for j in (0..columns).rev() {
            best[i][j] = f64::min(
                best[i + 1][j + 1] + off(i, j),
                f64::min(best[i + 1][j] + EXTRA, best[i][j + 1] + MISSING),
            );
        }
    }
    let (mut i, mut j) = (0, 0);
    while i < rows && j < columns {
        let off = off(i, j);
        if best[i][j] == best[i + 1][j + 1] + off {
            found[i] = Match::Episode(j, off == 0.0);
            (i, j) = (i + 1, j + 1);
        } else if best[i][j] == best[i + 1][j] + EXTRA {
            i += 1;
        } else {
            j += 1;
        }
    }
    found
}

/// The shortest end of the path that names only this file.
fn key(source: &Path, all: &[PathBuf]) -> String {
    let parts: Vec<_> = source.iter().collect();
    for n in 1..parts.len() {
        let end: PathBuf = parts[parts.len() - n..].iter().collect();
        if all.iter().filter(|other| other.ends_with(&end)).count() == 1 {
            return end.to_string_lossy().into_owned();
        }
    }
    source.to_string_lossy().into_owned()
}

fn clock(seconds: f64) -> String {
    let minutes = (seconds / 60.0).round() as u64;
    format!("{}:{:02}", minutes / 60, minutes % 60)
}

fn quoted(text: &str) -> String {
    toml_edit::Value::from(text).to_string().trim().to_owned()
}

pub(crate) fn run(env: &Env, args: &Args) -> Result<i32> {
    let found = xdis_pipeline::sources::sources(&args.inputs)?;
    let sources: Vec<_> = found
        .iter()
        .map(std::path::absolute)
        .collect::<Result<_, _>>()?;
    ensure!(!sources.is_empty(), "there are no video files there");
    let tools = ResolvedTools::resolve(&env.config.tools);
    let mut seconds = Vec::new();
    for source in &sources {
        seconds.push(
            xdis_pipeline::probe::duration(&tools, source)
                .with_context(|| source.display().to_string())?,
        );
    }
    let show = ask(args)?;
    let episodes: Vec<_> = show
        .embedded
        .episodes
        .iter()
        .filter(|e| e.season == args.season && e.number.is_some_and(|n| n >= args.from))
        .collect();
    let year = show.premiered.as_deref().and_then(|date| date.get(..4));
    let title = match year {
        Some(year) => format!("{} ({year})", show.name),
        None => show.name.clone(),
    };
    ensure!(
        !episodes.is_empty(),
        "{title} has no episode {} in season {}",
        args.from,
        args.season
    );
    let minutes: Vec<_> = episodes.iter().map(|e| e.runtime).collect();
    let matches = propose(&seconds, &minutes);

    println!(
        "{title}, season {}, from TVmaze (tvmaze.com)\n",
        args.season
    );
    let (mut names, mut doubts, mut others) = (String::new(), 0, Vec::new());
    let mut inputs = Vec::new();
    for ((source, seconds), found) in sources.iter().zip(&seconds).zip(&matches) {
        let file = key(source, &sources);
        let said = match *found {
            Match::Episode(n, fits) => {
                let episode = episodes[n];
                let number = episode.number.expect("only numbered ones");
                let stem = scene_stem(&show.name, args.season, number, &episode.name);
                writeln!(names, "{} = {}", quoted(&file), quoted(&stem))?;
                inputs.push(source);
                doubts += usize::from(!fits);
                format!(
                    "S{:02}E{number:02} {}{}",
                    args.season,
                    episode.name,
                    match episode.runtime {
                        Some(minutes) if !fits => format!("   ? listed with {minutes} minutes"),
                        _ if !fits => "   ? an unusual length".into(),
                        _ => String::new(),
                    }
                )
            }
            Match::Extra => {
                others.push(source);
                "left out: no episode has this length here".into()
            }
        };
        println!("{file}  {}  {said}", clock(*seconds));
    }
    println!();
    ensure!(
        !inputs.is_empty(),
        "no file has the length of an episode, so there is nothing to name"
    );
    let missing: Vec<_> = (0..episodes.len())
        .filter(|n| {
            // Those after the last file are on another disc.
            let has = |n| {
                matches
                    .iter()
                    .any(|m| matches!(m, Match::Episode(e, _) if *e == n))
            };
            !has(*n) && (*n..episodes.len()).any(has)
        })
        .map(|n| format!("E{:02}", episodes[n].number.unwrap_or_default()))
        .collect();
    if !missing.is_empty() {
        println!("No file for {}.", missing.join(", "));
    }
    if doubts > 0 {
        println!("Look at the lines with ? first: their length does not fit the episode.");
    }

    let mut recipe = format!(
        "name = {}\noutput = {}\n",
        quoted(&show.name),
        quoted(&std::path::absolute(&args.output)?.to_string_lossy())
    );
    if let Some(profile) = &args.profile {
        writeln!(recipe, "profile = {}", quoted(profile))?;
    }
    recipe.push_str("input = [\n");
    for input in inputs {
        let text = input
            .to_str()
            .with_context(|| format!("{} is not UTF-8", input.display()))?;
        writeln!(recipe, "    {},", quoted(text))?;
    }
    write!(
        recipe,
        "]\n\n# What each file is, as a scene name. Correct a line here if it is wrong.\n[names]\n{names}"
    )?;
    Recipe::parse(&recipe, "the recipe", Path::new("/"))?;
    let path = args.recipe.clone().unwrap_or_else(|| {
        let stem = scene_stem(&show.name, args.season, 0, "");
        PathBuf::from(stem.replace("E00", "") + ".toml")
    });
    if !args.yes {
        print!("Write this to {}? [y/N] ", path.display());
        std::io::stdout().flush()?;
        let mut answer = String::new();
        std::io::stdin().lock().read_line(&mut answer)?;
        if !matches!(answer.trim().to_ascii_lowercase().as_str(), "y" | "yes") {
            println!("Nothing was written. --from says which episode is the first.");
            return Ok(exit::OK);
        }
    }
    let mut file = std::fs::File::create_new(&path)
        .with_context(|| format!("{} (--recipe names another file)", path.display()))?;
    file.write_all(recipe.as_bytes())?;
    println!("Written. Next: xdis2 plan {}", path.display());
    Ok(exit::OK)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn minutes(files: &[f64]) -> Vec<f64> {
        files.iter().map(|m| m * 60.0).collect()
    }

    fn episodes(found: &[Match]) -> Vec<Option<usize>> {
        let number = |m: &Match| match m {
            Match::Episode(n, _) => Some(*n),
            _ => None,
        };
        found.iter().map(number).collect()
    }

    #[test]
    fn files_get_their_episodes_by_order_and_length() {
        let slots = |n| vec![Some(60.0); n];
        // The whole disc, four episodes in slots of an hour, and an extra.
        let found = propose(&minutes(&[189.0, 47.0, 48.0, 46.5, 47.5, 5.0]), &slots(13));
        assert_eq!(found[0], Match::Extra);
        assert_eq!(
            episodes(&found),
            [None, Some(0), Some(1), Some(2), Some(3), None]
        );
        assert!(found.contains(&Match::Episode(3, true)));
        // A double episode keeps its place, and says when another file has it.
        let mut listed = slots(4);
        listed[1] = Some(120.0);
        let found = propose(&minutes(&[47.0, 95.0, 48.0]), &listed);
        assert_eq!(episodes(&found), [Some(0), Some(1), Some(2)]);
        let found = propose(&minutes(&[47.0, 48.0, 46.0, 47.0, 48.0]), &slots(3));
        assert_eq!(
            episodes(&found),
            [Some(0), Some(1), Some(2), None, None],
            "more files than episodes"
        );
        // Nothing is known of the lengths.
        let found = propose(&minutes(&[25.0, 24.0]), &[None, None]);
        assert_eq!(episodes(&found), [Some(0), Some(1)]);
        assert_eq!(propose(&[], &slots(2)), []);
    }

    #[test]
    fn files_of_two_discs_keep_different_names() {
        let all = ["/r/d1/t1.mkv", "/r/d2/t1.mkv", "/r/d2/t2.mkv"].map(PathBuf::from);
        assert_eq!(key(&all[0], &all), "d1/t1.mkv");
        assert_eq!(key(&all[2], &all), "t2.mkv");
    }
}
