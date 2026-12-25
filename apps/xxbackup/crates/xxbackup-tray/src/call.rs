//! The connection to the service.

use crate::state::Known;
use crate::{Happened, Scope};
use serde::de::DeserializeOwned;
use std::path::{Path, PathBuf};
use std::sync::mpsc::Sender;
use std::thread;
use std::time::Duration;
use xb_proto::{Call, Client, Job, Push};

const NAME: &str = "xxbackup-tray";
const AGAIN: Duration = Duration::from_secs(5);
/// Jobs that ended, to look for the last of each plan.
const HISTORY: usize = 200;

/// The program that came with this one, or else the one that is installed.
pub fn program(name: &str) -> PathBuf {
    let beside = std::env::current_exe().ok();
    let beside = beside.map(|program| program.with_file_name(name));
    let beside = beside.filter(|program| program.exists());
    beside.unwrap_or_else(|| name.into())
}

pub fn ask<T: DeserializeOwned>(socket: &Path, call: Call) -> Result<T, String> {
    let client = Client::connect(socket, NAME);
    let answer = client.and_then(|mut client| client.call(call));
    answer.map_err(|error| error.to_string())
}

/// Ask for all but the jobs that run.
pub fn load(socket: &Path, known: &mut Known) -> Result<(), String> {
    known.plans = ask(socket, Call::Plans)?;
    known.history = ask(
        socket,
        Call::History {
            plan: None,
            before: None,
            limit: HISTORY,
        },
    )?;
    Ok(())
}

/// Tell what happens in the service, and connect again when it comes back.
pub fn listen(scope: Scope, events: &Sender<Happened>) {
    loop {
        let mut why = String::from("HOME is not set");
        for socket in scope.sockets() {
            match attend(&socket, events) {
                Ok(()) => return,
                Err(error) => why = error,
            }
        }
        if events.send(Happened::Offline(why)).is_err() {
            return;
        }
        thread::sleep(AGAIN);
    }
}

/// Good when nobody listens any more.
fn attend(socket: &Path, events: &Sender<Happened>) -> Result<(), String> {
    let mut client = Client::connect(socket, NAME).map_err(|error| error.to_string())?;
    let jobs: Vec<Job> = client
        .call(Call::Subscribe)
        .map_err(|error| error.to_string())?;
    if events.send(Happened::Online(socket.into(), jobs)).is_err() {
        return Ok(());
    }
    loop {
        let event = match client.push().map_err(|error| error.to_string())? {
            Push::Job(job) => Happened::Job(job),
            Push::Overdue { .. } => Happened::Look,
            _ => continue,
        };
        if events.send(event).is_err() {
            return Ok(());
        }
    }
}
