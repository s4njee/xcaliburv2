//! One command tree for the parser, help, man pages and completions.

use clap::{
    Args, Command, Subcommand, ValueEnum, ValueHint, arg,
    builder::{OsStringValueParser, TypedValueParser},
    value_parser,
};
use std::{ffi::OsString, io, ops::RangeInclusive, path::PathBuf, time::Duration};
use xb_core::apps::App;
use xb_core::check::Subset;
use xb_core::fs_snapshot::Provider;
use xb_core::prune::MaxUnused;
use xb_core::retention::{Count, Within};
use xb_core::snapshots::GroupBy;

#[derive(Args)]
pub struct Options {
    /// Repository: a directory, s3://BUCKET/PREFIX, azure://ACCOUNT/CONTAINER/PREFIX, gs://BUCKET/PREFIX, b2://BUCKET/PREFIX?id=ID, swift://CONTAINER/PREFIX, webdav+https://HOST/PATH, rclone://REMOTE/PATH, sftp://USER@HOST/PATH, ssh://USER@HOST/PATH or iroh://ID/PATH with xxbackup there [environment: XXB_REPO]
    #[arg(long, global = true, value_name = "REPO", value_hint = ValueHint::AnyPath)]
    pub repo: Option<PathBuf>,
    /// Read the password from the one line of FILE [environment: XXB_PASSWORD_FILE]
    #[arg(long, global = true, value_name = "FILE", value_hint = ValueHint::FilePath)]
    pub password_file: Option<PathBuf>,
    /// Read the password from COMMAND's stdout
    #[arg(long, global = true, value_name = "COMMAND")]
    pub password_command: Option<OsString>,
    /// Open the repository with the age identities or recovery key in FILE [environment: XXB_IDENTITY_FILE]
    #[arg(long, global = true, value_name = "FILE", value_hint = ValueHint::FilePath)]
    pub identity: Option<PathBuf>,
    /// Keep caches in DIR [environment: XXB_CACHE_DIR]
    #[arg(long, global = true, value_name = "DIR", value_hint = ValueHint::DirPath)]
    pub cache_dir: Option<PathBuf>,
    /// Wait up to TIME (90s, 5m, 2h) for others that use the repository
    #[arg(long, global = true, value_name = "TIME", value_parser = duration)]
    pub retry_lock: Option<Duration>,
    /// Send at most SIZE per second to the repository (500K, 2M)
    #[arg(long, global = true, value_name = "SIZE", value_parser = rate)]
    pub limit_upload: Option<u64>,
    /// Read at most SIZE per second from the repository (500K, 2M)
    #[arg(long, global = true, value_name = "SIZE", value_parser = rate)]
    pub limit_download: Option<u64>,
    /// Say at the end how many requests the storage service got, which it may charge for
    #[arg(long, global = true)]
    pub requests: bool,
    /// Print JSON to stdout: a line per job event, or one document for a list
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
pub enum Encryption {
    /// Encrypt with age and open with a password
    Age,
    /// Anyone who can read the repository can read the backups
    Off,
}

#[derive(Clone, Copy, ValueEnum)]
pub enum Compression {
    /// Compress unless the content does not get smaller
    Auto,
    /// Always compress
    Zstd,
    Off,
}

#[derive(Args)]
pub struct Init {
    /// How the repository is encrypted
    #[arg(long, value_name = "HOW", default_value = "age")]
    pub encryption: Encryption,
    /// How parts are compressed
    #[arg(long, value_name = "HOW", default_value = "auto")]
    pub compression: Compression,
    /// Write a page to print, with the key and what to do with it, to the new FILE (HTML)
    #[arg(long, value_name = "FILE", value_hint = ValueHint::FilePath)]
    pub recovery_kit: Option<PathBuf>,
    /// Make S3 refuse to delete what a restore needs. The bucket must have Object Lock
    #[arg(long, value_name = "MODE", requires = "retain")]
    pub object_lock: Option<ObjectLock>,
    /// For how many days after an upload, or after the last `prune` for what is still in use (30d)
    #[arg(long, value_name = "DAYS", requires = "object_lock", value_parser = days)]
    pub retain: Option<u32>,
}

#[derive(Clone, Copy, ValueEnum)]
pub enum ObjectLock {
    /// People with a special permission can still delete
    Governance,
    /// Nobody can delete, not even the owner of the account
    Compliance,
}

#[derive(Args)]
pub struct Backup {
    /// Files and directories to back up, or a command with --stdin-from-command
    #[arg(value_name = "PATH", required_unless_present_any = ["files_from", "files_from_raw", "stdin", "app"], value_hint = ValueHint::AnyPath)]
    pub paths: Vec<PathBuf>,
    /// Also back up the paths in FILE, one per line (- for standard input)
    #[arg(long, value_name = "FILE", value_hint = ValueHint::FilePath)]
    pub files_from: Vec<PathBuf>,
    /// The same with a NUL byte after each path
    #[arg(long, value_name = "FILE", value_hint = ValueHint::FilePath)]
    pub files_from_raw: Vec<PathBuf>,
    /// Back up standard input as one file
    #[arg(long, conflicts_with_all = ["paths", "files_from", "files_from_raw", "stdin_from_command"])]
    pub stdin: bool,
    /// Run the command after -- and back up its output. If it fails there is no snapshot
    #[arg(long, requires = "paths", conflicts_with_all = ["files_from", "files_from_raw"])]
    pub stdin_from_command: bool,
    /// The name of that file in the snapshot
    #[arg(long, value_name = "NAME", default_value = "stdin")]
    pub stdin_filename: PathBuf,
    /// Also back up a database or the volumes of a container, with KIND postgres, mysql, sqlite
    /// or container and options such as db=NAME, file=PATH, container=NAME, host=HOST and user=NAME
    #[arg(long, value_name = "KIND[,OPTION=VALUE...]", value_parser = app(), conflicts_with_all = ["stdin", "stdin_from_command"])]
    pub app: Vec<App>,
    /// Sign the snapshot with the key in FILE, which `key signing` makes [environment: XXB_SIGNING_KEY]
    #[arg(long, value_name = "FILE", value_hint = ValueHint::FilePath)]
    pub sign: Option<PathBuf>,
    /// Leave out what matches PATTERN (gitignore syntax, or re:REGEX)
    #[arg(long, short, value_name = "PATTERN")]
    pub exclude: Vec<String>,
    /// The same without regard to case
    #[arg(long, value_name = "PATTERN")]
    pub iexclude: Vec<String>,
    /// Read patterns from FILE, one per line
    #[arg(long, value_name = "FILE", value_hint = ValueHint::FilePath)]
    pub exclude_file: Vec<PathBuf>,
    /// Leave out what is in directories with a valid CACHEDIR.TAG
    #[arg(long)]
    pub exclude_caches: bool,
    /// Leave out what is in directories with a file NAME that starts with HEADER
    #[arg(long, value_name = "NAME[:HEADER]")]
    pub exclude_if_present: Vec<OsString>,
    /// Leave out files larger than SIZE (500M, 2G)
    #[arg(long, value_name = "SIZE", value_parser = size)]
    pub exclude_larger_than: Option<u64>,
    /// Leave out well-known names: caches, trash or node_modules
    #[arg(long, value_name = "NAME", value_delimiter = ',')]
    pub exclude_preset: Vec<String>,
    /// Do not enter other file systems
    #[arg(long, short = 'x')]
    pub one_file_system: bool,
    /// Store the numbers of owners and not their names
    #[arg(long)]
    pub numeric_ids: bool,
    /// Read the files from a snapshot of their file system, so that all are from one moment:
    /// btrfs, zfs, lvm, or auto for what there is (Linux)
    #[arg(long, value_name = "KIND", conflicts_with_all = ["stdin", "stdin_from_command"])]
    pub fs_snapshot: Option<Provider>,
    /// Run a shell command first. If it fails there is no backup
    #[arg(long, value_name = "COMMAND", value_hint = ValueHint::CommandString)]
    pub run_before: Option<String>,
    /// Run a shell command at the end, also after a failure. XXB_STATUS has the result
    #[arg(long, value_name = "COMMAND", value_hint = ValueHint::CommandString)]
    pub run_after: Option<String>,
    /// Run a shell command if the backup fails. XXB_ERROR has the reason
    #[arg(long, value_name = "COMMAND", value_hint = ValueHint::CommandString)]
    pub run_on_error: Option<String>,
    /// How long each of these commands may take
    #[arg(long, value_name = "TIME", default_value = "10m", value_parser = duration)]
    pub hook_timeout: Duration,
    /// Store the content of named pipes and block devices
    #[arg(long)]
    pub read_special: bool,
    /// Store every file whole and new, so that tar alone unpacks each part. Takes the full space
    #[arg(long)]
    pub standalone: bool,
    /// The host in the snapshot, if not this computer's name
    #[arg(long, value_name = "NAME")]
    pub host: Option<String>,
    /// Add tags
    #[arg(long, value_name = "TAG", value_delimiter = ',')]
    pub tag: Vec<String>,
    /// Add a description
    #[arg(
        long,
        value_name = "TEXT",
        default_value = "",
        hide_default_value = true
    )]
    pub description: String,
    /// The snapshot that this one follows, if not the newest of its group
    #[arg(long, value_name = "SNAPSHOT")]
    pub parent: Option<String>,
    /// What snapshots share to follow each other: host, paths, tags
    #[arg(long, value_name = "FIELDS", default_value = "host,paths")]
    pub group_by: GroupBy,
    /// The time in the snapshot, if not now
    #[arg(long, value_name = "TIME")]
    pub time: Option<String>,
    /// How to see that a file did not change: ctime,size,inode, mtime,size,inode, size, or off to read all
    #[arg(long, value_name = "MODE", default_value = "ctime,size,inode")]
    pub files_cache: String,
    /// Threads that read files [default: one per processor]
    #[arg(long, value_name = "N", default_value_t = 0, hide_default_value = true)]
    pub threads: usize,
    /// Show what a backup would do and store nothing
    #[arg(long, short = 'n')]
    pub dry_run: bool,
}

