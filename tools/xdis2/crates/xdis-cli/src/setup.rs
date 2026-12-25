//! `xdis2 setup` (backlog.md G18.2): a few questions, and then both settings files and the workers.
//! What is set already stays, so it can be run again.

use std::io::{BufRead, Write as _};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail, ensure};
use toml_edit::{DocumentMut, InlineTable, Item, Table, Value, value};
use x_hosts::Hosts;
use x_term::exit;
use xdis_core::Config;
use xdis_fleet::{deploy, hosts_file};
use xdis_pipeline::{ResolvedTools, tools::expand};

use crate::cli::Env;
use crate::doctor::{self, How};
use crate::machines::{self, AddArgs};

#[derive(Debug, clap::Args)]
pub(crate) struct Args {
    /// Take the proposed answer to every question, and add only the machines named here
    #[arg(long)]
    yes: bool,
    /// Machines to add, as ssh knows them [default: asks]
    machines: Vec<String>,
}

const QUEUE: &str = "default";
/// The profile's name, its CRF, and what to say of it.
const QUALITIES: [(u8, &str); 3] = [
    (28, "small files"),
    (23, "a balance"),
    (18, "close to the source, and large"),
];

struct Asker {
    silent: bool,
}

impl Asker {
    /// The answer, or `proposed` for an empty one.
    fn ask(&self, question: &str, proposed: &str) -> Result<String> {
        if self.silent {
            return Ok(proposed.to_owned());
        }
        print!("{question} ");
        if !proposed.is_empty() {
            print!("[{proposed}] ");
        }
        std::io::stdout().flush()?;
        let mut line = String::new();
        let read = std::io::stdin().lock().read_line(&mut line)?;
        ensure!(
            read > 0,
            "the questions were not answered; --yes takes the proposed answers"
        );
        let answer = line.trim();
        Ok(if answer.is_empty() { proposed } else { answer }.to_owned())
    }

    /// Asks until `check` takes the answer.
    fn until<T>(
        &self,
        question: &str,
        proposed: &str,
        check: impl Fn(&str) -> Result<T>,
    ) -> Result<T> {
        loop {
            match check(&self.ask(question, proposed)?) {
                Ok(value) => return Ok(value),
                Err(error) if self.silent => return Err(error),
                Err(error) => println!("  {error:#}"),
            }
        }
    }
}

pub(crate) fn run(env: &Env, args: &Args) -> Result<i32> {
    let asker = Asker { silent: args.yes };
    let tools = ResolvedTools::resolve(&env.config.tools);
    let version = tools.ffmpeg_version();
    if version.is_err() || !crate::runtime::default_path(&env.config.tools).is_dir() {
        bail!(
            "the encoding tools are missing on this machine: `xdis2 runtime build` packs those of \
             ~/.local/share/xdis-war, and nothing downloads them yet (docs/install.md, step 2)"
        );
    }

    println!("This machine");
    let hosts_path = x_hosts::default_path().context("no home for hosts.toml")?;
    let hosts = Hosts::load()?.unwrap_or_default();
    let mut here = hosts.iter().filter(|host| host.ssh.is_none());
    let known = here.next();
    let name = match known {
        Some(host) if host.has_role("xdis") => {
            println!("  {} is in the fleet already", host.name);
            host.name.clone()
        }
        _ => add_here(&asker, &hosts_path, &hosts, known.map(|h| h.name.as_str()))?,
    };

    let changed = settings(&asker, env)?;
    // The checks and the workers go by what is in the files now.
    let env = env.reloaded()?;
    if changed {
        println!("  written to {}", env.config_path.display());
    }

    println!("{name}");
    let mut code = exit::OK;
    let checks = doctor::check(
        &env,
        std::slice::from_ref(&name),
        How::default(),
        &|_, check| {
            let status = if check.ok { "ok" } else { "FAILED" };
            println!("  {}: {status}, {}", check.name, check.detail);
        },
    )?;
    if checks
        .iter()
        .any(|report| report.checks.iter().any(|c| !c.ok))
    {
        code = exit::PARTIAL;
    }

    let machines = if args.machines.is_empty() {
        let waiting: Vec<_> = hosts
            .iter()
            .filter(|host| host.ssh.is_some() && !host.has_role("xdis"))
            .map(|host| host.name.as_str())
            .collect();
        println!("Other machines");
        if !waiting.is_empty() && !asker.silent {
            println!(
                "  hosts.toml has these for other tools: {}",
                waiting.join(", ")
            );
        }
        let question = "  Which ones shall encode too? Their names for ssh, with spaces between:";
        let answer = asker.ask(question, "")?;
        answer.split_whitespace().map(str::to_owned).collect()
    } else {
        args.machines.clone()
    };
    for machine in &machines {
        let known = Hosts::load()?.unwrap_or_default();
        if known.get(machine).is_some_and(|host| host.has_role("xdis")) {
            println!("{machine}\n  in the fleet already");
            continue;
        }
        if let Err(error) = machines::add(&env, AddArgs::named(machine)) {
            eprintln!("xdis2: {machine}: {error:#}");
            eprintln!("xdis2: once that is right: xdis2 fleet add {machine}");
            code = exit::PARTIAL;
        }
    }

    println!("\nSee what a season would become, and then start it with `add` in place of `plan`:");
    println!("  xdis2 plan -o /path/for/finished/files /path/of/the/season");
    Ok(code)
}

