use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, BufWriter, Write};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use x_term::ColorChoice;

use crate::hash::Algorithm;
use crate::manifest::{self, Manifest};
use crate::peer::{self, Difference};
use crate::signatures::{self, Scheme};
use crate::status::{Progress, Status};
use crate::tree::{self, Entry, Identity, Tree};

const VERSION: &str = concat!(env!("CARGO_PKG_VERSION"), " (", env!("XSUM_GIT"), ")");

#[derive(Parser)]
#[command(name = "xsum", version = VERSION, about = "Hash, verify, sign and compare file trees", args_conflicts_with_subcommands = true)]
struct Cli {
    /// Hash every regular file under DIRECTORY
    #[arg(short, long, value_name = "DIRECTORY", conflicts_with_all = ["check", "files", "root"])]
    recursive: Option<PathBuf>,

    /// Check a manifest (use - for stdin)
    #[arg(short, long, value_name = "MANIFEST", conflicts_with = "files")]
    check: Option<PathBuf>,

    /// Directory against which manifest paths are resolved
    #[arg(long, value_name = "DIRECTORY", requires = "check")]
    root: Option<PathBuf>,

    /// Verify listed files without scanning for extras
    #[arg(long, requires = "check")]
    listed_only: bool,

    /// Require a valid detached signature before checking files
    #[arg(long, value_name = "SIGNATURE", requires_all = ["check", "public_key"])]
    signature: Option<PathBuf>,

    /// Trusted public key for the manifest signature
    #[arg(long, value_name = "KEY", requires_all = ["check", "signature"])]
    public_key: Option<PathBuf>,

    /// File digest algorithm (default BLAKE3 or the manifest's algorithm)
    #[arg(long, global = true, value_enum)]
    algo: Option<Algorithm>,

    /// Suppress successful check output
    #[arg(short, long, global = true)]
    quiet: bool,

    /// Report verification and comparison counts
    #[arg(short, long, global = true)]
    verbose: bool,

    /// Job status on stderr
    #[arg(long, global = true, value_enum, default_value = "auto")]
    progress: Progress,

    /// When to use color in the live display
    #[arg(long, global = true, default_value = "auto")]
    color: ColorChoice,

    /// Print this tool's page for language models
    #[arg(long, exclusive = true)]
    help_llm: bool,

    /// Explicit regular files relative to the current directory
    #[arg(value_name = "FILE")]
    files: Vec<PathBuf>,

    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// Compare local or host:directory trees
    Diff {
        /// Left tree
        left: OsString,
        /// Right tree
        right: OsString,
        /// Trust matching file size and modification time
        #[arg(long)]
        quick: bool,
        /// Print the differences as one JSON document
        #[arg(long)]
        json: bool,
    },
    /// Generate a post-quantum signing key and its .pub file
    Keygen {
        /// Private key path
        #[arg(short, long)]
        out: PathBuf,
        /// Signature algorithm
        #[arg(long, value_enum, default_value = "ml-dsa-65")]
        sig_algo: Scheme,
    },
    /// Sign a checksum manifest with a private key
    Sign {
        manifest: PathBuf,
        /// Private key
        #[arg(long)]
        key: PathBuf,
        /// Detached signature path
        #[arg(short, long)]
        out: PathBuf,
    },
    /// Authenticate a manifest with a trusted public key
    VerifySignature {
        manifest: PathBuf,
        /// Trusted public key
        #[arg(long)]
        key: PathBuf,
        /// Detached signature path
        #[arg(long)]
        signature: PathBuf,
    },
}

pub fn main() -> ExitCode {
    let args: Vec<_> = std::env::args_os().collect();
    if args.get(1).is_some_and(|arg| arg == "__peer") && args.len() == 2 {
        return report(peer::serve().map(|()| 0));
    }
    let cli = match Cli::try_parse_from(args) {
        Ok(cli) => cli,
        Err(error) => {
            let _ = error.print();
            return ExitCode::from(error.exit_code() as u8);
        }
    };
    if cli.help_llm {
        return ExitCode::from(x_term::llm::print(include_str!("../../../docs/llm/xsum.md")) as u8);
    }
    if cli.command.is_none()
        && cli.recursive.is_none()
        && cli.check.is_none()
        && cli.files.is_empty()
    {
        use clap::CommandFactory;
        let _ = Cli::command()
            .error(
                clap::error::ErrorKind::MissingRequiredArgument,
                "specify a file, -r DIRECTORY, -c MANIFEST or a subcommand",
            )
            .print();
        return ExitCode::from(2);
    }
    let mut status = Status::new(cli.progress, cli.color, cli.quiet, VERSION);
    let result = run(&cli, &mut status);
    ExitCode::from(status.finish(result))
}