#[derive(Args)]
pub struct Select {
    /// Only snapshots of this host
    #[arg(long, value_name = "NAME")]
    pub host: Vec<String>,
    /// Only snapshots with all of these tags ("" for those without)
    #[arg(long, value_name = "TAG[,TAG...]")]
    pub tag: Vec<String>,
    /// Only snapshots of this path
    #[arg(long, value_name = "PATH", value_hint = ValueHint::AnyPath)]
    pub path: Vec<PathBuf>,
    /// Only snapshots made at TIME or later
    #[arg(long, value_name = "TIME")]
    pub after: Option<String>,
    /// Only snapshots made at TIME or earlier
    #[arg(long, value_name = "TIME")]
    pub before: Option<String>,
}

#[derive(Args)]
pub struct Snapshots {
    /// Only these snapshots: IDs, how they start, or latest
    #[arg(value_name = "SNAPSHOT")]
    pub snapshots: Vec<String>,
    #[command(flatten)]
    pub select: Select,
    /// Only the N newest of each group
    #[arg(long, value_name = "N")]
    pub latest: Option<usize>,
    /// Show groups that share host, paths or tags
    #[arg(long, value_name = "FIELDS")]
    pub group_by: Option<GroupBy>,
    /// Show one short line per snapshot
    #[arg(long, short)]
    pub compact: bool,
}

#[derive(Args)]
pub struct Ls {
    /// A snapshot ID, how it starts, or latest
    #[arg(value_name = "SNAPSHOT")]
    pub snapshot: String,
    /// What to list
    #[arg(value_name = "PATH", default_value = "/", value_hint = ValueHint::AnyPath)]
    pub place: PathBuf,
    /// Also list what is in the directories below
    #[arg(long, short = 'R')]
    pub recursive: bool,
    /// Show mode, owner, size and time
    #[arg(long, short)]
    pub long: bool,
    #[command(flatten)]
    pub select: Select,
}

#[derive(Clone, Copy, ValueEnum)]
pub enum Type {
    #[value(alias = "f")]
    File,
    #[value(alias = "d")]
    Dir,
    #[value(alias = "l")]
    Symlink,
}

