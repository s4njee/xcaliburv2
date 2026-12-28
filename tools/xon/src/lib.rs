//! Execute an argument vector on a selection of fleet hosts.

mod fleet;
mod output;
mod process;

use std::collections::BTreeSet;
use std::ffi::OsString;
use std::io::{self, Write};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::{Arc, mpsc};
use std::thread;

use anyhow::{Context, Result, ensure};
use clap::Parser;
use x_hosts::{Hosts, ssh};
use x_term::event::Events;

use fleet::{ResultData, Stage, Work, Worker};
use output::{Event, Output, Progress};
use process::{Control, INTERRUPTED, Signals};

const VERSION: &str = concat!(env!("CARGO_PKG_VERSION"), " (", env!("XON_GIT"), ")");

#[derive(Parser)]
#[command(
    name = "xon",
    version = VERSION,
    about = "Run a command on many hosts at once",
    override_usage = "xon [OPTIONS] HOSTS -- COMMAND [ARG...]\n       xon [OPTIONS] HOSTS --check TOOL...",
    after_help = "HOSTS is all, a host name, @group, or a comma-separated selector such as all,-laptop."
)]
struct Cli {
    /// Host selector from hosts.toml
    #[arg(value_name = "HOSTS", required = true, allow_hyphen_values = true)]
    selector: Option<String>,

    /// Executable and arguments passed after --
    #[arg(last = true, value_name = "COMMAND", num_args = 1.., required_unless_present = "check")]
    command: Vec<OsString>,

    /// Copy a regular file into the run directory using its basename (repeatable)
    #[arg(long, value_name = "FILE", conflicts_with = "check")]
    put: Vec<PathBuf>,

    /// Show the installed tool paths and versions
    #[arg(long, value_name = "TOOL", num_args = 1.., conflicts_with = "command")]
    check: Vec<String>,

    /// Stream interleaved lines with a host label
    #[arg(long)]
    prefix: bool,

    /// Choose when to report job progress
    #[arg(long, value_enum, default_value = "auto")]
    progress: Progress,

    /// Print the selected hosts and operation without running it
    #[arg(short = 'n', long)]
    dry_run: bool,

    /// Suppress the summary when every host succeeds
    #[arg(short, long, conflicts_with = "verbose")]
    quiet: bool,

    /// Report staging and completion as each host finishes
    #[arg(short, long)]
    verbose: bool,

    /// Print this tool's page for language models
    #[arg(long, exclusive = true)]
    help_llm: bool,
}

impl Cli {
    fn validate(&self) -> Result<()> {
        if let Some(program) = self.command.first() {
            ensure!(!program.is_empty(), "the command name is empty");
        }
        let names: BTreeSet<_> = self.check.iter().map(String::as_str).collect();
        for name in &names {
            ensure!(!name.is_empty(), "the tool name is empty");
            ensure!(
                !name
                    .strip_suffix(".version")
                    .is_some_and(|stem| names.contains(stem)),
                "conflicting fingerprint tool name {name:?}"
            );
        }
        ensure!(names.len() == self.check.len(), "duplicate tool in --check");
        Ok(())
    }
}

pub fn main() -> ExitCode {
    let cli = match Cli::try_parse() {
        Ok(cli) => cli,
        Err(error) => {
            let _ = error.print();
            return ExitCode::from(error.exit_code() as u8);
        }
    };
    if cli.help_llm {
        return ExitCode::from(x_term::llm::print(include_str!("../../../docs/llm/xon.md")) as u8);
    }
    if let Err(error) = cli.validate() {
        return ExitCode::from(report_error(&cli, 2, &format!("{error:#}")) as u8);
    }
    let code = run(&cli).unwrap_or_else(|error| report_error(&cli, 1, &format!("{error:#}")));
    ExitCode::from(code as u8)
}

fn report_error(cli: &Cli, code: i32, message: &str) -> i32 {
    if matches!(cli.progress, Progress::Json) {
        let mut events = Events::new(io::stdout().lock(), "xon", VERSION, None);
        let _ = events.start(&[]);
        let _ = events.error("xon", message, &[]);
        let _ = events.done(code, &[]);
    } else {
        eprintln!("xon: {message}");
    }
    code
}

