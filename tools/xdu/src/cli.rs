use std::ffi::OsString;
use std::fs::{self, File};
use std::io::{self, BufWriter, IsTerminal, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use anyhow::{Context, Result};
use clap::Parser;
use x_term::{ColorChoice, Theme, exit};
use xx_du::{ROOT, ScanOptions, SizeMode, Tree, ncdu};

use crate::app::{self, Settings, Source};
use crate::remote;
use crate::status::{Outcome, Progress, Scanned, Status};
use crate::target::Target;

const VERSION: &str = concat!(env!("CARGO_PKG_VERSION"), " (", env!("XDU_GIT"), ")");

#[derive(Parser)]
#[command(
    name = "xdu",
    version = VERSION,
    about = "Find what fills a disk: scan a folder in parallel and browse it by size"
)]
struct Cli {
    /// The folder to scan, here or on another machine
    #[arg(value_name = "PATH|HOST:PATH", default_value = ".")]
    target: OsString,

    /// Write the scan to FILE in ncdu's format (- for stdout) and don't browse it
    #[arg(short, long, value_name = "FILE")]
    output: Option<PathBuf>,

    /// Browse a scan from FILE (- for stdin), as xdu -o or ncdu -o wrote it
    #[arg(short, long, value_name = "FILE", conflicts_with = "target")]
    from: Option<PathBuf>,

    /// Scan other filesystems mounted below PATH too
    #[arg(long)]
    cross_filesystems: bool,

    /// Don't enter what matches GLOB: a name, or a full path if it has a slash
    #[arg(long, value_name = "GLOB", value_parser = pattern)]
    exclude: Vec<String>,

    /// Never trash or delete anything
    #[arg(short, long)]
    read_only: bool,

    /// Start with file lengths instead of the space used on disk
    #[arg(long)]
    apparent: bool,

    /// Scanning threads (0: twice the CPUs, at most 32)
    #[arg(long, value_name = "N", default_value_t = 0)]
    threads: usize,

    /// Show progress outside the browser; json writes events to stderr
    #[arg(long, value_enum, default_value_t)]
    progress: Progress,

    /// Use colours: auto, always or never
    #[arg(long, value_name = "WHEN", default_value = "auto")]
    color: ColorChoice,

    /// Print this tool's page for language models
    #[arg(long, exclusive = true)]
    help_llm: bool,
}

/// A failure with an exit code of its own.
#[derive(Debug)]
pub struct Failure {
    pub code: i32,
    message: String,
}

impl Failure {
    fn error(code: i32, message: impl Into<String>) -> anyhow::Error {
        anyhow::Error::new(Failure {
            code,
            message: message.into(),
        })
    }
}

impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for Failure {}

fn pattern(text: &str) -> Result<String, String> {
    glob::Pattern::new(text)
        .map(|_| text.to_owned())
        .map_err(|error| error.to_string())
}

pub fn main() -> ExitCode {
    let cli = Cli::parse();
    if cli.help_llm {
        return ExitCode::from(x_term::llm::print(include_str!("../../../docs/llm/xdu.md")) as u8);
    }
    let mut status = Status::new(cli.progress, cli.color, VERSION);
    let result = run(&cli, &mut status);
    ExitCode::from(status.finish(result) as u8)
}

fn run(cli: &Cli, status: &mut Status) -> Result<Outcome> {
    if cli.output.is_none() && !io::stdout().is_terminal() {
        return Err(Failure::error(
            exit::USAGE,
            "browsing needs a terminal; use -o FILE (or -o -) to write the scan",
        ));
    }
    if let Some(file) = &cli.from {
        status.start(&file.to_string_lossy());
        let tree = import(file)?;
        let why = "This is a saved list: nothing in it can be changed from here";
        return show(cli, status, tree, String::new(), why);
    }
    status.start(&cli.target.to_string_lossy());
    let mut path = match Target::parse(&cli.target)? {
        Target::Local(path) => path,
        Target::Remote { host, path } => {
            let request = remote::Request {
                host: &host,
                path: &path,
                cross_filesystems: cli.cross_filesystems,
                exclude: &cli.exclude,
                threads: cli.threads,
            };
            match remote::fetch(&request, status).map_err(|error| {
                match error.is::<io::Error>() {
                    true => error,
                    false => Failure::error(exit::UNAVAILABLE, format!("{error:#}")),
                }
            })? {
                Some(export) => {
                    let tree = ncdu::import(&export)
                        .with_context(|| format!("{host} sent a list that cannot be read"))?;
                    let why = "This is another machine's list: nothing can be changed from here";
                    return show(cli, status, tree, format!("{host}:"), why);
                }
                // This machine, by its name in hosts.toml.
                None => home_relative(path),
            }
        }
    };
    if path.as_os_str().is_empty() {
        path = ".".into();
    }
    let meta = fs::metadata(&path).with_context(|| format!("cannot scan {}", path.display()))?;
    if !meta.is_dir() {
        let message = format!("{} is not a folder", path.display());
        return Err(Failure::error(exit::USAGE, message));
    }
    let options = ScanOptions {
        one_filesystem: !cli.cross_filesystems,
        exclude: cli.exclude.clone(),
        threads: cli.threads,
        ..ScanOptions::default()
    };
    if cli.output.is_some() {
        let tree = scan(&path, &options, status)?;
        return write(cli, &tree);
    }
    let why = cli
        .read_only
        .then_some("--read-only: nothing can be changed");
    browse(cli, status, Source::Scan(path, options), String::new(), why)
}

