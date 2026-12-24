//! `xdis2 watch` (backlog.md G22.3): new files in the folders of `[[watch]]` are planned and
//! queued once they have stopped growing.

use std::collections::BTreeMap;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result, ensure};
use serde_json::json;
use x_term::exit;
use xdis_core::config::Watch;
use xdis_store::{Seen, Watched, now_ms};

use crate::cli::{AimArgs, Env, ReplaceArgs, TitleArgs};
use crate::queue::AddArgs;
use crate::title::{self, Title};

#[derive(Debug, clap::Args)]
pub(crate) struct Args {
    /// Look once and end, such as from a timer
    #[arg(long)]
    once: bool,
    /// How often to look
    #[arg(long, value_name = "TIME", default_value = "1m", value_parser = x_time::parse_duration)]
    every: Duration,
    /// How long a file must stay the same before it is queued
    #[arg(long, value_name = "TIME", default_value = "2m", value_parser = x_time::parse_duration)]
    settle: Duration,
}

pub(crate) fn run(env: &Env, args: &Args) -> Result<i32> {
    ensure!(
        !env.config.watch.is_empty(),
        "no folder to watch: add a [[watch]] table to {}",
        env.config_path.display()
    );
    ensure!(!args.every.is_zero(), "--every must be longer than zero");
    let mut current = None;
    // A problem that lasts is told once.
    let mut problems = BTreeMap::new();
    loop {
        // The file is read again on every look, so an edit needs no restart.
        let fresh = match env.reloaded() {
            Ok(fresh) => {
                problems.remove("");
                Some(fresh)
            }
            Err(error) => {
                tell(&mut problems, "", &format!("{error:#}"));
                None
            }
        };
        if fresh.is_some() {
            current = fresh;
        }
        let env = current.as_ref().unwrap_or(env);
        for watch in &env.config.watch {
            let key = format!("{watch:?}");
            match look(env, watch, args.settle) {
                Ok(()) => drop(problems.remove(&key)),
                Err(error) => tell(&mut problems, &key, &format!("{error:#}")),
            }
        }
        if args.once {
            return Ok(if problems.is_empty() {
                exit::OK
            } else {
                exit::PARTIAL
            });
        }
        std::thread::sleep(args.every);
    }
}

fn tell(problems: &mut BTreeMap<String, String>, key: &str, problem: &str) {
    if problems.get(key).is_none_or(|known| known != problem) {
        eprintln!("xdis2: {problem}");
        problems.insert(key.to_owned(), problem.to_owned());
    }
}

/// The `add` that a person would type for the folder.
fn title_args(watch: &Watch) -> TitleArgs {
    let input = watch.recipe.as_ref().or(watch.folder.as_ref());
    TitleArgs {
        inputs: vec![expand(input.expect("checked with the settings file"))],
        output: watch.output.as_deref().map(expand),
        profile: watch.profile.clone(),
        name: watch.name.clone(),
        queue: watch.queue.clone(),
        json: false,
    }
}

fn expand(path: impl AsRef<Path>) -> PathBuf {
    xdis_pipeline::tools::expand(&path.as_ref().to_string_lossy())
}

fn look(env: &Env, watch: &Watch, settle: Duration) -> Result<()> {
    let args = title_args(watch);
    let title = title::resolve_titles(env, &args)?.remove(0);
    let output = resolved(&title.output);
    for folder in &title.inputs {
        let folder = folder
            .canonicalize()
            .with_context(|| folder.display().to_string())?;
        ensure!(
            !output.starts_with(&folder),
            "{} is in the watched folder {}, so its files would be encoded again",
            output.display(),
            folder.display()
        );
    }
    let settings = xdis_core::hash_hex(
        json!([
            title.settings,
            title.output,
            title.output_names,
            title.names
        ])
        .to_string()
        .as_bytes(),
    );
    for source in &title.sources {
        // A file that is gone again, or that cannot be read yet, is not worth a word.
        let Ok(meta) = std::fs::metadata(source) else {
            continue;
        };
        let mut store = env.store()?;
        let (size, mtime_ns) = (meta.len(), meta.mtime() * 1_000_000_000 + meta.mtime_nsec());
        let known = store
            .watched(source)?
            .filter(|file| (file.size, file.mtime_ns) == (size, mtime_ns));
        let mut file = known.unwrap_or(Watched {
            size,
            mtime_ns,
            since_ms: now_ms(),
            seen: Seen::New,
            settings: String::new(),
        });
        let judged = match file.seen {
            Seen::New => false,
            Seen::Added => true,
            Seen::Refused => file.settings == settings,
        };
        if judged {
            continue;
        }
        let same_for = now_ms().saturating_sub(file.since_ms).max(0) as u128;
        if size == 0 || same_for < settle.as_millis() {
            store.note_watched(source, &file)?;
            continue;
        }
        drop(store);
        let refused = add(env, &args, &title, source)?;
        let mut store = env.store()?;
        file.seen = if refused.is_some() {
            Seen::Refused
        } else {
            Seen::Added
        };
        file.settings.clone_from(&settings);
        store.note_watched(source, &file)?;
        if let Some(why) = refused {
            let message = format!("{} was not queued: {why}", source.display());
            eprintln!("xdis2: {message}");
            store.event("log", None, &json!({"message": message}))?;
        }
    }
    Ok(())
}

/// The folder without links, as far as it exists.
fn resolved(path: &Path) -> PathBuf {
    let existing = path.ancestors().find_map(|parent| {
        let real = parent.canonicalize().ok()?;
        Some(real.join(path.strip_prefix(parent).ok()?))
    });
    existing.unwrap_or_else(|| path.to_owned())
}

/// Queues one file of the title. Returns why it was refused.
fn add(env: &Env, args: &TitleArgs, title: &Title, source: &Path) -> Result<Option<String>> {
    let one = title.only(source);
    // Without a name, each file is of the title that its own name says.
    let one = match (&args.name, &title.recipe_text) {
        (None, None) => Title {
            name: title::name_from(source).unwrap_or(one.name),
            ..one
        },
        _ => one,
    };
    let submit = AddArgs::plain(TitleArgs {
        inputs: vec![source.to_owned()],
        output: args.output.clone(),
        profile: args.profile.clone(),
        name: args.name.clone(),
        queue: args.queue.clone(),
        json: false,
    });
    let replace = ReplaceArgs {
        replace: false,
        keep_old: None,
    };
    let aim = AimArgs::default();
    let added = title::add_titles(env, &submit.title, &replace, &aim, Some(&submit), vec![one])?;
    Ok(added.err().map(|refused| refused.reasons.join("; ")))
}
