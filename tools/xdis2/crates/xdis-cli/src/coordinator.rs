//! `xdis2 coordinator move`: another machine gets the ledger and the queue (backlog.md G23.2).

use std::io::Read;

use anyhow::{Context, Result, bail, ensure};
use x_term::exit;
use xdis_fleet::daemon::backup::backups;
use xdis_fleet::deploy::Machine;
use xdis_fleet::handover::{self, Answer, Here, Manifest, Queued};
use xdis_store::Store;
use xdis_wire::FleetRequest;

use crate::cli::Env;
use crate::fleet::Client;

#[derive(Debug, clap::Subcommand)]
pub(crate) enum CoordinatorCommand {
    /// Hand the ledger, the queue and the checked chunks to another machine of the fleet.
    ///
    /// Running chunks go on. The other machine must see the sources and the output folders under
    /// the same paths, and have its own hosts.toml and xdis2.toml.
    Move {
        /// A machine from hosts.toml
        host: String,
        /// Only say whether it could move, and what would be different
        #[arg(long)]
        check: bool,
    },
    /// Stay the coordinator after a move that did not finish.
    Keep {
        /// Also when the other machine does not answer. If it has the ledger, two coordinators
        /// would use the same machines
        #[arg(long)]
        force: bool,
    },
    /// The other side of `move`.
    #[command(hide = true)]
    Take {
        #[arg(long)]
        check: bool,
    },
}

pub(crate) fn run(env: &Env, command: CoordinatorCommand) -> Result<i32> {
    match command {
        CoordinatorCommand::Move { host, check } => move_to(env, &host, check),
        CoordinatorCommand::Keep { force } => keep(env, force),
        CoordinatorCommand::Take { check } => take(env, check),
    }
}

fn here(env: &Env) -> Result<Here> {
    let database = std::path::absolute(env.database()?)?;
    Ok(Here {
        backups: backups(&env.config, &database),
        database,
        socket: std::path::absolute(env.socket())?,
        scratch: std::path::absolute(env.scratch()?)?,
    })
}

fn open(here: &Here) -> Result<Store> {
    ensure!(
        here.database.exists(),
        "there is no ledger at {}",
        here.database.display()
    );
    Ok(Store::open_moved(here.backups.clone(), &here.database)?)
}

fn show(answer: &Answer) {
    for note in &answer.notes {
        println!("note: {note}");
    }
}

fn move_to(env: &Env, host: &str, only_check: bool) -> Result<i32> {
    let here = here(env)?;
    let mut store = open(&here)?;
    let before = store.moved()?.filter(|moved| moved.away);
    if let Some(moved) = &before {
        ensure!(moved.host == host, "the ledger moved to {}", moved.host);
    }
    let token = match &before {
        Some(moved) => moved.token.clone(),
        None => {
            let mut random = [0; 16];
            getrandom::fill(&mut random)
                .map_err(|error| anyhow::anyhow!("name the move: {error}"))?;
            xdis_core::hash_hex(&random)
        }
    };
    let machine = Machine::find(host)?;
    let queued = crate::queue::in_xq(&mut store)?;
    let queue = match &before {
        Some(moved) => serde_json::from_str(&moved.queue)?,
        None => queued.iter().map(|(job, _)| job.clone()).collect(),
    };
    let numbers: Vec<_> = queued.iter().map(|(_, number)| *number).collect();
    let manifest = handover::manifest(&here, &store, host, &token, queue)?;
    let answer = handover::ask(&machine, &manifest)?;
    show(&answer);
    if answer.taken {
        if let Err(error) = crate::queue::forget(&numbers) {
            println!("note: xq here still has jobs of the fleet: {error:#}");
        }
        return finish(host);
    }
    if !answer.problems.is_empty() {
        for problem in &answer.problems {
            eprintln!("xdis2: {host}: {problem}");
        }
        bail!("the coordinator stays here");
    }
    if only_check {
        println!(
            "The coordinator can move to {host}, with {} unfinished jobs and {} of checked results.",
            manifest.jobs.len(),
            x_term::fmt::size(manifest.bytes)
        );
        return Ok(exit::OK);
    }

    if let Ok(mut client) = Client::connect(&here.socket) {
        client
            .request(FleetRequest::HandOver)
            .context("stop the coordinator here")?;
    }
    println!("stopping the coordinator here; running chunks go on");
    let lock = handover::wait_for_lock(&here)?;
    // Nothing else writes to the ledger now, so this is what the other machine gets.
    let manifest = handover::manifest(&here, &store, host, &token, manifest.queue)?;
    store.leave(host, &token, &serde_json::to_string(&manifest.queue)?)?;
    if let Err(error) = crate::queue::forget(&numbers) {
        println!("note: xq here still has jobs of the fleet, which can be removed: {error:#}");
    }
    let sent = handover::send(&here, &machine, &manifest, &answer, &|step| {
        println!("{step}")
    });
    let done = match sent {
        Ok(done) => done,
        Err(error) => match handover::ask(&machine, &manifest) {
            Ok(answer) if answer.taken => answer,
            Ok(_) => {
                stay(env, store, &manifest.queue)?;
                drop(lock);
                crate::fleet::start(env)?;
                return Err(error.context("the coordinator stays here, and runs again"));
            }
            Err(_) => {
                return Err(error.context(format!(
                    "{host} does not answer, so it is not known whether it has the ledger. \
                     Nothing coordinates the fleet from here until `xdis2 coordinator move \
                     {host}` ends the move, or `xdis2 coordinator keep` takes it back"
                )));
            }
        },
    };
    show(&done);
    finish(host)
}