#[derive(Args)]
pub struct Find {
    /// Names or paths to find (gitignore syntax, or re:REGEX)
    #[arg(value_name = "PATTERN", required_unless_present_any = ["hash", "type", "min_size", "max_size", "newer", "older"])]
    pub patterns: Vec<String>,
    /// Match patterns without regard to case
    #[arg(long, short)]
    pub ignore_case: bool,
    /// Find files with this BLAKE3 digest
    #[arg(long, value_name = "B3")]
    pub hash: Option<String>,
    /// Find only this type
    #[arg(long, value_name = "TYPE")]
    pub r#type: Option<Type>,
    /// Find files of SIZE (500M, 2G) or more
    #[arg(long, value_name = "SIZE", value_parser = size)]
    pub min_size: Option<u64>,
    /// Find files of SIZE or less
    #[arg(long, value_name = "SIZE", value_parser = size)]
    pub max_size: Option<u64>,
    /// Find what was changed at TIME or later
    #[arg(long, value_name = "TIME")]
    pub newer: Option<String>,
    /// Find what was changed at TIME or earlier
    #[arg(long, value_name = "TIME")]
    pub older: Option<String>,
    /// Search only this snapshot
    #[arg(long, value_name = "SNAPSHOT")]
    pub snapshot: Vec<String>,
    #[command(flatten)]
    pub select: Select,
}

#[derive(Args)]
pub struct Diff {
    /// The older snapshot: an ID, how it starts, or latest
    #[arg(value_name = "OLD")]
    pub old: String,
    /// The newer snapshot
    #[arg(value_name = "NEW")]
    pub new: String,
    /// Compare only what is here
    #[arg(value_name = "PATH", default_value = "/", value_hint = ValueHint::AnyPath)]
    pub place: PathBuf,
    /// Also list what has only another time, owner, mode or attribute
    #[arg(long)]
    pub metadata: bool,
    #[command(flatten)]
    pub select: Select,
}

/// Manage keys
#[derive(Args)]
pub struct Key {
    #[command(subcommand)]
    pub command: KeyCommand,
}

#[derive(Args)]
pub struct Repair {
    #[command(subcommand)]
    pub command: RepairCommand,
}

#[derive(Subcommand)]
pub enum RepairCommand {
    /// Make lost indexes of parts again
    Index {
        /// Show what would be done
        #[arg(long, short = 'n')]
        dry_run: bool,
    },
    /// Replace damaged snapshots by some that have all that can be saved, and list the files that cannot
    Snapshots {
        /// Show what would be done, and which files are lost
        #[arg(long, short = 'n')]
        dry_run: bool,
        /// Read all parts in full, to also find data that has changed
        #[arg(long)]
        read_data: bool,
        /// Forget the damaged snapshots. Without this they stay
        #[arg(long)]
        forget: bool,
        /// Repair the snapshots that the key in FILE has signed, and not the others
        #[arg(long, value_name = "FILE", value_hint = ValueHint::FilePath)]
        sign: Option<PathBuf>,
    },
}

#[derive(Args)]
pub struct Daemon {
    /// Speak to the daemon of the whole computer, not to that of this user
    #[arg(long)]
    pub system: bool,
    #[command(subcommand)]
    pub command: DaemonCommand,
}

#[derive(Subcommand)]
pub enum DaemonCommand {
    /// Show whether the daemon runs and what it does
    Status,
    /// List the repositories that the daemon knows
    Repositories,
    /// Save the repository of --repo and its password options under NAME
    Add {
        #[arg(value_name = "NAME")]
        name: String,
    },
    /// Forget a repository. Nothing in it changes
    Remove {
        #[arg(value_name = "NAME")]
        name: String,
    },
    /// Start a backup that goes on without this command
    Backup {
        /// The name of a repository that the daemon knows
        #[arg(value_name = "REPOSITORY")]
        repository: String,
        #[arg(value_name = "PATH", required = true, value_hint = ValueHint::AnyPath)]
        paths: Vec<PathBuf>,
        /// Show what the backup does until it ends
        #[arg(long)]
        follow: bool,
    },
    /// List the plans, when they run next and when their backups last succeeded
    Plans,
    /// Run a plan now, whatever its schedule and conditions
    Run {
        #[arg(value_name = "PLAN")]
        plan: String,
        /// Show what the backups do until they end
        #[arg(long)]
        follow: bool,
    },
    /// Try to restore from each destination of a plan now
    Drill {
        #[arg(value_name = "PLAN")]
        plan: String,
        /// Show what the drills do until they end
        #[arg(long)]
        follow: bool,
    },
    /// Send a test message to a channel of notify.toml
    Notify {
        #[arg(value_name = "CHANNEL")]
        channel: String,
    },
    /// List the jobs that wait or run and the last that ended
    Jobs,
    /// List jobs that ended, the newest first
    History {
        /// Only those of this plan
        #[arg(value_name = "PLAN")]
        plan: Option<String>,
        /// No more than this
        #[arg(long, value_name = "N", default_value_t = 50, value_parser = clap::value_parser!(u16).range(1..=500))]
        limit: u16,
    },
    /// Show what jobs do. With JOB until that one ends
    Watch {
        #[arg(value_name = "JOB")]
        job: Option<u64>,
    },
    /// Stop a job. A backup goes on from there the next time
    Cancel {
        #[arg(value_name = "JOB")]
        job: u64,
    },
}

#[derive(Args)]
pub struct Plan {
    /// Speak to the daemon of the whole computer, not to that of this user
    #[arg(long, global = true)]
    pub system: bool,
    #[command(subcommand)]
    pub command: PlanCommand,
}

