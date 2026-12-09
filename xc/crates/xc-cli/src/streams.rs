//! CLI naming and batching for raw compression jobs.

use crate::diagnostics::{self, Result};
use crate::progress::{self, Job, Kind, Mode};
use clap::Args;
use std::collections::HashSet;
use std::ffi::{OsStr, OsString};
use std::fs::{self, File, Metadata, OpenOptions};
use std::io::{self, BufRead, BufReader, IsTerminal, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use xc_core::Error;
use xc_core::codec::Filter;
use xc_core::error::Context;
use xc_core::job::{self, Request};

#[derive(Args)]
#[group(required = true, multiple = true)]
struct Inputs {
    /// Files to process. Use - to read from stdin.
    #[arg(value_name = "INPUT")]
    paths: Vec<PathBuf>,
    /// Paths after -- are always inputs, never a positional output.
    #[arg(last = true, hide = true, value_name = "INPUT")]
    literal: Vec<PathBuf>,
}

#[derive(Args)]
pub struct Options {
    #[command(flatten)]
    inputs: Inputs,
    /// Write a single input to this path instead of deriving its name.
    #[arg(short, long, value_name = "OUTPUT", conflicts_with = "stdout")]
    output: Option<PathBuf>,
    /// Write to stdout. With several inputs, concatenate the streams in order.
    #[arg(short = 'c', long, conflicts_with = "rm")]
    stdout: bool,
    /// Keep the input files (the default).
    #[arg(short, long, conflicts_with = "rm")]
    keep: bool,
    /// Remove each input after verifying its named output.
    #[arg(long)]
    rm: bool,
    /// Replace an existing output after processing succeeds.
    #[arg(long)]
    overwrite: bool,
}

#[derive(Clone, Copy)]
pub enum Operation {
    Compress {
        format: Option<Filter>,
        level: Option<u32>,
    },
    Decompress,
}

struct Task {
    input: PathBuf,
    output: PathBuf,
    format: Option<Filter>,
    warn_suffix: bool,
}

fn dash(path: &Path) -> bool {
    path == Path::new("-")
}

fn open_regular(path: &Path) -> io::Result<File> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "not a regular file",
        ));
    }
    Ok(file)
}

fn looks_compressed(path: &Path) -> bool {
    Filter::from_suffix(path).is_some()
        || open_regular(path)
            .ok()
            .and_then(|file| xc_core::probe(file).ok())
            .is_some_and(|(prefix, _)| Filter::detect(&prefix) != Filter::None)
}

impl Operation {
    fn has_positional_output(self, second: &Path) -> bool {
        if matches!(fs::symlink_metadata(second), Err(error) if error.kind() == io::ErrorKind::NotFound)
        {
            return true;
        }
        match self {
            Self::Compress { .. } => Filter::from_suffix(second).is_some(),
            Self::Decompress => !looks_compressed(second),
        }
    }

    fn task(self, input: PathBuf, explicit: Option<PathBuf>) -> Task {
        let mut warn_suffix = false;
        let (output, format) = match self {
            Self::Compress { format, .. } => match explicit {
                Some(output) if !dash(&output) => {
                    let format = format.or_else(|| {
                        Filter::from_suffix(&output)
                            .is_none()
                            .then(|| crate::config::get().compress_format())
                            .flatten()
                    });
                    (output, format)
                }
                output => {
                    let format = format
                        .or_else(|| crate::config::get().compress_format())
                        .unwrap_or(Filter::Zstd);
                    let output = output.unwrap_or_else(|| {
                        if dash(&input) {
                            input.clone()
                        } else {
                            append_suffix(&input, format.suffixes()[0])
                        }
                    });
                    (output, Some(format))
                }
            },
            Self::Decompress => {
                let output = explicit.unwrap_or_else(|| {
                    if dash(&input) {
                        return input.clone();
                    }
                    if let Some(name) = input.file_name().and_then(|name| {
                        crate::extract::without_suffix(
                            name,
                            Filter::STREAMS
                                .into_iter()
                                .flat_map(|filter| filter.suffixes().iter().copied()),
                        )
                    }) {
                        return input.with_file_name(name);
                    }
                    warn_suffix = true;
                    append_suffix(&input, ".out")
                });
                (output, None)
            }
        };
        Task {
            input,
            output,
            format,
            warn_suffix,
        }
    }

    fn descriptions(self) -> (&'static str, &'static str) {
        match self {
            Self::Compress { .. } => ("Compressing", "Compressed"),
            Self::Decompress => ("Decompressing", "Decompressed"),
        }
    }