fn add_here(asker: &Asker, path: &Path, hosts: &Hosts, known: Option<&str>) -> Result<String> {
    let proposed = match known {
        Some(name) => name.to_owned(),
        None => hostname().unwrap_or_else(|| "main".into()),
    };
    let name = if known.is_some() {
        proposed
    } else {
        asker.until("  Its name in the fleet?", &proposed, |name| {
            machines::check_name(name)?;
            ensure!(
                hosts.get(name).is_none(),
                "{name} is another machine in hosts.toml"
            );
            Ok(name.to_owned())
        })?
    };
    let found = deploy::resources_here()?;
    let proposal = machines::propose(&found);
    println!("  {}", proposal.why);
    let slots = proposal.slots.to_string();
    let slots = asker.until("  How many pieces may it encode at once?", &slots, |text| {
        let slots: Option<u16> = text.parse().ok().filter(|n| (1..=32).contains(n));
        slots.context("a number from 1 to 32")
    })?;
    let free = format!("{}G", proposal.min_free_mib.div_ceil(1024));
    let free = asker.until(
        "  How much memory shall stay free for you?",
        &free,
        crate::fleet::parse_mib,
    )?;
    let settings: [(&str, Value); 2] = [
        ("slots", i64::from(slots).into()),
        ("min_free_mib", (free as i64).into()),
    ];
    hosts_file::add(path, &name, None, &settings)?;
    println!("  {name} is in {}", path.display());
    Ok(name)
}

fn hostname() -> Option<String> {
    let out = std::process::Command::new("uname")
        .arg("-n")
        .output()
        .ok()?;
    let name = String::from_utf8(out.stdout).ok()?;
    let name = name.trim().split('.').next()?.to_lowercase();
    machines::check_name(&name).ok()?;
    Some(name)
}