#[derive(Subcommand)]
pub enum PlanCommand {
    /// Look for mistakes in plan files. This needs no daemon
    Validate {
        /// Plan files. - is standard input
        #[arg(value_name = "FILE", required = true, value_hint = ValueHint::FilePath)]
        files: Vec<PathBuf>,
    },
    /// Give plan files to the daemon. The name of the file is that of the plan
    Import {
        #[arg(value_name = "FILE", required = true, value_hint = ValueHint::FilePath)]
        files: Vec<PathBuf>,
    },
    /// Show the files of the daemon's plans, or write them to a folder
    Export {
        /// Names of plans. Without any, all of them
        #[arg(value_name = "PLAN")]
        plans: Vec<String>,
        /// Write a file for each plan into this folder. Existing files stay as they are
        #[arg(long, value_name = "DIR", value_hint = ValueHint::DirPath)]
        to: Option<PathBuf>,
    },
    /// Show what importing plan files would change. Exit code 3 if something would
    Diff {
        #[arg(value_name = "FILE", required = true, value_hint = ValueHint::FilePath)]
        files: Vec<PathBuf>,
    },
}

#[derive(Subcommand)]
pub enum KeyCommand {
    /// List the keys that open the repository
    List,
    /// Add a password, or people who can open the repository with their own age key
    Add {
        /// Let the owner of this public key in, instead of adding a password
        #[arg(long, value_name = "AGE1...")]
        recipient: Vec<String>,
        /// Read the new password from the one line of FILE
        #[arg(long, value_name = "FILE", conflicts_with = "recipient", value_hint = ValueHint::FilePath)]
        new_password_file: Option<PathBuf>,
    },
    /// Remove a key. Who used it before may have kept what it opens
    Remove {
        /// The ID, or how it starts
        #[arg(value_name = "ID")]
        id: String,
    },
    /// Replace the password
    Passwd {
        /// Read the new password from the one line of FILE
        #[arg(long, value_name = "FILE", value_hint = ValueHint::FilePath)]
        new_password_file: Option<PathBuf>,
    },
    /// Replace the key that encrypts the data, for all that is stored from now on.
    ///
    /// Do this when somebody has the key who should not have it any more. Whoever knows the
    /// password can read the new key too, so give a new password as well.
    Rotate {
        /// Also encrypt all that is stored already for the new key, as `key rewrite` does
        #[arg(long)]
        rewrite: bool,
        /// Let the owner of this public key in, instead of the password
        #[arg(long, value_name = "AGE1...")]
        recipient: Vec<String>,
        /// Take the new password from the one line of FILE, instead of the one there is
        #[arg(long, value_name = "FILE", value_hint = ValueHint::FilePath)]
        new_password_file: Option<PathBuf>,
        /// Remove all other keys. Their owners cannot open the repository any more
        #[arg(long)]
        remove_others: bool,
        /// With --rewrite, sign the snapshots again that the key in FILE has signed
        #[arg(long, value_name = "FILE", requires = "rewrite", value_hint = ValueHint::FilePath)]
        sign: Option<PathBuf>,
    },
    /// Encrypt what is stored already for the new key, after `key rotate`
    ///
    /// All data that an earlier key opens is written again. What it opens itself goes when prune
    /// deletes the old parts.
    Rewrite {
        /// Only say how much it is
        #[arg(short = 'n', long)]
        dry_run: bool,
        /// Sign the snapshots again that the key in FILE has signed
        #[arg(long, value_name = "FILE", value_hint = ValueHint::FilePath)]
        sign: Option<PathBuf>,
    },
    /// Write a recovery kit: a page to print, with the key and what to do with it (HTML)
    Export {
        /// The new file
        #[arg(value_name = "FILE", value_hint = ValueHint::FilePath)]
        file: PathBuf,
    },
    /// Create the key with which this computer signs snapshots, and show its public key
    Signing {
        /// The secret key. If it exists, only its public key is shown
        #[arg(value_name = "FILE", value_hint = ValueHint::FilePath)]
        file: PathBuf,
    },
}

#[derive(Clone, Copy, PartialEq, ValueEnum)]
pub enum By {
    Host,
    /// Also shows how the repository grew
    Snapshot,
}

#[derive(Args)]
pub struct Stats {
    /// Only these snapshots: IDs, how they start, or latest
    #[arg(value_name = "SNAPSHOT")]
    pub snapshots: Vec<String>,
    /// Also show a line for each of these
    #[arg(long, value_name = "WHAT")]
    pub by: Option<By>,
    #[command(flatten)]
    pub select: Select,
}

#[derive(Clone, Copy, ValueEnum)]
pub enum Archive {
    Tar,
    #[value(name = "tar.zst")]
    TarZst,
    /// Needs room for the files in the directory for temporary files
    Zip,
    /// The same
    #[value(name = "7z")]
    SevenZip,
}

#[derive(Args)]
pub struct Export {
    /// A snapshot ID, how it starts, or latest
    #[arg(value_name = "SNAPSHOT")]
    pub snapshot: String,
    /// The repository that gets the snapshot. It is created if it is not there
    #[arg(value_name = "DEST", value_hint = ValueHint::DirPath, required_unless_present = "to_tape")]
    pub destination: Option<PathBuf>,
    /// Write a new repository with the snapshot as one tar to the tape in DEVICE, behind what is there
    /// (Linux; use /dev/nst0 and not /dev/st0, which rewinds)
    #[arg(long, value_name = "DEVICE", value_hint = ValueHint::FilePath, conflicts_with = "destination")]
    pub to_tape: Option<PathBuf>,
    #[command(flatten)]
    pub tape: ToTape,
    /// Store every file whole, so that tar alone unpacks each part. This is always so
    #[arg(long)]
    pub standalone: bool,
    #[command(flatten)]
    pub other: Other,
    #[command(flatten)]
    pub select: Select,
}

#[derive(Args)]
pub struct ToTape {
    /// The label of the tar on the tape, if not the repository and the snapshot
    #[arg(long, value_name = "TEXT", requires = "to_tape")]
    pub label: Option<String>,
    /// Write from the start of the tape. Everything on it is lost
    #[arg(long, requires = "to_tape")]
    pub overwrite_tape: bool,
    /// Do not read the tape back
    #[arg(long, requires = "to_tape")]
    pub no_verify: bool,
    /// Keep the list of tapes in FILE [tapes.jsonl in /var/lib/xxbackup or ~/.local/state/xxbackup]
    #[arg(long, value_name = "FILE", value_hint = ValueHint::FilePath, requires = "to_tape")]
    pub catalog: Option<PathBuf>,
}

