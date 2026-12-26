use clap::{Args, CommandFactory, Parser, Subcommand, ValueEnum};
use std::io::{self, IsTerminal};
use std::path::{Path, PathBuf};
use xc_core::archive::Format as ArchiveFormat;
use xc_core::cancel::CancelToken;
use xc_core::capabilities::Preset;
use xc_core::codec::Filter;
use xc_core::job::{self, Request};
use xc_core::questions::OnConflict;
use xc_core::resources::Frames;
use xc_core::sandbox::Left;

mod age_args;
mod backup;
mod browser;
mod budget;
mod cat;
mod catalog;
mod complete;
mod config;
mod config_view;
mod desktop;
mod diagnostics;
mod diff;
mod doctor;
mod dupes;
mod edit;
mod events;
mod exit;
mod expect;
mod extract;
mod find;
mod help;
mod info;
mod keys;
mod leave_out;
mod limits_args;
mod listing;
mod logs;
mod manifest_args;
mod pager;
mod passwd;
mod plain;
mod progress;
mod prompt;
mod rekey;
mod release;
mod remote;
mod report;
mod rewrite;
mod select;
mod shards;
mod signing;
mod stdout;
mod streams;
mod strength;
mod sum;
mod sync;
mod tar_habit;
mod template;
mod theme;
mod trust;
mod verify;
mod warnings;
mod zip_portable;

use diagnostics::Result;
use progress::{Job, Kind, Mode};

#[derive(Parser)]
#[command(
    name = "xc",
    version,
    long_version = concat!(
        env!("CARGO_PKG_VERSION"),
        "\nEncryption is a preview: nobody outside the project has reviewed it yet."
    ),
    about = "Archive files with live compression progress",
    disable_help_subcommand = true,
    after_help = help::SEE_ALSO,
    after_long_help = help::ROOT_EXAMPLES
)]
struct Cli {
    /// Hide progress and routine messages. Errors and warning summaries still print.
    #[arg(short, long, global = true, conflicts_with = "verbose")]
    quiet: bool,
    /// Print processed entries to stderr. Repeat to explain decisions.
    #[arg(short, long, global = true, action = clap::ArgAction::Count)]
    verbose: u8,
    /// Fail if the operation encounters any warnings.
    #[arg(long, global = true)]
    strict: bool,
    /// Write every warning to a new file.
    #[arg(long, global = true, value_name = "FILE")]
    warnings_file: Option<PathBuf>,
    /// Control terminal color (default: auto).
    #[arg(long, global = true, value_enum, value_name = "WHEN")]
    color: Option<theme::ColorChoice>,
    /// Ignore the configuration file. XC_* variables still apply.
    #[arg(long, global = true)]
    no_config: bool,
    /// Write the error that ends a command as text or as a line of JSON.
    #[arg(
        long,
        global = true,
        value_enum,
        value_name = "FORMAT",
        default_value = "text",
        hide_default_value = true
    )]
    error_format: ErrorFormat,
    #[command(flatten)]
    progress: ProgressOptions,
    /// Print how to use xc, written for a language model.
    #[arg(long, exclusive = true)]
    #[expect(dead_code, reason = "main answers it before the command line is read")]
    help_llm: bool,
    #[command(subcommand)]
    command: Action,
}

#[derive(Clone, Copy, ValueEnum)]
enum ErrorFormat {
    Text,
    Json,
}

/// A level by what it is for, whatever the format.
#[derive(Args, Clone, Copy, Default)]
struct PresetArgs {
    /// Compress quickly, for a larger result.
    #[arg(long, group = "preset", conflicts_with = "level")]
    fast: bool,
    /// Compress well in reasonable time.
    #[arg(long, group = "preset", conflicts_with = "level")]
    balanced: bool,
    /// Compress as small as is practical, which can take long. See xc help presets.
    #[arg(long, group = "preset", conflicts_with = "level")]
    smallest: bool,
}

impl PresetArgs {
    fn chosen(self) -> Option<(Preset, &'static str)> {
        [
            (self.fast, Preset::Fast, "--fast"),
            (self.balanced, Preset::Balanced, "--balanced"),
            (self.smallest, Preset::Smallest, "--smallest"),
        ]
        .into_iter()
        .find_map(|(given, preset, flag)| given.then_some((preset, flag)))
    }
}

/// How a `.tar.zst` is divided (SEEK-1).
#[derive(Args, Clone, Copy, Default)]
struct FrameArgs {
    /// Cut a .tar.zst into parts of SIZE that are compressed by themselves (default: 16M to 64M, by level).
    #[arg(
        long,
        value_name = "SIZE",
        value_parser = parse_frame_size,
        long_help = "Cut a .tar.zst into parts of SIZE, from 64K to 1G, that are compressed by themselves \
                     (default: 16M to 64M, by level).\nSmaller ones make it faster to read a single file, and \
                     the archive larger. --memory-limit can make them smaller than SIZE."
    )]
    frame_size: Option<u32>,
    /// Make a .tar.zst smaller by finding repetitions up to 128 MiB apart. It is one stream then, as with --no-seekable.
    #[arg(
        long,
        conflicts_with_all = ["frame_size", "no_seekable", "budget"],
        long_help = "Make a .tar.zst smaller by finding repetitions up to 128 MiB apart, such as copies \
                     of the same files.\nIt is one stream then: reading a single file decodes all before \
                     it. zstd and tar read it without an option, and need 128 MiB of memory."
    )]
    long: bool,
    /// Write a .tar.zst as one stream, which reads a single file only by decoding all before it.
    #[arg(long, conflicts_with = "frame_size")]
    no_seekable: bool,
}

impl FrameArgs {
    fn chosen(self) -> Frames {
        match self.frame_size {
            Some(size) => Frames::Size(size as usize),
            None if self.long => Frames::Long,
            None if self.no_seekable => Frames::Whole,
            None => Frames::ByLevel,
        }
    }
}

fn parse_frame_size(text: &str) -> std::result::Result<u32, String> {
    match xc_core::resources::parse_size(text) {
        Some(bytes @ 0x1_0000..=0x4000_0000) => Ok(bytes as u32),
        Some(_) => Err("use 64K to 1G".into()),
        None => Err("use a size such as 4M".into()),
    }
}

/// Threads and memory for compression and parallel manifest hashing (CFG-3).
#[derive(Args, Clone, Copy, Default)]
struct Limits {
    /// Use at most N compression and hashing workers (default: one per processor).
    #[arg(short = 'T', long, value_name = "N", value_parser = clap::value_parser!(u16).range(1..=1024))]
    threads: Option<u16>,
    /// Keep compression memory under SIZE, such as 512M (default: half the memory limit, at most 2G).
    #[arg(long, value_name = "SIZE", value_parser = parse_memory_limit)]
    memory_limit: Option<u64>,
}

fn parse_memory_limit(text: &str) -> std::result::Result<u64, String> {
    match xc_core::resources::parse_size(text) {
        Some(bytes) if bytes >= 16 << 20 => Ok(bytes),
        Some(_) => Err("use at least 16M".into()),
        None => Err("use a size such as 512M or 2G".into()),
    }
}

#[derive(Args)]
struct ProgressOptions {
    /// Control progress on stderr (default: auto).
    #[arg(long, value_enum, value_name = "MODE")]
    progress: Option<Mode>,
}

/// A new passphrase for a command that also takes the old one.
#[derive(Args, Default)]
struct NewPassphrase {
    /// Encrypt to the new passphrase in FILE. --password-file has the one that opens the archive.
    #[arg(long, value_name = "FILE")]
    new_password_file: Option<PathBuf>,
    #[command(flatten)]
    weak: strength::Weak,
}

#[derive(Args)]
#[group(id = "conflict_policy", multiple = false)]
struct ConflictOptions {
    /// Replace existing files when they conflict with archive members.
    #[arg(long)]
    overwrite: bool,
    /// Keep existing files and continue extracting other members.
    #[arg(long)]
    skip_existing: bool,
    /// Replace an existing entry only if the archive's copy is newer.
    #[arg(long)]
    keep_newer: bool,
    /// Keep both versions, naming the incoming file like a (2).txt.
    #[arg(long)]
    rename: bool,
    /// Replace existing files after saving them under a name like a.txt~.
    #[arg(long)]
    backup: bool,
    /// Choose the conflict policy by name, overriding extract.on-conflict.
    #[arg(long, value_enum, value_name = "POLICY")]
    on_conflict: Option<ConflictPolicy>,
}

/// The policies `--on-conflict` and `extract.on-conflict` name.
#[derive(Clone, Copy, ValueEnum)]
enum ConflictPolicy {
    /// Ask on a terminal; otherwise stop at the first conflict.
    Ask,
    Overwrite,
    Skip,
    KeepNewer,
    Rename,
    Backup,
}

impl From<ConflictPolicy> for OnConflict {
    fn from(policy: ConflictPolicy) -> Self {
        match policy {
            ConflictPolicy::Ask => Self::Fail,
            ConflictPolicy::Overwrite => Self::Replace,
            ConflictPolicy::Skip => Self::Skip,
            ConflictPolicy::KeepNewer => Self::ReplaceIfNewer,
            ConflictPolicy::Rename => Self::KeepBoth,
            ConflictPolicy::Backup => Self::Backup,
        }
    }
}

impl ConflictOptions {
    fn policy(self) -> OnConflict {
        match self {
            Self {
                overwrite: true, ..
            } => OnConflict::Replace,
            Self {
                skip_existing: true,
                ..
            } => OnConflict::Skip,
            Self {
                keep_newer: true, ..
            } => OnConflict::ReplaceIfNewer,
            Self { rename: true, .. } => OnConflict::KeepBoth,
            Self { backup: true, .. } => OnConflict::Backup,
            Self {
                on_conflict: Some(policy),
                ..
            } => policy.into(),
            _ => config::get()
                .on_conflict()
                .and_then(|word| ConflictPolicy::from_str(word, true).ok())
                .map_or(OnConflict::Fail, OnConflict::from),
        }
    }
}

impl ProgressOptions {
    fn mode(self, root: Option<Mode>) -> Mode {
        self.progress.or(root).unwrap_or_default()
    }
}

