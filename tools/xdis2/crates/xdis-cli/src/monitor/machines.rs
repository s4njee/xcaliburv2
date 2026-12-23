//! `a` adds a machine and `x` removes one (backlog.md G16.3), with the `fleet` commands.

use std::ffi::OsString;
use std::io::{BufRead, BufReader, Read};
use std::process::Stdio;
use std::sync::mpsc;

use anyhow::{Context, Result};
use crossterm::event::KeyCode;
use xdis_core::{TaskKind, TaskState};
use xdis_monitor::Model;

use super::link::{Target, argv};

enum Said {
    Line(String),
    End(Result<(), String>),
}

enum Dialog {
    /// The machines that `fleet add` can add.
    Choose {
        names: Vec<String>,
        row: usize,
    },
    /// The steps of an addition.
    Steps,
    Remove(String),
}

struct Adding {
    name: String,
    lines: Vec<String>,
    ended: bool,
}

#[derive(Default)]
pub(super) struct Machines {
    dialog: Option<Dialog>,
    /// It goes on when its window is closed.
    adding: Option<Adding>,
    /// Lines of the command that runs: the list, or an addition.
    said: Option<mpsc::Receiver<Said>>,
}

impl Machines {
    pub fn is_open(&self) -> bool {
        self.dialog.is_some()
    }

    pub fn close(&mut self) -> bool {
        self.dialog.take().is_some()
    }

    /// `a`: shows the addition that runs, or asks which machine to add.
    pub fn add(&mut self, target: &Target) -> String {
        if self.said.is_some() {
            if self.adding.is_some() {
                self.dialog = Some(Dialog::Steps);
            }
            return String::new();
        }
        self.adding = None;
        self.run(target, argv(&["fleet", "add", "--json"]));
        "Reading hosts.toml…".into()
    }

    pub fn ask_to_remove(&mut self, name: &str) {
        self.dialog = Some(Dialog::Remove(name.to_owned()));
    }

    fn run(&mut self, target: &Target, command: Vec<OsString>) {
        let (send, receive) = mpsc::channel();
        self.said = Some(receive);
        let mut command = target.command(&command);
        std::thread::spawn(move || {
            let result = (|| -> Result<()> {
                let mut child = command
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped())
                    .spawn()?;
                let mut stderr = child.stderr.take().context("no stderr")?;
                let problem = std::thread::spawn(move || {
                    let mut text = Vec::new();
                    let _ = stderr.read_to_end(&mut text);
                    String::from_utf8_lossy(&text).trim().to_owned()
                });
                for line in BufReader::new(child.stdout.take().context("no stdout")?).lines() {
                    let _ = send.send(Said::Line(line?));
                }
                let status = child.wait()?;
                let problem = problem.join().unwrap_or_default();
                anyhow::ensure!(status.success(), "{problem}");
                Ok(())
            })();
            let _ = send.send(Said::End(result.map_err(|error| format!("{error:#}"))));
        });
    }

    /// What the command said since the last call, and a message for the status line.
    pub fn receive(&mut self) -> (bool, Option<String>) {
        let (mut changed, mut message) = (false, None);
        while let Some(said) = &self.said {
            let said = match said.try_recv() {
                Ok(said) => said,
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => {
                    Said::End(Err("the command ended without a result".into()))
                }
            };
            changed = true;
            if let Some(text) = self.hear(said) {
                message = Some(text);
            }
        }
        (changed, message)
    }

    fn hear(&mut self, said: Said) -> Option<String> {
        match (said, &mut self.adding) {
            (Said::Line(line), Some(adding)) => {
                adding.lines.push(line);
                None
            }
            (Said::Line(line), None) => {
                let names = serde_json::from_str::<serde_json::Value>(&line)
                    .ok()
                    .and_then(|list| serde_json::from_value(list["hosts"].clone()).ok());
                let Some(names) = names else {
                    return Some("This needs a newer xdis2 on the coordinator's machine".into());
                };
                self.dialog = Some(Dialog::Choose { names, row: 0 });
                Some(String::new())
            }
            (Said::End(result), Some(adding)) => {
                self.said = None;
                adding.ended = true;
                let name = &adding.name;
                match result {
                    Ok(()) => Some(format!("{name} is in the fleet")),
                    Err(problem) => {
                        adding.lines.extend(problem.lines().map(String::from));
                        Some(format!("{name} was not added; a shows the list again"))
                    }
                }
            }
            (Said::End(result), None) => {
                self.said = None;
                result.err()
            }
        }
    }

    /// A key in the open window. Returns a command that the caller sends.
    pub fn key(&mut self, key: KeyCode, target: &Target) -> Option<Vec<OsString>> {
        match (self.dialog.as_mut()?, key) {
            (Dialog::Choose { names, row }, KeyCode::Up | KeyCode::Down) => {
                let step = if key == KeyCode::Up { -1 } else { 1 };
                let last = names.len().saturating_sub(1);
                *row = row.saturating_add_signed(step).min(last);
            }
            (Dialog::Choose { names, row }, KeyCode::Enter) => {
                let name = names.get(*row)?.clone();
                self.run(target, argv(&["fleet", "add", &name]));
                self.adding = Some(Adding {
                    name,
                    lines: Vec::new(),
                    ended: false,
                });
                self.dialog = Some(Dialog::Steps);
            }
            (Dialog::Remove(name), KeyCode::Char('y' | 'n')) => {
                let mut command = argv(&["fleet", "remove", name]);
                if key == KeyCode::Char('n') {
                    command.push("--now".into());
                }
                self.dialog = None;
                return Some(command);
            }
            _ => {}
        }
        None
    }

    pub fn window(&self, model: &Model) -> Option<(String, Vec<String>)> {
        Some(match self.dialog.as_ref()? {
            Dialog::Choose { names, .. } if names.is_empty() => (
                " Add a machine  ·  Esc closes ".into(),
                vec![
                    "Every other machine in hosts.toml encodes already.".into(),
                    "For a new one: xdis2 fleet add NAME --ssh DESTINATION".into(),
                ],
            ),
            Dialog::Choose { names, row } => {
                let line = |(n, name): (usize, &String)| {
                    format!("{} {name}", if n == *row { "▸" } else { " " })
                };
                let mut lines: Vec<_> = names.iter().enumerate().map(line).collect();
                lines.push(String::new());
                lines.push("↑↓ choose   Enter checks it, copies xdis2 to it and adds it".into());
                (" Add a machine  ·  Esc closes ".into(), lines)
            }
            Dialog::Steps => {
                let adding = self.adding.as_ref()?;
                let title = format!(" Add {}  ·  Esc closes ", adding.name);
                let mut lines = adding.lines.clone();
                if !adding.ended {
                    lines.push("… it goes on when this window is closed".into());
                }
                (title, lines)
            }
            Dialog::Remove(name) => {
                let title = format!(" Remove {name}?  ·  Esc keeps it ");
                (title, question(model, name))
            }
        })
    }
}

