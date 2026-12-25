use std::ffi::OsString;
use std::path::PathBuf;
use std::time::Duration;

use anyhow::{Result, bail, ensure};
use clap::{Parser, ValueEnum};
use serde::{Deserialize, Serialize};
use x_term::ColorChoice;
use x_time::When;
use x_time::jiff::Zoned;

pub const VERSION: &str = concat!(env!("CARGO_PKG_VERSION"), " (", env!("XT_GIT"), ")");

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, ValueEnum)]
pub enum Progress {
    #[default]
    Auto,
    Always,
    Never,
    Json,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub enum Notify {
    Desktop,
    Topic(String),
}

fn notification(value: &str) -> Result<Notify> {
    if value == "desktop" {
        return Ok(Notify::Desktop);
    }
    if let Some(topic) = value.strip_prefix("ntfy:")
        && !topic.is_empty()
        && topic.len() <= 64
        && topic
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
    {
        return Ok(Notify::Topic(topic.into()));
    }
    bail!("use desktop or ntfy:TOPIC (letters, digits, underscores, or hyphens)");
}

#[derive(Debug, Parser)]
#[command(
    name = "xt",
    version = VERSION,
    about = "Run commands on a timer, a schedule, or a file change",
    override_usage = "xt [OPTIONS] [WHEN | every INTERVAL | on PATH...] [-x | -- COMMAND...]\n       xt {ls | cancel ID | log ID}",
    after_help = "WHEN accepts 25m, +1h30m, 00:00, tomorrow 09:00, or an ISO date.\nWith a time but no command, xt counts down. With no arguments it is a stopwatch."
)]
pub struct Cli {
    /// Time, trigger and paths, or a detached-timer operation
    #[arg(value_name = "WHEN")]
    pub schedule: Vec<OsString>,

    /// Command and its arguments
    #[arg(last = true, num_args = 1.., value_name = "COMMAND")]
    pub command: Vec<OsString>,

    /// Start the command arguments (equivalent to --)
    #[arg(short = 'x', num_args = 1.., allow_hyphen_values = true, conflicts_with = "command", value_name = "COMMAND")]
    pub execute: Vec<OsString>,

    /// Stop the command after this duration
    #[arg(short = 'k', long, value_parser = x_time::parse_duration)]
    pub timeout: Option<Duration>,

    /// Time between sending TERM and KILL
    #[arg(long, default_value = "10s", value_parser = x_time::parse_duration)]
    pub grace: Duration,

    /// Exclude suspended time from duration timers
    #[arg(long)]
    pub awake: bool,

    /// Skip an absolute timer missed during suspend or a clock jump
    #[arg(long)]
    pub skip_missed: bool,

    /// Run a timer more than 24 hours away without an interactive prompt
    #[arg(short = 'y', long)]
    pub yes: bool,

    /// Launch repeat runs even when another run is active
    #[arg(long)]
    pub overlap: bool,

    /// Stop after launching N runs
    #[arg(long, value_parser = clap::value_parser!(u64).range(1..))]
    pub count: Option<u64>,

    /// Stop launching repeat runs at this time
    #[arg(long, value_name = "TIME", value_parser = |input: &str| x_time::parse_time(input, &x_time::now()))]
    pub until: Option<Zoned>,

    /// Watch output and highlight changes between runs
    #[arg(long)]
    pub diff: bool,

    /// Stop the watch when output changes
    #[arg(long)]
    pub exit_on_change: bool,

    /// Stop the watch after a successful run
    #[arg(long)]
    pub exit_on_success: bool,

    /// Restart a file-triggered command on another change
    #[arg(long)]
    pub restart: bool,

    /// Include paths ignored by .gitignore
    #[arg(long)]
    pub all: bool,

    /// Hand a one-shot job to the user service manager
    #[arg(long)]
    pub detach: bool,

    /// Notify the desktop when the command ends
    #[arg(short = 'n', conflicts_with = "notify")]
    pub desktop: bool,

    /// Notify the desktop or an ntfy topic (use --notify=TARGET)
    #[arg(long, num_args = 0..=1, require_equals = true, default_missing_value = "desktop", value_parser = notification)]
    pub notify: Option<Notify>,

