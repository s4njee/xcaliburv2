//! `xdis2 verify`: whether the published files are still what was published (backlog.md G22.1).

use std::collections::{BTreeSet, VecDeque};
use std::io;
use std::path::Path;
use std::sync::{Mutex, mpsc};

use anyhow::{Result, ensure};
use serde::Serialize;
use x_hosts::Hosts;
use x_term::exit;
use xdis_core::JobState;
use xdis_fleet::deploy::Machine;
use xdis_fleet::playback::{Played, Player};
use xdis_pipeline::{ResolvedTools, files};
use xdis_store::JobRow;

use crate::cli::Env;

#[derive(Debug, clap::Args)]
pub(crate) struct Args {
    /// Titles or job numbers [default: everything that was published]
    #[arg(value_name = "TITLE|JOB")]
    only: Vec<String>,
    /// Also play each file through, on this machine and every worker
    #[arg(long)]
    decode: bool,
    /// One JSON object per file, also for the files that are fine
    #[arg(long)]
    json: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
enum Verdict {
    Ok,
    Changed,
    Missing,
    /// The hash is right and the file does not play.
    Damaged,
    /// It could not be checked.
    Unknown,
}

struct Finding {
    verdict: Verdict,
    detail: String,
}

fn finding(verdict: Verdict, detail: impl Into<String>) -> Finding {
    Finding {
        verdict,
        detail: detail.into(),
    }
}

fn check(file: &Path, size: u64, xxh3: &str) -> Finding {
    let unreadable = |error: io::Error| match error.kind() {
        io::ErrorKind::NotFound => finding(Verdict::Missing, "it is not there"),
        _ => finding(Verdict::Unknown, error.to_string()),
    };
    match std::fs::metadata(file) {
        Err(error) => return unreadable(error),
        Ok(meta) if meta.len() != size => {
            return finding(
                Verdict::Changed,
                format!("{} bytes, and {size} were published", meta.len()),
            );
        }
        Ok(_) => {}
    }
    match files::hash_file(file) {
        Err(error) => unreadable(error),
        Ok((_, hash)) if hash != xxh3 => {
            finding(Verdict::Changed, "the same size with other contents")
        }
        Ok(_) => finding(Verdict::Ok, ""),
    }
}

pub(crate) fn select(jobs: Vec<JobRow>, only: &[String]) -> Result<Vec<JobRow>> {
    if only.is_empty() {
        return Ok(jobs);
    }
    let matches = |job: &JobRow, name: &str| job.title == name || job.id.to_string() == name;
    for name in only {
        ensure!(
            jobs.iter().any(|job| matches(job, name)),
            "nothing published is called {name}, by title or job number"
        );
    }
    Ok(jobs
        .into_iter()
        .filter(|job| only.iter().any(|name| matches(job, name)))
        .collect())
}

/// This machine and every worker that answers.
fn players(env: &Env) -> Result<Vec<Player>> {
    let mut players = vec![Player::Here(ResolvedTools::resolve(&env.config.tools))];
    let hosts = Hosts::load()?.unwrap_or_default();
    let remote: Vec<_> = hosts
        .iter()
        .filter(|host| host.has_role("xdis") && !host.is_local())
        .collect();
    std::thread::scope(|scope| {
        let asked: Vec<_> = remote
            .iter()
            .map(|host| scope.spawn(|| Machine::new(host, &hosts).and_then(Player::there)))
            .collect();
        for (host, asked) in remote.iter().zip(asked) {
            match asked.join().expect("asking a machine does not panic") {
                Ok(player) => players.push(player),
                Err(error) => eprintln!("xdis2: {} takes no part: {error:#}", host.name),
            }
        }
    });
    Ok(players)
}

/// Plays the files, each on the next free machine. One that a machine could not finish goes back
/// to the pile, and that machine gets no more.
fn play(
    players: &[Player],
    pile: Vec<usize>,
    jobs: &[JobRow],
    on_played: &mut dyn FnMut(usize, Finding),
) {
    let pile = Mutex::new(VecDeque::from(pile));
    let (send, played) = mpsc::channel();
    // This machine starts over with what the others left when they went away.
    let run = |player: &Player, send: &mpsc::Sender<(usize, Finding)>| {
        loop {
            let Some(index) = pile.lock().expect("no panics").pop_front() else {
                return;
            };
            let job = &jobs[index];
            let result = match player.play(&job.spec.output) {
                Ok(Played::Frames(frames)) if frames == job.spec.decision.frames => {
                    finding(Verdict::Ok, format!("played on {}", player.name()))
                }
                Ok(Played::Frames(frames)) => finding(
                    Verdict::Damaged,
                    format!("{frames} of {} frames play", job.spec.decision.frames),
                ),
                Ok(Played::Damaged(why)) => finding(Verdict::Damaged, why),
                Ok(Played::Away(why)) if matches!(player, Player::Here(_)) => {
                    finding(Verdict::Unknown, why)
                }
                Ok(Played::Away(why)) => {
                    eprintln!("xdis2: {} takes no part any more: {why}", player.name());
                    pile.lock().expect("no panics").push_front(index);
                    return;
                }
                Err(error) => finding(Verdict::Unknown, format!("{error:#}")),
            };
            let _ = send.send((index, result));
        }
    };
    std::thread::scope(|scope| {
        let (here, there) = players.split_first().expect("this machine is always there");
        let (run, sender) = (&run, send);
        scope.spawn(move || {
            std::thread::scope(|scope| {
                for player in there {
                    let sender = sender.clone();
                    scope.spawn(move || run(player, &sender));
                }
                run(here, &sender);
            });
            run(here, &sender);
        });
        for (index, finding) in played {
            on_played(index, finding);
        }
    });
}

pub(crate) fn run(env: &Env, args: &Args) -> Result<i32> {
    let store = env.store()?;
    let jobs = select(store.jobs(Some(&[JobState::Published]))?, &args.only)?;
    let mut bad = BTreeSet::new();
    let mut report = |index: usize, found: Finding| {
        let job = &jobs[index];
        let file = &job.spec.output;
        if found.verdict != Verdict::Ok {
            bad.insert(index);
        }
        if args.json {
            println!(
                "{}",
                serde_json::json!({
                    "job": job.id, "title": job.title, "output": file,
                    "verdict": found.verdict, "detail": found.detail,
                })
            );
        } else if found.verdict != Verdict::Ok {
            let verdict = match found.verdict {
                Verdict::Unknown => "not checked".into(),
                other => format!("{other:?}").to_lowercase(),
            };
            println!("{verdict}: {} ({})", file.display(), found.detail);
        }
    };
    let mut whole = Vec::new();
    for (index, job) in jobs.iter().enumerate() {
        let Some((size, xxh3)) = store.receipt(job.id)? else {
            continue;
        };
        let found = check(&job.spec.output, size, &xxh3);
        if args.decode && found.verdict == Verdict::Ok {
            whole.push(index);
        } else {
            report(index, found);
        }
    }
    if !whole.is_empty() {
        play(&players(env)?, whole, &jobs, &mut report);
    }
    if !args.json {
        let fine = jobs.len() - bad.len();
        println!("{fine} of {} files are as they were published", jobs.len());
    }
    Ok(if bad.is_empty() {
        exit::OK
    } else {
        exit::PARTIAL
    })
}