/// What a removal costs.
fn question(model: &Model, name: &str) -> Vec<String> {
    let jobs = model.state.jobs.values();
    let running: Vec<_> = jobs
        .flat_map(|job| &job.tasks)
        .filter(|task| {
            task.kind == TaskKind::Encode
                && task.state == TaskState::Running
                && task.host.as_deref() == Some(name)
        })
        .collect();
    let frames: u64 = running
        .iter()
        .filter_map(|task| task.progress.as_ref())
        .map(|progress| progress.frames)
        .sum();
    let mut lines = vec![
        "It leaves the fleet, and its xdis2 settings leave hosts.toml.".to_owned(),
        "The sources, chunks and scripts that xdis2 put there are deleted.".to_owned(),
        String::new(),
    ];
    if running.is_empty() {
        lines.push("It encodes nothing now.".into());
        lines.push(String::new());
        lines.push("y  remove it".into());
    } else {
        let count = match running.len() {
            1 => "1 chunk".to_owned(),
            n => format!("{n} chunks"),
        };
        lines.push(format!("It encodes {count}."));
        lines.push(String::new());
        lines.push("y  remove it when they are finished".into());
        lines.push(format!(
            "n  remove it now: other machines start them again, and {frames} frames are lost"
        ));
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;
    use xdis_wire::{MonitorTask, Progress};

    fn target() -> Target {
        Target::Local {
            executable: "/usr/bin/false".into(),
            socket: "s".into(),
            config: "c".into(),
            database: "d".into(),
        }
    }

    #[test]
    fn a_machine_is_chosen_and_its_steps_are_shown() {
        let mut machines = Machines::default();
        let model = Model::default();
        machines.hear(Said::Line(r#"{"hosts":["north","south"]}"#.into()));
        machines.key(KeyCode::Down, &target());
        let (_, lines) = machines.window(&model).unwrap();
        assert_eq!(&lines[..2], ["  north", "▸ south"]);
        assert!(machines.key(KeyCode::Enter, &target()).is_none());
        // The command that really ran says nothing here.
        machines.said = None;
        machines.hear(Said::Line("  ssh: Linux".into()));
        let (title, lines) = machines.window(&model).unwrap();
        assert!(title.contains("Add south") && lines[0] == "  ssh: Linux" && lines.len() == 2);
        let said = machines.hear(Said::End(Err("no runtime".into())));
        assert!(said.unwrap().starts_with("south was not added"));
        let (_, lines) = machines.window(&model).unwrap();
        assert_eq!(lines, ["  ssh: Linux", "no runtime"]);
    }

    #[test]
    fn a_removal_says_what_it_costs_and_needs_an_answer() {
        let mut machines = Machines::default();
        let mut model = Model::default();
        machines.ask_to_remove("north");
        let (_, lines) = machines.window(&model).unwrap();
        assert!(lines.contains(&"y  remove it".to_owned()), "{lines:?}");
        let mut job = crate::monitor::tests::job();
        job.tasks.push(MonitorTask {
            id: 1,
            ordinal: 1,
            kind: TaskKind::Encode,
            state: TaskState::Running,
            host: Some("north".into()),
            progress: Some(Progress {
                frames: 120,
                ..Progress::default()
            }),
        });
        model.state.jobs.insert(1, job);
        let (_, lines) = machines.window(&model).unwrap();
        assert!(lines.last().unwrap().contains("120 frames are lost"));
        assert!(machines.key(KeyCode::Enter, &target()).is_none() && machines.is_open());
        let command = machines.key(KeyCode::Char('n'), &target()).unwrap();
        assert_eq!(command, argv(&["fleet", "remove", "north", "--now"]));
        assert!(!machines.is_open());
    }
}
