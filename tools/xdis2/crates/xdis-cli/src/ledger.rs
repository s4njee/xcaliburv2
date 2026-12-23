//! `xdis2 ledger`: copies of the ledger, and the way back (backlog.md G23.1).

use std::path::PathBuf;

use anyhow::{Context, Result};
use x_term::{exit, fmt};
use xdis_fleet::daemon::backup::backups;
use xdis_pipeline::files;
use xdis_store::{Receipt, Store};

use crate::cli::Env;

#[derive(Debug, clap::Subcommand)]
pub(crate) enum LedgerCommand {
    /// Copy the ledger now. The coordinator does this once a day.
    Backup,
    /// List the copies, the newest first.
    List,
    /// Put a copy in the ledger's place, and find the files that were published after it.
    ///
    /// Stop the coordinator first. The ledger that is replaced is kept beside the new one.
    Restore {
        /// The copy [default: the newest]
        copy: Option<PathBuf>,
    },
}

pub(crate) fn run(env: &Env, command: LedgerCommand) -> Result<i32> {
    let database = env.database()?;
    let backups = backups(&env.config, &database);
    match command {
        LedgerCommand::Backup => {
            let (copy, problem) = backups.take()?;
            if let Some(problem) = problem {
                eprintln!("xdis2: {problem}");
            }
            println!("{}", copy.display());
        }
        LedgerCommand::List => {
            let copies = backups.copies();
            if copies.is_empty() {
                eprintln!("xdis2: no copies yet");
            }
            for copy in copies {
                println!(
                    "{}  {:>9}  {}",
                    xdis_store::when(&copy),
                    fmt::size(copy.size),
                    copy.path.display()
                );
            }
        }
        LedgerCommand::Restore { copy } => {
            let _lock =
                xdis_fleet::socket::lock_ledger(&database).context("stop the coordinator first")?;
            if database.exists() {
                let moved = Store::open_moved(backups.clone(), &database)
                    .ok()
                    .and_then(|store| store.moved().ok().flatten());
                if let Some(moved) = moved.filter(|moved| moved.away) {
                    anyhow::bail!(
                        "the ledger moved to {}, which coordinates the fleet now. If that machine \
                         is lost, `xdis2 coordinator keep --force` makes this one the coordinator \
                         again",
                        moved.host
                    );
                }
            }
            let copy = match copy {
                Some(copy) => copy,
                None => {
                    backups
                        .copies()
                        .into_iter()
                        .next()
                        .context("there is no copy to restore")?
                        .path
                }
            };
            let replaced = backups.restore(&copy)?;
            println!("restored {}", copy.display());
            if let Some(replaced) = replaced {
                println!("the ledger before it is {}", replaced.display());
            }
            let mut store = Store::open_with(backups.clone(), &database)?;
            let mut lost = 0;
            for receipt in backups.receipts() {
                if store.knows(&receipt)? {
                    continue;
                }
                let output = receipt.spec.output.display();
                match found(&receipt).and_then(|()| Ok(store.adopt(&receipt)?)) {
                    Ok(job) => println!("job {job} is published: {output}"),
                    Err(error) => {
                        lost += 1;
                        println!("not taken over: {output}: {error:#}");
                    }
                }
            }
            println!(
                "Titles that were added after this copy are no longer known. Add their folders \
                 again; finished episodes are not encoded twice."
            );
            if lost > 0 {
                return Ok(exit::PARTIAL);
            }
        }
    }
    Ok(exit::OK)
}

fn found(receipt: &Receipt) -> Result<()> {
    let (size, xxh3) = files::hash_file(&receipt.spec.output)?;
    anyhow::ensure!(
        (size, &xxh3) == (receipt.size, &receipt.xxh3),
        "it is not the file that was published"
    );
    Ok(())
}
