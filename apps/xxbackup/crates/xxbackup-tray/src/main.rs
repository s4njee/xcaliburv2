//! `xxbackup-tray`: how the backups are, in the tray of the desktop (GUI-10).
//! It has no window and no graphics libraries. The app is another program.

#![cfg_attr(not(target_os = "linux"), allow(dead_code))]

mod call;
mod icon;
mod state;
#[cfg(target_os = "linux")]
mod tray;

use std::path::PathBuf;
use std::process::ExitCode;
use xb_proto::Job;

const USAGE: &str = "Usage: xxbackup-tray [--user | --system]

Shows the state of the backups in the tray of the desktop, on Linux. Only one
runs for each user.

  --user       Use only the backup service of this user
  --system     Use only the backup service of this computer";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scope {
    /// That of the user, or else that of the computer.
    Any,
    User,
    System,
}

impl Scope {
    fn sockets(self) -> Vec<PathBuf> {
        let both = [(false, Self::System), (true, Self::User)];
        both.into_iter()
            .filter(|(_, other)| self != *other)
            .filter_map(|(system, _)| xb_proto::socket(system))
            .collect()
    }

    fn flag(self) -> Option<&'static str> {
        match self {
            Self::Any => None,
            Self::User => Some("--user"),
            Self::System => Some("--system"),
        }
    }
}

#[derive(Debug)]
pub enum Happened {
    Online(PathBuf, Vec<Job>),
    Offline(String),
    Job(Box<Job>),
    /// Plans can be others now, or some time has gone by.
    Look,
    /// What a click asked for did not work.
    Problem(String),
    Quit,
}

fn main() -> ExitCode {
    let mut args = std::env::args_os().skip(1);
    let scope = match (args.next().as_deref(), args.next()) {
        (None, None) => Scope::Any,
        (Some(flag), None) if flag == "--user" => Scope::User,
        (Some(flag), None) if flag == "--system" => Scope::System,
        (Some(flag), None) if flag == "--help" || flag == "-h" => {
            println!("{USAGE}");
            return ExitCode::SUCCESS;
        }
        _ => {
            eprintln!("{USAGE}");
            return ExitCode::from(2);
        }
    };
    match run(scope) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("xxbackup-tray: {error}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(not(target_os = "linux"))]
fn run(_: Scope) -> Result<(), String> {
    Err("there is a tray only on Linux".into())
}

#[cfg(target_os = "linux")]
fn run(scope: Scope) -> Result<(), String> {
    use std::sync::mpsc::channel;
    use std::time::Duration;

    let folder = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from);
    let _lock = match folder.map(|it| std::fs::File::create(it.join("xxbackup-tray.lock"))) {
        Some(Ok(file)) => match file.try_lock() {
            Err(std::fs::TryLockError::WouldBlock) => return Ok(()),
            _ => Some(file),
        },
        _ => None,
    };
    let (sender, events) = channel();
    let tray = tray::Tray::show(scope, sender.clone())?;
    let listener = sender.clone();
    std::thread::spawn(move || call::listen(scope, &listener));
    std::thread::spawn(move || {
        while sender.send(Happened::Look).is_ok() {
            std::thread::sleep(Duration::from_secs(60));
        }
    });
    let mut known = state::Known {
        offline: Some("it was not found yet".into()),
        ..state::Known::default()
    };
    let mut socket = None;
    while let Ok(event) = events.recv() {
        let look = match event {
            Happened::Online(at, jobs) => {
                socket = Some(at);
                known.offline = None;
                known.active.clear();
                for job in jobs {
                    known.follow(job);
                }
                true
            }
            Happened::Offline(why) => {
                socket = None;
                known.active.clear();
                known.offline = Some(why);
                false
            }
            Happened::Job(job) => known.follow(*job),
            Happened::Look => true,
            Happened::Problem(text) => {
                tell(&text);
                false
            }
            Happened::Quit => break,
        };
        if let (true, Some(socket)) = (look, &socket)
            && let Err(error) = call::load(socket, &mut known)
        {
            eprintln!("xxbackup-tray: {error}");
        }
        tray.update(|tray| tray.know(&known, socket.clone()));
    }
    tray.shutdown().wait();
    Ok(())
}

/// A message on the desktop, since a tray has no place for one.
#[cfg(target_os = "linux")]
fn tell(text: &str) {
    eprintln!("xxbackup-tray: {text}");
    let mut command = std::process::Command::new("notify-send");
    command.args(["--app-name=xxbackup", "--urgency", "critical", "--"]);
    command.args(["This did not work", text]);
    if let Ok(mut child) = command.spawn() {
        std::thread::spawn(move || child.wait());
    }
}