#[derive(Args)]
pub struct Tapes {
    /// Read the list in FILE [tapes.jsonl in /var/lib/xxbackup or ~/.local/state/xxbackup]
    #[arg(long, value_name = "FILE", value_hint = ValueHint::FilePath)]
    pub catalog: Option<PathBuf>,
}

// How to open the repository that gets a copy.
#[derive(Args)]
pub struct Other {
    /// How a new repository is encrypted
    #[arg(long, value_name = "HOW", default_value = "age")]
    pub encryption: Encryption,
    /// How the parts of a new repository are compressed
    #[arg(long, value_name = "HOW", default_value = "auto")]
    pub compression: Compression,
    /// Read the password of DEST from FILE
    #[arg(long, value_name = "FILE", value_hint = ValueHint::FilePath)]
    pub dest_password_file: Option<PathBuf>,
    /// Do not lock the repository that is read, for one that cannot be written to
    #[arg(long)]
    pub no_lock: bool,
}

#[derive(Args)]
#[command(group = clap::ArgGroup::new("out").required(true).multiple(true))]
pub struct Rewrite {
    /// Snapshot IDs, how they start, or latest. Without any, all that the other options select
    #[arg(value_name = "SNAPSHOT")]
    pub snapshots: Vec<String>,
    /// Take out what matches the pattern, as with backup
    #[arg(long, short = 'e', value_name = "PATTERN", group = "out")]
    pub exclude: Vec<String>,
    /// The same without regard to case
    #[arg(long, value_name = "PATTERN", group = "out")]
    pub iexclude: Vec<String>,
    /// Take out what the patterns in FILE match
    #[arg(long, value_name = "FILE", value_hint = ValueHint::FilePath, group = "out")]
    pub exclude_file: Vec<PathBuf>,
    /// Take out files larger than SIZE
    #[arg(long, value_name = "SIZE", value_parser = size, group = "out")]
    pub exclude_larger_than: Option<u64>,
    /// Show how much would go from each snapshot
    #[arg(long, short = 'n')]
    pub dry_run: bool,
    /// Forget the snapshots that were replaced. Without this they stay
    #[arg(long)]
    pub forget: bool,
    /// Rewrite the snapshots that the key in FILE has signed, and not the others
    #[arg(long, value_name = "FILE", value_hint = ValueHint::FilePath)]
    pub sign: Option<PathBuf>,
    #[command(flatten)]
    pub select: Select,
}

#[derive(Args)]
pub struct Copy {
    /// The repository that gets the snapshots. It is created if it is not there
    #[arg(value_name = "DEST", value_hint = ValueHint::DirPath)]
    pub destination: PathBuf,
    /// Snapshot IDs, how they start, or latest. Without any, all that the other options select
    #[arg(value_name = "SNAPSHOT")]
    pub snapshots: Vec<String>,
    #[command(flatten)]
    pub other: Other,
    #[command(flatten)]
    pub select: Select,
}

#[derive(Args)]
pub struct Replicate {
    /// The place of the copy. It is created if it is not there
    #[arg(value_name = "DEST", value_hint = ValueHint::DirPath)]
    pub destination: PathBuf,
    /// Go on until interrupted, and look for new snapshots after each TIME (30s, 10m, 1h)
    #[arg(long, value_name = "TIME", value_parser = duration, conflicts_with = "dry_run")]
    pub every: Option<Duration>,
    /// Show what would be copied
    #[arg(long, short = 'n')]
    pub dry_run: bool,
    /// Do not lock the repository that is read, for one that cannot be written to
    #[arg(long)]
    pub no_lock: bool,
}

#[derive(Args)]
pub struct ImportTar {
    /// A tar that is not compressed, or - for standard input
    #[arg(value_name = "FILE", value_hint = ValueHint::FilePath)]
    pub file: PathBuf,
    /// Sign the snapshot with the key in FILE, which `key signing` makes [environment: XXB_SIGNING_KEY]
    #[arg(long, value_name = "FILE", value_hint = ValueHint::FilePath)]
    pub sign: Option<PathBuf>,
    /// The host in the snapshot, if not this computer's name
    #[arg(long, value_name = "NAME")]
    pub host: Option<String>,
    /// Add tags
    #[arg(long, value_name = "TAG", value_delimiter = ',')]
    pub tag: Vec<String>,
    /// Add a description
    #[arg(
        long,
        value_name = "TEXT",
        default_value = "",
        hide_default_value = true
    )]
    pub description: String,
    /// The time in the snapshot, if not now
    #[arg(long, value_name = "TIME")]
    pub time: Option<String>,
}

#[derive(Args)]
pub struct Dump {
    /// A snapshot ID, how it starts, or latest
    #[arg(value_name = "SNAPSHOT")]
    pub snapshot: String,
    /// The file or directory in the snapshot
    #[arg(value_name = "PATH", value_hint = ValueHint::AnyPath)]
    pub place: PathBuf,
    /// Write an archive, as for a directory [default for directories: tar]
    #[arg(long, value_name = "FORMAT")]
    pub archive: Option<Archive>,
    /// Do not lock the repository, for one that cannot be written to
    #[arg(long)]
    pub no_lock: bool,
    #[command(flatten)]
    pub select: Select,
}

#[derive(Clone, Copy, ValueEnum)]
pub enum Overwrite {
    /// Files that are there stay
    Never,
    /// Replace files whose size or time differs, also to complete a restore
    IfChanged,
    /// Replace files that are older than in the snapshot
    IfNewer,
    Always,
}

#[derive(Args)]
pub struct Mount {
    /// An empty directory
    #[arg(value_name = "DIRECTORY", value_hint = ValueHint::DirPath)]
    pub target: PathBuf,
    /// Let other users in, each as far as the modes of the files allow
    #[arg(long)]
    pub allow_other: bool,
    /// Do not lock the repository, for one that cannot be written to. Prune can then take files away
    #[arg(long)]
    pub no_lock: bool,
    #[command(flatten)]
    pub select: Select,
}