/// The ledger works here again, and xq has its jobs back.
fn stay(env: &Env, mut store: Store, queue: &[Queued]) -> Result<()> {
    store.stay()?;
    let mut random = [0; 16];
    getrandom::fill(&mut random).map_err(|error| anyhow::anyhow!("name the jobs: {error}"))?;
    let key = xdis_core::hash_hex(&random);
    if let Err(error) = crate::queue::enqueue(env, &mut store, &key, queue) {
        let jobs: Vec<_> = queue.iter().map(|q| q.job.to_string()).collect();
        println!(
            "note: xq did not take its jobs back: {error:#}. Run each with `xdis2 job run`: {}",
            jobs.join(", ")
        );
    }
    Ok(())
}

/// The other machine has the ledger.
fn finish(host: &str) -> Result<i32> {
    println!("{host} is the coordinator now. Use xdis2 there.");
    if cfg!(target_os = "linux") && enabled() {
        println!("Here, turn its socket off: systemctl --user disable --now xdis2.socket");
    }
    Ok(exit::OK)
}

fn enabled() -> bool {
    std::process::Command::new("systemctl")
        .args(["--user", "--quiet", "is-enabled", "xdis2.socket"])
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

fn keep(env: &Env, force: bool) -> Result<i32> {
    let here = here(env)?;
    let store = open(&here)?;
    let Some(moved) = store.moved()?.filter(|moved| moved.away) else {
        println!("The coordinator is here.");
        return Ok(exit::OK);
    };
    let _lock = handover::wait_for_lock(&here)?;
    let host = &moved.host;
    let asked = Machine::find(host).and_then(|machine| {
        let manifest = handover::manifest(&here, &store, host, &moved.token, Vec::new())?;
        handover::ask(&machine, &manifest)
    });
    match asked {
        Ok(answer) if answer.taken => bail!(
            "{host} has the ledger and is the coordinator. `xdis2 coordinator move` there brings \
             it back"
        ),
        Err(error) if !force => {
            return Err(error.context(format!(
                "{host} does not say whether it has the ledger. --force takes it back all the same"
            )));
        }
        _ => {}
    }
    let queue: Vec<Queued> = serde_json::from_str(&moved.queue)?;
    stay(env, store, &queue)?;
    println!("The coordinator is here again.");
    Ok(exit::OK)
}

fn take(env: &Env, check: bool) -> Result<i32> {
    let mut text = Vec::new();
    std::io::stdin().read_to_end(&mut text)?;
    let manifest: Manifest = serde_json::from_slice(&text)?;
    let here = here(env)?;
    let mut answer = if check {
        handover::check(&here, &manifest)?
    } else {
        handover::take(&here, &manifest)?
    };
    if !check {
        // It is the coordinator already, so what fails from here on is only said.
        let mut store = env.store()?;
        if let Err(error) = crate::queue::enqueue(env, &mut store, &manifest.token, &manifest.queue)
        {
            let jobs: Vec<_> = manifest.queue.iter().map(|q| q.job.to_string()).collect();
            answer.notes.push(format!(
                "xq there did not take the jobs: {error:#}. Run each with `xdis2 job run`: {}",
                jobs.join(", ")
            ));
        }
        if let Err(error) = crate::fleet::start(env) {
            answer.notes.push(format!("{error:#}"));
        }
    }
    println!("{}", serde_json::to_string(&answer)?);
    Ok(exit::OK)
}