#[derive(Subcommand)]
enum Action {
    /// Create an archive from one or more files or directories.
    #[command(visible_alias = "c", after_help = help::SEE_ALSO, after_long_help = help::CREATE_EXAMPLES)]
    Create {
        /// Archive to write. Use - for stdout.
        archive: PathBuf,
        /// Files or directories to add to the archive.
        #[arg(required_unless_present_any = ["git", "stored_as", "files_from"])]
        paths: Vec<PathBuf>,
        /// Choose a format instead of inferring it from the archive suffix.
        #[arg(
            short,
            long,
            value_enum,
            long_help = "Choose a format instead of inferring it from the archive suffix.\nUse this for anything other than plain tar on stdout (-). See xc help formats."
        )]
        format: Option<Format>,
        /// Override the format's default compression level. See xc help levels.
        #[arg(long, long_help = help::archive_level_help())]
        level: Option<u32>,
        #[command(flatten)]
        preset: PresetArgs,
        /// Replace an existing archive after creation succeeds.
        #[arg(long)]
        overwrite: bool,
        #[command(flatten)]
        frames: FrameArgs,
        #[command(flatten)]
        backup: backup::Options,
        #[command(flatten)]
        limits: Limits,
        #[command(flatten)]
        report: report::Options,
        #[command(flatten)]
        progress: ProgressOptions,
    },
    /// Check an archive or restored directory against a manifest.
    #[command(after_help = help::SEE_ALSO, after_long_help = help::VERIFY_EXAMPLES)]
    Verify {
        /// Archive to verify, or the manifest file when using --tree.
        archive: PathBuf,
        /// Also read and compare every archived member against the manifest.
        #[arg(long, conflicts_with = "tree")]
        members: bool,
        /// Compare a restored directory with the supplied manifest.
        #[arg(long, value_name = "DIRECTORY")]
        tree: Option<PathBuf>,
        /// Compare paths and contents while ignoring ownership, modes, times, and hardlink identity.
        #[arg(long, requires = "tree")]
        content_only: bool,
        /// Write one versioned verification report on stdout.
        #[arg(long)]
        json: bool,
        /// Require the manifest signatures using a trusted key name, public key file, or key prefix.
        #[arg(long, value_name = "KEY")]
        key: Option<PathBuf>,
        #[command(flatten)]
        password: passwd::Input,
        #[command(flatten)]
        open: age_args::Open,
        #[command(flatten)]
        progress: ProgressOptions,
    },
    /// Sign an archive manifest with Ed25519 and ML-DSA-65.
    #[command(after_help = help::SEE_ALSO, after_long_help = help::SIGN_EXAMPLES)]
    Sign {
        /// Archive whose manifest to sign.
        archive: PathBuf,
        /// Managed signing key name or prefix of the signing key files.
        #[arg(long, value_name = "KEY")]
        key: PathBuf,
        /// Also sign with the selected algorithm.
        #[arg(long, value_enum, value_name = "ALGORITHM")]
        sign_also: Option<signing::AdditionalSignature>,
        #[command(flatten)]
        password: passwd::Input,
        #[command(flatten)]
        progress: ProgressOptions,
    },
    /// Manage named keys for encryption and signing, and other people's public keys.
    #[command(after_help = help::SEE_ALSO, after_long_help = help::KEY_EXAMPLES)]
    Key {
        #[command(subcommand)]
        command: keys::Command,
    },
    /// Change who can open an archive that is encrypted with age.
    #[command(after_help = help::SEE_ALSO, after_long_help = help::REKEY_EXAMPLES)]
    Rekey {
        #[command(flatten)]
        options: rekey::Options,
        #[command(flatten)]
        to: age_args::To,
        #[command(flatten)]
        new: NewPassphrase,
        #[command(flatten)]
        password: passwd::Input,
        #[command(flatten)]
        open: age_args::Open,
        #[command(flatten)]
        progress: ProgressOptions,
    },
    /// Generate an archive and member manifest on stdout.
    #[command(after_help = help::SEE_ALSO, after_long_help = help::MANIFEST_EXAMPLES)]
    Manifest {
        /// Archive to read, or a .manifest file with --export. Use - for an archive on stdin.
        archive: PathBuf,
        /// Export a verification file for a restored directory.
        #[arg(long, value_enum, value_name = "FORMAT", conflicts_with_all = ["algorithms", "outboard"])]
        export: Option<manifest_args::ManifestExport>,
        /// List members with the same contents and the space they waste. Reads the archive's
        /// manifest when it has one (a .manifest file, a sidecar or the embedded copy).
        #[arg(long, conflicts_with_all = ["export", "algorithms", "outboard"])]
        dupes: bool,
        /// For an archive inside age, list what is in it, which takes its key. By default the
        /// manifest describes only the encrypted file.
        #[arg(long)]
        inside: bool,
        #[command(flatten)]
        hashes: manifest_args::HashOptions,
        #[command(flatten)]
        password: passwd::Input,
        #[command(flatten)]
        open: age_args::Open,
        #[command(flatten)]
        limits: Limits,
        #[command(flatten)]
        progress: ProgressOptions,
    },
    /// Convert an archive to another writable format.
    #[command(after_help = help::SEE_ALSO, after_long_help = help::CONVERT_EXAMPLES)]
    Convert {
        /// Archive to read.
        input: PathBuf,
        /// New archive to write and verify.
        output: PathBuf,
        /// Choose a format instead of inferring it from the output suffix.
        #[arg(short, long, value_enum)]
        format: Option<Format>,
        /// Override the output codec's default level.
        #[arg(long)]
        level: Option<u32>,
        #[command(flatten)]
        preset: PresetArgs,
        /// Replace an existing output after verification.
        #[arg(long)]
        overwrite: bool,
        #[command(flatten)]
        password: passwd::Input,
        #[command(flatten)]
        open: age_args::Open,
        #[command(flatten)]
        seal: age_args::Seal,
        #[command(flatten)]
        new: NewPassphrase,
        #[command(flatten)]
        limits: Limits,
        #[command(flatten)]
        report: report::Options,
        #[command(flatten)]
        progress: ProgressOptions,
    },
    /// Compress an archive again, keeping the original.
    #[command(after_help = help::SEE_ALSO, after_long_help = help::RECOMPRESS_EXAMPLES)]
    Recompress {
        /// Archive to read.
        input: PathBuf,
        /// Name the new archive explicitly.
        #[arg(short, long)]
        output: Option<PathBuf>,
        /// Choose another archive format or keep the original format.
        #[arg(short, long, value_enum)]
        format: Option<Format>,
        /// Override the output codec's default level.
        #[arg(long)]
        level: Option<u32>,
        #[command(flatten)]
        preset: PresetArgs,
        /// Replace an existing output after verification.
        #[arg(long)]
        overwrite: bool,
        #[command(flatten)]
        limits: Limits,
        #[command(flatten)]
        report: report::Options,
        #[command(flatten)]
        progress: ProgressOptions,
    },
    /// Append members to an xc seekable tar.zst archive.
    #[command(after_help = help::SEE_ALSO, after_long_help = help::APPEND_EXAMPLES)]
    Append {
        /// Seekable tar.zst archive to update.
        archive: PathBuf,
        /// Files or directories to append.
        #[arg(required = true)]
        paths: Vec<PathBuf>,
        /// Zstandard level for the new frames.
        #[arg(long)]
        level: Option<u32>,
        #[command(flatten)]
        password: passwd::Input,
        #[command(flatten)]
        open: age_args::Open,
        #[command(flatten)]
        preset: PresetArgs,
        #[command(flatten)]
        limits: Limits,
        #[command(flatten)]
        report: report::Options,
        #[command(flatten)]
        progress: ProgressOptions,
    },
    /// Add or replace members in an existing archive.
    #[command(after_help=help::SEE_ALSO,after_long_help=help::ADD_EXAMPLES)]
    Add {
        /// Archive to update.
        archive: PathBuf,
        /// Files and directories to add or replace.
        #[arg(required = true)]
        paths: Vec<PathBuf>,
        #[command(flatten)]
        options: edit::Options,
        #[command(flatten)]
        limits: Limits,
        #[command(flatten)]
        progress: ProgressOptions,
    },
    /// Remove selected members from an existing archive.
    #[command(after_help=help::SEE_ALSO,after_long_help=help::RM_EXAMPLES)]
    Rm {
        /// Archive to update.
        archive: PathBuf,
        /// Member names and globs to remove.
        #[arg(required = true)]
        members: Vec<String>,
        #[command(flatten)]
        options: edit::Options,
        #[command(flatten)]
        limits: Limits,
        #[command(flatten)]
        progress: ProgressOptions,
    },
    /// Rename an archive member or directory.
    #[command(after_help=help::SEE_ALSO,after_long_help=help::MV_EXAMPLES)]
    Mv {
        /// Archive to update.
        archive: PathBuf,
        /// Member name or glob to move.
        from: String,
        /// New member path, or a directory ending in /.
        to: PathBuf,
        #[command(flatten)]
        options: edit::Options,
        #[command(flatten)]
        limits: Limits,
        #[command(flatten)]
        progress: ProgressOptions,
    },
    /// Search the contents of archived files.
    #[command(after_help = help::SEE_ALSO, after_long_help = help::GREP_EXAMPLES)]
    Grep {
        /// Regular expression to search for.
        pattern: String,
        /// Archives to search.
        #[arg(required = true)]
        archives: Vec<PathBuf>,
        #[command(flatten)]
        options: logs::GrepOptions,
        #[command(flatten)]
        names: select::Names,
        #[command(flatten)]
        progress: ProgressOptions,
    },
    /// Write checksums of the files in an archive, as sha256sum and its like do.
    ///
    /// `sha256sum -c`, `sha512sum -c` and `b3sum -c` can check extracted files against them. The
    /// archive is read once, whatever is selected.
    #[command(after_help = help::SEE_ALSO, after_long_help = help::SUM_EXAMPLES)]
    Sum {
        /// Archive to read. This command needs a named file.
        archive: PathBuf,
        /// Only these members, each with everything below it.
        #[arg(value_name = "MEMBER")]
        members: Vec<PathBuf>,
        /// The checksum to compute.
        #[arg(long, value_enum, value_name = "ALGORITHM", default_value = "sha256")]
        hash: sum::Sum,
        #[command(flatten)]
        select: select::Patterns,
        #[command(flatten)]
        password: passwd::Input,
        #[command(flatten)]
        open: age_args::Open,
        #[command(flatten)]
        progress: ProgressOptions,
    },
    /// Show what changed between two archives, or between an archive and a folder.
    ///
    /// The formats can differ. What only one of them records, such as owners, is not
    /// compared. The exit status is 0 without differences and 1 with some.
    #[command(after_help = help::SEE_ALSO, after_long_help = help::DIFF_EXAMPLES)]
    Diff {
        /// The older archive, or its .manifest file.
        old: PathBuf,
        /// The newer archive or its .manifest file, or the folder that OLD was extracted into or
        /// made from. In a folder only what has a name from the top level of OLD is compared.
        new: PathBuf,
        #[command(flatten)]
        options: diff::Options,
        #[command(flatten)]
        password: passwd::Input,
        #[command(flatten)]
        open: age_args::Open,
        #[command(flatten)]
        names: select::Names,
        #[command(flatten)]
        progress: ProgressOptions,
    },
    /// Find which archives hold a file, by its contents or its name.
    ///
    /// Only manifests are read, never the archives' contents: ARCHIVE.manifest, or the one inside a
    /// tar.zst. The exit status is 1 when nothing was found.
    #[command(after_help = help::SEE_ALSO, after_long_help = help::FIND_EXAMPLES)]
    Find {
        #[command(flatten)]
        wanted: find::Wanted,
        /// Folders to look in, with everything below them, and archives or .manifest files.
        #[arg(default_value = ".")]
        places: Vec<PathBuf>,
        #[command(flatten)]
        options: find::Options,
    },
    /// Show the archives in a folder: their size, age, contents and who signed them.
    ///
    /// What is in an archive comes from its manifest. One without a manifest is listed, with - for
    /// what is not known. No archive is read, so `xc verify` is what tells whether one is intact.
    #[command(after_help = help::SEE_ALSO, after_long_help = help::CATALOG_EXAMPLES)]
    Catalog {
        /// Folders to look in, with everything below them, and archives or .manifest files.
        #[arg(default_value = ".")]
        places: Vec<PathBuf>,
        /// Write one JSON document on stdout.
        #[arg(long)]
        json: bool,
    },
    /// Extract and compress from the menus of Finder, Dolphin and GNOME Files.
    ///
    /// The menus never replace a file. They ask for passwords in a dialog, and show how it goes in
    /// notifications. On Linux these need notify-send, and zenity or kdialog.
    #[command(after_help = help::SEE_ALSO, after_long_help = help::DESKTOP_EXAMPLES)]
    Desktop {
        #[command(subcommand)]
        action: desktop::Action,
    },
    /// List entries in an archive, detecting the format from its contents.
    ///
    /// Progress goes to stderr and is hidden when the listing goes directly
    /// to a terminal.
    #[command(visible_aliases = ["l", "ls"], disable_help_flag = true, after_help = help::SEE_ALSO, after_long_help = help::LIST_EXAMPLES)]
    List {
        /// Archive to list. Use - to read a tar stream from stdin.
        archive: PathBuf,
        /// List only these members, with everything below them. With --json or --jsonl, more archives.
        #[arg(value_name = "MEMBER")]
        members: Vec<PathBuf>,
        #[command(flatten)]
        select: select::Patterns,
        #[command(flatten)]
        json: listing::Json,
        #[command(flatten)]
        view: listing::Options,
        /// Do not page long terminal output.
        #[arg(long)]
        no_pager: bool,
        #[command(flatten)]
        password: passwd::Input,
        #[command(flatten)]
        age: age_args::Open,
        /// Print help.
        #[arg(long, action = clap::ArgAction::Help)]
        help: Option<bool>,
        #[command(flatten)]
        progress: ProgressOptions,
    },
    /// Show an archive's format, entry counts, sizes, and metadata.
    #[command(visible_alias = "i", after_help = help::SEE_ALSO, after_long_help = help::INFO_EXAMPLES)]
    Info {
        /// Archive file to inspect. This command needs a named file.
        archive: PathBuf,
        /// Print archive details as JSON instead of a human-readable report.
        #[arg(long)]
        json: bool,
        /// List the first entries too, as many as fit on the screen. This is what xc FILE does.
        #[arg(long, conflicts_with = "json")]
        first_entries: bool,
        /// Do not page long terminal output.
        #[arg(long)]
        no_pager: bool,
        #[command(flatten)]
        password: passwd::Input,
        #[command(flatten)]
        age: age_args::Open,
        #[command(flatten)]
        names: select::Names,
        #[command(flatten)]
        progress: ProgressOptions,
    },
    /// Write one or more archive members to stdout.
    ///
    /// Member contents are written in the order requested, with no separator.
    /// ZIP, plain tar, and seekable tar.zst can read a member without decoding
    /// the members before it.
    #[command(after_help = help::SEE_ALSO, after_long_help = help::CAT_EXAMPLES)]
    Cat {
        /// Archive file to read. This command needs a named file.
        archive: PathBuf,
        /// Member names, exactly as xc list shows them.
        #[arg(required = true)]
        members: Vec<PathBuf>,
        /// Page text when stdout is a terminal.
        #[arg(long)]
        pager: bool,
        /// Allow binary data on the terminal when using --pager.
        #[arg(long, requires = "pager")]
        force: bool,
        /// Write the last N bytes of each member.
        #[arg(long, conflicts_with_all = ["range", "pager"], value_name="N")]
        tail: Option<u64>,
        /// Write an inclusive zero-based byte range A-B for each member.
        #[arg(long,value_parser=cat::Slice::parse_range,conflicts_with="pager",value_name="A-B")]
        range: Option<cat::Slice>,
        /// Verify the selected bytes against the archive manifest.
        #[arg(long)]
        verify: bool,
        #[command(flatten)]
        password: passwd::Input,
        #[command(flatten)]
        age: age_args::Open,
        #[command(flatten)]
        names: select::Names,
        #[command(flatten)]
        progress: ProgressOptions,
    },
    /// Read an archive member as text in a terminal pager.
    #[command(after_help = help::SEE_ALSO, after_long_help = help::VIEW_EXAMPLES)]
    View {
        /// Archive to read.
        archive: PathBuf,
        /// Member name, exactly as xc list shows it.
        member: PathBuf,
        /// Allow binary data on the terminal.
        #[arg(long)]
        force: bool,
        #[command(flatten)]
        password: passwd::Input,
        #[command(flatten)]
        age: age_args::Open,
        #[command(flatten)]
        names: select::Names,
        #[command(flatten)]
        progress: ProgressOptions,
    },
    /// Browse, preview and mark archive members in a terminal.
    #[command(after_help = help::SEE_ALSO, after_long_help = help::BROWSE_EXAMPLES)]
    Browse {
        /// Archive file to open.
        archive: PathBuf,
        /// Extract marked members into this directory (default: current directory).
        #[arg(short = 'C', long, value_name = "DIR", default_value = ".")]
        directory: PathBuf,
        #[command(flatten)]
        names: select::Names,
        #[command(flatten)]
        progress: ProgressOptions,
    },
    /// Extract an archive or unpack one compressed file.
    ///
    /// A lone top-level folder is kept as is. Other archives get a new folder
    /// named after the archive. A raw compressed file unpacks next to itself.
    ///
    /// Entries that would land outside the destination are refused, and named with the reason:
    /// https://github.com/s4njee/xcaliburv2/blob/main/xc/docs/security.md
    #[command(visible_alias = "x", after_help = help::SEE_ALSO, after_long_help = help::EXTRACT_EXAMPLES)]
    Extract {
        /// Archive to extract, or its HTTPS address. Use - to read a tar stream from stdin.
        archive: PathBuf,
        /// Show what would be written, replaced, skipped or refused, without writing anything.
        #[arg(long, conflicts_with = "skip_identical")]
        dry_run: bool,
        /// Use this destination instead of choosing one automatically.
        #[arg(short = 'C', long, value_name = "DIR")]
        directory: Option<PathBuf>,
        /// Extract into the current directory, the same as -C .
        #[arg(long, conflicts_with = "directory")]
        here: bool,
        #[command(flatten)]
        conflict: ConflictOptions,
        /// Leave byte-for-byte identical files untouched, regardless of policy.
        #[arg(long)]
        skip_identical: bool,
        /// Afterwards, remove what the archive doesn't have from the folders it holds.
        ///
        /// When the archive holds more than one folder at its top, or --strip-components is given,
        /// this includes the folder given with -C itself. With member names, globs or --exclude,
        /// only what they select is removed. Look at it with --dry-run first.
        #[arg(long, conflicts_with_all = ["keep_partial", "salvage", "re_root", "rename", "backup"])]
        sync: bool,
        /// After an error or Ctrl-C, keep what was extracted instead of undoing it.
        #[arg(long, conflicts_with = "dry_run")]
        keep_partial: bool,
        /// Extract what can be read of a damaged archive, and name what is lost.
        #[arg(long, conflicts_with_all = ["dry_run", "re_root", "size_hint"])]
        salvage: bool,
        #[command(flatten)]
        expect: expect::Options,
        /// Skip digest checks against a detached or embedded manifest.
        #[arg(long)]
        no_verify: bool,
        /// Do not limit what xc can reach while it extracts. See docs/security.md.
        #[arg(long)]
        no_sandbox: bool,
        /// Keep AppleDouble and Finder metadata when unpacking ZIPs.
        #[arg(long)]
        keep_mac_metadata: bool,
        /// Don't restore the extended attributes that a tar holds.
        #[arg(long)]
        no_xattrs: bool,
        /// Restore the access control lists that a tar holds. Linux only.
        #[arg(long)]
        acls: bool,
        /// Expected number of archive bytes when reading a pipe.
        #[arg(long, value_name = "BYTES")]
        size_hint: Option<u64>,
        /// Never prompt for a conflict, even on a terminal.
        #[arg(long)]
        no_input: bool,
        /// Drop this many leading path components from each member name.
        #[arg(long, default_value_t = 0)]
        strip_components: usize,
        /// Extract only these archive members or directory subtrees.
        #[arg(value_name = "MEMBER")]
        members: Vec<PathBuf>,
        #[command(flatten)]
        select: select::Patterns,
        /// Drop the parent of each selected member or subtree.
        #[arg(long)]
        re_root: bool,
        #[command(flatten)]
        bomb_limits: limits_args::ExtractLimits,
        #[command(flatten)]
        password: passwd::Input,
        #[command(flatten)]
        age: age_args::Open,
        #[command(flatten)]
        report: report::Options,
        #[command(flatten)]
        progress: ProgressOptions,
    },
    /// Compress files without wrapping them in a tar archive.
    ///
    /// With no output name, append the codec suffix to each input. The default
    /// is .zst. For one explicit output, prefer -o OUTPUT. The older INPUT OUTPUT
    /// form still works when the second path is missing, has a codec suffix, or
    /// either path is -. Use -- before the paths to treat them all as inputs.
    #[command(arg_required_else_help = true, override_usage = "xc compress [OPTIONS] <INPUT>...", after_help = help::SEE_ALSO, after_long_help = help::COMPRESS_EXAMPLES)]
    Compress {
        #[command(flatten)]
        files: streams::Options,
        /// Choose a codec instead of using the output suffix or the zstd default.
        #[arg(short, long, value_enum)]
        format: Option<RawFormat>,
        /// Override the codec's default compression level. See xc help levels.
        #[arg(long, long_help = help::stream_level_help())]
        level: Option<u32>,
        #[command(flatten)]
        preset: PresetArgs,
        #[command(flatten)]
        limits: Limits,
        #[command(flatten)]
        progress: ProgressOptions,
    },
    /// Decompress files, detecting each codec from the input bytes.
    ///
    /// With no output name, remove the codec suffix from each input, or append
    /// .out and warn if the suffix is unknown. For one explicit output, prefer
    /// -o OUTPUT. The older INPUT OUTPUT form still works when the second path
    /// isn't a compressed stream, or either path is -. Use -- before the paths
    /// to treat them all as inputs.
    #[command(arg_required_else_help = true, override_usage = "xc decompress [OPTIONS] <INPUT>...", after_help = help::SEE_ALSO, after_long_help = help::DECOMPRESS_EXAMPLES)]
    Decompress {
        #[command(flatten)]
        files: streams::Options,
        #[command(flatten)]
        progress: ProgressOptions,
    },
    /// Read every archive member and check its integrity without extracting it.
    #[command(visible_alias = "t", after_help = help::SEE_ALSO, after_long_help = help::TEST_EXAMPLES)]
    Test {
        /// Archive to test. Use - to read a tar stream from stdin.
        archive: PathBuf,
        /// Verify only these archive members or directory subtrees.
        #[arg(value_name = "MEMBER")]
        members: Vec<PathBuf>,
        #[command(flatten)]
        select: select::Patterns,
        #[command(flatten)]
        password: passwd::Input,
        #[command(flatten)]
        age: age_args::Open,
        #[command(flatten)]
        report: report::Options,
        #[command(flatten)]
        progress: ProgressOptions,
    },
    /// Run one job for a GUI using the JSON worker protocol.
    ///
    /// After launching the worker, send the two JSON lines shown in an example
    /// to stdin. Keep stdin open until the worker prints its result on stdout.
    /// See docs/worker.md for the full protocol.
    #[command(after_help = help::SEE_ALSO, after_long_help = help::WORKER_EXAMPLES)]
    Worker,
    /// Show the settings in effect and where each one comes from.
    ///
    /// Settings come from flags, then XC_* variables, then the configuration
    /// file (~/.config/xc/config.toml), then variables other tools read, such
    /// as ZSTD_CLEVEL, then xc's defaults.
    #[command(after_help = help::SEE_ALSO, after_long_help = help::CONFIG_EXAMPLES)]
    Config {
        /// Print the settings as JSON.
        #[arg(long, conflicts_with_all = ["path", "example"])]
        json: bool,
        /// Print only the configuration file's path.
        #[arg(long, conflicts_with = "example")]
        path: bool,
        /// Print a configuration file with every setting explained.
        #[arg(long)]
        example: bool,
    },
    /// Show what this xc can do on this computer, and what is missing.
    ///
    /// Lists every optional part with the reason if it is off, what xc knows
    /// about the terminal, and where it keeps files. For a bug report use
    /// --json, which names no file or folder.
    #[command(after_help = help::SEE_ALSO, after_long_help = help::DOCTOR_EXAMPLES)]
    Doctor {
        /// Print it as JSON, without paths.
        #[arg(long)]
        json: bool,
    },
    /// Show help for a command or a topic such as formats, levels, or presets.
    #[command(after_help = help::SEE_ALSO, after_long_help = help::HELP_EXAMPLES)]
    Help {
        /// Command or topic to explain. Omit to show top-level help.
        #[arg(value_enum)]
        topic: Option<help::Topic>,
    },
}

