//! One command tree for the parser, help, man pages and completions.

use clap::{Args, Command, ValueEnum, ValueHint, arg, builder::OsStringValueParser, value_parser};
use std::{ffi::OsString, path::PathBuf};

#[derive(Args)]
pub struct Options {
    /// Local repository path or configured name
    #[arg(long, global = true, value_name = "REPO")]
    pub repo: Option<PathBuf>,
    /// Read the password from FILE (reserved, currently unused)
    #[arg(long, global = true, value_name = "FILE")]
    pub password_file: Option<PathBuf>,
    /// Read the password from COMMAND's stdout (reserved, currently unused)
    #[arg(long, global = true, value_name = "COMMAND")]
    pub password_command: Option<OsString>,
    /// Stream one JSON object per job event to stdout
    #[arg(long, global = true)]
    pub json: bool,
    /// Suppress human-readable progress and summaries
    #[arg(long, short, global = true)]
    pub quiet: bool,
    /// Show job phases (-vv also shows individual entries)
    #[arg(long, short, global = true, action = clap::ArgAction::Count)]
    pub verbose: u8,
}

#[derive(Clone, Copy, ValueEnum)]
pub enum Outcome {
    Success,
    Partial,
    Failed,
    Cancelled,
}

const STUBS: &[(&str, &str)] = &[
    ("init", "Create a repository"),
    (
        "key",
        "List, add, remove, export or rotate keys and change passwords",
    ),
    ("backup", "Back up files, standard input or command output"),
    ("snapshots", "List and filter snapshots"),
    ("ls", "List paths in a snapshot"),
    ("find", "Search snapshots by name or hash"),
    ("diff", "Compare two snapshots"),
    ("restore", "Restore a snapshot or selected paths"),
    ("dump", "Stream a file or directory from a snapshot"),
    ("mount", "Mount snapshots read-only with FUSE"),
    ("stats", "Show repository size and deduplication statistics"),
    (
        "forget",
        "Select snapshots for removal under a retention policy",
    ),
    ("prune", "Remove unreferenced data and repack parts"),
    ("check", "Verify repository structure and stored data"),
    ("repair", "Rebuild an index or repair damaged snapshots"),
    ("copy", "Copy snapshots between repositories"),
    ("replicate", "Continuously replicate a repository"),
    (
        "rewrite",
        "Create a revised snapshot with selected paths removed",
    ),
    ("unlock", "Remove stale repository locks"),
    ("serve", "Serve a repository to remote clients"),
    ("import-tar", "Import a tar stream as a snapshot"),
    ("export", "Export a standalone snapshot to disk or tape"),
    ("drill", "Run a verification restore"),
    ("daemon", "Control the backup daemon"),
    ("plan", "Validate, import, export or compare backup plans"),
    ("role", "Print a repository access policy"),
];

pub fn command() -> Command {
    let cmd = Command::new("xxbackup")
        .version(env!("CARGO_PKG_VERSION"))
        .about("Back up files and restore snapshots")
        .after_help("Exit codes\n  0  Success\n  1  Fatal error, cancellation or invalid usage\n  3  Partial success (some entries failed)")
        .subcommand_required(true)
        .arg_required_else_help(true)
        .disable_help_subcommand(true)
        .subcommands(STUBS.iter().map(|&(name, about)| {
            Command::new(name)
                .about(format!("{about} (not yet implemented)"))
                .arg(arg!([OPERAND] ... "Reserved command arguments").value_parser(OsStringValueParser::new()))
        }))
        .subcommand(
            Command::new("fake-job")
                .about("Simulate a backup to test progress and exit codes without accessing files")
                .arg(arg!([PATH] "Entry name to report").default_value("example.txt")
                    .value_parser(value_parser!(PathBuf)).value_hint(ValueHint::FilePath))
                .arg(arg!(--outcome <STATUS> "Simulated job outcome")
                    .default_value("success").value_parser(value_parser!(Outcome))),
        );
    Options::augment_args(cmd)
}

#[cfg(test)]
mod docs_tests {
    #[test]
    fn man_pages_and_completions() {
        let cmd = super::command();
        cmd.clone().debug_assert();
        x_docs::check(cmd, include_str!("../../../man/xxbackup.roff"));
    }
}