#[derive(Clone, Copy, ValueEnum)]
pub enum Thaw {
    /// Within 12 hours, or 48 for Deep Archive. The cheapest
    Bulk,
    /// Within 5 hours, 12 for Deep Archive or 15 for Azure
    Standard,
    /// Within minutes, or an hour for Azure. Deep Archive does not have it
    Expedited,
}

#[derive(Args)]
pub struct Restore {
    /// A snapshot ID or latest, with the path in it to restore
    #[arg(value_name = "SNAPSHOT[:PATH]")]
    pub snapshot: OsString,
    /// Restore below DIR, which is made if needed
    #[arg(long, short, value_name = "DIR", value_hint = ValueHint::DirPath)]
    pub target: PathBuf,
    /// Restore only what matches PATTERN
    #[arg(long, short, value_name = "PATTERN")]
    pub include: Vec<String>,
    /// Leave out what matches PATTERN
    #[arg(long, short, value_name = "PATTERN")]
    pub exclude: Vec<String>,
    /// What to do with files that are there
    #[arg(long, value_name = "WHEN", default_value = "never")]
    pub overwrite: Overwrite,
    /// Remove what the snapshot does not have from the restored directories
    #[arg(long)]
    pub delete: bool,
    /// Read each restored file again and compare its digest
    #[arg(long)]
    pub verify: bool,
    /// As root, use the numbers of owners and not their names
    #[arg(long)]
    pub numeric_ids: bool,
    /// Threads that write files [default: one per processor]
    #[arg(long, value_name = "N", default_value_t = 0, hide_default_value = true)]
    pub threads: usize,
    /// Ask for what is in cold storage, such as Glacier, and wait for it. The storage service charges for this
    #[arg(long, value_name = "SPEED", conflicts_with = "dry_run")]
    pub thaw: Option<Thaw>,
    /// How many days S3 keeps what --thaw brought back
    #[arg(long, value_name = "N", default_value_t = 7, requires = "thaw", value_parser = value_parser!(u16).range(1..))]
    pub thaw_days: u16,
    /// Show what a restore would do and write nothing
    #[arg(long, short = 'n')]
    pub dry_run: bool,
    /// Do not lock the repository, for one that cannot be written to
    #[arg(long)]
    pub no_lock: bool,
    #[command(flatten)]
    pub select: Select,
}

#[derive(Args)]
pub struct Drill {
    /// A snapshot ID, how it starts, or latest
    #[arg(value_name = "SNAPSHOT", default_value = "latest")]
    pub snapshot: String,
    /// Restore the whole snapshot, and not only some files
    #[arg(long, conflicts_with_all = ["files", "size"])]
    pub full: bool,
    /// Restore at most N files, chosen at random [default: 100]
    #[arg(long, value_name = "N", value_parser = clap::value_parser!(u64).range(1..))]
    pub files: Option<u64>,
    /// Which together have at most SIZE [default: 1G]
    #[arg(long, value_name = "SIZE", value_parser = size)]
    pub size: Option<u64>,
    /// Make the temporary folder in DIR and not where the system has them
    #[arg(long, value_name = "DIR", value_hint = ValueHint::DirPath)]
    pub scratch: Option<PathBuf>,
    /// Then run a command with sh in the folder with the restored files. It has to succeed
    #[arg(long, value_name = "COMMAND")]
    pub command: Option<String>,
    /// How long the command may run [default: 1h]
    #[arg(long, value_name = "TIME", value_parser = duration, requires = "command")]
    pub timeout: Option<Duration>,
    /// Do not lock the repository, for one that cannot be written to
    #[arg(long)]
    pub no_lock: bool,
    #[command(flatten)]
    pub select: Select,
}

#[derive(Args)]
pub struct Check {
    /// Also read and verify the content of all parts
    #[arg(long)]
    pub read_data: bool,
    /// Read only some parts: share N of M (1/7), or a random percentage (5%)
    #[arg(long, value_name = "N/M|P%", conflicts_with = "read_data")]
    pub read_data_subset: Option<Subset>,
    /// Only compare the stored parts with their public checksums. Needs no password
    #[arg(long)]
    pub storage: bool,
    /// Also require that a public key in FILE has signed each snapshot
    #[arg(long, value_name = "FILE", conflicts_with = "storage", value_hint = ValueHint::FilePath)]
    pub signatures: Option<PathBuf>,
    /// Do not lock the repository, for one that cannot be written to
    #[arg(long)]
    pub no_lock: bool,
}

#[derive(Args)]
pub struct Forget {
    /// Forget these snapshots: IDs, or how they start
    #[arg(value_name = "SNAPSHOT", conflicts_with_all = ["keep", "group_by"])]
    pub snapshots: Vec<String>,
    #[command(flatten)]
    pub keep: Keep,
    /// Apply the rules to each group that shares host, paths or tags ("" for one group)
    #[arg(long, value_name = "FIELDS", default_value = "host,paths")]
    pub group_by: GroupBy,
    /// Forget all snapshots that --host, --tag, --path or the times select
    #[arg(long, conflicts_with = "snapshots")]
    pub unsafe_allow_remove_all: bool,
    /// Show what would be forgotten and why the others stay
    #[arg(long, short = 'n')]
    pub dry_run: bool,
    /// Run prune afterwards
    #[arg(long, conflicts_with = "dry_run")]
    pub prune: bool,
    #[command(flatten)]
    pub pruning: Pruning,
    #[command(flatten)]
    pub select: Select,
}

#[derive(Args)]
pub struct Prune {
    /// Show what would be done
    #[arg(long, short = 'n')]
    pub dry_run: bool,
    #[command(flatten)]
    pub pruning: Pruning,
}

#[derive(Args)]
pub struct Pruning {
    /// Pack parts again when more than this share of all data is of no use (or unlimited).
    /// Snapshots that used such a part get new IDs
    #[arg(long, value_name = "P%", default_value = "10%")]
    pub max_unused: MaxUnused,
    /// Delete data this long after a prune found it to be of no use. 0s deletes at once
    #[arg(long, value_name = "TIME", default_value = "24h", value_parser = duration)]
    pub grace: Duration,
}