impl Action {
    /// The thread and memory flags, for commands that take them.
    fn preset(&self) -> PresetArgs {
        match self {
            Self::Create { preset, .. }
            | Self::Convert { preset, .. }
            | Self::Recompress { preset, .. }
            | Self::Append { preset, .. }
            | Self::Compress { preset, .. } => *preset,
            _ => PresetArgs::default(),
        }
    }

    /// The encoding of names that was asked for.
    fn name_encoding(&self) -> Option<xc_core::browse::Encoding> {
        match self {
            Self::List { select, .. }
            | Self::Extract { select, .. }
            | Self::Sum { select, .. }
            | Self::Test { select, .. } => select.names.encoding(),
            Self::Grep { names, .. }
            | Self::Diff { names, .. }
            | Self::Info { names, .. }
            | Self::Cat { names, .. }
            | Self::View { names, .. }
            | Self::Browse { names, .. } => names.encoding(),
            _ => None,
        }
    }

    /// The report that was asked for: its form, the command, and what it is about.
    fn report(&self) -> (report::Options, &'static str, &Path, Option<&Path>) {
        match self {
            Self::Create {
                report, archive, ..
            } => (*report, "create", archive, None),
            Self::Test {
                report, archive, ..
            } => (*report, "test", archive, None),
            Self::Extract {
                report, archive, ..
            } => (*report, "extract", archive, None),
            Self::Convert {
                report,
                input,
                output,
                ..
            } => (*report, "convert", input, Some(output)),
            Self::Recompress {
                report,
                input,
                output,
                ..
            } => (*report, "recompress", input, output.as_deref()),
            Self::Append {
                report, archive, ..
            } => (*report, "append", archive, None),
            Self::Add {
                options, archive, ..
            } => (options.report, "add", archive, None),
            Self::Rm {
                options, archive, ..
            } => (options.report, "rm", archive, None),
            Self::Mv {
                options, archive, ..
            } => (options.report, "mv", archive, None),
            _ => (report::Options::default(), "", Path::new(""), None),
        }
    }