    fn job(self, task: &Task) -> Job {
        let (doing, done) = self.descriptions();
        let input = crate::input_name(&task.input);
        let output = crate::target(&task.output);
        let (target, context, kind) = match self {
            Self::Compress { .. } => (output, ("from", input), Kind::Compression),
            Self::Decompress => (input, ("into", output), Kind::Decompression),
        };
        Job {
            doing,
            done,
            target,
            context: Some(context),
            kind,
        }
    }

    fn request(self, task: &Task, overwrite: bool) -> Request {
        let Task {
            input,
            output,
            format,
            ..
        } = task;
        match self {
            Self::Compress { level, .. } => Request::Compress(job::Compress {
                input: input.clone(),
                output: output.clone(),
                format: *format,
                level: level.or_else(|| {
                    format
                        .or_else(|| Filter::from_suffix(output))
                        .and_then(|codec| crate::config::get().stream_level(codec))
                }),
                overwrite,
            }),
            Self::Decompress => Request::Decompress(job::Decompress {
                input: input.clone(),
                output: output.clone(),
                overwrite,
            }),
        }
    }
}

fn append_suffix(input: &Path, suffix: &str) -> PathBuf {
    let mut name = input
        .file_name()
        .map_or_else(|| OsString::from("output"), OsStr::to_owned);
    name.push(suffix);
    input.with_file_name(name)
}

fn identity(meta: &Metadata) -> (u64, u64) {
    (meta.dev(), meta.ino())
}

fn check_plan(tasks: &[Task], rm: bool) -> Result<()> {
    for task in tasks {
        if rm && (dash(&task.input) || dash(&task.output)) {
            return Err(
                Error::invalid_request("--rm requires named input and output files").into(),
            );
        }
    }
    if tasks.iter().all(|task| dash(&task.output)) {
        return Ok(());
    }
    let mut input_paths = HashSet::new();
    let mut input_inodes = HashSet::new();
    for task in tasks.iter().filter(|task| !dash(&task.input)) {
        let id = fs::metadata(&task.input)
            .ok()
            .filter(Metadata::is_file)
            .map(|meta| identity(&meta));
        if rm && !fs::symlink_metadata(&task.input).is_ok_and(|meta| meta.is_file()) {
            return Err(Error::invalid_request(format!(
                "--rm requires a regular input file: {}",
                show(&task.input)
            ))
            .into());
        }
        if let Ok(path) = fs::canonicalize(&task.input) {
            let seen = !input_paths.insert(path);
            let repeated_inode = id.is_some_and(|id| !input_inodes.insert(id));
            if seen || (rm && repeated_inode) {
                return Err(Error::invalid_request(format!(
                    "input appears more than once: {}",
                    show(&task.input)
                ))
                .into());
            }
        }
    }
    let mut outputs = HashSet::new();
    for task in tasks.iter().filter(|task| !dash(&task.output)) {
        // Canonicalize the parent but not the destination entry: publication
        // replaces that entry rather than following an existing symlink.
        let path = xc_core::canonical_output(&task.output)?.expect("named output");
        let overlaps = input_paths.contains(&path)
            || fs::metadata(&task.output).is_ok_and(|meta| input_inodes.contains(&identity(&meta)));
        if overlaps || !outputs.insert(path) {
            return Err(Error::invalid_request(format!(
                "output overlaps an input or another output: {}",
                show(&task.output)
            ))
            .into());
        }
    }
    Ok(())
}

fn show(path: &Path) -> String {
    path.to_string_lossy().escape_debug().to_string()
}