/// As ssh would have it: relative to the home folder.
fn home_relative(path: PathBuf) -> PathBuf {
    match std::env::var_os("HOME") {
        Some(home) if path.is_relative() => Path::new(&home).join(path),
        _ => path,
    }
}

/// Browse or write out a finished list.
fn show(
    cli: &Cli,
    status: &mut Status,
    tree: Tree,
    host: String,
    read_only: &'static str,
) -> Result<Outcome> {
    if cli.output.is_some() {
        return write(cli, &tree);
    }
    browse(
        cli,
        status,
        Source::Finished(Box::new(tree)),
        host,
        Some(read_only),
    )
}

fn browse(
    cli: &Cli,
    status: &mut Status,
    source: Source,
    host: String,
    read_only: Option<&'static str>,
) -> Result<Outcome> {
    status.clear();
    let settings = Settings {
        theme: Theme::detect(true, cli.color, Some("XDU_COLORS")),
        mode: match cli.apparent {
            true => SizeMode::Apparent,
            false => SizeMode::Allocated,
        },
        host,
        read_only,
    };
    let code = match app::browse(source, settings).context("the terminal")? {
        true => exit::OK,
        false => exit::INTERRUPTED,
    };
    Ok(Outcome {
        code,
        ..Outcome::default()
    })
}

fn scan(path: &Path, options: &ScanOptions, status: &mut Status) -> Result<Tree> {
    let cancel = Arc::new(AtomicBool::new(false));
    for signal in [
        signal_hook::consts::SIGINT,
        signal_hook::consts::SIGTERM,
        signal_hook::consts::SIGHUP,
    ] {
        signal_hook::flag::register(signal, cancel.clone())?;
    }
    let tree = xx_du::scan_path(path, options, &cancel, |_, progress| {
        let at = Scanned {
            items: progress.items,
            bytes: progress.allocated,
            current: progress.current.to_string_lossy().into_owned(),
        };
        // Whoever asked for this went away.
        if status.scanning(&at).is_err() {
            cancel.store(true, Ordering::Relaxed);
        }
    });
    if tree.info.cancelled {
        return Err(Failure::error(exit::INTERRUPTED, "interrupted"));
    }
    for error in &tree.errors {
        status.warning(&format!("{}: {}", error.path.display(), error.message));
    }
    let more = tree.info.errors - tree.errors.len() as u64;
    if more > 0 {
        status.warning(&format!("{more} more could not be read"));
    }
    Ok(tree)
}

fn write(cli: &Cli, tree: &Tree) -> Result<Outcome> {
    let file = cli.output.as_deref().expect("-o was given");
    save(tree, file).with_context(|| format!("cannot write {}", file.display()))?;
    Ok(Outcome {
        code: match tree.info.errors {
            0 => exit::OK,
            _ => exit::PARTIAL,
        },
        fields: vec![
            ("items", tree.items(ROOT).into()),
            ("bytes", tree.size(ROOT, SizeMode::Allocated).into()),
            ("errors", tree.info.errors.into()),
        ],
    })
}

fn save(tree: &Tree, file: &Path) -> io::Result<()> {
    if file == Path::new("-") {
        return export(tree, io::stdout().lock());
    }
    let existing = fs::metadata(file).ok();
    if existing.as_ref().is_some_and(|meta| !meta.is_file()) {
        // A pipe or a device.
        return export(tree, File::options().write(true).open(file)?);
    }
    // Through a symlink, to the file itself.
    let target = match existing {
        Some(_) => fs::canonicalize(file)?,
        None => file.to_path_buf(),
    };
    let folder = match target.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        _ => Path::new("."),
    };
    // The old file stays until the new one is complete.
    let mode = existing.map_or(0o666, |meta| meta.permissions().mode() & 0o777);
    let mut new = tempfile::Builder::new()
        .prefix(".xdu-")
        .permissions(fs::Permissions::from_mode(mode))
        .tempfile_in(folder)?;
    export(tree, new.as_file_mut())?;
    new.persist(&target)?;
    Ok(())
}

fn export(tree: &Tree, out: impl Write) -> io::Result<()> {
    let mut out = BufWriter::with_capacity(1 << 18, out);
    ncdu::export_as(tree, &mut out, "xdu", env!("CARGO_PKG_VERSION"))?;
    out.flush()
}

fn import(file: &Path) -> Result<Tree> {
    let mut data = Vec::new();
    let read = match file == Path::new("-") {
        true => io::stdin().lock().read_to_end(&mut data),
        false => File::open(file).and_then(|mut file| file.read_to_end(&mut data)),
    };
    read.with_context(|| format!("cannot read {}", file.display()))?;
    if data.starts_with(b"\xbfncduEX1") {
        let message = format!(
            "{} is ncdu's binary format; `ncdu -f FILE -o -` turns it into the one xdu reads",
            file.display()
        );
        return Err(Failure::error(exit::DATA_ERR, message));
    }
    ncdu::import(&data).map_err(|error| {
        let message = format!("{} is not an ncdu export: {error}", file.display());
        Failure::error(exit::DATA_ERR, message)
    })
}

#[cfg(test)]
mod docs_tests {
    use clap::CommandFactory;

    #[test]
    fn man_page_and_completions() {
        x_docs::check(super::Cli::command(), include_str!("../man/xdu.roff"));
    }
}