    fn limits(&self) -> Limits {
        match self {
            Self::Create { limits, .. }
            | Self::Manifest { limits, .. }
            | Self::Convert { limits, .. }
            | Self::Recompress { limits, .. }
            | Self::Append { limits, .. }
            | Self::Add { limits, .. }
            | Self::Rm { limits, .. }
            | Self::Mv { limits, .. }
            | Self::Compress { limits, .. } => *limits,
            _ => Limits::default(),
        }
    }
}

#[derive(Clone, Copy, ValueEnum)]
enum Format {
    Tar,
    #[value(name = "tar.gz", alias = "tgz")]
    TarGz,
    #[value(name = "tar.bz2", alias = "tbz2")]
    TarBz2,
    /// Experimental bzip3-compressed tar (requires the experimental-bzip3 feature).
    #[value(name = "tar.bz3", alias = "tbz3")]
    TarBz3,
    #[value(name = "tar.xz", alias = "txz")]
    TarXz,
    #[value(name = "tar.zst", alias = "tzst")]
    TarZst,
    #[value(name = "tar.lz4", alias = "tlz4")]
    TarLz4,
    Zip,
    #[value(name = "7z")]
    SevenZip,
    Rar,
}

#[derive(Clone, Copy, ValueEnum)]
enum RawFormat {
    #[value(name = "gz", alias = "gzip")]
    Gzip,
    #[value(name = "bz2", alias = "bzip2")]
    Bzip2,
    /// Experimental bzip3 stream (requires the experimental-bzip3 feature).
    #[value(name = "bz3", alias = "bzip3")]
    Bzip3,
    Xz,
    #[value(name = "zst", alias = "zstd")]
    Zstd,
    Lz4,
}

impl From<RawFormat> for Filter {
    fn from(format: RawFormat) -> Self {
        match format {
            RawFormat::Gzip => Self::Gzip,
            RawFormat::Bzip2 => Self::Bzip2,
            RawFormat::Bzip3 => Self::Bzip3,
            RawFormat::Xz => Self::Xz,
            RawFormat::Zstd => Self::Zstd,
            RawFormat::Lz4 => Self::Lz4,
        }
    }
}

impl From<Format> for ArchiveFormat {
    fn from(format: Format) -> Self {
        match format {
            Format::Tar => Self::Tar(Filter::None),
            Format::TarGz => Self::Tar(Filter::Gzip),
            Format::TarBz2 => Self::Tar(Filter::Bzip2),
            Format::TarBz3 => Self::Tar(Filter::Bzip3),
            Format::TarXz => Self::Tar(Filter::Xz),
            Format::TarZst => Self::Tar(Filter::Zstd),
            Format::TarLz4 => Self::Tar(Filter::Lz4),
            Format::Zip => Self::Zip,
            Format::SevenZip => Self::SevenZip,
            Format::Rar => Self::Rar,
        }
    }
}

/// The parsers of signature files and public keys, for `xc/fuzz`.
#[doc(hidden)]
pub fn fuzz_signature(bytes: &[u8]) {
    signing::fuzz(bytes);
}