// A snapshot stays if any of these wants it.
#[derive(Args)]
#[group(id = "keep", multiple = true)]
pub struct Keep {
    /// Keep the N newest snapshots (or unlimited)
    #[arg(
        long,
        short = 'l',
        value_name = "N",
        default_value = "0",
        hide_default_value = true
    )]
    pub keep_last: Count,
    /// Keep the newest snapshot of each of the last N hours that have one
    #[arg(
        long,
        short = 'H',
        value_name = "N",
        default_value = "0",
        hide_default_value = true
    )]
    pub keep_hourly: Count,
    /// The same for days
    #[arg(
        long,
        short = 'd',
        value_name = "N",
        default_value = "0",
        hide_default_value = true
    )]
    pub keep_daily: Count,
    /// The same for weeks, which start on Monday
    #[arg(
        long,
        short = 'w',
        value_name = "N",
        default_value = "0",
        hide_default_value = true
    )]
    pub keep_weekly: Count,
    /// The same for months
    #[arg(
        long,
        short = 'm',
        value_name = "N",
        default_value = "0",
        hide_default_value = true
    )]
    pub keep_monthly: Count,
    /// The same for years
    #[arg(
        long,
        short = 'y',
        value_name = "N",
        default_value = "0",
        hide_default_value = true
    )]
    pub keep_yearly: Count,
    /// Keep all snapshots of the last TIME (2y5m7d3h) before the newest
    #[arg(long, value_name = "TIME")]
    pub keep_within: Option<Within>,
    /// Keep the newest snapshot of each hour in that TIME
    #[arg(long, value_name = "TIME")]
    pub keep_within_hourly: Option<Within>,
    /// The same for days
    #[arg(long, value_name = "TIME")]
    pub keep_within_daily: Option<Within>,
    /// The same for weeks
    #[arg(long, value_name = "TIME")]
    pub keep_within_weekly: Option<Within>,
    /// The same for months
    #[arg(long, value_name = "TIME")]
    pub keep_within_monthly: Option<Within>,
    /// The same for years
    #[arg(long, value_name = "TIME")]
    pub keep_within_yearly: Option<Within>,
    /// Keep snapshots with all of these tags ("" for those without)
    #[arg(long, value_name = "TAG[,TAG...]")]
    pub keep_tag: Vec<String>,
}

#[derive(Args)]
pub struct Unlock {
    /// Remove every lock. Safe only when nothing else uses the repository
    #[arg(long)]
    pub remove_all: bool,
}

#[derive(Args)]
pub struct Role {
    #[command(subcommand)]
    pub command: RoleCommand,
}

#[derive(Subcommand)]
pub enum RoleCommand {
    /// Print what gives a computer one role in the repository: an IAM policy for s3://, or a line for authorized_keys on the server for ssh://
    Print {
        #[arg(value_name = "ROLE")]
        role: RoleName,
        /// The public key of the client, for ssh://
        #[arg(long, value_name = "FILE", value_hint = ValueHint::FilePath)]
        ssh_key: Option<PathBuf>,
        /// Allow what a repository with --object-lock needs
        #[arg(long)]
        object_lock: bool,
    },
}

#[derive(Clone, Copy, ValueEnum)]
pub enum RoleName {
    /// Add snapshots and read them, but delete, replace and forget nothing
    Backup,
    /// Also forget and prune. For a computer that you trust
    Maintenance,
    /// List, check and restore, with --no-lock
    Auditor,
}

// Without --listen it is started by ssh for a client, so there is nobody to read or type here
#[derive(Args)]
pub struct Serve {
    /// Delete nothing, and let no snapshot be forgotten
    #[arg(long)]
    pub append_only: bool,
    /// Change nothing. Clients need --no-lock
    #[arg(long, conflicts_with_all = ["append_only", "quota"])]
    pub read_only: bool,
    /// Serve only repositories in DIR. Can be given several times
    #[arg(long, value_name = "DIR", value_hint = ValueHint::DirPath)]
    pub restrict_to_path: Vec<PathBuf>,
    /// Refuse new data when the repository has SIZE (500G, 2T)
    #[arg(long, value_name = "SIZE", value_parser = size)]
    pub quota: Option<u64>,
    /// Also take data over UDP on one of these ports (47100-47109), one for each client. Clients ask for it
    /// with ssh+udp:// or iroh+udp:// in the address
    #[arg(long, value_name = "FIRST[-LAST]", value_parser = ports, conflicts_with = "read_only")]
    pub udp_ports: Option<RangeInclusive<u16>>,
    /// Print the ID by which other computers know this one, and end
    #[arg(long, conflicts_with = "listen")]
    pub id: bool,
    /// Wait for computers that connect by the ID of this one, also through routers and without ssh. Their
    /// address is iroh://ID/PATH
    #[arg(long, requires_all = ["allow", "restrict_to_path"])]
    pub listen: bool,
    /// Let the computer with this ID in. Can be given several times
    #[arg(long, value_name = "ID", requires = "listen")]
    pub allow: Vec<String>,
    /// The UDP port to listen on, if not any
    #[arg(
        long,
        value_name = "PORT",
        requires = "listen",
        default_value_t = 0,
        hide_default_value = true
    )]
    pub port: u16,
    /// Use no lookup and no relay of others. The address is iroh://ID@HOST:PORT/PATH then
    #[arg(long, requires = "port")]
    pub direct: bool,
}

fn ports(text: &str) -> Result<RangeInclusive<u16>, String> {
    let (first, last) = text.split_once('-').unwrap_or((text, text));
    match (first.parse(), last.parse()) {
        (Ok(first), Ok(last)) if 0 < first && first <= last => Ok(first..=last),
        _ => Err("this is not a port or a range such as 47100-47109".into()),
    }
}

fn duration(text: &str) -> Result<Duration, String> {
    let digits = text.trim_end_matches(|c: char| c.is_ascii_alphabetic());
    let unit = match &text[digits.len()..] {
        "" | "s" => 1,
        "m" => 60,
        "h" => 3600,
        _ => return Err("the unit is s, m or h".into()),
    };
    let seconds = digits.parse::<u64>().ok().and_then(|n| n.checked_mul(unit));
    seconds
        .map(Duration::from_secs)
        .ok_or_else(|| "this is not a time such as 90s, 5m or 2h".into())
}