fn run(cli: &Cli) -> Result<i32> {
    let hosts = Hosts::load()?.with_context(|| {
        let where_ = x_hosts::default_path()
            .map_or_else(|| "hosts.toml".into(), |p| p.display().to_string());
        format!("no host configuration at {where_}")
    })?;
    let selector = cli.selector.as_deref().unwrap_or_default();
    let picked = match hosts.select(selector) {
        Ok(picked) if !picked.is_empty() => picked,
        Ok(_) => {
            return Ok(report_error(
                cli,
                2,
                &format!("selector {selector:?} matches no hosts"),
            ));
        }
        Err(error) => return Ok(report_error(cli, 2, &error.to_string())),
    };
    if cli.dry_run {
        return dry_run(cli, &picked);
    }
    if picked.iter().any(|h| !h.is_local()) {
        ssh::write_host_options(&hosts)?;
    }
    let root = tempfile::Builder::new()
        .prefix("xon-")
        .rand_bytes(20)
        .tempdir()?;
    let stage = (!cli.put.is_empty())
        .then(|| Stage::new(root.path(), &cli.put))
        .transpose()?;
    let work = if cli.check.is_empty() {
        Work::Exec {
            argv: &cli.command,
            stage: stage.as_ref(),
        }
    } else {
        Work::Check(&cli.check)
    };
    let control = Arc::new(Control::default());
    let _signals = Signals::start(control.clone())?;
    let mut output = Output::new(&picked, io::stdout().lock(), io::stderr().lock(), cli);
    output.start()?;
    let stream = cli.prefix || matches!(cli.progress, Progress::Json);
    let mut results: Vec<ResultData> = (0..picked.len()).map(|_| ResultData::default()).collect();
    let mut failure = None;
    thread::scope(|scope| {
        let (send, receive) = mpsc::sync_channel(128);
        for (index, host) in picked.iter().copied().enumerate() {
            let tx = send.clone();
            let work = &work;
            let control = &control;
            let root = root.path();
            scope.spawn(move || {
                let worker = Worker {
                    index,
                    host,
                    root,
                    control,
                    send: &tx,
                    streaming: stream,
                };
                let result = worker.run(work);
                let _ = tx.send(Event::Done(index, result));
            });
        }
        drop(send);
        for event in receive {
            let reported = match event {
                Event::Start(host) => output.host_started(host),
                Event::Output {
                    host,
                    stream,
                    bytes,
                } => output.chunk(host, stream, &bytes),
                Event::Note(host, text) => output.note(host, &text),
                Event::Done(host, result) => {
                    results[host] = result;
                    output.finished(host, &results[host])
                }
            };
            if let Err(error) = reported
                && failure.is_none()
            {
                failure = Some(error);
                control.stop();
            }
        }
    });
    if let Some(error) = failure {
        return Err(error).context("write command output");
    }
    let code = if control.stopped() {
        INTERRUPTED
    } else {
        results.iter().map(|r| r.code).max().unwrap_or(0)
    };
    output.finish(&mut results, code)?;
    Ok(code)
}

fn dry_run(cli: &Cli, picked: &[&x_hosts::Host]) -> Result<i32> {
    let describe = |args: &[OsString]| {
        args.iter()
            .map(|arg| format!("{arg:?}"))
            .collect::<Vec<_>>()
            .join(" ")
    };
    let operation = if cli.check.is_empty() {
        format!("run {}", describe(&cli.command))
    } else {
        format!("check {}", cli.check.join(", "))
    };
    let input = if cli.put.is_empty() {
        String::new()
    } else {
        let paths: Vec<_> = cli
            .put
            .iter()
            .map(|path| path.as_os_str().to_owned())
            .collect();
        format!(" after staging {}", describe(&paths))
    };
    if matches!(cli.progress, Progress::Json) {
        let mut events = Events::new(io::stdout().lock(), "xon", VERSION, None);
        events.start(&[])?;
        for host in picked {
            events.item(&[
                ("host", host.name.clone().into()),
                ("plan", format!("{operation}{input}").into()),
            ])?;
        }
        events.done(0, &[])?;
    } else {
        let mut out = io::stdout().lock();
        for host in picked {
            writeln!(out, "{}  {operation}{input}", host.name)?;
        }
    }
    Ok(0)
}

#[cfg(test)]
mod docs_tests {
    use clap::CommandFactory;

    #[test]
    fn man_page_and_completions() {
        x_docs::check(super::Cli::command(), include_str!("../man/xon.roff"));
    }
}