/// `xc`: the whole program, as the `xc` binary and the `xcalibur` multicall binary run it.
pub fn main() {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    if let Some(status) = complete::run(&args) {
        std::process::exit(status);
    }
    if x_term::llm::asked() {
        std::process::exit(x_term::llm::print(include_str!(
            "../../../../docs/llm/xc.md"
        )));
    }
    extract::CONFINE.store(true, std::sync::atomic::Ordering::Relaxed);
    passwd::reject_argv();
    let _plugins = keys::plugin::allow();
    tar_habit::check();
    let cli = plain::command_line(std::env::args_os().collect())
        .and_then(Cli::try_parse_from)
        .unwrap_or_else(|error| end_usage(&error));
    if matches!(cli.error_format, ErrorFormat::Json) {
        report::use_json_errors();
    }
    let loaded = config::Settings::load(cli.no_config);
    theme::configure(
        cli.color
            .or_else(|| loaded.as_ref().ok().and_then(config::Settings::color))
            .unwrap_or_default(),
    );
    let mut settings = match loaded {
        Ok(settings) => settings,
        // Help still works with a broken configuration.
        Err(error) if matches!(cli.command, Action::Help { .. }) => {
            error.report();
            config::Settings::empty()
        }
        Err(error) => {
            error.report();
            std::process::exit(2);
        }
    };
    if cli.quiet && cli.verbose != 0 {
        end_usage(&Cli::command().error(
            clap::error::ErrorKind::ArgumentConflict,
            "--quiet cannot be used with --verbose",
        ));
    }
    progress::configure(cli.quiet, cli.verbose);
    if !cli.quiet {
        for warning in &settings.warnings {
            progress::warning_line(format!("xc: warning: {warning}"));
        }
    }
    record_flags(&cli, &mut settings);
    xc_core::resources::set(xc_core::resources::Resources {
        threads: settings.threads(),
        memory_limit: settings.memory_limit(),
        frames: match &cli.command {
            Action::Create { frames, .. } => frames.chosen(),
            _ => Frames::ByLevel,
        },
    });
    config::install(settings);
    if cli.progress.progress.is_some()
        && matches!(
            cli.command,
            Action::Worker | Action::Help { .. } | Action::Config { .. } | Action::Doctor { .. }
        )
    {
        end_usage(&Cli::command().error(
            clap::error::ErrorKind::ArgumentConflict,
            "--progress only applies to commands that process files",
        ));
    }
    if wants_events(&cli) {
        events::start(subcommand().as_deref());
    }
    let (options, command, archive, output) = cli.command.report();
    report::start(options, command, archive, output);
    let job = CancelToken::new();
    let result = stdout::install_interrupt_handler(&job)
        .map_err(diagnostics::Diagnostic::from)
        .and_then(|()| {
            xc_core::cancel::scope(&job, || {
                let file = cli.warnings_file.clone();
                let names = cli.command.name_encoding();
                warnings::run(file.as_deref(), cli.strict, || {
                    xc_core::browse::with_name_encoding(names, || run(cli))
                })
            })
        });
    if let Err(error) = result {
        x_term::live::restore_cursor();
        report::error(&error);
        if error.error.is_cancelled() || job.is_cancelled() {
            if events::on() {
                let (code, message, _) = error.parts();
                events::error(code, &message, None, None);
            } else {
                error.report_interruption();
            }
            exit(exit::INTERRUPTED);
        }
        if error.error.is::<logs::NoMatches>()
            || error.error.is::<diff::Different>()
            || error.error.is::<find::NotFound>()
        {
            exit(exit::FAILURE);
        }
        if stdout::is_stdout_closed(&error.error) {
            // The reader of stdout went away (`xc list archive | head`).
            // Rust ignores SIGPIPE, so end the way tar and other filters
            // do: quietly, with the pipeline's signal as the status.
            // SAFETY: SIGPIPE is a valid signal and SIG_DFL is its default handler.
            unsafe {
                libc::signal(libc::SIGPIPE, libc::SIG_DFL);
                libc::raise(libc::SIGPIPE);
            }
            exit(128 + libc::SIGPIPE);
        }
        error.report();
        exit(exit::status(&error.error));
    }
    exit(0);
}

/// End the process with `code`, after the `done` event when events are on.
fn exit(mut code: i32) -> ! {
    match report::finish(code) {
        Err(error) if error.kind() != io::ErrorKind::BrokenPipe && code == 0 => {
            eprintln!("xc: writing the report to standard output: {error}");
            code = exit::status(&error.into());
        }
        _ => {}
    }
    events::done(code);
    std::process::exit(code);
}

/// Say what is wrong with the command line, or print the help or version it asks for, and end.
fn end_usage(error: &clap::Error) -> ! {
    if error.use_stderr() && report::asked_for_json_errors() {
        diagnostics::usage_error(error);
        std::process::exit(error.exit_code());
    }
    error.exit()
}

/// Whether this run writes the suite's events: `--progress=json` on the command line, or, with
/// no `--progress` there, `XC_PROGRESS=json` or `progress = "json"` in the configuration. Not for
/// commands that report no progress.
fn wants_events(cli: &Cli) -> bool {
    if matches!(
        cli.command,
        Action::Worker | Action::Help { .. } | Action::Config { .. } | Action::Doctor { .. }
    ) {
        return false;
    }
    let args: Vec<String> = std::env::args().collect();
    events::asked(&args)
        || !args.iter().any(|arg| arg.starts_with("--progress"))
            && matches!(config::get().progress(), Some(progress::Mode::Json))
}

/// The subcommand's name, for the `start` event.
fn subcommand() -> Option<String> {
    Cli::command()
        .try_get_matches_from(plain::command_line(std::env::args_os().collect()).ok()?)
        .ok()
        .and_then(|matches| matches.subcommand_name().map(str::to_owned))
}

/// Note the global flags in the settings, so they win and `xc config`
/// shows them.
fn record_flags(cli: &Cli, settings: &mut config::Settings) {
    let name = |value: &dyn Fn() -> Option<clap::builder::PossibleValue>| {
        value().map(|value| value.get_name().to_owned())
    };
    if let Some(text) = cli.color.and_then(|c| name(&|| c.to_possible_value())) {
        settings.set_flag("color", "--color", text);
    }
    if let Some(text) = cli
        .progress
        .progress
        .and_then(|m| name(&|| m.to_possible_value()))
    {
        settings.set_flag("progress", "--progress", text);
    }
    if let Some((preset, flag)) = cli.command.preset().chosen() {
        settings.set_preset(preset, flag);
    }
    if let Some(threads) = cli.command.limits().threads {
        settings.set_flag("threads", "--threads", threads.to_string());
    }
    if let Some(bytes) = cli.command.limits().memory_limit {
        settings.set_flag(
            "memory-limit",
            "--memory-limit",
            xc_core::resources::binary_size(bytes),
        );
    }
}

/// "backup.tar.zst", or "standard output" for `-`.
fn target(path: &Path) -> String {
    if path == Path::new("-") {
        "standard output".to_owned()
    } else {
        path.display().to_string()
    }
}

fn input_name(path: &Path) -> String {
    if path == Path::new("-") {
        expect::download()
            .map_or("standard input", |(_, url)| url)
            .to_owned()
    } else if let Some(url) = path.to_str().filter(|_| remote::is_url(path)) {
        remote::shown(url)
    } else if let Some((_, url)) = expect::download().filter(|(local, _)| local == path) {
        url.clone()
    } else {
        path.display().to_string()
    }
}

/// "project/", "a and b", or "project/ and 3 more".
fn sources(paths: &[PathBuf]) -> Option<String> {
    let names: Vec<String> = paths.iter().map(|path| target(path)).collect();
    match names.as_slice() {
        [] => None,
        [one] => Some(one.clone()),
        [one, two] => Some(format!("{one} and {two}")),
        [first, rest @ ..] => Some(format!("{first} and {} more", rest.len())),
    }
}