fn days(text: &str) -> Result<u32, String> {
    // S3 takes no more than 100 years.
    text.strip_suffix('d')
        .and_then(|digits| digits.parse().ok())
        .filter(|days| (1..=36_500).contains(days))
        .ok_or_else(|| "this is not a number of days such as 30d".into())
}

fn app() -> impl TypedValueParser<Value = App> {
    OsStringValueParser::new().try_map(|text| App::parse(&text).map_err(io::Error::other))
}

fn size(text: &str) -> Result<u64, String> {
    xb_core::parse_size(text).ok_or_else(|| "this is not a size such as 500M or 2G".into())
}

fn rate(text: &str) -> Result<u64, String> {
    match size(text)? {
        0 => Err("the limit must be more than 0".into()),
        rate => Ok(rate),
    }
}

#[derive(Clone, Copy, ValueEnum)]
pub enum Outcome {
    Success,
    Partial,
    Failed,
    Cancelled,
}

pub fn command() -> Command {
    let cmd = Command::new("xxbackup")
        .version(env!("CARGO_PKG_VERSION"))
        .about("Back up files and restore snapshots")
        .after_help("Exit codes\n  0  Success\n  1  Fatal error, cancellation or invalid usage\n  3  Partial success (some entries failed)")
        .subcommand_required(true)
        .arg_required_else_help(true)
        .disable_help_subcommand(true)
        .subcommand(Init::augment_args(Command::new("init").about(
            "Create a repository",
        )))
        .subcommand(Backup::augment_args(Command::new("backup").about(
            "Back up files and directories",
        )))
        .subcommand(Snapshots::augment_args(Command::new("snapshots").about(
            "List and filter snapshots",
        )))
        .subcommand(Ls::augment_args(Command::new("ls").about(
            "List files in a snapshot",
        )))
        .subcommand(Find::augment_args(Command::new("find").about(
            "Search snapshots for files by name, digest, size or time",
        )))
        .subcommand(Diff::augment_args(Command::new("diff").about(
            "Compare two snapshots",
        )))
        .subcommand(Mount::augment_args(Command::new("mount").about(
            "Show snapshots as folders, and every version of each file (Linux)",
        )))
        .subcommand(Dump::augment_args(Command::new("dump").about(
            "Write a file or directory from a snapshot to standard output",
        )))
        .subcommand(Restore::augment_args(Command::new("restore").about(
            "Restore a snapshot or selected paths",
        )))
        .subcommand(Export::augment_args(Command::new("export").about(
            "Copy a snapshot into another repository, for tar alone",
        )))
        .subcommand(Tapes::augment_args(Command::new("tapes").about(
            "List the snapshots that this computer has written to tapes",
        )))
        .subcommand(Plan::augment_args(Command::new("plan").about(
            "Check, import, export or compare the daemon's backup plans",
        )))
        .subcommand(Rewrite::augment_args(Command::new("rewrite").about(
            "Take files out of snapshots, such as a password that was saved by accident",
        )))
        .subcommand(Copy::augment_args(Command::new("copy").about(
            "Copy snapshots into another repository, which keeps its own keys",
        )))
        .subcommand(Replicate::augment_args(Command::new("replicate").about(
            "Keep a second copy of the whole repository up to date",
        )))
        .subcommand(ImportTar::augment_args(Command::new("import-tar").about(
            "Make a snapshot of what is in a tar",
        )))
        .subcommand(Check::augment_args(Command::new("check").about(
            "Verify repository structure and stored data",
        )))
        .subcommand(Drill::augment_args(Command::new("drill").about(
            "Try a restore: bring files back to a temporary folder, compare them and delete them",
        )))
        .subcommand(Forget::augment_args(Command::new("forget").about(
            "Remove snapshots, by name or with rules for what to keep",
        )))
        .subcommand(Prune::augment_args(Command::new("prune").about(
            "Free the space of data that no snapshot needs",
        )))
        .subcommand(Repair::augment_args(Command::new("repair").about(
            "Bring a damaged repository back to use",
        )))
        .subcommand(Key::augment_args(
            Command::new("key").about("List, add, remove and export keys, and change the password"),
        ))
        .subcommand(Serve::augment_args(Command::new("serve").about(
            "Serve repositories to a client over standard input and output, for ssh",
        )))
        .subcommand(Role::augment_args(Command::new("role").about(
            "Print access policies that let a computer do only its part",
        )))
        .subcommand(Stats::augment_args(Command::new("stats").about(
            "Show what snapshots take, save and add",
        )))
        .subcommand(Daemon::augment_args(
            Command::new("daemon").about("Run backups in the background with xxbackupd"),
        ))
        .subcommand(Unlock::augment_args(Command::new("unlock").about(
            "Remove stale repository locks",
        )))
        .subcommand(
            Command::new("fake-job")
                .about("Simulate a backup to test progress and exit codes without accessing files")
                .arg(arg!([PATH] "Entry name to report").default_value("example.txt")
                    .value_parser(value_parser!(PathBuf)).value_hint(ValueHint::FilePath))
                .arg(arg!(--outcome <STATUS> "Simulated job outcome")
                    .default_value("success").value_parser(value_parser!(Outcome))),
        );
    Options::augment_args(cmd)
        // `main` answers this one before the command line is read.
        .arg(
            arg!(--"help-llm" "Print how to use xxbackup, written for a language model")
                .exclusive(true),
        )
}

#[cfg(test)]
mod docs_tests {
    #[test]
    fn man_pages_and_completions() {
        let cmd = super::command();
        cmd.clone().debug_assert();
        // A doc comment on a group of options would take the place of what the command says of itself.
        for (name, about) in [
            ("export", "Copy a snapshot"),
            ("copy", "Copy snapshots"),
            ("forget", "Remove snapshots"),
            ("serve", "Serve"),
        ] {
            let it = cmd.find_subcommand(name).unwrap();
            let text = it.get_about().unwrap().to_string();
            assert!(text.starts_with(about), "{name}: {text}");
        }
        x_docs::check(cmd, include_str!("../../../man/xxbackup.roff"));
    }
}