/// Whether the settings file changed.
fn settings(asker: &Asker, env: &Env) -> Result<bool> {
    let text = match std::fs::read_to_string(&env.config_path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(error) => {
            return Err(error).with_context(|| env.config_path.display().to_string());
        }
    };
    println!("Settings");
    let mut choice = Choice::default();
    if env.config.fleet.coordinator_scratch.is_none() {
        let proposed = env.cache().context("cannot find a cache folder")?;
        let question = "  A folder on a fast disk, with room for a few whole sources?";
        let folder = asker.until(question, &proposed.display().to_string(), |text| {
            let folder = expand(text);
            ensure!(folder.is_absolute(), "the whole path, from /");
            std::fs::create_dir_all(&folder)
                .with_context(|| format!("make {}", folder.display()))?;
            Ok(folder)
        })?;
        choice.scratch = (folder != proposed).then_some(folder);
    }
    if env.config.queue(QUEUE).profile.is_none() {
        for (n, (crf, what)) in QUALITIES.iter().enumerate() {
            if !asker.silent {
                println!("  {}: {what} (CRF {crf})", n + 1);
            }
        }
        choice.crf = Some(asker.until("  Which quality?", "2", |text| {
            let n: Option<usize> = text.parse().ok();
            let quality = n.and_then(|n| QUALITIES.get(n.checked_sub(1)?));
            Ok(quality.context("1, 2 or 3")?.0)
        })?);
    }
    let after = choice.apply(&text)?;
    if after == text {
        println!("  {} has all that is needed", env.config_path.display());
        return Ok(false);
    }
    Config::parse(&after, &env.config_path.display().to_string())?;
    let path = std::fs::canonicalize(&env.config_path).unwrap_or(env.config_path.clone());
    if let Some(folder) = path.parent() {
        std::fs::create_dir_all(folder)?;
    }
    xdis_pipeline::files::write_atomic(&path, after.as_bytes())?;
    Ok(true)
}

#[derive(Default)]
struct Choice {
    scratch: Option<PathBuf>,
    crf: Option<u8>,
}

impl Choice {
    /// The settings file with the choice in it. Everything that is there stays.
    fn apply(&self, text: &str) -> Result<String> {
        let mut file: DocumentMut = text.parse().context("the settings file")?;
        if let Some(scratch) = &self.scratch {
            let scratch = scratch.to_str().context("the folder's name is not UTF-8")?;
            table(file.as_table_mut(), "fleet", false)?
                .insert("coordinator_scratch", value(scratch));
        }
        if let Some(crf) = self.crf {
            let profiles = table(file.as_table_mut(), "profile", true)?;
            // One with this name is the owner's.
            if !profiles.contains_key(QUEUE) {
                let mut video = InlineTable::new();
                video.insert("crf", i64::from(crf).into());
                video.insert("preset", 4.into());
                let mut subtitles = InlineTable::new();
                subtitles.insert("mode", "copy".into());
                let profile = table(profiles, QUEUE, false)?;
                profile.insert("video", value(video));
                profile.insert("subtitles", value(subtitles));
            }
            let queue = table(table(file.as_table_mut(), "queue", true)?, QUEUE, false)?;
            queue.insert("profile", value(QUEUE));
            if !queue.contains_key("open") {
                // One that is joined, one that encodes, and one for the slots that are free.
                queue.insert("open", value(3));
            }
        }
        Ok(file.to_string())
    }
}

fn table<'a>(parent: &'a mut Table, name: &str, implicit: bool) -> Result<&'a mut Table> {
    let entry = parent.entry(name).or_insert_with(|| {
        let mut made = Table::new();
        made.set_implicit(implicit);
        Item::Table(made)
    });
    entry
        .as_table_mut()
        .with_context(|| format!("{name} in the settings file is not a [table]"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_settings_get_a_quality_and_keep_what_they_have() {
        let choice = Choice {
            scratch: Some("/fast/xdis2".into()),
            crf: Some(18),
        };
        let made = choice.apply("").unwrap();
        let config = Config::parse(&made, "test").unwrap();
        assert_eq!(config.fleet.coordinator_scratch, Some("/fast/xdis2".into()));
        let queue = config.queue(QUEUE);
        assert_eq!((queue.open, queue.profile.as_deref()), (3, Some(QUEUE)));
        assert_eq!(config.settings(Some(QUEUE), None).unwrap().video.crf, 18);

        let mine =
            "# mine\n[queue.default]\nopen = 1 # slow\n\n[profile.default]\nvideo = { crf = 30 }\n";
        let made = choice.apply(mine).unwrap();
        assert!(
            made.starts_with("# mine\n") && made.contains("open = 1 # slow"),
            "{made}"
        );
        let config = Config::parse(&made, "test").unwrap();
        assert_eq!(config.settings(Some(QUEUE), None).unwrap().video.crf, 30);
        assert_eq!(Choice::default().apply(mine).unwrap(), mine);
    }
}