fn report(result: Result<u8>) -> ExitCode {
    match result {
        Ok(code) => ExitCode::from(code),
        Err(error) => {
            eprintln!("xsum: {error:#}");
            ExitCode::from(crate::status::exit_code(&error))
        }
    }
}

fn run(cli: &Cli, status: &mut Status) -> Result<u8> {
    let algorithm = cli.algo.unwrap_or_default();
    let mut output = BufWriter::new(io::stdout().lock());
    let code = match &cli.command {
        Some(Command::Diff {
            left,
            right,
            quick,
            json,
        }) => {
            let comparison = peer::compare(left, right, algorithm, *quick, |count, total| {
                status.progress("Comparing file contents", count, total);
            })?;
            status.clear();
            if *json {
                let differences: Vec<_> = comparison
                    .differences
                    .iter()
                    .map(|(path, change)| {
                        let change = match change {
                            Difference::OnlyLeft => "only_left",
                            Difference::OnlyRight => "only_right",
                            Difference::Changed => "changed",
                        };
                        serde_json::json!({ "change": change, "path": path.to_string_lossy() })
                    })
                    .collect();
                let same = differences.is_empty();
                let answer = serde_json::json!({ "same": same, "differences": differences });
                writeln!(output, "{answer}")?;
                output.flush()?;
                return Ok(u8::from(!same));
            }
            for (path, change) in &comparison.differences {
                let label = match change {
                    Difference::OnlyLeft => "ONLY LEFT",
                    Difference::OnlyRight => "ONLY RIGHT",
                    Difference::Changed => "CHANGED",
                };
                writeln!(output, "{label} {path:?}")?;
            }
            if cli.verbose {
                status.note(&format!(
                    "{} hash comparisons, {} metadata matches",
                    comparison.compared_by_hash, comparison.metadata_matches
                ));
            }
            u8::from(!comparison.differences.is_empty())
        }
        Some(Command::Keygen { out, sig_algo }) => {
            let public = signatures::keygen(out, *sig_algo)?;
            if !cli.quiet {
                writeln!(output, "Public key {public:?}")?;
            }
            0
        }
        Some(Command::Sign { manifest, key, out }) => {
            signatures::sign(&load(manifest, cli.algo)?, key, out)?;
            0
        }
        Some(Command::VerifySignature {
            manifest,
            key,
            signature,
        }) => {
            signatures::verify(&load(manifest, cli.algo)?, key, signature)?;
            if !cli.quiet {
                writeln!(output, "Signature OK")?;
            }
            0
        }
        None if let Some(path) = &cli.check => verify_tree(cli, path, &mut output, status)?,
        None => {
            hash_files(cli, algorithm, &mut output, status)?;
            0
        }
    };
    output.flush()?;
    Ok(code)
}

fn load(path: &Path, algorithm: Option<Algorithm>) -> Result<Manifest> {
    let input: Box<dyn BufRead> = if path == Path::new("-") {
        Box::new(io::stdin().lock())
    } else {
        Box::new(BufReader::new(
            File::open(path).with_context(|| format!("open manifest {path:?}"))?,
        ))
    };
    manifest::read(input, algorithm).with_context(|| format!("read manifest {path:?}"))
}