fn run(cli: Cli) -> Result<()> {
    let root = cli.progress.progress.or_else(|| config::get().progress());
    let shares_terminal = || io::stdout().is_terminal() && io::stderr().is_terminal();
    let (request, mode, job, password) = match cli.command {
        Action::Help { topic } => return help::run(topic).map_err(Into::into),
        Action::Config {
            json,
            path,
            example,
        } => return config_view::run(json, path, example).map_err(Into::into),
        Action::Doctor { json } => return doctor::run(json).map_err(Into::into),
        Action::Worker => {
            return xc_core::worker::serve(
                std::io::BufReader::new(std::io::stdin()),
                std::io::stdout(),
            )
            .map_err(Into::into);
        }
        Action::Create {
            archive,
            paths,
            format,
            level,
            overwrite,
            backup,
            progress,
            ..
        } => {
            return backup::create(
                job::Create {
                    archive,
                    sources: paths,
                    format: format.map(ArchiveFormat::from),
                    level,
                    overwrite,
                },
                backup,
                progress.mode(root),
            );
        }
        Action::Verify {
            archive,
            members,
            tree,
            content_only,
            json,
            key,
            password,
            open,
            progress,
        } => {
            let mode = progress.mode(root);
            return match tree {
                Some(tree) => {
                    verify::run_tree(&archive, &tree, content_only, json, key.as_deref(), mode)
                }
                None => verify::run(
                    &archive,
                    members,
                    json,
                    key.as_deref(),
                    (&open, &password),
                    mode,
                ),
            };
        }
        Action::Sign {
            archive,
            key,
            sign_also,
            password,
            progress,
        } => {
            return signing::run(&archive, &key, &password, sign_also, progress.mode(root));
        }
        Action::Key { command } => {
            return keys::run(command);
        }
        Action::Manifest {
            archive,
            export,
            dupes,
            inside,
            hashes,
            password,
            open,
            progress,
            ..
        } => {
            let sealed = age_args::header(&archive)?.is_some();
            let inside = inside || dupes || export.is_some();
            if hashes.plain_hashes && !(sealed && inside) || hashes.outboard && sealed {
                return Err(diagnostics::Diagnostic::with_hint(
                    xc_core::Error::invalid_request(if hashes.outboard {
                        "--outboard is not for an archive inside age"
                    } else {
                        "--plain-hashes is for what is inside an age archive"
                    }),
                    "Use --inside to list the members of an archive inside age.",
                ));
            }
            let _keys = if sealed && inside {
                open.install(&password, &archive, true)?
            } else {
                None
            };
            let display = progress::terminal(
                progress.mode(root),
                Job {
                    doing: "Reading",
                    done: "Read",
                    target: input_name(&archive),
                    context: None,
                    kind: Kind::Inspection,
                },
            );
            let mut output = stdout::stdout();
            let selection = hashes.selection();
            if dupes {
                let (source, groups) = xc_core::manifest::duplicates(&archive, display.progress())
                    .map_err(|error| diagnostics::archive_error(&archive, error))?;
                display.finish(None);
                dupes::report(&mut output, source, &groups).map_err(xc_core::Error::from)?;
                std::io::Write::flush(&mut output).map_err(xc_core::Error::from)?;
                return Ok(());
            }
            if let Some(export) = export {
                if archive
                    .extension()
                    .is_some_and(|extension| extension == "manifest")
                {
                    use xc_core::error::Context;
                    let file = std::fs::File::open(&archive)
                        .with_context(|| format!("opening manifest {}", archive.display()))?;
                    xc_core::manifest::export_manifest(
                        io::BufReader::new(file),
                        archive.file_stem(),
                        &mut output,
                        export.into(),
                    )?;
                } else {
                    xc_core::manifest::export_archive(
                        &archive,
                        &mut output,
                        export.into(),
                        display.progress(),
                    )
                    .map_err(|error| diagnostics::archive_error(&archive, error))?;
                }
            } else {
                let generate = if inside {
                    xc_core::manifest::generate_inside
                } else {
                    xc_core::manifest::generate_with_options
                };
                generate(
                    &archive,
                    &mut output,
                    display.progress(),
                    hashes
                        .is_explicit()
                        .then(|| hashes.member_options(selection.as_deref())),
                )
                .map_err(|error| diagnostics::archive_error(&archive, error))?;
            }
            std::io::Write::flush(&mut output).map_err(xc_core::Error::from)?;
            display.finish(None);
            return Ok(());
        }
        Action::Add {
            archive,
            paths,
            options,
            progress,
            ..
        } => {
            return edit::run(
                archive,
                edit::Edit::Add(paths),
                options,
                progress.mode(root),
            );
        }
        Action::Rm {
            archive,
            members,
            options,
            progress,
            ..
        } => {
            return edit::run(
                archive,
                edit::Edit::Remove(members),
                options,
                progress.mode(root),
            );
        }
        Action::Mv {
            archive,
            from,
            to,
            options,
            progress,
            ..
        } => {
            return edit::run(
                archive,
                edit::Edit::Move(from, to),
                options,
                progress.mode(root),
            );
        }
        Action::Append {
            archive,
            paths,
            level,
            password,
            open,
            progress,
            ..
        } => {
            let keys = (&open, &password);
            return logs::append(archive, &paths, level, keys, progress.mode(root));
        }
        Action::Find {
            wanted,
            places,
            options,
        } => return find::run(&wanted, &places, &options),
        Action::Desktop { action } => {
            let code = desktop::run(action)?;
            if code != 0 {
                std::process::exit(code);
            }
            return Ok(());
        }
        Action::Catalog { places, json } => return catalog::run(&places, json),
        Action::Sum {
            archive,
            members,
            hash,
            select,
            password,
            open,
            progress,
        } => {
            let _keys = open.install(&password, &archive, true)?;
            let selection = select.resolve(members)?;
            return password.access(&archive, true, || {
                sum::run(&archive, hash, selection.as_ref(), progress.mode(root))
            });
        }
        Action::Diff {
            old,
            new,
            options,
            password,
            open,
            progress,
            ..
        } => {
            let _old_keys = open.install(&password, &old, true)?;
            let _new_keys = if new.is_dir() {
                None
            } else {
                open.install(&password, &new, true)?
            };
            return password.access(&old, true, || {
                diff::run(&old, &new, &options, progress.mode(root))
            });
        }
        Action::Grep {
            pattern,
            archives,
            options,
            progress,
            ..
        } => {
            let mode = progress.mode(root);
            let display = progress::terminal(
                if shares_terminal() {
                    progress::only_summary(mode)
                } else {
                    mode
                },
                Job {
                    doing: "Searching",
                    done: "Searched",
                    target: sources(&archives).unwrap_or_default(),
                    context: None,
                    kind: Kind::Inspection,
                },
            );
            let matches = logs::grep(&pattern, &archives, options)?;
            display.finish_exact(
                &format!(
                    "Searched {} {}. {}",
                    archives.len(),
                    if archives.len() == 1 {
                        "archive"
                    } else {
                        "archives"
                    },
                    if matches {
                        "Found matching lines."
                    } else {
                        "No matches."
                    }
                ),
                &[],
            );
            if !matches {
                return Err(io::Error::other(logs::NoMatches).into());
            }
            return Ok(());
        }
        Action::Convert {
            input,
            output,
            format,
            level,
            overwrite,
            password,
            open,
            seal,
            new,
            progress,
            ..
        } => {
            let mut format = format.map(ArchiveFormat::from);
            let sealing = if let Some(inner) = age_args::inner_name(&output) {
                let inside = format
                    .or_else(|| ArchiveFormat::from_path(&inner))
                    .unwrap_or(ArchiveFormat::Tar(Filter::Zstd));
                seal.check_format(inside)?;
                format = Some(inside);
                let passphrase = passwd::Input::from_file(new.new_password_file);
                let sources = std::slice::from_ref(&input);
                Some(seal.sealing(&passphrase, new.weak.weak_ok, &output, sources)?)
            } else {
                seal.check_unused("Name the output NAME.tar.zst.age.")?;
                if new.new_password_file.is_some() || new.weak.weak_ok {
                    return Err(xc_core::Error::invalid_request(
                        "--new-password-file and --weak-ok are for an output inside age",
                    )
                    .into());
                }
                None
            };
            let _keys = open.install(&password, &input, true)?;
            return password.access(&input.clone(), true, || {
                rewrite::run(
                    input,
                    Some(output),
                    format,
                    level,
                    overwrite,
                    rewrite::How::Convert(sealing.as_ref()),
                    progress.mode(root),
                )
            });
        }
        Action::Rekey {
            options,
            to,
            new,
            password,
            open,
            progress,
        } => {
            return rekey::run(&options, &to, new, &password, &open, progress.mode(root));
        }
        Action::Recompress {
            input,
            output,
            format,
            level,
            overwrite,
            progress,
            ..
        } => {
            return rewrite::run(
                input,
                output,
                format.map(ArchiveFormat::from),
                level,
                overwrite,
                rewrite::How::Recompress,
                progress.mode(root),
            );
        }
        Action::Info {
            archive,
            json,
            first_entries,
            no_pager,
            password,
            age,
            progress,
            ..
        } => {
            let sealed = age_args::header(&archive)?;
            if let Some(header) = sealed
                .as_ref()
                .filter(|header| !age.has_key(&password, header))
            {
                // PQ1.2: without a key, info still says how the archive is encrypted.
                return Ok(info::sealed(&archive, header, json)?);
            }
            let _keys = age.install(&password, &archive, true)?;
            let display = progress::terminal(
                progress.mode(root),
                Job {
                    doing: "Inspecting",
                    done: "Inspected",
                    target: input_name(&archive),
                    context: None,
                    kind: Kind::Inspection,
                },
            );
            let form = match (json, first_entries) {
                (true, _) => info::Form::Json,
                (_, true) => info::Form::FirstEntries,
                _ => info::Form::Report,
            };
            let count = password.access_names(&archive, || {
                info::run(&archive, form, &display, no_pager)
                    .map_err(|error| diagnostics::archive_error(&archive, error))
            })?;
            display.finish(Some(count));
            return Ok(());
        }
        Action::Cat {
            archive,
            members,
            pager,
            force,
            tail,
            range,
            verify,
            password,
            age,
            progress,
            ..
        } => {
            let mode = if shares_terminal() {
                progress::only_summary(progress.mode(root))
            } else {
                progress.mode(root)
            };
            let display = progress::terminal(
                mode,
                Job {
                    doing: "Reading members from",
                    done: "Read members from",
                    target: input_name(&archive),
                    context: None,
                    kind: Kind::Members,
                },
            );
            let _keys = age.install(&password, &archive, true)?;
            password.access(&archive, true, || {
                cat::run(
                    &archive,
                    &members,
                    display.progress(),
                    pager.then_some(force),
                    range.or_else(|| tail.map(cat::Slice::Tail)),
                    verify,
                )
            })?;
            display.finish(None);
            return Ok(());
        }
        Action::View {
            archive,
            member,
            force,
            password,
            age,
            progress,
            ..
        } => {
            let mode = if io::stdout().is_terminal() {
                progress::only_summary(progress.mode(root))
            } else {
                progress.mode(root)
            };
            let display = progress::terminal(
                mode,
                Job {
                    doing: "Reading member from",
                    done: "Read member from",
                    target: input_name(&archive),
                    context: None,
                    kind: Kind::Members,
                },
            );
            let _keys = age.install(&password, &archive, true)?;
            password.access(&archive, true, || {
                cat::run(
                    &archive,
                    &[member],
                    display.progress(),
                    Some(force),
                    None,
                    false,
                )
            })?;
            display.finish(None);
            return Ok(());
        }
        Action::Browse {
            archive,
            directory,
            progress,
            ..
        } => {
            return browser::run(&archive, directory, progress.mode(root));
        }
        Action::List {
            archive,
            members,
            select,
            json,
            view,
            no_pager,
            password,
            age,
            progress,
            ..
        } => {
            let first = archive.clone();
            let _keys = age.install(&password, &first, true)?;
            return password.access_names(&first, || {
                if json.given() {
                    let archives: Vec<_> = std::iter::once(archive).chain(members).collect();
                    let selection = select.resolve(Vec::new())?;
                    let mode = progress.mode(root);
                    let job = Job {
                        doing: "Listing",
                        done: "Listed",
                        target: sources(&archives).unwrap_or_default(),
                        context: None,
                        kind: Kind::Archive,
                    };
                    let display = progress::terminal(
                        if shares_terminal() {
                            progress::only_summary(mode)
                        } else {
                            mode
                        },
                        job,
                    );
                    let count = listing::write_json(
                        json,
                        &archives,
                        selection.as_ref(),
                        display.progress(),
                    )?;
                    display.finish(Some(count));
                    return Ok(());
                }
                let other = members.iter().any(|path| path.is_file());
                let selection = select.resolve(members)?;
                // `xc list a.tar b.tar` reads like a listing of two archives.
                let explain = |error: xc_core::Error| {
                    if other && error.is::<xc_core::error::NoSuchMember>() {
                        return diagnostics::Diagnostic::with_hint(
                            error.in_archive(&first),
                            "To list several archives, use xc list --json.",
                        );
                    }
                    diagnostics::archive_error(&first, error)
                };
                let job = Job {
                    doing: "Listing",
                    done: "Listed",
                    target: input_name(&archive),
                    context: None,
                    kind: Kind::Archive,
                };
                let mode = if io::stdout().is_terminal() {
                    progress::only_summary(progress.mode(root))
                } else {
                    progress.mode(root)
                };
                let display = progress::terminal(mode, job);
                if remote::is_url(&archive) {
                    let index = remote::index(&archive, display.progress())
                        .map_err(|error| diagnostics::archive_error(&archive, error))?;
                    let shown = listing::Shown::new(&index, selection.as_ref()).map_err(explain)?;
                    let view = listing::View::new(view);
                    pager::automatic(no_pager, |out| match &view {
                        Some(view) => view.write(&shown, out),
                        None => shown.write_names(out),
                    })?;
                    display.finish(Some(shown.len()));
                    return Ok(());
                }
                let view = listing::View::new(view);
                if view.is_some() || selection.is_some() {
                    let count = listing::run(
                        view.as_ref(),
                        selection.as_ref(),
                        &archive,
                        &display,
                        no_pager,
                    )
                    .map_err(explain)?;
                    display.finish(Some(count));
                    return Ok(());
                }
                let request = Request::List(job::List {
                    archive,
                    print_names: true,
                });
                let outcome = match pager::automatic(no_pager, |out| {
                    let mut stdout = job::Stdout {
                        writer: out,
                        file: None,
                    };
                    job::run(&request, Some(&mut stdout), display.progress())
                }) {
                    Ok(value) => value,
                    Err(error) => {
                        let Request::List(list) = &request else {
                            unreachable!()
                        };
                        if listing::show_raw(&list.archive, &error, no_pager)? {
                            display.finish(Some(1));
                            return Ok(());
                        }
                        return Err(diagnostics::job_error(&request, error));
                    }
                };
                if let Some(job::Outcome::Listed { members }) = outcome {
                    display.finish(Some(members.len() as u64));
                }
                Ok(())
            });
        }
        Action::Test {
            archive,
            members,
            select,
            password,
            age,
            progress,
            ..
        } => {
            let job = Job {
                doing: "Testing",
                done: "Tested",
                target: input_name(&archive),
                context: None,
                kind: Kind::Archive,
            };
            let keys = age.install(&password, &archive, true)?;
            let request = match select.resolve(members)? {
                None => Request::Test(job::Test { archive }),
                Some(selection) => Request::TestSelected(job::TestSelected {
                    archive,
                    selection: selection.selectors,
                    matching: selection.matching,
                }),
            };
            (request, progress.mode(root), job, (password, keys))
        }
        Action::Extract {
            archive,
            dry_run,
            directory,
            here,
            conflict,
            skip_identical,
            sync,
            keep_partial,
            salvage,
            expect,
            no_verify,
            no_sandbox,
            keep_mac_metadata,
            no_xattrs,
            acls,
            size_hint,
            no_input,
            strip_components,
            members,
            select,
            re_root,
            bomb_limits,
            password,
            age,
            progress,
            ..
        } => {
            let directory = if here {
                Some(PathBuf::from("."))
            } else {
                directory
            };
            let automatic = directory.is_none();
            let mut archive = archive;
            let selection = select.resolve(members)?;
            let mode = progress.mode(root);
            let conflicts = conflict.policy();
            if sync {
                sync::check(&archive, conflicts)?;
            }
            // An answer could keep a file under a name that the archive doesn't have.
            let no_input = no_input || sync;
            let (check, mut index) = expect.begin(
                &mut archive,
                &expect::Plan {
                    held_back: !keep_partial && !salvage && !dry_run,
                    destination: directory.as_deref(),
                    needs_index: (selection.is_some() || re_root) && !salvage && !dry_run,
                },
                mode,
            )?;
            let input = archive.clone();
            let keys = age.install(&password, &input, !no_input)?;
            if keys.is_some() && !no_sandbox && input == Path::new("-") {
                age_args::unlock_stdin()?;
            }
            let mut created = None;
            let result = password.access(&input, !no_input, || {
                if !no_sandbox {
                    created = extract::confine(
                        &archive,
                        directory.as_deref(),
                        (
                            dry_run,
                            if keep_partial || salvage {
                                Left::Ignore
                            } else {
                                Left::Undo
                            },
                        ),
                        (index.is_some(), check.as_deref()),
                    )?;
                }
                let options = job::ExtractOptions {
                    skip_identical,
                    size_hint: size_hint.or(check.as_ref().and_then(|check| check.len)),
                    verify_manifest: !no_verify
                        && !check.as_ref().is_some_and(|check| check.covers_stream()),
                    undo: (!keep_partial && !salvage).then(Default::default),
                    before_publish: check.as_ref().map(expect::Check::hook),
                    attributes: Some(xc_core::tarball::Attributes::everyday(!no_xattrs, acls)),
                    ..Default::default()
                };
                let request = job::Extract {
                    archive,
                    destination: directory.unwrap_or_else(|| PathBuf::from(".")),
                    conflicts,
                    strip_components,
                    members: Vec::new(),
                    keep_going: false,
                    limits: bomb_limits.limits(),
                };
                if salvage {
                    let (selection, matching) = selection
                        .map(|selection| (selection.selectors, selection.matching))
                        .unwrap_or_default();
                    let request = job::ExtractSelected {
                        extract: request,
                        selection,
                        re_root,
                        flatten: false,
                        special_permissions: Default::default(),
                        matching,
                    };
                    return extract::salvage(
                        request,
                        automatic,
                        mode,
                        no_input,
                        keep_mac_metadata,
                        options,
                    );
                }
                if selection.is_some() || re_root {
                    let (selection, matching) = selection
                        .map(|selection| (selection.selectors, selection.matching))
                        .unwrap_or_default();
                    let request = job::ExtractSelected {
                        extract: request,
                        selection,
                        re_root,
                        flatten: false,
                        special_permissions: Default::default(),
                        matching,
                    };
                    if dry_run {
                        let request = Request::ExtractSelected(request);
                        return extract::dry_run(
                            request,
                            automatic,
                            no_input,
                            keep_mac_metadata,
                            sync,
                        );
                    }
                    let plan = sync::Plan::new(
                        sync,
                        &Request::ExtractSelected(request.clone()),
                        automatic,
                        keep_mac_metadata,
                    )?;
                    return extract::run_selection(
                        request.clone(),
                        index.take(),
                        automatic,
                        mode,
                        no_input,
                        keep_mac_metadata,
                        options,
                    )
                    .map_err(|error| {
                        let request = Request::ExtractSelected(request);
                        extract::explain_refusals(error, request, automatic, keep_mac_metadata)
                    })
                    .and_then(|()| plan.map_or(Ok(()), sync::Plan::remove));
                }
                if dry_run {
                    let request = Request::Extract(request);
                    return extract::dry_run(request, automatic, no_input, keep_mac_metadata, sync);
                }
                let plan = sync::Plan::new(
                    sync,
                    &Request::Extract(request.clone()),
                    automatic,
                    keep_mac_metadata,
                )?;
                extract::run(
                    request.clone(),
                    automatic,
                    mode,
                    no_input,
                    keep_mac_metadata,
                    options,
                )
                .map_err(|error| {
                    let request = Request::Extract(request);
                    extract::explain_refusals(error, request, automatic, keep_mac_metadata)
                })
                .and_then(|()| plan.map_or(Ok(()), sync::Plan::remove))
            });
            if let Some(created) = created
                && (result.is_ok() || keep_partial || salvage)
            {
                created.keep();
            }
            return match (result, check) {
                (Ok(()), Some(check)) => check.conclude(&input),
                (Err(error), Some(check)) => {
                    let error = check.explain(&input, error);
                    check.keep_after_failure();
                    Err(error)
                }
                (result, None) => result,
            };
        }
        Action::Compress {
            files,
            format,
            level,
            progress,
            ..
        } => {
            return streams::run(
                files,
                streams::Operation::Compress {
                    format: format.map(Filter::from),
                    level,
                },
                progress.mode(root),
            );
        }
        Action::Decompress { files, progress } => {
            return streams::run(files, streams::Operation::Decompress, progress.mode(root));
        }
    };
    request
        .validate()
        .map_err(|error| diagnostics::validation_error(&request, error))?;
    let display = progress::terminal(mode, job);
    let archive = match &request {
        Request::Test(test) => &test.archive,
        Request::TestSelected(test) => &test.archive,
        _ => unreachable!("all other commands return from their arm"),
    };
    let (password, _keys) = password;
    // BRW-5: `xc info` says that the whole archive passed.
    let testing = match &request {
        Request::Test(_) => xc_core::browse::IndexCache::default_location()
            .and_then(|dir| xc_core::browse::IndexCache::new(dir).testing(archive)),
        _ => None,
    };
    let outcome = password.access(archive, true, || {
        let mut damage = job::Damage::default();
        stdout::with_stdout(|stdout| {
            let (outcome, found) = job::run_test(&request, Some(stdout), display.progress());
            damage = found;
            outcome
        })
        .map_err(|error| {
            display.clear_live_rows();
            report::damaged(&damage);
            diagnostics::test_error(&request, archive, error, &damage)
        })
    })?;
    if let Some(testing) = testing {
        testing.passed();
    }
    match outcome {
        job::Outcome::Tested { entries } => {
            report::counted(entries);
            let archive = input_name(archive);
            let noun = if entries == 1 { "entry" } else { "entries" };
            display.finish_named(&format!("Tested {archive} ({entries} {noun})"));
        }
        _ => display.finish(None),
    }
    Ok(())
}

