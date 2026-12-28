//! The xt command and its scheduling engine (plan.md E4).

// A reader that stops early, as in `| head`, causes no panic.
#[macro_use(println)]
extern crate x_term;

mod cli;
mod clock;
mod detached;
mod file_watch;
mod notification;
mod process;
mod timer;
mod ui;

use std::ffi::OsString;
use std::io::IsTerminal;
use std::process::ExitCode;

use anyhow::Result;
use clap::{CommandFactory, Parser, error::ErrorKind};
use x_term::event::Kind;
use x_time::{When, jiff::Zoned};

use cli::{Action, Cli, Notify};
use clock::{Clock, TICK};
use process::{Outcome, Running, Signals};
use ui::Status;

pub fn main() -> ExitCode {
    entry(false)
}

pub fn multicall_main() -> ExitCode {
    entry(true)
}

fn entry(multicall: bool) -> ExitCode {
    let mut args: Vec<OsString> = std::env::args_os().collect();
    if args.get(1).is_some_and(|arg| arg == "__run-detached") {
        let result = if args.len() == 3 {
            detached::run(std::path::Path::new(&args[2]))
        } else {
            Err(anyhow::anyhow!("invalid detached timer invocation"))
        };
        return match result {
            Ok(code) => ExitCode::from(code as u8),
            Err(error) => {
                eprintln!("xt: {error:#}");
                ExitCode::FAILURE
            }
        };
    }
    // Normalize the first separator so that every following token, even another "--",
    // is an argument for the child.
    if let Some(separator) = args.iter().position(|arg| arg == "-x" || arg == "--") {
        if args.len() == separator + 1 {
            let _ = Cli::command()
                .error(
                    ErrorKind::MissingRequiredArgument,
                    "expected a command after the separator",
                )
                .print();
            return ExitCode::from(2);
        }
        args[separator] = "--".into();
    }
    let cli = match Cli::try_parse_from(args) {
        Ok(cli) => cli,
        Err(error) => {
            let _ = error.print();
            return ExitCode::from(error.exit_code() as u8);
        }
    };
    if cli.help_llm {
        return ExitCode::from(x_term::llm::print(include_str!("../../../docs/llm/xt.md")) as u8);
    }
    let now = x_time::now();
    let action = cli.action(&now);
    let payload = !cli.cmd().is_empty() && !cli.detach && !cli.dry_run
        || matches!(action, Ok(Action::List | Action::Log(_)));
    let mut status = Status::new(&cli, payload);
    let action = match action {
        Ok(action) => action,
        Err(error) => {
            status.error(&error.to_string());
            return ExitCode::from(2);
        }
    };
    status.emit(Kind::Start, &[]);
    let result = Signals::new()
        .map_err(anyhow::Error::from)
        .and_then(|signals| {
            let mut runtime = Runtime {
                cli: &cli,
                status: &mut status,
                signals: &signals,
                clock: Clock::for_awake(cli.awake),
                notifications: Vec::new(),
            };
            let result = runtime.run(action, now, multicall);
            runtime.finish_notifications();
            result
        });
    let code = match result {
        Ok(code) => code,
        Err(error) => {
            status.error(&format!("{error:#}"));
            1
        }
    };
    status.done(code);
    ExitCode::from(code as u8)
}

struct Runtime<'a> {
    cli: &'a Cli,
    status: &'a mut Status,
    signals: &'a Signals,
    clock: Clock,
    notifications: Vec<Running>,
}

impl Runtime<'_> {
    fn run(&mut self, action: Action, now: Zoned, multicall: bool) -> Result<i32> {
        if self.cli.dry_run {
            let schedule = match &action {
                Action::Timer(Some(when)) => x_time::format(when, &now),
                Action::Timer(None) => if self.cli.cmd().is_empty() {
                    "stopwatch"
                } else {
                    "now"
                }
                .into(),
                Action::Files(paths) => format!("on {:?}", paths),
                Action::List => "list detached timers".into(),
                Action::Cancel(id) => format!("cancel {id}"),
                Action::Log(id) => format!("show log for {id}"),
            };
            let cmd = self.cli.cmd();
            if cmd.is_empty() {
                self.status.message(&schedule);
            } else {
                self.status
                    .message(&format!("{schedule}: {}", describe(cmd)));
            }
            return Ok(0);
        }
        match action {
            Action::List => detached::list(),
            Action::Cancel(id) => detached::cancel(&id),
            Action::Log(id) => detached::log(&id),
            Action::Files(paths) => file_watch::run(&paths, self),
            Action::Timer(Some(When::Every(interval))) => timer::repeat(interval, self),
            Action::Timer(None) if self.cli.cmd().is_empty() => {
                // Nobody could stop it.
                if !std::io::stdin().is_terminal() && !std::io::stderr().is_terminal() {
                    self.status
                        .error("the stopwatch needs a terminal; give a time or a command");
                    return Ok(2);
                }
                ui::stopwatch(self.clock, self.signals, self.status)
            }
            Action::Timer(when) => timer::once(when, &now, self, multicall),
        }
    }

    fn spawn(&mut self, args: &[OsString], input: bool, capture: bool) -> Result<Running> {
        self.status.trace(&format!("start {}", describe(args)));
        Running::spawn(
            process::command(args),
            self.clock,
            self.cli.timeout,
            input,
            capture,
        )
    }

    fn completed(&mut self, outcome: &Outcome) {
        let body = notification::result(outcome);
        self.status.emit(
            Kind::Item,
            &[
                ("exit_code", outcome.code.into()),
                ("duration_ms", (outcome.duration.as_millis() as u64).into()),
            ],
        );
        if let Some(target) = self.cli.notification() {
            self.notify(&target, "xt command completed", &body);
        }
    }

    fn notify(&mut self, target: &Notify, title: &str, body: &str) {
        if self.signals.received().is_some() {
            return;
        }
        let url = x_config::var_string("xt", "NTFY_URL", &[]);
        match notification::start(target, title, body, url.as_deref()) {
            Ok(job) => self.notifications.push(job),
            Err(error) => self.status.warning(&format!("notification: {error:#}")),
        }
    }

    fn poll_notifications(&mut self) {
        let mut i = 0;
        while i < self.notifications.len() {
            let polled = (|| {
                let now = Clock::Awake.now()?;
                if let Some(signal) = self.signals.received() {
                    self.notifications[i].stop(signal, now, TICK, Some(20));
                }
                self.notifications[i].poll(now, TICK)
            })();
            match polled {
                Ok(None) => i += 1,
                Ok(Some(outcome)) => {
                    self.notifications.swap_remove(i);
                    if outcome.code != 0 && self.signals.received().is_none() {
                        self.status
                            .warning(&format!("notification exited with status {}", outcome.code));
                    }
                }
                Err(error) => {
                    self.notifications.swap_remove(i);
                    self.status.warning(&format!("notification: {error:#}"));
                }
            }
        }
    }

    fn finish_notifications(&mut self) {
        while !self.notifications.is_empty() {
            self.poll_notifications();
            if !self.notifications.is_empty() {
                std::thread::sleep(TICK);
            }
        }
    }
}

fn describe(args: &[OsString]) -> String {
    args.iter()
        .map(|arg| format!("{arg:?}"))
        .collect::<Vec<_>>()
        .join(" ")
}