pub fn run(options: Options, operation: Operation, mode: Mode) -> Result<()> {
    let Inputs { mut paths, literal } = options.inputs;
    let explicit_inputs = !literal.is_empty();
    paths.extend(literal);
    let explicit = if options.stdout {
        Some(PathBuf::from("-"))
    } else if let Some(output) = options.output {
        if paths.len() != 1 {
            return Err(Error::invalid_request(
                "--output takes exactly one input; omit it for one output per input",
            )
            .into());
        }
        Some(output)
    } else if !explicit_inputs
        && paths.len() == 2
        && (dash(&paths[0]) || dash(&paths[1]) || operation.has_positional_output(&paths[1]))
    {
        paths.pop()
    } else {
        None
    };
    if paths.len() > 1 && paths.iter().any(|path| dash(path)) {
        return Err(Error::invalid_request("standard input (-) must be the only input").into());
    }
    let tasks: Vec<_> = paths
        .into_iter()
        .map(|path| operation.task(path, explicit.clone()))
        .collect();
    let requests: Vec<_> = tasks
        .iter()
        .map(|task| operation.request(task, options.overwrite))
        .collect();
    for request in &requests {
        request
            .validate()
            .map_err(|error| diagnostics::validation_error(request, error))?;
    }
    check_plan(&tasks, options.rm)?;
    let batch = tasks.len() > 1;
    let streaming = tasks.iter().all(|task| dash(&task.output));
    if batch && streaming && tasks[0].format == Some(Filter::Bzip3) {
        return Err(Error::invalid_request(
            "bzip3 cannot concatenate encoded streams; use one input with --stdout or write separate files",
        )
        .into());
    }
    let mode = if streaming && io::stdout().is_terminal() && io::stderr().is_terminal() {
        progress::only_summary(mode)
    } else {
        mode
    };
    for (task, request) in tasks.iter().zip(&requests) {
        xc_core::check_interrupt()?;
        let before = if options.rm {
            Some(
                open_regular(&task.input)
                    .and_then(|file| file.metadata())
                    .with_context(|| format!("checking input {} before --rm", show(&task.input)))?,
            )
        } else {
            None
        };
        let display = progress::terminal(mode, operation.job(task));
        crate::warnings::protect(&task.output)?;
        if task.warn_suffix {
            crate::warnings::note(
                crate::warnings::Kind::UnknownSuffix,
                format!(
                    "unrecognized compression suffix on {}; using {}",
                    show(&task.input),
                    show(&task.output)
                ),
            );
            crate::warnings::check()?;
        }
        crate::stdout::with_stdout(|stdout| job::run(request, Some(stdout), display.progress()))
            .map_err(|error| diagnostics::job_error(request, error))?;
        if task.warn_suffix || before.is_some() {
            display.clear_live_rows();
        }
        if let Some(before) = before {
            verify_and_remove(operation, task, &before).with_context(|| {
                format!(
                    "could not verify output and remove {}; input was kept",
                    show(&task.input)
                )
            })?;
        }
        if !batch {
            display.finish(None);
        }
    }
    if batch && progress::enabled(mode) {
        let (_, done) = operation.descriptions();
        let extra = if streaming {
            " to standard output"
        } else if options.rm {
            "; verified outputs and removed inputs"
        } else {
            ""
        };
        let _ = writeln!(io::stderr().lock(), "{done} {} files{extra}", tasks.len());
    }
    Ok(())
}

fn verify_and_remove(operation: Operation, task: &Task, before: &Metadata) -> xc_core::Result<()> {
    let input = open_regular(&task.input)?;
    if !xc_core::entry::unchanged_file(before, &input.metadata()?) {
        return Err(Error::source_changed("input changed before verification"));
    }
    let output = open_regular(&task.output)?;
    let output_before = output.metadata()?;
    output.sync_all()?;
    let (compressed, plain) = match operation {
        Operation::Compress { .. } => (output, input),
        Operation::Decompress => (input, output),
    };
    let (prefix, reader) = xc_core::probe(BufReader::new(compressed))?;
    let filter = Filter::detect(&prefix);
    if filter == Filter::None
        || !equal(
            BufReader::new(filter.reader(reader)?),
            BufReader::new(plain),
        )?
    {
        return Err(Error::corrupt("output did not match its input"));
    }
    // Make the published name durable before removing the old one.
    File::open(xc_core::parent_of(&task.output))?.sync_all()?;
    if !xc_core::entry::unchanged_file(&output_before, &fs::symlink_metadata(&task.output)?)
        || !xc_core::entry::unchanged_file(before, &fs::symlink_metadata(&task.input)?)
    {
        return Err(Error::source_changed(
            "input or output changed during verification",
        ));
    }
    xc_core::check_interrupt()?;
    fs::remove_file(&task.input)?;
    Ok(())
}

fn equal(mut a: impl BufRead, mut b: impl BufRead) -> io::Result<bool> {
    loop {
        xc_core::check_interrupt()?;
        let a_buf = a.fill_buf()?;
        let b_buf = b.fill_buf()?;
        let n = a_buf.len().min(b_buf.len());
        if n == 0 {
            return Ok(a_buf.is_empty() && b_buf.is_empty());
        }
        if a_buf[..n] != b_buf[..n] {
            return Ok(false);
        }
        a.consume(n);
        b.consume(n);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_valid_but_wrong_output_does_not_remove_the_source() {
        let dir = tempfile::tempdir().unwrap();
        let input = dir.path().join("source");
        let output = dir.path().join("source.gz");
        fs::write(&input, b"original").unwrap();
        let before = input.metadata().unwrap();
        let mut wrong = Vec::new();
        Filter::Gzip
            .encode(
                &mut wrong,
                None,
                |w| Ok(w.write_all(b"not the original")?),
                || {},
            )
            .unwrap();
        fs::write(&output, wrong).unwrap();
        let operation = Operation::Compress {
            format: Some(Filter::Gzip),
            level: None,
        };
        let task = operation.task(input.clone(), Some(output));
        let error = verify_and_remove(operation, &task, &before).unwrap_err();
        assert!(format!("{error:#}").contains("did not match"));
        assert_eq!(fs::read(input).unwrap(), b"original");
    }
}