/// Every error the `xc` commands can report, pinned to its kind (backlog
/// API-5). A GUI shows a dialog per kind, so changing one is an API change.
#[cfg(test)]
mod error_kinds {
    use super::*;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::path::Path;
    use xc_core::tarball;

    struct Case {
        name: &'static str,
        args: Vec<String>,
        code: &'static str,
        message: &'static str,
    }

    fn tar_with(name: &[u8], kind: tar::EntryType, link: &[u8]) -> Vec<u8> {
        let mut header = tar::Header::new_old();
        header.as_old_mut().name[..name.len()].copy_from_slice(name);
        header.as_old_mut().linkname[..link.len()].copy_from_slice(link);
        header.set_entry_type(kind);
        header.set_mode(0o644);
        header.set_size(0);
        header.set_cksum();
        let mut bytes = header.as_bytes().to_vec();
        bytes.resize(512 * 4, 0);
        bytes
    }

    fn gzip(data: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        Filter::Gzip
            .encode(&mut out, None, |w| Ok(w.write_all(data)?), || {})
            .unwrap();
        out
    }

    fn cases(dir: &Path) -> Vec<Case> {
        let p = |name: &str| dir.join(name).display().to_string();
        let src = p("src");
        fs::create_dir_all(dir.join("src/sub")).unwrap();
        fs::write(dir.join("src/a.txt"), vec![b'a'; 50_000]).unwrap();
        fs::write(dir.join("exists.tar"), b"old").unwrap();
        fs::write(dir.join("empty"), b"").unwrap();
        fs::write(dir.join("text"), b"just some text\n").unwrap();
        fs::write(dir.join("plain"), vec![b'x'; 2000]).unwrap();
        fs::write(dir.join("exists.gz"), b"old").unwrap();
        let tgz = gzip(&tar_with(b"file", tar::EntryType::Regular, b""));
        fs::write(dir.join("short.tar.gz"), &tgz[..tgz.len() / 2]).unwrap();
        let gz = gzip(&vec![b'z'; 100_000]);
        fs::write(dir.join("short.gz"), &gz[..gz.len() / 2]).unwrap();
        let mut bad_gz = gz.clone();
        let middle = bad_gz.len() / 2;
        bad_gz[middle..middle + 16].fill(0x5a);
        fs::write(dir.join("bad.gz"), &bad_gz).unwrap();
        fs::write(
            dir.join("escape.tar"),
            tar_with(b"../evil", tar::EntryType::Regular, b""),
        )
        .unwrap();
        fs::write(
            dir.join("symlink.tar"),
            tar_with(b"link", tar::EntryType::Symlink, b"../../outside"),
        )
        .unwrap();
        let unreadable = dir.join("unreadable.tar");
        fs::write(&unreadable, tar_with(b"file", tar::EntryType::Regular, b"")).unwrap();
        fs::set_permissions(&unreadable, fs::Permissions::from_mode(0o000)).unwrap();
        fs::create_dir_all(dir.join("into")).unwrap();
        fs::write(dir.join("into/file"), b"mine").unwrap();
        fs::write(
            dir.join("file.tar"),
            tar_with(b"file", tar::EntryType::Regular, b""),
        )
        .unwrap();

        let case = |name, args: &[&str], code, message| Case {
            name,
            args: args.iter().map(|arg| arg.to_string()).collect(),
            code,
            message,
        };
        let mut cases = vec![
            case(
                "create: unknown suffix",
                &["create", &p("out.foo"), &src],
                "invalid_request",
                "unknown archive suffix",
            ),
            case(
                "create: destination exists",
                &["create", &p("exists.tar"), &src],
                "conflict",
                "already exists",
            ),
            case(
                "create: missing input",
                &["create", &p("out.tar"), &p("missing")],
                "io",
                "No such file or directory",
            ),
            case(
                "create: input with a parent component",
                &["create", &p("out.tar"), "../src"],
                "invalid_request",
                "under a name with ..",
            ),
            case(
                "create: tar.gz level out of range",
                &["create", &p("out.tar.gz"), &src, "--level", "10"],
                "invalid_request",
                "invalid compression level 10",
            ),
            case(
                "list: missing archive",
                &["list", &p("missing.tar")],
                "io",
                "No such file or directory",
            ),
            case(
                "list: empty file",
                &["list", &p("empty")],
                "not_an_archive",
                "is empty, not an archive",
            ),
            case(
                "list: text file",
                &["list", &p("text")],
                "not_an_archive",
                "is UTF-8 text, not an archive",
            ),
            case(
                "list: truncated tar.gz",
                &["list", &p("short.tar.gz")],
                "truncated",
                "",
            ),
            case(
                "extract: member escapes the destination",
                &["extract", &p("escape.tar"), "-C", &p("out1")],
                "unsafe_path",
                "refusing unsafe archive path ../evil",
            ),
            case(
                "extract: symlink escapes the destination",
                &["extract", &p("symlink.tar"), "-C", &p("out2")],
                "unsafe_path",
                "outside extraction root",
            ),
            case(
                "extract: file exists",
                &["extract", &p("file.tar"), "-C", &p("into")],
                "conflict",
                "",
            ),
            case(
                "compress: unknown suffix",
                &["compress", &p("plain"), &p("plain.foo")],
                "invalid_request",
                "unknown compression suffix",
            ),
            case(
                "compress: destination exists",
                &["compress", &p("plain"), &p("exists.gz")],
                "conflict",
                "already exists",
            ),
            case(
                "compress: missing input",
                &["compress", &p("missing"), &p("out.gz")],
                "io",
                "No such file or directory",
            ),
            case(
                "decompress: not compressed",
                &["decompress", &p("plain"), &p("out.raw")],
                "not_an_archive",
                "is UTF-8 text, not a compressed stream",
            ),
            case(
                "decompress: truncated",
                &["decompress", &p("short.gz"), &p("out2.raw")],
                "truncated",
                "",
            ),
            case(
                "decompress: corrupt",
                &["decompress", &p("bad.gz"), &p("out3.raw")],
                "corrupt",
                "",
            ),
        ];
        // SAFETY: geteuid has no preconditions.
        if unsafe { libc::geteuid() } != 0 {
            cases.push(case(
                "list: permission denied",
                &["list", &p("unreadable.tar")],
                "permission_denied",
                "Permission denied",
            ));
        }
        if cfg!(feature = "libarchive") {
            let zip = dir.join("good.zip");
            ArchiveFormat::Zip
                .create(
                    xc_core::Sink::File(&zip),
                    None,
                    tarball::source_roots([dir.join("src")]).unwrap(),
                    false,
                    &xc_core::progress::Progress::default(),
                )
                .unwrap();
            let mut bytes = fs::read(&zip).unwrap();
            let middle = bytes.len() / 2;
            bytes[middle..middle + 16].fill(0x5a);
            fs::write(dir.join("bad.zip"), bytes).unwrap();
            cases.extend([
                case(
                    "create: zip level out of range",
                    &["create", &p("out.zip"), &src, "--level", "10"],
                    "invalid_request",
                    "invalid compression level 10 for ZIP",
                ),
                case("list: damaged zip", &["list", &p("bad.zip")], "corrupt", ""),
            ]);
            let on_path = std::env::var_os("PATH").is_some_and(|path| {
                std::env::split_paths(&path).any(|dir| dir.join("rar").is_file())
            });
            if !on_path {
                cases.push(case(
                    "create: rar without RARLAB rar",
                    &["create", &p("out.rar"), &src],
                    "helper_missing",
                    "RARLAB rar not found",
                ));
            }
        }
        if !cfg!(feature = "experimental-bzip3") {
            cases.push(case(
                "create: bzip3 not built",
                &["create", &p("out.tar.bz3"), &src],
                "unsupported_format",
                "bzip3 is experimental",
            ));
        }
        cases
    }