fn hash_files(
    cli: &Cli,
    algorithm: Algorithm,
    out: &mut impl Write,
    status: &mut Status,
) -> Result<()> {
    let root = cli.recursive.as_deref().unwrap_or_else(|| Path::new("."));
    let tree = Tree::open(root)?;
    let files = if cli.recursive.is_some() {
        let mut files = tree.scan()?;
        if let Ok(stdout) = rustix::io::dup(io::stdout())
            && let Ok(metadata) = File::from(stdout).metadata()
            && metadata.is_file()
        {
            let identity = Identity {
                device: metadata.dev(),
                inode: metadata.ino(),
            };
            files.retain(|_, entry| entry.id != identity);
        }
        files
    } else {
        let mut files = BTreeMap::new();
        for path in &cli.files {
            let path = tree::relative(path)?;
            let meta = tree
                .lookup(&path)?
                .with_context(|| format!("not a regular file {path:?}"))?;
            files.insert(path, meta);
        }
        files
    };
    let mut entries: Vec<_> = files.iter().map(|(path, &e)| (path.as_path(), e)).collect();
    tree::sort_paths(&mut entries);
    // Compute all digests before writing a manifest so a read error never publishes a partial list.
    let hashes = hash_entries(&tree, &entries, algorithm, status)?;
    status.clear();
    manifest::write_header(&mut *out, algorithm)?;
    for ((path, _), sum) in entries.into_iter().zip(hashes) {
        manifest::write_entry(&mut *out, path, &sum)?;
    }
    if cli.verbose {
        status.note(&format!("hashed {} files", files.len()));
    }
    Ok(())
}

fn verify_tree(cli: &Cli, path: &Path, out: &mut impl Write, status: &mut Status) -> Result<u8> {
    let manifest = load(path, cli.algo)?;
    if let (Some(key), Some(signature)) = (&cli.public_key, &cli.signature) {
        signatures::verify(&manifest, key, signature)?;
    }
    let root = cli.root.as_deref().unwrap_or_else(|| Path::new("."));
    let tree = Tree::open(root)?;
    let mut candidates = Vec::with_capacity(manifest.entries.len());
    let mut missing = Vec::new();
    let files = if cli.listed_only {
        None
    } else {
        Some(tree.scan()?)
    };
    for name in manifest.entries.keys() {
        let entry = match &files {
            Some(files) => files.get(name).copied(),
            None => tree
                .lookup(name)
                .with_context(|| format!("inspect {name:?}"))?,
        };
        if let Some(entry) = entry {
            candidates.push((name.as_path(), entry));
        } else {
            missing.push(name);
        }
    }
    let hashes = hash_entries(&tree, &candidates, manifest.algorithm, status)?;
    status.clear();
    let mut failed = missing.len();
    for name in missing {
        writeln!(out, "MISSING {name:?}")?;
    }
    for ((name, _), found) in candidates.into_iter().zip(hashes) {
        if manifest.entries[name] != found {
            writeln!(out, "CHANGED {name:?}")?;
            failed += 1;
        } else if !cli.quiet {
            writeln!(out, "OK {name:?}")?;
        }
    }
    if let Some(files) = files {
        let canonical_root = root.canonicalize()?;
        let control_files: Vec<_> = [
            Some(path),
            cli.public_key.as_deref(),
            cli.signature.as_deref(),
        ]
        .into_iter()
        .flatten()
        .filter(|p| *p != Path::new("-"))
        .filter_map(|p| fs::canonicalize(p).ok())
        .collect();
        let mut extras: Vec<(&Path, Entry)> = files
            .iter()
            .filter_map(|(name, &meta)| {
                (!manifest.entries.contains_key(name)
                    && !control_files.contains(&canonical_root.join(name)))
                .then_some((name.as_path(), meta))
            })
            .collect();
        tree::sort_paths(&mut extras);
        for (name, _) in extras {
            writeln!(out, "EXTRA {name:?}")?;
            failed += 1;
        }
    }
    if cli.verbose {
        status.note(&format!(
            "{} listed files, {failed} differences",
            manifest.entries.len()
        ));
    }
    Ok(u8::from(failed != 0))
}

fn hash_entries(
    tree: &Tree,
    entries: &[(&Path, Entry)],
    algorithm: Algorithm,
    status: &mut Status,
) -> Result<Vec<crate::hash::Sum>> {
    const BATCH: usize = 512;
    let mut hashes = Vec::with_capacity(entries.len());
    status.progress("Hashing", 0, entries.len());
    for batch in entries.chunks(BATCH) {
        hashes.extend(tree.hashes(batch, algorithm)?);
        status.progress("Hashing", hashes.len(), entries.len());
    }
    Ok(hashes)
}

#[cfg(test)]
mod docs_tests {
    use clap::CommandFactory;

    #[test]
    fn man_page_and_completions() {
        x_docs::check(super::Cli::command(), include_str!("../man/xsum.roff"));
    }
}