    /// Show what would run
    #[arg(long)]
    pub dry_run: bool,

    /// Suppress informational messages
    #[arg(short, long)]
    pub quiet: bool,

    /// Report starts and skipped runs
    #[arg(short, long)]
    pub verbose: bool,

    /// Choose the progress display
    #[arg(long, value_enum, default_value = "auto")]
    pub progress: Progress,

    /// Choose when to use color
    #[arg(long, default_value = "auto")]
    pub color: ColorChoice,

    /// Print this tool's page for language models
    #[arg(long, exclusive = true)]
    pub help_llm: bool,
}

#[derive(Debug)]
pub enum Action {
    Timer(Option<When>),
    Files(Vec<PathBuf>),
    List,
    Cancel(String),
    Log(String),
}

impl Cli {
    pub fn cmd(&self) -> &[OsString] {
        if self.execute.is_empty() {
            &self.command
        } else {
            &self.execute
        }
    }

    pub fn notification(&self) -> Option<Notify> {
        if self.desktop {
            Some(Notify::Desktop)
        } else {
            self.notify.clone()
        }
    }

    pub fn watch_output(&self) -> bool {
        self.diff || self.exit_on_change || self.exit_on_success
    }

    pub fn action(&self, now: &Zoned) -> Result<Action> {
        let action = match self.schedule.first().and_then(|s| s.to_str()) {
            Some("on") => {
                ensure!(self.schedule.len() > 1, "on needs at least one path");
                Action::Files(self.schedule[1..].iter().map(PathBuf::from).collect())
            }
            Some("ls") => {
                ensure!(self.schedule.len() == 1, "usage: xt ls");
                Action::List
            }
            Some(operation @ ("cancel" | "log")) => {
                ensure!(self.schedule.len() == 2, "usage: xt {operation} ID");
                let id = self.schedule[1].to_str().unwrap_or_default();
                ensure!(crate::detached::valid_id(id), "invalid timer ID {id:?}");
                if operation == "cancel" {
                    Action::Cancel(id.into())
                } else {
                    Action::Log(id.into())
                }
            }
            None if self.schedule.is_empty() => Action::Timer(None),
            _ => {
                let pieces: Option<Vec<&str>> = self.schedule.iter().map(|s| s.to_str()).collect();
                let Some(pieces) = pieces else {
                    bail!("a time must be UTF-8")
                };
                let text = pieces.join(" ");
                Action::Timer(Some(match text.strip_prefix('+') {
                    Some(delay) => When::After(x_time::parse_duration(delay)?),
                    None => x_time::parse(&text, now)?,
                }))
            }
        };
        let has_cmd = !self.cmd().is_empty();
        let repeat = matches!(&action, Action::Timer(Some(When::Every(_))));
        let files = matches!(&action, Action::Files(_));
        let one_shot = matches!(&action, Action::Timer(Some(When::At(_) | When::After(_))));
        let management = matches!(&action, Action::List | Action::Log(_) | Action::Cancel(_));
        ensure!(
            !management || !has_cmd,
            "a detached-timer operation takes no command"
        );
        ensure!(
            has_cmd || !(repeat || files || self.detach || self.timeout.is_some()),
            "this operation needs a command after -x or --"
        );
        ensure!(!self.detach || one_shot, "--detach needs a one-shot timer");
        ensure!(
            !self.detach || !self.awake,
            "--awake is available for foreground timers"
        );
        ensure!(
            !self.skip_missed || matches!(action, Action::Timer(Some(When::At(_)))),
            "--skip-missed needs an absolute start time"
        );
        ensure!(
            repeat || !(self.overlap || self.until.is_some() || self.watch_output()),
            "--overlap, --until, and output-watch options need every"
        );
        ensure!(
            !self.overlap || !self.watch_output(),
            "output watches cannot overlap"
        );
        ensure!(
            repeat || files || self.count.is_none(),
            "--count needs every or on"
        );
        ensure!(
            files || !(self.restart || self.all),
            "--restart and --all need on"
        );
        Ok(action)
    }
}

#[cfg(test)]
mod docs_tests {
    use clap::CommandFactory;

    #[test]
    fn man_page_and_completions() {
        x_docs::check(super::Cli::command(), include_str!("../man/xt.roff"));
    }
}