    #[test]
    fn cli_errors_map_to_kinds() {
        let dir = tempfile::tempdir().unwrap();
        let mut failures = Vec::new();
        for case in cases(dir.path()) {
            let cli = Cli::try_parse_from(
                std::iter::once("xc".to_owned()).chain(case.args.iter().cloned()),
            )
            .unwrap();
            let error = match run(cli) {
                Ok(()) => {
                    failures.push(format!("{}: succeeded", case.name));
                    continue;
                }
                Err(diagnostic) => diagnostic.error,
            };
            let message = format!("{error:#}");
            if error.code() != case.code || !message.contains(case.message) {
                failures.push(format!(
                    "{}: got {} ({message}), want {} ({})",
                    case.name,
                    error.code(),
                    case.code,
                    case.message
                ));
            }
        }
        assert!(failures.is_empty(), "{failures:#?}");
    }
}

#[cfg(test)]
mod docs {
    /// The man pages and completions (plan.md CONTRACT-2), from the clap definitions.
    #[test]
    fn man_pages_and_completions_follow_the_cli() {
        use clap::CommandFactory;
        let sections = include_str!("../../../man/xc.roff");
        x_docs::check_with(super::Cli::command(), sections, super::complete::amend);
    }
}

/// `xct`: the whole program, as the `xct` binary and the `xcalibur` multicall binary run it.
pub fn xct_main() -> ! {
    if x_term::llm::asked() {
        std::process::exit(x_term::llm::print(include_str!(
            "../../../../docs/llm/xct.md"
        )));
    }
    let code = match xct::run(std::env::args_os().skip(1).collect()) {
        Ok(code) => code,
        Err(error) if xct::is_archive_output_broken_pipe(&error) => {
            // Rust ignores SIGPIPE by default. For archive output GNU tar
            // terminates quietly with the original pipeline signal instead.
            // SAFETY: SIGPIPE is a valid signal and SIG_DFL is its default handler.
            unsafe {
                libc::signal(libc::SIGPIPE, libc::SIG_DFL);
                libc::raise(libc::SIGPIPE);
            }
            128 + libc::SIGPIPE
        }
        Err(error) => {
            eprintln!("xct: {error:#}");
            if let Some(code) = xct::usage_exit_code(&error) {
                eprintln!("Try 'xct --help' or 'xct --usage' for more information.");
                code
            } else {
                2
            }
        }
    };
    xct::finish_events(code);
    std::process::exit(code);
}
